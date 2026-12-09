//! 原生会话发现的线路测试：验证请求、分页和查询进程退出。

#![cfg(unix)]

use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use anycon_adapters::{acp::AcpAdapter, CodexAdapter};
use anycon_agent_api::{Adapter, AdapterConfig, AdapterError, NativeSessionListRequest};
use anycon_protocol::{AgentCapabilities, AgentInfo, AgentStatus};
use serde_json::{json, Value};
use tempfile::TempDir;

fn request(tmp: &TempDir, kind: &str, hang: bool) -> NativeSessionListRequest {
    let root = dunce::canonicalize(tmp.path()).unwrap();
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/bin/native-list-agent.py");
    let command = shell_words::join(["python3", script.to_str().unwrap(), kind]);
    let env = Arc::new(HashMap::from([
        ("HOME".into(), root.to_string_lossy().into_owned()),
        ("CODEX_HOME".into(), root.join("codex").to_string_lossy().into_owned()),
        ("CLAUDE_CONFIG_DIR".into(), root.join("claude").to_string_lossy().into_owned()),
        ("ANYCON_HOME".into(), root.join("anycon").to_string_lossy().into_owned()),
        ("PATH".into(), std::env::var("PATH").unwrap()),
        ("NATIVE_LIST_LOG".into(), root.join("requests").to_string_lossy().into_owned()),
        ("NATIVE_LIST_HANG".into(), if hang { "1" } else { "0" }.into()),
    ]));
    let cwd = root.join("project");
    fs::create_dir(&cwd).unwrap();
    fs::create_dir_all(cwd.join(".anycon/worktrees/test")).unwrap();
    NativeSessionListRequest {
        cwd,
        cursor: None,
        limit: 1,
        config: AdapterConfig { command: Some(command), enabled: true, ..Default::default() },
        env,
        agent_info: Arc::new(AgentInfo {
            host: None,
            id: kind.into(),
            label: kind.into(),
            driver: kind.into(),
            status: AgentStatus::Ready,
            enabled: true,
            version: None,
            path: None,
            issue: None,
            models: vec![],
            commands: Vec::new(),
            allow_custom_model: false,
            modes: vec![],
            options: vec![],
            capabilities: AgentCapabilities::default(),
            probed_at_ms: 0,
        }),
        timeout: Duration::from_secs(if hang { 2 } else { 8 }),
    }
}

fn requests(tmp: &TempDir) -> Vec<Value> {
    fs::read_to_string(tmp.path().join("requests")).unwrap().lines().map(|s| serde_json::from_str(s).unwrap()).collect()
}

fn assert_processes_exited(rows: &[Value]) {
    use nix::{errno::Errno, sys::signal::kill, unistd::Pid};
    for row in rows {
        let pid = Pid::from_raw(row["pid"].as_i64().unwrap() as i32);
        assert_eq!(kill(pid, None), Err(Errno::ESRCH), "query process survived");
    }
}

#[tokio::test]
async fn codex_passes_server_cursor_and_filters_to_project_and_interactive_sources() {
    let tmp = tempfile::tempdir().unwrap();
    let mut req = request(&tmp, "codex", false);
    let adapter = CodexAdapter::new();
    let p = adapter.list_native_sessions(req.clone()).await.unwrap();
    assert_eq!(p.sessions.len(), 1);
    assert_eq!(p.sessions[0].agent_session_id, "newer");
    assert_eq!(p.sessions[0].updated_ms, 9000);
    assert_eq!(p.sessions[0].created_ms, Some(7000));
    assert_eq!(p.sessions[0].preview.as_ref().unwrap().len(), 200);
    assert_eq!(p.next_cursor.as_deref(), Some("codex-next"));
    req.cursor = p.next_cursor;
    let p = adapter.list_native_sessions(req.clone()).await.unwrap();
    assert_eq!(p.sessions[0].agent_session_id, "older");
    assert!(p.next_cursor.is_none());
    let rows = requests(&tmp);
    let lists: Vec<_> = rows.iter().filter(|v| v["method"] == "thread/list").collect();
    assert_eq!(lists[0]["params"]["cwd"], json!(req.cwd));
    assert_eq!(lists[0]["params"]["sourceKinds"], json!(["cli", "vscode", "appServer"]));
    assert_eq!(lists[0]["params"]["archived"], false);
    assert_eq!(lists[0]["params"]["limit"], 1);
    assert_eq!(lists[0]["params"]["sortKey"], "updated_at");
    assert!(lists[0]["params"]["cursor"].is_null());
    assert_eq!(lists[1]["params"]["cursor"], "codex-next");
    assert_ne!(lists[0]["pid"], lists[1]["pid"]);
    assert_processes_exited(&rows);
}

#[tokio::test]
async fn codex_verifies_a_single_id_in_one_filtered_request() {
    let tmp = tempfile::tempdir().unwrap();
    let req = request(&tmp, "codex", false);
    let adapter = CodexAdapter::new();
    assert!(adapter.has_native_session(req.clone(), "older").await.unwrap());
    assert!(!adapter.has_native_session(req.clone(), "missing").await.unwrap());
    assert!(matches!(adapter.has_native_session(req.clone(), "ignored-filter").await, Err(AdapterError::Protocol(_))));
    let rows = requests(&tmp);
    let lists: Vec<_> = rows.iter().filter(|r| r["method"] == "thread/list").collect();
    assert_eq!(lists.len(), 3);
    for (r, id) in lists.into_iter().zip(["older", "missing", "ignored-filter"]) {
        let p = &r["params"];
        assert_eq!(p["includedThreadIds"], json!([id]));
        assert_eq!(p["cwd"], json!(req.cwd));
        assert_eq!(p["sourceKinds"], json!(["cli", "vscode", "appServer"]));
        assert_eq!(p["archived"], false);
        assert!(p["cursor"].is_null());
    }
    assert_processes_exited(&rows);
}

#[tokio::test]
async fn acp_uses_a_keyset_inside_agent_pages_then_passes_the_upstream_cursor() {
    let tmp = tempfile::tempdir().unwrap();
    let mut req = request(&tmp, "acp", false);
    let adapter = AcpAdapter::new("test-native");
    let p = adapter.list_native_sessions(req.clone()).await.unwrap();
    assert_eq!(p.sessions.len(), 1);
    assert_eq!(p.sessions[0].agent_session_id, "newer");
    assert_eq!(p.sessions[0].updated_ms, 1_767_312_061_250);
    assert!(p.sessions[0].preview.is_none());
    req.cursor = p.next_cursor;
    let p = adapter.list_native_sessions(req.clone()).await.unwrap();
    assert_eq!(p.sessions[0].agent_session_id, "next-tie");
    req.cursor = p.next_cursor;
    let p = adapter.list_native_sessions(req.clone()).await.unwrap();
    assert_eq!(p.sessions[0].agent_session_id, "older");
    req.cursor = p.next_cursor;
    let p = adapter.list_native_sessions(req.clone()).await.unwrap();
    assert_eq!(p.sessions[0].agent_session_id, "unknown");
    assert_eq!(p.sessions[0].updated_ms, 0);
    assert!(p.next_cursor.is_none());
    let rows = requests(&tmp);
    let lists: Vec<_> = rows.iter().filter(|v| v["method"] == "session/list").collect();
    assert!(lists.iter().all(|v| v["params"]["cwd"] == json!(req.cwd)));
    assert_eq!(lists.len(), 4);
    assert!(lists[..3].iter().all(|r| r["params"]["cursor"].is_null()));
    assert_eq!(lists[3]["params"]["cursor"], "acp-next");
    assert_processes_exited(&rows);
}

#[tokio::test]
async fn both_listing_processes_are_reaped_when_the_request_times_out() {
    for (kind, adapter) in [
        ("codex", Box::new(CodexAdapter::new()) as Box<dyn Adapter>),
        ("acp", Box::new(AcpAdapter::new("test-native"))),
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let req = request(&tmp, kind, true);
        let result = tokio::time::timeout(Duration::from_secs(12), adapter.list_native_sessions(req))
            .await
            .expect("bounded even with shutdown");
        assert!(matches!(result, Err(AdapterError::Protocol(e)) if e.contains("timed out")), "{kind}");
        let rows = requests(&tmp);
        assert!(rows.iter().any(|r| r["method"].as_str().unwrap().ends_with("/list")));
        assert_processes_exited(&rows);
    }
}
