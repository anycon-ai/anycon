//! 运行停下来等人时的「经过」事件和通知（docs/spec/daemon.md § 30.11）。
//!
//! 入参是调度器要写的这次等待本身（[`Wait`]），不是 `FlowRun`：`FlowRun.gate` 是读取时才算出来的（`run_store` 的 `run_with_gate`），
//! 调度器在事务里手里没有它，靠它判断会漏掉 gate 的等待。
//!
//! 调度器的约定：
//! 1. 在持清单锁的同一个事务里，先做有条件的运行状态写（`running → waiting` / `paused`），写成功了再用
//!    [`waiting_event`] 算出事件、用 `event_append_on` 写进「经过」（写法同 `start.rs` 的 `flow_started`、`runs.rs` 的 `flow_finished`）；
//!    条件没满足（别的写先到了）就什么也不写。
//! 2. 事务提交之后、并且只在第 1 步的写成功时，调 [`announce`]。没抢到写的一方不宣布。
//!
//! 通知**至多一次**：推送本身不做 60 秒去重（`Notifier::flow_waiting`），「只在写成功时宣布」防的是重复；
//! 提交和 `announce` 之间崩溃、或者还没连上 hub 时，这一次推送就丢了，没有谁会补发（在线的客户端从 `flow.run_changed` 看得到）。
//! 明文信封里只有类别词和 `todo_<todo_id>`：流程名、步骤和原因都不出现。
//!
//! 「记不记」和「推不推」是两条规则，都按原因定，不按状态转换定：
//! - 记进「经过」：gate，以及除 `user`、带 `resume_at_ms` 的 `usage_limit` / `agent_unavailable` / `node_unavailable`、
//!   `Unknown`（daemon 自己不产生）以外的暂停原因；
//! - 推送：同一集合去掉 `taken_over`——接手的人就在现场，记下来但不打扰他。

use anycon_protocol::{FlowPause, FlowPauseReason, TodoEventData};

use crate::notify::Notifier;

/// 运行刚进入的等待。
#[derive(Debug, Clone, Copy)]
pub enum Wait<'a> {
    /// 停在 `gate` 上等人答复；`node` 是 gate 所在的步骤。
    Gate { node: &'a str },
    /// 暂停了，原因和相关信息在 `FlowPause` 里（和写进运行记录的那份一样）。
    Pause(&'a FlowPause),
}

/// 这次等待要不要记进「经过」。
pub fn is_recorded(wait: &Wait) -> bool {
    match wait {
        Wait::Gate { .. } => true,
        Wait::Pause(p) => match p.reason {
            FlowPauseReason::User | FlowPauseReason::Unknown => false,
            FlowPauseReason::UsageLimit | FlowPauseReason::AgentUnavailable | FlowPauseReason::NodeUnavailable => {
                p.resume_at_ms.is_none()
            }
            _ => true,
        },
    }
}

/// 这次等待要不要推送：记进「经过」的，去掉 `taken_over`（人自己造成的暂停，他就在现场）。
pub fn needs_push(wait: &Wait) -> bool {
    is_recorded(wait) && !matches!(wait, Wait::Pause(p) if p.reason == FlowPauseReason::TakenOver)
}

/// 要记进「经过」的 `flow_waiting` 事件（§ 30.11）；不记时 `None`。
/// `reason` 是 gate 时为 `"gate"`，暂停时是原因的线路名（`FlowPauseReason::as_str`，穷尽匹配，新增的原因编译时就会提醒）。
/// 调度器在状态写的同一个事务里把它写进「经过」，见模块说明。
pub fn waiting_event(run_id: &str, wait: &Wait) -> Option<TodoEventData> {
    if !is_recorded(wait) {
        return None;
    }
    let (reason, node) = match wait {
        Wait::Gate { node } => ("gate", Some((*node).to_string())),
        Wait::Pause(p) => (p.reason.as_str(), p.node.clone()),
    };
    Some(TodoEventData::FlowWaiting { run_id: run_id.to_string(), reason: reason.to_string(), node })
}

/// 发 `flow_waiting` 通知：恰在 [`needs_push`] 时发（至多一次，见模块说明）。
/// 调用方在事务提交之后调用，并且只在自己的有条件状态写成功时调用；这里没有 60 秒去重兜底。
pub fn announce(notifier: &Notifier, todo_id: &str, wait: &Wait) {
    if needs_push(wait) {
        notifier.flow_waiting(todo_id);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use anycon_protocol::*;

    use super::*;
    use crate::clients::Clients;
    use crate::config::{Config, ConfigStore, Paths};
    use crate::notify::testing::Recorder;

    fn pause(reason: FlowPauseReason, resume_at_ms: Option<u64>) -> FlowPause {
        FlowPause { reason, node: Some("work".into()), seq: Some(2), resume_at_ms, detail: None }
    }

    fn event(reason: &str, node: Option<&str>) -> Option<TodoEventData> {
        Some(TodoEventData::FlowWaiting { run_id: "r1".into(), reason: reason.into(), node: node.map(String::from) })
    }

    #[test]
    fn a_gate_wait_is_recorded_and_pushed_with_its_node() {
        let w = Wait::Gate { node: "approve" };
        assert_eq!(waiting_event("r1", &w), event("gate", Some("approve")));
        assert!(needs_push(&w));
    }

    #[test]
    fn every_pause_reason_follows_the_two_rules() {
        use FlowPauseReason as R;
        // (原因, 记进「经过」的线路名, 是否推送)
        let all = [
            (R::User, None, false),
            (R::Limit, Some("limit"), true),
            (R::Deadline, Some("deadline"), true),
            (R::Budget, Some("budget"), true),
            (R::LoopMax, Some("loop_max"), true),
            (R::NoProgress, Some("no_progress"), true),
            (R::Error, Some("error"), true),
            (R::BadOutput, Some("bad_output"), true),
            (R::Stuck, Some("stuck"), true),
            // 记但不推：接手的人就在现场
            (R::TakenOver, Some("taken_over"), false),
            (R::UsageLimit, Some("usage_limit"), true),
            (R::GitState, Some("git_state"), true),
            (R::Worktree, Some("worktree"), true),
            // 没有恢复时间（`not_ready`、`offline`、拒绝的次数用完之后）：记并推送
            (R::AgentUnavailable, Some("agent_unavailable"), true),
            (R::NodeUnavailable, Some("node_unavailable"), true),
            (R::Check, Some("check"), true),
            (R::Judge, Some("judge"), true),
            // daemon 自己不产生
            (R::Unknown, None, false),
        ];
        for (reason, recorded, push) in all {
            let p = pause(reason, None);
            let w = Wait::Pause(&p);
            assert_eq!(waiting_event("r1", &w), recorded.and_then(|r| event(r, Some("work"))), "{reason:?} recorded");
            assert_eq!(needs_push(&w), push, "{reason:?} push");
        }
    }

    #[test]
    fn a_timed_usage_limit_is_neither_recorded_nor_pushed() {
        let timed = pause(FlowPauseReason::UsageLimit, Some(1_000));
        assert_eq!(waiting_event("r1", &Wait::Pause(&timed)), None);
        assert!(!needs_push(&Wait::Pause(&timed)));
        // resume_at_ms 只对 usage_limit、agent_unavailable 和 node_unavailable 有意义
        let other = pause(FlowPauseReason::Error, Some(1_000));
        assert_eq!(waiting_event("r1", &Wait::Pause(&other)), event("error", Some("work")));
        assert!(needs_push(&Wait::Pause(&other)));
    }

    #[test]
    fn a_timed_agent_unavailable_pause_is_neither_recorded_nor_pushed() {
        let timed = pause(FlowPauseReason::AgentUnavailable, Some(1_000));
        assert_eq!(waiting_event("r1", &Wait::Pause(&timed)), None);
        assert!(!needs_push(&Wait::Pause(&timed)));
        let untimed = pause(FlowPauseReason::AgentUnavailable, None);
        assert_eq!(waiting_event("r1", &Wait::Pause(&untimed)), event("agent_unavailable", Some("work")));
        assert!(needs_push(&Wait::Pause(&untimed)));
    }

    #[test]
    fn a_timed_node_unavailable_pause_is_neither_recorded_nor_pushed() {
        let timed = pause(FlowPauseReason::NodeUnavailable, Some(1_000));
        assert_eq!(waiting_event("r1", &Wait::Pause(&timed)), None);
        assert!(!needs_push(&Wait::Pause(&timed)));
        let untimed = pause(FlowPauseReason::NodeUnavailable, None);
        assert_eq!(waiting_event("r1", &Wait::Pause(&untimed)), event("node_unavailable", Some("work")));
        assert!(needs_push(&Wait::Pause(&untimed)));
    }

    #[test]
    fn a_pause_without_a_node_has_no_node_in_the_event() {
        let p =
            FlowPause { reason: FlowPauseReason::Deadline, node: None, seq: None, resume_at_ms: None, detail: None };
        assert_eq!(waiting_event("r1", &Wait::Pause(&p)), event("deadline", None));
    }

    #[test]
    fn announce_pushes_exactly_when_needs_push_and_never_dedupes() {
        let d = tempfile::tempdir().unwrap();
        let config = ConfigStore::with_config(Paths::new(d.path()), Config::default());
        let n = Notifier::new(config, Clients::new());
        let rec = Arc::new(Recorder::default());
        n.set_out(rec.clone());
        for (reason, resume) in [
            (FlowPauseReason::User, None),
            (FlowPauseReason::UsageLimit, Some(5)),
            (FlowPauseReason::AgentUnavailable, Some(5)),
            (FlowPauseReason::TakenOver, None),
            (FlowPauseReason::Unknown, None),
        ] {
            announce(&n, "t1", &Wait::Pause(&pause(reason, resume)));
        }
        assert!(rec.0.lock().unwrap().is_empty());
        announce(&n, "t1", &Wait::Pause(&pause(FlowPauseReason::Error, None)));
        announce(&n, "t1", &Wait::Gate { node: "g" });
        let got = rec.0.lock().unwrap().clone();
        assert_eq!(got.len(), 2);
        assert!(got.iter().all(|b| b.category == NotifyCategory::FlowWaiting
            && b.session_id.as_deref() == Some("todo_t1")
            && b.detail.is_none()));
    }
}
