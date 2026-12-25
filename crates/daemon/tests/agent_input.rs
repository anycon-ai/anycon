//! `agent_input`（docs/spec/daemon.md § 31）：anycon 自己写、交给了 agent 的文字记进会话历史，用户在产品里读得到原文。
//! 这里测 adapter 报告的那几种：照原文记下、daemon 自己负责的种类不收 adapter 的、镜像会话每次拉起都重报的文字只在变了
//! 的时候记、超过事件大小上限的截断并标出来。daemon 自己记的两种（合并的消息、附件的路径清单）在 `sessions.rs` 和
//! `file_attachments.rs` 里测。

use std::time::Duration;

use anycon_agent_api::AgentEvent;
use anycon_daemon::testutil::{TestClient, TestDaemon};
use anycon_protocol::*;
use serde_json::json;

const T: Duration = Duration::from_secs(10);

async fn create(td: &TestDaemon, c: &mut TestClient, prompt: &str) -> SessionSummary {
    c.call(td, methods::SESSION_CREATE, json!({ "agent": "fake", "prompt": prompt, "message_id": "m1" })).await.unwrap()
}

async fn wait_status(td: &TestDaemon, c: &mut TestClient, sid: &str, want: SessionStatus) {
    let t = std::time::Instant::now();
    loop {
        let s: SessionSummary = c.call(td, methods::SESSION_GET, json!({ "session_id": sid })).await.unwrap();
        if s.status == want {
            return;
        }
        assert!(t.elapsed() < T, "session stayed {:?}, expected {want:?}", s.status);
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

fn report(kind: AgentInputKind, text: &str) -> AgentEvent {
    AgentEvent::Event(Event::AgentInput {
        kind,
        text: text.into(),
        message_ids: vec![],
        request_id: None,
        truncated: false,
    })
}

/// 历史里的 `agent_input`：`(种类, 原文, 权限请求 id, 是否截断)`。
async fn recorded(
    td: &TestDaemon,
    c: &mut TestClient,
    sid: &str,
) -> Vec<(AgentInputKind, String, Option<String>, bool)> {
    let r: SessionHistoryResult =
        c.call(td, methods::SESSION_HISTORY, json!({ "session_id": sid, "limit": 1000 })).await.unwrap();
    r.events
        .into_iter()
        .filter_map(|e| match e.event {
            Event::AgentInput { kind, text, request_id, truncated, .. } => Some((kind, text, request_id, truncated)),
            _ => None,
        })
        .collect()
}

/// 把这个 turn 放完，等它结束：注入的事件到这时都已经处理过。
async fn finish(td: &TestDaemon, c: &mut TestClient, sid: &str) {
    td.fake.last_handle().release();
    wait_status(td, c, sid, SessionStatus::Idle).await;
}

#[tokio::test]
async fn what_an_adapter_reports_is_recorded_word_for_word() {
    let td = TestDaemon::start().await;
    let mut c = td.client("a");
    let s = create(&td, &mut c, "hold this").await;
    wait_status(&td, &mut c, &s.id, SessionStatus::Running).await;
    let h = td.fake.last_handle();
    h.inject(AgentEvent::Event(Event::AgentInput {
        kind: AgentInputKind::PermissionReply,
        text: "The user denied this tool call.".into(),
        message_ids: vec![],
        request_id: Some("req-1".into()),
        truncated: false,
    }))
    .await;
    let notice = "The user changed this conversation's additional instructions.\n\n  Answer in French.\n";
    h.inject(report(AgentInputKind::InstructionsChanged, notice)).await;
    finish(&td, &mut c, &s.id).await;
    assert_eq!(
        recorded(&td, &mut c, &s.id).await,
        vec![
            (
                AgentInputKind::PermissionReply,
                "The user denied this tool call.".to_string(),
                Some("req-1".into()),
                false
            ),
            (AgentInputKind::InstructionsChanged, notice.to_string(), None, false),
        ]
    );
    td.shutdown().await;
}

/// 合并的消息和附件清单由 daemon 在送出之后自己记，挂在用户消息上：adapter 报的不收，不认识的种类也不收。
#[tokio::test]
async fn the_kinds_the_daemon_records_itself_are_not_accepted_from_an_adapter() {
    let td = TestDaemon::start().await;
    let mut c = td.client("a");
    let s = create(&td, &mut c, "hold this").await;
    wait_status(&td, &mut c, &s.id, SessionStatus::Running).await;
    let h = td.fake.last_handle();
    for kind in [AgentInputKind::Attachments, AgentInputKind::Merged, AgentInputKind::Unknown] {
        h.inject(AgentEvent::Event(Event::AgentInput {
            kind,
            text: "made up by the adapter".into(),
            message_ids: vec!["m1".into()],
            request_id: None,
            truncated: false,
        }))
        .await;
    }
    finish(&td, &mut c, &s.id).await;
    assert_eq!(recorded(&td, &mut c, &s.id).await, vec![]);
    td.shutdown().await;
}

/// 镜像会话每次拉起 agent 都重报说明和工具定义。和这个会话上一次记下的同一种文字一样就不再加一条；变了才记，
/// 重启 daemon 之后照样按库里记下的那一条比。别的种类每次都记。
#[tokio::test]
async fn text_repeated_at_every_start_of_a_mirror_agent_is_recorded_once_until_it_changes() {
    let mut td = TestDaemon::start().await;
    let mut c = td.client("a");
    let s = create(&td, &mut c, "hold this").await;
    wait_status(&td, &mut c, &s.id, SessionStatus::Running).await;
    let h = td.fake.last_handle();
    for (kind, text) in [
        (AgentInputKind::MirrorTools, "tools v1"),
        (AgentInputKind::MirrorInstructions, "instructions v1"),
        (AgentInputKind::MirrorTools, "tools v1"),
        (AgentInputKind::MirrorInstructions, "instructions v1"),
        (AgentInputKind::MirrorInstructions, "instructions v2"),
        (AgentInputKind::MirrorTools, "tools v1"),
        (AgentInputKind::InstructionsChanged, "changed"),
        (AgentInputKind::InstructionsChanged, "changed"),
    ] {
        h.inject(report(kind, text)).await;
    }
    finish(&td, &mut c, &s.id).await;
    let first = vec![
        (AgentInputKind::MirrorTools, "tools v1".to_string(), None, false),
        (AgentInputKind::MirrorInstructions, "instructions v1".to_string(), None, false),
        (AgentInputKind::MirrorInstructions, "instructions v2".to_string(), None, false),
        (AgentInputKind::InstructionsChanged, "changed".to_string(), None, false),
        (AgentInputKind::InstructionsChanged, "changed".to_string(), None, false),
    ];
    assert_eq!(recorded(&td, &mut c, &s.id).await, first);

    td.restart().await;
    let mut c = td.client("a");
    let _: SessionSendResult = c
        .call(&td, methods::SESSION_SEND, json!({ "session_id": s.id, "message_id": "m2", "content": "hold again" }))
        .await
        .unwrap();
    wait_status(&td, &mut c, &s.id, SessionStatus::Running).await;
    let h = td.fake.last_handle();
    h.inject(report(AgentInputKind::MirrorTools, "tools v1")).await;
    h.inject(report(AgentInputKind::MirrorInstructions, "instructions v2")).await;
    h.inject(report(AgentInputKind::MirrorTools, "tools v2")).await;
    finish(&td, &mut c, &s.id).await;
    let mut all = first;
    all.push((AgentInputKind::MirrorTools, "tools v2".to_string(), None, false));
    assert_eq!(recorded(&td, &mut c, &s.id).await, all);
    td.shutdown().await;
}

#[tokio::test]
async fn text_over_the_event_size_limit_is_cut_and_marked() {
    let td = TestDaemon::start().await;
    let mut c = td.client("a");
    let s = create(&td, &mut c, "hold this").await;
    wait_status(&td, &mut c, &s.id, SessionStatus::Running).await;
    let long = "界".repeat(40 * 1024);
    let h = td.fake.last_handle();
    h.inject(report(AgentInputKind::InstructionsChanged, &long)).await;
    // 镜像的说明先截断再比较：同一份超长的文字重报时仍然只记一次
    h.inject(report(AgentInputKind::MirrorInstructions, &long)).await;
    h.inject(report(AgentInputKind::MirrorInstructions, &long)).await;
    finish(&td, &mut c, &s.id).await;
    let got = recorded(&td, &mut c, &s.id).await;
    assert_eq!(
        got.iter().map(|(kind, ..)| *kind).collect::<Vec<_>>(),
        vec![AgentInputKind::InstructionsChanged, AgentInputKind::MirrorInstructions]
    );
    for (_, text, _, truncated) in &got {
        assert!(*truncated);
        assert!(text.len() <= 64 * 1024 && text.len() > 60 * 1024, "{}", text.len());
        assert!(long.starts_with(text.trim_end_matches('…')) && text.ends_with('…'));
    }
    td.shutdown().await;
}
