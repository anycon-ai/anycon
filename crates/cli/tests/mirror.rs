//! 镜像命令的本机 RPC 和两个节点之间的会话。

mod common;

use std::time::Duration;

use anycon_daemon::{
    mirror::{
        fake::{done, FakeSource},
        source::SourceEvent,
        ToolCall,
    },
    testutil::{eventually, TestDaemon},
};
use anycon_protocol::{methods, AgentListResult, AgentStatus, MirrorLinksResult, TurnDoneReason};
use common::{hub::TestHub, *};
use serde_json::json;
use tokio::sync::watch;

const WAIT: Duration = Duration::from_secs(30);
const SOURCE: &str = "build-host";
const CODE: &str = "AAAA-BBBB-CCCC-DDDD";

async fn run(td: &TestDaemon, args: &[&str]) -> Run {
    let result = anycon(&td.paths.home, args, None, &[]).await;
    assert_eq!(result.code, 0, "{args:?}: {}", result.stderr);
    result
}

async fn start_source(hub: &TestHub) -> (TestDaemon, watch::Sender<bool>) {
    let source = TestDaemon::start_mirror_serve_hub(&[("hub.name", "\"build-host\"")], Some(&hub.url())).await;
    let stop = start_socket(&source);
    let mut web = hub.account(&source, WAIT).await;
    web.ik().await.unwrap();
    (source, stop)
}

fn start_socket(td: &TestDaemon) -> watch::Sender<bool> {
    // 镜像夹具默认不监听本机 socket。CLI 测试用同一 daemon 的真实 socket 服务。
    let listener = anycon_daemon::local::bind(&td.paths.sock()).unwrap();
    let (stop, shutdown) = watch::channel(false);
    tokio::spawn(anycon_daemon::local::serve(listener, td.ctx.clone(), td.rpc(), shutdown));
    stop
}

async fn start_target(hub: &TestHub) -> TestDaemon {
    let target = TestDaemon::start_full(&[("hub.name", "\"project-host\"")], true, Some(&hub.url())).await;
    let mut web = hub.account(&target, WAIT).await;
    web.ik().await.unwrap();
    target
}

async fn link(source: &TestDaemon, target: &TestDaemon) -> String {
    let node = source.ctx.identity.device_id().unwrap();
    let code = run(source, &["mirror", "link-code"]).await;
    let text = code.stdout.lines().find_map(|line| line.strip_prefix("Mirror link code: ")).unwrap();
    assert!(code.stdout.contains("Valid until "));
    assert!(code.stdout.contains(&format!("anycon mirror link {text} --peer {node}")));
    let linked = run(target, &["mirror", "link", text, "--peer", &node]).await;
    assert!(linked.stdout.contains("Linked build-host. Fingerprint: "), "{}", linked.stdout);
    assert!(linked.stdout.contains("Agents: none shared"), "{}", linked.stdout);
    assert!(linked.stdout.contains("`anycon mirror devices`"), "{}", linked.stdout);
    assert!(linked.stdout.contains("anycon mirror set-scope --requester"), "{}", linked.stdout);
    node
}

async fn share_mock(source: &TestDaemon, target: &TestDaemon, node: &str) -> String {
    let devices = run(source, &["mirror", "devices", "--json"]).await.json();
    let device = devices["devices"][0]["device_id"].as_str().unwrap();
    assert_eq!(devices["devices"].as_array().unwrap().len(), 1);
    assert_eq!(devices["devices"][0]["agent_count"], 0);
    assert_eq!(devices["devices"][0]["paused"], false);
    assert_eq!(devices["devices"][0]["online"], true);
    let text = run(source, &["mirror", "devices"]).await;
    assert!(text.stdout.contains(device) && text.stdout.contains("project-host's mirror"), "{}", text.stdout);
    let scope = run(source, &["mirror", "set-scope", "--requester", device, "--agent", "mock"]).await;
    assert!(scope.stdout.contains("Agents: mock"));
    let agent = format!("mock@{node}");
    assert!(
        eventually(WAIT, || async {
            let agents: AgentListResult =
                target.client("probe").call(target, methods::AGENT_LIST, json!({})).await.unwrap();
            agents.agents.iter().any(|entry| entry.id == agent && entry.status == AgentStatus::Ready)
        })
        .await,
        "the project node registers the shared agent"
    );
    device.to_owned()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn mirror_session_writes_on_the_project_node() {
    anycon_daemon::sys::set_anycon_executable_for_tests(env!("CARGO_BIN_EXE_anycon").into());
    let hub = TestHub::start().await;
    let (source, _socket) = start_source(&hub).await;
    let target = start_target(&hub).await;
    let id = source.ctx.identity.device_id().unwrap();

    // 节点 ID 不匹配时，项目节点不应保留连接。
    let code = run(&source, &["mirror", "link-code", "--json"]).await.json();
    assert!(code["expires_ms"].as_u64().is_some());
    let wrong = anycon(
        &target.paths.home,
        &["mirror", "link", code["code"].as_str().unwrap(), "--peer", "wrong-node"],
        None,
        &[],
    )
    .await;
    assert_eq!(wrong.code, 2, "{}", wrong.stderr);
    assert!(wrong.stderr.contains("node_mismatch") && wrong.stderr.contains("full --peer ID"), "{}", wrong.stderr);
    let empty = run(&target, &["mirror", "links"]).await;
    assert!(empty.stdout.contains("No linked nodes"));

    let node = link(&source, &target).await;
    assert_eq!(node, id);
    let device = share_mock(&source, &target, &node).await;
    let agent = format!("mock@{node}");
    let links = run(&target, &["mirror", "links"]).await;
    assert!(links.stdout.contains(SOURCE) && links.stdout.contains("online"), "{}", links.stdout);
    assert!(links.stdout.contains(&agent) && links.stdout.contains("(available)"), "{}", links.stdout);
    let links: MirrorLinksResult =
        serde_json::from_value(run(&target, &["mirror", "links", "--json"]).await.json()).unwrap();
    assert_eq!(links.links[0].node_id, node);
    assert!(!links.links[0].status.as_ref().unwrap().paused);
    let agents = run(&target, &["agents"]).await;
    assert!(agents.stdout.contains(&agent) && agents.stdout.contains(&format!("· {SOURCE}")), "{}", agents.stdout);
    assert!(agents.stdout.contains(&format!("source: {SOURCE} ({node})")), "{}", agents.stdout);

    std::fs::create_dir_all(target.workspace.join("project")).unwrap();
    let wrong_mode = anycon(
        &target.paths.home,
        &["new", "--project", "project", "--here", "--agent", &agent, "--mode", "unknown-mode", "hello"],
        None,
        &[],
    )
    .await;
    assert_eq!(wrong_mode.code, 2, "{}", wrong_mode.stderr);
    for mode in ["default", "accept_edits", "bypass"] {
        assert!(wrong_mode.stderr.contains(mode), "{}", wrong_mode.stderr);
    }
    run(
        &target,
        &[
            "new",
            "--project",
            "project",
            "--here",
            "--agent",
            "mock@build-host",
            "--mode",
            "accept_edits",
            r#"ws Write {"file_path":"from-mirror.txt","content":"written on the project node"}"#,
        ],
    )
    .await;
    assert_eq!(
        std::fs::read_to_string(target.workspace.join("project/from-mirror.txt")).unwrap(),
        "written on the project node"
    );
    assert!(!source.workspace.join("project").exists());
    let sessions = run(&target, &["ls"]).await;
    assert!(sessions.stdout.contains(&agent), "{}", sessions.stdout);
    let sessions = run(&target, &["ls", "--json"]).await.json();
    assert_eq!(sessions["sessions"][0]["agent"], agent);
    assert_eq!(sessions["sessions"][0]["settings"]["mode"], "accept_edits");
    let scope = run(&source, &["mirror", "scope", "--json"]).await.json();
    assert_eq!(scope["used_turns"], 1);

    run(&source, &["mirror", "set-scope", "--requester", &device, "--pause"]).await;
    assert!(
        eventually(WAIT, || async {
            let agents: AgentListResult =
                target.client("probe").call(&target, methods::AGENT_LIST, json!({})).await.unwrap();
            agents.agents.iter().any(|entry| {
                entry.id == agent && entry.issue.as_ref().is_some_and(|issue| issue.code == "source_paused")
            })
        })
        .await
    );
    assert!(run(&target, &["agents"]).await.stdout.contains("The node that has the agent paused this connection."));
    assert!(run(&target, &["mirror", "links"]).await.stdout.contains("Paused by the node that has the agent: yes"));

    let unlinked = run(&target, &["mirror", "unlink", &node[..8]]).await;
    assert!(unlinked.stdout.contains("anycon revoke"), "{}", unlinked.stdout);
    assert_eq!(run(&target, &["mirror", "links", "--json"]).await.json()["links"], json!([]));
    assert_eq!(run(&source, &["mirror", "devices", "--json"]).await.json()["devices"][0]["device_id"], device);
    target.shutdown().await;
    source.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn equal_node_names_require_an_id_or_unique_prefix() {
    let hub = TestHub::start().await;
    let (first, _first_socket) = start_source(&hub).await;
    let (second, _second_socket) = start_source(&hub).await;
    let target = start_target(&hub).await;
    let one = link(&first, &target).await;
    share_mock(&first, &target, &one).await;
    let two = link(&second, &target).await;
    share_mock(&second, &target, &two).await;

    for args in [&["mirror", "unlink", SOURCE][..], &["new", "--agent", "mock@build-host", "hello"]] {
        let error = anycon(&target.paths.home, args, None, &[]).await;
        assert_eq!(error.code, 2, "{args:?}: {}", error.stderr);
        assert!(error.stderr.contains("More than one") && error.stderr.contains(&one) && error.stderr.contains(&two));
    }
    let prefix = {
        let common = one.bytes().zip(two.bytes()).take_while(|(a, b)| a == b).count();
        &one[..common + 1]
    };
    let alias = format!("mock@{prefix}");
    let made = run(&target, &["new", "--agent", &alias, "--no-wait", "--json", "hello"]).await.json();
    assert_eq!(made["agent"], format!("mock@{one}"));
    let full = format!("mock@{two}");
    let made = run(&target, &["new", "--agent", &full, "--no-wait", "--json", "hello"]).await.json();
    assert_eq!(made["agent"], full);
    assert_eq!(run(&target, &["mirror", "unlink", &one, "--json"]).await.json()["unlinked"], one);
    assert_eq!(run(&target, &["mirror", "unlink", SOURCE, "--json"]).await.json()["unlinked"], two);
    target.shutdown().await;
    first.shutdown().await;
    second.shutdown().await;
}

#[tokio::test]
async fn scope_updates_only_selected_fields_and_resolves_requesters() {
    let td = TestDaemon::start_with(&[], true).await;
    let _twin = td.twin_device_client("twin-id", "same name").await;
    let env = [("ANYCON_AGENT", "1")];
    let empty = anycon(&td.paths.home, &["mirror", "devices"], None, &env).await;
    assert_eq!(empty.code, 0);
    assert!(empty.stdout.contains("anycon mirror link-code"));
    let _device = td.mirror_device_client("mirror-123", "same name").await;
    let read = anycon(&td.paths.home, &["mirror", "scope"], None, &env).await;
    assert_eq!(read.code, 0, "{}", read.stderr);
    assert!(read.stdout.contains("Agents: none") && read.stdout.contains("Turns used today: 0"));

    let set = run(
        &td,
        &[
            "mirror",
            "set-scope",
            "--requester",
            "same name",
            "--agent",
            "mock",
            "--agent",
            "fake",
            "--model",
            "m1",
            "--model",
            "m2",
            "--max-runs",
            "4",
            "--daily-turns",
            "12",
            "--pause",
            "--json",
        ],
    )
    .await
    .json();
    assert_eq!(
        set,
        json!({
            "agents": ["mock", "fake"], "models": ["m1", "m2"], "max_runs": 4, "daily_turns": 12, "paused": true
        })
    );
    let after = run(&td, &["mirror", "scope", "--requester", "mirror-1", "--json"]).await.json();
    assert_eq!(after["scope"], set);
    let after =
        run(&td, &["mirror", "set-scope", "--requester", "mirror-123", "--agent", "mock", "--resume", "--json"])
            .await
            .json();
    assert_eq!(
        after,
        json!({
            "agents": ["mock"], "models": ["m1", "m2"], "max_runs": 4, "daily_turns": 12, "paused": false
        })
    );
    let after =
        run(&td, &["mirror", "set-scope", "--requester", "mirror-123", "--no-agents", "--all-models", "--json"])
            .await
            .json();
    assert_eq!(
        after,
        json!({
            "agents": [], "models": [], "max_runs": 4, "daily_turns": 12, "paused": false
        })
    );

    let _second = td.mirror_device_client("mirror-234", "same name").await;
    for (args, message) in [
        (&["mirror", "scope", "--requester", "missing"][..], "No mirror device matches"),
        (&["mirror", "set-scope", "--requester", "twin-id", "--pause"], "No mirror device matches"),
        (&["mirror", "scope", "--requester", "same name"], "More than one mirror device matches"),
        (&["mirror", "scope", "--requester", "mirror-"], "More than one mirror device matches"),
        (&["mirror", "scope"], "Choose one with --requester"),
        (&["mirror", "unlink", "missing"], "No linked node matches"),
    ] {
        let error = anycon(&td.paths.home, args, None, &[]).await;
        assert_eq!(error.code, 2, "{args:?}: {}", error.stderr);
        assert!(error.stderr.contains(message), "{}", error.stderr);
        if message.starts_with("More than one") {
            assert!(error.stderr.contains("mirror-123") && error.stderr.contains("mirror-234"), "{}", error.stderr);
        }
    }
    let read = anycon(&td.paths.home, &["mirror", "links", "--json"], None, &env).await;
    assert_eq!(read.code, 0, "{}", read.stderr);
    assert_eq!(read.json()["links"], json!([]));
    td.shutdown().await;
}

#[tokio::test]
async fn new_resolves_mirror_agents_and_uses_their_modes_over_the_local_socket() {
    let source = FakeSource::new("fake");
    source.script(vec![
        SourceEvent::Call(ToolCall {
            call_id: "write".into(),
            tool: "Write".into(),
            input: json!({"file_path":"mirror.txt","content":"from the CLI"}),
            tool_use_id: None,
            parent_tool_use_id: None,
        }),
        done(TurnDoneReason::Completed),
    ]);
    let td = TestDaemon::start_mirror(source.clone()).await;
    let _socket = start_socket(&td);
    std::fs::create_dir_all(td.workspace.join("project")).unwrap();

    let agents = run(&td, &["agents"]).await;
    assert!(agents.stdout.contains("fake@source") && agents.stdout.contains("source: Source (source)"));
    let invalid =
        anycon(&td.paths.home, &["new", "--agent", "fake@Source", "--mode", "unknown", "hello"], None, &[]).await;
    assert_eq!(invalid.code, 2, "{}", invalid.stderr);
    assert!(invalid.stderr.contains("default, accept_edits, bypass"), "{}", invalid.stderr);
    let missing = anycon(&td.paths.home, &["new", "--agent", "fake@missing", "hello"], None, &[]).await;
    assert_eq!(missing.code, 2, "{}", missing.stderr);
    assert!(missing.stderr.contains("No mirrored agent matches"), "{}", missing.stderr);
    run(&td, &["new", "--project", "project", "--here", "--agent", "fake@sou", "--mode", "accept_edits", "write"])
        .await;
    assert_eq!(std::fs::read_to_string(td.workspace.join("project/mirror.txt")).unwrap(), "from the CLI");
    assert!(run(&td, &["ls"]).await.stdout.contains("fake@source"));
    source.set_offline(true, true);
    assert!(run(&td, &["agents", "--refresh"]).await.stdout.contains("The node that has the agent is offline."));
    td.shutdown().await;
}

#[tokio::test]
async fn disabled_switches_and_hub_errors_explain_how_to_connect() {
    let td = TestDaemon::start_with(&[], true).await;
    let code = anycon(&td.paths.home, &["mirror", "link-code"], None, &[]).await;
    assert_eq!(code.code, 3, "{}", code.stderr);
    assert!(code.stderr.contains("same hub"), "{}", code.stderr);
    let link = ["mirror", "link", CODE, "--peer", "node"];
    let unavailable = anycon(&td.paths.home, &link, None, &[]).await;
    assert_eq!(unavailable.code, 3, "{}", unavailable.stderr);
    assert!(
        unavailable.stderr.contains("no_hub") && unavailable.stderr.contains("Set hub.url"),
        "{}",
        unavailable.stderr
    );
    for key in ["mirror.source", "mirror.target"] {
        anycon_daemon::config::set_value(&td.paths, key, "false").unwrap();
    }
    td.ctx.config.reload().unwrap();
    for (args, hint) in [
        (&["mirror", "link-code"][..], "anycon config set mirror.source true"),
        (&link, "anycon config set mirror.target true"),
    ] {
        let disabled = anycon(&td.paths.home, args, None, &[]).await;
        assert_eq!(disabled.code, 5, "{}", disabled.stderr);
        assert!(disabled.stderr.contains(hint), "{}", disabled.stderr);
    }
    td.shutdown().await;
}

#[tokio::test]
async fn cli_help_conflicts_and_agent_guard_work_without_a_daemon() {
    let home = tempfile::tempdir().unwrap();
    let help = anycon(home.path(), &["mirror", "--help"], None, &[]).await;
    assert_eq!(help.code, 0, "{}", help.stderr);
    for name in ["link-code", "scope", "set-scope", "devices", "link", "links", "unlink"] {
        assert!(help.stdout.lines().any(|line| line.trim_start().starts_with(&format!("{name} "))), "{}", help.stdout);
    }
    let help = anycon(home.path(), &["mirror", "set-scope", "--help"], None, &[]).await;
    assert!(help.stdout.contains("A new mirror device starts with no agents shared. Use --agent"), "{}", help.stdout);
    let help = anycon(home.path(), &["new", "--help"], None, &[]).await;
    assert!(help.stdout.contains("<agent>@<unique node name>") && help.stdout.contains("Permission mode"));
    let completions = anycon(home.path(), &["completions", "zsh"], None, &[]).await;
    assert_eq!(completions.code, 0, "{}", completions.stderr);
    assert!(completions.stdout.contains("set-scope") && completions.stdout.contains("--agent"));
    for args in [&["--agent", "mock", "--no-agents"][..], &["--model", "m1", "--all-models"], &["--pause", "--resume"]]
    {
        let mut command = vec!["mirror", "set-scope", "--requester", "id"];
        command.extend_from_slice(args);
        let error = anycon(home.path(), &command, None, &[]).await;
        assert_eq!(error.code, 2, "{}", error.stderr);
        assert!(error.stderr.contains("cannot be used with"), "{}", error.stderr);
    }
    for args in [
        &["mirror", "link-code"][..],
        &["mirror", "link", CODE, "--peer", "id"],
        &["mirror", "unlink", "id"],
        &["mirror", "set-scope", "--requester", "id", "--agent", "mock"],
    ] {
        let error = anycon(home.path(), args, None, &[("ANYCON_AGENT", "1")]).await;
        assert_eq!(error.code, 5, "{}", error.stderr);
        assert!(error.stderr.contains("not available inside an anycon agent session"), "{}", error.stderr);
    }
}
