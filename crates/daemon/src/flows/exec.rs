//! 一次运行的一次调度（docs/spec/daemon.md § 30.7「每个事件之后做两件事」、§ 30.8、§ 30.9 进入 `gate`、§ 30.10 暂停）：
//! [`pass`] 从库里读出运行、快照和执行记录，逐条把 `running` 的执行收尾（[`settle`]），再在运行是 `running` 时
//! 按 `engine::plan` 返回的车道动作往下走（[`start_step`] / [`enter_gate`] / [`pause_run`] / [`finish_run`]），返回下一次什么时候再来（[`Next`]）。
//!
//! 只有 [`pass`]、[`RunCache`]、[`Next`] 是和调度器（[`super::sched`]）之间的约定。
//!
//! **同一次运行同一时刻只有一个 pass**（调度器保证），所以 pass 可以先在锁外读、算、跑 git，再进锁写；进锁之后用有条件的写
//! （`run_store` 的 `*_on`）挡住这当中人做的事（取消、关闭、删除这一项、暂停、恢复和答复 `gate`）。
//!
//! 锁和顺序：
//! - 清单锁 → worktree 名字分配锁 → 会话锁 → 叶子锁。pass 自己不持任何锁进入下一步：每个写函数自己取清单锁，写完就放。
//! - git、文件系统（[`super::git`]、[`super::worktree::ensure_run_worktree`]）不在清单锁、会话锁里做。
//!   `Committing` 是逻辑锁：占着它的时候可以等清单锁（别人只会退开、排队，不会等它）；用 [`GitGuard`] 占，提前返回、panic 都会放开。
//! - 不在持清单锁或会话锁时 await `Sessions::retire_agent`（最坏两个 `SHUTDOWN_TIMEOUT`），也不 await `twin::human_reserve_reached`
//!   （它依次等每个会话的锁）。
//! - `Sessions::create_for_flow`、`Sessions::cancel`、`Sessions::send(Caller::flow(run_id), …)` 在清单锁里调用（清单 → 会话）。
//!   这要求 `send` 对运行自己发的消息不再取清单锁：`twin::taken_over` 对不是 Twin 会话的直接返回；流程自己的「人接手」检查也必须对
//!   `caller.is_flow()` 先返回。
//! - 一条执行 `running → ok / failed` 的写在 `Sessions::flow_locked(会话)` 里做（清单锁 → 会话锁），并且锁里看到 `busy`、或者最新的一轮
//!   不是收尾时看到的那一轮就不写：人的 `send` 在同一把锁里读「当前执行」，这样两者排成先后（sessions.rs `flow_guard` 的说明）。
//! - 运行状态的写：锁外做完 git → 清单锁 → 有条件的写，和「经过」事件同一个事务 → 提交 → 广播（`flow.run_changed`、`flow.run_exec`、
//!   `todo.event`）、审计、`notice::announce`，只在自己的写成功时做。每次运行状态变了都 `todo_signal().mark_dirty(todo_id)`；
//!   每次让在跑的会话数变少的写（执行结束、进 `gate`、暂停、结束、取消）之后都 `flow_signal().capacity_changed()`：名额从库里数，
//!   会话状态的变化管不到这些。
//! - 时间一律取 `c.judge.clock().now()`（测试能拨）。
//!
//! 日志和审计只带 `run_id`、`seq` 和错误码；输出、报告、git 的输出是用户内容，不进日志。

use std::collections::BTreeMap;
use std::sync::Arc;

use anycon_protocol::{
    methods, AgentStatus, ConfigOptionKind, ErrorCode, Flow, FlowAt, FlowChanges, FlowExec, FlowExecStatus,
    FlowGateForm, FlowGoal, FlowHold, FlowNode, FlowOutput, FlowPause, FlowPauseReason, FlowReport, FlowRun,
    FlowRunChanged, FlowRunExec, FlowRunOutcome, FlowRunStatus, RpcError, SessionCreateParams, SessionDeleteParams,
    SessionSendParams, SessionSettings, TodoEvent, TodoEventData, WorktreeDisposal, FLOW_BUILTIN_PREFIX,
};
use serde_json::{json, Value};
use sqlx::Row;

pub(super) mod cancel;
pub(super) mod parallel;
use parallel::{fork_lanes, lane_done, merge_lane, recover_merge};

use super::collect::{self, AwayKind, Outcome, Seen};
use super::compose::{self, ComposeInput, InputContext, ItemContext};
use super::control;
use super::engine::{self, Overrides, Plan, ResumeCloseout};
use super::git;
use super::notice::{self, Wait};
use super::output::OutputProblem;
use super::run_store::{
    flow_exec_bump_limit_hits_on, flow_exec_clear_reprompted_on, flow_exec_finish_on, flow_exec_insert_on,
    flow_exec_set_reprompted_on, flow_exec_set_session_on, flow_run_bump_dispatches_on, flow_run_pause_on,
    flow_run_replace_pause_on, flow_run_set_overrides_on, flow_run_set_pause_detail_on, flow_run_set_status_on,
    run_unfinished, ExecFinish, ExecRow, FlowExecKind,
};
use super::sched::{without_probe_time, AgentWait};
use super::start::is_mirrored;
use super::store::decode_definition;
use super::worktree::{ensure_run_worktree, ensure_worktree, WtProblemKind};
use crate::clients::Caller;
use crate::daemon::Ctx;
use crate::sessions::{FlowLink, RetireOutcome, RetireSkip, WtBusy, WtCell};
use crate::store::StoreError;
use crate::todo_dispatch::{broadcast_event, event_append_on, OPTION_NO_PUSH};

/// 一次运行在这个进程里、两次 pass 之间要记住的东西。只在内存里：daemon 重启之后从 [`RunCache::new`] 重新开始
/// （§ 30.8「卡住」：计时只在内存里，重启后重新起算）。调度器在 pass 之间替它保管，pass 拿到的是独占的 `&mut`。
/// 实现时可以加字段（比如进程退出没确认的次数、worktree 忙的退避）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RunCache {
    /// 卡住计时的起点（judge 时钟的毫秒）：执行器第一次在这个进程里看到这次运行时设成「现在」。
    /// 人恢复运行时要重设（从 `stuck` 恢复而 turn 还在跑时，2 小时从头算，不然 5 分钟之后又被判成卡住）。
    pub stuck_base_ms: u64,
    /// 上一次做卡住检查的时刻（每 `FlowTimings::stuck_check_ms` 检查一次）。
    pub stuck_checked_ms: Option<u64>,
    /// 每条执行各自的卡住计时；一次恢复只重设相关执行。
    pub executions: BTreeMap<u64, Box<RunCache>>,
}

impl RunCache {
    /// 这次运行在这个进程里第一次被调度：卡住计时从 `now_ms`（judge 时钟）起算。
    pub fn new(now_ms: u64) -> Self {
        RunCache { stuck_base_ms: now_ms, stuck_checked_ms: None, executions: BTreeMap::new() }
    }
}

/// 一次 pass 之后调度器做什么。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Next {
    /// 运行已经结束（`done` / `cancelled`）或不存在了：调度器丢掉这次运行的执行器和缓存。之后再有信号会从头建一个
    /// （pass 读到运行已经结束，再返回 `Exit`）。
    Exit,
    /// 等下一个事件。`at_ms`（judge 时钟）给了就在那个时刻再做一次 pass（限额的自动恢复时间、卡住检查、稍后再试）；
    /// `None` 只等信号（会话状态变了、worktree 空出来了、人做了什么）。调度器另有 30 秒的兜底，只对 `hold` 有值的运行。
    ///
    /// `hold` 是运行此刻 `running` 却没往下走的原因（§ 30.7 启动前检查的第 1、2、4 条，`FlowRun.hold`）。调度器记下它：`flow.run_get`、
    /// `flow.runs` 由完整快照填 hold，pass 更新并广播变化；`Capacity` 的运行在 `FlowSignal::capacity_changed`
    /// 之后被叫醒（调度器负责 `raise_held` / `lower_held`）。运行不是 `running` 时必须是 `None`。
    Idle { at_ms: Option<u64>, hold: Option<FlowHold> },
}

/// 一次 pass 里最多重新读几次库（收尾、启动之后重新看一眼，防止来回）。
const MAX_ROUNDS: usize = 16;
/// 空分支也要逐条落库。单独限制记录的数量，让大批条目能一次走完，同时给其他运行让出机会。
const MAX_CHOICE_RECORDS: usize = 4096;
/// 一次运行存下的输出和报告合计的上限（字节）：超过就不再派发，暂停 `error`（`detail = "too_large"`）。
pub const MAX_STORED_BYTES: u64 = 64 * 1024 * 1024;
/// 进程退出没有确认（`RetireOutcome::Unconfirmed`）时暂停 `stuck` 的 `detail`。
pub const AGENT_EXIT_UNCONFIRMED: &str = "agent_exit_unconfirmed";

type Conn = sqlx::SqliteConnection;

/// 测试钩子：在 `name` 这个位置停到测试放行（`FlowHooks::gates`，一次性）。生产里什么都不做。
#[cfg(any(test, feature = "testing"))]
async fn gate_point(c: &Ctx, name: &str) {
    let gate = c.flows.hooks.gates.lock().unwrap_or_else(|e| e.into_inner()).remove(name);
    if let Some(g) = gate {
        g.entered.notify_one();
        if tokio::time::timeout(std::time::Duration::from_secs(30), g.release.notified()).await.is_err() {
            panic!("test gate {name} was never released");
        }
    }
}

#[cfg(not(any(test, feature = "testing")))]
async fn gate_point(_c: &Ctx, _name: &str) {}

fn now(c: &Ctx) -> u64 {
    c.judge.clock().now()
}

fn min_opt(a: Option<u64>, b: Option<u64>) -> Option<u64> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    }
}

/// 运行不再需要任何自动恢复、它的车道不再等什么。
fn forget_waits(c: &Ctx, run_id: &str) {
    c.flows.set_agent_wait(run_id, None);
    c.flows.set_lane_holds(run_id, Vec::new());
    c.flows.remote.set_wait(run_id, None);
    c.flows.remote.forget_run(run_id);
}

/// 一次调度（§ 30.7）。调度器在没有别的 pass 在跑这次运行时调用它；pass 内部的错误（读写库失败、会话那边的意外）自己处理：
/// 记一条只带 `run_id`、`seq` 和错误码的警告，返回 `Idle { at_ms: Some(现在 + FlowTimings::retry_ms) }`，不 panic。
///
/// 按顺序：
/// 1. 每次循环先看 `shutdown_tx`：daemon 在关停就直接返回 `Idle { at_ms: None, hold: None }`，不开始新的 git、不开会话。
/// 2. [`load`]：运行不存在或已经 `done` → `Exit`；`cancelled` → 安排合并现场的保存和恢复，退役运行拥有的会话进程，再 `Exit`。
///    快照解析不出来 → 暂停 `error`（`detail = "snapshot"`）。
/// 3. 对每条 `running` 执行做 [`settle`]，一条等待不挡住别的；改了库就重新读（最多 [`MAX_ROUNDS`] 次）。
/// 4. 运行是 `running` → 按书写顺序处理 `engine::plan` 的各车道动作：`Start` → [`start_step`]；`Gate` → [`enter_gate`]；`Pause` → [`pause_run`]；
///    `Done` → [`finish_run`]；`Cancel` → 和 `flow.run_cancel` 一样取消（操作者是运行自己）；`Busy` → 等。
/// 5. 运行是 `waiting` / `paused`：收尾里不需要发消息、不需要开会话的部分已经在第 3 步做了；带 `resume_at_ms` 的限额暂停返回
///    `at_ms = resume_at_ms`；到点后用人的恢复所用的事务恢复，并重新读库。
pub async fn pass(c: &Arc<Ctx>, run_id: &str, cache: &mut RunCache) -> Next {
    let retry = |c: &Ctx| Next::Idle { at_ms: Some(now(c) + c.flows.timings().retry_ms), hold: None };
    let mut rounds = 0;
    let mut choices = 0;
    'reload: while rounds < MAX_ROUNDS {
        rounds += 1;
        if *c.shutdown_tx.borrow() {
            return Next::Idle { at_ms: None, hold: None };
        }
        let l = match load(c, run_id).await {
            Ok(Load::Run(l)) => *l,
            Ok(Load::Missing) => {
                forget_waits(c, run_id);
                return Next::Exit;
            }
            Ok(Load::Snapshot(run)) => {
                if run.status == FlowRunStatus::Running {
                    let pause = FlowPause {
                        reason: FlowPauseReason::Error,
                        node: None,
                        seq: None,
                        resume_at_ms: None,
                        detail: Some("snapshot".into()),
                    };
                    pause_run(c, &run, pause, None).await;
                }
                return if matches!(run.status, FlowRunStatus::Done | FlowRunStatus::Cancelled) {
                    Next::Exit
                } else {
                    Next::Idle { at_ms: None, hold: None }
                };
            }
            Err(e) => {
                tracing::warn!(run = %run_id, error = %e, "cannot read a flow run");
                return retry(c);
            }
        };
        cache
            .executions
            .retain(|seq, _| l.execs.iter().any(|e| e.exec.seq == *seq && e.exec.status == FlowExecStatus::Running));
        match l.run.status {
            FlowRunStatus::Done => {
                if !l.overrides.refs_cleaned {
                    cleanup_run_refs(c, &l.run).await;
                }
                forget_waits(c, run_id);
                return Next::Exit;
            }
            FlowRunStatus::Cancelled => {
                let maintenance = cancel::queue(c, &l.run).await;
                if maintenance == cancel::Maintenance::Complete && !l.overrides.refs_cleaned {
                    cleanup_run_refs(c, &l.run).await;
                }
                forget_waits(c, run_id);
                let retired = retire_cancelled(c, &l).await;
                return if maintenance == cancel::Maintenance::Retry { retry(c) } else { retired };
            }
            _ => {}
        }
        if sync_agent_wait(c, &l).await || sync_node_wait(c, &l).await {
            continue;
        }
        let timer = auto_resume_at(&l.run);
        if timer.is_some_and(|at| at <= now(c)) {
            match control::resume_due(c, &l.run).await {
                Ok(true) => continue,
                Ok(false) => return retry(c),
                Err(e) => {
                    tracing::warn!(run = %run_id, code = ?e.stable_code(), "cannot resume a timed flow pause");
                    return retry(c);
                }
            }
        }
        let mut wake_at = timer;
        for row in l.execs.iter().filter(|e| e.exec.status == FlowExecStatus::Running) {
            let base = cache.stuck_base_ms.max(row.exec.started_ms);
            let local = cache.executions.entry(row.exec.seq).or_insert_with(|| Box::new(RunCache::new(base)));
            match settle(c, &l, row, local).await {
                Settled::Changed => continue 'reload,
                Settled::Wait { at_ms } => wake_at = min_opt(wake_at, at_ms),
            }
        }
        // 暂停不启动、不合并；已经收尾的车道仍然记成 done。
        if l.run.status == FlowRunStatus::Paused {
            for action in engine::plan(&l.flow, &l.exec_list(), &l.overrides, &l.lanes) {
                if let Plan::LaneDone { no } = action.plan {
                    match lane_done(c, &l, no).await {
                        Started::Started | Started::Gone => continue 'reload,
                        _ => return retry(c),
                    }
                }
            }
        }
        if l.run.status != FlowRunStatus::Running {
            c.flows.set_lane_holds(run_id, Vec::new());
            return Next::Idle { at_ms: wake_at, hold: None };
        }
        let mut holds = Vec::new();
        let mut first_hold = None;
        let mut actions = engine::plan(&l.flow, &l.exec_list(), &l.overrides, &l.lanes);
        // 已知失败先暂停整个运行，别的车道此刻不能再启动或合并。
        if let Some(i) = actions.iter().position(|a| matches!(a.plan, Plan::Pause { .. } | Plan::Cancel)) {
            actions = vec![actions.remove(i)];
        }
        for action in actions {
            let result = match action.plan {
                Plan::Start { node, at, attempt, retry_of }
                | Plan::Check { node, at, attempt, retry_of }
                | Plan::Judge { node, at, attempt, retry_of } => {
                    start_step_in_lane(c, &l, &node, &at, attempt, retry_of, action.lane).await
                }
                Plan::Fork { node, at, indices, map } => {
                    fork_lanes(c, &l, action.lane, &node, &at, &indices, map).await
                }
                Plan::LaneDone { no } => lane_done(c, &l, no).await,
                Plan::Merge { no } => merge_lane(c, &l, no).await,
                Plan::Resolve { seq } => match l.execs.iter().find(|r| r.exec.seq == seq) {
                    Some(row) => parallel::open_resolver(c, &l, row).await,
                    None => Started::Gone,
                },
                Plan::Choice { node, at, branch } => {
                    if choices >= MAX_CHOICE_RECORDS {
                        return retry(c);
                    }
                    match record_choice(c, &l.run, &node, &at, branch, action.lane).await {
                        Ok(true) => {
                            choices += 1;
                            rounds -= 1;
                            Started::Started
                        }
                        Ok(false) => Started::Gone,
                        Err(_) => return retry(c),
                    }
                }
                Plan::Gate { node, at, form, draft } => {
                    enter_gate(c, &l, &node, &at, form, draft).await;
                    Started::Started
                }
                Plan::Pause { reason, node, at, detail } => {
                    let seq = node.as_deref().and_then(|n| {
                        l.execs
                            .iter()
                            .filter(|e| {
                                (e.exec.node == n && e.exec.at == at
                                    || matches!(reason, FlowPauseReason::LoopMax | FlowPauseReason::NoProgress)
                                        && e.exec.at.starts_with(&at)
                                        && e.exec.at.get(at.len()).is_some_and(|a| a.node == n))
                                    && (e.exec.lane == action.lane
                                        || e.exec.merge.as_ref().is_some_and(|m| Some(m.lane) == action.lane))
                            })
                            .map(|e| e.exec.seq)
                            .max()
                    });
                    pause_run(c, &l.run, FlowPause { reason, node, seq, resume_at_ms: None, detail }, None).await;
                    Started::Paused
                }
                Plan::Cancel => {
                    cancel_run(c, &l.run).await;
                    Started::Paused
                }
                Plan::Done => {
                    finish_run(c, &l).await;
                    Started::Started
                }
                Plan::Busy | Plan::Actions(_) => continue,
            };
            match result {
                Started::Started | Started::Paused | Started::Gone | Started::Background => continue 'reload,
                Started::Held(h) => {
                    first_hold.get_or_insert(h);
                    holds.push((action.lane, h));
                    if h == FlowHold::Judge {
                        wake_at = min_opt(wake_at, Some(now(c) + 15_000));
                    }
                }
                Started::Retry { at_ms } => wake_at = min_opt(wake_at, Some(at_ms)),
                Started::Crashed => return Next::Idle { at_ms: None, hold: None },
            }
        }
        if c.flows.set_lane_holds(run_id, holds) {
            let _lock = c.store.todo_lock().lock().await;
            announce_run(c, run_id, false).await;
        }
        return Next::Idle { at_ms: wake_at, hold: first_hold };
    }
    retry(c)
}

/// 分支不是启动一步，不查名额和派发上限。写成功才广播（§ 30.17）。
async fn record_choice(
    c: &Ctx,
    run: &FlowRun,
    node: &str,
    at: &[FlowAt],
    branch: u32,
    lane: Option<u32>,
) -> Result<bool, StoreError> {
    let _lock = c.store.todo_lock().lock().await;
    let mut tx = c.store.pool().begin().await?;
    let won = super::run_store::flow_choice_on(&mut tx, run, node, at, branch, now(c), lane).await?;
    if won {
        tx.commit().await?;
        announce_exec(c, &run.id, run.last_seq + 1).await;
    }
    Ok(won)
}

/// daemon 到点自己恢复这次暂停的时刻：带 `resume_at_ms` 的限额暂停，和 agent 不可用、节点不可用的暂停（被拒绝之后按间隔
/// 再试）。重启后从库里据此重设定时（§ 30.8、§ 30.16、§ 30.22），清单项的 `activity` 也按它判断（§ 30.11）。
pub(crate) fn auto_resume_at(run: &FlowRun) -> Option<u64> {
    if run.status != FlowRunStatus::Paused {
        return None;
    }
    run.pause
        .as_ref()
        .filter(|p| {
            matches!(
                p.reason,
                FlowPauseReason::UsageLimit | FlowPauseReason::AgentUnavailable | FlowPauseReason::NodeUnavailable
            )
        })?
        .resume_at_ms
}

/// 一步的角色用的 agent id。
fn role_agent<'a>(l: &'a Loaded, node: &str) -> Option<&'a str> {
    agent_def(&l.flow.body, node).and_then(|d| l.run.roles.get(d.role)).map(|r| r.agent.as_str())
}

/// 这个 agent 此刻是 ready 的。
fn agent_ready(c: &Ctx, agent: &str) -> bool {
    c.agents.info(agent).is_some_and(|i| i.status == AgentStatus::Ready)
}

/// 运行因为镜像 agent 不可用暂停着时，这次暂停在等什么（§ 30.16「自己恢复」）。
fn agent_wait_of(c: &Ctx, l: &Loaded) -> Option<AgentWait> {
    if l.run.status != FlowRunStatus::Paused {
        return None;
    }
    let pause = l.run.pause.as_ref().filter(|p| p.reason == FlowPauseReason::AgentUnavailable)?;
    let kind = AwayKind::parse(pause.detail.as_deref()?)?;
    let agent = match pause.seq.and_then(|seq| l.execs.iter().find(|e| e.exec.seq == seq)) {
        Some(row) => role_agent_exec(l, &row.exec)?,
        None => role_agent(l, pause.node.as_deref()?)?,
    };
    Some(AgentWait {
        agent: agent.to_string(),
        kind,
        pause: pause.clone(),
        // 拒绝暂停写下之前读到的信息优先（重启之后没有，用现在的）
        baseline: match (kind, c.flows.take_refused_baseline(&l.run.id)) {
            (AwayKind::Refused, Some(noted)) => noted,
            _ => c.agents.info(agent).map(|i| without_probe_time(&i)),
        },
    })
}

/// 登记或撤掉这次运行在等的镜像 agent（agent 注册表宣布变化时据此恢复，见 `sched`）。登记时这个 agent 已经回来了（`not_ready`、
/// `offline`）就马上恢复：暂停写下和登记之间 agent 的变化不会再有第二次通知。返回恢复了运行没有（要重新读）。
/// 没有运行在等、这次运行也没有这样的暂停时只读一个计数。
async fn sync_agent_wait(c: &Arc<Ctx>, l: &Loaded) -> bool {
    let wait = agent_wait_of(c, l);
    if wait.is_none() && c.flows.agent_waiting() == 0 {
        return false;
    }
    let Some(wait) = wait else {
        c.flows.set_agent_wait(&l.run.id, None);
        return false;
    };
    c.flows.set_agent_wait(&l.run.id, Some(wait.clone()));
    let wait = c.flows.agent_wait_of(&l.run.id).unwrap_or(wait);
    if !wait.is_due(c.agents.info(&wait.agent).as_deref()) {
        return false;
    }
    match control::resume_agent_due(c, &l.run.id, &wait).await {
        Ok(resumed) => resumed,
        Err(e) => {
            tracing::warn!(run = %l.run.id, code = ?e.stable_code(), "cannot resume a flow run whose agent is back");
            false
        }
    }
}

/// 运行因为执行检查的节点不在线暂停着时，登记它在等哪个节点（连接变化时据此叫醒，见 `sched`）；节点已经回来了就
/// 马上恢复：暂停写下和登记之间的变化不会再有第二次通知。返回恢复了运行没有。
async fn sync_node_wait(c: &Arc<Ctx>, l: &Loaded) -> bool {
    let wait = l.run.pause.as_ref().filter(|p| {
        l.run.status == FlowRunStatus::Paused
            && p.reason == FlowPauseReason::NodeUnavailable
            && p.detail.as_deref() == Some(NODE_OFFLINE)
    });
    let wait = wait.and_then(|pause| {
        let row = l.execs.iter().find(|e| Some(e.exec.seq) == pause.seq)?;
        Some(super::remote::NodeWait { node: row.exec.remote_node.clone()?, pause: pause.clone() })
    });
    let Some(wait) = wait else {
        if c.flows.remote.waiting() > 0 {
            c.flows.remote.set_wait(&l.run.id, None);
        }
        return false;
    };
    c.flows.remote.set_wait(&l.run.id, Some(wait.clone()));
    if !c.mirror_links.node_online(c, &wait.node) {
        return false;
    }
    match control::resume_node_due(c, &l.run.id, &wait).await {
        Ok(resumed) => resumed,
        Err(e) => {
            tracing::warn!(run = %l.run.id, code = ?e.stable_code(), "cannot resume a flow run whose node is back");
            false
        }
    }
}

/// 一次 pass 读到的运行。
#[derive(Debug, Clone)]
pub struct Loaded {
    pub run: FlowRun,
    /// 开始时的快照（`flows::store::decode_definition` 解出来，`id` / `name` 取自运行），`engine::plan` 和消息组装只看它。
    pub flow: Flow,
    pub overrides: Overrides,
    /// 全部执行，`seq` 升序（`Store::flow_execs_all`）。
    pub execs: Vec<ExecRow>,
    /// 运行开始时的提交（`flow_runs.base_sha`，消息里「This run's branch started at commit」）。
    pub base_sha: String,
    pub lanes: Vec<super::run_store::LaneRow>,
    /// 开始时清单项的标题和正文；升级前开始的运行没有。读法见 [`Loaded::goal_text`]。
    pub goal: Option<FlowGoal>,
    /// 返工运行里人写的要改什么；总目标去到的每个地方它都跟着。
    pub rework_note: Option<String>,
}

impl Loaded {
    /// 线路上的执行记录（`engine` 的函数吃这个）。
    pub fn exec_list(&self) -> Vec<FlowExec> {
        self.execs.iter().map(|e| e.exec.clone()).collect()
    }

    /// 这次运行用的清单项标题和正文：开始时记下的那一份，没记下的用 `todo` 现在的。运行里要清单项文字的地方都经这里。
    pub(super) fn goal_text<'a>(&'a self, todo: &'a anycon_protocol::Todo) -> (&'a str, &'a str) {
        match &self.goal {
            Some(g) => (&g.title, &g.body),
            None => (&todo.title, &todo.body),
        }
    }
}

/// [`load`] 的结果。
#[derive(Debug, Clone)]
pub enum Load {
    /// 运行不存在（连同这一项被删掉了）。
    Missing,
    /// 运行在，快照解析不出来。
    Snapshot(Box<FlowRun>),
    Run(Box<Loaded>),
}

/// 读一次运行（不取锁）。
pub async fn load(c: &Ctx, run_id: &str) -> Result<Load, StoreError> {
    let Some(run) = c.store.flow_run_get(run_id).await? else { return Ok(Load::Missing) };
    let Some(def) = c.store.flow_run_definition(run_id).await? else { return Ok(Load::Missing) };
    let Some((format, roles, body)) = decode_definition(&def) else { return Ok(Load::Snapshot(Box::new(run))) };
    // 终态不再使用恢复覆盖；损坏的覆盖不能挡住取消之后退役会话进程。
    let overrides = if matches!(run.status, FlowRunStatus::Done | FlowRunStatus::Cancelled) {
        Overrides::default()
    } else {
        let Some(overrides) = c.store.flow_run_overrides(run_id).await? else { return Ok(Load::Missing) };
        overrides
    };
    let Some(base) = c.store.flow_run_base(run_id).await? else {
        return Ok(Load::Missing);
    };
    let execs = c.store.flow_execs_all(run_id).await?;
    let flow = Flow {
        id: run.flow_id.clone(),
        name: run.flow_name.clone(),
        format,
        builtin: run.flow_id.starts_with(FLOW_BUILTIN_PREFIX),
        roles,
        body,
        created_ms: 0,
        updated_ms: 0,
        bounds: Default::default(),
        warnings: Vec::new(),
        errors: Vec::new(),
    };
    let lanes = c.store.flow_lanes(run_id).await?;
    let goal = c.store.flow_run_goal(run_id).await?;
    let rework_note = if run.rework.is_some() { c.store.flow_run_rework_note(run_id).await? } else { None };
    Ok(Load::Run(Box::new(Loaded { run, flow, overrides, execs, base_sha: base.base_sha, lanes, goal, rework_note })))
}

// ---------------------------------------------------------------- 定义里的 agent 步骤

/// 定义里一个 `agent` 步骤要用的字段。
struct AgentDef<'a> {
    id: &'a str,
    title: Option<&'a str>,
    role: &'a str,
    prompt: &'a str,
    outputs: &'a BTreeMap<String, FlowOutput>,
    changes: FlowChanges,
}

/// 按 id 找 `agent` 步骤（显式的栈，不递归）。
fn agent_def<'a>(body: &'a [FlowNode], node: &str) -> Option<AgentDef<'a>> {
    let FlowNode::Agent { id, title, role, prompt, outputs, changes, .. } = engine::find_node(body, node)? else {
        return None;
    };
    Some(AgentDef { id, title: title.as_deref(), role, prompt, outputs, changes: *changes })
}

/// 合并会话和普通步骤共用角色、模式及会话生命周期；恢复覆盖按合并位置查。
fn agent_def_for<'a>(l: &'a Loaded, exec: &'a FlowExec) -> Option<AgentDef<'a>> {
    let Some(m) = &exec.merge else { return agent_def(&l.flow.body, &exec.node) };
    let node = engine::find_node(&l.flow.body, &exec.node)?;
    let resolve = engine::resolver(node);
    let key = engine::merge_key(&exec.node, &exec.at, m.index);
    let role =
        l.overrides.merges.get(&key).and_then(|o| o.role.as_deref()).or_else(|| resolve.map(|r| r.role.as_str()))?;
    static OUTPUTS: std::sync::OnceLock<BTreeMap<String, FlowOutput>> = std::sync::OnceLock::new();
    let title = match node {
        FlowNode::Parallel { title, .. } | FlowNode::Map { title, .. } => title.as_deref(),
        _ => None,
    };
    Some(AgentDef {
        id: &exec.node,
        title,
        role,
        prompt: resolve.and_then(|r| r.prompt.as_deref()).unwrap_or(""),
        changes: FlowChanges::Keep,
        outputs: OUTPUTS.get_or_init(BTreeMap::new),
    })
}

fn role_agent_exec<'a>(l: &'a Loaded, exec: &'a FlowExec) -> Option<&'a str> {
    agent_def_for(l, exec).and_then(|d| l.run.roles.get(d.role)).map(|r| r.agent.as_str())
}

fn agent_loading_exec(c: &Ctx, l: &Loaded, exec: &FlowExec) -> bool {
    role_agent_exec(l, exec).and_then(|a| c.agents.info(a)).is_some_and(|i| i.status == AgentStatus::Loading)
}

// ---------------------------------------------------------------- 收尾

/// [`settle`] 的结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Settled {
    /// 改了库里的东西（执行结束了、开了会话、补要了、运行暂停了）：重新 [`load`] 再往下看。
    Changed,
    /// 没改什么，等：会话还在忙、worktree 被占着（`wt_begin_git` 返回 `false`，等叫醒）、进程退出没确认……
    /// `at_ms` 是下一次该来看的时刻（卡住检查、稍后再试）。
    Wait { at_ms: Option<u64> },
}

/// agent 和 check 收尾共用：人从 worktree 暂停恢复后才允许重建，取消后不再动工作区。
async fn closeout_guard(
    c: &Arc<Ctx>,
    l: &Loaded,
    row: &ExecRow,
    expect_turn: Option<u64>,
) -> Result<GitGuard, Settled> {
    let run = &l.run;
    let seq = row.exec.seq;
    let running = run.status == FlowRunStatus::Running;
    let later = Settled::Wait { at_ms: Some(now(c) + c.flows.timings().retry_ms) };
    let cell = if running && l.overrides.closeouts.get(&seq).is_some_and(|r| r.recheck_worktree) {
        match ensure_worktree(c, &run.id, row.exec.lane).await {
            Ok(cell) => cell,
            Err(p) if p.kind == WtProblemKind::Broken => {
                let pause = pause_of(FlowPauseReason::Worktree, row, Some(p.detail));
                return Err(pause_settled(c, run, pause, None).await);
            }
            Err(_) => return Err(later),
        }
    } else {
        match lane_cell(c, &run.id, row.exec.lane).await {
            Ok(Some(cell)) => cell,
            Ok(None) => {
                let pause = pause_of(FlowPauseReason::Worktree, row, Some("the worktree record is gone".into()));
                return Err(if running {
                    pause_settled(c, run, pause, None).await
                } else {
                    Settled::Wait { at_ms: None }
                });
            }
            Err(e) => {
                tracing::warn!(run = %run.id, seq, error = %e, "cannot read the worktree of a flow run");
                return Err(later);
            }
        }
    };
    if *c.shutdown_tx.borrow() {
        return Err(Settled::Wait { at_ms: None });
    }
    let guard = GitGuard::begin(c, &cell).ok_or(later)?;
    if let Some(sid) = row.exec.session_id.as_deref() {
        let skip_background = skips_background(l, seq, expect_turn);
        match c.sessions.flow_locked(sid, |view| check_closeout_turn(c, sid, view, expect_turn, skip_background)).await
        {
            Ok(true) => {}
            _ => return Err(later),
        }
    }
    // 占住 worktree、放开会话锁之后再复核运行。若取消已落库，跳过提交和工作区恢复（§ 30.10）。
    gate_point(c, "before_closeout_git").await;
    match c.store.flow_run_get(&run.id).await {
        Ok(Some(cur)) if run_unfinished(cur.status) && cur.status == run.status && cur.pause == run.pause => Ok(guard),
        Ok(_) => Err(Settled::Changed),
        Err(_) => Err(later),
    }
}

/// 交接结果没有落库之前留在任务表里。没有任务说明 daemon 重启过，重试仍由调度核心决定。
async fn settle_background(c: &Arc<Ctx>, l: &Loaded, row: &ExecRow) -> Settled {
    use super::background::State;
    let run = &l.run;
    let exec = &row.exec;
    let seq = exec.seq;
    let later = Settled::Wait { at_ms: Some(now(c) + c.flows.timings().retry_ms) };
    let done = match c.flows.tasks.state(&run.id, seq) {
        State::Running => return Settled::Wait { at_ms: None },
        State::Finished(done) => Some(done),
        State::Interrupted => None,
    };
    let check = row.kind == FlowExecKind::Check;
    // 被重启打断的命令没有结果，失败后按 § 30.8 在重来前恢复。启动失败也要先恢复。
    let mut guard = None;
    if check && done.is_some() {
        let g = match closeout_guard(c, l, row, None).await {
            Ok(g) => g,
            Err(outcome) => return outcome,
        };
        let Some(input) = &exec.input_sha else {
            return pause_settled(c, run, pause_of(FlowPauseReason::GitState, row, None), None).await;
        };
        let restore = async {
            let d = git::open(&c.workspace, &g.cell.row())?;
            git::discard(c.worktrees.git(), &d, seq, input).await
        }
        .await;
        if let Err(e) = restore {
            drop(g);
            // 暂停时的复核失败只能等恢复。锁外复核期间人可能已恢复，不能用旧结论再次暂停。
            if run.status != FlowRunStatus::Running {
                return Settled::Wait { at_ms: None };
            }
            return pause_settled(c, run, pause_of(e.kind.pause_reason(), row, Some(e.detail)), None).await;
        }
        guard = Some(g);
    }
    let result = done.as_ref().map_or(Err("interrupted"), |d| d.outputs.clone());
    let fin = ExecFinish {
        status: if result.is_ok() { FlowExecStatus::Ok } else { FlowExecStatus::Failed },
        output_sha: if done.is_some() { exec.input_sha.clone() } else { None },
        error_code: result.as_ref().err().map(|e| e.to_string()),
        outputs: result.unwrap_or_default(),
        report: None,
        finished_ms: now(c),
    };
    let finish = finish_exec(c, l, seq, None, None, fin).await;
    drop(guard);
    if matches!(finish, Finish::Busy) {
        return later;
    }
    c.flows.tasks.remove(&run.id, seq);
    if let (Finish::Won, Some(done)) = (finish, done) {
        let action = if check { "flow.check" } else { "flow.judge" };
        audit_background(c, run, exec, action, done.audit.clone()).await;
    }
    Settled::Changed
}

/// 退役会话进程的结果。
enum Retired {
    /// 进程没了（或者本来就没有、不能收）：可以往下做。
    Gone,
    /// 等了 `SHUTDOWN_TIMEOUT` 也没确认退出：不提交。
    Unconfirmed,
    /// 有 turn 或插话在途：稍后再看。
    Later,
}

impl From<RetireOutcome> for Retired {
    fn from(outcome: RetireOutcome) -> Self {
        match outcome {
            RetireOutcome::Retired => Retired::Gone,
            RetireOutcome::Unconfirmed => Retired::Unconfirmed,
            RetireOutcome::Skipped(
                RetireSkip::TurnRunning | RetireSkip::InterjectionInFlight | RetireSkip::FlowChanged,
            ) => Retired::Later,
            // 没有会话、没有进程、收不了（agent 不能续接，§ 30.15）、后台任务（`force` 下不会出现）：没有什么要等的
            RetireOutcome::Skipped(_) => Retired::Gone,
        }
    }
}

fn pause_of(reason: FlowPauseReason, row: &ExecRow, detail: Option<String>) -> FlowPause {
    FlowPause { reason, node: Some(row.exec.node.clone()), seq: Some(row.exec.seq), resume_at_ms: None, detail }
}

/// 暂停；写成功就是改了东西（`Changed`），没成功（运行已经暂停着、被取消了）就等叫醒。
async fn pause_settled(c: &Arc<Ctx>, run: &FlowRun, pause: FlowPause, limit_hit_seq: Option<u64>) -> Settled {
    let unconfirmed = is_unconfirmed(&pause);
    let pause_seq = pause.seq;
    if pause_run(c, run, pause, limit_hit_seq).await {
        return Settled::Changed;
    }
    // 没写成功：运行已经被别的写改了（暂停着、取消了）就等叫醒；写库出错、或者这个结论还没落库（运行仍是 `running`，或者要记的进程退出没确认
    // 还没记上）就定一个重试的时刻，不让结论只存在内存里
    let retry = Settled::Wait { at_ms: Some(now(c) + c.flows.timings().retry_ms) };
    match c.store.flow_run_get(&run.id).await {
        Ok(Some(cur)) if cur.status == FlowRunStatus::Running => retry,
        Ok(Some(cur))
            if unconfirmed
                && cur.status == FlowRunStatus::Paused
                && cur
                    .pause
                    .as_ref()
                    .is_some_and(|p| p.seq == pause_seq && p.detail.as_deref() != Some(AGENT_EXIT_UNCONFIRMED)) =>
        {
            retry
        }
        Ok(_) => Settled::Wait { at_ms: None },
        Err(_) => retry,
    }
}

/// 运行的 worktree 共享对象（不建、不重建）；运行还没有 worktree、记录不在了为 `None`。
async fn lane_cell(c: &Ctx, run_id: &str, lane: Option<u32>) -> Result<Option<Arc<WtCell>>, StoreError> {
    let Some(base) = c.store.flow_run_base(run_id).await? else { return Ok(None) };
    let id = match lane {
        Some(no) => c.store.flow_lanes(run_id).await?.into_iter().find(|l| l.lane.no == no).and_then(|l| l.worktree_id),
        None => base.worktree_id,
    };
    let Some(id) = id else { return Ok(None) };
    Ok(c.store.get_worktree(&id).await?.map(|row| c.sessions.wt_cell(row)))
}

/// 占着 worktree 的 `Committing`，离开作用域（包括提前返回、panic）时放开。
struct GitGuard {
    sessions: Arc<crate::sessions::Sessions>,
    cell: Arc<WtCell>,
}

impl GitGuard {
    fn begin(c: &Ctx, cell: &Arc<WtCell>) -> Option<GitGuard> {
        Self::with_sessions(&c.sessions, cell)
    }

    fn with_sessions(sessions: &Arc<crate::sessions::Sessions>, cell: &Arc<WtCell>) -> Option<GitGuard> {
        sessions
            .wt_begin_git(cell, WtBusy::Committing)
            .then(|| GitGuard { sessions: sessions.clone(), cell: cell.clone() })
    }
}

impl Drop for GitGuard {
    fn drop(&mut self) {
        self.sessions.wt_end_flow_git(&self.cell, WtBusy::Committing);
    }
}

/// 人正在接手或尚未确认进程退出时暂停收尾（docs/spec/daemon.md § 30.7）。
pub(crate) fn closeout_suspended(pause: &FlowPause) -> bool {
    pause.reason == FlowPauseReason::TakenOver || pause.detail.as_deref() == Some(AGENT_EXIT_UNCONFIRMED)
}

/// 节点不可用的暂停里 `pause.detail` 的两个取值。
const NODE_OFFLINE: &str = "offline";
const NODE_REFUSED: &str = "refused";

/// 这条远程检查要发的东西。快照和执行记录对不上时是 `None`。
fn remote_job(l: &Loaded, exec: &FlowExec, fresh: bool) -> Option<super::remote::Job> {
    let run = &l.run;
    let Some(FlowNode::Check { name, .. }) = engine::find_node(&l.flow.body, &exec.node) else { return None };
    let target = run.checks.get(&exec.node)?;
    let generation = l.overrides.closeouts.get(&exec.seq).map_or(0, |v| v.check_gen);
    Some(super::remote::Job {
        run_id: run.id.clone(),
        seq: exec.seq,
        node: exec.remote_node.clone()?,
        project: target.project.clone(),
        local_project: run.project.clone(),
        name: name.clone(),
        // 返工运行的起点提交（较早那次的交付）没有推送过，C 上多半没有，会一直回 `base_missing`；
        // 从整件工作开始时的提交算起，bundle 就带上了那之后的全部提交
        base_sha: run.rework.as_ref().map_or_else(|| l.base_sha.clone(), |r| r.origin_sha.clone()),
        input_sha: exec.input_sha.clone()?,
        check_id: engine::check_id_gen(&run.id, exec.seq, exec.attempt, generation),
        fresh,
    })
}

fn start_remote(c: &Arc<Ctx>, job: super::remote::Job) {
    let (run_id, seq) = (job.run_id.clone(), job.seq);
    let probe = c.flows.remote.take_probe(&run_id, seq);
    c.flows.tasks.start(c, &run_id, seq, true, super::remote::run(c.clone(), job, probe));
}

/// 远程检查（§ 30.22）的收尾。不动这边的 worktree；节点不可用时暂停运行，执行仍是 `running`、不占重来的次数。
async fn settle_remote(c: &Arc<Ctx>, l: &Loaded, row: &ExecRow) -> Settled {
    use super::background::{Blocked, State};
    let run = &l.run;
    let exec = &row.exec;
    let seq = exec.seq;
    let running = run.status == FlowRunStatus::Running;
    let later = Settled::Wait { at_ms: Some(now(c) + c.flows.timings().retry_ms) };
    let done = match c.flows.tasks.state(&run.id, seq) {
        State::Running => return Settled::Wait { at_ms: None },
        State::Finished(done) => done,
        // 没有任务：daemon 重启过，或者暂停之后刚恢复。任务自己先向节点取结果
        State::Interrupted => {
            if !running || *c.shutdown_tx.borrow() {
                return Settled::Wait { at_ms: None };
            }
            let Some(job) = remote_job(l, exec, false) else {
                let pause = pause_of(FlowPauseReason::Error, row, Some("snapshot".into()));
                return pause_settled(c, run, pause, None).await;
            };
            start_remote(c, job);
            return Settled::Wait { at_ms: None };
        }
    };
    if let Some(blocked) = &done.blocked {
        // 运行不在 `running` 时暂停不了；丢掉结论，回到 `running` 时重新问
        if !running {
            c.flows.tasks.remove(&run.id, seq);
            return Settled::Wait { at_ms: None };
        }
        let mut limit_hit = Some(seq);
        let mut next_gen = None;
        let pause = match blocked {
            Blocked::Offline => {
                // 发现的时候节点已经回来了：不暂停，直接接着做，计一次。否则没有谁会再来叫醒它
                let online = exec.remote_node.as_deref().is_some_and(|n| c.mirror_links.node_online(c, n));
                if online && row.limit_hits < engine::AUTO_RESUME_MAX_HITS {
                    if let Err(e) = bump_limit_hits(c, &run.id, seq).await {
                        tracing::warn!(run = %run.id, seq, error = %e, "cannot count a remote check retry");
                        return later;
                    }
                    c.flows.remote.probe_next(&run.id, seq);
                    c.flows.tasks.remove(&run.id, seq);
                    return Settled::Changed;
                }
                pause_of(FlowPauseReason::NodeUnavailable, row, Some(NODE_OFFLINE.into()))
            }
            Blocked::Refused { cancelled } => {
                let mut pause = pause_of(FlowPauseReason::NodeUnavailable, row, Some(NODE_REFUSED.into()));
                pause.resume_at_ms = engine::refused_resume_at(now(c), row.limit_hits + 1);
                // 节点上记着这个 `check_id` 已经取消：再发同一个只会拿回那条记录，换下一代
                next_gen = cancelled.then_some(seq);
                pause
            }
            Blocked::Check(reason) => {
                limit_hit = None;
                pause_of(FlowPauseReason::Check, row, Some(reason.clone()))
            }
            // 停过又回到 `running` 了：过一会儿起新的任务
            Blocked::Deferred => {
                c.flows.tasks.remove(&run.id, seq);
                return later;
            }
        };
        // 没写成、运行又还在 `running`（或者读不出来）：结论留着，过一会儿再写
        if !pause_run_with(c, run, pause, limit_hit, next_gen).await
            && !matches!(c.store.flow_run_get(&run.id).await, Ok(Some(r)) if r.status != FlowRunStatus::Running)
        {
            return later;
        }
        c.flows.tasks.remove(&run.id, seq);
        return Settled::Changed;
    }
    let result = done.outputs.clone();
    let fin = ExecFinish {
        status: if result.is_ok() { FlowExecStatus::Ok } else { FlowExecStatus::Failed },
        output_sha: exec.input_sha.clone(),
        error_code: result.as_ref().err().map(|e| e.to_string()),
        outputs: result.unwrap_or_default(),
        report: None,
        finished_ms: now(c),
    };
    let finish = finish_exec(c, l, seq, None, None, fin).await;
    if matches!(finish, Finish::Busy) {
        return later;
    }
    c.flows.tasks.remove(&run.id, seq);
    if matches!(finish, Finish::Won) {
        audit_background(c, run, exec, "flow.check", done.audit.clone()).await;
    }
    Settled::Changed
}

async fn bump_limit_hits(c: &Ctx, run_id: &str, seq: u64) -> Result<(), StoreError> {
    let _lock = c.store.todo_lock().lock().await;
    let mut tx = c.store.pool().begin().await?;
    flow_exec_bump_limit_hits_on(&mut tx, run_id, seq).await?;
    tx.commit().await?;
    Ok(())
}

async fn audit_background(c: &Ctx, run: &FlowRun, exec: &FlowExec, action: &'static str, mut detail: Value) {
    detail["seq"] = json!(exec.seq);
    detail["node"] = json!(exec.node);
    detail["attempt"] = json!(exec.attempt);
    c.audit.record_at(&Caller::flow(&run.id), action, Some(&run.id), detail, now(c)).await;
}

/// 后台执行由 [`settle_background`] 收尾。对 `running` 的 `agent` 执行（§ 30.8「收尾」）。`collect::observe` + `collect::classify` 得出 [`Outcome`]，然后：
///
/// - `NeedSession`：运行不是 `running` 就等。先按 `exec_message_id` 找已经建出来的会话（不重新组装：内容变了 `message_id` 就对不上），
///   找不到就在清单锁里组装消息、`create_for_flow`；建不出来 → 执行失败，`error.code` 是那个错误码。
/// - `Wait`：会话在跑时按 `collect::stuck` 检查（每 `stuck_check_ms` 一次）；卡住 → 暂停 `stuck`。
/// - `Failed(code)`：收进程（`Unconfirmed` 就暂停 `stuck`，不往下），再把执行记成 `failed`。`not_found` 而 worktree 复核不过时记成
///   `worktree_missing`（会话把 worktree 不见了的 turn 记成 `not_found`），`engine::plan` 才不把它算进次数。
/// - `Limit`：暂停 `usage_limit`，`resume_at_ms` 只在 `engine::limit_resume_at` 有值时给，同一个事务里 `limit_hits` 加一；
///   执行仍是 `running`，不收进程，不重置工作区。
/// - `Away`：只对镜像角色（A 不在或者拒绝了），见 [`away_exec`]：不算失败，暂停 `agent_unavailable`，或者按恢复重发这一步的任务。
/// - `Cancelled`：worktree 或项目位置复核不过（daemon 在关联目录被换掉之后也会取消 turn）→ 暂停 `worktree`；否则暂停 `taken_over`。
///   执行仍是 `running`。
/// - `Completed`：取输出。不合格而没补要过：运行是 `running` 才在清单锁里记 `reprompted` 并发补要的消息；补要过仍不合格 →
///   执行失败 `bad_output`。合格：先收进程（`Unconfirmed` 不提交），占 `Committing`，`keep` 提交、`discard` 存引用再恢复，
///   在占着 `Committing` 时写执行 `ok`，最后放开。
///
/// 运行不是 `running` 时只做不发消息、不开会话的部分（§ 30.7）。运行因为 `taken_over` 暂停着、或者因为进程退出没确认
/// （`stuck` + [`AGENT_EXIT_UNCONFIRMED`]）暂停着时，只跳过 `pause.seq`：前者人在用那个会话，后者可能还有进程在写。
pub async fn settle(c: &Arc<Ctx>, l: &Loaded, row: &ExecRow, cache: &mut RunCache) -> Settled {
    let t = c.flows.timings();
    let at_retry = Some(now(c) + t.retry_ms);
    let run = &l.run;
    let seq = row.exec.seq;
    let running = run.status == FlowRunStatus::Running;
    if run.status == FlowRunStatus::Paused
        && run.pause.as_ref().is_some_and(|p| p.seq == Some(seq) && closeout_suspended(p))
    {
        return Settled::Wait { at_ms: None };
    }
    if row.kind == FlowExecKind::Merge
        && (row.exec.session_id.is_none() || row.exec.merge.as_ref().is_none_or(|m| m.conflicts.is_empty()))
    {
        return recover_merge(c, l, row).await;
    }
    if row.exec.remote_node.is_some() {
        return settle_remote(c, l, row).await;
    }
    if matches!(row.kind, FlowExecKind::Check | FlowExecKind::Judge) {
        return settle_background(c, l, row).await;
    }
    let sid = row.exec.session_id.as_deref();
    let mirrored = role_agent_exec(l, &row.exec).is_some_and(is_mirrored);
    let mut obs = match collect::observe(&c.sessions, sid, mirrored).await {
        Ok(o) => o,
        Err(e) => {
            tracing::warn!(run = %run.id, seq, error = %e, "cannot read a flow step's session");
            return Settled::Wait { at_ms: at_retry };
        }
    };
    let expect_turn = obs.last_turn.as_ref().map(|t| t.turn_id);
    let closeout = l.overrides.closeouts.get(&seq).copied().unwrap_or_default();
    let turn = expect_turn.unwrap_or(0);
    let skip_background = closeout.skip_background_at == Some(turn);
    if let Seen::Live(ref mut view) = obs.seen {
        if skip_background {
            view.busy = view.busy_without_background;
        }
    }
    match collect::classify(&obs.seen, obs.last_turn.as_ref(), obs.last_error.as_ref(), obs.role_kind(mirrored)) {
        Outcome::NeedSession => {
            if !running {
                return Settled::Wait { at_ms: None };
            }
            #[cfg(any(test, feature = "testing"))]
            if c.flows.hooks.stop_after_exec_insert.load(std::sync::atomic::Ordering::SeqCst) {
                return Settled::Wait { at_ms: None };
            }
            match open_session(c, l, row).await {
                Opened::Later(at) => Settled::Wait { at_ms: Some(at) },
                Opened::Session(_) | Opened::Failed(_) | Opened::Lost | Opened::Paused | Opened::NotReady => {
                    Settled::Changed
                }
            }
        }
        Outcome::Wait => {
            let (Seen::Live(view), true) = (&obs.seen, running) else { return Settled::Wait { at_ms: None } };
            let n = now(c);
            if let Some(reset_at) = c.flows.take_stuck_reset(&run.id, seq) {
                *cache = RunCache::new(reset_at);
            }
            let due = cache.stuck_checked_ms.is_none_or(|last| n.saturating_sub(last) >= t.stuck_check_ms);
            if !due {
                let next = cache.stuck_checked_ms.map(|last| last + t.stuck_check_ms);
                return Settled::Wait { at_ms: next };
            }
            cache.stuck_checked_ms = Some(n);
            let quiet_since = obs.last_event_ms.unwrap_or(0).max(cache.stuck_base_ms);
            if collect::stuck(view, quiet_since, n, t.stuck_after_ms) {
                return pause_settled(c, run, pause_of(FlowPauseReason::Stuck, row, None), None).await;
            }
            Settled::Wait { at_ms: Some(n + t.stuck_check_ms) }
        }
        Outcome::Failed(code) => fail_exec(c, l, row, sid, code, expect_turn).await,
        Outcome::Limit { code, resets_at_ms } => {
            if !running {
                return Settled::Wait { at_ms: None };
            }
            if let Some(sid) = sid.filter(|_| closeout.continue_at == Some(turn)) {
                if agent_loading_exec(c, l, &row.exec) {
                    return Settled::Wait { at_ms: at_retry };
                }
                return match continue_step(c, run, row, sid, expect_turn).await {
                    Reasked::Done(s) => s,
                    Reasked::Fatal(code) => fatal_exec(c, l, row, sid, code, expect_turn).await,
                };
            }
            let resume_at_ms = engine::limit_resume_at(&code, resets_at_ms, now(c), row.limit_hits + 1);
            let mut pause = pause_of(FlowPauseReason::UsageLimit, row, None);
            pause.resume_at_ms = resume_at_ms;
            pause_settled(c, run, pause, Some(seq)).await
        }
        Outcome::Away(kind) => {
            if !running {
                return Settled::Wait { at_ms: None };
            }
            away_exec(c, l, row, sid, kind, expect_turn, closeout, turn).await
        }
        Outcome::Cancelled => {
            if !running {
                return Settled::Wait { at_ms: None };
            }
            if closeout.cancelled_at == Some(turn) {
                // 复核工作目录，缺失的 worktree 按运行分支重建，路径身份不符仍暂停（§ 30.10）。
                match ensure_worktree(c, &run.id, row.exec.lane).await {
                    Ok(_) => return fail_exec(c, l, row, sid, "taken_over".into(), expect_turn).await,
                    Err(p) if p.kind == WtProblemKind::Broken => {
                        let pause = pause_of(FlowPauseReason::Worktree, row, Some(p.detail));
                        return pause_settled(c, run, pause, None).await;
                    }
                    Err(_) => return Settled::Wait { at_ms: at_retry },
                }
            }
            let broken = match lane_cell(c, &run.id, row.exec.lane).await {
                Ok(Some(cell)) => git::open(&c.workspace, &cell.row()).err(),
                Ok(None) => None,
                Err(e) => {
                    tracing::warn!(run = %run.id, seq, error = %e, "cannot read the worktree of a flow run");
                    return Settled::Wait { at_ms: at_retry };
                }
            };
            let pause = match broken {
                Some(e) => pause_of(e.kind.pause_reason(), row, Some(e.detail)),
                None => pause_of(FlowPauseReason::TakenOver, row, None),
            };
            pause_settled(c, run, pause, None).await
        }
        Outcome::Completed => {
            let Some(sid) = sid else { return Settled::Wait { at_ms: None } };
            if row.kind == FlowExecKind::Merge {
                parallel::complete_merge(c, l, row, sid, expect_turn).await
            } else {
                complete_exec(c, l, row, sid, expect_turn).await
            }
        }
    }
}

/// 镜像 agent 不可用（§ 30.16「agent 不可用」）：A 不在或者拒绝了这一步。不算失败：执行仍是 `running`，不收进程（会话已经没有进程了），
/// 不重置 worktree，不开新会话，不占 `retries`，不计派发、不算循环的一轮。
///
/// - 恢复之后（`closeout.continue_at` 是这一轮：人、到点、agent 回来了恢复的）：往同一个会话里重发这一步的任务（[`resume_step`]）。
/// - 发现的时候 agent 已经回来了（`offline`，此刻是 ready）：不暂停，直接按恢复处理，计一次。否则没有谁会再来叫醒它。
///   同一条执行自己恢复了 [`engine::AUTO_RESUME_MAX_HITS`] 次之后不这样做，照常暂停等人。
/// - 否则暂停 `agent_unavailable`，`detail` 是 `offline` / `refused`，同一个事务里 `limit_hits` 加一（和限额共用）；
///   `refused` 按限额那套间隔给 `resume_at_ms`，`offline` 不给。
#[allow(clippy::too_many_arguments)]
async fn away_exec(
    c: &Arc<Ctx>,
    l: &Loaded,
    row: &ExecRow,
    sid: Option<&str>,
    kind: AwayKind,
    expect_turn: Option<u64>,
    closeout: ResumeCloseout,
    turn: u64,
) -> Settled {
    let run = &l.run;
    let at_retry = Some(now(c) + c.flows.timings().retry_ms);
    let Some(sid) = sid else { return Settled::Wait { at_ms: None } };
    if agent_loading_exec(c, l, &row.exec) {
        return Settled::Wait { at_ms: at_retry };
    }
    let resumed = closeout.continue_at == Some(turn);
    let direct = !resumed
        && kind == AwayKind::Offline
        && row.limit_hits < engine::AUTO_RESUME_MAX_HITS
        && role_agent_exec(l, &row.exec).is_some_and(|a| agent_ready(c, a));
    if resumed || direct {
        return match resume_step(c, l, row, sid, expect_turn, direct).await {
            Resent::Done(s) => s,
            Resent::Fatal(code) => fail_exec(c, l, row, Some(sid), code, expect_turn).await,
            Resent::NotReady { counted } => {
                let pause = pause_of(FlowPauseReason::AgentUnavailable, row, Some(AwayKind::NotReady.as_str().into()));
                pause_settled(c, run, pause, (!counted).then_some(row.exec.seq)).await
            }
        };
    }
    let mut pause = pause_of(FlowPauseReason::AgentUnavailable, row, Some(kind.as_str().into()));
    if kind == AwayKind::Refused {
        // 暂停写下之前读一次 agent 的信息，登记等待时当基准（见 `Flows::note_refused_baseline`）
        let noted = role_agent_exec(l, &row.exec).and_then(|a| c.agents.info(a)).map(|i| without_probe_time(&i));
        c.flows.note_refused_baseline(&run.id, noted);
        pause.resume_at_ms = engine::refused_resume_at(now(c), row.limit_hits + 1);
    }
    pause_settled(c, run, pause, Some(row.exec.seq)).await
}

/// [`resume_step`] 的结果。
enum Resent {
    Done(Settled),
    /// 消息发不出去、而且不会因为等一等就好：执行以这个错误码失败（同限额续做）。
    Fatal(String),
    /// 这个 agent 此刻不是 ready（发送被拒 `agent_unavailable`，或者发之前就看到了）：暂停 `agent_unavailable`（`not_ready`）。
    /// `counted` 为真是这一次的 `limit_hits` 已经加过了（直接恢复的路径）。
    NotReady {
        counted: bool,
    },
}

/// agent 不可用之后恢复：往这一步的会话里发一条消息，是固定的两句加上这一步第一条消息的存档（[`compose::resume_message`]，
/// 从会话里按执行的第一条消息 id 读回来，不重新组装），`message_id` 由运行 id、`seq` 和 `limit_hits` 算出（[`engine::resume_message_id`]）。
///
/// - `direct` 为假（人、到点或者 agent 回来了恢复的）：`limit_hits` 在暂停时已经加过，用它当前的值。这个 id 的消息已经在会话里：有一轮是它
///   开的就是已经发过，不再发，等那一轮；没有哪一轮是它开的（关停时积压没有保留）就当作一次新的：往下按 `direct` 处理。
/// - `direct` 为真（发现的时候 agent 已经回来了）：这一次还没计数，同一个事务里 `limit_hits` 加一，用加完之后的值。
///
/// 两种都清掉这条执行的「已经补要过」，所以被打断的那一轮之后输出不合格还能补要一次；`direct` 的同一个事务里把补要的 id 换一代
/// （人和到点的恢复在 `control::resume_locked` 里做）、并记下恢复指令，发送没成时下一遍 pass 不会再计一次。
/// 清单锁里发，同 [`continue_step`]：运行必须仍是 `running`，会话必须仍停在收尾看到的那一轮。
async fn resume_step(c: &Ctx, l: &Loaded, row: &ExecRow, sid: &str, expect_turn: Option<u64>, direct: bool) -> Resent {
    let run = &l.run;
    let seq = row.exec.seq;
    let retry = Resent::Done(Settled::Wait { at_ms: Some(now(c) + c.flows.timings().retry_ms) });
    let _w = c.store.todo_lock().lock().await;
    match c.store.flow_run_get(&run.id).await {
        Ok(Some(cur)) if cur.status == FlowRunStatus::Running => {}
        Ok(_) => return Resent::Done(Settled::Changed),
        Err(_) => return retry,
    }
    if !direct {
        match c.store.flow_run_overrides(&run.id).await {
            Ok(Some(ov)) if ov.closeouts.get(&seq).is_some_and(|r| r.continue_at == Some(expect_turn.unwrap_or(0))) => {
            }
            Ok(_) => return Resent::Done(Settled::Changed),
            Err(_) => return retry,
        }
    }
    match c.sessions.flow_locked(sid, |view| check_closeout_turn(c, sid, view, expect_turn, false)).await {
        Ok(true) => {}
        _ => return retry,
    }
    if !role_agent_exec(l, &row.exec).is_some_and(|a| agent_ready(c, a)) {
        return Resent::NotReady { counted: false };
    }
    let mut direct = direct;
    if !direct {
        let id = engine::resume_message_id(&run.id, seq, row.limit_hits);
        match c.store.find_user_message(sid, &id).await {
            Ok(None) => {}
            Ok(Some(_)) => match c.store.turn_of_message(sid, &id).await {
                Ok(Some(_)) => return retry,
                Ok(None) => direct = true,
                Err(_) => return retry,
            },
            Err(_) => return retry,
        }
    }
    let mut hits = row.limit_hits;
    // 清掉「已经补要过」的同时换一代补要的 id（人和到点的恢复在 `control::resume_locked` 里做同样的事）
    let next_overrides = if direct {
        match c.store.flow_run_overrides(&run.id).await {
            Ok(Some(mut ov)) => {
                let closeout = ov.closeout_mut(seq);
                closeout.reask_gen += 1;
                // 这一次已经计过数：发送没成（`Busy`、库出错）下一遍 pass 按「恢复之后」处理，用同一个 id 重发，不再计一次
                closeout.continue_at = Some(expect_turn.unwrap_or(0));
                Some(ov)
            }
            Ok(None) => None,
            Err(_) => return retry,
        }
    } else {
        None
    };
    let wrote: Result<bool, StoreError> = async {
        let mut tx = c.store.pool().begin().await?;
        if direct && !flow_exec_bump_limit_hits_on(&mut tx, &run.id, seq).await? {
            return Ok(false);
        }
        if let Some(ov) = &next_overrides {
            if !flow_run_set_overrides_on(&mut tx, &run.id, ov).await? {
                return Ok(false);
            }
        }
        flow_exec_clear_reprompted_on(&mut tx, &run.id, seq).await?;
        tx.commit().await?;
        Ok(true)
    }
    .await;
    match wrote {
        Ok(true) => {}
        Ok(false) => return Resent::Done(Settled::Changed),
        Err(e) => {
            tracing::warn!(run = %run.id, seq, error = %e, "cannot record a flow step's resume");
            return retry;
        }
    }
    if direct {
        hits += 1;
    }
    let first = match c.store.user_message_first(sid, &engine::exec_message_id(&run.id, seq)).await {
        Ok(Some((content, _))) => content,
        // 第一条消息不在会话里（不该发生）：这一步没法按原样再发一遍，失败重来
        Ok(None) => return Resent::Fatal("error".into()),
        Err(_) => return retry,
    };
    let params = SessionSendParams {
        session_id: sid.into(),
        message_id: engine::resume_message_id(&run.id, seq, hits),
        content: compose::resume_message(&first),
        attachments: vec![],
    };
    match c.sessions.send(&Caller::flow(&run.id), params).await {
        Ok(_) => Resent::Done(Settled::Changed),
        Err(e) => match e.stable_code() {
            Some(ErrorCode::AgentUnavailable) => Resent::NotReady { counted: direct },
            Some(ErrorCode::Busy | ErrorCode::Internal) | None => retry,
            Some(_) => Resent::Fatal(code_str(&e)),
        },
    }
}

/// 往已有的会话发补要输出、续做的消息发不出去（[`Reasked::Fatal`]）：镜像角色的 agent 此刻不是 ready（`agent_unavailable`）不算这一步失败，
/// 暂停 `agent_unavailable`（`not_ready`）；别的错误码照常让这次执行失败。
async fn fatal_exec(
    c: &Arc<Ctx>,
    l: &Loaded,
    row: &ExecRow,
    sid: &str,
    code: String,
    expect_turn: Option<u64>,
) -> Settled {
    if code == "agent_unavailable" && role_agent_exec(l, &row.exec).is_some_and(is_mirrored) {
        let pause = pause_of(FlowPauseReason::AgentUnavailable, row, Some(AwayKind::NotReady.as_str().into()));
        return pause_settled(c, &l.run, pause, Some(row.exec.seq)).await;
    }
    fail_exec(c, l, row, Some(sid), code, expect_turn).await
}

/// 一条执行失败：收进程，写 `failed`。
async fn fail_exec(
    c: &Arc<Ctx>,
    l: &Loaded,
    row: &ExecRow,
    sid: Option<&str>,
    code: String,
    expect_turn: Option<u64>,
) -> Settled {
    let t = c.flows.timings();
    let run = &l.run;
    if let Some(sid) = sid {
        match c.sessions.retire_agent_for_flow(sid, &run.id, expect_turn).await.into() {
            Retired::Gone => {}
            Retired::Later => return Settled::Wait { at_ms: Some(now(c) + t.retry_ms) },
            Retired::Unconfirmed => return unconfirmed(c, run, row).await,
        }
    }
    let mut code = code;
    if code == "not_found" {
        // 会话把 worktree 不见了的 turn 记成 `not_found`（`worktree_missing` 只在 turn 的 `data.reason` 里）
        let missing = match lane_cell(c, &run.id, row.exec.lane).await {
            Ok(Some(cell)) => git::open(&c.workspace, &cell.row()).is_err(),
            Ok(None) => true,
            Err(e) => {
                tracing::warn!(run = %run.id, seq = row.exec.seq, error = %e, "cannot read the worktree of a flow run");
                return Settled::Wait { at_ms: Some(now(c) + t.retry_ms) };
            }
        };
        if missing {
            code = "worktree_missing".into();
        }
    }
    if row.kind == FlowExecKind::Merge {
        return parallel::fail_merge(c, l, row, code, expect_turn).await;
    }
    let fin = ExecFinish {
        status: FlowExecStatus::Failed,
        output_sha: None,
        outputs: BTreeMap::new(),
        report: None,
        error_code: Some(code),
        finished_ms: now(c),
    };
    match finish_exec(c, l, row.exec.seq, sid, expect_turn, fin).await {
        Finish::Won | Finish::Lost => Settled::Changed,
        Finish::Busy => Settled::Wait { at_ms: Some(now(c) + t.retry_ms) },
    }
}

/// 进程退出没确认：暂停 `stuck`（`agent_exit_unconfirmed`），执行仍是 `running`，不提交、不往下。运行已经因为别的原因暂停着也要写
/// （[`pause_run`] 对这一种换掉原来的原因）：这个结论存在库里，之后每次 pass 和重启之后的 `settle` 开头都看得到，不靠内存里的记忆
/// （再问一次 `retire_agent` 也会得到 `Unconfirmed`，见它的说明）。
async fn unconfirmed(c: &Arc<Ctx>, run: &FlowRun, row: &ExecRow) -> Settled {
    tracing::warn!(run = %run.id, seq = row.exec.seq, "a flow step's agent process did not confirm its exit");
    if !matches!(run.status, FlowRunStatus::Running | FlowRunStatus::Paused) {
        return Settled::Wait { at_ms: None };
    }
    pause_settled(c, run, pause_of(FlowPauseReason::Stuck, row, Some(AGENT_EXIT_UNCONFIRMED.into())), None).await
}

/// 最近结束的一轮是 `completed`：取输出，补要或者提交。
async fn complete_exec(c: &Arc<Ctx>, l: &Loaded, row: &ExecRow, sid: &str, expect_turn: Option<u64>) -> Settled {
    let t = c.flows.timings();
    let run = &l.run;
    let seq = row.exec.seq;
    let running = run.status == FlowRunStatus::Running;
    let at_retry = Some(now(c) + t.retry_ms);
    let Some(def) = agent_def_for(l, &row.exec) else {
        return fail_exec(c, l, row, Some(sid), "error".into(), expect_turn).await;
    };
    let collected = match collect::collect(&c.store, sid, &run.id, def.outputs).await {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!(run = %run.id, seq, error = %e, "cannot collect a flow step's outputs");
            return Settled::Wait { at_ms: at_retry };
        }
    };
    let outputs = match collected.outputs {
        Ok(o) => o,
        Err(problem) => {
            let reask_id = engine::reask_message_id_gen(&run.id, seq, reask_gen(l, seq));
            if !row.reprompted {
                if !running {
                    return Settled::Wait { at_ms: None };
                }
                if agent_loading_exec(c, l, &row.exec) {
                    return Settled::Wait { at_ms: at_retry };
                }
                return match reask(c, run, row, sid, &reask_id, &problem, def.outputs, true).await {
                    Reasked::Done(s) => s,
                    Reasked::Fatal(code) => fatal_exec(c, l, row, sid, code, expect_turn).await,
                };
            }
            // 补要过：消息真的送出去了才算数；没送出去（崩溃在标记和发送之间）就用同一个 id 再发一次
            let sent = match c.store.find_user_message(sid, &reask_id).await {
                Ok(s) => s.is_some(),
                Err(e) => {
                    tracing::warn!(run = %run.id, seq, error = %e, "cannot look up a flow step's re-ask");
                    return Settled::Wait { at_ms: at_retry };
                }
            };
            if !sent {
                if !running {
                    return Settled::Wait { at_ms: None };
                }
                if agent_loading_exec(c, l, &row.exec) {
                    return Settled::Wait { at_ms: at_retry };
                }
                return match reask(c, run, row, sid, &reask_id, &problem, def.outputs, false).await {
                    Reasked::Done(s) => s,
                    Reasked::Fatal(code) => fatal_exec(c, l, row, sid, code, expect_turn).await,
                };
            }
            // 消息收下了、可是没有哪一轮是它开的，会话也不忙：它在积压里被清掉了（daemon 关停时积压的消息不保留），补要从没送到过。
            // 这和被重启打断一样不怪这一步：记成 `interrupted`（不占次数），重来
            match c.store.turn_of_message(sid, &reask_id).await {
                Ok(Some(_)) => {}
                Ok(None) => return fail_exec(c, l, row, Some(sid), "interrupted".into(), expect_turn).await,
                Err(e) => {
                    tracing::warn!(run = %run.id, seq, error = %e, "cannot look up the turn of a flow step's re-ask");
                    return Settled::Wait { at_ms: at_retry };
                }
            }
            return fail_exec(c, l, row, Some(sid), "bad_output".into(), expect_turn).await;
        }
    };
    // 先收进程再动工作区：之后还有进程在写，提交就不干净
    match c.sessions.retire_agent_for_flow(sid, &run.id, expect_turn).await.into() {
        Retired::Gone => {}
        Retired::Later => return Settled::Wait { at_ms: at_retry },
        Retired::Unconfirmed => return unconfirmed(c, run, row).await,
    }
    let guard = match closeout_guard(c, l, row, expect_turn).await {
        Ok(g) => g,
        Err(outcome) => return outcome,
    };
    let cell = &guard.cell;
    let git = c.worktrees.git();
    let sha: Result<String, git::RunGitError> = async {
        let d = git::open(&c.workspace, &cell.row())?;
        match def.changes {
            FlowChanges::Keep => Ok(git::commit_all(git, &d, def.id, seq).await?.sha),
            _ => {
                let input = match &row.exec.input_sha {
                    Some(s) => s.clone(),
                    None => git::head(git, &d).await?,
                };
                git::discard(git, &d, seq, &input).await?;
                Ok(input)
            }
        }
    }
    .await;
    let sha: String = match sha {
        Ok(s) => s,
        Err(e) => {
            tracing::warn!(run = %run.id, seq, kind = ?e.kind, "a flow step's git close-out failed");
            drop(guard);
            return if running {
                pause_settled(c, run, pause_of(e.kind.pause_reason(), row, Some(e.detail)), None).await
            } else {
                Settled::Wait { at_ms: None }
            };
        }
    };
    let report = (!collected.report.text.is_empty())
        .then(|| FlowReport { text: collected.report.text.clone(), truncated: collected.report.truncated });
    let fin = ExecFinish {
        status: FlowExecStatus::Ok,
        output_sha: Some(sha),
        outputs,
        report,
        error_code: None,
        finished_ms: now(c),
    };
    // 占着 `Committing` 写 `ok`：否则交接过来的 turn 可能在提交和这次写之间开始
    gate_point(c, "before_finish").await;
    let res = finish_exec(c, l, seq, Some(sid), expect_turn, fin).await;
    drop(guard);
    match res {
        Finish::Won | Finish::Lost => Settled::Changed,
        Finish::Busy => Settled::Wait { at_ms: at_retry },
    }
}

/// 这条执行补要输出的消息现在是第几代（`ResumeCloseout::reask_gen`，没记过为 0）。
fn reask_gen(l: &Loaded, seq: u64) -> u32 {
    l.overrides.closeouts.get(&seq).map_or(0, |r| r.reask_gen)
}

/// [`reask`] 的结果。
enum Reasked {
    Done(Settled),
    /// 消息发不出去、而且不会因为等一等就好（`unsupported`、`agent_unavailable`、`not_found` 之类）：执行以这个错误码失败。
    Fatal(String),
}

/// 补要输出：在清单锁里（运行必须仍是 `running`）记 `reprompted`（`mark` 为假时已经记过），再用 `reask_message_id` 发消息。
#[allow(clippy::too_many_arguments)]
async fn reask(
    c: &Arc<Ctx>,
    run: &FlowRun,
    row: &ExecRow,
    sid: &str,
    reask_id: &str,
    problem: &OutputProblem,
    outputs: &BTreeMap<String, FlowOutput>,
    mark: bool,
) -> Reasked {
    let seq = row.exec.seq;
    let retry = Reasked::Done(Settled::Wait { at_ms: Some(now(c) + c.flows.timings().retry_ms) });
    let _w = c.store.todo_lock().lock().await;
    match c.store.flow_run_get(&run.id).await {
        Ok(Some(cur)) if cur.status == FlowRunStatus::Running => {}
        Ok(_) => return Reasked::Done(Settled::Wait { at_ms: None }),
        Err(_) => return retry,
    }
    if mark {
        let wrote: Result<bool, StoreError> = async {
            let mut tx = c.store.pool().begin().await?;
            let won = flow_exec_set_reprompted_on(&mut tx, &run.id, seq).await?;
            tx.commit().await?;
            Ok(won)
        }
        .await;
        match wrote {
            Ok(true) => {}
            Ok(false) => return Reasked::Done(Settled::Changed),
            Err(e) => {
                tracing::warn!(run = %run.id, seq, error = %e, "cannot record a flow step's re-ask");
                return retry;
            }
        }
    }
    let p = SessionSendParams {
        session_id: sid.to_string(),
        message_id: reask_id.to_string(),
        content: compose::reprompt_message(problem, outputs),
        attachments: vec![],
    };
    if let Err(e) = c.sessions.send(&Caller::flow(&run.id), p).await {
        tracing::warn!(run = %run.id, seq, code = ?e.stable_code(), "cannot send a flow step's re-ask");
        // 只有「等一等就好」的错误码重试；别的和开会话失败一样让这次执行失败
        return match e.stable_code() {
            Some(ErrorCode::Busy | ErrorCode::Internal) | None => retry,
            Some(_) => Reasked::Fatal(code_str(&e)),
        };
    }
    Reasked::Done(Settled::Changed)
}

/// 限额恢复后在同一个会话续做（§ 30.8）。消息 id 按这次限额的次数固定，重启后可以用同一个 id 重发。
async fn continue_step(c: &Ctx, run: &FlowRun, row: &ExecRow, sid: &str, expect_turn: Option<u64>) -> Reasked {
    let retry = Reasked::Done(Settled::Wait { at_ms: Some(now(c) + c.flows.timings().retry_ms) });
    let _w = c.store.todo_lock().lock().await;
    match c.store.flow_run_get(&run.id).await {
        Ok(Some(cur)) if cur.status == FlowRunStatus::Running => {}
        Ok(_) => return Reasked::Done(Settled::Changed),
        Err(_) => return retry,
    }
    // 人接手、随后又恢复可能已经清掉旧的续做指令。
    match c.store.flow_run_overrides(&run.id).await {
        Ok(Some(ov))
            if ov.closeouts.get(&row.exec.seq).is_some_and(|r| r.continue_at == Some(expect_turn.unwrap_or(0))) => {}
        Ok(_) => return Reasked::Done(Settled::Changed),
        Err(_) => return retry,
    }
    match c.sessions.flow_locked(sid, |view| check_closeout_turn(c, sid, view, expect_turn, false)).await {
        Ok(true) => {}
        _ => return retry,
    }
    let message_id = engine::continue_message_id(&run.id, row.exec.seq, row.limit_hits);
    match c.store.find_user_message(sid, &message_id).await {
        // 这个旧的限额仍是最近结束的一轮，但续做已经收下且会话不忙：关停时积压没有保留。
        Ok(Some(_)) => return Reasked::Fatal("interrupted".into()),
        Ok(None) => {}
        Err(_) => return retry,
    }
    let params = SessionSendParams {
        session_id: sid.into(),
        message_id,
        content: "Continue the task from where you stopped.".into(),
        attachments: vec![],
    };
    match c.sessions.send(&Caller::flow(&run.id), params).await {
        Ok(_) => Reasked::Done(Settled::Changed),
        Err(e) if matches!(e.stable_code(), Some(ErrorCode::Busy | ErrorCode::Internal) | None) => retry,
        Err(e) => Reasked::Fatal(code_str(&e)),
    }
}

/// 运行已经取消：退役取消那一刻所有在跑执行的会话进程，绝不提交、不存引用、不启动。
async fn retire_cancelled(c: &Arc<Ctx>, l: &Loaded) -> Next {
    let sids: Vec<_> = l
        .execs
        .iter()
        .rev()
        .filter(|e| e.kind == FlowExecKind::Agent)
        .filter(|e| e.exec.error.as_ref().is_some_and(|x| x.code == "cancelled"))
        .filter_map(|e| e.exec.session_id.clone())
        .collect();
    let mut wait = false;
    for sid in sids {
        // 取消之后人可能在这个会话里接着用（运行结束后它和普通会话一样）：只收运行自己留下的进程
        match super::runs::run_owns_session_process(&c.store, &sid, &l.run.id).await {
            Ok(true) => {}
            Ok(false) => continue,
            Err(e) => {
                tracing::warn!(run = %l.run.id, error = %e, "cannot read the turns of a cancelled flow run's session");
                return Next::Idle { at_ms: Some(now(c) + c.flows.timings().retry_ms), hold: None };
            }
        }
        match c.sessions.retire_agent(&sid, true).await.into() {
            // 取消的 turn 还没收完：之后会话的状态变化会叫醒这次运行，再来一次
            Retired::Later => {
                wait = true;
            }
            Retired::Unconfirmed => {
                tracing::warn!(run = %l.run.id, "the agent process of a cancelled flow run did not confirm its exit");
            }
            Retired::Gone => {}
        }
    }
    if wait {
        Next::Idle { at_ms: Some(now(c) + c.flows.timings().retry_ms), hold: None }
    } else {
        Next::Exit
    }
}

// ---------------------------------------------------------------- 写执行

/// [`finish_exec`] 的结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Finish {
    /// 写成功了。
    Won,
    /// 会话还没闲下来（人的消息在这当中开了 turn、排队），或者最近的一轮不是看到的那一轮：这次不写，下一次 pass 重新收尾。
    Busy,
    /// 条件不成立（执行已经结束了、运行被取消时记成了 `failed`）。
    Lost,
}

/// 一条执行 `running → ok / failed`（[`flow_exec_finish_on`]）：清单锁 → `Sessions::flow_locked(session_id)` → 锁里看到会话 `busy`、
/// 或者会话最新的一轮已经不是 pass 看到的那一轮（`expect_turn`；一整轮可以在 `observe` 和这把锁之间开始又结束）就不写 → 事务 → 提交 →
/// `flow.run_exec`、名额变化。`session_id` 为 `None`（还没开会话就失败了）时不取会话锁。
async fn finish_exec(
    c: &Arc<Ctx>,
    l: &Loaded,
    seq: u64,
    session_id: Option<&str>,
    expect_turn: Option<u64>,
    fin: ExecFinish,
) -> Finish {
    let _w = c.store.todo_lock().lock().await;
    let run = &l.run;
    match c.store.flow_run_get(&run.id).await {
        Ok(Some(r)) if r.pause.as_ref().is_some_and(|p| p.seq == Some(seq) && closeout_suspended(p)) => {
            return Finish::Busy
        }
        Ok(_) => {}
        Err(_) => return Finish::Busy,
    }
    let fin = &fin;
    let write = async move {
        let mut tx = c.store.pool().begin().await?;
        let won = flow_exec_finish_on(&mut tx, &run.id, seq, fin).await?;
        tx.commit().await?;
        Ok::<_, StoreError>(if won { Finish::Won } else { Finish::Lost })
    };
    let res = match session_id {
        None => write.await,
        Some(sid) => {
            let skip_background = skips_background(l, seq, expect_turn);
            c.sessions
                .flow_locked(sid, |view| async move {
                    if !check_closeout_turn(c, sid, view, expect_turn, skip_background).await? {
                        return Ok(Finish::Busy);
                    }
                    write.await
                })
                .await
        }
    };
    match res {
        Ok(Finish::Won) => {
            announce_exec(c, &run.id, seq).await;
            c.sessions.flow_signal().capacity_changed();
            Finish::Won
        }
        Ok(other) => other,
        Err(e) => {
            tracing::warn!(run = %run.id, seq, error = %e, "cannot write a flow step's end");
            Finish::Busy
        }
    }
}

fn skips_background(l: &Loaded, seq: u64, expect_turn: Option<u64>) -> bool {
    l.overrides.closeouts.get(&seq).is_some_and(|r| r.skip_background_at == Some(expect_turn.unwrap_or(0)))
}

async fn check_closeout_turn(
    c: &Ctx,
    sid: &str,
    view: Option<crate::sessions::FlowSessionView>,
    expect_turn: Option<u64>,
    skip_background: bool,
) -> Result<bool, StoreError> {
    let Some(view) = view else { return Ok(true) };
    if if skip_background { view.busy_without_background } else { view.busy } {
        return Ok(false);
    }
    let turns = c.store.session_turns_desc(sid, 1).await?;
    Ok(match turns.first() {
        Some(t) => t.ended_ms.is_some() && Some(t.turn_id) == expect_turn,
        None => expect_turn.is_none(),
    })
}

/// 把一条执行此刻的样子发给客户端（`flow.run_exec`）。
pub(super) async fn announce_exec(c: &Ctx, run_id: &str, seq: u64) {
    match c.store.flow_exec_get(run_id, seq).await {
        Ok(Some(exec)) => c.clients.broadcast(methods::FLOW_RUN_EXEC, FlowRunExec { run_id: run_id.to_string(), exec }),
        Ok(None) => {}
        Err(e) => tracing::warn!(run = %run_id, seq, error = %e, "cannot read a flow step to announce it"),
    }
}

/// 把运行此刻的样子发给客户端（`flow.run_changed`）。清单锁里调，读取最新的车道 hold 快照：
/// 读和发之间别的写插不进来，旧的不会压在新的上面。
async fn announce_run(c: &Ctx, run_id: &str, no_hold: bool) {
    match c.store.flow_run_get(run_id).await {
        Ok(Some(mut run)) => {
            if !no_hold {
                c.flows.fill_hold(&mut run);
            }
            c.clients.broadcast(methods::FLOW_RUN_CHANGED, FlowRunChanged { run });
        }
        Ok(None) => {}
        Err(e) => tracing::warn!(run = %run_id, error = %e, "cannot read a flow run to announce it"),
    }
}

// ---------------------------------------------------------------- 启动

/// [`start_step`] 的结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Started {
    /// 后台任务结束时自己叫醒调度器。
    Background,
    /// 建了执行（也可能紧接着开了会话或者失败了）：重新 [`load`]。
    Started,
    /// 没启动，等着（§ 30.7 启动前检查第 1、2 条）。
    Held(FlowHold),
    /// 运行暂停了（上限、截止时间、今天的次数、worktree、git 状态）：重新 [`load`]。
    Paused,
    /// 暂时不能启动（worktree 正被占着、agent 还在 `Loading`），到 `at_ms` 再看。
    Retry { at_ms: u64 },
    /// 运行在这当中不在 `running` 了（被取消、被暂停），或者别的写先到了：重新 [`load`]。
    Gone,
    /// 测试钩子 `stop_after_exec_insert`：执行建好了、会话没开（模拟这当中崩溃）。
    Crashed,
}

/// § 30.7 的启动前检查。等 worktree 时名额、配置、命令和时间都可能变化，插入前再核对。
pub async fn start_step(
    c: &Arc<Ctx>,
    l: &Loaded,
    node: &str,
    at: &[FlowAt],
    attempt: u32,
    retry_of: Option<u64>,
) -> Started {
    start_step_in_lane(c, l, node, at, attempt, retry_of, None).await
}

#[allow(clippy::too_many_arguments)]
async fn start_step_in_lane(
    c: &Arc<Ctx>,
    l: &Loaded,
    node: &str,
    at: &[FlowAt],
    attempt: u32,
    retry_of: Option<u64>,
    lane: Option<u32>,
) -> Started {
    let t = c.flows.timings();
    let run = &l.run;
    let n = now(c);
    let later = Started::Retry { at_ms: n + t.retry_ms };
    let step = engine::find_node(&l.flow.body, node);
    let agent = matches!(step, Some(FlowNode::Agent { .. }));
    let judge = matches!(step, Some(FlowNode::Judge { .. }));
    let pause_at = |reason: FlowPauseReason, detail: Option<&str>| FlowPause {
        reason,
        node: Some(node.to_string()),
        seq: None,
        resume_at_ms: None,
        detail: detail.map(str::to_string),
    };
    // 1. 启动前检查
    let config = match c.store.flow_config_get().await {
        Ok(v) => v,
        Err(e) => return db_failed(&run.id, &e, later),
    };
    if config.paused {
        return Started::Held(FlowHold::NodePaused);
    }
    // 放到别的节点上跑的检查（§ 30.22）：不占本节点的名额，按那个节点的上限算
    let remote = matches!(step, Some(FlowNode::Check { .. })).then(|| run.checks.get(node)).flatten();
    if let Some(target) = remote {
        match super::remote::has_room(c, &target.node).await {
            Ok(true) => {}
            Ok(false) => return Started::Held(FlowHold::Capacity),
            Err(e) => return db_failed(&run.id, &e, later),
        }
    }
    if !judge && remote.is_none() {
        let cap = capacity(c, config.max_sessions, agent);
        match c.store.flow_active_sessions().await {
            Ok(active) if active >= cap => return Started::Held(FlowHold::Capacity),
            Ok(_) => {}
            Err(e) => return db_failed(&run.id, &e, later),
        }
    }
    if agent {
        if crate::twin::human_reserve_reached(c).await {
            return Started::Held(FlowHold::Capacity);
        }
        if agent_loading(c, l, node) {
            return later;
        }
        // 镜像角色等源节点恢复，不建执行、不计派发（§ 30.16）。检查命令和判断不依赖角色。
        if role_agent(l, node).is_some_and(|a| is_mirrored(a) && !agent_ready(c, a)) {
            let pause = pause_at(FlowPauseReason::AgentUnavailable, Some(AwayKind::NotReady.as_str()));
            return paused(c, pause_run(c, run, pause, None).await);
        }
        if run.dispatches >= run.limits.max_dispatches {
            return paused(c, pause_run(c, run, pause_at(FlowPauseReason::Limit, None), None).await);
        }
    }
    let expired = || run.limits.deadline_ms.is_some_and(|d| now(c) >= d);
    if expired() {
        return paused(c, pause_run(c, run, pause_at(FlowPauseReason::Deadline, None), None).await);
    }
    if agent {
        match super::runs::today_dispatches(c).await {
            Ok(today) if today >= config.daily_dispatches => {
                return paused(c, pause_run(c, run, pause_at(FlowPauseReason::Budget, None), None).await);
            }
            Ok(_) => {}
            Err(_) => return later,
        }
        match c.store.flow_run_stored_bytes(&run.id).await {
            Ok(bytes) if bytes >= MAX_STORED_BYTES => {
                return paused(c, pause_run(c, run, pause_at(FlowPauseReason::Error, Some("too_large")), None).await);
            }
            Ok(_) => {}
            Err(e) => return db_failed(&run.id, &e, later),
        }
    }
    if let Some(FlowNode::Check { name, .. }) = step.filter(|_| remote.is_none()) {
        match super::checks::definitions(c, &run.project).await {
            Ok(defs) if defs.iter().any(|d| d.name == *name) => {}
            Ok(_) => {
                return paused(c, pause_run(c, run, pause_at(FlowPauseReason::Check, Some("undefined")), None).await)
            }
            Err(_) => return later,
        }
    }
    let prepared = if judge {
        None
    } else {
        // 远程检查没有碰过这边的 worktree，重来前没有要恢复的
        let retry_of = retry_of.filter(|_| remote.is_none());
        match prepare_tree(c, l, node, retry_of, later, lane).await {
            Ok(tree) => Some(tree),
            Err(status) => return status,
        }
    };
    gate_point(c, "before_dispatch_lock").await;
    let lock = c.store.todo_lock().lock().await;
    if *c.shutdown_tx.borrow() {
        return Started::Gone;
    }
    let config = match c.store.flow_config_get().await {
        Ok(v) if v.paused => return Started::Held(FlowHold::NodePaused),
        Ok(v) => v,
        Err(e) => return db_failed(&run.id, &e, later),
    };
    if let Some(target) = remote {
        match super::remote::has_room(c, &target.node).await {
            Ok(true) => {}
            Ok(false) => return Started::Held(FlowHold::Capacity),
            Err(e) => return db_failed(&run.id, &e, later),
        }
    }
    if !judge && remote.is_none() {
        match c.store.flow_active_sessions().await {
            Ok(active) if active >= capacity(c, config.max_sessions, agent) => {
                return Started::Held(FlowHold::Capacity)
            }
            Ok(_) => {}
            Err(e) => return db_failed(&run.id, &e, later),
        }
    }
    if expired() {
        drop(lock);
        return paused(c, pause_run(c, run, pause_at(FlowPauseReason::Deadline, None), None).await);
    }
    let seq = run.last_seq + 1;
    let mut job = None;
    let kind = match step {
        Some(FlowNode::Agent { .. }) => {
            match super::runs::today_dispatches(c).await {
                Ok(today) if today >= config.daily_dispatches => {
                    drop(lock);
                    return paused(c, pause_run(c, run, pause_at(FlowPauseReason::Budget, None), None).await);
                }
                Ok(_) => {}
                Err(_) => return later,
            }
            FlowExecKind::Agent
        }
        Some(FlowNode::Check { .. }) if remote.is_some() => FlowExecKind::Check,
        Some(FlowNode::Check { name, .. }) => {
            let Ok(defs) = super::checks::definitions(c, &run.project).await else { return later };
            let Some(def) = defs.into_iter().find(|d| d.name == *name) else {
                drop(lock);
                return paused(c, pause_run(c, run, pause_at(FlowPauseReason::Check, Some("undefined")), None).await);
            };
            let cwd = prepared.as_ref().expect("check worktree").dir.clone();
            let env = c.env.clone();
            job = Some(Box::pin(async move { super::check::run(&env, &def, &cwd).await }) as BackgroundJob);
            FlowExecKind::Check
        }
        Some(FlowNode::Judge { question, values, .. }) => {
            use crate::judge::service::{Position, ServiceError};
            let permit = match c.judge.begin(Position::Flow).await {
                Ok(p) => p,
                Err(ServiceError::Busy) => return Started::Held(FlowHold::Judge),
                Err(ServiceError::Call(_)) => return later,
                Err(err) => {
                    drop(lock);
                    let detail = if matches!(err, ServiceError::NotConfigured) { "not_configured" } else { "budget" };
                    return paused(c, pause_run(c, run, pause_at(FlowPauseReason::Judge, Some(detail)), None).await);
                }
            };
            let Ok(Some(todo)) = c.store.todo_get(&run.todo_id).await else { return later };
            let execs = l.exec_list();
            let resolved = engine::inputs_for(&l.flow, &execs, node, at);
            let inputs: Vec<_> = resolved
                .iter()
                .map(|i| InputContext { answer: i.answer, label: &i.label, output: &i.output, value: i.value })
                .collect();
            let item = engine::current_item(&l.flow, &execs, at).map(|i| ItemContext {
                index: i.index,
                count: i.count,
                fields: i.fields,
                value: i.value,
                start_sha: "",
            });
            let (title, body) = l.goal_text(&todo);
            let req = super::judge::request(question, values, title, body, l.rework_note.as_deref(), item, &inputs);
            job = Some(Box::pin(super::judge::call(permit, req, values.clone())));
            FlowExecKind::Judge
        }
        _ => {
            drop(lock);
            return paused(c, pause_run(c, run, pause_at(FlowPauseReason::Error, Some("unsupported")), None).await);
        }
    };
    let exec = FlowExec {
        lane,
        merge: None,
        remote_node: remote.map(|target| target.node.clone()),
        branch: None,
        seq,
        node: node.to_string(),
        at: at.to_vec(),
        attempt,
        status: FlowExecStatus::Running,
        session_id: None,
        input_sha: prepared.as_ref().map(|p| p.head.clone()),
        output_sha: None,
        outputs: BTreeMap::new(),
        draft: None,
        report: None,
        error: None,
        decided_by: None,
        started_ms: now(c),
        finished_ms: None,
    };
    let inserted: Result<bool, StoreError> = async {
        let mut tx = c.store.pool().begin().await?;
        let won = if agent {
            flow_run_bump_dispatches_on(&mut tx, &run.id, run.last_seq).await?
        } else {
            super::run_store::advance_on(&mut tx, run).await?
        };
        if !won {
            return Ok(false);
        }
        flow_exec_insert_on(&mut tx, &run.id, kind, &exec).await?;
        tx.commit().await?;
        Ok(true)
    }
    .await;
    match inserted {
        Ok(true) => {}
        Ok(false) => return Started::Gone,
        Err(e) => return db_failed(&run.id, &e, later),
    }
    // 开始派发后这条车道上一次的 hold 不再对；广播派发次数前清掉它，保留其他车道的 hold。
    c.flows.started_lane(&run.id, lane);
    announce_run(c, &run.id, false).await;
    announce_exec(c, &run.id, seq).await;
    c.sessions.todo_signal().mark_dirty(&run.todo_id);
    #[cfg(any(test, feature = "testing"))]
    if c.flows.hooks.stop_after_exec_insert.load(std::sync::atomic::Ordering::SeqCst) {
        return Started::Crashed;
    }
    if let Some(job) = job {
        c.flows.tasks.start(c, &run.id, seq, kind == FlowExecKind::Check, job);
        return Started::Background;
    }
    if remote.is_some() {
        // 执行记录已经在库里：发不出东西时下一次 pass 的收尾会按快照对不上处理
        if let Some(job) = remote_job(l, &exec, true) {
            start_remote(c, job);
        }
        return Started::Background;
    }
    let cell = prepared.expect("agent worktree").cell;
    // 5. 开会话
    let mut execs = l.exec_list();
    execs.push(exec.clone());
    // `flow.dispatch` 的审计由 `create_locked` 记（补开会话的路径也要记，每个 seq 一次）
    let opened = create_locked(c, l, &execs, &exec, &cell).await;
    if matches!(opened, Opened::NotReady) {
        // 会话开不了：这一刻 agent 不是 ready。执行留着（没有会话），暂停等它回来；`pause_run` 自己取清单锁
        drop(lock);
        let pause = FlowPause {
            reason: FlowPauseReason::AgentUnavailable,
            node: Some(node.to_string()),
            seq: Some(seq),
            resume_at_ms: None,
            detail: Some(AwayKind::NotReady.as_str().into()),
        };
        pause_run(c, run, pause, Some(seq)).await;
    }
    Started::Started
}

type BackgroundJob = std::pin::Pin<Box<dyn std::future::Future<Output = super::background::Completion> + Send>>;

fn capacity(c: &Ctx, max: u32, agent: bool) -> u32 {
    if agent {
        max.min(c.config.get().sessions.max_concurrent.saturating_sub(1) as u32)
    } else {
        max
    }
}

struct Prepared {
    cell: Arc<WtCell>,
    head: String,
    dir: std::path::PathBuf,
}

/// 两种使用运行分支的步骤共用复核和重试前恢复。
async fn prepare_tree(
    c: &Arc<Ctx>,
    l: &Loaded,
    node: &str,
    retry_of: Option<u64>,
    later: Started,
    lane: Option<u32>,
) -> Result<Prepared, Started> {
    let run = &l.run;
    let pause_at = |reason, detail: Option<&str>| FlowPause {
        reason,
        node: Some(node.into()),
        seq: None,
        resume_at_ms: None,
        detail: detail.map(str::to_owned),
    };
    // 2. worktree
    let cell = match ensure_worktree(c, &run.id, lane).await {
        Ok(cell) => cell,
        Err(p) => {
            return Err(match p.kind {
                WtProblemKind::Busy => later,
                WtProblemKind::Finished => Started::Gone,
                WtProblemKind::Broken => {
                    paused(c, pause_run(c, run, pause_at(FlowPauseReason::Worktree, Some(&p.detail)), None).await)
                }
            });
        }
    };
    // 3. 看状态、重来前恢复、读 HEAD（占着 `Committing`，不持锁）
    let git = c.worktrees.git();
    let (head, dir) = {
        let Some(guard) = GitGuard::begin(c, &cell) else { return Err(later) };
        let res = async {
            let d = git::open(&c.workspace, &cell.row())?;
            git::check_state(git, &d).await?;
            if let Some(failed_seq) = retry_of {
                let input = l.execs.iter().find(|e| e.exec.seq == failed_seq).and_then(|e| e.exec.input_sha.clone());
                if let Some(input) = input {
                    git::discard(git, &d, failed_seq, &input).await?;
                }
            }
            git::head(git, &d).await.map(|head| (head, d.path().to_owned()))
        }
        .await;
        drop(guard);
        match res {
            Ok(h) => h,
            Err(e) => {
                tracing::warn!(run = %run.id, kind = ?e.kind, "a flow step's git preparation failed");
                return Err(paused(c, pause_run(c, run, pause_at(e.kind.pause_reason(), Some(&e.detail)), None).await));
            }
        }
    };
    Ok(Prepared { cell, head, dir })
}

/// 暂停写成功了就重新读；没成功（运行已经不在 `running`，或者写库出错）：暂停写库出错时稍后再试，不在这一次 pass 里原地重来。
fn paused(c: &Ctx, won: bool) -> Started {
    if won {
        Started::Paused
    } else {
        Started::Retry { at_ms: now(c) + c.flows.timings().retry_ms }
    }
}

fn db_failed(run_id: &str, e: &StoreError, later: Started) -> Started {
    tracing::warn!(run = %run_id, error = %e, "cannot read or write a flow run");
    later
}

/// [`open_session`] / [`create_locked`] 的结果。
#[derive(Debug, Clone, PartialEq, Eq)]
enum Opened {
    /// 会话在了，已经记在执行上。
    Session(String),
    /// 会话建不出来，执行已经记成 `failed`（错误码）。
    Failed(String),
    /// 运行或执行在这当中变了（不在 `running`、执行结束了）：什么都没留下。
    Lost,
    /// worktree 复核不过，运行暂停了。
    Paused,
    /// 暂时开不了（worktree 被占着、agent 在 `Loading`）。
    Later(u64),
    /// 镜像角色的 agent 此刻不是 ready，开会话被拒（`agent_unavailable`）：什么都没留下，执行仍是没有会话的 `running`。
    /// 由调用方（已经放开清单锁之后）暂停 `agent_unavailable`（`not_ready`）。
    NotReady,
}

/// 一条还没有会话的 `running` 执行：补开会话（启动时崩溃在中间、或者 daemon 重启之后）。不持锁进入。
async fn open_session(c: &Arc<Ctx>, l: &Loaded, row: &ExecRow) -> Opened {
    let later = Opened::Later(now(c) + c.flows.timings().retry_ms);
    let run = &l.run;
    if agent_loading_exec(c, l, &row.exec) {
        return later;
    }
    let cell = match ensure_worktree(c, &run.id, row.exec.lane).await {
        Ok(cell) => cell,
        Err(p) => {
            return match p.kind {
                WtProblemKind::Busy => later,
                WtProblemKind::Finished => Opened::Lost,
                WtProblemKind::Broken => {
                    let pause = pause_of(FlowPauseReason::Worktree, row, Some(p.detail));
                    if pause_run(c, run, pause, None).await {
                        Opened::Paused
                    } else {
                        Opened::Lost
                    }
                }
            };
        }
    };
    let pause = || FlowPause {
        reason: FlowPauseReason::AgentUnavailable,
        node: Some(row.exec.node.clone()),
        seq: Some(row.exec.seq),
        resume_at_ms: None,
        detail: Some(AwayKind::NotReady.as_str().into()),
    };
    // 镜像角色的 agent 不是 ready：不去开会话，暂停等它回来（不算失败）
    if role_agent_exec(l, &row.exec).is_some_and(|a| is_mirrored(a) && !agent_ready(c, a)) {
        return if pause_run(c, run, pause(), Some(row.exec.seq)).await { Opened::Paused } else { Opened::Lost };
    }
    let opened = {
        let _w = c.store.todo_lock().lock().await;
        create_locked(c, l, &l.exec_list(), &row.exec, &cell).await
    };
    if matches!(opened, Opened::NotReady) {
        return if pause_run(c, run, pause(), Some(row.exec.seq)).await { Opened::Paused } else { Opened::Lost };
    }
    opened
}

/// 这一步的 agent 还在 `Loading`（daemon 刚启动、第一次探测没跑完）：发消息、开会话都先等。
fn agent_loading(c: &Ctx, l: &Loaded, node: &str) -> bool {
    agent_def(&l.flow.body, node)
        .and_then(|d| l.run.roles.get(d.role))
        .and_then(|r| c.agents.info(&r.agent))
        .is_some_and(|i| i.status == AgentStatus::Loading)
}

fn code_str(e: &RpcError) -> String {
    e.stable_code()
        .and_then(|c| serde_json::to_value(c).ok())
        .and_then(|v| v.as_str().map(str::to_string))
        .unwrap_or_else(|| "error".into())
}

/// 开会话并记在执行上（调用方持清单锁）：运行必须仍是 `running`、执行必须仍是没有会话的 `running`。先按 `exec_message_id`
/// 找已经建出来的会话（不重新组装：内容变了 `message_id` 就对不上）；找不到才组装消息、`create_for_flow`。记不上就用
/// `Caller::flow(run_id)` 把刚建的会话删掉；建不出来就把执行记成 `failed`。
async fn create_locked(c: &Arc<Ctx>, l: &Loaded, execs: &[FlowExec], exec: &FlowExec, cell: &Arc<WtCell>) -> Opened {
    if exec.merge.is_some() && c.store.flow_merge_dispatch(&l.run.id, exec.seq).await.is_err() {
        return later_of(c);
    }
    #[cfg(any(test, feature = "testing"))]
    if exec.merge.is_some() && c.flows.hooks.stop_after_merge_dispatch.load(std::sync::atomic::Ordering::SeqCst) {
        return Opened::Later(now(c) + 60_000);
    }
    let opened = create_inner(c, l, execs, exec, cell).await;
    // `flow.dispatch`：会话建出来（或者认领了崩溃时留下的）、或者建不出来时记一次，每个 seq 只走到这里一次
    let session_id = match &opened {
        Opened::Session(sid) => Some(sid.clone()),
        Opened::Failed(_) => None,
        _ => return opened,
    };
    let run = &l.run;
    let (role, agent) = match agent_def_for(l, exec) {
        Some(d) => (Some(d.role), run.roles.get(d.role).map(|r| r.agent.clone())),
        None => (None, None),
    };
    let mut detail = json!({"seq":exec.seq,"node":exec.node,"attempt":exec.attempt,"role":role,"agent":agent,"session_id":session_id});
    if exec.merge.is_some() {
        detail["merge"] = json!(true);
    }
    c.audit.record(&Caller::flow(&run.id), "flow.dispatch", Some(&run.id), detail).await;
    opened
}

async fn create_inner(c: &Arc<Ctx>, l: &Loaded, execs: &[FlowExec], exec: &FlowExec, cell: &Arc<WtCell>) -> Opened {
    let run = &l.run;
    let seq = exec.seq;
    let later = Opened::Later(now(c) + c.flows.timings().retry_ms);
    match c.store.flow_run_get(&run.id).await {
        Ok(Some(cur)) if cur.status == FlowRunStatus::Running => {}
        Ok(_) => return Opened::Lost,
        Err(_) => return later,
    }
    match c.store.flow_exec_get(&run.id, seq).await {
        Ok(Some(e)) if e.status == FlowExecStatus::Running && e.session_id.is_none() => {}
        Ok(_) => return Opened::Lost,
        Err(_) => return later,
    }
    let mid = engine::exec_message_id(&run.id, seq);
    // 已经建出来的会话（崩溃在建会话之后、记上之前）
    match c.store.find_session_by_message(&mid).await {
        Ok(Some(sid)) => return adopt(c, &run.id, seq, sid).await,
        Ok(None) => {}
        Err(_) => return later,
    }
    // 会话行已经建了、第一条消息还没落库（崩溃在 `create_session` 里面，行先于消息）：这样的会话没有 turn，认领它的话收尾会当成
    // 「什么都没跑成」暂停 `taken_over`，所以删掉重新建（`message_id` 不变）。但只删真正空的：重启之后它的 `flow_seq` 和当前执行
    // 一样，人可以往里发消息；有消息、turn、积压的认领下来，收尾按普通的会话判断（人开的 turn 就是接手）
    match sqlx::query_scalar::<_, String>("SELECT id FROM sessions WHERE flow_run_id = ? AND flow_seq = ?")
        .bind(&run.id)
        .bind(seq as i64)
        .fetch_all(c.store.pool())
        .await
    {
        Ok(orphans) => {
            for sid in orphans {
                match c.sessions.delete_if_empty(&Caller::flow(&run.id), &sid).await {
                    Ok(true) => {}
                    Ok(false) => return adopt(c, &run.id, seq, sid).await,
                    Err(e) => {
                        tracing::warn!(run = %run.id, seq, code = ?e.stable_code(), "cannot remove a half-created flow session");
                        return later;
                    }
                }
            }
        }
        Err(_) => return later,
    }
    let Some(def) = agent_def_for(l, exec) else {
        return fail_create(c, &run.id, seq, "error".into()).await;
    };
    let Some(role) = run.roles.get(def.role) else { return fail_create(c, &run.id, seq, "error".into()).await };
    let todo = match c.store.todo_get(&run.todo_id).await {
        Ok(Some(t)) => t,
        Ok(None) => return Opened::Lost,
        Err(_) => return later,
    };
    // 消息
    let (goal_title, goal_body) = l.goal_text(&todo);
    let resolved = engine::inputs_for(&l.flow, execs, &exec.node, &exec.at);
    let item = engine::current_item(&l.flow, execs, &exec.at);
    let item_sha =
        engine::item_start_sha(&l.flow, execs, &exec.at).or_else(|| exec.input_sha.clone()).unwrap_or_default();
    let message = if exec.merge.is_some() {
        parallel::message(l, exec, &todo, def.prompt, role.no_push)
    } else {
        compose::compose_message(&ComposeInput {
            prompt: def.prompt,
            goal_title,
            goal_body,
            rework_note: l.rework_note.as_deref(),
            item: item.as_ref().map(|i| ItemContext {
                index: i.index,
                count: i.count,
                fields: i.fields,
                value: i.value,
                start_sha: &item_sha,
            }),
            parallel_sha: exec
                .lane
                .and_then(|no| l.lanes.iter().find(|l| l.lane.no == no))
                .map(|l| l.lane.fork_sha.as_str()),
            run_start_sha: &l.base_sha,
            inputs: resolved
                .iter()
                .map(|i| InputContext { answer: i.answer, label: &i.label, output: &i.output, value: i.value })
                .collect(),
            changes: def.changes,
            no_push: role.no_push,
            outputs: def.outputs,
        })
    };
    // 设置：`no_push` 只在 agent 声明了这个选项时写
    let info = c.agents.info(&role.agent);
    let mut settings = SessionSettings {
        model: role.model.clone(),
        thinking: role.thinking.clone(),
        mode: (!role.mode.is_empty()).then(|| role.mode.clone()),
        ..Default::default()
    };
    if info
        .as_ref()
        .is_some_and(|i| i.options.iter().any(|o| o.id == OPTION_NO_PUSH && o.kind == ConfigOptionKind::Bool))
    {
        settings.options.insert(OPTION_NO_PUSH.to_string(), json!(role.no_push));
    }
    let rules = if info.as_ref().is_some_and(|i| i.capabilities.system_prompt) {
        match crate::rules::injection_for(&c.store, &c.workspace, Some(&run.project)).await {
            Ok(r) => r,
            // 规则读不出来就不能开会话：无人值守的 agent 不带「不要 push」之类的规则不能跑（同 § 23.5 的 `todo.dispatch`）；
            // 执行留着没有会话，下一次 pass 走同一条路再试
            Err(e) => {
                tracing::warn!(run = %run.id, seq, error = %e, "cannot read the rules for a flow step");
                return later;
            }
        }
    } else {
        None
    };
    let params = SessionCreateParams {
        project: Some(run.project.clone()),
        agent: role.agent.clone(),
        prompt: Some(message),
        message_id: Some(mid),
        settings,
        attachments: vec![],
        workspace: None,
        origin_session: None,
    };
    let link = FlowLink {
        todo_id: run.todo_id.clone(),
        run_id: run.id.clone(),
        seq,
        node: exec.node.clone(),
        title: match &exec.merge {
            Some(m) => format!("{} · {} · merge #{}", run.flow_name, def.title.unwrap_or(def.id), m.index),
            None => format!("{} · {}", run.flow_name, def.title.unwrap_or(def.id)),
        },
        worktree: cell.clone(),
    };
    let caller = Caller::flow(&run.id);
    let summary = match c.sessions.create_for_flow(&caller, params, link, rules).await {
        Ok(s) => s,
        Err(e) => {
            tracing::warn!(run = %run.id, seq, code = ?e.stable_code(), "cannot create a flow step's session");
            if e.stable_code() == Some(ErrorCode::AgentUnavailable) && is_mirrored(&role.agent) {
                return Opened::NotReady;
            }
            return fail_create(c, &run.id, seq, code_str(&e)).await;
        }
    };
    match set_session(c, &run.id, seq, &summary.id).await {
        Ok(true) => {}
        Ok(false) | Err(_) => {
            // 记不上（执行结束了、写库失败）：刚建的会话不留。这里等进程、碰文件系统而且还持着清单锁：只在这条罕见的路径上
            // （执行刚被取消、写库出错）才走到，删的是刚建的会话，不值得为它把整个开会话挪出锁外
            let del = SessionDeleteParams {
                session_id: summary.id.clone(),
                worktree: WorktreeDisposal::Auto,
                delete_branch: false,
            };
            if let Err(e) = c.sessions.delete_with(&caller, del).await {
                tracing::warn!(run = %run.id, seq, code = ?e.stable_code(), "cannot remove a flow session that was not recorded");
            }
            return Opened::Lost;
        }
    }
    announce_exec(c, &run.id, seq).await;
    let dangerous = match (&summary.settings.mode, &info) {
        (Some(m), Some(i)) => c.agents.is_dangerous_mode(&summary.agent, i, m),
        _ => false,
    };
    c.audit
        .record(
            &caller,
            "session.create",
            Some(&summary.id),
            json!({
                "agent": summary.agent,
                "project": summary.project,
                "model": summary.settings.model,
                "thinking": summary.settings.thinking,
                "mode": summary.settings.mode,
                "dangerous": dangerous,
                "with_prompt": true,
                "env_keys": Vec::<String>::new(),
                "flow_run": true,
            }),
        )
        .await;
    Opened::Session(summary.id)
}

/// 认领一个已经存在的会话（调用方持清单锁）：核对它确实是这条执行的（`flow_run` 是 `(run, seq)`）再记上。
async fn adopt(c: &Ctx, run_id: &str, seq: u64, sid: String) -> Opened {
    let later = later_of(c);
    match c.sessions.get_summary(&sid).await {
        Ok(s) if s.flow_run.as_ref().is_some_and(|f| f.run_id == run_id && f.seq == seq) => {}
        Ok(_) => {
            tracing::warn!(run = %run_id, seq, "a session found for a flow step belongs to another step");
            return fail_create(c, run_id, seq, "error".into()).await;
        }
        Err(_) => return later,
    }
    match set_session(c, run_id, seq, &sid).await {
        Ok(true) => {
            announce_exec(c, run_id, seq).await;
            Opened::Session(sid)
        }
        Ok(false) => Opened::Lost,
        Err(_) => later,
    }
}

/// 给一条 `running` 且没有会话的执行记上会话 id。
async fn set_session(c: &Ctx, run_id: &str, seq: u64, sid: &str) -> Result<bool, StoreError> {
    let mut tx = c.store.pool().begin().await?;
    let won = flow_exec_set_session_on(&mut tx, run_id, seq, sid).await?;
    if won {
        tx.commit().await?;
    }
    Ok(won)
}

/// 会话建不出来：把执行记成 `failed`（调用方持清单锁，执行没有会话，不取会话锁）。
async fn fail_create(c: &Ctx, run_id: &str, seq: u64, code: String) -> Opened {
    let fin = ExecFinish {
        status: FlowExecStatus::Failed,
        output_sha: None,
        outputs: BTreeMap::new(),
        report: None,
        error_code: Some(code.clone()),
        finished_ms: now(c),
    };
    let wrote: Result<bool, StoreError> = async {
        let mut tx = c.store.pool().begin().await?;
        let won = flow_exec_finish_on(&mut tx, run_id, seq, &fin).await?;
        tx.commit().await?;
        Ok(won)
    }
    .await;
    match wrote {
        Ok(true) => {
            if let Ok(Some(exec)) = c.store.flow_exec_get(run_id, seq).await {
                if exec.merge.is_some() {
                    parallel::audit_merge(c, run_id, &exec).await;
                    c.flows.started_lane(run_id, exec.merge.as_ref().map(|m| m.lane));
                    announce_run(c, run_id, false).await;
                }
            }
            announce_exec(c, run_id, seq).await;
            c.sessions.flow_signal().capacity_changed();
            Opened::Failed(code)
        }
        Ok(false) => Opened::Lost,
        Err(_) => later_of(c),
    }
}

fn later_of(c: &Ctx) -> Opened {
    Opened::Later(now(c) + c.flows.timings().retry_ms)
}

// ---------------------------------------------------------------- 状态的写

/// 在事务里读 `last_seq`（只在清单锁里写）。
async fn last_seq_on(conn: &mut Conn, run_id: &str) -> Result<u64, StoreError> {
    let n: i64 =
        sqlx::query("SELECT last_seq FROM flow_runs WHERE id = ?").bind(run_id).fetch_one(&mut *conn).await?.get(0);
    Ok(n as u64)
}

/// 进入 `gate`（§ 30.9）：清单锁里一个事务：`flow_run_set_status_on(running → waiting)`，写成功才插一条 `waiting` 的 `gate` 执行
/// （`kind = Gate`，`review` 形式带 `draft`）和「经过」的 `flow_waiting`（`notice::waiting_event(run, &Wait::Gate { node })`）；
/// 提交之后 `flow.run_exec`、`flow.run_changed`、`todo.event`，`notice::announce`，名额变化。返回写成功没有。
pub async fn enter_gate(
    c: &Arc<Ctx>,
    l: &Loaded,
    node: &str,
    at: &[FlowAt],
    form: FlowGateForm,
    draft: Option<Vec<Value>>,
) -> bool {
    let run = &l.run;
    let n = now(c);
    let _w = c.store.todo_lock().lock().await;
    let wait = Wait::Gate { node };
    let wrote: Result<Option<(u64, Option<TodoEvent>)>, StoreError> = async {
        let mut tx = c.store.pool().begin().await?;
        if !flow_run_set_status_on(&mut tx, &run.id, FlowRunStatus::Running, FlowRunStatus::Waiting, None, None).await?
        {
            return Ok(None);
        }
        let seq = last_seq_on(&mut tx, &run.id).await? + 1;
        let exec = FlowExec {
            lane: None,
            merge: None,
            remote_node: None,
            branch: None,
            seq,
            node: node.to_string(),
            at: at.to_vec(),
            attempt: 1,
            status: FlowExecStatus::Waiting,
            session_id: None,
            input_sha: None,
            output_sha: None,
            outputs: BTreeMap::new(),
            draft: (form == FlowGateForm::Review).then(|| draft.clone().unwrap_or_default()),
            report: None,
            error: None,
            decided_by: None,
            started_ms: n,
            finished_ms: None,
        };
        flow_exec_insert_on(&mut tx, &run.id, FlowExecKind::Gate, &exec).await?;
        let ev = match notice::waiting_event(&run.id, &wait) {
            Some(d) => Some(event_append_on(&mut tx, &run.todo_id, n, d).await?),
            None => None,
        };
        tx.commit().await?;
        Ok(Some((seq, ev)))
    }
    .await;
    let (seq, ev) = match wrote {
        Ok(Some(v)) => v,
        Ok(None) => return false,
        Err(e) => {
            tracing::warn!(run = %run.id, error = %e, "cannot enter a flow gate");
            return false;
        }
    };
    announce_exec(c, &run.id, seq).await;
    announce_run(c, &run.id, false).await;
    if let Some(ev) = ev {
        broadcast_event(&c.clients, &run.todo_id, ev);
    }
    notice::announce(&c.notifier, &run.todo_id, &wait);
    c.sessions.todo_signal().mark_dirty(&run.todo_id);
    c.sessions.flow_signal().capacity_changed();
    true
}

/// [`pause_run`] 的事务结果。
enum PauseWrite {
    Lost,
    /// 原因（`user`、`taken_over`）不动，只记了 `detail`。
    DetailOnly,
    Won(Option<TodoEvent>),
}

/// 进程退出没确认的暂停（[`AGENT_EXIT_UNCONFIRMED`]）。
fn is_unconfirmed(p: &FlowPause) -> bool {
    p.reason == FlowPauseReason::Stuck && p.detail.as_deref() == Some(AGENT_EXIT_UNCONFIRMED)
}

/// 暂停（§ 30.10）：清单锁里一个事务：`flow_run_set_status_on(running → paused, pause)`，写成功才写 `notice::waiting_event`；
/// `limit_hit_seq` 有值时同一个事务里 `flow_exec_bump_limit_hits_on`。提交之后 `flow.run_changed`、`todo.event`、
/// `notice::announce`，审计 `flow.pause`（`{ reason }`，操作者是运行自己），名额变化。已经暂停着的运行不换原因（写不成功，返回 `false`）。
/// 例外是进程退出没确认（`stuck` + [`AGENT_EXIT_UNCONFIRMED`]）：运行已经暂停着时，`user`、`taken_over` 的原因不换、只把 `pause.detail`
/// 记成它（没有事件和推送）；别的原因换成 `stuck`（同 § 30.8「人接手」换掉限额暂停）。之后的收尾（[`settle`] 开头）看到它就什么都不做。恢复这种暂停（人看过进程之后）的一方必须让收尾越过
/// `Sessions::retire_agent` 的 `Unconfirmed`（它对已经摘掉的进程也回 `Unconfirmed`），否则收尾永远提交不了。
/// 已经暂停在别的执行上时，进程退出没确认不改原暂停，返回 `false`；那条执行在恢复后再报告。
/// `pause.resume_at_ms` 只在真的会定时恢复时给（`engine::limit_resume_at` 有值）。`detail` 可能带 git 的输出：不进日志、不进审计。
pub async fn pause_run(c: &Arc<Ctx>, run: &FlowRun, pause: FlowPause, limit_hit_seq: Option<u64>) -> bool {
    pause_run_with(c, run, pause, limit_hit_seq, None).await
}

/// [`pause_run`]，`check_gen_seq` 有值时同一个事务里把那条远程检查换到下一代 `check_id`（§ 30.22）。
async fn pause_run_with(
    c: &Arc<Ctx>,
    run: &FlowRun,
    pause: FlowPause,
    limit_hit_seq: Option<u64>,
    check_gen_seq: Option<u64>,
) -> bool {
    let n = now(c);
    let _w = c.store.todo_lock().lock().await;
    let overrides = match check_gen_seq {
        Some(seq) => match c.store.flow_run_overrides(&run.id).await {
            Ok(Some(mut overrides)) => {
                overrides.closeout_mut(seq).check_gen += 1;
                Some(overrides)
            }
            Ok(None) => return false,
            Err(e) => {
                tracing::warn!(run = %run.id, error = %e, "cannot pause a flow run");
                return false;
            }
        },
        None => None,
    };
    let wait = Wait::Pause(&pause);
    let wrote: Result<PauseWrite, StoreError> = async {
        let mut tx = c.store.pool().begin().await?;
        // 只在运行还是 `running` 时写得进去；暂停没写成时事务整个回滚
        if let Some(overrides) = &overrides {
            flow_run_set_overrides_on(&mut tx, &run.id, overrides).await?;
        }
        let mut won =
            flow_run_set_status_on(&mut tx, &run.id, FlowRunStatus::Running, FlowRunStatus::Paused, Some(&pause), None)
                .await?;
        if !won && is_unconfirmed(&pause) {
            // 已经暂停着：`user`、`taken_over` 的原因不换，只记下这个结论（没有事件、没有推送，同通知规则）；别的原因换成它
            match flow_run_pause_on(&mut tx, &run.id).await? {
                // 另一条车道已经暂停：保留它的原因和 detail，这条执行等恢复时再报告。
                Some(cur) if cur.seq != pause.seq => return Ok(PauseWrite::Lost),
                Some(cur) if matches!(cur.reason, FlowPauseReason::User | FlowPauseReason::TakenOver) => {
                    if flow_run_set_pause_detail_on(&mut tx, &run.id, AGENT_EXIT_UNCONFIRMED).await? {
                        tx.commit().await?;
                        return Ok(PauseWrite::DetailOnly);
                    }
                    return Ok(PauseWrite::Lost);
                }
                Some(_) => won = flow_run_replace_pause_on(&mut tx, &run.id, &pause).await?,
                None => {}
            }
        }
        if !won {
            return Ok(PauseWrite::Lost);
        }
        if let Some(seq) = limit_hit_seq {
            flow_exec_bump_limit_hits_on(&mut tx, &run.id, seq).await?;
        }
        let ev = match notice::waiting_event(&run.id, &wait) {
            Some(d) => Some(event_append_on(&mut tx, &run.todo_id, n, d).await?),
            None => None,
        };
        tx.commit().await?;
        Ok(PauseWrite::Won(ev))
    }
    .await;
    let ev = match wrote {
        Ok(PauseWrite::Won(ev)) => ev,
        Ok(PauseWrite::DetailOnly) => {
            announce_run(c, &run.id, false).await;
            c.sessions.todo_signal().mark_dirty(&run.todo_id);
            return true;
        }
        Ok(PauseWrite::Lost) => return false,
        Err(e) => {
            tracing::warn!(run = %run.id, error = %e, "cannot pause a flow run");
            return false;
        }
    };
    announce_run(c, &run.id, false).await;
    if let Some(ev) = ev {
        broadcast_event(&c.clients, &run.todo_id, ev);
    }
    notice::announce(&c.notifier, &run.todo_id, &wait);
    c.audit
        .record_at(&Caller::flow(&run.id), "flow.pause", Some(&run.id), json!({ "reason": pause.reason.as_str() }), n)
        .await;
    c.sessions.todo_signal().mark_dirty(&run.todo_id);
    c.sessions.flow_signal().capacity_changed();
    true
}

/// 取消（`Plan::Cancel`：一个 `gate` 被答复了 `stop` 而运行还没取消）：和 `flow.run_cancel` 同一条路径，操作者是运行自己。
async fn cancel_run(c: &Arc<Ctx>, run: &FlowRun) -> bool {
    let _w = c.store.todo_lock().lock().await;
    let cur = match c.store.flow_run_get(&run.id).await {
        Ok(Some(r)) if run_unfinished(r.status) => r,
        _ => return false,
    };
    super::runs::cancel_locked(c, &Caller::flow(&run.id), &cur, true).await.is_ok()
}

/// 终态和车道清理可先后发生：每个触发点都重新核对库里的条件。
async fn cleanup_run_refs(c: &Ctx, run: &FlowRun) {
    // 有根工作区的引用由移除根工作区负责，终态被再次唤醒时不必重复检查车道清理条件。
    if run.worktree.is_some() {
        return;
    }
    if c.store.flow_run_overrides(&run.id).await.ok().flatten().is_some_and(|o| o.refs_cleaned) {
        return;
    }
    if let Ok(dir) = c.workspace.project_path(&run.project) {
        super::worktree::cleanup_run_refs(&c.flows.maintenance(&run.id), &c.store, c.worktrees.git(), &dir, &run.id)
            .await;
    }
}

/// 定义走完了（§ 30.11）：清单锁里一个事务：`flow_run_set_status_on(running → done, finished_ms)` 和「经过」的
/// `flow_finished { done, dispatches }`；提交之后 `flow.run_changed`、`todo.event`、`todo.changed`（`activity` 变成 `review`），
/// 审计 `flow.finish`，对最后一条根层有会话的 agent / merge 执行发一次 `turn_finished`；没有时取最后一条 agent 执行的会话。
/// 名额变化。返回写成功没有。
pub async fn finish_run(c: &Arc<Ctx>, l: &Loaded) -> bool {
    let run = &l.run;
    let n = now(c);
    let _w = c.store.todo_lock().lock().await;
    let dispatches = match c.store.flow_run_get(&run.id).await {
        Ok(Some(cur)) => cur.dispatches,
        _ => return false,
    };
    let wrote: Result<Option<TodoEvent>, StoreError> = async {
        let mut tx = c.store.pool().begin().await?;
        if !flow_run_set_status_on(&mut tx, &run.id, FlowRunStatus::Running, FlowRunStatus::Done, None, Some(n)).await?
        {
            return Ok(None);
        }
        let data = TodoEventData::FlowFinished { run_id: run.id.clone(), outcome: FlowRunOutcome::Done, dispatches };
        let ev = event_append_on(&mut tx, &run.todo_id, n, data).await?;
        tx.commit().await?;
        Ok(Some(ev))
    }
    .await;
    let ev = match wrote {
        Ok(Some(ev)) => ev,
        Ok(None) => return false,
        Err(e) => {
            tracing::warn!(run = %run.id, error = %e, "cannot finish a flow run");
            return false;
        }
    };
    announce_run(c, &run.id, false).await;
    broadcast_event(&c.clients, &run.todo_id, ev);
    c.audit.record(&Caller::flow(&run.id), "flow.finish", Some(&run.id), json!({})).await;
    c.sessions.todo_signal().mark_dirty(&run.todo_id);
    c.sessions.flow_signal().capacity_changed();
    let last = l
        .execs
        .iter()
        .rev()
        .filter(|e| e.exec.lane.is_none() && matches!(e.kind, FlowExecKind::Agent | FlowExecKind::Merge))
        .find_map(|e| e.exec.session_id.clone())
        .or_else(|| {
            l.execs.iter().rev().filter(|e| e.kind == FlowExecKind::Agent).find_map(|e| e.exec.session_id.clone())
        });
    if let Some(sid) = last {
        c.notifier.turn_finished(&sid, false);
    }
    drop(_w);
    cleanup_run_refs(c, run).await;
    true
}
