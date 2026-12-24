//! `anycon mcp` 对真实 daemon（mock agent）的端到端：用 stdio 说 MCP，覆盖工具、安全边界和审计身份。

mod common;

use std::path::Path;
use std::process::Stdio;
use std::time::{Duration, Instant};

use common::*;
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout};

/// 一个 `anycon mcp` 子进程，测试扮演 MCP 客户端。
struct Mcp {
    child: Child,
    stdin: Option<ChildStdin>,
    lines: tokio::io::Lines<BufReader<ChildStdout>>,
    next: u64,
}

impl Mcp {
    async fn start(home: &Path, args: &[&str], env: &[(&str, &str)]) -> Mcp {
        Self::start_command(home, "mcp", args, env).await
    }

    async fn start_command(home: &Path, command: &str, args: &[&str], env: &[(&str, &str)]) -> Mcp {
        let mut c = base_command(home);
        c.arg(command).args(args).envs(env.iter().copied());
        c.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut child = c.spawn().expect("spawn anycon mcp");
        let stdin = child.stdin.take();
        let lines = BufReader::new(child.stdout.take().unwrap()).lines();
        let mut m = Mcp { child, stdin, lines, next: 0 };
        let init = m
            .request(
                "initialize",
                json!({ "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "test", "version": "0" } }),
            )
            .await;
        assert_eq!(init["result"]["protocolVersion"], "2025-06-18", "{init}");
        m.notify("notifications/initialized", json!({})).await;
        m
    }

    async fn write(&mut self, v: Value) {
        let si = self.stdin.as_mut().expect("stdin open");
        si.write_all(format!("{v}\n").as_bytes()).await.unwrap();
        si.flush().await.unwrap();
    }

    async fn notify(&mut self, method: &str, params: Value) {
        self.write(json!({ "jsonrpc": "2.0", "method": method, "params": params })).await;
    }

    /// 发请求，等同 id 的响应。stdout 的每一行都必须是 JSON-RPC 消息（否则解析就失败）。
    async fn request(&mut self, method: &str, params: Value) -> Value {
        let id = self.send_request(method, params).await;
        self.response(id).await
    }

    /// 只发请求，不等响应（之后用 [`Mcp::response`] 取）。同一时间只放一个在途请求。
    async fn send_request(&mut self, method: &str, params: Value) -> u64 {
        self.next += 1;
        let id = self.next;
        self.write(json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params })).await;
        id
    }

    async fn response(&mut self, id: u64) -> Value {
        loop {
            let line = tokio::time::timeout(Duration::from_secs(60), self.lines.next_line())
                .await
                .expect("timed out waiting for the MCP server")
                .unwrap()
                .expect("the MCP server closed stdout");
            let v: Value = serde_json::from_str(&line).unwrap_or_else(|e| panic!("stdout is not JSON: {line:?}: {e}"));
            assert_eq!(v["jsonrpc"], "2.0", "{line}");
            if v["id"] == id {
                return v;
            }
        }
    }

    /// `tools/call`：返回 (isError, 第一段文字解析出的 JSON 或原文, 全部文字段)。
    async fn call(&mut self, name: &str, args: Value) -> (bool, Value, Vec<String>) {
        let r = self.request("tools/call", json!({ "name": name, "arguments": args })).await;
        assert!(r.get("error").is_none(), "{name}: protocol error: {r}");
        let res = &r["result"];
        let blocks: Vec<String> =
            res["content"].as_array().unwrap().iter().map(|b| b["text"].as_str().unwrap().to_string()).collect();
        let first = serde_json::from_str(&blocks[0]).unwrap_or_else(|_| Value::String(blocks[0].clone()));
        (res["isError"].as_bool().unwrap(), first, blocks)
    }

    /// 成功的调用：返回第一段文字解析出的 JSON。
    async fn ok(&mut self, name: &str, args: Value) -> Value {
        let (err, v, _) = self.call(name, args).await;
        assert!(!err, "{name} failed: {v}");
        v
    }

    /// 关掉 stdin 并等进程退出，返回退出码。
    async fn close(mut self) -> i32 {
        drop(self.stdin.take());
        let st = tokio::time::timeout(Duration::from_secs(20), self.child.wait())
            .await
            .expect("anycon mcp exits when stdin closes")
            .unwrap();
        st.code().unwrap_or(-1)
    }
}

struct Node {
    _dir: tempfile::TempDir,
    ws: std::path::PathBuf,
    home: std::path::PathBuf,
    daemon: Option<DaemonProc>,
}

async fn node() -> Node {
    node_with_config(&[]).await
}

async fn node_with_config(changes: &[(&str, &str)]) -> Node {
    let d = tempfile::tempdir().unwrap();
    let home = d.path().join("home");
    init(&home, &d.path().join("ws"), "box", None).await;
    // 内置的真实 agent 没有配置段也会探测：都关掉，测试不碰真 CLI / 网络
    assert_eq!(anycon(&home, &["config", "set", "agents.claude-code.enabled", "false"], None, &[]).await.code, 0);
    assert_eq!(anycon(&home, &["config", "set", "agents.codex.enabled", "false"], None, &[]).await.code, 0);
    for &(key, value) in changes {
        let result = anycon(&home, &["config", "set", key, value], None, &[]).await;
        assert_eq!(result.code, 0, "{key}: {}", result.stderr);
    }
    let daemon = start_daemon(&home, &[("ANYCON_MOCK_AGENT", "1")]).await;
    Node { ws: d.path().join("ws"), _dir: d, home, daemon: Some(daemon) }
}

impl Node {
    async fn cli(&self, args: &[&str]) -> Run {
        anycon(&self.home, args, None, &[]).await
    }

    async fn stop(mut self) {
        if let Some(d) = self.daemon.take() {
            d.stop().await;
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn tools_work_end_to_end_against_a_real_daemon() {
    let n = node().await;
    assert_eq!(n.cli(&["projects", "create", "demo", "--git"]).await.code, 0);
    // get_diff 要仓库里至少有一个提交
    let commit = std::process::Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com", "commit", "--allow-empty", "-m", "init"])
        .current_dir(n.ws.join("demo"))
        .output()
        .unwrap();
    assert!(commit.status.success(), "{}", String::from_utf8_lossy(&commit.stderr));
    let mut m = Mcp::start(&n.home, &[], &[]).await;

    // tools/list：十一个工具，没有任何批准 / 拒绝权限的工具，create_session 的 schema 里没有 env
    let list = m.request("tools/list", json!({})).await;
    let tools = list["result"]["tools"].as_array().unwrap();
    let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(
        names,
        [
            "list_agents",
            "list_projects",
            "list_sessions",
            "read_session",
            "search_sessions",
            "create_session",
            "send_message",
            "cancel_turn",
            "get_diff",
            "list_todos",
            "add_todo"
        ]
    );
    let create = tools.iter().find(|t| t["name"] == "create_session").unwrap();
    assert!(create["inputSchema"]["properties"].get("env").is_none());
    // 决策档案（`rule.*`）没有对应的工具：agent 只能经 `anycon rule add` 提议、不能经 MCP 读写规则（docs/spec/daemon.md § 23.10）
    assert!(names.iter().all(|n| !n.contains("rule")), "{names:?}");

    // list_agents / list_projects：值来自 daemon
    let agents = m.ok("list_agents", json!({})).await;
    let mock = agents["agents"].as_array().unwrap().iter().find(|a| a["id"] == "mock").expect("mock agent");
    assert_eq!(mock["status"], "ready");
    let yolo = mock["modes"].as_array().unwrap().iter().find(|x| x["id"] == "yolo").unwrap();
    assert_eq!((yolo["risk"].as_str(), yolo["selectable"].as_bool()), (Some("dangerous"), Some(false)));
    let projects = m.ok("list_projects", json!({})).await;
    assert!(projects["projects"].as_array().unwrap().iter().any(|p| p["name"] == "demo"));

    // create_session + 等第一轮结束：拿到最终文字、状态和用量
    let r = m.ok("create_session", json!({ "agent": "mock", "project": "demo", "prompt": "hello there" })).await;
    assert_eq!(r["outcome"], "completed", "{r}");
    let text = r["text"].as_str().unwrap();
    assert!(text.contains("Mock reply:") && text.contains("You said: hello there"), "{text}");
    assert_eq!(r["session_status"], "idle");
    assert_eq!(r["usage"]["session_total"]["turns"], 1, "{r}");
    let sid = r["session_id"].as_str().unwrap().to_string();

    // send_message(wait) 用前缀 / last 引用会话
    let r = m.ok("send_message", json!({ "session": &sid[..12], "message": "second follow-up" })).await;
    assert_eq!(r["outcome"], "completed", "{r}");
    assert!(r["text"].as_str().unwrap().contains("You said: second follow-up"), "{r}");
    assert!(!r["text"].as_str().unwrap().contains("hello there"), "only the new turn's text: {r}");
    let r = m.ok("send_message", json!({ "session": "last", "message": "third", "wait": false })).await;
    assert_eq!((r["sent"].clone(), r["session_id"].as_str()), (json!(true), Some(sid.as_str())), "{r}");

    // list_sessions / read_session / search_sessions
    let ls = m.ok("list_sessions", json!({ "project": "demo" })).await;
    let found = ls["sessions"].as_array().unwrap();
    assert!(found.iter().any(|s| s["id"] == sid.as_str()), "{ls}");
    let rs = m.ok("read_session", json!({ "session": &sid })).await;
    let roles: Vec<(&str, &str)> = rs["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| (x["role"].as_str().unwrap(), x["text"].as_str().unwrap()))
        .collect();
    assert!(roles.iter().any(|(r, t)| *r == "user" && *t == "hello there"), "{roles:?}");
    assert!(roles.iter().any(|(r, t)| *r == "assistant" && t.contains("You said: second follow-up")), "{roles:?}");
    assert_eq!(rs["session"]["project"], "demo");
    let rs2 = m.ok("read_session", json!({ "session": &sid, "limit": 1 })).await;
    assert_eq!(rs2["messages"].as_array().unwrap().len(), 1);
    assert_eq!(rs2["has_more_before"], true);
    let before = rs2["next_before_seq"].as_u64().unwrap();
    let older = m.ok("read_session", json!({ "session": &sid, "limit": 1, "before_seq": before })).await;
    assert!(older["messages"][0]["seq"].as_u64().unwrap() < before, "{older}");
    let hits = m.ok("search_sessions", json!({ "query": "second follow-up" })).await;
    assert!(hits["hits"].as_array().unwrap().iter().any(|h| h["session_id"] == sid.as_str()), "{hits}");

    // get_diff：mock 的 `write` 在项目目录里写了一个文件
    let r = m
        .ok(
            "create_session",
            json!({ "agent": "mock", "project": "demo", "prompt": "write the file", "worktree": false }),
        )
        .await;
    assert_eq!(r["outcome"], "completed", "{r}");
    let wsid = r["session_id"].as_str().unwrap().to_string();
    let d = m.ok("get_diff", json!({ "session": &wsid })).await;
    assert_eq!(d["against"], "uncommitted");
    assert!(d["files"].as_array().unwrap().iter().any(|f| f["path"] == "anycon-mock.txt"), "{d}");
    let (err, meta, blocks) = m.call("get_diff", json!({ "session": &wsid, "path": "anycon-mock.txt" })).await;
    assert!(!err, "{meta}");
    assert!(blocks.len() == 2 && blocks[1].contains("anycon-mock.txt"), "{blocks:?}");

    // 工具失败是 isError，不是协议错误；参数多余的字段（比如 env）被拒绝
    let (err, v, _) = m.call("send_message", json!({ "session": "sess_nonexistent", "message": "x" })).await;
    assert!(err, "{v}");
    let (err, v, _) = m.call("create_session", json!({ "prompt": "x", "env": { "A": "1" } })).await;
    assert!(err && v.as_str().unwrap().contains("env"), "{v}");
    let r = m.request("tools/call", json!({ "name": "approve_permission", "arguments": {} })).await;
    assert_eq!(r["error"]["code"], -32602, "there is no approval tool: {r}");

    // cancel_turn：取消一个慢 turn
    let r = m.ok("create_session", json!({ "agent": "mock", "prompt": "slow answer please", "wait": false })).await;
    let slow = r["session"]["id"].as_str().unwrap().to_string();
    let r = m.ok("cancel_turn", json!({ "session": &slow })).await;
    assert_eq!(r["cancelled"], true);
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let s = m.ok("read_session", json!({ "session": &slow })).await;
        if s["session"]["status"] == "idle" {
            break;
        }
        assert!(Instant::now() < deadline, "the cancelled turn never finished: {s}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    // 审计：MCP 做的是 local-mcp，人敲的 CLI 是 local-cli
    let audit = n.cli(&["audit", "--json", "-n", "500"]).await.json();
    let entries = audit["entries"].as_array().unwrap();
    let by =
        |name: &str, action: &str| entries.iter().filter(|e| e["device_name"] == name && e["action"] == action).count();
    assert!(by("local-mcp", "session.create") >= 3, "{entries:?}");
    assert!(by("local-mcp", "session.send") >= 2, "{entries:?}");
    assert!(by("local-mcp", "session.cancel") >= 1, "{entries:?}");
    assert_eq!(by("local-cli", "session.create"), 0, "the CLI created no sessions: {entries:?}");
    assert!(entries.iter().all(|e| e["device_id"] == "local"));

    assert_eq!(m.close().await, 0);
    n.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_permission_request_returns_waiting_permission_and_only_a_person_can_answer() {
    let n = node().await;
    let mut m = Mcp::start(&n.home, &[], &[]).await;
    let started = Instant::now();
    let r = m
        .ok("create_session", json!({ "agent": "mock", "prompt": "run permission now", "timeout_seconds": 120 }))
        .await;
    assert!(started.elapsed() < Duration::from_secs(30), "does not wait for the timeout");
    assert_eq!(r["outcome"], "waiting_permission", "{r}");
    assert_eq!(r["permission"]["kind"], "tool", "{r}");
    assert_eq!(r["permission"]["title"], "Run command", "{r}");
    assert!(r["note"].as_str().unwrap().contains("person"), "{r}");
    let sid = r["session_id"].as_str().unwrap().to_string();

    // 请求仍然挂着：MCP 没有答复它
    let pending = n.cli(&["pending", "--json"]).await.json();
    let reqs = pending["requests"].as_array().unwrap();
    assert_eq!(reqs.len(), 1, "{pending}");
    let s = m.ok("read_session", json!({ "session": &sid })).await;
    assert_eq!(s["session"]["status"], "waiting_permission");
    assert_eq!(s["session"]["pending_permissions"], 1);
    assert_eq!(s["waiting_permission"]["requests"][0]["title"], "Run command", "{s}");
    // 给正在等审批的会话再发一条：同样马上返回 waiting_permission
    let r = m.ok("send_message", json!({ "session": &sid, "message": "more", "timeout_seconds": 60 })).await;
    assert_eq!(r["outcome"], "waiting_permission", "{r}");

    // 人在 CLI 里批准之后，会话继续跑完
    let id = reqs[0]["request_id"].as_str().unwrap();
    assert_eq!(n.cli(&["approve", id]).await.code, 0);
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let s = m.ok("read_session", json!({ "session": &sid })).await;
        if s["session"]["status"] == "idle" {
            break;
        }
        assert!(Instant::now() < deadline, "the session never finished after approval: {s}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let audit = n.cli(&["audit", "--json", "-n", "500"]).await.json();
    let respond: Vec<&str> = audit["entries"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["action"] == "permission.respond")
        .map(|e| e["device_name"].as_str().unwrap())
        .collect();
    assert_eq!(respond, ["local-cli"], "the only answer came from the person's CLI");
    n.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn dangerous_modes_are_refused_unless_the_server_is_started_with_the_flag() {
    let n = node().await;
    let mut m = Mcp::start(&n.home, &[], &[]).await;
    let (err, v, _) = m.call("create_session", json!({ "agent": "mock", "prompt": "run it", "mode": "yolo" })).await;
    assert!(err, "{v}");
    let msg = v.as_str().unwrap();
    assert!(msg.contains("dangerous") && msg.contains("--allow-dangerous-modes"), "{msg}");
    assert!(
        n.cli(&["ls", "--all", "--json"]).await.json()["sessions"].as_array().unwrap().is_empty(),
        "nothing was created"
    );
    // 安全的模式可以
    let r = m.ok("create_session", json!({ "agent": "mock", "prompt": "hi", "mode": "plan" })).await;
    assert_eq!(r["outcome"], "completed", "{r}");
    assert_eq!(m.close().await, 0);

    // 带标志：放行（daemon 的 permissions.allow_dangerous_modes 默认开着）
    let mut m = Mcp::start(&n.home, &["--allow-dangerous-modes"], &[]).await;
    let r = m.ok("create_session", json!({ "agent": "mock", "prompt": "run it", "mode": "yolo" })).await;
    assert_eq!(r["outcome"], "completed", "{r}");
    let s = m.ok("read_session", json!({ "session": r["session_id"].as_str().unwrap() })).await;
    assert_eq!(s["session"]["mode"], "yolo");
    assert_eq!(m.close().await, 0);

    // 第二道闸：daemon 自己关掉 allow_dangerous_modes 时，带了标志也建不出来
    assert_eq!(n.cli(&["config", "set", "permissions.allow_dangerous_modes", "false"]).await.code, 0);
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let mut m = Mcp::start(&n.home, &["--allow-dangerous-modes"], &[]).await;
    let (err, v, _) = m.call("create_session", json!({ "agent": "mock", "prompt": "run it", "mode": "yolo" })).await;
    assert!(err, "the daemon's own ceiling still applies: {v}");
    n.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn inside_an_anycon_session_the_mutating_tools_are_refused_unless_allowed() {
    let n = node().await;
    // 先用一个不受限的 server 造一个会话，嵌套的 server 要能读到它
    let mut free = Mcp::start(&n.home, &[], &[]).await;
    let r = free.ok("create_session", json!({ "agent": "mock", "prompt": "seed" })).await;
    let sid = r["session_id"].as_str().unwrap().to_string();
    assert_eq!(free.close().await, 0);
    let before = n.cli(&["ls", "--all", "--json"]).await.json()["sessions"].as_array().unwrap().len();

    let mut m = Mcp::start(&n.home, &[], &[("ANYCON_AGENT", "1")]).await;
    for (name, args) in [
        ("create_session", json!({ "agent": "mock", "prompt": "nested" })),
        ("send_message", json!({ "session": &sid, "message": "nested" })),
        ("cancel_turn", json!({ "session": &sid })),
    ] {
        let (err, v, _) = m.call(name, args).await;
        assert!(err && v.as_str().unwrap().contains("--allow-nested"), "{name}: {v}");
    }
    // 只读工具照常
    assert!(!m.ok("list_agents", json!({})).await["agents"].as_array().unwrap().is_empty());
    assert_eq!(m.ok("list_sessions", json!({})).await["sessions"].as_array().unwrap().len(), before);
    let rs = m.ok("read_session", json!({ "session": &sid })).await;
    assert_eq!(rs["session"]["id"], sid.as_str());
    m.ok("search_sessions", json!({ "query": "seed" })).await;
    assert_eq!(m.close().await, 0);
    let after = n.cli(&["ls", "--all", "--json"]).await.json()["sessions"].as_array().unwrap().len();
    assert_eq!(after, before, "the refused calls changed nothing");

    // --allow-nested 放开
    let mut m = Mcp::start(&n.home, &["--allow-nested"], &[("ANYCON_AGENT", "1")]).await;
    let r = m.ok("send_message", json!({ "session": &sid, "message": "allowed now" })).await;
    assert_eq!(r["outcome"], "completed", "{r}");
    assert_eq!(m.close().await, 0);
    n.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn todos_can_be_listed_and_added_even_inside_an_agent_session_but_not_changed() {
    let n = node().await;
    let mut m = Mcp::start(&n.home, &[], &[]).await;
    let r = m
        .ok("add_todo", json!({ "title": "Check the release notes", "body": "see CHANGELOG", "project": "web" }))
        .await;
    assert_eq!((r["unreviewed"].as_bool(), r["source"]["kind"].as_str()), (Some(true), Some("agent")), "{r}");
    let id = r["id"].as_str().unwrap().to_string();
    let l = m.ok("list_todos", json!({})).await;
    let items = l["todos"].as_array().unwrap();
    assert_eq!(items.len(), 1, "{l}");
    assert_eq!(
        (items[0]["id"].as_str(), items[0]["title"].as_str(), items[0]["body"].as_str()),
        (Some(id.as_str()), Some("Check the release notes"), Some("see CHANGELOG"))
    );
    assert_eq!(items[0]["project"], "web");
    // 没有改 / 关 / 删的工具
    for name in ["update_todo", "complete_todo", "delete_todo", "close_todo"] {
        let r = m.request("tools/call", json!({ "name": name, "arguments": { "id": &id } })).await;
        assert_eq!(r["error"]["code"], -32602, "{name}: {r}");
    }
    assert_eq!(m.close().await, 0);

    // 审计：MCP 的写入记成 local-mcp，只有长度没有内容
    let audit = n.cli(&["audit", "--json", "-n", "100"]).await.json();
    let entries = audit["entries"].as_array().unwrap();
    let add = entries.iter().find(|e| e["action"] == "todo.add").expect("todo.add is audited");
    assert_eq!(add["device_name"], "local-mcp");
    assert_eq!(add["detail"]["source_kind"], "agent");
    assert!(!audit.to_string().contains("Check the release notes") && !audit.to_string().contains("CHANGELOG"));

    // 在 anycon 拉起的 agent 里：不加 --allow-nested 也能 add_todo / list_todos，来源会话来自环境；会开会话的工具照旧被拒
    let seed = n.cli(&["new", "--agent", "mock", "--no-wait", "--json", "seed"]).await.json();
    let sid = seed["id"].as_str().unwrap().to_string();
    let mut m = Mcp::start(&n.home, &[], &[("ANYCON_AGENT", "1"), ("ANYCON_SESSION_ID", &sid)]).await;
    let r = m.ok("add_todo", json!({ "title": "From inside a session" })).await;
    assert_eq!(r["source"]["session_id"], sid.as_str(), "{r}");
    assert_eq!(m.ok("list_todos", json!({})).await["todos"].as_array().unwrap().len(), 2);
    let (err, v, _) = m.call("create_session", json!({ "agent": "mock", "prompt": "nested" })).await;
    assert!(err && v.as_str().unwrap().contains("--allow-nested"), "{v}");
    // 两项都在清单里，CLI（不在 agent 环境里）读到同样的内容；agent 环境里 CLI 拒绝改动的部分由 tests/todo.rs 覆盖
    let cli_todos = n.cli(&["todo", "ls", "--json"]).await.json();
    assert_eq!(cli_todos["todos"].as_array().unwrap().len(), 2);
    assert_eq!(m.close().await, 0);
    n.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_server_starts_without_a_daemon_and_reports_it_per_call() {
    let d = tempfile::tempdir().unwrap();
    let home = d.path().join("home");
    init(&home, &d.path().join("ws"), "box", None).await;
    let mut m = Mcp::start(&home, &[], &[]).await;
    assert!(!m.request("tools/list", json!({})).await["result"]["tools"].as_array().unwrap().is_empty());
    let (err, v, _) = m.call("list_agents", json!({})).await;
    assert!(err && v.as_str().unwrap().contains("not running"), "{v}");
    // 未知方法、畸形输入：服务端照常
    let r = m.request("resources/list", json!({})).await;
    assert_eq!(r["error"]["code"], -32601);
    m.write(json!("garbage")).await;
    let ping = m.request("ping", json!({})).await;
    assert_eq!(ping["result"], json!({}));
    assert_eq!(m.close().await, 0);
}

/// 轮询 CLI 的 `ls`，直到会话到了某个状态。
async fn wait_status(n: &Node, session: &str, status: &str) {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let ls = n.cli(&["ls", "--all", "--json"]).await.json();
        let now = ls["sessions"].as_array().unwrap().iter().find(|s| s["id"] == session).map(|s| s["status"].clone());
        if now == Some(json!(status)) {
            return;
        }
        assert!(Instant::now() < deadline, "session {session} never became {status}: {now:?}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_antigravity_interjection_returns_its_answer() {
    let fake = Path::new(env!("CARGO_MANIFEST_DIR")).join("../adapters/tests/bin/fake-acp-agent");
    let command = format!("\"{} acp\"", fake.display());
    let n = node_with_config(&[
        ("agents.antigravity.enabled", "true"),
        ("agents.antigravity.command", &command),
        ("agents.antigravity.env", r#"{ FAKE_ACP_ANTIGRAVITY = "1", ANYCON_VERSION_TIMEOUT_MS = "20000" }"#),
    ])
    .await;
    let mut m = Mcp::start(&n.home, &[], &[]).await;
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let agents = m.ok("list_agents", json!({})).await;
        if agents["agents"]
            .as_array()
            .unwrap()
            .iter()
            .any(|agent| agent["id"] == "antigravity" && agent["status"] == "ready")
        {
            break;
        }
        assert!(Instant::now() < deadline, "antigravity never became ready: {agents}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let r = m.ok("create_session", json!({ "agent": "antigravity", "prompt": "agy-hold", "wait": false })).await;
    let sid = r["session"]["id"].as_str().unwrap();
    wait_status(&n, sid, "running").await;
    let answer = m.ok("send_message", json!({ "session": sid, "message": "steered answer" })).await;
    assert_eq!(answer["outcome"], "completed", "{answer}");
    assert!(answer["text"].as_str().is_some_and(|text| text.contains("steered answer")), "{answer}");
    assert_eq!(answer["usage"]["session_total"]["turns"], 1, "{answer}");
    assert_eq!(m.close().await, 0);
    n.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_message_sent_while_the_session_is_busy_gets_its_own_answer() {
    let n = node().await;
    let mut m = Mcp::start(&n.home, &[], &[]).await;
    // 第一轮很慢（mock 每个事件之间停 200 ms）；第二条消息在它进行中发出，排在它后面
    let r = m
        .ok("create_session", json!({ "agent": "mock", "prompt": "slow answer please, first turn", "wait": false }))
        .await;
    let sid = r["session"]["id"].as_str().unwrap().to_string();
    // 等第一轮真的在跑再发第二条：`wait: false` 一返回，会话可能还没开始跑（慢的机器上启动要好一阵），那时发的消息不是「忙的时候发的」
    wait_status(&n, &sid, "running").await;
    let r = m.ok("send_message", json!({ "session": &sid, "message": "SECOND message" })).await;
    assert_eq!(r["outcome"], "completed", "{r}");
    let text = r["text"].as_str().unwrap();
    assert!(text.contains("You said: SECOND message"), "{r}");
    assert!(!text.contains("first turn"), "the answer of the previous turn must not come back: {r}");
    assert_eq!(r["usage"]["session_total"]["turns"], 2, "both turns were over when it returned: {r}");
    assert_eq!(m.close().await, 0);
    n.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_queued_message_that_is_cancelled_has_a_persistent_delivery_warning() {
    let n = node().await;
    assert_eq!(n.cli(&["config", "set", "sessions.max_concurrent", "1"]).await.code, 0);
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let mut m = Mcp::start(&n.home, &[], &[]).await;
    // B 先跑完一轮、闲下来；A 随后占着唯一的名额（等人批准）
    let b = m.ok("create_session", json!({ "agent": "mock", "prompt": "hello b" })).await;
    let bid = b["session_id"].as_str().unwrap().to_string();
    let a = m.ok("create_session", json!({ "agent": "mock", "prompt": "run permission now" })).await;
    assert_eq!(a["outcome"], "waiting_permission", "{a}");
    // 给 B 发消息：没有名额，B 排队；这个调用还在等的时候有人把队列清了
    let id = m.send_request("tools/call", json!({ "name": "send_message", "arguments": { "session": &bid, "message": "queued one", "timeout_seconds": 60 } })).await;
    wait_status(&n, &bid, "queued").await;
    assert_eq!(n.cli(&["cancel", &bid]).await.code, 0);
    let started = Instant::now();
    let r = m.response(id).await;
    assert!(started.elapsed() < Duration::from_secs(10), "reported soon after the cancel, not at the timeout");
    let text = r["result"]["content"][0]["text"].as_str().unwrap();
    let v: Value = serde_json::from_str(text).unwrap();
    assert_eq!(v["outcome"], "delivery_uncertain", "{v}");
    assert!(v.get("text").is_none(), "{v}");

    let history = n.cli(&["history", &bid, "--json"]).await.json_lines();
    let message = history
        .iter()
        .map(|row| &row["event"])
        .find(|event| event["type"] == "user_message" && event["content"] == "queued one")
        .expect("accepted message in history");
    let deliveries: Vec<_> = history
        .iter()
        .map(|row| &row["event"])
        .filter(|event| event["type"] == "message_delivery" && event["message_id"] == message["message_id"])
        .collect();
    assert_eq!(deliveries.len(), 1, "{history:?}");
    assert_eq!(deliveries[0]["state"], "uncertain");
    assert_eq!(m.close().await, 0);
    n.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sessions_in_a_dangerous_mode_cannot_be_driven_without_the_flag() {
    let n = node().await;
    // 带标志的 server 开一个危险模式的会话
    let mut dangerous = Mcp::start(&n.home, &["--allow-dangerous-modes"], &[]).await;
    let r = dangerous.ok("create_session", json!({ "agent": "mock", "prompt": "run it", "mode": "yolo" })).await;
    assert_eq!(r["outcome"], "completed", "{r}");
    let sid = r["session_id"].as_str().unwrap().to_string();
    assert_eq!(dangerous.close().await, 0);

    // 不带标志的 server：读、取消可以，发消息不行
    let mut m = Mcp::start(&n.home, &[], &[]).await;
    let (err, v, _) = m.call("send_message", json!({ "session": &sid, "message": "more", "wait": false })).await;
    assert!(err, "{v}");
    let msg = v.as_str().unwrap();
    assert!(msg.contains("dangerous") && msg.contains("--allow-dangerous-modes"), "{msg}");
    let rs = m.ok("read_session", json!({ "session": &sid })).await;
    assert_eq!(rs["session"]["mode"], "yolo");
    m.ok("cancel_turn", json!({ "session": &sid })).await;
    // 没有多出一条用户消息
    let users = rs["messages"].as_array().unwrap().iter().filter(|x| x["role"] == "user").count();
    let after = m.ok("read_session", json!({ "session": &sid })).await;
    assert_eq!(after["messages"].as_array().unwrap().iter().filter(|x| x["role"] == "user").count(), users);
    // 请求的模式不在清单里：创建被拒
    let (err, v, _) = m.call("create_session", json!({ "agent": "mock", "prompt": "x", "mode": "ghost" })).await;
    assert!(err && v.as_str().unwrap().contains("ghost"), "{v}");
    assert_eq!(m.close().await, 0);
    n.stop().await;
}

const WORKSPACE_WAIT: Duration = Duration::from_secs(15);

async fn workspace_rpc(
    td: &anycon_daemon::testutil::TestDaemon,
    client: &mut anycon_daemon::testutil::TestClient,
    method: &str,
    params: Value,
) -> Value {
    tokio::time::timeout(WORKSPACE_WAIT, client.call(td, method, params)).await.unwrap().unwrap()
}

#[cfg(unix)]
async fn start_workspace_fake_claude(
    script: &Path,
    socket: bool,
) -> (anycon_daemon::testutil::TestDaemon, anycon_daemon::testutil::TestClient, anycon_daemon::testutil::TestClient) {
    use anycon_daemon::testutil::TestDaemon;
    use anycon_protocol::{methods::*, AgentStatus, MirrorStatus};

    anycon_daemon::sys::set_anycon_executable_for_tests(env!("CARGO_BIN_EXE_anycon").into());
    let fake = Path::new(env!("CARGO_MANIFEST_DIR")).join("../adapters/tests/bin/fake-claude").canonicalize().unwrap();
    let decoy = script.with_file_name("wrong-turn.jsonl");
    std::fs::write(&decoy, "").unwrap();
    let td = TestDaemon::start_mock_with_env(
        &[
            ("agents.claude-code.enabled", "true"),
            ("agents.claude-code.command", &json!(format!("'{}'", fake.display())).to_string()),
            ("agents.claude-code.env.FAKE_CLAUDE_SCRIPT", &json!(decoy.to_str().unwrap()).to_string()),
        ],
        socket,
        vec![
            ("FAKE_CLAUDE_VERSION_TEXT".into(), "2.1.332 (Claude Code)".into()),
            ("FAKE_CLAUDE_SCRIPT".into(), script.to_str().unwrap().into()),
        ],
    )
    .await;
    let mut b = td.mirror_device_client("workspace-b", "B").await;
    let mut local = td.local_cli_client();
    workspace_rpc(&td, &mut local, MIRROR_SCOPE_SET, json!({"requester":"workspace-b","agents":["claude-code"]})).await;
    tokio::time::timeout(WORKSPACE_WAIT, async {
        loop {
            let status: MirrorStatus = b.call(&td, MIRROR_STATUS, json!({})).await.unwrap();
            if status.agents.iter().any(|a| a.status == AgentStatus::Ready) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("fake Claude is ready");
    (td, b, local)
}

#[cfg(unix)]
#[tokio::test]
async fn workspace_mcp_forwards_claude_calls_and_withdraws_on_cancel_and_disconnect() {
    use anycon_daemon::mirror::serve::workspace::{COMMAND, SOCKET_ENV, TOKEN_ENV};
    use anycon_daemon::testutil::TestClient;
    use anycon_protocol::{methods::*, ErrorCode, RpcNotification};

    async fn next(client: &mut TestClient, method: &str) -> RpcNotification {
        client.wait_notification(WORKSPACE_WAIT, |n| n.method == method).await.expect(method)
    }

    let fixture = tempfile::tempdir().unwrap();
    let script = fixture.path().join("turn.jsonl");
    std::fs::write(&script, concat!(
        r#"{"type":"system","subtype":"init","session_id":"11111111-2222-3333-4444-555555555555"}"#, "\n",
        r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"subagent","name":"Agent","input":{}}]}}"#, "\n",
        r#"{"type":"assistant","parent_tool_use_id":"subagent","message":{"content":[{"type":"tool_use","id":"workspace-read","name":"mcp__anycon_workspace__Read","input":{"file_path":"remote.txt"}}]}}"#, "\n",
        "__WORKSPACE_CALL__\n",
        r#"{"type":"result","subtype":"success","is_error":false,"usage":{}}"#, "\n"
    )).unwrap();
    let (mut td, mut b, mut local) = start_workspace_fake_claude(&script, true).await;

    let run = uuid::Uuid::new_v4().to_string();
    let spawn = json!({
        "run_id":run, "agent":"claude-code", "settings":{}, "context":{"environment":"remote"},
        "tools":[{"name":"Read","description":"remote read","input_schema":{"type":"object"},"read_only":true}]
    });
    assert_eq!(workspace_rpc(&td, &mut b, MIRROR_SPAWN, spawn).await, json!({"resumed":false}));
    let token = td.mirror_workspace_token(&run);
    assert_eq!(token.len(), 64);
    assert!(token.bytes().all(|byte| byte.is_ascii_hexdigit()));

    let help = anycon(&td.paths.home, &["--help"], None, &[]).await;
    assert_eq!(help.code, 0);
    assert!(!help.stdout.contains(COMMAND));

    let turn = json!({"type":"user","generation":uuid::Uuid::new_v4().to_string(),"sequence":1});
    workspace_rpc(
        &td,
        &mut b,
        MIRROR_SEND,
        json!({"run_id":run,"turn":turn,"message_id":"user-message","text":"read"}),
    )
    .await;
    // 拉起之后先报告交给 agent 的说明原文：固定的一段话，后面是项目节点给的环境
    let reported = next(&mut b, MIRROR_EVENT).await;
    let reported = &reported.params["event"]["event"];
    assert_eq!((&reported["type"], &reported["kind"]), (&json!("agent_input"), &json!("mirror_instructions")));
    let text = reported["text"].as_str().unwrap();
    assert!(text.starts_with("The project is on another machine.") && text.ends_with("\n\nremote"), "{text}");
    let event = next(&mut b, MIRROR_EVENT).await;
    assert_eq!(event.params["event"]["event"]["name"], "Agent");
    let call = next(&mut b, MIRROR_CALL).await;
    assert_eq!(call.params["tool_use_id"], "workspace-read");
    assert_eq!(call.params["parent_tool_use_id"], "subagent");
    assert_eq!(call.params["input"], json!({"file_path":"remote.txt"}));
    workspace_rpc(&td, &mut b, MIRROR_RESULT, json!({
        "run_id":run,"call_id":call.params["call_id"],"content":[{"type":"text","text":"remote data"}],"is_error":false
    })).await;
    let mut text = String::new();
    loop {
        let event = next(&mut b, MIRROR_EVENT).await.params["event"].clone();
        if event["type"] == "turn_done" {
            assert_eq!(event["reason"], "completed");
            assert_eq!(event["turn"], turn);
            break;
        }
        let event = &event["event"];
        assert!(!matches!(event["type"].as_str(), Some("tool_call" | "tool_result")));
        if let Some(delta) = event["text"].as_str() {
            text.push_str(delta);
        }
    }
    assert_eq!(text, "remote data");

    let socket = td.paths.sock();
    let mut server = Mcp::start_command(
        &td.paths.home,
        COMMAND,
        &[],
        &[(SOCKET_ENV, socket.to_str().unwrap()), (TOKEN_ENV, &token)],
    )
    .await;
    let tools = server.request("tools/list", json!({})).await;
    assert_eq!(
        tools["result"]["tools"],
        json!([{
            "name":"Read","description":"remote read","inputSchema":{"type":"object"},"annotations":{"readOnlyHint":true}
        }])
    );
    assert_eq!(server.request("resources/list", json!({})).await["error"]["code"], -32601);

    let args = json!({"name":"Read","arguments":{"file_path":"another.txt"}});
    let request = server.send_request("tools/call", args.clone()).await;
    let call = next(&mut b, MIRROR_CALL).await;
    workspace_rpc(
        &td,
        &mut b,
        MIRROR_RESULT,
        json!({
            "run_id":run,"call_id":call.params["call_id"],
            "content":[{"type":"image","mime":"image/png","data":"aW1hZ2U="}],"is_error":false
        }),
    )
    .await;
    let response = server.response(request).await;
    assert_eq!(
        response["result"],
        json!({"content":[{"type":"image","mimeType":"image/png","data":"aW1hZ2U="}],"isError":false})
    );

    let request = server.send_request("tools/call", args.clone()).await;
    let call = next(&mut b, MIRROR_CALL).await;
    server.notify("notifications/cancelled", json!({"requestId":request})).await;
    let cancelled = next(&mut b, MIRROR_CALL_CANCEL).await;
    assert_eq!(cancelled.params["call_id"], call.params["call_id"]);
    assert_eq!(server.request("ping", json!({})).await["result"], json!({}));

    server.send_request("tools/call", args).await;
    let call = next(&mut b, MIRROR_CALL).await;
    tokio::time::timeout(WORKSPACE_WAIT, server.child.kill()).await.unwrap().unwrap();
    assert_eq!(next(&mut b, MIRROR_CALL_CANCEL).await.params["call_id"], call.params["call_id"]);

    let mut invalid = Mcp::start_command(
        &td.paths.home,
        COMMAND,
        &[],
        &[(SOCKET_ENV, socket.to_str().unwrap()), (TOKEN_ENV, "wrong")],
    )
    .await;
    assert_eq!(invalid.request("tools/list", json!({})).await["error"]["code"], -32603);
    assert_eq!(invalid.close().await, 0);

    for candidate in ["wrong", &token] {
        if candidate == token {
            workspace_rpc(&td, &mut b, MIRROR_SHUTDOWN, json!({"run_id":run})).await;
        }
        for (method, mut params) in [
            (MIRROR_TOOL_LIST, json!({})),
            (MIRROR_TOOL_CALL, json!({"id":"1","tool":"Read","input":{}})),
            (MIRROR_TOOL_CANCEL, json!({"id":"1"})),
        ] {
            params["token"] = json!(candidate);
            let error = local.call::<Value>(&td, method, params).await.unwrap_err();
            assert_eq!(error.stable_code(), Some(ErrorCode::Forbidden));
            assert_eq!(error.data.unwrap().reason.as_deref(), Some("bad_token"));
        }
    }
    td.stop().await;
}

#[cfg(unix)]
#[tokio::test]
async fn workspace_run_removes_prompt_files_and_retires_tokens() {
    use anycon_protocol::methods::*;

    let fixture = tempfile::tempdir().unwrap();
    let script = fixture.path().join("turn.jsonl");
    std::fs::write(&script, "").unwrap();
    let (mut td, mut b, mut local) = start_workspace_fake_claude(&script, false).await;
    let run = uuid::Uuid::new_v4().to_string();
    let spawn = json!({
        "run_id":run, "agent":"claude-code", "settings":{}, "context":{"environment":"remote"}, "tools":[]
    });
    workspace_rpc(&td, &mut b, MIRROR_SPAWN, spawn.clone()).await;
    let run_dir = td.paths.mirror_dir().join("runs").join(&run);
    let only_prompt = || {
        let entries: Vec<_> = std::fs::read_dir(&run_dir).unwrap().map(|entry| entry.unwrap().path()).collect();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].extension().unwrap(), "md");
        entries[0].clone()
    };
    let first_prompt = only_prompt();
    workspace_rpc(&td, &mut b, MIRROR_SHUTDOWN, json!({"run_id":run})).await;
    assert!(!first_prompt.exists());
    assert!(std::fs::read_dir(&run_dir).unwrap().next().is_none());

    workspace_rpc(&td, &mut b, MIRROR_SPAWN, spawn.clone()).await;
    let before_replace = only_prompt();
    let before_replace_token = td.mirror_workspace_token(&run);
    let mut replacement = spawn.clone();
    replacement["context"]["environment"] = json!("replacement instructions");
    workspace_rpc(&td, &mut b, MIRROR_SPAWN, replacement).await;
    let after_replace = only_prompt();
    assert!(!before_replace.exists());
    assert!(std::fs::read_to_string(&after_replace).unwrap().contains("replacement instructions"));
    assert_ne!(before_replace_token, td.mirror_workspace_token(&run));
    let error = local.call::<Value>(&td, MIRROR_TOOL_LIST, json!({"token":before_replace_token})).await.unwrap_err();
    assert_eq!(error.data.unwrap().reason.as_deref(), Some("bad_token"));
    workspace_rpc(&td, &mut b, MIRROR_FORGET, json!({"run_id":run})).await;
    assert!(!run_dir.exists());

    workspace_rpc(&td, &mut b, MIRROR_SPAWN, spawn).await;
    let revoke_token = td.mirror_workspace_token(&run);
    assert!(only_prompt().exists());
    workspace_rpc(&td, &mut local, NODE_REVOKE_DEVICE, json!({"device_id":"workspace-b"})).await;
    assert!(!run_dir.exists());
    let error = local.call::<Value>(&td, MIRROR_TOOL_LIST, json!({"token":revoke_token})).await.unwrap_err();
    assert_eq!(error.data.unwrap().reason.as_deref(), Some("bad_token"));
    td.stop().await;
}

#[tokio::test]
async fn real_claude_reads_a_remote_file_through_the_anycon_workspace_server() {
    use anycon_daemon::testutil::TestDaemon;
    use anycon_protocol::{methods::*, AgentStatus, MirrorStatus};

    if std::env::var("ANYCON_REAL_AGENT_TESTS").as_deref() != Ok("1") {
        return;
    }
    if !Path::new(BIN).is_file() {
        eprintln!("Skipping real workspace MCP test: CARGO_BIN_EXE_anycon is missing");
        return;
    }
    anycon_daemon::sys::set_anycon_executable_for_tests(BIN.into());

    // 这里使用已登录的 CLI。测试用 B 通过镜像 RPC 回应真实 workspace-mcp 进程。
    const WAIT: Duration = Duration::from_secs(120);
    let mut td = TestDaemon::start_mock(&[("agents.claude-code.enabled", "true")], true).await;
    let mut source_owner = td.local_cli_client();
    let mut remote = td.mirror_device_client("real-workspace-b", "B").await;
    tokio::time::timeout(WAIT, async {
        source_owner
            .call::<Value>(&td, MIRROR_SCOPE_SET, json!({"requester":"real-workspace-b","agents":["claude-code"]}))
            .await
            .unwrap();
        loop {
            let status: MirrorStatus = remote.call(&td, MIRROR_STATUS, json!({})).await.unwrap();
            if status.agents.iter().any(|agent| agent.id == "claude-code" && agent.status == AgentStatus::Ready) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let id = uuid::Uuid::new_v4().to_string();
        remote.call::<Value>(&td, MIRROR_SPAWN, json!({
            "run_id": id, "agent": "claude-code", "settings": {"model":"haiku"},
            "context": {"environment":"Use the remote Read tool for files."},
            "tools": [{"name":"Read", "description":"Read a remote file", "read_only":true,
                "input_schema":{"type":"object","required":["file_path"],"properties":{"file_path":{"type":"string"}}}}]
        })).await.unwrap();
        remote
            .call::<Value>(
                &td,
                MIRROR_SEND,
                json!({
                    "run_id": id,
                    "turn": {"type":"user","generation":uuid::Uuid::new_v4().to_string(),"sequence":1},
                    "message_id": "read",
                    "text": "Call the workspace Read tool once on remote.txt and repeat its exact contents."
                }),
            )
            .await
            .unwrap();

        let notice =
            remote.wait_notification(WAIT, |notice| notice.method == MIRROR_CALL).await.expect("real MCP tool call");
        assert_eq!(notice.params["tool"], "Read");
        assert_eq!(notice.params["input"], json!({"file_path":"remote.txt"}));
        let contents = format!("remote-{}", uuid::Uuid::new_v4());
        remote
            .call::<Value>(
                &td,
                MIRROR_RESULT,
                json!({
                    "run_id":id, "call_id":notice.params["call_id"],
                    "content":[{"type":"text","text":contents}], "is_error":false
                }),
            )
            .await
            .unwrap();
        let mut answer = String::new();
        loop {
            let notice = remote
                .wait_notification(WAIT, |notice| matches!(notice.method.as_str(), MIRROR_CALL | MIRROR_EVENT))
                .await
                .expect("Claude turn event");
            assert_eq!(notice.method, MIRROR_EVENT, "Claude repeated the remote read");
            let event = &notice.params["event"];
            if event["type"] == "turn_done" {
                assert_eq!(event["reason"], "completed");
                break;
            }
            if let Some(text) = event["event"]["text"].as_str() {
                answer.push_str(text);
            }
        }
        assert!(answer.contains(&contents));
        remote.call::<Value>(&td, MIRROR_FORGET, json!({"run_id":id})).await.unwrap();
    })
    .await
    .expect("logged-in Claude and anycon workspace MCP should complete the remote read");
    td.stop().await;
}

fn fake_codex_path() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../adapters/tests/bin/fake-codex").canonicalize().unwrap()
}

async fn start_workspace_codex(
    command: &Path,
    user_home: &Path,
    socket: bool,
    mut env: Vec<(String, String)>,
) -> (anycon_daemon::testutil::TestDaemon, anycon_daemon::testutil::TestClient, anycon_daemon::testutil::TestClient) {
    use anycon_daemon::testutil::TestDaemon;
    use anycon_protocol::{methods::*, AgentStatus, MirrorStatus};

    anycon_daemon::sys::set_anycon_executable_for_tests(env!("CARGO_BIN_EXE_anycon").into());
    env.push(("FAKE_CODEX_VERSION_TEXT".into(), "codex-cli 0.171.0".into()));
    let fake = command == fake_codex_path();
    let mut overrides = vec![("agents.codex.enabled", "true")];
    if fake {
        overrides.extend([
            ("agents.codex.env.HTTPS_PROXY", "\"http://unused.invalid\""),
            ("agents.codex.env.SSL_CERT_FILE", "\"/unused/cert.pem\""),
            ("agents.codex.env.OPENAI_API_KEY", "\"fake-openai\""),
            ("agents.codex.env.AZURE_OPENAI_API_KEY", "\"fake-azure\""),
            ("agents.codex.env.CODEX_API_KEY", "\"fake-codex\""),
        ]);
    }
    let mut command_quoted = String::from("'");
    command_quoted.push_str(&command.to_str().unwrap().replace('\'', "'\\''"));
    command_quoted.push('\'');
    let command = json!(command_quoted).to_string();
    let home = json!(user_home).to_string();
    overrides.extend([
        ("agents.codex.command", command.as_str()),
        ("agents.codex.env.CODEX_HOME", home.as_str()),
        ("agents.codex.env.CODEX_TEST_EXTRA", "\"ignored-config-env\""),
    ]);
    let td = TestDaemon::start_mock_with_env(&overrides, socket, env).await;
    let mut b = td.mirror_device_client("codex-workspace-b", "B").await;
    let mut local = td.local_cli_client();
    workspace_rpc(&td, &mut local, MIRROR_SCOPE_SET, json!({"requester":"codex-workspace-b","agents":["codex"]})).await;
    tokio::time::timeout(WORKSPACE_WAIT, async {
        loop {
            let status: MirrorStatus = b.call(&td, MIRROR_STATUS, json!({})).await.unwrap();
            if status.agents.iter().any(|agent| agent.id == "codex" && agent.status == AgentStatus::Ready) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("Codex is ready");
    (td, b, local)
}

fn codex_workspace_spawn(run: &str) -> Value {
    json!({
        "run_id":run, "agent":"codex", "settings":{"model":"gpt-6-sol","thinking":"low"},
        "context":{"environment":"Tools operate on a remote POSIX workspace."},
        "tools":[{"name":"Read","description":"Read a remote file","read_only":true,
            "input_schema":{"type":"object","required":["file_path"],"properties":{"file_path":{"type":"string"}}}}]
    })
}

async fn codex_workspace_read(
    td: &anycon_daemon::testutil::TestDaemon,
    remote: &mut anycon_daemon::testutil::TestClient,
    wait: Duration,
) -> String {
    use anycon_protocol::methods::*;

    let id = uuid::Uuid::new_v4().to_string();
    assert_eq!(workspace_rpc(td, remote, MIRROR_SPAWN, codex_workspace_spawn(&id)).await, json!({"resumed":false}));
    let turn = json!({"type":"user","generation":uuid::Uuid::new_v4().to_string(),"sequence":1});
    workspace_rpc(
        td,
        remote,
        MIRROR_SEND,
        json!({
            "run_id":id, "turn":turn, "message_id":"remote-read",
            "text":"Call the workspace Read tool once on remote.txt. Reply with the exact file contents."
        }),
    )
    .await;
    let call = remote.wait_notification(wait, |notice| notice.method == MIRROR_CALL).await.expect("workspace MCP call");
    assert_eq!(call.params["run_id"], id);
    assert_eq!(call.params["tool"], "Read");
    // 这里查的是调用有没有原样经 server、daemon 到 B。真实的模型有时把参数名写成 `path`
    //（实测 gpt-6-sol 出现过）；参数对不对由 B 的工具门校验，不在这条测试里。
    let input = &call.params["input"];
    assert!(input == &json!({"file_path":"remote.txt"}) || input == &json!({"path":"remote.txt"}), "{input}");
    assert!(call.params.get("parent_tool_use_id").is_none());
    let tool_use_id = call.params["tool_use_id"].as_str().expect("Codex _meta.callId").to_owned();
    let contents = format!("remote-{}", uuid::Uuid::new_v4());
    workspace_rpc(
        td,
        remote,
        MIRROR_RESULT,
        json!({
            "run_id":id, "call_id":call.params["call_id"], "content":[{"type":"text","text":contents}],"is_error":false
        }),
    )
    .await;
    let answer = tokio::time::timeout(wait, async {
        let mut answer = String::new();
        loop {
            let notice = remote
                .wait_notification(wait, |notice| matches!(notice.method.as_str(), MIRROR_CALL | MIRROR_EVENT))
                .await
                .expect("Codex turn notification");
            assert_eq!(notice.method, MIRROR_EVENT, "only one workspace call expected");
            let event = &notice.params["event"];
            assert_ne!(event["type"], "permission", "{event}");
            let session = &event["event"];
            assert_ne!(session["id"], tool_use_id, "workspace events are generated by B");
            if event["type"] == "turn_done" {
                assert_eq!(event["reason"], "completed");
                assert_eq!(event["turn"], turn);
                return answer;
            }
            if session["type"] == "text_delta" {
                answer.push_str(session["text"].as_str().unwrap());
            }
        }
    })
    .await
    .expect("Codex turn completed");
    assert!(answer.contains(&contents), "{answer}");
    workspace_rpc(td, remote, MIRROR_FORGET, json!({"run_id":id})).await;
    tool_use_id
}

#[cfg(unix)]
#[tokio::test]
async fn fake_codex_reads_through_the_anycon_workspace_server() {
    let dir = tempfile::tempdir().unwrap();
    let script = dir.path().join("turn.jsonl");
    std::fs::write(&script, concat!(
        "{\"_workspace_read\":true}\n",
        "{\"method\":\"turn/completed\",\"params\":{\"threadId\":\"FIXTURE_THREAD\",\"turn\":{\"id\":\"FIXTURE_TURN\",\"items\":[],\"status\":\"completed\"}}}\n"
    )).unwrap();
    let (mut td, mut remote, _) = start_workspace_codex(
        &fake_codex_path(),
        dir.path(),
        true,
        vec![("FAKE_CODEX_SCRIPT".into(), script.to_str().unwrap().into())],
    )
    .await;
    assert_eq!(codex_workspace_read(&td, &mut remote, WORKSPACE_WAIT).await, "exec-workspace-read");
    td.stop().await;
}

#[cfg(unix)]
#[tokio::test]
async fn mirror_codex_spawn_reports_invalid_model_and_thinking_settings() {
    use anycon_protocol::{methods::MIRROR_SPAWN, ErrorCode};

    let user = tempfile::tempdir().unwrap();
    let (mut td, mut b, _) = start_workspace_codex(&fake_codex_path(), user.path(), false, vec![]).await;
    let id = uuid::Uuid::new_v4().to_string();
    for (settings, field, reason) in [
        (json!({"model":"unknown-model"}), "model", "unknown model unknown-model"),
        (json!({"model":"gpt-6-sol","thinking":"unsupported"}), "thinking", "unsupported not supported by gpt-6-sol"),
    ] {
        let mut params = codex_workspace_spawn(&id);
        params["settings"] = settings;
        let error = b.call::<Value>(&td, MIRROR_SPAWN, params).await.unwrap_err();
        assert_eq!(error.stable_code(), Some(ErrorCode::InvalidSettings));
        let data = error.data.unwrap();
        assert_eq!(data.field.as_deref(), Some(field));
        assert_eq!(data.reason.as_deref(), Some(reason));
        assert!(!td.paths.mirror_dir().join("runs").join(&id).exists());
    }
    td.stop().await;
}

#[cfg(unix)]
#[tokio::test]
async fn codex_workspace_home_survives_shutdown_and_is_removed_on_forget_eviction_and_revocation() {
    use anycon_daemon::testutil::MirrorLimits;
    use anycon_protocol::methods::*;

    let user = tempfile::tempdir().unwrap();
    let auth = user.path().join("auth.json");
    std::fs::write(&auth, "fake user credentials").unwrap();
    let log = user.path().join("codex.jsonl");
    let (mut td, mut b, mut local) = start_workspace_codex(
        &fake_codex_path(),
        user.path(),
        false,
        vec![("FAKE_CODEX_LOG".into(), log.to_str().unwrap().into()), ("ANYCON_TEST_VAR".into(), "daemon".into())],
    )
    .await;
    td.set_mirror_limits(MirrorLimits { stored_runs: 1, ..Default::default() });
    let id = uuid::Uuid::new_v4().to_string();
    let next = uuid::Uuid::new_v4().to_string();
    let run = |id: &str| td.paths.mirror_dir().join("runs").join(id);
    let assert_cleaned = |id: &str| {
        assert!(!run(id).exists());
        assert_eq!(std::fs::read_to_string(&auth).unwrap(), "fake user credentials");
    };

    workspace_rpc(&td, &mut b, MIRROR_SPAWN, codex_workspace_spawn(&id)).await;
    let home = run(&id).join("codex-home");
    assert_eq!(std::fs::read_link(home.join("auth.json")).unwrap(), auth);
    // 嵌套的符号链接随私有目录一起移除，链接的目标应保留。
    let outside = user.path().join("outside");
    std::fs::create_dir(&outside).unwrap();
    std::fs::write(outside.join("keep"), "outside").unwrap();
    std::os::unix::fs::symlink(&outside, home.join("its-own-symlink")).unwrap();
    let env = std::fs::read_to_string(&log)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .find(|entry| entry["env"]["CODEX_HOME"] == home.to_str().unwrap())
        .expect("mirror app-server environment");
    assert_eq!(env["env"]["ANYCON_TEST_VAR"], "daemon");
    assert_eq!(env["env"]["HTTPS_PROXY"], "http://unused.invalid");
    assert_eq!(env["env"]["SSL_CERT_FILE"], "/unused/cert.pem");
    assert_eq!(env["env"]["OPENAI_API_KEY"], "fake-openai");
    assert_eq!(env["env"]["AZURE_OPENAI_API_KEY"], "fake-azure");
    assert_eq!(env["env"]["CODEX_API_KEY"], "fake-codex");
    assert!(env["env"].get("CODEX_TEST_EXTRA").is_none());
    workspace_rpc(&td, &mut b, MIRROR_SHUTDOWN, json!({"run_id":id})).await;
    assert!(home.is_dir() && home.join("auth.json").exists());
    workspace_rpc(&td, &mut b, MIRROR_FORGET, json!({"run_id":id})).await;
    assert_cleaned(&id);
    assert!(outside.join("keep").is_file());

    workspace_rpc(&td, &mut b, MIRROR_SPAWN, codex_workspace_spawn(&id)).await;
    workspace_rpc(&td, &mut b, MIRROR_SHUTDOWN, json!({"run_id":id})).await;
    assert!(home.is_dir());
    workspace_rpc(&td, &mut b, MIRROR_SPAWN, codex_workspace_spawn(&next)).await;
    assert_cleaned(&id);
    assert!(run(&next).join("codex-home").is_dir());
    workspace_rpc(&td, &mut local, NODE_REVOKE_DEVICE, json!({"device_id":"codex-workspace-b"})).await;
    assert_cleaned(&next);
    td.stop().await;
}

#[tokio::test]
async fn real_codex_reads_a_remote_file_through_the_anycon_workspace_server() {
    if std::env::var("ANYCON_REAL_AGENT_TESTS").as_deref() != Ok("1") {
        return;
    }

    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("check-auth.json");
    let link = dir.path().join("check-symlink");
    std::fs::write(&target, "{}").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&target, &link).expect("real Codex workspace tests require symlinks");
    #[cfg(windows)]
    std::os::windows::fs::symlink_file(&target, &link).expect("real Codex workspace tests require symlink privileges");

    // 探测走假进程。真实 Codex 只在 adapter 已切换到镜像目录时启动。
    #[cfg(unix)]
    let wrapper = {
        use std::os::unix::fs::PermissionsExt;
        let wrapper = dir.path().join("isolated-codex");
        std::fs::write(
            &wrapper,
            concat!(
                "#!/bin/sh\n",
                "case \"$CODEX_HOME\" in\n",
                "  */mirror/runs/*/codex-home)\n",
                "    auth=$CODEX_HOME/auth.json\n",
                "    if [ -e \"$auth\" ] && [ ! -L \"$auth\" ]; then exit 1; fi\n",
                "    exec codex \"$@\" ;;\n",
                "  *) exec \"$ANYCON_TEST_FAKE_CODEX\" \"$@\" ;;\n",
                "esac\n"
            ),
        )
        .unwrap();
        std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o700)).unwrap();
        wrapper
    };
    #[cfg(windows)]
    let wrapper = {
        let driver = Path::new(env!("CARGO_MANIFEST_DIR")).join("../adapters/tests/bin/real-workspace-driver.py");
        let wrapper = dir.path().join("isolated-codex.cmd");
        std::fs::write(&wrapper, format!("@echo off\r\npython \"{}\" codex-daemon %*\r\n", driver.display())).unwrap();
        wrapper
    };
    let user_home = std::env::var_os("CODEX_HOME")
        .filter(|path| !path.is_empty())
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::env::home_dir().expect("home directory").join(".codex"));
    let (mut td, mut remote, _) = start_workspace_codex(
        &wrapper,
        &user_home,
        true,
        vec![("ANYCON_TEST_FAKE_CODEX".into(), fake_codex_path().to_str().unwrap().into())],
    )
    .await;
    let id = codex_workspace_read(&td, &mut remote, Duration::from_secs(120)).await;
    assert!(id.starts_with("exec-"), "{id}");
    td.stop().await;
}
