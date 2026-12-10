//! 收尾时看一条 `agent` 执行的会话（docs/spec/daemon.md § 29.8「一轮什么时候算结束」「收尾」「取输出」「卡住」）：
//! 从会话此刻的样子和库里的 turn、事件判断这条执行到了哪一步（[`classify`]，纯函数），取输出和报告（[`collect`]），
//! 以及卡住的判断（[`stuck`]，纯函数）。
//!
//! 不取清单锁，不改任何东西。[`observe`] 会短暂取一次会话锁（经 `Sessions::flow_view`），所以调用方不能持着这个会话的锁调它；
//! 持着清单锁调可以（清单锁 → 会话锁），但执行器的约定是在锁外看、在锁里写（锁里再用 `Sessions::flow_locked` 复核一次）。
//! 读出来的文字、输出和报告是会话内容：不进日志、不进审计。

use std::collections::BTreeMap;

use anycon_protocol::{FlowOutput, SessionStatus, TurnDoneReason};
use serde_json::Value;

use super::output::{self, OutputProblem, Report};
use crate::sessions::{FlowSessionView, Sessions};
use crate::store::{Store, StoreError, TurnError, TurnRow};

/// 取输出时最多往前看几轮（含 agent 自己开的轮次）。
pub const TURNS_SCANNED: u32 = 32;
/// 每一轮只看最后一个文字块的末尾这么多字节（§ 29.8：文字块超过 1 MiB 只看末尾 1 MiB）。
pub const TEXT_TAIL_BYTES: usize = output::SCAN_MAX_BYTES;
/// 读文字末尾时比 [`TEXT_TAIL_BYTES`] 多读的字节数（够一个码点，让截断点一定落在 `output` 的扫描窗口之外）。
const TAIL_MARGIN: usize = 4;
/// [`observe`] 找最近结束的一轮时看几轮：同一时刻最多一轮开着，多看几轮只是留余量。
const RECENT_TURNS: u32 = 8;
/// 限额类的错误码（§ 29.8「限额」）：不算这一步失败，运行暂停 `usage_limit`。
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

/// 收尾表（§ 29.8「收尾」）。纯函数。按下面的顺序，第一条成立的给出结论：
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
    let view = match seen {
        Seen::NotCreated => return Outcome::NeedSession,
        Seen::Gone => return Outcome::Failed("session_gone".into()),
        Seen::Live(v) => v,
    };
    if view.archived {
        return Outcome::Failed("session_gone".into());
    }
    if view.busy {
        return Outcome::Wait;
    }
    if view.status == SessionStatus::Interrupted {
        return Outcome::Failed("interrupted".into());
    }
    let error_code = || last_error.map_or_else(|| "error".to_string(), |e| e.code.clone());
    let Some(turn) = last_turn else {
        return if view.status == SessionStatus::Error { Outcome::Failed("error".into()) } else { Outcome::Cancelled };
    };
    if turn.reason == Some(TurnDoneReason::Error) {
        if let Some(e) = last_error.filter(|e| is_limit_code(&e.code)) {
            return Outcome::Limit { code: e.code.clone(), resets_at_ms: e.resets_at_ms };
        }
    }
    if view.status == SessionStatus::Error {
        return Outcome::Failed(error_code());
    }
    match turn.reason {
        Some(TurnDoneReason::Completed) => Outcome::Completed,
        Some(TurnDoneReason::MaxTurns | TurnDoneReason::Budget) => Outcome::Failed("turn_limit".into()),
        Some(TurnDoneReason::Error) => Outcome::Failed(error_code()),
        Some(TurnDoneReason::Cancelled) => Outcome::Cancelled,
        None => Outcome::Failed("error".into()),
    }
}

/// 卡住（§ 29.8「卡住」）：会话处在 `starting` / `running`，或者没有 turn 在跑而后台任务还在跑（这一轮已经 `turn_done`），
/// 并且从 `quiet_since_ms` 起已经过了 `after_ms`。`waiting_permission` 不算（在等人，`permission_requested` 照常推送）。纯函数。
///
/// `quiet_since_ms` 由执行器算：会话最后一个事件的时间（`Store::last_event_ts`）和这个进程里卡住计时的起点（daemon 启动之后执行器
/// 第一次看到这次运行、人恢复运行时重设，只在内存里）取较大的一个。时间都是 judge 时钟的毫秒。
pub fn stuck(view: &FlowSessionView, quiet_since_ms: u64, now_ms: u64, after_ms: u64) -> bool {
    let active = match view.status {
        SessionStatus::Starting | SessionStatus::Running => true,
        SessionStatus::WaitingPermission => false,
        _ => !view.turn_running && view.background_tasks > 0,
    };
    active && now_ms.saturating_sub(quiet_since_ms) >= after_ms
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
    let Some(sid) = session_id else {
        return Ok(Observed { seen: Seen::NotCreated, last_turn: None, last_error: None, last_event_ms: None });
    };
    let seen = sessions.flow_view(sid).await.map_or(Seen::Gone, Seen::Live);
    let store = sessions.store();
    let last_turn = store.session_turns_desc(sid, RECENT_TURNS).await?.into_iter().find(|t| t.ended_ms.is_some());
    // 错误码只在这一轮以 `error` 结束、或者会话本身是 `error` 时有用（[`classify`] 第 6、7、8 条）。
    let session_error = matches!(seen, Seen::Live(v) if v.status == SessionStatus::Error);
    let last_error = match &last_turn {
        Some(t) if session_error || t.reason == Some(TurnDoneReason::Error) => {
            store.turn_last_error(sid, t.turn_id).await?
        }
        _ => None,
    };
    let last_event_ms = store.last_event_ts(sid).await?;
    Ok(Observed { seen, last_turn, last_error, last_event_ms })
}

/// 声明的输出取到的值，或者不合格的原因。
type Outputs = Result<BTreeMap<String, Value>, OutputProblem>;

/// [`collect`] 的结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Collected {
    /// 声明的输出：取到并校验过的字段值（没声明输出时是空表）；不合格时是原因（补要的消息只说它）。
    pub outputs: Outputs,
    /// 这一步的报告（`FlowExec.report`）。
    pub report: Report,
}

/// 取输出和报告（§ 29.8「取输出」和 `report` 的规则）。只读库，不取锁。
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
    let turns = store.session_turns_desc(session_id, TURNS_SCANNED).await?;
    // 声明了输出时：找到的第一个完整块；之后只为补齐「运行发消息开的轮次」的报告继续往旧的读。
    let mut found: Option<(Outputs, Report)> = None;
    let mut fallback: Option<Report> = None;
    for turn in turns.iter().filter(|t| t.ended_ms.is_some()) {
        let run_opened = turn.opened_by.as_deref() == Some(run_id);
        let want_block = !decl.is_empty() && found.is_none();
        if !want_block && (fallback.is_some() || !run_opened) {
            continue;
        }
        // 多读几个字节：这样 `output::find_block` 自己按「最后 1 MiB、起点在行中间的半行不算」处理，
        // 结果和对整段文字调用一样；刚好只读 1 MiB 的话，窗口起点是 0，截断处的半行会被当成整行。
        let text = store.turn_text_tail(session_id, turn.turn_id, TEXT_TAIL_BYTES + TAIL_MARGIN).await?;
        if want_block {
            if let Some(block) = output::find_block(&text) {
                let outputs = output::parse_outputs(block, decl);
                found = Some((outputs, output::report(&[&text], Some(0))));
            }
        }
        if run_opened && fallback.is_none() {
            let r = output::report(&[&text], None);
            if !r.text.is_empty() {
                fallback = Some(r);
            }
        }
        if found.as_ref().is_some_and(|(o, _)| o.is_ok()) {
            break;
        }
        if (decl.is_empty() || found.is_some()) && fallback.is_some() {
            break;
        }
    }
    let empty = || Report { text: String::new(), truncated: false };
    Ok(match found {
        Some((Ok(outputs), report)) => Collected { outputs: Ok(outputs), report },
        Some((Err(problem), _)) => Collected { outputs: Err(problem), report: fallback.unwrap_or_else(empty) },
        None if decl.is_empty() => Collected { outputs: Ok(BTreeMap::new()), report: fallback.unwrap_or_else(empty) },
        None => Collected { outputs: Err(OutputProblem::Missing), report: fallback.unwrap_or_else(empty) },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view(status: SessionStatus) -> FlowSessionView {
        FlowSessionView {
            status,
            archived: false,
            busy: false,
            busy_without_background: false,
            takeover_pending: false,
            turn_running: false,
            background_tasks: 0,
        }
    }

    fn live(status: SessionStatus) -> Seen {
        Seen::Live(view(status))
    }

    fn turn(reason: Option<TurnDoneReason>) -> TurnRow {
        TurnRow {
            turn_id: 1,
            message_id: "m".into(),
            opened_by: Some("run".into()),
            started_ms: 1,
            ended_ms: Some(2),
            reason,
        }
    }

    fn err(code: &str, resets: Option<u64>) -> TurnError {
        TurnError { code: code.into(), resets_at_ms: resets }
    }

    fn failed(code: &str) -> Outcome {
        Outcome::Failed(code.into())
    }

    #[test]
    fn not_created_and_gone() {
        assert_eq!(classify(&Seen::NotCreated, None, None), Outcome::NeedSession);
        assert_eq!(classify(&Seen::Gone, None, None), failed("session_gone"));
        let mut v = view(SessionStatus::Idle);
        v.archived = true;
        let t = turn(Some(TurnDoneReason::Completed));
        assert_eq!(classify(&Seen::Live(v), Some(&t), None), failed("session_gone"));
    }

    #[test]
    fn busy_comes_before_interrupted_and_turns() {
        let mut v = view(SessionStatus::Interrupted);
        v.busy = true;
        let t = turn(Some(TurnDoneReason::Completed));
        assert_eq!(classify(&Seen::Live(v), Some(&t), None), Outcome::Wait);
        assert_eq!(classify(&Seen::Live(v), None, None), Outcome::Wait);
        v.busy = false;
        assert_eq!(classify(&Seen::Live(v), Some(&t), None), failed("interrupted"));
        assert_eq!(classify(&Seen::Live(v), None, None), failed("interrupted"));
    }

    #[test]
    fn no_finished_turn() {
        assert_eq!(classify(&live(SessionStatus::Idle), None, None), Outcome::Cancelled);
        assert_eq!(classify(&live(SessionStatus::Ended), None, None), Outcome::Cancelled);
        assert_eq!(classify(&live(SessionStatus::Error), None, None), failed("error"));
    }

    #[test]
    fn limit_beats_session_error() {
        let t = turn(Some(TurnDoneReason::Error));
        for code in LIMIT_CODES {
            let e = err(code, Some(99));
            let want = Outcome::Limit { code: code.into(), resets_at_ms: Some(99) };
            assert_eq!(classify(&live(SessionStatus::Idle), Some(&t), Some(&e)), want);
            assert_eq!(classify(&live(SessionStatus::Error), Some(&t), Some(&e)), want);
        }
        // 限额码但这一轮不是 error 结束：不算限额。
        let t = turn(Some(TurnDoneReason::Completed));
        let e = err("usage_limit", None);
        assert_eq!(classify(&live(SessionStatus::Idle), Some(&t), Some(&e)), Outcome::Completed);
    }

    #[test]
    fn session_error_uses_the_last_error_code() {
        let t = turn(Some(TurnDoneReason::Completed));
        assert_eq!(classify(&live(SessionStatus::Error), Some(&t), None), failed("error"));
        let e = err("agent_crashed", None);
        assert_eq!(classify(&live(SessionStatus::Error), Some(&t), Some(&e)), failed("agent_crashed"));
    }

    #[test]
    fn by_turn_reason() {
        let idle = live(SessionStatus::Idle);
        let c = |r| classify(&idle, Some(&turn(r)), None);
        assert_eq!(c(Some(TurnDoneReason::Completed)), Outcome::Completed);
        assert_eq!(c(Some(TurnDoneReason::MaxTurns)), failed("turn_limit"));
        assert_eq!(c(Some(TurnDoneReason::Budget)), failed("turn_limit"));
        assert_eq!(c(Some(TurnDoneReason::Cancelled)), Outcome::Cancelled);
        assert_eq!(c(Some(TurnDoneReason::Error)), failed("error"));
        assert_eq!(c(None), failed("error"));
        let e = err("fake_error", None);
        let t = turn(Some(TurnDoneReason::Error));
        assert_eq!(classify(&idle, Some(&t), Some(&e)), failed("fake_error"));
    }

    #[test]
    fn limit_code_set() {
        assert!(is_limit_code("usage_limit") && is_limit_code("rate_limited") && is_limit_code("overloaded"));
        assert!(!is_limit_code("error"));
    }

    #[test]
    fn stuck_by_status() {
        let after = 1000;
        for status in [SessionStatus::Starting, SessionStatus::Running] {
            let v = view(status);
            assert!(!stuck(&v, 5000, 5999, after), "just under the boundary");
            assert!(stuck(&v, 5000, 6000, after), "exactly at the boundary");
            assert!(stuck(&v, 5000, 9000, after));
            // 时钟倒退不会下溢。
            assert!(!stuck(&v, 9000, 5000, after));
        }
        let mut perm = view(SessionStatus::WaitingPermission);
        perm.turn_running = true;
        assert!(!stuck(&perm, 0, 1_000_000, after));
        perm.background_tasks = 2;
        assert!(!stuck(&perm, 0, 1_000_000, after));
        for status in [SessionStatus::Idle, SessionStatus::Queued, SessionStatus::Ended, SessionStatus::Error] {
            assert!(!stuck(&view(status), 0, 1_000_000, after), "{status:?}");
        }
    }

    #[test]
    fn stuck_background_tasks_after_turn_done() {
        let mut v = view(SessionStatus::Idle);
        v.background_tasks = 1;
        assert!(!stuck(&v, 100, 1099, 1000));
        assert!(stuck(&v, 100, 1100, 1000));
        // 有 turn 在跑、状态却是 idle 不会出现；真在跑时由状态判断。
        v.turn_running = true;
        assert!(!stuck(&v, 0, 1_000_000, 1000));
    }

    async fn seed_turn(store: &Store, turn: u64, by: Option<&str>, text: &str, seq: &mut u64) {
        use anycon_protocol::{Event, SessionEvent};
        let mid = by.map_or(String::new(), |_| format!("m{turn}"));
        let mut put = |turn_id: Option<u64>, event: Event| {
            *seq += 1;
            SessionEvent { session_id: "s".into(), seq: *seq, ts_ms: *seq, turn_id, event }
        };
        if let Some(by) = by {
            let ev = Event::UserMessage {
                message_id: mid.clone(),
                content: "x".into(),
                by_device: by.into(),
                attachments: vec![],
            };
            store.append_event(&put(None, ev)).await.unwrap();
        }
        store.turn_start("s", turn, &mid, turn * 10).await.unwrap();
        store.append_event(&put(Some(turn), Event::TextDelta { text: text.into() })).await.unwrap();
        store.append_event(&put(Some(turn), Event::TextDone {})).await.unwrap();
        store.turn_end("s", turn, turn * 10 + 5, "completed", None).await.unwrap();
    }

    #[tokio::test]
    async fn report_without_outputs_only_comes_from_run_opened_turns() {
        let d = tempfile::tempdir().unwrap();
        let store = Store::open(&d.path().join("daemon.db")).await.unwrap();
        let mut seq = 0;
        seed_turn(&store, 1, Some("run-1"), "the real summary", &mut seq).await;
        seed_turn(&store, 2, Some("human"), "a human asked", &mut seq).await;
        seed_turn(&store, 3, None, "task finished", &mut seq).await;
        let c = collect(&store, "s", "run-1", &BTreeMap::new()).await.unwrap();
        assert_eq!(c.outputs, Ok(BTreeMap::new()));
        assert_eq!(c.report.text, "the real summary");
        // 别的运行的轮次不算。
        let c = collect(&store, "s", "run-2", &BTreeMap::new()).await.unwrap();
        assert_eq!(c.report.text, "");
    }

    #[tokio::test]
    async fn only_the_last_turns_are_scanned() {
        let d = tempfile::tempdir().unwrap();
        let store = Store::open(&d.path().join("daemon.db")).await.unwrap();
        let mut seq = 0;
        let block = "```anycon-output\n{\"n\": 1}\n```";
        seed_turn(&store, 1, Some("run-1"), block, &mut seq).await;
        for t in 2..=(u64::from(TURNS_SCANNED) + 1) {
            seed_turn(&store, t, None, "chatter", &mut seq).await;
        }
        let decl = BTreeMap::from([("n".to_string(), FlowOutput::Number)]);
        let c = collect(&store, "s", "run-1", &decl).await.unwrap();
        assert_eq!(c.outputs, Err(OutputProblem::Missing), "turn 1 is the 33rd newest");
        seed_turn(&store, 99, Some("run-1"), block, &mut seq).await;
        let c = collect(&store, "s", "run-1", &decl).await.unwrap();
        assert_eq!(c.outputs, Ok(BTreeMap::from([("n".to_string(), serde_json::json!(1))])));
    }

    /// 最后一个块比 1 MiB 长，最后 1 MiB 的起点落在 6 个反引号的围栏行中间：和对整段文字调用 `extract` 的结果一样（`Missing`）。
    /// 只读恰好 1 MiB 的话，剩下的 3 个反引号会被当成一行完整的开始围栏。
    #[tokio::test]
    async fn a_cut_inside_a_fence_line_gives_the_same_answer_as_extract() {
        let d = tempfile::tempdir().unwrap();
        let store = Store::open(&d.path().join("daemon.db")).await.unwrap();
        let decl = BTreeMap::from([("n".to_string(), FlowOutput::Number)]);
        let (open, close) = ("```anycon-output\n", "\n```\n");
        let filler = "y".repeat(TEXT_TAIL_BYTES - open.len() - close.len());
        let tail = format!("{open}{filler}{close}");
        assert_eq!(tail.len(), TEXT_TAIL_BYTES);
        let full = format!("intro\n```{tail}");
        let want = output::extract(&[&full], &decl).map(|(_, o)| o);
        assert_eq!(want, Err(OutputProblem::Missing));
        let mut seq = 0;
        seed_turn(&store, 1, Some("run-1"), &full, &mut seq).await;
        let c = collect(&store, "s", "run-1", &decl).await.unwrap();
        assert_eq!(c.outputs, want);
    }
}
