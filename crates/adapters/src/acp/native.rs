//! 调 ACP 稳定的 session/list 并按更新时间分页。

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use anycon_agent_api::{AdapterError, NativeSessionListRequest, Result};
use anycon_protocol::{NativeSession, SessionImportListResult};
use serde_json::{json, Value};
use time::format_description::well_known::Rfc3339;
use time::OffsetDateTime;
use tokio::time::Instant;

use super::conn::{Connection, LaunchSpec, Timings};
use super::rpc::{RpcFailure, METHOD_NOT_FOUND};
use crate::common::native::{excerpt, offset, page, same_cwd, sort};
use crate::common::ShutdownTimings;

const MAX_PAGES: usize = 1000;

pub(super) async fn list(
    req: NativeSessionListRequest,
    launch: LaunchSpec,
    label: String,
    timings: Timings,
) -> Result<SessionImportListResult> {
    let start = offset(req.cursor.as_deref())?;
    // 查询用独立的进程，没有会话挂载。调用方取消时，由任务完成有界的清理。
    tokio::spawn(async move {
        let deadline = Instant::now() + req.timeout;
        let timings = Timings { handshake: timings.handshake.min(req.timeout), ..timings };
        let conn = Connection::start(&launch, &label, String::new(), &timings)
            .await
            .map_err(|_| AdapterError::Protocol("ACP session list could not initialize the agent".into()))?;
        let result = collect(&req, &conn, deadline).await;
        conn.shutdown(ShutdownTimings { after_stdin_close: Duration::from_millis(300), grace: Duration::from_secs(1) })
            .await;
        result.map(|sessions| page(sessions, start, req.limit))
    })
    .await
    .map_err(|_| AdapterError::Protocol("ACP native session query failed".into()))?
}

async fn collect(
    req: &NativeSessionListRequest,
    conn: &Arc<Connection>,
    deadline: Instant,
) -> Result<Vec<NativeSession>> {
    if !conn.init.agent_capabilities.can_import() {
        return Err(AdapterError::Unsupported(
            "ACP session/list and session/resume or session/load are required".into(),
        ));
    }
    // ACP 没有请求页大小或排序的字段。用上游游标收齐结果，再按更新时间给 anycon 客户端分页。
    let cwd = req.cwd.to_str().ok_or_else(|| AdapterError::Protocol("project path is not UTF-8".into()))?;
    let mut sessions = Vec::new();
    let mut ids = HashSet::new();
    let mut cursors = HashSet::new();
    let mut cursor = None;
    for _ in 0..MAX_PAGES {
        let remaining = deadline.saturating_duration_since(Instant::now());
        let value = conn.request("session/list", json!({ "cwd": cwd, "cursor": cursor }), remaining).await.map_err(
            |e| match e {
                RpcFailure::Rpc(e) if e.code == METHOD_NOT_FOUND => {
                    AdapterError::Unsupported("ACP session/list".into())
                }
                RpcFailure::Timeout => AdapterError::Protocol("ACP session/list timed out".into()),
                _ => AdapterError::Protocol("ACP session/list failed".into()),
            },
        )?;
        let data = value["sessions"]
            .as_array()
            .ok_or_else(|| AdapterError::Protocol("ACP session/list response has no sessions".into()))?;
        for v in data {
            if Instant::now() >= deadline {
                return Err(AdapterError::Protocol("ACP session/list timed out".into()));
            }
            if let Some(session) = parse_session(v, &req.cwd) {
                if ids.insert(session.agent_session_id.clone()) {
                    sessions.push(session);
                }
            }
        }
        let Some(next) = value["nextCursor"].as_str().filter(|c| !c.is_empty()) else {
            sort(&mut sessions);
            return Ok(sessions);
        };
        if !cursors.insert(next.to_owned()) {
            break;
        }
        cursor = Some(next.to_owned());
    }
    Err(AdapterError::Protocol("ACP session/list exceeded the pagination limit".into()))
}

fn parse_session(v: &Value, cwd: &std::path::Path) -> Option<NativeSession> {
    let id = v["sessionId"].as_str()?;
    if !same_cwd(v["cwd"].as_str()?, cwd) || super::native_resume(id).is_err() {
        return None;
    }
    let updated_ms = v["updatedAt"]
        .as_str()
        .and_then(|s| OffsetDateTime::parse(s, &Rfc3339).ok())
        .and_then(|t| u64::try_from(t.unix_timestamp_nanos() / 1_000_000).ok())
        .unwrap_or_default();
    Some(NativeSession {
        agent_session_id: id.into(),
        title: v["title"].as_str().and_then(excerpt),
        preview: None,
        updated_ms,
        created_ms: None,
        imported_session_id: None,
    })
}
