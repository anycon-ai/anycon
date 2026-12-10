//! 调 ACP 稳定的 session/list 并按更新时间分页。

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use anycon_agent_api::{AdapterError, NativeSessionListRequest, Result};
use anycon_protocol::{NativeSession, SessionImportListResult};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use time::format_description::well_known::Rfc3339;
use time::OffsetDateTime;
use tokio::time::Instant;

use super::conn::{Connection, LaunchSpec, Timings};
use super::rpc::{RpcFailure, METHOD_NOT_FOUND};
use crate::common::native::{cursor_error, excerpt, same_cwd, SessionKey};
use crate::common::ShutdownTimings;

#[derive(Default, Serialize, Deserialize)]
struct Cursor {
    /// 当前页请求使用的上游游标。
    upstream: Option<String>,
    /// 上游没有页大小参数；过大的一页由 anycon 在本页内按键续读。
    after: Option<SessionKey>,
}

pub(super) async fn list(
    req: NativeSessionListRequest,
    launch: LaunchSpec,
    label: String,
    timings: Timings,
) -> Result<SessionImportListResult> {
    let cursor =
        req.cursor.as_deref().map(serde_json::from_str).transpose().map_err(|_| cursor_error())?.unwrap_or_default();
    // 查询用独立的进程，没有会话挂载。调用方取消时，由任务完成有界的清理。
    tokio::spawn(async move {
        let deadline = Instant::now() + req.timeout;
        let timings = Timings { handshake: timings.handshake.min(req.timeout), ..timings };
        let conn = Connection::start(&launch, &label, String::new(), &timings, None)
            .await
            .map_err(|_| AdapterError::Protocol("ACP session list could not initialize the agent".into()))?;
        let result = fetch_page(&req, &conn, cursor, deadline).await;
        conn.shutdown(ShutdownTimings { after_stdin_close: Duration::from_millis(300), grace: Duration::from_secs(1) })
            .await;
        result
    })
    .await
    .map_err(|_| AdapterError::Protocol("ACP native session query failed".into()))?
}

async fn fetch_page(
    req: &NativeSessionListRequest,
    conn: &Arc<Connection>,
    cursor: Cursor,
    deadline: Instant,
) -> Result<SessionImportListResult> {
    if !conn.init.agent_capabilities.can_import() {
        return Err(AdapterError::Unsupported(
            "ACP session/list and session/resume or session/load are required".into(),
        ));
    }
    let cwd = req.cwd.to_str().ok_or_else(|| AdapterError::Protocol("project path is not UTF-8".into()))?;
    let remaining = deadline.saturating_duration_since(Instant::now());
    let value = conn
        .request("session/list", json!({ "cwd": cwd, "cursor": cursor.upstream }), remaining)
        .await
        .map_err(|e| match e {
            RpcFailure::Rpc(e) if e.code == METHOD_NOT_FOUND => AdapterError::Unsupported("ACP session/list".into()),
            RpcFailure::Timeout => AdapterError::Protocol("ACP session/list timed out".into()),
            _ => AdapterError::Protocol("ACP session/list failed".into()),
        })?;
    let data = value["sessions"]
        .as_array()
        .ok_or_else(|| AdapterError::Protocol("ACP session/list response has no sessions".into()))?;
    let mut sessions = Vec::new();
    for v in data {
        if Instant::now() >= deadline {
            return Err(AdapterError::Protocol("ACP session/list timed out".into()));
        }
        if let Some(session) = parse_session(v, &req.cwd) {
            if cursor.after.as_ref().is_none_or(|after| session.0 > *after) {
                sessions.push(session);
            }
        }
    }
    sessions.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    let mut ids = HashSet::new();
    sessions.retain(|(key, _)| ids.insert(key.1.clone()));
    let limit = req.limit.max(1) as usize;
    let next = if sessions.len() > limit {
        sessions.truncate(limit);
        Some(Cursor { upstream: cursor.upstream, after: sessions.last().map(|(key, _)| key.clone()) })
    } else {
        let upstream = value["nextCursor"].as_str().filter(|c| !c.is_empty());
        if upstream.is_some() && upstream == cursor.upstream.as_deref() {
            return Err(AdapterError::Protocol("ACP session/list repeated its cursor".into()));
        }
        upstream.map(|c| Cursor { upstream: Some(c.to_owned()), after: None })
    };
    let next_cursor = next.map(|c| serde_json::to_string(&c)).transpose().map_err(|_| cursor_error())?;
    Ok(SessionImportListResult { sessions: sessions.into_iter().map(|(_, row)| row).collect(), next_cursor })
}

fn parse_session(v: &Value, cwd: &std::path::Path) -> Option<(SessionKey, NativeSession)> {
    let id = v["sessionId"].as_str()?;
    if !same_cwd(v["cwd"].as_str()?, cwd) || super::native_resume(id).is_err() {
        return None;
    }
    let updated_ns = v["updatedAt"]
        .as_str()
        .and_then(|s| OffsetDateTime::parse(s, &Rfc3339).ok())
        .and_then(|t| u64::try_from(t.unix_timestamp_nanos()).ok())
        .unwrap_or_default();
    Some((
        SessionKey(std::cmp::Reverse(updated_ns), id.into()),
        NativeSession {
            agent_session_id: id.into(),
            title: v["title"].as_str().and_then(excerpt),
            preview: None,
            updated_ms: updated_ns / 1_000_000,
            created_ms: None,
            imported_session_id: None,
        },
    ))
}
