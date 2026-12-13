//! CLI 错误与退出码（docs/spec/cli.md § 4）：0 成功；1 一般错误；2 参数错误；3 节点离线；4 未配对 / 未初始化；5 权限被拒；130 被 Ctrl+C 中断。

use anycon_protocol::{ErrorCode, RpcError, RpcErrorData, SessionRewindResult};

pub const EXIT_ERROR: u8 = 1;
pub const EXIT_USAGE: u8 = 2;
pub const EXIT_OFFLINE: u8 = 3;
pub const EXIT_NOT_PAIRED: u8 = 4;
pub const EXIT_DENIED: u8 = 5;
pub const EXIT_INTERRUPTED: u8 = 130;

#[derive(Debug)]
pub struct CliError {
    pub exit: u8,
    /// 稳定的错误码（和协议错误码一致，或 cli 自己的：`offline`、`not_initialized`…）
    pub code: String,
    pub message: String,
    /// daemon 错误的 `data.reason`（`busy` + `quota` 之类）：同一个错误码下的细分原因。不是 RPC 错误时为 `None`。
    pub reason: Option<String>,
    /// daemon 错误的 `data.todo_id`（`todo.repeat_now` 的 `previous_open` 指向还没关闭的那份）。
    pub todo_id: Option<String>,
    pub partial: Option<bool>,
    pub rewind_result: Option<Box<SessionRewindResult>>,
}

impl CliError {
    pub fn new(exit: u8, code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            exit,
            code: code.into(),
            message: message.into(),
            reason: None,
            todo_id: None,
            partial: None,
            rewind_result: None,
        }
    }
    pub fn general(message: impl Into<String>) -> Self {
        Self::new(EXIT_ERROR, "error", message)
    }
    pub fn usage(message: impl Into<String>) -> Self {
        Self::new(EXIT_USAGE, "invalid", message)
    }
    pub fn offline(message: impl Into<String>) -> Self {
        Self::new(EXIT_OFFLINE, "offline", message)
    }
    pub fn not_initialized(message: impl Into<String>) -> Self {
        Self::new(EXIT_NOT_PAIRED, "not_initialized", message)
    }
    pub fn not_paired(message: impl Into<String>) -> Self {
        Self::new(EXIT_NOT_PAIRED, "not_paired", message)
    }
    /// 被拒绝（退出码 5）：账号内接入的码 / 口令不对、请求被拒绝、方式没开启、退避中、已锁定。
    pub fn denied(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self::new(EXIT_DENIED, code, message)
    }
    pub fn interrupted() -> Self {
        Self::new(EXIT_INTERRUPTED, "interrupted", "interrupted")
    }

    /// 流程错误保留 daemon 的说明、字段和细分原因，校验失败时列出所有问题（docs/spec/daemon.md § 30.12）。
    pub fn from_flow_rpc(rpc: RpcError) -> Self {
        use crate::{output::visible, render::flow_issues};

        let mut message = visible(&rpc.message);
        if let Some(data) = &rpc.data {
            let detail: Vec<_> = [data.field.as_deref(), data.reason.as_deref()].into_iter().flatten().collect();
            if !detail.is_empty() {
                message.push_str(&format!(" ({})", visible(&detail.join(": "))));
            }
            append_call_usage(&mut message, data);
            if rpc.stable_code() == Some(ErrorCode::Invalid) && data.reason.as_deref() == Some("unresolved") {
                message.push_str(
                    ". There are still unresolved merge conflicts. Run anycon flow status <run> to find the \
                     parent worktree path. Resolve the conflicts there and stage the files with git add, \
                     then retry --merge resolved",
                );
            }
            if !data.names.is_empty() {
                message.push_str(&format!(" [{}]", visible(&data.names.join(", "))));
            }
            if data.reason.as_deref() == Some("no_push") {
                if let Some(role) = data
                    .field
                    .as_deref()
                    .and_then(|field| field.strip_prefix("roles."))
                    .and_then(|field| field.strip_suffix(".no_push"))
                {
                    message.push_str(&format!(". To allow pushes, use --allow-push {}", visible(role)));
                }
            }
            if !data.issues.is_empty() {
                message.push('\n');
                message.push_str(flow_issues("error", &data.issues).trim_end());
            }
        }
        Self { message, ..rpc.into() }
    }
}

impl std::fmt::Display for CliError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for CliError {}

fn append_call_usage(message: &mut String, data: &RpcErrorData) {
    if let (Some(used), Some(limit)) = (data.used, data.limit) {
        message.push_str(&format!(" ({used} / {limit} calls used today)"));
    }
}

fn code_str(c: ErrorCode) -> &'static str {
    match c {
        ErrorCode::Invalid => "invalid",
        ErrorCode::InvalidSettings => "invalid_settings",
        ErrorCode::AgentUnavailable => "agent_unavailable",
        ErrorCode::NodeBusy => "node_busy",
        ErrorCode::Busy => "busy",
        ErrorCode::AlreadyResolved => "already_resolved",
        ErrorCode::Exists => "exists",
        ErrorCode::NotFound => "not_found",
        ErrorCode::Forbidden => "forbidden",
        ErrorCode::Unsupported => "unsupported",
        ErrorCode::ProtocolMismatch => "protocol_mismatch",
        ErrorCode::Internal => "internal",
    }
}

impl From<RpcError> for CliError {
    fn from(e: RpcError) -> Self {
        let code = e.stable_code();
        let mut msg = e.message.clone();
        if let Some(d) = &e.data {
            if let (Some(f), Some(r)) = (&d.field, &d.reason) {
                msg = format!("{f}: {r}");
            } else if let Some(r) = &d.reason {
                msg = format!("{msg} ({r})");
            }
            append_call_usage(&mut msg, d);
        }
        // spec/cli.md § 4：参数不对（含不合法的设置）= 2，被拒绝 = 5，其余 = 1
        let exit = match code {
            Some(ErrorCode::Forbidden) => EXIT_DENIED,
            Some(ErrorCode::Invalid) | Some(ErrorCode::InvalidSettings) => EXIT_USAGE,
            _ => EXIT_ERROR,
        };
        let reason = e.data.as_ref().and_then(|d| d.reason.clone());
        let todo_id = e.data.as_ref().and_then(|d| d.todo_id.clone());
        let partial = e.data.as_ref().and_then(|d| d.partial);
        let rewind_result = e.data.as_ref().and_then(|d| d.rewind_result.clone()).map(Box::new);
        CliError {
            exit,
            code: code.map(code_str).unwrap_or("error").to_string(),
            message: msg,
            reason,
            todo_id,
            partial,
            rewind_result,
        }
    }
}

impl From<anycon_daemon::client::ClientError> for CliError {
    fn from(e: anycon_daemon::client::ClientError) -> Self {
        use anycon_daemon::client::ErrorClass;
        let exit = match e.class {
            ErrorClass::General => EXIT_ERROR,
            ErrorClass::Usage => EXIT_USAGE,
            ErrorClass::Offline => EXIT_OFFLINE,
            ErrorClass::NotPaired => EXIT_NOT_PAIRED,
        };
        CliError::new(exit, e.code, e.message)
    }
}

impl From<std::io::Error> for CliError {
    fn from(e: std::io::Error) -> Self {
        CliError::general(e.to_string())
    }
}

impl From<serde_json::Error> for CliError {
    fn from(e: serde_json::Error) -> Self {
        CliError::general(e.to_string())
    }
}

pub type Result<T> = std::result::Result<T, CliError>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unresolved_flow_merges_explain_what_to_fix_and_keep_the_reason() {
        let mut rpc = RpcError::new(ErrorCode::Invalid, "cannot accept resolution");
        rpc.data.as_mut().unwrap().reason = Some("unresolved".into());
        let err = CliError::from_flow_rpc(rpc);
        assert_eq!((err.exit, err.code.as_str(), err.reason.as_deref()), (2, "invalid", Some("unresolved")));
        assert!(err.message.contains("still unresolved merge conflicts") && err.message.contains("git add"));
        assert!(err.message.contains("--merge resolved"));
        assert!(err.message.contains("anycon flow status <run>") && err.message.contains("parent worktree path"));
    }

    #[test]
    fn flow_draft_refusals_keep_the_rpc_exit_code_reason_and_usage() {
        for reason in ["not_configured", "busy", "budget"] {
            let mut rpc = RpcError::new(ErrorCode::Invalid, "judge unavailable");
            let data = rpc.data.as_mut().unwrap();
            data.reason = Some(reason.into());
            if reason == "budget" {
                data.used = Some(12);
                data.limit = Some(10);
            }
            let err = CliError::from_flow_rpc(rpc);
            assert_eq!((err.exit, err.code.as_str()), (2, "invalid"));
            assert!(err.message.contains(reason));
            assert_eq!(err.message.contains("12 / 10 calls used today"), reason == "budget");
        }
    }

    #[test]
    fn rpc_errors_map_to_codes_and_exit_status() {
        let e: CliError = RpcError::new(ErrorCode::Forbidden, "no").into();
        assert_eq!((e.exit, e.code.as_str()), (EXIT_DENIED, "forbidden"));
        let e: CliError = RpcError::invalid_settings("model", "unknown model x").into();
        assert_eq!((e.exit, e.code.as_str()), (EXIT_USAGE, "invalid_settings"), "bad settings are a usage error");
        assert_eq!(e.message, "model: unknown model x");
        assert_eq!(e.to_string(), "invalid_settings: model: unknown model x");
        let e: CliError = RpcError::new(ErrorCode::NotFound, "gone").into();
        assert_eq!((e.exit, e.code.as_str()), (EXIT_ERROR, "not_found"));
    }
}
