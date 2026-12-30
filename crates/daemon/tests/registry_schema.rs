//! 守护测试：遍历 `methods::REGISTRY`，对每个请求方法用最小合法参数调用一次，把 daemon 的**实际响应**
//! 用 `schema/protocol.json` 里对应 `result` 类型的 JSON Schema 校验；daemon 实际发出的通知也按 `params` 类型校验。
//!
//! 注册表（`crates/protocol`）和实现之间以前漂移过：类型名对得上、字段对不上，TS / Python 按注册表生成的类型就是错的。
//! 这条测试让它再漂移时立刻红。
//!
//! **不能在这里调用的方法**列在 [`NOT_CALLED`]，每一项写明原因和别处的覆盖；清单本身也受检查（不能有注册表里没有的名字，
//! 也不能漏掉没调用又没列出的方法）。

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use anycon_agent_api::AgentEvent;
use anycon_daemon::judge::{JudgeReply, Usage};
use anycon_daemon::rpc::local_methods;
use anycon_daemon::testutil::{FakeHubLink, FakeJudgeBackend, TestClient, TestDaemon};
use anycon_protocol::methods::{self, Direction, REGISTRY};
use anycon_protocol::{
    DeviceKind, EnrollFrame, EnrollHint, EnrollMethod, ErrorCode, Event, NativeSession, SessionEvent, TaskKind,
    TaskStatus, ToolCategory,
};
use jsonschema::Validator;
use serde_json::{json, Value};

mod common;
use common::Schemas;

const T: Duration = Duration::from_secs(10);

/// 没有在这里调用的请求方法，以及为什么。
const NOT_CALLED: &[(&str, &str)] = &[
    (methods::NODE_MIRROR_LINK_CODE, "the network result is covered by tests/mirror_link.rs"),
    (methods::MIRROR_STATUS, "validated with the mock adapter in mirror_requests_and_notifications_match_the_schema"),
    (methods::MIRROR_SPAWN, "validated with the mock adapter in mirror_requests_and_notifications_match_the_schema"),
    (methods::MIRROR_SEND, "validated with the mock adapter in mirror_requests_and_notifications_match_the_schema"),
    (methods::MIRROR_RESPOND, "validated with the mock adapter in mirror_requests_and_notifications_match_the_schema"),
    (methods::MIRROR_CANCEL, "validated with the mock adapter in mirror_requests_and_notifications_match_the_schema"),
    (methods::MIRROR_SET_SETTINGS, "validated with the mock adapter in mirror_requests_and_notifications_match_the_schema"),
    (methods::MIRROR_SHUTDOWN, "validated with the mock adapter in mirror_requests_and_notifications_match_the_schema"),
    (methods::MIRROR_FORGET, "validated with the mock adapter in mirror_requests_and_notifications_match_the_schema"),
    (methods::MIRROR_ATTACH, "validated with the mock adapter in mirror_requests_and_notifications_match_the_schema"),
    (methods::MIRROR_ACK, "validated with the mock adapter in mirror_requests_and_notifications_match_the_schema"),
    (methods::MIRROR_TOOL_LIST, "validated on a local caller in mirror_requests_and_notifications_match_the_schema"),
    (methods::MIRROR_TOOL_CALL, "validated on a local caller in mirror_requests_and_notifications_match_the_schema"),
    (methods::MIRROR_TOOL_CANCEL, "validated on a local caller in mirror_requests_and_notifications_match_the_schema"),
    (methods::MIRROR_RESULT, "validated with the mock adapter in mirror_requests_and_notifications_match_the_schema"),
    (methods::MIRROR_SCOPE_GET, "validated with the mock adapter in mirror_requests_and_notifications_match_the_schema"),
    (methods::MIRROR_SCOPE_SET, "validated with the mock adapter in mirror_requests_and_notifications_match_the_schema"),
    (methods::MIRROR_CHECK_START, "mirror devices only; results are validated in tests/mirror_checks.rs"),
    (methods::MIRROR_CHECK_GET, "mirror devices only; results are validated in tests/mirror_checks.rs"),
    (methods::MIRROR_CHECK_CANCEL, "mirror devices only; tests/mirror_checks.rs covers the call"),
    (methods::MIRROR_LINK, "the network result is covered by tests/mirror_link.rs"),
    (methods::MIRROR_UNLINK, "the network result is covered by tests/mirror_link.rs"),
    (
        methods::NODE_PAIR_BEGIN,
        "needs a hub connection; tests/hub_flow.rs validates its result against NodePairBeginResult (`first_pairing_issues_a_device_token_and_then_ik_rpc_works`)",
    ),
    (
        methods::NODE_REVOKE_DEVICE,
        "needs a paired device; its result is `Empty` like every other `result: None` method, and tests/hub_flow.rs covers the call",
    ),
    (
        methods::NODE_UPDATE,
        "needs a script-installed release and a known newer version; the embedded fixture cannot self-update. \
         tests/update_check.rs covers the RPC rejection paths, and NodeInfo exercises the same NodeUpdateStatus schema",
    ),
    (
        methods::NODE_UPDATE_CHECK,
        "the fixture has the update check off, so the call is rejected; tests/update_check.rs deserializes its result \
         as NodeUpdateChanged (`a_remote_check_fetches_once_and_reports_the_result`)",
    ),
    (
        methods::NODE_TWIN_LINK_CODE,
        "the fixture has no hub connection, so the call returns unsupported before checking for a paired identity; \
         tests/twin_link.rs validates its result \
         against NodeTwinLinkCodeResult (the test whose name starts with `a_twin_link_code_pairs_a_twin_device`)",
    ),
    (
        methods::TWIN_LINK,
        "needs a hub connection and another node's twin link code; tests/twin_links.rs validates its result \
         against TwinLink (the test whose name starts with `linking_needs_the_right_node`)",
    ),
    (
        methods::TWIN_UNLINK,
        "needs an existing twin link, which needs a second node; its `Empty` result is validated through the other \
         `result: None` methods, and tests/twin_links.rs covers the call",
    ),
    (
        methods::JOB_CANCEL,
        "needs a clone job that is still running; an offline test cannot keep one running (tests/socket.rs covers the NotFound path); its `Empty` result is validated through the other `result: None` methods",
    ),
];

struct Walk<'a> {
    td: &'a TestDaemon,
    c: TestClient,
    schemas: Schemas,
    called: BTreeSet<&'static str>,
}

impl<'a> Walk<'a> {
    fn new(td: &'a TestDaemon) -> Walk<'a> {
        Walk { td, c: td.client("schema"), schemas: Schemas::load(), called: BTreeSet::new() }
    }

    fn check(&mut self, ty: &str, value: &Value, what: &str) {
        self.schemas.check(ty, value, what);
    }

    fn validator(&mut self, ty: &str, what: &str) -> &Validator {
        self.schemas.validator(ty, what)
    }

    /// 调用 `method`，按注册表里它的 `result` 类型校验响应（没有 `result` 的是 `Empty`）。
    async fn call(&mut self, method: &'static str, params: Value) -> Value {
        let spec = REGISTRY.iter().find(|m| m.name == method).unwrap_or_else(|| panic!("{method} is not in REGISTRY"));
        assert_eq!(spec.direction, Direction::Request, "{method}");
        let v: Value = Box::pin(self.c.call(self.td, method, params))
            .await
            .unwrap_or_else(|e| panic!("{method} failed with minimal valid params: {e:?}"));
        self.check(spec.result.unwrap_or("Empty"), &v, method);
        self.called.insert(method);
        v
    }

    /// 取出到目前为止收到的通知，按注册表里它的 `params` 类型校验。返回出现过的通知方法。
    fn check_notifications(&mut self) -> BTreeSet<String> {
        let mut seen = BTreeSet::new();
        for n in self.c.drain_now() {
            let spec = REGISTRY
                .iter()
                .find(|m| m.name == n.method)
                .unwrap_or_else(|| panic!("the daemon sent a notification that is not in REGISTRY: {}", n.method));
            assert_eq!(spec.direction, Direction::Notification, "{}", n.method);
            let ty = spec.params.expect("a notification has a params type");
            self.check(ty, &n.params, &format!("notification {}", n.method));
            seen.insert(n.method);
        }
        seen
    }
}

/// 账号内接入（ADR-36）：设置 / 开关 / 接入码 / 批准 / 拒绝；通知（enroll_requested、enroll_resolved、security_event）
/// 由调用方在最后按注册表校验。
async fn walk_enroll(w: &mut Walk<'_>, td: &TestDaemon) {
    w.call(methods::NODE_ENROLL_STATUS, json!({})).await;
    w.call(methods::NODE_SET_ENROLL_PASSWORD, json!({ "password": "walk the registry" })).await;
    w.call(methods::NODE_SET_ENROLL_ENABLED, json!({ "approval": true, "password": true })).await;
    w.call(methods::NODE_ENROLL_STATUS, json!({})).await;
    w.call(methods::NODE_ENROLL_CODE, json!({})).await;
    w.call(methods::NODE_ENROLL_LIST, json!({})).await;
    let link = FakeHubLink::attach(td);
    for (enroll_id, peer) in [("e1", "walk-peer-1"), ("e2", "walk-peer-2")] {
        link.request(td, enroll_id, peer).await;
        let hello = EnrollFrame::Hello {
            v: 1,
            method: EnrollMethod::Code,
            approval: true,
            nonce: "07".repeat(16),
            hint: EnrollHint { name: "Walker".into(), kind: DeviceKind::Cli, platform: "test".into() },
        };
        link.send_frame(td, peer, &hello).await;
    }
    let listed = w.call(methods::NODE_ENROLL_LIST, json!({})).await;
    assert_eq!(listed["enrolls"].as_array().unwrap().len(), 2);
    let approved = w.call(methods::NODE_ENROLL_APPROVE, json!({ "enroll_id": "e1" })).await;
    assert_eq!(approved["code"].as_str().map(str::len), Some(6));
    w.call(methods::NODE_ENROLL_DENY, json!({ "enroll_id": "e2" })).await;
    w.call(methods::NODE_SET_ENROLL_PASSWORD, json!({})).await;
}

/// 远程配置和日志（ADR-43）：读、改（热加载）、读日志尾部。
async fn walk_config(w: &mut Walk<'_>, td: &TestDaemon) {
    let got = w.call(methods::NODE_GET_CONFIG, json!({})).await;
    assert!(got["items"].as_array().unwrap().iter().any(|i| i["key"] == json!("sessions.max_concurrent")));
    let set = w
        .call(methods::NODE_SET_CONFIG, json!({ "changes": [{ "key": "notify.session_idle_after", "value": "45m" }] }))
        .await;
    let idle =
        set["items"].as_array().unwrap().iter().find(|i| i["key"] == json!("notify.session_idle_after")).unwrap();
    assert_eq!(idle["value"], json!("45m"));
    // 判断后端的远程管理：agent 后端不要口令；删除之后摘要里没有它
    let j = w.call(methods::NODE_SET_JUDGE_BACKEND, json!({ "name": "walk", "kind": "agent", "agent": "fake" })).await;
    assert!(j["backends"].as_array().unwrap().iter().any(|b| b["name"] == "walk" && b["remote_editable"] == true));
    let j = w.call(methods::NODE_DELETE_JUDGE_BACKEND, json!({ "name": "walk" })).await;
    assert!(j["backends"].as_array().unwrap().is_empty());
    // 写 config.toml、热加载、审计 `config.changed`
    assert_eq!(td.ctx.config.get().notify.session_idle_after, "45m");
    let dir = td.paths.logs_dir();
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("daemon.log.2026-10-30"),
        "2026-10-30T10:00:00.000000Z  INFO anycon_daemon::daemon: daemon started\n",
    )
    .unwrap();
    let logs = w.call(methods::NODE_LOGS, json!({ "lines": 5 })).await;
    assert_eq!(logs["lines"].as_array().unwrap().len(), 1);
    assert_eq!(logs["truncated"], json!(false));
}

async fn walk_integrations(w: &mut Walk<'_>, td: &TestDaemon) {
    // 只验证 RPC 和响应结构：准备两条已验证来信，不运行插件或连接平台。
    let conn = uuid::Uuid::new_v4().simple().to_string();
    let accepted = uuid::Uuid::new_v4().simple().to_string();
    let ignored = uuid::Uuid::new_v4().simple().to_string();
    let received = anycon_daemon::util::now_ms() as i64;
    let manifest = json!({
        "id":"schema-fixture", "version":"1.0.0", "protocol":1, "entry":"fixture",
        "args":["local-only-argument"], "capabilities":["receive.http","reply.text"],
        "http":{"content_types":["application/json"],"headers":[],"timeout_ms":1000}
    });
    let mut tx = td.ctx.store.pool().begin().await.unwrap();
    sqlx::query("INSERT INTO integration_plugins(id,manifest,digest) VALUES('schema-fixture',?,'fixture')")
        .bind(manifest.to_string())
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO integration_connections(id,plugin_id,label,capabilities,config,revision,path,enabled) \
         VALUES(?,'schema-fixture','Fixture','[\"receive.http\",\"reply.text\"]','{}','revision',?,1)",
    )
    .bind(&conn)
    .bind(uuid::Uuid::new_v4().simple().to_string())
    .execute(&mut *tx)
    .await
    .unwrap();
    for (id, at) in [(&accepted, received), (&ignored, received - 1)] {
        sqlx::query(
            "INSERT INTO integration_inbox(id,connection_id,revision,event,text,source,reply_ref,received_at_ms) \
             VALUES(?,?,'revision','fixture.message','Original request','{}','room/thread',?)",
        )
        .bind(id)
        .bind(&conn)
        .bind(at)
        .execute(&mut *tx)
        .await
        .unwrap();
    }
    tx.commit().await.unwrap();

    let mut mcp = td.local_mcp_client();
    for spec in REGISTRY.iter().filter(|m| m.direction == Direction::Request && m.name.starts_with("integration.")) {
        let error = mcp.call::<Value>(td, spec.name, json!({})).await.unwrap_err();
        assert_eq!(error.stable_code(), Some(ErrorCode::Forbidden), "{}: {error:?}", spec.name);
    }

    let local = std::mem::replace(&mut w.c, td.hub_client("integration-schema", "Paired client"));
    let status = w.call(methods::INTEGRATION_STATUS, json!({})).await;
    assert_eq!(status["connections"][0]["id"], json!(conn));
    assert!(status["connections"][0]["callback_path"].is_null());
    assert_eq!(status["plugins"][0]["args"], json!([]));
    let inbox = w.call(methods::INTEGRATION_INBOX, json!({"limit":1,"pending_only":true})).await;
    assert_eq!(inbox["items"][0]["id"], json!(accepted));
    assert_eq!(inbox["items"][0]["can_reply"], json!(true));
    let cursor = inbox["next_cursor"].as_str().unwrap();
    let next = w.call(methods::INTEGRATION_INBOX, json!({"cursor":cursor,"pending_only":true})).await;
    assert_eq!(next["items"][0]["id"], json!(ignored));
    assert!(next.get("next_cursor").is_none());
    let todo = w.call(methods::INTEGRATION_ACCEPT, json!({"id":accepted,"title":"Reviewed request"})).await;
    assert_eq!(todo["title"], json!("Reviewed request"));
    assert_eq!(todo["source"]["device_id"], json!("integration-schema"));
    let delivery = w
        .call(methods::INTEGRATION_REPLY, json!({"id":accepted,"request_id":"schema-reply","text":"Confirmed reply"}))
        .await;
    assert_eq!(delivery["connection_id"], json!(conn));
    w.call(methods::INTEGRATION_IGNORE, json!({"id":ignored})).await;
    let paused = w.call(methods::INTEGRATION_PAUSE, json!({"id":conn})).await;
    assert_eq!(paused["enabled"], json!(false));
    let error =
        w.c.call::<Value>(td, local_methods::INTEGRATION_CONNECTION_SET_ENABLED, json!({"id":conn,"enabled":true}))
            .await
            .unwrap_err();
    assert_eq!(error.stable_code(), Some(ErrorCode::Forbidden));
    w.c = local;
}

async fn wait_idle(w: &mut Walk<'_>, sid: &str) {
    let t = std::time::Instant::now();
    loop {
        let s = w.call(methods::SESSION_GET, json!({ "session_id": sid })).await;
        if s["status"] == json!("idle") {
            return;
        }
        assert!(t.elapsed() < T, "the session never became idle: {s}");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

/// 下面每一段是独立的 async fn，调用处再 `Box::pin`：整条遍历写成一个 future 会在 debug 下撑爆测试线程的 2 MiB 栈，
/// 拆开并放到堆上，栈占用就只取决于最大的那一段，往注册表里加方法也不会再把它推过线。
async fn walk_workspace(w: &mut Walk<'_>, td: &TestDaemon) {
    // ---- workspace / fs / job
    let p = w.call(methods::WORKSPACE_CREATE, json!({ "name": "alpha" })).await;
    assert_eq!(p["name"], json!("alpha"));
    w.call(methods::WORKSPACE_LIST, json!({})).await;
    w.call(methods::WORKSPACE_RENAME, json!({ "from": "alpha", "to": "beta" })).await;
    let trashed = w.call(methods::WORKSPACE_TRASH, json!({ "name": "beta" })).await;
    w.call(methods::WORKSPACE_TRASH_LIST, json!({})).await;
    w.call(methods::WORKSPACE_RESTORE, json!({ "id": trashed["id"] })).await;
    let trashed = w.call(methods::WORKSPACE_TRASH, json!({ "name": "beta" })).await;
    w.call(methods::WORKSPACE_PURGE, json!({ "id": trashed["id"] })).await;
    w.call(methods::WORKSPACE_CREATE, json!({ "name": "proj" })).await;
    // clone：连不上的地址立刻起一个会失败的 job（离线可用），重点是 `JobStarted` 的形状
    w.call(methods::WORKSPACE_CLONE, json!({ "url": "ssh://git@127.0.0.1:1/x/y.git", "name": "cl" })).await;
    w.call(methods::FS_LIST, json!({ "path": "" })).await;
    let r = w.call(methods::FS_READ, json!({ "path": "hello.txt" })).await;
    assert_eq!(r["text"], json!("hello"));

    // ---- 关联已有目录（ADR-33）：link_roots 指向临时目录（热加载），不碰真实 HOME
    let machine = anycon_daemon::sys::canonicalize(td.dir.path()).unwrap().join("machine");
    std::fs::create_dir_all(machine.join("linked-proj")).unwrap();
    let roots = serde_json::to_string(&[machine.to_string_lossy()]).unwrap();
    anycon_daemon::config::set_value(&td.paths, "workspace.link_roots", &roots).unwrap();
    td.ctx.config.reload().unwrap();
    let b = w.call(methods::WORKSPACE_BROWSE, json!({})).await;
    assert_eq!(b["entries"][0]["name"], json!("linked-proj"));
    // 隐藏目录：`blocked: "hidden"` 也要符合 schema（BrowseEntry.blocked / WorkspaceBrowseResult.blocked）
    std::fs::create_dir_all(machine.join("linked-proj/.dot/inner")).unwrap();
    let b =
        w.call(methods::WORKSPACE_BROWSE, json!({ "path": machine.join("linked-proj"), "show_hidden": true })).await;
    assert_eq!(b["entries"][0]["blocked"], json!("hidden"));
    let b = w
        .call(methods::WORKSPACE_BROWSE, json!({ "path": machine.join("linked-proj/.dot"), "show_hidden": true }))
        .await;
    assert_eq!(b["blocked"], json!("hidden"), "the current directory is flagged too");
    let linked = w.call(methods::WORKSPACE_LINK, json!({ "path": machine.join("linked-proj") })).await;
    assert_eq!((linked["name"].as_str(), linked["kind"].as_str()), (Some("linked-proj"), Some("linked")));
    let l = w.call(methods::WORKSPACE_LIST, json!({})).await;
    assert!(l["projects"].as_array().unwrap().iter().any(|p| p["kind"] == json!("linked")));
    w.call(methods::WORKSPACE_UNLINK, json!({ "name": "linked-proj" })).await;
}

async fn walk_native_sessions(w: &mut Walk<'_>) {
    let cwd = w.td.ctx.workspace.project_path("proj").unwrap();
    w.td.fake.native_sessions.lock().unwrap().push((
        cwd,
        NativeSession {
            agent_session_id: "terminal-walk".into(),
            title: Some("From the terminal".into()),
            preview: Some("First message".into()),
            updated_ms: 2,
            created_ms: Some(1),
            imported_session_id: None,
        },
    ));
    let params = json!({ "project": "proj", "agent": "fake" });
    let list = w.call(methods::SESSION_IMPORT_LIST, params.clone()).await;
    assert_eq!(list["sessions"][0]["agent_session_id"], "terminal-walk");
    let s = w
        .call(
            methods::SESSION_IMPORT,
            json!({
                "project": "proj", "agent": "fake", "agent_session_id": "terminal-walk", "settings": { "mode": "ask" },
            }),
        )
        .await;
    assert_eq!(s["imported_from"]["agent_session_id"], "terminal-walk");
    let list = w.call(methods::SESSION_IMPORT_LIST, params).await;
    assert_eq!(list["sessions"][0]["imported_session_id"], s["id"]);
}

async fn walk_session(w: &mut Walk<'_>) {
    // ---- session
    let s = w
        .call(
            methods::SESSION_CREATE,
            json!({ "agent": "fake", "project": "proj", "prompt": "hello", "message_id": "m1" }),
        )
        .await;
    let sid = s["id"].as_str().unwrap().to_string();
    wait_idle(w, &sid).await;
    let fork = w.call(methods::SESSION_FORK, json!({ "session_id": sid })).await;
    assert_eq!(fork["forked_from"]["session_id"], sid);
    let fork_check = w.call(methods::SESSION_FORK_CHECK, json!({ "session_id": sid, "at_turn": 1 })).await;
    assert_eq!(fork_check["available"], false, "the fake adapter reports no fork boundary unless asked to");
    w.call(methods::SESSION_LIST, json!({})).await;
    w.call(methods::SESSION_LIST, json!({ "project": "proj", "include_archived": true, "limit": 5 })).await;
    w.call(methods::SESSION_WATCH, json!({ "session_id": sid, "rewind_events": true })).await;
    w.call(methods::SESSION_SEND, json!({ "session_id": sid, "message_id": "m2", "content": "say hello again" })).await;
    wait_idle(w, &sid).await;
    // ---- session.read_file：从假 agent 发出成功的「读文件」事件，再按调用 id 读回那张图
    let shot = w.td.dir.path().join("walk-shot.png");
    let shot_png = anycon_daemon::testutil::png_fixture(8, 8, 100, 1);
    std::fs::write(&shot, &shot_png).unwrap();
    let handle = w.td.fake.last_handle();
    for event in [
        Event::ToolCall {
            id: "walk-read".into(),
            name: "Read".into(),
            category: ToolCategory::FileRead,
            title: "Read".into(),
            input: json!({ "file_path": shot }),
            detail: None,
            parent_id: None,
        },
        Event::ToolResult { id: "walk-read".into(), output: json!([]), is_error: false, detail: None },
    ] {
        handle.inject(AgentEvent::Event(event)).await;
    }
    let deadline = std::time::Instant::now() + T;
    loop {
        let history = w.call(methods::SESSION_HISTORY, json!({ "session_id": sid })).await;
        if history["events"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["event"]["type"] == "tool_result" && row["event"]["id"] == "walk-read")
        {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "the read tool result was not recorded");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let r = w
        .call(
            methods::SESSION_READ_FILE,
            json!({ "session_id": sid, "tool_call_id": "walk-read", "encoding": "base64" }),
        )
        .await;
    assert_eq!(r["bytes"], json!(shot_png.len()));
    // ---- blob（附件，ADR-35）：上传一张图、拉回来、丢掉一张没用的；带着附件发一条消息，下面的 history 里就有 `attachments`
    let png = anycon_daemon::testutil::png_fixture(64, 48, 1500, 1);
    let sha = anycon_daemon::testutil::sha256_hex(&png);
    let b64 = |b: &[u8]| base64::Engine::encode(&base64::engine::general_purpose::STANDARD, b);
    let begin = w
        .call(
            methods::BLOB_PUT_BEGIN,
            json!({ "name": "walk.png", "mime": "image/png", "size": png.len(), "sha256": sha }),
        )
        .await;
    let blob_id = begin["blob_id"].as_str().unwrap().to_string();
    w.call(methods::BLOB_PUT_CHUNK, json!({ "blob_id": blob_id, "index": 0, "data": b64(&png) })).await;
    let att = w.call(methods::BLOB_PUT_END, json!({ "blob_id": blob_id })).await;
    assert_eq!((att["width"].clone(), att["height"].clone()), (json!(64), json!(48)));
    let got = w.call(methods::BLOB_GET, json!({ "blob_id": blob_id })).await;
    assert_eq!((got["eof"].clone(), got["data"].clone()), (json!(true), json!(b64(&png))));
    let spare = w
        .call(
            methods::BLOB_PUT_BEGIN,
            json!({ "name": "spare.png", "mime": "image/png", "size": png.len(), "sha256": sha }),
        )
        .await;
    w.call(methods::BLOB_DISCARD, json!({ "blob_id": spare["blob_id"] })).await;
    w.call(
        methods::SESSION_SEND,
        json!({ "session_id": sid, "message_id": "m2-img", "content": "", "attachments": [att] }),
    )
    .await;
    wait_idle(w, &sid).await;
    // ---- 单独停一个后台任务、读它的输出：任务由假 agent 报出来
    let task = |status| {
        AgentEvent::Event(Event::Task {
            id: "walk-task".into(),
            kind: TaskKind::Shell,
            tool_id: None,
            title: "npm run dev".into(),
            status,
            usage: None,
            last_tool: None,
            summary: None,
            phases: vec![],
            agents: vec![],
        })
    };
    let handle = w.td.fake.last_handle();
    handle.inject(task(TaskStatus::Running)).await;
    let t = std::time::Instant::now();
    loop {
        let r = w.call(methods::SESSION_HISTORY, json!({ "session_id": sid, "limit": 200 })).await;
        if r["events"].as_array().unwrap().iter().any(|e| e["event"]["type"] == "task") {
            break;
        }
        assert!(t.elapsed() < Duration::from_secs(10), "the injected task never reached the history");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let of_task = json!({ "session_id": sid, "task_id": "walk-task" });
    let r = w.call(methods::SESSION_TASK_OUTPUT, of_task.clone()).await;
    assert_eq!(r["output"], "output of walk-task");
    w.call(methods::SESSION_TASK_STOP, of_task).await;
    handle.inject(task(TaskStatus::Cancelled)).await;
    let check = w.call(methods::SESSION_REWIND_CHECK, json!({ "session_id": sid, "message_id": "m2" })).await;
    assert_eq!(check["conversation"]["available"], true);
    assert_eq!(check["files"]["available"], true);
    let rewind =
        w.call(methods::SESSION_REWIND, json!({ "session_id": sid, "message_id": "m2", "scope": "both" })).await;
    assert_eq!(rewind["conversation"], true);
    assert_eq!(rewind["files"], true);
    w.call(methods::SESSION_HISTORY, json!({ "session_id": sid, "limit": 100, "rewind_events": true })).await;
    w.call(methods::SESSION_SET_SETTINGS, json!({ "session_id": sid, "settings": { "model": "fake-small" } })).await;
    w.call(methods::SESSION_RENAME, json!({ "session_id": sid, "title": "A title" })).await;
    w.call(methods::SESSION_SEARCH, json!({ "query": "hello" })).await;
    w.call(methods::SESSION_UNWATCH, json!({ "session_id": sid })).await;
    w.call(methods::SESSION_CANCEL, json!({ "session_id": sid })).await;
    w.call(methods::SESSION_RESTART, json!({ "session_id": sid })).await;
    // 进程已经收掉：这时才有「下一次续接」可以确认
    w.call(methods::SESSION_ALLOW_ACCOUNT_SWITCH, json!({ "session_id": sid })).await;
    w.call(methods::SESSION_SET_MARKS, json!({ "session_id": sid, "follow_up": true })).await;
    w.call(methods::SESSION_MARK_READ, json!({ "session_id": sid, "seq": 1 })).await;
    w.call(methods::SESSION_ARCHIVE, json!({ "session_id": sid })).await;
    w.call(methods::SESSION_UNARCHIVE, json!({ "session_id": sid })).await;
    w.call(methods::SESSION_DELETE, json!({ "session_id": sid })).await;
    w.call(methods::NODE_AUDIT, json!({ "limit": 50 })).await;
    // 草稿会话（没有 project）升格成项目
    let scratch = w.call(methods::SESSION_CREATE, json!({ "agent": "fake" })).await;
    let scratch_id = scratch["id"].as_str().unwrap().to_string();
    w.call(methods::SESSION_PROMOTE, json!({ "session_id": scratch_id, "name": "promoted" })).await;
}

async fn walk_worktree(w: &mut Walk<'_>, td: &TestDaemon) {
    // ---- worktree / git（ADR-34）：真实 git 仓库项目、假 gh
    let repo = td.new_repo("gitproj");
    let remote = td.dir.path().join("remote.git");
    td.git(td.dir.path(), &["init", "-q", "--bare", "-b", "main", remote.to_str().unwrap()]);
    td.git(&repo, &["remote", "add", "origin", remote.to_str().unwrap()]);
    let br = w.call(methods::WORKSPACE_BRANCHES, json!({ "project": "gitproj" })).await;
    assert_eq!(br["default_base"], json!("main"));
    let ws = w
        .call(
            methods::SESSION_CREATE,
            json!({ "agent": "fake", "project": "gitproj", "prompt": "worktree walk", "message_id": "m-wt",
                    "workspace": { "mode": "worktree", "branch": "walk/branch" } }),
        )
        .await;
    assert_eq!(ws["worktree"]["state"], json!("creating"));
    let wsid = ws["id"].as_str().unwrap().to_string();
    wait_idle(w, &wsid).await;
    let wt_dir = repo.join(".anycon/worktrees/branch");
    std::fs::write(wt_dir.join("new.txt"), "x\ny\n").unwrap();
    // 假 `gh` 是 sh 脚本，Windows 上没有（testutil 的 git 夹具），那里 `pr` 为空
    #[cfg(unix)]
    td.set_gh(
        r#"{"number":3,"url":"https://example.test/pr/3","title":"t","state":"OPEN","isDraft":true,"baseRefName":"main","statusCheckRollup":[]}"#,
        "",
        0,
    );
    let st = w.call(methods::SESSION_GIT_STATUS, json!({ "session_id": wsid, "include_pr": true })).await;
    if cfg!(unix) {
        assert_eq!(st["pr"]["state"], json!("draft"));
    }
    assert_eq!(st["uncommitted"], json!(1));
    w.call(methods::SESSION_DIFF, json!({ "session_id": wsid })).await;
    let d =
        w.call(methods::SESSION_DIFF, json!({ "session_id": wsid, "against": "uncommitted", "path": "new.txt" })).await;
    assert!(d["files"][0]["patch"].as_str().unwrap().contains("+x"));
    td.git(&wt_dir, &["add", "-A"]);
    td.git(&wt_dir, &["commit", "-q", "-m", "walk"]);
    let sy = w.call(methods::SESSION_SYNC_BASE, json!({ "session_id": wsid })).await;
    assert_eq!(sy["outcome"], json!("up_to_date"));
    let wl = w.call(methods::WORKSPACE_WORKTREES, json!({ "project": "gitproj" })).await;
    assert_eq!(wl["worktrees"][0]["branch"], json!("walk/branch"));
    w.call(methods::SESSION_ARCHIVE, json!({ "session_id": wsid, "worktree": "keep" })).await;
    w.call(methods::WORKSPACE_REMOVE_WORKTREE, json!({ "id": wl["worktrees"][0]["id"], "delete_branch": true })).await;
    w.call(methods::SESSION_UNARCHIVE, json!({ "session_id": wsid })).await;
    w.call(methods::SESSION_DELETE, json!({ "session_id": wsid, "worktree": "remove", "delete_branch": true })).await;
}

async fn walk_permission(w: &mut Walk<'_>) -> String {
    // ---- permission：让假 agent 发一个权限请求，列出，答复
    let ps = w
        .call(
            methods::SESSION_CREATE,
            json!({ "agent": "fake", "project": "proj", "prompt": "run a permission", "message_id": "m3" }),
        )
        .await;
    let psid = ps["id"].as_str().unwrap().to_string();
    let t = std::time::Instant::now();
    let req = loop {
        let l = w.call(methods::PERMISSION_LIST, json!({ "session_id": psid })).await;
        if let Some(r) = l["requests"].as_array().and_then(|a| a.first()) {
            break r.clone();
        }
        assert!(t.elapsed() < T, "no permission request appeared");
        tokio::time::sleep(Duration::from_millis(25)).await;
    };
    w.call(methods::PERMISSION_LIST, json!({})).await;
    w.call(methods::PERMISSION_RESPOND, json!({ "request_id": req["request_id"], "option_id": "allow" })).await;
    wait_idle(w, &psid).await;
    psid
}

/// 清单（docs/spec/daemon.md § 21）：每个方法的结果和 `todo.changed` 通知都按注册表里的类型校验。
async fn walk_todo(w: &mut Walk<'_>) {
    let id = "7d1c1e5a-3b9f-4c2e-8a64-0f2b5d9e1a77";
    let t = w
        .call(
            methods::TODO_ADD,
            json!({ "id": id, "title": "write it down", "body": "b", "project": "p", "due_ms": 5 }),
        )
        .await;
    assert_eq!(t["id"], id);
    // 周期项（§ 26.9）：模板带 `repeat` 和算出来的 `next_ms`，清掉之后是普通项
    let rid = "5e1c1e5a-3b9f-4c2e-8a64-0f2b5d9e1a79";
    let r = w
        .call(
            methods::TODO_ADD,
            json!({ "id": rid, "title": "weekly", "repeat": { "kind": "weekly", "at": "09:00", "weekday": 1 } }),
        )
        .await;
    assert!(r["repeat"]["next_ms"].is_u64(), "{r}");
    w.call(methods::TODO_UPDATE, json!({ "id": rid, "repeat": { "kind": "weekdays", "at": "08:30" } })).await;
    // 间隔规则和自动关闭，以及现在执行一次：结果是新复制出的项，模板的「经过」里多一条 `manual` 的 `repeat_created`
    let interval = json!({ "kind": "interval", "days": "weekdays", "at": "09:00", "every_min": 120, "until": "18:00", "auto_close": true });
    let r = w.call(methods::TODO_UPDATE, json!({ "id": rid, "repeat": interval })).await;
    assert_eq!(r["repeat"]["every_min"], 120, "{r}");
    let copy = w.call(methods::TODO_REPEAT_NOW, json!({ "id": rid })).await;
    assert_eq!(copy["source"]["todo_id"], rid, "{copy}");
    // 跨次状态（§ 26.11）：开关、分段预览、读写（经复制项和经模板是同一份）、`todo.state_changed`
    let mut kept = interval.clone();
    kept["keep_state"] = json!(true);
    let r = w.call(methods::TODO_UPDATE, json!({ "id": rid, "repeat": kept })).await;
    assert_eq!(r["repeat"]["keep_state"], true, "{r}");
    let p = w.call(methods::TODO_REPEAT_PREVIEW, json!({ "id": rid, "state_hint_off": true })).await;
    assert!(p["segments"].as_array().unwrap().iter().all(|s| s["kind"] != "state_usage"), "{p}");
    w.call(methods::TODO_STATE_SET, json!({ "id": copy["id"], "key": "mr/1", "value": "seen", "agent": true })).await;
    w.call(methods::TODO_STATE_GET, json!({ "id": rid, "key": "mr/1" })).await;
    w.call(methods::TODO_STATE_LIST, json!({ "id": rid, "prefix": "mr/", "limit": 1 })).await;
    let u = w.call(methods::TODO_STATE_UNSEEN, json!({ "id": copy["id"], "keys": ["mr/1", "mr/2"] })).await;
    assert_eq!(u["unseen"], json!(["mr/2"]), "{u}");
    w.call(methods::TODO_STATE_DELETE, json!({ "id": rid, "key": "mr/1" })).await;
    w.call(methods::TODO_STATE_CLEAR, json!({ "id": rid })).await;
    w.call(methods::TODO_HISTORY, json!({ "id": rid })).await;
    w.call(methods::TODO_DELETE, json!({ "id": copy["id"] })).await;
    w.call(methods::TODO_UPDATE, json!({ "id": rid, "clear": ["repeat"] })).await;
    w.call(methods::TODO_DELETE, json!({ "id": rid })).await;
    w.call(methods::TODO_LIST, json!({})).await;
    w.call(methods::TODO_LIST, json!({ "include_closed": true, "limit": 1 })).await;
    w.call(methods::TODO_GET, json!({ "id": id })).await;
    let done = w.call(methods::TODO_UPDATE, json!({ "id": id, "state": "done", "clear": ["project", "due_ms"] })).await;
    w.call(methods::TODO_DELETE, json!({ "id": id, "if_updated_ms": done["updated_ms"] })).await;
    // 派发（§ 22）：开会话、关联、「经过」
    w.call(methods::WORKSPACE_CREATE, json!({ "name": "todoproj" })).await;
    let id2 = "0b9c1e5a-3b9f-4c2e-8a64-0f2b5d9e1a78";
    w.call(methods::TODO_ADD, json!({ "id": id2, "title": "hand it over", "project": "todoproj" })).await;
    w.call(methods::TODO_DISPATCH_PREVIEW, json!({ "id": id2, "no_push": false })).await;
    let r = w.call(methods::TODO_DISPATCH, json!({ "id": id2, "agent": "fake", "no_push": false })).await;
    // `state` 只由人设置；会话在跑，`activity` 是 working
    assert_eq!(r["todo"]["state"], "open");
    assert_eq!(r["todo"]["activity"], "working");
    assert_eq!(r["session"]["todo_id"], id2);
    w.call(methods::TODO_HISTORY, json!({ "id": id2 })).await;
    w.call(methods::TODO_HISTORY, json!({ "id": id2, "before_seq": 1, "limit": 5 })).await;
}

/// 决策档案（docs/spec/daemon.md § 23）：每个方法的结果、`rule.changed` 通知和带规则的 `dispatched` 事件都按注册表里的类型校验。
async fn walk_rule(w: &mut Walk<'_>) {
    let id = "5e1c1e5a-3b9f-4c2e-8a64-0f2b5d9e1a90";
    let r = w
        .call(methods::RULE_ADD, json!({ "id": id, "text": "write the failing test first", "project": "todoproj" }))
        .await;
    assert_eq!((r["status"].as_str(), r["sync"].as_str()), (Some("active"), Some("node")));
    let id2 = "5e1c1e5a-3b9f-4c2e-8a64-0f2b5d9e1a91";
    w.call(
        methods::RULE_ADD,
        json!({ "id": id2, "text": "ask before adding a dependency", "status": "pending", "agent": true }),
    )
    .await;
    let l = w.call(methods::RULE_LIST, json!({})).await;
    assert_eq!(l["rules"].as_array().unwrap().len(), 2);
    w.call(methods::RULE_LIST, json!({ "status": "pending", "project": "todoproj" })).await;
    let u = w.call(methods::RULE_UPDATE, json!({ "id": id2, "status": "active", "text": "ask first" })).await;
    w.call(methods::RULE_UPDATE, json!({ "id": id, "clear": ["project"], "if_updated_ms": r["updated_ms"] })).await;
    let p = w.call(methods::RULE_PREVIEW, json!({ "project": "todoproj" })).await;
    assert_eq!(p["rule_ids"].as_array().unwrap().len(), 2);
    // 派发：规则注入会话，`dispatched` 事件带着它们（`todo.history` 的结果按类型校验）
    let tid = "0b9c1e5a-3b9f-4c2e-8a64-0f2b5d9e1a79";
    w.call(methods::TODO_ADD, json!({ "id": tid, "title": "use the rules", "project": "todoproj" })).await;
    let pv = w.call(methods::TODO_DISPATCH_PREVIEW, json!({ "id": tid, "no_push": false })).await;
    assert!(pv["rules_text"].as_str().unwrap().starts_with("Standing rules from the user."));
    w.call(methods::TODO_DISPATCH, json!({ "id": tid, "agent": "fake", "no_push": false })).await;
    let h = w.call(methods::TODO_HISTORY, json!({ "id": tid })).await;
    assert_eq!(h["events"][0]["rules"].as_array().unwrap().len(), 2);
    w.call(methods::RULE_DELETE, json!({ "id": id2, "if_updated_ms": u["updated_ms"] })).await;
    w.call(methods::RULE_DELETE, json!({ "id": id })).await;
}

/// 流程定义（docs/spec/daemon.md § 30.12）：每个方法的结果和 `flow.changed` 通知按注册表里的类型校验。
async fn walk_flow(w: &mut Walk<'_>, td: &TestDaemon) {
    w.call(methods::FLOW_CHECKS, json!({})).await;
    let draft = json!({"description":"Review the project"});
    w.check("FlowDraftParams", &draft, methods::FLOW_DRAFT);
    let err = Box::pin(w.c.call::<Value>(td, methods::FLOW_DRAFT, draft)).await.unwrap_err();
    let data = err.data.unwrap();
    assert_eq!(data.code, anycon_protocol::ErrorCode::Invalid);
    assert_eq!(data.reason.as_deref(), Some("not_configured"));
    w.called.insert(methods::FLOW_DRAFT);
    let l = w.call(methods::FLOW_LIST, json!({})).await;
    assert_eq!(l["flows"][0]["id"], "builtin:plan-build-review");
    w.call(methods::FLOW_GET, json!({ "id": "builtin:plan-build-review" })).await;
    let id = "7c1e5a3b-9f4c-4e2e-8a64-0f2b5d9e1a90";
    let mut def = json!({
        "name": "Minimal", "format": 1, "roles": { "a": { "label": "A" } },
        "body": [{ "kind": "agent", "id": "a", "role": "a", "prompt": "p" }]
    });
    let v = w.call(methods::FLOW_VALIDATE, json!({ "flow": def })).await;
    assert_eq!(v["bounds"]["max_dispatches"], 1);
    def["id"] = json!(id);
    let put = w.call(methods::FLOW_PUT, json!({ "flow": def })).await;
    w.call(methods::FLOW_GET, json!({ "id": id })).await;
    def["name"] = json!("Renamed");
    w.call(methods::FLOW_PUT, json!({ "flow": def, "if_updated_ms": put["updated_ms"] })).await;
    w.call(methods::FLOW_LIST, json!({})).await;
    w.call(methods::FLOW_DELETE, json!({ "id": id })).await;

    // 运行：内置模板、真实 git 仓库项目；测试用的 agent 没有声明 `no_push`，每个角色都要明确给 `false`
    td.new_repo("flowproj");
    let tid = "1d2c1e5a-3b9f-4c2e-8a64-0f2b5d9e1a55";
    w.call(methods::TODO_ADD, json!({ "id": tid, "title": "run a flow", "project": "flowproj" })).await;
    let started = w
        .call(
            methods::FLOW_START,
            json!({
                "todo_id": tid, "flow_id": "builtin:plan-build-review",
                "roles": { "planner": { "no_push": false }, "coder": { "no_push": false }, "reviewer": { "no_push": false } }
            }),
        )
        .await;
    let rid = started["run"]["id"].as_str().unwrap().to_string();
    assert_eq!(started["run"]["limits"]["max_dispatches"], 74);
    let paused = w.call(methods::FLOW_RUN_PAUSE, json!({ "id": rid })).await;
    assert_eq!(paused["pause"]["reason"], "user");
    let resumed = w.call(methods::FLOW_RUN_RESUME, json!({ "id": rid, "clear": ["deadline_ms"] })).await;
    assert_eq!(resumed["status"], "running");
    w.call(methods::FLOW_RUNS, json!({})).await;
    w.call(methods::FLOW_RUNS, json!({ "todo_id": tid, "active_only": true, "limit": 5 })).await;
    // 执行记录和 `gate` / `pause` 没有调度可以产生：直接写库，让 `FlowExec`、`FlowRun.gate`、`FlowRun.pause` 也按类型校验
    use anycon_daemon::flows::run_store::FlowExecKind;
    let mut agent_exec = anycon_protocol::FlowExec {
        lane: None,
        merge: None,
        remote_node: None,
        branch: None,
        seq: 1,
        node: "plan".into(),
        at: vec![anycon_protocol::FlowAt { node: "each".into(), index: 1 }],
        attempt: 2,
        status: anycon_protocol::FlowExecStatus::Failed,
        session_id: Some("sess_x".into()),
        input_sha: Some("a".repeat(40)),
        output_sha: Some("b".repeat(40)),
        outputs: [("verdict".to_string(), json!("pass")), ("steps".to_string(), json!([{ "title": "t" }]))].into(),
        draft: None,
        report: Some(anycon_protocol::FlowReport { text: "done".into(), truncated: true }),
        error: Some(anycon_protocol::FlowExecError { code: "bad_output".into() }),
        decided_by: None,
        started_ms: 5,
        finished_ms: Some(6),
    };
    agent_exec.draft = Some(vec![json!({ "title": "t" })]);
    td.ctx.store.flow_exec_insert(&rid, FlowExecKind::Agent, &agent_exec).await.unwrap();
    let gate_exec = anycon_protocol::FlowExec {
        lane: None,
        merge: None,
        remote_node: None,
        branch: None,
        seq: 2,
        node: "approve".into(),
        at: vec![],
        attempt: 1,
        status: anycon_protocol::FlowExecStatus::Waiting,
        session_id: None,
        input_sha: None,
        output_sha: None,
        outputs: Default::default(),
        draft: Some(vec![json!({ "title": "t", "what": "w", "done_when": "d" })]),
        report: None,
        error: None,
        decided_by: Some(anycon_protocol::TodoActor {
            kind: anycon_protocol::TodoSourceKind::Local,
            id: None,
            device_id: None,
            session_id: None,
        }),
        started_ms: 7,
        finished_ms: None,
    };
    td.ctx.store.flow_exec_insert(&rid, FlowExecKind::Gate, &gate_exec).await.unwrap();
    sqlx::query("UPDATE flow_runs SET status = 'waiting' WHERE id = ?")
        .bind(&rid)
        .execute(td.ctx.store.pool())
        .await
        .unwrap();
    let got = w.call(methods::FLOW_RUN_GET, json!({ "id": rid })).await;
    assert_eq!(got["run"]["gate"], json!({ "seq": 2, "node": "approve", "form": "review" }));
    assert_eq!(got["execs"][0]["report"]["truncated"], true);
    assert_eq!(got["execs"][1]["draft"][0]["title"], "t");
    let approved = w.call(methods::FLOW_GATE_ANSWER, json!({
        "run_id": rid, "seq": 2, "decision": "approve", "approved": [{ "title": "t", "what": "w", "done_when": "d" }]
    })).await;
    assert_eq!(approved["status"], "running");
    sqlx::query("UPDATE flow_runs SET status = 'paused', pause = ? WHERE id = ?")
        .bind(json!({ "reason": "loop_max", "node": "work", "seq": 1, "resume_at_ms": 123, "detail": "x" }).to_string())
        .bind(&rid)
        .execute(td.ctx.store.pool())
        .await
        .unwrap();
    let got = w.call(methods::FLOW_RUN_GET, json!({ "id": rid })).await;
    assert_eq!(got["run"]["pause"]["reason"], "loop_max");
    assert_eq!(got["run"]["last_seq"], 2);
    assert_eq!(got["flow"]["id"], "builtin:plan-build-review");
    w.call(methods::FLOW_CONFIG_GET, json!({})).await;
    w.call(methods::FLOW_CONFIG_SET, json!({ "daily_dispatches": 50 })).await;
    let c = w.call(methods::FLOW_RUN_CANCEL, json!({ "id": rid })).await;
    assert_eq!(c["status"], "cancelled");
}

/// 提炼的无决策点返回、运行中返回和有记录的列表都走真实 RPC；后端用离线替身。
async fn walk_rule_extract(w: &mut Walk<'_>) {
    let session = w.call(methods::SESSION_CREATE, json!({ "agent": "fake" })).await;
    let sid = session["id"].as_str().unwrap();
    let empty = w.call(methods::RULE_EXTRACT, json!({ "session_id": sid })).await;
    assert_eq!(empty["points"], 0);
    assert!(empty["run"].is_null());

    let seq = w.td.ctx.store.max_seq(sid).await.unwrap() + 1;
    w.td.ctx
        .store
        .append_event(&SessionEvent {
            session_id: sid.into(),
            seq,
            ts_ms: w.td.ctx.judge.clock().now(),
            turn_id: None,
            event: Event::PermissionResolved {
                request_id: "schema-extract".into(),
                option_id: Some("deny".into()),
                by_device: "schema".into(),
                answers: None,
                message: Some("Always write tests first".into()),
            },
        })
        .await
        .unwrap();
    let fake = FakeJudgeBackend::new([Ok(JudgeReply {
        text: json!({ "rules": [{ "text": "Write tests first", "seq": seq, "scope": "node" }] }).to_string(),
        usage: Usage { input_tokens: Some(12), output_tokens: Some(4), cost_usd: Some(0.01) },
    })]);
    w.td.ctx.judge.set_backend_factory(Arc::new(move |_| fake.clone()));
    for (key, value) in [
        (
            "judge.backends.local",
            "{kind='api',format='openai',model='fake',base_url='http://localhost:1',timeout='10s'}",
        ),
        ("judge.extract", "local"),
    ] {
        anycon_daemon::config::set_value(&w.td.paths, key, value).unwrap();
    }
    w.td.ctx.config.reload().unwrap();
    let started = w.call(methods::RULE_EXTRACT, json!({ "session_id": sid })).await;
    assert_eq!(started["points"], 1);
    assert_eq!(started["run"]["status"], "running");
    tokio::time::timeout(T, w.td.ctx.extractor.wait_idle()).await.unwrap();
    let listed = w.call(methods::RULE_EXTRACT_RUNS, json!({ "session_id": sid, "limit": 20 })).await;
    let runs = listed["runs"].as_array().unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0]["id"], started["run"]["id"]);
    assert_eq!(runs[0]["status"], "done");
    assert_eq!(runs[0]["added"].as_array().unwrap().len(), 1);
    assert_eq!(runs[0]["usage"]["input_tokens"], 12);
    assert_eq!(listed["used_today"], 1);
}

async fn walk_preview(w: &mut Walk<'_>, td: &TestDaemon, psid: &str) {
    // ---- 预览（ADR-39）：端口写进 allow_ports（热加载），签发、列出、列端口、作废
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let preview_port = listener.local_addr().unwrap().port();
    anycon_daemon::config::set_value(&td.paths, "preview.allow_ports", &format!("[{preview_port}]")).unwrap();
    td.ctx.config.reload().unwrap();
    let pt = w.call(methods::PREVIEW_OPEN, json!({ "port": preview_port, "session_id": psid })).await;
    assert_eq!(pt["port"], json!(preview_port));
    let pl = w.call(methods::PREVIEW_LIST, json!({})).await;
    assert_eq!(pl["previews"][0]["label"], pt["label"]);
    let pp = w.call(methods::PREVIEW_PORTS, json!({})).await;
    assert!(pp["ports"]
        .as_array()
        .unwrap()
        .iter()
        .any(|p| p["port"] == json!(preview_port) && p["source"] == json!("config")));
    let pp = w.call(methods::PREVIEW_PORTS, json!({ "include_blocked": true })).await;
    assert!(pp["blocked"].is_array());
    let set = w.call(methods::PREVIEW_SET_PORT_ALLOWED, json!({ "port": preview_port, "allowed": false })).await;
    assert_eq!(set["allow_ports"], json!([]));
    w.call(methods::PREVIEW_CLOSE, json!({ "label": pt["label"] })).await;
    drop(listener);
}

#[tokio::test]
async fn every_request_in_the_registry_answers_with_its_declared_result_type() {
    // 带 git 夹具：worktree / git 的请求（ADR-34）也要走一遍
    let td = TestDaemon::start_git(&[]).await;
    // 遍历自己往库里写流程的执行记录：不让调度器的真 pass 接手那次运行
    td.ctx.flows.hooks.no_passes.store(true, std::sync::atomic::Ordering::SeqCst);
    std::fs::write(td.workspace.join("hello.txt"), "hello").unwrap();
    let mut w = Walk::new(&td);

    // ---- node / agent
    w.call(methods::NODE_INFO, json!({})).await;
    let direct = w.call(methods::NODE_DIRECT_OPEN, json!({})).await;
    assert!(direct["expires_at_ms"].is_u64());
    w.call(methods::NODE_DIRECT_CLOSE, json!({ "trial_only": true })).await;
    w.call(methods::NODE_DEVICES, json!({})).await;
    w.call(methods::NODE_STATS, json!({})).await;
    w.call(methods::NODE_DOCTOR, json!({})).await;
    w.call(methods::AGENT_LIST, json!({})).await;
    td.fake.fork_supported.store(true, std::sync::atomic::Ordering::SeqCst);
    td.fake.import_supported.store(true, std::sync::atomic::Ordering::SeqCst);
    td.fake.task_control.store(true, std::sync::atomic::Ordering::SeqCst);
    w.call(methods::AGENT_LIST, json!({ "refresh": true })).await;
    w.call(methods::AGENT_DIAGNOSE, json!({ "id": "fake" })).await;
    let window = anycon_protocol::UsageWindow {
        window_minutes: Some(10_080),
        used_percent: 33,
        resets_at_ms: None,
        model: Some("fake-large".into()),
    };
    *td.fake.account_usage.lock().unwrap() = Some(Ok(vec![window]));
    w.call(methods::AGENT_USAGE, json!({})).await;
    w.call(methods::NODE_SET_AGENT_DEFAULTS, json!({ "agent": "fake", "mode": "yolo" })).await;

    // ---- 账号内接入（ADR-36）：单独一个函数（这个遍历测试的 future 已经很大，再往里塞会在 debug 下把栈撑爆）
    Box::pin(walk_enroll(&mut w, &td)).await;
    Box::pin(walk_config(&mut w, &td)).await;

    Box::pin(walk_workspace(&mut w, &td)).await;
    Box::pin(walk_session(&mut w)).await;
    Box::pin(walk_native_sessions(&mut w)).await;
    Box::pin(walk_todo(&mut w)).await;
    Box::pin(walk_rule(&mut w)).await;
    Box::pin(walk_rule_extract(&mut w)).await;
    Box::pin(walk_flow(&mut w, &td)).await;
    Box::pin(walk_twin(&mut w)).await;
    assert_eq!(w.call(methods::MIRROR_LINKS, json!({})).await, json!({"links":[]}));
    // 没有配对也能登记一条离线连接，`mirror.link_set` 的结果就能按 `MirrorLink` 校验
    td.seed_mirror_link("source", "Source").await;
    let on = w.call(methods::MIRROR_LINK_SET, json!({"node_id":"source","trust_reviewer":true})).await;
    assert_eq!((on["node_id"].as_str(), on["trust_reviewer"].as_bool()), (Some("source"), Some(true)));
    assert_eq!(w.call(methods::MIRROR_LINKS, json!({})).await["links"][0]["trust_reviewer"], json!(true));
    let off = w.call(methods::MIRROR_LINK_SET, json!({"node_id":"source","trust_reviewer":false})).await;
    assert!(off.get("trust_reviewer").is_none(), "false is omitted on the wire");
    Box::pin(walk_worktree(&mut w, &td)).await;
    let psid = Box::pin(walk_permission(&mut w)).await;
    Box::pin(walk_preview(&mut w, &td, &psid)).await;
    Box::pin(walk_integrations(&mut w, &td)).await;

    // ---- 每个请求方法要么调用过，要么在清单里写明了原因
    let not_called: BTreeSet<&str> = NOT_CALLED.iter().map(|(m, _)| *m).collect();
    let registry_requests: BTreeSet<&str> =
        REGISTRY.iter().filter(|m| m.direction == Direction::Request).map(|m| m.name).collect();
    for m in &not_called {
        assert!(registry_requests.contains(m), "NOT_CALLED names a method that is not a registry request: {m}");
        assert!(!w.called.contains(m), "{m} is called here after all; take it off NOT_CALLED");
    }
    for m in &registry_requests {
        assert!(
            w.called.contains(m) || not_called.contains(m),
            "{m} is neither called by this test nor listed in NOT_CALLED with a reason"
        );
    }
    // ---- daemon 实际发出的通知也按注册表里的 params 类型校验
    let seen = w.check_notifications();
    for want in [
        methods::AGENT_USAGE_CHANGED,
        methods::SESSION_EVENT,
        methods::SESSION_CHANGED,
        methods::PERMISSION_REQUEST,
        methods::PERMISSION_RESOLVED,
        methods::NODE_ENROLL_REQUESTED,
        methods::NODE_ENROLL_RESOLVED,
        methods::NODE_SECURITY_EVENT,
        methods::TODO_CHANGED,
        methods::TODO_EVENT,
        methods::TODO_STATE_CHANGED,
        methods::RULE_CHANGED,
        methods::RULE_EXTRACT_DONE,
        methods::FLOW_CHANGED,
        methods::FLOW_RUN_CHANGED,
        methods::FLOW_CONFIG_CHANGED,
        methods::TWIN_CHANGED,
        methods::TWIN_QUESTION,
    ] {
        assert!(seen.contains(want), "the walk should have produced {want}: {seen:?}");
    }
    td.shutdown().await;
}

/// 校验器本身是认真的：形状漂移的响应必须被抓到（否则上面的测试永远绿，什么也没守住）。
#[tokio::test]
async fn the_validator_rejects_a_response_that_drifted_from_its_type() {
    let td = TestDaemon::start().await;
    let mut w = Walk::new(&td);
    let info = w.call(methods::NODE_INFO, json!({})).await;
    assert!(w.validator("NodeInfo", "x").is_valid(&info));
    let mut renamed = info.clone();
    let v = renamed.as_object_mut().unwrap().remove("node_id").unwrap();
    renamed["nodeId"] = v;
    assert!(!w.validator("NodeInfo", "x").is_valid(&renamed), "a renamed field");
    let mut wrong_type = info.clone();
    wrong_type["protocol_version"] = json!("1");
    assert!(!w.validator("NodeInfo", "x").is_valid(&wrong_type), "a field of the wrong type");
    let mut with_os = info.clone();
    with_os["os"] =
        json!({ "name": "Windows 11 Pro", "version": "11 (26300)", "arch": "aarch64", "daemon_arch": "x86_64" });
    assert!(w.validator("NodeInfo", "x").is_valid(&with_os));
    with_os["os"]["arch"] = json!(64);
    assert!(!w.validator("NodeInfo", "x").is_valid(&with_os), "machine architecture must be a string");
    // 嵌套的 `$ref`（capabilities）也解析得到
    let mut nested = info;
    nested["capabilities"] = json!({ "unexpected": 1 });
    assert!(!w.validator("NodeInfo", "x").is_valid(&nested), "a nested type through $ref");
    assert!(!w.validator("Empty", "x").is_valid(&Value::Null), "null is not an Empty result");
    td.shutdown().await;
}

#[tokio::test]
async fn node_info_includes_the_same_os_for_twin_and_mirror_devices() {
    let td = TestDaemon::start().await;
    let mut w = Walk::new(&td);
    let full = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let info = w.call(methods::NODE_INFO, json!({})).await;
            if info.get("os").is_some() {
                break info;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("startup OS probe");
    for mut device in [td.twin_device_client("twin", "Twin").await, td.mirror_device_client("mirror", "Mirror").await] {
        let info: Value = device.call(&td, methods::NODE_INFO, json!({})).await.unwrap();
        w.check("NodeInfo", &info, methods::NODE_INFO);
        assert_eq!(info["os"], full["os"]);
        assert_eq!(info["platform"], full["platform"]);
        for key in ["workspace_root", "workspace_roots", "judge", "update", "update_available", "direct"] {
            assert!(info.get(key).is_none(), "{key}");
        }
    }
    td.shutdown().await;
}

/// Twin 的七个请求和两种通知都使用实际结果进行 schema 校验。
async fn walk_twin(w: &mut Walk<'_>) {
    w.td.fake.declare_no_push.store(true, std::sync::atomic::Ordering::SeqCst);
    w.call(methods::AGENT_LIST, json!({"refresh":true})).await;
    anycon_daemon::config::set_value(&w.td.paths, "judge.triage", "local").unwrap();
    w.td.ctx.config.reload().unwrap();
    w.call(methods::TWIN_GET, json!({})).await;
    w.call(methods::TWIN_SET, json!({"projects":["todoproj"],"agent":"fake","mode":"ask"})).await;
    let id = uuid::Uuid::new_v4().to_string();
    w.call(methods::TODO_ADD, json!({"id":id,"title":"a preference","project":"todoproj","handler":"twin"})).await;
    let question = json!({
        "id": id,
        "action": "ask_user",
        "reason": "Need your preference",
        "question": "Which approach?",
        "options": ["A", "B"],
    });
    let backend = FakeJudgeBackend::new([
        Ok(JudgeReply { text: json!({"items": [question]}).to_string(), ..Default::default() }),
        Ok(JudgeReply { text: "{\"items\":[]}".into(), ..Default::default() }),
    ]);
    w.td.ctx.judge.set_backend_factory(Arc::new(move |_| backend.clone()));
    w.call(methods::TWIN_WAKE, json!({})).await;
    w.td.ctx.judge.clock().set(anycon_daemon::util::now_ms() + 61_000);
    w.td.ctx.twin.poll(&w.td.ctx).await.unwrap();
    w.td.ctx.twin.wait_idle().await;
    let questions = w.call(methods::TWIN_QUESTIONS, json!({"open_only":true})).await;
    let qid = questions["questions"][0]["id"].clone();
    assert!(qid.is_string());
    w.call(methods::TWIN_ANSWER, json!({"id":qid,"answer":"A"})).await;
    w.call(methods::TWIN_DRY_RUN, json!({})).await;
    w.call(methods::TWIN_RUNS, json!({"limit":20})).await;
    w.call(methods::TWIN_STATS, json!({"days":3})).await;
    w.call(methods::TWIN_DELETE_RUNS, json!({"from_ms":0,"to_ms":1})).await;
    w.call(methods::TWIN_SET, json!({"paused":true})).await;
    // 没有 Twin 连接时 `twin.links` 是空列表（有连接的在 tests/twin_links.rs）
    let links = w.call(methods::TWIN_LINKS, json!({})).await;
    assert_eq!(links["links"], json!([]));
    // Twin 连接（§ 27.3）：一台 Twin 设备的范围用 `requester` 读写；`twin.peer_status` 只给 Twin 设备自己的连接，用它的身份调
    let device = w.td.twin_device_client("twin-walk", "A's twin").await;
    w.call(methods::TWIN_SET, json!({"requester":"twin-walk","projects":["todoproj"],"agent":"fake"})).await;
    let scope = w.call(methods::TWIN_GET, json!({"requester":"twin-walk"})).await;
    assert_eq!(scope["scope"]["projects"], json!(["todoproj"]));
    let human = std::mem::replace(&mut w.c, device);
    let status = w.call(methods::TWIN_PEER_STATUS, json!({})).await;
    assert_eq!(status["projects"], json!(["todoproj"]));
    w.c = human;
}

#[tokio::test]
async fn mirror_requests_and_notifications_match_the_schema() {
    let td = TestDaemon::start_mock(&[], false).await;
    let mut w = Walk::new(&td);
    let id = "f39b37c8-2a68-4e36-9cdf-1c548fef099e";
    let turn = json!({"type":"user","generation":"2b487c04-fcbb-4871-a61a-46d1607af423","sequence":1});
    let info = w.call(methods::NODE_INFO, json!({})).await;
    assert_eq!(info["mirror_source"], true);
    assert_eq!(info["capabilities"]["mirror_source"], true);
    assert_eq!(info["mirror_target"], true);
    assert_eq!(info["capabilities"]["mirror_target"], true);

    let b = td.mirror_device_client("mirror-walk", "B").await;
    w.call(methods::MIRROR_SCOPE_SET, json!({"requester":"mirror-walk","agents":["mock"]})).await;
    w.call(methods::MIRROR_SCOPE_GET, json!({"requester":"mirror-walk"})).await;
    let human = std::mem::replace(&mut w.c, b);
    let status = w.c.wait_notification(T, |n| n.method == methods::MIRROR_STATUS_CHANGED).await.unwrap();
    let spec = REGISTRY.iter().find(|spec| spec.name == methods::MIRROR_STATUS_CHANGED).unwrap();
    assert_eq!((spec.direction, spec.params, spec.result), (Direction::Notification, Some("Empty"), None));
    w.check(spec.params.unwrap(), &status.params, methods::MIRROR_STATUS_CHANGED);
    assert_eq!(status.params, json!({}));
    w.call(methods::MIRROR_STATUS, json!({})).await;
    w.call(
        methods::MIRROR_SPAWN,
        json!({
            "run_id":id,"agent":"mock","settings":{},"context":{"environment":"remote"},
            "tools":[{"name":"Read","description":"read remotely","read_only":true,"input_schema":{"type":"object"}}]
        }),
    )
    .await;
    let attached = w.call(methods::MIRROR_ATTACH, json!({"run_id":id,"after_seq":0})).await;
    assert_eq!(attached, json!({"gap":false}));
    w.call(methods::MIRROR_SET_SETTINGS, json!({"run_id":id,"settings":{}})).await;
    w.call(methods::MIRROR_RESPOND, json!({"run_id":id,"request_id":"unknown","decision":{}})).await;
    w.call(methods::MIRROR_RESULT, json!({"run_id":id,"call_id":"unknown","content":[],"is_error":false})).await;
    let token = td.mirror_workspace_token(id);
    let mut local = Walk::new(&td);
    local.call(methods::MIRROR_TOOL_LIST, json!({"token":token})).await;
    local.call(methods::MIRROR_TOOL_CANCEL, json!({"token":token,"id":"unknown"})).await;
    let tool = local.call(methods::MIRROR_TOOL_CALL, json!({"token":token,"id":"1","tool":"Read","input":{}}));
    let reply =
        async {
            let call = w.c.wait_notification(T, |n| n.method == methods::MIRROR_CALL).await.unwrap();
            w.call(methods::MIRROR_RESULT, json!({
            "run_id":id,"call_id":call.params["call_id"],"content":[{"type":"text","text":"ok"}],"is_error":false
        })).await;
        };
    tokio::time::timeout(T, async { tokio::join!(tool, reply) }).await.unwrap();
    w.call(methods::MIRROR_SEND, json!({"run_id":id,"turn":turn,"message_id":"m","text":"ws Read {}"})).await;
    let call = w.c.wait_notification(T, |n| n.method == methods::MIRROR_CALL).await.unwrap();
    w.check("MirrorCall", &call.params, methods::MIRROR_CALL);
    w.call(methods::MIRROR_CANCEL, json!({"run_id":id,"turn":turn})).await;
    let withdrawn = w.c.wait_notification(T, |n| n.method == methods::MIRROR_CALL_CANCEL).await.unwrap();
    w.check("MirrorCallCancel", &withdrawn.params, methods::MIRROR_CALL_CANCEL);
    let event = w.c.wait_notification(T, |n| n.method == methods::MIRROR_EVENT).await.unwrap();
    w.check("MirrorEventNotice", &event.params, methods::MIRROR_EVENT);
    w.call(methods::MIRROR_ACK, json!({"run_id":id,"seq":event.params["seq"]})).await;

    w.call(methods::MIRROR_SHUTDOWN, json!({"run_id":id})).await;
    let attached = w.call(methods::MIRROR_ATTACH, json!({"run_id":id,"after_seq":0})).await;
    assert_eq!(attached, json!({"gap":true}));
    w.call(methods::MIRROR_FORGET, json!({"run_id":id})).await;

    w.c = human;
    for (method, params, code, reason) in [
        (methods::NODE_MIRROR_LINK_CODE, json!({}), anycon_protocol::ErrorCode::Unsupported, None),
        (
            methods::MIRROR_LINK,
            json!({"code":"A","node_id":"n"}),
            anycon_protocol::ErrorCode::Unsupported,
            Some("no_hub"),
        ),
        (methods::MIRROR_UNLINK, json!({"node_id":"n"}), anycon_protocol::ErrorCode::NotFound, None),
        (
            methods::MIRROR_LINK_SET,
            json!({"node_id":"n","trust_reviewer":false}),
            anycon_protocol::ErrorCode::NotFound,
            None,
        ),
    ] {
        let error = w.c.call::<Value>(&td, method, params).await.unwrap_err();
        assert_eq!(error.stable_code(), Some(code), "{method}");
        assert_eq!(error.data.and_then(|d| d.reason).as_deref(), reason, "{method}");
    }
    td.shutdown().await;
}
