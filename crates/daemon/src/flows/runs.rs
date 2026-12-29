//! 运行的读取和取消，以及节点上流程的设置（`flow.runs`、`flow.run_get`、`flow.run_cancel`、`flow.config_get`、
//! `flow.config_set`，docs/spec/daemon.md § 30.10、§ 30.12）。
//!
//! 读的方法任何调用者都能调；取消和改设置只由人调。取消要写清单项的「经过」，所以在清单的锁里做。
//! 执行记录里的 `outputs` / `draft` / `report` 是会话内容：不进日志，不进审计。

use anycon_protocol::*;
use serde_json::json;

use super::rpc::{forbidden_human, internal, invalid};
use super::run_store::flow_run_cancel_on;
use super::store::decode_definition;
use super::validate;
use crate::clients::Caller;
use crate::daemon::Ctx;
use crate::judge::service::local_day_start;
use crate::todo_dispatch::{broadcast_event, compute_activity, event_append_on};

type RpcResult<T> = Result<T, RpcError>;
/// 取消提交的结果：「经过」、要停下的会话、要在别的节点上停下的检查（节点、`check_id`）。
type Cancelled = (TodoEvent, Vec<String>, Vec<(String, String)>);

/// `flow.runs` 一页的条数：缺省和上限。
const RUNS_DEFAULT: u32 = 50;
const RUNS_MAX: u32 = 200;
/// `flow.run_get` 一页执行记录的条数和字节数上限。
const EXECS_MAX: usize = 200;
const EXECS_MAX_BYTES: usize = 1024 * 1024;

pub(super) fn run_not_found() -> RpcError {
    RpcError::new(ErrorCode::NotFound, "flow run not found")
}

pub(super) fn check_run_id(id: &str) -> RpcResult<()> {
    crate::todos::check_id(id).map_err(|_| invalid("id", "format", "id must be a lowercase hyphenated UUID"))
}

/// 今天（本地日）已经派发的次数。
pub(crate) async fn today_dispatches(c: &Ctx) -> RpcResult<u32> {
    let now = c.judge.clock().now();
    let since = local_day_start(now).unwrap_or_else(|| now.saturating_sub(24 * 3600 * 1000));
    c.store.flow_dispatches_since(since).await.map_err(internal)
}

/// `flow.runs`。
pub async fn runs(c: &Ctx, p: FlowRunsParams) -> RpcResult<FlowRunsResult> {
    if let Some(t) = &p.todo_id {
        crate::todos::check_id(t)
            .map_err(|_| invalid("todo_id", "format", "todo_id must be a lowercase hyphenated UUID"))?;
    }
    let limit = p.limit.unwrap_or(RUNS_DEFAULT).clamp(1, RUNS_MAX) as usize;
    let (mut runs, has_more) =
        c.store.flow_runs_page(p.todo_id.as_deref(), p.active_only, p.before_ms, limit).await.map_err(internal)?;
    runs.iter_mut().for_each(|r| c.flows.fill_hold(r));
    Ok(FlowRunsResult { runs, has_more })
}

/// `flow.run_get`：运行、开始时的快照（流程定义和清单项的文字）和执行记录。
pub async fn run_get(c: &Ctx, p: FlowRunGetParams) -> RpcResult<FlowRunGetResult> {
    check_run_id(&p.id)?;
    let detail = c.store.flow_run_detail(&p.id).await.map_err(internal)?.ok_or_else(run_not_found)?;
    let (format, roles, body) = decode_definition(&detail.definition)
        .ok_or_else(|| RpcError::new(ErrorCode::Internal, "the stored flow snapshot cannot be read"))?;
    let mut run = detail.run;
    c.flows.fill_hold(&mut run);
    let mut flow = Flow {
        id: run.flow_id.clone(),
        name: run.flow_name.clone(),
        format,
        builtin: run.flow_id.starts_with(FLOW_BUILTIN_PREFIX),
        roles,
        body,
        created_ms: 0,
        updated_ms: 0,
        bounds: FlowBounds::default(),
        warnings: Vec::new(),
        errors: Vec::new(),
    };
    let check = validate::check(&flow);
    flow.bounds = check.bounds.unwrap_or(FlowBounds { max_dispatches: 0, max_parallel: 1, max_judge_calls: 0 });
    flow.warnings = check.warnings;
    flow.errors = check.errors;
    let (execs, has_more) = c
        .store
        .flow_execs_page(&run.id, p.after_seq.unwrap_or(0), EXECS_MAX, EXECS_MAX_BYTES)
        .await
        .map_err(internal)?;
    let goal = c.store.flow_run_goal(&run.id).await.map_err(internal)?;
    let rework_note = c.store.flow_run_rework_note(&run.id).await.map_err(internal)?;
    Ok(FlowRunGetResult { run, flow, execs, has_more, goal, rework_note })
}

/// `flow.run_cancel`：对任何没结束的运行。
pub async fn run_cancel(c: &Ctx, caller: &Caller, p: FlowRunIdParams) -> RpcResult<FlowRun> {
    if caller.is_mcp() {
        return Err(forbidden_human());
    }
    check_run_id(&p.id)?;
    let first = c.store.flow_run_get(&p.id).await.map_err(internal)?.ok_or_else(run_not_found)?;
    // 取消要写这一项的「经过」：在清单的锁里做，并且拿到锁之后再读一次状态
    let _w = c.store.todo_lock().lock().await;
    let run = c.store.flow_run_get(&first.id).await.map_err(internal)?.ok_or_else(run_not_found)?;
    if matches!(run.status, FlowRunStatus::Done | FlowRunStatus::Cancelled) {
        return Err(invalid("id", "finished", "the flow run has already finished"));
    }
    cancel_locked(c, caller, &run, true).await
}

/// 这一项上的运行里还在跑（`running`）的执行的会话（有会话的），和它们所属的运行 id。删除这一项之前读：运行和执行记录随之删掉，
/// 之后没有执行器会退役它们。
pub(crate) async fn running_sessions_of_todo(c: &Ctx, todo_id: &str) -> Vec<(String, String)> {
    let rows = sqlx::query_as::<_, (String, String)>(
        "SELECT e.session_id, e.run_id FROM flow_execs e JOIN flow_runs r ON r.id = e.run_id \
         WHERE r.todo_id = ? AND e.status = 'running' AND e.session_id IS NOT NULL",
    )
    .bind(todo_id)
    .fetch_all(c.store.pool())
    .await;
    rows.unwrap_or_else(|e| {
        tracing::warn!(error = %e, "cannot list the sessions of a todo's flow runs");
        Vec::new()
    })
}

/// 运行结束之后，会话里的 agent 进程还是运行的吗：往回找最近一个有开启者（`opened_by`）的轮次，开启者是这次运行、或者一个都没有，才是。
/// agent 自己开的轮次（后台任务结束之后）没有开启者，不改变进程是谁的：它是接着前面那一轮的进程在跑；最近的开启者是别人
/// （人在取消之前或之后发的消息）就不是运行的了，不动。不比时间：运行取消之后不会再替这个会话发消息，所以开启者是运行的轮次
/// 一定在取消之前（取消用的是 judge 时钟，轮次的时间是墙钟，两者在测试里可以不一致）。
pub(crate) async fn run_owns_session_process(
    store: &crate::store::Store,
    session_id: &str,
    run_id: &str,
) -> Result<bool, crate::store::StoreError> {
    Ok(store.latest_turn_opener(session_id).await?.is_none_or(|opener| opener.as_deref() == Some(run_id)))
}

/// 在后台删掉这些运行（id, 项目）的起点引用（删除这一项之后：运行记录没了，引用维护找不到它们）。只删起点引用：
/// 车道 worktree 还在时，同一前缀下存下的引用要照 § 30.8、§ 30.21 留着。尽力而为，不在清单锁里跑 git。
pub(crate) fn unpin_detached(c: &Ctx, runs: Vec<(String, String)>) {
    for (run_id, project) in runs {
        let Ok(dir) = c.workspace.project_path(&project) else { continue };
        let git = c.worktrees.git().clone();
        tokio::spawn(async move {
            if let Err(e) = super::git::unpin_start(&git, &dir, &run_id).await {
                tracing::warn!(run = %run_id, kind = ?e.kind, "cannot delete the start ref of a deleted flow run");
            }
        });
    }
}

/// 在后台退役这些会话（会话, 运行）的进程（删除这一项之后：没有运行了，没有执行器会做这件事）。取消的 turn 收尾要一会儿，所以重试几次，
/// 每次之前都按 [`run_owns_session_process`] 再看一眼（人可能在这当中接手了）；不 await，不在清单锁里等进程。
pub(crate) fn retire_detached(c: &Ctx, sessions: Vec<(String, String)>) {
    use crate::sessions::{RetireOutcome, RetireSkip};
    for (sid, run_id) in sessions {
        let sessions = c.sessions.clone();
        tokio::spawn(async move {
            for _ in 0..40 {
                match run_owns_session_process(sessions.store(), &sid, &run_id).await {
                    Ok(true) => {}
                    _ => break,
                }
                match sessions.retire_agent(&sid, true).await {
                    RetireOutcome::Skipped(RetireSkip::TurnRunning | RetireSkip::InterjectionInFlight) => {
                        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
                    }
                    _ => break,
                }
            }
        });
    }
}

/// 关闭 / 删除一项之前核对调用方给的条件（`if_active_run`，§ 30.11）：没给，或者没有没结束的运行，或者没结束的那次就是
/// 条件里的 `run_id`，通过。调用方持清单锁，并且在同一次持锁里接着取消和写入：`flow.start` 写运行时也持这把锁，插不进来。
pub(crate) async fn check_active_locked(c: &Ctx, todo_id: &str, cond: Option<&TodoRunCondition>) -> RpcResult<()> {
    let Some(cond) = cond else { return Ok(()) };
    let Some(active) = c.store.flow_run_active_for(todo_id).await.map_err(internal)? else { return Ok(()) };
    if cond.run_id.as_deref() == Some(active.id.as_str()) {
        return Ok(());
    }
    let mut e = invalid("if_active_run", "run_active", "this todo has a flow run that has not finished");
    if let Some(d) = e.data.as_mut() {
        d.run_id = Some(active.id);
    }
    Err(e)
}

/// 这一项上没结束的运行（有的话）先取消：关闭这一项之前用（§ 30.11）。调用方持清单锁。
pub(crate) async fn cancel_active_locked(c: &Ctx, caller: &Caller, todo_id: &str) -> RpcResult<()> {
    if let Some(run) = c.store.flow_run_active_for(todo_id).await.map_err(internal)? {
        match cancel_locked(c, caller, &run, false).await {
            Ok(_) => {}
            // 读到时还没结束、取消时已经结束了：要的结果（没有没结束的运行）已经有了，关闭或删除照常进行
            Err(e) if e.data.as_ref().and_then(|d| d.reason.as_deref()) == Some("finished") => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

/// 取消一次没结束的运行：没结束的执行记为 `failed`（`error.code = "cancelled"`），运行 `cancelled`，「经过」记 `flow_finished`，
/// 在同一个事务里。调用方持清单锁。`notify_todo`：这一项的 `activity` 变了就发 `todo.changed`（关闭这一项时由关闭自己发）。
pub(crate) async fn cancel_locked(c: &Ctx, caller: &Caller, run: &FlowRun, notify_todo: bool) -> RpcResult<FlowRun> {
    let before = if notify_todo { activity_of(c, &run.todo_id).await } else { None };
    let now = c.judge.clock().now();
    // 远程检查的代数记在这上面（改它的写都持清单锁）
    let overrides = c.store.flow_run_overrides(&run.id).await.ok().flatten().unwrap_or_default();
    let committed: Result<Option<Cancelled>, crate::store::StoreError> = async {
        // 先取得写事务，避免会话事件落库后，读快照升级写事务遇到 SQLITE_BUSY_SNAPSHOT。
        let mut tx = c.store.pool().begin_with("BEGIN IMMEDIATE").await?;
        // 所有在跑执行的会话：提交之后逐个取消 turn（取消之后执行记录就是 `failed`，之后读不到了）
        let session: Vec<String> = sqlx::query(
            "SELECT session_id FROM flow_execs WHERE run_id = ? AND status = 'running' AND session_id IS NOT NULL",
        )
        .bind(&run.id)
        .fetch_all(&mut *tx)
        .await?
        .iter()
        .map(|r| sqlx::Row::get(r, 0))
        .collect();
        // 放在别的节点上、还没结束的检查：提交之后让那边停下（§ 30.22）
        let remote: Vec<(u64, u32, String)> = sqlx::query(
            "SELECT seq, attempt, remote_node FROM flow_execs \
             WHERE run_id = ? AND status = 'running' AND remote_node IS NOT NULL",
        )
        .bind(&run.id)
        .fetch_all(&mut *tx)
        .await?
        .iter()
        .map(|r| (sqlx::Row::get::<i64, _>(r, 0) as u64, sqlx::Row::get::<i64, _>(r, 1) as u32, sqlx::Row::get(r, 2)))
        .collect();
        let checks: Vec<(String, String)> = remote
            .into_iter()
            .map(|(seq, attempt, node)| {
                let generation = overrides.closeouts.get(&seq).map_or(0, |v| v.check_gen);
                (node, super::engine::check_id_gen(&run.id, seq, attempt, generation))
            })
            .collect();
        let Some(dispatches) = flow_run_cancel_on(&mut tx, &run.id, now).await? else { return Ok(None) };
        let ev = event_append_on(
            &mut tx,
            &run.todo_id,
            now,
            TodoEventData::FlowFinished { run_id: run.id.clone(), outcome: FlowRunOutcome::Cancelled, dispatches },
        )
        .await?;
        tx.commit().await?;
        Ok(Some((ev, session, checks)))
    }
    .await;
    // 取消的那一刻运行已经结束了（别的取消先到）：什么也没改
    let Some((ev, session, checks)) = committed.map_err(internal)? else {
        return Err(invalid("id", "finished", "the flow run has already finished"));
    };
    c.flows.tasks.remove_run(&run.id);
    for (node, check_id) in checks {
        super::remote::cancel(c, &node, &check_id);
    }
    // 仍在清单锁里：让在跑的 turn 停下（会话被删了不算错），再叫醒这次运行。约定：运行已经是 `cancelled`，
    // 调度器退役取消那一刻运行拥有的会话进程，并安排合并现场的保存和恢复，不提交、不启动新的步骤。
    // 这个唤醒不依赖会话自己的状态变化信号（会话已被删、或 turn 早已结束时后者不会来）。
    for sid in session {
        if let Err(e) = c.sessions.cancel(&sid).await {
            let code = e.data.as_ref().map(|d| d.code);
            if code != Some(ErrorCode::NotFound) {
                tracing::warn!(run = %run.id, code = ?code, "cannot cancel the turn of a cancelled flow run");
            }
        }
    }
    // 取消让在跑的会话数变少（名额从库里数，会话状态的变化管不到这个写）
    c.sessions.flow_signal().capacity_changed();
    c.sessions.flow_signal().wake(&run.id);
    c.audit.record(caller, "flow.cancel", Some(&run.id), json!({})).await;
    let cancelled = c.store.flow_run_get(&run.id).await.map_err(internal)?.ok_or_else(run_not_found)?;
    c.clients.broadcast(methods::FLOW_RUN_CHANGED, FlowRunChanged { run: cancelled.clone() });
    broadcast_event(&c.clients, &run.todo_id, ev);
    if notify_todo {
        if let Ok(Some(mut todo)) = c.store.todo_get(&run.todo_id).await {
            todo.activity = compute_activity(&c.sessions, &todo).await;
            if todo.activity != before {
                c.sessions.todo_signal().note_sent(&todo.id, todo.activity);
                crate::todos::notify_changed(
                    &c.clients,
                    TodoChanged { id: todo.id.clone(), todo: Some(todo), deleted: false },
                );
            }
        }
    }
    super::exec::cancel::queue(c, &cancelled).await;
    Ok(cancelled)
}

async fn activity_of(c: &Ctx, todo_id: &str) -> Option<TodoActivity> {
    let todo = c.store.todo_get(todo_id).await.ok().flatten()?;
    compute_activity(&c.sessions, &todo).await
}

/// `flow.config_get`。
pub async fn config_get(c: &Ctx) -> RpcResult<FlowConfigGetResult> {
    let config = c.store.flow_config_get().await.map_err(internal)?;
    let dispatches = today_dispatches(c).await?;
    let active_sessions = c.store.flow_active_sessions().await.map_err(internal)?;
    Ok(FlowConfigGetResult { config, today: FlowToday { dispatches }, active_sessions })
}

/// `flow.config_set`：只写给了的键。
pub async fn config_set(c: &Ctx, caller: &Caller, p: FlowConfigSetParams) -> RpcResult<FlowConfigGetResult> {
    if caller.is_mcp() {
        return Err(forbidden_human());
    }
    if p.daily_dispatches.is_some_and(|v| !(1..=1000).contains(&v)) {
        return Err(invalid("daily_dispatches", "range", "daily_dispatches must be 1-1000"));
    }
    let max_sessions_cap = (c.config.get().sessions.max_concurrent as u32).saturating_sub(1).max(1);
    if p.max_sessions.is_some_and(|v| !(1..=max_sessions_cap).contains(&v)) {
        return Err(invalid(
            "max_sessions",
            "range",
            "max_sessions must be at least 1 and at most sessions.max_concurrent - 1",
        ));
    }
    let _w = c.store.flow_lock().lock().await;
    let old = c.store.flow_config_get().await.map_err(internal)?;
    let mut new = old;
    let (mut was, mut now) = (serde_json::Map::new(), serde_json::Map::new());
    if let Some(v) = p.paused.filter(|v| *v != old.paused) {
        new.paused = v;
        was.insert("paused".into(), json!(old.paused));
        now.insert("paused".into(), json!(v));
    }
    if let Some(v) = p.daily_dispatches.filter(|v| *v != old.daily_dispatches) {
        new.daily_dispatches = v;
        was.insert("daily_dispatches".into(), json!(old.daily_dispatches));
        now.insert("daily_dispatches".into(), json!(v));
    }
    if let Some(v) = p.max_sessions.filter(|v| *v != old.max_sessions) {
        new.max_sessions = v;
        was.insert("max_sessions".into(), json!(old.max_sessions));
        now.insert("max_sessions".into(), json!(v));
    }
    if new != old {
        c.store.flow_config_put(&new).await.map_err(internal)?;
        c.audit.record(caller, "flow.config", None, json!({ "old": was, "new": now })).await;
        c.clients.broadcast(methods::FLOW_CONFIG_CHANGED, FlowConfigChanged { config: new });
        // 暂停开关和名额上限都会改变「等」的运行能不能往下走
        c.flows.wake_held();
    }
    drop(_w);
    config_get(c).await
}
