//! 公用的原生会话列表校验和展示字段限制。

use std::path::Path;

use anycon_agent_api::{AdapterError, Result, ResumeHandle};
use anycon_protocol::{NativeSession, SessionImportListResult};
use serde_json::Value;

pub(crate) fn same_cwd(cwd: &str, project: &Path) -> bool {
    let cwd = Path::new(cwd);
    cwd == project
        || (cwd.is_absolute()
            && !cwd.starts_with(project.join(".anycon").join("worktrees"))
            && dunce::canonicalize(cwd).is_ok_and(|path| path == project))
}

pub(crate) fn excerpt(text: &str) -> Option<String> {
    let text = text.trim();
    (!text.is_empty()).then(|| text.chars().take(200).collect())
}

pub(crate) fn resume(id: &str, launch_args: Value) -> Result<ResumeHandle> {
    // ACP 的 id 是不透明字符串；不对可打印字符作额外假设。
    if id.is_empty() || id.len() > 1024 || id.chars().any(char::is_control) {
        return Err(AdapterError::InvalidSettings {
            field: "agent_session_id".into(),
            reason: "invalid agent session id".into(),
        });
    }
    Ok(ResumeHandle { agent_session_id: id.into(), launch_args })
}

pub(crate) fn sort(sessions: &mut [NativeSession]) {
    sessions.sort_unstable_by(|a, b| {
        b.updated_ms.cmp(&a.updated_ms).then_with(|| a.agent_session_id.cmp(&b.agent_session_id))
    });
}

/// 一次收集并排序的列表用本地页码；允许列表在翻页间发生变化。
pub(crate) fn offset(cursor: Option<&str>) -> Result<usize> {
    cursor.map_or(Ok(0), |c| {
        c.parse::<usize>().map_err(|_| AdapterError::InvalidSettings {
            field: "cursor".into(),
            reason: "invalid native session list cursor".into(),
        })
    })
}

pub(crate) fn page(sessions: Vec<NativeSession>, offset: usize, limit: u32) -> SessionImportListResult {
    let end = offset.saturating_add(limit as usize);
    let next_cursor = (end < sessions.len()).then(|| end.to_string());
    SessionImportListResult { sessions: sessions.into_iter().skip(offset).take(limit as usize).collect(), next_cursor }
}

/// 先按完整精度的更新时间降序，再按稳定的文件名或会话 id 升序。
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
pub(crate) struct SessionKey(pub std::cmp::Reverse<u64>, pub String);

pub(crate) fn cursor_error() -> AdapterError {
    AdapterError::InvalidSettings { field: "cursor".into(), reason: "invalid native session list cursor".into() }
}
