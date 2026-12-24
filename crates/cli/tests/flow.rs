//! `anycon flow` 对真实 daemon 的端到端（docs/spec/cli.md § 3.11）：定义、运行、gate、设置和 agent 护栏。

mod common;

use std::path::Path;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use anycon_daemon::{
    config::Paths,
    flows::{builtin::PLAN_BUILD_REVIEW_ID, sched::FlowBoot},
    judge::{service::Position, CallError, JudgeReply},
    testutil::{FakeJudgeBackend, FakeReply, FakeRequest, TestDaemon},
};
use anycon_protocol::{methods, NodeCapabilities, RpcMessage};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

use common::{anycon, Run};

const AGENT: &[(&str, &str)] = &[("ANYCON_AGENT", "fake")];
const ALLOW_PUSH: &[&str] = &["--allow-push", "planner", "--allow-push", "coder", "--allow-push", "reviewer"];

async fn cli(node: &TestDaemon, args: &[&str]) -> Run {
    anycon(&node.paths.home, args, None, &[]).await
}

fn ok(run: Run) -> Run {
    assert_eq!(run.code, 0, "stdout: {}\nstderr: {}", run.stdout, run.stderr);
    run
}

fn write_json(dir: &Path, name: &str, value: &Value) -> String {
    let path = dir.join(name);
    std::fs::write(&path, serde_json::to_vec(value).unwrap()).unwrap();
    path.to_string_lossy().into_owned()
}

fn definition() -> Value {
    json!({
        "name": "Confirm the change", "format": 1, "roles": { "worker": {} },
        "body": [{ "kind": "gate", "id": "confirm", "form": "confirm", "note": "Ready to go?" }],
    })
}

#[tokio::test]
async fn list_show_export_validate_save_and_remove() {
    let node = TestDaemon::start_with(&[], true).await;
    let home = &node.paths.home;
    let listed = ok(cli(&node, &["flow", "ls", "--json"]).await).json();
    assert_eq!(listed["flows"].as_array().unwrap().len(), 1);
    assert_eq!(listed["flows"][0]["id"], PLAN_BUILD_REVIEW_ID);
    assert_eq!(listed["flows"][0]["builtin"], true);
    assert!(listed["flows"][0].get("body").is_none());
    let human = ok(cli(&node, &["flow", "show", PLAN_BUILD_REVIEW_ID]).await);
    assert!(human.stdout.contains("74 dispatches") && human.stdout.contains("approve"));
    let shown = ok(cli(&node, &["flow", "show", PLAN_BUILD_REVIEW_ID, "--json"]).await).json();
    let exported = ok(cli(&node, &["flow", "export", PLAN_BUILD_REVIEW_ID]).await);
    assert_eq!(serde_json::from_str::<Value>(&exported.stdout).unwrap(), shown);
    let exported = ok(cli(&node, &["flow", "export", PLAN_BUILD_REVIEW_ID, "--json"]).await);
    assert_eq!(exported.json(), shown);

    let mut flow = definition();
    let path = write_json(node.dir.path(), "flow.json", &flow);
    let valid = ok(anycon(home, &["flow", "validate", &path, "--json"], None, AGENT).await).json();
    assert_eq!(valid, json!({ "errors": [], "warnings": [], "bounds": { "max_dispatches": 0, "max_parallel": 1 } }));
    let saved = ok(cli(&node, &["flow", "save", &path, "--json"]).await).json();
    let id = saved["id"].as_str().unwrap();
    assert_eq!(uuid::Uuid::parse_str(id).unwrap().to_string(), id);
    assert_eq!(saved["name"], flow["name"]);
    assert_eq!(saved["body"], flow["body"]);

    flow["id"] = json!(id);
    flow["name"] = json!("Updated definition");
    let path = write_json(node.dir.path(), "flow.json", &flow);
    let replaced = ok(cli(&node, &["flow", "save", &path, "--json"]).await).json();
    assert_eq!(replaced["id"], id);
    assert_eq!(replaced["name"], flow["name"]);
    assert_eq!(ok(cli(&node, &["flow", "show", id, "--json"]).await).json(), replaced);
    let listed = ok(cli(&node, &["flow", "ls"]).await);
    assert!(listed.stdout.contains(id) && listed.stdout.contains("Updated definition"));

    flow["body"][0]["of"] = json!({ "step": "missing", "field": "items" });
    flow["name"] = json!("");
    let path = write_json(node.dir.path(), "invalid.json", &flow);
    let invalid = cli(&node, &["flow", "validate", &path, "--json"]).await;
    assert_eq!(invalid.code, 2, "{}", invalid.stderr);
    let validation = invalid.json();
    assert!(validation.get("bounds").is_none());
    assert!(validation["errors"].as_array().unwrap().len() >= 2, "{validation}");
    let rejected = cli(&node, &["flow", "save", &path, "--json"]).await;
    assert_eq!(rejected.code, 2, "{}", rejected.stderr);
    for issue in validation["errors"].as_array().unwrap() {
        let code = issue["code"].as_str().unwrap();
        assert!(rejected.stderr.contains(&format!("error: {code}")), "{}", rejected.stderr);
    }
    assert_eq!(ok(cli(&node, &["flow", "rm", id, "--json"]).await).json(), json!({}));
    let missing = cli(&node, &["flow", "show", id]).await;
    assert_eq!(missing.code, 1);
    assert!(missing.stderr.contains("not_found"));
    let built_in = cli(&node, &["flow", "rm", PLAN_BUILD_REVIEW_ID]).await;
    assert_eq!(built_in.code, 5);
    assert!(built_in.stderr.contains("built-in flow is read-only"));
    node.shutdown().await;
}

#[tokio::test]
async fn writes_are_refused_in_an_agent_before_connecting_or_reading_files() {
    let home = tempfile::tempdir().unwrap();
    for args in [
        &["flow", "save", "missing.json"][..],
        &["flow", "draft", "Review the change"],
        &["flow", "check", "set", "demo", "test", "--", "git", "status"],
        &["flow", "check", "rm", "demo", "test"],
        &["flow", "rm", PLAN_BUILD_REVIEW_ID],
        &["flow", "pause", "run"],
        &["flow", "cancel", "run"],
        &["flow", "resume", "run"],
        &["flow", "approve", "run", "--file", "missing.json"],
        &["flow", "stop", "run"],
        &["flow", "config", "--pause"],
        &["flow", "config", "--unpause"],
        &["flow", "config", "--daily-dispatches", "1"],
        &["flow", "config", "--max-sessions", "1"],
    ] {
        let result = anycon(home.path(), args, None, AGENT).await;
        assert_eq!(result.code, 5, "{args:?}: {}", result.stderr);
        assert!(result.stderr.contains("ANYCON_AGENT") && result.stderr.contains("run it from your own terminal"));
    }
    // `flow run` 在 agent 里是替用户做的，要说得出是哪个会话（docs/spec/daemon.md § 22.9）；说不出就不连接
    let result = anycon(home.path(), &["flow", "run", "todo"], None, AGENT).await;
    assert_eq!(result.code, 5, "{}", result.stderr);
    assert!(
        result.stderr.contains("ANYCON_SESSION_ID") && result.stderr.contains("Tell the user"),
        "{}",
        result.stderr
    );
}

/// 会话里的 agent 运行 `anycon flow run`：请求带上这个会话，节点只在这一轮是人发消息开的时候接受。
#[tokio::test]
async fn run_inside_an_agent_session_names_the_session_and_reports_a_refusal() {
    let node = TestDaemon::start_with(&[], true).await;
    setup_project(&node).await;
    let todo = add_todo(&node).await;
    let home = &node.paths.home;
    let mut args = vec!["flow", "run", todo.as_str(), "--json"];
    args.extend_from_slice(ALLOW_PUSH);

    // 那一轮已经结束：拒绝，说明原因，没有运行
    let mut c = node.local_cli_client();
    let idle: Value = c
        .call(
            &node,
            methods::SESSION_CREATE,
            json!({ "agent": "fake", "project": "demo", "prompt": "say hello", "message_id": uuid::Uuid::new_v4().to_string() }),
        )
        .await
        .unwrap();
    let idle = idle["id"].as_str().unwrap().to_string();
    let start = std::time::Instant::now();
    loop {
        let now: Value = c.call(&node, methods::SESSION_GET, json!({ "session_id": idle })).await.unwrap();
        if now["status"] == "idle" {
            break;
        }
        assert!(start.elapsed() < Duration::from_secs(20), "the session never became idle: {now}");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let env = [("ANYCON_AGENT", "fake"), ("ANYCON_SESSION_ID", idle.as_str())];
    let refused = anycon(home, &args, None, &env).await;
    assert_eq!(refused.code, 5, "{}", refused.stderr);
    assert!(
        refused.stderr.contains("`anycon flow run` was refused")
            && refused.stderr.contains("was not started by a message from a person"),
        "{}",
        refused.stderr
    );
    let runs = ok(cli(&node, &["flow", "runs", "--json"]).await).json();
    assert_eq!(runs["runs"].as_array().unwrap().len(), 0, "{runs}");

    // 人开的一轮还在跑：开始，发起者带这个会话
    let held: Value = c
        .call(
            &node,
            methods::SESSION_CREATE,
            json!({ "agent": "fake", "project": "demo", "prompt": "please hold", "message_id": uuid::Uuid::new_v4().to_string() }),
        )
        .await
        .unwrap();
    let held = held["id"].as_str().unwrap().to_string();
    let start = std::time::Instant::now();
    loop {
        let now: Value = c.call(&node, methods::SESSION_GET, json!({ "session_id": held })).await.unwrap();
        if now["status"] == "running" {
            break;
        }
        assert!(start.elapsed() < Duration::from_secs(20), "the session never started running: {now}");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let env = [("ANYCON_AGENT", "fake"), ("ANYCON_SESSION_ID", held.as_str())];
    let started = ok(anycon(home, &args, None, &env).await).json();
    assert_eq!(started["run"]["started_by"], json!({ "kind": "local", "session_id": held }));
    node.shutdown().await;
}

#[tokio::test]
async fn check_writes_reject_remote_selectors_before_connecting() {
    let home = tempfile::tempdir().unwrap();
    for selector in [["--hub", "https://example.invalid"], ["--node", "remote"]] {
        for command in [&["set", "demo", "test", "--", "git", "status"][..], &["rm", "demo", "test"]] {
            let mut args = vec!["flow", "check"];
            args.extend(selector);
            args.extend(command);
            let result = anycon(home.path(), &args, None, &[]).await;
            assert_eq!(result.code, 2, "{args:?}: {}", result.stderr);
            assert!(result.stderr.contains("on the node's machine"), "{}", result.stderr);
        }
    }
}

async fn expect_unsupported(args: &[&str], capability: &'static str) {
    let home = tempfile::tempdir().unwrap();
    let mut listener = anycon_daemon::local::bind(&Paths::new(home.path()).sock()).unwrap();
    let server = tokio::spawn(async move {
        let socket = listener.accept().await.unwrap();
        let mut socket = BufReader::new(socket);
        let mut line = String::new();
        socket.read_line(&mut line).await.unwrap();
        let RpcMessage::Request(request) = RpcMessage::decode(line.as_bytes()).unwrap() else {
            panic!("expected node.info request");
        };
        assert_eq!(request.method, methods::NODE_INFO);
        let mut capabilities = serde_json::to_value(NodeCapabilities::default()).unwrap();
        capabilities["flow"] = json!(true);
        capabilities.as_object_mut().unwrap().remove("flow_routing");
        capabilities.as_object_mut().unwrap().remove(capability);
        let response = RpcMessage::result(
            request.id,
            json!({
                "node_id": "00000000000000000000000000000000", "name": "Old node", "version": "0.1.0",
                "protocol_version": 1, "platform": "test", "capabilities": capabilities, "started_at_ms": 0,
            }),
        );
        socket.write_all(&response.encode()).await.unwrap();
        socket.write_all(b"\n").await.unwrap();
        line.clear();
        let read = tokio::time::timeout(Duration::from_secs(5), socket.read_line(&mut line)).await.unwrap().unwrap();
        assert_eq!(read, 0, "unexpected request after capability check: {line}");
    });
    let mut flags = vec!["--local", "--json", "flow"];
    flags.extend(args);
    let result = anycon(home.path(), &flags, None, &[]).await;
    assert_eq!(result.code, 1, "{}", result.stderr);
    assert!(result.stderr.contains("unsupported") && result.stderr.contains(&format!("capabilities.{capability}")));
    if capability == "flow" {
        assert!(!result.stderr.contains("flow_routing"), "{}", result.stderr);
    }
    tokio::time::timeout(Duration::from_secs(5), server).await.unwrap().unwrap();
}

#[tokio::test]
async fn a_node_without_flow_capability_is_rejected_before_a_flow_request() {
    expect_unsupported(&["ls"], "flow").await;
    expect_unsupported(&["draft", "Review"], "flow").await;
    expect_unsupported(&["check", "ls"], "flow").await;
}

#[tokio::test]
async fn routing_requires_its_own_capability() {
    for args in [
        &["draft", "Review"][..],
        &["check", "ls"],
        &["check", "rm", "demo", "test"],
        &["check", "set", "demo", "test", "--", "git", "status"],
    ] {
        expect_unsupported(args, "flow_routing").await;
    }
}

#[tokio::test]
async fn parallel_save_does_not_send_flow_put_to_an_old_daemon() {
    let dir = tempfile::tempdir().unwrap();
    for node in [
        json!({"kind":"parallel","id":"p","branches":[]}),
        json!({"kind":"map","id":"each","parallel":2}),
        json!({"kind":"map","id":"each","resolve":{"role":"worker"}}),
        json!({"kind":"choice","id":"c","branches":[{"body":[{"kind":"map","parallel":3}]}]}),
    ] {
        let path = write_json(
            dir.path(),
            "parallel.json",
            &json!({"name":"Parallel", "format":1,"roles":{"worker":{}},"body":[node]}),
        );
        expect_unsupported(&["save", &path], "flow_parallel").await;
    }
}

#[tokio::test]
async fn a_remote_check_is_not_started_on_a_node_without_the_capability() {
    let todo = "11111111-1111-4111-8111-111111111111";
    expect_unsupported(&["run", todo, "--check", "test=Lab"], "flow_remote_check").await;
}

#[tokio::test]
async fn run_sends_the_remote_checks_with_flow_start() {
    let todo = "11111111-1111-4111-8111-111111111111";
    let home = tempfile::tempdir().unwrap();
    let mut listener = anycon_daemon::local::bind(&Paths::new(home.path()).sock()).unwrap();
    let server = tokio::spawn(async move {
        let mut socket = BufReader::new(listener.accept().await.unwrap());
        let mut calls = Vec::new();
        let mut line = String::new();
        while socket.read_line(&mut line).await.unwrap() != 0 {
            let RpcMessage::Request(request) = RpcMessage::decode(line.as_bytes()).unwrap() else {
                panic!("expected a request: {line}");
            };
            let result = match request.method.as_str() {
                methods::NODE_INFO => {
                    let mut capabilities = serde_json::to_value(NodeCapabilities::default()).unwrap();
                    capabilities["flow"] = json!(true);
                    capabilities["flow_remote_check"] = json!(true);
                    json!({
                        "node_id": "00000000000000000000000000000000", "name": "B", "version": "0.1.0",
                        "protocol_version": 1, "platform": "test", "capabilities": capabilities, "started_at_ms": 0,
                    })
                }
                methods::MIRROR_LINKS => json!({"links": [{
                    "node_id": "cccccccccccccccccccccccccccccccc", "name": "Linux box", "fingerprint": "f",
                    "paired_ms": 0, "online": true,
                }]}),
                methods::TODO_GET => json!({
                    "id": todo, "title": "t", "body": "", "project": "app", "state": "open",
                    "source": {"kind": "local"}, "unreviewed": false, "created_ms": 0, "updated_ms": 0,
                }),
                methods::FLOW_START => json!({}),
                other => panic!("unexpected request {other}"),
            };
            calls.push((request.method.clone(), json!(request.params)));
            socket.write_all(&RpcMessage::result(request.id, result).encode()).await.unwrap();
            socket.write_all(b"\n").await.unwrap();
            line.clear();
        }
        calls
    });
    let args = ["--local", "--json", "flow", "run", todo, "--check", "test=Linux box", "--check", "lint=Linux box:web"];
    let result = anycon(home.path(), &args, None, &[]).await;
    assert_eq!(result.code, 0, "{}", result.stderr);
    let calls = tokio::time::timeout(Duration::from_secs(5), server).await.unwrap().unwrap();
    let (_, params) = calls.iter().find(|(method, _)| method == methods::FLOW_START).expect("flow.start");
    let node = "cccccccccccccccccccccccccccccccc";
    assert_eq!(params["todo_id"], todo);
    assert_eq!(
        params["checks"],
        json!({"test": {"node": node, "project": "app"}, "lint": {"node": node, "project": "web"}})
    );
}

async fn git(repo: &Path, args: &[&str]) {
    let result = tokio::time::timeout(
        Duration::from_secs(15),
        tokio::process::Command::new("git")
            .args(args)
            .current_dir(repo)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", repo.join("missing-git-config"))
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .stdin(Stdio::null())
            .kill_on_drop(true)
            .output(),
    )
    .await
    .expect("git timed out")
    .expect("run git");
    assert!(result.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&result.stderr));
}

async fn setup_project(node: &TestDaemon) {
    let repo = node.workspace.join("demo");
    std::fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]).await;
    git(&repo, &["config", "user.name", "Anycon Test"]).await;
    git(&repo, &["config", "user.email", "test@example.invalid"]).await;
    git(&repo, &["-c", "commit.gpgsign=false", "commit", "-q", "--allow-empty", "-m", "initial"]).await;
}

async fn add_todo(node: &TestDaemon) -> String {
    ok(cli(node, &["todo", "add", "Test the workflow", "--project", "demo", "--json"]).await).json()["id"]
        .as_str()
        .unwrap()
        .into()
}

async fn start_run(node: &TestDaemon, todo: &str, flags: &[&str]) -> Value {
    let mut args = vec!["flow", "run", todo, "--json"];
    args.extend_from_slice(ALLOW_PUSH);
    args.extend_from_slice(flags);
    ok(cli(node, &args).await).json()
}

async fn status(node: &TestDaemon, run: &str) -> Value {
    ok(cli(node, &["flow", "status", run, "--json"]).await).json()
}

#[tokio::test]
async fn config_and_run_pause_resume_cancel_and_filter_by_todo() {
    let mut node = TestDaemon::start_with(&[], true).await;
    setup_project(&node).await;
    // 关闭调度便于检查每个控制命令写入的状态。
    node.set_flow_boot(FlowBoot { no_passes: true, pass: None });
    let initial = ok(anycon(&node.paths.home, &["flow", "config", "--json"], None, AGENT).await).json();
    assert_eq!(
        initial,
        json!({
            "config": {"paused": false, "daily_dispatches": 100, "max_sessions": 2},
            "today": {"dispatches": 0}, "active_sessions": 0,
        })
    );
    let paused =
        ok(cli(&node, &["flow", "config", "--pause", "--daily-dispatches", "7", "--max-sessions", "1", "--json"])
            .await)
        .json();
    assert_eq!(paused["config"], json!({"paused": true, "daily_dispatches": 7, "max_sessions": 1}));
    let todo = add_todo(&node).await;
    let mut args = vec!["flow", "run", &todo];
    args.extend_from_slice(ALLOW_PUSH);
    let rejected = cli(&node, &args).await;
    assert_eq!(rejected.code, 2);
    assert!(rejected.stderr.contains("flow: paused"), "{}", rejected.stderr);
    let unpaused = ok(cli(&node, &["flow", "config", "--unpause"]).await);
    assert!(unpaused.stdout.contains("Flows: enabled") && unpaused.stdout.contains("Dispatches today: 0/7"));

    let started = start_run(
        &node,
        &todo,
        &[
            "--role",
            "planner=fake:fake-small",
            "--mode",
            "planner=ask",
            "--base",
            "main",
            "--deadline",
            "2099-01-01T12:00+02:00",
            "--max-dispatches",
            "2",
        ],
    )
    .await;
    let run = started["run"]["id"].as_str().unwrap();
    assert_eq!(started["todo"]["id"], todo);
    assert_eq!(started["run"]["flow_id"], PLAN_BUILD_REVIEW_ID);
    assert_eq!(started["run"]["status"], "running");
    assert_eq!(started["run"]["roles"]["planner"]["model"], "fake-small");
    assert_eq!(started["run"]["roles"]["planner"]["mode"], "ask");
    assert_eq!(started["run"]["roles"]["planner"]["no_push"], false);
    assert_eq!(started["run"]["limits"]["max_dispatches"], 2);
    assert_eq!(started["run"]["limits"]["deadline_ms"], 4_070_944_800_000_u64);
    let paused = ok(cli(&node, &["flow", "pause", run, "--json"]).await).json();
    assert_eq!(paused["status"], "paused");
    assert_eq!(paused["pause"]["reason"], "user");
    let shown = ok(anycon(&node.paths.home, &["flow", "status", run], None, AGENT).await);
    assert!(shown.stdout.contains("Pause: user") && shown.stdout.contains("Dispatches: 0/2"));
    let already_paused = cli(&node, &["flow", "pause", run]).await;
    assert_eq!(already_paused.code, 2);
    assert!(already_paused.stderr.contains("not_running"), "{}", already_paused.stderr);

    let resumed =
        ok(cli(&node, &["flow", "resume", run, "--no-deadline", "--max-dispatches", "4", "--json"]).await).json();
    assert_eq!(resumed["status"], "running");
    assert_eq!(resumed["limits"], json!({"max_dispatches": 4}));
    let cancelled = ok(cli(&node, &["flow", "cancel", run, "--json"]).await).json();
    assert_eq!(cancelled["status"], "cancelled");
    let runs = ok(cli(&node, &["flow", "runs", "--todo", &todo[..8], "--json"]).await).json();
    assert_eq!(runs, json!({ "runs": [cancelled], "has_more": false }));
    let another = add_todo(&node).await;
    assert_eq!(ok(cli(&node, &["flow", "runs", "--todo", &another, "--json"]).await).json()["runs"], json!([]));
    node.shutdown().await;
}

async fn wait_for_status(node: &TestDaemon, run: &str, want: &str) -> Value {
    let start = std::time::Instant::now();
    loop {
        let value = status(node, run).await;
        if value["run"]["status"] == want {
            return value;
        }
        assert!(
            value["run"]["status"] == "running" && start.elapsed() < Duration::from_secs(30),
            "waiting for {want}, got {value}",
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test]
async fn builtin_runs_reach_review_and_can_approve_a_draft_or_file_or_stop() {
    let node = TestDaemon::start_with(&[], true).await;
    setup_project(&node).await;
    let draft = json!([{"title": "Step one", "what": "Check the work", "done_when": "It passes"}]);
    let plan = draft.clone();
    node.fake.set_responder(Some(Arc::new(move |req: &FakeRequest| {
        let output = if req.content.contains("You are the planner. Read") {
            json!({ "steps": plan })
        } else if req.content.contains("You are the reviewer") {
            json!({ "verdict": "pass", "notes": "Verified" })
        } else if req.content.contains("doing the final check") {
            json!({ "verdict": "achieved", "notes": "Done" })
        } else {
            json!({})
        };
        Some(FakeReply { text: format!("Finished\n```anycon-output\n{output}\n```\n"), ..Default::default() })
    })));

    let edited = json!([]);
    let edited_path = write_json(node.dir.path(), "approved.json", &edited);
    let todo = add_todo(&node).await;
    for (decision, file) in [("approve", None), ("approve", Some(edited_path.as_str())), ("stop", None)] {
        let started = start_run(&node, &todo, &[]).await;
        let id = started["run"]["id"].as_str().unwrap();
        let waiting = wait_for_status(&node, id, "waiting").await;
        assert_eq!(waiting["flow"]["id"], PLAN_BUILD_REVIEW_ID);
        assert_eq!(waiting["run"]["gate"], json!({"seq": 2, "node": "approve", "form": "review"}));
        assert_eq!(waiting["execs"][0]["status"], "ok");
        assert_eq!(waiting["execs"][1]["draft"], draft);
        let mut args = vec!["flow", decision, id, "--json"];
        if let Some(file) = file {
            args.extend(["--file", file]);
        }
        let answered = ok(cli(&node, &args).await).json();
        assert!(answered.get("gate").is_none());
        if decision == "approve" {
            assert_eq!(answered["status"], "running");
            let done = wait_for_status(&node, id, "done").await;
            let approved = if file.is_some() { &edited } else { &draft };
            assert_eq!(&done["execs"][1]["outputs"]["approved"], approved);
            assert_eq!(done["execs"][1]["status"], "ok");
        } else {
            assert_eq!(answered["status"], "cancelled");
            let stopped = status(&node, id).await;
            assert_eq!(stopped["execs"][1]["status"], "failed");
            assert_eq!(stopped["execs"][1]["error"]["code"], "stopped");
            let again = cli(&node, &["flow", "approve", id]).await;
            assert_eq!(again.code, 2);
            assert!(again.stderr.contains("not_waiting"), "{}", again.stderr);
        }
    }
    node.shutdown().await;
}

#[tokio::test]
async fn checks_set_filter_list_and_remove_locally() {
    let node = TestDaemon::start_with(&[], true).await;
    setup_project(&node).await;
    let check = ok(cli(
        &node,
        &[
            "flow",
            "check",
            "set",
            "demo",
            "lint",
            "--time-limit",
            "1.5m",
            "--json",
            "--",
            "tool",
            "--json",
            "two words",
        ],
    )
    .await)
    .json();
    assert_eq!(check["timeout_ms"], 90_000);
    assert_eq!(check["command"], json!(["tool", "--json", "two words"]));
    let listed =
        ok(anycon(&node.paths.home, &["flow", "check", "ls", "--project", "demo", "--json"], None, AGENT).await).json();
    assert_eq!(listed, json!({"checks":[check]}));
    let other = ok(cli(&node, &["flow", "check", "ls", "--project", "another", "--json"]).await).json();
    assert_eq!(other["checks"], json!([]));
    let shown = ok(cli(&node, &["flow", "check", "ls"]).await);
    for part in ["TIME LIMIT", "demo", "lint", "90s", "tool --json 'two words'"] {
        assert!(shown.stdout.contains(part), "{}", shown.stdout);
    }
    assert_eq!(ok(cli(&node, &["flow", "check", "rm", "demo", "lint", "--json"]).await).json(), json!({}));
    assert_eq!(ok(cli(&node, &["flow", "check", "ls", "--json"]).await).json(), json!({"checks":[]}));
    node.shutdown().await;
}

#[tokio::test]
async fn answer_questions_and_follow_a_choice_through_a_check() {
    let node = TestDaemon::start_with(&[], true).await;
    setup_project(&node).await;
    ok(cli(&node, &["flow", "check", "set", "demo", "version", "--", "git", "--version"]).await);
    let mut flow = definition();
    flow["body"] = json!([
        {"kind":"gate","id":"ask","form":"question","note":"Run tests?",
         "options":[{"value":"yes","label":"Run them"},{"value":"no","label":"Skip"}]},
        {"kind":"choice","id":"route","branches":[
            {"when":{"all":[{"ref":{"step":"ask","field":"choice"},"op":"eq","value":"yes"}]},
             "body":[{"kind":"check","id":"test","name":"version"},
                     {"kind":"gate","id":"why","form":"question","note":"What changed?"}]}
        ]}
    ]);
    let path = write_json(node.dir.path(), "flow.json", &flow);
    let saved = ok(cli(&node, &["flow", "save", &path, "--json"]).await).json();
    let todo = add_todo(&node).await;
    let started = ok(cli(
        &node,
        &["flow", "run", &todo, "--flow", saved["id"].as_str().unwrap(), "--allow-push", "worker", "--json"],
    )
    .await)
    .json();
    let id = started["run"]["id"].as_str().unwrap();
    let waiting = wait_for_status(&node, id, "waiting").await;
    assert_eq!(waiting["run"]["gate"]["node"], "ask");
    for args in [&[][..], &["--text", "Run them"], &["--choice", "maybe"]] {
        let mut flags = vec!["flow", "approve", id];
        flags.extend(args);
        let prompt = cli(&node, &flags).await;
        assert_eq!(prompt.code, 2);
        for part in ["Run tests?", "yes", "Run them", "no", "Skip", "--choice"] {
            assert!(prompt.stderr.contains(part), "{}", prompt.stderr);
        }
    }
    let wrong = cli(&node, &["flow", "approve", id, "--file", "missing.json"]).await;
    assert_eq!(wrong.code, 2);
    assert!(wrong.stderr.contains("review gate"));
    assert_eq!(status(&node, id).await["run"]["gate"], waiting["run"]["gate"]);
    ok(cli(&node, &["flow", "approve", id, "--choice", "yes", "--text", "Please check"]).await);
    let next = wait_for_status(&node, id, "waiting").await;
    assert_eq!(next["run"]["gate"]["node"], "why");
    assert_eq!(next["execs"][0]["outputs"], json!({"choice":"yes","answer":"Please check"}));
    let shown = ok(cli(&node, &["flow", "status", id]).await);
    for part in [
        "Choice: yes",
        "Answer: Please check",
        "ask.choice == yes",
        "→ branch 1",
        "check: version",
        "passed",
        "What changed?",
    ] {
        assert!(shown.stdout.contains(part), "{part} missing in {}", shown.stdout);
    }
    assert!(!shown.stdout.contains("[exit code 0]"));
    let verbose = ok(cli(&node, &["flow", "status", id, "--verbose"]).await);
    assert!(verbose.stdout.contains("[exit code 0]"), "{}", verbose.stdout);
    let prompt = cli(&node, &["flow", "approve", id]).await;
    assert_eq!(prompt.code, 2);
    assert!(prompt.stderr.contains("What changed?") && prompt.stderr.contains("--text"));
    ok(cli(&node, &["flow", "approve", id, "--text", "No changes"]).await);
    let done = wait_for_status(&node, id, "done").await;
    assert_eq!(done["execs"][3]["outputs"], json!({"answer":"No changes"}));
    node.shutdown().await;
}

#[tokio::test]
async fn draft_refusals_are_invalid_and_budget_includes_usage() {
    let node = TestDaemon::start_with(&[("judge.daily_calls", "1")], true).await;
    let args = &["flow", "draft", "Review", "--json"];
    let missing = cli(&node, args).await;
    assert_eq!(missing.code, 2);
    assert!(missing.stderr.contains("not_configured"), "{}", missing.stderr);

    anycon_daemon::config::set_value(
        &node.paths,
        "judge.backends.local",
        "{kind='api',format='openai',model='fake',base_url='http://localhost:1',timeout='10s'}",
    )
    .unwrap();
    anycon_daemon::config::set_value(&node.paths, "judge.flow", "local").unwrap();
    node.ctx.config.reload().unwrap();
    node.ctx.judge.clock().set(anycon_daemon::util::now_ms());
    let fake = FakeJudgeBackend::new([Err(CallError::Http(502))]);
    node.ctx.judge.set_backend_factory(Arc::new(move |_| fake.clone()));
    let other = node.ctx.judge.begin(Position::Flow).await.unwrap();
    let busy = cli(&node, args).await;
    assert_eq!(busy.code, 2);
    assert!(busy.stderr.contains("busy"), "{}", busy.stderr);
    drop(other);
    let failed = cli(&node, args).await;
    assert_eq!(failed.code, 1);
    assert!(
        failed.stderr.contains("http") && failed.stderr.contains("502") && failed.stderr.contains("may have counted")
    );
    let budget = cli(&node, args).await;
    assert_eq!(budget.code, 2);
    assert!(budget.stderr.contains("budget") && budget.stderr.contains("1 / 1 calls used today"), "{}", budget.stderr);
    node.shutdown().await;
}

#[tokio::test]
async fn draft_prints_json_and_issues_without_saving() {
    let node = TestDaemon::start_with(
        &[
            (
                "judge.backends.local",
                "{kind='api',format='openai',model='fake',base_url='http://localhost:1',timeout='10s'}",
            ),
            ("judge.flow", "local"),
        ],
        true,
    )
    .await;
    setup_project(&node).await;
    let mut valid = definition();
    valid["body"][0]["note"] = json!("Test \u{7f}\u{9b}\u{202e}\u{2067}\u{200e}\u{61c}");
    let mut invalid = definition();
    invalid["body"] = json!([]);
    let fake = FakeJudgeBackend::new(
        [valid.clone(), invalid.clone(), invalid].map(|v| Ok(JudgeReply { text: v.to_string(), ..Default::default() })),
    );
    node.ctx.judge.set_backend_factory(Arc::new(move |_| fake.clone()));
    let pretty = ok(cli(&node, &["flow", "draft", "Ask first", "--project", "demo"]).await);
    assert!(pretty.stdout.lines().count() > 1);
    let drafted: Value = serde_json::from_str(&pretty.stdout).unwrap();
    assert_eq!(drafted["body"], valid["body"]);
    assert!(drafted.get("id").is_none());
    let bad = cli(&node, &["flow", "draft", "An empty flow", "--json"]).await;
    assert_eq!(bad.code, 2, "{}", bad.stderr);
    assert!(bad.stderr.contains("error: empty"), "{}", bad.stderr);
    assert_eq!(bad.json()["flow"]["body"], json!([]));
    assert_eq!(bad.json()["errors"][0]["code"], "empty");
    // 假后端用完预置回答后返回 internal。
    let failed = cli(&node, &["flow", "draft", "One more", "--json"]).await;
    assert_eq!(failed.code, 1, "{}", failed.stderr);
    assert_eq!(failed.json()["error"]["code"], "internal");
    assert!(failed.stderr.contains("internal"));
    let listed = ok(cli(&node, &["flow", "ls", "--json"]).await).json();
    assert_eq!(listed["flows"].as_array().unwrap().len(), 1);
    let path = node.dir.path().join("draft.json");
    let file = path.to_str().unwrap();
    std::fs::write(&path, &pretty.stdout).unwrap();
    let saved = ok(cli(&node, &["flow", "save", file, "--json"]).await).json();
    assert_eq!(saved["body"], valid["body"]);
    let exported = ok(cli(&node, &["flow", "export", saved["id"].as_str().unwrap()]).await);
    for output in [&pretty.stdout, &exported.stdout] {
        assert!(output.contains(r"\u007f\u009b\u202e\u2067\u200e\u061c"));
    }
    std::fs::write(&path, exported.stdout).unwrap();
    ok(cli(&node, &["flow", "validate", file]).await);
    node.shutdown().await;
}
