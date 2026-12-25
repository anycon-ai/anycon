//! 会话：设置、摘要、事件流。

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{DeviceId, PermissionDetail, PermissionKind, PermissionOption, SessionId, TimestampMs};

/// 会话设置。`session.create` 和 `session.set_settings` 都收它；值来自 `AgentInfo`。
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize, schemars::JsonSchema)]
pub struct SessionSettings {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// 所选模型的 `thinking.options[].id`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking: Option<String>,
    /// `AgentInfo.modes[].id`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    /// `AgentInfo.options[]` 里的，按 id。
    #[serde(default, skip_serializing_if = "serde_json::Map::is_empty")]
    pub options: serde_json::Map<String, Value>,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub env: std::collections::BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system_prompt_append: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_turns: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_budget_usd: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SessionStatus {
    /// 并发满，排队中。
    Queued,
    Starting,
    Running,
    WaitingPermission,
    Idle,
    Ended,
    Error,
    /// daemon 重启时发现的孤儿会话；下次 send 走 resume。
    Interrupted,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize, schemars::JsonSchema)]
pub struct UsageTotals {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_usd: Option<f64>,
    pub turns: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct SessionSummary {
    pub id: SessionId,
    /// 空 = scratch 会话。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    pub agent: String,
    pub title: String,
    pub status: SessionStatus,
    #[serde(default)]
    pub archived: bool,
    /// 用户标了「待处理」（docs/spec/web.md § 4.6.1）。纯标注，不影响会话的行为；只能由 `session.set_marks` 改，
    /// 改它不动 `updated_at_ms`。
    #[serde(default)]
    pub follow_up: bool,
    /// 已读水位：用户已经看到的最大 seq（取最大值，只增不减；`session.mark_read` 改）。会话不在运行、且 `last_seq` 大于它时
    /// 客户端显示未读。改它不动 `updated_at_ms`。
    #[serde(default)]
    pub read_seq: u64,
    pub settings: SessionSettings,
    pub created_at_ms: TimestampMs,
    pub updated_at_ms: TimestampMs,
    /// 最后一个事件的 seq；客户端据此决定要不要拉增量。
    pub last_seq: u64,
    pub pending_permissions: u32,
    /// agent 进程里还在跑的后台任务数（Claude Code 的后台 subagent、后台命令）。主 turn 结束后它们可能还在干活，
    /// 期间 daemon 不按 `idle_timeout` 回收进程（docs/spec/daemon.md § 7.3）。只反映 daemon 内存里的当前状态，不进事件流。
    #[serde(default)]
    pub background_tasks: u32,
    /// 排队位置（status = queued 时）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub queue_position: Option<u32>,
    #[serde(default)]
    pub usage: UsageTotals,
    /// 最后一条消息摘要（列表展示）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview: Option<String>,
    /// agent 自己的会话 id（Claude Code session_id 等），诊断用。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_session_id: Option<String>,
    /// 会话在 anycon 建的 worktree 里工作时给出（ADR-34）；在项目目录本身工作时为空。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree: Option<SessionWorktree>,
    /// 会话从哪一项派出（`todo.dispatch`，docs/spec/daemon.md § 22.3）。这一项被删除后原样留着，客户端按「来源已删除」显示。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub todo_id: Option<String>,
    /// 分叉时的源会话和事件水位；源会话删除后仍保留。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forked_from: Option<SessionForkSource>,
    /// 创建它的会话（`SessionCreateParams::origin_session` 被记下时给出）。只在创建时写，之后不变；那个会话被删除后原样留着，
    /// 客户端按没有父会话处理。分叉出来的会话不继承。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin_session: Option<SessionId>,
    /// 原生会话导入的来源；不代表当前的续接句柄。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub imported_from: Option<SessionImportSource>,
    /// 会话属于哪次流程运行的哪一步（docs/spec/daemon.md § 30）。只在创建时写，之后不变；只是标识，不含任何内容。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flow_run: Option<SessionFlowRun>,
}

/// 会话在流程运行里的位置：运行 id、执行序号和节点 id。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct SessionFlowRun {
    pub run_id: String,
    pub seq: u64,
    pub node: String,
}

/// 原生会话导入时的来源。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct SessionImportSource {
    pub agent_session_id: String,
    pub copy: bool,
    pub at_ms: u64,
}

/// 分叉时源会话的历史边界（含 seq）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct SessionForkSource {
    pub session_id: SessionId,
    pub seq: u64,
}

/// 会话在哪里工作。`session.create` 不带时是 `local`（线路上不猜默认值；客户端按节点的
/// `worktree.default` 和用户上次的选择决定要不要带 `worktree`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum SessionWorkspace {
    /// 直接在项目目录里工作。
    Local,
    /// daemon 从项目新建一个 git worktree 和一条新分支，agent 在 worktree 里工作。
    /// 只有 `Project.git.worktree_ready` 的项目可以；scratch 会话不行。
    Worktree {
        /// 从哪个 ref 开分支：本地分支名、`origin/main` 这样的远端跟踪分支、标签，或提交 SHA。daemon 把分支 / 标签写法
        /// 规范成完整引用名记下（`refs/heads/main`、`refs/remotes/origin/main`、`refs/tags/v1.0`；展示时去掉前缀），其他能解析成提交的
        /// 写法（`HEAD`、`HEAD~1`…）只记解析出的提交，不再按名字重新解析。缺省 = `workspace.branches` 的 `default_base`。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        base: Option<String>,
        /// 新分支的完整名字，必须是还不存在的分支。缺省 = `<worktree.branch_prefix>/<slug>`，
        /// slug 由 daemon 从第一条消息里的英文单词生成，取不到就随机两个词。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        branch: Option<String>,
    },
}

/// 节点配置 `worktree.default` 的取值，也是 `SessionWorkspace` 的两种模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SessionWorkspaceMode {
    Local,
    Worktree,
}

/// 会话所在的 worktree。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct SessionWorktree {
    /// `WorktreeInfo.id`。
    pub id: String,
    /// 如 `anycon/fix-login`。
    pub branch: String,
    /// base 的展示名：分支 / 远端跟踪分支 / 标签写法是短名字（`main`、`origin/main`、`v1.0`），
    /// 其他写法（`HEAD`、`HEAD~1`…）是解析出的提交的前 12 位。daemon 内部按规范化的引用名或完整 SHA 计算。
    pub base: String,
    /// 创建时 base 解析到的提交。
    pub base_sha: String,
    /// 相对项目目录的路径，如 `.anycon/worktrees/fix-login`。
    pub path: String,
    pub state: crate::WorktreeState,
}

/// 归档 / 删除会话时怎么处理它的 worktree。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WorktreeDisposal {
    /// 没有未提交的改动就删掉 worktree（分支上没有自己的提交时连分支一起删），有就保留。
    #[default]
    Auto,
    /// 保留 worktree。
    Keep,
    /// 删掉 worktree，丢弃未提交的改动。分支保留（除非 `delete_branch`）。
    Remove,
}

/// `session.archive`。没有 worktree 的会话只看 `session_id`。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct SessionArchiveParams {
    pub session_id: SessionId,
    #[serde(default)]
    pub worktree: WorktreeDisposal,
}

/// `session.delete`。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct SessionDeleteParams {
    pub session_id: SessionId,
    #[serde(default)]
    pub worktree: WorktreeDisposal,
    /// 同时删掉 worktree 的分支（`git branch -D`），分支上没合并的提交会丢。只有 worktree 也被删掉时才生效。
    #[serde(default)]
    pub delete_branch: bool,
}

/// `session.git_status`。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct SessionGitStatusParams {
    pub session_id: SessionId,
    /// 同时用 `gh` 查这条分支的 PR（要联网，约 1–3 秒）。没装 / 没登录 `gh`、没有远端时 `pr` 为空、`pr_error` 说明原因。
    #[serde(default)]
    pub include_pr: bool,
}

/// 会话工作目录的 git 状态。worktree 会话相对 base；在项目目录里工作的会话没有 base 相关字段。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct SessionGitStatus {
    /// 当前分支；detached 时为空。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    pub head_sha: String,
    /// worktree 会话的 base（同 `SessionWorktree.base`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<String>,
    /// base 现在解析到的提交；base 已经不存在时退回创建时的提交。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_sha: Option<String>,
    /// 本分支有、base 没有的提交数。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ahead: Option<u32>,
    /// base 有、本分支还没有的提交数。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub behind: Option<u32>,
    /// 未提交的文件数（已暂存 + 未暂存 + 未跟踪）。
    pub uncommitted: u32,
    /// 有冲突、还没解决的文件数。
    pub conflicts: u32,
    /// 正在合并（`MERGE_HEAD` 存在）。
    #[serde(default)]
    pub merging: bool,
    /// 上游分支（`origin/anycon/fix-login`）；没推送过为空。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upstream: Option<String>,
    /// 有上游时，本地还没推送的提交数。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unpushed: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pr: Option<PullRequestInfo>,
    /// 要了 PR 但拿不到时的原因：`gh_not_installed` / `gh_not_authenticated` / `no_remote` / `no_pr` / `error`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pr_error: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PullRequestState {
    Open,
    Draft,
    Merged,
    Closed,
}

/// `gh pr view` 的摘要。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct PullRequestInfo {
    pub number: u64,
    pub url: String,
    pub title: String,
    pub state: PullRequestState,
    /// PR 的目标分支。
    pub base_branch: String,
    /// CI 检查：通过 / 失败 / 进行中的数量。
    pub checks_passed: u32,
    pub checks_failed: u32,
    pub checks_pending: u32,
}

/// `session.diff` 比较的起点。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DiffAgainst {
    /// worktree 会话：从 base 和本分支的 merge-base 到工作区（已提交 + 未提交 + 未跟踪）。
    /// 在项目目录里工作的会话不支持（`invalid`）。
    #[default]
    Base,
    /// 从 HEAD 到工作区：未提交的改动（含未跟踪的文件）。
    Uncommitted,
}

/// `session.diff`：只读。不带 `path` 时只给文件列表和行数；带 `path` 时只给那一个文件，附 unified diff。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct SessionDiffParams {
    pub session_id: SessionId,
    #[serde(default)]
    pub against: DiffAgainst,
    /// 仓库内的相对路径（`DiffFile.path`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
}

/// `session.read_file`：读会话里一次「读文件」调用（`tool_call.category = file_read`）读的那个文件，给 Web 在调用那一行下面显示。
/// 客户端只给调用的 id，路径由 daemon 从自己存的事件里取；只认已经成功结束的调用，只回图片和文本
/// （docs/spec/daemon.md § 16）。结果是 [`crate::FsReadResult`]，两种 `encoding` 的语义和 `fs.read` 一样。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct SessionReadFileParams {
    pub session_id: SessionId,
    /// `tool_call.id`。
    pub tool_call_id: String,
    /// 同 `FsReadParams.max_bytes`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_bytes: Option<u64>,
    /// 缺省 `text`。`base64` 只给图片（PNG / JPEG / GIF / WebP，按文件头判断），别的文件是 `invalid`（`data.reason = "unsupported_type"`）。
    #[serde(default)]
    pub encoding: crate::FsReadEncoding,
    /// 同 `FsReadParams.offset`：只有 `encoding = base64` 能用。
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub offset: u64,
}

fn is_zero_u64(n: &u64) -> bool {
    *n == 0
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DiffFileStatus {
    Added,
    Modified,
    Deleted,
    Renamed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct DiffFile {
    /// 仓库内的相对路径（`/` 分隔）。
    pub path: String,
    /// 改名前的路径（`status = renamed`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_path: Option<String>,
    pub status: DiffFileStatus,
    /// 未跟踪的新文件（`status = added`）。
    #[serde(default)]
    pub untracked: bool,
    pub additions: u32,
    pub deletions: u32,
    #[serde(default)]
    pub binary: bool,
    /// 只在请求带 `path` 时给：这个文件的 unified diff（含 `diff --git` 头），最多 256 KiB。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub patch: Option<String>,
    /// `patch` 被截断了。
    #[serde(default)]
    pub patch_truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct SessionDiffResult {
    /// 比较的起点提交（merge-base 或 HEAD）。
    pub from_sha: String,
    pub files: Vec<DiffFile>,
    /// 改动的文件超过 1000 个时只给前 1000 个。
    #[serde(default)]
    pub truncated: bool,
}

/// `session.sync_base`：把 base 的最新提交合并进 worktree 的分支（base 是远端跟踪分支时先 fetch）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct SessionSyncBaseParams {
    pub session_id: SessionId,
    /// 放弃一次有冲突的合并（`git merge --abort`）。
    #[serde(default)]
    pub abort: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SyncOutcome {
    /// base 没有新提交。
    UpToDate,
    /// 合并完成（快进或合并提交）。
    Merged,
    /// 有冲突：合并停在中途，冲突文件里有标记。让 agent 解决，或者 `abort`。
    Conflicts,
    /// `abort` 成功。
    Aborted,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct SessionSyncBaseResult {
    pub outcome: SyncOutcome,
    /// 合进来的 base 提交数。
    pub commits: u32,
    /// 冲突的文件（最多 200 个）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub conflicts: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, schemars::JsonSchema)]
pub struct SessionListParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    #[serde(default)]
    pub include_archived: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct SessionListResult {
    pub sessions: Vec<SessionSummary>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct SessionIdParams {
    pub session_id: SessionId,
}

/// 消息里的一个附件（ADR-35、ADR-44）：指向 daemon 上已经传完的 blob（图片或任意文件）。客户端从 `blob.put_end` 拿到它、原样放进
/// `session.send` / `session.create`；daemon 以自己记录的元数据为准写进 `user_message` 事件。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct AttachmentRef {
    pub blob_id: String,
    pub name: String,
    pub mime: String,
    pub bytes: u64,
    /// 图片像素宽高（daemon 读文件头得出；读不出来、不是图片时省略）。客户端用来在下载前占好位置。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct SessionCreateParams {
    /// 空 = scratch。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    pub agent: String,
    /// 有则创建后立即发送第一条消息（`prompt` 为空但带了 `attachments` 时也发，内容为空串）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    /// 第一条消息的客户端 id（幂等），有 `prompt` 或 `attachments` 时必填。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_id: Option<String>,
    #[serde(default)]
    pub settings: SessionSettings,
    /// 第一条消息的附件（`blob.put_end` 的结果）。agent 原生收的 mime（`capabilities.attachments`）交给 adapter，
    /// 其余落到会话工作目录、路径写在交给 agent 的文字里（ADR-44）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<AttachmentRef>,
    /// 在哪里工作；缺省 = `local`（ADR-34）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<SessionWorkspace>,
    /// 发起这次创建的会话：agent 在自己的会话里建新会话时带上（`anycon new` 和 MCP `create_session` 读 `ANYCON_SESSION_ID`）。
    /// 本节点有这个会话时记在新会话上（`SessionSummary::origin_session`），没有就丢掉这个字段、照常创建。
    /// 只是调用方自报的归属标注，不影响新会话的行为和权限。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin_session: Option<SessionId>,
}

/// `session.task_stop` / `session.task_output` 的参数：会话里的一个后台任务。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct SessionTaskParams {
    pub session_id: SessionId,
    /// `task` 事件的 `id`。
    pub task_id: String,
}

/// `session.task_output` 的结果：后台命令输出的结尾一段。
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, schemars::JsonSchema)]
pub struct SessionTaskOutputResult {
    /// 命令打印的原文，可能带终端控制序列。还没有输出时是空串。
    pub output: String,
    /// 全部输出的字节数。
    pub total_bytes: u64,
    /// `output` 只是结尾一段，前面的没有带上。
    #[serde(default)]
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct SessionRewindCheckParams {
    pub session_id: SessionId,
    pub message_id: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RewindScope {
    Conversation,
    Files,
    Both,
    #[serde(other)]
    Unknown,
}

impl RewindScope {
    pub fn conversation(self) -> bool {
        matches!(self, Self::Conversation | Self::Both)
    }

    pub fn files(self) -> bool {
        matches!(self, Self::Files | Self::Both)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct SessionRewindParams {
    pub session_id: SessionId,
    pub message_id: String,
    pub scope: RewindScope,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct RewindAvailability {
    pub available: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct SessionRewindCheckResult {
    pub target: RewindAvailability,
    pub conversation: RewindAvailability,
    pub files: RewindAvailability,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct SessionRewindResult {
    pub seq: u64,
    pub to_seq: u64,
    pub conversation: bool,
    pub files: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct SessionForkParams {
    pub session_id: SessionId,
    /// 缺省沿用源会话的工作位置类型。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<SessionWorkspace>,
    /// 可选的第一条消息，语义和 `session.create` 一样。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<AttachmentRef>,
    /// 相对源会话设置的增量覆盖。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settings: Option<SessionSettings>,
    /// 在合并后清除指定设置，规则同 `session.set_settings`。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub clear: Vec<ClearableSetting>,
    /// 从源会话这一轮结束时的对话分叉（daemon 在这一轮结束时记下的分叉点）；缺省是源会话末尾。
    /// 只固定对话，工作位置仍是现在的状态。`node.info.capabilities.session_fork_at_turn` 为 true 时可用。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at_turn: Option<u64>,
}

/// `session.fork_check`：分叉现在能不能做。只读，`session.fork` 提交时重新校验。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct SessionForkCheckParams {
    pub session_id: SessionId,
    /// 同 `session.fork` 的 `at_turn`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at_turn: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct SessionForkCheckResult {
    pub available: bool,
    /// 不可用的原因：`busy`、`unsupported`、`no_agent_session`、`no_fork_point`、`already_rewound`；之后可能多出新的值。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct SessionImportListParams {
    pub project: String,
    pub agent: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct NativeSession {
    pub agent_session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview: Option<String>,
    /// 原生记录没有更新时间时为 0。
    pub updated_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub imported_session_id: Option<SessionId>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct SessionImportListResult {
    pub sessions: Vec<NativeSession>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct SessionImportParams {
    pub project: String,
    pub agent: String,
    pub agent_session_id: String,
    /// 缺省为接管。副本在第一次发送时分叉。
    #[serde(default)]
    pub copy: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settings: Option<SessionSettings>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct SessionSendParams {
    pub session_id: SessionId,
    /// 客户端生成（uuid），重发不重复。
    pub message_id: String,
    /// 带了附件时可以为空串。
    pub content: String,
    /// `blob.put_end` 的结果，每条至多 20 个。agent 原生收的 mime（`capabilities.attachments`）交给 adapter，
    /// 其余落到会话工作目录、路径写在交给 agent 的文字里（ADR-44）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<AttachmentRef>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct SessionSendResult {
    /// 立即开始的 turn id；进入队列（turn 进行中且 agent 不支持插话）时为空。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<u64>,
    pub queued: bool,
    /// 幂等命中：这条 message_id 之前已收到。
    #[serde(default)]
    pub duplicate: bool,
}

/// `session.set_settings` 里可以被「清除」的字段。`SessionSettings` 的 `Option` 字段在线路上
/// 缺省和 `null` 等价、都表示「保持不变」，所以要清掉一个值得在 `clear` 里点名；`options` 不在
/// 这里：它的键值为 `null` 就是删键。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ClearableSetting {
    /// 回到 agent 默认模型（thinking 随之按新模型回落）。
    Model,
    Thinking,
    Mode,
    /// 清空整个 `env`。
    Env,
    SystemPromptAppend,
    MaxTurns,
    MaxBudgetUsd,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct SessionSetSettingsParams {
    pub session_id: SessionId,
    /// 增量：只带要改的字段；缺省 / `null` 表示保持（`options` 里值为 `null` 表示删键）。
    pub settings: SessionSettings,
    /// 要清除（恢复为未设置）的字段，在 `settings` 合并之后生效；两边都出现时以 `clear` 为准。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub clear: Vec<ClearableSetting>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct SessionSetSettingsResult {
    /// 实际生效的完整设置（thinking 可能已按新模型回落）。
    pub settings: SessionSettings,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct SessionWatchParams {
    pub session_id: SessionId,
    #[serde(default, skip_serializing_if = "is_false")]
    pub rewind_events: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct SessionHistoryParams {
    pub session_id: SessionId,
    #[serde(default, skip_serializing_if = "is_false")]
    pub rewind_events: bool,
    /// 返回 seq > after_seq 的事件。
    #[serde(default)]
    pub after_seq: u64,
    /// 默认 200，上限 1000。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
    /// 为 true 时返回 seq < before_seq 的最近 limit 条（向上翻页）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before_seq: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct SessionHistoryResult {
    pub events: Vec<SessionEvent>,
    pub has_more: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct SessionRenameParams {
    pub session_id: SessionId,
    pub title: String,
}

/// `session.set_marks`：局部更新会话上的用户标注，只改传了的字段。归档不在这里（它有自己的行为约束，见 `session.archive`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct SessionSetMarksParams {
    pub session_id: SessionId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub follow_up: Option<bool>,
}

/// `session.mark_read`：客户端已经把会话显示到 `seq`。daemon 取 `max(现有水位, min(seq, last_seq))`，所以重复、乱序都无害。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct SessionMarkReadParams {
    pub session_id: SessionId,
    pub seq: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct SessionSearchParams {
    /// 空白分隔的若干个词，每个词按前缀匹配、都要出现在同一段文字里；不能为空（`invalid`）。
    pub query: String,
    /// 只搜这个项目里的会话。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    /// 最多返回几条命中，默认 20，上限 200。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct SearchHit {
    pub session_id: SessionId,
    /// 命中的那段文字开始处的事件 seq：用户消息就是 `user_message` 的 seq；assistant 文字是那一段第一个 `text_delta` 的 seq
    /// （长文字每 32 KiB 切一段索引，所以同一条回复可以有几个不同的 seq）。
    pub seq: u64,
    /// 会话当前的标题。
    pub title: String,
    /// 命中处的片段。除了包住命中词的字面 `<mark>` / `</mark>`，里面没有 HTML：会话文字里原有的
    /// `<` `>` `&` 已转义成 `&lt;` `&gt;` `&amp;`，客户端按 `<mark>` 切开后把这三个实体还原成字符、
    /// 当纯文本显示即可，不要当 HTML 解析。
    pub snippet: String,
    pub ts_ms: TimestampMs,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct SessionSearchResult {
    pub hits: Vec<SearchHit>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct SessionPromoteParams {
    pub session_id: SessionId,
    /// 新项目名。
    pub name: String,
}

/// `session.changed` 通知：列表级变化，发给所有在线客户端。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct SessionChanged {
    pub session_id: SessionId,
    pub title: String,
    pub status: SessionStatus,
    #[serde(default)]
    pub archived: bool,
    /// 同 [`SessionSummary::follow_up`]。
    #[serde(default)]
    pub follow_up: bool,
    /// 这条 `session.changed` 是 daemon 因为发了 `follow_up` 通知、消费了 `follow_up` 标记而发的：
    /// 会话刚完成，标记已清成 false。只有这一种情况为 true（出错清标记、`session.set_marks` 都不带）；
    /// 它是一次性的事件信号，客户端不存进会话摘要。
    #[serde(default, skip_serializing_if = "is_false")]
    pub follow_up_fired: bool,
    /// 同 [`SessionSummary::read_seq`]。
    #[serde(default)]
    pub read_seq: u64,
    pub pending_permissions: u32,
    /// 同 [`SessionSummary::background_tasks`]。
    #[serde(default)]
    pub background_tasks: u32,
    pub updated_at_ms: TimestampMs,
    pub last_seq: u64,
    /// 会话被删除。
    #[serde(default)]
    pub deleted: bool,
    /// worktree 的当前状态（会话有 worktree 时）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree: Option<SessionWorktree>,
}

// ---------- 事件 ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ToolCategory {
    Shell,
    FileEdit,
    FileRead,
    Search,
    Web,
    Subagent,
    Mcp,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FileChangeKind {
    Created,
    Modified,
    Deleted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum EditKind {
    Edit,
    Write,
    Delete,
    Move,
}

/// 按 category 归一化的渲染字段。全部可选；`input` 仍原样保留。
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, schemars::JsonSchema)]
pub struct ToolCallDetail {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edit_kind: Option<EditKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub query: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, schemars::JsonSchema)]
pub struct ToolResultDetail {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unified_diff: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub match_count: Option<u32>,
    /// daemon 对 `output` 做头尾截断时丢掉的字节数（spec/daemon.md § 12）；没截断就缺省。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_truncated_bytes: Option<u64>,
    /// 这次调用的流式 `tool_output_delta` 累计超过上限、后续 delta 没有转发；最终 `output` 仍是
    /// 头尾截断的完整输出。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub live_output_truncated: Option<bool>,
    /// 调用已经返回，但它启动的工作还在后台跑（后台子 agent）。结束时同一个 `id` 会再来一条
    /// `tool_result`（不带这个标记），取代这一条。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background: Option<bool>,
    /// 子 agent 结束时 agent 报的它一共用掉的 token（`category = subagent`；agent 不报就缺省）。
    /// 主 agent 的 `turn_done.usage` 不含这部分。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_tokens: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PlanStatus {
    Pending,
    InProgress,
    Completed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct PlanEntry {
    pub content: String,
    pub status: PlanStatus,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TurnDoneReason {
    Completed,
    Cancelled,
    Error,
    MaxTurns,
    Budget,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize, schemars::JsonSchema)]
pub struct Usage {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_read_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_usd: Option<f64>,
    pub duration_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// 模型的上下文窗口大小（token）。agent 不报就缺省。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u64>,
    /// turn 结束时上下文已经占用的 token：最近一次模型请求的输入 + 缓存读写。和 `input_tokens` 等
    /// 累计用量不同，它是「此刻窗口里有多少」，客户端拿它和 `context_window` 算占用比例。agent 不报就缺省。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_tokens: Option<u64>,
    /// turn 结束时 agent 报过的账号用量窗口（套餐的 5 小时窗口、周窗口…），先账号级后按模型的、短窗口在前。
    /// 这是账号的状态，不是这个会话的：同一个账号的其它会话也在消耗它。agent 不报就为空。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub limits: Vec<UsageWindow>,
}

/// `Usage.limits` 的一项：agent 报的一个用量窗口的占用。数字都来自上游，adapter 不估算。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct UsageWindow {
    /// 窗口长度（分钟）：300 = 5 小时，10080 = 一周。上游没说就缺省。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window_minutes: Option<u64>,
    /// 已用的百分比（四舍五入）。上游报的超过 100 时照报。
    pub used_percent: u32,
    /// 窗口恢复（清零）的时间。上游没给就缺省。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resets_at_ms: Option<TimestampMs>,
    /// 只对某个模型（或模型系列）计的窗口：它的名字（Claude Code 的 `opus` / `sonnet`，Codex 计量桶的
    /// `normalModelSlug`）。缺省 = 账号级的窗口。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
}

/// 会话事件。adapter 把各 agent 的原生事件翻译成这个集合（docs/spec/daemon.md § 8）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Event {
    Rewind {
        message_id: String,
        to_seq: u64,
        /// 非用户事件从开轮的序号算起，缺省沿用旧事件的 `to_seq`。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        turn_seq: Option<u64>,
        scope: RewindScope,
        message_count: u64,
    },
    /// 用户消息也进事件流，历史回放才完整。
    UserMessage {
        message_id: String,
        content: String,
        by_device: DeviceId,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        attachments: Vec<AttachmentRef>,
    },
    /// `message_id` 是这个 turn 发出的第一条用户消息；**空串**表示 turn 是 agent 自己开始的，没有对应的用户消息
    /// （Claude Code 的后台任务结束后，CLI 会自己再跑一轮处理结果，见 docs/spec/daemon.md § 7.5）。
    TurnStart {
        turn_id: u64,
        message_id: String,
    },
    TextDelta {
        text: String,
    },
    TextDone {},
    /// `text` 可为空串（模型只给「正在思考」不给内容）。
    ThinkingDelta {
        text: String,
    },
    ThinkingDone {
        duration_ms: u64,
    },
    ToolCall {
        id: String,
        name: String,
        category: ToolCategory,
        title: String,
        #[serde(default)]
        input: Value,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        detail: Option<ToolCallDetail>,
        /// 子 agent 内部的调用：启动这个子 agent 的那次调用（`category = subagent`）的 `id`。
        /// 子 agent 再启动子 agent 时一层层指上去；主 agent 自己的调用不带。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        parent_id: Option<String>,
    },
    ToolOutputDelta {
        id: String,
        text: String,
    },
    ToolResult {
        id: String,
        #[serde(default)]
        output: Value,
        #[serde(default)]
        is_error: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        detail: Option<ToolResultDetail>,
    },
    FileChanged {
        path: String,
        kind: FileChangeKind,
    },
    Plan {
        entries: Vec<PlanEntry>,
    },
    /// 同时也以 `permission.request` 通知发给所有在线客户端。
    Permission {
        request_id: String,
        kind: PermissionKind,
        title: String,
        detail: PermissionDetail,
        options: Vec<PermissionOption>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expires_at_ms: Option<TimestampMs>,
    },
    PermissionResolved {
        request_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        option_id: Option<String>,
        by_device: DeviceId,
        /// 设备答复时带的 `answers`（kind = question：`{ [question_id]: 字符串或字符串数组 }`），原样记下，
        /// 客户端据此在历史里显示问题和回答。daemon 自己答复的（超时、取消、自动拒绝）没有。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        answers: Option<serde_json::Map<String, Value>>,
        /// 设备答复时附的话（拒绝的理由、跳过问题时的说明）。daemon 自己答复的没有。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message: Option<String>,
    },
    TurnDone {
        turn_id: u64,
        reason: TurnDoneReason,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        usage: Option<Usage>,
    },
    Status {
        state: SessionStatus,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        position: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        queued_messages: Option<u32>,
    },
    SettingsChanged {
        settings: SessionSettings,
    },
    TitleChanged {
        title: String,
    },
    /// daemon 自己做的 git 操作（不是 agent 做的）：worktree 建好 / 删掉 / 保留 / 重建 / 不见了，同步 base 的结果。
    /// 客户端渲染成一条居中的系统提示，并刷新 `session.git_status`。
    Git {
        action: GitAction,
        /// 会话 worktree 的分支。
        branch: String,
        /// `sync_*` 和 `worktree_created` 时给 base。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        base: Option<String>,
        /// `sync_merged`：合进来的提交数；`worktree_created` / `worktree_restored`：从 `.worktreeinclude` 复制的文件数。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        count: Option<u32>,
        /// `sync_conflicts`：冲突的文件（最多 50 个）。
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        files: Vec<String>,
        /// `worktree_removed` 时是稳定取值：`branch_deleted`（分支一起删了，或者本来就不在了）/ `branch_kept`。
        /// 其他动作是补充说明（英文，调试用；比如 `worktree_failed` 的原因、`.worktreeinclude` 超过上限没复制完）。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        note: Option<String>,
    },
    Error {
        code: String,
        message: String,
        recoverable: bool,
        /// 限额类错误（`usage_limit`，有时 `rate_limited`）：限额恢复的时间。和 `Notice.resets_at_ms` 同语义；
        /// 上游没给就缺省，不估算。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        resets_at_ms: Option<TimestampMs>,
        /// `code = usage_limit`：触到的是账号级的窗口还是特定模型的窗口。只有上游明确给出限额类型时才有；
        /// 缺省 = 不知道。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        limit_scope: Option<LimitScope>,
    },
    /// 后台任务（workflow、后台子 agent、后台命令）的状态快照。同一个 `id` 的后一条整条取代前一条，不是增量；
    /// 客户端按 `id` 只保留最新的一条。daemon 对同一个任务的快照节流（docs/spec/daemon.md § 8.3），
    /// 状态变化（进入终态，或者从终态回到 `running`）不受节流。
    Task {
        /// agent 给任务的 id（Claude Code 的 `task_id`；Codex 子 agent 的 thread id）。会话内唯一。
        id: String,
        kind: TaskKind,
        /// 启动这个任务的 `tool_call` 的 `id`（Claude Code 的 `tool_use_id`；Codex 的 collab agent 调用 item id）。
        /// 客户端据此把进度挂在那个工具块上；对不上时单独成块。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tool_id: Option<String>,
        /// workflow 的名字 / 任务描述。
        title: String,
        status: TaskStatus,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        usage: Option<TaskUsage>,
        /// 任务最近一次调用的工具名。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        last_tool: Option<String>,
        /// agent 给的进度 / 结果摘要。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        summary: Option<String>,
        /// workflow 的阶段，按 `index` 升序；非 workflow 为空。
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        phases: Vec<TaskPhase>,
        /// workflow 里的各个 agent，按 `index` 升序；非 workflow 为空。
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        agents: Vec<TaskAgent>,
    },
    /// agent 给用户的提示：不是错误，不影响 turn，也不触发推送通知。客户端认识 `code` 时用自己的文案
    /// （`message` 作补充原文），不认识就按 `level` 显示 `message`。`code` 的取值见 docs/protocol.md § 6。
    Notice {
        code: String,
        level: NoticeLevel,
        /// agent 给的原文（通常是英文），可能是空串。`command_output` 里是本地命令的输出，可能多行。
        message: String,
        /// `code = model_fallback`：原来的模型。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model_from: Option<String>,
        /// `code = model_fallback`：实际使用的模型。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model_to: Option<String>,
        /// `code = rate_limit`：限额恢复的时间。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        resets_at_ms: Option<TimestampMs>,
    },
    /// turn 进行中 agent 在做的「非输出」的事（重试 API、压缩上下文）。客户端在 turn 进行中把它显示成一条临时状态；
    /// 收到任何内容事件（`text_delta`、`thinking_delta`、`tool_call`…）、`turn_done` 或 `state = none` 时清掉。
    /// 临时状态的快照语义同 `task`：后一条取代前一条。
    Activity {
        state: ActivityState,
        /// `retrying`：这是第几次重试（从 1 开始）。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        attempt: Option<u32>,
        /// `retrying`：最多重试几次。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_attempts: Option<u32>,
        /// `retrying`：距下一次重试的毫秒数。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        delay_ms: Option<u64>,
        /// `retrying`：触发重试的错误摘要，如 `529 overloaded_error`。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    /// 一条用户消息的送达状态不确定：它是 turn 进行中的插话，agent 接受了，但在确认读到它之前 turn 就被取消了
    /// （Codex 会把还没并入历史的插话连同 turn 一起丢掉，见 docs/spec/daemon.md § 7.5）。事件流只追加，所以
    /// 不改 `user_message`，客户端按 `message_id` 把标记挂到那条消息上。daemon 不会自动重发（可能重复），
    /// 由用户决定。
    MessageDelivery {
        message_id: String,
        state: MessageDeliveryState,
    },
    /// anycon 自己写的、已经交给 agent 的文字（docs/spec/daemon.md § 31，ADR-90）：用户没有打这些字，
    /// 记进事件流，客户端据此显示 agent 实际收到的原文。事件流只追加：和用户消息有关的用 `message_ids`
    /// 挂到那几条消息上，和权限请求有关的用 `request_id`，别的按顺序显示。旧 daemon 不发这个事件。
    AgentInput {
        kind: AgentInputKind,
        /// agent 收到的原文。超过事件的大小上限时截断，`truncated = true`。
        text: String,
        /// `attachments`、`merged`：这段文字属于哪几条用户消息。
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        message_ids: Vec<String>,
        /// `permission_reply`：答复的是哪个权限请求。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        request_id: Option<String>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        truncated: bool,
    },
    #[serde(other)]
    Unknown,
}

/// `Event::AgentInput` 的种类。之后可能多出新的值，客户端把不认识的按 `unknown` 显示原文。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AgentInputKind {
    /// 附件的路径说明：接在消息文字之后，中间空一行（§ 7.10）。
    Attachments,
    /// 几条排队的消息合成一条：`text` 是合并之后的全文（§ 7.5）。
    Merged,
    /// 拒绝权限请求时交给 agent 的那句话（缺省措辞，或 daemon 自动拒绝的原因）。
    PermissionReply,
    /// 会话的附加说明在对话开始之后变了，告诉 agent 的那条消息（Codex）。
    InstructionsChanged,
    /// 镜像会话拉起 agent 时给它的说明全文（§ 29.4）。
    MirrorInstructions,
    /// 镜像会话给 agent 的工作区工具的说明（§ 29.6）。
    MirrorTools,
    /// 审查的镜像运行（§ 29.14）里给 agent 自己的自动模式分类器的环境说明。
    MirrorReviewer,
    #[serde(other)]
    Unknown,
}

/// `Event::MessageDelivery` 的状态。目前只有 `uncertain`；未来如有别的取值，客户端把不认识的当成没有标记。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum MessageDeliveryState {
    /// 可能没有送达：agent 接受了这条插话，但 turn 在确认它被读到之前被取消。可能已经被读到，也可能丢了。
    Uncertain,
}

/// `Event::Task` 的任务种类。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TaskKind {
    /// 多阶段、多 agent 的 workflow：带 `phases` 和 `agents`。
    Workflow,
    /// 后台子 agent。
    Subagent,
    /// 后台命令。
    Shell,
    Other,
}

/// `Event::Task` 的任务状态。`Running` 以外的三个是收尾状态（终态）：Claude Code 的任务进入终态后不会再变；
/// Codex 的子 agent 是一个可以再收到输入的 thread，`Completed` 之后收到新输入、开始新 turn 就会回到 `Running`。
/// 所以终态只说明「这一刻不在跑」，不保证同一个 `id` 以后不会再有快照；客户端始终以最新的一条为准。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TaskStatus {
    Running,
    Completed,
    Failed,
    /// 被取消，或者 agent 进程退出时任务还没收尾（daemon 补发，docs/spec/daemon.md § 8.3）。
    Cancelled,
}

impl TaskStatus {
    /// 终态：这一刻不在跑。不保证之后不会再变（Codex 的子 agent 可能从 `Completed` 回到 `Running`）。
    pub fn is_terminal(self) -> bool {
        !matches!(self, TaskStatus::Running)
    }
}

/// 任务的用量。每个字段 agent 不报就缺省。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, schemars::JsonSchema)]
pub struct TaskUsage {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_calls: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
}

/// workflow 的一个阶段。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct TaskPhase {
    pub index: u32,
    pub title: String,
}

/// workflow 里一个 agent 的状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TaskAgentState {
    /// 还没轮到。
    Queued,
    Running,
    Done,
    Failed,
    /// 被跳过（上游失败、条件不满足…）。
    Skipped,
}

/// workflow 里的一个 agent。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct TaskAgent {
    /// 在 workflow 里的序号，同一个任务内唯一。
    pub index: u32,
    pub label: String,
    pub state: TaskAgentState,
    /// 所属阶段的 `TaskPhase.index`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phase_index: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_calls: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    /// 最近一次调用的工具名。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_tool: Option<String>,
    /// `state = failed` 时的错误信息。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// 第几次尝试（重试过才有）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attempt: Option<u32>,
    /// 结果来自缓存，没有真的运行。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cached: Option<bool>,
}

/// `Event::Notice` 的级别。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum NoticeLevel {
    Info,
    Warning,
}

/// `Event::Error.limit_scope`：用量限额的范围。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum LimitScope {
    /// 账号 / 套餐级的窗口：换模型没用，只能等恢复。
    Account,
    /// 只针对某个模型（或模型系列）的窗口：换一个模型可以接着用。
    Model,
}

/// `Event::Activity` 的状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ActivityState {
    /// 临时状态结束。
    None,
    /// agent 正在重试一次失败的 API 请求。
    Retrying,
    /// agent 正在压缩上下文。
    Compacting,
}

/// `Event::Git` 的动作。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum GitAction {
    /// worktree 建好了，agent 将在里面工作。
    WorktreeCreated,
    /// worktree 创建失败（随后有 `error` 事件）。
    WorktreeFailed,
    /// 归档 / 删除时 worktree 被删掉（`note` 说明分支是否一起删了）。
    WorktreeRemoved,
    /// 归档时因为有未提交的改动，worktree 被保留。
    WorktreeKept,
    /// 取消归档时按分支重建了 worktree。
    WorktreeRestored,
    /// worktree 目录不见了或被换掉，会话暂停。
    WorktreeMissing,
    SyncUpToDate,
    SyncMerged,
    SyncConflicts,
    SyncAborted,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct SessionEvent {
    pub session_id: SessionId,
    /// 会话内单调递增，持久化，用于增量拉取。
    pub seq: u64,
    pub ts_ms: TimestampMs,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<u64>,
    pub event: Event,
}

fn is_false(b: &bool) -> bool {
    !*b
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_file_params_default_to_text_from_the_start() {
        let p: SessionReadFileParams = serde_json::from_str(r#"{"session_id":"s","tool_call_id":"t"}"#).unwrap();
        assert_eq!((p.encoding, p.max_bytes, p.offset), (crate::FsReadEncoding::Text, None, 0));
        let p: SessionReadFileParams = serde_json::from_str(
            r#"{"session_id":"s","tool_call_id":"t","encoding":"base64","max_bytes":10,"offset":524288}"#,
        )
        .unwrap();
        assert_eq!((p.encoding, p.max_bytes, p.offset), (crate::FsReadEncoding::Base64, Some(10), 524_288));
        let wire = serde_json::to_value(&SessionReadFileParams {
            session_id: "s".into(),
            tool_call_id: "t".into(),
            max_bytes: None,
            encoding: crate::FsReadEncoding::Text,
            offset: 0,
        })
        .unwrap();
        assert_eq!(wire, serde_json::json!({"session_id":"s","tool_call_id":"t","encoding":"text"}));
    }

    #[test]
    fn follow_up_fired_is_omitted_when_false_and_defaults_to_false() {
        let base = serde_json::json!({
            "session_id": "s", "title": "t", "status": "idle", "pending_permissions": 0,
            "updated_at_ms": 1, "last_seq": 2
        });
        let c: SessionChanged = serde_json::from_value(base).unwrap();
        assert!(!c.follow_up_fired);
        assert!(serde_json::to_value(&c).unwrap().get("follow_up_fired").is_none());
        let fired = SessionChanged { follow_up_fired: true, ..c };
        assert_eq!(serde_json::to_value(&fired).unwrap()["follow_up_fired"], serde_json::json!(true));
    }

    #[test]
    fn event_tagging() {
        let e = Event::TextDelta { text: "hi".into() };
        let v = serde_json::to_value(&e).unwrap();
        assert_eq!(v["type"], "text_delta");
        let s = SessionSettings::default();
        assert_eq!(serde_json::to_string(&s).unwrap(), "{}");
    }

    #[test]
    fn worktree_wire_shapes() {
        // 工作位置按 `mode` 打标签；不带 workspace 的旧请求照常解析。
        let w = SessionWorkspace::Worktree { base: Some("origin/main".into()), branch: None };
        assert_eq!(serde_json::to_value(&w).unwrap(), serde_json::json!({"mode": "worktree", "base": "origin/main"}));
        assert_eq!(serde_json::to_value(SessionWorkspace::Local).unwrap(), serde_json::json!({"mode": "local"}));
        let p: SessionCreateParams = serde_json::from_value(serde_json::json!({"agent": "mock"})).unwrap();
        assert_eq!(p.workspace, None);

        // archive / delete 换了参数类型，只带 session_id 的旧请求仍然合法，处置方式缺省 auto。
        let a: SessionArchiveParams = serde_json::from_value(serde_json::json!({"session_id": "s"})).unwrap();
        assert_eq!(a.worktree, WorktreeDisposal::Auto);
        let d: SessionDeleteParams = serde_json::from_value(serde_json::json!({"session_id": "s"})).unwrap();
        assert_eq!((d.worktree, d.delete_branch), (WorktreeDisposal::Auto, false));

        let e = Event::Git {
            action: GitAction::SyncConflicts,
            branch: "anycon/x".into(),
            base: Some("main".into()),
            count: None,
            files: vec!["a.rs".into()],
            note: None,
        };
        let v = serde_json::to_value(&e).unwrap();
        assert_eq!(v["type"], "git");
        assert_eq!(v["action"], "sync_conflicts");
    }

    fn roundtrip(e: &Event) -> serde_json::Value {
        let v = serde_json::to_value(e).unwrap();
        let back: Event = serde_json::from_value(v.clone()).unwrap();
        assert_eq!(&back, e);
        v
    }

    #[test]
    fn task_event_wire_shape() {
        let e = Event::Task {
            id: "t1".into(),
            kind: TaskKind::Workflow,
            tool_id: Some("toolu_1".into()),
            title: "review".into(),
            status: TaskStatus::Running,
            usage: Some(TaskUsage { total_tokens: Some(1200), tool_calls: Some(3), duration_ms: None }),
            last_tool: Some("Read".into()),
            summary: None,
            phases: vec![TaskPhase { index: 0, title: "scan".into() }],
            agents: vec![TaskAgent {
                index: 0,
                label: "scanner".into(),
                state: TaskAgentState::Queued,
                phase_index: Some(0),
                model: None,
                tokens: None,
                tool_calls: None,
                duration_ms: None,
                last_tool: None,
                error: None,
                attempt: None,
                cached: Some(true),
            }],
        };
        let v = roundtrip(&e);
        assert_eq!(v["type"], "task");
        assert_eq!(v["kind"], "workflow");
        assert_eq!(v["status"], "running");
        assert_eq!(v["agents"][0]["state"], "queued");
        assert_eq!(v["usage"], serde_json::json!({"total_tokens": 1200, "tool_calls": 3}));
        assert!(v.get("summary").is_none());

        // 最小形态：只有必填字段，其余缺省；phases / agents 为空时不上线路。
        let min = Event::Task {
            id: "t2".into(),
            kind: TaskKind::Subagent,
            tool_id: None,
            title: "t".into(),
            status: TaskStatus::Cancelled,
            usage: None,
            last_tool: None,
            summary: None,
            phases: vec![],
            agents: vec![],
        };
        let v = roundtrip(&min);
        assert_eq!(
            v,
            serde_json::json!({"type": "task", "id": "t2", "kind": "subagent", "title": "t", "status": "cancelled"})
        );

        // 所有枚举取值都是 snake_case。
        for (k, s) in [(TaskKind::Shell, "shell"), (TaskKind::Other, "other")] {
            assert_eq!(serde_json::to_value(k).unwrap(), s);
        }
        for (st, s) in [
            (TaskAgentState::Running, "running"),
            (TaskAgentState::Done, "done"),
            (TaskAgentState::Failed, "failed"),
            (TaskAgentState::Skipped, "skipped"),
        ] {
            assert_eq!(serde_json::to_value(st).unwrap(), s);
        }
        assert!(!TaskStatus::Running.is_terminal());
        for st in [TaskStatus::Completed, TaskStatus::Failed, TaskStatus::Cancelled] {
            assert!(st.is_terminal());
        }
    }

    #[test]
    fn notice_event_wire_shape() {
        let e = Event::Notice {
            code: "model_fallback".into(),
            level: NoticeLevel::Warning,
            message: "switched".into(),
            model_from: Some("opus".into()),
            model_to: Some("sonnet".into()),
            resets_at_ms: None,
        };
        let v = roundtrip(&e);
        assert_eq!(v["type"], "notice");
        assert_eq!(v["level"], "warning");
        assert_eq!(v["model_from"], "opus");
        assert!(v.get("resets_at_ms").is_none());

        let e = Event::Notice {
            code: "rate_limit".into(),
            level: NoticeLevel::Info,
            message: String::new(),
            model_from: None,
            model_to: None,
            resets_at_ms: Some(1_700_000_000_000),
        };
        let v = roundtrip(&e);
        assert_eq!(v["level"], "info");
        assert_eq!(v["resets_at_ms"], 1_700_000_000_000u64);
        // message 是必填字段，空串照常上线路。
        assert_eq!(v["message"], "");
    }

    #[test]
    fn error_event_wire_shape() {
        // 恢复时间和范围缺省时不出现在线路上：老客户端和老历史看到的就是原来的三个字段。
        let e = Event::Error {
            code: "rate_limited".into(),
            message: "slow down".into(),
            recoverable: true,
            resets_at_ms: None,
            limit_scope: None,
        };
        let v = roundtrip(&e);
        assert_eq!(v["type"], "error");
        assert!(v.get("resets_at_ms").is_none());
        assert!(v.get("limit_scope").is_none());

        let e = Event::Error {
            code: "usage_limit".into(),
            message: "limit".into(),
            recoverable: true,
            resets_at_ms: Some(1_700_000_000_000),
            limit_scope: Some(LimitScope::Model),
        };
        let v = roundtrip(&e);
        assert_eq!(v["resets_at_ms"], 1_700_000_000_000u64);
        assert_eq!(v["limit_scope"], "model");
        assert_eq!(serde_json::to_value(LimitScope::Account).unwrap(), "account");

        // 老 daemon 写下的历史事件没有这两个字段，照常能读。
        let old: Event = serde_json::from_value(
            serde_json::json!({"type": "error", "code": "agent_error", "message": "x", "recoverable": true}),
        )
        .unwrap();
        assert!(matches!(old, Event::Error { resets_at_ms: None, limit_scope: None, .. }));
    }

    #[test]
    fn activity_event_wire_shape() {
        let e = Event::Activity {
            state: ActivityState::Retrying,
            attempt: Some(2),
            max_attempts: Some(10),
            delay_ms: Some(5000),
            reason: Some("529 overloaded_error".into()),
        };
        let v = roundtrip(&e);
        assert_eq!(v["type"], "activity");
        assert_eq!(v["state"], "retrying");
        assert_eq!(v["delay_ms"], 5000);

        let none = Event::Activity {
            state: ActivityState::None,
            attempt: None,
            max_attempts: None,
            delay_ms: None,
            reason: None,
        };
        assert_eq!(roundtrip(&none), serde_json::json!({"type": "activity", "state": "none"}));
        let compacting = serde_json::json!({"type": "activity", "state": "compacting"});
        let e: Event = serde_json::from_value(compacting).unwrap();
        assert!(matches!(e, Event::Activity { state: ActivityState::Compacting, attempt: None, .. }));
    }

    #[test]
    fn message_delivery_event_wire_shape() {
        let e = Event::MessageDelivery { message_id: "m1".into(), state: MessageDeliveryState::Uncertain };
        assert_eq!(
            roundtrip(&e),
            serde_json::json!({"type": "message_delivery", "message_id": "m1", "state": "uncertain"})
        );
    }

    #[test]
    fn usage_context_fields_are_optional_on_the_wire() {
        // 旧数据（没有上下文字段）照常解析；没有值时不上线路。
        let old: Usage = serde_json::from_value(serde_json::json!({"duration_ms": 5, "input_tokens": 1})).unwrap();
        assert_eq!((old.context_window, old.context_tokens), (None, None));
        assert!(serde_json::to_value(&old).unwrap().get("context_window").is_none());

        let u = Usage { context_window: Some(200_000), context_tokens: Some(48_000), ..Default::default() };
        let v = serde_json::to_value(&u).unwrap();
        assert_eq!((v["context_window"].as_u64(), v["context_tokens"].as_u64()), (Some(200_000), Some(48_000)));
        let e = Event::TurnDone { turn_id: 1, reason: TurnDoneReason::Completed, usage: Some(u) };
        roundtrip(&e);
    }

    #[test]
    fn usage_limits_are_optional_on_the_wire() {
        let old: Usage = serde_json::from_value(serde_json::json!({"duration_ms": 5})).unwrap();
        assert!(old.limits.is_empty());
        assert!(serde_json::to_value(&old).unwrap().get("limits").is_none());

        let five_hour = UsageWindow {
            window_minutes: Some(300),
            used_percent: 42,
            resets_at_ms: Some(1_791_721_200_000),
            model: None,
        };
        let opus = UsageWindow {
            window_minutes: Some(10_080),
            used_percent: 7,
            resets_at_ms: None,
            model: Some("opus".into()),
        };
        let u = Usage { limits: vec![five_hour, opus], ..Default::default() };
        assert_eq!(
            serde_json::to_value(&u).unwrap()["limits"],
            serde_json::json!([
                {"window_minutes": 300, "used_percent": 42, "resets_at_ms": 1_791_721_200_000u64},
                {"window_minutes": 10_080, "used_percent": 7, "model": "opus"}
            ])
        );
        roundtrip(&Event::TurnDone { turn_id: 1, reason: TurnDoneReason::Completed, usage: Some(u) });
    }
}
