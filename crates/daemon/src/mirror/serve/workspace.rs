//! 本机工作区 MCP server 的运行护栏和待撤回调用。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, Weak};

use anycon_agent_api::{WorkspaceCall, WorkspaceCaller, WorkspaceContent, WorkspaceServer};
use anycon_protocol::{
    methods, Empty, ErrorCode, MirrorContent, MirrorToolCallParams, MirrorToolCallResult, MirrorToolSpec, RpcError,
};
use rand::{rngs::OsRng, RngCore};
use tokio::sync::oneshot;

use super::calls::{Caller, Calls, MAX_PENDING};
use crate::worktree::err_reason;

/// 工作区 server 所连的本机 socket 或命名管道。
pub const SOCKET_ENV: &str = "ANYCON_WORKSPACE_SOCKET";
/// 工作区 server 对应的运行令牌。
pub const TOKEN_ENV: &str = "ANYCON_WORKSPACE_TOKEN";
/// 工作区 server 的隐藏 CLI 子命令。
pub const COMMAND: &str = "workspace-mcp";

pub(crate) const METHODS: &[&str] =
    &[methods::MIRROR_TOOL_LIST, methods::MIRROR_TOOL_CALL, methods::MIRROR_TOOL_CANCEL];

pub(crate) struct Workspace {
    token: String,
    pub(crate) tools: Vec<MirrorToolSpec>,
    calls: Weak<Calls>,
    pending: Mutex<HashMap<String, Option<oneshot::Sender<()>>>>,
}

impl Workspace {
    pub(super) fn new(tools: Vec<MirrorToolSpec>, calls: &Arc<Calls>) -> Self {
        // 令牌只用于把请求限定到这代运行。ADR-27 的 socket 允许同一用户连接，
        // 同一用户的其他进程也能读到环境变量，因此令牌只是护栏。
        let mut bytes = [0u8; 32];
        OsRng.fill_bytes(&mut bytes);
        Self { token: hex::encode(bytes), tools, calls: Arc::downgrade(calls), pending: Mutex::default() }
    }

    #[cfg(any(test, feature = "testing"))]
    pub(super) fn token_for_test(&self) -> String {
        self.token.clone()
    }

    pub(super) fn matches(&self, token: &str) -> bool {
        self.token == token && self.calls.upgrade().is_some_and(|calls| !calls.is_closed())
    }

    pub(super) fn server(&self, socket: &Path, env: &HashMap<String, String>) -> WorkspaceServer {
        WorkspaceServer {
            command: executable(env).unwrap_or_default(),
            args: vec![COMMAND.into()],
            env: HashMap::from([
                (SOCKET_ENV.into(), socket.to_string_lossy().into_owned()),
                (TOKEN_ENV.into(), self.token.clone()),
            ]),
        }
    }

    pub(crate) async fn call(&self, p: MirrorToolCallParams) -> Result<MirrorToolCallResult, RpcError> {
        if !self.tools.iter().any(|t| t.name == p.tool) {
            return Err(super::invalid("unknown_tool"));
        }
        let (cancel, cancelled) = oneshot::channel();
        {
            let mut pending = self.pending.lock().unwrap();
            if pending.len() >= MAX_PENDING || pending.contains_key(&p.id) {
                return Err(RpcError::new(ErrorCode::Busy, "workspace call already pending or at capacity"));
            }
            pending.insert(p.id.clone(), Some(cancel));
        }
        let _pending = Pending { workspace: self, id: p.id };
        let parent_tool_use_id = p.tool_use_id.as_deref().and_then(|id| self.calls.upgrade()?.parents.take(id));
        let caller = Caller(self.calls.clone());
        let result = tokio::select! {
            biased;
            _ = cancelled => return Err(RpcError::new(ErrorCode::Invalid, "workspace call cancelled")),
            result = caller.call(WorkspaceCall {
                tool: p.tool,
                input: p.input,
                tool_use_id: p.tool_use_id,
                parent_tool_use_id,
            }) => result,
        };
        Ok(MirrorToolCallResult {
            content: result
                .content
                .into_iter()
                .map(|item| match item {
                    WorkspaceContent::Text { text } => MirrorContent::Text { text },
                    WorkspaceContent::Image { mime, data } => MirrorContent::Image { mime, data },
                })
                .collect(),
            is_error: result.is_error,
        })
    }

    pub(crate) fn cancel(&self, id: &str) -> Empty {
        if let Some(cancel) = self.pending.lock().unwrap().get_mut(id).and_then(Option::take) {
            let _ = cancel.send(());
        }
        Empty {}
    }
}

pub(crate) fn bad_token() -> RpcError {
    err_reason(ErrorCode::Forbidden, "workspace run is unavailable", "bad_token")
}

struct Pending<'a> {
    workspace: &'a Workspace,
    id: String,
}

impl Drop for Pending<'_> {
    fn drop(&mut self) {
        self.workspace.pending.lock().unwrap().remove(&self.id);
    }
}

fn executable(env: &HashMap<String, String>) -> Option<PathBuf> {
    let current = std::env::current_exe().ok()?;
    let filename = if cfg!(windows) { "anycon.exe" } else { "anycon" };
    if current.file_name() == Some(filename.as_ref()) {
        return Some(current);
    }
    // daemon 作为库运行时，在 agent 的 PATH 中找安装版 CLI。
    anycon_adapters::common::bin::which_all("anycon", env.get("PATH")?, &std::env::temp_dir()).into_iter().next()
}
