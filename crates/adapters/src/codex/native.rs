//! 列出 Codex 本机的交互会话。查询进程不打开任何 thread。

use std::sync::Arc;
use std::time::Duration;

use anycon_agent_api::{AdapterError, NativeSessionListRequest, Result};
use anycon_protocol::{NativeSession, SessionImportListResult};
use serde_json::{json, Value};
use tokio::time::Instant;

use super::probe::initialize_params;
use super::process;
use super::rpc::{classify, Incoming, RpcClient, RpcError, RpcFailure, METHOD_NOT_FOUND};
use crate::common::native::{excerpt, same_cwd, sort};
use crate::common::{neutral_cwd, JsonlChild, ShutdownTimings, SpawnSpec, DEFAULT_MAX_LINE_BYTES};

const SOURCES: [&str; 3] = ["cli", "vscode", "appServer"];

pub(super) async fn has_session(mut req: NativeSessionListRequest, id: &str) -> Result<bool> {
    req.cursor = None;
    let page = list(req, Some(id.to_owned())).await?;
    if page.sessions.iter().any(|s| s.agent_session_id == id) {
        return Ok(true);
    }
    // 旧 app-server 可能忽略筛选字段；拿到未读完的列表时不能断言不存在。
    if page.next_cursor.is_some() {
        return Err(AdapterError::Protocol("Codex did not finish verifying the native thread".into()));
    }
    Ok(false)
}

pub(super) async fn list(req: NativeSessionListRequest, id: Option<String>) -> Result<SessionImportListResult> {
    let (program, mut args) = process::resolve_program(&req.config, req.agent_info.path.as_deref(), &req.env)?;
    args.extend(process::app_server_args());
    let spec = SpawnSpec {
        program,
        args,
        cwd: neutral_cwd(),
        env: (*req.env).clone(),
        max_line_bytes: DEFAULT_MAX_LINE_BYTES,
    };
    // 即使调用方取消，也把查询进程关掉并等待它退出。
    tokio::spawn(query(spec, req, id))
        .await
        .map_err(|_| AdapterError::Protocol("Codex native session query failed".into()))?
}

async fn query(spec: SpawnSpec, req: NativeSessionListRequest, id: Option<String>) -> Result<SessionImportListResult> {
    let deadline = Instant::now() + req.timeout;
    let (child, mut lines) = JsonlChild::spawn(&spec)?;
    let child = Arc::new(child);
    let rpc = Arc::new(RpcClient::new(child.clone()));
    let reader = tokio::spawn({
        let rpc = rpc.clone();
        async move {
            while let Some(line) = lines.recv().await {
                match classify(&line) {
                    Some(Incoming::Response { id, result }) => rpc.resolve(id, result),
                    Some(Incoming::Request { id, .. }) => {
                        rpc.reply_error(&id, &RpcError::new(METHOD_NOT_FOUND, "unsupported by native session listing"));
                    }
                    _ => {}
                }
            }
            rpc.close();
        }
    });
    let result = async {
        let remaining = || deadline.saturating_duration_since(Instant::now());
        rpc.request("initialize", initialize_params(), remaining())
            .await
            .map_err(|e| request_error("initialize", e))?;
        rpc.notify("initialized");
        let cwd = req.cwd.to_str().ok_or_else(|| AdapterError::Protocol("project path is not UTF-8".into()))?;
        let mut params = json!({
            "cwd": cwd,
            "sourceKinds": SOURCES,
            "archived": false,
            "cursor": req.cursor,
            "limit": req.limit,
            "sortKey": "updated_at",
            "sortDirection": "desc",
            "modelProviders": [],
        });
        if let Some(id) = id {
            params["includedThreadIds"] = json!([id]);
        }
        let value =
            rpc.request("thread/list", params, remaining()).await.map_err(|e| request_error("thread/list", e))?;
        let data = value["data"]
            .as_array()
            .ok_or_else(|| AdapterError::Protocol("Codex thread/list response has no data".into()))?;
        let mut sessions: Vec<_> = data.iter().filter_map(|v| parse_session(v, &req.cwd)).collect();
        sort(&mut sessions);
        let next_cursor = value["nextCursor"].as_str().filter(|c| !c.is_empty()).map(str::to_owned);
        Ok(SessionImportListResult { sessions, next_cursor })
    }
    .await;
    child
        .shutdown(ShutdownTimings { after_stdin_close: Duration::from_millis(300), grace: Duration::from_secs(1) })
        .await;
    reader.abort();
    result
}

fn request_error(method: &str, error: RpcFailure) -> AdapterError {
    // RPC 错误可能带会话内容，不转发 agent 的文字。
    match error {
        RpcFailure::Rpc(e) if method == "thread/list" && e.code == METHOD_NOT_FOUND => {
            AdapterError::Unsupported("Codex thread/list".into())
        }
        RpcFailure::Timeout => AdapterError::Protocol(format!("Codex {method} timed out")),
        _ => AdapterError::Protocol(format!("Codex {method} failed")),
    }
}

fn parse_session(v: &Value, cwd: &std::path::Path) -> Option<NativeSession> {
    let id = v["id"].as_str()?;
    if !SOURCES.contains(&v["source"].as_str()?)
        || v["ephemeral"].as_bool() == Some(true)
        || v["archived"].as_bool() == Some(true)
        || !same_cwd(v["cwd"].as_str()?, cwd)
        || super::native_resume(id).is_err()
    {
        return None;
    }
    let millis = |v: &Value| v.as_u64().and_then(|secs| secs.checked_mul(1000));
    Some(NativeSession {
        agent_session_id: id.into(),
        title: v["name"].as_str().and_then(excerpt),
        preview: v["preview"].as_str().and_then(excerpt),
        updated_ms: millis(&v["updatedAt"]).unwrap_or_default(),
        created_ms: millis(&v["createdAt"]),
        imported_session_id: None,
    })
}
