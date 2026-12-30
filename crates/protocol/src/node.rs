//! 节点状态、能力、诊断及可远程编辑的配置协议。

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{DeviceId, DeviceKind, TimestampMs};

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, schemars::JsonSchema)]
pub struct NodeCapabilities {
    /// 支持平台插件及外部来信。
    #[serde(default)]
    pub integrations: bool,
    /// 该版本支持作为镜像源提供 agent。
    #[serde(default)]
    pub mirror_source: bool,
    /// 该版本支持使用其他节点的镜像 agent。
    #[serde(default)]
    pub mirror_target: bool,
    /// 有 workspace（文件夹即项目）。SDK 节点可能没有。
    pub workspace: bool,
    pub fs: bool,
    pub search: bool,
    pub blobs: bool,
    /// daemon 能把任意类型的文件交给任何会话的 agent（非图片、agent 不原生收的图片落到会话工作目录，ADR-44）。
    /// 为 false（旧 daemon）时客户端只能上传图片。
    #[serde(default)]
    pub file_attachments: bool,
    pub audit: bool,
    /// 支持每会话 worktree、`session.git_status` / `diff` / `sync_base`（ADR-34）。daemon 找不到 `git` 时为 false。
    #[serde(default)]
    pub worktree: bool,
    /// 支持 dev server 预览（`preview.*`，ADR-39），且节点配置 `preview.enabled = true`。
    #[serde(default)]
    pub preview: bool,
    /// 支持目录预览（`preview.open { dir }`，ADR-62），且节点开着预览。旧 daemon 没有这个字段，读作 false。
    #[serde(default)]
    pub preview_dir: bool,
    /// 支持清单（`todo.*`，docs/spec/daemon.md § 21）。旧 daemon 没有这个字段，读作 false。
    #[serde(default)]
    pub todo: bool,
    /// 支持流程的定义、运行和人的控制（docs/spec/daemon.md § 30）。旧 daemon 没有这个字段，读作 false。
    #[serde(default)]
    pub flow: bool,
    /// 支持流程路由、检查、判断和起草（§ 30.12）。
    #[serde(default)]
    pub flow_routing: bool,
    /// 支持流程并行构件、并行逐项和合并（§ 30.21）；旧节点缺省为 false。
    #[serde(default)]
    pub flow_parallel: bool,
    /// 运行结束之后在它主线的会话里正常结束的轮会记成这一项的 `result`（带 `run_id`），`activity` 也跟着这些会话走
    /// （docs/spec/daemon.md § 30.11）。旧节点缺省为 false：结束了的运行一直是 `review`。
    #[serde(default)]
    pub flow_follow_up: bool,
    /// `flow.start` 认 `rework`：对结束了的运行的交付提出修改，从交付的提交开一次新的运行（docs/spec/daemon.md
    /// § 30.6「返工」）。旧 daemon 没有这个字段，读作 false：它会忽略 `rework`、当作普通的开始，客户端按能力位才提供。
    #[serde(default)]
    pub flow_rework: bool,
    /// `todo.dispatch` 和 `flow.start` 认 `origin_session`：会话里的 agent 可以替用户派发和开始运行
    /// （docs/spec/daemon.md § 22.9）。旧 daemon 没有这个字段，读作 false：它会忽略 `origin_session`、不做那层检查，
    /// 所以 CLI 在 agent 里看到 false 就不发请求。
    #[serde(default)]
    pub dispatch_from_session: bool,
    /// `todo.update`（关闭时）和 `todo.delete` 认 `if_active_run`（docs/spec/daemon.md § 30.11）。旧 daemon 没有这个字段，
    /// 读作 false：它会忽略 `if_active_run`，照旧取消没结束的运行。
    #[serde(default)]
    pub todo_run_guard: bool,
    /// 支持 `agent.usage`：不开会话也能读各 agent 登录账号的用量窗口（docs/spec/daemon.md § 5.8）。
    /// 旧 daemon 没有这个字段，读作 false：用量只跟着会话的 `turn_done` 来。
    #[serde(default)]
    pub agent_usage: bool,
    /// 运行可以把 `check` 步骤放到别的节点上执行（§ 30.22）；旧节点缺省为 false。
    #[serde(default)]
    pub flow_remote_check: bool,
    /// 能替镜像设备执行检查（§ 30.22）；旧节点缺省为 false。开没开见 `node.info.mirror_checks`。
    #[serde(default)]
    pub mirror_checks: bool,
    /// 支持 `session.fork`。
    #[serde(default)]
    pub session_fork: bool,
    /// 支持 `session.fork` 的 `at_turn`（从某一轮结束时分叉）和 `session.fork_check`。旧 daemon 没有这个字段，读作 false。
    #[serde(default)]
    pub session_fork_at_turn: bool,
    /// 支持 session.rewind 和 session.rewind_check。
    #[serde(default)]
    pub session_rewind: bool,
    /// 支持 `session.import_list` 和 `session.import`。
    #[serde(default)]
    pub session_import: bool,
    /// 支持决策档案（`rule.*`，docs/spec/daemon.md § 23）。旧 daemon 没有这个字段，读作 false。
    #[serde(default)]
    pub rules: bool,
    /// 支持规则提炼 RPC；没有该字段时按不支持处理。
    #[serde(default)]
    pub rule_extract: bool,
    /// 支持 Twin 的调度和 RPC。
    #[serde(default)]
    pub twin: bool,
    /// 支持周期项（`Todo.repeat`，docs/spec/daemon.md § 26.9）。旧 daemon 没有这个字段，读作 false。
    #[serde(default)]
    pub todo_repeat: bool,
    /// 周期项支持 `kind = interval`、`auto_close`、`todo.repeat_now` 和 `repeat_created.manual`（docs/spec/daemon.md § 26.9）。
    /// 旧 daemon 没有这个字段，读作 false。
    #[serde(default)]
    pub todo_repeat_interval: bool,
    /// 周期项支持跨次状态：`repeat.keep_state` / `state_hint_off`、`todo.state_*`、`todo.state_changed`、`todo.repeat_preview`、
    /// 「经过」的 `state_usage` 和预览的 `segments`（docs/spec/daemon.md § 26.11）。旧 daemon 没有这个字段，读作 false。
    #[serde(default)]
    pub todo_repeat_state: bool,
    /// daemon 提供 `twin.stats`，`twin.get` 带 `last_run` / `next_wake_ms` / `queued` / `deferred`，`TwinRun` 带 `usage`
    /// （docs/spec/daemon.md § 26.8）。旧 daemon 没有这个字段，读作 false。
    #[serde(default)]
    pub twin_stats: bool,
    /// 支持 `twin.delete_runs`（删除一段时间里的 Twin 运行记录，docs/spec/daemon.md § 26.8）。旧 daemon 没有这个字段，读作 false。
    #[serde(default)]
    pub twin_delete_runs: bool,
    /// 支持 `session.read_file`（读会话里「读文件」调用读的图片 / 文本，docs/protocol.md § 5.4）。旧 daemon 没有这个字段，读作 false。
    #[serde(default)]
    pub session_read_file: bool,
    /// 支持 `node.set_judge_backend` / `node.delete_judge_backend`，`node.info.judge.backends[]` 带 `remote_editable`。
    /// 旧 daemon 没有这个字段，读作 false。
    #[serde(default)]
    pub judge_backends: bool,
    /// 支持 `preview.set_port_allowed`，`preview.ports` 认 `include_blocked`。旧 daemon 没有这个字段，读作 false。
    #[serde(default)]
    pub preview_ports_admin: bool,
    /// 支持更新状态和 `node.update`。安装方式和机器级开关见 `node.info.update`。
    #[serde(default)]
    pub update: bool,
    /// 支持 `node.update_check`（立即检查新版本）。旧 daemon 没有这个字段，读作 false。
    #[serde(default)]
    pub update_check: bool,
    /// 支持本地直连（ADR-80）。旧 daemon 没有这个字段，读作 false。
    #[serde(default)]
    pub direct: bool,
}

/// 节点的 worktree 配置（`config.toml` 的 `[worktree]`），客户端据此决定新建会话的初始选择和分支名预览。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct NodeWorktreeSettings {
    /// git 项目里新会话默认在哪里工作。
    pub default_mode: crate::SessionWorkspaceMode,
    /// 新分支名的前缀（`anycon` → `anycon/<slug>`）；空串 = 不加前缀。
    pub branch_prefix: String,
}

/// 一个 workspace 根（ADR-45）。每个根下的一级子文件夹都是项目。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct WorkspaceRootInfo {
    /// canonical 绝对路径（根不可用时是展开后的配置值）。`workspace.create` / `clone` 的 `root` 取这里的值。
    pub path: String,
    /// 主根：放 `.scratch/`，不指定 `root` 时新项目建在这里。恰好有一个。
    pub primary: bool,
    /// 现在能用：daemon 启动时它是一个存在的目录，并且现在还在。不可用的根下的项目不出现在列表里，也不能在上面新建 / 克隆；
    /// 配置只在启动时读，修好（挂上外接盘）之后要重启 daemon。
    pub available: bool,
}

/// 附件的上限（`node.info`），客户端据此在上传之前就拒绝明显超限的文件。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct NodeAttachmentLimits {
    /// 单个附件的字节上限（`sessions.max_attachment_bytes`，热加载；这里是 `node.info` 被调用那一刻的值）。
    pub max_bytes: u64,
    /// 一条消息至多带几个附件。
    pub max_per_message: u32,
    /// 一条消息的附件字节合计上限。
    pub max_message_bytes: u64,
}

/// RPC 传输的发送设置；接收方始终接受压缩和未压缩消息。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct NodeTransportSettings {
    /// 达到阈值时尝试压缩，只有消息体变小才使用裸 DEFLATE。
    pub compression: bool,
    /// 最小明文字节数。远程编辑范围为 256–1048576，使用时也夹到此范围。
    pub compress_min_bytes: u64,
}

impl Default for NodeTransportSettings {
    fn default() -> Self {
        Self { compression: true, compress_min_bytes: 1024 }
    }
}

impl NodeTransportSettings {
    /// 发送时读取的有效阈值；手写配置超出远程编辑范围仍可加载。
    pub fn compress_min(&self) -> Option<usize> {
        self.compression.then(|| self.compress_min_bytes.clamp(256, 1048576) as usize)
    }
}

/// `node.info` 结果。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct NodeInfo {
    /// 当前已开启作为镜像源提供 agent。
    #[serde(default)]
    pub mirror_source: bool,
    /// 当前已开启使用其他节点的镜像 agent。
    #[serde(default)]
    pub mirror_target: bool,
    /// `[mirror] checks`：当前已开启替镜像设备执行检查（§ 30.22）。
    #[serde(default)]
    pub mirror_checks: bool,
    /// 当前 RPC 压缩设置；客户端按它决定发送方式，未知时使用默认值。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transport: Option<NodeTransportSettings>,
    pub node_id: DeviceId,
    pub name: String,
    /// 分组名（`[hub] group`）：名字相同的节点客户端合并显示；是标签，不是访问控制。为空或旧 daemon 时不给。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    pub version: String,
    pub protocol_version: u32,
    /// daemon 编译时的操作系统和架构，例如 `windows-x86_64`。
    pub platform: String,
    /// daemon 启动时读取的机器操作系统和架构；尚未读到或旧 daemon 时不给。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub os: Option<NodeOs>,
    /// 主根。多个根时看 `workspace_roots`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_root: Option<String>,
    /// 所有 workspace 根，主根在最前，额外根按配置顺序。老版本的 daemon 不给，客户端当作只有 `workspace_root` 一个。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub workspace_roots: Vec<WorkspaceRootInfo>,
    pub capabilities: NodeCapabilities,
    pub started_at_ms: TimestampMs,
    /// `capabilities.worktree` 为 true 时给出。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree: Option<NodeWorktreeSettings>,
    /// `capabilities.blobs` 为 true 时给出。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attachment_limits: Option<NodeAttachmentLimits>,
    /// 更新检查（ADR-57）知道有比这个 daemon 更新的正式版本时给出；没有更新的版本、检查关着、还没检查成功过，
    /// 以及旧 daemon，都不给。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub update_available: Option<NodeUpdateAvailable>,
    /// 当前机器的更新开关、安装方式和最近一次安装的状态。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub update: Option<NodeUpdateStatus>,
    /// 判断后端的脱敏状态。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub judge: Option<crate::JudgeInfo>,
    /// `[twin] accept_links`：这个节点现在接受别的节点的 Twin 连接（docs/spec/daemon.md § 27.2）。旧 daemon 没有这个字段，读作 `false`。
    #[serde(default)]
    pub twin_accept_links: bool,
    /// 本地直连常开且在监听时给出；试用窗口和 Twin 设备都不给。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub direct: Option<NodeDirect>,
}

/// 机器的操作系统和 CPU 架构，仅随端到端的 `node.info` 返回。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct NodeOs {
    /// 给人看的系统名，例如 `Windows 11 Pro`、`macOS 27.2` 或 `Ubuntu 26.04`。
    pub name: String,
    /// 系统版本号，例如 `11 (26300)`；读不到时不给。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// 机器本身的 CPU 架构，采用 Rust 的写法，例如 `x86_64` 或 `aarch64`。
    pub arch: String,
    /// daemon 程序的架构，只在与机器架构不同时给出。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub daemon_arch: Option<String>,
}

/// `node.info` 中常开的本地直连监听。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct NodeDirect {
    pub port: u16,
}

/// `node.direct_open` 的结果。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct NodeDirectOpenResult {
    pub port: u16,
    /// 试用窗口的截止时间；已经常开时不给。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at_ms: Option<TimestampMs>,
}

/// `node.direct_close` 的参数。
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, schemars::JsonSchema)]
pub struct NodeDirectCloseParams {
    /// 为 true 时只关闭试用窗口；缺省或为 false 时也可关闭常开的监听。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trial_only: Option<bool>,
}

/// 有更新的版本（`node.info.update_available`）。daemon 只在 `latest` 是严格的 `X.Y.Z` 且比自己的版本新时给出；
/// `url` 由 daemon 用版本号拼出来，不取 anycon.ai 回应里的链接。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct NodeUpdateAvailable {
    /// 最新的正式版本，`X.Y.Z`，不带 `v`。
    pub latest: String,
    /// 这个版本的发布页：总是 `https://github.com/anycon-ai/anycon/releases/tag/v<latest>`。
    pub url: String,
    /// 得到这个结果的那次检查的时间。
    pub checked_at_ms: TimestampMs,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum UpdateManagedBy {
    Installer,
    Homebrew,
    Cargo,
    Dev,
    Readonly,
    Unmanaged,
    Root,
    Unsupported,
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum UpdatePhase {
    #[default]
    Idle,
    Downloading,
    Verifying,
    WaitingForIdle,
    Installing,
    RollingBack,
    Updated,
    RolledBack,
    Failed,
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum UpdateReason {
    RemoteDisabled,
    NoUpdate,
    Busy,
    AlreadyRolledBack,
    UnsupportedInstallation,
    CheckFailed,
    /// 节点关了更新检查（`update.check = false`、环境变量或开发构建）；远程设备不能代替机器的主人打开它。
    CheckDisabled,
    DownloadFailed,
    ProvenanceFailed,
    InvalidArchive,
    VersionProbeFailed,
    InstallFailed,
    Interrupted,
    StartupFailed,
    HealthTimeout,
    SnapshotFailed,
    RestoreFailed,
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct UpdateRollback {
    pub version: String,
    pub reason: UpdateReason,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct NodeUpdateStatus {
    pub managed_by: UpdateManagedBy,
    pub auto: bool,
    pub remote: bool,
    pub phase: UpdatePhase,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<UpdateReason>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_rollback: Option<UpdateRollback>,
    /// 最近一次成功检查的时间；从没成功过则省略。旧 daemon 没有这个字段。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_check_ms: Option<TimestampMs>,
    /// 节点现在没在检查新版本（`update.check` 关着等）。旧 daemon 没有这个字段，读作 false。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub check_disabled: bool,
}

/// 更新状态变化时发送，也是 `node.update_check` 的结果。字段缺省表示对应的 `node.info` 中也没有已知更新。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct NodeUpdateChanged {
    pub update: NodeUpdateStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub update_available: Option<NodeUpdateAvailable>,
}

/// 已配对的客户端设备（daemon 视角）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct PeerDevice {
    pub device_id: DeviceId,
    pub name: String,
    pub kind: DeviceKind,
    /// Noise 静态公钥的指纹（短 hex）。
    pub fingerprint: String,
    pub paired_at_ms: TimestampMs,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_seen_ms: Option<TimestampMs>,
    pub online: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct NodeDevicesResult {
    pub devices: Vec<PeerDevice>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct NodeRevokeDeviceParams {
    pub device_id: DeviceId,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct NodePairBeginParams {
    /// `true`（缺省）= 16 位短码（约 79 bit；链接、二维码、默认都是它）；`false` = 8 位（约 40 bit），
    /// 只适合在自建 hub 上手输（ADR-29 修订：拿到 match_id 的恶意 hub 可以离线穷举 8 位短码）。
    #[serde(default = "default_true")]
    pub long: bool,
}

impl Default for NodePairBeginParams {
    fn default() -> Self {
        Self { long: true }
    }
}

fn default_true() -> bool {
    true
}

/// `node.pair_begin` 结果。短码由 daemon 本地生成，hub 只拿到 match id。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct NodePairBeginResult {
    /// `XXXX-XXXX` 或 `XXXX-XXXX-XXXX-XXXX`。
    pub code: String,
    pub expires_at_ms: TimestampMs,
    /// `${hub_public_url}/pair#code=XXXX-XXXX`。短码放在 URL fragment 里，浏览器不会把它发给 hub。
    pub link: String,
}

/// `pair.ack`：握手完成且 `PairDone` 之后，daemon 经新建立的 Noise 传输发给 joiner 的第一条通知。
/// joiner 校验 `peer_id == 自己的正式 id`、`node_id == PairDone.peer` 后才落盘节点。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct PairAck {
    /// daemon 的正式 device id。
    pub node_id: DeviceId,
    /// hub 告诉 daemon 的 joiner 正式 id。
    pub peer_id: DeviceId,
    pub name: String,
    pub version: String,
    /// daemon 静态公钥指纹（joiner 可与握手得到的对比）。
    pub fingerprint: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, schemars::JsonSchema)]
pub struct SessionCounts {
    pub queued: u32,
    pub running: u32,
    pub waiting_permission: u32,
    pub idle: u32,
    pub ended: u32,
    pub error: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct NodeStats {
    pub uptime_ms: u64,
    pub hub_connected: bool,
    pub peers_online: u32,
    pub sessions: SessionCounts,
    pub agent_processes: u32,
    pub db_bytes: u64,
    pub disk_free_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct DoctorCheck {
    pub id: String,
    pub ok: bool,
    pub detail: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fix: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct NodeDoctorResult {
    pub checks: Vec<DoctorCheck>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, schemars::JsonSchema)]
pub struct NodeAuditParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since_ms: Option<TimestampMs>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_id: Option<DeviceId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct AuditEntry {
    pub ts_ms: TimestampMs,
    pub device_id: DeviceId,
    pub device_name: String,
    pub action: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    #[serde(default)]
    pub detail: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct NodeAuditResult {
    pub entries: Vec<AuditEntry>,
}

/// `node.set_agent_defaults`：写 `config.agents.<id>.default_*`。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct NodeSetAgentDefaultsParams {
    pub agent: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub options: Option<serde_json::Map<String, Value>>,
}

/// 一项配置能不能被远程客户端改（ADR-43）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ConfigEditable {
    /// 任意改（在取值约束之内）。
    Any,
    /// 收紧不需要确认；放宽（开关 `false` → `true`、列表多出条目、保留期变短……每个键自己的判断）要在
    /// `node.set_config` 里带节点口令作为主人确认（`password`），或者在节点机器上 `anycon config set`。
    /// 旧版本的 daemon 不收口令：放宽一律拒绝（`tighten_only`）。
    TightenOnly,
    /// 远程只能关掉；打开要在节点机器上 `anycon config set`，带节点口令也不行（`forbidden`，`data.reason = "local_only"`）。
    LocalOnly,
    /// 只读：不在白名单里的键不会出现在列表里；出现在这里的 `no` 是被 `ANYCON_*` 环境变量覆盖的键
    /// （环境变量盖过文件，远程改了也不生效）。
    No,
}

/// 配置值的类型，客户端据此选控件。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ConfigValueKind {
    /// JSON 布尔。
    Bool,
    /// JSON 整数，范围见 [`ConfigItem::min`] / [`ConfigItem::max`]。
    Int,
    /// 时长字符串（`30s`、`20m`、`2h`、`7d`，纯数字按秒；`0` 在有「不限」含义的键上表示不限），范围（毫秒）见 `min` / `max`。
    Duration,
    /// 字符串，取值是 [`ConfigItem::options`] 之一。
    Enum,
    /// 自由文本，长度（字符数）上限见 `max`；内容另有键自己的规则，不合法时 `node.set_config` 回 `invalid`。
    Text,
    /// 字符串数组（JSON `["a","b"]`），`max` 是条目数上限；每个条目另有键自己的规则。
    /// 只有 `node.get_config` / `node.set_config` 带 `extended: true` 时才返回这类项（旧客户端不认识这个种类）。
    List,
}

/// `node.get_config` 的一项：一个可以远程查看的配置键。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct ConfigItem {
    /// 点分隔的键，和 `config.toml` 一致（`sessions.max_concurrent`）。
    pub key: String,
    /// 当前生效的值（默认值 → 文件 → 环境变量合并后的结果）：布尔、整数或字符串，类型见 `kind`。
    pub value: Value,
    pub kind: ConfigValueKind,
    pub editable: ConfigEditable,
    /// 被 `ANYCON_*` 环境变量覆盖（`log.level` 还包括 `ANYCON_LOG` / `RUST_LOG`）。为真时 `editable` 一定是 `no`。
    #[serde(default)]
    pub env_override: bool,
    /// `kind = enum` 时允许的取值。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<String>,
    /// 取值下限：`int` 是数值，`duration` 是毫秒，`text` 不用。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min: Option<u64>,
    /// 取值上限：`int` 是数值，`duration` 是毫秒，`text` 是字符数，`list` 是条目数。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<u64>,
}

/// `node.get_config` 参数。整个参数对象可以省略（等于全部缺省）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, schemars::JsonSchema)]
pub struct NodeGetConfigParams {
    /// 返回全部项。缺省 `false`：只返回已发布的客户端认识的项，也就是去掉 `kind = list` 的项和非开关（`kind` 不是 `bool`）的
    /// `tighten_only` 项——旧客户端不认识 `list`，并且把 `tighten_only` 一律当成「只能关掉的开关」。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub extended: bool,
}

/// 主人确认（节点口令）现在能不能用。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum OwnerConfirmStatus {
    /// 节点口令是在本机设的：放宽类的改动带上它就行。`retry_after_ms` 有值 = 连续输错太多次，正在退避。
    Ready,
    /// 节点没有设口令：放宽类的改动要先在本机 `anycon passwd`（或者先远程设一个口令，之后还要在本机重设一次它才算数）。
    Unset,
    /// 有口令，但它是远程设的，不能当主人确认：要在节点机器上 `anycon passwd` 重设一次。
    Untrusted,
}

/// 节点的主人确认状态（`node.get_config` / `node.set_config` 的结果里）。旧 daemon 没有这个字段 = 不支持主人确认。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct OwnerConfirm {
    pub status: OwnerConfirmStatus,
    /// `status = ready` 且连续输错太多次时：还要等多久才接受下一次确认。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_after_ms: Option<u64>,
}

/// `node.get_config` / `node.set_config` 的结果：白名单里的全部配置项（顺序固定，按段分组）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct NodeConfigResult {
    pub items: Vec<ConfigItem>,
    /// 主人确认的状态；旧 daemon 不给 = 不支持（放宽类的改动只能在机器上做）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_confirm: Option<OwnerConfirm>,
}

/// `node.set_config` 的一项改动。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct ConfigChange {
    pub key: String,
    /// 新值，JSON 类型要和该键的 `kind` 一致（布尔、整数、字符串）。
    pub value: Value,
}

/// `node.set_config` 参数。所有改动先校验，任何一项不合法就一项都不写。
///
/// 错误：
/// - 键不在白名单、被环境变量覆盖 → `forbidden`（`data.field` 是键，`data.reason` 是 `not_editable` / `env_override`）；
/// - 值的类型或取值不合法、键重复、`changes` 为空 → `invalid`（`data.field` 是键）；
/// - 有放宽类的改动（`TightenOnly` 的键往宽松方向改）而主人确认没通过 → `forbidden`，`data.field` 是第一个放宽的键，
///   `data.reason` 是 `owner_required`（没带 `password`）/ `owner_password_unset`（节点没有口令）/ `owner_password_untrusted`
///   （口令是远程设的）/ `owner_backoff`（连续输错太多次，`data.retry_after_ms` 是还要等多久）/ `owner_wrong_password`。
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct NodeSetConfigParams {
    pub changes: Vec<ConfigChange>,
    /// 节点口令，主人确认用。只有放宽类的改动才会校验；没有放宽类的改动时忽略。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password: Option<String>,
    /// 返回的 `items` 是否包含全部项（同 [`NodeGetConfigParams::extended`]）。写白名单里的键不受这个标志限制。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub extended: bool,
}

impl std::fmt::Debug for NodeSetConfigParams {
    /// 口令不进 Debug 输出（日志、panic 信息）。
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NodeSetConfigParams")
            .field("changes", &self.changes)
            .field("password", &self.password.as_ref().map(|_| "<redacted>"))
            .field("extended", &self.extended)
            .finish()
    }
}

/// 日志级别，`node.logs` 的最低级别过滤。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum NodeLogLevel {
    Trace,
    Debug,
    Info,
    Warn,
    Error,
}

/// `node.logs` 参数。
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, schemars::JsonSchema)]
pub struct NodeLogsParams {
    /// 最多返回多少行，缺省 200，最大 1000（超出按 1000）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lines: Option<u32>,
    /// 最低级别：只返回这个级别及更高级别的行。缺省 = 不过滤。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level: Option<NodeLogLevel>,
}

/// `node.logs` 结果。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct NodeLogsResult {
    /// 日志行，旧的在前、新的在后；每行最多 2 KiB（超出的截断，行尾加 `…`）。
    pub lines: Vec<String>,
    /// 还有更早的行没有返回（行数到了上限，或扫描的日志量到了上限）。
    pub truncated: bool,
}

/// 空参数 / 空结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, schemars::JsonSchema)]
pub struct Empty {}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn flow_capabilities_default_to_false() {
        let mut value = serde_json::to_value(NodeCapabilities::default()).unwrap();
        value.as_object_mut().unwrap().remove("flow_routing");
        value.as_object_mut().unwrap().remove("flow_parallel");
        value.as_object_mut().unwrap().remove("flow_follow_up");
        value.as_object_mut().unwrap().remove("flow_rework");
        value.as_object_mut().unwrap().remove("todo_run_guard");
        let mut caps: NodeCapabilities = serde_json::from_value(value).unwrap();
        assert!(
            !caps.flow_routing
                && !caps.flow_parallel
                && !caps.flow_follow_up
                && !caps.todo_run_guard
                && !caps.flow_rework
        );
        caps.flow_parallel = true;
        let value = serde_json::to_value(&caps).unwrap();
        assert_eq!(value["flow_parallel"], true);
        assert_eq!(serde_json::from_value::<NodeCapabilities>(value).unwrap(), caps);
    }

    #[test]
    fn node_info_accepts_future_update_values() {
        let info: NodeInfo = serde_json::from_value(json!({
            "node_id": "00".repeat(16),
            "name": "node",
            "version": "2.0.0",
            "protocol_version": 1,
            "platform": "linux-x86_64",
            "capabilities": NodeCapabilities::default(),
            "started_at_ms": 0,
            "update": {
                "managed_by": "future_installation",
                "auto": false,
                "remote": true,
                "phase": "future_phase",
                "reason": "future_reason",
                "last_rollback": { "version": "3.0.0", "reason": "future_rollback_reason" }
            }
        }))
        .unwrap();
        let update = info.update.unwrap();
        assert_eq!(update.managed_by, UpdateManagedBy::Unknown);
        assert_eq!(update.phase, UpdatePhase::Unknown);
        assert_eq!(update.reason, Some(UpdateReason::Unknown));
        assert_eq!(update.last_rollback.unwrap().reason, UpdateReason::Unknown);
    }

    #[test]
    fn node_info_transport_is_optional_and_roundtrips() {
        let mut base = json!({"node_id":"node", "name":"node", "version":"test", "protocol_version":1,
            "platform":"test", "capabilities": NodeCapabilities::default(), "started_at_ms":0});
        let caps = base["capabilities"].as_object_mut().unwrap();
        caps.remove("mirror_source");
        caps.remove("mirror_target");
        let mut info: NodeInfo = serde_json::from_value(base).unwrap();
        assert!(!info.mirror_source && !info.mirror_target);
        assert!(!info.capabilities.mirror_source && !info.capabilities.mirror_target);
        assert!(info.transport.is_none());
        assert!(serde_json::to_value(&info).unwrap().get("transport").is_none());
        info.transport = Some(NodeTransportSettings::default());
        let encoded = serde_json::to_value(&info).unwrap();
        assert_eq!(encoded["transport"], json!({"compression":true,"compress_min_bytes":1024}));
        assert_eq!(serde_json::from_value::<NodeInfo>(encoded).unwrap(), info);
    }

    #[test]
    fn node_info_os_is_optional_and_roundtrips() {
        let base = json!({"node_id":"node", "name":"node", "version":"test", "protocol_version":1,
            "platform":"windows-x86_64", "capabilities": NodeCapabilities::default(), "started_at_ms":0});
        let mut info: NodeInfo = serde_json::from_value(base).unwrap();
        assert!(info.os.is_none());
        assert!(serde_json::to_value(&info).unwrap().get("os").is_none());

        for os in [
            json!({ "name": "Windows 11 Pro", "version": "11 (26300)", "arch": "aarch64", "daemon_arch": "x86_64" }),
            json!({ "name": "Windows", "arch": "x86_64" }),
        ] {
            info.os = Some(serde_json::from_value(os.clone()).unwrap());
            let encoded = serde_json::to_value(&info).unwrap();
            assert_eq!(encoded["os"], os);
            assert_eq!(serde_json::from_value::<NodeInfo>(encoded).unwrap(), info);
        }
    }

    #[test]
    fn node_info_direct_is_optional_and_roundtrips() {
        let base = json!({"node_id":"node", "name":"node", "version":"test", "protocol_version":1,
            "platform":"test", "capabilities":{"workspace":true,"fs":true,"search":true,"blobs":true,"audit":true},
            "started_at_ms":0});
        let mut info: NodeInfo = serde_json::from_value(base).unwrap();
        assert!(!info.capabilities.direct);
        assert_eq!(info.direct, None);
        assert!(serde_json::to_value(&info).unwrap().get("direct").is_none());

        let port = *crate::DIRECT_PORTS.start();
        info.capabilities.direct = true;
        info.direct = Some(NodeDirect { port });
        let encoded = serde_json::to_value(&info).unwrap();
        assert_eq!(encoded["direct"], json!({ "port": port }));
        assert_eq!(serde_json::from_value::<NodeInfo>(encoded).unwrap(), info);
    }
}
