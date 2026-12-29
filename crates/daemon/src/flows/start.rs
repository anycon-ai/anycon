//! 开始一次流程运行（`flow.start`，docs/spec/daemon.md § 30.6）。
//!
//! 校验按 § 30.6 编号的顺序，第一个不过的返回；通过之后在清单的锁里、同一个事务里写运行、清单项的修改和「经过」。
//! 这一步只记下运行：不建 worktree、不开会话、不调度，运行停在 `running`，之后的调度再接手。
//! 返工（`rework`）在同一套校验里多查三样：较早那次运行、它的会话是不是还在改交付、交付提交是不是人看过的那个。
//! 流程的名字、标题、提示和返工里人写的话是用户内容：不进日志，不进审计，也不放进错误消息。

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use anycon_protocol::*;
use serde_json::json;

use super::builtin;
use super::git::{self, RunGitError};
use super::rpc::{forbidden_human, internal, invalid};
use super::run_store::{flow_run_insert_on, NewRun, MAX_RUNS_PER_TODO};
use super::store::encode_definition;
use super::validate::{self, name_in_field};
use crate::clients::Caller;
use crate::daemon::Ctx;
use crate::todo_dispatch::{actor_of, broadcast_event, compute_activity, event_append_on, OPTION_NO_PUSH};
use crate::worktree::{is_hex_oid, verify_full, WtCheck};

type RpcResult<T> = Result<T, RpcError>;

/// `limits.max_dispatches` 的取值范围。
pub(super) const MAX_DISPATCHES_RANGE: std::ops::RangeInclusive<u32> = 1..=10000;
/// 返工里人写的话的上限，和 `gate` 的回答相同（§ 30.9）。
pub(super) const REWORK_NOTE_MAX_BYTES: usize = super::control::ANSWER_MAX_BYTES;

fn todo_not_found() -> RpcError {
    RpcError::new(ErrorCode::NotFound, "todo not found")
}

fn with_field(mut e: RpcError, field: String) -> RpcError {
    if let Some(d) = e.data.as_mut() {
        d.field = Some(field);
    }
    e
}

/// 一个放到别的节点上的 `check` 步骤（§ 30.22）。用的是存着的 `mirror.status`：之后那个节点改了范围，
/// 表现为运行时被拒绝。
async fn check_remote(c: &Ctx, target: &FlowRemoteCheck, name: &str) -> RpcResult<()> {
    let Some(node) = c.mirror_links.remote_node(c, &target.node).await.map_err(internal)? else {
        return Err(invalid("checks", "not_linked", "the node is not linked for mirroring"));
    };
    let in_scope = node.checks.is_some_and(|checks| {
        checks.projects.iter().any(|p| {
            p.project == target.project && p.names.iter().any(|n| n == name) && p.defined.iter().any(|n| n == name)
        })
    });
    if !in_scope {
        return Err(invalid("checks", "out_of_scope", "the node does not offer this check for this project"));
    }
    if !node.online {
        return Err(RpcError::new(ErrorCode::AgentUnavailable, "the node is not online"));
    }
    Ok(())
}

/// 第 1 步里 `rework` 的写法。
fn check_rework_shape(p: &FlowStartParams) -> RpcResult<()> {
    let Some(r) = &p.rework else { return Ok(()) };
    if crate::todos::check_id(&r.run_id).is_err() {
        return Err(invalid("rework.run_id", "format", "rework.run_id must be a lowercase hyphenated UUID"));
    }
    if !is_hex_oid(&r.sha) {
        return Err(invalid("rework.sha", "format", "rework.sha must be a full commit id"));
    }
    if r.note.trim().is_empty() {
        return Err(invalid("rework.note", "empty", "rework.note must not be empty"));
    }
    if r.note.len() > REWORK_NOTE_MAX_BYTES {
        return Err(invalid("rework.note", "too_long", "rework.note must be at most 4 KiB"));
    }
    if p.base.as_deref().is_some_and(|b| !b.is_empty()) {
        return Err(invalid("base", "rework", "a rework run starts from rework.sha; do not pass base"));
    }
    // 发给 agent 的那一段写着这是用户看过结果之后写的（§ 31.2）：会话里的 agent 替用户开始运行时不接受
    if p.origin_session.is_some() {
        return Err(invalid(
            "origin_session",
            "rework",
            "a rework run can only be started by the person who reviewed it",
        ));
    }
    Ok(())
}

/// 返工指向的较早那次运行。
struct Earlier {
    run: FlowRun,
    base_sha: String,
    worktree_id: Option<String>,
}

async fn earlier_run(c: &Ctx, todo_id: &str, run_id: &str) -> RpcResult<Earlier> {
    let not_found = || invalid("rework.run_id", "not_found", "this todo has no such flow run");
    let run = c.store.flow_run_get(run_id).await.map_err(internal)?.ok_or_else(not_found)?;
    if run.todo_id != todo_id {
        return Err(not_found());
    }
    if run.status != FlowRunStatus::Done {
        return Err(invalid("rework.run_id", "not_done", "only a finished flow run can be reworked"));
    }
    let base = c.store.flow_run_base(run_id).await.map_err(internal)?.ok_or_else(not_found)?;
    Ok(Earlier { run, base_sha: base.base_sha, worktree_id: base.worktree_id })
}

/// 较早那次运行主线的会话里还有没做完的事（排队、启动、在跑的 turn，或后台任务）：交付还在变。
async fn check_delivery_settled(c: &Ctx, run_id: &str) -> RpcResult<()> {
    for sid in c.store.flow_main_sessions(run_id).await.map_err(internal)? {
        if c.sessions.flow_view(&sid).await.is_some_and(|v| v.busy) {
            let mut e = RpcError::new(ErrorCode::Busy, "a session of the earlier run is still working on the result");
            if let Some(d) = e.data.as_mut() {
                d.reason = Some("flow_run".into());
                d.run_id = Some(run_id.to_string());
            }
            return Err(e);
        }
    }
    Ok(())
}

fn moved(head: String) -> RpcError {
    let mut e = invalid("rework.sha", "moved", "the earlier result has changed since it was read");
    if let Some(d) = e.data.as_mut() {
        d.head = Some(head);
    }
    e
}

fn cannot_check(e: RunGitError) -> RpcError {
    tracing::warn!(kind = ?e.kind, "cannot check the result of the earlier flow run");
    RpcError::new(ErrorCode::Internal, "cannot check the result of the earlier run with git")
}

/// 交付提交还是人看过的那个（§ 30.6「返工」）：较早那次运行的 worktree 在就看它的 HEAD 和工作区，worktree 移除了就看分支，
/// 两样都没有只要求提交对象还在。不持清单锁。
async fn check_delivery(c: &Ctx, worktree_id: Option<&str>, project: &Path, sha: &str) -> RpcResult<()> {
    let row = match worktree_id {
        Some(id) => c.store.get_worktree(id).await.map_err(internal)?,
        None => None,
    };
    if let Some(row) = row {
        if row.state != WorktreeState::Removed {
            let dir = c.workspace.project_path(&row.project)?;
            // 消息不叫人移除 worktree：里面可能有没提交的改动
            let broken = || {
                invalid(
                    "rework.sha",
                    "worktree",
                    "the worktree of the earlier run cannot be checked; check or repair it, then try again",
                )
            };
            match verify_full(&dir, &row) {
                WtCheck::Gone => {}
                WtCheck::Ok { .. } => {
                    let run_dir = git::open(&c.workspace, &row).map_err(|_| broken())?;
                    let head = git::head(c.worktrees.git(), &run_dir).await.map_err(cannot_check)?;
                    if head != sha {
                        return Err(moved(head));
                    }
                    if git::is_dirty(c.worktrees.git(), &run_dir).await.map_err(cannot_check)? {
                        return Err(invalid(
                            "rework.sha",
                            "dirty",
                            "the worktree of the earlier run has uncommitted changes; commit or discard them first",
                        ));
                    }
                    return Ok(());
                }
                WtCheck::PointerChanged => {
                    return Err(invalid(
                        "rework.sha",
                        "worktree",
                        "the .git file of the earlier run's worktree no longer points at its git directory; \
                         run `git worktree repair` in the project directory, then try again",
                    ));
                }
                WtCheck::Replaced(_) => return Err(broken()),
            }
        }
        if let Some(tip) = git::branch_head(c.worktrees.git(), project, &row.branch).await.map_err(cannot_check)? {
            return if tip == sha { Ok(()) } else { Err(moved(tip)) };
        }
    }
    if git::commit_exists(c.worktrees.git(), project, sha).await.map_err(cannot_check)? {
        Ok(())
    } else {
        Err(invalid("rework.sha", "gone", "the commit of the earlier result no longer exists"))
    }
}

/// `flow.start`。
pub async fn start(c: &Ctx, caller: &Caller, p: FlowStartParams) -> RpcResult<FlowStartResult> {
    let run_id = p.run_id.clone().unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    // 返工在建运行之前先给起点提交留一个引用，开始没成就去掉。同一个 `run_id` 的两次调用交错时，一次会删掉或改写
    // 另一次正要用的引用，所以返工的开始整个串行
    let _serial = match p.rework {
        Some(_) => Some(c.flows.rework_starts.lock().await),
        None => None,
    };
    let mut pinned: Option<PathBuf> = None;
    let result = start_run(c, caller, p, &run_id, &mut pinned).await;
    if let (true, Some(dir)) = (result.is_err(), pinned) {
        // 同一个 `run_id` 可能已经是一次运行（比如不带 `rework` 的另一次调用建的）：它的引用前缀归它清理
        if matches!(c.store.flow_run_get(&run_id).await, Ok(None)) {
            if let Err(e) = git::unpin_start(c.worktrees.git(), &dir, &run_id).await {
                tracing::warn!(run = %run_id, kind = ?e.kind, "cannot delete the ref of a flow run that was not started");
            }
        }
    }
    result
}

async fn start_run(
    c: &Ctx,
    caller: &Caller,
    p: FlowStartParams,
    run_id: &str,
    pinned: &mut Option<PathBuf>,
) -> RpcResult<FlowStartResult> {
    let run_id = run_id.to_string();
    // 1. 参数的写法
    crate::todos::check_id(&p.todo_id)
        .map_err(|_| invalid("todo_id", "format", "todo_id must be a lowercase hyphenated UUID"))?;
    if let Some(r) = &p.run_id {
        crate::todos::check_id(r)
            .map_err(|_| invalid("run_id", "format", "run_id must be a lowercase hyphenated UUID"))?;
    }
    if !p.flow_id.starts_with(FLOW_BUILTIN_PREFIX) && crate::todos::check_id(&p.flow_id).is_err() {
        return Err(invalid("flow_id", "format", "flow_id must be a lowercase hyphenated UUID or a built-in id"));
    }
    check_rework_shape(&p)?;
    // 提交号按小写比较和存
    let rework_sha = p.rework.as_ref().map(|r| r.sha.to_ascii_lowercase());
    // 2. 自报了 `mcp` 的本机连接不能开始运行
    if caller.is_mcp() {
        return Err(forbidden_human());
    }
    // 会话里的 agent 替用户开始运行（§ 22.9）：那个会话当前这一轮得是人发消息开的
    let behalf = match p.origin_session.as_deref() {
        Some(origin) => Some(crate::on_behalf::check(c, origin).await?),
        None => None,
    };
    let (_w, old, flow, bounds, project, earlier, (base, base_display, base_sha)) = loop {
        // 3. 这一项存在
        let _w = c.store.todo_lock().lock().await;
        let old = c.store.todo_get(&p.todo_id).await.map_err(internal)?.ok_or_else(todo_not_found)?;
        // 4. `run_id` 已经是一次运行：同一项、同一份流程 → 原样返回（回执丢了的重试）
        if p.run_id.is_some() {
            if let Some(existing) = c.store.flow_run_get(&run_id).await.map_err(internal)? {
                if existing.todo_id == old.id && existing.flow_id == p.flow_id {
                    let mut todo = old;
                    let mut existing = existing;
                    c.flows.fill_hold(&mut existing);
                    todo.activity = compute_activity(&c.sessions, &todo).await;
                    // 第一次的回执丢了：那次的唤醒也可能还没被调度器取走，再叫一次（多叫无害）
                    c.sessions.flow_signal().wake(&existing.id);
                    return Ok(FlowStartResult { run: existing, todo });
                }
                return Err(invalid("run_id", "used", "run_id was already used by a different run"));
            }
        }
        // 返工指向的运行放在第 5 条前面：它还没结束时要说 `not_done`，不是 `run_active`
        let earlier = match &p.rework {
            Some(r) => Some(earlier_run(c, &old.id, &r.run_id).await?),
            None => None,
        };
        // 5. 这一项的状态
        if old.source.kind == TodoSourceKind::Twin {
            return Err(invalid(
                "todo_id",
                "twin_source",
                "a todo added by another node's twin cannot start a flow run",
            ));
        }
        if old.state.is_closed() {
            return Err(invalid("todo_id", "closed", "a closed todo cannot start a flow run; reopen it first"));
        }
        if old.repeat.is_some() {
            return Err(invalid(
                "todo_id",
                "repeat_template",
                "a repeating todo is a template and cannot start a flow run",
            ));
        }
        if let Some(active) = c.store.flow_run_active_for(&old.id).await.map_err(internal)? {
            let mut e = invalid("todo_id", "run_active", "this todo already has a flow run that has not finished");
            if let Some(d) = e.data.as_mut() {
                d.run_id = Some(active.id);
            }
            return Err(e);
        }
        if old.runs.len() >= MAX_RUNS_PER_TODO {
            return Err(invalid("todo_id", "too_many_runs", "a todo can start at most 20 flow runs"));
        }
        // 6. 流程：存在，并且按当前版本重新校验没有错误
        let flow = load_flow(c, &p.flow_id).await?;
        let check = validate::check(&flow);
        if let Some(first) = check.errors.first() {
            let code =
                if first.code == FlowIssueCode::Unsupported { ErrorCode::Unsupported } else { ErrorCode::Invalid };
            let mut e = RpcError::new(code, "the flow definition is not valid");
            if let Some(d) = e.data.as_mut() {
                d.field = Some("flow_id".into());
                d.reason = Some(first.code.as_str().to_string());
            }
            return Err(e);
        }
        let bounds = check.bounds.unwrap_or_default();
        // 7. 项目和 base
        let given = match p.project.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(s) => Some(crate::todos::check_project(s)?),
            None => None,
        };
        let project = match &earlier {
            Some(e) => {
                if given.as_deref().is_some_and(|g| !c.workspace.same_project_name(g, &e.run.project)) {
                    return Err(invalid("project", "rework", "a rework run uses the project of the earlier run"));
                }
                given.clone().unwrap_or_else(|| e.run.project.clone())
            }
            None => given
                .clone()
                .or_else(|| old.project.clone())
                .ok_or_else(|| invalid("project", "missing", "the todo has no project; pass one to start a run"))?,
        };
        // 文件系统和 git 在清单锁外做；期间项或幂等键发生变化就从第 3 条重新看。
        drop(_w);
        let dir = c.workspace.project_path(&project)?;
        let base = match (&earlier, &rework_sha) {
            (Some(e), Some(sha)) => {
                c.worktrees.ensure_ready(&dir).await?;
                check_delivery_settled(c, &e.run.id).await?;
                check_delivery(c, e.worktree_id.as_deref(), &dir, sha).await?;
                git::pin_start(c.worktrees.git(), &dir, &run_id, sha).await.map_err(cannot_check)?;
                *pinned = Some(dir.clone());
                c.worktrees.check_base(&dir, Some(sha)).await
            }
            _ => c.worktrees.check_base(&dir, p.base.as_deref()).await,
        };
        let lock = c.store.todo_lock().lock().await;
        if c.store.todo_get(&p.todo_id).await.map_err(internal)?.as_ref() != Some(&old)
            || (p.run_id.is_some() && c.store.flow_run_get(&run_id).await.map_err(internal)?.is_some())
        {
            continue;
        }
        // git 在锁外做的这段时间里可能又有人往较早那次运行的会话里发了消息
        if let Some(e) = &earlier {
            check_delivery_settled(c, &e.run.id).await?;
        }
        break (lock, old, flow, bounds, project, earlier, base?);
    };
    // 8. 本机定义，包括所有分支。先去重，再按字节序返回缺少的名字。放到别的节点上的步骤不查本机的定义（§ 30.22）。
    let steps = super::engine::check_steps(&flow.body);
    if let Some(unknown) = p.checks.keys().find(|id| !steps.contains_key(id.as_str())) {
        let e = invalid("checks", "unknown_step", "checks names a step that is not a check step of this flow");
        return Err(with_field(e, format!("checks.{}", name_in_field(unknown))));
    }
    let mut missing: BTreeSet<&str> =
        steps.iter().filter(|(id, _)| !p.checks.contains_key(**id)).map(|(_, name)| *name).collect();
    if !missing.is_empty() {
        for check in super::checks::definitions(c, &project).await? {
            missing.remove(check.name.as_str());
        }
        if !missing.is_empty() {
            let mut e = invalid("checks", "undefined", "undefined project checks");
            if let Some(d) = e.data.as_mut() {
                d.names = missing.into_iter().map(str::to_owned).collect();
            }
            return Err(e);
        }
    }
    for (id, target) in &p.checks {
        let name = steps.get(id.as_str()).copied().unwrap_or_default();
        check_remote(c, target, name).await.map_err(|e| with_field(e, format!("checks.{}", name_in_field(id))))?;
    }
    // 9. 这里只看后端，不占用调用或查看预算。
    if bounds.max_judge_calls > 0 && !super::judge::usable(c) {
        return Err(invalid("judge", "not_configured", "flow judge is unavailable"));
    }
    // 10. 角色
    let roles = resolve_roles(c, &flow, &p.roles)?;
    // 11. 上限
    let now = c.judge.clock().now();
    let max_dispatches = p.limits.and_then(|l| l.max_dispatches).unwrap_or(bounds.max_dispatches.max(1));
    if !MAX_DISPATCHES_RANGE.contains(&max_dispatches) {
        return Err(invalid("limits.max_dispatches", "range", "limits.max_dispatches must be 1-10000"));
    }
    let deadline_ms = p.limits.and_then(|l| l.deadline_ms);
    if deadline_ms.is_some_and(|d| d <= now) {
        return Err(invalid("limits.deadline_ms", "past", "limits.deadline_ms must be in the future"));
    }
    let limits = FlowLimits { max_dispatches, deadline_ms };
    // 12. 节点：整体暂停、今天的次数
    let config = c.store.flow_config_get().await.map_err(internal)?;
    if config.paused {
        return Err(invalid("flow", "paused", "flow runs are paused on this node"));
    }
    if super::runs::today_dispatches(c).await? >= config.daily_dispatches {
        return Err(invalid("flow", "budget", "today's flow dispatch budget is used up"));
    }

    // ---- 全部或全无：运行、清单项的修改和「经过」在同一个事务里
    // 所有运行的开始时间严格递增：一个排序（`started_ms`，同一毫秒的按 id）到处通用，`before_ms` 翻页因此不丢项
    let started_ms =
        c.store.flow_run_max_started().await.map_err(internal)?.map_or(now, |m| now.max(m.saturating_add(1)));
    let run = FlowRun {
        lanes: vec![],
        id: run_id.clone(),
        todo_id: old.id.clone(),
        flow_id: p.flow_id.clone(),
        flow_name: flow.name.clone(),
        project: project.clone(),
        status: FlowRunStatus::Running,
        pause: None,
        gate: None,
        hold: None,
        roles,
        checks: p.checks.clone(),
        limits,
        dispatches: 0,
        worktree: None,
        last_seq: 0,
        started_by: behalf.clone().unwrap_or_else(|| actor_of(caller)),
        started_ms,
        finished_ms: None,
        rework: earlier.map(|e| FlowRework {
            origin_sha: e.run.rework.map_or(e.base_sha, |r| r.origin_sha),
            run_id: e.run.id,
            sha: base_sha.clone(),
        }),
    };
    let new_run = NewRun {
        run: run.clone(),
        base,
        base_display,
        base_sha,
        definition: encode_definition(flow.format, &flow.roles, &flow.body).map_err(internal)?,
        // `old` 是这一次持清单锁期间读到（或核对过没变）的，和插入在同一把锁里
        goal: Some(FlowGoal { title: old.title.clone(), body: old.body.clone() }),
        rework_note: p.rework.as_ref().map(|r| r.note.clone()),
    };
    let mut new = old.clone();
    // 运行的项目和这一项的不同就写回。返工没给 `project` 时用的是较早那次运行的，同样写回
    let project_changed = old.project.as_deref().is_none_or(|o| !c.workspace.same_project_name(&project, o));
    if project_changed {
        new.project = Some(project.clone());
    }
    // 收下只由人做（§ 21.2）：会话里的 agent 替用户开始运行不清 `unreviewed`
    let unreviewed_cleared = old.unreviewed && behalf.is_none();
    if unreviewed_cleared {
        new.unreviewed = false;
    }
    let handler_changed = old.handler == TodoHandler::Twin;
    if handler_changed {
        new.handler = TodoHandler::Me;
    }
    let by = run.started_by.clone();
    // 项自己的内容变了（项目、收下、处理人）才动 `updated_ms`；多一次运行不算修改内容
    let item_changed = project_changed || unreviewed_cleared || handler_changed;
    if item_changed {
        new.updated_ms = crate::todos::next_updated_ms(now, old.updated_ms);
    }
    let committed: Result<Vec<TodoEvent>, crate::store::StoreError> = async {
        let mut tx = c.store.pool().begin().await?;
        flow_run_insert_on(&mut tx, &new_run).await?;
        let mut events = Vec::new();
        if item_changed {
            crate::todos::save_todo_on(&mut *tx, &new).await?;
        }
        if handler_changed {
            events.push(
                event_append_on(
                    &mut tx,
                    &new.id,
                    started_ms,
                    TodoEventData::Handler { from: TodoHandler::Twin, to: TodoHandler::Me, by: by.clone() },
                )
                .await?,
            );
        }
        events.push(
            event_append_on(
                &mut tx,
                &new.id,
                started_ms,
                TodoEventData::FlowStarted {
                    run_id: run.id.clone(),
                    flow_id: run.flow_id.clone(),
                    flow_name: run.flow_name.clone(),
                    by,
                    rework_of: run.rework.as_ref().map(|r| r.run_id.clone()),
                },
            )
            .await?,
        );
        tx.commit().await?;
        Ok(events)
    }
    .await;
    let events = committed.map_err(internal)?;
    if handler_changed {
        // 人接手了：Twin 还开着的问题作废（和 `todo.update`、人在会话里接手同一个做法），仍在清单的锁里
        // 运行已经提交了：作废失败不能让这次开始报错（重试只会拿回这次运行，审计和通知就再也不会补上），记下来接着走
        if let Err(e) = crate::twin::void_questions(c, &new.id).await {
            tracing::warn!(todo = %new.id, code = ?e.data.as_ref().map(|d| d.code), "cannot void the twin's questions after starting a flow run");
        }
    }

    let role_audit: BTreeMap<&String, serde_json::Value> = run
        .roles
        .iter()
        .map(|(name, r)| {
            let mut v = json!({ "agent": r.agent, "mode": r.mode, "no_push": r.no_push });
            if let Some(m) = &r.model {
                v["model"] = json!(m);
            }
            (name, v)
        })
        .collect();
    let mut detail = json!({
        "todo": new.id,
        "flow": run.flow_id,
        "project": run.project,
        "roles": role_audit,
        "limits": run.limits,
    });
    if let Some(r) = &run.rework {
        detail["rework_of"] = json!(r.run_id);
    }
    if let Some(b) = &behalf {
        detail["origin_session"] = json!(b.session_id);
        detail["on_behalf_of"] = crate::todo_dispatch::on_behalf_audit(b);
    }
    c.audit.record(caller, "flow.start", Some(&run.id), detail).await;
    new.runs.push(run.id.clone());
    new.activity = compute_activity(&c.sessions, &new).await;
    c.sessions.todo_signal().note_sent(&new.id, new.activity);
    crate::todos::notify_changed(
        &c.clients,
        TodoChanged { id: new.id.clone(), todo: Some(new.clone()), deleted: false },
    );
    for ev in events {
        broadcast_event(&c.clients, &new.id, ev);
    }
    c.clients.broadcast(methods::FLOW_RUN_CHANGED, FlowRunChanged { run: run.clone() });
    c.sessions.flow_signal().wake(&run.id);
    Ok(FlowStartResult { run, todo: new })
}

/// 内置模板，或人保存的流程；读不出来的存档是 `internal`。
async fn load_flow(c: &Ctx, id: &str) -> RpcResult<Flow> {
    let not_found = || RpcError::new(ErrorCode::NotFound, "flow not found");
    if id.starts_with(FLOW_BUILTIN_PREFIX) {
        return builtin::get(id).ok_or_else(not_found);
    }
    let row = c.store.flow_get(id).await.map_err(internal)?.ok_or_else(not_found)?;
    row.parse().ok_or_else(|| RpcError::new(ErrorCode::Internal, "the stored flow cannot be read"))
}

/// 解析每个角色（§ 30.6「角色的解析」）：按名字的字节序，`differ_from` 指向的角色先解析。
pub(crate) fn resolve_roles(
    c: &Ctx,
    flow: &Flow,
    requested: &BTreeMap<String, FlowRole>,
) -> RpcResult<BTreeMap<String, FlowRunRole>> {
    if let Some(name) = requested.keys().find(|n| !flow.roles.contains_key(*n)) {
        return Err(invalid(
            &format!("roles.{}", name_in_field(name)),
            "unknown_role",
            "the request overrides a role the flow does not declare",
        ));
    }
    let ready = ready_agents(c);
    let mut out: BTreeMap<String, FlowRunRole> = BTreeMap::new();
    for name in flow.roles.keys() {
        resolve_one(c, flow, requested, &ready, name, &mut out)?;
    }
    Ok(out)
}

/// ready 的 agent，按 id 排序。
fn ready_agents(c: &Ctx) -> Vec<String> {
    let mut ids: Vec<String> =
        c.agents.list().agents.iter().filter(|a| a.status == AgentStatus::Ready).map(|a| a.id.clone()).collect();
    ids.sort();
    ids
}

fn resolve_one(
    c: &Ctx,
    flow: &Flow,
    requested: &BTreeMap<String, FlowRole>,
    ready: &[String],
    name: &str,
    out: &mut BTreeMap<String, FlowRunRole>,
) -> RpcResult<()> {
    if out.contains_key(name) {
        return Ok(());
    }
    let declared = &flow.roles[name];
    if let Some(target) = declared.differ_from.as_deref().filter(|t| flow.roles.contains_key(*t)) {
        // 校验过的流程没有环；`out` 没有它就是还没解析，先解析
        if !out.contains_key(target) && target != name {
            resolve_one(c, flow, requested, ready, target, out)?;
        }
    }
    let req = requested.get(name);
    // 请求给的 agent 和流程里写的不同：model / thinking / mode 是为流程里那个 agent 写的，不能带到另一个 agent 上，
    // 只看请求（没给的用新 agent 的缺省）。流程没写 agent 时请求给的 agent 也算「不同」。
    let switched = req.and_then(|r| r.agent.as_ref()).is_some_and(|a| declared.agent.as_ref() != Some(a));
    let pick = |f: fn(&FlowRole) -> Option<&String>| {
        req.and_then(f).or_else(|| if switched { None } else { f(declared) }).cloned()
    };
    // agent 本身不受这条影响：请求的优先，没有就用流程里的
    let pick_agent_field = || req.and_then(|r| r.agent.as_ref()).or(declared.agent.as_ref()).cloned();
    let field = |f: &str| format!("roles.{name}.{f}");

    // agent
    let agent = match pick_agent_field() {
        Some(a) => a,
        None => {
            let other = declared.differ_from.as_deref().and_then(|t| out.get(t)).map(|r| r.agent.as_str());
            match pick_agent(ready, other) {
                Some(a) => a,
                None => {
                    return Err(with_field(
                        RpcError::new(ErrorCode::AgentUnavailable, "no agent is ready"),
                        field("agent"),
                    ))
                }
            }
        }
    };
    let info = c
        .agents
        .info(&agent)
        .ok_or_else(|| with_field(RpcError::new(ErrorCode::AgentUnavailable, "unknown agent"), field("agent")))?;
    if info.status != AgentStatus::Ready {
        return Err(with_field(crate::sessions::unavailable(&info.status, &agent), field("agent")));
    }

    // model / thinking / mode
    let given_mode = pick(|r| r.mode.as_ref());
    let mut selected = c.agents.apply_defaults(
        &agent,
        &info,
        SessionSettings {
            model: pick(|r| r.model.as_ref()),
            thinking: pick(|r| r.thinking.as_ref()),
            mode: given_mode.clone(),
            ..Default::default()
        },
    );
    if given_mode.is_none() {
        if let Some(m) = info.modes.iter().find(|m| m.unattended && !c.agents.is_dangerous_mode(&agent, &info, &m.id)) {
            selected.mode = Some(m.id.clone());
        }
    }
    if selected.mode.as_ref().is_some_and(|m| c.agents.is_dangerous_mode(&agent, &info, m)) {
        return Err(invalid(&field("mode"), "dangerous", "a flow run cannot use a dangerous mode"));
    }

    // no_push
    // 只有这次开始的请求才算确认：存档里的 `no_push` 只是客户端预填用的提示，这里不看
    let given_no_push = req.and_then(|r| r.no_push);
    let supports = info.options.iter().any(|o| o.id == OPTION_NO_PUSH && o.kind == ConfigOptionKind::Bool);
    let no_push = if supports {
        let v = given_no_push.unwrap_or(true);
        selected.options.insert(OPTION_NO_PUSH.to_string(), json!(v));
        v
    } else if given_no_push == Some(false) {
        false
    } else {
        let mut e = RpcError::new(
            ErrorCode::Unsupported,
            "this agent cannot block pushes and pull requests; pass no_push = false for the role to use it anyway",
        );
        if let Some(d) = e.data.as_mut() {
            d.field = Some(field("no_push"));
            d.reason = Some("no_push".into());
        }
        return Err(e);
    };
    c.agents.validate_settings(&agent, &info, &selected).map_err(|mut e| {
        if let Some(d) = e.data.as_mut() {
            d.field = Some(match d.field.take() {
                Some(f) => format!("roles.{name}.{f}"),
                None => format!("roles.{name}"),
            });
        }
        e
    })?;
    out.insert(
        name.to_string(),
        FlowRunRole {
            agent,
            model: selected.model,
            thinking: selected.thinking,
            mode: selected.mode.unwrap_or_default(),
            no_push,
        },
    );
    Ok(())
}

/// 这个 agent id 是不是镜像 agent（`<agent>@<节点 id>`，docs/spec/daemon.md § 29.5）。本机 agent 的 id 不可能带 `@`，
/// 所以连接已经断开、agent 不在列表里时也认得出。
pub(crate) fn is_mirrored(agent_id: &str) -> bool {
    agent_id.contains('@')
}

/// 「底下是哪种 agent」：本机 agent 是它的 id，镜像 agent 是 `@` 前面那一段。
fn kind_of(agent_id: &str) -> &str {
    agent_id.split_once('@').map_or(agent_id, |(kind, _)| kind)
}

/// 没指定 agent 的角色选哪个（§ 30.16「角色的解析」）。`ready` 是 ready 的 agent，已按 id 排序，本机和镜像的都在里面；
/// `other` 是 `differ_from` 指向的角色已经解析出的 agent。
///
/// - 没有 `other`：本机的第一个；本机一个都没有，镜像的第一个。
/// - 有 `other`，依次找，找到就用：本机的、底下不是同一种 agent 的；镜像的、底下不是同一种的；id 和 `other` 不同的（本机的优先）；
///   同一个。
pub(crate) fn pick_agent(ready: &[String], other: Option<&str>) -> Option<String> {
    let local = || ready.iter().filter(|a| !is_mirrored(a));
    let mirrored = || ready.iter().filter(|a| is_mirrored(a));
    let found = match other {
        None => local().next().or_else(|| mirrored().next()),
        Some(o) => {
            let kind = kind_of(o);
            local()
                .find(|a| kind_of(a) != kind)
                .or_else(|| mirrored().find(|a| kind_of(a) != kind))
                .or_else(|| local().find(|a| a.as_str() != o))
                .or_else(|| mirrored().find(|a| a.as_str() != o))
                .or_else(|| ready.iter().find(|a| a.as_str() == o))
        }
    };
    found.cloned()
}

#[cfg(test)]
mod tests {
    use super::{is_mirrored, kind_of, pick_agent};

    fn ready(ids: &[&str]) -> Vec<String> {
        ids.iter().map(|s| s.to_string()).collect()
    }

    /// 一行：(ready 的 agent，`differ_from` 指向的角色的 agent，选出来的)。
    type Row = (&'static [&'static str], Option<&'static str>, Option<&'static str>);

    fn check(rows: &[Row]) {
        for (ids, other, want) in rows {
            let mut sorted = ready(ids);
            sorted.sort();
            assert_eq!(pick_agent(&sorted, *other).as_deref(), *want, "ready {ids:?} other {other:?}");
        }
    }

    #[test]
    fn local_only_roles_pick_as_before() {
        check(&[
            (&["a", "b", "c"], None, Some("a")),
            (&["a", "b", "c"], Some("a"), Some("b")),
            (&["a", "b", "c"], Some("b"), Some("a")),
            // 只有一个 ready 的：用同一个
            (&["a"], Some("a"), Some("a")),
            // 目标的 agent 已经不在 ready 里：取第一个 ready 的
            (&["b", "c"], Some("a"), Some("b")),
            (&[], Some("a"), None),
            (&[], None, None),
        ]);
    }

    #[test]
    fn without_differ_from_a_local_agent_comes_first_and_a_mirrored_one_only_when_there_is_none() {
        check(&[
            // 按 id 排序，镜像的 id 里有 `@`，不一定排在本机之后：`a@n1` 排在 `b` 前面，仍然选本机的 `b`
            (&["a@n1", "b"], None, Some("b")),
            (&["a@n1", "a@n2", "z"], None, Some("z")),
            (&["a@n2", "a@n1"], None, Some("a@n1")),
            (&["c@n1", "b@n1"], None, Some("b@n1")),
        ]);
    }

    #[test]
    fn differ_from_tries_four_levels_in_order() {
        check(&[
            // 1. 本机的、不是同一种
            (&["claude-code", "codex", "codex@n1"], Some("claude-code"), Some("codex")),
            (&["codex@n1", "claude-code", "gemini"], Some("claude-code@n2"), Some("gemini")),
            // 2. 镜像的、不是同一种（本机的都和目标是同一种）
            (&["claude-code", "codex@n1"], Some("claude-code"), Some("codex@n1")),
            (&["claude-code", "claude-code@n1", "codex@n1"], Some("claude-code@n9"), Some("codex@n1")),
            // 3. id 不同的，本机优先：同一种但不是同一个 agent
            (&["claude-code", "claude-code@n1"], Some("claude-code@n1"), Some("claude-code")),
            (&["claude-code@n1", "claude-code@n2"], Some("claude-code@n1"), Some("claude-code@n2")),
            (&["claude-code", "claude-code@n1"], Some("claude-code"), Some("claude-code@n1")),
            // 4. 同一个
            (&["claude-code@n1"], Some("claude-code@n1"), Some("claude-code@n1")),
            (&["claude-code"], Some("claude-code"), Some("claude-code")),
            // 目标已经不在 ready 里：第一个本机的、不是同一种的
            (&["codex"], Some("claude-code@n1"), Some("codex")),
            (&[], Some("claude-code@n1"), None),
        ]);
    }

    #[test]
    fn a_mirrored_agent_is_recognised_by_the_at_sign_and_its_kind_is_the_part_before_it() {
        assert!(is_mirrored("claude-code@n1"));
        assert!(!is_mirrored("claude-code"));
        assert_eq!(kind_of("claude-code@n1"), "claude-code");
        assert_eq!(kind_of("claude-code"), "claude-code");
        assert_eq!(kind_of("fake@source@x"), "fake");
    }
}
