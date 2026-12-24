//! 会话里的 agent 替用户派发清单项、开始流程运行（`todo.dispatch` / `flow.start` 的 `origin_session`，
//! docs/spec/daemon.md § 22.9）：什么时候接受、发起者怎么记、哪些东西它动不了。
//! 用测试里的假 adapter：第一条消息里有 `hold` 的一轮一直跑到测试放行，别的消息一轮就结束。

use std::time::{Duration, Instant};

use anycon_daemon::store::PeerRow;
use anycon_daemon::testutil::{TestClient, TestDaemon};
use anycon_protocol::*;
use serde_json::{json, Value};

const T: Duration = Duration::from_secs(20);
const BUILTIN: &str = "builtin:plan-build-review";

fn id() -> String {
    uuid::Uuid::new_v4().to_string()
}

/// （错误码, field, reason）
fn shape(e: &RpcError) -> (ErrorCode, Option<String>, Option<String>) {
    let d = *e.data.clone().expect("error data");
    (d.code, d.field, d.reason)
}

fn refused(reason: &str) -> (ErrorCode, Option<String>, Option<String>) {
    (ErrorCode::Forbidden, Some("origin_session".into()), Some(reason.into()))
}

async fn new_todo(td: &TestDaemon, c: &mut TestClient, title: &str, extra: Value) -> Todo {
    let mut p = json!({ "id": id(), "title": title, "project": "proj" });
    for (k, v) in extra.as_object().cloned().unwrap_or_default() {
        p[k] = v;
    }
    c.call(td, methods::TODO_ADD, p).await.unwrap()
}

async fn get_todo(td: &TestDaemon, c: &mut TestClient, todo: &str) -> Todo {
    c.call(td, methods::TODO_GET, json!({ "id": todo })).await.unwrap()
}

async fn history(td: &TestDaemon, c: &mut TestClient, todo: &str) -> Vec<TodoEvent> {
    let r: TodoHistoryResult = c.call(td, methods::TODO_HISTORY, json!({ "id": todo, "limit": 200 })).await.unwrap();
    r.events
}

async fn wait_status(td: &TestDaemon, c: &mut TestClient, sid: &str, want: SessionStatus) {
    let t = Instant::now();
    loop {
        let s: SessionSummary = c.call(td, methods::SESSION_GET, json!({ "session_id": sid })).await.unwrap();
        if s.status == want {
            return;
        }
        assert!(t.elapsed() < T, "timed out waiting for session status {want:?}; it is {:?}", s.status);
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

/// 一个人开的会话；`prompt` 里有 `hold` 时它的第一轮一直在跑。
async fn open_session(td: &TestDaemon, c: &mut TestClient, prompt: &str) -> SessionSummary {
    let s: SessionSummary = c
        .call(
            td,
            methods::SESSION_CREATE,
            json!({ "agent": "fake", "project": "proj", "prompt": prompt, "message_id": id() }),
        )
        .await
        .unwrap();
    let want = if prompt.contains("hold") { SessionStatus::Running } else { SessionStatus::Idle };
    wait_status(td, c, &s.id, want).await;
    s
}

/// 缺省不要「不 push」：假 adapter 没有声明这个选项。
async fn dispatch_for(
    td: &TestDaemon,
    c: &mut TestClient,
    todo: &str,
    origin: &str,
    extra: Value,
) -> Result<TodoDispatchResult, RpcError> {
    let mut p = json!({ "id": todo, "agent": "fake", "no_push": false, "origin_session": origin });
    for (k, v) in extra.as_object().cloned().unwrap_or_default() {
        p[k] = v;
    }
    c.call(td, methods::TODO_DISPATCH, p).await
}

async fn audit(td: &TestDaemon, action: &str) -> Vec<AuditEntry> {
    td.ctx.audit.query(None, None, 1000).await.into_iter().filter(|e| e.action == action).collect()
}

fn dispatched_by(h: &[TodoEvent]) -> Vec<TodoActor> {
    h.iter()
        .filter_map(|e| match &e.data {
            TodoEventData::Dispatched { by, .. } => Some(by.clone()),
            _ => None,
        })
        .collect()
}

async fn setup() -> (TestDaemon, TestClient) {
    let td = TestDaemon::start_git(&[]).await;
    std::fs::create_dir_all(td.workspace.join("proj")).unwrap();
    let c = td.local_cli_client();
    (td, c)
}

#[tokio::test]
async fn a_dispatch_from_a_turn_a_person_opened_is_recorded_as_theirs_through_the_session() {
    let (td, mut c) = setup().await;
    let origin = open_session(&td, &mut c, "please hold while I think").await;
    let t = new_todo(&td, &mut c, "Keep it on hold", json!({})).await;

    let r = dispatch_for(&td, &mut c, &t.id, &origin.id, json!({})).await.unwrap();
    // 「经过」里的发起者是开那一轮的人，另带会话 id
    let by = TodoActor { kind: TodoSourceKind::Local, id: None, device_id: None, session_id: Some(origin.id.clone()) };
    assert_eq!(dispatched_by(&history(&td, &mut c, &t.id).await), vec![by]);
    // 新会话记下是哪个会话开出来的
    assert_eq!(r.session.origin_session.as_deref(), Some(origin.id.as_str()));
    assert_eq!(r.session.todo_id.as_deref(), Some(t.id.as_str()));
    // 审计：调用方是本机连接，`detail` 里写明替谁、从哪个会话
    let a = audit(&td, "todo.dispatch").await;
    assert_eq!(a.len(), 1);
    assert_eq!(a[0].detail["origin_session"], json!(origin.id));
    assert_eq!(a[0].detail["on_behalf_of"], json!({ "kind": "local" }));

    // 被派出来的会话自己不能再替用户派发：它的第一轮是派发消息开的，它又是别的会话开出来的
    wait_status(&td, &mut c, &r.session.id, SessionStatus::Running).await;
    let second = new_todo(&td, &mut c, "Second item", json!({})).await;
    let e = dispatch_for(&td, &mut c, &second.id, &r.session.id, json!({})).await.unwrap_err();
    assert_eq!(shape(&e), refused("turn"));
    assert!(get_todo(&td, &mut c, &second.id).await.sessions.is_empty());

    td.fake.handle(0).release();
    td.fake.last_handle().release();
    td.shutdown().await;
}

#[tokio::test]
async fn a_dispatch_is_refused_when_no_person_opened_the_running_turn() {
    let (td, mut c) = setup().await;
    let t = new_todo(&td, &mut c, "Plain item", json!({})).await;
    let sessions_before = {
        let r: SessionListResult = c.call(&td, methods::SESSION_LIST, json!({})).await.unwrap();
        r.sessions.len()
    };

    // 这个节点上没有这个会话
    let e = dispatch_for(&td, &mut c, &t.id, "sess_doesnotexist0000000000", json!({})).await.unwrap_err();
    assert_eq!(shape(&e), refused("not_found"));

    // 那一轮已经结束：没有进行中的一轮
    let idle = open_session(&td, &mut c, "say hello").await;
    let e = dispatch_for(&td, &mut c, &t.id, &idle.id, json!({})).await.unwrap_err();
    assert_eq!(shape(&e), refused("turn"));

    // Twin 派出的会话：没有人在这个会话里
    let unattended = open_session(&td, &mut c, "hold for the twin").await;
    sqlx::query("INSERT INTO twin_sessions (session_id, todo_id, requester, created_ms) VALUES (?, ?, 'local', 1)")
        .bind(&unattended.id)
        .bind(&t.id)
        .execute(td.ctx.store.pool())
        .await
        .unwrap();
    let e = dispatch_for(&td, &mut c, &t.id, &unattended.id, json!({})).await.unwrap_err();
    assert_eq!(shape(&e), refused("unattended"));

    // 自报了 mcp 的连接照旧不能派发，带不带 `origin_session` 都一样
    let attended = open_session(&td, &mut c, "hold for a person").await;
    let mut mcp = td.local_mcp_client();
    let e = dispatch_for(&td, &mut mcp, &t.id, &attended.id, json!({})).await.unwrap_err();
    assert_eq!(e.stable_code(), Some(ErrorCode::Forbidden));
    assert_eq!(e.data.as_ref().and_then(|d| d.field.clone()), None);

    // 全部拒绝之后什么都没变：没有派发、没有多出会话、没有「经过」和审计
    let after = get_todo(&td, &mut c, &t.id).await;
    assert_eq!((after.sessions.len(), after.updated_ms), (0, t.updated_ms));
    assert!(history(&td, &mut c, &t.id).await.is_empty());
    assert!(audit(&td, "todo.dispatch").await.is_empty());
    let r: SessionListResult = c.call(&td, methods::SESSION_LIST, json!({})).await.unwrap();
    assert_eq!(r.sessions.len(), sessions_before + 3);

    td.fake.handle(1).release();
    td.fake.last_handle().release();
    td.shutdown().await;
}

#[tokio::test]
async fn a_dispatch_for_the_user_cannot_use_a_dangerous_mode_or_accept_an_item() {
    let td = TestDaemon::start_git(&[("permissions.allow_dangerous_modes", "true")]).await;
    std::fs::create_dir_all(td.workspace.join("proj")).unwrap();
    let mut c = td.local_cli_client();
    let origin = open_session(&td, &mut c, "please hold").await;

    // 危险模式：人自己派发可以（节点允许时），替用户派发不行
    let t = new_todo(&td, &mut c, "Risky item", json!({})).await;
    let e = dispatch_for(&td, &mut c, &t.id, &origin.id, json!({ "settings": { "mode": "yolo" } })).await.unwrap_err();
    assert_eq!(shape(&e), (ErrorCode::Invalid, Some("settings.mode".into()), Some("dangerous".into())));
    assert!(get_todo(&td, &mut c, &t.id).await.sessions.is_empty());

    // agent 记的、还没收下的项：能派发，但收下仍然只由人做
    let noted = new_todo(&td, &mut c, "Noted by an agent", json!({ "agent": true })).await;
    assert!(noted.unreviewed);
    let r = dispatch_for(&td, &mut c, &noted.id, &origin.id, json!({})).await.unwrap();
    assert!(r.todo.unreviewed);
    assert_eq!(r.todo.updated_ms, noted.updated_ms);
    // 人自己派发照旧算收下
    let mine = new_todo(&td, &mut c, "Noted again", json!({ "agent": true })).await;
    let r: TodoDispatchResult =
        c.call(&td, methods::TODO_DISPATCH, json!({ "id": mine.id, "agent": "fake", "no_push": false })).await.unwrap();
    assert!(!r.todo.unreviewed);

    td.fake.handle(0).release();
    td.shutdown().await;
}

#[tokio::test]
async fn the_person_is_the_paired_device_that_opened_the_turn() {
    let (td, mut c) = setup().await;
    // 一台已配对的设备在会话里发了消息；agent 的命令走本机连接
    td.ctx
        .peers
        .add_test_peer(PeerRow {
            device_id: "dev-phone".into(),
            pubkey: [7; 32],
            name: "phone".into(),
            kind: DeviceKind::Web,
            paired_at_ms: 1,
            last_seen_ms: None,
        })
        .await;
    let mut phone = td.hub_client("dev-phone", "phone");
    let origin = open_session(&td, &mut phone, "please hold").await;
    let t = new_todo(&td, &mut c, "From the phone", json!({})).await;
    dispatch_for(&td, &mut c, &t.id, &origin.id, json!({})).await.unwrap();
    let by = TodoActor {
        kind: TodoSourceKind::Device,
        id: None,
        device_id: Some("dev-phone".into()),
        session_id: Some(origin.id.clone()),
    };
    assert_eq!(dispatched_by(&history(&td, &mut c, &t.id).await), vec![by]);
    let a = audit(&td, "todo.dispatch").await;
    assert_eq!(a[0].detail["on_behalf_of"], json!({ "kind": "device", "device_id": "dev-phone" }));
    assert_eq!(a[0].device_id, "local");

    // 开轮的设备不在配对列表里（比如已经被吊销）：不算人
    let mut gone = td.hub_client("dev-gone", "gone");
    let stale = open_session(&td, &mut gone, "hold again").await;
    let other = new_todo(&td, &mut c, "From nobody", json!({})).await;
    let e = dispatch_for(&td, &mut c, &other.id, &stale.id, json!({})).await.unwrap_err();
    assert_eq!(shape(&e), refused("turn"));

    td.fake.handle(0).release();
    td.fake.last_handle().release();
    td.shutdown().await;
}

#[tokio::test]
async fn a_flow_run_started_for_the_user_names_the_session_and_follows_the_same_check() {
    let mut td = TestDaemon::start_git(&[]).await;
    // 只看 `flow.start` 写下了什么：不让调度器接手
    td.set_flow_boot(anycon_daemon::flows::sched::FlowBoot { no_passes: true, pass: None });
    td.new_repo("proj");
    let mut c = td.local_cli_client();
    let roles =
        json!({ "planner": { "no_push": false }, "coder": { "no_push": false }, "reviewer": { "no_push": false } });
    let start = |todo: &str, origin: &str| json!({ "todo_id": todo, "flow_id": BUILTIN, "roles": roles, "origin_session": origin });

    // 没有进行中的、人开的一轮：拒绝，什么都不留下
    let idle = open_session(&td, &mut c, "say hello").await;
    let t = new_todo(&td, &mut c, "Zebra item", json!({ "agent": true })).await;
    let e = c.call::<FlowStartResult>(&td, methods::FLOW_START, start(&t.id, &idle.id)).await.unwrap_err();
    assert_eq!(shape(&e), refused("turn"));
    assert!(get_todo(&td, &mut c, &t.id).await.runs.is_empty());
    assert!(audit(&td, "flow.start").await.is_empty());

    // 人开的一轮还在跑：开始，发起者带会话 id；这一项仍然是没收下的
    let origin = open_session(&td, &mut c, "please hold").await;
    let r: FlowStartResult = c.call(&td, methods::FLOW_START, start(&t.id, &origin.id)).await.unwrap();
    let by = TodoActor { kind: TodoSourceKind::Local, id: None, device_id: None, session_id: Some(origin.id.clone()) };
    assert_eq!(r.run.started_by, by);
    assert!(r.todo.unreviewed);
    let started: Vec<TodoActor> = history(&td, &mut c, &t.id)
        .await
        .into_iter()
        .filter_map(|e| match e.data {
            TodoEventData::FlowStarted { by, .. } => Some(by),
            _ => None,
        })
        .collect();
    assert_eq!(started, vec![by]);
    let a = audit(&td, "flow.start").await;
    assert_eq!(a.len(), 1);
    assert_eq!(a[0].detail["origin_session"], json!(origin.id));
    assert_eq!(a[0].detail["on_behalf_of"], json!({ "kind": "local" }));

    td.fake.last_handle().release();
    td.shutdown().await;
}

#[tokio::test]
async fn the_node_advertises_the_capability() {
    let (td, mut c) = setup().await;
    let info: NodeInfo = c.call(&td, methods::NODE_INFO, json!({})).await.unwrap();
    assert!(info.capabilities.dispatch_from_session);
    td.shutdown().await;
}
