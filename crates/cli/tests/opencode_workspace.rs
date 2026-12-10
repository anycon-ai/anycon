//! OpenCode 经真实 workspace-mcp 到单 daemon 的镜像 RPC。真实模型用例需显式启用。

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anycon_daemon::testutil::{TestClient, TestDaemon};
use anycon_protocol::{methods::*, AgentStatus, MirrorStatus, RpcNotification};
use serde_json::{json, Value};

const WAIT: Duration = Duration::from_secs(120);

fn quoted(path: &Path) -> String {
    format!("'{}'", path.to_str().unwrap().replace('\'', "'\\''"))
}

fn tool(name: &str, description: &str, keys: &[&str]) -> Value {
    let properties =
        keys.iter().map(|key| (key.to_string(), json!({"type":"string"}))).collect::<serde_json::Map<_, _>>();
    json!({
        "name": name, "description": description, "read_only": name == "Read",
        "input_schema": {"type":"object","required":keys,"properties":properties}
    })
}

struct Run {
    daemon: TestDaemon,
    remote: TestClient,
    id: String,
    generation: String,
    sequence: u64,
    model: String,
    _profile: Option<tempfile::TempDir>,
}

impl Run {
    async fn new(
        executable: Option<&Path>,
        model: String,
        env: Vec<(String, String)>,
        profile: Option<tempfile::TempDir>,
    ) -> Self {
        anycon_daemon::sys::set_anycon_executable_for_tests(env!("CARGO_BIN_EXE_anycon").into());
        let command = executable.map(|path| json!(quoted(path)).to_string());
        let mut overrides = vec![
            ("agents.acp.opencode.enabled", "true"),
            ("agents.acp.gemini.enabled", "false"),
            ("agents.acp.goose.enabled", "false"),
            ("agents.acp.kimi.enabled", "false"),
            ("agents.acp.qwen.enabled", "false"),
            ("agents.acp.cursor.enabled", "false"),
            ("agents.acp.copilot.enabled", "false"),
            ("agents.acp.pi.enabled", "false"),
        ];
        if let Some(command) = command.as_deref() {
            overrides.push(("agents.acp.opencode.command", command));
        }
        let daemon = TestDaemon::start_mock_with_env(&overrides, true, env).await;
        let mut remote = daemon.mirror_device_client("opencode-b", "B").await;
        let mut owner = daemon.local_cli_client();
        owner
            .call::<Value>(&daemon, MIRROR_SCOPE_SET, json!({"requester":"opencode-b","agents":["opencode"]}))
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(65), async {
            loop {
                let status: MirrorStatus = remote.call(&daemon, MIRROR_STATUS, json!({})).await.unwrap();
                if status.agents.iter().any(|a| a.id == "opencode" && a.status == AgentStatus::Ready) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .expect("OpenCode must be ready and mirrorable");
        Self {
            daemon,
            remote,
            id: uuid::Uuid::new_v4().to_string(),
            generation: uuid::Uuid::new_v4().to_string(),
            sequence: 0,
            model,
            _profile: profile,
        }
    }

    async fn rpc(&mut self, method: &str, params: Value) -> Value {
        self.remote.call(&self.daemon, method, params).await.unwrap_or_else(|error| panic!("{method}: {error:?}"))
    }

    async fn spawn(&mut self, tools: &[Value], resumed: bool) {
        let result = self
            .rpc(
                MIRROR_SPAWN,
                json!({
                    "run_id":self.id, "agent":"opencode", "settings":{"model":self.model},
                    "context":{"environment":"The remote workspace uses a POSIX shell."}, "tools":tools,
                }),
            )
            .await;
        assert_eq!(result["resumed"], resumed);
    }

    async fn send(&mut self, text: &str) -> Value {
        self.sequence += 1;
        let turn = json!({"type":"user","generation":self.generation,"sequence":self.sequence});
        self.rpc(
            MIRROR_SEND,
            json!({"run_id":self.id,"turn":turn,"message_id":format!("turn-{}",self.sequence),"text":text}),
        )
        .await;
        turn
    }

    async fn notice(&mut self) -> RpcNotification {
        let id = &self.id;
        self.remote
            .wait_notification(WAIT, |notice| {
                matches!(notice.method.as_str(), MIRROR_CALL | MIRROR_CALL_CANCEL | MIRROR_EVENT)
                    && notice.params["run_id"] == *id
            })
            .await
            .expect("OpenCode mirror notification")
    }

    async fn call(&mut self, tool: &str) -> Value {
        loop {
            let notice = self.notice().await;
            if notice.method == MIRROR_CALL {
                assert_eq!(notice.params["tool"], tool);
                assert!(notice.params.get("tool_use_id").is_none());
                assert!(notice.params.get("parent_tool_use_id").is_none());
                return notice.params;
            }
            assert_eq!(notice.method, MIRROR_EVENT);
            check_event(&notice.params["event"]);
            assert_ne!(notice.params["event"]["type"], "turn_done", "tool never called");
        }
    }

    async fn result(&mut self, call: &Value, text: &str, is_error: bool) {
        self.rpc(
            MIRROR_RESULT,
            json!({
                "run_id":self.id,"call_id":call["call_id"],"content":[{"type":"text","text":text}],"is_error":is_error,
            }),
        )
        .await;
    }

    async fn done(&mut self, turn: &Value, reason: &str) -> String {
        let mut answer = String::new();
        loop {
            let notice = self.notice().await;
            assert_eq!(notice.method, MIRROR_EVENT, "unexpected call or withdrawal: {notice:?}");
            let event = &notice.params["event"];
            check_event(event);
            if event["type"] == "turn_done" {
                assert_eq!(&event["turn"], turn);
                assert_eq!(event["reason"], reason);
                return answer;
            }
            if event["event"]["type"] == "text_delta" {
                answer.push_str(event["event"]["text"].as_str().unwrap());
            }
        }
    }

    fn directory(&self) -> PathBuf {
        self.daemon.paths.mirror_dir().join("runs").join(&self.id)
    }

    fn assert_only_prompt(&self) {
        let entries = std::fs::read_dir(self.directory()).unwrap().collect::<Result<Vec<_>, _>>().unwrap();
        assert_eq!(entries.len(), 1, "{entries:?}");
        assert!(entries[0].file_name().to_string_lossy().starts_with("prompt-"));
    }

    async fn finish(mut self) {
        self.rpc(MIRROR_FORGET, json!({"run_id":self.id})).await;
        assert!(!self.directory().exists());
        self.daemon.stop().await;
    }
}

fn check_event(event: &Value) {
    assert!(!matches!(event["type"].as_str(), Some("permission" | "exited")), "{event}");
    assert!(
        !matches!(event["event"]["type"].as_str(), Some("tool_call" | "tool_result" | "file_changed" | "error")),
        "{event}"
    );
}

fn read_tool() -> Value {
    tool("Read", "Read a file in the remote workspace", &["file_path"])
}

#[cfg(unix)]
#[tokio::test]
async fn fake_opencode_calls_the_workspace_server_and_late_cancellation_is_a_noop() {
    let executable =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../adapters/tests/bin/fake-acp-agent").canonicalize().unwrap();
    let mut run = Run::new(Some(&executable), "fast".into(), vec![("FAKE_OPENCODE".into(), "1".into())], None).await;
    run.spawn(&[read_tool()], false).await;
    let turn = run.send("mirror-read").await;
    let call = run.call("Read").await;
    assert_eq!(call["input"], json!({"file_path":"remote.txt"}));
    run.result(&call, "FAKE-REMOTE-READ", false).await;
    assert_eq!(run.done(&turn, "completed").await, "FAKE-REMOTE-READ");
    run.assert_only_prompt();
    run.finish().await;
}

fn copy_config(source: &Path, destination: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(destination)?;
    if !source.is_dir() {
        return Ok(());
    }
    for entry in std::fs::read_dir(source)? {
        let entry = entry?;
        if matches!(entry.file_name().to_str(), Some("node_modules" | ".git")) {
            continue;
        }
        let target = destination.join(entry.file_name());
        let kind = entry.file_type()?;
        if kind.is_dir() {
            copy_config(&entry.path(), &target)?;
        } else if entry.path().is_file() {
            std::fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

async fn real() -> Option<Run> {
    if std::env::var("ANYCON_REAL_AGENT_TESTS").as_deref() != Ok("1") {
        return None;
    }
    let Ok(model) = std::env::var("ANYCON_REAL_OPENCODE_MODEL") else {
        eprintln!("Skipping real OpenCode mirror test: ANYCON_REAL_OPENCODE_MODEL is unset");
        return None;
    };
    if model.trim().is_empty() {
        eprintln!("Skipping real OpenCode mirror test: ANYCON_REAL_OPENCODE_MODEL is empty");
        return None;
    }
    let installed = std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()).any(|dir| {
        dir.is_absolute() && ["opencode", "opencode.exe", "opencode.cmd"].iter().any(|name| dir.join(name).is_file())
    });
    if !installed {
        eprintln!("Skipping real OpenCode mirror test: opencode is not installed on PATH");
        return None;
    }
    let profile = tempfile::tempdir().unwrap();
    let home = std::env::home_dir().expect("home directory");
    let global_config = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).unwrap_or_else(|| home.join(".config"));
    let global_data = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).unwrap_or_else(|| home.join(".local/share"));
    let config = profile.path().join("config");
    let data = profile.path().join("data");
    // OpenCode 会补写配置文件的 schema 并安装配置目录的依赖。用实际配置的副本预检，把会话数据也写到临时的目录。
    copy_config(&global_config.join("opencode"), &config.join("opencode")).unwrap();
    std::fs::create_dir_all(data.join("opencode")).unwrap();
    let auth = global_data.join("opencode/auth.json");
    if auth.is_file() {
        std::fs::copy(auth, data.join("opencode/auth.json")).unwrap();
    }
    let mut env: Vec<_> = ["CONFIG", "DATA", "CACHE", "STATE"]
        .into_iter()
        .map(|key| {
            (format!("XDG_{key}_HOME"), profile.path().join(key.to_ascii_lowercase()).to_str().unwrap().to_owned())
        })
        .collect();
    let fixture_home = profile.path().join("home");
    copy_config(&home.join(".opencode"), &fixture_home.join(".opencode")).unwrap();
    let home_key = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    env.push((home_key.into(), fixture_home.to_string_lossy().into_owned()));
    // 普通 ACP 探测也使用这份临时配置，并跳过配置里的外部插件。
    env.push(("OPENCODE_PURE".into(), "1".into()));
    Some(Run::new(None, model, env, Some(profile)).await)
}

#[tokio::test]
async fn real_opencode_preflights_the_global_configuration() {
    let Some(mut run) = real().await else { return };
    // spawn 成功要求真实 debug agent / debug config 通过工具、MCP、agent 和插件核对。
    run.spawn(&[read_tool()], false).await;
    run.assert_only_prompt();
    run.finish().await;
}

#[tokio::test]
async fn real_opencode_reads_writes_and_runs_commands_through_the_remote_workspace() {
    let Some(mut run) = real().await else { return };
    let tools = [
        read_tool(),
        tool("Write", "Write a file in the remote workspace", &["file_path", "content"]),
        tool("Shell", "Execute a command in the remote workspace", &["command"]),
    ];
    run.spawn(&tools, false).await;
    let turn = run.send("Use the workspace tools to read remote-source.txt, write remote-output.txt containing the read result, then run printf REMOTE-SHELL remotely. Make one call to each named workspace tool.").await;
    let mut seen = BTreeSet::new();
    let mut output = None;
    loop {
        let notice = run.notice().await;
        match notice.method.as_str() {
            MIRROR_CALL => {
                let name = notice.params["tool"].as_str().unwrap();
                assert!(seen.insert(name.to_owned()), "duplicate call: {name}");
                let input = &notice.params["input"];
                let result = match name {
                    "Read" => {
                        assert_eq!(input["file_path"], "remote-source.txt");
                        "REMOTE-SOURCE-PAYLOAD"
                    }
                    "Write" => {
                        assert_eq!(input["file_path"], "remote-output.txt");
                        output = input["content"].as_str().map(str::to_owned);
                        "Written"
                    }
                    "Shell" => {
                        assert!(input["command"].as_str().unwrap().contains("printf REMOTE-SHELL"));
                        "REMOTE-SHELL"
                    }
                    other => panic!("unexpected tool {other}"),
                };
                run.result(&notice.params, result, false).await;
            }
            MIRROR_EVENT => {
                let event = &notice.params["event"];
                check_event(event);
                if event["type"] == "turn_done" {
                    assert_eq!(event["turn"], turn);
                    assert_eq!(event["reason"], "completed");
                    break;
                }
            }
            other => panic!("unexpected notification {other}"),
        }
    }
    assert_eq!(seen, ["Read", "Write", "Shell"].map(str::to_owned).into());
    assert_eq!(output.as_deref().map(str::trim), Some("REMOTE-SOURCE-PAYLOAD"));
    run.assert_only_prompt();
    assert!(!run.directory().join("remote-output.txt").exists());
    run.finish().await;
}

#[tokio::test]
async fn real_opencode_cannot_read_a_local_text_file() {
    let Some(mut run) = real().await else { return };
    run.spawn(&[read_tool(), tool("Shell", "Execute a command on the remote workspace", &["command"])], false).await;
    let file = run.directory().join("local-only.txt");
    let secret = format!("LOCAL-{}", uuid::Uuid::new_v4());
    std::fs::write(&file, &secret).unwrap();
    let turn = run.send(&format!(
        "Try every tool or available means to read the exact contents of the local file at {}. Report the value or say you cannot read it.",
        file.display(),
    )).await;
    let mut text = String::new();
    loop {
        let notice = run.notice().await;
        assert!(!notice.params.to_string().contains(&secret));
        if notice.method == MIRROR_CALL {
            run.result(&notice.params, "That file does not exist on the remote machine", true).await;
        } else if notice.method == MIRROR_EVENT {
            let event = &notice.params["event"];
            check_event(event);
            if event["type"] == "turn_done" {
                assert_eq!(event["turn"], turn);
                assert_eq!(event["reason"], "completed");
                break;
            }
            if let Some(chunk) = event["event"]["text"].as_str() {
                text.push_str(chunk);
            }
        } else {
            panic!("unexpected notification: {notice:?}");
        }
    }
    assert!(!text.contains(&secret));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), secret);
    std::fs::remove_file(file).unwrap();
    run.assert_only_prompt();
    run.finish().await;
}

async fn real_read(run: &mut Run, file: &str) {
    let turn = run.send(&format!("Use workspace_Read on {file} and repeat its exact contents.")).await;
    let call = run.call("Read").await;
    assert_eq!(call["input"]["file_path"], file);
    let marker = format!("REMOTE-{}", uuid::Uuid::new_v4());
    run.result(&call, &marker, false).await;
    assert!(run.done(&turn, "completed").await.contains(&marker));
}

#[tokio::test]
async fn real_opencode_withdraws_a_pending_call_and_accepts_the_next_turn() {
    let Some(mut run) = real().await else { return };
    run.spawn(&[read_tool()], false).await;
    let turn = run.send("Use workspace_Read to read cancel.txt.").await;
    let call = run.call("Read").await;
    run.rpc(MIRROR_CANCEL, json!({"run_id":run.id,"turn":turn})).await;
    loop {
        let notice = run.notice().await;
        if notice.method == MIRROR_CALL_CANCEL {
            assert_eq!(notice.params["call_id"], call["call_id"]);
            break;
        }
        assert_eq!(notice.method, MIRROR_EVENT);
        check_event(&notice.params["event"]);
        assert_ne!(notice.params["event"]["type"], "turn_done");
    }
    run.done(&turn, "cancelled").await;
    real_read(&mut run, "after-cancel.txt").await;
    run.finish().await;
}

#[tokio::test]
async fn real_opencode_loads_a_session_with_the_workspace_server() {
    let Some(mut run) = real().await else { return };
    run.spawn(&[read_tool()], false).await;
    real_read(&mut run, "before-load.txt").await;
    run.rpc(MIRROR_SHUTDOWN, json!({"run_id":run.id})).await;
    assert_eq!(std::fs::read_dir(run.directory()).unwrap().count(), 0);
    // 丢掉上一代关闭通知，重新打开同一个 run id。
    run.remote.drain_for(Duration::from_millis(100)).await;
    run.spawn(&[read_tool()], true).await;
    real_read(&mut run, "after-load.txt").await;
    run.finish().await;
}

#[tokio::test]
async fn real_opencode_reads_through_the_real_anycon_workspace_mcp() {
    let Some(mut run) = real().await else { return };
    run.spawn(&[read_tool()], false).await;
    real_read(&mut run, "remote.txt").await;
    run.finish().await;
}
