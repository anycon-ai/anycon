//! 通过 RPC 手工扮演项目节点 B，用 mock 验证源节点的运行。

use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anycon_agent_api::{AgentEvent, DisconnectReason, ResumeHandle};
use anycon_daemon::clients::{ClientSink, MirrorBytes};
use anycon_daemon::mirror::serve::ALLOWED;
use anycon_daemon::testutil::{assert_mode, AdapterErrorKind, HandleLog, MirrorLimits, TestClient, TestDaemon};
use anycon_protocol::methods::*;
use anycon_protocol::{
    ErrorCode, MirrorScopeGetResult, MirrorStatus, RpcError, RpcId, RpcMessage, RpcNotification, RpcRequest,
};
use serde_json::{json, Value};
use tokio::sync::mpsc;

const WAIT: Duration = Duration::from_secs(5);
const RUN: &str = "66a14509-dc74-4c23-8593-d83957d3dc51";
const RUN_B: &str = "7ebdc8cb-003b-4f50-8d92-0918976c2b84";
const RUN_C: &str = "8163d2c7-563b-4134-9c98-c163dcc8bc18";
const OTHER_RUN: &str = "30c43d94-7e2b-401b-ada6-81796440875d";

fn assert_error(err: RpcError, code: ErrorCode, reason: Option<&str>) {
    assert_eq!(err.stable_code(), Some(code), "{err:?}");
    assert_eq!(err.data.as_ref().and_then(|d| d.reason.as_deref()), reason, "{err:?}");
}

async fn start(max_concurrent: &str) -> TestDaemon {
    TestDaemon::start_mock(&[("sessions.max_concurrent", max_concurrent)], false).await
}

async fn grant(td: &TestDaemon, human: &mut TestClient, requester: &str, changes: Value) -> Value {
    let mut p = changes;
    p["requester"] = json!(requester);
    rpc(td, human, MIRROR_SCOPE_SET, p).await
}

fn spawn_params(id: &str) -> Value {
    json!({
        "run_id": id, "agent": "mock", "settings": {},
        "context": {"environment": "remote environment"},
        "tools": [{"name": "Read", "description": "read remotely", "input_schema": {"type":"object"}, "read_only": true}]
    })
}

fn fake_spawn(id: &str) -> Value {
    let mut p = spawn_params(id);
    p["agent"] = json!("fake");
    p
}

/// mock 的审查器只在测试里、按 daemon 实例通过它自己的 agent 配置打开（见 `REVIEWER_ENV`）。
const MOCK_REVIEWER: (&str, &str) = ("agents.mock.env.ANYCON_MOCK_REVIEWER", "\"1\"");

async fn fake_fixture(limits: MirrorLimits) -> (TestDaemon, TestClient, TestClient) {
    let td = TestDaemon::start_mirror_serve(&[("sessions.max_concurrent", "5"), MOCK_REVIEWER]).await;
    td.set_mirror_limits(limits);
    let mut human = td.local_cli_client();
    let b = td.mirror_device_client("b", "B").await;
    grant(&td, &mut human, "b", json!({"agents":["fake","mock"],"max_runs":4})).await;
    (td, human, b)
}

async fn attach(td: &TestDaemon, b: &mut TestClient, id: &str, after_seq: u64) -> bool {
    rpc(td, b, MIRROR_ATTACH, json!({"run_id":id,"after_seq":after_seq})).await["gap"].as_bool().unwrap()
}

async fn ack(td: &TestDaemon, b: &mut TestClient, id: &str, seq: u64) {
    rpc(td, b, MIRROR_ACK, json!({"run_id":id,"seq":seq})).await;
}

async fn title(log: &HandleLog, title: &str) {
    log.inject(AgentEvent::Title(title.into())).await;
}

async fn expect_title(b: &mut TestClient, id: &str, seq: u64, title: &str) {
    let n = next(b).await;
    assert_eq!(n.method, MIRROR_EVENT);
    assert_eq!(n.params, json!({"run_id":id,"seq":seq,"event":{"type":"title","title":title}}));
}

// 驱动优先读取已排队的 adapter 事件，再处理这条无副作用的命令。
async fn flush_events(td: &TestDaemon, b: &mut TestClient, id: &str) {
    rpc(td, b, MIRROR_CANCEL, json!({"run_id":id,"turn":turn(999)})).await;
}

fn turn(sequence: u64) -> Value {
    json!({"type":"user","generation":"8bc6c4bc-22ff-4713-9a68-82de0b245a47","sequence":sequence})
}

fn input(id: &str, sequence: u64, text: &str) -> Value {
    json!({"run_id":id,"turn":turn(sequence),"message_id":format!("msg-{sequence}"),"text":text})
}

async fn rpc(td: &TestDaemon, client: &mut TestClient, method: &str, p: Value) -> Value {
    client.call(td, method, p).await.unwrap_or_else(|error| panic!("{method}: {error:?}"))
}

async fn rejection(td: &TestDaemon, client: &mut TestClient, method: &str, p: Value, reason: &str) {
    assert_error(client.call::<Value>(td, method, p).await.unwrap_err(), ErrorCode::Invalid, Some(reason));
}

async fn next(client: &mut TestClient) -> RpcNotification {
    client.wait_notification(WAIT, |n| n.method != MIRROR_STATUS_CHANGED).await.expect("mirror run notice")
}

async fn event(client: &mut TestClient, kind: &str) -> Value {
    client
        .wait_notification(WAIT, |n| n.method == MIRROR_EVENT && n.params["event"]["type"] == kind)
        .await
        .expect("mirror event")
        .params["event"]
        .clone()
}

async fn result(td: &TestDaemon, client: &mut TestClient, call: &Value, text: &str, is_error: bool) {
    rpc(
        td,
        client,
        MIRROR_RESULT,
        json!({
            "run_id":call["run_id"],"call_id":call["call_id"],
            "content":[{"type":"text","text":text}],"is_error":is_error
        }),
    )
    .await;
}

#[tokio::test]
async fn only_mirror_devices_can_request_runs_and_only_people_can_change_scope() {
    let td = start("3").await;
    let mut human = td.local_cli_client();
    let mut mcp = td.local_mcp_client();
    let mut twin = td.twin_device_client("twin", "Twin").await;
    let mut mirror = td.mirror_device_client("b", "B").await;
    for method in ALLOWED.iter().copied().filter(|m| *m != NODE_INFO) {
        for client in [&mut human, &mut mcp, &mut twin] {
            let err = client.call::<Value>(&td, method, json!({})).await.unwrap_err();
            assert_error(err, ErrorCode::Forbidden, Some("not_mirror_device"));
        }
    }
    for method in [MIRROR_SCOPE_GET, MIRROR_SCOPE_SET] {
        for client in [&mut mcp, &mut twin, &mut mirror] {
            let err = client.call::<Value>(&td, method, json!({"requester":"b"})).await.unwrap_err();
            assert_eq!(err.stable_code(), Some(ErrorCode::Forbidden));
        }
        for requester in ["unknown", "twin"] {
            let err = human.call::<Value>(&td, method, json!({"requester":requester})).await.unwrap_err();
            assert_error(err, ErrorCode::NotFound, None);
        }
    }
    td.shutdown().await;
}

#[tokio::test]
async fn validates_scope_run_ids_payloads_and_quota() {
    let td = start("3").await;
    let mut human = td.local_cli_client();
    let mut b = td.mirror_device_client("b", "B").await;
    let mut c = td.mirror_device_client("c", "C").await;

    let scope: MirrorScopeGetResult = human.call(&td, MIRROR_SCOPE_GET, json!({"requester":"b"})).await.unwrap();
    assert_eq!(
        serde_json::to_value(scope).unwrap(),
        json!({
            "scope":{"paused":false,"agents":[],"models":[],"max_runs":2,"daily_turns":200,
                "daily_checks":20,"max_checks":1},
            "used_turns":0,"used_checks":0
        })
    );
    assert!(rpc(&td, &mut b, MIRROR_STATUS, json!({})).await["agents"].as_array().unwrap().is_empty());
    rejection(&td, &mut b, MIRROR_SPAWN, spawn_params(RUN), "out_of_scope").await;
    // 远程检查按 `check_id` 认归属，不带 `run_id`（tests/mirror_checks.rs）
    let without_run = [NODE_INFO, MIRROR_STATUS, MIRROR_CHECK_START, MIRROR_CHECK_GET, MIRROR_CHECK_CANCEL];
    for method in ALLOWED.iter().copied().filter(|m| !without_run.contains(m)) {
        for p in [json!({}), json!({"run_id":12}), json!({"run_id":"../dir"}), json!({"run_id":RUN.to_uppercase()})] {
            let err = b.call::<Value>(&td, method, p).await.unwrap_err();
            assert_eq!(err.stable_code(), Some(ErrorCode::Invalid), "{method}");
            assert_eq!(err.data.unwrap().field.as_deref(), Some("run_id"), "{method}");
        }
    }
    assert!(!td.ctx.paths.home.join("mirror").exists());

    for (field, value) in [
        ("agents", json!(["bad/name"])),
        ("agents", json!(vec!["mock"; 33])),
        ("models", json!(["é".repeat(65)])),
        ("max_runs", json!(-1)),
        ("max_runs", json!(0)),
        ("max_runs", json!(17)),
        ("daily_turns", json!(-1)),
        ("daily_turns", json!(100_001)),
    ] {
        let mut p = json!({"requester":"b"});
        p[field] = value;
        let err = human.call::<Value>(&td, MIRROR_SCOPE_SET, p).await.unwrap_err();
        assert_eq!(err.stable_code(), Some(ErrorCode::Invalid));
        assert_eq!(err.data.unwrap().field.as_deref(), Some(field));
    }
    grant(&td, &mut human, "b", json!({"agents":["mock","codex","missing"],"max_runs":1,"models":["mock-small"]}))
        .await;
    grant(&td, &mut human, "c", json!({"agents":["mock"]})).await;
    let status: MirrorStatus = b.call(&td, MIRROR_STATUS, json!({})).await.unwrap();
    assert!(status.enabled && !status.paused);
    assert_eq!(status.remaining_runs, 1);
    assert_eq!(status.remaining_turns, 200);
    assert_eq!(status.agents.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(), ["mock"]);
    assert_eq!(status.agents[0].models.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), ["mock-small"]);

    let mut denied = spawn_params(RUN);
    denied["settings"]["model"] = json!("mock-large");
    rejection(&td, &mut b, MIRROR_SPAWN, denied, "out_of_scope").await;
    let mut unavailable = spawn_params(RUN);
    unavailable["agent"] = json!("missing");
    rejection(&td, &mut b, MIRROR_SPAWN, unavailable, "agent_not_ready").await;
    let mut oversized = spawn_params(RUN);
    oversized["context"]["environment"] = json!("a".repeat(8 * 1024 + 1));
    let err = b.call::<Value>(&td, MIRROR_SPAWN, oversized).await.unwrap_err();
    assert_eq!(err.stable_code(), Some(ErrorCode::Invalid));
    assert_eq!(err.data.unwrap().field.as_deref(), Some("context.environment"));
    assert!(!td.ctx.paths.home.join("mirror").exists());

    let mut bad_settings = spawn_params(RUN);
    bad_settings["settings"] = json!({"model":"mock-small","thinking":"invalid-private-value"});
    let err = b.call::<Value>(&td, MIRROR_SPAWN, bad_settings).await.unwrap_err();
    assert_eq!(err.stable_code(), Some(ErrorCode::Internal));
    assert!(!err.message.contains("invalid-private-value"));
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM mirror_runs").fetch_one(td.ctx.store.pool()).await.unwrap(),
        0
    );

    rpc(&td, &mut b, MIRROR_SPAWN, spawn_params(RUN)).await;
    rejection(&td, &mut b, MIRROR_SPAWN, spawn_params(OTHER_RUN), "no_capacity").await;
    rpc(&td, &mut c, MIRROR_SPAWN, spawn_params(RUN_B)).await;
    rejection(&td, &mut c, MIRROR_SPAWN, spawn_params(OTHER_RUN), "no_capacity").await;
    assert_eq!(rpc(&td, &mut c, MIRROR_STATUS, json!({})).await["remaining_runs"], 0);

    let ordinary = rpc(&td, &mut human, SESSION_LIST, json!({})).await;
    assert_eq!(ordinary["sessions"], json!([]));
    let update = json!({"run_id":RUN,"settings":{"model":"mock-small"}});
    assert_eq!(rpc(&td, &mut b, MIRROR_SET_SETTINGS, update).await, json!({"restart_required":false}));
    rejection(
        &td,
        &mut b,
        MIRROR_SET_SETTINGS,
        json!({"run_id":RUN,"settings":{"model":"mock-large"}}),
        "out_of_scope",
    )
    .await;
    td.shutdown().await;
}

#[tokio::test]
async fn concurrency_of_one_reserves_the_only_slot_for_people() {
    let td = start("1").await;
    let mut human = td.local_cli_client();
    let mut b = td.mirror_device_client("b", "B").await;
    grant(&td, &mut human, "b", json!({"agents":["mock"]})).await;
    rejection(&td, &mut b, MIRROR_SPAWN, spawn_params(RUN), "no_capacity").await;
    let status: MirrorStatus = b.call(&td, MIRROR_STATUS, json!({})).await.unwrap();
    assert_eq!(status.remaining_runs, 0);
    td.shutdown().await;
}

#[tokio::test]
async fn two_runs_cannot_both_spend_the_last_daily_turn() {
    let td = start("4").await;
    let mut human = td.local_cli_client();
    let mut b = td.mirror_device_client("b", "B").await;
    grant(&td, &mut human, "b", json!({"agents":["mock"],"daily_turns":1,"max_runs":3})).await;
    rpc(&td, &mut b, MIRROR_SPAWN, spawn_params(RUN)).await;
    rpc(&td, &mut b, MIRROR_SPAWN, spawn_params(RUN_B)).await;
    let mut same_device = td.mirror_connection("b");
    let (one, two) = tokio::join!(
        b.call::<Value>(&td, MIRROR_SEND, input(RUN, 1, "hello")),
        same_device.call::<Value>(&td, MIRROR_SEND, input(RUN_B, 2, "hello again")),
    );
    let e = match (one, two) {
        (Ok(_), Err(e)) | (Err(e), Ok(_)) => e,
        _ => panic!("one send must consume the last turn"),
    };
    assert_error(e, ErrorCode::Invalid, Some("budget"));
    rejection(&td, &mut b, MIRROR_SPAWN, spawn_params(OTHER_RUN), "budget").await;
    let after: MirrorScopeGetResult = human.call(&td, MIRROR_SCOPE_GET, json!({"requester":"b"})).await.unwrap();
    assert_eq!(after.used_turns, 1);
    assert_eq!(rpc(&td, &mut b, MIRROR_STATUS, json!({})).await["remaining_turns"], 0);
    td.shutdown().await;
}

#[tokio::test]
async fn tool_round_trip_keeps_order_and_isolates_devices() {
    let td = start("3").await;
    let mut human = td.local_cli_client();
    let mut b = td.mirror_device_client("b", "B").await;
    let mut c = td.mirror_device_client("c", "C").await;
    grant(&td, &mut human, "b", json!({"agents":["mock"]})).await;
    grant(&td, &mut human, "c", json!({"agents":["mock"]})).await;
    rpc(&td, &mut b, MIRROR_SPAWN, spawn_params(RUN)).await;
    rpc(&td, &mut c, MIRROR_SPAWN, spawn_params(RUN_B)).await;

    // 测通知出口的双向过滤，即使调用方试图广播也不能串线。
    td.ctx.clients.broadcast(SESSION_CHANGED, json!({}));
    td.ctx.clients.broadcast(NODE_SECURITY_EVENT, json!({}));
    td.ctx.clients.broadcast(MIRROR_EVENT, json!({"run_id":OTHER_RUN}));
    td.ctx.clients.broadcast(MIRROR_CALL_CANCEL, json!({"run_id":RUN,"seq":0,"call_id":"filter-test"}));
    let only_b = next(&mut b).await;
    assert_eq!(only_b.method, MIRROR_CALL_CANCEL);
    assert_eq!(only_b.params["call_id"], "filter-test");
    rpc(&td, &mut c, MIRROR_SEND, input(RUN_B, 1, "ws Read {\"file_path\":\"only-c\"}")).await;
    rpc(
        &td,
        &mut b,
        MIRROR_SEND,
        input(RUN, 7, "before\nws Read {\"file_path\":\"one\"}\nws Read {\"file_path\":\"two\"}"),
    )
    .await;

    let mut seq = 0;
    let mut seen = Vec::new();
    let mut ids = Vec::new();
    loop {
        let n = next(&mut b).await;
        seq += 1;
        assert_eq!(n.params["run_id"], RUN);
        assert_eq!(n.params["seq"], seq);
        if n.method == MIRROR_CALL {
            let path = n.params["input"]["file_path"].as_str().unwrap();
            seen.push(path.to_owned());
            ids.push(n.params["tool_use_id"].clone());
            if path == "one" {
                rpc(
                    &td,
                    &mut b,
                    MIRROR_RESULT,
                    json!({"run_id":RUN,"call_id":"unknown","content":[],"is_error":false}),
                )
                .await;
                let too_large = json!({"run_id":RUN,"call_id":n.params["call_id"],
                    "content":[{"type":"text","text":"x".repeat(1024*1024+1)}],"is_error":false});
                let e = b.call::<Value>(&td, MIRROR_RESULT, too_large).await.unwrap_err();
                assert_eq!(e.stable_code(), Some(ErrorCode::Invalid));
                assert_eq!(e.data.unwrap().field.as_deref(), Some("content"));
                result(&td, &mut b, &n.params, "first returned", false).await;
                result(&td, &mut b, &n.params, "duplicate", false).await;
            } else {
                result(&td, &mut b, &n.params, "second returned", true).await;
            }
        } else {
            assert_eq!(n.method, MIRROR_EVENT);
            let e = &n.params["event"];
            if e["type"] == "turn_done" {
                assert_eq!(e["turn"], turn(7));
                assert_eq!(e["reason"], "completed");
                break;
            }
            assert_eq!(e["type"], "session");
            let ev = &e["event"];
            assert!(!matches!(ev["type"].as_str(), Some("tool_call" | "tool_result" | "turn_done" | "turn_start")));
            if let Some(text) = ev["text"].as_str() {
                if text.contains("before") || text.starts_with("ok:") || text.starts_with("error:") {
                    seen.push(text.to_owned());
                }
            }
        }
    }
    assert_eq!(seen, [" You said: before\n", "one", "ok: first returned", "two", "error: second returned"]);
    assert_eq!(ids.len(), 2);
    assert_ne!(ids[0], ids[1]);
    let call = next(&mut c).await;
    assert_eq!(call.method, MIRROR_CALL);
    assert_eq!(call.params["run_id"], RUN_B);
    assert_eq!(call.params["seq"], 1);
    assert_eq!(call.params["input"]["file_path"], "only-c");
    result(&td, &mut c, &call.params, "c returned", false).await;
    assert_eq!(event(&mut c, "turn_done").await["turn"], turn(1));
    for (client, run_id) in [(&mut b, RUN), (&mut c, RUN_B)] {
        rpc(&td, client, MIRROR_SHUTDOWN, json!({"run_id":run_id})).await;
        let exited = next(client).await;
        assert_eq!(exited.params["run_id"], run_id);
        assert_eq!(exited.params["event"]["type"], "exited");
    }
    td.ctx.clients.broadcast(SESSION_CHANGED, json!({"marker":true}));
    let mut seen = false;
    loop {
        let note = next(&mut human).await;
        assert!(!note.method.starts_with("mirror."));
        if note.method == SESSION_CHANGED {
            if note.params["marker"] == true {
                break;
            }
            seen = true;
        }
    }
    assert!(seen);
    td.shutdown().await;
}

#[tokio::test]
async fn cancellation_pause_and_questions_use_the_active_turn() {
    let td = start("3").await;
    let mut human = td.local_cli_client();
    let mut b = td.mirror_device_client("b", "B").await;
    grant(&td, &mut human, "b", json!({"agents":["mock"]})).await;
    rpc(&td, &mut b, MIRROR_SPAWN, spawn_params(RUN)).await;

    let mut wrong = input(RUN, 1, "invalid turn");
    wrong["turn"] = json!({"type":"source","marker":1});
    let err = b.call::<Value>(&td, MIRROR_SEND, wrong).await.unwrap_err();
    assert_eq!(err.data.unwrap().field.as_deref(), Some("turn"));

    for sequence in 1..=2 {
        rpc(&td, &mut b, MIRROR_SEND, input(RUN, sequence, "ws Read {}")).await;
        let call = next(&mut b).await;
        assert_eq!(call.method, MIRROR_CALL);
        rejection(&td, &mut b, MIRROR_SEND, input(RUN, 99, "busy"), "busy").await;
        let cancel = json!({"run_id":RUN,"turn":turn(sequence)});
        if sequence == 1 {
            rpc(&td, &mut b, MIRROR_CANCEL, cancel.clone()).await;
        } else {
            grant(&td, &mut human, "b", json!({"paused":true})).await;
        }
        let withdrawn = next(&mut b).await;
        assert_eq!(withdrawn.method, MIRROR_CALL_CANCEL);
        assert_eq!(withdrawn.params["call_id"], call.params["call_id"]);
        assert_eq!(withdrawn.params["seq"], call.params["seq"].as_u64().unwrap() + 1);
        let done = event(&mut b, "turn_done").await;
        assert_eq!(done["turn"], turn(sequence));
        assert_eq!(done["reason"], "cancelled");
        rpc(&td, &mut b, MIRROR_CANCEL, cancel).await;
        result(&td, &mut b, &call.params, "too late", false).await;
    }
    rejection(&td, &mut b, MIRROR_SEND, input(RUN, 3, "paused"), "paused").await;
    rejection(&td, &mut b, MIRROR_SPAWN, spawn_params(RUN), "paused").await;
    grant(&td, &mut human, "b", json!({"paused":false})).await;

    rpc(&td, &mut b, MIRROR_SEND, input(RUN, 3, "question")).await;
    let first = next(&mut b).await;
    assert_eq!(first.method, MIRROR_EVENT);
    assert_eq!(first.params["event"]["event"]["type"], "thinking_delta");
    let q = event(&mut b, "permission").await;
    assert_eq!(q["kind"], "question");
    rpc(
        &td,
        &mut b,
        MIRROR_RESPOND,
        json!({
            "run_id":RUN,"request_id":q["request_id"],"decision":{"option_id":"answer","answers":{"q1":"b"}}
        }),
    )
    .await;
    b.wait_notification(WAIT, |n| {
        n.method == MIRROR_EVENT && n.params["event"]["event"]["text"] == "You answered: q1=b"
    })
    .await
    .expect("agent reflected the selected answer");
    assert_eq!(event(&mut b, "turn_done").await["turn"], turn(3));
    rpc(&td, &mut b, MIRROR_RESPOND, json!({"run_id":RUN,"request_id":q["request_id"],"decision":{}})).await;
    td.shutdown().await;
}

#[tokio::test]
async fn stale_prompt_files_are_removed_on_resume_shutdown_forget_and_revoke() {
    let td = start("3").await;
    let mut human = td.local_cli_client();
    let mut b = td.mirror_device_client("b", "B").await;
    grant(&td, &mut human, "b", json!({"agents":["mock"]})).await;
    let spawn = || spawn_params(RUN);
    let run = || json!({"run_id":RUN});
    let dir = td.paths.mirror_dir().join("runs").join(RUN);
    let stale = dir.join("prompt-crash.md");

    rpc(&td, &mut b, MIRROR_SPAWN, spawn()).await;
    rpc(&td, &mut b, MIRROR_SHUTDOWN, run()).await;
    std::fs::write(&stale, "project instructions").unwrap();
    let keep = dir.join("prompt-keep.txt");
    std::fs::write(&keep, "keep").unwrap();
    let subdir = dir.join("prompt-subdir.md");
    std::fs::create_dir(&subdir).unwrap();
    let nested = subdir.join("prompt-nested.md");
    std::fs::write(&nested, "keep").unwrap();
    #[cfg(unix)]
    let link = {
        let path = dir.join("prompt-link.md");
        std::os::unix::fs::symlink(&keep, &path).unwrap();
        path
    };
    assert_eq!(rpc(&td, &mut b, MIRROR_SPAWN, spawn()).await["resumed"], true);
    assert!(!stale.exists());
    assert!(keep.is_file() && nested.is_file());
    #[cfg(unix)]
    {
        assert!(std::fs::symlink_metadata(&link).unwrap().is_symlink());
        std::fs::remove_file(link).unwrap();
    }
    std::fs::remove_file(keep).unwrap();
    std::fs::remove_file(nested).unwrap();
    std::fs::remove_dir(subdir).unwrap();

    rpc(&td, &mut b, MIRROR_SHUTDOWN, run()).await;
    std::fs::write(&stale, "project instructions").unwrap();
    rpc(&td, &mut b, MIRROR_SHUTDOWN, run()).await;
    assert!(!stale.exists());
    std::fs::write(&stale, "project instructions").unwrap();
    rpc(&td, &mut b, MIRROR_FORGET, run()).await;
    assert!(!dir.exists());

    rpc(&td, &mut b, MIRROR_SPAWN, spawn()).await;
    rpc(&td, &mut b, MIRROR_SHUTDOWN, run()).await;
    std::fs::write(&stale, "project instructions").unwrap();
    rpc(&td, &mut human, NODE_REVOKE_DEVICE, json!({"device_id":"b"})).await;
    assert!(!dir.exists());
    td.shutdown().await;
}

#[tokio::test]
async fn ownership_resume_forget_and_revoke_survive_the_lifecycle() {
    let mut td = TestDaemon::start_mirror_serve(&[("sessions.max_concurrent", "3")]).await;
    let mut human = td.local_cli_client();
    let mut b = td.mirror_device_client("b", "B").await;
    let mut c = td.mirror_device_client("c", "C").await;
    grant(&td, &mut human, "b", json!({"agents":["mock","fake"]})).await;
    grant(&td, &mut human, "c", json!({"agents":["mock","fake"]})).await;
    assert_eq!(rpc(&td, &mut b, MIRROR_SPAWN, spawn_params(RUN)).await["resumed"], false);
    let dir = td.ctx.paths.home.join("mirror/runs").join(RUN);
    assert_mode(&dir, 0o700);
    let mut foreign_error = None;
    for (method, p) in [
        (MIRROR_SEND, input(RUN, 1, "hi")),
        (MIRROR_SHUTDOWN, json!({"run_id":RUN})),
        (MIRROR_FORGET, json!({"run_id":RUN})),
        (MIRROR_SPAWN, spawn_params(RUN)),
        (MIRROR_ATTACH, json!({"run_id":RUN,"after_seq":0})),
        (MIRROR_ACK, json!({"run_id":RUN,"seq":0})),
    ] {
        let err = c.call::<Value>(&td, method, p).await.unwrap_err();
        assert_error(err.clone(), ErrorCode::Forbidden, Some("mirror_device"));
        assert_eq!(foreign_error.get_or_insert(err.clone()), &err);
    }

    rpc(&td, &mut b, MIRROR_SEND, input(RUN, 1, "ws Read {}")).await;
    let pending = next(&mut b).await;
    assert_eq!(pending.method, MIRROR_CALL);
    rpc(&td, &mut b, MIRROR_SHUTDOWN, json!({"run_id":RUN})).await;
    let withdrawn = next(&mut b).await;
    assert_eq!(withdrawn.params["call_id"], pending.params["call_id"]);
    assert_eq!(withdrawn.method, MIRROR_CALL_CANCEL);
    let done = event(&mut b, "turn_done").await;
    assert_eq!(done["turn"], turn(1));
    assert_eq!(done["reason"], "error");
    event(&mut b, "exited").await;

    for (method, mut p) in [
        (MIRROR_SEND, input(RUN, 2, "hi")),
        (MIRROR_CANCEL, json!({"run_id":RUN,"turn":turn(2)})),
        (MIRROR_RESPOND, json!({"run_id":RUN,"request_id":"q","decision":{}})),
        (MIRROR_SET_SETTINGS, json!({"run_id":RUN,"settings":{}})),
    ] {
        rejection(&td, &mut b, method, p.clone(), "not_running").await;
        p["run_id"] = json!(OTHER_RUN);
        assert_error(b.call::<Value>(&td, method, p).await.unwrap_err(), ErrorCode::NotFound, None);
    }
    let stored: String = sqlx::query_scalar("SELECT resume FROM mirror_runs WHERE run_id = ?")
        .bind(RUN)
        .fetch_one(td.ctx.store.pool())
        .await
        .unwrap();
    let mut resume: ResumeHandle = serde_json::from_str(&stored).unwrap();
    assert_eq!(resume.agent_session_id, format!("mock-{RUN}"));
    resume.agent_session_id = "resume-from-database".into();
    sqlx::query("UPDATE mirror_runs SET resume = ? WHERE run_id = ?")
        .bind(serde_json::to_string(&resume).unwrap())
        .bind(RUN)
        .execute(td.ctx.store.pool())
        .await
        .unwrap();

    assert_eq!(rpc(&td, &mut b, MIRROR_SPAWN, spawn_params(RUN)).await["resumed"], true);
    td.stop().await;
    td.start_again().await;
    let mut b = td.mirror_device_client("b", "B").await;
    let mut c = td.mirror_device_client("c", "C").await;
    let mut human = td.local_cli_client();
    assert_error(
        c.call::<Value>(&td, MIRROR_SPAWN, spawn_params(RUN)).await.unwrap_err(),
        ErrorCode::Forbidden,
        Some("mirror_device"),
    );
    assert_eq!(rpc(&td, &mut b, MIRROR_SPAWN, spawn_params(RUN)).await["resumed"], true);
    let stored: String = sqlx::query_scalar("SELECT resume FROM mirror_runs WHERE run_id = ?")
        .bind(RUN)
        .fetch_one(td.ctx.store.pool())
        .await
        .unwrap();
    assert_eq!(serde_json::from_str::<ResumeHandle>(&stored).unwrap().agent_session_id, "resume-from-database");

    rpc(&td, &mut b, MIRROR_FORGET, json!({"run_id":RUN})).await;
    event(&mut b, "exited").await;
    assert!(!dir.exists());
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM mirror_runs WHERE run_id = ?")
            .bind(RUN)
            .fetch_one(td.ctx.store.pool())
            .await
            .unwrap(),
        0
    );
    assert_eq!(rpc(&td, &mut b, MIRROR_SPAWN, spawn_params(RUN)).await["resumed"], false);
    assert!(dir.is_dir());
    rpc(&td, &mut b, MIRROR_SPAWN, fake_spawn(RUN_B)).await;
    let stored: String = sqlx::query_scalar("SELECT resume FROM mirror_runs WHERE run_id = ?")
        .bind(RUN_B)
        .fetch_one(td.ctx.store.pool())
        .await
        .unwrap();
    let resume: ResumeHandle = serde_json::from_str(&stored).unwrap();
    rpc(&td, &mut b, MIRROR_SHUTDOWN, json!({"run_id":RUN_B})).await;
    event(&mut b, "exited").await;
    assert_eq!(rpc(&td, &mut b, MIRROR_SPAWN, fake_spawn(RUN_B)).await["resumed"], true);
    assert_eq!(td.fake.spawns.lock().unwrap().last().unwrap().resume.as_ref(), Some(&resume));
    let handle = td.fake.last_handle();
    rpc(&td, &mut b, MIRROR_SEND, input(RUN, 1, "ws Write {}")).await;
    assert_eq!(next(&mut b).await.method, MIRROR_CALL);
    std::fs::write(dir.join("keep"), "data").unwrap();
    rpc(&td, &mut human, NODE_REVOKE_DEVICE, json!({"device_id":"b"})).await;
    assert!(
        b.drain_now().iter().all(|n| n.method != MIRROR_EVENT),
        "revocation must not send turn_done or exited ahead of the hub close"
    );
    tokio::time::timeout(WAIT, handle.closed()).await.unwrap();
    assert_eq!(handle.shutdowns.load(Ordering::SeqCst), 1);
    assert!(td.ctx.clients.by_device("b").is_none());
    assert!(td.ctx.peers.record("b").is_none());
    let remaining: (i64, i64, i64) = sqlx::query_as(
        "SELECT (SELECT COUNT(*) FROM mirror_runs WHERE requester = ?1),
                (SELECT COUNT(*) FROM mirror_scopes WHERE requester = ?1),
                (SELECT COUNT(*) FROM mirror_turns WHERE requester = ?1)",
    )
    .bind("b")
    .fetch_one(td.ctx.store.pool())
    .await
    .unwrap();
    assert_eq!(remaining, (0, 0, 0));
    assert!(dir.join("keep").is_file());
    assert_eq!(rpc(&td, &mut c, MIRROR_STATUS, json!({})).await["remaining_runs"], 2);
    td.shutdown().await;
}

#[tokio::test]
async fn slow_spawn_leaves_other_devices_result_cancel_and_scope_responsive() {
    let (td, mut human, mut a) = fake_fixture(MirrorLimits::default()).await;
    let mut b = td.mirror_device_client("other", "Other").await;
    grant(&td, &mut human, "other", json!({"agents":["mock"]})).await;
    rpc(&td, &mut b, MIRROR_SPAWN, spawn_params(RUN_B)).await;
    rpc(&td, &mut b, MIRROR_SEND, input(RUN_B, 1, "ws Read {}\nws Read {}")).await;
    let call = next(&mut b).await;
    assert_eq!(call.method, MIRROR_CALL);

    {
        let (entered, release) = td.fake.pause_next_spawn();
        let spawn = rpc(&td, &mut a, MIRROR_SPAWN, fake_spawn(RUN));
        tokio::pin!(spawn);
        tokio::select! {
            result = &mut spawn => panic!("finished before the adapter was released: {result}"),
            entered = entered => entered.unwrap(),
        }

        let fast = async {
            result(&td, &mut b, &call.params, "first result", false).await;
            let call = b.wait_notification(WAIT, |n| n.method == MIRROR_CALL).await.unwrap();
            rpc(&td, &mut b, MIRROR_CANCEL, json!({"run_id":RUN_B,"turn":turn(1)})).await;
            assert_eq!(next(&mut b).await.params["call_id"], call.params["call_id"]);
            assert_eq!(event(&mut b, "turn_done").await["reason"], "cancelled");
            grant(&td, &mut human, "other", json!({"paused":true})).await;
        };
        tokio::select! {
            result = &mut spawn => panic!("finished before the adapter was released: {result}"),
            _ = fast => {},
        }
        release.send(()).unwrap();
        assert_eq!(spawn.await["resumed"], false);
    }
    td.shutdown().await;
}

struct WorkerSink(mpsc::UnboundedSender<RpcMessage>);

impl ClientSink for WorkerSink {
    fn send(&self, notice: RpcNotification) {
        self.0.send(RpcMessage::Notification(notice)).unwrap();
    }

    fn send_mirror(&self, notice: RpcNotification, _bytes: MirrorBytes) {
        self.send(notice);
    }
}

#[tokio::test]
async fn slow_lifecycle_requests_leave_other_runs_on_the_same_connection_responsive() {
    let (td, _, b) = fake_fixture(MirrorLimits::default()).await;
    let caller = b.handle.caller();
    b.disconnect(&td);
    let (out, mut messages) = mpsc::unbounded_channel();
    let client = td.ctx.clients.register(caller, Box::new(WorkerSink(out.clone())));
    let (requests, rx) = mpsc::unbounded_channel();
    let worker = anycon_daemon::rpc::spawn_serial_worker(td.rpc(), client.clone(), rx, move |response| {
        out.send(response).unwrap();
    });
    let send = |id, method: &str, params| {
        requests.send(RpcRequest { jsonrpc: "2.0".into(), id: RpcId::Num(id), method: method.into(), params }).unwrap();
    };
    async fn receive(messages: &mut mpsc::UnboundedReceiver<RpcMessage>) -> RpcMessage {
        tokio::time::timeout(WAIT, messages.recv()).await.unwrap().unwrap()
    }
    fn assert_response(message: RpcMessage, id: u64) {
        let RpcMessage::Response(response) = message else { panic!("expected response {id}, got {message:?}") };
        assert_eq!(response.id, RpcId::Num(id));
        assert!(response.error.is_none(), "{response:?}");
    }

    send(1, MIRROR_SPAWN, spawn_params(RUN));
    assert_response(receive(&mut messages).await, 1);
    send(2, MIRROR_SEND, input(RUN, 1, "ws Read {}"));
    let first = receive(&mut messages).await;
    let second = receive(&mut messages).await;
    let (call, response) = match (first, second) {
        (RpcMessage::Notification(call), response) | (response, RpcMessage::Notification(call)) => (call, response),
        other => panic!("expected send response and workspace call, got {other:?}"),
    };
    assert_response(response, 2);
    assert_eq!(call.method, MIRROR_CALL);

    let (entered, release) = td.fake.pause_next_spawn();
    send(3, MIRROR_SPAWN, fake_spawn(RUN_B));
    tokio::time::timeout(WAIT, entered).await.unwrap().unwrap();
    send(4, MIRROR_SHUTDOWN, json!({"run_id":RUN_B}));
    send(5, MIRROR_FORGET, json!({"run_id":RUN_B}));
    send(6, MIRROR_RESULT, json!({"run_id":RUN,"call_id":call.params["call_id"],"content":[],"is_error":false}));
    send(7, MIRROR_ACK, json!({"run_id":RUN,"seq":call.params["seq"]}));
    let mut next_id = 6;
    let mut done = false;
    while next_id <= 7 || !done {
        match receive(&mut messages).await {
            RpcMessage::Response(response) => {
                assert!(next_id <= 7);
                assert_response(RpcMessage::Response(response), next_id);
                next_id += 1;
            }
            RpcMessage::Notification(notice) => {
                assert_eq!(notice.params["run_id"], RUN);
                if notice.params["event"]["type"] == "turn_done" {
                    assert_eq!(notice.params["event"]["reason"], "completed");
                    done = true;
                }
            }
            other => panic!("unexpected {other:?}"),
        }
    }
    release.send(()).unwrap();
    assert_response(receive(&mut messages).await, 3);
    let RpcMessage::Notification(exit) = receive(&mut messages).await else { panic!("expected shutdown notice") };
    assert_eq!(exit.params["run_id"], RUN_B);
    assert_eq!(exit.params["seq"], 1);
    assert_eq!(exit.params["event"]["type"], "exited");
    // 关进程和忘掉已经执行完，两个应答的任务可能在任一顺序入队。
    let mut responses = Vec::new();
    for _ in 0..2 {
        let RpcMessage::Response(response) = receive(&mut messages).await else {
            panic!("expected lifecycle response")
        };
        assert!(response.error.is_none());
        responses.push(response.id);
    }
    assert!(responses.contains(&RpcId::Num(4)) && responses.contains(&RpcId::Num(5)));
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM mirror_runs WHERE run_id = ?")
        .bind(RUN_B)
        .fetch_one(td.ctx.store.pool())
        .await
        .unwrap();
    assert_eq!(count, 0);
    td.ctx.clients.unregister(client.conn_id);
    drop(requests);
    worker.await.unwrap();
    td.shutdown().await;
}

#[tokio::test]
async fn two_devices_compete_for_the_last_slot_and_failed_spawn_returns_it() {
    let td = TestDaemon::start_mirror_serve(&[("sessions.max_concurrent", "2")]).await;
    let mut human = td.local_cli_client();
    let mut a = td.mirror_device_client("a", "A").await;
    let mut b = td.mirror_device_client("b", "B").await;
    for device in ["a", "b"] {
        grant(&td, &mut human, device, json!({"agents":["fake","mock"]})).await;
    }
    let (entered, release) = td.fake.pause_next_spawn();
    *td.fake.fail_spawn.lock().unwrap() = Some(AdapterErrorKind::Other("private spawn detail".into()));
    {
        let spawn = a.call::<Value>(&td, MIRROR_SPAWN, fake_spawn(RUN));
        tokio::pin!(spawn);
        tokio::select! {
            result = &mut spawn => panic!("finished before adapter was released: {result:?}"),
            entered = entered => entered.unwrap(),
        }
        let denied = rejection(&td, &mut b, MIRROR_SPAWN, spawn_params(RUN_B), "no_capacity");
        tokio::select! {
            result = &mut spawn => panic!("finished before adapter was released: {result:?}"),
            result = tokio::time::timeout(WAIT, denied) => result.unwrap(),
        }
        assert_eq!(rpc(&td, &mut b, MIRROR_STATUS, json!({})).await["remaining_runs"], 0);
        release.send(()).unwrap();
        assert_error(spawn.await.unwrap_err(), ErrorCode::Internal, None);
    }
    assert_eq!(rpc(&td, &mut b, MIRROR_SPAWN, spawn_params(RUN_B)).await["resumed"], false);
    td.shutdown().await;
}

#[derive(Clone, Default)]
struct LogBuf(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for LogBuf {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl LogBuf {
    fn capture() -> (Self, tracing::subscriber::DefaultGuard) {
        let logs = Self::default();
        let writer = logs.clone();
        let subscriber = tracing_subscriber::fmt().with_ansi(false).with_writer(move || writer.clone()).finish();
        (logs, tracing::subscriber::set_default(subscriber))
    }

    fn output(&self) -> String {
        String::from_utf8(self.0.lock().unwrap().clone()).unwrap()
    }

    fn assert_warnings(&self, run_id: &str, stage: &str, kind: &str, count: usize) {
        let output = self.output();
        let run_id = format!("run_id=\"{run_id}\"");
        let warnings = output
            .lines()
            .filter(|line| line.contains("mirror agent failed") && line.contains(&run_id))
            .collect::<Vec<_>>();
        assert_eq!(warnings.len(), count, "{output}");
        for warning in warnings {
            for field in ["WARN", "agent=\"fake\"", &format!("stage=\"{stage}\""), &format!("kind=\"{kind}\"")] {
                assert!(warning.contains(field), "missing {field} in {warning}");
            }
        }
    }
}

const PRIVATE_SPAWN_DETAIL: &str = "PRIVATE_SPAWN_DETAIL";

async fn fail_spawn(td: &TestDaemon, b: &mut TestClient, run_id: &str) {
    *td.fake.fail_spawn.lock().unwrap() = Some(AdapterErrorKind::Other(PRIVATE_SPAWN_DETAIL.into()));
    let result = b.call::<Value>(td, MIRROR_SPAWN, fake_spawn(run_id)).await;
    *td.fake.fail_spawn.lock().unwrap() = None;
    assert_error(result.unwrap_err(), ErrorCode::Internal, None);
}

#[tokio::test]
async fn failed_spawn_warns_once_with_kind_and_without_adapter_text() {
    let (td, _, mut b) = fake_fixture(MirrorLimits::default()).await;
    let (logs, _guard) = LogBuf::capture();

    fail_spawn(&td, &mut b, RUN).await;
    fail_spawn(&td, &mut b, RUN).await;
    logs.assert_warnings(RUN, "spawn", "spawn", 1);

    rpc(&td, &mut b, MIRROR_SPAWN, fake_spawn(RUN)).await;
    rpc(&td, &mut b, MIRROR_SHUTDOWN, json!({"run_id":RUN})).await;
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(59 * 60)).await;
    tokio::time::resume();
    fail_spawn(&td, &mut b, RUN).await;
    logs.assert_warnings(RUN, "spawn", "spawn", 1);

    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(60)).await;
    tokio::time::resume();
    fail_spawn(&td, &mut b, RUN).await;
    logs.assert_warnings(RUN, "spawn", "spawn", 2);
    assert!(!logs.output().contains(PRIVATE_SPAWN_DETAIL));
    td.shutdown().await;
}

#[tokio::test]
async fn forget_clears_pending_and_stored_spawn_warnings() {
    let (td, _, mut b) = fake_fixture(MirrorLimits::default()).await;
    let (logs, _guard) = LogBuf::capture();

    fail_spawn(&td, &mut b, RUN).await;
    rpc(&td, &mut b, MIRROR_FORGET, json!({"run_id":RUN})).await;
    fail_spawn(&td, &mut b, RUN).await;
    logs.assert_warnings(RUN, "spawn", "spawn", 2);

    rpc(&td, &mut b, MIRROR_SPAWN, fake_spawn(RUN)).await;
    fail_spawn(&td, &mut b, RUN).await;
    logs.assert_warnings(RUN, "spawn", "spawn", 2);
    rpc(&td, &mut b, MIRROR_FORGET, json!({"run_id":RUN})).await;
    fail_spawn(&td, &mut b, RUN).await;
    logs.assert_warnings(RUN, "spawn", "spawn", 3);
    td.shutdown().await;
}

#[tokio::test]
async fn revoke_clears_pending_and_stored_spawn_warnings() {
    let (td, mut human, mut b) = fake_fixture(MirrorLimits::default()).await;
    let (logs, _guard) = LogBuf::capture();

    rpc(&td, &mut b, MIRROR_SPAWN, fake_spawn(RUN)).await;
    for run_id in [RUN, RUN_B] {
        fail_spawn(&td, &mut b, run_id).await;
        logs.assert_warnings(run_id, "spawn", "spawn", 1);
    }
    rpc(&td, &mut human, NODE_REVOKE_DEVICE, json!({"device_id":"b"})).await;

    let mut b = td.mirror_device_client("b", "B").await;
    grant(&td, &mut human, "b", json!({"agents":["fake"]})).await;
    for run_id in [RUN, RUN_B] {
        fail_spawn(&td, &mut b, run_id).await;
        logs.assert_warnings(run_id, "spawn", "spawn", 2);
    }
    td.shutdown().await;
}

#[tokio::test]
async fn failed_exit_warns_for_each_process_without_adapter_text() {
    let (td, _, mut b) = fake_fixture(MirrorLimits::default()).await;
    let (logs, _guard) = LogBuf::capture();
    let private = "STDERR 带一段私密文字";

    for resumed in [false, true] {
        assert_eq!(rpc(&td, &mut b, MIRROR_SPAWN, fake_spawn(RUN)).await["resumed"], resumed);
        td.fake.last_handle().inject(AgentEvent::Exited { code: Some(7), error: Some(private.into()) }).await;
        assert_eq!(event(&mut b, "exited").await["code"], 7);
        logs.assert_warnings(RUN, "exit", "exited", if resumed { 2 } else { 1 });
    }
    let output = logs.output();
    assert_eq!(output.matches("exit_code=7").count(), 2, "{output}");
    assert!(!output.contains(private), "{output}");
    td.shutdown().await;
}

#[tokio::test]
async fn shutdown_does_not_warn_about_adapter_exit_events() {
    let (td, _, mut b) = fake_fixture(MirrorLimits::default()).await;
    let (logs, _guard) = LogBuf::capture();

    for shutdown_event in [
        AgentEvent::Exited { code: Some(7), error: Some("PRIVATE_SHUTDOWN_EXIT".into()) },
        AgentEvent::Disconnected { reason: DisconnectReason::Offline, message: "PRIVATE_SHUTDOWN_DISCONNECT".into() },
    ] {
        rpc(&td, &mut b, MIRROR_SPAWN, fake_spawn(RUN)).await;
        let handle = td.fake.last_handle();
        *handle.shutdown_event.lock().unwrap() = Some(shutdown_event);
        rpc(&td, &mut b, MIRROR_SHUTDOWN, json!({"run_id":RUN})).await;
        event(&mut b, "exited").await;
        assert_eq!(handle.shutdowns.load(Ordering::SeqCst), 1);
    }
    let output = logs.output();
    assert!(!output.contains("mirror agent failed"), "{output}");
    td.shutdown().await;
}

#[tokio::test]
async fn new_run_evicts_oldest_inactive_record_and_releases_ownership() {
    let (td, mut human, mut b) = fake_fixture(MirrorLimits { stored_runs: 3, ..Default::default() }).await;
    for (id, last_used) in [(RUN, 1), (RUN_B, 2), (RUN_C, 3)] {
        rpc(&td, &mut b, MIRROR_SPAWN, fake_spawn(id)).await;
        if id != RUN {
            rpc(&td, &mut b, MIRROR_SHUTDOWN, json!({"run_id":id})).await;
            event(&mut b, "exited").await;
        }
        sqlx::query("UPDATE mirror_runs SET last_used_ms = ? WHERE run_id = ?")
            .bind(last_used)
            .bind(id)
            .execute(td.ctx.store.pool())
            .await
            .unwrap();
    }
    rpc(&td, &mut b, MIRROR_SPAWN, fake_spawn(OTHER_RUN)).await;
    let remaining: Vec<String> = sqlx::query_scalar("SELECT run_id FROM mirror_runs ORDER BY last_used_ms")
        .fetch_all(td.ctx.store.pool())
        .await
        .unwrap();
    assert_eq!(remaining, [RUN, RUN_C, OTHER_RUN]);
    assert!(!td.paths.home.join("mirror/runs").join(RUN_B).exists());

    let mut c = td.mirror_device_client("c", "C").await;
    grant(&td, &mut human, "c", json!({"agents":["fake"]})).await;
    assert_eq!(rpc(&td, &mut c, MIRROR_SPAWN, fake_spawn(RUN_B)).await["resumed"], false);
    td.shutdown().await;
}

#[tokio::test]
async fn stored_run_capacity_never_evicts_a_live_process() {
    let (td, _, mut b) = fake_fixture(MirrorLimits { stored_runs: 1, ..Default::default() }).await;
    rpc(&td, &mut b, MIRROR_SPAWN, fake_spawn(RUN)).await;
    rejection(&td, &mut b, MIRROR_SPAWN, fake_spawn(RUN_B), "no_capacity").await;
    title(&td.fake.last_handle(), "still alive").await;
    expect_title(&mut b, RUN, 1, "still alive").await;
    td.shutdown().await;
}

#[tokio::test]
async fn new_run_rate_limit_exempts_resume() {
    let (td, _, mut b) = fake_fixture(MirrorLimits { new_runs_per_window: 1, ..Default::default() }).await;
    rpc(&td, &mut b, MIRROR_SPAWN, fake_spawn(RUN)).await;
    rejection(&td, &mut b, MIRROR_SPAWN, fake_spawn(RUN_B), "rate_limited").await;
    rpc(&td, &mut b, MIRROR_SHUTDOWN, json!({"run_id":RUN})).await;
    event(&mut b, "exited").await;
    assert_eq!(rpc(&td, &mut b, MIRROR_SPAWN, fake_spawn(RUN)).await["resumed"], true);
    rejection(&td, &mut b, MIRROR_SPAWN, fake_spawn(RUN_B), "rate_limited").await;
    td.shutdown().await;
}

#[tokio::test]
async fn spawn_rate_limit_counts_new_and_resumed_runs_per_device() {
    let (td, mut human, mut b) = fake_fixture(MirrorLimits { spawns_per_window: 3, ..Default::default() }).await;
    assert_eq!(rpc(&td, &mut b, MIRROR_SPAWN, fake_spawn(RUN)).await["resumed"], false);
    for _ in 0..2 {
        assert_eq!(rpc(&td, &mut b, MIRROR_SPAWN, fake_spawn(RUN)).await["resumed"], true);
    }
    let live = td.fake.last_handle();
    rejection(&td, &mut b, MIRROR_SPAWN, fake_spawn(RUN), "rate_limited").await;
    rejection(&td, &mut b, MIRROR_SPAWN, fake_spawn(RUN_B), "rate_limited").await;
    title(&live, "still running").await;
    expect_title(&mut b, RUN, 1, "still running").await;

    let mut c = td.mirror_device_client("c", "C").await;
    grant(&td, &mut human, "c", json!({"agents":["fake"]})).await;
    assert_eq!(rpc(&td, &mut c, MIRROR_SPAWN, fake_spawn(RUN_B)).await["resumed"], false);
    td.shutdown().await;
}

#[tokio::test]
async fn cancel_replies_and_drains_events_while_the_handle_is_still_cancelling() {
    let (td, mut human, mut b) =
        fake_fixture(MirrorLimits { cancel_grace: Duration::from_secs(30), ..Default::default() }).await;
    rpc(&td, &mut b, MIRROR_SPAWN, fake_spawn(RUN)).await;
    let log = td.fake.last_handle();
    let (entered, release) = log.pause_next_cancel();
    rpc(&td, &mut b, MIRROR_SEND, input(RUN, 1, "hold")).await;
    assert_eq!(next(&mut b).await.params["event"]["event"]["type"], "thinking_delta");
    assert_eq!(next(&mut b).await.params["event"]["event"]["text"], "holding");
    rpc(&td, &mut b, MIRROR_CANCEL, json!({"run_id":RUN,"turn":turn(1)})).await;
    tokio::time::timeout(WAIT, entered).await.unwrap().unwrap();
    title(&log, "cancellation pending").await;
    expect_title(&mut b, RUN, 3, "cancellation pending").await;
    flush_events(&td, &mut b, RUN).await;
    grant(&td, &mut human, "b", json!({"paused":true})).await;
    assert_eq!(log.cancels.load(Ordering::SeqCst), 1);
    release.send(()).unwrap();
    let done = next(&mut b).await;
    assert_eq!(done.params["event"]["reason"], "cancelled");
    assert_eq!(done.params["event"]["turn"], turn(1));
    assert_eq!(log.shutdowns.load(Ordering::SeqCst), 0);
    grant(&td, &mut human, "b", json!({"paused":false})).await;
    rpc(&td, &mut b, MIRROR_SEND, input(RUN, 2, "next")).await;
    assert_eq!(event(&mut b, "turn_done").await["turn"], turn(2));
    td.shutdown().await;
}

#[tokio::test]
async fn cancel_grace_expiry_finishes_accepted_turn_once_and_retires_handle() {
    let limits = MirrorLimits { cancel_grace: Duration::from_millis(30), ..Default::default() };
    let (td, _, mut b) = fake_fixture(limits).await;
    rpc(&td, &mut b, MIRROR_SPAWN, fake_spawn(RUN)).await;
    let log = td.fake.last_handle();
    // 不放行 cancel，也不释放 hold；只有驱动的期限能结束这一轮。
    let (_, release) = log.pause_next_cancel();
    rpc(&td, &mut b, MIRROR_SEND, input(RUN, 1, "hold")).await;
    let _ = next(&mut b).await;
    assert_eq!(next(&mut b).await.params["event"]["event"]["text"], "holding");
    rpc(&td, &mut b, MIRROR_CANCEL, json!({"run_id":RUN,"turn":turn(1)})).await;
    let done = next(&mut b).await;
    assert_eq!(done.params["event"]["turn"], turn(1));
    assert_eq!(done.params["event"]["reason"], "cancelled");
    assert_eq!(next(&mut b).await.params["event"]["type"], "exited");
    tokio::time::timeout(WAIT, log.closed()).await.unwrap();
    assert!(release.send(()).is_err());
    rejection(&td, &mut b, MIRROR_SEND, input(RUN, 2, "next"), "not_running").await;
    td.shutdown().await;
}

#[tokio::test]
async fn rejected_adapter_input_refunds_the_accepted_turn() {
    let (td, mut human, mut b) = fake_fixture(MirrorLimits::default()).await;
    let (logs, _guard) = LogBuf::capture();
    grant(&td, &mut human, "b", json!({"daily_turns":1})).await;
    rpc(&td, &mut b, MIRROR_SPAWN, fake_spawn(RUN)).await;
    td.fake.last_handle().fail_send.store(true, Ordering::SeqCst);
    rpc(&td, &mut b, MIRROR_SEND, input(RUN, 1, "first")).await;
    let done = next(&mut b).await;
    assert_eq!(done.params["event"]["turn"], turn(1));
    assert_eq!(done.params["event"]["reason"], "error");
    assert_eq!(next(&mut b).await.params["event"]["type"], "exited");
    logs.assert_warnings(RUN, "send", "exited", 1);
    let output = logs.output();
    assert!(!output.contains("closed"), "{output}");
    assert_eq!(rpc(&td, &mut human, MIRROR_SCOPE_GET, json!({"requester":"b"})).await["used_turns"], 0);
    rpc(&td, &mut b, MIRROR_SPAWN, fake_spawn(RUN)).await;
    rpc(&td, &mut b, MIRROR_SEND, input(RUN, 2, "next")).await;
    assert_eq!(event(&mut b, "turn_done").await["turn"], turn(2));
    td.shutdown().await;
}

#[tokio::test]
async fn replacing_active_run_is_silent_and_starts_a_fresh_sequence() {
    let td = start("3").await;
    let mut b = td.mirror_device_client("b", "B").await;
    grant(&td, &mut td.local_cli_client(), "b", json!({"agents":["mock"]})).await;
    rpc(&td, &mut b, MIRROR_SPAWN, spawn_params(RUN)).await;
    rpc(&td, &mut b, MIRROR_SEND, input(RUN, 1, "ws Read {}")).await;
    let old = next(&mut b).await;
    assert_eq!(old.method, MIRROR_CALL);
    assert_eq!(rpc(&td, &mut b, MIRROR_SPAWN, spawn_params(RUN)).await["resumed"], true);
    rpc(&td, &mut b, MIRROR_SEND, input(RUN, 2, "ws Read {}")).await;
    let first = next(&mut b).await;
    assert_eq!(first.method, MIRROR_CALL);
    assert_eq!(first.params["seq"], 1);
    assert_ne!(first.params["call_id"], old.params["call_id"]);
    result(&td, &mut b, &first.params, "done", false).await;
    assert_eq!(event(&mut b, "turn_done").await["turn"], turn(2));
    td.shutdown().await;
}

#[tokio::test]
async fn reconnect_replays_only_missing_turn_events_in_sequence() {
    let (td, _, mut b) = fake_fixture(MirrorLimits::default()).await;
    rpc(&td, &mut b, MIRROR_SPAWN, fake_spawn(RUN)).await;
    let log = td.fake.last_handle();
    rpc(&td, &mut b, MIRROR_SEND, input(RUN, 1, "hold")).await;
    assert_eq!(next(&mut b).await.params["seq"], 1);
    let last_online = next(&mut b).await;
    assert_eq!(last_online.params["event"]["event"]["text"], "holding");
    let after_seq = last_online.params["seq"].as_u64().unwrap();
    b.disconnect(&td);

    title(&log, "first offline").await;
    title(&log, "second offline").await;
    let mut b = td.mirror_connection("b");
    flush_events(&td, &mut b, RUN).await;
    assert!(!attach(&td, &mut b, RUN, after_seq).await);
    expect_title(&mut b, RUN, after_seq + 1, "first offline").await;
    expect_title(&mut b, RUN, after_seq + 2, "second offline").await;
    title(&log, "online again").await;
    expect_title(&mut b, RUN, after_seq + 3, "online again").await;
    log.release();
    assert_eq!(event(&mut b, "turn_done").await["reason"], "completed");
    td.shutdown().await;
}

#[tokio::test]
async fn reconnect_replays_even_an_acknowledged_call_until_it_has_a_result() {
    let td = start("3").await;
    let mut b = td.mirror_device_client("b", "B").await;
    grant(&td, &mut td.local_cli_client(), "b", json!({"agents":["mock"]})).await;
    rpc(&td, &mut b, MIRROR_SPAWN, spawn_params(RUN)).await;
    rpc(&td, &mut b, MIRROR_SEND, input(RUN, 1, "ws Read {}")).await;
    let call = next(&mut b).await;
    assert_eq!(call.method, MIRROR_CALL);
    let seq = call.params["seq"].as_u64().unwrap();
    let bytes = serde_json::to_vec(&call).unwrap().len();
    assert_eq!(td.mirror_outbox_stats(RUN), Some((false, bytes)));
    ack(&td, &mut b, RUN, seq).await;
    assert_eq!(td.mirror_outbox_stats(RUN), Some((false, bytes)));
    b.disconnect(&td);

    let mut b = td.mirror_connection("b");
    assert!(!attach(&td, &mut b, RUN, seq).await);
    let replay = next(&mut b).await;
    assert_eq!(replay.method, MIRROR_CALL);
    assert_eq!(replay.params, call.params);
    result(&td, &mut b, &replay.params, "returned after reconnect", false).await;
    let answer = next(&mut b).await;
    assert_eq!(answer.params["seq"], seq + 1);
    assert_eq!(answer.params["event"]["event"]["text"], "ok: returned after reconnect");
    let done = b
        .wait_notification(WAIT, |n| n.method == MIRROR_EVENT && n.params["event"]["type"] == "turn_done")
        .await
        .unwrap();
    assert_eq!(done.params["event"]["reason"], "completed");
    ack(&td, &mut b, RUN, done.params["seq"].as_u64().unwrap()).await;
    assert_eq!(td.mirror_outbox_stats(RUN), Some((false, 0)));
    td.shutdown().await;
}

#[tokio::test]
async fn reconnect_replays_withdrawal_without_resending_the_withdrawn_call() {
    let td = start("3").await;
    let mut b = td.mirror_device_client("b", "B").await;
    grant(&td, &mut td.local_cli_client(), "b", json!({"agents":["mock"]})).await;
    rpc(&td, &mut b, MIRROR_SPAWN, spawn_params(RUN)).await;
    rpc(&td, &mut b, MIRROR_SEND, input(RUN, 1, "ws Read {}")).await;
    let call = next(&mut b).await;
    let seq = call.params["seq"].as_u64().unwrap();
    b.disconnect(&td);

    let mut b = td.mirror_connection("b");
    rpc(&td, &mut b, MIRROR_CANCEL, json!({"run_id":RUN,"turn":turn(1)})).await;
    // 等到 mock 在未绑定期间撤回调用并结束，再请求补发。
    tokio::time::timeout(WAIT, async {
        loop {
            match b.call::<Value>(&td, MIRROR_SET_SETTINGS, json!({"run_id":RUN,"settings":{}})).await {
                Ok(_) => break,
                Err(error) => assert_error(error, ErrorCode::Invalid, Some("busy")),
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert!(!attach(&td, &mut b, RUN, seq).await);
    let withdrawn = next(&mut b).await;
    assert_eq!(withdrawn.method, MIRROR_CALL_CANCEL);
    assert_eq!(withdrawn.params["seq"], seq + 1);
    assert_eq!(withdrawn.params["call_id"], call.params["call_id"]);
    let done = next(&mut b).await;
    assert_eq!(done.params["event"]["reason"], "cancelled");
    rpc(&td, &mut b, MIRROR_SEND, input(RUN, 2, "ws Read {}")).await;
    let next_call = next(&mut b).await;
    assert_eq!(next_call.method, MIRROR_CALL);
    assert_ne!(next_call.params["call_id"], call.params["call_id"]);
    assert_eq!(next_call.params["seq"], done.params["seq"].as_u64().unwrap() + 1);
    td.shutdown().await;
}

#[tokio::test]
async fn ack_prunes_history_and_attach_at_last_sequence_replays_nothing() {
    let (td, _, mut b) = fake_fixture(MirrorLimits::default()).await;
    rpc(&td, &mut b, MIRROR_SPAWN, fake_spawn(RUN)).await;
    let log = td.fake.last_handle();
    title(&log, "one").await;
    title(&log, "two").await;
    expect_title(&mut b, RUN, 1, "one").await;
    expect_title(&mut b, RUN, 2, "two").await;

    ack(&td, &mut b, RUN, u64::MAX).await;
    let mut second = td.mirror_connection("b");
    assert!(!attach(&td, &mut second, RUN, 0).await);
    expect_title(&mut second, RUN, 1, "one").await;
    expect_title(&mut second, RUN, 2, "two").await;
    ack(&td, &mut second, RUN, 2).await;
    assert_eq!(td.mirror_outbox_stats(RUN), Some((false, 0)));
    assert!(attach(&td, &mut b, RUN, 1).await);
    assert!(attach(&td, &mut b, RUN, 3).await);
    title(&log, "still bound").await;
    expect_title(&mut second, RUN, 3, "still bound").await;
    assert!(!attach(&td, &mut b, RUN, 3).await);
    title(&log, "fresh").await;
    expect_title(&mut b, RUN, 4, "fresh").await;
    td.shutdown().await;
}

#[tokio::test]
async fn outbox_loss_is_bounded_for_both_connected_and_disconnected_clients() {
    for disconnect in [false, true] {
        let (td, _, mut b) = fake_fixture(MirrorLimits { outbox_bytes: 800, ..Default::default() }).await;
        rpc(&td, &mut b, MIRROR_SPAWN, fake_spawn(RUN)).await;
        let log = td.fake.last_handle();
        let text = "x".repeat(500);
        title(&log, &text).await;
        expect_title(&mut b, RUN, 1, &text).await;
        assert!(matches!(td.mirror_outbox_stats(RUN), Some((false, 501..=800))));
        if disconnect {
            b.disconnect(&td);
            b = td.mirror_connection("b");
        }
        title(&log, &text).await;
        flush_events(&td, &mut b, RUN).await;
        assert_eq!(td.mirror_outbox_stats(RUN), Some((true, 0)));
        for n in 0..12 {
            title(&log, &n.to_string()).await;
        }
        flush_events(&td, &mut b, RUN).await;
        assert_eq!(td.mirror_outbox_stats(RUN), Some((true, 0)));
        assert!(attach(&td, &mut b, RUN, 1).await);
        assert_eq!(log.shutdowns.load(Ordering::SeqCst), 0);

        assert_eq!(rpc(&td, &mut b, MIRROR_SPAWN, fake_spawn(RUN)).await["resumed"], true);
        title(&td.fake.last_handle(), "new sequence").await;
        expect_title(&mut b, RUN, 1, "new sequence").await;
        td.shutdown().await;
    }
}

#[tokio::test]
async fn repeated_attach_is_bounded_across_runs_when_the_connection_is_not_reading() {
    let limit = 1_024;
    let (td, _, mut b) = fake_fixture(MirrorLimits { outbox_bytes: limit, ..Default::default() }).await;
    let text = "t".repeat(700);
    for id in [RUN, RUN_B] {
        rpc(&td, &mut b, MIRROR_SPAWN, fake_spawn(id)).await;
        title(&td.fake.last_handle(), &text).await;
        flush_events(&td, &mut b, id).await;
    }
    let one_notice = td.mirror_outbox_stats(RUN).unwrap().1;
    assert!((701..=limit).contains(&one_notice));
    for _ in 0..2 {
        assert!(!attach(&td, &mut b, RUN, 0).await);
    }
    assert!(attach(&td, &mut b, RUN, 0).await);
    assert_eq!(b.handle.mirror_backlog_bytes(RUN), 3 * one_notice);
    assert_eq!(td.mirror_outbox_stats(RUN), Some((true, 0)));
    assert!(!attach(&td, &mut b, RUN_B, 0).await);
    assert_eq!(td.mirror_outbox_stats(RUN_B), Some((false, one_notice)));
    expect_title(&mut b, RUN, 1, &text).await;
    expect_title(&mut b, RUN_B, 1, &text).await;
    for _ in 0..2 {
        expect_title(&mut b, RUN, 1, &text).await;
    }
    expect_title(&mut b, RUN_B, 1, &text).await;
    assert!(b.drain_now().into_iter().all(|n| n.method == MIRROR_STATUS_CHANGED));
    assert_eq!(b.handle.mirror_backlog_bytes(RUN), 0);
    assert_eq!(b.handle.mirror_backlog_bytes(RUN_B), 0);
    td.shutdown().await;
}

#[tokio::test]
async fn repeated_attach_is_bounded_for_one_run_when_the_connection_is_not_reading() {
    let limit = 1_024;
    let (td, _, mut b) = fake_fixture(MirrorLimits { outbox_bytes: limit, ..Default::default() }).await;
    rpc(&td, &mut b, MIRROR_SPAWN, fake_spawn(RUN)).await;
    title(&td.fake.last_handle(), &"t".repeat(700)).await;
    flush_events(&td, &mut b, RUN).await;
    let one_notice = td.mirror_outbox_stats(RUN).unwrap().1;
    assert!((701..=limit).contains(&one_notice));
    assert_eq!(b.handle.mirror_backlog_bytes(RUN), one_notice);
    for _ in 0..2 {
        assert!(!attach(&td, &mut b, RUN, 0).await);
    }
    for _ in 0..10 {
        assert!(attach(&td, &mut b, RUN, 0).await);
        assert_eq!(b.handle.mirror_backlog_bytes(RUN), 3 * one_notice);
        assert!(b.handle.mirror_backlog_bytes(RUN) <= 2 * limit + one_notice);
    }
    assert_eq!(td.mirror_outbox_stats(RUN), Some((true, 0)));
    assert_eq!(b.drain_now().into_iter().filter(|n| n.method != MIRROR_STATUS_CHANGED).count(), 3);
    assert_eq!(b.handle.mirror_backlog_bytes(RUN), 0);
    td.shutdown().await;
}

#[tokio::test]
async fn mirror_broadcast_uses_the_configured_outbox_limit() {
    let (td, _, mut b) = fake_fixture(MirrorLimits { outbox_bytes: 1024, ..Default::default() }).await;
    rpc(&td, &mut b, MIRROR_SPAWN, fake_spawn(RUN)).await;
    td.ctx
        .clients
        .broadcast(MIRROR_EVENT, json!({"run_id":RUN,"seq":0,"event":{"type":"title","title":"x".repeat(1024)}}));
    title(&td.fake.last_handle(), "within the limit").await;
    expect_title(&mut b, RUN, 1, "within the limit").await;
    td.shutdown().await;
}

#[tokio::test]
async fn disconnected_active_turn_is_cancelled_and_replayed_without_losing_the_process() {
    let limits = MirrorLimits { disconnected_turn: Duration::from_millis(45), ..Default::default() };
    let (td, _, mut b) = fake_fixture(limits).await;
    rpc(&td, &mut b, MIRROR_SPAWN, fake_spawn(RUN)).await;
    let log = td.fake.last_handle();
    rpc(&td, &mut b, MIRROR_SEND, input(RUN, 1, "hold")).await;
    assert_eq!(next(&mut b).await.params["seq"], 1);
    let last = next(&mut b).await;
    assert_eq!(last.params["event"]["event"]["text"], "holding");
    let seq = last.params["seq"].as_u64().unwrap();
    b.disconnect(&td);

    tokio::time::timeout(WAIT, log.turn_finished()).await.unwrap();
    let mut b = td.mirror_connection("b");
    flush_events(&td, &mut b, RUN).await;
    assert!(!attach(&td, &mut b, RUN, seq).await);
    let done = next(&mut b).await;
    assert_eq!(done.params["seq"], seq + 1);
    assert_eq!(done.params["event"]["turn"], turn(1));
    assert_eq!(done.params["event"]["reason"], "cancelled");
    assert_eq!(log.shutdowns.load(Ordering::SeqCst), 0);
    rpc(&td, &mut b, MIRROR_SEND, input(RUN, 2, "next")).await;
    assert_eq!(event(&mut b, "turn_done").await["turn"], turn(2));
    td.shutdown().await;
}

#[tokio::test]
async fn disconnected_idle_run_shuts_down_and_can_still_resume() {
    let limits = MirrorLimits { disconnected_idle: Duration::from_millis(45), ..Default::default() };
    let (td, _, mut b) = fake_fixture(limits).await;
    rpc(&td, &mut b, MIRROR_SPAWN, fake_spawn(RUN)).await;
    let log = td.fake.last_handle();
    b.disconnect(&td);
    tokio::time::timeout(WAIT, log.closed()).await.unwrap();
    assert_eq!(log.shutdowns.load(Ordering::SeqCst), 1);

    let mut b = td.mirror_connection("b");
    assert!(attach(&td, &mut b, RUN, 0).await);
    rejection(&td, &mut b, MIRROR_SEND, input(RUN, 1, "idle"), "not_running").await;
    ack(&td, &mut b, RUN, 1).await;
    assert_eq!(rpc(&td, &mut b, MIRROR_SPAWN, fake_spawn(RUN)).await["resumed"], true);
    title(&td.fake.last_handle(), "resumed").await;
    expect_title(&mut b, RUN, 1, "resumed").await;
    td.shutdown().await;
}

#[tokio::test]
async fn second_connection_takes_delivery_and_old_disconnect_does_not_unbind_it() {
    let (td, _, mut old) = fake_fixture(MirrorLimits::default()).await;
    rpc(&td, &mut old, MIRROR_SPAWN, fake_spawn(RUN)).await;
    let moved = td.fake.last_handle();
    rpc(&td, &mut old, MIRROR_SPAWN, fake_spawn(RUN_B)).await;
    let stays = td.fake.last_handle();
    let mut new = td.mirror_connection("b");
    assert!(!attach(&td, &mut new, RUN, 0).await);
    title(&moved, "moved").await;
    expect_title(&mut new, RUN, 1, "moved").await;
    title(&stays, "only old connection").await;
    expect_title(&mut old, RUN_B, 1, "only old connection").await;

    old.disconnect(&td);
    title(&moved, "still bound").await;
    expect_title(&mut new, RUN, 2, "still bound").await;
    td.shutdown().await;
}

#[tokio::test]
async fn attach_and_ack_check_ownership_and_treat_missing_runs_differently() {
    let (td, _, mut b) = fake_fixture(MirrorLimits::default()).await;
    rpc(&td, &mut b, MIRROR_SPAWN, fake_spawn(RUN)).await;
    let mut c = td.mirror_device_client("c", "C").await;
    for (method, field) in [(MIRROR_ATTACH, "after_seq"), (MIRROR_ACK, "seq")] {
        let mut p = json!({"run_id":RUN});
        p[field] = json!(0);
        let error = c.call::<Value>(&td, method, p).await.unwrap_err();
        assert_error(error, ErrorCode::Forbidden, Some("mirror_device"));
    }
    let error = b.call::<Value>(&td, MIRROR_ATTACH, json!({"run_id":OTHER_RUN,"after_seq":0})).await.unwrap_err();
    assert_error(error, ErrorCode::NotFound, None);
    ack(&td, &mut b, OTHER_RUN, 0).await;
    td.shutdown().await;
}

#[tokio::test]
async fn reattaching_before_the_turn_deadline_resets_it() {
    let limit = Duration::from_secs(30);
    let (td, _, mut b) = fake_fixture(MirrorLimits { disconnected_turn: limit, ..Default::default() }).await;
    rpc(&td, &mut b, MIRROR_SPAWN, fake_spawn(RUN)).await;
    let log = td.fake.last_handle();
    rpc(&td, &mut b, MIRROR_SEND, input(RUN, 1, "hold")).await;
    let _ = next(&mut b).await;
    let last = next(&mut b).await;
    let seq = last.params["seq"].as_u64().unwrap();
    assert_eq!(last.params["event"]["event"]["text"], "holding");
    b.disconnect(&td);
    let mut b = td.mirror_connection("b");
    assert!(!attach(&td, &mut b, RUN, seq).await);
    title(&log, "not cancelled").await;
    expect_title(&mut b, RUN, seq + 1, "not cancelled").await;
    log.release();
    let done = next(&mut b).await;
    assert_eq!(done.params["seq"], seq + 2);
    assert_eq!(done.params["event"]["turn"], turn(1));
    assert_eq!(done.params["event"]["reason"], "completed");
    assert_eq!(log.cancels.load(Ordering::SeqCst), 0);
    td.shutdown().await;
}

#[tokio::test]
async fn mirror_adapter_rejects_being_used_as_another_mirrors_source() {
    use std::sync::Arc;

    use anycon_agent_api::{
        AdapterError, SpawnRequest, WorkspaceBinding, WorkspaceCall, WorkspaceCallResult, WorkspaceCaller,
        WorkspaceContext,
    };
    use anycon_daemon::mirror::fake::FakeSource;

    struct Caller;
    #[async_trait::async_trait]
    impl WorkspaceCaller for Caller {
        async fn call(&self, _: WorkspaceCall) -> WorkspaceCallResult {
            panic!("mirroring a mirror should never reach workspace tools");
        }
    }

    let td = TestDaemon::start_mirror(FakeSource::new("fake")).await;
    let agent = "fake@source";
    let adapter = td.ctx.agents.adapter(agent).unwrap();
    let req = SpawnRequest {
        session_id: RUN.into(),
        cwd: td.workspace.clone(),
        settings: Default::default(),
        env: Default::default(),
        config: Default::default(),
        resume: None,
        fork_from: None,
        allow_account_switch: false,
        agent_info: td.ctx.agents.info(agent).unwrap(),
        workspace: Some(WorkspaceBinding {
            review: None,
            server: Default::default(),
            parents: Default::default(),
            tools: Vec::new(),
            context: WorkspaceContext {
                environment: String::new(),
                claude_md: None,
                agents_md: None,
                system_prompt_append: None,
            },
            caller: Arc::new(Caller),
        }),
    };
    assert!(matches!(adapter.spawn(req).await, Err(AdapterError::Unsupported(message))
        if message == "this agent cannot be mirrored"));
    td.shutdown().await;
}

#[tokio::test]
async fn source_switch_stops_runs_silently_and_preserves_resume_and_scope() {
    let (td, mut human, mut b) = fake_fixture(MirrorLimits::default()).await;
    rpc(&td, &mut b, MIRROR_SPAWN, fake_spawn(RUN)).await;
    let log = td.fake.last_handle();
    rpc(&td, &mut b, MIRROR_SEND, input(RUN, 1, "hold")).await;
    assert_eq!(next(&mut b).await.params["seq"], 1, "B receives the start of the held turn");
    assert_eq!(next(&mut b).await.params["event"]["event"]["text"], "holding", "A has entered the held turn");

    anycon_daemon::config::set_value(&td.paths, "mirror.source", "false").unwrap();
    td.ctx.config.reload().unwrap();
    let error = human.call::<Value>(&td, NODE_MIRROR_LINK_CODE, json!({})).await.unwrap_err();
    assert_error(error, ErrorCode::Forbidden, Some("source_off"));
    rejection(&td, &mut b, MIRROR_SPAWN, fake_spawn(RUN), "source_off").await;
    rejection(&td, &mut b, MIRROR_SEND, input(RUN, 2, "blocked"), "source_off").await;
    let status: MirrorStatus = b.call(&td, MIRROR_STATUS, json!({})).await.unwrap();
    assert!(!status.enabled && status.agents.is_empty(), "a racing status sees the source switch");
    tokio::time::timeout(WAIT, log.closed()).await.expect("source shutdown closes the mock process");
    assert_eq!(log.shutdowns.load(Ordering::SeqCst), 1);
    assert!(b.drain_now().iter().all(|n| n.method != MIRROR_EVENT), "source shutdown sends no turn or exit events");

    let scope: MirrorScopeGetResult = human.call(&td, MIRROR_SCOPE_GET, json!({"requester":"b"})).await.unwrap();
    assert_eq!(scope.scope.max_runs, 4);
    grant(&td, &mut human, "b", json!({"daily_turns":15})).await;
    assert!(td.ctx.peers.record("b").is_some());
    let resume: Option<String> = sqlx::query_scalar("SELECT resume FROM mirror_runs WHERE run_id = ?")
        .bind(RUN)
        .fetch_one(td.ctx.store.pool())
        .await
        .unwrap();
    assert!(resume.is_some());
    let info: anycon_protocol::NodeInfo = human.call(&td, NODE_INFO, json!({})).await.unwrap();
    assert!(
        !info.mirror_source && info.mirror_target && info.capabilities.mirror_source && info.capabilities.mirror_target
    );

    anycon_daemon::config::set_value(&td.paths, "mirror.source", "true").unwrap();
    td.ctx.config.reload().unwrap();
    let mut b = td.mirror_connection("b");
    let resumed = tokio::time::timeout(WAIT, async {
        loop {
            match b.call::<Value>(&td, MIRROR_SPAWN, fake_spawn(RUN)).await {
                Ok(value) => break value,
                Err(error) => {
                    assert_error(error, ErrorCode::Invalid, Some("source_off"));
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            }
        }
    })
    .await
    .expect("once the old process has stopped, B can spawn the same run again");
    assert_eq!(resumed["resumed"], true);
    rpc(&td, &mut b, MIRROR_SEND, input(RUN, 2, "resumed")).await;
    assert_eq!(event(&mut b, "turn_done").await["turn"], turn(2));
    td.shutdown().await;
}

// ---- 审查的运行（review / reviewed） ----

#[tokio::test]
async fn tool_names_must_be_plain_and_unique() {
    let (td, _, mut b) = fake_fixture(MirrorLimits::default()).await;
    let tool = |name: &str, review: bool| json!({"name":name,"description":"d","input_schema":{"type":"object"},"read_only":false,"review":review});
    let with = |tools: Vec<Value>| {
        let mut p = spawn_params(RUN);
        p["tools"] = json!(tools);
        p
    };
    let long = "a".repeat(65);
    let refused = [
        vec![tool("Shell", true), tool("Shell", true)],
        vec![tool("Shell", true), tool("Shell", false)],
        vec![tool("Read,Shell", false)],
        vec![tool("*", false)],
        vec![tool("", false)],
        vec![tool("Read File", false)],
        vec![tool(&long, false)],
        vec![tool("_a", false)],
        vec![tool("1a", false)],
        vec![tool("-a", false)],
        vec![tool("a__b", false)],
    ];
    for tools in refused {
        let err = b.call::<Value>(&td, MIRROR_SPAWN, with(tools.clone())).await.unwrap_err();
        assert_eq!(err.stable_code(), Some(ErrorCode::Invalid), "{tools:?}");
        assert_eq!(err.data.as_ref().and_then(|d| d.field.as_deref()), Some("tools.name"), "{tools:?}");
    }
    let real = ["Read", "Grep", "Glob", "Diff", "Write", "Edit", "Shell"].map(|n| tool(n, n == "Shell"));
    rpc(&td, &mut b, MIRROR_SPAWN, with(real.to_vec())).await;
    rpc(&td, &mut b, MIRROR_SPAWN, with(vec![tool(&"a".repeat(64), false), tool("a_b-C9", false)])).await;
    td.shutdown().await;
}

fn review_spawn(id: &str, review: bool) -> Value {
    let mut p = spawn_params(id);
    p["settings"]["review"] = json!(review);
    p["tools"] = json!([
        {"name":"Read","description":"read","input_schema":{"type":"object"},"read_only":true},
        {"name":"Shell","description":"run","input_schema":{"type":"object"},"read_only":false,"review":true}
    ]);
    p
}

/// 发一轮，按顺序收下每次调用并回结果，返回每次调用的原始参数；最后等这一轮结束。
async fn run_calls(
    td: &TestDaemon,
    b: &mut TestClient,
    id: &str,
    sequence: u64,
    text: &str,
    count: usize,
) -> Vec<Value> {
    rpc(td, b, MIRROR_SEND, input(id, sequence, text)).await;
    let mut calls = Vec::new();
    for _ in 0..count {
        let call = b.wait_notification(WAIT, |n| n.method == MIRROR_CALL).await.expect("mirror call");
        result(td, b, &call.params, "done", false).await;
        calls.push(call.params);
    }
    assert_eq!(event(b, "turn_done").await["turn"], turn(sequence));
    calls
}

fn reviewed_flags(calls: &[Value]) -> Vec<bool> {
    calls.iter().map(|c| c["reviewed"].as_bool().unwrap_or(false)).collect()
}

#[tokio::test]
async fn status_reports_the_reviewer_capability_of_each_agent() {
    let (td, _, mut b) = fake_fixture(MirrorLimits::default()).await;
    let reviewers = |status: MirrorStatus| {
        let mut r: Vec<_> = status.agents.into_iter().map(|a| (a.id, a.reviewer)).collect();
        r.sort();
        r
    };
    let status: MirrorStatus = b.call(&td, MIRROR_STATUS, json!({})).await.unwrap();
    assert_eq!(reviewers(status), [("fake".into(), false), ("mock".into(), true)]);
    td.set_fake_mirror_reviewer(true).await;
    let raw = rpc(&td, &mut b, MIRROR_STATUS, json!({})).await;
    let fake = raw["agents"].as_array().unwrap().iter().find(|a| a["id"] == "fake").unwrap();
    assert_eq!(fake["reviewer"], true);
    td.set_fake_mirror_reviewer(false).await;
    let raw = rpc(&td, &mut b, MIRROR_STATUS, json!({})).await;
    let fake = raw["agents"].as_array().unwrap().iter().find(|a| a["id"] == "fake").unwrap();
    assert!(fake.get("reviewer").is_none());
    td.shutdown().await;
}

#[tokio::test]
async fn spawn_with_review_needs_an_agent_with_a_reviewer() {
    let (td, _, mut b) = fake_fixture(MirrorLimits::default()).await;
    let mut p = fake_spawn(RUN);
    p["settings"]["review"] = json!(true);
    rejection(&td, &mut b, MIRROR_SPAWN, p.clone(), "no_reviewer").await;
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM mirror_runs").fetch_one(td.ctx.store.pool()).await.unwrap(),
        0
    );
    td.set_fake_mirror_reviewer(true).await;
    rpc(&td, &mut b, MIRROR_SPAWN, p).await;
    rpc(&td, &mut b, MIRROR_SPAWN, review_spawn(RUN_B, true)).await;
    td.shutdown().await;
}

#[tokio::test]
async fn reviewed_flag_follows_confirmation_tool_spec_tool_use_id_and_asked_ids() {
    let (td, _, mut b) = fake_fixture(MirrorLimits::default()).await;
    rpc(&td, &mut b, MIRROR_SPAWN, review_spawn(RUN, true)).await;
    // 没确认：全部 false
    let calls = run_calls(&td, &mut b, RUN, 1, "ws-id u0 Shell {}", 1).await;
    assert_eq!(reviewed_flags(&calls), [false]);
    assert!(calls[0].get("reviewed").is_none());

    let script = [
        "review-confirm",
        "ws-id a Shell {}", // 确认过、没被问过：true
        "review-asked b",
        "ws-id b Shell {}", // 被问过：false
        "ws-id b Shell {}", // 同一个 id 再来（撤回后重发、重试）：这个运行里一直记着，仍然是 false
        "ws-noid Shell {}", // 没有 tool_use_id：false
        "review-asked d",
        "ws-id d Read {}",  // 工具不要审：false
        "ws-id d Shell {}", // d 还在 asked 里：false
        "ws-id e Read {}",  // 不要审的工具：false
    ]
    .join("\n");
    let calls = run_calls(&td, &mut b, RUN, 2, &script, 7).await;
    assert_eq!(reviewed_flags(&calls), [true, false, false, false, false, false, false]);
    td.shutdown().await;
}

#[tokio::test]
async fn a_run_spawned_without_review_never_reports_reviewed() {
    let (td, _, mut b) = fake_fixture(MirrorLimits::default()).await;
    rpc(&td, &mut b, MIRROR_SPAWN, review_spawn(RUN, false)).await;
    let calls =
        run_calls(&td, &mut b, RUN, 1, "review-confirm\nreview-asked x\nws-id a Shell {}\nws-id b Read {}", 2).await;
    for call in &calls {
        assert!(!serde_json::to_string(call).unwrap().contains("reviewed"), "{call}");
    }
    td.shutdown().await;
}

#[tokio::test]
async fn respawning_a_run_takes_the_new_review_setting_and_a_fresh_review_state() {
    let (td, _, mut b) = fake_fixture(MirrorLimits::default()).await;
    rpc(&td, &mut b, MIRROR_SPAWN, review_spawn(RUN, true)).await;
    let calls = run_calls(&td, &mut b, RUN, 1, "review-confirm\nws-id a Shell {}", 1).await;
    assert_eq!(reviewed_flags(&calls), [true]);
    rpc(&td, &mut b, MIRROR_SPAWN, review_spawn(RUN, false)).await;
    let calls = run_calls(&td, &mut b, RUN, 2, "review-confirm\nws-id a Shell {}", 1).await;
    assert!(calls[0].get("reviewed").is_none());
    rpc(&td, &mut b, MIRROR_SPAWN, review_spawn(RUN, true)).await;
    // 新进程没有确认过
    let calls = run_calls(&td, &mut b, RUN, 3, "ws-id a Shell {}", 1).await;
    assert!(calls[0].get("reviewed").is_none());
    td.shutdown().await;
}

#[tokio::test]
async fn changing_review_in_set_settings_asks_for_a_restart_and_keeps_the_process() {
    let (td, _, mut b) = fake_fixture(MirrorLimits::default()).await;
    let set = |id: &str, review: bool| json!({"run_id":id,"settings":{"review":review}});
    rpc(&td, &mut b, MIRROR_SPAWN, review_spawn(RUN, false)).await;
    rpc(&td, &mut b, MIRROR_SPAWN, review_spawn(RUN_B, true)).await;
    run_calls(&td, &mut b, RUN_B, 1, "review-confirm", 0).await;
    assert_eq!(rpc(&td, &mut b, MIRROR_SET_SETTINGS, set(RUN, true)).await, json!({"restart_required":true}));
    assert_eq!(rpc(&td, &mut b, MIRROR_SET_SETTINGS, set(RUN, false)).await, json!({"restart_required":false}));
    assert_eq!(rpc(&td, &mut b, MIRROR_SET_SETTINGS, set(RUN_B, false)).await, json!({"restart_required":true}));
    assert_eq!(rpc(&td, &mut b, MIRROR_SET_SETTINGS, set(RUN_B, true)).await, json!({"restart_required":false}));
    // 进程原样留着，审查状态没变：确认在 `set_settings` 之前的一轮里做，之后的一轮不再确认
    let calls = run_calls(&td, &mut b, RUN_B, 2, "ws-id a Shell {}", 1).await;
    assert_eq!(reviewed_flags(&calls), [true]);

    let mut p = fake_spawn(RUN_C);
    p["settings"]["review"] = json!(false);
    rpc(&td, &mut b, MIRROR_SPAWN, p).await;
    rejection(&td, &mut b, MIRROR_SET_SETTINGS, set(RUN_C, true), "no_reviewer").await;
    assert_eq!(rpc(&td, &mut b, MIRROR_SET_SETTINGS, set(RUN_C, false)).await, json!({"restart_required":false}));
    td.shutdown().await;
}

#[tokio::test]
async fn a_resent_call_keeps_the_reviewed_value_it_was_created_with() {
    let (td, _, mut b) = fake_fixture(MirrorLimits::default()).await;
    rpc(&td, &mut b, MIRROR_SPAWN, review_spawn(RUN, true)).await;
    rpc(&td, &mut b, MIRROR_SEND, input(RUN, 1, "review-confirm\nws-id a Shell {}")).await;
    let call = next(&mut b).await;
    assert_eq!(call.method, MIRROR_CALL);
    assert_eq!(call.params["reviewed"], true);
    b.disconnect(&td);
    let mut b = td.mirror_connection("b");
    assert!(!attach(&td, &mut b, RUN, 0).await);
    let replay = next(&mut b).await;
    assert_eq!(replay.method, MIRROR_CALL);
    assert_eq!(replay.params, call.params);
    result(&td, &mut b, &replay.params, "done", false).await;
    assert_eq!(event(&mut b, "turn_done").await["turn"], turn(1));
    td.shutdown().await;
}

#[tokio::test]
async fn spawn_audit_records_whether_the_run_is_reviewed() {
    let (td, mut human, mut b) = fake_fixture(MirrorLimits::default()).await;
    rpc(&td, &mut b, MIRROR_SPAWN, review_spawn(RUN, true)).await;
    rpc(&td, &mut b, MIRROR_SPAWN, review_spawn(RUN_B, false)).await;
    let audit: anycon_protocol::NodeAuditResult = human.call(&td, NODE_AUDIT, json!({"limit":200})).await.unwrap();
    let review_of = |run: &str| {
        audit
            .entries
            .iter()
            .find(|e| e.action == "mirror.spawn" && e.target.as_deref() == Some(run))
            .map(|e| e.detail["review"].clone())
    };
    assert_eq!(review_of(RUN), Some(json!(true)));
    assert_eq!(review_of(RUN_B), Some(json!(false)));
    td.shutdown().await;
}

#[tokio::test]
async fn mock_declares_no_reviewer_unless_a_test_opts_in() {
    let td = TestDaemon::start_mirror_serve(&[("sessions.max_concurrent", "5")]).await;
    let mut human = td.local_cli_client();
    let mut b = td.mirror_device_client("b", "B").await;
    grant(&td, &mut human, "b", json!({"agents":["mock"],"max_runs":4})).await;
    let raw = rpc(&td, &mut b, MIRROR_STATUS, json!({})).await;
    let mock = raw["agents"].as_array().unwrap().iter().find(|a| a["id"] == "mock").unwrap();
    assert!(mock.get("reviewer").is_none(), "{mock}");
    rejection(&td, &mut b, MIRROR_SPAWN, review_spawn(RUN, true), "no_reviewer").await;
    // 不审查的运行里，`review-confirm` 这样的脚本行不会让任何调用变成已审查
    rpc(&td, &mut b, MIRROR_SPAWN, review_spawn(RUN, false)).await;
    let calls = run_calls(&td, &mut b, RUN, 1, "review-confirm\nws-id a Shell {}", 1).await;
    assert!(calls[0].get("reviewed").is_none(), "{}", calls[0]);
    td.shutdown().await;
}

#[tokio::test]
async fn changing_review_is_answered_while_the_agent_runs_its_own_turn_but_other_changes_are_busy() {
    let (td, _, mut b) = fake_fixture(MirrorLimits::default()).await;
    td.set_fake_mirror_reviewer(true).await;
    let mut p = fake_spawn(RUN);
    p["settings"]["review"] = json!(true);
    rpc(&td, &mut b, MIRROR_SPAWN, p).await;
    let set = |review: bool| json!({"run_id":RUN,"settings":{"review":review}});
    assert_eq!(rpc(&td, &mut b, MIRROR_SET_SETTINGS, set(true)).await, json!({"restart_required":false}));

    // agent 自己开了一轮
    td.fake.last_handle().inject(AgentEvent::TurnStarted).await;
    assert!(event(&mut b, "turn_started").await["marker"].is_u64());
    assert_eq!(rpc(&td, &mut b, MIRROR_SET_SETTINGS, set(false)).await, json!({"restart_required":true}));
    rejection(&td, &mut b, MIRROR_SET_SETTINGS, set(true), "busy").await;

    // 审查器之后没了：`no_reviewer` 按当前的能力判断，不按拉起时的快照
    td.set_fake_mirror_reviewer(false).await;
    rejection(&td, &mut b, MIRROR_SET_SETTINGS, set(true), "no_reviewer").await;
    td.shutdown().await;
}

#[tokio::test]
async fn status_changed_is_pushed_when_only_the_reviewer_capability_flips() {
    let (td, _, mut b) = fake_fixture(MirrorLimits::default()).await;
    rpc(&td, &mut b, MIRROR_STATUS, json!({})).await;
    b.drain_now();
    td.set_fake_mirror_reviewer(true).await;
    b.wait_notification(WAIT, |n| n.method == MIRROR_STATUS_CHANGED).await.expect("status changed on");
    b.drain_now();
    td.set_fake_mirror_reviewer(false).await;
    b.wait_notification(WAIT, |n| n.method == MIRROR_STATUS_CHANGED).await.expect("status changed off");
    td.shutdown().await;
}

#[tokio::test]
async fn a_sub_agent_call_gets_the_same_reviewed_decision_as_a_top_level_call() {
    let (td, _, mut b) = fake_fixture(MirrorLimits::default()).await;
    rpc(&td, &mut b, MIRROR_SPAWN, review_spawn(RUN, true)).await;
    let script = [
        "ws-sub p0 s0 Shell {}", // 没确认：false
        "review-confirm",
        "ws-sub p1 s1 Shell {}", // 确认过、没被问过：true
        "ws-id t1 Shell {}",     // 顶层调用：同样是 true
        "review-asked s2",
        "ws-sub p2 s2 Shell {}", // 被问过：false
        "ws-sub p3 s3 Read {}",  // 不要审的工具：false
    ]
    .join("\n");
    let calls = run_calls(&td, &mut b, RUN, 1, &script, 5).await;
    assert_eq!(reviewed_flags(&calls), [false, true, true, false, false]);
    let parents: Vec<_> = calls.iter().map(|c| c["parent_tool_use_id"].as_str()).collect();
    assert_eq!(parents, [Some("p0"), Some("p1"), None, Some("p2"), Some("p3")]);
    td.shutdown().await;
}
