//! 运行和车道各自的 worktree（docs/spec/daemon.md § 30.7、§ 30.21），共享创建、复核、重建规则。
//!
//! [`ensure_run_worktree`] 把它带到「`active`、目录和创建时一样」的状态并返回共享对象（[`WtCell`]）：
//! 还没有就规划名字、落库并记到运行上；`creating` / `failed` 建出来；目录没了就按分支重建（分支也没了不重建）；
//! 目录被换掉、`.git` 指针变了、项目换成了另一个目录，都报 [`WtProblem`]。运行已经结束（不是 `running` / `waiting` /
//! `paused`）什么都不建、不重建。同一时刻只有一个调用在建（靠 worktree 上的忙标记 `Creating`），建的过程不持任何会话锁；
//! 这里不取清单的锁——运行记录里只写一条带条件的 `UPDATE`（锁顺序见 daemon.md § 30）。
//! 创建、重建和核对都复用 [`crate::worktree`] 里普通会话用的那几个函数。
//!
//! 错误分三类（[`WtProblemKind`]）：`Busy` 是别的操作暂时占着，调用方等一等再试，不该暂停运行；`Broken` 要人处理，
//! 运行应当暂停；`Finished` 是运行已经结束，调用方放弃。

use std::sync::Arc;
use std::time::{Duration, Instant};

use anycon_protocol::{FlowRunStatus, WorktreeState};
use serde_json::json;

use crate::clients::Caller;
use crate::daemon::Ctx;
use crate::sessions::{WtBusy, WtCell, WtClaim};
use crate::store::WorktreeRow;
use crate::worktree::{verify_full, InheritedWorktreeBase, PlanInput, WtCheck, WtOwner};

/// 无根工作区的运行引用只在运行结束且所有车道工作区移除后清理；调用方不持清单锁或会话锁。
/// 车道自己移除时保留全部引用，包括 drop 存下的 lane 引用。
pub(crate) async fn cleanup_run_refs(
    maintenance: &super::sched::RunMaintenance,
    store: &crate::store::Store,
    git: &crate::gitops::Git,
    project: &std::path::Path,
    run: &str,
) {
    let mut deleted = maintenance.refs_deleted.lock().await;
    if *deleted {
        return;
    }
    if store.flow_run_overrides(run).await.ok().flatten().is_some_and(|o| o.refs_cleaned) {
        *deleted = true;
        return;
    }
    match store.flow_run_refs_removable(run).await {
        Ok(true) => match super::git::delete_run_refs(git, project, run).await {
            Ok(_) => match store.flow_refs_cleaned(run).await {
                Ok(()) => *deleted = true,
                Err(_) => tracing::warn!(run=%run,code="store","cannot save completed flow reference cleanup"),
            },
            Err(e) => tracing::warn!(run = %run, kind = ?e.kind, "cannot delete the refs saved by a flow run"),
        },
        Ok(false) => {}
        Err(_) => tracing::warn!(run = %run, "cannot check the remaining flow worktrees"),
    }
}

/// 只叫醒确实留有引用、且已经满足清理条件的运行；库查询失败由启动恢复重试。
pub(crate) async fn startup_ref_cleanup(c: &Ctx) -> Result<Vec<String>, crate::store::StoreError> {
    let candidates = c.store.flow_runs_ref_cleanup().await?;
    let mut projects = std::collections::HashMap::<String, Vec<String>>::new();
    for (id, project) in candidates {
        projects.entry(project).or_default().push(id);
    }
    let mut pending = Vec::new();
    for (project, ids) in projects {
        let Ok(dir) = c.workspace.project_path(&project) else { continue };
        match super::git::saved_runs(c.worktrees.git(), &dir).await {
            Ok(refs) => {
                for id in ids {
                    if refs.contains(&id) {
                        pending.push(id);
                    } else {
                        if c.store.flow_refs_cleaned(&id).await.is_err() {
                            tracing::warn!(run=%id,"cannot save completed flow reference cleanup during startup");
                        }
                    }
                }
            }
            Err(_) => {
                if let Some(id) = ids.first() {
                    tracing::warn!(run=%id,code="git_state","cannot inspect saved flow refs during startup");
                }
            }
        }
    }
    Ok(pending)
}

/// 别的操作占着 worktree 时在 [`ensure_run_worktree`] 里最多等这么久；等不到就报 [`WtProblemKind::Busy`]，由调用方稍后再试。
const BUSY_WAIT: Duration = Duration::from_secs(5);
const BUSY_POLL: Duration = Duration::from_millis(25);

/// [`WtProblem`] 的种类（见模块文档）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WtProblemKind {
    /// 别的操作暂时占着：稍后再试，不要暂停运行。
    Busy,
    /// 不能用，要人处理：运行应当暂停，`detail` 进 `pause.detail`。
    Broken,
    /// 运行已经结束（或已经不存在）。
    Finished,
}

/// 运行的 worktree 不能用：种类加一句话的原因（进 `pause.detail`）。不含路径，不含 git 的输出。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WtProblem {
    pub kind: WtProblemKind,
    pub detail: String,
}

fn problem(kind: WtProblemKind, detail: &str) -> WtProblem {
    WtProblem { kind, detail: detail.to_string() }
}

fn broken(detail: &str) -> WtProblem {
    problem(WtProblemKind::Broken, detail)
}

/// 见模块文档。
pub async fn ensure_run_worktree(c: &Ctx, run_id: &str) -> Result<Arc<WtCell>, WtProblem> {
    ensure_worktree(c, run_id, None).await
}

/// 从车道的分叉点创建独立的 worktree。
pub async fn ensure_worktree(c: &Ctx, run_id: &str, lane: Option<u32>) -> Result<Arc<WtCell>, WtProblem> {
    let finished = || problem(WtProblemKind::Finished, "the run has finished");
    let mut run = c.store.flow_run_base(run_id).await.map_err(db)?.ok_or_else(finished)?;
    if !unfinished(run.status) {
        return Err(finished());
    }
    if let Some(no) = lane {
        let lanes = c.store.flow_lanes(run_id).await.map_err(db)?;
        let l = lanes.iter().find(|l| l.lane.no == no && !l.finished).ok_or_else(finished)?;
        run.worktree_id = l.worktree_id.clone();
        run.base = l.lane.fork_sha.clone();
        run.base_display = l.lane.fork_sha.chars().take(12).collect();
        run.base_sha = l.lane.fork_sha.clone();
    }
    let load = |id: String| async move {
        c.store.get_worktree(&id).await.map_err(db)?.ok_or_else(|| broken("the worktree record is gone"))
    };
    let row = match run.worktree_id.clone() {
        Some(id) => load(id).await?,
        None => {
            let project = c.workspace.canonical_project_name(&run.project);
            let dir = c.workspace.project_path(&project).map_err(|_| broken("the project is not available"))?;
            match plan_and_attach(c, run_id, &run, &project, &dir, lane).await? {
                Some(row) => row,
                // 别的调用先记了：用它记的；没有就是运行在这当中结束了
                None => {
                    let again = if let Some(no) = lane {
                        c.store
                            .flow_lanes(run_id)
                            .await
                            .map_err(db)?
                            .into_iter()
                            .find(|l| l.lane.no == no)
                            .and_then(|l| l.worktree_id)
                            .map(|id| crate::flows::run_store::RunBase { worktree_id: Some(id), ..run.clone() })
                    } else {
                        c.store.flow_run_base(run_id).await.map_err(db)?
                    };
                    match again.and_then(|r| r.worktree_id) {
                        Some(id) => load(id).await?,
                        None => return Err(finished()),
                    }
                }
            }
        }
    };
    let cell = c.sessions.wt_cell(row);
    let dir = check_location(c, &cell).await?;
    settle(c, run_id, &cell, &dir).await?;
    Ok(cell)
}

fn unfinished(s: FlowRunStatus) -> bool {
    matches!(s, FlowRunStatus::Running | FlowRunStatus::Waiting | FlowRunStatus::Paused)
}

/// 项目现在还是 worktree 创建时的那个目录吗（规则同会话的 `resolve_session_cwd`）。返回项目目录。
/// 位置只是身份信息要重新记（整个 workspace 根搬了盘）就更新行（内存和库）；换成了另一个目录就是 [`WtProblemKind::Broken`]。
async fn check_location(c: &Ctx, cell: &Arc<WtCell>) -> Result<std::path::PathBuf, WtProblem> {
    use crate::workspace::LocCheck;
    let row = cell.row();
    let dir = c.workspace.project_path(&row.project).map_err(|_| broken("the project is not available"))?;
    let now = c.workspace.project_loc(&row.project).map_err(|_| broken("the project is not available"))?;
    let refreshed = match row.project_loc.as_deref() {
        None => Some(now),
        Some(rec) => match c.workspace.check_loc(rec, &now) {
            LocCheck::Same => None,
            LocCheck::Refresh(loc) => Some(loc),
            LocCheck::Different => return Err(broken("the project is now a different directory")),
        },
    };
    if let Some(loc) = refreshed {
        let saved = cell.set_project_loc(Some(loc));
        persist(c, &saved).await;
    }
    Ok(dir)
}

fn db(e: crate::store::StoreError) -> WtProblem {
    tracing::warn!(error = %e, "cannot read or write the flow worktree record");
    broken("the node's database failed")
}

/// 还没有 worktree：规划名字，一个事务里写行并记到运行上。运行已经结束（或别的调用先记了）返回 `None`，什么都没写。
async fn plan_and_attach(
    c: &Ctx,
    run_id: &str,
    run: &crate::flows::run_store::RunBase,
    project: &str,
    dir: &std::path::Path,
    lane: Option<u32>,
) -> Result<Option<WorktreeRow>, WtProblem> {
    if !unfinished(run.status) {
        return Ok(None);
    }
    let mut slug = format!("flow-{}", run_id.chars().take(8).collect::<String>());
    if let Some(no) = lane {
        slug.push_str(&format!("-{no}"));
    }
    let (mut row, guard) = c
        .worktrees
        .plan(PlanInput {
            owner: WtOwner::Run(run_id),
            project,
            project_loc: c.workspace.project_loc(project).ok(),
            project_dir: dir,
            base: None,
            inherited: Some(InheritedWorktreeBase {
                base: run.base.clone(),
                base_display: run.base_display.clone(),
                base_sha: run.base_sha.clone(),
                start_sha: run.base_sha.clone(),
            }),
            branch: None,
            prompt: None,
            slug: Some(slug),
        })
        .await
        .map_err(|e| {
            tracing::warn!(code = ?e.code, "cannot plan the flow worktree");
            broken("cannot plan the worktree (is git available and the base still valid?)")
        })?;
    // 名字分配锁一直持到行落库，并发的创建才看得到这个名字；这期间不取别的锁
    row.flow_lane = lane;
    let attached = match lane {
        Some(no) => c.store.flow_lane_attach_worktree(run_id, no, &row).await.map_err(db)?,
        None => c.store.flow_run_attach_worktree(run_id, &row).await.map_err(db)?,
    };
    drop(guard);
    Ok(attached.then_some(row))
}

/// 把共享对象带到可用的状态（见模块文档）。
async fn settle(c: &Ctx, run_id: &str, cell: &Arc<WtCell>, dir: &std::path::Path) -> Result<(), WtProblem> {
    let deadline = Instant::now() + BUSY_WAIT;
    loop {
        // 运行在这当中结束了：不再建、不再重建
        if !c.store.flow_run_base(run_id).await.map_err(db)?.is_some_and(|r| unfinished(r.status)) {
            return Err(problem(WtProblemKind::Finished, "the run has finished"));
        }
        // 读盘和读分支不放进叶子锁里：下面的临界区只认「行还是读盘时的那一行、没人在建」，否则按忙重来
        let before = cell.row();
        let check = matches!(before.state, WorktreeState::Active | WorktreeState::Kept | WorktreeState::Missing)
            .then(|| verify_full(dir, &before));
        let gone = matches!(check, Some(WtCheck::Gone));
        let branch_ok = gone && c.worktrees.branch_tip(dir, &before.branch).await.is_some();
        enum Act {
            Ready,
            Activate(WorktreeRow),
            Create(WorktreeRow, bool),
            Problem(&'static str),
            Busy,
        }
        let act = cell.with(|row, busy| {
            if *busy == Some(WtBusy::Creating) || *row != before {
                return Act::Busy;
            }
            let wants_create = match row.state {
                WorktreeState::Creating | WorktreeState::Failed => Some(false),
                WorktreeState::Active | WorktreeState::Kept | WorktreeState::Missing if gone => Some(true),
                _ => None,
            };
            if let Some(rebuild) = wants_create {
                // 重建要有分支可用：分支没了，目录里没提交的东西也没了，不悄悄从 base 重来
                if rebuild && !branch_ok {
                    return Act::Problem("the run's branch is gone");
                }
                return match crate::sessions::claim_wt(busy, WtBusy::Creating) {
                    Ok(()) => Act::Create(row.clone(), rebuild),
                    Err(_) => Act::Busy,
                };
            }
            match (row.state, &check) {
                (WorktreeState::Removed, _) => Act::Problem("the worktree was removed"),
                (WorktreeState::Active | WorktreeState::Kept, Some(WtCheck::Ok { .. })) => Act::Ready,
                (WorktreeState::Missing, Some(WtCheck::Ok { identity, .. })) => {
                    row.state = WorktreeState::Active;
                    row.identity = Some(*identity);
                    Act::Activate(row.clone())
                }
                (_, Some(WtCheck::PointerChanged)) => Act::Problem("the worktree's .git file was changed"),
                (_, Some(WtCheck::Replaced(_))) => Act::Problem("the worktree directory was replaced"),
                _ => Act::Busy,
            }
        });
        match act {
            Act::Ready => return Ok(()),
            Act::Problem(why) => return Err(broken(why)),
            Act::Activate(row) => {
                persist(c, &row).await;
                return Ok(());
            }
            Act::Busy => {
                if Instant::now() >= deadline {
                    return Err(problem(WtProblemKind::Busy, "the worktree is busy"));
                }
                tokio::time::sleep(BUSY_POLL).await;
            }
            Act::Create(row, rebuild) => return create(c, run_id, cell, dir, row, rebuild).await,
        }
    }
}

/// 占到 `Creating` 之后：在磁盘上建 / 重建，回来在一个临界区里写状态并放开标记，再落库。
async fn create(
    c: &Ctx,
    run_id: &str,
    cell: &Arc<WtCell>,
    dir: &std::path::Path,
    row: WorktreeRow,
    rebuild: bool,
) -> Result<(), WtProblem> {
    let mut claim = WtClaim::adopt(cell, WtBusy::Creating);
    let res = c.worktrees.create_on_disk(dir, &row, rebuild).await;
    match res {
        Ok(created) => {
            let saved = cell.with(|r, busy| {
                r.state = WorktreeState::Active;
                r.identity = Some(created.identity);
                r.git_pointer = created.git_pointer.clone();
                crate::sessions::release_wt(busy, WtBusy::Creating);
                r.clone()
            });
            claim.disarm();
            persist(c, &saved).await;
            if !rebuild {
                c.audit
                    .record(
                        &Caller::flow(run_id),
                        "worktree.create",
                        Some(run_id),
                        json!({ "branch": saved.branch, "base": saved.base_display, "path": saved.rel_path }),
                    )
                    .await;
            }
            Ok(())
        }
        Err(_) => {
            tracing::warn!(run = %run_id, lane = ?row.flow_lane, code = "create", "cannot create the flow worktree");
            if rebuild {
                // 重建失败：目录还是不在，状态保持不变，下一次再试
                cell.release(WtBusy::Creating);
                claim.disarm();
                return Err(broken("could not recreate the worktree from its branch"));
            }
            let saved = cell.with(|r, busy| {
                r.state = WorktreeState::Failed;
                crate::sessions::release_wt(busy, WtBusy::Creating);
                r.clone()
            });
            claim.disarm();
            persist(c, &saved).await;
            Err(broken("could not create the worktree"))
        }
    }
}

async fn persist(c: &Ctx, row: &WorktreeRow) {
    if let Err(e) = c.store.upsert_worktree(row).await {
        tracing::warn!(worktree = %row.id, error = %e, "cannot save the flow worktree record");
    }
}
