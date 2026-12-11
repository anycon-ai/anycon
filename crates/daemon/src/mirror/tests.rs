//! 句柄与进程内源的契约测试，覆盖控制响应、工具收尾和会话边界。

use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use anycon_agent_api::*;
use anycon_protocol::{
    AgentIssue, AgentStatus, Choice, Event, ModelInfo, PermissionKind, SessionSettings, ThinkingOptions, TurnDoneReason,
};
use serde_json::json;
use tokio::time::timeout;

use super::{
    fake::{done, turn_done, FakeSource, Received},
    source::*,
    *,
};

const WAIT: Duration = Duration::from_secs(10);

#[derive(Default)]
struct Records(Mutex<Vec<(String, AuditRecord)>>);
#[async_trait::async_trait]
impl MirrorAudit for Records {
    async fn record_tool(&self, sid: &str, audit: AuditRecord) {
        self.0.lock().unwrap().push((sid.into(), audit));
    }
}

struct Fixture {
    dir: tempfile::TempDir,
    source: Arc<FakeSource>,
    adapter: MirrorAdapter,
    records: Arc<Records>,
}

impl Fixture {
    fn new() -> Self {
        let source = FakeSource::new("agent");
        let records = Arc::new(Records::default());
        let adapter = MirrorAdapter::new(
            "node",
            &format!("\u{1b}\u{202e}{}", "源".repeat(70)),
            "agent",
            "Agent",
            source.clone(),
            records.clone(),
            1234,
        )
        .unwrap();
        Self { dir: tempfile::tempdir().unwrap(), source, adapter, records }
    }
    fn probe_ctx(&self) -> ProbeContext {
        ProbeContext {
            env: Arc::new(std::env::vars().collect()),
            config: Default::default(),
            deadline: WAIT,
            cheap: false,
            previous: None,
            scratch_dir: self.dir.path().to_owned(),
        }
    }
    async fn req(&self) -> SpawnRequest {
        let ctx = self.probe_ctx();
        let info = self.adapter.probe(&ctx).await;
        SpawnRequest {
            workspace: None,
            session_id: "session".into(),
            cwd: self.dir.path().to_owned(),
            settings: Default::default(),
            env: ctx.env,
            config: ctx.config,
            resume: None,
            fork_from: None,
            agent_info: Arc::new(info),
        }
    }
    async fn spawn(&self) -> Box<dyn AgentHandle> {
        let mut h = self.adapter.spawn(self.req().await).await.unwrap();
        assert!(
            matches!(next(&mut h).await, AgentEvent::Started { resume } if Some(&resume) == h.resume_handle().as_ref())
        );
        assert!(!h.is_busy() && h.pid().is_none());
        h
    }
}

fn input() -> UserInput {
    UserInput {
        message_id: "m".into(),
        content: "message".into(),
        attachments: vec![],
        attachment_paths: vec![],
        interject: false,
    }
}
fn write(id: &str) -> ToolCall {
    ToolCall {
        call_id: id.into(),
        tool: "Write".into(),
        input: json!({"file_path":"private-path","content":"private-content"}),
        tool_use_id: None,
        parent_tool_use_id: None,
    }
}
fn text(s: &str) -> AgentEvent {
    AgentEvent::Event(Event::TextDelta { text: s.into() })
}
fn decision(id: &str) -> PermissionDecision {
    PermissionDecision {
        by_device: Some("device".into()),
        option_id: Some(id.into()),
        message: Some("private-reason".into()),
        ..Default::default()
    }
}
async fn next(h: &mut Box<dyn AgentHandle>) -> AgentEvent {
    timeout(WAIT, h.events().recv()).await.unwrap().unwrap()
}

#[tokio::test]
async fn interleaved_events_approval_and_denial_reach_their_destinations_in_order() {
    for allow in [true, false] {
        let f = Fixture::new();
        f.source.script(vec![
            text("before").into(),
            SourceEvent::Call(write("w")),
            text("after").into(),
            done(TurnDoneReason::Completed),
        ]);
        let mut h = f.spawn().await;
        h.send(input()).await.unwrap();
        assert!(h.is_busy());
        assert_eq!(next(&mut h).await, text("before"));
        assert!(matches!(next(&mut h).await, AgentEvent::Event(Event::ToolCall { .. })));
        let AgentEvent::Permission(p) = next(&mut h).await else { panic!() };
        assert!(!f.dir.path().join("private-path").exists());
        h.respond_permission(&p.request_id, decision(if allow { "allow" } else { "deny" })).await.unwrap();
        assert!(
            matches!(next(&mut h).await, AgentEvent::Event(Event::ToolResult { is_error,.. }) if is_error != allow)
        );
        if allow {
            assert!(matches!(next(&mut h).await, AgentEvent::Event(Event::FileChanged { .. })));
            assert_eq!(std::fs::read_to_string(f.dir.path().join("private-path")).unwrap(), "private-content");
        } else {
            assert!(!f.dir.path().join("private-path").exists());
        }
        assert_eq!(next(&mut h).await, text("after"));
        assert!(matches!(
            next(&mut h).await,
            AgentEvent::Event(Event::TurnDone { reason: TurnDoneReason::Completed, .. })
        ));
        assert!(!h.is_busy());
        let run = f.source.last_run();
        let log = run.received.lock().unwrap();
        assert!(
            matches!(&log[..], [Received::Send(id, msg, UserTurnId { sequence: 1, .. }), Received::Result(r)] if id == "m" && msg == "message"
            && r.is_error != allow && (allow || matches!(&r.content[..], [crate::wstools::ToolContent::Text(t)] if t.contains("private-reason"))))
        );
        let records = f.records.0.lock().unwrap();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].0, "session");
        assert_eq!(records[0].1.tool, "Write");
        assert_eq!(records[0].1.action, if allow { "mirror.tool" } else { "mirror.tool_denied" });
        assert!(!format!("{records:?}").contains("private-"));
    }
}

#[tokio::test]
async fn source_questions_and_model_settings_are_forwarded() {
    let f = Fixture::new();
    let mut h = f.spawn().await;
    let q = PendingPermission {
        request_id: "question".into(),
        kind: PermissionKind::Question,
        title: "private-question".into(),
        detail: Default::default(),
        options: vec![],
        expires_in: None,
    };
    f.source.script(vec![AgentEvent::Permission(q.clone()).into(), done(TurnDoneReason::Completed)]);
    h.send(input()).await.unwrap();
    assert_eq!(next(&mut h).await, AgentEvent::Permission(q));
    h.respond_permission("question", decision("answer")).await.unwrap();
    assert!(matches!(next(&mut h).await, AgentEvent::Event(Event::TurnDone { .. })));
    let mut settings = SessionSettings { mode: Some("accept_edits".into()), ..Default::default() };
    assert_eq!(h.set_settings(&settings).await.unwrap(), SettingsApply { applied_now: true, restart_required: false });
    f.source.script(vec![SourceEvent::Call(write("w")), done(TurnDoneReason::Completed)]);
    h.send(input()).await.unwrap();
    assert!(matches!(next(&mut h).await, AgentEvent::Event(Event::ToolCall { .. })));
    assert!(matches!(next(&mut h).await, AgentEvent::Event(Event::ToolResult { is_error: false, .. })));
    assert!(matches!(next(&mut h).await, AgentEvent::Event(Event::FileChanged { .. })));
    assert!(matches!(next(&mut h).await, AgentEvent::Event(Event::TurnDone { .. })));
    let run = f.source.last_run();
    let restart = SettingsApply { applied_now: false, restart_required: true };
    *run.settings_apply.lock().unwrap() = restart;
    settings.model = Some("m2".into());
    settings.thinking = Some("high".into());
    assert_eq!(h.set_settings(&settings).await.unwrap(), restart);
    assert!(matches!(&run.received.lock().unwrap()[..],
        [Received::Send(..), Received::Respond(id,answer), Received::Send(..), Received::Result(_), Received::Settings(s)]
        if id == "question" && answer == &decision("answer") && s == &SourceSettings::from(&settings)));
    h.shutdown().await.unwrap();
    assert!(matches!(next(&mut h).await, AgentEvent::Exited { error: None, .. }));
    assert!(h.events().recv().await.is_none());
}

#[tokio::test]
async fn cancel_withdraws_requests_and_run_can_be_reused() {
    let f = Fixture::new();
    let mut h = f.spawn().await;
    f.source.script(vec![SourceEvent::Call(write("w"))]);
    h.send(input()).await.unwrap();
    next(&mut h).await;
    let AgentEvent::Permission(p) = next(&mut h).await else { panic!() };
    h.cancel().await.unwrap();
    assert_eq!(next(&mut h).await, AgentEvent::PermissionWithdrawn { request_id: p.request_id.clone() });
    h.respond_permission(&p.request_id, decision("allow")).await.unwrap();
    assert!(matches!(next(&mut h).await, AgentEvent::Event(Event::ToolResult { is_error: true, .. })));
    assert!(matches!(next(&mut h).await, AgentEvent::Event(Event::TurnDone { reason: TurnDoneReason::Cancelled, .. })));
    h.cancel().await.unwrap();
    assert!(matches!(&f.source.last_run().received.lock().unwrap()[..],
        [Received::Send(..), Received::Cancel(TurnId::User(UserTurnId { sequence: 1, .. })), Received::Result(r)] if r.is_error));
    assert!(!f.dir.path().join("private-path").exists());
    f.source.script(vec![text("next").into(), done(TurnDoneReason::Completed)]);
    h.send(input()).await.unwrap();
    assert_eq!(next(&mut h).await, text("next"));
    assert!(matches!(next(&mut h).await, AgentEvent::Event(Event::TurnDone { .. })));
}

#[tokio::test]
async fn idle_calls_error_and_interjection_cannot_start_a_turn() {
    let f = Fixture::new();
    let mut h = f.spawn().await;
    assert!(matches!(h.send(UserInput { interject: true, ..input() }).await, Err(AdapterError::Unsupported(_))));
    let run = f.source.last_run();
    run.push(SourceEvent::Call(write("outside-turn")));
    timeout(WAIT, async {
        while run.received.lock().unwrap().is_empty() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert!(
        matches!(&run.received.lock().unwrap()[..], [Received::Result(r)] if r.call_id == "outside-turn" && r.is_error)
    );
    assert!(!f.dir.path().join("private-path").exists());
}

#[tokio::test]
async fn starting_a_turn_with_saturated_output_does_not_admit_queued_idle_calls() {
    let f = Fixture::new();
    let mut h = f.spawn().await;
    let run = f.source.last_run();
    for _ in 0..400 {
        run.push(text("idle").into());
    }
    run.push(SourceEvent::Call(write("idle-call")));
    f.source.script(vec![SourceEvent::Call(write("active-call")), done(TurnDoneReason::Completed)]);
    timeout(WAIT, h.send(input())).await.expect("send does not wait for the session event reader").unwrap();

    for _ in 0..400 {
        assert_eq!(next(&mut h).await, text("idle"));
    }
    assert!(matches!(next(&mut h).await, AgentEvent::Event(Event::ToolCall { .. })));
    let AgentEvent::Permission(request) = next(&mut h).await else { panic!("active call must ask for approval") };
    assert!(run
        .received
        .lock()
        .unwrap()
        .iter()
        .any(|r| matches!(r, Received::Result(r) if r.call_id == "idle-call" && r.is_error)));
    h.respond_permission(&request.request_id, decision("allow")).await.unwrap();
    assert!(matches!(next(&mut h).await, AgentEvent::Event(Event::ToolResult { is_error: false, .. })));
    assert!(matches!(next(&mut h).await, AgentEvent::Event(Event::FileChanged { .. })));
    assert!(matches!(next(&mut h).await, AgentEvent::Event(Event::TurnDone { .. })));
    assert!(run
        .received
        .lock()
        .unwrap()
        .iter()
        .any(|r| matches!(r, Received::Result(r) if r.call_id == "active-call" && !r.is_error)));
}

#[tokio::test]
async fn disconnect_and_offline_rpc_end_the_stream_and_resume_the_original_run() {
    for close in [true, false] {
        let f = Fixture::new();
        let mut h = f.spawn().await;
        let resume = h.resume_handle().unwrap();
        assert!(uuid::Uuid::parse_str(&resume.agent_session_id).is_ok());
        assert!(resume.launch_args.is_null());
        h.send(input()).await.unwrap();
        f.source.set_offline(true, close);
        if !close {
            assert!(h.cancel().await.is_err());
        }
        assert!(matches!(next(&mut h).await, AgentEvent::Disconnected { reason: DisconnectReason::Offline, .. }));
        assert!(h.events().recv().await.is_none());
        assert!(!h.is_busy());
        f.source.set_offline(false, false);
        let mut req = f.req().await;
        req.resume = Some(resume.clone());
        let mut resumed = f.adapter.spawn(req).await.unwrap();
        assert_eq!(next(&mut resumed).await, AgentEvent::Started { resume: resume.clone() });
        let calls = f.source.spawns.lock().unwrap();
        assert_eq!(calls.len(), 2);
        assert!(calls.iter().all(|c| c.run_id == resume.agent_session_id));
    }
}

#[tokio::test]
async fn saturated_channels_drain_before_turn_done_and_cancel_returns_without_a_reader() {
    for cancel in [false, true] {
        let f = Fixture::new();
        let mut h = f.spawn().await;
        h.send(input()).await.unwrap();
        let run = f.source.last_run();
        for i in 0..100 {
            run.push(SourceEvent::Call(write(&i.to_string())));
        }
        let mut permissions = 0;
        let mut calls = 0;
        while permissions < 100 {
            match next(&mut h).await {
                AgentEvent::Permission(_) => permissions += 1,
                AgentEvent::Event(Event::ToolCall { .. }) => calls += 1,
                _ => panic!(),
            }
        }
        assert_eq!(calls, 100);
        // 每个待批调用都要撤回、发事件、回结果；两个容量 64 的通道都会遇到背压。
        if cancel {
            timeout(WAIT, h.cancel()).await.unwrap().unwrap();
        } else {
            run.push(turn_done(TurnId::User(run.last_user_turn()), TurnDoneReason::Completed));
        }
        let mut withdrawn = 0;
        let mut results = 0;
        loop {
            match next(&mut h).await {
                AgentEvent::Event(Event::TurnDone { .. }) => break,
                AgentEvent::PermissionWithdrawn { .. } => withdrawn += 1,
                AgentEvent::Event(Event::ToolResult { is_error: true, .. }) => results += 1,
                _ => panic!(),
            }
        }
        assert_eq!((withdrawn, results), (100, 100));
        assert_eq!(run.received.lock().unwrap().iter().filter(|r| matches!(r, Received::Result(_))).count(), 100);
        assert!(!f.dir.path().join("private-path").exists());
    }
}

#[tokio::test]
async fn spawn_collects_fresh_bounded_context_and_rejects_invalid_modes_and_forks() {
    let f = Fixture::new();
    let os = tokio::task::spawn_blocking(crate::node_os::get_or_probe).await.unwrap();
    let os_line = format!("OS: {}", crate::node_os::display(os));
    let root = crate::sys::canonicalize(f.dir.path()).unwrap();
    std::fs::write(root.join("CLAUDE.md"), "界".repeat(20000)).unwrap();
    std::fs::write(root.join("AGENTS.md"), "instructions").unwrap();
    let mut req = f.req().await;
    req.settings.system_prompt_append = Some("system".into());
    req.settings.mode = Some("unknown".into());
    assert!(f.adapter.validate_settings(&req.agent_info, &req.settings).is_err());
    assert!(matches!(f.adapter.spawn(req.clone()).await, Err(AdapterError::InvalidSettings { .. })));
    req.settings.mode = None;
    req.fork_from = Some(ResumeHandle { agent_session_id: "other".into(), launch_args: json!(null) });
    assert!(matches!(f.adapter.spawn(req.clone()).await, Err(AdapterError::Unsupported(_))));
    req.fork_from = None;
    let _h = f.adapter.spawn(req.clone()).await.unwrap();
    {
        let spawns = f.source.spawns.lock().unwrap();
        let s = spawns.last().unwrap();
        assert_eq!(s.agent, "agent");
        let claude = s.context.claude_md.as_ref().unwrap();
        assert!(claude.starts_with("界界") && claude.ends_with("[truncated]") && claude.len() <= 32768);
        assert_eq!(s.context.agents_md.as_deref(), Some("instructions"));
        assert_eq!(s.context.system_prompt_append.as_deref(), Some("system"));
        assert!(s.context.environment.contains(root.to_str().unwrap()));
        assert!(s.context.environment.lines().any(|line| line == os_line));
        assert!(s.tools.iter().any(|t| t.name == "Write" && !t.read_only));
    }
    #[cfg(unix)]
    {
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("secret"), "private").unwrap();
        std::fs::remove_file(root.join("AGENTS.md")).unwrap();
        std::os::unix::fs::symlink(outside.path().join("secret"), root.join("AGENTS.md")).unwrap();
        let _h = f.adapter.spawn(req).await.unwrap();
        assert!(f.source.spawns.lock().unwrap().last().unwrap().context.agents_md.is_none());
    }
}

#[tokio::test]
async fn probe_reports_availability_models_and_local_capabilities() {
    let f = Fixture::new();
    let model = ModelInfo {
        id: "m".into(),
        label: "Model".into(),
        description: None,
        default: true,
        tags: vec![],
        thinking: Some(ThinkingOptions {
            options: vec![Choice { id: "high".into(), label: "High".into(), description: None }],
            default: Some("high".into()),
        }),
    };
    f.source.agents.lock().unwrap()[0].models.push(model.clone());
    let ctx = f.probe_ctx();
    let info = f.adapter.probe(&ctx).await;
    assert_eq!(info.id, "agent@node");
    assert_eq!(info.label, format!("Agent · {}", "源".repeat(64)));
    assert_eq!(info.host, Some(anycon_protocol::AgentHost { node_id: "node".into(), name: "源".repeat(64) }));
    assert!(!info.capabilities.mirrorable);
    assert_eq!(info.status, AgentStatus::Ready);
    assert_eq!(info.models, [model]);
    assert_eq!(info.modes, crate::wstools::policy::modes());
    let c = info.capabilities;
    assert!(c.resume && c.interrupt && c.system_prompt && c.attachments.is_empty());
    assert!(!c.interject && !c.oneshot && !c.fork && !c.rewind && !c.import && info.options.is_empty());
    let issue = AgentIssue { code: "login_required".into(), message: "Login required".into(), hint: None };
    {
        let mut agents = f.source.agents.lock().unwrap();
        agents[0].status = AgentStatus::NotAuthenticated;
        agents[0].issue = Some(issue.clone());
    }
    let info = f.adapter.probe(&ctx).await;
    assert_eq!((info.status, info.issue), (AgentStatus::NotAuthenticated, Some(issue)));
    f.source.set_offline(true, true);
    let info = f.adapter.probe(&ctx).await;
    assert_eq!(info.status, AgentStatus::Error);
    assert_eq!(info.issue.unwrap().code, "host_offline");
}

#[tokio::test]
async fn session_grant_survives_handle_restart_and_shell_audit_contains_only_metadata() {
    let f = Fixture::new();
    let shell = || ToolCall { tool: "Shell".into(), input: json!({"command":"echo private-command"}), ..write("sh") };
    let mut h = f.spawn().await;
    let initial = h.resume_handle().unwrap();
    f.source.script(vec![SourceEvent::Call(shell()), done(TurnDoneReason::Completed)]);
    h.send(input()).await.unwrap();
    assert!(matches!(next(&mut h).await, AgentEvent::Event(Event::ToolCall { .. })));
    let AgentEvent::Permission(p) = next(&mut h).await else { panic!() };
    h.respond_permission(&p.request_id, decision("allow_session")).await.unwrap();
    assert!(matches!(next(&mut h).await, AgentEvent::Event(Event::ToolResult { is_error: false, .. })));
    assert!(matches!(next(&mut h).await, AgentEvent::Event(Event::TurnDone { .. })));
    h.shutdown().await.unwrap();
    let mut h = f.adapter.spawn(f.req().await).await.unwrap();
    assert_ne!(initial, h.resume_handle().unwrap());
    assert!(matches!(next(&mut h).await, AgentEvent::Started { .. }));
    f.source.script(vec![SourceEvent::Call(shell()), done(TurnDoneReason::Completed)]);
    h.send(input()).await.unwrap();
    assert!(matches!(next(&mut h).await, AgentEvent::Event(Event::ToolCall { .. })));
    assert!(matches!(next(&mut h).await, AgentEvent::Event(Event::ToolResult { is_error: false, .. })));
    assert!(matches!(next(&mut h).await, AgentEvent::Event(Event::TurnDone { .. })));
    let records = f.records.0.lock().unwrap();
    assert_eq!(records.len(), 2);
    for ((sid, record), by) in records.iter().zip([AllowedBy::User("device".into()), AllowedBy::SessionRule]) {
        assert_eq!(sid, "session");
        assert_eq!(
            record,
            &AuditRecord {
                action: "mirror.tool",
                tool: "Shell".into(),
                category: anycon_protocol::ToolCategory::Shell,
                denied_by: None,
                allowed_by: Some(by)
            }
        );
    }
}

#[tokio::test]
async fn source_withdrawal_is_forwarded_and_late_answer_is_harmless() {
    let f = Fixture::new();
    let mut h = f.spawn().await;
    h.send(input()).await.unwrap();
    let run = f.source.last_run();
    let p = PendingPermission {
        request_id: "ask".into(),
        kind: PermissionKind::Question,
        title: "question".into(),
        detail: Default::default(),
        options: vec![],
        expires_in: None,
    };
    run.push(AgentEvent::Permission(p.clone()).into());
    let withdrawn = AgentEvent::PermissionWithdrawn { request_id: "ask".into() };
    run.push(withdrawn.clone().into());
    assert_eq!(next(&mut h).await, AgentEvent::Permission(p));
    assert_eq!(next(&mut h).await, withdrawn);
    h.respond_permission("ask", decision("answer")).await.unwrap();
    run.push(turn_done(TurnId::User(run.last_user_turn()), TurnDoneReason::Completed));
    assert!(matches!(next(&mut h).await, AgentEvent::Event(Event::TurnDone { .. })));
    h.shutdown().await.unwrap();
    assert!(matches!(next(&mut h).await, AgentEvent::Exited { .. }));
    h.respond_permission("ask", decision("answer")).await.unwrap();
}

#[tokio::test]
async fn spontaneous_turn_does_not_consume_a_racing_opening_prompt() {
    let f = Fixture::new();
    let mut h = f.spawn().await;
    let run = f.source.last_run();
    run.push(SourceEvent::TurnStarted(1));
    h.send(input()).await.unwrap();
    assert_eq!(next(&mut h).await, AgentEvent::TurnStarted);
    assert_eq!(next(&mut h).await, AgentEvent::OpeningPromptRejected { message_id: "m".into() });
    assert!(run.received.lock().unwrap().is_empty());
    run.push(turn_done(TurnId::Source(2), TurnDoneReason::Completed));
    run.push(text("still running").into());
    assert_eq!(next(&mut h).await, text("still running"));
    assert!(h.is_busy());
    run.push(turn_done(TurnId::Source(1), TurnDoneReason::Completed));
    assert!(matches!(next(&mut h).await, AgentEvent::Event(Event::TurnDone { .. })));
    h.send(input()).await.unwrap();
    assert!(matches!(&run.received.lock().unwrap()[..],[Received::Send(id, ..)] if id == "m"));
}

#[tokio::test]
async fn late_completion_cannot_close_the_next_turn_and_cancel_can_be_retried() {
    let f = Fixture::new();
    let mut h = f.spawn().await;
    let run = f.source.last_run();
    run.delay_cancel.store(true, std::sync::atomic::Ordering::Relaxed);
    h.send(input()).await.unwrap();
    h.cancel().await.unwrap();
    h.cancel().await.unwrap();
    let first = TurnId::User(run.last_user_turn());
    assert!(
        matches!(&run.received.lock().unwrap()[..], [Received::Send(_, _, sent), Received::Cancel(a), Received::Cancel(b)]
        if first == TurnId::User(*sent) && a == &first && b == &first)
    );
    run.push(turn_done(TurnId::User(run.last_user_turn()), TurnDoneReason::Completed));
    assert!(matches!(next(&mut h).await, AgentEvent::Event(Event::TurnDone { turn_id: 1, .. })));
    run.push(turn_done(first, TurnDoneReason::Cancelled));
    h.send(input()).await.unwrap();
    run.push(turn_done(first, TurnDoneReason::Cancelled));
    run.push(text("second").into());
    assert_eq!(next(&mut h).await, text("second"));
    assert!(h.is_busy());
    run.push(turn_done(TurnId::User(run.last_user_turn()), TurnDoneReason::Completed));
    assert!(matches!(next(&mut h).await, AgentEvent::Event(Event::TurnDone { turn_id: 2, .. })));
}

#[tokio::test]
async fn idle_source_disconnect_is_a_single_resumable_terminal_event() {
    let f = Fixture::new();
    let mut h = f.spawn().await;
    f.source.set_offline(true, true);
    assert!(matches!(next(&mut h).await, AgentEvent::Disconnected { reason: DisconnectReason::Offline, .. }));
    assert_eq!(h.events().recv().await, None);
}

#[tokio::test]
async fn only_admitted_source_calls_can_stream_output_and_report_results() {
    use anycon_protocol::ToolCategory;
    let f = Fixture::new();
    let mut h = f.spawn().await;
    h.send(input()).await.unwrap();
    let run = f.source.last_run();
    let delta = |id: &str| AgentEvent::Event(Event::ToolOutputDelta { id: id.into(), text: "progress".into() });
    let result = |id: &str| {
        AgentEvent::Event(Event::ToolResult { id: id.into(), output: json!("out"), is_error: false, detail: None })
    };
    for category in [
        ToolCategory::FileRead,
        ToolCategory::FileEdit,
        ToolCategory::Search,
        ToolCategory::Shell,
        ToolCategory::Subagent,
    ] {
        let id = "tool";
        let call = AgentEvent::Event(Event::ToolCall {
            id: id.into(),
            name: "agent".into(),
            category,
            title: String::new(),
            input: json!({}),
            detail: None,
            parent_id: None,
        });
        for event in [call.clone(), delta(id), result(id), result(id)] {
            run.push(event.into());
        }
        if category == ToolCategory::Subagent {
            assert_eq!(next(&mut h).await, call);
            assert_eq!(next(&mut h).await, delta(id));
            assert_eq!(next(&mut h).await, result(id));
        }
    }
    run.push(AgentEvent::Event(Event::TitleChanged { title: "fake".into() }).into());
    run.push(text("end").into());
    assert_eq!(next(&mut h).await, text("end"));
}

#[test]
fn registration_rejects_invalid_node_ids_and_sanitizes_both_labels() {
    let f = Fixture::new();
    let make = |node: &str| {
        MirrorAdapter::new(
            node,
            "node",
            "agent",
            &format!("\u{202e}{}\n", "名".repeat(80)),
            f.source.clone(),
            f.records.clone(),
            1234,
        )
    };
    for invalid in ["", "bad/node", "bad\nnode", "节点", &"a".repeat(129)] {
        assert!(make(invalid).is_none());
    }
    let valid = make("US-East_1.test").unwrap();
    assert_eq!(valid.label(), format!("{} · node", "名".repeat(64)));
}

#[tokio::test]
async fn dropping_handle_kills_running_command_before_it_can_leave_a_second_marker() {
    let f = Fixture::new();
    let mut h = f.spawn().await;
    h.set_settings(&SessionSettings { mode: Some("bypass".into()), ..Default::default() }).await.unwrap();
    let command = if cfg!(windows) {
        "Set-Content started yes; while (!(Test-Path release)) { Start-Sleep -Milliseconds 20 }; Set-Content finished yes"
    } else {
        "echo yes > started; while [ ! -f release ]; do sleep 0.02; done; echo yes > finished"
    };
    f.source.script(vec![SourceEvent::Call(ToolCall {
        tool: "Shell".into(),
        input: json!({"command":command}),
        ..write("shell")
    })]);
    h.send(input()).await.unwrap();
    let run = f.source.last_run();
    timeout(WAIT, async {
        while !f.dir.path().join("started").exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    drop(h);
    timeout(WAIT, async {
        while !run.received.lock().unwrap().iter().any(|r| matches!(r, Received::Shutdown)) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    std::fs::write(f.dir.path().join("release"), "").unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!f.dir.path().join("finished").exists());
}

#[test]
fn session_rules_keep_the_most_recent_1024_sessions() {
    let adapter = Fixture::new().adapter;
    let first = adapter.session_rules("0");
    let second = adapter.session_rules("1");
    for id in 2..1024 {
        adapter.session_rules(&id.to_string());
    }
    assert!(Arc::ptr_eq(&first, &adapter.session_rules("0")));
    adapter.session_rules("1024");
    assert!(Arc::ptr_eq(&first, &adapter.session_rules("0")));
    assert!(!Arc::ptr_eq(&second, &adapter.session_rules("1")));
}

fn source_tool(id: &str) -> AgentEvent {
    AgentEvent::Event(Event::ToolCall {
        id: id.into(),
        name: "agent".into(),
        category: anycon_protocol::ToolCategory::Subagent,
        title: String::new(),
        input: json!({}),
        detail: None,
        parent_id: None,
    })
}

#[tokio::test]
async fn idle_tool_events_do_not_claim_ids() {
    let f = Fixture::new();
    let mut h = f.spawn().await;
    let run = f.source.last_run();
    run.push(source_tool("X").into());
    run.push(text("idle").into());
    assert_eq!(next(&mut h).await, text("idle"));
}

#[tokio::test]
async fn unsupported_permission_is_denied_and_does_not_suspend_the_turn() {
    use anycon_protocol::{PermissionOption, PermissionOptionKind};
    let f = Fixture::new();
    let mut h = f.spawn().await;
    let plan = PendingPermission {
        request_id: "plan".into(),
        kind: PermissionKind::Plan,
        title: String::new(),
        detail: Default::default(),
        options: vec![PermissionOption {
            id: "reject-plan".into(),
            label: "Reject".into(),
            kind: PermissionOptionKind::RejectOnce,
            needs_message: false,
        }],
        expires_in: None,
    };
    f.source.script(vec![AgentEvent::Permission(plan).into(), done(TurnDoneReason::Completed)]);
    h.send(input()).await.unwrap();
    assert!(matches!(next(&mut h).await, AgentEvent::Event(Event::TurnDone { .. })));
    assert!(
        matches!(&f.source.last_run().received.lock().unwrap()[..], [Received::Send(..), Received::Respond(id, answer)]
        if id == "plan" && answer.option_id.as_deref() == Some("reject-plan")
        && answer.message.as_deref().unwrap().contains("not supported"))
    );
}

#[tokio::test]
async fn question_limit_rejects_overflow_and_reuses_resolved_slots() {
    let f = Fixture::new();
    let mut h = f.spawn().await;
    h.send(input()).await.unwrap();
    let run = f.source.last_run();
    let question = |id: usize| {
        AgentEvent::Permission(PendingPermission {
            request_id: id.to_string(),
            kind: PermissionKind::Question,
            title: "question".into(),
            detail: Default::default(),
            options: vec![],
            expires_in: None,
        })
    };
    for id in 0..ids::LIMIT {
        run.push(question(id).into());
        assert_eq!(next(&mut h).await, question(id));
    }
    run.push(question(ids::LIMIT).into());
    run.push(text("after").into());
    assert_eq!(next(&mut h).await, text("after"));
    assert!(run.received.lock().unwrap().iter().any(|r| matches!(r, Received::Respond(id, decision)
        if id == &ids::LIMIT.to_string() && decision.option_id.is_none())));
    let withdrawn = AgentEvent::PermissionWithdrawn { request_id: "0".into() };
    run.push(withdrawn.clone().into());
    assert_eq!(next(&mut h).await, withdrawn);
    run.push(question(ids::LIMIT + 1).into());
    assert_eq!(next(&mut h).await, question(ids::LIMIT + 1));
}

#[tokio::test]
async fn source_cannot_open_a_tool_call_with_the_reserved_prefix() {
    let f = Fixture::new();
    let mut h = f.spawn().await;
    h.send(input()).await.unwrap();
    let run = f.source.last_run();
    run.push(source_tool("anycon_ws_never-issued").into());
    run.push(source_tool("ws_1").into());
    assert_eq!(next(&mut h).await, source_tool("ws_1"));
}

#[tokio::test]
async fn source_cannot_withdraw_a_gate_permission() {
    let f = Fixture::new();
    let mut h = f.spawn().await;
    f.source.script(vec![SourceEvent::Call(write("write"))]);
    h.send(input()).await.unwrap();
    next(&mut h).await;
    let AgentEvent::Permission(p) = next(&mut h).await else { panic!() };
    let run = f.source.last_run();
    run.push(
        AgentEvent::Permission(PendingPermission {
            request_id: p.request_id.clone(),
            kind: PermissionKind::Question,
            title: "question".into(),
            detail: Default::default(),
            options: vec![],
            expires_in: None,
        })
        .into(),
    );
    run.push(AgentEvent::PermissionWithdrawn { request_id: p.request_id }.into());
    run.push(text("after").into());
    assert_eq!(next(&mut h).await, text("after"));
}

#[test]
fn registration_validates_agent_ids() {
    let f = Fixture::new();
    let make =
        |agent: &str| MirrorAdapter::new("node", "Node", agent, "Agent", f.source.clone(), f.records.clone(), 42);
    for invalid in ["", "Upper", "-agent", "a.b", "a@node", "名字", &"a".repeat(33)] {
        assert!(make(invalid).is_none());
    }
    for valid in ["claude-code", "0_a", &"a".repeat(32)] {
        assert!(make(valid).is_some());
    }
}

#[tokio::test]
async fn replayed_done_after_resume_cannot_finish_new_turn() {
    let f = Fixture::new();
    let mut first = f.spawn().await;
    first.send(input()).await.unwrap();
    let old = TurnId::User(f.source.last_run().last_user_turn());
    let mut req = f.req().await;
    req.resume = first.resume_handle();
    first.shutdown().await.unwrap();
    let mut h = f.adapter.spawn(req).await.unwrap();
    assert!(matches!(next(&mut h).await, AgentEvent::Started { .. }));
    h.send(input()).await.unwrap();
    let run = f.source.last_run();
    run.push(turn_done(old, TurnDoneReason::Completed));
    run.push(text("new turn").into());
    assert_eq!(next(&mut h).await, text("new turn"));
    assert!(h.is_busy());
}

#[tokio::test]
async fn source_turn_nested_in_user_turn_cannot_end_it() {
    let f = Fixture::new();
    let mut h = f.spawn().await;
    h.send(input()).await.unwrap();
    let run = f.source.last_run();
    run.push(SourceEvent::TurnStarted(1));
    run.push(text("background").into());
    run.push(turn_done(TurnId::Source(1), TurnDoneReason::Completed));
    run.push(text("foreground").into());
    assert_eq!(next(&mut h).await, text("background"));
    assert_eq!(next(&mut h).await, text("foreground"));
    assert!(h.is_busy());
    run.push(turn_done(TurnId::User(run.last_user_turn()), TurnDoneReason::Completed));
    assert!(matches!(next(&mut h).await, AgentEvent::Event(Event::TurnDone { .. })));
    assert!(!h.is_busy());
}

#[tokio::test]
async fn source_only_accepts_results_for_recent_calls() {
    let f = Fixture::new();
    let mut h = f.spawn().await;
    h.send(input()).await.unwrap();
    let run = f.source.last_run();
    for n in 0..=4096 {
        let call = source_tool(&n.to_string());
        run.push(call.clone().into());
        assert_eq!(next(&mut h).await, call);
    }
    let result = |id: &str| {
        AgentEvent::Event(Event::ToolResult { id: id.into(), output: json!("ok"), is_error: false, detail: None })
    };
    run.push(result("0").into());
    run.push(result("4096").into());
    assert_eq!(next(&mut h).await, result("4096"));
}

#[tokio::test]
async fn fake_source_queues_a_user_message_behind_its_own_turn() {
    let f = Fixture::new();
    let _handle = f.spawn().await;
    let spawn = f.source.spawns.lock().unwrap()[0].clone();
    let mut started = f.source.spawn(spawn).await.unwrap();
    let run = f.source.last_run();
    run.push(SourceEvent::TurnStarted(7));
    assert!(matches!(started.events.recv().await, Some(SourceEvent::TurnStarted(7))));
    let user = UserTurnId { generation: uuid::Uuid::new_v4(), sequence: 1 };
    f.source.script(vec![text("queued").into(), done(TurnDoneReason::Completed)]);
    run.send(user, "m", "hello").await.unwrap();
    assert!(started.events.try_recv().is_err());
    run.push(turn_done(TurnId::Source(7), TurnDoneReason::Completed));
    assert!(matches!(started.events.recv().await, Some(SourceEvent::TurnDone { turn: TurnId::Source(7), .. })));
    assert!(matches!(started.events.recv().await, Some(SourceEvent::Agent(e)) if *e == text("queued")));
    assert!(
        matches!(started.events.recv().await, Some(SourceEvent::TurnDone { turn: TurnId::User(id), .. }) if id == user)
    );
    run.cancel(TurnId::User(user)).await.unwrap();
    run.cancel(TurnId::Source(7)).await.unwrap();
    assert!(matches!(started.events.try_recv(), Err(tokio::sync::mpsc::error::TryRecvError::Empty)));
}

#[tokio::test]
async fn retry_replays_and_a_distinct_call_can_use_a_previous_event_id_as_its_wire_id() {
    let f = Fixture::new();
    let mut h = f.spawn().await;
    h.set_settings(&SessionSettings { mode: Some("accept_edits".into()), ..Default::default() }).await.unwrap();
    let call = write("same");
    f.source.script(vec![SourceEvent::Call(call.clone()), SourceEvent::Call(call), done(TurnDoneReason::Completed)]);
    h.send(input()).await.unwrap();
    let AgentEvent::Event(Event::ToolCall { id: event_id, .. }) = next(&mut h).await else { panic!() };
    while !matches!(next(&mut h).await, AgentEvent::Event(Event::TurnDone { .. })) {}
    let run = f.source.last_run();
    assert!(
        matches!(&run.received.lock().unwrap()[..], [Received::Send(..), Received::Result(a), Received::Result(b)] if a == b && !a.is_error)
    );
    f.source.script(vec![SourceEvent::Call(write(&event_id)), done(TurnDoneReason::Completed)]);
    h.send(input()).await.unwrap();
    assert!(matches!(next(&mut h).await, AgentEvent::Event(Event::ToolCall { id, .. }) if id != event_id));
    while !matches!(next(&mut h).await, AgentEvent::Event(Event::TurnDone { .. })) {}
    assert!(
        matches!(run.received.lock().unwrap().last(), Some(Received::Result(r)) if r.call_id == event_id && !r.is_error)
    );
    assert_eq!(f.records.0.lock().unwrap().len(), 2);
}
