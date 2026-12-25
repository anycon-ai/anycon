//! daemon ↔ adapter 的接口。`crates/adapters` 实现 [`Adapter`]，`crates/daemon` 调用。两边只依赖这里和 protocol。
//!
//! 一个 adapter 对应一个 agent（claude-code、codex、mock，以及每个 ACP agent 各一个）。daemon 对每个会话调用
//! [`Adapter::spawn`] 得到一个 [`AgentHandle`]，之后通过它收事件、发用户输入、答复权限、改设置、取消、关闭。
//!
//! 语义见 docs/spec/daemon.md § 5–9。

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anycon_protocol::{
    AgentInfo, AttachmentRef, DiagnosticField, Event, ModelInfo, PermissionDetail, PermissionKind, PermissionOption,
    SessionImportListResult, SessionSettings, SessionTaskOutputResult, UsageWindow,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// `config.agents.<id>`（ACP agent 是 `config.agents.acp.<id>`）的内容，daemon 读 toml 后交给 adapter。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AdapterConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// 命令；可以是绝对路径或带参数的字符串（shell-words 切分）。空 = adapter 默认。
    #[serde(default)]
    pub command: Option<String>,
    #[serde(default)]
    pub env: HashMap<String, String>,
    #[serde(default)]
    pub default_model: Option<String>,
    #[serde(default)]
    pub default_thinking: Option<String>,
    #[serde(default)]
    pub default_mode: Option<String>,
    #[serde(default)]
    pub default_options: serde_json::Map<String, Value>,
    #[serde(default)]
    pub additional_models: Vec<ModelInfo>,
    /// ACP 等不提供风险等级的 agent，由用户标记哪些模式是 dangerous。
    #[serde(default)]
    pub dangerous_modes: Vec<String>,
    /// 启动超时（时长字符串，如 `2m`）：turn 开始后这么久没收到 agent 的第一个事件就判 `agent_start_timeout`。
    /// 空 = 缺省值；只有 daemon 用，adapter 不看（docs/spec/daemon.md § 7.1）。
    #[serde(default)]
    pub start_timeout: Option<String>,
}

fn default_true() -> bool {
    true
}

/// 探测上下文。
#[derive(Debug, Clone)]
pub struct ProbeContext {
    /// daemon 环境（登录 shell 解析后 + config 追加）。找二进制、起子进程都用它。
    pub env: Arc<HashMap<String, String>>,
    pub config: AdapterConfig,
    /// 整个 probe 的总预算，adapter 自己在内部各步分配。
    pub deadline: Duration,
    /// 为 true 时跳过慢的第 4 步（模型列表），沿用 `previous` 里的模型 / 选项。
    pub cheap: bool,
    /// 上一次的结果，便于 cheap 探测复用。
    pub previous: Option<AgentInfo>,
    /// 探测子进程用的临时 cwd（workspace 之外）。
    pub scratch_dir: PathBuf,
}

/// 续接所需的信息，daemon 持久化在 sessions 表。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResumeHandle {
    /// agent 自己的会话 id（Claude Code session_id、Codex thread id、ACP session id）。
    pub agent_session_id: String,
    /// 启动时用过的、resume 时必须原样再传的参数（adapter 私有格式）。
    #[serde(default)]
    pub launch_args: Value,
}

impl ResumeHandle {
    /// 旧 adapter 没报这个标记时，按已有会话处理。
    pub fn conversation_started(&self) -> bool {
        self.launch_args.get("conversation_started").and_then(Value::as_bool) != Some(false)
    }
}

#[derive(Clone)]
pub struct SpawnRequest {
    pub session_id: String,
    /// 项目目录或 scratch 目录。
    pub cwd: PathBuf,
    pub settings: SessionSettings,
    /// daemon 环境 + config env + settings.env（已按白名单过滤）。
    pub env: Arc<HashMap<String, String>>,
    pub config: AdapterConfig,
    /// Some = 续接已有 agent 会话。
    pub resume: Option<ResumeHandle>,
    /// 首次拉起时从这份 agent 会话快照分叉，与 resume 互斥。
    pub fork_from: Option<ResumeHandle>,
    /// 用户刚刚确认过：这次续接可以把对话交给 agent 现在登录的账号（`Event::Error` 的 `account_switch_required`）。
    /// 只对这一次拉起有效，不是设置。
    pub allow_account_switch: bool,
    /// 探测结果（校验设置、取模型默认值用）。
    pub agent_info: Arc<AgentInfo>,
    /// 镜像运行的工作区。提供时，adapter 必须把所有文件和命令操作交给
    /// `workspace.caller`，不得操作本机。无法保证的 adapter 必须在 spawn 时拒绝。
    pub workspace: Option<WorkspaceBinding>,
}

impl std::fmt::Debug for SpawnRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SpawnRequest")
            .field("session_id", &self.session_id)
            .field("agent", &self.agent_info.id)
            .field("resuming", &self.resume.is_some())
            .field("forking", &self.fork_from.is_some())
            .field("workspace", &self.workspace)
            .finish_non_exhaustive()
    }
}

/// 一次镜像运行的工具、上下文和调用入口。
#[derive(Clone)]
pub struct WorkspaceBinding {
    pub tools: Vec<WorkspaceTool>,
    pub context: WorkspaceContext,
    pub caller: Arc<dyn WorkspaceCaller>,
    pub server: WorkspaceServer,
    pub parents: WorkspaceParents,
    /// `Some` 当且仅当这个运行以 `review = true` 启动（B 要用 A 上 agent 自己的审查器）。
    pub review: Option<WorkspaceReview>,
}

/// 工作区 MCP server 的 stdio 启动配置。
#[derive(Clone, Default)]
pub struct WorkspaceServer {
    pub command: std::path::PathBuf,
    pub args: Vec<String>,
    pub env: std::collections::HashMap<String, String>,
}

/// 审查的运行里，adapter 与 daemon 共享的审查状态。
///
/// adapter 写：进程确认运行在审查模式（`confirm`），以及某次调用没有被审查器放行
/// 而是转交给权限宿主（`asked`）。daemon 读：每次工作区调用到达时用 `take_reviewed`
/// 判断这次调用能否报 `reviewed`；报过 `asked` 的 id 一直记着，不会因为查询而消失。任何不确定都按未审查处理（失败即关闭）。
///
/// 确认的生命周期：一次确认只属于一个 agent 进程。同一个绑定下启动或重启进程时，
/// 或进程报告的模式不是审查模式时，adapter 先调用 `revoke`；只有新进程报告了审查
/// 模式之后才再次调用 `confirm`。`revoke` 之后到下一次 `confirm` 之前，
/// `take_reviewed` 一律返回 false。
#[derive(Clone, Default)]
pub struct WorkspaceReview(Arc<std::sync::Mutex<ReviewState>>);

#[derive(Default)]
struct ReviewState {
    confirmed: bool,
    /// asked 溢出过（或锁中毒过）：此后 `confirm` 不再生效。
    overflowed: bool,
    asked: std::collections::HashSet<String>,
}

impl ReviewState {
    /// 进入永久的未确认 / 溢出状态。
    fn poison_closed(&mut self) {
        self.confirmed = false;
        self.overflowed = true;
        self.asked.clear();
    }
}

impl WorkspaceReview {
    /// asked 集合的容量上限。超出时撤销确认，之后所有调用都按未审查处理。
    ///
    /// 被问过的 id 在这个绑定的整个生命周期里都留在集合里（同一个 id 再来一次仍然是
    /// 未审查），所以一次很长的运行里询问积累得足够多，就会永久处于未审查状态。
    /// 这是有意的失败即关闭结果。
    const MAX_ASKED: usize = 1024;

    /// 取状态锁。锁中毒时恢复 guard 并把状态置为永久未确认 / 溢出，不 panic。
    fn state(&self) -> std::sync::MutexGuard<'_, ReviewState> {
        match self.0.lock() {
            Ok(guard) => guard,
            Err(poisoned) => {
                let mut guard = poisoned.into_inner();
                guard.poison_closed();
                guard
            }
        }
    }

    /// adapter 调用：确认 agent 进程确实运行在审查模式。
    ///
    /// 只能在当前进程已经报告审查模式之后调用；进程重启或模式不符时先 `revoke`。
    pub fn confirm(&self) {
        let mut state = self.state();
        state.confirmed = !state.overflowed;
    }

    /// adapter 调用：撤销确认。不清空 asked 集合，也不撤销已发生的溢出。
    ///
    /// 同一个绑定启动或重启进程时、或进程报告的模式不是审查模式时调用；新进程报告
    /// 审查模式之后才可以再 `confirm`。
    pub fn revoke(&self) {
        self.state().confirmed = false;
    }

    /// adapter 调用：agent 把这次调用交给了权限宿主询问，而不是由审查器放行。
    ///
    /// 必须在 adapter 把答复发给 agent 的权限请求**之前**调用：agent 拿到答复之后才会
    /// 发出这次工具调用，如果事后才记录（经由 channel 或另一个 task），就会与这次调用
    /// 竞争，把一次未审查的调用报成已审查。
    pub fn asked(&self, tool_use_id: &str) {
        let mut state = self.state();
        if state.asked.len() >= Self::MAX_ASKED && !state.asked.contains(tool_use_id) {
            state.poison_closed();
            return;
        }
        state.asked.insert(tool_use_id.into());
    }

    /// daemon 调用，每次工作区调用一次：仅当已确认、有 `tool_use_id` 且该 id 没被报为
    /// asked 时返回 true。不改状态：报过 asked 的 id 在这个绑定的整个生命周期里每次都
    /// 返回 false，agent 撤回之后重发或重试同一个 id 也一样。锁中毒时返回 false。
    ///
    /// 「已审查」有四个条件，这里只覆盖其中三个（已确认、有 id、没被询问过）。调用方
    /// 还必须自己检查被调用工具的 `review` 标志为 true。asked 的判断要求 `asked(id)`
    /// 在调用到达 daemon 时已经发生，见 [`WorkspaceReview::asked`] 的顺序约定。
    pub fn take_reviewed(&self, tool_use_id: Option<&str>) -> bool {
        let Ok(state) = self.0.lock() else {
            return false;
        };
        let asked = tool_use_id.is_some_and(|id| state.asked.contains(id));
        state.confirmed && tool_use_id.is_some() && !asked
    }
}

/// 在 adapter 的事件流和 MCP 调用之间对应子 agent 的工具调用。
#[derive(Clone, Default)]
pub struct WorkspaceParents(Arc<std::sync::Mutex<std::collections::HashMap<String, String>>>);

impl WorkspaceParents {
    pub fn report(&self, id: &str, parent: &str) {
        self.0.lock().unwrap().insert(id.into(), parent.into());
    }

    pub fn take(&self, id: &str) -> Option<String> {
        self.0.lock().unwrap().remove(id)
    }
}

#[derive(Clone)]
pub struct WorkspaceTool {
    pub name: String,
    pub description: String,
    pub input_schema: Value,
    pub read_only: bool,
    /// 审查的运行里，这个工具的调用必须先过 agent 的审查器。
    pub review: bool,
}

#[derive(Clone)]
pub struct WorkspaceContext {
    pub environment: String,
    pub claude_md: Option<String>,
    pub agents_md: Option<String>,
    pub system_prompt_append: Option<String>,
}

#[async_trait::async_trait]
pub trait WorkspaceCaller: Send + Sync {
    /// 调用 B 上的工作区工具。丢弃 future 即撤回调用。连接中断和撤回等失败
    /// 以 `is_error = true` 的工具结果返回。
    async fn call(&self, call: WorkspaceCall) -> WorkspaceCallResult;
}

pub struct WorkspaceCall {
    pub tool: String,
    pub input: Value,
    pub tool_use_id: Option<String>,
    pub parent_tool_use_id: Option<String>,
}

pub struct WorkspaceCallResult {
    pub content: Vec<WorkspaceContent>,
    pub is_error: bool,
}

pub enum WorkspaceContent {
    Text {
        text: String,
    },
    /// `data` 是 base64 文本。
    Image {
        mime: String,
        data: String,
    },
}

impl std::fmt::Debug for WorkspaceBinding {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WorkspaceBinding").field("tool_count", &self.tools.len()).finish_non_exhaustive()
    }
}

impl std::fmt::Debug for WorkspaceTool {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WorkspaceTool").field("read_only", &self.read_only).finish_non_exhaustive()
    }
}

impl std::fmt::Debug for WorkspaceContext {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WorkspaceContext").finish_non_exhaustive()
    }
}

impl std::fmt::Debug for WorkspaceCall {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WorkspaceCall")
            .field("tool_use_id", &self.tool_use_id)
            .field("parent_tool_use_id", &self.parent_tool_use_id)
            .finish_non_exhaustive()
    }
}

impl std::fmt::Debug for WorkspaceCallResult {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WorkspaceCallResult")
            .field("content_count", &self.content.len())
            .field("is_error", &self.is_error)
            .finish_non_exhaustive()
    }
}

impl std::fmt::Debug for WorkspaceContent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Text { text } => f.debug_struct("Text").field("bytes", &text.len()).finish(),
            Self::Image { data, .. } => f.debug_struct("Image").field("base64_bytes", &data.len()).finish(),
        }
    }
}

/// 不支持镜像的 adapter 在做任何启动工作之前调用。
pub fn reject_workspace(req: &SpawnRequest) -> Result<()> {
    if req.workspace.is_some() {
        return Err(AdapterError::Unsupported("this agent cannot be mirrored".into()));
    }
    Ok(())
}

/// 发现原生会话所需的项目位置和 agent 环境。
#[derive(Clone)]
pub struct NativeSessionListRequest {
    /// 已解析的绝对项目目录。
    pub cwd: PathBuf,
    pub cursor: Option<String>,
    pub limit: u32,
    pub env: Arc<HashMap<String, String>>,
    pub config: AdapterConfig,
    pub agent_info: Arc<AgentInfo>,
    pub timeout: Duration,
}

/// 一次性调用：调用方提供空临时目录，调用结束后负责删除。
#[derive(Clone)]
pub struct OneshotRequest {
    pub system: String,
    pub prompt: String,
    pub model: Option<String>,
    pub timeout: Duration,
    pub cwd: PathBuf,
    pub env: Arc<HashMap<String, String>>,
    pub config: AdapterConfig,
    pub agent_info: Arc<AgentInfo>,
}

impl std::fmt::Debug for OneshotRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OneshotRequest")
            .field("system_bytes", &self.system.len())
            .field("prompt_bytes", &self.prompt.len())
            .finish_non_exhaustive()
    }
}

/// 一次性调用的文字与用量；缺失的用量不推算。
#[derive(Clone, Default, PartialEq)]
pub struct OneshotReply {
    pub text: String,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub cost_usd: Option<f64>,
}

impl std::fmt::Debug for OneshotReply {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OneshotReply").field("text_bytes", &self.text.len()).finish_non_exhaustive()
    }
}

/// 对话回退后的续接信息。延迟操作由 adapter 在下一轮以 RewindApplied 确认。
#[derive(Debug)]
pub struct ConversationRewind {
    pub resume: ResumeHandle,
    pub deferred: bool,
}

/// 文件恢复失败时，工作目录可能已经被更改。
#[derive(Debug)]
pub struct FileRewindError {
    pub reason: &'static str,
    pub message: String,
    pub partial: bool,
}

impl FileRewindError {
    pub fn before_start(message: impl Into<String>) -> Self {
        Self { reason: "file_rewind_start_failed", message: message.into(), partial: false }
    }
}

/// 固定错误分类，不携带提示、输出、命令或环境（其中可能有密钥）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum OneshotError {
    #[error("oneshot is unsupported")]
    Unsupported,
    #[error("oneshot timed out")]
    Timeout,
    #[error("oneshot failed")]
    Failed,
    #[error("oneshot could not start")]
    Spawn,
}

#[derive(Debug, Clone, PartialEq)]
pub struct UserInput {
    pub message_id: String,
    pub content: String,
    /// 这条消息里 agent **原生**收的附件（mime 在它的 `capabilities.attachments` 里）。别的附件 daemon 复制到会话工作目录，
    /// 路径写在 `content` 末尾（ADR-44），adapter 不会在这里收到它们。
    pub attachments: Vec<AttachmentRef>,
    /// 附件的本地路径（daemon 已落盘），与 `attachments` 一一对应。
    pub attachment_paths: Vec<PathBuf>,
    /// daemon 要把这条消息**插进正在进行的 turn**（turn 进行中、`capabilities.interject` 为 true）。
    ///
    /// - `true`：adapter 只能把它送进当前这个 turn。adapter 那边已经没有进行中的 turn（刚结束、`TurnDone`
    ///   还在通道里没被 daemon 读到）时返回 [`AdapterError::TurnEnded`]，**不要自己开新 turn**——
    ///   daemon 会把消息放回队列，按正常流程作为下一个 turn 发出。当前 turn 已经在取消中（`cancel` 发出、
    ///   还没收尾）也算「没有进行中的 turn」，同样返回 `TurnEnded`。
    /// - `false`：开一个新 turn。
    pub interject: bool,
}

/// 客户端对权限请求的答复，已由 daemon 校验过 option_id 在该请求的 options 里。
#[derive(Debug, Clone, PartialEq, Default)]
pub struct PermissionDecision {
    /// 答复请求的设备 id。daemon 自动答复时为空。
    pub by_device: Option<String>,
    pub option_id: Option<String>,
    pub message: Option<String>,
    pub answers: Option<serde_json::Map<String, Value>>,
}

/// adapter 发起的权限请求（不含 session_id，daemon 补）。
#[derive(Debug, Clone, PartialEq)]
pub struct PendingPermission {
    pub request_id: String,
    pub kind: PermissionKind,
    pub title: String,
    pub detail: PermissionDetail,
    pub options: Vec<PermissionOption>,
    pub expires_in: Option<Duration>,
}

/// agent 连接中断的原因。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DisconnectReason {
    /// 连接断开或连不上，可以在恢复连接后续接。
    Offline,
    /// agent 当前不可用，须重新启用或建立连接。
    Unavailable,
}

/// adapter → daemon 的事件。
#[derive(Debug, Clone, PartialEq)]
pub enum AgentEvent {
    /// 同一会话的用户 turn 对应的原生回退点。
    RewindPoint { message_id: String, agent_session_id: String, position: Value },
    /// 待回退位置已在新 turn 中生效，可以改用普通续接。
    RewindApplied { resume: ResumeHandle },
    /// 进程起来并拿到 agent 会话 id。resume 时也发（id 可能不变）。
    Started { resume: ResumeHandle },
    /// 已建立会话的原生历史边界更新。与 turn 事件有序送达，daemon 据此保存分叉用的最新句柄。
    ResumeUpdated { resume: ResumeHandle },
    /// 直接进会话事件流的事件。adapter **不要**发 `UserMessage`、`TurnStart`、`Status`、
    /// `Permission`、`PermissionResolved`、`SettingsChanged`、`TitleChanged`——这些由 daemon 生成。
    Event(Event),
    /// 权限 / 计划 / 提问。daemon 转成 `Permission` 事件 + `permission.request` 通知，答复通过
    /// [`AgentHandle::respond_permission`] 回来。
    Permission(PendingPermission),
    /// agent 自己撤回了一个还没答复的请求（Claude Code 的 `control_cancel_request`，比如 MCP 工具调用超时时撤回
    /// 它的 elicitation；Codex 的 `serverRequest/resolved`）。daemon 把它按拒绝收掉、通知客户端撤下卡片；
    /// 之后对这个 `request_id` 的 [`AgentHandle::respond_permission`] 仍须是 no-op（`Ok`）。
    PermissionWithdrawn { request_id: String },
    /// agent 自己给会话起的标题（ACP `session_info_update`）。
    Title(String),
    /// agent **自己**开始了一个 turn，不是 [`AgentHandle::send`] 触发的：Claude Code 的后台任务（后台 subagent、
    /// 后台命令）结束后，CLI 会自己再跑一轮处理结果。daemon 据此开一个没有用户消息的 turn，结束照常是
    /// `Event::TurnDone`。adapter 只在**没有**进行中的 turn 时发；`send` 恰好撞上这样一轮时，adapter 负责把
    /// 两者理顺（Claude Code：等这一轮结束再把消息写进去，见 `crates/adapters/src/claude_code/README.md`），
    /// daemon 已经有 turn 时收到它直接忽略。
    TurnStarted,
    /// 一条插话（[`UserInput::interject`]，按 `message_id`）已经被 agent 并入当前 turn 的历史，模型一定读到了它。
    /// 只有能确认这件事的 adapter 才发（Codex：`turn/steer` 的 `clientUserMessageId` 在对应的 `userMessage` 条目里原样回来）。
    /// daemon 据此在 turn 被取消时区分「已经读到」和「可能丢了」：交给 adapter 之后还没收到它就取消的插话，
    /// daemon 记 `message_delivery { state: uncertain }`（docs/spec/daemon.md § 7.5）。
    /// `capabilities.interject = true` 却不发它的 adapter，被接受而尚未确认的插话在收尾时算送达不确定。
    InterjectionRead { message_id: String },
    /// agent 拒收了普通开轮请求，已在进行的自发 turn 继续。合并派发时带这一批首条消息的 id。
    OpeningPromptRejected { message_id: String },
    /// 进程里还在跑的后台任务数（变化时发，含降到 0）。大于 0 时 daemon 不按 `idle_timeout` 回收进程——
    /// 回收会连同这些任务一起杀掉（docs/spec/daemon.md § 7.3）。进程退出后 daemon 自己清零，adapter 不用补发。
    Background { tasks: u32 },
    /// 分叉进程误用了源会话，可能已向源对话写入消息。终止这个子会话的重试。
    ForkSourceReused { source_id: String },
    /// 当前句柄已退出，daemon 中断会话并保留续接信息，不触发错误通知。
    /// message 是给用户看的补充说明。
    Disconnected { reason: DisconnectReason, message: String },
    /// 进程退出。`error` 为空表示正常退出（如 idle 超时后 daemon 主动关的）。
    Exited { code: Option<i32>, error: Option<String> },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SettingsApply {
    /// 已对当前进程生效。
    pub applied_now: bool,
    /// 需要 daemon 在下一 turn 前重启进程（resume）才能生效。
    pub restart_required: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum AdapterError {
    #[error("agent not installed: {0}")]
    NotInstalled(String),
    #[error("agent not authenticated: {0}")]
    NotAuthenticated(String),
    #[error("unsupported agent version: {0}")]
    UnsupportedVersion(String),
    #[error("invalid setting {field}: {reason}")]
    InvalidSettings { field: String, reason: String },
    #[error("rewind is unavailable: {0}")]
    RewindUnavailable(&'static str),
    #[error("unsupported: {0}")]
    Unsupported(String),
    #[error("Claude Code's projects directory is a symbolic link. Anycon only scans a real directory.")]
    NativeSessionDirectorySymlink,
    /// 拉起时无法连接 agent。保留待发消息和续接信息。
    #[error("{message}")]
    Disconnected { reason: DisconnectReason, message: String },
    #[error("spawn failed: {0}")]
    Spawn(String),
    /// 请求被拒绝，用户处理原因后可以重试。携带直接给用户看的说明。
    #[error("{0}")]
    RequestRejected(String),
    #[error("agent protocol error: {0}")]
    Protocol(String),
    #[error("agent exited: {0}")]
    Exited(String),
    /// agent 自己的配置和这个会话对不上，改好 agent 的配置就能接着用（如 Codex 的对话属于另一个模型提供方）。
    /// 文字是 agent 的原话，直接给用户看。
    #[error("{0}")]
    AgentConfig(String),
    /// 插话（`UserInput.interject = true`）时目标 turn 已经结束。当前 driver 的拒收结果通常会使消息退回队列。
    #[error("the turn already ended")]
    TurnEnded,
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Other(#[from] anyhow::Error),
}

pub type Result<T> = std::result::Result<T, AdapterError>;

#[async_trait::async_trait]
pub trait Adapter: Send + Sync + 'static {
    /// 稳定 id，也是 `config.agents.<id>` 的键（ACP agent 是 `config.agents.acp.<id>`）。
    /// 返回 `&str` 而不是 `&'static str`：ACP agent 的名字来自用户配置，运行时才知道。
    fn id(&self) -> &str;
    fn label(&self) -> &str;
    /// `claude-stream-json` | `codex-app-server` | `antigravity-acp` | `acp` | `mock`
    fn driver(&self) -> &'static str;

    /// 探测。永远返回一个 `AgentInfo`（失败也要返回 status + issue），不要 panic、不要无限等。
    async fn probe(&self, ctx: &ProbeContext) -> AgentInfo;

    /// 校验设置是否被该 agent 接受（daemon 在 `session.create` / `set_settings` 时调）。
    /// 默认实现按 `agent_info` 的 models / modes / options 检查；adapter 可覆盖加自己的规则。
    fn validate_settings(&self, info: &AgentInfo, settings: &SessionSettings) -> Result<()> {
        default_validate(info, settings)
    }

    /// 多个会话共用同一个 agent 进程时，daemon 不给进程注入某一个会话的 id。
    fn shares_process(&self) -> bool {
        false
    }

    /// 校验已有会话上的设置变更（包括进程不在时），在 daemon 写入新设置之前调用。
    fn validate_settings_change(&self, _old: &SessionSettings, _new: &SessionSettings) -> Result<()> {
        Ok(())
    }

    /// 不开会话的一次性调用；实现负责总超时与进程树清理，包括调用 future 被丢弃的情况。
    async fn oneshot(&self, _req: OneshotRequest) -> std::result::Result<OneshotReply, OneshotError> {
        Err(OneshotError::Unsupported)
    }

    /// 读这个 agent 登录的账号此刻的用量窗口（docs/spec/daemon.md § 5.8）。不开会话、不发模型请求、不消耗额度；
    /// 顺序和 `turn_done.usage.limits` 相同。`ctx.previous` 是最近一次探测的结果，`ctx.deadline` 是整个调用的上限，
    /// 实现负责超时和进程清理。空表 = 账号没有用量窗口（API key 登录）；读不到是 `Err`。
    async fn account_usage(&self, _ctx: &ProbeContext) -> Result<Vec<UsageWindow>> {
        Err(AdapterError::Unsupported("reading the account usage".into()))
    }

    /// 列出项目目录里的原生会话。实现负责超时、进程树清理和目录匹配。
    async fn list_native_sessions(&self, _req: NativeSessionListRequest) -> Result<SessionImportListResult> {
        Err(AdapterError::Unsupported("listing native sessions".into()))
    }

    /// 查找已校验格式的原生 id。默认使用和列表相同的分页规则，所有页共享一次查询的时限。
    async fn has_native_session(&self, mut req: NativeSessionListRequest, id: &str) -> Result<bool> {
        let mut cursors = std::collections::HashSet::new();
        let deadline = Instant::now() + req.timeout;
        loop {
            req.timeout = deadline.saturating_duration_since(Instant::now());
            if req.timeout.is_zero() {
                return Err(AdapterError::Protocol("native session verification timed out".into()));
            }
            let page = self.list_native_sessions(req.clone()).await?;
            if page.sessions.iter().any(|session| session.agent_session_id == id) {
                return Ok(true);
            }
            let Some(next) = page.next_cursor else { return Ok(false) };
            if next.is_empty() || next.len() > 4096 || !cursors.insert(next.clone()) {
                return Err(AdapterError::Protocol("invalid native session pagination".into()));
            }
            req.cursor = Some(next);
        }
    }

    /// 校验原生会话 id，生成 adapter 私有的续接句柄。调用方还要通过列表验证会话归属。
    fn native_resume_handle(&self, _id: &str) -> Result<ResumeHandle> {
        Err(AdapterError::Unsupported("importing native sessions".into()))
    }

    /// 根据设置返回文件恢复被关闭的原因，不读写原生会话。
    fn rewind_files_disabled(&self, _settings: &SessionSettings, _config: &AdapterConfig) -> Option<&'static str> {
        None
    }

    /// 根据已保存的回退点返回不可用原因，不读写原生会话。
    fn rewind_unavailable(&self, _position: &Value, _files: bool) -> Option<&'static str> {
        None
    }

    /// 续接句柄里固定的分叉边界：拿这个句柄当 `fork_from` 分叉时，新会话的对话正好停在这里
    /// （Claude Code 是一条顶层 assistant 消息的 UUID，Codex 是 turn id）。没有固定边界（分叉会带上原生对话
    /// 当时的全部内容）时返回 `None`。daemon 在一轮结束时比较它有没有变，变了才把这一轮记成分叉点
    /// （`session.fork` 的 `at_turn`）。只看句柄，不读写原生会话。
    fn fork_boundary(&self, _resume: &ResumeHandle) -> Option<Value> {
        None
    }

    /// 调用前 daemon 已关闭这个会话原来的进程。
    async fn rewind_files(&self, _req: SpawnRequest, _position: &Value) -> std::result::Result<(), FileRewindError> {
        Err(FileRewindError::before_start("file rewind is unsupported"))
    }

    /// 调用前 daemon 已关闭这个会话原来的进程。
    async fn rewind_conversation(&self, _req: SpawnRequest, _position: &Value) -> Result<ConversationRewind> {
        Err(AdapterError::Unsupported("rewinding conversation".into()))
    }

    /// 拉起或续接一个 agent 会话。
    async fn spawn(&self, req: SpawnRequest) -> Result<Box<dyn AgentHandle>>;

    /// `agent.diagnose` / `anycon doctor` 用的诊断：`(人类可读全文, 结构化字段)`。内部可以跑一次完整探测，
    /// 所有子进程调用都带超时。`None` = 这个 adapter 没有自己的诊断，daemon 用通用的字段。
    async fn diagnose(&self, _ctx: &ProbeContext) -> Option<(String, Vec<DiagnosticField>)> {
        None
    }
}

/// [`AgentHandle::stop_task`] / [`AgentHandle::task_output`] 的返回值。
pub type TaskReply<T> = std::pin::Pin<Box<dyn std::future::Future<Output = Result<T>> + Send>>;

#[async_trait::async_trait]
///
/// **不阻塞约定**：daemon 在等 `send` / `respond_permission` / `set_settings` / `cancel` 返回的期间**不读** `events()`。
/// 所以这些调用不能因为事件通道满了而卡住：adapter 读 agent 输出的循环必须先处理 RPC 响应 / 控制响应，
/// 转发事件不能挡住它（例如读行与转发分成两个任务、中间用不限长的队列）。
pub trait AgentHandle: Send {
    /// 事件通道。adapter 内部的读取任务往里写；daemon 从这里收。进程结束后发 `Exited` 并关闭通道。
    fn events(&mut self) -> &mut tokio::sync::mpsc::Receiver<AgentEvent>;

    /// 发送用户输入。`input.interject = false`：开始一个新 turn。`input.interject = true`（只在 turn 进行中、
    /// `capabilities.interject` 为 true 时由 daemon 发出）：送进当前 turn；当前 turn 已经结束返回
    /// [`AdapterError::TurnEnded`]，不要自己开 turn。不支持插话的 adapter 收到 `interject = true` 返回
    /// `AdapterError::Unsupported`。daemon 会将当前 driver 拒收的插话退回队列。非正常结束或 driver 已摘下时，尚未确认的消息会标记送达不确定。
    async fn send(&mut self, input: UserInput) -> Result<()>;

    async fn respond_permission(&mut self, request_id: &str, decision: PermissionDecision) -> Result<()>;

    /// 会话中改设置。只在 turn 不进行时被调用。
    async fn set_settings(&mut self, settings: &SessionSettings) -> Result<SettingsApply>;

    /// 中断当前 turn，不杀进程。幂等。
    /// 镜像驱动在运行仍存活时会继续等待此操作，直到取消宽限期结束。
    async fn cancel(&mut self) -> Result<()>;

    /// 停下一个后台任务（`Event::Task` 的 `id`），不影响正在跑的 turn 和别的任务。已经结束的任务也算成功。
    /// `capabilities.task_control` 为 true 的 adapter 实现它和 [`AgentHandle::task_output`]。
    ///
    /// 返回的 future 不借用 handle：daemon 把它放到自己的任务里等，等回执期间照常收事件、处理取消。
    fn stop_task(&self, _task_id: &str) -> TaskReply<()> {
        Box::pin(std::future::ready(Err(AdapterError::Unsupported("this agent cannot stop a single task".into()))))
    }

    /// 读一个后台命令输出的结尾一段。没有输出可读的任务（子 agent、workflow）返回 `Unsupported`。
    fn task_output(&self, _task_id: &str) -> TaskReply<SessionTaskOutputResult> {
        Box::pin(std::future::ready(Err(AdapterError::Unsupported("this agent cannot read a task's output".into()))))
    }

    /// 关闭进程（idle 超时、删除、daemon 退出）。先礼后兵：SIGINT → 5 秒 → SIGKILL。
    async fn shutdown(&mut self) -> Result<()>;

    /// 当前可用于续接的信息。
    fn resume_handle(&self) -> Option<ResumeHandle>;

    /// 当前是否有 turn 在跑（daemon 以自己的状态机为准，这个只用于一致性检查）。
    fn is_busy(&self) -> bool;

    /// agent 主进程的 pid（它也是进程组 id：adapter 用 `process_group(0)` 拉起）。daemon 据此判断某个监听端口
    /// 是不是这个会话起的（dev server 预览，ADR-39）。没有本地进程的 adapter（远程、mock）返回 `None`。
    fn pid(&self) -> Option<u32> {
        None
    }
}

/// 按 `AgentInfo` 做通用校验。
pub fn default_validate(info: &AgentInfo, settings: &SessionSettings) -> Result<()> {
    if let Some(model) = &settings.model {
        let known = info.models.iter().any(|m| &m.id == model);
        if !known && !info.allow_custom_model {
            return Err(AdapterError::InvalidSettings {
                field: "model".into(),
                reason: format!("unknown model {model}"),
            });
        }
        if let Some(th) = &settings.thinking {
            if let Some(m) = info.models.iter().find(|m| &m.id == model) {
                match &m.thinking {
                    Some(t) if t.options.iter().any(|o| &o.id == th) => {}
                    Some(_) => {
                        return Err(AdapterError::InvalidSettings {
                            field: "thinking".into(),
                            reason: format!("{th} not supported by {model}"),
                        })
                    }
                    None => {
                        return Err(AdapterError::InvalidSettings {
                            field: "thinking".into(),
                            reason: format!("{model} has no thinking options"),
                        })
                    }
                }
            }
        }
    }
    if let Some(mode) = &settings.mode {
        if !info.modes.iter().any(|m| &m.id == mode) {
            return Err(AdapterError::InvalidSettings { field: "mode".into(), reason: format!("unknown mode {mode}") });
        }
    }
    for (k, _) in settings.options.iter() {
        if !info.options.iter().any(|o| &o.id == k) {
            return Err(AdapterError::InvalidSettings {
                field: format!("options.{k}"),
                reason: "unknown option".into(),
            });
        }
    }
    Ok(())
}

/// 把「只改 model、thinking 不在新模型里」回落到新模型默认值。返回是否改动。
pub fn reconcile_thinking(info: &AgentInfo, settings: &mut SessionSettings) -> bool {
    let Some(model) = settings.model.as_ref() else { return false };
    let Some(m) = info.models.iter().find(|m| &m.id == model) else { return false };
    match (&m.thinking, &settings.thinking) {
        (Some(t), Some(th)) if !t.options.iter().any(|o| &o.id == th) => {
            settings.thinking = t.default.clone();
            true
        }
        (None, Some(_)) => {
            settings.thinking = None;
            true
        }
        _ => false,
    }
}

/// 不进会话 env 白名单：这些键不允许被 `settings.env` 覆盖。后半是 Windows 上同样地位的变量（家目录、系统目录、临时目录）。
pub const ENV_PROTECTED: &[&str] = &[
    "PATH",
    "HOME",
    "SHELL",
    "USER",
    "LOGNAME",
    "TMPDIR",
    "USERPROFILE",
    "HOMEDRIVE",
    "HOMEPATH",
    "APPDATA",
    "LOCALAPPDATA",
    "PROGRAMDATA",
    "SYSTEMROOT",
    "WINDIR",
    "TEMP",
    "TMP",
];

/// 环境变量名在本平台上的规范写法。Windows 的环境变量不区分大小写（`Path` 和 `PATH` 是同一个变量），统一成大写；
/// 其它平台原样。daemon 和 adapter 往环境表里放变量、按名字查找或比较之前都先过它，免得同一个变量以两种写法同时存在
/// （交给子进程时哪个生效取决于顺序），也免得 `path` 这样的写法绕过按名字的检查。
pub fn env_key_canonical(key: &str) -> std::borrow::Cow<'_, str> {
    if cfg!(windows) && key.bytes().any(|b| b.is_ascii_lowercase()) {
        std::borrow::Cow::Owned(key.to_ascii_uppercase())
    } else {
        std::borrow::Cow::Borrowed(key)
    }
}

/// 环境表里的家目录（必须是绝对路径）：unix 看 `HOME`；Windows 上原生程序用 `USERPROFILE`，先看它再看 `HOME`
/// （Git Bash 之类会设一个 `/c/Users/…` 形式的 `HOME`，那不是绝对路径，会被跳过）。键按 [`env_key_canonical`] 查。
pub fn env_home(env: &HashMap<String, String>) -> Option<&str> {
    let keys: &[&str] = if cfg!(windows) { &["USERPROFILE", "HOME"] } else { &["HOME"] };
    keys.iter().filter_map(|k| env.get(*k)).map(String::as_str).find(|h| std::path::Path::new(h).is_absolute())
}

/// 会话 env 的黑名单前缀：能让子进程在审批之外执行代码、或把请求 / 依赖改发到别处的变量。
/// 前缀匹配（`LD_` 匹配 `LD_PRELOAD`），大小写敏感（Windows 上按 [`env_key_canonical`] 不区分大小写）。
///
/// **这份名单不可能枚举完**（实测 `SHELLOPTS` + `PS4`、`LESSOPEN` 都能执行代码），所以它只是
/// 第二道防线；第一道是 daemon 配置里的允许列表 `permissions.session_env_allow`（ADR-31），
/// 键要先在允许列表里、再通过这里的检查。
pub const ENV_DENY_PREFIXES: &[&str] = &[
    // 动态链接 / 运行时注入
    "LD_",
    "DYLD_",
    "GCONV_",
    "CORECLR_",
    // 本项目和各 agent / 模型厂商的变量（凭证、base URL）
    "ANYCON_",
    "CLAUDE",
    "ANTHROPIC_",
    "OPENAI_",
    "CODEX_",
    "GEMINI_",
    "GOOGLE_",
    "AWS_",
    "AZURE_",
    "GH_",
    "GITHUB_",
    "SSH_",
    "GIT_",
    // 语言运行时 / 工具链（启动钩子、编译器、包源）
    "PYTHON",
    "PIP_",
    "UV_",
    "NODE_",
    "NPM_CONFIG_",
    "npm_config_",
    "YARN_",
    "PNPM_",
    "BUN_",
    "DENO_",
    "RUBY",
    "GEM_",
    "BUNDLE_",
    "PERL",
    "LUA_",
    "JAVA_",
    "JDK_",
    "_JAVA_",
    "MAVEN_",
    "GRADLE_",
    "DOTNET_",
    "NUGET_",
    "CARGO_",
    "RUSTC",
    "RUSTDOC",
    "RUSTFLAGS",
    "RUSTUP_",
    "GOFLAGS",
    "GOPROXY",
    "GOPRIVATE",
    "GONOSUM",
    "GONOPROXY",
    "GOINSECURE",
    "GOENV",
    "GOPATH",
    "GOROOT",
    "GOTOOLCHAIN",
    "PHP",
    "R_",
    "DOCKER_",
    "KUBE",
    "HELM_",
    "ELECTRON_",
    "OPENSSL_",
    "XDG_",
    // 代理
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "ALL_PROXY",
    "NO_PROXY",
    "http_proxy",
    "https_proxy",
    "all_proxy",
    "no_proxy",
];
/// 会话 env 的黑名单键名。
pub const ENV_DENY_EXACT: &[&str] = &[
    // shell 启动 / 调试钩子
    "BASH_ENV",
    "ENV",
    "SHELLOPTS",
    "BASHOPTS",
    "PS0",
    "PS1",
    "PS2",
    "PS4",
    "PROMPT_COMMAND",
    "ZDOTDIR",
    "FPATH",
    "IFS",
    "CDPATH",
    "GLOBIGNORE",
    "HISTFILE",
    // 会被各种工具拉起的外部程序
    "EDITOR",
    "VISUAL",
    "PAGER",
    "GIT_PAGER",
    "MANPAGER",
    "LESSOPEN",
    "LESSCLOSE",
    "LESSSECURE",
    "VIMINIT",
    "EXINIT",
    "MYVIMRC",
    "BROWSER",
    "GIT_SSH",
    "GIT_SSH_COMMAND",
    "SUDO_ASKPASS",
    "SSH_ASKPASS",
    "DISPLAY_ASKPASS",
    // Windows：`cmd /c` 用哪个解释器、哪些扩展名算可执行、PowerShell 从哪里加载模块
    "COMSPEC",
    "PATHEXT",
    "PSMODULEPATH",
    // 编译器 / 构建器
    "CC",
    "CXX",
    "CPP",
    "LD",
    "AR",
    "AS",
    "NM",
    "RANLIB",
    "STRIP",
    "MAKEFLAGS",
    "MFLAGS",
    "MAKE",
    "CLASSPATH",
    "GCC_EXEC_PREFIX",
    "COMPILER_PATH",
    "LIBRARY_PATH",
    "CMAKE_PREFIX_PATH",
    "PKG_CONFIG_PATH",
    "PKG_CONFIG_SYSROOT_DIR",
    // 证书 / 名字解析 / 本地化（都能改请求去向或加载文件）
    "SSL_CERT_FILE",
    "SSL_CERT_DIR",
    "CURL_CA_BUNDLE",
    "CURL_HOME",
    "REQUESTS_CA_BUNDLE",
    "NODE_EXTRA_CA_CERTS",
    "HOSTALIASES",
    "RESOLV_HOST_CONF",
    "LOCPATH",
    "NLSPATH",
    "TZDIR",
    "TERMINFO",
    "TERMINFO_DIRS",
    "KUBECONFIG",
    "PHPRC",
    "XDG_CONFIG_HOME",
    "XDG_DATA_HOME",
    "XDG_CACHE_HOME",
    "XDG_RUNTIME_DIR",
];

/// 运维配置的会话 env 允许列表（`permissions.session_env_allow`）是否放行 `key`。
/// 每一项是精确键名，或以 `*` 结尾的前缀（`FEATURE_*`）；大小写敏感（Windows 上不区分）；列表为空就什么都不放行。
pub fn env_key_in_allowlist(key: &str, allow: &[String]) -> bool {
    let key = env_key_canonical(key);
    allow.iter().any(|pat| {
        let pat = env_key_canonical(pat);
        match pat.strip_suffix('*') {
            Some(prefix) => !prefix.is_empty() && key.starts_with(prefix),
            None => *pat == *key,
        }
    })
}

/// 会话 env 的键是否允许。规则：`^[A-Za-z_][A-Za-z0-9_]*$`、不在 `ENV_PROTECTED`、不命中黑名单。
/// 这是第二道防线：daemon 还要求 `permissions.allow_session_env = true`（默认 false）、键在
/// `permissions.session_env_allow` 里（`env_key_in_allowlist`）、不覆盖运维配置的键，并审计键名。
pub fn env_key_allowed(key: &str) -> std::result::Result<(), String> {
    let valid_chars = !key.is_empty()
        && key.chars().next().map(|c| c.is_ascii_alphabetic() || c == '_').unwrap_or(false)
        && key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    if !valid_chars {
        return Err("invalid variable name".into());
    }
    // Windows 上 `path` 就是 `PATH`：按规范写法比较
    let canonical = env_key_canonical(key);
    if ENV_PROTECTED.contains(&&*canonical) || ENV_DENY_EXACT.contains(&&*canonical) {
        return Err(format!("{key} may not be set per session"));
    }
    if let Some(p) = ENV_DENY_PREFIXES.iter().find(|p| canonical.starts_with(*p)) {
        return Err(format!("variables starting with {p} may not be set per session"));
    }
    // npm 读 `npm_config_*` 不分大小写（`NPM_CONFIG_REGISTRY`、`Npm_Config_Registry` 都算）
    if key.to_ascii_lowercase().starts_with("npm_config_") {
        return Err("variables starting with npm_config_ (any case) may not be set per session".into());
    }
    Ok(())
}

/// 从 daemon 环境里剔除「我正在某个 agent 会话里」的标记，避免拉起的 agent 拒绝嵌套启动。
/// 含 anycon 自己的 `ANYCON_AGENT` 和 `ANYCON_SESSION_ID`：从 anycon 会话里前台启动的 daemon 不该把它们带进探测的环境；
/// 真正拉起 agent 时 daemon 会在最后一步重新放进去（ADR-49，docs/spec/daemon.md § 21.2）。
pub const ENV_STRIP: &[&str] = &[
    "CLAUDECODE",
    "CLAUDE_CODE_ENTRYPOINT",
    "CLAUDE_CODE_SSE_PORT",
    "CLAUDE_AGENT_SDK_VERSION",
    "ANYCON_AGENT",
    "ANYCON_SESSION_ID",
];

#[cfg(test)]
mod env_tests {
    use super::*;

    #[test]
    fn denylist_covers_known_code_execution_vectors() {
        // 实测过能执行代码的，以及同类的
        for key in [
            "SHELLOPTS",
            "PS4",
            "LESSOPEN",
            "BASH_ENV",
            "LD_PRELOAD",
            "DYLD_INSERT_LIBRARIES",
            "LUA_INIT",
            "LUA_INIT_5_4",
            "VIMINIT",
            "MAKEFLAGS",
            "CC",
            "RUSTC_WRAPPER",
            "_JAVA_OPTIONS",
            "JDK_JAVA_OPTIONS",
            "npm_config_registry",
            "NPM_CONFIG_SCRIPT_SHELL",
            "Npm_Config_Registry",
            "OPENSSL_CONF",
            "CLASSPATH",
            "GCC_EXEC_PREFIX",
            "XDG_DATA_DIRS",
            "ELECTRON_RUN_AS_NODE",
            "PIP_INDEX_URL",
            "UV_INDEX_URL",
            "GOPROXY",
            "DOCKER_HOST",
            "KUBECONFIG",
            "GCONV_PATH",
            "LOCPATH",
            "HOSTALIASES",
            "ANTHROPIC_BASE_URL",
            "HTTPS_PROXY",
            "PATH",
            "HOME",
        ] {
            assert!(env_key_allowed(key).is_err(), "{key} must be denied");
        }
        for key in ["MY_FLAG", "FEATURE_X", "DEBUG", "RUST_LOG", "TERM"] {
            assert!(env_key_allowed(key).is_ok(), "{key} should pass the denylist");
        }
        // Windows 的变量；换个大小写在 Windows 上是同一个变量，同样拒绝
        for key in ["COMSPEC", "PATHEXT", "USERPROFILE", "SYSTEMROOT"] {
            assert!(env_key_allowed(key).is_err(), "{key} must be denied");
        }
        for key in ["path", "Path", "ComSpec", "Ld_Preload"] {
            assert_eq!(env_key_allowed(key).is_err(), cfg!(windows), "{key}");
        }
        for key in ["", "1ABC", "A-B", "A B", "é"] {
            assert!(env_key_allowed(key).is_err(), "{key:?} is not a valid name");
        }
    }

    #[test]
    fn allowlist_matches_exact_and_prefix_only() {
        let allow = vec!["MY_FLAG".to_string(), "FEATURE_*".to_string(), "*".to_string()];
        assert!(env_key_in_allowlist("MY_FLAG", &allow));
        assert!(env_key_in_allowlist("FEATURE_X", &allow));
        assert!(!env_key_in_allowlist("MY_FLAG2", &allow));
        // 大小写敏感；Windows 的环境变量不区分大小写，`feature_x` 就是 `FEATURE_X`
        assert_eq!(env_key_in_allowlist("feature_x", &allow), cfg!(windows));
        // 裸 `*` 不是通配，防止手滑放行一切
        assert!(!env_key_in_allowlist("ANYTHING", &allow));
        assert!(!env_key_in_allowlist("MY_FLAG", &[]));
    }
}

#[cfg(test)]
mod workspace_tests {
    use super::*;

    #[test]
    fn workspace_debug_omits_conversation_content() {
        let secret = "private-workspace-payload";
        let context = WorkspaceContext {
            environment: secret.into(),
            claude_md: Some(secret.into()),
            agents_md: Some(secret.into()),
            system_prompt_append: Some(secret.into()),
        };
        let tool = WorkspaceTool {
            name: "Read".into(),
            description: secret.into(),
            input_schema: serde_json::json!({"description": secret}),
            read_only: true,
            review: false,
        };
        let call = WorkspaceCall {
            tool: "Read".into(),
            input: serde_json::json!({"file_path": secret}),
            tool_use_id: Some("tool-id".into()),
            parent_tool_use_id: None,
        };
        let result =
            WorkspaceCallResult { content: vec![WorkspaceContent::Text { text: secret.into() }], is_error: false };
        let image = WorkspaceContent::Image { mime: "image/png".into(), data: secret.into() };
        let text = WorkspaceContent::Text { text: secret.into() };
        assert!(!format!("{context:?} {tool:?} {call:?} {result:?} {image:?} {text:?}").contains(secret));
    }

    #[test]
    fn review_requires_confirmation_and_an_id() {
        let review = WorkspaceReview::default();
        assert!(!review.take_reviewed(Some("a")));
        review.confirm();
        assert!(!review.take_reviewed(None));
        assert!(review.take_reviewed(Some("a")));
        assert!(review.take_reviewed(Some("unrelated")));
    }

    #[test]
    fn review_asked_ids_are_never_reviewed() {
        let review = WorkspaceReview::default();
        review.confirm();
        review.asked("a");
        assert!(!review.take_reviewed(Some("a")));
        assert!(!review.take_reviewed(Some("a")));
        review.revoke();
        review.confirm();
        assert!(!review.take_reviewed(Some("a")));
        assert!(review.take_reviewed(Some("b")));
    }

    #[test]
    fn review_fails_closed_when_asked_overflows() {
        let review = WorkspaceReview::default();
        review.confirm();
        for i in 0..WorkspaceReview::MAX_ASKED {
            review.asked(&format!("id-{i}"));
        }
        assert!(review.take_reviewed(Some("other")));
        review.asked("one-more");
        review.asked("and-another");
        assert!(!review.take_reviewed(Some("other")));
        assert!(!review.take_reviewed(Some("id-5")));
        review.confirm();
        assert!(!review.take_reviewed(Some("other")));
    }

    #[test]
    fn review_revoke_withdraws_confirmation() {
        let review = WorkspaceReview::default();
        review.confirm();
        review.revoke();
        assert!(!review.take_reviewed(Some("a")));
        review.confirm();
        assert!(review.take_reviewed(Some("a")));
    }

    #[test]
    fn review_revoke_after_overflow_stays_closed() {
        let review = WorkspaceReview::default();
        review.confirm();
        for i in 0..=WorkspaceReview::MAX_ASKED {
            review.asked(&format!("id-{i}"));
        }
        review.revoke();
        review.confirm();
        assert!(!review.take_reviewed(Some("other")));
    }

    #[test]
    fn review_fails_closed_when_lock_is_poisoned() {
        let review = WorkspaceReview::default();
        review.confirm();
        let inner = review.0.clone();
        let _ = std::thread::spawn(move || {
            let _guard = inner.lock().unwrap();
            panic!("poison the review lock");
        })
        .join();
        assert!(!review.take_reviewed(Some("a")));
        review.confirm();
        assert!(!review.take_reviewed(Some("a")));
        review.asked("b");
        review.revoke();
        review.confirm();
        assert!(!review.take_reviewed(Some("c")));
    }
}
