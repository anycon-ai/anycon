//! 一次运行的一次调度（docs/spec/daemon.md § 28.7「每个事件之后做两件事」、§ 28.8、§ 28.9 进入 `gate`、§ 28.10 暂停）：
//! [`pass`] 从库里读出运行、快照和执行记录，先把 `running` 的 `agent` 执行收尾（[`settle`]），再在运行是 `running` 且没有没结束的
//! 执行时按 `engine::plan` 往下走（[`start_step`] / [`enter_gate`] / [`pause_run`] / [`finish_run`]），返回下一次什么时候再来（[`Next`]）。
//!
//! 只有 [`pass`]、[`RunCache`]、[`Next`] 是和调度器（[`super::sched`]）之间的约定；其余函数是给实现者的分解，签名可以改。
//!
//! **同一次运行同一时刻只有一个 pass**（调度器保证），所以 pass 可以先在锁外读、算、跑 git，再进锁写；进锁之后用有条件的写
//! （`run_store` 的 `*_on`）挡住这当中人做的事（取消、关闭、删除这一项；以后还有人的暂停、恢复和对 `gate` 的答复）。
//!
//! 锁和顺序：
//! - 清单锁 → worktree 名字分配锁 → 会话锁 → 叶子锁。pass 自己不持任何锁进入下一步：每个写函数自己取清单锁，写完就放。
//! - git、文件系统（[`super::git`]、[`super::worktree::ensure_run_worktree`]）不在清单锁、会话锁里做。
//!   `Committing` 是逻辑锁：占着它的时候可以等清单锁（别人只会退开、排队，不会等它）。
//! - 不在持清单锁或会话锁时 await `Sessions::retire_agent`（最坏两个 `SHUTDOWN_TIMEOUT`）。
//! - `Sessions::create_for_flow`、`Sessions::cancel`、`Sessions::send(Caller::flow(run_id), …)` 在清单锁里调用（清单 → 会话）。
//!   这要求 `send` 对运行自己发的消息不再取清单锁：今天 `twin::taken_over` 对不是 Twin 会话的直接返回；流程自己的
//!   「人接手」检查也必须对 `caller.is_flow()` 先返回。
//! - 一条执行 `running → ok / failed` 的写在 `Sessions::flow_locked(会话)` 里做（清单锁 → 会话锁），并且锁里看到 `busy` 就不写：
//!   人的 `send` 在同一把锁里读「当前执行」，这样两者排成先后（sessions.rs `flow_guard` 的说明）。
//! - 运行状态的写：锁外做完 git → 清单锁 → 有条件的写，和「经过」事件同一个事务 → 提交 → 广播（`flow.run_changed`、`flow.run_exec`、
//!   `todo.event`、`todo.changed`）、审计、`notice::announce`，只在自己的写成功时做。每次运行状态变了都 `todo_signal().mark_dirty(todo_id)`。
//!
//! 现在 [`pass`] 什么都不做（运行停在 `running`），其余函数还没有调用方。

use std::sync::Arc;

use anycon_protocol::{Flow, FlowAt, FlowGateForm, FlowHold, FlowPause, FlowRun};
use serde_json::Value;

use super::engine::Overrides;
use super::run_store::{ExecFinish, ExecRow};
use crate::daemon::Ctx;
use crate::store::StoreError;

/// 一次运行在这个进程里、两次 pass 之间要记住的东西。只在内存里：daemon 重启之后从 [`RunCache::new`] 重新开始
/// （§ 28.8「卡住」：计时只在内存里，重启后重新起算）。调度器在 pass 之间替它保管，pass 拿到的是独占的 `&mut`。
/// 实现时可以加字段（比如进程退出没确认的次数、worktree 忙的退避）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RunCache {
    /// 卡住计时的起点（judge 时钟的毫秒）：执行器第一次在这个进程里看到这次运行时设成「现在」。
    /// 人恢复运行时要重设（从 `stuck` 恢复而 turn 还在跑时，2 小时从头算，不然 5 分钟之后又被判成卡住）。
    pub stuck_base_ms: u64,
    /// 上一次做卡住检查的时刻（每 `FlowTimings::stuck_check_ms` 检查一次）。
    pub stuck_checked_ms: Option<u64>,
}

impl RunCache {
    /// 这次运行在这个进程里第一次被调度：卡住计时从 `now_ms`（judge 时钟）起算。
    pub fn new(now_ms: u64) -> Self {
        RunCache { stuck_base_ms: now_ms, stuck_checked_ms: None }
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
    /// `hold` 是运行此刻 `running` 却没往下走的原因（§ 28.7 启动前检查的第 1、2 条，`FlowRun.hold`）。调度器记下它：`flow.run_get`、
    /// `flow.runs` 读的时候填进 `FlowRun.hold`；它变了就发一次 `flow.run_changed`；`Capacity` 的运行在 `FlowSignal::capacity_changed`
    /// 之后被叫醒（调度器负责 `raise_held` / `lower_held`）。运行不是 `running` 时必须是 `None`。
    Idle { at_ms: Option<u64>, hold: Option<FlowHold> },
}

/// 一次调度（§ 28.7）。调度器在没有别的 pass 在跑这次运行时调用它；pass 内部的错误（读写库失败、会话那边的意外）自己处理：
/// 记一条只带 `run_id`、`seq` 和错误码的警告，返回 `Idle { at_ms: Some(现在 + FlowTimings::retry_ms) }`，不 panic。
///
/// 现在什么都不做：运行停在 `running`，接上调度器也不改变行为。
///
/// 要做的事，按顺序：
/// 1. [`load`]：运行不存在或已经结束 → `Exit`。快照解析不出来 → 暂停 `error`（`detail = "snapshot"`）。
/// 2. 有一条 `running` 的 `agent` 执行 → [`settle`]。它改了东西就重新 [`load`]（最多重来几次，防止来回）。
/// 3. 运行是 `running`、没有 `running` / `waiting` 的执行 → `engine::plan`：
///    `Start` → [`start_step`]；`Gate` → [`enter_gate`]；`Pause` → [`pause_run`]；`Done` → [`finish_run`]；
///    `Cancel` → 和 `flow.run_cancel` 一样取消（`runs::cancel_locked` 的做法，操作者是运行自己）；`Busy` → 等。
/// 4. 运行是 `waiting` / `paused`：只做收尾里不需要发消息、不需要开会话的部分（§ 28.7 最后一段），然后 `Idle`。
///    带 `resume_at_ms` 的限额暂停返回 `at_ms = resume_at_ms`（到点自动恢复）。
/// 5. 每次 pass 开头看一眼 `c.shutdown_tx`：daemon 在关停就直接返回 `Idle { at_ms: None, hold: None }`，不开始新的 git、不开会话。
pub async fn pass(c: &Arc<Ctx>, run_id: &str, cache: &mut RunCache) -> Next {
    let _ = (c, run_id, cache);
    Next::Idle { at_ms: None, hold: None }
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
}

/// 读一次运行（不取锁）。运行不存在为 `None`。
pub async fn load(c: &Ctx, run_id: &str) -> Result<Option<Loaded>, StoreError> {
    let _ = (c, run_id);
    todo!("writer D")
}

/// [`settle`] 的结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Settled {
    /// 改了库里的东西（执行结束了、开了会话、补要了、运行暂停了）：重新 [`load`] 再往下看。
    Changed,
    /// 没改什么，等：会话还在忙、worktree 被占着（`wt_begin_git` 返回 `false`，等叫醒）、进程退出没确认……
    /// `at_ms` 是下一次该来看的时刻（卡住检查、稍后再试）。
    Wait { at_ms: Option<u64> },
    /// 运行在这当中结束了。
    Exit,
}

/// 收尾一条 `running` 的 `agent` 执行（§ 28.8「收尾」）。`collect::observe` + `collect::classify` 得出 [`super::collect::Outcome`]，然后：
///
/// - `NeedSession`：运行不是 `running` 就等。先 `Store::find_session_by_message(engine::exec_message_id(run, seq))`（不重新组装：内容变了 `message_id` 就对不上）：找到就记上；
///   找不到就在清单锁里组装消息、`create_for_flow`（`message_id` 同上），再 `flow_exec_set_session_on`；记不上（执行已经结束）就用
///   `Caller::flow(run_id)` 删掉刚建的会话。建不出来 → 执行失败，`error.code` 是那个错误码。审计 `session.create`（`flow_run: true`）。
/// - `Wait`：会话在跑时按 `collect::stuck` 检查（每 `stuck_check_ms` 一次）；卡住 → [`pause_run`]（`stuck`，`seq`）。
/// - `Failed(code)`：收进程（`retire_agent(sid, false)`，不持锁），再把执行记成 `failed`（[`finish_exec`]）。
///   会话把 worktree 不见了的 turn 记成 `not_found`（`data.reason` 不进事件）：`code == "not_found"` 而 `git::open` 复核不过时记成
///   `worktree_missing`，`engine::plan` 才不把它算进次数。
/// - `Limit`：[`pause_run`]（`usage_limit`，`resume_at_ms` = `engine::limit_resume_at(code, resets_at_ms, now, limit_hits + 1)`，
///   只在它有值时给），同一个事务里 `flow_exec_bump_limit_hits_on`；执行仍是 `running`，不收进程，不重置工作区。
/// - `Cancelled`：看一眼 worktree（daemon 在关联目录被换掉之后也会取消 turn：项目目录或 worktree 复核不过 → 暂停 `worktree`）；否则暂停 `taken_over`。执行仍是 `running`。
/// - `Completed`：`collect::collect` 取输出。不合格而没补要过：运行是 `running` 才在清单锁里 `flow_exec_set_reprompted_on` 并发
///   `compose::reprompt_message`（`message_id = engine::reask_message_id`），否则等。补要过仍不合格 → 执行失败 `bad_output`。
///   合格：先收进程（git 之前；`Unconfirmed` 不提交），`wt_begin_git(cell, Committing)`（`false` → 等叫醒），`git::open` / `check_state`，
///   `keep` → `git::commit_all`，`discard` → `git::discard(seq, input_sha)`，得到 `output_sha`；git 出错 → 暂停
///   `RunGitErrorKind::pause_reason()`（`detail` 是 `RunGitError::detail`），执行仍是 `running`。然后 [`finish_exec`]（`ok`、输出、报告），
///   最后 `wt_end_git`。
///
/// 运行不是 `running` 时只做不发消息、不开会话的部分（§ 28.7）；运行因为 `taken_over` 暂停着时什么都不做（人在用这个会话，
/// 收尾留到恢复）。不持任何锁进入；`row.kind` 必须是 `Agent`、`status` 是 `Running`。
pub async fn settle(c: &Arc<Ctx>, l: &Loaded, row: &ExecRow, cache: &mut RunCache) -> Settled {
    let _ = (c, l, row, cache);
    todo!("writer D")
}

/// 一条执行 `running → ok / failed`（[`super::run_store::flow_exec_finish_on`]）：清单锁 → `Sessions::flow_locked(session_id)`
/// → 锁里看到会话 `busy` 就不写（返回 `false`，下一次 pass 重新收尾）→ 事务 → 提交 → `flow.run_exec`。
/// `session_id` 为 `None`（还没开会话就失败了）时不取会话锁。返回写成功没有。
pub async fn finish_exec(c: &Arc<Ctx>, run: &FlowRun, seq: u64, session_id: Option<&str>, fin: ExecFinish) -> bool {
    let _ = (c, run, seq, session_id, fin);
    todo!("writer D")
}

/// [`start_step`] 的结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Started {
    /// 建了执行（也可能紧接着开了会话或者失败了）：重新 [`load`]。
    Started,
    /// 没启动，等着（§ 28.7 启动前检查第 1、2 条）。
    Held(FlowHold),
    /// 运行暂停了（上限、截止时间、今天的次数、worktree、git 状态）。
    Paused,
    /// 暂时不能启动（worktree 正被占着、agent 还在 `Loading`），到 `at_ms` 再看。
    Retry { at_ms: u64 },
    /// 运行在这当中不在 `running` 了（被取消、被暂停）。
    Gone,
}

/// 启动一次 `agent` 执行（§ 28.7 启动前检查、§ 28.8「启动」「失败和重来」）。`retry_of` 是被重来的那条失败执行的 `seq`。
///
/// 1. 检查，按顺序：节点暂停 → `Held(NodePaused)`；名额（`flow_active_sessions` ≥ `min(max_sessions, max_concurrent − 1)`，或者
///    `twin::human_reserve_reached`）→ `Held(Capacity)`；agent 在 `Loading`（daemon 刚启动）→ `Retry`；这次派发会超过 `limits.max_dispatches`
///    → 暂停 `limit`；过了 `deadline_ms` → 暂停 `deadline`；今天的次数用完 → 暂停 `budget`。这些只对 `agent` 的派发做。
/// 2. `ensure_run_worktree`（不持锁）：`Busy` → `Retry`；`Broken` → 暂停 `worktree`（`detail`）；`Finished` → `Gone`。
/// 3. 重来：`git::discard(retry_of, 那条的 input_sha)`（占着 `Committing`；出错 → 暂停 `git_state` / `worktree`）。
/// 4. `git::head` 得到 `input_sha`。
/// 5. 清单锁：`flow_run_bump_dispatches_on(run, last_seq)`（不成立 → `Gone`），`flow_exec_insert_on`（`running`、`attempt`、`input_sha`）；
///    提交；`flow.run_exec`、`flow.run_changed`（`dispatches` 变了）；审计 `flow.dispatch`（`{ seq, node, attempt, role, agent,
///    session_id }`，会话建出来之后再记）。测试钩子 `stop_after_exec_insert` 在这里返回（模拟崩溃）。
/// 6. 仍在清单锁里：组装消息（`compose::compose_message`，标题和正文取此刻的清单项）、`create_for_flow`（`Caller::flow(run_id)`，
///    `message_id = engine::exec_message_id`，标题「<流程名> · <步骤的 title，没有就用 id>」，角色的 agent / 模型 / 思考 / 模式，
///    agent 声明了 `no_push` 才写 `settings.options.no_push`，规则按 `rules::injection_for`），记上会话 id。
///    建不出来 → 执行失败（`error.code` 是那个错误码）。
pub async fn start_step(
    c: &Arc<Ctx>,
    l: &Loaded,
    node: &str,
    at: &[FlowAt],
    attempt: u32,
    retry_of: Option<u64>,
) -> Started {
    let _ = (c, l, node, at, attempt, retry_of);
    todo!("writer D")
}

/// 进入 `gate`（§ 28.9）：清单锁里一个事务：`flow_run_set_status_on(running → waiting)`，写成功才插一条 `waiting` 的 `gate` 执行
/// （`kind = Gate`，`review` 形式带 `draft`）和「经过」的 `flow_waiting`（`notice::waiting_event(run, &Wait::Gate { node })`）；
/// 提交之后 `flow.run_exec`、`flow.run_changed`、`todo.event`，`notice::announce`。返回写成功没有。
pub async fn enter_gate(
    c: &Arc<Ctx>,
    l: &Loaded,
    node: &str,
    at: &[FlowAt],
    form: FlowGateForm,
    draft: Option<Vec<Value>>,
) -> bool {
    let _ = (c, l, node, at, form, draft);
    todo!("writer D")
}

/// 暂停（§ 28.10）：清单锁里一个事务：`flow_run_set_status_on(running → paused, pause)`，写成功才写 `notice::waiting_event`；
/// `limit_hit_seq` 有值时同一个事务里 `flow_exec_bump_limit_hits_on`。提交之后 `flow.run_changed`、`todo.event`、
/// `notice::announce`，审计 `flow.pause`（`{ reason }`，操作者是运行自己）。已经暂停着的运行不换原因（写不成功，返回 `false`）。
/// `pause.resume_at_ms` 只在真的会定时恢复时给（`engine::limit_resume_at` 有值）。
pub async fn pause_run(c: &Arc<Ctx>, run: &FlowRun, pause: FlowPause, limit_hit_seq: Option<u64>) -> bool {
    let _ = (c, run, pause, limit_hit_seq);
    todo!("writer D")
}

/// 定义走完了（§ 28.11）：清单锁里一个事务：`flow_run_set_status_on(running → done, finished_ms)` 和「经过」的
/// `flow_finished { done, dispatches }`；提交之后 `flow.run_changed`、`todo.event`、`todo.changed`（`activity` 变成 `review`），
/// 审计 `flow.finish`，对最后一条 `agent` 执行的会话发一次 `turn_finished`（`Notifier::turn_finished`）。返回写成功没有。
pub async fn finish_run(c: &Arc<Ctx>, l: &Loaded) -> bool {
    let _ = (c, l);
    todo!("writer D")
}
