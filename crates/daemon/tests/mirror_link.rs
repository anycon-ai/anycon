//! 真 hub 与两个 daemon 上的镜像连接、工具调用、范围和恢复。

use std::path::Path;
use std::time::Duration;

use anycon_crypto::{derive_pair_secrets, Keypair};
use anycon_daemon::client::HubState;
use anycon_daemon::notify::testing::Recorder;
use anycon_daemon::testutil::{eventually, FakeWeb, TestClient, TestDaemon};
use anycon_protocol::*;
use serde_json::{json, Value};

mod common;
use common::{
    hub::{account, HubProxy, TestHub},
    Schemas,
};

const WAIT: Duration = Duration::from_secs(30);
const MOCK_REVIEWER: (&str, &str) = ("agents.mock.env.ANYCON_MOCK_REVIEWER", "\"1\"");
const PUSH_WAIT: Duration = Duration::from_secs(8);

struct World {
    hub: TestHub,
    proxy: Option<HubProxy>,
    a: TestDaemon,
    b: TestDaemon,
    a_web: FakeWeb,
    b_web: FakeWeb,
    source: TestClient,
    target: TestClient,
    node: String,
}

impl World {
    async fn start(proxy: bool) -> Self {
        let hub = TestHub::start().await;
        let proxy = if proxy { Some(HubProxy::start(&hub).await) } else { None };
        let b_url = proxy.as_ref().map_or_else(|| hub.url(), HubProxy::url);
        // mock 默认不声明审查器，测试在 A 上打开它
        let a = TestDaemon::start_mirror_serve_hub(&[MOCK_REVIEWER], Some(&hub.url())).await;
        let b = TestDaemon::start_full(&[("permissions.allow_dangerous_modes", "true")], false, Some(&b_url)).await;
        let mut a_web = account(&hub, &a, WAIT).await;
        let mut b_web = account(&hub, &b, WAIT).await;
        a_web.ik().await.expect("A setup device establishes its encrypted session");
        b_web.ik().await.expect("B setup device establishes its encrypted session");
        let node = a.ctx.identity.device_id().unwrap();
        let source = a.client("source");
        let target = b.client("target");
        Self { hub, proxy, a, b, a_web, b_web, source, target, node }
    }

    async fn code(&mut self) -> NodeMirrorLinkCodeResult {
        let raw: Value = self.source.call(&self.a, methods::NODE_MIRROR_LINK_CODE, json!({})).await.unwrap();
        Schemas::load().check("NodeMirrorLinkCodeResult", &raw, methods::NODE_MIRROR_LINK_CODE);
        serde_json::from_value(raw).unwrap()
    }

    async fn link(&mut self) -> MirrorLink {
        let code = self.code().await;
        let raw: Value = self
            .target
            .call(
                &self.b,
                methods::MIRROR_LINK,
                json!({
                    "code": code.code, "node_id": self.node
                }),
            )
            .await
            .unwrap();
        Schemas::load().check("MirrorLink", &raw, methods::MIRROR_LINK);
        serde_json::from_value(raw).unwrap()
    }

    async fn links(&mut self) -> Vec<MirrorLink> {
        let links: MirrorLinksResult = self.target.call(&self.b, methods::MIRROR_LINKS, json!({})).await.unwrap();
        links.links
    }

    fn device(&self) -> String {
        HubState::load(&self.b.paths.mirror_dir(), &self.hub.url()).device_id.unwrap()
    }

    fn agent(&self) -> String {
        format!("mock@{}", self.node)
    }

    async fn scope(&mut self, settings: Value) {
        let mut settings = settings;
        settings["requester"] = json!(self.device());
        let _: anycon_protocol::MirrorScope =
            self.source.call(&self.a, methods::MIRROR_SCOPE_SET, settings).await.unwrap();
    }

    async fn agent_list(&mut self) -> AgentListResult {
        self.target.call(&self.b, methods::AGENT_LIST, json!({})).await.unwrap()
    }

    async fn wait_agent(&mut self, issue: Option<&str>, step: &str) -> AgentInfo {
        let id = self.agent();
        self.wait_agent_where(step, |agent| {
            agent.id == id
                && match issue {
                    Some(code) => agent.issue.as_ref().is_some_and(|issue| issue.code == code),
                    None => agent.status == AgentStatus::Ready,
                }
        })
        .await
    }

    async fn wait_agent_where(&mut self, step: &str, ready: impl Fn(&AgentInfo) -> bool) -> AgentInfo {
        tokio::time::timeout(WAIT, async {
            loop {
                if let Some(agent) = self.agent_list().await.agents.into_iter().find(&ready) {
                    return agent;
                }
                self.target.wait_notification(WAIT, |note| note.method == methods::AGENT_CHANGED).await.expect(step);
            }
        })
        .await
        .expect(step)
    }

    async fn open(&mut self) {
        self.link().await;
        self.scope(json!({"agents":["mock"]})).await;
        self.wait_agent(None, "initial scope exposes the ready mirror agent on B").await;
    }

    async fn session(&mut self, mode: &str) -> SessionSummary {
        let path = self.b.workspace.join("project");
        if !path.exists() {
            let _: Project = self
                .target
                .call(
                    &self.b,
                    methods::WORKSPACE_CREATE,
                    json!({
                        "name":"project","git_init":false
                    }),
                )
                .await
                .unwrap();
        }
        let s: SessionSummary = self
            .target
            .call(
                &self.b,
                methods::SESSION_CREATE,
                json!({
                    "agent":self.agent(),"project":"project","settings":{"mode":mode}
                }),
            )
            .await
            .unwrap();
        let _: Empty = self.target.call(&self.b, methods::SESSION_WATCH, json!({"session_id":s.id})).await.unwrap();
        s
    }

    async fn send(&mut self, session: &SessionSummary, id: &str, content: &str) {
        let _: SessionSendResult = self
            .target
            .call(
                &self.b,
                methods::SESSION_SEND,
                json!({
                    "session_id":session.id,"message_id":id,"content":content
                }),
            )
            .await
            .unwrap();
    }

    async fn send_completed(&mut self, session: &SessionSummary, id: &str) {
        self.send(session, id, "hello").await;
        let note = self
            .target
            .wait_notification(WAIT, |n| {
                n.method == methods::SESSION_EVENT
                    && n.params["session_id"] == session.id
                    && n.params["event"]["type"] == "turn_done"
            })
            .await
            .expect("the message completed");
        assert_eq!(note.params["event"]["reason"], "completed");
        self.status(session, SessionStatus::Idle, WAIT, "the completed session is idle").await;
    }

    async fn permission(&mut self, session: &SessionSummary, step: &str) -> PermissionRequest {
        let note = self
            .target
            .wait_notification(WAIT, |note| {
                note.method == methods::PERMISSION_REQUEST && note.params["session_id"] == session.id
            })
            .await
            .expect(step);
        serde_json::from_value(note.params).unwrap()
    }

    async fn allow(&mut self, request: &PermissionRequest) {
        let _: Empty = self
            .target
            .call(
                &self.b,
                methods::PERMISSION_RESPOND,
                json!({
                    "request_id":request.request_id,"option_id":"allow"
                }),
            )
            .await
            .unwrap();
    }

    async fn status(&mut self, session: &SessionSummary, status: SessionStatus, wait: Duration, step: &str) {
        tokio::time::timeout(wait, async {
            loop {
                let current: SessionSummary =
                    self.target.call(&self.b, methods::SESSION_GET, json!({"session_id":session.id})).await.unwrap();
                if current.status == status {
                    return;
                }
                self.target
                    .wait_notification(WAIT, |note| {
                        note.method == methods::SESSION_CHANGED && note.params["session_id"] == session.id
                    })
                    .await
                    .expect(step);
            }
        })
        .await
        .expect(step);
    }

    async fn history(&mut self, session: &SessionSummary) -> Vec<Event> {
        let history: SessionHistoryResult = self
            .target
            .call(
                &self.b,
                methods::SESSION_HISTORY,
                json!({
                    "session_id":session.id
                }),
            )
            .await
            .unwrap();
        history.events.into_iter().map(|event| event.event).collect()
    }

    async fn online(&mut self, online: bool, step: &str) {
        tokio::time::timeout(WAIT, async {
            loop {
                if self.links().await.first().is_some_and(|link| link.online == online) {
                    return;
                }
                self.target.wait_notification(WAIT, |note| note.method == methods::MIRROR_CHANGED).await.expect(step);
            }
        })
        .await
        .expect(step);
    }

    async fn revoke(&mut self) {
        let device = self.device();
        let _: Empty =
            self.source.call(&self.a, methods::NODE_REVOKE_DEVICE, json!({"device_id":device})).await.unwrap();
        tokio::time::timeout(
            PUSH_WAIT,
            self.a_web.next_note(|note| {
                note.method == methods::NODE_SECURITY_EVENT && note.params["kind"] == "mirror_source_unlinked"
            }),
        )
        .await
        .expect("A broadcasts mirror_source_unlinked after revocation");
    }

    async fn stop(self) {
        self.b.shutdown().await;
        self.a.shutdown().await;
    }
}

fn tool_count(history: &[Event], name: &str) -> usize {
    let calls: Vec<_> = history
        .iter()
        .filter_map(|event| match event {
            Event::ToolCall { id, name: tool, .. } if id.starts_with("anycon_ws_") && tool == name => Some(id),
            _ => None,
        })
        .collect();
    for call in &calls {
        assert_eq!(
            history
                .iter()
                .filter(|event| matches!(event, Event::ToolResult { id, is_error: false, .. } if id == *call))
                .count(),
            1
        );
    }
    calls.len()
}

fn no_file_below(dir: &Path, name: &str) -> bool {
    std::fs::read_dir(dir).map_or(true, |mut entries| {
        entries.all(|entry| {
            let entry = entry.unwrap();
            entry.file_name() != name && (!entry.file_type().unwrap().is_dir() || no_file_below(&entry.path(), name))
        })
    })
}

#[tokio::test]
async fn link_scope_tools_and_unlink() {
    let mut w = World::start(false).await;
    let before = w.agent_list().await;
    let link = w.link().await;
    assert_eq!(link.node_id, w.node);
    assert_eq!(link.device_id.as_ref(), Some(&w.device()));
    assert!(!link.fingerprint.is_empty());
    assert!(link.online && link.status.as_ref().unwrap().agents.is_empty());
    assert_eq!(w.links().await, [link]);
    let changed = w
        .target
        .wait_notification(WAIT, |note| note.method == methods::MIRROR_CHANGED)
        .await
        .expect("B broadcasts mirror.changed after linking");
    Schemas::load().check("Empty", &changed.params, methods::MIRROR_CHANGED);
    let id = w.device();
    assert_eq!(w.a.ctx.peers.record(&id).unwrap().kind, DeviceKind::Mirror);
    let scope: MirrorScopeGetResult =
        w.source.call(&w.a, methods::MIRROR_SCOPE_GET, json!({"requester":id})).await.unwrap();
    assert!(scope.scope.agents.is_empty());
    for (web, kind, subject) in
        [(&mut w.a_web, "mirror_source_linked", &id), (&mut w.b_web, "mirror_target_linked", &w.node)]
    {
        let event = tokio::time::timeout(
            PUSH_WAIT,
            web.next_note(|note| note.method == methods::NODE_SECURITY_EVENT && note.params["kind"] == kind),
        )
        .await
        .unwrap_or_else(|_| panic!("setup device receives {kind} after linking"));
        assert_eq!(event.params["device_id"], json!(subject));
    }
    let a_audit = w.a.ctx.audit.query(None, None, 100).await;
    assert!(a_audit.iter().any(|a| a.action == methods::NODE_MIRROR_LINK_CODE && a.detail == json!({})));
    assert!(a_audit.iter().any(|a| a.action == "pair.completed" && a.target.as_deref() == Some(id.as_str())));
    let b_audit = w.b.ctx.audit.query(None, None, 100).await;
    assert!(b_audit.iter().any(|a| a.action == methods::MIRROR_LINK
        && a.target.as_deref() == Some(w.node.as_str())
        && a.detail == json!({})));
    assert_eq!(w.agent_list().await, before);
    w.scope(json!({"agents":["mock"]})).await;
    let agent = tokio::time::timeout(PUSH_WAIT, w.wait_agent(None, "scope push adds the agent"))
        .await
        .expect("scope push adds the agent");
    assert_eq!(agent.host.unwrap().node_id, w.node);
    let during = w.agent_list().await;
    assert_eq!(during.agents.into_iter().filter(|a| a.id != agent.id).collect::<Vec<_>>(), before.agents);
    assert_ne!(during.etag, before.etag);

    let mut last = None;
    for (mode, file) in [("bypass", "bypass-file"), ("default", "approved-file")] {
        let session = w.session(mode).await;
        w.send(
            &session,
            "write",
            &format!(
                "ws Write {}\nws Shell {}",
                json!({"file_path":file,"content":"from mirror"}),
                json!({"command":"echo mirror-shell"}),
            ),
        )
        .await;
        if mode == "default" {
            let request = w.permission(&session, "B requests approval for Write").await;
            assert!(!w.b.workspace.join("project").join(file).exists());
            w.allow(&request).await;
            let request = w.permission(&session, "B requests approval for Shell after Write").await;
            w.allow(&request).await;
        }
        w.status(&session, SessionStatus::Idle, WAIT, "workspace tools complete their turn").await;
        assert_eq!(std::fs::read_to_string(w.b.workspace.join("project").join(file)).unwrap(), "from mirror");
        assert!(no_file_below(&w.a.workspace, file));
        assert!(no_file_below(&w.a.paths.mirror_dir().join("runs"), file));
        let history = w.history(&session).await;
        assert_eq!(tool_count(&history, "Write"), 1);
        assert_eq!(tool_count(&history, "Shell"), 1);
        assert_eq!(
            history.iter().filter(|e| matches!(e, Event::TurnDone { reason: TurnDoneReason::Completed, .. })).count(),
            1
        );
        last = Some(session);
    }
    let list: SessionListResult = w.source.call(&w.a, methods::SESSION_LIST, json!({})).await.unwrap();
    assert!(list.sessions.is_empty());
    w.scope(json!({"paused":true})).await;
    tokio::time::timeout(PUSH_WAIT, w.wait_agent(Some("source_paused"), "pause push marks the mirror agent paused"))
        .await
        .expect("pause push updates the agent");
    w.scope(json!({"paused":false})).await;
    tokio::time::timeout(PUSH_WAIT, w.wait_agent(None, "resume push makes the mirror agent ready again"))
        .await
        .expect("scope push restores the agent");

    let session = last.unwrap();
    w.scope(json!({"agents":[]})).await;
    w.status(&session, SessionStatus::Interrupted, PUSH_WAIT, "scope removal push interrupts the session").await;
    assert_eq!(w.agent_list().await, before);
    w.scope(json!({"agents":["mock"]})).await;
    tokio::time::timeout(PUSH_WAIT, w.wait_agent(None, "restoring the scope registers a ready mirror agent"))
        .await
        .expect("scope push restores the agent");
    w.send(&session, "restored", "hello after restoring the scope").await;
    w.status(&session, SessionStatus::Idle, WAIT, "the turn completes after restoring the scope").await;

    let _: Empty = w.target.call(&w.b, methods::MIRROR_UNLINK, json!({"node_id":w.node})).await.unwrap();
    w.status(&session, SessionStatus::Interrupted, WAIT, "unlink interrupts the previously idle session").await;
    assert_eq!(tool_count(&w.history(&session).await, "Write"), 1);
    let error = w
        .target
        .call::<Value>(
            &w.b,
            methods::SESSION_SEND,
            json!({
                "session_id":session.id,"message_id":"removed","content":"hello"
            }),
        )
        .await
        .unwrap_err();
    assert_eq!(error.stable_code(), Some(ErrorCode::AgentUnavailable));
    assert!(w.links().await.is_empty());
    assert_eq!(w.agent_list().await, before);
    assert!(w.a.ctx.peers.record(&id).is_some());
    let remote_runs: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM mirror_runs WHERE requester = ?")
        .bind(&id)
        .fetch_one(w.a.ctx.store.pool())
        .await
        .unwrap();
    assert_eq!(remote_runs, 0, "unlink best-effort forget succeeded while A was online");
    let event = tokio::time::timeout(
        PUSH_WAIT,
        w.b_web.next_note(|note| {
            note.method == methods::NODE_SECURITY_EVENT && note.params["kind"] == "mirror_target_unlinked"
        }),
    )
    .await
    .expect("B broadcasts mirror_target_unlinked after unlink");
    assert_eq!(event.params["device_id"], w.node);
    // unlink 只从 B 忘掉连接，保存的镜像身份仍可用来识别 A 上被吊销的设备。
    w.revoke().await;
    w.stop().await;
}

#[tokio::test]
async fn mirror_pairing_requires_an_identity_only_on_the_source_node() {
    let hub = TestHub::start().await;
    let a = TestDaemon::start_full(&[], false, Some(&hub.url())).await;
    let b = TestDaemon::start_full(&[], false, Some(&hub.url())).await;
    assert!(eventually(WAIT, || async { a.ctx.hub_state.get().connected }).await);
    assert!(a.ctx.identity.device_token().is_none());
    let mut source = a.local_cli_client();
    let error = source.call::<Value>(&a, methods::NODE_MIRROR_LINK_CODE, json!({})).await.unwrap_err();
    assert_eq!(error.stable_code(), Some(ErrorCode::Invalid));
    assert_eq!(error.data.unwrap().reason.as_deref(), Some("not_paired"));

    let _setup = account(&hub, &a, WAIT).await;
    let node = a.ctx.identity.device_id().unwrap();
    let code: NodeMirrorLinkCodeResult = source.call(&a, methods::NODE_MIRROR_LINK_CODE, json!({})).await.unwrap();
    assert!(eventually(WAIT, || async { b.ctx.hub_state.get().connected }).await);
    assert!(b.ctx.identity.device_token().is_none());
    let link: MirrorLink =
        b.local_cli_client().call(&b, methods::MIRROR_LINK, json!({"code":code.code,"node_id":node})).await.unwrap();
    assert_eq!(link.node_id, node);
    assert!(link.device_id.is_some());
    assert!(b.ctx.identity.device_token().is_none());
    b.shutdown().await;
    a.shutdown().await;
}

#[tokio::test]
async fn pairing_checks_node_codes_and_human_callers() {
    let mut w = World::start(false).await;
    let before = anycon_daemon::util::now_ms();
    let code = w.code().await;
    assert_eq!(code.code.len(), 19);
    assert!((before + 600_000..before + 610_000).contains(&code.expires_ms));
    let args = json!({"code":code.code,"node_id":w.node});
    let remote = w.b_web.call_raw(methods::MIRROR_LINK, args.clone()).await.unwrap_err();
    assert_eq!(remote.stable_code(), Some(ErrorCode::Forbidden));
    assert_eq!(remote.data.unwrap().reason.as_deref(), Some("owner_password_unset"));
    let mut twin = w.b.twin_device_client("test-twin", "twin").await;
    let mut mcp = w.b.client("mcp");
    let _: Value = mcp.call(&w.b, anycon_daemon::local_methods::SET_CLIENT, json!({"client":"mcp"})).await.unwrap();
    let mut mirror_device = w.b.mirror_device_client("test-mirror", "mirror").await;
    for client in [&mut twin, &mut mcp, &mut mirror_device] {
        for method in
            [methods::NODE_MIRROR_LINK_CODE, methods::MIRROR_LINK, methods::MIRROR_LINKS, methods::MIRROR_UNLINK]
        {
            let e = client.call::<Value>(&w.b, method, args.clone()).await.unwrap_err();
            assert_eq!(e.stable_code(), Some(ErrorCode::Forbidden), "{method}");
        }
    }

    let error = w
        .target
        .call::<Value>(
            &w.b,
            methods::MIRROR_LINK,
            json!({
                "code":code.code,"node_id":"wrong-node"
            }),
        )
        .await
        .unwrap_err();
    assert_eq!(error.data.unwrap().reason.as_deref(), Some("node_mismatch"));
    assert!(w.links().await.is_empty());
    assert!(HubState::load(&w.b.paths.mirror_dir(), &w.hub.url()).nodes.is_empty());
    assert!(!w.a.ctx.peers.list().iter().any(|device| device.kind == DeviceKind::Mirror));

    let replaced = w.code().await;
    let twin_code: NodeTwinLinkCodeResult = w.source.call(&w.a, methods::NODE_TWIN_LINK_CODE, json!({})).await.unwrap();
    let error = w
        .target
        .call::<Value>(
            &w.b,
            methods::MIRROR_LINK,
            json!({
                "code":replaced.code,"node_id":w.node
            }),
        )
        .await
        .unwrap_err();
    assert_eq!(error.stable_code(), Some(ErrorCode::NotFound));
    assert_eq!(error.data.unwrap().reason.as_deref(), Some("not_found"));
    let error = w
        .target
        .call::<Value>(
            &w.b,
            methods::MIRROR_LINK,
            json!({
                "code":"invalid","node_id":w.node
            }),
        )
        .await
        .unwrap_err();
    assert_eq!(error.stable_code(), Some(ErrorCode::Invalid));

    let cookie = w.hub.admin_cookie().await;
    let mut mirror = FakeWeb::connect_kind(
        &w.hub.url(),
        None,
        Some(&cookie),
        "wrong mirror",
        Keypair::generate(),
        None,
        DeviceKind::Mirror,
    )
    .await;
    tokio::time::timeout(PUSH_WAIT, mirror.pair_handshake(&twin_code.code))
        .await
        .expect("mirror joiner submits its kind using the twin code");
    assert!(
        anycon_daemon::testutil::eventually(WAIT, || async {
            w.a.ctx
                .peers
                .pair_failure(twin_code.expires_ms)
                .is_some_and(|failure| failure.reason.as_str() == "mirror_not_allowed")
        })
        .await,
        "A refuses a mirror device joining a twin code",
    );
    drop(mirror);
    let mirrored = w.code().await;
    let mut wrong =
        FakeWeb::connect(&w.hub.url(), None, Some(&w.hub.admin_cookie().await), "wrong", Keypair::generate()).await;
    tokio::time::timeout(PUSH_WAIT, wrong.pair_handshake(&mirrored.code))
        .await
        .expect("web joiner submits its kind using the mirror code");
    let audit = w.a.ctx.audit.query(None, None, 100).await;
    assert!(
        anycon_daemon::testutil::eventually(WAIT, || async {
            w.a.ctx
                .audit
                .query(None, None, 100)
                .await
                .iter()
                .any(|entry| entry.action == "pair.refused" && entry.detail["reason"] == "mirror_not_allowed")
        })
        .await,
        "A audits the web device refused by the mirror code. Earlier audit rows: {audit:?}"
    );
    w.stop().await;
}

#[tokio::test]
async fn tool_result_while_offline_is_replayed_on_attach() {
    let mut w = World::start(true).await;
    w.open().await;
    let s = w.session("default").await;
    w.send(&s, "write", r#"ws Write {"file_path":"offline-file","content":"offline"}"#).await;
    let permission = w.permission(&s, "Write is pending before disconnecting the proxy").await;
    w.proxy.as_ref().unwrap().pause(true);
    w.online(false, "the proxy disconnect takes the link offline").await;
    w.wait_agent(Some("host_offline"), "proxy disconnect marks the agent offline before approval").await;
    w.allow(&permission).await;
    w.target
        .wait_notification(WAIT, |note| {
            note.method == methods::SESSION_EVENT
                && note.params["session_id"] == s.id
                && note.params["event"]["type"] == "tool_result"
        })
        .await
        .expect("B recorded the result while offline");
    w.proxy.as_ref().unwrap().pause(false);
    w.online(true, "the mirror link reconnects through the restored proxy").await;
    w.status(&s, SessionStatus::Idle, WAIT, "attach replays the tool result and completes the turn").await;
    let history = w.history(&s).await;
    assert_eq!(tool_count(&history, "Write"), 1);
    assert_eq!(
        history.iter().filter(|e| matches!(e, Event::TurnDone { reason: TurnDoneReason::Completed, .. })).count(),
        1
    );
    assert_eq!(std::fs::read_to_string(w.b.workspace.join("project/offline-file")).unwrap(), "offline");
    w.stop().await;
}

#[tokio::test]
async fn offline_deadline_interrupts_and_same_run_resumes() {
    let mut w = World::start(true).await;
    w.open().await;
    w.b.set_mirror_link_grace(Duration::from_millis(250));
    let recorder = std::sync::Arc::new(Recorder::default());
    w.b.ctx.notifier.set_out(recorder.clone());
    let s = w.session("default").await;
    w.send(&s, "waiting", r#"ws Write {"file_path":"wait","content":"wait"}"#).await;
    w.permission(&s, "Write is pending before starting the ordinary offline deadline").await;
    let run = w.b.ctx.store.get_session(&s.id).await.unwrap().unwrap().agent_session_id.unwrap();
    w.proxy.as_ref().unwrap().pause(true);
    w.status(&s, SessionStatus::Interrupted, WAIT, "the ordinary offline deadline interrupts the waiting Write").await;
    assert!(w
        .history(&s)
        .await
        .iter()
        .any(|event| matches!(event, Event::Notice { code, .. } if code == "agent_disconnected")));
    assert!(!recorder.0.lock().unwrap().iter().any(|note| note.category == NotifyCategory::Error));
    w.proxy.as_ref().unwrap().pause(false);
    w.wait_agent(None, "agent is ready after the offline deadline and network recovery").await;
    w.send(&s, "resumed", "hello again").await;
    w.status(&s, SessionStatus::Idle, WAIT, "the next message resumes the run after the ordinary deadline").await;
    assert!(w.a.ctx.audit.query(None, None, 200).await.iter().any(|a| {
        a.action == methods::MIRROR_SPAWN && a.detail["resumed"] == true && a.target.as_deref() == Some(run.as_str())
    }));
    w.stop().await;
}

#[tokio::test]
async fn source_restart_preserves_resume_and_revocation_leaves_connection_offline() {
    let mut w = World::start(false).await;
    w.b.set_mirror_link_grace(Duration::from_secs(5 * 60));
    w.open().await;
    let hub = w.hub.store();
    let identity = HubState::load(&w.b.paths.mirror_dir(), &w.hub.url());
    let mirror = hub.get_device(&w.device()).await.unwrap().expect("hub enrolled the mirror device");
    let source = hub.get_device(&w.node).await.unwrap().expect("hub enrolled source A");
    assert_eq!(mirror.account_id, source.account_id, "hub can revoke devices from the same account");
    let s = w.session("default").await;
    w.send(&s, "first", "hello").await;
    w.status(&s, SessionStatus::Idle, WAIT, "the first turn completes before stopping A").await;
    let run = w.b.ctx.store.get_session(&s.id).await.unwrap().unwrap().agent_session_id.unwrap();
    w.a.stop().await;
    w.online(false, "stopping A takes the link offline").await;
    w.a.start_again().await;
    w.online(true, "the mirror link reconnects to A after restart").await;
    w.source = w.a.client("source");
    w.a_web.ik().await.expect("A setup device reconnects after restarting A");
    w.status(&s, SessionStatus::Interrupted, WAIT, "attach after restarting A interrupts the old handle").await;
    w.wait_agent(None, "agent is ready after A restarts").await;
    w.send(&s, "second", "hello again").await;
    w.status(&s, SessionStatus::Idle, WAIT, "the resumed turn completes after restarting A").await;
    assert!(w.a.ctx.audit.query(None, None, 200).await.iter().any(|a| {
        a.action == methods::MIRROR_SPAWN && a.detail["resumed"] == true && a.target.as_deref() == Some(run.as_str())
    }));
    w.send(&s, "revoked", r#"ws Write {"file_path":"revoked-file","content":"blocked"}"#).await;
    let pending = w.permission(&s, "Write is pending before A revokes the mirror device").await;
    w.revoke().await;
    // 从明确吊销到会话终态，不经过上面特意调长的普通断线等待。
    w.status(&s, SessionStatus::Interrupted, PUSH_WAIT, "hub revocation interrupts the active turn").await;
    assert!(w
        .history(&s)
        .await
        .iter()
        .any(|event| matches!(event, Event::Notice { code, .. } if code == "agent_unavailable")));
    w.online(false, "device revocation leaves the link offline").await;
    w.wait_agent(Some("link_revoked"), "revocation marks the agent's link as revoked").await;
    let token_hash = anycon_hub::util::hash_token(identity.token.as_deref().expect("mirror device has a hub token"));
    let revoked = hub
        .find_device_by_token_hash(&token_hash, anycon_hub::util::now_ms())
        .await
        .unwrap()
        .expect("hub still recognizes the revoked token on reconnect");
    assert!(revoked.revoked_at_ms.is_some());
    assert!(
        w.history(&s).await.iter().any(|event| {
            matches!(event, Event::PermissionResolved { request_id, by_device, .. }
            if request_id == &pending.request_id && by_device == "daemon")
        }),
        "revocation withdraws the unanswered approval"
    );
    assert!(!w
        .b
        .ctx
        .audit
        .query(None, None, 100)
        .await
        .iter()
        .any(|row| { row.target.as_deref() == Some(&s.id) && row.action.starts_with("mirror.tool") }));
    assert_eq!(w.links().await.len(), 1);
    assert!(!w.b.workspace.join("project/revoked-file").exists());
    w.stop().await;
}

#[tokio::test]
async fn startup_registers_cached_agents_before_the_connection_can_recover() {
    let mut w = World::start(true).await;
    w.open().await;
    let id = w.device();
    w.proxy.as_ref().unwrap().pause(true);
    w.online(false, "the link goes offline before restarting B").await;
    w.b.restart().await;
    w.target = w.b.client("target");
    let links = w.links().await;
    assert_eq!(links.len(), 1);
    assert!(!links[0].online);
    assert_eq!(links[0].device_id.as_ref(), Some(&id));
    assert_eq!(links[0].status.as_ref().unwrap().agents[0].id, "mock");
    assert_eq!(w.device(), id);
    w.wait_agent(Some("host_offline"), "B startup registers the cached agent as offline").await;
    w.proxy.as_ref().unwrap().pause(false);
    w.wait_agent(None, "cached agent becomes ready when the network returns").await;
    w.stop().await;
}

async fn assert_refusal(w: &mut World, session: &SessionSummary, problem: &str, action: &str) {
    let note = w
        .target
        .wait_notification(WAIT, |n| {
            n.method == methods::SESSION_EVENT
                && n.params["session_id"] == session.id
                && n.params["event"]["type"] == "error"
        })
        .await
        .expect("the refusal is reported as a session error");
    let event = serde_json::from_value::<SessionEvent>(note.params).unwrap();
    let Event::Error { code, message, recoverable, .. } = event.event else { panic!("expected a session error") };
    assert_eq!(code, "agent_request_rejected");
    assert!(message.contains(problem) && message.contains(action), "{message}");
    assert!(recoverable);
    w.target
        .wait_notification(WAIT, |n| {
            n.method == methods::SESSION_EVENT
                && n.params["session_id"] == session.id
                && n.params["event"]["type"] == "turn_done"
                && n.params["event"]["reason"] == "error"
        })
        .await
        .expect("the rejected message ended before retrying");
}

async fn assert_refusal_status_read(w: &mut World, reads: usize, remaining: impl Fn(&MirrorStatus) -> u32) {
    // mirror.links 只读缓存。额度和名额的变化没有状态推送。
    tokio::time::timeout(PUSH_WAIT, async {
        loop {
            if w.links().await[0].status.as_ref().is_some_and(|status| remaining(status) == 0) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the refusal refreshes the cached status");
    assert_eq!(w.a.mirror_status_reads(&w.device()), reads + 1);
}

#[tokio::test]
async fn capacity_refusal_explains_how_to_free_a_slot_and_refreshes_status() {
    let mut w = World::start(false).await;
    w.b.set_mirror_status_timing(Duration::from_secs(3600), Duration::from_secs(3600));
    w.open().await;
    let first = w.session("default").await;
    w.send_completed(&first, "first").await;
    let second = w.session("default").await;
    w.send_completed(&second, "second").await;
    let third = w.session("default").await;
    assert_eq!(w.links().await[0].status.as_ref().unwrap().remaining_runs, 2);
    let reads = w.a.mirror_status_reads(&w.device());
    w.send(&third, "third", "hello").await;
    assert_refusal(&mut w, &third, "no free session slot", "Restart agent").await;
    assert_refusal_status_read(&mut w, reads, |status| status.remaining_runs).await;

    let _: Empty = w.target.call(&w.b, methods::SESSION_RESTART, json!({"session_id":first.id})).await.unwrap();
    w.send_completed(&third, "retry").await;
    w.stop().await;
}

#[tokio::test]
async fn budget_refusal_on_send_explains_the_daily_allowance_and_refreshes_status() {
    let mut w = World::start(false).await;
    w.b.set_mirror_status_timing(Duration::from_secs(3600), Duration::from_secs(3600));
    w.link().await;
    w.scope(json!({"agents":["mock"],"daily_turns":1})).await;
    w.wait_agent(None, "the agent is available with one message per day").await;
    let session = w.session("default").await;
    w.send_completed(&session, "first").await;

    assert_eq!(w.links().await[0].status.as_ref().unwrap().remaining_turns, 1);
    let reads = w.a.mirror_status_reads(&w.device());
    w.send(&session, "second", "hello again").await;
    assert_refusal(&mut w, &session, "today's message allowance", "Try again tomorrow").await;
    assert_refusal_status_read(&mut w, reads, |status| status.remaining_turns).await;
    w.stop().await;
}

#[tokio::test]
async fn mirror_status_reads_are_driven_by_push_and_refresh_without_budget_churn() {
    let mut w = World::start(false).await;
    w.b.set_mirror_status_timing(Duration::from_secs(3600), Duration::from_secs(1));
    w.link().await;
    w.scope(json!({"agents":["mock"],"daily_turns":10})).await;
    w.wait_agent(None, "scope push makes the budget-test agent ready").await;
    w.b.wait_for_mirror_link_update().await;
    let id = w.device();
    assert_eq!(w.links().await[0].status.as_ref().unwrap().remaining_turns, 10);

    let mut changes = w.b.client("mirror-observer");
    let reads = w.a.mirror_status_reads(&id);
    assert!(reads >= 2, "link and scope each caused a status read");
    assert!(
        changes.wait_notification(Duration::from_secs(3), |n| n.method == methods::MIRROR_CHANGED).await.is_none(),
        "idle connection has no mirror.changed broadcasts"
    );
    assert_eq!(w.a.mirror_status_reads(&id), reads, "idle connection made no status requests");

    let _: AgentListResult = w.target.call(&w.b, methods::AGENT_LIST, json!({"refresh":true})).await.unwrap();
    assert_eq!(w.a.mirror_status_reads(&id), reads + 1, "explicit stale probe fetched status");
    let before = w.agent_list().await.agents.into_iter().find(|agent| agent.id == w.agent()).unwrap();
    let session = w.session("bypass").await;
    w.send(&session, "budget", "hello").await;
    w.target
        .wait_notification(WAIT, |n| {
            n.method == methods::SESSION_EVENT
                && n.params["session_id"] == session.id
                && n.params["event"]["type"] == "turn_done"
        })
        .await
        .expect("the mirror turn completed");
    w.status(&session, SessionStatus::Idle, WAIT, "budget-test turn becomes idle after turn_done").await;
    assert_eq!(w.a.mirror_status_reads(&id), reads + 1, "spawn and send did not invalidate status");

    // 修改额度会产生一次范围失效通知，并让 B 顺带读到刚消费的轮数。
    w.scope(json!({"daily_turns":9})).await;
    assert!(
        eventually(PUSH_WAIT, || async {
            let status: Option<String> = sqlx::query_scalar("SELECT status FROM mirror_links WHERE node_id=?")
                .bind(&w.node)
                .fetch_one(w.b.ctx.store.pool())
                .await
                .unwrap();
            status.and_then(|s| serde_json::from_str::<MirrorStatus>(&s).ok()).is_some_and(|s| s.remaining_turns == 8)
        })
        .await,
        "B persisted the new budget and the used turn"
    );
    w.b.wait_for_mirror_link_update().await;
    assert_eq!(w.a.mirror_status_reads(&id), reads + 2);
    assert_eq!(
        w.agent_list().await.agents.into_iter().find(|agent| agent.id == w.agent()).unwrap().probed_at_ms,
        before.probed_at_ms,
        "a budget-only refresh did not reprobe",
    );
    // 同一通知出口上的标记给观察者一个确定的边界。
    w.b.ctx.clients.broadcast(methods::MIRROR_CHANGED, json!({"marker":"after_budget_update"}));
    let next = changes
        .wait_notification(PUSH_WAIT, |n| n.method == methods::MIRROR_CHANGED)
        .await
        .expect("observer gets the marker after the budget-only refresh");
    assert_eq!(next.params, json!({"marker":"after_budget_update"}));

    // A 改 agent 元数据只发失效通知，B 应主动重读并发布更新。
    w.scope(json!({"agents":["mock","fake"]})).await;
    let fake_id = format!("fake@{}", w.node);
    let initial = w.a.ctx.agents.info("fake").unwrap().version.clone();
    let fake = tokio::time::timeout(
        PUSH_WAIT,
        w.wait_agent_where("initial source fake agent was registered", |agent| {
            agent.id == fake_id && agent.status == AgentStatus::Ready
        }),
    )
    .await
    .expect("initial source fake agent was registered");
    assert_eq!(fake.version, initial);
    w.b.wait_for_mirror_link_update().await;
    assert_ne!(fake.version.as_deref(), Some("99.1"));
    w.a.fake.set_version("99.1");
    let _: AgentListResult = w.source.call(&w.a, methods::AGENT_LIST, json!({"refresh":true})).await.unwrap();
    tokio::time::timeout(
        PUSH_WAIT,
        w.wait_agent_where("A agent changes invalidate mirror status", |agent| {
            agent.id == fake_id && agent.version.as_deref() == Some("99.1")
        }),
    )
    .await
    .expect("A agent changes invalidate mirror status");
    w.stop().await;
}

async fn replaced_code_is_gone(probe: &mut FakeWeb, code: &str, step: &str) {
    let match_id = derive_pair_secrets(code).unwrap().match_id.clone();
    probe.send_control(Control::PairJoin { match_id }).await;
    let result = tokio::time::timeout(
        PUSH_WAIT,
        probe.wait_control(|c| matches!(c, Control::PairMatched { .. } | Control::PairFailed { .. })),
    )
    .await
    .expect(step);
    assert!(matches!(result, Control::PairFailed { reason: PairFailReason::NotFound }), "{step}: {result:?}");
}

#[tokio::test]
async fn mirror_short_codes_replace_each_other_and_share_the_pairing_slot() {
    let mut w = World::start(false).await;
    let cookie = w.hub.admin_cookie().await;
    let mut probe = FakeWeb::connect_kind(
        &w.hub.url(),
        None,
        Some(&cookie),
        "Mirror",
        Keypair::generate(),
        None,
        DeviceKind::Mirror,
    )
    .await;
    let first = w.code().await;
    let second = w.code().await;
    assert_ne!(first.code, second.code);
    replaced_code_is_gone(&mut probe, &first.code, "the second mirror code invalidates the first mirror code").await;

    let ordinary: NodePairBeginResult = w.source.call(&w.a, methods::NODE_PAIR_BEGIN, json!({})).await.unwrap();
    replaced_code_is_gone(&mut probe, &second.code, "the ordinary code invalidates the second mirror code").await;
    let mirror = w.code().await;
    replaced_code_is_gone(&mut probe, &ordinary.code, "a new mirror code invalidates the ordinary code").await;

    let twin: NodeTwinLinkCodeResult = w.source.call(&w.a, methods::NODE_TWIN_LINK_CODE, json!({})).await.unwrap();
    replaced_code_is_gone(&mut probe, &mirror.code, "the twin code invalidates the mirror code").await;
    let mirror = w.code().await;
    replaced_code_is_gone(&mut probe, &twin.code, "the last mirror code invalidates the twin code").await;

    tokio::time::timeout(WAIT, probe.pair(&mirror.code)).await.expect("the last mirror code pairs");
    assert_eq!(w.a.ctx.peers.record(&probe.device_id).unwrap().kind, DeviceKind::Mirror);
    w.stop().await;
}

#[tokio::test]
async fn mirror_short_code_rejects_non_mirror_joiners() {
    let mut w = World::start(false).await;
    let cookie = w.hub.admin_cookie().await;
    for kind in [DeviceKind::Web, DeviceKind::Twin] {
        let code = w.code().await;
        let mut probe = FakeWeb::connect_kind(
            &w.hub.url(),
            None,
            Some(&cookie),
            "Wrong device kind",
            Keypair::generate(),
            None,
            kind,
        )
        .await;
        tokio::time::timeout(PUSH_WAIT, probe.pair_handshake(&code.code))
            .await
            .unwrap_or_else(|_| panic!("{kind:?} joiner submits its kind using the mirror code"));
        assert!(
            eventually(PUSH_WAIT, || async {
                let mut poll = w.a.client("pair outcome");
                let result: Value = poll
                    .call(&w.a, anycon_daemon::local_methods::PAIR_OUTCOME, json!({"expires_at_ms":code.expires_ms}))
                    .await
                    .unwrap();
                result["failed"]["reason"] == "mirror_not_allowed"
            })
            .await,
            "{kind:?} was refused"
        );
        assert_eq!(w.a.ctx.peers.list().len(), 1, "only the setup device remains");
    }
    w.stop().await;
}

fn reload_switch(td: &TestDaemon, key: &str, value: &str) {
    anycon_daemon::config::set_value(&td.paths, key, value).unwrap();
    td.ctx.config.reload().unwrap();
}

fn assert_link_error(error: RpcError, reason: &str) {
    assert_eq!(error.stable_code(), Some(ErrorCode::Forbidden));
    assert_eq!(error.data.unwrap().reason.as_deref(), Some(reason));
}

async fn mirror_run(w: &World) -> String {
    sqlx::query_scalar("SELECT run_id FROM mirror_runs")
        .fetch_one(w.a.ctx.store.pool())
        .await
        .expect("A stored the run id")
}

async fn assert_resumed(w: &World, run: &str) {
    assert_eq!(mirror_run(w).await, run, "A uses the original run id");
    assert!(
        w.a.ctx.audit.query(None, None, 100).await.iter().any(|entry| {
            entry.action == methods::MIRROR_SPAWN
                && entry.target.as_deref() == Some(run)
                && entry.detail["resumed"] == true
        }),
        "A resumes the original agent process state"
    );
}

#[tokio::test]
async fn source_switch_disconnects_rejects_handshakes_and_resumes_the_same_run() {
    let mut w = World::start(false).await;
    w.b.set_mirror_handshake_timeout(Duration::from_millis(500));
    w.b.set_mirror_link_grace(Duration::from_secs(4));
    w.open().await;
    let session = w.session("default").await;
    w.send(&session, "before-source-off", r#"ws Write {"file_path":"before","content":"blocked"}"#).await;
    w.permission(&session, "B is waiting for a write approval before A disables source").await;
    let run = mirror_run(&w).await;
    let unused = w.code().await;
    let device = w.device();
    let connected = w.a.ctx.peers.online_count();

    reload_switch(&w.a, "mirror.source", "false");
    let info: NodeInfo = w.source.call(&w.a, methods::NODE_INFO, json!({})).await.unwrap();
    assert!(!info.mirror_source && info.mirror_target && info.capabilities.mirror_source);
    let error = w.source.call::<Value>(&w.a, methods::NODE_MIRROR_LINK_CODE, json!({})).await.unwrap_err();
    assert_link_error(error, "source_off");
    w.online(false, "A resets the mirror transport when source is disabled").await;
    assert!(
        eventually(WAIT, || async {
            w.a.ctx.peers.online_count() < connected
                && w.a.ctx.peers.pair_failure(unused.expires_ms).is_some()
                && w.a.mirror_outbox_stats(&run).is_none()
        })
        .await,
        "A drops the mirror transport, invalidates the unused code, and finishes shutting down the run"
    );
    w.wait_agent(Some("host_offline"), "B reports host_offline after the transport resets").await;
    w.status(&session, SessionStatus::Interrupted, WAIT, "the ordinary offline deadline interrupts B's active turn")
        .await;
    assert!(w
        .history(&session)
        .await
        .iter()
        .any(|event| matches!(event, Event::Notice { code, .. } if code == "agent_disconnected")));
    assert_eq!(w.a.ctx.peers.record(&device).unwrap().kind, DeviceKind::Mirror);
    let scope: MirrorScopeGetResult =
        w.source.call(&w.a, methods::MIRROR_SCOPE_GET, json!({"requester":device})).await.unwrap();
    assert_eq!(scope.scope.agents, ["mock"]);
    assert_eq!(mirror_run(&w).await, run);

    reload_switch(&w.a, "mirror.source", "true");
    w.online(true, "the same mirror device handshakes successfully after A reopens source").await;
    w.wait_agent(None, "B rereads status and restores A's agent after reconnecting").await;
    w.send(&session, "after-source-on", "hello after source reopened").await;
    w.status(&session, SessionStatus::Idle, WAIT, "the resumed turn completes after A reopens source").await;
    assert_resumed(&w, &run).await;
    assert!(!w.b.workspace.join("project/before").exists());
    w.stop().await;
}

#[tokio::test]
async fn target_switch_withdraws_approval_and_resumes_without_reconnecting() {
    let mut w = World::start(false).await;
    w.open().await;
    let session = w.session("default").await;
    w.send(&session, "before-target-off", r#"ws Write {"file_path":"blocked","content":"blocked"}"#).await;
    let permission = w.permission(&session, "B receives the write approval before disabling target").await;
    let run = mirror_run(&w).await;

    reload_switch(&w.b, "mirror.target", "false");
    let info: NodeInfo = w.target.call(&w.b, methods::NODE_INFO, json!({})).await.unwrap();
    assert!(info.mirror_source && !info.mirror_target && info.capabilities.mirror_target);
    w.wait_agent(Some("target_off"), "agent.list reports target_off immediately after reload").await;
    w.target
        .wait_notification(WAIT, |note| {
            note.method == methods::PERMISSION_RESOLVED && note.params["request_id"] == permission.request_id
        })
        .await
        .expect("B withdraws the pending write approval");
    w.status(&session, SessionStatus::Interrupted, WAIT, "B interrupts the session after withdrawing approval").await;
    assert!(w
        .history(&session)
        .await
        .iter()
        .any(|event| matches!(event, Event::Notice { code, .. } if code == "agent_unavailable")));
    assert!(w.links().await[0].online, "the transport remains available while target is off");
    assert!(!w.b.workspace.join("project/blocked").exists());
    let error = w
        .target
        .call::<Value>(&w.b, methods::MIRROR_LINK, json!({"code":"unused","node_id":w.node}))
        .await
        .unwrap_err();
    assert_link_error(error, "target_off");

    reload_switch(&w.b, "mirror.target", "true");
    w.wait_agent(None, "B reprobes the mirror agent after reopening target").await;
    w.send(&session, "after-target-on", "hello after target reopened").await;
    w.status(&session, SessionStatus::Idle, WAIT, "the resumed turn completes with target back on").await;
    assert_resumed(&w, &run).await;
    w.stop().await;
}

#[tokio::test]
async fn hub_link_pairs_only_after_owner_confirmation() {
    let mut w = World::start(false).await;
    let code = w.code().await;
    let args = json!({"code":code.code,"node_id":w.node});
    let password = "local owner passphrase";
    let _: Empty = w.target.call(&w.b, methods::NODE_SET_ENROLL_PASSWORD, json!({"password":password})).await.unwrap();
    let error = w.b_web.call_raw(methods::MIRROR_LINK, args.clone()).await.unwrap_err();
    assert_link_error(error, "owner_required");
    assert!(w.links().await.is_empty());
    assert!(!w.a.ctx.peers.list().iter().any(|peer| peer.kind == DeviceKind::Mirror));

    let mut confirmed = args;
    confirmed["confirm"] = json!(password);
    let paired = tokio::time::timeout(WAIT, w.b_web.call_raw(methods::MIRROR_LINK, confirmed))
        .await
        .expect("B pairs over the hub after validating its local password")
        .unwrap();
    let link: MirrorLink = serde_json::from_value(paired).unwrap();
    assert_eq!(link.node_id, w.node);
    assert_eq!(w.a.ctx.peers.record(&w.device()).unwrap().kind, DeviceKind::Mirror);
    w.stop().await;
}

fn mode_ids(agent: &AgentInfo) -> Vec<&str> {
    agent.modes.iter().map(|m| m.id.as_str()).collect()
}

async fn trust_event(web: &mut FakeWeb, kind: &str) -> Value {
    tokio::time::timeout(
        PUSH_WAIT,
        web.next_note(|note| note.method == methods::NODE_SECURITY_EVENT && note.params["kind"] == kind),
    )
    .await
    .unwrap_or_else(|_| panic!("setup device receives {kind}"))
    .params
}

async fn trust_audit(td: &TestDaemon) -> Vec<(Option<String>, Value)> {
    let rows = td.ctx.audit.query(None, None, 200).await;
    rows.iter().filter(|row| row.action == "mirror.trust").map(|row| (row.target.clone(), row.detail.clone())).collect()
}

#[tokio::test]
async fn link_set_turns_the_reviewer_trust_on_and_off_under_the_owner_rules() {
    let mut w = World::start(false).await;
    w.open().await;
    let node = w.node.clone();
    let set = |on: bool| json!({"node_id": node, "trust_reviewer": on});
    let base = ["default", "accept_edits", "bypass"];
    assert_eq!(mode_ids(&w.wait_agent(None, "agent is ready").await), base);
    assert!(!w.links().await[0].trust_reviewer);

    // 谁都不能调：twin 设备、mirror 设备、自报 mcp 的连接
    let mut twin = w.b.twin_device_client("test-twin", "twin").await;
    let mut mcp = w.b.client("mcp");
    let _: Value = mcp.call(&w.b, anycon_daemon::local_methods::SET_CLIENT, json!({"client":"mcp"})).await.unwrap();
    let mut mirror_device = w.b.mirror_device_client("test-mirror", "mirror").await;
    for client in [&mut twin, &mut mcp, &mut mirror_device] {
        let e = client.call::<Value>(&w.b, methods::MIRROR_LINK_SET, set(true)).await.unwrap_err();
        assert_eq!(e.stable_code(), Some(ErrorCode::Forbidden));
    }
    // 没有这条连接
    let e = w
        .target
        .call::<Value>(&w.b, methods::MIRROR_LINK_SET, json!({"node_id":"nobody","trust_reviewer":false}))
        .await
        .unwrap_err();
    assert_eq!(e.stable_code(), Some(ErrorCode::NotFound));
    // 没设过节点口令：只能在本机上打开
    let e = w.b_web.call_raw(methods::MIRROR_LINK_SET, set(true)).await.unwrap_err();
    assert_link_error(e, "owner_password_unset");
    assert!(!w.links().await[0].trust_reviewer);

    let password = "local owner passphrase";
    let _: Empty = w.target.call(&w.b, methods::NODE_SET_ENROLL_PASSWORD, json!({"password":password})).await.unwrap();
    let e = w.b_web.call_raw(methods::MIRROR_LINK_SET, set(true)).await.unwrap_err();
    assert_link_error(e, "owner_required");
    let mut wrong = set(true);
    wrong["confirm"] = json!("not the passphrase");
    let e = w.b_web.call_raw(methods::MIRROR_LINK_SET, wrong).await.unwrap_err();
    assert_eq!(e.stable_code(), Some(ErrorCode::Forbidden));
    let audit = w.b.ctx.audit.query(None, None, 200).await;
    assert!(audit.iter().any(|row| row.action == "mirror.owner_rejected"));
    assert!(!format!("{audit:?}").contains("not the passphrase"));
    assert!(trust_audit(&w.b).await.is_empty() && !w.links().await[0].trust_reviewer);

    // 带口令经 hub 打开
    let mut confirmed = set(true);
    confirmed["confirm"] = json!(password);
    let raw = w.b_web.call_raw(methods::MIRROR_LINK_SET, confirmed).await.unwrap();
    Schemas::load().check("MirrorLink", &raw, methods::MIRROR_LINK_SET);
    let link: MirrorLink = serde_json::from_value(raw).unwrap();
    assert!(link.trust_reviewer && link.node_id == w.node);
    assert!(w.links().await[0].trust_reviewer);
    let event = trust_event(&mut w.b_web, "mirror_target_trust_on").await;
    assert_eq!(event["by_device"], json!(w.b_web.device_id));
    assert_eq!(event["device_id"], json!(w.node));
    w.target.wait_notification(WAIT, |n| n.method == methods::MIRROR_CHANGED).await.expect("mirror.changed");
    let agent = w.wait_agent_where("auto is listed once trust is on", |a| mode_ids(a).contains(&"auto")).await;
    assert_eq!(mode_ids(&agent), ["default", "accept_edits", "auto", "bypass"]);
    assert_eq!(trust_audit(&w.b).await, [(Some(w.node.clone()), json!({"node": w.node, "on": true}))]);
    assert!(!format!("{:?}", w.b.ctx.audit.query(None, None, 200).await).contains(password));

    // 值没变是空操作：不要口令，不审计，不发事件
    let again = w.b_web.call_raw(methods::MIRROR_LINK_SET, set(true)).await.unwrap();
    assert!(serde_json::from_value::<MirrorLink>(again).unwrap().trust_reviewer);
    assert_eq!(trust_audit(&w.b).await.len(), 1);

    // 关掉不用确认
    let raw = w.b_web.call_raw(methods::MIRROR_LINK_SET, set(false)).await.unwrap();
    assert!(!serde_json::from_value::<MirrorLink>(raw).unwrap().trust_reviewer);
    let event = trust_event(&mut w.b_web, "mirror_target_trust_off").await;
    assert_eq!(event["by_device"], json!(w.b_web.device_id));
    w.wait_agent_where("auto disappears once trust is off", |a| !mode_ids(a).contains(&"auto")).await;
    let rows = trust_audit(&w.b).await;
    assert_eq!(rows.len(), 2);
    assert!(rows.iter().any(|row| row.1 == json!({"node": w.node, "on": false})));

    // 本机 socket 上打开不用口令；A 的审查器声明消失时 auto 跟着消失
    let local: MirrorLink = w.target.call(&w.b, methods::MIRROR_LINK_SET, set(true)).await.unwrap();
    assert!(local.trust_reviewer);
    let event = trust_event(&mut w.b_web, "mirror_target_trust_on").await;
    assert_eq!(event["by_device"], json!("dev-target"), "the acting local client is named");
    w.wait_agent_where("auto is listed again", |a| mode_ids(a).contains(&"auto")).await;

    // [mirror] target 关着：打开被拒，关掉照常可用，auto 不列
    reload_switch(&w.b, "mirror.target", "false");
    w.wait_agent(Some("target_off"), "target off").await;
    assert!(!mode_ids(&w.agent_list().await.agents.into_iter().find(|a| a.id == w.agent()).unwrap()).contains(&"auto"));
    let off: MirrorLink = w.target.call(&w.b, methods::MIRROR_LINK_SET, set(false)).await.unwrap();
    assert!(!off.trust_reviewer);
    let e = w.target.call::<Value>(&w.b, methods::MIRROR_LINK_SET, set(true)).await.unwrap_err();
    assert_link_error(e, "target_off");
    reload_switch(&w.b, "mirror.target", "true");
    w.wait_agent(None, "target back on").await;

    // 忘掉连接再建立，信任回到关
    let on: MirrorLink = w.target.call(&w.b, methods::MIRROR_LINK_SET, set(true)).await.unwrap();
    assert!(on.trust_reviewer);
    let _: Empty = w.target.call(&w.b, methods::MIRROR_UNLINK, json!({"node_id":w.node})).await.unwrap();
    let relinked = w.link().await;
    assert!(!relinked.trust_reviewer);
    assert!(!w.links().await[0].trust_reviewer);
    w.stop().await;
}

/// 在 B 的库里让写 `mirror_links` 的语句失败。
async fn fail_link_writes(w: &World) {
    sqlx::query("CREATE TRIGGER fail_link_write BEFORE UPDATE ON mirror_links BEGIN SELECT RAISE(ABORT, 'disk'); END")
        .execute(w.b.ctx.store.pool())
        .await
        .unwrap();
}

async fn trust_on_and_listed(w: &mut World) {
    let _: MirrorLink = w
        .target
        .call(&w.b, methods::MIRROR_LINK_SET, json!({"node_id": w.node, "trust_reviewer": true}))
        .await
        .unwrap();
    w.wait_agent_where("auto is listed once trust is on", |a| mode_ids(a).contains(&"auto")).await;
}

#[tokio::test]
async fn re_pairing_with_a_changed_fingerprint_clears_the_trust_on_the_live_connection() {
    let mut w = World::start(false).await;
    w.open().await;
    trust_on_and_listed(&mut w).await;
    // 对方的密钥指纹和库里记的不一样，等价于对端换了身份
    sqlx::query("UPDATE mirror_links SET fingerprint = 'changed-identity' WHERE node_id = ?")
        .bind(&w.node)
        .execute(w.b.ctx.store.pool())
        .await
        .unwrap();
    let relinked = w.link().await;
    assert!(!relinked.trust_reviewer);
    assert!(!w.links().await[0].trust_reviewer);
    w.b.ctx.agents.probe(&w.agent(), true).await;
    let agent = w.agent_list().await.agents.into_iter().find(|a| a.id == w.agent()).unwrap();
    assert!(!mode_ids(&agent).contains(&"auto"), "the connection no longer trusts the reviewer");
    w.stop().await;
}

#[tokio::test]
async fn turning_trust_off_again_after_a_failed_write_repairs_the_stored_row() {
    let mut w = World::start(false).await;
    w.open().await;
    trust_on_and_listed(&mut w).await;
    let node = w.node.clone();
    let set_off = || json!({"node_id": node, "trust_reviewer": false});
    let stored = |w: &World| {
        let pool = w.b.ctx.store.pool().clone();
        let node = node.clone();
        async move {
            sqlx::query_scalar::<_, bool>("SELECT trust_reviewer FROM mirror_links WHERE node_id = ?")
                .bind(node)
                .fetch_one(&pool)
                .await
                .unwrap()
        }
    };
    assert!(stored(&w).await);
    fail_link_writes(&w).await;
    let error = w.target.call::<Value>(&w.b, methods::MIRROR_LINK_SET, set_off()).await.unwrap_err();
    assert_ne!(error.stable_code(), None);
    w.b.ctx.agents.probe(&w.agent(), true).await;
    let agent = w.agent_list().await.agents.into_iter().find(|a| a.id == w.agent()).unwrap();
    assert!(!mode_ids(&agent).contains(&"auto"), "memory is already off after the failed write");
    assert!(stored(&w).await, "the row is still on because the write failed");

    sqlx::query("DROP TRIGGER fail_link_write").execute(w.b.ctx.store.pool()).await.unwrap();
    let off: MirrorLink = w.target.call(&w.b, methods::MIRROR_LINK_SET, set_off()).await.unwrap();
    assert!(!off.trust_reviewer);
    assert!(!stored(&w).await, "the retry writes the row even though memory was already off");
    // 重启或同一密钥重新配对时内存从行里取值：行是关的，信任就是关的
    assert!(!w.links().await[0].trust_reviewer);
    w.stop().await;
}

#[tokio::test]
async fn a_failed_store_write_after_re_pairing_leaves_the_connection_untrusting() {
    let mut w = World::start(false).await;
    w.open().await;
    trust_on_and_listed(&mut w).await;
    fail_link_writes(&w).await;
    let code = w.code().await;
    let error = w
        .target
        .call::<Value>(&w.b, methods::MIRROR_LINK, json!({"code": code.code, "node_id": w.node}))
        .await
        .unwrap_err();
    assert_ne!(error.stable_code(), None);
    w.b.ctx.agents.probe(&w.agent(), true).await;
    let agent = w.agent_list().await.agents.into_iter().find(|a| a.id == w.agent()).unwrap();
    assert!(!mode_ids(&agent).contains(&"auto"), "an uncertain store state means no trust");
    w.stop().await;
}
