//! 会话回退的目标、文件失败、事件兼容和原生续接位置。

mod common;

use std::sync::atomic::Ordering;

use anycon_daemon::testutil::InterjectFailure;
use anycon_protocol::*;
use common::wt::{reason, Fx};
use serde_json::{json, Value};

async fn create(f: &mut Fx, id: &str, prompt: &str) -> String {
    let session: SessionSummary = f
        .call(
            methods::SESSION_CREATE,
            json!({
                "agent":"fake","project":"proj","message_id":id,"prompt":prompt,
            }),
        )
        .await
        .unwrap();
    session.id
}

async fn check(f: &mut Fx, sid: &str, id: &str) -> SessionRewindCheckResult {
    f.call(methods::SESSION_REWIND_CHECK, json!({"session_id":sid,"message_id":id})).await.unwrap()
}

async fn rewind(f: &mut Fx, sid: &str, id: &str, scope: RewindScope) -> Result<SessionRewindResult, RpcError> {
    f.call(methods::SESSION_REWIND, json!({"session_id":sid,"message_id":id,"scope":scope})).await
}

async fn events(f: &mut Fx, sid: &str) -> Vec<SessionEvent> {
    let history: SessionHistoryResult = f
        .call(
            methods::SESSION_HISTORY,
            json!({
                "session_id":sid,"rewind_events":true,
            }),
        )
        .await
        .unwrap();
    history.events
}

async fn send(f: &mut Fx, sid: &str, id: &str, text: &str) -> SessionSendResult {
    f.call(methods::SESSION_SEND, json!({ "session_id": sid, "message_id": id, "content": text })).await.unwrap()
}

#[tokio::test]
async fn scopes_append_history_and_rewinds_can_reach_earlier_turns() {
    let mut f = Fx::new().await;
    let sid = create(&mut f, "m1", "keep original record").await;
    f.wait_status(&sid, SessionStatus::Idle).await;
    send(&mut f, &sid, "m2", "rewind this turn").await;
    let before = f.wait_status(&sid, SessionStatus::Idle).await;
    let available = check(&mut f, &sid, "m2").await;
    assert!(available.target.available && available.conversation.available && available.files.available);
    let files = rewind(&mut f, &sid, "m2", RewindScope::Files).await.unwrap();
    assert!(!files.conversation && files.files);
    assert!(check(&mut f, &sid, "m2").await.conversation.available);
    let conversation = rewind(&mut f, &sid, "m2", RewindScope::Conversation).await.unwrap();
    assert!(conversation.conversation && !conversation.files);
    assert_eq!(conversation.to_seq, files.to_seq);
    let rewound = check(&mut f, &sid, "m2").await;
    assert!(rewound.target.available && rewound.files.available);
    assert_eq!(rewound.conversation.reason.as_deref(), Some("already_rewound"));
    let files_after_conversation = rewind(&mut f, &sid, "m2", RewindScope::Files).await.unwrap();
    assert!(files_after_conversation.files && !files_after_conversation.conversation);
    assert_eq!(files_after_conversation.to_seq, conversation.to_seq);
    let both = rewind(&mut f, &sid, "m1", RewindScope::Both).await.unwrap();
    assert!(both.conversation && both.files && both.to_seq < conversation.to_seq);
    assert_eq!(check(&mut f, &sid, "m2").await.files.reason.as_deref(), Some("already_rewound"));
    let append_only = events(&mut f, &sid).await;
    assert!(append_only
        .iter()
        .any(|event| matches!(&event.event, Event::UserMessage { message_id, .. } if message_id == "m2")));
    assert!(matches!(append_only.last().unwrap().event, Event::Rewind { message_count: 2, .. }));
    assert!(matches!(f.events(&sid).await.last().unwrap().event, Event::Notice { .. }));
    assert_eq!(f.get(&sid).await.usage, before.usage);
    let search: SessionSearchResult = f.call(methods::SESSION_SEARCH, json!({"query":"original"})).await.unwrap();
    assert!(search.hits.iter().any(|hit| hit.session_id == sid));
    let audit: NodeAuditResult = f.call(methods::NODE_AUDIT, json!({})).await.unwrap();
    assert_eq!(audit.entries.iter().filter(|e| e.action == "session.rewind").count(), 4);
}

#[tokio::test]
async fn queued_rewind_preserves_the_previous_turn_tail_and_removes_merged_messages() {
    let mut f = Fx::new().await;
    f.td.fake.interject.store(true, Ordering::SeqCst);
    f.td.fake.interject_folds_into_turn.store(true, Ordering::SeqCst);
    let _: AgentListResult = f.call(methods::AGENT_LIST, json!({"refresh":true})).await.unwrap();
    let sid = create(&mut f, "m1", "hold").await;
    f.wait_status(&sid, SessionStatus::Running).await;
    *f.td.fake.interject_failure.lock().unwrap() = Some(InterjectFailure::Hang);
    let steer = send(&mut f, &sid, "m1-steer", "interjection for the first turn").await;
    assert_eq!((steer.turn_id, steer.queued), (Some(1), false));
    assert!(send(&mut f, &sid, "m2", "queued first").await.queued);
    f.td.fake.interject_gate.notify_one();
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        while f.td.ctx.sessions.in_flight_interjections(&sid).await != 0 {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the first interjection should finish while turn 1 is active");
    *f.td.fake.interject_failure.lock().unwrap() = None;
    let later = send(&mut f, &sid, "m3", "queued second").await;
    assert_eq!((later.turn_id, later.queued), (None, true));
    f.td.fake.handles.lock().unwrap()[0].release();
    f.wait_status(&sid, SessionStatus::Idle).await;
    let result = rewind(&mut f, &sid, "m2", RewindScope::Conversation).await.unwrap();
    let history = events(&mut f, &sid).await;
    let Some(Event::Rewind { turn_seq: Some(turn_seq), message_count: 2, .. }) = history.last().map(|e| &e.event)
    else {
        panic!("expected a rewind for both queued messages: {history:?}");
    };
    let old_tail = history.iter().find(|e| matches!(e.event, Event::TurnDone { turn_id: 1, .. })).unwrap();
    assert!(result.to_seq < old_tail.seq && old_tail.seq < *turn_seq);
    let store = &f.td.ctx.store;
    assert!(!store.is_rewound(&sid, old_tail.seq, false).await.unwrap());
    assert!(store.is_rewound(&sid, *turn_seq, false).await.unwrap());
    let merged = store.find_user_message(&sid, "m3").await.unwrap().unwrap();
    assert!(merged < *turn_seq && store.is_rewound(&sid, merged, true).await.unwrap());
    let steer = store.find_user_message(&sid, "m1-steer").await.unwrap().unwrap();
    assert!(!store.is_rewound(&sid, steer, true).await.unwrap());
    {
        let handle = f.td.fake.last_handle();
        let inputs = handle.inputs.lock().unwrap();
        assert_eq!(inputs.len(), 3);
        let merged_input = &inputs[2];
        assert!(!merged_input.interject);
        assert!(
            merged_input.content.find("queued first").unwrap() < merged_input.content.find("queued second").unwrap()
        );
    }
    assert_eq!(check(&mut f, &sid, "m3").await.target.reason.as_deref(), Some("not_turn_start"));
}

#[tokio::test]
async fn an_earlier_message_whose_turn_was_rewound_cannot_be_a_target() {
    let mut f = Fx::new().await;
    let sid = create(&mut f, "initial", "start").await;
    let idle = f.wait_status(&sid, SessionStatus::Idle).await;
    let store = &f.td.ctx.store;
    let seq = idle.last_seq;
    let user = |id: &str| Event::UserMessage {
        message_id: id.into(),
        content: id.into(),
        by_device: "local".into(),
        attachments: vec![],
    };
    // 旧 driver 的插话在 target 之前收到，迟到的失败却让它在 target 那一轮之后才开轮。
    for (offset, turn_id, event) in [
        (1, None, user("late")),
        (2, None, user("target")),
        (3, Some(2), Event::TurnStart { turn_id: 2, message_id: "target".into() }),
        (4, Some(3), Event::TurnStart { turn_id: 3, message_id: "late".into() }),
    ] {
        store
            .append_event(&SessionEvent { session_id: sid.clone(), seq: seq + offset, ts_ms: 1, turn_id, event })
            .await
            .unwrap();
    }
    store.turn_start(&sid, 3, "late", 1).await.unwrap();
    store.set_rewind_point(&sid, "late", idle.agent_session_id.as_deref().unwrap(), &json!({})).await.unwrap();
    assert!(check(&mut f, &sid, "late").await.conversation.available);
    f.td.ctx
        .store
        .append_event(&SessionEvent {
            session_id: sid.clone(),
            seq: seq + 5,
            ts_ms: 1,
            turn_id: None,
            event: Event::Rewind {
                message_id: "target".into(),
                to_seq: seq + 2,
                turn_seq: Some(seq + 3),
                scope: RewindScope::Conversation,
                message_count: 1,
            },
        })
        .await
        .unwrap();
    assert_eq!(check(&mut f, &sid, "late").await.target.reason.as_deref(), Some("already_rewound"));
    assert_eq!(
        reason(&rewind(&mut f, &sid, "late", RewindScope::Conversation).await.unwrap_err()),
        Some("already_rewound")
    );
}

#[tokio::test]
async fn deferred_rewind_survives_archive_and_restart_and_supplies_the_fork_boundary() {
    let mut f = Fx::new().await;
    f.td.fake.fork_supported.store(true, Ordering::SeqCst);
    let _: AgentListResult = f.call(methods::AGENT_LIST, json!({"refresh":true})).await.unwrap();
    let session: SessionSummary = f
        .call(
            methods::SESSION_CREATE,
            json!({
                "agent":"fake","project":"proj","message_id":"m1","prompt":"source turn",
                "settings":{"system_prompt_append":"old instructions"},
            }),
        )
        .await
        .unwrap();
    let sid = session.id;
    f.wait_status(&sid, SessionStatus::Idle).await;
    rewind(&mut f, &sid, "m1", RewindScope::Conversation).await.unwrap();
    let old = f.td.ctx.store.get_session(&sid).await.unwrap().unwrap().pending_rewind.unwrap();
    assert_eq!(old.launch_args["system_prompt_append"], "old instructions");
    let _: SessionSetSettingsResult = f
        .call(methods::SESSION_SET_SETTINGS, json!({"session_id":sid,"settings":{},"clear":["system_prompt_append"]}))
        .await
        .unwrap();
    let pending = f.td.ctx.store.get_session(&sid).await.unwrap().unwrap().pending_rewind.unwrap();
    assert!(pending.launch_args.get("system_prompt_append").is_none());
    assert_eq!(pending.launch_args["fake_rewind"], old.launch_args["fake_rewind"]);
    let _: Empty = f.call(methods::SESSION_ARCHIVE, json!({"session_id": sid})).await.unwrap();
    f.td.restart().await;
    f.c = f.td.client("after restart");
    let _: Empty = f.call(methods::SESSION_UNARCHIVE, json!({"session_id": sid})).await.unwrap();
    let fork: SessionSummary = f.call(methods::SESSION_FORK, json!({"session_id":sid})).await.unwrap();
    assert_eq!(check(&mut f, &fork.id, "m1").await.target.reason.as_deref(), Some("not_own_message"));
    let row = f.td.ctx.store.get_session(&fork.id).await.unwrap().unwrap();
    assert_eq!(row.pending_fork.as_ref(), Some(&pending));
    send(&mut f, &sid, "m2", "new turn").await;
    f.wait_status(&sid, SessionStatus::Idle).await;
    assert_eq!(f.td.fake.spawns.lock().unwrap().last().unwrap().resume.as_ref(), Some(&pending));
    assert!(f.td.ctx.store.get_session(&sid).await.unwrap().unwrap().pending_rewind.is_none());
    assert!(check(&mut f, &sid, "m2").await.conversation.available);
}

#[tokio::test]
async fn failed_files_warn_without_rewinding_even_for_both() {
    let mut f = Fx::new().await;
    let sid = create(&mut f, "m1", "fail-files").await;
    f.wait_status(&sid, SessionStatus::Idle).await;
    for scope in [RewindScope::Both, RewindScope::Files] {
        let error = rewind(&mut f, &sid, "m1", scope).await.unwrap_err();
        assert_eq!(reason(&error), Some("file_rewind_incomplete"));
        assert_eq!(error.data.as_ref().unwrap().partial, Some(true));
        assert!(error.message.contains("fake CLI skipped"));
        let history = events(&mut f, &sid).await;
        assert!(!history.iter().any(|e| matches!(e.event, Event::Rewind { .. })));
        assert!(
            matches!(&history.last().unwrap().event, Event::Notice { code, level: NoticeLevel::Warning, .. } if code == "file_rewind_incomplete")
        );
        assert!(f.td.ctx.store.get_session(&sid).await.unwrap().unwrap().pending_rewind.is_none());
    }
    let audit: NodeAuditResult = f.call(methods::NODE_AUDIT, json!({})).await.unwrap();
    assert_eq!(audit.entries.iter().filter(|e| e.action == "session.rewind").count(), 2);
    rewind(&mut f, &sid, "m1", RewindScope::Conversation).await.unwrap();
}

#[tokio::test]
async fn a_completed_file_restore_is_recorded_if_conversation_rewind_fails() {
    let mut f = Fx::new().await;
    let sid = create(&mut f, "m1", "fail-conversation").await;
    f.wait_status(&sid, SessionStatus::Idle).await;
    let error = rewind(&mut f, &sid, "m1", RewindScope::Both).await.unwrap_err();
    assert_eq!(reason(&error), Some("conversation_rewind_failed"));
    let restored = error.data.unwrap().rewind_result.unwrap();
    assert!(restored.files && !restored.conversation);
    let history = events(&mut f, &sid).await;
    assert_eq!(history.last().unwrap().seq, restored.seq);
    assert!(matches!(history.last().unwrap().event, Event::Rewind { scope: RewindScope::Files, .. }));
    assert!(check(&mut f, &sid, "m1").await.conversation.available);
}

#[tokio::test]
async fn missing_checkpoint_leaves_no_file_restore_warning_or_audit() {
    let mut f = Fx::new().await;
    let sid = create(&mut f, "m1", "no-files").await;
    f.wait_status(&sid, SessionStatus::Idle).await;
    let before = events(&mut f, &sid).await;
    let error = rewind(&mut f, &sid, "m1", RewindScope::Both).await.unwrap_err();
    assert_eq!(reason(&error), Some("file_checkpoint_missing"));
    assert_eq!(error.data.unwrap().partial, Some(false));
    assert_eq!(events(&mut f, &sid).await, before);
    let audit: NodeAuditResult = f.call(methods::NODE_AUDIT, json!({})).await.unwrap();
    assert!(!audit.entries.iter().any(|e| e.action == "session.rewind"));
}

#[tokio::test]
async fn busy_interjection_foreign_and_failed_targets_are_rejected() {
    let mut f = Fx::new().await;
    f.td.fake.interject.store(true, Ordering::SeqCst);
    f.td.fake.interject_folds_into_turn.store(true, Ordering::SeqCst);
    let _: AgentListResult = f.call(methods::AGENT_LIST, json!({"refresh":true})).await.unwrap();
    let sid = create(&mut f, "m1", "slow").await;
    f.wait_status(&sid, SessionStatus::Running).await;
    let error = rewind(&mut f, &sid, "m1", RewindScope::Conversation).await.unwrap_err();
    assert_eq!(error.stable_code(), Some(ErrorCode::Busy));
    send(&mut f, &sid, "m2", "interject").await;
    f.wait_status(&sid, SessionStatus::Idle).await;
    assert_eq!(check(&mut f, &sid, "m2").await.target.reason.as_deref(), Some("not_turn_start"));
    send(&mut f, &sid, "m3", "separate turn").await;
    f.wait_status(&sid, SessionStatus::Idle).await;
    rewind(&mut f, &sid, "m3", RewindScope::Conversation).await.unwrap();
    let store = &f.td.ctx.store;
    let interjection = store.find_user_message(&sid, "m2").await.unwrap().unwrap();
    assert!(!store.is_rewound(&sid, interjection, true).await.unwrap());
    let other = create(&mut f, "foreign", "error").await;
    f.wait_status(&other, SessionStatus::Idle).await;
    assert_eq!(check(&mut f, &sid, "foreign").await.target.reason.as_deref(), Some("not_own_message"));
    let error = rewind(&mut f, &other, "foreign", RewindScope::Both).await.unwrap_err();
    assert_eq!(error.stable_code(), Some(ErrorCode::Invalid));
    assert_eq!(reason(&error), Some("no_rewind_point"));
}

#[tokio::test]
async fn twin_devices_cannot_check_or_rewind() {
    let mut f = Fx::new().await;
    let sid = create(&mut f, "m1", "human only").await;
    let mut twin = f.td.twin_device_client("twin-rewind", "twin").await;
    for method in [methods::SESSION_REWIND, methods::SESSION_REWIND_CHECK] {
        let error = twin
            .call::<Value>(
                &f.td,
                method,
                json!({
                    "session_id":sid,"message_id":"m1","scope":"both",
                }),
            )
            .await
            .unwrap_err();
        assert_eq!(error.stable_code(), Some(ErrorCode::Forbidden));
        assert_eq!(reason(&error), Some("twin_device"));
    }
}

#[tokio::test]
async fn unsupported_scope_does_not_start_an_agent_operation() {
    let mut f = Fx::new().await;
    let sid = create(&mut f, "m1", "agent capability").await;
    f.wait_status(&sid, SessionStatus::Idle).await;
    f.td.fake.rewind_supported.store(false, Ordering::SeqCst);
    let _: AgentListResult = f.call(methods::AGENT_LIST, json!({"refresh":true})).await.unwrap();
    let capability = check(&mut f, &sid, "m1").await;
    assert_eq!(capability.files.reason.as_deref(), Some("unsupported"));
    assert_eq!(capability.conversation.reason.as_deref(), Some("unsupported"));
    let error = rewind(&mut f, &sid, "m1", RewindScope::Both).await.unwrap_err();
    assert_eq!(error.stable_code(), Some(ErrorCode::Unsupported));
}
