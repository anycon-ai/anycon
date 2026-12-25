//! 句柄与进程内源的契约测试，覆盖控制响应、工具收尾和会话边界。

use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use anycon_agent_api::*;
use anycon_protocol::{
    AgentInfo, AgentIssue, AgentStatus, Choice, Event, ModelInfo, PermissionKind, SessionSettings, ThinkingOptions,
    TurnDoneReason,
};
use serde_json::json;
use tokio::time::timeout;

use super::{
    fake::{done, turn_done, FakeSource, Received, ShutdownMode},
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
        .unwrap()
        .with_trust(source.trust.clone());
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
            allow_account_switch: false,
            agent_info: Arc::new(info),
        }
    }
    async fn req_in(&self, mode: &str) -> SpawnRequest {
        let mut req = self.req().await;
        req.settings.mode = Some(mode.into());
        req
    }
    /// 信任和 reviewer 都开着，`auto` 才能拉起。
    fn trusted(&self) {
        self.source.set_trust(true);
        self.source.set_reviewer("agent", true);
    }
    async fn spawn_in(&self, mode: &str) -> Box<dyn AgentHandle> {
        let mut h = self.adapter.spawn(self.req_in(mode).await).await.unwrap();
        assert!(matches!(started(&mut h).await, AgentEvent::Started { .. }));
        h
    }
    async fn spawn(&self) -> Box<dyn AgentHandle> {
        let mut h = self.adapter.spawn(self.req().await).await.unwrap();
        assert!(
            matches!(started(&mut h).await, AgentEvent::Started { resume } if Some(&resume) == h.resume_handle().as_ref())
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
        reviewed: false,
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

/// 拉起之后的两个启动事件：`Started`（返回它），接着是这一代运行给 agent 的工作区工具定义的原文。
async fn started(h: &mut Box<dyn AgentHandle>) -> AgentEvent {
    let started = next(h).await;
    let AgentEvent::Event(Event::AgentInput { kind, text, message_ids, request_id, truncated }) = next(h).await else {
        panic!("the workspace tool descriptions follow the startup event");
    };
    assert_eq!(kind, anycon_protocol::AgentInputKind::MirrorTools);
    assert!(text.starts_with("Read\nRead a file from the working directory"), "{text}");
    assert!(text.contains("\n\nWrite\n") && text.contains("\nInput schema: {"), "{text}");
    assert!(message_ids.is_empty() && request_id.is_none() && !truncated);
    started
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
        assert_eq!(started(&mut resumed).await, AgentEvent::Started { resume: resume.clone() });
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
    assert!(!c.interject && !c.oneshot && !c.fork && !c.rewind && !c.import);
    assert_eq!(info.options.iter().map(|o| o.id.as_str()).collect::<Vec<_>>(), ["no_push"]);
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
    assert!(matches!(started(&mut h).await, AgentEvent::Started { .. }));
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
                rule: None,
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
    assert!(matches!(started(&mut h).await, AgentEvent::Started { .. }));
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

fn reviewed_shell(id: &str, reviewed: bool) -> ToolCall {
    ToolCall { tool: "Shell".into(), input: json!({"command":"echo ok"}), reviewed, ..write(id) }
}

fn with_settings(mode: &str) -> SessionSettings {
    SessionSettings { mode: Some(mode.into()), ..Default::default() }
}

/// 一轮开着，等测试推送调用。
async fn open_turn(f: &Fixture, mode: &str) -> Box<dyn AgentHandle> {
    let mut h = f.spawn_in(mode).await;
    f.source.script(vec![]);
    h.send(input()).await.unwrap();
    h
}

async fn expect_ran(h: &mut Box<dyn AgentHandle>) {
    assert!(matches!(next(h).await, AgentEvent::Event(Event::ToolCall { .. })));
    assert!(matches!(next(h).await, AgentEvent::Event(Event::ToolResult { is_error: false, .. })));
}

async fn expect_asked(h: &mut Box<dyn AgentHandle>) -> PendingPermission {
    assert!(matches!(next(h).await, AgentEvent::Event(Event::ToolCall { .. })));
    let AgentEvent::Permission(p) = next(h).await else { panic!("expected a permission request") };
    p
}

#[tokio::test]
async fn auto_is_listed_only_while_trust_reviewer_and_target_hold() {
    let f = Fixture::new();
    let ids = |info: &AgentInfo| info.modes.iter().map(|m| m.id.clone()).collect::<Vec<_>>();
    let base = ["default", "accept_edits", "bypass"];
    let with_auto = ["default", "accept_edits", "auto", "bypass"];
    let ctx = f.probe_ctx();
    assert_eq!(ids(&f.adapter.probe(&ctx).await), base);
    f.source.set_reviewer("agent", true);
    assert_eq!(ids(&f.adapter.probe(&ctx).await), base, "reviewer alone is not enough");
    f.source.set_trust(true);
    let info = f.adapter.probe(&ctx).await;
    assert_eq!(ids(&info), with_auto);
    assert_eq!(info.modes[2], crate::wstools::policy::Mode::Auto.info());
    // 掉线时保留上次列出的 auto，信任关掉则不保留
    f.source.set_offline(true, true);
    let offline = info.clone();
    let ctx_prev = ProbeContext { previous: Some(offline.clone()), ..f.probe_ctx() };
    assert_eq!(ids(&f.adapter.probe(&ctx_prev).await), with_auto);
    f.source.set_trust(false);
    assert_eq!(ids(&f.adapter.probe(&ctx_prev).await), base);
    f.source.set_offline(false, false);
    f.source.set_trust(true);
    f.source.set_reviewer("agent", false);
    assert_eq!(ids(&f.adapter.probe(&ctx).await), base, "reviewer off removes auto");
    // target 关着时的覆盖
    let mut off = info;
    MirrorAdapter::mark_target_off(&mut off);
    assert_eq!(ids(&off), base);
}

#[tokio::test]
async fn auto_cannot_spawn_without_trust_and_an_offline_source_takes_the_offline_path() {
    let f = Fixture::new();
    for (trust, reviewer) in [(false, false), (false, true)] {
        f.source.set_trust(trust);
        f.source.set_reviewer("agent", reviewer);
        let Err(error) = f.adapter.spawn(f.req_in("auto").await).await else { panic!("spawned") };
        assert!(matches!(&error, AdapterError::InvalidSettings { field, .. } if field == "mode"), "{error:?}");
    }
    assert!(f.source.spawns.lock().unwrap().is_empty());
    // 信任开着、源暂时没有审查器：照常拉起，逐个调用由工具门判断
    f.source.set_trust(true);
    f.adapter.spawn(f.req_in("auto").await).await.unwrap();
    f.trusted();
    f.adapter.spawn(f.req_in("auto").await).await.unwrap();
    // 源离线：和别的模式一样得到离线断开，不是 `invalid_settings`
    let req = f.req_in("auto").await;
    let default_req = f.req_in("default").await;
    f.source.set_offline(true, false);
    let Err(auto) = f.adapter.spawn(req).await else { panic!("spawned while offline") };
    let Err(default) = f.adapter.spawn(default_req).await else { panic!("spawned while offline") };
    for error in [&auto, &default] {
        assert!(matches!(error, AdapterError::Disconnected { reason: DisconnectReason::Offline, .. }), "{error:?}");
    }
}

#[tokio::test]
async fn spawn_and_settings_carry_review_and_the_shell_spec_always_asks_for_review() {
    let f = Fixture::new();
    f.trusted();
    for mode in ["default", "auto"] {
        let mut h = f.spawn_in(mode).await;
        {
            let spawns = f.source.spawns.lock().unwrap();
            let spawn = spawns.last().unwrap();
            assert_eq!(spawn.settings.review, mode == "auto");
            for tool in &spawn.tools {
                assert_eq!(tool.review, tool.name == "Shell", "{mode} {}", tool.name);
            }
            assert!(spawn.tools.iter().any(|t| t.name == "Shell"));
        }
        h.shutdown().await.unwrap();
    }
    let mut h = f.spawn_in("default").await;
    let restart = SettingsApply { applied_now: false, restart_required: true };
    *f.source.last_run().settings_apply.lock().unwrap() = restart;
    assert_eq!(h.set_settings(&with_settings("auto")).await.unwrap(), restart);
    assert!(matches!(&f.source.last_run().received.lock().unwrap()[..], [Received::Settings(s)] if s.review));
    assert_eq!(h.set_settings(&with_settings("accept_edits")).await.unwrap(), restart);
    assert!(matches!(&f.source.last_run().received.lock().unwrap()[..], [_, Received::Settings(s)] if !s.review));
}

#[tokio::test]
async fn reviewed_command_runs_in_auto_and_is_audited_as_reviewer() {
    let f = Fixture::new();
    f.trusted();
    let mut h = open_turn(&f, "auto").await;
    f.source.last_run().push(SourceEvent::Call(reviewed_shell("a", true)));
    expect_ran(&mut h).await;
    let run = f.source.last_run();
    run.push(turn_done(TurnId::User(run.last_user_turn()), TurnDoneReason::Completed));
    assert!(matches!(next(&mut h).await, AgentEvent::Event(Event::TurnDone { .. })));
    let records = f.records.0.lock().unwrap();
    assert_eq!(records.len(), 1);
    assert_eq!((records[0].1.action, records[0].1.allowed_by.clone()), ("mirror.tool", Some(AllowedBy::Reviewer)));
}

#[tokio::test]
async fn unreviewed_commands_ask_in_auto_and_a_session_rule_still_lets_them_run() {
    let f = Fixture::new();
    f.trusted();
    let mut h = open_turn(&f, "auto").await;
    let run = f.source.last_run();
    run.push(SourceEvent::Call(reviewed_shell("old-a", false)));
    let p = expect_asked(&mut h).await;
    h.respond_permission(&p.request_id, decision("allow_session")).await.unwrap();
    assert!(matches!(next(&mut h).await, AgentEvent::Event(Event::ToolResult { is_error: false, .. })));
    run.push(SourceEvent::Call(reviewed_shell("again", false)));
    expect_ran(&mut h).await;
    let records = f.records.0.lock().unwrap();
    let by: Vec<_> = records.iter().map(|r| r.1.allowed_by.clone()).collect();
    assert_eq!(by, [Some(AllowedBy::User("device".into())), Some(AllowedBy::SessionRule)]);
}

#[tokio::test]
async fn trust_or_reviewer_switched_off_mid_turn_makes_the_next_reviewed_command_ask() {
    for switch in ["trust", "reviewer"] {
        let f = Fixture::new();
        f.trusted();
        let mut h = open_turn(&f, "auto").await;
        let run = f.source.last_run();
        run.push(SourceEvent::Call(reviewed_shell("before", true)));
        expect_ran(&mut h).await;
        match switch {
            "trust" => f.source.set_trust(false),
            _ => f.source.set_reviewer("agent", false),
        }
        run.push(SourceEvent::Call(reviewed_shell("after", true)));
        expect_asked(&mut h).await;
        f.source.set_trust(true);
        f.source.set_reviewer("agent", true);
        run.push(SourceEvent::Call(reviewed_shell("back", true)));
        // 上一条还在等答复；新的调用现在又算审查过
        expect_ran(&mut h).await;
    }
}

#[tokio::test]
async fn auto_runs_edits_and_reads_and_reviewed_changes_nothing_outside_commands() {
    let f = Fixture::new();
    f.trusted();
    std::fs::write(f.dir.path().join("readme"), "hi").unwrap();
    let mut h = open_turn(&f, "auto").await;
    let run = f.source.last_run();
    for reviewed in [false, true] {
        let w = ToolCall {
            input: json!({"file_path":format!("file-{reviewed}"),"content":"x"}),
            reviewed,
            ..write(&format!("w{reviewed}"))
        };
        run.push(SourceEvent::Call(w));
        assert!(matches!(next(&mut h).await, AgentEvent::Event(Event::ToolCall { .. })));
        assert!(matches!(next(&mut h).await, AgentEvent::Event(Event::ToolResult { is_error: false, .. })));
        assert!(matches!(next(&mut h).await, AgentEvent::Event(Event::FileChanged { .. })));
        let read = ToolCall {
            tool: "Read".into(),
            input: json!({"file_path":"readme"}),
            reviewed,
            ..write(&format!("r{reviewed}"))
        };
        run.push(SourceEvent::Call(read));
        expect_ran(&mut h).await;
    }
    let by: Vec<_> = f.records.0.lock().unwrap().iter().map(|r| r.1.allowed_by.clone()).collect();
    assert!(by.iter().all(|b| *b == Some(AllowedBy::Mode)), "{by:?}");
    // reviewed 在别的模式里不放行命令和写入
    let f = Fixture::new();
    f.trusted();
    let mut h = open_turn(&f, "accept_edits").await;
    f.source.last_run().push(SourceEvent::Call(reviewed_shell("sh", true)));
    expect_asked(&mut h).await;
    let f = Fixture::new();
    f.trusted();
    let mut h = open_turn(&f, "default").await;
    f.source.last_run().push(SourceEvent::Call(ToolCall { reviewed: true, ..write("w") }));
    expect_asked(&mut h).await;
}

#[tokio::test]
async fn the_new_mode_applies_to_the_gate_whatever_the_source_answers() {
    // auto -> accept_edits，源忙或离线或拒绝：之后标了 reviewed 的命令也要问
    for failure in ["busy", "no_reviewer"] {
        let f = Fixture::new();
        f.trusted();
        let mut h = open_turn(&f, "auto").await;
        let run = f.source.last_run();
        let refusal = if failure == "busy" { Refusal::Busy } else { Refusal::NoReviewer };
        *run.settings_refusal.lock().unwrap() = Some(refusal);
        assert!(h.set_settings(&with_settings("accept_edits")).await.is_err(), "{failure}");
        run.push(SourceEvent::Call(reviewed_shell("sh", true)));
        expect_asked(&mut h).await;
    }
    // 源离线：改设置失败，运行随即结束（没有调用能再到达这个门），下一次拉起按会话存的新模式
    let f = Fixture::new();
    f.trusted();
    let mut h = open_turn(&f, "auto").await;
    f.source.set_offline(true, false);
    assert!(h.set_settings(&with_settings("accept_edits")).await.is_err());
    assert!(matches!(next(&mut h).await, AgentEvent::Exited { .. } | AgentEvent::Disconnected { .. }));
    f.source.set_offline(false, false);
    let mut h = f.spawn_in("accept_edits").await;
    f.source.script(vec![SourceEvent::Call(reviewed_shell("sh", true)), done(TurnDoneReason::Completed)]);
    h.send(input()).await.unwrap();
    expect_asked(&mut h).await;
    // default -> accept_edits，源忙：编辑直接执行，模式向两个方向都生效
    let f = Fixture::new();
    let mut h = open_turn(&f, "default").await;
    let run = f.source.last_run();
    *run.settings_refusal.lock().unwrap() = Some(Refusal::Busy);
    // 模型也换了，A 才会被问到（只有模型、思考和 review 是 A 关心的）
    let with_model = |mode: &str| SessionSettings { model: Some("m2".into()), ..with_settings(mode) };
    assert!(h.set_settings(&with_model("accept_edits")).await.is_err());
    run.push(SourceEvent::Call(write("w")));
    assert!(matches!(next(&mut h).await, AgentEvent::Event(Event::ToolCall { .. })));
    assert!(matches!(next(&mut h).await, AgentEvent::Event(Event::ToolResult { is_error: false, .. })));
    assert!(matches!(next(&mut h).await, AgentEvent::Event(Event::FileChanged { .. })));
    // 失败的改设置之后换回 default，编辑又要问
    assert!(h.set_settings(&with_model("default")).await.is_err());
    run.push(SourceEvent::Call(write("w2")));
    expect_asked(&mut h).await;
}

#[tokio::test]
async fn a_source_that_never_sends_reviewed_makes_every_command_ask_in_auto() {
    let f = Fixture::new();
    f.trusted();
    let mut h = open_turn(&f, "auto").await;
    for id in ["one", "two"] {
        // `ToolCall` 的 `reviewed` 缺省就是旧版本的源没带这个字段时的值
        f.source.last_run().push(SourceEvent::Call(reviewed_shell(id, false)));
        expect_asked(&mut h).await;
    }
}

#[tokio::test]
async fn auto_stays_listed_only_while_the_source_is_unreachable() {
    let f = Fixture::new();
    f.trusted();
    let ids = |info: &AgentInfo| info.modes.iter().map(|m| m.id.clone()).collect::<Vec<_>>();
    let listed = f.adapter.probe(&f.probe_ctx()).await;
    assert!(ids(&listed).contains(&"auto".to_string()));
    let ctx = ProbeContext { previous: Some(listed), ..f.probe_ctx() };
    // 够不着：保留
    f.source.set_offline(true, false);
    let info = f.adapter.probe(&ctx).await;
    assert_eq!(info.issue.as_ref().map(|i| i.code.as_str()), Some("host_offline"));
    assert!(ids(&info).contains(&"auto".to_string()));
    // A 明确拒绝：不再保留
    f.source.set_offline(false, false);
    f.source.refuse_status(true);
    let info = f.adapter.probe(&ctx).await;
    assert_eq!(info.issue.as_ref().map(|i| i.code.as_str()), Some("link_revoked"));
    assert!(!ids(&info).contains(&"auto".to_string()));
}

#[tokio::test]
async fn a_run_not_spawned_for_review_asks_even_when_the_source_says_reviewed() {
    let f = Fixture::new();
    f.trusted();
    let mut h = f.spawn_in("default").await;
    let restart = SettingsApply { applied_now: false, restart_required: true };
    *f.source.last_run().settings_apply.lock().unwrap() = restart;
    assert_eq!(h.set_settings(&with_settings("auto")).await.unwrap(), restart);
    f.source.script(vec![]);
    h.send(input()).await.unwrap();
    f.source.last_run().push(SourceEvent::Call(reviewed_shell("early", true)));
    expect_asked(&mut h).await;
    h.shutdown().await.unwrap();
    // 重新拉起时 `review` 为真：审查过的命令直接执行
    let mut h = open_turn(&f, "auto").await;
    assert_eq!(f.source.spawn_reviews(), [false, true]);
    f.source.last_run().push(SourceEvent::Call(reviewed_shell("late", true)));
    expect_ran(&mut h).await;
}

#[tokio::test]
async fn a_run_that_accepted_review_without_a_restart_counts_as_reviewed() {
    let f = Fixture::new();
    f.trusted();
    let mut h = open_turn(&f, "default").await;
    h.set_settings(&with_settings("auto")).await.unwrap();
    f.source.last_run().push(SourceEvent::Call(reviewed_shell("now", true)));
    expect_ran(&mut h).await;
}

#[cfg(unix)]
const WAIT_FOR_RELEASE: &str = "touch started; while [ ! -f release ]; do sleep 0.05; done";

/// 一个长命令占着执行锁，一个审查过的命令排在它后面（判断已经做了，还没开始执行）。
#[cfg(unix)]
async fn queued_behind_a_slow_command(f: &Fixture, h: &mut Box<dyn AgentHandle>) {
    let run = f.source.last_run();
    run.push(SourceEvent::Call(ToolCall {
        input: json!({"command": WAIT_FOR_RELEASE}),
        ..reviewed_shell("slow", true)
    }));
    assert!(matches!(next(h).await, AgentEvent::Event(Event::ToolCall { .. })));
    timeout(WAIT, async {
        while !f.dir.path().join("started").exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    run.push(SourceEvent::Call(reviewed_shell("queued", true)));
    assert!(matches!(next(h).await, AgentEvent::Event(Event::ToolCall { .. })));
}

#[cfg(unix)]
#[tokio::test]
async fn a_queued_reviewed_command_does_not_run_when_trust_or_the_reviewer_goes_away_first() {
    for switch in ["trust", "reviewer"] {
        let f = Fixture::new();
        f.trusted();
        let mut h = open_turn(&f, "auto").await;
        queued_behind_a_slow_command(&f, &mut h).await;
        match switch {
            "trust" => f.source.set_trust(false),
            _ => f.source.set_reviewer("agent", false),
        }
        std::fs::write(f.dir.path().join("release"), "").unwrap();
        assert!(matches!(next(&mut h).await, AgentEvent::Event(Event::ToolResult { is_error: false, .. })));
        assert!(matches!(next(&mut h).await, AgentEvent::Event(Event::ToolResult { is_error: true, .. })));
        let run = f.source.last_run();
        run.push(turn_done(TurnId::User(run.last_user_turn()), TurnDoneReason::Completed));
        assert!(
            matches!(next(&mut h).await, AgentEvent::Event(Event::TurnDone { .. })),
            "{switch}: no permission card"
        );
        let results: Vec<_> = run
            .received
            .lock()
            .unwrap()
            .iter()
            .filter_map(|r| match r {
                Received::Result(r) => Some(r.clone()),
                _ => None,
            })
            .collect();
        let [slow, queued] = &results[..] else { panic!("{switch}: expected two results") };
        assert!(!slow.is_error && queued.is_error && queued.call_id == "queued");
        assert!(
            matches!(&queued.content[..], [crate::wstools::ToolContent::Text(t)] if t.contains("reviewer's approval")),
            "{switch}: {:?}",
            queued.content
        );
        let records = f.records.0.lock().unwrap();
        assert_eq!(records.len(), 1, "{switch}: nothing ran, so nothing is audited for the second command");
        assert_eq!(records[0].1.allowed_by, Some(AllowedBy::Reviewer));
    }
}

#[cfg(unix)]
#[tokio::test]
async fn a_resent_call_keeps_the_decision_made_or_pending_whatever_reviewed_says() {
    // 排队等执行：先 reviewed = true，重发时 reviewed = false，仍按原来的判断执行
    let f = Fixture::new();
    f.trusted();
    let mut h = open_turn(&f, "auto").await;
    queued_behind_a_slow_command(&f, &mut h).await;
    let run = f.source.last_run();
    run.push(SourceEvent::Call(reviewed_shell("queued", false)));
    std::fs::write(f.dir.path().join("release"), "").unwrap();
    assert!(matches!(next(&mut h).await, AgentEvent::Event(Event::ToolResult { is_error: false, .. })));
    assert!(matches!(next(&mut h).await, AgentEvent::Event(Event::ToolResult { is_error: false, .. })));
    // 已经有结果：再来一份 reviewed = false，重放原来的结果，不问
    run.push(SourceEvent::Call(reviewed_shell("queued", false)));
    assert!(timeout(Duration::from_millis(300), h.events().recv()).await.is_err(), "no event for a replay");
    let results = run
        .received
        .lock()
        .unwrap()
        .iter()
        .filter(|r| matches!(r, Received::Result(r) if r.call_id == "queued" && !r.is_error))
        .count();
    assert_eq!(results, 2, "the original result is replayed");
    assert!(f.records.0.lock().unwrap().iter().all(|r| r.1.allowed_by == Some(AllowedBy::Reviewer)));

    // 已经在问：先 reviewed = false，重发时 reviewed = true，仍在等人，不会因此执行
    let f = Fixture::new();
    f.trusted();
    let mut h = open_turn(&f, "auto").await;
    let run = f.source.last_run();
    run.push(SourceEvent::Call(reviewed_shell("asked", false)));
    let p = expect_asked(&mut h).await;
    run.push(SourceEvent::Call(reviewed_shell("asked", true)));
    assert!(timeout(Duration::from_millis(300), h.events().recv()).await.is_err(), "still waiting for the owner");
    h.respond_permission(&p.request_id, decision("deny")).await.unwrap();
    assert!(matches!(next(&mut h).await, AgentEvent::Event(Event::ToolResult { is_error: true, .. })));
    assert!(f.records.0.lock().unwrap().iter().all(|r| r.1.action == "mirror.tool_denied"));
}

#[tokio::test]
async fn no_push_is_declared_and_an_option_only_change_applies_now_without_reaching_the_source() {
    let f = Fixture::new();
    let info = f.adapter.probe(&f.probe_ctx()).await;
    let option = info.options.iter().find(|o| o.id == "no_push").expect("no_push is declared");
    assert_eq!((option.kind, option.default.clone()), (anycon_protocol::ConfigOptionKind::Bool, json!(false)));
    let mut h = f.spawn().await;
    let mut settings = SessionSettings::default();
    settings.options.insert("no_push".into(), json!(true));
    let applied = h.set_settings(&settings).await.unwrap();
    assert_eq!(applied, SettingsApply { applied_now: true, restart_required: false });
    assert!(!f.source.last_run().received.lock().unwrap().iter().any(|r| matches!(r, Received::Settings(_))));
}

async fn eventually(what: &str, mut ok: impl FnMut() -> bool) {
    timeout(WAIT, async {
        while !ok() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("timed out waiting for {what}"));
}

#[tokio::test]
async fn shutdown_replies_after_the_gate_drains_whatever_the_source_answers() {
    for mode in [ShutdownMode::Hang, ShutdownMode::Fail] {
        let f = Fixture::new();
        let mut h = f.spawn().await;
        let run = f.source.last_run();
        run.set_shutdown(mode);
        // 源不应答或报错，关停仍在工具门排空后马上成功
        timeout(Duration::from_secs(1), h.shutdown()).await.expect("no wait for the source").unwrap();
        eventually("the source to be told", || run.shutdowns() == 1).await;
    }
}

#[cfg(unix)]
/// 进程还活着：没退出，也不是等着被回收的僵尸（`kill -0` 对僵尸也成功，所以看 `ps` 的状态）。
fn process_running(pid: &str) -> bool {
    let out = std::process::Command::new("/bin/ps").args(["-o", "stat=", "-p", pid]).output().unwrap();
    let stat = String::from_utf8_lossy(&out.stdout);
    !stat.trim().is_empty() && !stat.trim().starts_with('Z')
}

#[cfg(unix)]
#[tokio::test]
async fn shutdown_replies_only_after_the_running_command_was_killed() {
    let f = Fixture::new();
    let mut h = f.spawn_in("bypass").await;
    f.source.script(vec![SourceEvent::Call(ToolCall {
        tool: "Shell".into(),
        input: json!({"command": "echo $$ > pid; echo yes > started; while [ ! -f release ]; do sleep 0.02; done; echo yes > finished"}),
        ..write("shell")
    })]);
    let run = f.source.last_run();
    run.set_shutdown(ShutdownMode::Hang);
    h.send(input()).await.unwrap();
    eventually("the command to start", || f.dir.path().join("started").exists()).await;
    let pid = std::fs::read_to_string(f.dir.path().join("pid")).unwrap().trim().to_string();
    assert!(process_running(&pid));
    h.shutdown().await.unwrap();
    // 回复时 SIGKILL 已经发给了进程组：进程要么已经没了，要么是等着被回收的僵尸。
    // 回收由运行时稍后完成，不在保证之内；回复早于 kill 时进程还是活的，这里会失败
    assert!(!process_running(&pid), "the command must have been killed when the reply arrives");
    std::fs::write(f.dir.path().join("release"), "").unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(!f.dir.path().join("finished").exists());
}

#[cfg(unix)]
#[tokio::test]
async fn shutdown_does_not_wait_for_results_the_source_never_accepts_but_emits_every_call_event() {
    let f = Fixture::new();
    let mut h = open_turn(&f, "bypass").await;
    let run = f.source.last_run();
    run.set_shutdown(ShutdownMode::Hang);
    run.hang_results.store(true, std::sync::atomic::Ordering::Relaxed);
    run.push(SourceEvent::Call(ToolCall {
        tool: "Shell".into(),
        input: json!({"command": "touch started; while [ ! -f release ]; do sleep 0.02; done"}),
        ..write("running")
    }));
    eventually("the command to start", || f.dir.path().join("started").exists()).await;
    run.push(SourceEvent::Call(ToolCall {
        tool: "Shell".into(),
        input: json!({"command": "echo queued"}),
        ..write("queued")
    }));
    tokio::time::sleep(Duration::from_millis(200)).await;
    timeout(Duration::from_secs(2), h.shutdown()).await.expect("no wait for the source's answers").unwrap();
    let mut results = 0;
    let mut calls = 0;
    while let Ok(Some(event)) = timeout(WAIT, h.events().recv()).await {
        match event {
            AgentEvent::Event(Event::ToolCall { .. }) => calls += 1,
            AgentEvent::Event(Event::ToolResult { .. }) => results += 1,
            _ => {}
        }
    }
    // 句柄把两个调用的事件都发到了自己的通道上。会话层不记录已经关停的句柄发出的事件，
    // 这里验证的是句柄的行为
    assert_eq!((calls, results), (2, 2), "the handle emits both calls on its channel");
    // 结果没有转发给源
    assert!(!run.received.lock().unwrap().iter().any(|r| matches!(r, Received::Result(_))));
}

#[tokio::test]
async fn a_call_delivered_after_the_shutdown_reply_is_not_executed_or_answered() {
    let f = Fixture::new();
    let mut h = open_turn(&f, "bypass").await;
    let run = f.source.last_run();
    run.set_shutdown(ShutdownMode::Hang);
    h.shutdown().await.unwrap();
    // 源在回复之后才送到的调用：驱动已经不再读源的推送。这里覆盖的是「回复之后不读推送」；
    // 收尾阶段不转发结果由 `sealed` 保证，见 `shutdown_does_not_wait_for_results_...`
    run.push(SourceEvent::Call(write("late")));
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!f.dir.path().join("private-path").exists());
    // 等驱动结束（通知源最多等 3 秒），期间和之后都没有工具事件，也没有结果被转发
    let mut seen = Vec::new();
    while let Ok(Some(event)) = timeout(WAIT, h.events().recv()).await {
        seen.push(event);
    }
    assert!(!seen.iter().any(|e| matches!(
        e,
        AgentEvent::Event(Event::ToolCall { .. } | Event::ToolResult { .. }) | AgentEvent::Permission(_)
    )));
    assert!(!run.received.lock().unwrap().iter().any(|r| matches!(r, Received::Result(_))));
    assert!(!f.dir.path().join("private-path").exists());
}
