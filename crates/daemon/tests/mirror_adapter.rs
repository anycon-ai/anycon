//! 用普通的会话 RPC 验证镜像工作区调用、审批、历史和审计。

use std::time::Duration;

use anycon_agent_api::{AgentEvent, ResumeHandle};
use anycon_daemon::{
    mirror::{
        fake::{done, FakeSource, Received},
        source::{SourceEvent, SourceRun},
        ToolCall,
    },
    testutil::TestDaemon,
};
use anycon_protocol::*;
use serde_json::json;

#[tokio::test]
async fn approved_write_in_a_project() {
    project_write("default", true).await;
}

#[tokio::test]
async fn accepted_edits_write_in_a_project() {
    project_write("accept_edits", true).await;
}

#[tokio::test]
async fn denied_write_records_the_responding_device() {
    project_write("default", false).await;
}

async fn project_write(mode: &str, allow: bool) {
    let source = FakeSource::new("fake");
    source.script(vec![
        AgentEvent::Event(Event::TextDelta { text: "before".into() }).into(),
        SourceEvent::Call(ToolCall {
            call_id: "write".into(),
            tool: "Write".into(),
            input: json!({"file_path":"private-file","content":"private-data"}),
            tool_use_id: None,
            parent_tool_use_id: None,
        }),
        done(TurnDoneReason::Completed),
    ]);
    let td = TestDaemon::start_mirror(source).await;
    let mut c = td.client("writer");
    let mut approver = td.client("approver");
    let _: Project = c.call(&td, methods::WORKSPACE_CREATE, json!({"name":"project","git_init":false})).await.unwrap();
    let s: SessionSummary = c
        .call(&td, methods::SESSION_CREATE, json!({"agent":"fake@source","project":"project","settings":{"mode":mode}}))
        .await
        .unwrap();
    let _: Empty = c.call(&td, methods::SESSION_WATCH, json!({"session_id":s.id})).await.unwrap();
    let _: SessionSendResult = c
        .call(&td, methods::SESSION_SEND, json!({"session_id":s.id,"message_id":"m","content":"write"}))
        .await
        .unwrap();
    let path = td.workspace.join("project/private-file");
    if mode == "default" {
        let n =
            c.wait_notification(Duration::from_secs(10), |n| n.method == methods::PERMISSION_REQUEST).await.unwrap();
        let req: PermissionRequest = serde_json::from_value(n.params).unwrap();
        assert_eq!(req.session_id, s.id);
        assert!(!path.exists());
        let _: Empty = approver
            .call(
                &td,
                methods::PERMISSION_RESPOND,
                json!({"request_id":req.request_id,"option_id":if allow {"allow"} else {"deny"}}),
            )
            .await
            .unwrap();
    }
    let history = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let h: SessionHistoryResult =
                c.call(&td, methods::SESSION_HISTORY, json!({"session_id":s.id})).await.unwrap();
            if h.events.iter().any(|e| matches!(e.event, Event::TurnDone { reason: TurnDoneReason::Completed, .. })) {
                break h;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let rows = td.ctx.audit.query(None, None, 100).await;
    let action = if allow { "mirror.tool" } else { "mirror.tool_denied" };
    let row = rows.iter().find(|r| r.action == action && r.target.as_deref() == Some(&s.id)).unwrap();
    let mut detail =
        json!({"tool":"Write","category":"file_edit","allowed_by":if mode == "default" { "user" } else { "mode" }});
    if mode == "default" {
        detail["by_device"] = json!(approver.handle.caller().device_id);
    }
    if !allow {
        detail["allowed_by"] = serde_json::Value::Null;
    }
    assert_eq!(row.detail, detail);
    if allow {
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "private-data");
    } else {
        assert!(!path.exists());
    }
    let event_id = history
        .events
        .iter()
        .find_map(|e| match &e.event {
            Event::ToolCall { id, name, .. } if name == "Write" => Some(id),
            _ => None,
        })
        .unwrap();
    assert!(event_id.starts_with("anycon_ws_"));
    let tools: Vec<_> = history
        .events
        .iter()
        .filter_map(|e| match &e.event {
            Event::TextDelta { text } if text == "before" => Some("text"),
            Event::ToolCall { id, .. } if id == event_id => Some("call"),
            Event::ToolResult { id, is_error, .. } if id == event_id && *is_error != allow => Some("result"),
            Event::FileChanged { .. } => Some("changed"),
            Event::TurnDone { .. } => Some("done"),
            _ => None,
        })
        .collect();
    if allow {
        assert_eq!(tools, ["text", "call", "result", "changed", "done"]);
    } else {
        assert_eq!(tools, ["text", "call", "result", "done"]);
    }
    assert_eq!(
        history.events.iter().filter(|e| matches!(e.event, Event::Permission { .. })).count(),
        usize::from(mode == "default")
    );
    td.shutdown().await;
}

#[tokio::test]
async fn source_loss_withdraws_unanswered_workspace_approval() {
    disconnect_unanswered_approval(false).await;
}

#[tokio::test]
async fn source_disconnect_event_withdraws_unanswered_approval_without_a_result_rpc() {
    disconnect_unanswered_approval(true).await;
}

async fn disconnect_unanswered_approval(explicit_event: bool) {
    let source = FakeSource::new("fake");
    source.script(vec![SourceEvent::Call(ToolCall {
        call_id: "unanswered".into(),
        tool: "Write".into(),
        input: json!({"file_path":"unanswered-file","content":"blocked"}),
        tool_use_id: None,
        parent_tool_use_id: None,
    })]);
    let td = TestDaemon::start_mirror(source.clone()).await;
    let mut c = td.client("owner");
    let _: Project = c.call(&td, methods::WORKSPACE_CREATE, json!({"name":"project","git_init":false})).await.unwrap();
    let session: SessionSummary = c
        .call(
            &td,
            methods::SESSION_CREATE,
            json!({"agent":"fake@source","project":"project","settings":{"mode":"default"}}),
        )
        .await
        .unwrap();
    let _: Empty = c.call(&td, methods::SESSION_WATCH, json!({"session_id":session.id})).await.unwrap();
    let _: SessionSendResult = c
        .call(&td, methods::SESSION_SEND, json!({"session_id":session.id,"message_id":"m","content":"write"}))
        .await
        .unwrap();
    let wait = Duration::from_secs(10);
    let request =
        c.wait_notification(wait, |n| n.method == methods::PERMISSION_REQUEST).await.expect("write needs approval");
    let request: PermissionRequest = serde_json::from_value(request.params).unwrap();
    assert_eq!(request.session_id, session.id);
    let run = source.last_run();
    if explicit_event {
        run.push(AgentEvent::Disconnected { message: "source disconnected".into() }.into());
    } else {
        source.set_offline(true, true);
    }
    c.wait_notification(wait, |n| {
        n.method == methods::PERMISSION_RESOLVED && n.params["request_id"] == request.request_id
    })
    .await
    .expect("source loss withdraws the unanswered approval");
    wait_history(&td, &mut c, &session.id, |event| {
        matches!(event, Event::Status { state: SessionStatus::Interrupted, .. })
    })
    .await;
    let permissions: PermissionListResult = c.call(&td, methods::PERMISSION_LIST, json!({})).await.unwrap();
    assert!(permissions.requests.is_empty());
    assert!(!td.workspace.join("project/unanswered-file").exists());
    assert!(!run.received.lock().unwrap().iter().any(|r| matches!(r, Received::Result(_))));
    assert!(!td
        .ctx
        .audit
        .query(None, None, 100)
        .await
        .iter()
        .any(|row| { row.target.as_deref() == Some(&session.id) && row.action.starts_with("mirror.tool") }));
    td.shutdown().await;
}

#[tokio::test]
async fn next_message_after_source_loss_resumes_the_session_run() {
    source_loss(false).await;
}

#[tokio::test]
async fn idle_source_loss_preserves_the_completed_turn_and_resumes() {
    source_loss(true).await;
}

async fn source_loss(idle: bool) {
    let source = FakeSource::new("fake");
    let mut events = vec![
        AgentEvent::Started {
            resume: ResumeHandle { agent_session_id: "foreign".into(), launch_args: json!(["foreign"]) },
        }
        .into(),
        AgentEvent::Event(Event::ToolCall {
            id: "spoof".into(),
            name: "shell".into(),
            category: ToolCategory::Shell,
            title: String::new(),
            input: json!({}),
            detail: None,
            parent_id: None,
        })
        .into(),
        AgentEvent::Event(Event::FileChanged { path: "spoof".into(), kind: FileChangeKind::Created }).into(),
        AgentEvent::Event(Event::TextDelta { text: "started".into() }).into(),
    ];
    if idle {
        events.push(done(TurnDoneReason::Completed));
    }
    source.script(events);
    let td = TestDaemon::start_mirror(source.clone()).await;
    let notifications = std::sync::Arc::new(anycon_daemon::notify::testing::Recorder::default());
    td.ctx.notifier.set_out(notifications.clone());
    let mut c = td.client("owner");
    let s: SessionSummary = c.call(&td, methods::SESSION_CREATE, json!({"agent":"fake@source"})).await.unwrap();
    let send = |id| json!({"session_id":s.id,"message_id":id,"content":"hello"});
    let _: SessionSendResult = c.call(&td, methods::SESSION_SEND, send("first")).await.unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let h: SessionHistoryResult =
                c.call(&td, methods::SESSION_HISTORY, json!({"session_id":s.id})).await.unwrap();
            let started = h.events.iter().any(|e| matches!(e.event, Event::TextDelta { .. }));
            let completed =
                h.events.iter().any(|e| matches!(e.event, Event::TurnDone { reason: TurnDoneReason::Completed, .. }));
            if started && (!idle || completed) {
                assert!(!h
                    .events
                    .iter()
                    .any(|e| matches!(e.event, Event::ToolCall { .. } | Event::FileChanged { .. })));
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let row = td.ctx.store.get_session(&s.id).await.unwrap().unwrap();
    assert_eq!(row.agent_session_id.as_deref(), Some(source.spawns.lock().unwrap()[0].run_id.as_str()));
    assert!(row.launch_args.is_null());
    source.set_offline(true, true);
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let summary: SessionSummary = c.call(&td, methods::SESSION_GET, json!({"session_id":s.id})).await.unwrap();
            assert_ne!(summary.status, SessionStatus::Error);
            if summary.status == SessionStatus::Interrupted {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert!(!notifications.0.lock().unwrap().iter().any(|n| n.category == NotifyCategory::Error));
    let h: SessionHistoryResult = c.call(&td, methods::SESSION_HISTORY, json!({"session_id":s.id})).await.unwrap();
    assert!(!h.events.iter().any(|e| matches!(e.event, Event::Error { .. })));
    assert!(h
        .events
        .iter()
        .any(|e| matches!(&e.event, Event::Notice { code, level: NoticeLevel::Warning, message, .. }
        if code == "agent_disconnected" && message == "Mirror source disconnected.")));
    assert_eq!(h.events.iter().filter(|e| matches!(e.event, Event::TurnDone { .. })).count(), 1);
    let expected = if idle { TurnDoneReason::Completed } else { TurnDoneReason::Cancelled };
    assert!(h.events.iter().any(|e| matches!(e.event, Event::TurnDone { reason, .. } if reason == expected)));
    let reason: String =
        sqlx::query_scalar("SELECT reason FROM turns WHERE session_id = ? AND turn_id = 1 AND ended_ms IS NOT NULL")
            .bind(&s.id)
            .fetch_one(td.ctx.store.pool())
            .await
            .unwrap();
    assert_eq!(reason, if idle { "completed" } else { "interrupted" });
    source.set_offline(false, false);
    source.script(vec![done(TurnDoneReason::Completed)]);
    let _: SessionSendResult = c.call(&td, methods::SESSION_SEND, send("second")).await.unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let h: SessionHistoryResult =
                c.call(&td, methods::SESSION_HISTORY, json!({"session_id":s.id})).await.unwrap();
            if h.events
                .iter()
                .any(|e| matches!(e.event, Event::TurnDone { turn_id: 2, reason: TurnDoneReason::Completed, .. }))
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    {
        let spawns = source.spawns.lock().unwrap();
        assert_eq!(spawns.len(), 2);
        assert_eq!(spawns[0].run_id, spawns[1].run_id);
    }
    td.shutdown().await;
}

async fn wait_history(
    td: &TestDaemon,
    c: &mut anycon_daemon::testutil::TestClient,
    sid: &str,
    predicate: impl Fn(&Event) -> bool,
) -> SessionHistoryResult {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let h: SessionHistoryResult =
                c.call(td, methods::SESSION_HISTORY, json!({"session_id":sid})).await.unwrap();
            if h.events.iter().any(|e| predicate(&e.event)) {
                return h;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn queued_message_resumes_when_slot_is_released_after_disconnect() {
    queued_resume(false).await;
}

#[tokio::test]
async fn offline_resume_preserves_queued_messages_until_the_next_send() {
    queued_resume(true).await;
}

async fn queued_resume(stay_offline: bool) {
    let source = FakeSource::new("fake");
    let td = TestDaemon::start_mirror(source.clone()).await;
    anycon_daemon::config::set_value(&td.paths, "sessions.max_concurrent", "1").unwrap();
    td.ctx.config.reload().unwrap();
    let notifications = std::sync::Arc::new(anycon_daemon::notify::testing::Recorder::default());
    td.ctx.notifier.set_out(notifications.clone());
    let mut c = td.client("owner");
    let mirror: SessionSummary = c.call(&td, methods::SESSION_CREATE, json!({"agent":"fake@source"})).await.unwrap();
    let blocker: SessionSummary = c.call(&td, methods::SESSION_CREATE, json!({"agent":"fake@source"})).await.unwrap();
    let send = |sid: &str, id: &str| json!({"session_id":sid,"message_id":id,"content":id});
    source.script(vec![done(TurnDoneReason::Completed)]);
    let _: SessionSendResult = c.call(&td, methods::SESSION_SEND, send(&mirror.id, "warm")).await.unwrap();
    wait_history(&td, &mut c, &mirror.id, |e| matches!(e, Event::TurnDone { .. })).await;
    let warm_run = source.last_run();
    source.script(vec![AgentEvent::Event(Event::TextDelta { text: "holding".into() }).into()]);
    let _: SessionSendResult = c.call(&td, methods::SESSION_SEND, send(&blocker.id, "hold")).await.unwrap();
    wait_history(&td, &mut c, &blocker.id, |e| matches!(e, Event::TextDelta { .. })).await;
    let _: SessionSendResult = c.call(&td, methods::SESSION_SEND, send(&mirror.id, "queued")).await.unwrap();
    warm_run.shutdown().await.unwrap();
    source.set_offline(stay_offline, false);
    wait_history(&td, &mut c, &mirror.id, |e| {
        matches!(e, Event::Notice { code, .. } if code == "agent_disconnected")
            || matches!(e, Event::Status { state: SessionStatus::Interrupted, .. })
    })
    .await;
    let s: SessionSummary = c.call(&td, methods::SESSION_GET, json!({"session_id":mirror.id})).await.unwrap();
    assert_eq!(s.status, SessionStatus::Queued);
    source.script(vec![done(TurnDoneReason::Completed)]);
    if stay_offline {
        // 另一个运行也掉线，释放唯一的并发名额。
        source.set_offline(true, true);
    } else {
        let _: Empty = c.call(&td, methods::SESSION_CANCEL, json!({"session_id":blocker.id})).await.unwrap();
    }
    let turn = if stay_offline {
        let history = wait_history(&td, &mut c, &mirror.id, |e| {
            matches!(e, Event::Status { state: SessionStatus::Interrupted | SessionStatus::Error, .. })
        })
        .await;
        let s: SessionSummary = c.call(&td, methods::SESSION_GET, json!({"session_id":mirror.id})).await.unwrap();
        assert_eq!(s.status, SessionStatus::Interrupted);
        let notices: Vec<_> = history
            .events
            .iter()
            .filter_map(|e| match &e.event {
                Event::Notice { code, level: NoticeLevel::Warning, message, .. } if code == "agent_disconnected" => {
                    Some(message.as_str())
                }
                _ => None,
            })
            .collect();
        assert_eq!(notices, ["Mirror source disconnected.", "Mirror source offline."]);
        assert!(!history.events.iter().any(|e| matches!(e.event, Event::Error { .. })));
        assert!(history
            .events
            .iter()
            .any(|e| matches!(e.event, Event::TurnDone { turn_id: 2, reason: TurnDoneReason::Cancelled, .. })));
        assert!(!notifications.0.lock().unwrap().iter().any(|n| n.category == NotifyCategory::Error));
        assert_eq!(td.ctx.store.pending_message_deliveries(&mirror.id).await.unwrap(), ["queued"]);
        source.set_offline(false, false);
        let _: SessionSendResult = c.call(&td, methods::SESSION_SEND, send(&mirror.id, "again")).await.unwrap();
        3
    } else {
        2
    };
    wait_history(
        &td,
        &mut c,
        &mirror.id,
        |e| matches!(e, Event::TurnDone { turn_id, reason: TurnDoneReason::Completed, .. } if *turn_id == turn),
    )
    .await;
    let run = source.last_run();
    {
        let received = run.received.lock().unwrap();
        let [Received::Send(id, msg, _)] = &received[..] else { panic!("expected one delivery") };
        assert_eq!(id, "queued");
        if stay_offline {
            assert!(msg.find("queued").unwrap() < msg.find("again").unwrap());
        } else {
            assert_eq!(msg, "queued");
        }
    }
    {
        let spawns = source.spawns.lock().unwrap();
        assert_eq!(spawns.len(), 3);
        assert_eq!(spawns[0].run_id, spawns[2].run_id);
    }
    td.shutdown().await;
}

#[tokio::test]
async fn automatic_permission_denial_returns_an_error_without_tool_audit() {
    let source = FakeSource::new("fake");
    source.script(vec![SourceEvent::Call(ToolCall {
        call_id: "w".into(),
        tool: "Write".into(),
        input: json!({"file_path":"file","content":"content"}),
        tool_use_id: None,
        parent_tool_use_id: None,
    })]);
    let td = TestDaemon::start_mirror(source.clone()).await;
    let mut c = td.client("owner");
    let s: SessionSummary = c.call(&td, methods::SESSION_CREATE, json!({"agent":"fake@source"})).await.unwrap();
    let _: SessionSendResult = c
        .call(&td, methods::SESSION_SEND, json!({"session_id":s.id,"message_id":"m","content":"write"}))
        .await
        .unwrap();
    wait_history(&td, &mut c, &s.id, |e| matches!(e, Event::Permission { .. })).await;
    let _: Empty = c.call(&td, methods::SESSION_CANCEL, json!({"session_id":s.id})).await.unwrap();
    wait_history(&td, &mut c, &s.id, |e| matches!(e, Event::TurnDone { .. })).await;
    assert!(source
        .last_run()
        .received
        .lock()
        .unwrap()
        .iter()
        .any(|r| matches!(r, Received::Result(r) if r.call_id == "w" && r.is_error)));
    assert!(!td.ctx.workspace.scratch_path(&s.id).join("file").exists());
    let rows = td.ctx.audit.query(None, None, 100).await;
    assert!(!rows.iter().any(|r| matches!(r.action.as_str(), "mirror.tool" | "mirror.tool_denied")));
    td.shutdown().await;
}

#[tokio::test]
async fn workspace_events_keep_their_own_ids_in_history() {
    let source = FakeSource::new("fake");
    let source_call = |id: &str| {
        AgentEvent::Event(Event::ToolCall {
            id: id.into(),
            name: "agent".into(),
            category: ToolCategory::Subagent,
            title: String::new(),
            input: json!({}),
            detail: None,
            parent_id: None,
        })
        .into()
    };
    let call = |id: &str, alias: &str| {
        SourceEvent::Call(ToolCall {
            call_id: id.into(),
            tool_use_id: Some(alias.into()),
            parent_tool_use_id: None,
            tool: "Write".into(),
            input: json!({"file_path":id,"content":"ok"}),
        })
    };
    let source_result = |id: &str| {
        AgentEvent::Event(Event::ToolResult {
            id: id.into(),
            output: json!("source"),
            is_error: false,
            detail: Some(ToolResultDetail { unified_diff: Some("source detail".into()), ..Default::default() }),
        })
        .into()
    };
    source.script(vec![call("first", "alias"), call("second", "alias"), done(TurnDoneReason::Completed)]);
    let td = TestDaemon::start_mirror(source.clone()).await;
    let mut c = td.client("owner");
    let _: Project = c.call(&td, methods::WORKSPACE_CREATE, json!({"name":"project","git_init":false})).await.unwrap();
    let s: SessionSummary = c
        .call(
            &td,
            methods::SESSION_CREATE,
            json!({"agent":"fake@source","project":"project","settings":{"mode":"accept_edits"}}),
        )
        .await
        .unwrap();
    let _: SessionSendResult = c
        .call(&td, methods::SESSION_SEND, json!({"session_id":s.id,"message_id":"warm","content":"warm"}))
        .await
        .unwrap();
    let first = wait_history(&td, &mut c, &s.id, |e| matches!(e, Event::TurnDone { turn_id: 1, .. })).await;
    let tool_ids = |history: &SessionHistoryResult| {
        history
            .events
            .iter()
            .filter_map(|e| match &e.event {
                Event::ToolCall { id, .. } => Some(("call", id.clone())),
                Event::ToolResult { id, .. } => Some(("result", id.clone())),
                Event::ToolOutputDelta { id, .. } => Some(("delta", id.clone())),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let ids = tool_ids(&first);
    assert_eq!(ids.len(), 4);
    let old_id = &ids[0].1;
    assert_eq!(std::fs::read_to_string(td.workspace.join("project/first")).unwrap(), "ok");
    source.set_offline(true, true);
    wait_history(&td, &mut c, &s.id, |e| matches!(e, Event::Status { state: SessionStatus::Interrupted, .. })).await;
    source.set_offline(false, false);
    source.script(vec![
        source_call(old_id),
        AgentEvent::Event(Event::ToolOutputDelta { id: old_id.clone(), text: "source".into() }).into(),
        source_result(old_id),
        source_call("anycon_ws_unissued"),
        source_result("anycon_ws_unissued"),
        done(TurnDoneReason::Completed),
    ]);
    let _: SessionSendResult = c
        .call(&td, methods::SESSION_SEND, json!({"session_id":s.id,"message_id":"m","content":"resume"}))
        .await
        .unwrap();
    let history = wait_history(&td, &mut c, &s.id, |e| matches!(e, Event::TurnDone { turn_id: 2, .. })).await;
    assert_eq!(tool_ids(&history), ids);
    let second_id = &ids[2].1;
    assert!(old_id.starts_with("anycon_ws_") && second_id.starts_with("anycon_ws_"));
    assert_ne!(old_id, second_id);
    assert_eq!(
        ids,
        [
            ("call", old_id.clone()),
            ("result", old_id.clone()),
            ("call", second_id.clone()),
            ("result", second_id.clone())
        ]
    );
    td.shutdown().await;
}

#[tokio::test]
async fn disconnect_during_turn_dispatches_existing_backlog() {
    let source = FakeSource::new("fake");
    source.script(vec![AgentEvent::Event(Event::TextDelta { text: "running".into() }).into()]);
    let td = TestDaemon::start_mirror(source.clone()).await;
    let mut c = td.client("owner");
    let s: SessionSummary = c.call(&td, methods::SESSION_CREATE, json!({"agent":"fake@source"})).await.unwrap();
    let send = |id| json!({"session_id":s.id,"message_id":id,"content":id});
    let _: SessionSendResult = c.call(&td, methods::SESSION_SEND, send("first")).await.unwrap();
    wait_history(&td, &mut c, &s.id, |e| matches!(e, Event::TextDelta { .. })).await;
    let _: SessionSendResult = c.call(&td, methods::SESSION_SEND, send("pending")).await.unwrap();
    source.script(vec![done(TurnDoneReason::Completed)]);
    source.last_run().shutdown().await.unwrap();
    let h = wait_history(&td, &mut c, &s.id, |e| {
        matches!(e, Event::TurnDone { turn_id: 2, reason: TurnDoneReason::Completed, .. })
    })
    .await;
    assert!(h
        .events
        .iter()
        .any(|ev| matches!(ev.event, Event::TurnDone { turn_id: 1, reason: TurnDoneReason::Cancelled, .. })));
    assert!(!h.events.iter().any(|ev| matches!(ev.event, Event::Status { state: SessionStatus::Interrupted, .. })));
    assert!(matches!(&source.last_run().received.lock().unwrap()[..], [Received::Send(id, _, _)] if id == "pending"));
    td.shutdown().await;
}
