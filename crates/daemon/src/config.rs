//! 配置：`config.toml`（figment：默认值 → 文件 → `ANYCON_*` 环境变量）与目录布局，以及热加载。
//!
//! 键见 docs/spec/daemon.md § 3。环境变量用双下划线表示层级：`ANYCON_SESSIONS__MAX_CONCURRENT=2`。
//! `ANYCON_HOME` / `ANYCON_LOG` / `ANYCON_MOCK_AGENT` / `ANYCON_UPDATE_CHECK` 不是配置键（`ANYCON_MOCK_AGENT=1` 等价于
//! `agents.mock.enabled = true`；`ANYCON_UPDATE_CHECK` 由 [`crate::update`] 读，见 ADR-57）。

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anycon_agent_api::AdapterConfig;
use figment::providers::{Env, Format, Serialized, Toml};
use figment::Figment;
use serde::{Deserialize, Serialize};
use tokio::sync::watch;

pub mod judge;
pub use crate::integrations::gateway::{GatewayConfig, PassthroughConfig};
pub use judge::{JudgeBackendConfig, JudgeConfig, MAX_TIMEOUT_SECS as JUDGE_MAX_TIMEOUT_SECS};

use crate::util::{expand_tilde, home_dir, parse_duration, parse_size};

/// 目录布局（docs/spec/cli.md § 2）。
#[derive(Debug, Clone)]
pub struct Paths {
    pub home: PathBuf,
}

impl Paths {
    pub fn new(home: impl Into<PathBuf>) -> Self {
        Self { home: home.into() }
    }

    /// `ANYCON_HOME`，否则 `~/.anycon`。
    pub fn from_env() -> Self {
        if let Some(h) = std::env::var_os("ANYCON_HOME").filter(|s| !s.is_empty()) {
            return Self::new(expand_tilde(&h.to_string_lossy()));
        }
        Self::new(home_dir().unwrap_or_else(|| PathBuf::from(".")).join(".anycon"))
    }

    pub fn config_toml(&self) -> PathBuf {
        self.home.join("config.toml")
    }
    pub fn db(&self) -> PathBuf {
        self.home.join("daemon.db")
    }
    /// 主 workspace 不可用时的临时会话目录，与数据目录同级。
    pub fn fallback_scratch(&self) -> PathBuf {
        let mut name = self.home.file_name().unwrap_or_else(|| std::ffi::OsStr::new("anycon")).to_os_string();
        name.push("-scratch");
        self.home.with_file_name(name)
    }
    pub fn keys_dir(&self) -> PathBuf {
        self.home.join("keys")
    }
    pub fn node_key(&self) -> PathBuf {
        self.keys_dir().join("node.key")
    }
    pub fn device_token(&self) -> PathBuf {
        self.keys_dir().join("device-token")
    }
    /// `device-token` 签发时间（Unix 毫秒，十进制文本）：配对 / 接入拿到 token 或最近一次轮换的时刻。
    pub fn device_token_issued_at(&self) -> PathBuf {
        self.keys_dir().join("device-token-issued-at")
    }
    pub fn device_id(&self) -> PathBuf {
        self.keys_dir().join("device-id")
    }
    pub fn peers_json(&self) -> PathBuf {
        self.home.join("peers.json")
    }
    /// 本机通道（ADR-27）：unix 是 `<home>/daemon.sock`；Windows 是命名管道 `\\.\pipe\anycon-<hash>`，名字由数据目录的规范路径
    /// （目录还不存在时用绝对路径；不区分大小写、`/` 和 `\` 同等）决定：同一个目录的不同写法（短文件名、大小写、符号链接）
    /// 得到同一个名字，不同的 `ANYCON_HOME` 不会撞到一起。
    pub fn sock(&self) -> PathBuf {
        if cfg!(windows) {
            use sha2::Digest;
            let abs = crate::sys::canonicalize(&self.home)
                .or_else(|_| std::path::absolute(&self.home))
                .unwrap_or_else(|_| self.home.clone());
            let key = abs.to_string_lossy().replace('/', "\\").trim_end_matches('\\').to_lowercase();
            let digest = sha2::Sha256::digest(key.as_bytes());
            PathBuf::from(format!(r"\\.\pipe\anycon-{}", hex::encode(&digest[..8])))
        } else {
            self.home.join("daemon.sock")
        }
    }
    pub fn lock(&self) -> PathBuf {
        self.home.join("daemon.lock")
    }
    pub fn logs_dir(&self) -> PathBuf {
        self.home.join("logs")
    }
    /// 附件（blob，ADR-35）：正式文件 `<blob_id>.<ext>`。
    pub fn blobs_dir(&self) -> PathBuf {
        self.home.join("blobs")
    }
    /// 上传中的 `<blob_id>.part`；启动时清空。
    pub fn blobs_tmp(&self) -> PathBuf {
        self.blobs_dir().join("tmp")
    }
    pub fn probe_scratch(&self) -> PathBuf {
        self.home.join("tmp").join("probe")
    }
    /// Twin 设备（这个节点的 Twin 去使用别的节点时的身份，docs/spec/daemon.md § 27.1）的目录：和 CLI 的客户端设备同一种文件格式，
    /// 只有 daemon 进程读写。
    pub fn twin_dir(&self) -> PathBuf {
        self.home.join("twin")
    }
    /// 作为镜像设备使用别的节点时的身份和配对记录。
    pub fn mirror_dir(&self) -> PathBuf {
        self.home.join("mirror")
    }
    /// CLI 作为客户端设备时的目录：`client/<hub-host>/`。
    pub fn client_dir(&self, hub_host: &str) -> PathBuf {
        let safe: String =
            hub_host.chars().map(|c| if c.is_ascii_alphanumeric() || c == '.' || c == '-' { c } else { '_' }).collect();
        self.home.join("client").join(safe)
    }
}

/// `hub.group` 的字符数上限。
pub const NODE_GROUP_MAX_CHARS: u64 = 40;

/// 控制字符，或 U+2028 / U+2029（行分隔符，不算控制字符）。清单标题、项目名和分组名都按「单行」处理。
pub fn is_line_break_or_control(c: char) -> bool {
    c.is_control() || matches!(c, '\u{2028}' | '\u{2029}')
}

/// `hub.group` 的格式：≤ [`NODE_GROUP_MAX_CHARS`] 个 Unicode 码点的单行文本，不含控制字符。远程写入、`config set` 和手写的
/// `config.toml` 同一条规则（[`Config::validate`]）。
pub fn validate_node_group(s: &str) -> Result<(), String> {
    if s.chars().count() as u64 > NODE_GROUP_MAX_CHARS {
        return Err(format!("at most {NODE_GROUP_MAX_CHARS} characters"));
    }
    if s.chars().any(is_line_break_or_control) {
        return Err("must be a single line without control characters".into());
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct HubConfig {
    pub url: Option<String>,
    pub name: Option<String>,
    /// 分组名（docs/spec/daemon.md § 21.7）：≤ [`NODE_GROUP_MAX_CHARS`] 个字符，缺省为空。客户端把分组名相同的节点合并显示，
    /// 它是标签，不是访问控制。热加载，可以远程改。
    pub group: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct WorkspaceConfig {
    /// 主根（ADR-45）：放 `.scratch/`，新项目缺省建在这里；它下面的一级子文件夹是项目（ADR-9）。
    pub root: String,
    /// 额外的 workspace 根（绝对路径或 `~` / `~/…`），每个根下的一级子文件夹同样是项目。**启动时读一次，改了要重启**：
    /// 额外根之间、和主根之间不能相同或嵌套，不能在数据目录里或包含数据目录，不能是文件系统根（违反则 daemon 拒绝启动，
    /// 见 [`crate::wsroots`]）；目录不存在或不是目录（外接盘没插）时跳过并 warn。
    pub extra_roots: Vec<String>,
    /// 可以关联为项目 / 可以被 `workspace.browse` 浏览的本机目录范围（ADR-33）。每项是绝对路径或 `~` / `~/…`
    /// （按 daemon 环境的 `HOME` 展开）；`[]` = 关闭「关联已有目录」。热加载：每次调用读最新值。
    ///
    /// 范围之内还有三道规则（[`crate::linkrules`]）：隐藏目录（路径里从所在 root 往下有以 `.` 开头的段）、内置拒绝表
    /// （`~/.ssh`、`~/Library`、`/etc`…）、绝对拒绝（workspace 根、数据目录、文件系统根）。前两道可以靠把目录（或它所在的隐藏 /
    /// 敏感目录）显式写进这个列表放行；第三道不能。
    pub link_roots: Vec<String>,
    pub trash_retention_days: u32,
    pub scratch_retention_days: u32,
}

impl Default for WorkspaceConfig {
    fn default() -> Self {
        Self {
            root: "~/anycon".into(),
            extra_roots: Vec::new(),
            link_roots: vec!["~".into()],
            trash_retention_days: 30,
            scratch_retention_days: 7,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SessionsConfig {
    pub max_concurrent: usize,
    pub idle_timeout: String,
    pub max_attachment_bytes: String,
    pub history_retention: String,
}

impl Default for SessionsConfig {
    fn default() -> Self {
        Self {
            max_concurrent: 6,
            idle_timeout: "20m".into(),
            max_attachment_bytes: "10MiB".into(),
            history_retention: "forever".into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PermissionsConfig {
    pub allow_dangerous_modes: bool,
    pub request_timeout: String,
    /// 允许客户端在 `session.create` / `set_settings` 里带 `settings.env`（ADR-31，默认关）。
    /// 开启后每个键还要同时满足：在 `session_env_allow` 里、过 `anycon_agent_api::env_key_allowed`（黑名单兜底）、
    /// 不覆盖运维在 `agents.env` 里配置的键。
    pub allow_session_env: bool,
    /// 客户端可以按会话设置的环境变量名（ADR-31 的允许列表）：精确键名，或以 `*` 结尾的前缀（`FEATURE_*`）；
    /// 大小写敏感；**默认空 = 一个都不允许**（裸 `*` 不是通配）。只有 `allow_session_env = true` 时才有意义。
    pub session_env_allow: Vec<String>,
}

impl Default for PermissionsConfig {
    fn default() -> Self {
        Self {
            allow_dangerous_modes: true,
            request_timeout: "0".into(),
            allow_session_env: false,
            session_env_allow: Vec::new(),
        }
    }
}

/// `[worktree]`：每会话 worktree（ADR-34，docs/spec/daemon.md § 3 / § 10.1）。整段热加载。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct WorktreeConfig {
    /// git 项目里新会话的初始选择：`worktree` | `local`。只影响客户端的初始选择；线路上不带 `workspace` 时总是 local。
    pub default: String,
    /// 新分支名 `<prefix>/<slug>`；空串 = 不加前缀。允许 `[A-Za-z0-9._-]`，1–40 个字符，不能是 `main` / `master` / `HEAD`。
    pub branch_prefix: String,
    /// 分支的 PR 合并 / 关闭后自动归档会话（要装好并登录 `gh`）。
    pub auto_archive_on_pr_close: bool,
    /// `.worktreeinclude` 复制的文件数上限。
    pub include_max_files: u64,
    /// `.worktreeinclude` 复制的总字节数上限。
    pub include_max_bytes: String,
}

impl Default for WorktreeConfig {
    fn default() -> Self {
        Self {
            default: "worktree".into(),
            branch_prefix: "anycon".into(),
            auto_archive_on_pr_close: false,
            include_max_files: 10_000,
            include_max_bytes: "1GiB".into(),
        }
    }
}

/// `worktree.branch_prefix` 的校验：空串，或 `[A-Za-z0-9._-]{1,40}` 且拼出来是合法的分支名开头
/// （不能是 `main` / `master` / `HEAD`，不以 `.` / `-` 开头，不以 `.` 或 `.lock` 结尾，不含 `..`）。
pub fn validate_branch_prefix(p: &str) -> Result<(), String> {
    if p.is_empty() {
        return Ok(());
    }
    if p.len() > 40 {
        return Err("at most 40 characters".into());
    }
    if !p.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-')) {
        return Err("only letters, digits, '.', '_' and '-' are allowed".into());
    }
    if matches!(p, "main" | "master" | "HEAD") {
        return Err("must not be main, master or HEAD".into());
    }
    if p.starts_with(['.', '-']) || p.ends_with('.') || p.ends_with(".lock") || p.contains("..") {
        return Err("is not usable as the start of a git branch name".into());
    }
    Ok(())
}

/// `[enroll]`：账号内接入（ADR-36，docs/spec/daemon.md § 3 / § 15.1）。整段热加载。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct EnrollConfig {
    /// 接受扫码批准和接入码；`false` = 这两种都 `method_disabled`，只能短码配对或节点口令。
    pub approval: bool,
    /// 设了节点口令时接受口令接入；`false` = 口令接入 `method_disabled`。口令本身用 `anycon passwd` 设，不写在配置里。
    pub password: bool,
}

impl Default for EnrollConfig {
    fn default() -> Self {
        Self { approval: true, password: true }
    }
}

/// `[preview]`：dev server 预览（ADR-39，docs/spec/daemon.md § 3 / § 19）。整段热加载。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PreviewConfig {
    /// `false` = 不签发票据、断开全部预览隧道；`node.info.capabilities.preview` 跟着变。
    pub enabled: bool,
    /// 会话之外额外允许预览的本机端口（1–65535）。
    pub allow_ports: Vec<u32>,
    /// 预览票据的有效期，5m–7d。
    pub ticket_ttl: String,
}

impl Default for PreviewConfig {
    fn default() -> Self {
        Self { enabled: true, allow_ports: Vec::new(), ticket_ttl: "24h".into() }
    }
}

/// `preview.ticket_ttl` 的下限和上限。
pub const PREVIEW_TTL_MIN: Duration = Duration::from_secs(5 * 60);
pub const PREVIEW_TTL_MAX: Duration = Duration::from_secs(7 * 24 * 3600);

/// `[rules]`：决策档案的规则注入（docs/spec/daemon.md § 3 / § 23.5）。整段热加载。
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct RulesConfig {
    /// `true` = 手动开的会话（`session.create`）也注入生效的规则；缺省 `false`，只有清单派发的会话注入。
    pub inject_manual_sessions: bool,
    /// 空闲会话的自动提炼开关。
    pub extract_auto: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct NotifyConfig {
    /// always | when_unwatched | never
    pub turn_finished: String,
    pub session_idle_after: String,
}

impl Default for NotifyConfig {
    fn default() -> Self {
        Self { turn_finished: "when_unwatched".into(), session_idle_after: "30m".into() }
    }
}

/// `[update]`：更新检查与安装（docs/spec/daemon.md § 24）。热加载。仅机器主人可以改。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct UpdateConfig {
    /// `false` = daemon 不向 anycon.ai 请求版本信息。环境变量 `ANYCON_UPDATE_CHECK=0` 同样关掉它（[`crate::update`]）。
    pub check: bool,
    /// 自动安装发现的正式版本。
    pub auto: bool,
    /// 允许普通已配对设备触发安装已知的新版本。
    pub remote: bool,
}

impl Default for UpdateConfig {
    fn default() -> Self {
        Self { check: true, auto: false, remote: true }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LogConfig {
    pub level: String,
    pub retention_days: u32,
}

impl Default for LogConfig {
    fn default() -> Self {
        Self { level: "info".into(), retention_days: 7 }
    }
}

/// `[agents]`：标量键（`env_from_login_shell` 等）和 `[agents.<id>]` 子表混在同一张表里，
/// 所以反序列化走中间形态再分拣。ACP agent 单独放在 `[agents.acp.<name>]` 下（`acp`）。
#[derive(Debug, Clone, Serialize)]
pub struct AgentsConfig {
    pub env_from_login_shell: bool,
    pub probe_interval: String,
    pub probe_timeout: String,
    /// 追加到所有 agent 子进程的环境。
    pub env: HashMap<String, String>,
    #[serde(flatten)]
    pub agent: BTreeMap<String, AdapterConfig>,
    /// `[agents.acp.<name>]`：ACP agent（docs/spec/daemon.md § 5.7）。内置注册表里的每一个都有一项（缺省启用，命令取注册表里的），
    /// 文件里的段按键覆盖；也可以加注册表里没有的（那样必须写 `command`）。
    pub acp: BTreeMap<String, AdapterConfig>,
}

/// 内置的真实 agent：没有 `[agents.<id>]` 段也参与探测（没装就是 `not_installed`），写 `enabled = false` 才关。
/// `mock` 不在其中：它只在显式开启时出现。ACP agent 见 [`AgentsConfig::acp`]。
pub const BUILTIN_AGENTS: &[&str] = &["claude-code", "codex", anycon_adapters::acp::ANTIGRAVITY_ID];

/// 缺省的 `agents` 子表：每个内置 agent 一项，`enabled = true`，其余缺省。文件里的段按键覆盖它。
fn builtin_agent_defaults() -> BTreeMap<String, AdapterConfig> {
    BUILTIN_AGENTS.iter().map(|id| ((*id).to_string(), AdapterConfig { enabled: true, ..Default::default() })).collect()
}

/// 注册表里没有用户改动的 ACP agent 的配置：启用，其余缺省。
fn acp_default() -> AdapterConfig {
    AdapterConfig { enabled: true, ..Default::default() }
}

/// 缺省的 `agents.acp` 子表：注册表里每个 agent 一项。
fn acp_defaults() -> BTreeMap<String, AdapterConfig> {
    anycon_adapters::acp::registry_ids().map(|id| (id.to_string(), acp_default())).collect()
}

impl Default for AgentsConfig {
    fn default() -> Self {
        Self {
            env_from_login_shell: true,
            probe_interval: "30m".into(),
            probe_timeout: "60s".into(),
            env: HashMap::new(),
            agent: builtin_agent_defaults(),
            acp: acp_defaults(),
        }
    }
}

impl PartialEq for AgentsConfig {
    fn eq(&self, other: &Self) -> bool {
        let canon = |c: &Self| serde_json::to_value(c).map(|v| crate::util::canonical_json(&v)).unwrap_or_default();
        canon(self) == canon(other)
    }
}

#[derive(Deserialize)]
struct RawAgents {
    #[serde(default = "yes")]
    env_from_login_shell: bool,
    #[serde(default = "ten_min")]
    probe_interval: String,
    #[serde(default = "sixty_s")]
    probe_timeout: String,
    #[serde(default)]
    env: HashMap<String, String>,
    #[serde(flatten)]
    rest: BTreeMap<String, serde_json::Value>,
}

fn yes() -> bool {
    true
}
fn ten_min() -> String {
    "10m".into()
}
fn sixty_s() -> String {
    "60s".into()
}

impl<'de> Deserialize<'de> for AgentsConfig {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        use serde::de::Error;
        let raw = RawAgents::deserialize(d)?;
        // 内置 agent 先放缺省项（不经过 figment 的缺省层、直接反序列化时也一样），文件里的段覆盖它
        let mut agent = builtin_agent_defaults();
        let mut acp = acp_defaults();
        for (k, v) in raw.rest {
            if !v.is_object() {
                // 未知的标量键：忽略（向前兼容）
                continue;
            }
            if k == "acp" {
                let table: BTreeMap<String, serde_json::Value> =
                    serde_json::from_value(v).map_err(|e| D::Error::custom(format!("agents.acp: {e}")))?;
                for (name, entry) in table {
                    anycon_adapters::acp::validate_name(&name)
                        .map_err(|e| D::Error::custom(format!("agents.acp.{name}: {e}")))?;
                    let c: AdapterConfig = serde_json::from_value(entry)
                        .map_err(|e| D::Error::custom(format!("agents.acp.{name}: {e}")))?;
                    acp.insert(name, c);
                }
            } else {
                let c: AdapterConfig =
                    serde_json::from_value(v).map_err(|e| D::Error::custom(format!("agents.{k}: {e}")))?;
                agent.insert(k, c);
            }
        }
        Ok(AgentsConfig {
            env_from_login_shell: raw.env_from_login_shell,
            probe_interval: raw.probe_interval,
            probe_timeout: raw.probe_timeout,
            env: raw.env,
            agent,
            acp,
        })
    }
}

/// Twin 的机器级硬开关；热加载，远程只能关闭。两个键互不影响（docs/spec/daemon.md § 26.2、§ 27.2）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TwinConfig {
    /// 这台机器自己跑 Twin 的判断（唤醒、调用模型、派发）。
    pub enabled: bool,
    /// 这台机器接受别的节点的 Twin 连接：关了就断开已有的 Twin 设备、拒绝它们的握手和新的 `twin` 种类配对
    /// （设备记录和范围保留，重新打开后照常可用）。
    pub accept_links: bool,
}

impl Default for TwinConfig {
    fn default() -> Self {
        Self { enabled: true, accept_links: true }
    }
}

/// 镜像的开关（§ 29.2、§ 30.22），彼此独立，热加载。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MirrorConfig {
    /// 接受镜像设备并运行本机 agent。关闭时断开设备、静默关停运行，保留记录和范围。
    pub source: bool,
    /// 使用其他节点的 agent。关闭时打断镜像会话、拒绝工作区调用。
    pub target: bool,
    /// 替镜像设备执行检查（远程检查，ADR-85）。关闭时杀掉正在跑的检查。只能在这台机器上打开；远程只能关。
    pub checks: bool,
}

impl Default for MirrorConfig {
    fn default() -> Self {
        Self { source: true, target: true, checks: false }
    }
}

/// 本地直连的常开开关（docs/spec/daemon.md § 28）。
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct DirectConfig {
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// RPC 压缩设置，整段热加载；每条消息发送时读取当前值。
    pub transport: anycon_protocol::NodeTransportSettings,
    pub hub: HubConfig,
    pub workspace: WorkspaceConfig,
    pub sessions: SessionsConfig,
    pub permissions: PermissionsConfig,
    pub agents: AgentsConfig,
    pub worktree: WorktreeConfig,
    pub enroll: EnrollConfig,
    pub preview: PreviewConfig,
    pub rules: RulesConfig,
    pub judge: JudgeConfig,
    pub twin: TwinConfig,
    pub mirror: MirrorConfig,
    pub direct: DirectConfig,
    pub integration_listen: Option<std::net::SocketAddr>,
    pub integration_gateway: Option<GatewayConfig>,
    pub notify: NotifyConfig,
    pub update: UpdateConfig,
    pub log: LogConfig,
}

/// `ANYCON_<段>__<键>` 环境变量层。加载配置和判断「哪些键被环境变量覆盖」（[`env_overrides`]）用同一个构造，不会各说各话。
fn env_provider() -> Env {
    Env::prefixed("ANYCON_")
        .ignore(&["HOME", "LOG", "MOCK_AGENT", "UPDATE_CHECK"])
        .split("__")
        .filter(|key| !key.as_str().split('.').next().is_some_and(|section| section.eq_ignore_ascii_case("direct")))
}

/// 当前进程环境里有没有 `ANYCON_<段>__<键>` 覆盖 `key`（点分隔、至少两段，如 `sessions.max_concurrent`、
/// `agents.codex.start_timeout`）。覆盖了的键，配置文件里写什么都不生效（环境变量盖过文件），所以远程改它没有意义
/// （`node.set_config` 拒绝，ADR-43）。
pub fn env_overrides(key: &str) -> bool {
    use figment::value::Value;
    use figment::Provider;
    let Some((section, rest)) = key.split_once('.') else { return false };
    let Ok(data) = env_provider().data() else { return false };
    data.values().any(|dict| {
        let mut cur = dict.get(section);
        for name in rest.split('.') {
            cur = match cur {
                Some(Value::Dict(_, inner)) => inner.get(name),
                _ => None,
            };
        }
        cur.is_some()
    })
}

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("config: {0}")]
    Parse(String),
    #[error("config invalid: {0}")]
    Invalid(String),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
}

impl Config {
    /// 默认值 → `config.toml`（不存在则跳过）→ `ANYCON_*` 环境变量。
    pub fn load(paths: &Paths) -> Result<Config, ConfigError> {
        Self::load_from(&paths.config_toml())
    }

    pub fn load_from(file: &Path) -> Result<Config, ConfigError> {
        let mut fig = Figment::from(Serialized::defaults(Config::default()));
        if file.exists() {
            fig = fig.merge(Toml::file(file));
        }
        fig = fig.merge(env_provider());
        let mut cfg: Config = fig.extract().map_err(|e| {
            // 后端校验的自定义错误由本模块构造，不带值；保留具体字段说明。
            if e.path.first().is_some_and(|p| p == "judge") && e.path.get(1).is_some_and(|p| p == "backends") {
                if let figment::error::Kind::Message(message) = &e.kind {
                    return ConfigError::Parse(format!("judge.backends: {message}"));
                }
            }
            let sensitive = e.path.first().is_some_and(|p| p == "judge")
                || std::fs::read_to_string(file).is_ok_and(|text| text.contains("api_key"));
            ConfigError::Parse(if sensitive {
                "invalid judge configuration; check field types, required fields and bounds (values omitted)".into()
            } else {
                e.to_string()
            })
        })?;
        if matches!(std::env::var("ANYCON_MOCK_AGENT").as_deref(), Ok("1") | Ok("true")) {
            let e = cfg
                .agents
                .agent
                .entry("mock".into())
                .or_insert_with(|| AdapterConfig { enabled: true, ..Default::default() });
            e.enabled = true;
        }
        cfg.validate()?;
        // 运维把黑名单里的键写进了允许列表：黑名单永远先拦，所以这些项不会生效。静默无效最容易被误以为配置成功了
        for (pat, why) in shadowed_env_allow(&cfg.permissions.session_env_allow) {
            tracing::warn!(
                pattern = %pat,
                "permissions.session_env_allow: {why}; the per-session environment denylist is checked first and cannot be overridden"
            );
        }
        Ok(cfg)
    }

    pub fn validate(&self) -> Result<(), ConfigError> {
        let bad = |k: &str, e: String| ConfigError::Invalid(format!("{k}: {e}"));
        self.judge.validate().map_err(|e| bad("judge", e))?;
        parse_duration(&self.sessions.idle_timeout).map_err(|e| bad("sessions.idle_timeout", e))?;
        parse_size(&self.sessions.max_attachment_bytes).map_err(|e| bad("sessions.max_attachment_bytes", e))?;
        validate_history_retention(&self.sessions.history_retention)
            .map_err(|e| bad("sessions.history_retention", e))?;
        parse_duration(&self.permissions.request_timeout).map_err(|e| bad("permissions.request_timeout", e))?;
        parse_duration(&self.agents.probe_interval).map_err(|e| bad("agents.probe_interval", e))?;
        parse_duration(&self.agents.probe_timeout).map_err(|e| bad("agents.probe_timeout", e))?;
        parse_duration(&self.notify.session_idle_after).map_err(|e| bad("notify.session_idle_after", e))?;
        for r in &self.workspace.link_roots {
            validate_abs_entry(r).map_err(|e| bad("workspace.link_roots", e))?;
        }
        for r in &self.workspace.extra_roots {
            validate_abs_entry(r).map_err(|e| bad("workspace.extra_roots", e))?;
        }
        if !matches!(self.worktree.default.as_str(), "worktree" | "local") {
            return Err(bad("worktree.default", "expected worktree | local".into()));
        }
        validate_branch_prefix(&self.worktree.branch_prefix).map_err(|e| bad("worktree.branch_prefix", e))?;
        validate_node_group(&self.hub.group).map_err(|e| bad("hub.group", e))?;
        parse_size(&self.worktree.include_max_bytes).map_err(|e| bad("worktree.include_max_bytes", e))?;
        if !matches!(self.notify.turn_finished.as_str(), "always" | "when_unwatched" | "never") {
            return Err(bad("notify.turn_finished", "expected always | when_unwatched | never".into()));
        }
        if self.sessions.max_concurrent == 0 {
            return Err(bad("sessions.max_concurrent", "must be >= 1".into()));
        }
        for p in &self.preview.allow_ports {
            if !(1..=65535).contains(p) {
                return Err(bad("preview.allow_ports", format!("{p} is not a port (1-65535)")));
            }
        }
        let ttl = parse_duration(&self.preview.ticket_ttl).map_err(|e| bad("preview.ticket_ttl", e))?;
        if !(PREVIEW_TTL_MIN..=PREVIEW_TTL_MAX).contains(&ttl) {
            return Err(bad("preview.ticket_ttl", "must be between 5m and 7d".into()));
        }
        for (name, c) in &self.agents.acp {
            if anycon_adapters::acp::registry_entry(name).is_none()
                && c.command.as_deref().is_none_or(|cmd| cmd.trim().is_empty())
            {
                return Err(bad(
                    &format!("agents.acp.{name}.command"),
                    "required: this agent is not in the built-in registry, so there is no default command".into(),
                ));
            }
        }
        for (k, c) in &self.agents.agent {
            if let Some(t) = &c.start_timeout {
                validate_start_timeout(t).map_err(|e| bad(&format!("agents.{k}.start_timeout"), e))?;
            }
        }
        for (k, c) in &self.agents.acp {
            if let Some(t) = &c.start_timeout {
                validate_start_timeout(t).map_err(|e| bad(&format!("agents.acp.{k}.start_timeout"), e))?;
            }
        }
        // ACP agent 只在 `[agents.acp.<名字>]` 下配置：写成 `[agents.<名字>]` 不会生效，直接报错比悄悄忽略好
        for k in self.agents.agent.keys() {
            if self.agents.acp.contains_key(k) {
                return Err(bad(
                    &format!("agents.{k}"),
                    format!("{k} is an ACP agent: configure it under [agents.acp.{k}]"),
                ));
            }
        }
        for pat in &self.permissions.session_env_allow {
            validate_env_allow_entry(pat).map_err(|e| bad("permissions.session_env_allow", e))?;
        }
        Ok(())
    }

    /// 主根（`~` 已展开，不 canonicalize）。
    pub fn workspace_root(&self) -> PathBuf {
        expand_tilde(&self.workspace.root)
    }
    /// 额外根（`~` 已展开，不 canonicalize），按配置顺序。
    pub fn workspace_extra_roots(&self) -> Vec<PathBuf> {
        self.workspace.extra_roots.iter().map(|r| expand_tilde(r)).collect()
    }
    pub fn idle_timeout(&self) -> Duration {
        parse_duration(&self.sessions.idle_timeout).unwrap_or(Duration::from_secs(1200))
    }
    /// `None` = 不超时。
    pub fn request_timeout(&self) -> Option<Duration> {
        parse_duration(&self.permissions.request_timeout).ok().filter(|d| !d.is_zero())
    }
    pub fn probe_interval(&self) -> Duration {
        parse_duration(&self.agents.probe_interval).unwrap_or(Duration::from_secs(1800)).max(Duration::from_secs(1))
    }
    pub fn probe_timeout(&self) -> Duration {
        parse_duration(&self.agents.probe_timeout).unwrap_or(Duration::from_secs(60))
    }
    pub fn session_idle_after(&self) -> Duration {
        parse_duration(&self.notify.session_idle_after).unwrap_or(Duration::from_secs(1800))
    }
    /// 预览票据的有效期（已按 5m–7d 校验；解析不了时退回 24 小时）。
    pub fn preview_ticket_ttl(&self) -> Duration {
        parse_duration(&self.preview.ticket_ttl)
            .map(|d| d.clamp(PREVIEW_TTL_MIN, PREVIEW_TTL_MAX))
            .unwrap_or(Duration::from_secs(24 * 3600))
    }
    /// `preview.allow_ports`（校验过的 1–65535）。
    pub fn preview_allow_ports(&self) -> Vec<u16> {
        self.preview.allow_ports.iter().filter_map(|p| u16::try_from(*p).ok()).filter(|p| *p != 0).collect()
    }
    /// `.worktreeinclude` 复制的字节数上限。
    pub fn worktree_include_max_bytes(&self) -> u64 {
        parse_size(&self.worktree.include_max_bytes).unwrap_or(1024 * 1024 * 1024)
    }
    pub fn max_attachment_bytes(&self) -> u64 {
        parse_size(&self.sessions.max_attachment_bytes).unwrap_or(10 * 1024 * 1024)
    }
    /// `None` = forever。
    pub fn history_retention(&self) -> Option<Duration> {
        if self.sessions.history_retention == "forever" {
            None
        } else {
            parse_duration(&self.sessions.history_retention).ok()
        }
    }
    /// 取某个 adapter 的配置。没有 `[agents.<id>]` 段 = 未配置（ACP agent 看 `[agents.acp.<id>]`，注册表里的总有一项）。
    pub fn adapter_config(&self, id: &str) -> Option<&AdapterConfig> {
        self.agents.agent.get(id).or_else(|| self.agents.acp.get(id))
    }

    /// 这个 agent 的启动超时（`agents.<id>.start_timeout`）；没配、没有这个 agent 的段都是缺省值。
    /// 值在加载时校验过（[`validate_start_timeout`]），这里解析失败也退回缺省值。
    pub fn agent_start_timeout(&self, id: &str) -> Duration {
        self.adapter_config(id)
            .and_then(|c| c.start_timeout.as_deref())
            .and_then(|s| parse_duration(s).ok())
            .unwrap_or(START_TIMEOUT_DEFAULT)
    }

    /// 全部 ACP agent 的名字：注册表里的加上用户在 `[agents.acp.<name>]` 里加的。
    pub fn acp_names(&self) -> impl Iterator<Item = &str> {
        self.agents.acp.keys().map(String::as_str)
    }

    /// 是不是「注册表里的 ACP agent 且用户没动过它的配置」：没装时不出现在 `agent.list` 里（免得列表里躺着一堆没装的）；
    /// 用户写过它的段（关掉、改了命令、设了默认值…）或者它是用户自己加的，就照常列出。
    pub fn is_implicit_acp(&self, id: &str) -> bool {
        anycon_adapters::acp::registry_entry(id).is_some() && self.agents.acp.get(id) == Some(&acp_default())
    }
    /// `node.info.group`：去掉首尾空白，空 = 不分组。
    pub fn node_group(&self) -> Option<String> {
        let g = self.hub.group.trim();
        (!g.is_empty()).then(|| g.to_string())
    }
    pub fn node_name(&self) -> String {
        if let Some(n) = self.hub.name.as_ref().filter(|n| !n.is_empty()) {
            return n.clone();
        }
        hostname()
    }
}

/// `workspace.link_roots` / `workspace.extra_roots` 的一项：绝对路径，或 `~` / `~/…`（Windows 上 `~\…` 也行；不支持 `~user`），
/// 不含 NUL / 控制字符。
pub fn validate_abs_entry(r: &str) -> Result<(), String> {
    if r.is_empty() {
        return Err("an entry is empty".into());
    }
    if r.len() > 4096 || r.chars().any(|c| c.is_control()) {
        return Err(format!("{r:?} is too long or contains control characters"));
    }
    if r == "~" || r.starts_with("~/") || (cfg!(windows) && r.starts_with("~\\")) || Path::new(r).is_absolute() {
        return Ok(());
    }
    Err(format!("{r:?} must be an absolute path, `~` or `~/…`"))
}

/// `permissions.session_env_allow` 的一项：变量名或 `PREFIX_*`（裸 `*` 不是通配符）。
pub fn validate_env_allow_entry(pat: &str) -> Result<(), String> {
    let name = pat.strip_suffix('*').unwrap_or(pat);
    if !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        Ok(())
    } else {
        Err(format!("{pat:?} is not a variable name or a PREFIX_* pattern (a bare * is not a wildcard)"))
    }
}

/// `sessions.history_retention` 的取值：`forever`，或一个时长。
pub fn validate_history_retention(s: &str) -> Result<(), String> {
    if s == "forever" {
        return Ok(());
    }
    parse_duration(s).map(|_| ())
}

/// 主机名（系统调用，不起子进程；失败退回 `anycon-node`）。
pub fn hostname() -> String {
    match crate::sys::hostname() {
        Some(name) if !name.trim().is_empty() => name.trim().trim_end_matches(".local").to_string(),
        _ => "anycon-node".into(),
    }
}

/// 配置的共享句柄：读最新值、订阅变化、热加载。
pub struct ConfigStore {
    paths: Paths,
    tx: watch::Sender<Arc<Config>>,
    direct: watch::Sender<DirectConfigSnapshot>,
    last_stamp: Mutex<Option<(std::time::SystemTime, u64)>>,
    mirror_source_stops: std::sync::atomic::AtomicU64,
    mirror_target_stops: std::sync::atomic::AtomicU64,
    mirror_checks_stops: std::sync::atomic::AtomicU64,
}

#[derive(Clone, Copy, Default)]
pub(crate) struct DirectConfigSnapshot {
    pub(crate) enabled: bool,
    pub(crate) revision: u64,
}

impl ConfigStore {
    pub fn load(paths: &Paths) -> Result<Arc<Self>, ConfigError> {
        let cfg = Config::load(paths)?;
        Ok(Self::with_config(paths.clone(), cfg))
    }

    pub fn with_config(paths: Paths, cfg: Config) -> Arc<Self> {
        let (direct, _) = watch::channel(DirectConfigSnapshot { enabled: cfg.direct.enabled, revision: 0 });
        let (tx, _rx) = watch::channel(Arc::new(cfg));
        let stamp = file_stamp(&paths.config_toml());
        Arc::new(Self {
            paths,
            tx,
            direct,
            last_stamp: Mutex::new(stamp),
            mirror_source_stops: Default::default(),
            mirror_target_stops: Default::default(),
            mirror_checks_stops: Default::default(),
        })
    }

    pub fn get(&self) -> Arc<Config> {
        self.tx.borrow().clone()
    }

    pub fn subscribe(&self) -> watch::Receiver<Arc<Config>> {
        self.tx.subscribe()
    }

    pub(crate) fn mirror_source_stops(&self) -> u64 {
        self.mirror_source_stops.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// `[mirror] checks` 从开到关的次数：很快关了又开也不会漏掉这一次关停。
    pub(crate) fn mirror_checks_stops(&self) -> u64 {
        self.mirror_checks_stops.load(std::sync::atomic::Ordering::Relaxed)
    }

    pub(crate) fn mirror_target_epoch(&self) -> Option<u64> {
        let current = self.tx.borrow();
        current.mirror.target.then(|| self.mirror_target_stops.load(std::sync::atomic::Ordering::Relaxed))
    }

    pub(crate) fn subscribe_direct(&self) -> watch::Receiver<DirectConfigSnapshot> {
        self.direct.subscribe()
    }

    pub(crate) fn direct_snapshot(&self) -> DirectConfigSnapshot {
        *self.direct.borrow()
    }

    pub fn paths(&self) -> &Paths {
        &self.paths
    }

    /// 重读文件。内容有变化返回 `Ok(true)`；解析失败保留旧配置并返回错误。
    pub fn reload(&self) -> Result<bool, ConfigError> {
        self.reload_file(false).0
    }

    pub(crate) fn reload_direct(&self) -> (Result<bool, ConfigError>, DirectConfigSnapshot) {
        self.reload_file(false)
    }

    fn reload_file(&self, changed_only: bool) -> (Result<bool, ConfigError>, DirectConfigSnapshot) {
        // 显式重读和轮询可能同时发生。按读取顺序发布，并记下读取前的文件版本，
        // 这样并发的原子替换不会让旧配置被误当成新版本。
        let mut last_stamp = self.last_stamp.lock().unwrap();
        let stamp = file_stamp(&self.paths.config_toml());
        let previous = self.direct_snapshot();
        if changed_only && *last_stamp == stamp {
            return (Ok(false), previous);
        }
        let new = Config::load(&self.paths);
        if changed_only || new.is_ok() {
            *last_stamp = stamp;
        }
        let new = match new {
            Ok(config) => config,
            Err(error) => return (Err(error), previous),
        };
        let direct = DirectConfigSnapshot { enabled: new.direct.enabled, revision: previous.revision.wrapping_add(1) };
        let changed = self.tx.send_if_modified(|cur| {
            if **cur == new {
                false
            } else {
                for (old, new, stops) in [
                    (cur.mirror.source, new.mirror.source, &self.mirror_source_stops),
                    (cur.mirror.target, new.mirror.target, &self.mirror_target_stops),
                    (cur.mirror.checks, new.mirror.checks, &self.mirror_checks_stops),
                ] {
                    if old && !new {
                        stops.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    }
                }
                *cur = Arc::new(new);
                true
            }
        });
        // 修复后的文件可能与旧快照相同，直连仍需知道这次重读成功了。
        self.direct.send_replace(direct);
        (Ok(changed), direct)
    }

    /// 轮询 `config.toml` 的 mtime / 长度，变了就热加载（`config set` 直接写文件）。
    pub fn spawn_watcher(self: &Arc<Self>) -> tokio::task::JoinHandle<()> {
        let this = Arc::clone(self);
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_millis(500));
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                tick.tick().await;
                match this.reload_file(true).0 {
                    Ok(true) => tracing::info!("config reloaded"),
                    Ok(false) => {}
                    Err(e) => tracing::error!(error = %e, "config reload failed; keeping previous config"),
                }
            }
        })
    }
}

fn file_stamp(p: &Path) -> Option<(std::time::SystemTime, u64)> {
    std::fs::metadata(p).ok().and_then(|m| m.modified().ok().map(|t| (t, m.len())))
}

/// 读取一个点分隔的键（`sessions.max_concurrent`、`agents.claude-code.default_model`），来源是「默认值 + 文件 + 环境」合并后的配置。
pub fn get_value(cfg: &Config, key: &str) -> Option<serde_json::Value> {
    let mut cur = serde_json::to_value(cfg).ok()?;
    for seg in key.split('.') {
        cur = cur.get(seg)?.clone();
    }
    Some(cur)
}

/// 进程内串行化 `set_value`（读-改-写）。跨进程（`anycon config set` 与 daemon 的 `set_agent_defaults`）靠 [`ConfigFileLock`]。
static WRITE_LOCK: Mutex<()> = Mutex::new(());
static TMP_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// `<home>/config.toml.lock` 上的文件锁（unix `flock`，Windows `LockFileEx`），drop 时释放。最多等 10 秒。
struct ConfigFileLock {
    _file: std::fs::File,
}

impl ConfigFileLock {
    fn acquire(home: &Path) -> Result<Self, ConfigError> {
        use crate::sys::OwnerOnly;
        std::fs::create_dir_all(home)?;
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .owner_only()
            .open(home.join("config.toml.lock"))?;
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        loop {
            match file.try_lock() {
                Ok(()) => return Ok(ConfigFileLock { _file: file }),
                Err(std::fs::TryLockError::WouldBlock) => {}
                Err(std::fs::TryLockError::Error(e)) => return Err(ConfigError::Io(e)),
            }
            if std::time::Instant::now() >= deadline {
                return Err(ConfigError::Io(std::io::Error::new(
                    std::io::ErrorKind::WouldBlock,
                    "config.toml is locked by another process",
                )));
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

/// 写一个唯一文件名的 0600 临时文件（同目录，便于 rename 原子替换）。
fn write_unique_private(dir: &Path, stem: &str, content: &str) -> std::io::Result<PathBuf> {
    use crate::sys::OwnerOnly;
    use std::io::Write;
    std::fs::create_dir_all(dir)?;
    let n = TMP_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let p = dir.join(format!("{stem}.{}.{n}.tmp", std::process::id()));
    let mut f = std::fs::OpenOptions::new().write(true).create_new(true).owner_only().open(&p)?;
    f.write_all(content.as_bytes())?;
    f.sync_all()?;
    Ok(p)
}

/// 改 `config.toml` 里的一个键（保留注释和格式）。`raw` 先按 TOML 值解析（`true`、`3`、`"x"`、`["a"]`），
/// 解析不了就当字符串。写之前先校验整份配置，非法则不写。
///
/// 读-改-写在进程内锁和 `config.toml.lock`（flock）里完成，临时文件名唯一，结果权限 0600
/// （`agents.*.env` 里可能放着 API key）。
pub fn set_value(paths: &Paths, key: &str, raw: &str) -> Result<(), ConfigError> {
    set_values(paths, &[(key, raw)])
}

/// [`set_value`] 的异步版：读-改-写里有 `flock` 等待和同步文件 IO（争用时最多等 10 秒），放进 blocking 线程，
/// 别堵住 tokio 的工作线程。
pub async fn set_value_blocking(paths: &Paths, key: &str, raw: &str) -> Result<(), ConfigError> {
    set_values_blocking(paths, vec![(key.to_string(), raw.to_string())]).await
}

/// [`set_values`] 的异步版（见 [`set_value_blocking`]）。
pub async fn set_values_blocking(paths: &Paths, edits: Vec<(String, String)>) -> Result<(), ConfigError> {
    let paths = paths.clone();
    tokio::task::spawn_blocking(move || {
        let refs: Vec<(&str, &str)> = edits.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        set_values(&paths, &refs)
    })
    .await
    .map_err(|e| ConfigError::Io(std::io::Error::other(format!("config write task failed: {e}"))))?
}

/// [`set_toml_values`] 的异步版（见 [`set_value_blocking`]）。
pub async fn set_toml_values_blocking(
    paths: &Paths,
    edits: Vec<(String, toml_edit::Value)>,
) -> Result<(), ConfigError> {
    let paths = paths.clone();
    tokio::task::spawn_blocking(move || set_toml_values(&paths, edits))
        .await
        .map_err(|e| ConfigError::Io(std::io::Error::other(format!("config write task failed: {e}"))))?
}

/// 一次读-改-写里改多个键：要么全部写入要么都不写（校验失败整体放弃）。
pub fn set_values(paths: &Paths, edits: &[(&str, &str)]) -> Result<(), ConfigError> {
    let typed = edits
        .iter()
        .map(|(key, raw)| {
            let value = raw.parse::<toml_edit::Value>().unwrap_or_else(|_| toml_edit::Value::from(*raw));
            ((*key).to_string(), value)
        })
        .collect();
    set_toml_values(paths, typed)
}

/// [`set_values`] 的带类型版本：值已经是 TOML 值，不再从文本猜类型。`node.set_config` 用它：
/// `branch_prefix = "123"` 必须写成字符串，不能被当成整数。其余行为（保留注释、整体校验、原子替换、加锁）和 `set_values` 相同。
pub fn set_toml_values(paths: &Paths, edits: Vec<(String, toml_edit::Value)>) -> Result<(), ConfigError> {
    use toml_edit::{Item, Table};
    edit_toml(paths, move |doc| {
        for (key, mut value) in edits {
            let segs: Vec<&str> = key.split('.').collect();
            if segs.is_empty() || segs.iter().any(|s| s.is_empty()) {
                return Err(ConfigError::Invalid(format!("bad key: {key}")));
            }
            let mut tbl: &mut Table = doc.as_table_mut();
            for seg in &segs[..segs.len() - 1] {
                tbl = table_in(tbl, seg)?;
            }
            let last = segs[segs.len() - 1];
            // 原地替换已有值，保留键的排版和值的行内注释。
            if let Some(old) = tbl.get_mut(last).and_then(Item::as_value_mut) {
                *value.decor_mut() = old.decor().clone();
                *old = value;
            } else {
                tbl.insert(last, Item::Value(value));
            }
        }
        Ok(())
    })
}

/// 取 `tbl` 下名为 `seg` 的子表（不存在就建一个）；行内表（`seg = { .. }`）先展开成普通表。子表标成 implicit：
/// 里面没有键时不会多出一行空的 `[seg]`。
pub fn table_in<'a>(tbl: &'a mut toml_edit::Table, seg: &str) -> Result<&'a mut toml_edit::Table, ConfigError> {
    use toml_edit::{Item, Table};
    let entry = tbl.entry(seg).or_insert(Item::Table(Table::new()));
    if entry.is_inline_table() {
        let t = entry.as_inline_table().cloned().unwrap().into_table();
        *entry = Item::Table(t);
    }
    let sub = entry.as_table_mut().ok_or_else(|| ConfigError::Invalid(format!("{seg} is not a table")))?;
    sub.set_implicit(true);
    Ok(sub)
}

/// [`edit_toml`] 的异步版（见 [`set_value_blocking`]）。
pub async fn edit_toml_blocking(
    paths: &Paths,
    edit: impl FnOnce(&mut toml_edit::DocumentMut) -> Result<(), ConfigError> + Send + 'static,
) -> Result<(), ConfigError> {
    let paths = paths.clone();
    tokio::task::spawn_blocking(move || edit_toml(&paths, edit))
        .await
        .map_err(|e| ConfigError::Io(std::io::Error::other(format!("config write task failed: {e}"))))?
}

/// 读-改-写 `config.toml` 的通用形式：`edit` 直接改 TOML 文档（`toml_edit` 保留注释和格式），之后整份配置校验通过才原子替换。
/// 进程内锁、`config.toml.lock`、唯一临时文件、0600 权限都和 [`set_toml_values`] 一样（它就是用这个实现的）。
/// `edit` 返回错误时什么都不写。
pub fn edit_toml(
    paths: &Paths,
    edit: impl FnOnce(&mut toml_edit::DocumentMut) -> Result<(), ConfigError>,
) -> Result<(), ConfigError> {
    use toml_edit::DocumentMut;
    let _guard = WRITE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _flock = ConfigFileLock::acquire(&paths.home)?;
    let file = paths.config_toml();
    let text = if file.exists() { std::fs::read_to_string(&file)? } else { String::new() };
    let mut doc: DocumentMut = text.parse().map_err(|e: toml_edit::TomlError| {
        ConfigError::Parse(if text.contains("api_key") {
            "invalid TOML (values omitted)".into()
        } else {
            e.to_string()
        })
    })?;
    edit(&mut doc)?;
    let new_text = doc.to_string();
    // 先校验再落盘：不影响环境变量覆盖，只校验文件本身
    let check_path = write_unique_private(&paths.home, ".config-check", &new_text)?;
    let check = Config::load_from(&check_path);
    let _ = std::fs::remove_file(&check_path);
    check?;
    let staged = write_unique_private(&paths.home, "config.toml", &new_text)?;
    if let Err(e) = std::fs::rename(&staged, &file) {
        let _ = std::fs::remove_file(&staged);
        return Err(e.into());
    }
    Ok(())
}

/// 默认的 `config.toml` 文本（`anycon init` 用）。
pub fn default_config_toml(hub_url: Option<&str>, node_name: Option<&str>, workspace_root: &str) -> String {
    let mut s = String::new();
    s.push_str("# anycon daemon 配置。热加载的键：workspace.link_roots workspace.trash_retention_days workspace.scratch_retention_days hub.group sessions.* permissions.* notify.* transport.* worktree.* enroll.* preview.* rules.* mirror.source mirror.target mirror.checks direct.enabled update.* log.level agents.probe_interval agents.<id>.default_* agents.<id>.enabled agents.<id>.start_timeout agents.<id>.dangerous_modes\n\n");
    s.push_str("[hub]\n");
    match hub_url {
        Some(u) => s.push_str(&format!("url = {}\n", toml_str(u))),
        None => s.push_str("# url = \"https://hub.anycon.ai\"\n"),
    }
    match node_name {
        Some(n) => s.push_str(&format!("name = {}\n", toml_str(n))),
        None => s.push_str("# name = \"my-machine\"\n"),
    }
    s.push_str("# 分组名：名字相同的节点在客户端的清单里合并显示（只是标签，不是访问控制）\n# group = \"\"\n");
    s.push_str("\n[workspace]\n");
    s.push_str(&format!("root = {}\n", toml_str(workspace_root)));
    s.push_str("# 可以关联为项目（workspace.link）/ 浏览的本机目录范围；绝对路径或 ~/…；[] = 关闭。关联的目录不会被移动或删除。\n");
    s.push_str(
        "# 范围之内，隐藏目录（~/.x、~/work/.y）和凭证 / 系统 / 自启动目录（~/.ssh、~/Library、/etc…）默认不能关联；\n",
    );
    s.push_str("# 要关联它们，把那个目录显式写进这个列表（例如 \"~/.config/nvim\"）。关联后 agent 按所选权限模式在里面工作，文件读取不经审批\n");
    s.push_str("link_roots = [\"~\"]\n");
    s.push_str("# 额外的 workspace 根（绝对路径或 ~/…）：每个根下的一级子文件夹同样是项目。主根（root）放 .scratch，新项目缺省建在主根；\n");
    s.push_str("# 根之间不能相同或嵌套，也不能包含 / 位于 anycon 数据目录里。目录不存在（例如外接盘没插）时跳过。改了要重启 daemon\n");
    s.push_str("# extra_roots = [\"/Volumes/work/projects\"]\n");
    s.push_str("trash_retention_days = 30\nscratch_retention_days = 7\n");
    s.push_str("\n[sessions]\nmax_concurrent = 6\nidle_timeout = \"20m\"\n");
    s.push_str("# 单个图片附件的上限；一条消息的附件合计另有 20 MiB 的上限（固定，不可配置）\n");
    s.push_str("max_attachment_bytes = \"10MiB\"\nhistory_retention = \"forever\"\n");
    s.push_str("\n[permissions]\nallow_dangerous_modes = true\nrequest_timeout = \"0\"\nallow_session_env = false\n");
    s.push_str("# 客户端可以按会话设置哪些环境变量（精确名或 PREFIX_*；默认空 = 都不允许；还要 allow_session_env = true，且黑名单里的键永远不行）\n");
    s.push_str("# session_env_allow = [\"MY_FLAG\", \"FEATURE_*\"]\n");
    s.push_str("\n[agents]\nenv_from_login_shell = true\nprobe_interval = \"30m\"\n");
    s.push_str("\n[agents.claude-code]\nenabled = true\n");
    s.push_str("# 发出消息后这么久没收到 agent 的任何输出就判启动超时（10s–1h，缺省 2m）。上下文很长时首个输出会变慢，可以调大\n");
    s.push_str("# start_timeout = \"2m\"\n");
    s.push_str("\n# ACP agent（OpenCode、Gemini CLI、Goose、Kimi Code、Qwen Code、Cursor、GitHub Copilot、Pi）装了就会自动出现；\n");
    s.push_str("# 自己加一个或改命令（热加载；自己加的必须写 command）：\n# [agents.acp.my-agent]\n# command = \"my-agent --acp\"\n");
    s.push_str("\n[transport]\n# RPC 压缩（热加载）；阈值使用时限制到 256–1048576 字节\ncompression = true\ncompress_min_bytes = 1024\n");
    s.push_str("\n[worktree]\n");
    s.push_str("# 每会话 git worktree（热加载）。default 只影响客户端的初始选择：worktree | local\n");
    s.push_str("default = \"worktree\"\n");
    s.push_str("# 新分支名 <prefix>/<slug>；空串 = 不加前缀。只允许字母 / 数字 / . _ -，最多 40 个字符，不能是 main / master / HEAD\n");
    s.push_str("branch_prefix = \"anycon\"\n");
    s.push_str("# 分支的 PR 合并 / 关闭后自动归档会话（要装好并登录 gh）\n");
    s.push_str("auto_archive_on_pr_close = false\n");
    s.push_str("# 仓库根的 .worktreeinclude 列出的被忽略文件（.env、node_modules…）复制到新 worktree 的上限\n");
    s.push_str("include_max_files = 10000\ninclude_max_bytes = \"1GiB\"\n");
    s.push_str("\n[enroll]\n");
    s.push_str("# 账号内接入（热加载）。approval：接受扫码批准和接入码；false = 只能短码配对或节点口令\n");
    s.push_str("approval = true\n");
    s.push_str("# password：设了节点口令时接受口令接入（口令本身用 `anycon passwd` 设，不写在这里）\n");
    s.push_str("password = true\n");
    s.push_str("\n[preview]\n");
    s.push_str("# dev server 预览（热加载）。enabled = false：不签发票据，并断开全部预览隧道\n");
    s.push_str("enabled = true\n");
    s.push_str("# 会话自己起的服务之外，额外允许预览的本机端口，如 [3000, 8000]\n");
    s.push_str("allow_ports = []\n");
    s.push_str("# 预览票据的有效期，5m–7d\n");
    s.push_str("ticket_ttl = \"24h\"\n");
    s.push_str("\n[rules]\n");
    s.push_str("# 决策档案的规则（热加载）。清单派发的会话总是带上生效的规则；inject_manual_sessions = true 时手动开的会话也带\n");
    s.push_str("inject_manual_sessions = false\n");
    s.push_str("\n[mirror]\n# 开关彼此独立，热加载；source / target 远程重新打开要节点口令\n");
    s.push_str("# 允许其他节点使用本机 agent\nsource = true\n");
    s.push_str("# 允许本机使用其他节点的 agent\ntarget = true\n");
    s.push_str("# 允许镜像设备让本机执行检查（范围里点名的项目和检查）；只能在本机打开，远程只能关\nchecks = false\n");
    s.push_str("\n[notify]\nturn_finished = \"when_unwatched\"\nsession_idle_after = \"30m\"\n");
    s.push_str("\n[update]\n");
    s.push_str("# 每天一次向 https://anycon.ai/releases.json 询问有没有新版本，有就在 anycon doctor 和 Web UI 的「关于」里提示；\n");
    s.push_str("# 检查请求只带 User-Agent（版本、系统、架构）；anycon.ai 和它前面的网络服务商看得到 IP 地址和时间。\n");
    s.push_str("# false = 不检查（环境变量 ANYCON_UPDATE_CHECK=0 同样关掉）。热加载\n");
    s.push_str("check = true\n");
    s.push_str("# 自动安装已发现的正式版本（安装脚本版）。安装时从 GitHub 下载，空闲后重启。热加载\nauto = false\n");
    s.push_str("# 允许已配对设备触发安装已发现的正式版本。热加载\nremote = true\n");
    s.push_str("\n[log]\nlevel = \"info\"\nretention_days = 7\n");
    s
}

fn toml_str(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// agent 的启动超时（`agents.<id>.start_timeout`，docs/spec/daemon.md § 7.1）：turn 开始后这么久没收到 agent 的第一个事件
/// → `agent_start_timeout`。缺省值和可设范围；远程修改（`node.set_config`）用同一个范围。
pub const START_TIMEOUT_DEFAULT: Duration = Duration::from_secs(120);
pub const START_TIMEOUT_MIN: Duration = Duration::from_secs(10);
pub const START_TIMEOUT_MAX: Duration = Duration::from_secs(3600);

/// `agents.<id>.start_timeout` 的取值：时长，在 [`START_TIMEOUT_MIN`]..=[`START_TIMEOUT_MAX`] 之内。
pub fn validate_start_timeout(s: &str) -> Result<(), String> {
    let d = parse_duration(s)?;
    if !(START_TIMEOUT_MIN..=START_TIMEOUT_MAX).contains(&d) {
        return Err(format!(
            "must be between {}s and {}m",
            START_TIMEOUT_MIN.as_secs(),
            START_TIMEOUT_MAX.as_secs() / 60
        ));
    }
    Ok(())
}

/// 某个配置键是否支持热加载（`config set` 提示用）。
pub fn is_hot_key(key: &str) -> bool {
    if key == "workspace.link_roots"
        // 清理任务每次跑都读最新配置
        || key == "workspace.trash_retention_days"
        || key == "workspace.scratch_retention_days"
        || key == "agents.probe_interval"
        || key == "hub.group"
        || key.starts_with("sessions.")
        || key.starts_with("permissions.")
        || key.starts_with("notify.")
        || key.starts_with("worktree.")
        || key.starts_with("transport.")
        || key.starts_with("enroll.")
        || key.starts_with("preview.")
        || key.starts_with("rules.")
        || key.starts_with("judge.")
        || key == "twin.enabled"
        || key == "twin.accept_links"
        || matches!(key, "mirror.source" | "mirror.target" | "mirror.checks")
        || key == "direct.enabled"
        || matches!(key, "update.check" | "update.auto" | "update.remote")
        || key == "log.level"
    {
        return true;
    }
    // ACP agent 的整段都热加载：agent 的适配器随配置增减，命令 / 环境变了会重新探测，下次拉起时用新的
    if key.starts_with("agents.acp.") {
        return true;
    }
    if let Some(rest) = key.strip_prefix("agents.") {
        let tail = rest.rsplit('.').next().unwrap_or("");
        // `dangerous_modes` 在每次算 `AgentInfo` / 判断模式风险时读最新配置
        return tail == "enabled"
            || tail == "start_timeout"
            || tail == "dangerous_modes"
            || tail.starts_with("default_");
    }
    false
}

/// `permissions.session_env_allow` 里被黑名单（`anycon_agent_api::env_key_allowed`）盖住的项，及原因。
///
/// - 精确键名命中黑名单：这一项完全无效；
/// - `PREFIX_*`：前缀本身命中黑名单，整项无效；黑名单里有键落在这个前缀下，则那几个键无效，前缀下其余的键照常放行。
///
/// 黑名单永远先于允许列表（`env::validate_session_env` 先查黑名单），所以这些项不会生效。
pub fn shadowed_env_allow(allow: &[String]) -> Vec<(String, String)> {
    use anycon_agent_api::{env_key_allowed, ENV_DENY_EXACT, ENV_DENY_PREFIXES, ENV_PROTECTED};
    let mut out = Vec::new();
    for pat in allow {
        match pat.strip_suffix('*') {
            None => {
                if let Err(reason) = env_key_allowed(pat) {
                    out.push((pat.clone(), format!("{pat} has no effect: {reason}")));
                }
            }
            Some("") => {}
            Some(prefix) => {
                if let Err(reason) = env_key_allowed(prefix) {
                    out.push((pat.clone(), format!("{pat} has no effect: {reason}")));
                    continue;
                }
                let mut denied: Vec<&str> = ENV_PROTECTED
                    .iter()
                    .chain(ENV_DENY_EXACT.iter())
                    .copied()
                    .filter(|k| k.starts_with(prefix))
                    .collect();
                denied.extend(
                    ENV_DENY_PREFIXES.iter().copied().filter(|p| p.starts_with(prefix) && p.len() > prefix.len()),
                );
                denied.sort_unstable();
                denied.dedup();
                if !denied.is_empty() {
                    out.push((
                        pat.clone(),
                        format!(
                            "{pat} does not cover the denylisted {} (the rest of the family is allowed)",
                            denied.join(", ")
                        ),
                    ));
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(dir: &Path, body: &str) {
        std::fs::write(dir.join("config.toml"), body).unwrap();
    }

    #[test]
    fn integration_config_set_persists_local_listener_and_receiver() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::new(dir.path());
        set_value(&paths, "integration_listen", "127.0.0.1:8909").unwrap();
        set_value(&paths, "integration_gateway.receiver_url", "https://hooks.example.test").unwrap();
        let cfg = Config::load(&paths).unwrap();
        assert_eq!(cfg.integration_listen, Some("127.0.0.1:8909".parse().unwrap()));
        assert_eq!(cfg.integration_gateway.unwrap().receiver_url, "https://hooks.example.test");
    }

    #[test]
    fn loads_defaults_without_file() {
        let d = tempfile::tempdir().unwrap();
        let cfg = Config::load(&Paths::new(d.path())).unwrap();
        assert_eq!(cfg.sessions.max_concurrent, 6);
        assert_eq!(cfg.idle_timeout(), Duration::from_secs(1200));
        assert!(cfg.request_timeout().is_none());
    }

    #[test]
    fn mirror_example_omits_direct_and_the_switches_reload_independently() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::new(dir.path());
        let example = default_config_toml(None, None, "~/anycon");
        assert!(example.contains("[mirror]"));
        assert!(!example.contains("[direct]"));
        let header = example.lines().next().unwrap();
        for key in ["mirror.source", "mirror.target", "mirror.checks", "direct.enabled"] {
            assert!(is_hot_key(key), "{key}");
            assert!(header.contains(key), "{key}");
        }
        write(dir.path(), &example);
        let config = ConfigStore::load(&paths).unwrap();
        assert!(config.get().mirror.source && config.get().mirror.target);
        assert!(!config.direct_snapshot().enabled);
        let with_direct = format!("{example}\n[direct]\n  enabled  =  true # 保留注释\n");
        write(dir.path(), &with_direct);
        assert!(config.reload().unwrap());
        assert!(config.direct_snapshot().enabled);
        set_value(&paths, "direct.enabled", "false").unwrap();
        assert_eq!(
            std::fs::read_to_string(paths.config_toml()).unwrap(),
            with_direct.replace("=  true #", "=  false #")
        );
        assert!(config.reload().unwrap());
        assert!(!config.direct_snapshot().enabled);
        assert_eq!(config.mirror_source_stops(), 0);
        set_value(&paths, "mirror.source", "false").unwrap();
        assert!(config.reload().unwrap());
        assert!(!config.direct_snapshot().enabled);
        assert_eq!(config.get().mirror, MirrorConfig { source: false, target: true, checks: false });
        assert_eq!(config.mirror_source_stops(), 1);
    }

    #[test]
    fn mirror_switches_are_independent_and_in_the_example() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::new(dir.path());
        let example = default_config_toml(None, None, "~/anycon");
        assert!(example.contains("[mirror]"));
        write(dir.path(), &example);
        let config = ConfigStore::load(&paths).unwrap();
        assert_eq!(config.get().mirror, MirrorConfig { source: true, target: true, checks: false });
        for key in ["mirror.source", "mirror.target", "mirror.checks"] {
            assert!(is_hot_key(key));
        }
        set_value(&paths, "mirror.checks", "true").unwrap();
        assert!(config.reload().unwrap());
        assert!(config.get().mirror.checks);
        assert_eq!(config.mirror_checks_stops(), 0);
        set_value(&paths, "mirror.checks", "false").unwrap();
        assert!(config.reload().unwrap());
        assert!(!config.get().mirror.checks);
        assert_eq!((config.mirror_checks_stops(), config.mirror_source_stops()), (1, 0));
        set_value(&paths, "mirror.source", "false").unwrap();
        assert!(config.reload().unwrap());
        assert_eq!(config.get().mirror, MirrorConfig { source: false, target: true, checks: false });
        assert_eq!(config.mirror_source_stops(), 1);
        assert_eq!(config.mirror_target_epoch(), Some(0));
        set_value(&paths, "mirror.target", "false").unwrap();
        assert!(config.reload().unwrap());
        assert_eq!(config.mirror_target_epoch(), None);
        set_value(&paths, "mirror.target", "true").unwrap();
        assert!(config.reload().unwrap());
        assert_eq!(config.mirror_target_epoch(), Some(1));
    }

    #[test]
    fn parses_mixed_agents_table() {
        let d = tempfile::tempdir().unwrap();
        write(
            d.path(),
            r#"
[hub]
url = "https://hub.example.com"
[agents]
env_from_login_shell = false
probe_interval = "5m"
env = { FOO = "bar" }

[agents.claude-code]
enabled = true
command = "claude --foo"
default_model = "opus"
env = { X = "1" }

[agents.codex]
enabled = false

[agents.acp.opencode]
command = "opencode acp"
dangerous_modes = ["yolo"]
"#,
        );
        let cfg = Config::load(&Paths::new(d.path())).unwrap();
        assert!(!cfg.agents.env_from_login_shell);
        assert_eq!(cfg.agents.probe_interval, "5m");
        assert_eq!(cfg.agents.env.get("FOO").map(String::as_str), Some("bar"));
        let cc = cfg.adapter_config("claude-code").unwrap();
        assert!(cc.enabled);
        assert_eq!(cc.command.as_deref(), Some("claude --foo"));
        assert_eq!(cc.default_model.as_deref(), Some("opus"));
        assert!(!cfg.adapter_config("codex").unwrap().enabled);
        // `[agents.acp.<name>]` 是 ACP agent，`acp` 本身不是 agent id
        assert!(cfg.adapter_config("acp").is_none());
        let oc = cfg.adapter_config("opencode").unwrap();
        assert!(oc.enabled, "an ACP entry without `enabled` is on");
        assert_eq!(oc.command.as_deref(), Some("opencode acp"));
        assert_eq!(oc.dangerous_modes, vec!["yolo".to_string()]);
    }

    #[test]
    fn validation_rejects_bad_values() {
        let d = tempfile::tempdir().unwrap();
        write(d.path(), "[sessions]\nidle_timeout = \"soon\"\n");
        assert!(matches!(Config::load(&Paths::new(d.path())), Err(ConfigError::Invalid(_))));
        write(d.path(), "[sessions]\nmax_concurrent = 0\n");
        assert!(Config::load(&Paths::new(d.path())).is_err());
    }

    #[test]
    fn session_env_allow_defaults_to_empty_and_rejects_wildcards_that_are_not_prefixes() {
        let d = tempfile::tempdir().unwrap();
        let paths = Paths::new(d.path());
        assert!(Config::load(&paths).unwrap().permissions.session_env_allow.is_empty());
        set_value(&paths, "permissions.session_env_allow", "[\"MY_FLAG\", \"FEATURE_*\"]").unwrap();
        assert_eq!(
            Config::load(&paths).unwrap().permissions.session_env_allow,
            vec!["MY_FLAG".to_string(), "FEATURE_*".to_string()]
        );
        // 裸 `*`、空串、带奇怪字符的都是配置错误（不会落盘）
        for bad in ["[\"*\"]", "[\"\"]", "[\"A-B\"]", "[\"A B\"]"] {
            assert!(set_value(&paths, "permissions.session_env_allow", bad).is_err(), "{bad}");
        }
        assert_eq!(Config::load(&paths).unwrap().permissions.session_env_allow.len(), 2);
        // 示例配置里是注释掉的示例，默认仍为空
        let example = default_config_toml(None, None, "~/anycon");
        assert!(example.contains("# session_env_allow = ["));
        write(d.path(), &example);
        assert!(Config::load(&paths).unwrap().permissions.session_env_allow.is_empty());
    }

    #[test]
    fn a_single_attachment_may_be_at_most_ten_mib_by_default() {
        let d = tempfile::tempdir().unwrap();
        let paths = Paths::new(d.path());
        // 缺省值（一条消息的图片要装进 Claude 一次请求的上限里，50 MiB 一张太大）
        assert_eq!(Config::load(&paths).unwrap().max_attachment_bytes(), 10 * 1024 * 1024);
        // 示例配置里写的就是这个值，并且解释了合计上限
        let example = default_config_toml(None, None, "/tmp/ws");
        assert!(example.contains("max_attachment_bytes = \"10MiB\""));
        assert!(example.contains("20 MiB"));
        write(d.path(), &example);
        assert_eq!(Config::load(&paths).unwrap().max_attachment_bytes(), 10 * 1024 * 1024);
        // 仍然可以调
        set_value(&paths, "sessions.max_attachment_bytes", "\"4MiB\"").unwrap();
        assert_eq!(Config::load(&paths).unwrap().max_attachment_bytes(), 4 * 1024 * 1024);
        assert!(set_value(&paths, "sessions.max_attachment_bytes", "\"lots\"").is_err());
    }

    #[test]
    fn hub_group_is_validated_for_the_file_and_config_set_like_for_remote_writes() {
        let d = tempfile::tempdir().unwrap();
        let paths = Paths::new(d.path());
        assert_eq!(Config::load(&paths).unwrap().hub.group, "");
        // 40 个码点可以（按码点数，不是字节数），41 个不行；单行
        set_value(&paths, "hub.group", &format!("\"{}\"", "组".repeat(40))).unwrap();
        assert_eq!(Config::load(&paths).unwrap().hub.group.chars().count(), 40);
        for bad in
            [format!("\"{}\"", "a".repeat(41)), "\"a\\nb\"".into(), "\"a\\u0007b\"".into(), "\"a\\u2028b\"".into()]
        {
            assert!(set_value(&paths, "hub.group", &bad).is_err(), "{bad} must be rejected");
        }
        assert_eq!(Config::load(&paths).unwrap().hub.group.chars().count(), 40, "a rejected value is not written");
        // 手写的文件同一条规则：加载失败
        for bad in ["a".repeat(41), "a\\nb".into(), "a\\u2029b".into()] {
            write(d.path(), &format!("[hub]\ngroup = \"{bad}\"\n"));
            let e = Config::load(&paths).expect_err(&bad);
            assert!(e.to_string().contains("hub.group"), "{e}");
        }
        write(d.path(), "[hub]\ngroup = \"team a\"\n");
        assert_eq!(Config::load(&paths).unwrap().node_group().as_deref(), Some("team a"));
    }

    #[test]
    fn the_worktree_section_has_documented_defaults_and_validates_its_values() {
        let d = tempfile::tempdir().unwrap();
        let paths = Paths::new(d.path());
        let cfg = Config::load(&paths).unwrap();
        assert_eq!(cfg.worktree.default, "worktree");
        assert_eq!(cfg.worktree.branch_prefix, "anycon");
        assert!(!cfg.worktree.auto_archive_on_pr_close);
        assert_eq!((cfg.worktree.include_max_files, cfg.worktree_include_max_bytes()), (10_000, 1024 * 1024 * 1024));
        // 示例配置里写的就是这些默认值，解析得出来
        write(d.path(), &default_config_toml(None, None, "/tmp/ws"));
        assert_eq!(Config::load(&paths).unwrap().worktree, WorktreeConfig::default());
        for (k, v) in [
            ("worktree.default", "\"local\""),
            ("worktree.branch_prefix", "\"\""),
            ("worktree.branch_prefix", "\"team-1.x_y\""),
            ("worktree.include_max_files", "5"),
            ("worktree.include_max_bytes", "\"10MiB\""),
            ("worktree.auto_archive_on_pr_close", "true"),
        ] {
            set_value(&paths, k, v).unwrap_or_else(|e| panic!("{k} = {v}: {e}"));
        }
        let cfg = Config::load(&paths).unwrap();
        assert_eq!((cfg.worktree.default.as_str(), cfg.worktree.branch_prefix.as_str()), ("local", "team-1.x_y"));
        assert_eq!((cfg.worktree.include_max_files, cfg.worktree_include_max_bytes()), (5, 10 * 1024 * 1024));
        for (k, v) in [
            ("worktree.default", "\"elsewhere\""),
            ("worktree.branch_prefix", "\"main\""),
            ("worktree.branch_prefix", "\"master\""),
            ("worktree.branch_prefix", "\"HEAD\""),
            ("worktree.branch_prefix", "\"a/b\""),
            ("worktree.branch_prefix", "\"with space\""),
            ("worktree.branch_prefix", "\".hidden\""),
            ("worktree.branch_prefix", "\"-dash\""),
            ("worktree.branch_prefix", "\"ends.lock\""),
            ("worktree.branch_prefix", "\"a..b\""),
            ("worktree.branch_prefix", "\"ünï\""),
            ("worktree.include_max_bytes", "\"lots\""),
        ] {
            assert!(set_value(&paths, k, v).is_err(), "{k} = {v} must be rejected");
        }
        // 40 个字符可以，41 个不行
        assert!(validate_branch_prefix(&"a".repeat(40)).is_ok());
        assert!(validate_branch_prefix(&"a".repeat(41)).is_err());
        // 被拒绝的值没有写进文件
        assert_eq!(Config::load(&paths).unwrap().worktree.branch_prefix, "team-1.x_y");
    }

    #[test]
    fn the_enroll_section_defaults_on_loads_from_the_file_and_is_hot() {
        let d = tempfile::tempdir().unwrap();
        let paths = Paths::new(d.path());
        assert_eq!(Config::load(&paths).unwrap().enroll, EnrollConfig { approval: true, password: true });
        // `anycon init` 写出的默认配置里有 [enroll]，而且读得回来
        std::fs::write(paths.config_toml(), default_config_toml(None, None, "~/anycon")).unwrap();
        let text = std::fs::read_to_string(paths.config_toml()).unwrap();
        assert!(text.contains("[enroll]") && text.contains("approval = true") && text.contains("password = true"));
        assert_eq!(Config::load(&paths).unwrap().enroll, EnrollConfig::default());
        set_value(&paths, "enroll.approval", "false").unwrap();
        set_value(&paths, "enroll.password", "false").unwrap();
        let cfg = Config::load(&paths).unwrap();
        assert_eq!(cfg.enroll, EnrollConfig { approval: false, password: false });
        assert_eq!(get_value(&cfg, "enroll.approval"), Some(serde_json::json!(false)));
        // 类型不对的值不写盘
        assert!(set_value(&paths, "enroll.approval", "\"sometimes\"").is_err());
        assert!(!Config::load(&paths).unwrap().enroll.approval);
        // 整段热加载
        assert!(is_hot_key("enroll.approval") && is_hot_key("enroll.password"));
    }

    #[test]
    fn the_preview_section_defaults_validates_and_is_hot() {
        let d = tempfile::tempdir().unwrap();
        let paths = Paths::new(d.path());
        let cfg = Config::load(&paths).unwrap();
        assert_eq!(cfg.preview, PreviewConfig { enabled: true, allow_ports: vec![], ticket_ttl: "24h".into() });
        assert_eq!(cfg.preview_ticket_ttl(), Duration::from_secs(24 * 3600));
        // `anycon init` 写出的默认配置里有 [preview]，而且读得回来
        std::fs::write(paths.config_toml(), default_config_toml(None, None, "~/anycon")).unwrap();
        let text = std::fs::read_to_string(paths.config_toml()).unwrap();
        assert!(
            text.contains("[preview]") && text.contains("allow_ports = []") && text.contains("ticket_ttl = \"24h\"")
        );
        assert_eq!(Config::load(&paths).unwrap().preview, PreviewConfig::default());

        set_value(&paths, "preview.allow_ports", "[3000, 8000]").unwrap();
        set_value(&paths, "preview.ticket_ttl", "\"2h\"").unwrap();
        set_value(&paths, "preview.enabled", "false").unwrap();
        let cfg = Config::load(&paths).unwrap();
        assert_eq!(cfg.preview_allow_ports(), vec![3000, 8000]);
        assert_eq!(cfg.preview_ticket_ttl(), Duration::from_secs(2 * 3600));
        assert!(!cfg.preview.enabled);
        assert_eq!(get_value(&cfg, "preview.allow_ports"), Some(serde_json::json!([3000, 8000])));

        // 端口必须是 1–65535，ttl 必须是 5m–7d；不合法的值不写盘
        for bad in ["[0]", "[65536]", "[80, 70000]"] {
            assert!(set_value(&paths, "preview.allow_ports", bad).is_err(), "{bad}");
        }
        for bad in ["\"4m\"", "\"8d\"", "\"soon\"", "\"0\""] {
            assert!(set_value(&paths, "preview.ticket_ttl", bad).is_err(), "{bad}");
        }
        for ok in ["\"5m\"", "\"7d\""] {
            set_value(&paths, "preview.ticket_ttl", ok).unwrap();
        }
        assert_eq!(Config::load(&paths).unwrap().preview_allow_ports(), vec![3000, 8000]);
        // 整段热加载
        assert!(is_hot_key("preview.enabled") && is_hot_key("preview.allow_ports") && is_hot_key("preview.ticket_ttl"));
    }

    #[test]
    fn the_rules_section_defaults_to_no_injection_into_manual_sessions_and_is_hot() {
        let d = tempfile::tempdir().unwrap();
        let paths = Paths::new(d.path());
        let cfg = Config::load(&paths).unwrap();
        assert_eq!(cfg.rules, RulesConfig { inject_manual_sessions: false, extract_auto: false });
        // `anycon init` 写出的默认配置里有 [rules]，而且读得回来
        let text = default_config_toml(None, None, "/tmp/ws");
        assert!(text.contains("[rules]") && text.contains("inject_manual_sessions = false"));
        write(d.path(), &text);
        assert_eq!(Config::load(&paths).unwrap().rules, RulesConfig::default());
        set_value(&paths, "rules.inject_manual_sessions", "true").unwrap();
        assert!(Config::load(&paths).unwrap().rules.inject_manual_sessions);
        assert!(set_value(&paths, "rules.inject_manual_sessions", "\"yes\"").is_err());
        assert!(is_hot_key("rules.inject_manual_sessions"));
    }

    #[test]
    fn transport_defaults_parsing_clamping_and_reload() {
        let d = tempfile::tempdir().unwrap();
        let paths = Paths::new(d.path());
        let store = ConfigStore::load(&paths).unwrap();
        assert!(store.get().transport.compression);
        assert_eq!(store.get().transport.compress_min_bytes, 1024);
        assert_eq!(store.get().transport.compress_min(), Some(1024));
        assert!(is_hot_key("transport.compression") && is_hot_key("transport.compress_min_bytes"));
        write(d.path(), "[transport]\ncompression = false\ncompress_min_bytes = 0\n");
        assert!(store.reload().unwrap());
        assert!(!store.get().transport.compression);
        assert_eq!(store.get().transport.compress_min_bytes, 0);
        assert_eq!(store.get().transport.compress_min(), None);
        for (raw, effective) in [(1, 256), (2048, 2048), (1048577, 1048576)] {
            write(d.path(), &format!("[transport]\ncompression = true\ncompress_min_bytes = {raw}\n"));
            assert!(store.reload().unwrap());
            assert_eq!(store.get().transport.compress_min_bytes, raw);
            assert_eq!(store.get().transport.compress_min(), Some(effective));
        }
    }

    #[test]
    fn hot_keys() {
        assert!(is_hot_key("sessions.max_concurrent"));
        assert!(is_hot_key("agents.claude-code.default_model"));
        assert!(is_hot_key("agents.claude-code.enabled"));
        assert!(is_hot_key("log.level"));
        assert!(is_hot_key("workspace.link_roots"));
        // `[worktree]` 整段热加载（ADR-34）
        for k in [
            "worktree.default",
            "worktree.branch_prefix",
            "worktree.auto_archive_on_pr_close",
            "worktree.include_max_files",
            "worktree.include_max_bytes",
        ] {
            assert!(is_hot_key(k), "{k}");
        }
        assert!(!is_hot_key("hub.url"));
        assert!(!is_hot_key("workspace.root"));
        // 额外的 workspace 根只在启动时读（ADR-45）
        assert!(!is_hot_key("workspace.extra_roots"));
    }

    #[test]
    fn set_and_get_values_preserving_comments() {
        let d = tempfile::tempdir().unwrap();
        let paths = Paths::new(d.path());
        write(d.path(), "# keep me\n[sessions]\nmax_concurrent = 2  # inline\n");
        set_value(&paths, "sessions.max_concurrent", "4").unwrap();
        set_value(&paths, "agents.claude-code.default_model", "opus").unwrap();
        set_value(&paths, "agents.claude-code.enabled", "true").unwrap();
        set_value(&paths, "hub.url", "http://127.0.0.1:8080").unwrap();
        let text = std::fs::read_to_string(paths.config_toml()).unwrap();
        assert!(text.contains("# keep me") && text.contains("# inline"), "{text}");
        let cfg = Config::load(&paths).unwrap();
        assert_eq!(cfg.sessions.max_concurrent, 4);
        assert_eq!(cfg.adapter_config("claude-code").unwrap().default_model.as_deref(), Some("opus"));
        assert!(cfg.adapter_config("claude-code").unwrap().enabled);
        assert_eq!(get_value(&cfg, "sessions.max_concurrent"), Some(serde_json::json!(4)));
        assert_eq!(get_value(&cfg, "agents.claude-code.default_model"), Some(serde_json::json!("opus")));
        assert_eq!(get_value(&cfg, "nope.nothing"), None);
        // 非法值不落盘
        assert!(set_value(&paths, "sessions.idle_timeout", "soon").is_err());
        assert_eq!(std::fs::read_to_string(paths.config_toml()).unwrap(), text);
        // 数组与字符串回退
        set_value(&paths, "agents.claude-code.dangerous_modes", "[\"yolo\"]").unwrap();
        assert_eq!(
            Config::load(&paths).unwrap().adapter_config("claude-code").unwrap().dangerous_modes,
            vec!["yolo".to_string()]
        );
        set_value(&paths, "hub.name", "my box").unwrap();
        assert_eq!(Config::load(&paths).unwrap().hub.name.as_deref(), Some("my box"));
    }

    #[test]
    fn concurrent_set_value_calls_lose_no_updates_and_the_file_stays_private() {
        let d = tempfile::tempdir().unwrap();
        let paths = Paths::new(d.path());
        write(d.path(), "[agents.claude-code]\nenabled = true\n");
        let handles: Vec<_> = (0..12)
            .map(|i| {
                let paths = paths.clone();
                std::thread::spawn(move || {
                    set_value(&paths, &format!("agents.claude-code.env.K{i}"), &format!("\"v{i}\"")).unwrap();
                })
            })
            .collect();
        for h in handles {
            h.join().unwrap();
        }
        let cfg = Config::load(&paths).unwrap();
        let env = &cfg.adapter_config("claude-code").unwrap().env;
        for i in 0..12 {
            assert_eq!(
                env.get(&format!("K{i}")).map(String::as_str),
                Some(format!("v{i}").as_str()),
                "update {i} was lost"
            );
        }
        // 重写之后仍然是 0600（里面可能有 API key），也没有遗留临时文件
        let mode = crate::sys::mode_bits(&std::fs::metadata(paths.config_toml()).unwrap());
        assert!(mode.is_none_or(|m| m == 0o600), "{mode:?}");
        let leftovers: Vec<_> = std::fs::read_dir(d.path())
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.ends_with(".tmp") || n.starts_with(".config-check"))
            .collect();
        assert!(leftovers.is_empty(), "{leftovers:?}");
        // 批量写入：一个非法值整批放弃
        let before = std::fs::read_to_string(paths.config_toml()).unwrap();
        assert!(set_values(&paths, &[("sessions.max_concurrent", "9"), ("sessions.idle_timeout", "soon")]).is_err());
        assert_eq!(std::fs::read_to_string(paths.config_toml()).unwrap(), before);
    }

    #[test]
    fn default_toml_parses() {
        let d = tempfile::tempdir().unwrap();
        write(d.path(), &default_config_toml(Some("http://127.0.0.1:8080"), Some("test \"node\""), "/tmp/ws"));
        let cfg = Config::load(&Paths::new(d.path())).unwrap();
        assert_eq!(cfg.hub.url.as_deref(), Some("http://127.0.0.1:8080"));
        assert_eq!(cfg.hub.name.as_deref(), Some("test \"node\""));
        assert!(cfg.adapter_config("claude-code").unwrap().enabled);
    }

    #[tokio::test]
    async fn hot_reload_picks_up_file_changes() {
        let d = tempfile::tempdir().unwrap();
        write(d.path(), "[sessions]\nmax_concurrent = 2\n");
        let store = ConfigStore::load(&Paths::new(d.path())).unwrap();
        assert_eq!(store.get().sessions.max_concurrent, 2);
        let mut rx = store.subscribe();
        let _w = store.spawn_watcher();
        tokio::time::sleep(Duration::from_millis(1100)).await;
        write(d.path(), "[sessions]\nmax_concurrent = 5\nidle_timeout = \"3s\"\n[transport]\ncompression = false\ncompress_min_bytes = 4096\n");
        tokio::time::timeout(Duration::from_secs(5), rx.changed()).await.unwrap().unwrap();
        assert_eq!(store.get().sessions.max_concurrent, 5);
        assert_eq!(store.get().idle_timeout(), Duration::from_secs(3));
        assert!(!store.get().transport.compression);
        assert_eq!(store.get().transport.compress_min_bytes, 4096);
        // 非法内容：保留旧值
        write(d.path(), "[sessions]\nmax_concurrent = \"x\"\n");
        tokio::time::sleep(Duration::from_millis(1500)).await;
        assert_eq!(store.get().sessions.max_concurrent, 5);
    }

    #[test]
    fn env_allow_entries_that_the_denylist_always_overrides_are_reported() {
        let a = |v: &[&str]| shadowed_env_allow(&v.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        // 命中黑名单的精确键、前缀、受保护的键、npm_config_（不分大小写）：整项无效
        let r = a(&["LD_PRELOAD", "NODE_OPTIONS", "PATH", "npm_config_registry", "LD_*", "FEATURE_X", "MY_*"]);
        let pats: Vec<&str> = r.iter().map(|(p, _)| p.as_str()).collect();
        assert!(pats.contains(&"LD_PRELOAD") && pats.contains(&"PATH") && pats.contains(&"LD_*"), "{r:?}");
        assert!(pats.contains(&"npm_config_registry"), "{r:?}");
        assert!(!pats.contains(&"FEATURE_X") && !pats.contains(&"MY_*"), "ordinary entries are fine: {r:?}");
        // 前缀下有黑名单里的键：那几个键无效，其余照常放行
        let r = a(&["SSL_*"]);
        assert_eq!(r.len(), 1);
        assert!(r[0].1.contains("SSL_CERT_FILE") && r[0].1.contains("rest of the family"), "{r:?}");
        // 前缀本身被黑名单盖住（XDG_ 整个家族）：整项无效，不是「部分」
        let r = a(&["XDG_*"]);
        assert!(r.len() == 1 && r[0].1.contains("has no effect"), "{r:?}");
        assert!(a(&[]).is_empty() && a(&["*"]).is_empty());
    }

    #[test]
    fn the_start_timeout_is_per_agent_defaults_to_two_minutes_and_is_range_checked() {
        let d = tempfile::tempdir().unwrap();
        let paths = Paths::new(d.path());
        // 没配：内置 agent、ACP agent、不认识的 agent 都是缺省的 2 分钟
        let cfg = Config::load(&paths).unwrap();
        assert_eq!(cfg.agent_start_timeout("claude-code"), Duration::from_secs(120));
        assert_eq!(cfg.agent_start_timeout("ghost"), Duration::from_secs(120));
        // 按 agent 分别设置，ACP agent 在 agents.acp.<名字> 下
        write(
            d.path(),
            "[agents.claude-code]\nstart_timeout = \"5m\"\n\n[agents.acp.my-agent]\ncommand = \"my-agent --acp\"\nstart_timeout = \"45s\"\n",
        );
        let cfg = Config::load(&paths).unwrap();
        assert_eq!(cfg.agent_start_timeout("claude-code"), Duration::from_secs(300));
        assert_eq!(cfg.agent_start_timeout("codex"), Duration::from_secs(120), "other agents keep the default");
        assert_eq!(cfg.agent_start_timeout("my-agent"), Duration::from_secs(45));
        // 范围 10s–1h，写不出来的时长同样拒绝；不合法的值不写盘
        for bad in ["\"9s\"", "\"61m\"", "\"0\"", "\"soon\""] {
            assert!(set_value(&paths, "agents.codex.start_timeout", bad).is_err(), "{bad}");
        }
        for ok in ["\"10s\"", "\"1h\""] {
            set_value(&paths, "agents.codex.start_timeout", ok).unwrap();
        }
        assert_eq!(Config::load(&paths).unwrap().agent_start_timeout("codex"), Duration::from_secs(3600));
        write(d.path(), "[agents.acp.my-agent]\ncommand = \"x\"\nstart_timeout = \"2h\"\n");
        assert!(Config::load(&paths).is_err(), "an out-of-range value in the file is a config error");
        // 热加载
        assert!(is_hot_key("agents.claude-code.start_timeout") && is_hot_key("agents.acp.my-agent.start_timeout"));
        // `anycon init` 写出的配置里有注释掉的示例
        assert!(default_config_toml(None, None, "/tmp/ws").contains("# start_timeout = \"2m\""));
    }

    #[test]
    fn builtin_agents_participate_without_a_section_and_the_file_overrides_them() {
        let d = tempfile::tempdir().unwrap();
        let paths = Paths::new(d.path());
        // 没有配置文件：内置的真实 agent 默认启用，mock 不在
        let cfg = Config::load(&paths).unwrap();
        for id in BUILTIN_AGENTS {
            let ac = cfg.adapter_config(id).unwrap_or_else(|| panic!("{id} has no default entry"));
            assert!(ac.enabled && ac.command.is_none() && ac.default_model.is_none(), "{id}: {ac:?}");
        }
        assert_eq!(BUILTIN_AGENTS, &["claude-code", "codex", "antigravity"]);
        assert!(cfg.adapter_config("mock").is_none());
        assert!(Config::default().adapter_config("codex").unwrap().enabled);
        // 文件里写别的段不影响内置项；写 `enabled = false` 才关；其余键按键覆盖
        write(d.path(), "[agents.codex]\nenabled = false\n\n[agents.claude-code]\ndefault_model = \"opus\"\n");
        let cfg = Config::load(&paths).unwrap();
        assert!(!cfg.adapter_config("codex").unwrap().enabled);
        let cc = cfg.adapter_config("claude-code").unwrap();
        assert!(cc.enabled, "a section that does not mention `enabled` keeps the default");
        assert_eq!(cc.default_model.as_deref(), Some("opus"));
        write(d.path(), "[agents]\nprobe_interval = \"5m\"\n\n[agents.mock]\nenabled = true\n");
        let cfg = Config::load(&paths).unwrap();
        assert!(cfg.adapter_config("claude-code").unwrap().enabled && cfg.adapter_config("codex").unwrap().enabled);
        assert!(cfg.adapter_config("mock").unwrap().enabled);
        // `config set` 之后仍然成立，读出来的值也包含内置项
        set_value(&paths, "agents.codex.enabled", "false").unwrap();
        let cfg = Config::load(&paths).unwrap();
        assert_eq!(get_value(&cfg, "agents.codex.enabled"), Some(serde_json::json!(false)));
        assert_eq!(get_value(&cfg, "agents.claude-code.enabled"), Some(serde_json::json!(true)));
        // 解析前后一致（热加载的相等比较不能被内置项搅乱）
        assert_eq!(Config::load(&paths).unwrap(), cfg);
    }

    #[test]
    fn link_roots_default_validation_and_array_values_via_config_set() {
        let d = tempfile::tempdir().unwrap();
        let paths = Paths::new(d.path());
        assert_eq!(Config::load(&paths).unwrap().workspace.link_roots, vec!["~".to_string()]);
        // `anycon config set workspace.link_roots '["/abs/path"]'`：值按 TOML 数组解析（Windows 上绝对路径要带盘符）
        let abs = if cfg!(windows) { "C:/abs/path" } else { "/abs/path" };
        set_value(&paths, "workspace.link_roots", &format!("[\"{abs}\", \"~/work\", \"~\"]")).unwrap();
        assert_eq!(
            Config::load(&paths).unwrap().workspace.link_roots,
            vec![abs.to_string(), "~/work".to_string(), "~".to_string()]
        );
        assert_eq!(
            get_value(&Config::load(&paths).unwrap(), "workspace.link_roots"),
            Some(serde_json::json!([abs, "~/work", "~"]))
        );
        set_value(&paths, "workspace.link_roots", "[]").unwrap();
        assert!(Config::load(&paths).unwrap().workspace.link_roots.is_empty());
        // 每项必须是绝对路径或 ~ / ~/…；非法值不落盘
        let before = std::fs::read_to_string(paths.config_toml()).unwrap();
        for bad in
            ["[\"relative/path\"]", "[\"\"]", "[\"~user/x\"]", "[\"./x\"]", "[\"/a\\nb\"]", "[\"/ok\", \"nope\"]"]
        {
            assert!(matches!(set_value(&paths, "workspace.link_roots", bad), Err(ConfigError::Invalid(_))), "{bad}");
        }
        assert_eq!(std::fs::read_to_string(paths.config_toml()).unwrap(), before);
        // 示例配置带着缺省值，能解析
        let example = default_config_toml(None, None, "~/anycon");
        assert!(example.contains("link_roots = [\"~\"]"));
        write(d.path(), &example);
        assert_eq!(Config::load(&paths).unwrap().workspace.link_roots, vec!["~".to_string()]);
    }

    // ---------------- ACP agent

    fn acp_cfg(toml: &str) -> Result<Config, ConfigError> {
        let d = tempfile::tempdir().unwrap();
        write(d.path(), toml);
        Config::load(&Paths::new(d.path()))
    }

    #[test]
    fn every_registry_acp_agent_has_a_default_entry_and_is_implicit_until_touched() {
        let cfg = Config::default();
        let names: Vec<&str> = cfg.acp_names().collect();
        for id in anycon_adapters::acp::registry_ids() {
            assert!(names.contains(&id), "{id}");
            assert!(cfg.adapter_config(id).unwrap().enabled);
            assert!(cfg.is_implicit_acp(id), "{id}");
        }
        assert_eq!(names.len(), 8);
        // 用户动过（关掉 / 改命令 / 设默认值）就不再是「隐含的」；自己加的 agent 从来不是
        let cfg = acp_cfg("[agents.acp.opencode]\nenabled = false\n[agents.acp.gemini]\ncommand = \"/opt/g/gemini --acp\"\n[agents.acp.pi]\ndefault_mode = \"x\"\n[agents.acp.mine]\ncommand = \"mine --acp\"\n").unwrap();
        for id in ["opencode", "gemini", "pi", "mine"] {
            assert!(!cfg.is_implicit_acp(id), "{id}");
        }
        assert!(cfg.is_implicit_acp("goose"));
        assert!(!cfg.adapter_config("opencode").unwrap().enabled);
        assert_eq!(cfg.adapter_config("gemini").unwrap().command.as_deref(), Some("/opt/g/gemini --acp"));
        assert_eq!(cfg.adapter_config("mine").unwrap().command.as_deref(), Some("mine --acp"));
        assert_eq!(cfg.acp_names().count(), 9);
        // 其余 adapter 的配置不受影响
        assert!(cfg.adapter_config("codex").unwrap().enabled);
        assert!(cfg.adapter_config("mock").is_none());
    }

    #[test]
    fn acp_entries_are_validated() {
        // 自己加的 agent 必须写命令
        let e = acp_cfg("[agents.acp.mine]\nenabled = true\n").unwrap_err().to_string();
        assert!(e.contains("agents.acp.mine.command"), "{e}");
        assert!(acp_cfg("[agents.acp.mine]\ncommand = \"  \"\n").is_err());
        // 名字的规则；保留字
        for bad in ["Mine", "a b", "codex", "claude-code", "mock", "env"] {
            let e = acp_cfg(&format!("[agents.acp.\"{bad}\"]\ncommand = \"x\"\n")).unwrap_err().to_string();
            assert!(e.contains(&format!("agents.acp.{bad}")), "{bad}: {e}");
        }
        // 写成 `[agents.opencode]` 不会生效：报错并指路
        let e = acp_cfg("[agents.opencode]\nenabled = false\n").unwrap_err().to_string();
        assert!(e.contains("[agents.acp.opencode]"), "{e}");
        // 写错类型
        assert!(acp_cfg("[agents.acp]\nopencode = 3\n").is_err());
        // 注册表里的 agent 不用写命令
        acp_cfg("[agents.acp.opencode]\ndangerous_modes = [\"yolo\"]\n").unwrap();
    }

    #[test]
    fn acp_keys_can_be_read_and_set_and_are_hot() {
        let d = tempfile::tempdir().unwrap();
        write(d.path(), "");
        let paths = Paths::new(d.path());
        set_value(&paths, "agents.acp.mine.command", "\"mine --acp\"").unwrap();
        set_value(&paths, "agents.acp.opencode.default_mode", "\"code\"").unwrap();
        let cfg = Config::load(&paths).unwrap();
        assert_eq!(get_value(&cfg, "agents.acp.mine.command"), Some(serde_json::json!("mine --acp")));
        assert_eq!(cfg.adapter_config("opencode").unwrap().default_mode.as_deref(), Some("code"));
        // 一个没有命令的新 agent 写不进去（整体校验失败，文件不变）
        assert!(set_value(&paths, "agents.acp.broken.enabled", "true").is_err());
        assert!(Config::load(&paths).unwrap().adapter_config("broken").is_none());
        assert!(is_hot_key("agents.acp.mine.command"));
        assert!(is_hot_key("agents.acp.mine.env.FOO"));
        assert!(is_hot_key("agents.acp.opencode.enabled"));
        assert!(!is_hot_key("agents.claude-code.command"));
    }

    #[test]
    fn extra_roots_default_to_none_validate_like_link_roots_and_are_set_via_config_set() {
        let d = tempfile::tempdir().unwrap();
        let paths = Paths::new(d.path());
        let cfg = Config::load(&paths).unwrap();
        assert!(cfg.workspace.extra_roots.is_empty() && cfg.workspace_extra_roots().is_empty());
        let abs = if cfg!(windows) { "C:/ext/projects" } else { "/ext/projects" };
        set_value(&paths, "workspace.extra_roots", &format!("[\"{abs}\", \"~/more\"]")).unwrap();
        let cfg = Config::load(&paths).unwrap();
        assert_eq!(cfg.workspace.extra_roots, vec![abs.to_string(), "~/more".to_string()]);
        let expanded = cfg.workspace_extra_roots();
        assert_eq!(expanded[0], PathBuf::from(abs));
        assert!(!expanded[1].starts_with("~") || crate::util::home_dir().is_none(), "{expanded:?}");
        assert_eq!(get_value(&cfg, "workspace.extra_roots"), Some(serde_json::json!([abs, "~/more"])));
        // 每项必须是绝对路径或 ~ / ~/…；非法值不落盘
        let before = std::fs::read_to_string(paths.config_toml()).unwrap();
        for bad in ["[\"relative/path\"]", "[\"\"]", "[\"~user/x\"]", "[\"/a\\nb\"]", "[\"/ok\", \"nope\"]"] {
            assert!(
                matches!(set_value(&paths, "workspace.extra_roots", bad), Err(ConfigError::Invalid(m)) if m.contains("workspace.extra_roots")),
                "{bad}"
            );
        }
        assert_eq!(std::fs::read_to_string(paths.config_toml()).unwrap(), before);
        // 示例配置里是注释掉的例子，能解析、缺省为空
        let example = default_config_toml(None, None, "~/anycon");
        assert!(example.contains("# extra_roots = ["));
        write(d.path(), &example);
        assert!(Config::load(&paths).unwrap().workspace.extra_roots.is_empty());
    }
}
