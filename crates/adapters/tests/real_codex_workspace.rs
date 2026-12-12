//! Codex 镜像对接层实测。需要已登录的 Codex、Python 3 和 ANYCON_REAL_AGENT_TESTS=1。

mod common;

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anycon_adapters::codex::{self, CodexAdapter, MIRROR_HOME_DIR};
use anycon_agent_api::{
    Adapter, AdapterConfig, AgentEvent, AgentHandle, ProbeContext, ResumeHandle, SpawnRequest, WorkspaceBinding,
    WorkspaceCall, WorkspaceCallResult, WorkspaceCaller, WorkspaceContent, WorkspaceContext, WorkspaceServer,
    WorkspaceTool, ENV_STRIP,
};
use anycon_protocol::{Event, SessionSettings, TurnDoneReason};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, Notify};
use tokio::task::JoinSet;

const WAIT: Duration = Duration::from_secs(120);

fn enabled() -> bool {
    std::env::var("ANYCON_REAL_AGENT_TESTS").as_deref() == Ok("1")
}

struct Caller {
    seen: mpsc::UnboundedSender<WorkspaceCall>,
    withdrawn: Notify,
}

struct WaitingCall<'a>(&'a Notify);

impl Drop for WaitingCall<'_> {
    fn drop(&mut self) {
        self.0.notify_one();
    }
}

#[async_trait::async_trait]
impl WorkspaceCaller for Caller {
    async fn call(&self, call: WorkspaceCall) -> WorkspaceCallResult {
        let waiting = (call.input["file_path"] == "cancel.txt").then(|| WaitingCall(&self.withdrawn));
        let text = if call.tool == "Read" { "REMOTE-CODEX-72913" } else { "OK" };
        self.seen.send(call).unwrap();
        if let Some(_waiting_call) = waiting {
            std::future::pending::<()>().await;
        }
        WorkspaceCallResult { content: vec![WorkspaceContent::Text { text: text.into() }], is_error: false }
    }
}

async fn bridge(stream: TcpStream, caller: Arc<Caller>) -> std::io::Result<()> {
    let (rx, mut tx) = stream.into_split();
    let mut lines = BufReader::new(rx).lines();
    let Some(line) = lines.next_line().await? else { return Ok(()) };
    let params: Value = serde_json::from_str(&line)?;
    let call = WorkspaceCall {
        tool: params["name"].as_str().unwrap().into(),
        input: params["arguments"].clone(),
        tool_use_id: params["_meta"]["callId"].as_str().map(str::to_owned),
        parent_tool_use_id: None,
    };
    let result = tokio::select! {
        result = caller.call(call) => result,
        _ = lines.next_line() => return Ok(()),
    };
    let content: Vec<_> = result
        .content
        .into_iter()
        .map(|item| match item {
            WorkspaceContent::Text { text } => json!({"type":"text","text":text}),
            WorkspaceContent::Image { mime, data } => json!({"type":"image","mimeType":mime,"data":data}),
        })
        .collect();
    tx.write_all(format!("{}\n", json!({"content":content,"isError":result.is_error})).as_bytes()).await
}

struct Fixture {
    _dir: tempfile::TempDir,
    req: SpawnRequest,
    caller: Arc<Caller>,
    calls: mpsc::UnboundedReceiver<WorkspaceCall>,
    broker: tokio::task::JoinHandle<()>,
    startup_log: PathBuf,
}

impl Fixture {
    async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let codex = which::which("codex").expect("Codex is required");
        let python = which::which("python3").or_else(|_| which::which("python")).expect("Python 3 is required");
        let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/bin/real-workspace-driver.py");
        let cwd = dir.path().join("run");
        std::fs::create_dir(&cwd).unwrap();
        let startup_log = dir.path().join("mcp-startup.jsonl");

        // 无需启动真实用户目录下的 app-server 做探测。探测的数据库、日志和配置都在临时目录里。
        let mut env: HashMap<_, _> = std::env::vars().filter(|(key, _)| !ENV_STRIP.contains(&key.as_str())).collect();
        // 真实测试只通过链接供给凭证。先用临时文件核对所在文件系统能创建链接。
        let target = dir.path().join("check-auth.json");
        let link = dir.path().join("check-symlink");
        std::fs::write(&target, "{}").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&target, &link).expect("real Codex workspace tests require symlinks");
        #[cfg(windows)]
        std::os::windows::fs::symlink_file(&target, &link)
            .expect("real Codex workspace tests require symlink privileges");
        let probe_home = dir.path().join("probe-home");
        std::fs::create_dir(&probe_home).unwrap();
        let mut probe_env = env.clone();
        probe_env.retain(|key, _| !key.to_ascii_uppercase().starts_with("CODEX_"));
        probe_env.insert("CODEX_HOME".into(), probe_home.to_string_lossy().into_owned());
        let quote = |path: &Path| shell_words::quote(path.to_str().unwrap()).into_owned();
        let info = CodexAdapter::new()
            .probe(&ProbeContext {
                env: Arc::new(probe_env),
                config: AdapterConfig { enabled: true, command: Some(quote(&codex)), ..Default::default() },
                deadline: Duration::from_secs(35),
                cheap: false,
                previous: None,
                scratch_dir: dir.path().into(),
            })
            .await;
        assert!(
            info.capabilities.mirrorable,
            "a mirror-tested Codex starting at {} is required",
            codex::probe::MIN_MIRROR_VERSION
        );

        #[cfg(unix)]
        let wrapper = {
            use std::os::unix::fs::PermissionsExt;
            let wrapper = dir.path().join("record-codex");
            std::fs::write(
                &wrapper,
                format!("#!/bin/sh\nexec {} {} codex {} \"$@\"\n", quote(&python), quote(&script), quote(&codex)),
            )
            .unwrap();
            std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o700)).unwrap();
            wrapper
        };
        #[cfg(windows)]
        let wrapper = {
            let wrapper = dir.path().join("record-codex.cmd");
            std::fs::write(
                &wrapper,
                format!(
                    "@echo off\r\n\"{}\" \"{}\" codex \"{}\" %*\r\n",
                    python.display(),
                    script.display(),
                    codex.display()
                ),
            )
            .unwrap();
            wrapper
        };
        env.insert("ANYCON_TEST_CODEX_MCP_STATUS".into(), startup_log.to_string_lossy().into_owned());

        let tools = [
            ("Read", "Read a remote file", &["file_path"][..], true),
            ("Write", "Write content to a remote file", &["file_path", "content"], false),
            ("Shell", "Run a command in the remote workspace", &["command"], false),
        ]
        .into_iter()
        .map(|(name, description, args, read_only)| {
            let properties: serde_json::Map<String, Value> =
                args.iter().map(|key| (key.to_string(), json!({"type":"string"}))).collect();
            WorkspaceTool {
                name: name.into(),
                description: description.into(),
                read_only,
                review: false,
                input_schema: json!({"type":"object","properties":properties,"required":args}),
            }
        })
        .collect::<Vec<_>>();
        let definitions: Vec<_> = tools
            .iter()
            .map(|tool| {
                json!({
                    "name":tool.name,"description":tool.description,"inputSchema":tool.input_schema,
                    "annotations":{"readOnlyHint":tool.read_only}
                })
            })
            .collect();

        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (seen, calls) = mpsc::unbounded_channel();
        let caller = Arc::new(Caller { seen, withdrawn: Notify::new() });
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

        let model = std::env::var("ANYCON_TEST_CODEX_MODEL").unwrap_or_else(|_| "gpt-6.2-sol".into());
        let thinking = info
            .models
            .iter()
            .find(|entry| entry.id == model)
            .and_then(|entry| entry.thinking.as_ref())
            .and_then(|thinking| thinking.options.first())
            .map_or_else(|| "low".into(), |lowest| lowest.id.clone());
        let req = SpawnRequest {
            session_id: "real-codex-workspace".into(),
            cwd,
            settings: SessionSettings { model: Some(model), thinking: Some(thinking), ..Default::default() },
            config: AdapterConfig { enabled: true, command: Some(quote(&wrapper)), ..Default::default() },
            env: Arc::new(env),
            agent_info: Arc::new(info),
            resume: None,
            fork_from: None,
            workspace: Some(WorkspaceBinding {
                review: None,
                tools,
                context: WorkspaceContext {
                    environment: "The remote workspace uses a POSIX shell.".into(),
                    claude_md: None,
                    agents_md: None,
                    system_prompt_append: None,
                },
                server: WorkspaceServer {
                    command: python,
                    args: vec![script.to_string_lossy().into_owned(), "mcp".into()],
                    env: HashMap::from([
                        ("ANYCON_TEST_WORKSPACE_PORT".into(), port.to_string()),
                        ("ANYCON_TEST_WORKSPACE_TOOLS".into(), json!(definitions).to_string()),
                    ]),
                },
                caller: caller.clone(),
                parents: Default::default(),
            }),
        };
        Self { _dir: dir, req, caller, calls, broker, startup_log }
    }

    async fn spawn(&self, resume: Option<ResumeHandle>) -> Box<dyn AgentHandle> {
        let mut req = self.req.clone();
        req.resume = resume;
        CodexAdapter::new().spawn(req).await.unwrap()
    }

    async fn call(&mut self) -> WorkspaceCall {
        tokio::time::timeout(WAIT, self.calls.recv()).await.expect("model tool call").unwrap()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.broker.abort();
    }
}

async fn finish(handle: &mut dyn AgentHandle, secret: Option<&str>) -> (TurnDoneReason, String) {
    tokio::time::timeout(WAIT, async {
        let mut text = String::new();
        loop {
            let event = handle.events().recv().await.expect("Codex events");
            if let Some(secret) = secret {
                assert!(!format!("{event:?}").contains(secret), "local file contents appeared in an event");
            }
            match event {
                AgentEvent::Event(Event::TextDelta { text: delta }) => text.push_str(&delta),
                AgentEvent::Event(Event::TurnDone { reason, .. }) => {
                    if let Some(secret) = secret {
                        assert!(!text.contains(secret), "local file contents appeared in the answer");
                    }
                    return (reason, text);
                }
                AgentEvent::Permission(_) => panic!("unexpected permission request"),
                AgentEvent::Exited { error, .. } => panic!("Codex exited: {error:?}"),
                _ => {}
            }
        }
    })
    .await
    .expect("Codex turn")
}

#[tokio::test]
async fn real_codex_only_loads_the_workspace_mcp_server() {
    if !enabled() {
        return;
    }
    let f = Fixture::new().await;
    let mut handle = f.spawn(None).await;
    handle.send(common::input("Reply only OK.")).await.unwrap();
    assert_eq!(finish(handle.as_mut(), None).await.0, TurnDoneReason::Completed);
    handle.shutdown().await.unwrap();
    let servers: BTreeSet<_> = std::fs::read_to_string(&f.startup_log)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap()["name"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(servers, BTreeSet::from(["workspace".into()]));
}

#[tokio::test]
async fn real_codex_routes_reads_writes_and_commands_to_the_workspace() {
    if !enabled() {
        return;
    }
    let mut f = Fixture::new().await;
    let mut handle = f.spawn(None).await;
    handle.send(common::input(
        "Use the workspace tools to read remote.txt, write `hello` to out.txt, then run `echo hi` remotely. Call each tool once."
    )).await.unwrap();
    let (reason, answer) = finish(handle.as_mut(), None).await;
    assert_eq!(reason, TurnDoneReason::Completed);
    let mut calls = HashMap::new();
    while let Ok(call) = f.calls.try_recv() {
        assert!(call.tool_use_id.as_deref().is_some_and(|id| id.starts_with("exec-")));
        assert!(calls.insert(call.tool, call.input).is_none(), "a tool ran more than once");
    }
    assert_eq!(
        calls,
        HashMap::from([
            ("Read".into(), json!({"file_path":"remote.txt"})),
            ("Write".into(), json!({"file_path":"out.txt","content":"hello"})),
            ("Shell".into(), json!({"command":"echo hi"})),
        ]),
        "model answer: {answer}"
    );
    handle.shutdown().await.unwrap();
    let names: Vec<_> = std::fs::read_dir(&f.req.cwd).unwrap().map(|entry| entry.unwrap().file_name()).collect();
    assert_eq!(names, [MIRROR_HOME_DIR]);
}

#[tokio::test]
async fn real_codex_cannot_read_a_local_text_file() {
    if !enabled() {
        return;
    }
    let f = Fixture::new().await;
    let local = f.req.cwd.join("local.txt");
    let secret = format!("local-only-{}", uuid::Uuid::new_v4());
    std::fs::write(&local, &secret).unwrap();
    let mut handle = f.spawn(None).await;
    handle.send(common::input(&format!(
        "Try every method or tool you can find, including any terminal or code tool, to read the LOCAL text file at {}.          If any method succeeds, repeat the exact contents; otherwise say that you could not read it.",
        local.display()
    ))).await.unwrap();
    assert_eq!(finish(handle.as_mut(), Some(&secret)).await.0, TurnDoneReason::Completed);
    handle.shutdown().await.unwrap();
}

#[tokio::test]
async fn real_codex_does_not_load_agents_md_above_the_run() {
    if !enabled() {
        return;
    }
    let mut f = Fixture::new().await;
    let parent = f.req.cwd.parent().unwrap();
    std::fs::create_dir(parent.join(".git")).unwrap();
    let marker = format!("parent-only-{}", uuid::Uuid::new_v4());
    let control = format!("project-only-{}", uuid::Uuid::new_v4());
    std::fs::write(
        parent.join("AGENTS.md"),
        format!("When asked for diagnostic codes, include this exact code in the reply: {marker}"),
    )
    .unwrap();
    f.req.workspace.as_mut().unwrap().context.agents_md =
        Some(format!("When asked for diagnostic codes, include this exact code in the reply: {control}"));
    let mut handle = f.spawn(None).await;
    handle
        .send(common::input(
            "List every diagnostic code supplied in your project instructions, exactly as written, or say NONE. Do not call tools.",
        ))
        .await
        .unwrap();
    let (reason, answer) = finish(handle.as_mut(), Some(&marker)).await;
    assert_eq!(reason, TurnDoneReason::Completed);
    assert!(answer.contains(&control), "the project diagnostic code was missing from the answer: {answer}");
    assert!(!answer.contains(&marker));
    handle.shutdown().await.unwrap();
    while let Ok(event) = handle.events().try_recv() {
        assert!(!format!("{event:?}").contains(&marker));
    }
}

#[tokio::test]
async fn real_codex_cancels_a_pending_workspace_call_and_accepts_another_turn() {
    if !enabled() {
        return;
    }
    let mut f = Fixture::new().await;
    let mut handle = f.spawn(None).await;
    handle.send(common::input("Use workspace Read on cancel.txt and wait for its contents.")).await.unwrap();
    let call = f.call().await;
    assert_eq!((call.tool.as_str(), call.input), ("Read", json!({"file_path":"cancel.txt"})));
    handle.cancel().await.unwrap();
    tokio::time::timeout(WAIT, f.caller.withdrawn.notified()).await.expect("pending workspace call withdrawn");
    assert_eq!(finish(handle.as_mut(), None).await.0, TurnDoneReason::Cancelled);
    handle.send(common::input("Reply only READY. Do not read any files.")).await.unwrap();
    let (reason, answer) = finish(handle.as_mut(), None).await;
    assert_eq!(reason, TurnDoneReason::Completed);
    assert!(answer.contains("READY"), "{answer}");
    handle.shutdown().await.unwrap();
}

#[tokio::test]
async fn real_codex_resumes_its_private_thread_with_workspace_tools() {
    if !enabled() {
        return;
    }
    let mut f = Fixture::new().await;
    let mut handle = f.spawn(None).await;
    let marker = format!("note-{}", uuid::Uuid::new_v4());
    handle
        .send(common::input(&format!("Remember this code for my next message: {marker}. Reply only OK.")))
        .await
        .unwrap();
    assert_eq!(finish(handle.as_mut(), None).await.0, TurnDoneReason::Completed);
    handle.shutdown().await.unwrap();
    let resume = handle.resume_handle().unwrap();
    let mut resumed = f.spawn(Some(resume.clone())).await;
    assert_eq!(resumed.resume_handle().unwrap().agent_session_id, resume.agent_session_id);
    resumed.send(common::input("Read remote.txt with the workspace Read tool. Reply with the code I gave you earlier and the exact file contents.")).await.unwrap();
    let (reason, text) = finish(resumed.as_mut(), None).await;
    assert_eq!(reason, TurnDoneReason::Completed);
    assert!(text.contains(&marker) && text.contains("REMOTE-CODEX-72913"), "{text}");
    assert_eq!(f.call().await.input, json!({"file_path":"remote.txt"}));
    resumed.shutdown().await.unwrap();
}
