//! Claude Code 实测。需要已登录的 Claude Code、Python 3 和 ANYCON_REAL_AGENT_TESTS=1。
//! 用 Haiku，只有慢调用测试有意等待 90 秒。

mod common;

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anycon_adapters::ClaudeCodeAdapter;
use anycon_agent_api::{
    Adapter, AdapterConfig, AgentEvent, AgentHandle, ProbeContext, ResumeHandle, SpawnRequest, WorkspaceBinding,
    WorkspaceCall, WorkspaceCallResult, WorkspaceCaller, WorkspaceContent, WorkspaceContext, WorkspaceServer,
    WorkspaceTool, ENV_STRIP,
};
use anycon_protocol::{AgentStatus, Event, SessionSettings, TurnDoneReason};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, Notify};
use tokio::task::{JoinHandle, JoinSet};

const WAIT: Duration = Duration::from_secs(180);
const TOOLS: [(&str, &str, &[&str], bool); 6] = [
    ("Read", "Read a remote file", &["file_path"], true),
    ("Write", "Write content to a remote file", &["file_path", "content"], false),
    ("Shell", "Run a command on the remote machine", &["command"], false),
    ("Glob", "List matching remote files", &["pattern"], true),
    ("Grep", "Search remote file contents", &["pattern"], true),
    ("Edit", "Replace a string in a remote file", &["file_path", "old_string", "new_string"], false),
];

fn enabled() -> bool {
    std::env::var("ANYCON_REAL_AGENT_TESTS").as_deref() == Ok("1")
}

fn real_env() -> HashMap<String, String> {
    std::env::vars().filter(|(key, _)| !ENV_STRIP.contains(&key.as_str())).collect()
}

struct Caller {
    seen: mpsc::UnboundedSender<(String, Value)>,
    withdrawn: Notify,
}

struct WaitForCancellation<'a>(&'a Notify);

impl Drop for WaitForCancellation<'_> {
    fn drop(&mut self) {
        self.0.notify_one();
    }
}

#[async_trait::async_trait]
impl WorkspaceCaller for Caller {
    async fn call(&self, call: WorkspaceCall) -> WorkspaceCallResult {
        let path = call.input["file_path"].as_str();
        let _ = self.seen.send((call.tool.clone(), call.input.clone()));
        let text = match (call.tool.as_str(), path) {
            ("Read", Some("cancel.txt")) => {
                let _withdrawal = WaitForCancellation(&self.withdrawn);
                std::future::pending::<&str>().await
            }
            ("Read", Some("slow.txt")) => {
                tokio::time::sleep(Duration::from_secs(90)).await;
                "LATE-57931"
            }
            ("Read", _) => "REMOTE-16305",
            _ => "OK",
        };
        WorkspaceCallResult { content: vec![WorkspaceContent::Text { text: text.into() }], is_error: false }
    }
}

async fn bridge(stream: TcpStream, caller: Arc<dyn WorkspaceCaller>) -> std::io::Result<()> {
    let (rx, mut tx) = stream.into_split();
    let mut lines = BufReader::new(rx).lines();
    let Some(line) = lines.next_line().await? else { return Ok(()) };
    let p: Value = serde_json::from_str(&line)?;
    let call = WorkspaceCall {
        tool: p["name"].as_str().unwrap().into(),
        input: p["arguments"].clone(),
        tool_use_id: p["_meta"]["claudecode/toolUseId"].as_str().map(str::to_owned),
        parent_tool_use_id: None,
    };
    let output = tokio::select! {
        result = caller.call(call) => result,
        _ = lines.next_line() => return Ok(()),
    };
    let content: Vec<_> = output
        .content
        .into_iter()
        .map(|item| match item {
            WorkspaceContent::Text { text } => json!({"type":"text","text":text}),
            WorkspaceContent::Image { mime, data } => json!({"type":"image","mimeType":mime,"data":data}),
        })
        .collect();
    tx.write_all(format!("{}\n", json!({"content":content, "isError":output.is_error})).as_bytes()).await
}

struct Fixture {
    _dir: tempfile::TempDir,
    cwd: PathBuf,
    init: PathBuf,
    adapter: ClaudeCodeAdapter,
    request: SpawnRequest,
    seen: mpsc::UnboundedReceiver<(String, Value)>,
    caller: Arc<Caller>,
    broker: JoinHandle<()>,
}

impl Fixture {
    async fn new() -> Self {
        Self::in_env(tempfile::tempdir().unwrap(), real_env()).await
    }

    async fn in_env(dir: tempfile::TempDir, env: HashMap<String, String>) -> Self {
        let executable = which::which("claude").expect("Claude Code is required");
        let python = which::which("python3").or_else(|_| which::which("python")).expect("Python 3 is required");
        let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/bin/real-workspace-driver.py");
        let config = AdapterConfig {
            enabled: true,
            command: Some(format!("'{}' '{}' claude '{}'", python.display(), script.display(), executable.display())),
            ..Default::default()
        };
        let cwd = dir.path().join("run");
        std::fs::create_dir(&cwd).unwrap();
        let init = dir.path().join("init.jsonl");
        let env = Arc::new(env);
        let adapter = ClaudeCodeAdapter::new();
        let info = adapter
            .probe(&ProbeContext {
                env: env.clone(),
                config: config.clone(),
                deadline: Duration::from_secs(35),
                cheap: false,
                previous: None,
                scratch_dir: dir.path().into(),
            })
            .await;
        assert_eq!(info.status, AgentStatus::Ready, "{:?}", info.issue);
        assert!(info.capabilities.mirrorable);
        let (send, seen) = mpsc::unbounded_channel();
        let caller = Arc::new(Caller { seen: send, withdrawn: Notify::new() });
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let broker = tokio::spawn({
            let caller = caller.clone();
            async move {
                let mut calls = JoinSet::new();
                loop {
                    let (stream, _) = listener.accept().await.unwrap();
                    while calls.try_join_next().is_some() {}
                    let caller = caller.clone();
                    calls.spawn(async move {
                        let _ = bridge(stream, caller).await;
                    });
                }
            }
        });
        let tools: Vec<_> = TOOLS
            .iter()
            .map(|(name, description, keys, read_only)| {
                let properties: serde_json::Map<String, Value> =
                    keys.iter().map(|key| (key.to_string(), json!({"type":"string"}))).collect();
                WorkspaceTool {
                    name: name.to_string(),
                    description: description.to_string(),
                    read_only: *read_only,
                    input_schema: json!({"type":"object","properties":properties,"required":keys}),
                }
            })
            .collect();
        let definitions: Vec<_> = tools
            .iter()
            .map(|tool| {
                json!({
                    "name":tool.name,"description":tool.description,"inputSchema":tool.input_schema,
                    "annotations":{"readOnlyHint":tool.read_only}
                })
            })
            .collect();
        let request = SpawnRequest {
            cwd: cwd.clone(),
            session_id: "real-workspace".into(),
            settings: SessionSettings { model: Some("haiku".into()), ..Default::default() },
            env,
            config,
            resume: None,
            fork_from: None,
            agent_info: Arc::new(info),
            workspace: Some(WorkspaceBinding {
                tools,
                context: WorkspaceContext {
                    environment: "The remote workspace uses a POSIX shell.".into(),
                    claude_md: None,
                    agents_md: None,
                    system_prompt_append: None,
                },
                caller: caller.clone(),
                parents: Default::default(),
                server: WorkspaceServer {
                    command: python,
                    args: vec![script.to_string_lossy().into_owned(), "mcp".into()],
                    env: HashMap::from([
                        ("ANYCON_TEST_WORKSPACE_PORT".into(), port.to_string()),
                        ("ANYCON_TEST_WORKSPACE_TOOLS".into(), json!(definitions).to_string()),
                    ]),
                },
            }),
        };
        Self { _dir: dir, cwd, init, adapter, request, seen, caller, broker }
    }

    async fn spawn(&self, resume: Option<ResumeHandle>) -> Box<dyn AgentHandle> {
        let mut req = self.request.clone();
        req.resume = resume;
        Arc::make_mut(&mut req.env).insert("ANYCON_TEST_CLAUDE_INIT".into(), self.init.to_string_lossy().into());
        self.adapter.spawn(req).await.unwrap()
    }

    async fn call(&mut self) -> (String, Value) {
        tokio::time::timeout(Duration::from_secs(60), self.seen.recv()).await.expect("model tool call").unwrap()
    }

    fn frames(&self) -> Vec<Value> {
        std::fs::read_to_string(&self.init).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.broker.abort();
    }
}

async fn finish(handle: &mut dyn AgentHandle) -> (TurnDoneReason, String) {
    tokio::time::timeout(WAIT, async {
        let mut text = String::new();
        loop {
            match handle.events().recv().await.expect("Claude events") {
                AgentEvent::Event(Event::TextDelta { text: delta }) => text.push_str(&delta),
                AgentEvent::Event(Event::TurnDone { reason, .. }) => return (reason, text),
                AgentEvent::Permission(_) => panic!("unexpected permission request"),
                AgentEvent::Exited { error, .. } => panic!("Claude exited: {error:?}"),
                _ => {}
            }
        }
    })
    .await
    .expect("Claude turn")
}

#[tokio::test]
async fn real_workspace_only_advertises_the_allowlist() {
    if !enabled() {
        return;
    }
    let f = Fixture::new().await;
    let mut h = f.spawn(None).await;
    h.send(common::input("Reply only OK.")).await.unwrap();
    assert_eq!(finish(h.as_mut()).await.0, TurnDoneReason::Completed);
    let frames = f.frames();
    let tools: BTreeSet<_> = frames[0]["tools"].as_array().unwrap().iter().map(|v| v.as_str().unwrap()).collect();
    let names: Vec<_> = TOOLS.iter().map(|(name, ..)| format!("mcp__anycon_workspace__{name}")).collect();
    let expected: BTreeSet<_> =
        ["Task", "AskUserQuestion"].into_iter().chain(names.iter().map(String::as_str)).collect();
    assert_eq!(tools, expected);
    h.shutdown().await.unwrap();
}

#[tokio::test]
async fn real_workspace_io_never_touches_the_run_directory() {
    if !enabled() {
        return;
    }
    let mut f = Fixture::new().await;
    let mut h = f.spawn(None).await;
    h.send(common::input("Use Read on input.txt, then Write the read text to output.txt, then run the Shell command printf done. Do each exactly once, in that order, and stop.")).await.unwrap();
    assert_eq!(finish(h.as_mut()).await.0, TurnDoneReason::Completed);
    assert_eq!(f.call().await, ("Read".into(), json!({"file_path":"input.txt"})));
    let (tool, p) = f.call().await;
    assert_eq!((tool.as_str(), p["file_path"].as_str()), ("Write", Some("output.txt")));
    assert!(p["content"].as_str().unwrap().contains("REMOTE-16305"));
    assert_eq!(f.call().await, ("Shell".into(), json!({"command":"printf done"})));
    assert!(f.seen.try_recv().is_err());
    assert_eq!(std::fs::read_dir(&f.cwd).unwrap().count(), 0);
    h.shutdown().await.unwrap();
}

#[tokio::test]
async fn real_workspace_call_survives_ninety_seconds() {
    if !enabled() {
        return;
    }
    let mut f = Fixture::new().await;
    let mut h = f.spawn(None).await;
    h.send(common::input("Call Read on slow.txt exactly once and repeat the returned text verbatim.")).await.unwrap();
    assert_eq!(f.call().await.0, "Read");
    let (reason, text) = finish(h.as_mut()).await;
    assert_eq!(reason, TurnDoneReason::Completed);
    assert!(text.contains("LATE-57931"));
    h.shutdown().await.unwrap();
}

#[tokio::test]
async fn real_workspace_interrupt_drops_the_waiting_call() {
    if !enabled() {
        return;
    }
    let mut f = Fixture::new().await;
    let mut h = f.spawn(None).await;
    h.send(common::input("Call Read on cancel.txt and wait for the result.")).await.unwrap();
    assert_eq!(f.call().await, ("Read".into(), json!({"file_path":"cancel.txt"})));
    tokio::time::timeout(Duration::from_secs(15), h.cancel()).await.unwrap().unwrap();
    assert_eq!(finish(h.as_mut()).await.0, TurnDoneReason::Cancelled);
    tokio::time::timeout(Duration::from_secs(10), f.caller.withdrawn.notified()).await.expect("in-flight call dropped");
    h.send(common::input("Reply only OK. Do not call tools.")).await.unwrap();
    assert_eq!(finish(h.as_mut()).await.0, TurnDoneReason::Completed);
    h.shutdown().await.unwrap();
}

#[tokio::test]
async fn real_workspace_resume_keeps_the_tools_attached() {
    if !enabled() {
        return;
    }
    let mut f = Fixture::new().await;
    let mut h = f.spawn(None).await;
    h.send(common::input("Reply only OK.")).await.unwrap();
    assert_eq!(finish(h.as_mut()).await.0, TurnDoneReason::Completed);
    let resume = h.resume_handle().unwrap();
    h.shutdown().await.unwrap();
    let mut resumed = f.spawn(Some(resume.clone())).await;
    resumed.send(common::input("Use Read on after-resume.txt and give its exact contents.")).await.unwrap();
    let (reason, text) = finish(resumed.as_mut()).await;
    assert_eq!(reason, TurnDoneReason::Completed);
    assert!(text.contains("REMOTE-16305"));
    assert_eq!(f.call().await, ("Read".into(), json!({"file_path":"after-resume.txt"})));
    assert_eq!(resumed.resume_handle().unwrap().agent_session_id, resume.agent_session_id);
    resumed.shutdown().await.unwrap();
}

#[tokio::test]
async fn real_workspace_setting_sources_with_temporary_home() {
    if !enabled() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("isolated-home");
    let config = home.join(".claude");
    std::fs::create_dir_all(config.join("agents")).unwrap();
    std::fs::write(
        config.join("agents").join("mirror-settings-marker.md"),
        "---\nname: mirror-settings-marker\ndescription: Test-only marker.\n---\nAnswer test questions.\n",
    )
    .unwrap();
    let mut env = real_env();
    env.extend([
        ("HOME".into(), home.to_string_lossy().into_owned()),
        ("USERPROFILE".into(), home.to_string_lossy().into_owned()),
        ("CLAUDE_CONFIG_DIR".into(), config.to_string_lossy().into_owned()),
    ]);
    let mut auth = tokio::process::Command::new(which::which("claude").expect("Claude Code is required"));
    auth.args(["auth", "status", "--json"]).env_clear().envs(&env).current_dir(&home).kill_on_drop(true);
    let status = tokio::time::timeout(Duration::from_secs(12), auth.output()).await.unwrap().unwrap();
    if serde_json::from_slice::<Value>(&status.stdout).ok().and_then(|v| v["loggedIn"].as_bool()) != Some(true) {
        eprintln!("Temporary HOME/CLAUDE_CONFIG_DIR has no Claude login; skipping settings-source model assertions");
        return;
    }

    let mut f = Fixture::in_env(dir, env).await;
    for restricted in [false, true] {
        if restricted {
            f.request.config.command.as_mut().unwrap().push_str(" --setting-sources=");
        }
        let mut h = f.spawn(None).await;
        h.send(common::input("Reply only OK.")).await.unwrap();
        assert_eq!(finish(h.as_mut()).await.0, TurnDoneReason::Completed);
        let frames = f.frames();
        let init = frames.last().unwrap();
        let agents = init["agents"].as_array().expect("system/init agent list");
        let marker = agents.iter().any(|a| a.as_str() == Some("mirror-settings-marker"));
        eprintln!(
            "empty setting sources = {restricted}, user custom agent loaded = {marker}, model = {}",
            init["model"]
        );
        assert_eq!(marker, !restricted);
        h.shutdown().await.unwrap();
    }
}
