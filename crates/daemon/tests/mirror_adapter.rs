//! 用普通的会话 RPC 验证镜像工作区调用、审批、历史和审计。

use std::time::Duration;

use anycon_agent_api::{AgentEvent, DisconnectReason, ResumeHandle, SettingsApply};
use anycon_daemon::sessions::RetireOutcome;
use anycon_daemon::{
    mirror::{
        fake::{done, FakeSource, Received, ShutdownMode},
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
            reviewed: false,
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
        reviewed: false,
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
        run.push(
            AgentEvent::Disconnected { reason: DisconnectReason::Offline, message: "source disconnected".into() }
                .into(),
        );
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
    assert!(h.events.iter().any(|e| matches!(&e.event, Event::Notice { code, level: NoticeLevel::Warning, .. }
        if code == "agent_disconnected")));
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

/// 镜像会话里 anycon 给 agent 的两段文字，在项目所在节点的会话历史里读得到原文（docs/spec/daemon.md § 31）：工作区工具的
/// 定义（本机写的，和交给源节点的那一份一致），和源节点上的 adapter 报来的说明全文。agent 重新拉起时两者都会重报，
/// 没变就不再记；说明变了再记一条。
#[tokio::test]
async fn the_text_given_to_a_mirror_agent_is_in_the_history_and_not_repeated_when_the_agent_starts_again() {
    let instructions = |text: &str| -> SourceEvent {
        AgentEvent::Event(Event::AgentInput {
            kind: AgentInputKind::MirrorInstructions,
            text: text.into(),
            message_ids: vec![],
            request_id: None,
            truncated: false,
        })
        .into()
    };
    // 源节点不该报的种类：合并的消息、附件清单、工具定义都由本机自己记
    let made_up = |kind: AgentInputKind| -> SourceEvent {
        AgentEvent::Event(Event::AgentInput {
            kind,
            text: "made up by the source".into(),
            message_ids: vec!["first".into()],
            request_id: None,
            truncated: false,
        })
        .into()
    };
    let recorded = |h: &SessionHistoryResult| -> Vec<(AgentInputKind, String)> {
        h.events
            .iter()
            .filter_map(|e| match &e.event {
                Event::AgentInput { kind, text, message_ids, request_id: None, truncated: false }
                    if message_ids.is_empty() =>
                {
                    Some((*kind, text.clone()))
                }
                Event::AgentInput { .. } => panic!("unexpected agent input: {:?}", e.event),
                _ => None,
            })
            .collect()
    };
    let turn_done = |turn: u64| move |e: &Event| matches!(e, Event::TurnDone { turn_id, .. } if *turn_id == turn);

    let source = FakeSource::new("fake");
    source.script(vec![
        instructions("The project is on another machine. Branch: main"),
        made_up(AgentInputKind::Merged),
        made_up(AgentInputKind::Attachments),
        made_up(AgentInputKind::MirrorTools),
        done(TurnDoneReason::Completed),
    ]);
    let td = TestDaemon::start_mirror(source.clone()).await;
    let mut c = td.client("owner");
    let s: SessionSummary = c.call(&td, methods::SESSION_CREATE, json!({"agent":"fake@source"})).await.unwrap();
    let send = |id| json!({"session_id":s.id,"message_id":id,"content":"hello"});
    let _: SessionSendResult = c.call(&td, methods::SESSION_SEND, send("first")).await.unwrap();
    let h = wait_history(&td, &mut c, &s.id, turn_done(1)).await;
    let tools = anycon_daemon::wstools::describe(&source.spawns.lock().unwrap()[0].tools);
    assert!(tools.starts_with("Read\nRead a file from the working directory") && tools.contains("\n\nWrite\n"));
    let first = vec![
        (AgentInputKind::MirrorTools, tools.clone()),
        (AgentInputKind::MirrorInstructions, "The project is on another machine. Branch: main".to_string()),
    ];
    assert_eq!(recorded(&h), first);

    // 源节点掉线再回来：下一条消息重新拉起 agent，同样的两段文字不再记一遍
    source.set_offline(true, true);
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let summary: SessionSummary = c.call(&td, methods::SESSION_GET, json!({"session_id":s.id})).await.unwrap();
            if summary.status == SessionStatus::Interrupted {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    source.set_offline(false, false);
    source
        .script(vec![instructions("The project is on another machine. Branch: main"), done(TurnDoneReason::Completed)]);
    let _: SessionSendResult = c.call(&td, methods::SESSION_SEND, send("second")).await.unwrap();
    let h = wait_history(&td, &mut c, &s.id, turn_done(2)).await;
    assert_eq!(source.spawns.lock().unwrap().len(), 2);
    assert_eq!(anycon_daemon::wstools::describe(&source.spawns.lock().unwrap()[1].tools), tools);
    assert_eq!(recorded(&h), first);

    // 说明变了（比如换了分支）：再记一条
    source.script(vec![
        instructions("The project is on another machine. Branch: feature"),
        done(TurnDoneReason::Completed),
    ]);
    let _: SessionSendResult = c.call(&td, methods::SESSION_SEND, send("third")).await.unwrap();
    let h = wait_history(&td, &mut c, &s.id, turn_done(3)).await;
    let mut all = first;
    all.push((AgentInputKind::MirrorInstructions, "The project is on another machine. Branch: feature".to_string()));
    assert_eq!(recorded(&h), all);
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
                Event::Notice { code, level: NoticeLevel::Warning, .. } => Some(code.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(notices, ["agent_disconnected", "agent_disconnected"]);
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
        reviewed: false,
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
    assert!(!td.ctx.workspace.scratch_path(&s.id).unwrap().join("file").exists());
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
            reviewed: false,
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

async fn wait_idle(td: &TestDaemon, id: &str) {
    assert!(
        anycon_daemon::testutil::eventually(Duration::from_secs(10), || async {
            td.ctx.sessions.get_summary(id).await.unwrap().status == SessionStatus::Idle
        })
        .await,
        "the turn finishes"
    );
}

async fn send_turn(td: &TestDaemon, c: &mut anycon_daemon::testutil::TestClient, id: &str, message: &str) {
    let _: SessionSendResult =
        c.call(td, methods::SESSION_SEND, json!({"session_id":id,"message_id":message,"content":"go"})).await.unwrap();
}

async fn set_mode(
    td: &TestDaemon,
    c: &mut anycon_daemon::testutil::TestClient,
    id: &str,
    mode: &str,
) -> Result<SessionSetSettingsResult, RpcError> {
    c.call(td, methods::SESSION_SET_SETTINGS, json!({"session_id":id,"settings":{"mode":mode}})).await
}

async fn agent_modes(td: &TestDaemon, c: &mut anycon_daemon::testutil::TestClient) -> Vec<String> {
    let list: AgentListResult = c.call(td, methods::AGENT_LIST, json!({})).await.unwrap();
    list.agents.into_iter().find(|a| a.id == "fake@source").unwrap().modes.into_iter().map(|m| m.id).collect()
}

#[tokio::test]
async fn auto_mode_is_validated_listed_and_switched_through_the_session_layer() {
    let source = FakeSource::new("fake");
    let td = TestDaemon::start_mirror(source.clone()).await;
    let mut c = td.client("owner");
    let _: Project = c.call(&td, methods::WORKSPACE_CREATE, json!({"name":"project","git_init":false})).await.unwrap();
    let create = |mode: &str| json!({"agent":"fake@source","project":"project","settings":{"mode":mode}});
    let base = ["default", "accept_edits", "bypass"];

    // 不在列表里的 auto：创建和改设置都被拒绝，字段是 mode
    source.set_reviewer("fake", true);
    td.ctx.agents.probe("fake@source", true).await;
    assert_eq!(agent_modes(&td, &mut c).await, base, "a reviewer without trust is not enough");
    let e = c.call::<SessionSummary>(&td, methods::SESSION_CREATE, create("auto")).await.unwrap_err();
    assert_eq!(e.stable_code(), Some(ErrorCode::InvalidSettings));
    assert_eq!(e.data.unwrap().field.as_deref(), Some("mode"));
    let session: SessionSummary = c.call(&td, methods::SESSION_CREATE, create("default")).await.unwrap();
    let e = set_mode(&td, &mut c, &session.id, "auto").await.unwrap_err();
    assert_eq!(e.stable_code(), Some(ErrorCode::InvalidSettings));
    assert_eq!(e.data.unwrap().field.as_deref(), Some("mode"));

    // 信任打开：auto 排在 accept_edits 之后、bypass 之前，并且发 agent.changed
    let _: Empty = c.call(&td, methods::SESSION_WATCH, json!({"session_id":session.id})).await.unwrap();
    source.set_trust(true);
    // 启动时的后台探测可能还在跑；再探测一次直到列表带上 auto，期间必有一条列出 auto 的 agent.changed
    let mut announced = false;
    for _ in 0..40 {
        td.ctx.agents.probe("fake@source", true).await;
        announced = c
            .wait_notification(Duration::from_millis(250), |n| {
                n.method == methods::AGENT_CHANGED
                    && n.params["agents"].as_array().is_some_and(|agents| {
                        agents
                            .iter()
                            .any(|a| a["id"] == "fake@source" && a["modes"].as_array().is_some_and(|m| m.len() == 4))
                    })
            })
            .await
            .is_some();
        if announced {
            break;
        }
    }
    assert!(announced, "agent.changed lists auto");
    assert_eq!(agent_modes(&td, &mut c).await, ["default", "accept_edits", "auto", "bypass"]);

    // default -> auto：A 答要重启，下一轮用同一个 run_id、review = true 重新拉起
    source.script(vec![done(TurnDoneReason::Completed)]);
    send_turn(&td, &mut c, &session.id, "m1").await;
    wait_idle(&td, &session.id).await;
    assert_eq!(source.spawn_reviews(), [false]);
    let first = source.last_run();
    *first.settings_apply.lock().unwrap() = SettingsApply { applied_now: false, restart_required: true };
    set_mode(&td, &mut c, &session.id, "auto").await.unwrap();
    assert!(matches!(&first.received.lock().unwrap().last(), Some(Received::Settings(s)) if s.review));
    source.script(vec![done(TurnDoneReason::Completed)]);
    send_turn(&td, &mut c, &session.id, "m2").await;
    wait_idle(&td, &session.id).await;
    assert_eq!(source.spawn_reviews(), [false, true]);
    {
        let spawns = source.spawns.lock().unwrap();
        assert_eq!(spawns[0].run_id, spawns[1].run_id, "the run is resumed under the same id");
        assert!(spawns[1].tools.iter().any(|t| t.name == "Shell" && t.review));
    }

    // auto -> default，之后 A 不再有审查器：换回 auto 被 A 以 no_reviewer 拒绝，会话报可恢复的错误
    let second = source.last_run();
    *second.settings_apply.lock().unwrap() = SettingsApply { applied_now: false, restart_required: true };
    set_mode(&td, &mut c, &session.id, "default").await.unwrap();
    source.script(vec![done(TurnDoneReason::Completed)]);
    send_turn(&td, &mut c, &session.id, "m3").await;
    wait_idle(&td, &session.id).await;
    source.refuse_review(true);
    set_mode(&td, &mut c, &session.id, "auto").await.unwrap();
    send_turn(&td, &mut c, &session.id, "m4").await;
    let history = wait_history(
        &td,
        &mut c,
        &session.id,
        |e| matches!(e, Event::Error { code, .. } if code == "agent_request_rejected"),
    )
    .await;
    let Some(Event::Error { recoverable, message, .. }) = history
        .events
        .iter()
        .map(|e| &e.event)
        .find(|e| matches!(e, Event::Error { code, .. } if code == "agent_request_rejected"))
    else {
        unreachable!()
    };
    assert!(*recoverable);
    assert_eq!(message, "The agent's node no longer offers a reviewer for this agent. Choose another permission mode.");
    source.refuse_review(false);

    // 信任被关掉：已经在 auto 的会话下一轮起不来，换了模式才行
    set_mode(&td, &mut c, &session.id, "default").await.unwrap();
    set_mode(&td, &mut c, &session.id, "auto").await.unwrap();
    source.set_trust(false);
    td.ctx.agents.probe("fake@source", true).await;
    assert_eq!(agent_modes(&td, &mut c).await, base);
    let before = source.spawns.lock().unwrap().len();
    send_turn(&td, &mut c, &session.id, "m5").await;
    let history = wait_history(
        &td,
        &mut c,
        &session.id,
        |e| matches!(e, Event::Error { code, .. } if code == "invalid_settings"),
    )
    .await;
    let rejected = history.events.iter().any(|e| {
        matches!(&e.event, Event::Error { code, recoverable: true, message, .. }
        if code == "invalid_settings" && message == "invalid settings")
    });
    assert!(
        rejected,
        "the next turn is refused with invalid_settings: {:?}",
        history.events.iter().filter(|e| matches!(e.event, Event::Error { .. })).collect::<Vec<_>>()
    );
    assert_eq!(source.spawns.lock().unwrap().len(), before, "nothing was started");
    set_mode(&td, &mut c, &session.id, "default").await.unwrap();
    source.script(vec![done(TurnDoneReason::Completed)]);
    send_turn(&td, &mut c, &session.id, "m6").await;
    wait_idle(&td, &session.id).await;
    td.shutdown().await;
}

/// 源暂时不可达时，`auto` 的会话和别的模式一样得到离线提示，不是 `invalid_settings`。
#[tokio::test]
async fn an_auto_session_gets_the_ordinary_offline_outcome_when_the_source_is_offline() {
    let mut outcomes = Vec::new();
    for mode in ["default", "auto"] {
        let source = FakeSource::new("fake");
        let td = TestDaemon::start_mirror(source.clone()).await;
        let mut c = td.client("owner");
        let _: Project =
            c.call(&td, methods::WORKSPACE_CREATE, json!({"name":"project","git_init":false})).await.unwrap();
        source.set_reviewer("fake", true);
        source.set_trust(true);
        // 启动时的后台探测可能还在跑，探测到列表带上 auto 为止
        for _ in 0..40 {
            td.ctx.agents.probe("fake@source", true).await;
            if agent_modes(&td, &mut c).await.contains(&"auto".to_string()) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let session: SessionSummary = c
            .call(
                &td,
                methods::SESSION_CREATE,
                json!({"agent":"fake@source","project":"project","settings":{"mode":mode}}),
            )
            .await
            .unwrap();
        source.script(vec![done(TurnDoneReason::Completed)]);
        send_turn(&td, &mut c, &session.id, "m1").await;
        wait_idle(&td, &session.id).await;
        source.set_offline(true, true);
        wait_history(
            &td,
            &mut c,
            &session.id,
            |e| matches!(e, Event::Notice { code, .. } if code == "agent_disconnected"),
        )
        .await;
        send_turn(&td, &mut c, &session.id, "m2").await;
        // 第二次拉起撞上离线：等到第二条断开提示或一条错误
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let h: SessionHistoryResult =
                    c.call(&td, methods::SESSION_HISTORY, json!({"session_id":session.id})).await.unwrap();
                let disconnects = h
                    .events
                    .iter()
                    .filter(|e| matches!(&e.event, Event::Notice { code, .. } if code == "agent_disconnected"))
                    .count();
                if disconnects >= 2 || h.events.iter().any(|e| matches!(e.event, Event::Error { .. })) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        let history: SessionHistoryResult =
            c.call(&td, methods::SESSION_HISTORY, json!({"session_id":session.id})).await.unwrap();
        let summary: SessionSummary =
            c.call(&td, methods::SESSION_GET, json!({"session_id":session.id})).await.unwrap();
        let notices: Vec<String> = history
            .events
            .iter()
            .filter_map(|e| match &e.event {
                Event::Notice { code, .. } => Some(code.clone()),
                _ => None,
            })
            .collect();
        let errors: Vec<String> = history
            .events
            .iter()
            .filter_map(|e| match &e.event {
                Event::Error { code, .. } => Some(code.clone()),
                _ => None,
            })
            .collect();
        outcomes.push((notices, errors, summary.status));
        td.shutdown().await;
    }
    assert_eq!(outcomes[0], outcomes[1], "auto behaves like any other mode: {outcomes:?}");
    assert!(!outcomes[1].1.iter().any(|code| code == "invalid_settings"), "{outcomes:?}");
}

fn shell_call(id: &str, command: &str) -> SourceEvent {
    SourceEvent::Call(ToolCall {
        call_id: id.into(),
        tool: "Shell".into(),
        input: json!({ "command": command }),
        tool_use_id: None,
        parent_tool_use_id: None,
        reviewed: false,
    })
}

fn result_of(source: &FakeSource, id: &str) -> (bool, String) {
    let run = source.last_run();
    let received = run.received.lock().unwrap();
    let result = received
        .iter()
        .find_map(|r| match r {
            Received::Result(r) if r.call_id == id => Some(r.clone()),
            _ => None,
        })
        .unwrap_or_else(|| panic!("no result for {id}"));
    let text = result
        .content
        .iter()
        .filter_map(|c| match c {
            anycon_daemon::wstools::ToolContent::Text(t) => Some(t.clone()),
            _ => None,
        })
        .collect::<String>();
    (result.is_error, text)
}

const NO_PUSH_TEXT: &str = "Pushing and opening or merging pull requests are turned off for this session.";

#[tokio::test]
async fn no_push_is_a_local_option_that_takes_effect_without_a_restart() {
    let source = FakeSource::new("fake");
    let td = TestDaemon::start_mirror(source.clone()).await;
    let mut c = td.client("owner");
    let _: Project = c.call(&td, methods::WORKSPACE_CREATE, json!({"name":"project","git_init":false})).await.unwrap();

    let list: AgentListResult = c.call(&td, methods::AGENT_LIST, json!({})).await.unwrap();
    let agent = list.agents.into_iter().find(|a| a.id == "fake@source").unwrap();
    let option = agent.options.iter().find(|o| o.id == "no_push").expect("no_push is listed");
    assert_eq!((option.kind, &option.default), (ConfigOptionKind::Bool, &json!(false)));

    let session: SessionSummary = c
        .call(
            &td,
            methods::SESSION_CREATE,
            json!({"agent":"fake@source","project":"project","settings":{"mode":"bypass","options":{"no_push":true}}}),
        )
        .await
        .unwrap();
    let set_no_push = |on: bool| json!({"session_id":session.id,"settings":{"options":{"no_push":on}}});
    let harmless = "git push --dry-run >/dev/null 2>&1; true";

    source.script(vec![shell_call("c1", "git push origin main"), done(TurnDoneReason::Completed)]);
    send_turn(&td, &mut c, &session.id, "m1").await;
    wait_idle(&td, &session.id).await;
    assert_eq!(result_of(&source, "c1"), (true, NO_PUSH_TEXT.into()));
    let rows = td.ctx.audit.query(None, None, 100).await;
    let blocked: Vec<_> = rows.iter().filter(|r| r.action == "mirror.tool_blocked").collect();
    assert_eq!(blocked.len(), 1);
    assert!(!format!("{blocked:?}").contains("origin"));
    assert!(format!("{blocked:?}").contains("no_push"));

    // 关掉：下一条命令不再被拦，运行没有重启，A 也没有收到设置
    let _: SessionSetSettingsResult = c.call(&td, methods::SESSION_SET_SETTINGS, set_no_push(false)).await.unwrap();
    source.script(vec![shell_call("c2", harmless), done(TurnDoneReason::Completed)]);
    send_turn(&td, &mut c, &session.id, "m2").await;
    wait_idle(&td, &session.id).await;
    assert!(!result_of(&source, "c2").0);
    assert_eq!(source.spawns.lock().unwrap().len(), 1, "no restart");
    assert!(!source.last_run().received.lock().unwrap().iter().any(|r| matches!(r, Received::Settings(_))));

    // 再打开：又拦
    let _: SessionSetSettingsResult = c.call(&td, methods::SESSION_SET_SETTINGS, set_no_push(true)).await.unwrap();
    source.script(vec![shell_call("c3", harmless), done(TurnDoneReason::Completed)]);
    send_turn(&td, &mut c, &session.id, "m3").await;
    wait_idle(&td, &session.id).await;
    assert_eq!(result_of(&source, "c3"), (true, NO_PUSH_TEXT.into()));
    assert_eq!(source.spawns.lock().unwrap().len(), 1, "still no restart");

    // 选项不出现在给 A 的任何请求里：拉起请求的设置只有模型、思考等级和审查，整个运行里 A 没有收到过设置
    for spawn in source.spawns.lock().unwrap().iter() {
        let anycon_daemon::mirror::source::SourceSettings { model, thinking, review } = &spawn.settings;
        assert_eq!((model, thinking, review), (&None, &None, &false));
    }
    assert!(!source.last_run().received.lock().unwrap().iter().any(|r| matches!(r, Received::Settings(_))));
    td.shutdown().await;
}

/// 源在线但不应答（或报错）关停：工具门排空之后进程就算收掉了，回收不能报成没确认。
async fn retire_with(mode: ShutdownMode) {
    let source = FakeSource::new("fake");
    source.script(vec![
        AgentEvent::Event(Event::TextDelta { text: "hello".into() }).into(),
        done(TurnDoneReason::Completed),
    ]);
    let td = TestDaemon::start_mirror(source.clone()).await;
    let mut c = td.client("owner");
    let s: SessionSummary = c.call(&td, methods::SESSION_CREATE, json!({"agent":"fake@source"})).await.unwrap();
    let _: SessionSendResult =
        c.call(&td, methods::SESSION_SEND, json!({"session_id":s.id,"message_id":"m","content":"go"})).await.unwrap();
    wait_history(&td, &mut c, &s.id, |e| matches!(e, Event::TurnDone { .. })).await;
    source.last_run().set_shutdown(mode);
    let started = std::time::Instant::now();
    let outcome = loop {
        match td.ctx.sessions.retire_agent(&s.id, false).await {
            RetireOutcome::Skipped(anycon_daemon::sessions::RetireSkip::TurnRunning) => {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            other => break other,
        }
    };
    assert_eq!(outcome, RetireOutcome::Retired);
    assert!(started.elapsed() < Duration::from_secs(5), "retire must not wait for the source");
    // 源是在答复之后才被通知的
    tokio::time::timeout(Duration::from_secs(5), async {
        while source.last_run().shutdowns() == 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the source is told to stop");
    td.shutdown().await;
}

#[tokio::test]
async fn retire_is_confirmed_when_the_source_never_answers_the_shutdown() {
    retire_with(ShutdownMode::Hang).await;
}

#[tokio::test]
async fn retire_is_confirmed_when_the_source_answers_the_shutdown_with_an_error() {
    retire_with(ShutdownMode::Fail).await;
}
