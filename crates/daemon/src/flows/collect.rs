//! 收尾时看一条 `agent` 执行的会话（docs/spec/daemon.md § 28.8「一轮什么时候算结束」「收尾」「取输出」「卡住」）：
//! 从会话此刻的样子和库里的 turn、事件判断这条执行到了哪一步（[`classify`]，纯函数），取输出和报告（[`collect`]），
//! 以及卡住的判断（[`stuck`]，纯函数）。
//!
//! 不取清单锁，不改任何东西。[`observe`] 会短暂取一次会话锁（经 `Sessions::flow_view`），所以调用方不能持着这个会话的锁调它；
//! 持着清单锁调可以（清单锁 → 会话锁），但执行器的约定是在锁外看、在锁里写（锁里再用 `Sessions::flow_locked` 复核一次）。
//! 读出来的文字、输出和报告是会话内容：不进日志、不进审计。

use std::collections::BTreeMap;

use anycon_protocol::FlowOutput;
use serde_json::Value;

use super::output::{self, OutputProblem, Report};
use crate::sessions::{FlowSessionView, Sessions};
use crate::store::{Store, StoreError, TurnError, TurnRow};

/// 取输出时最多往前看几轮（含 agent 自己开的轮次）。
pub const TURNS_SCANNED: u32 = 32;
/// 每一轮只看最后一个文字块的末尾这么多字节（§ 28.8：文字块超过 1 MiB 只看末尾 1 MiB）。
pub const TEXT_TAIL_BYTES: usize = output::SCAN_MAX_BYTES;
/// 限额类的错误码（§ 28.8「限额」）：不算这一步失败，运行暂停 `usage_limit`。
pub const LIMIT_CODES: [&str; 3] = ["usage_limit", "rate_limited", "overloaded"];

/// 执行的会话此刻的样子（收尾表的第一列）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Seen {
    /// 执行上还没记会话 id（建了执行、还没来得及开会话）。
    NotCreated,
    /// 记着的会话不在了（被删除；`Sessions::flow_view` 返回 `None`）。
    Gone,
    /// 会话在。
    Live(FlowSessionView),
}

/// [`classify`] 的结论：收尾表的最后一列。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// 还没有会话：按「启动」第 2 步开会话（先按 `exec_message_id` 找已经建出来的会话，找不到才组装消息、`create_for_flow`：重新组装的消息可能和第一次不同，`message_id` 就对不上了）。
    NeedSession,
    /// 等着，什么都不做：turn 在排队、在跑、在等审批，或者这一轮还没算结束（后台任务、结束宽限，见 `Sessions::flow_view`）。
    Wait,
    /// 这次执行失败，`error.code` 是这个。
    Failed(String),
    /// 限额类错误（[`LIMIT_CODES`]）：不算失败，执行仍是 `running`，运行暂停 `usage_limit`；`resets_at_ms` 是事件里带的恢复时间。
    Limit { code: String, resets_at_ms: Option<u64> },
    /// 最近结束的一轮是 `cancelled`；或者一轮都没结束过、也没有在排队 / 在跑的。按人接手处理（`taken_over`）。
    /// daemon 自己取消的 turn（关联目录被换掉之后 `release_project` 取消的）也落到这里：分不分得出来由执行器看 worktree 决定。
    Cancelled,
    /// 最近结束的一轮是 `completed`：取输出（[`collect`]），再提交。
    Completed,
}

/// 收尾表（§ 28.8「收尾」）。纯函数。按下面的顺序，第一条成立的给出结论：
///
/// 1. `Seen::NotCreated` → `NeedSession`。
/// 2. `Seen::Gone`，或者会话已归档 → `Failed("session_gone")`。
/// 3. `view.busy` → `Wait`。
/// 4. 会话是 `interrupted` → `Failed("interrupted")`（daemon 重启时它的 turn 在跑；那一轮被记成 `error`、没有 `error` 事件）。
/// 5. 没有结束过的一轮（`last_turn` 为 `None`）：会话是 `error` → `Failed("error")`；否则 → `Cancelled`（什么都没跑成，
///    比如排队时被人取消、消息被清掉）。
/// 6. 最近结束的一轮 `reason = error`，并且 `last_error.code` 是限额类 → `Limit { code, resets_at_ms }`。先于第 7 条：
///    限额不是这一步做错了，会话因为这个进了 `error` 也一样（续接同一个会话就能接着做）。
/// 7. 会话是 `error` → `Failed(last_error.code)`，没有 `error` 事件时 `Failed("error")`。
/// 8. 按最近结束的一轮的 `reason`：`completed` → `Completed`；`max_turns`、`budget` → `Failed("turn_limit")`；
///    `error` → `Failed(last_error.code)`，没有事件时 `Failed("error")`；`cancelled` → `Cancelled`；
///    库里不认识的取值（`reason = None` 而 `ended_ms` 有值）→ `Failed("error")`。
///
/// `last_turn` 是会话最近**结束**的一轮（`ended_ms` 有值），不是最近开始的一轮；agent 自己开的轮次也算。
/// `last_error` 是那一轮里最后一个 `error` 事件。
pub fn classify(seen: &Seen, last_turn: Option<&TurnRow>, last_error: Option<&TurnError>) -> Outcome {
    let _ = (seen, last_turn, last_error);
    todo!("writer B")
}

/// 卡住（§ 28.8「卡住」）：会话处在 `starting` / `running`，或者没有 turn 在跑而后台任务还在跑（这一轮已经 `turn_done`），
/// 并且从 `quiet_since_ms` 起已经过了 `after_ms`。`waiting_permission` 不算（在等人，`permission_requested` 照常推送）。纯函数。
///
/// `quiet_since_ms` 由执行器算：会话最后一个事件的时间（`Store::last_event_ts`）和这个进程里卡住计时的起点（daemon 启动之后执行器
/// 第一次看到这次运行、人恢复运行时重设，只在内存里）取较大的一个。时间都是 judge 时钟的毫秒。
pub fn stuck(view: &FlowSessionView, quiet_since_ms: u64, now_ms: u64, after_ms: u64) -> bool {
    let _ = (view, quiet_since_ms, now_ms, after_ms);
    todo!("writer B")
}

/// 是不是限额类的错误码（[`LIMIT_CODES`]）。
pub fn is_limit_code(code: &str) -> bool {
    LIMIT_CODES.contains(&code)
}

/// [`observe`] 读到的东西：[`classify`] 和 [`stuck`] 的输入。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Observed {
    pub seen: Seen,
    /// 会话最近结束的一轮。
    pub last_turn: Option<TurnRow>,
    /// 那一轮里最后一个 `error` 事件。
    pub last_error: Option<TurnError>,
    /// 会话最后一个事件的时间（`Store::last_event_ts`）；没有事件为 `None`。
    pub last_event_ms: Option<u64>,
}

/// 读一条执行的会话此刻的样子：`session_id` 为 `None` → `Seen::NotCreated`，其余字段为空，不读库。
/// 否则先 `Sessions::flow_view`（短暂取一次会话锁），再读库：最近几轮（[`Store::session_turns_desc`]，取第一个 `ended_ms` 有值的），
/// 那一轮的 [`Store::turn_last_error`]，[`Store::last_event_ts`]。会话不在了也照样读库（`Seen::Gone` 时 classify 用不到别的字段）。
///
/// 先看会话、后读库，两者之间可能又开了一轮：那时最近**结束**的一轮还是旧的，[`classify`] 可能给出过时的 `Completed`。
/// 执行器写结论之前要在 `Sessions::flow_locked` 里再看一次 `busy`，这里不负责。
pub async fn observe(sessions: &Sessions, session_id: Option<&str>) -> Result<Observed, StoreError> {
    let _ = (sessions, session_id);
    todo!("writer B")
}

/// [`collect`] 的结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Collected {
    /// 声明的输出：取到并校验过的字段值（没声明输出时是空表）；不合格时是原因（补要的消息只说它）。
    pub outputs: Result<BTreeMap<String, Value>, OutputProblem>,
    /// 这一步的报告（`FlowExec.report`）。
    pub report: Report,
}

/// 取输出和报告（§ 28.8「取输出」和 `report` 的规则）。只读库，不取锁。
///
/// 看的轮次：这个会话最近 [`TURNS_SCANNED`] 轮里已经结束的（`ended_ms` 有值），从新到旧；每一轮只看最后一个文字块的末尾
/// [`TEXT_TAIL_BYTES`] 字节（[`Store::turn_text_tail`]）。
///
/// - `decl` 为空：`outputs = Ok(空表)`；报告只从**运行替它发消息开的**轮次里取（`opened_by == Some(run_id)`：第一条消息、补要、续做），
///   取其中最新的、去掉输出块之后还有文字的一轮。agent 自己开的轮次、人发消息开的轮次都不算。
/// - `decl` 不为空：取第一个含完整输出块的一轮（结果和对同一列文字调用 [`output::extract`] 一样）。取到并校验通过时报告取自那一轮
///   （[`output::report`] 的 `from`）；没取到或不合格时，报告按上一条的规则取。
///
/// 结果必须和对整列文字调用 [`output::extract`] / [`output::report`] 一样，但读法是懒的：一轮一轮读，找到就停，
/// 内存里同时最多放两轮的文字（最坏 2 × 1 MiB），不一次把 32 轮都读进来。
pub async fn collect(
    store: &Store,
    session_id: &str,
    run_id: &str,
    decl: &BTreeMap<String, FlowOutput>,
) -> Result<Collected, StoreError> {
    let _ = (store, session_id, run_id, decl);
    todo!("writer B")
}
