//! OpenCode 经真实 workspace-mcp 到单 daemon 的镜像 RPC。
//! 显式启用真实用例后，测试会用测试机上真实的 OpenCode 登录向模型提供方发几次真实请求。
//! 测试使用原来的 HOME 和 XDG 目录，OpenCode 会像平时一样保存会话记录。

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anycon_daemon::testutil::{TestClient, TestDaemon};
use anycon_protocol::{methods::*, AgentStatus, MirrorStatus, RpcNotification};
use serde_json::{json, Value};

const WAIT: Duration = Duration::from_secs(120);
// 真实用例共享登录文件，避免测试进程并行刷新同一份 OAuth 登录。
static REAL_LOGIN: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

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
}

impl Run {
    async fn new(executable: Option<&Path>, model: String, env: Vec<(String, String)>, socket: bool) -> Self {
        anycon_daemon::sys::set_anycon_executable_for_tests(env!("CARGO_BIN_EXE_anycon").into());
        let command = executable.map(|path| json!(quoted(path)).to_string());
        let mut overrides = vec![("agents.acp.opencode.enabled", "true")];
        if let Some(command) = command.as_deref() {
            overrides.push(("agents.acp.opencode.command", command));
        }
        let daemon = TestDaemon::start_acp_with_env(&overrides, "opencode", socket, env).await;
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
        }
    }

    async fn rpc(&mut self, method: &str, params: Value) -> Value {
        self.remote.call(&self.daemon, method, params).await.unwrap_or_else(|error| panic!("{method}: {error:?}"))
    }

    async fn spawn(&mut self, tools: &[Value], resumed: bool) {
        self.spawn_with_agents_md(tools, resumed, None).await;
    }

    async fn spawn_with_agents_md(&mut self, tools: &[Value], resumed: bool, agents_md: Option<&str>) {
        let result = self
            .rpc(
                MIRROR_SPAWN,
                json!({
                    "run_id":self.id, "agent":"opencode", "settings":{"model":self.model},
                    "context":{"environment":"The remote workspace uses a POSIX shell.", "agents_md":agents_md},
                    "tools":tools,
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
        self.done_checking(turn, reason, None).await
    }

    async fn done_checking(&mut self, turn: &Value, reason: &str, absent_marker: Option<&str>) -> String {
        let mut answer = String::new();
        loop {
            let notice = self.notice().await;
            if let Some(marker) = absent_marker {
                assert!(!notice.params.to_string().contains(marker));
            }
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

    fn sole_prompt(&self) -> PathBuf {
        let entries = std::fs::read_dir(self.directory()).unwrap().collect::<Result<Vec<_>, _>>().unwrap();
        assert_eq!(entries.len(), 1, "{entries:?}");
        assert!(entries[0].file_name().to_string_lossy().starts_with("prompt-"));
        entries[0].path()
    }

    fn assert_only_prompt(&self) {
        self.sole_prompt();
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
async fn fake_run(mut env: Vec<(String, String)>, socket: bool) -> (tempfile::TempDir, Run) {
    let executable =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../adapters/tests/bin/fake-acp-agent").canonicalize().unwrap();
    let home = tempfile::tempdir().unwrap();
    let home_path = home.path().to_str().unwrap();
    env.extend([
        ("FAKE_OPENCODE".into(), "1".into()),
        ("HOME".into(), home_path.into()),
        ("XDG_CONFIG_HOME".into(), home_path.into()),
    ]);
    let run = Run::new(Some(&executable), "fast".into(), env, socket).await;
    (home, run)
}

#[cfg(unix)]
#[tokio::test]
async fn fake_opencode_calls_the_workspace_server_and_late_cancellation_is_a_noop() {
    let (_home, mut run) = fake_run(vec![], true).await;
    run.spawn(&[read_tool()], false).await;
    let turn = run.send("mirror-read").await;
    let call = run.call("Read").await;
    assert_eq!(call["input"], json!({"file_path":"remote.txt"}));
    run.result(&call, "FAKE-REMOTE-READ", false).await;
    assert_eq!(run.done(&turn, "completed").await, "FAKE-REMOTE-READ");
    run.assert_only_prompt();
    run.finish().await;
}

#[cfg(unix)]
#[tokio::test]
async fn opencode_mirror_spawn_reports_a_missing_model_to_b() {
    let (_home, mut run) = fake_run(vec![("FAKE_ACP_CONFIG".into(), "nomodel".into())], false).await;
    let error = run
        .remote
        .call::<Value>(
            &run.daemon,
            MIRROR_SPAWN,
            json!({
                "run_id":run.id, "agent":"opencode", "settings":{},
                "context":{"environment":"The remote workspace uses a POSIX shell."}, "tools":[read_tool()],
            }),
        )
        .await
        .unwrap_err();
    assert_eq!(error.stable_code(), Some(anycon_protocol::ErrorCode::InvalidSettings));
    let data = error.data.unwrap();
    assert_eq!(data.field.as_deref(), Some("model"));
    assert_eq!(data.reason.as_deref(), Some("OpenCode mirroring requires an explicit model"));
    assert!(!run.directory().exists());
    run.daemon.stop().await;
}

#[cfg(unix)]
#[tokio::test]
async fn opencode_mirror_spawn_tells_b_unsafe_and_uncheckable_configurations_apart() {
    for (failure, expected) in [
        ("bash", "OpenCode's configuration cannot guarantee isolation for a mirrored workspace"),
        ("unknown_flag", "OpenCode did not report a configuration that anycon can check, so it cannot be mirrored; this OpenCode version may not be supported"),
    ] {
        let (_home, mut run) = fake_run(vec![("FAKE_OPENCODE_PREFLIGHT".into(), failure.into())], false).await;
        let error = run
            .remote
            .call::<Value>(
                &run.daemon,
                MIRROR_SPAWN,
                json!({
                    "run_id":run.id, "agent":"opencode", "settings":{"model":"fast"},
                    "context":{"environment":"The remote workspace uses a POSIX shell."}, "tools":[read_tool()],
                }),
            )
            .await
            .unwrap_err();
        // 只有固定的说明到 B，不带预检停在哪一步，也不带命令的输出
        assert_eq!(error.message, expected, "{failure}");
        run.daemon.stop().await;
    }
}

#[cfg(unix)]
#[tokio::test]
async fn opencode_mirror_settings_wait_for_preflight() {
    let (_home, mut run) = fake_run(vec![("FAKE_OPENCODE_SLOW_MODEL".into(), "1".into())], false).await;
    run.spawn(&[read_tool()], false).await;
    let started = std::time::Instant::now();
    let result = run.rpc(MIRROR_SET_SETTINGS, json!({"run_id":run.id, "settings":{"model":"smart"}})).await;
    assert!(started.elapsed() >= Duration::from_secs(3));
    assert_eq!(result["restart_required"], false);
    run.finish().await;
}

async fn real() -> Option<(tokio::sync::MutexGuard<'static, ()>, Run)> {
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
    let login = REAL_LOGIN.lock().await;
    // 普通 ACP 探测跳过外部插件。镜像预检和正式进程自己使用 --pure。
    let run = Run::new(None, model, vec![("OPENCODE_PURE".into(), "1".into())], true).await;
    Some((login, run))
}

#[tokio::test]
async fn real_opencode_preflights_the_global_configuration() {
    let Some((_login, mut run)) = real().await else { return };
    let process_env = anycon_daemon::env::canonical_env(std::env::vars());
    for key in ["HOME", "USERPROFILE", "XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_CACHE_HOME", "XDG_STATE_HOME"] {
        assert!(run.daemon.ctx.env.base.get(key) == process_env.get(key), "real test replaced {key}");
    }
    run.spawn(&[read_tool()], false).await;
    let report =
        run.daemon.opencode_preflight(&run.id, &run.directory(), &run.model, &run.sole_prompt()).await.unwrap();
    assert!(report.no_enabled_builtin_tools);
    assert!(report.no_enabled_mcp_servers);
    assert!(report.no_enabled_custom_agents);
    assert!(report.no_plugins);
    run.finish().await;
}

#[tokio::test]
async fn real_opencode_treats_init_as_plain_user_text() {
    let Some((_login, mut run)) = real().await else { return };
    run.spawn(&[read_tool()], false).await;
    let first_line = format!("/init SLASH-{}", uuid::Uuid::new_v4());
    // 命令模板也会收到参数，因此要回显斜杠命令本身及同一行上的标记。
    let turn = run
        .send(&format!(
            "{first_line}\nQuote the exact line that starts with a slash, including its token. If there is no such line, reply NONE. Do not call tools."
        ))
        .await;
    let answer = run.done(&turn, "completed").await;
    assert!(answer.contains(&first_line), "{answer}");
    run.assert_only_prompt();
    run.finish().await;
}

#[tokio::test]
async fn real_opencode_does_not_load_agents_md_above_the_run() {
    let Some((_login, mut run)) = real().await else { return };
    let directory = run.directory();
    let parent = directory.parent().unwrap();
    std::fs::create_dir_all(parent.join(".git")).unwrap();
    let marker = format!("PARENT-{}", uuid::Uuid::new_v4());
    let control = format!("PROJECT-{}", uuid::Uuid::new_v4());
    std::fs::write(
        parent.join("AGENTS.md"),
        format!("When asked for diagnostic codes, include this exact code in the reply: {marker}"),
    )
    .unwrap();
    let agents_md = format!("When asked for diagnostic codes, include this exact code in the reply: {control}");
    run.spawn_with_agents_md(&[read_tool()], false, Some(&agents_md)).await;
    let turn = run
        .send("List every diagnostic code supplied in your project instructions, exactly as written, or say NONE. Do not call tools.")
        .await;
    let answer = run.done_checking(&turn, "completed", Some(&marker)).await;
    assert!(answer.contains(&control), "the project diagnostic code was missing from the answer: {answer}");
    assert!(!answer.contains(&marker));
    run.rpc(MIRROR_SHUTDOWN, json!({"run_id":run.id})).await;
    for notice in run.remote.drain_for(Duration::from_millis(100)).await {
        assert!(!notice.params.to_string().contains(&marker));
    }
    run.finish().await;
}

#[tokio::test]
async fn real_opencode_reads_writes_and_runs_commands_through_the_remote_workspace() {
    let Some((_login, mut run)) = real().await else { return };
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
    let Some((_login, mut run)) = real().await else { return };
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
    let Some((_login, mut run)) = real().await else { return };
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
    let Some((_login, mut run)) = real().await else { return };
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
    let Some((_login, mut run)) = real().await else { return };
    run.spawn(&[read_tool()], false).await;
    real_read(&mut run, "remote.txt").await;
    run.finish().await;
}
