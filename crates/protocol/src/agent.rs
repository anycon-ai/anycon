//! agent 探测结果与能力声明。客户端不内置任何 agent 知识，全部来自这里（docs/spec/daemon.md § 5）。

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::TimestampMs;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AgentStatus {
    Ready,
    /// 首次探测还没跑完。
    Loading,
    Disabled,
    NotInstalled,
    NotAuthenticated,
    UnsupportedVersion,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct AgentIssue {
    /// 稳定码，如 `binary_not_found`、`login_required`、`version_too_old`、`probe_timeout`。
    pub code: String,
    pub message: String,
    /// 修复建议，通常是一条可复制的命令。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct Choice {
    pub id: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// 某个模型支持的思考等级。**挂在模型上**，不同模型不同。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct ThinkingOptions {
    pub options: Vec<Choice>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct ModelInfo {
    /// 原样传给 agent 的字符串。
    pub id: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default)]
    pub default: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking: Option<ThinkingOptions>,
    /// 如 `1m`。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ModeRisk {
    /// 只读 / 只规划。
    Safe,
    Normal,
    /// 全部放行。需 `permissions.allow_dangerous_modes`，UI 要确认。
    Dangerous,
}

/// 权限模式。id 是 agent 自己的（Claude Code 的 `acceptEdits`、Codex 的 `workspace`…），不翻译不归一。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct ModeInfo {
    pub id: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default)]
    pub default: bool,
    pub risk: ModeRisk,
    /// 无人值守时可以使用；由 agent 自己处理自动审批。
    #[serde(default)]
    pub unattended: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ConfigOptionKind {
    Bool,
    Select,
    Text,
}

/// agent 特定的其他选项（Codex fast mode、ACP 自定义 configOptions…）。客户端用通用控件渲染。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct ConfigOption {
    pub id: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub kind: ConfigOptionKind,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub choices: Vec<Choice>,
    #[serde(default)]
    pub default: Value,
}

/// agent 自己的斜杠命令：消息以 `/<name>` 开头、单独发一条时，由 agent 自己执行（docs/spec/daemon.md § 5.2）。
/// 清单取自 agent 自己报的命令表（不是 adapter 内置的）；adapter 去掉和 anycon 自己的控件重复的（换模型、思考等级等）
/// 和对 anycon 没有意义的。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct CommandInfo {
    /// 不带前导 `/`，如 `compact`。
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// 参数的写法提示，如 `<condition>`、`[focus]`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub argument_hint: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, schemars::JsonSchema)]
pub struct AgentCapabilities {
    /// 其他节点可以镜像这个 agent。旧节点缺省为 false。
    #[serde(default)]
    pub mirrorable: bool,
    /// 被镜像时这个 agent 有能用的审查器（auto 模式的前提）。旧节点缺省为 false。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub mirror_reviewer: bool,
    /// 进程退出后能否续接。
    pub resume: bool,
    pub interrupt: bool,
    /// turn 进行中能否插话。
    pub interject: bool,
    /// 能单独停下一个后台任务、读后台命令的输出（`session.task_stop` / `session.task_output`）。旧节点缺省为 false。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub task_control: bool,
    /// agent **原生**收的附件 mime，如 `image/png`。其它附件（非图片、这里没列出的图片格式）不受它限制：daemon 把它们落到
    /// 会话工作目录并在文字里附上路径（ADR-44）。
    #[serde(default)]
    pub attachments: Vec<String>,
    /// 会不会发 `thinking_delta`。
    pub thinking_stream: bool,
    /// `turn_done` 带不带 usage。
    pub usage: bool,
    pub structured_output: bool,
    /// 支持每会话 env。
    pub env: bool,
    /// 支持回退原生对话。
    pub rewind: bool,
    /// 支持恢复原生文件检查点。
    #[serde(default)]
    pub rewind_files: bool,
    /// 支持以已有 agent 会话为起点分叉。
    #[serde(default)]
    pub fork: bool,
    /// 可以发现本机原生会话并续接。
    #[serde(default)]
    pub import: bool,
    /// 会话的 `system_prompt_append` 真的会交给 agent（docs/spec/daemon.md § 6.3）。为 false（通用 ACP agent、旧 daemon）时，
    /// 决策档案里的规则注入不到它的会话里（§ 23.5）。
    #[serde(default)]
    pub system_prompt: bool,
    /// 能做一次性调用：不开会话、没有工具，给 `kind = "agent"` 的判断后端用（docs/spec/daemon.md § 25.1）。
    /// 旧 daemon 没有这个字段，按 false。
    #[serde(default)]
    pub oneshot: bool,
}

/// 项目节点 B 在 agent.list 中标出的镜像源节点。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct AgentHost {
    /// 源节点的设备 id。
    pub node_id: crate::DeviceId,
    /// 源节点的显示名。
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct AgentInfo {
    /// 镜像 agent 所在的源节点；本机 agent 省略。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<AgentHost>,
    /// adapter id：`claude-code`、`codex`、`antigravity`、`mock`、通用 ACP agent 用自己的名字。
    pub id: String,
    pub label: String,
    /// `claude-stream-json` | `codex-app-server` | `antigravity-acp` | `acp` | `sdk` | `mock`
    pub driver: String,
    pub enabled: bool,
    pub status: AgentStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub issue: Option<AgentIssue>,
    #[serde(default)]
    pub models: Vec<ModelInfo>,
    #[serde(default)]
    pub allow_custom_model: bool,
    #[serde(default)]
    pub modes: Vec<ModeInfo>,
    #[serde(default)]
    pub options: Vec<ConfigOption>,
    /// 经 anycon 发送也能用的斜杠命令。空 = 没有已知的命令（agent 不支持、列表要开会话才拿得到，或旧 daemon）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub commands: Vec<CommandInfo>,
    #[serde(default)]
    pub capabilities: AgentCapabilities,
    pub probed_at_ms: TimestampMs,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, schemars::JsonSchema)]
pub struct AgentListParams {
    /// 强制重探（含模型列表那一步）。
    #[serde(default)]
    pub refresh: bool,
    /// 等于当前 etag 时返回 `not_modified = true` 且 `agents` 为空。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub if_none_match: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct AgentListResult {
    pub agents: Vec<AgentInfo>,
    pub etag: String,
    #[serde(default)]
    pub not_modified: bool,
}

/// `agent.usage` 的参数。
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, schemars::JsonSchema)]
pub struct AgentUsageParams {
    /// 用户点了「重新检测」：不管手里的数字新不新都重读一次（离上一次读不到 30 秒时仍不重读）。
    #[serde(default)]
    pub refresh: bool,
}

/// 一个 agent 登录的账号此刻的用量窗口（docs/spec/daemon.md § 5.8）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct AgentUsage {
    /// `AgentInfo.id`。
    pub id: String,
    /// 先账号级的、后按模型的，短窗口在前。空 = 读到了，但这个账号没有用量窗口（如 API key 登录）。
    #[serde(default)]
    pub limits: Vec<crate::session::UsageWindow>,
    /// 最近一次从 agent 得到用量的时间。
    pub updated_at_ms: TimestampMs,
}

/// `agent.usage` 的结果，也是 `agent.usage_changed` 的参数：这个节点上所有知道用量的 agent，整份替换。
/// 还没读到、读不到、不支持的 agent 不在里面。
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, schemars::JsonSchema)]
pub struct AgentUsageResult {
    pub agents: Vec<AgentUsage>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct AgentDiagnoseParams {
    pub id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct DiagnosticField {
    pub label: String,
    pub value: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct AgentDiagnoseResult {
    pub id: String,
    /// 人类可读全文（`anycon doctor` 直接打印）。
    pub text: String,
    /// 结构化：命令来源、daemon PATH、shell、which -a、解析路径、版本、认证、模型数、状态。
    pub fields: Vec<DiagnosticField>,
}
