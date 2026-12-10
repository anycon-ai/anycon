//! `anycon flow` 对真实 daemon 的端到端（docs/spec/cli.md § 3.11）：定义、运行、gate、设置和 agent 护栏。

mod common;

use std::path::Path;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use anycon_daemon::{
    config::Paths,
    flows::{builtin::PLAN_BUILD_REVIEW_ID, sched::FlowBoot},
    testutil::{FakeReply, FakeRequest, TestDaemon},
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
        &["flow", "rm", PLAN_BUILD_REVIEW_ID],
        &["flow", "run", "todo"],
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
}

#[tokio::test]
async fn a_node_without_flow_capability_is_rejected_before_a_flow_request() {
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
        capabilities.as_object_mut().unwrap().remove("flow");
        let response = RpcMessage::result(
            request.id,
            json!({
                "node_id": "00000000000000000000000000000000", "name": "Old node", "version": "0.1.0",
                "protocol_version": 1, "platform": "test", "capabilities": capabilities, "started_at_ms": 0,
            }),
        );
        socket.write_all(&response.encode()).await.unwrap();
        socket.write_all(b"\n").await.unwrap();
    });
    let result = anycon(home.path(), &["flow", "ls", "--local", "--json"], None, &[]).await;
    assert_eq!(result.code, 1, "{}", result.stderr);
    assert!(result.stderr.contains("unsupported") && result.stderr.contains("capabilities.flow"));
    tokio::time::timeout(Duration::from_secs(5), server).await.unwrap().unwrap();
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
