//! 流程（docs/spec/daemon.md § 30，ADR-82）。
//!
//! 定义类型（§ 30.2、§ 30.3）：`Flow` 和它的角色、步骤、构件、引用、条件，以及校验问题 `FlowIssue`；
//! 运行记录类型（§ 30.5）：`FlowRun`、`FlowExec` 和它们的枚举；`flow.run_get` 等读取方法和 `flow.run_changed` /
//! `flow.run_exec` 两个通知用它们（§ 30.12）。
//!
//! 带 `#[serde(other)] Unknown` 的枚举是为了让旧客户端能解析新 daemon 发来的数据（遇到不认识的取值时不失败）；
//! daemon 在校验时拒绝含有 `Unknown` 的定义（`unsupported`）。

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::{DeviceId, TimestampMs};

/// 定义的格式版本（§ 30.2 `Flow.format`）。
pub const FLOW_FORMAT: u32 = 1;
/// 内置模板的 `id` 前缀（§ 30.4）。
pub const FLOW_BUILTIN_PREFIX: &str = "builtin:";

fn is_keep(c: &FlowChanges) -> bool {
    *c == FlowChanges::Keep
}

fn one() -> u32 {
    1
}

fn is_one(n: &u32) -> bool {
    *n == 1
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

/// 一份流程定义（§ 30.2）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct Flow {
    /// 人保存的：客户端生成的小写带连字符 UUID；内置模板：`builtin:<名字>`。只做校验的请求里可以不带。
    #[serde(default)]
    pub id: String,
    /// 单行，1–80 个码点。
    pub name: String,
    /// 定义的格式版本，目前只有 [`FLOW_FORMAT`]。
    pub format: u32,
    /// 内置模板，只读（§ 30.4）。
    #[serde(default)]
    pub builtin: bool,
    /// 角色表：1–8 个，name 匹配 `[a-z0-9_]{1,32}`。
    pub roles: BTreeMap<String, FlowRole>,
    /// 从上到下顺序执行，至少一个。
    pub body: Vec<FlowNode>,
    #[serde(default)]
    pub created_ms: TimestampMs,
    #[serde(default)]
    pub updated_ms: TimestampMs,
    /// daemon 算的（§ 30.3），请求里带了也忽略。
    #[serde(default)]
    pub bounds: FlowBounds,
    /// daemon 算的校验警告，空时不出现。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<FlowIssue>,
    /// daemon 读出一份已保存的流程时算的校验错误；请求里带了也忽略。非空表示这个版本的 daemon 没法按现在存的样子运行它
    /// （例如存它的是更新版本，里面有这个版本不认识的步骤）。空时不出现。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub errors: Vec<FlowIssue>,
}

/// 最坏情形的上界（§ 30.3）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, schemars::JsonSchema)]
pub struct FlowBounds {
    /// 最坏派发次数。
    pub max_dispatches: u32,
    /// 同时执行的上限；没有并行的构件时恒为 1。
    pub max_parallel: u32,
    /// 判断步骤最多调用后端的次数，旧节点不提供。
    #[serde(default, skip_serializing_if = "is_zero")]
    pub max_judge_calls: u32,
}

/// 一个角色（§ 30.2 `FlowRole`）。所有字段都可省。
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, schemars::JsonSchema)]
pub struct FlowRole {
    /// 显示用，1–40 个码点。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// agent id。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking: Option<String>,
    /// 权限模式；不能是危险模式。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    /// 不推送（§ 30.6）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub no_push: Option<bool>,
    /// 另一个角色的 name：没指定 agent 时，尽量选和它不同的。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub differ_from: Option<String>,
}

/// 流程里的一个步骤或构件，`kind` 是标签（§ 30.2）。
/// `Unknown` 接住这个版本不认识的 `kind`，daemon 校验时拒绝。
/// 更新的 daemon 发来的、这个版本不认识的取值，在线路上是它原来的字符串，不是字面的 `unknown`：TypeScript 代码要放在 default 分支里处理，不能去匹配 `"unknown"`。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum FlowNode {
    /// 派一个 agent 做一件事。
    Agent {
        /// 匹配 `[a-z0-9_]{1,32}`，一份流程里不重复。
        id: String,
        /// 单行，1–80 个码点；缺省显示 `id`。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        /// 用的角色名，必须在 `Flow.roles` 里。
        role: String,
        /// 说明，1–8192 字节，原样放在消息开头。
        prompt: String,
        /// 要带进消息的上游输出，最多 8 个。
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        inputs: Vec<FlowInput>,
        /// 这一步要交出的输出字段，最多 8 个。
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        outputs: BTreeMap<String, FlowOutput>,
        /// 这一步的文件改动留下还是丢掉。
        #[serde(default, skip_serializing_if = "is_keep")]
        changes: FlowChanges,
        /// 出错后自动重来几次，0..=3。
        #[serde(default, skip_serializing_if = "is_zero")]
        retries: u32,
    },
    /// 等人放行。
    Gate {
        id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        form: FlowGateForm,
        /// `review` 形式：要人审的 `list` 字段；`confirm` 形式不能带。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        of: Option<FlowRef>,
        /// 给放行的人看的说明，≤ 1 KiB。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        note: Option<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        options: Vec<FlowOption>,
    },
    /// 在项目上定义的检查命令（§ 30.18）。
    Check {
        id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        name: String,
    },
    /// 由判断后端选择一个值（§ 30.19）。
    Judge {
        id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        question: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        inputs: Vec<FlowInput>,
        values: Vec<String>,
        #[serde(default, skip_serializing_if = "is_zero")]
        retries: u32,
    },
    /// 按顺序取第一个条件成立的分支（§ 30.17）。
    Choice {
        id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        branches: Vec<FlowBranch>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        otherwise: Vec<FlowNode>,
    },
    /// 同时执行各个分支，按书写顺序合并（§ 30.21）。
    Parallel {
        /// 构件的唯一标识符。
        id: String,
        /// 单行标题，缺省显示标识符。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        /// 同时执行的 2–8 个非空分支。
        branches: Vec<FlowLaneBody>,
        /// 合并冲突时使用的角色和提示。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        resolve: Option<FlowResolve>,
    },
    /// 重复执行体，直到 `until` 成立或到 `max` 轮。
    Loop {
        id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        /// 1..=20。
        max: u32,
        until: FlowCond,
        body: Vec<FlowNode>,
    },
    /// 对一个 `list` 的每一项各执行一遍体。
    Map {
        id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        /// 指向一个 `list` 字段。
        over: FlowRef,
        /// 1..=50，不能小于 `over` 那个 `list` 的 `max_items`。
        max: u32,
        body: Vec<FlowNode>,
        /// 最多同时执行几条，1–8；缺省 1，串行执行。
        #[serde(default = "one", skip_serializing_if = "is_one")]
        parallel: u32,
        /// 并行执行时解决合并冲突的角色和提示。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        resolve: Option<FlowResolve>,
    },
    /// 这个版本不认识的 `kind`；daemon 自己不产生它。
    #[serde(other)]
    Unknown,
}

/// 并行构件的一个分支，不改变所属块（§ 30.21）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct FlowLaneBody {
    /// 单行标题，1–80 个码点。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// 分支里的步骤和构件，不能为空。
    pub body: Vec<FlowNode>,
}

/// 合并冲突时派发的 agent 步骤（§ 30.21）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct FlowResolve {
    /// 已声明的角色名。
    pub role: String,
    /// 固定提示，最多 8192 字节；只有空白等于没写。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    /// 一次合并里最多自动重试几次，0–3。
    #[serde(default, skip_serializing_if = "is_zero")]
    pub retries: u32,
}

/// 分支不占执行位置，体可以为空（§ 30.17）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct FlowBranch {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub when: FlowCond,
    #[serde(default)]
    pub body: Vec<FlowNode>,
}

/// 提问时供人选择的一个选项（§ 30.9）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct FlowOption {
    pub value: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

impl FlowNode {
    /// 节点的 id；`Unknown` 没有。
    pub fn id(&self) -> Option<&str> {
        match self {
            FlowNode::Agent { id, .. }
            | FlowNode::Gate { id, .. }
            | FlowNode::Check { id, .. }
            | FlowNode::Judge { id, .. }
            | FlowNode::Choice { id, .. }
            | FlowNode::Parallel { id, .. }
            | FlowNode::Loop { id, .. }
            | FlowNode::Map { id, .. } => Some(id),
            FlowNode::Unknown => None,
        }
    }
}

/// `agent` 步骤的文件改动去留（§ 30.2 `changes`）。
/// 更新的 daemon 发来的、这个版本不认识的取值，在线路上是它原来的字符串，不是字面的 `unknown`：TypeScript 代码要放在 default 分支里处理，不能去匹配 `"unknown"`。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FlowChanges {
    /// 改动留下并提交（缺省）。
    #[default]
    Keep,
    /// 步骤结束时丢掉对工作区的改动，给只该读不该改的步骤用。
    Discard,
    /// 这个版本不认识的取值；daemon 自己不产生它。
    #[serde(other)]
    Unknown,
}

/// `gate` 的形式（§ 30.2）。
/// 更新的 daemon 发来的、这个版本不认识的取值，在线路上是它原来的字符串，不是字面的 `unknown`：TypeScript 代码要放在 default 分支里处理，不能去匹配 `"unknown"`。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FlowGateForm {
    /// 只要人点一下放行。
    Confirm,
    /// 人审一个 `list`，产出 `approved`。
    Review,
    Question,
    /// 这个版本不认识的取值；daemon 自己不产生它。
    #[serde(other)]
    Unknown,
}

/// `agent` 步骤的一个输出字段的类型，`type` 是标签（§ 30.2 `FlowOutput`）。
/// 更新的 daemon 发来的、这个版本不认识的取值，在线路上是它原来的字符串，不是字面的 `unknown`：TypeScript 代码要放在 default 分支里处理，不能去匹配 `"unknown"`。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum FlowOutput {
    /// 2–8 个取值，各匹配 `[a-z0-9_]{1,32}`。
    Enum { values: Vec<String> },
    /// 有限的数。
    Number,
    /// 文字；`max_bytes` 1..=16384，缺省 4096。
    Text {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_bytes: Option<u32>,
    },
    /// 条目是对象的列表：`max_items` 1..=50，`fields` 1–6 个字段名，每个字段是 ≤ 2 KiB 的文字。
    List { max_items: u32, fields: Vec<String> },
    /// 这个版本不认识的取值；daemon 自己不产生它。
    #[serde(other)]
    Unknown,
}

/// 某一步的某个输出字段（§ 30.2 `FlowRef`）。
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, schemars::JsonSchema)]
pub struct FlowRef {
    pub step: String,
    pub field: String,
}

/// `agent` 步骤引用的一个上游输出（§ 30.2 `FlowInput`）。
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, schemars::JsonSchema)]
pub struct FlowInput {
    #[serde(rename = "ref")]
    pub reference: FlowRef,
    /// 消息里这一段的标题，1–60 个码点；缺省用被引用步骤的 title，再没有用它的 id。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

/// `loop.until` 的条件：`all` 里 1–4 个比较全部成立才成立（§ 30.2）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct FlowCond {
    pub all: Vec<FlowTest>,
}

/// 条件里的一个比较。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct FlowTest {
    #[serde(rename = "ref")]
    pub reference: FlowRef,
    pub op: FlowOp,
    pub value: FlowValue,
}

/// 比较符。`eq` / `ne` 用于枚举和数字，其余四种只用于数字（§ 30.3 `cond`）。
/// 更新的 daemon 发来的、这个版本不认识的取值，在线路上是它原来的字符串，不是字面的 `unknown`：TypeScript 代码要放在 default 分支里处理，不能去匹配 `"unknown"`。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FlowOp {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    /// 这个版本不认识的取值；daemon 自己不产生它。
    #[serde(other)]
    Unknown,
}

/// 比较的右值：文字（枚举的取值）或数字。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(untagged)]
pub enum FlowValue {
    Text(String),
    Number(f64),
}

/// 校验出的一个问题（§ 30.3）。`node` 是出问题的步骤或构件的 `id`（整份定义的问题没有）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct FlowIssue {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node: Option<String>,
    pub code: FlowIssueCode,
    /// 出问题的字段，如 `roles.coder.label`、`inputs[0].ref`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub field: Option<String>,
}

/// 问题代码（§ 30.3 的两张表）。
/// 更新的 daemon 发来的、这个版本不认识的取值，在线路上是它原来的字符串，不是字面的 `unknown`：TypeScript 代码要放在 default 分支里处理，不能去匹配 `"unknown"`。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FlowIssueCode {
    Format,
    Unsupported,
    Size,
    Id,
    Role,
    Field,
    Ref,
    Cond,
    MapOver,
    GateOf,
    Empty,
    TooManyDispatches,
    /// 并行车道里包含等待人的步骤。
    ParallelGate,
    /// 同时执行的最坏上界超过 16。
    TooParallel,
    /// 警告：`map.over` 直接指向 `agent` 步骤的输出，中间没有 `review` 形式的 `gate`。
    UngatedMap,
    /// 这个版本不认识的取值；daemon 自己不产生它。
    #[serde(other)]
    Unknown,
}

impl FlowIssueCode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Format => "format",
            Self::Unsupported => "unsupported",
            Self::Size => "size",
            Self::Id => "id",
            Self::Role => "role",
            Self::Field => "field",
            Self::Ref => "ref",
            Self::Cond => "cond",
            Self::MapOver => "map_over",
            Self::GateOf => "gate_of",
            Self::Empty => "empty",
            Self::TooManyDispatches => "too_many_dispatches",
            Self::ParallelGate => "parallel_gate",
            Self::TooParallel => "too_parallel",
            Self::UngatedMap => "ungated_map",
            Self::Unknown => "unknown",
        }
    }
}

/// 角色在列表里的摘要：只留显示用的 `label`。
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, schemars::JsonSchema)]
pub struct FlowRoleSummary {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

/// `flow.list` 的一项（docs/spec/daemon.md § 30.12）：`Flow` 去掉 `body`，`roles` 只留各角色的 `label`。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct FlowSummary {
    pub id: String,
    pub name: String,
    pub format: u32,
    pub builtin: bool,
    pub roles: BTreeMap<String, FlowRoleSummary>,
    pub created_ms: TimestampMs,
    pub updated_ms: TimestampMs,
    pub bounds: FlowBounds,
    /// 校验警告，空时不出现。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<FlowIssue>,
    /// daemon 读出一份已保存的流程时算的校验错误；请求里带了也忽略。非空表示这个版本的 daemon 没法按现在存的样子运行它
    /// （例如存它的是更新版本，里面有这个版本不认识的步骤）。空时不出现。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub errors: Vec<FlowIssue>,
}

impl From<&Flow> for FlowSummary {
    fn from(f: &Flow) -> Self {
        FlowSummary {
            id: f.id.clone(),
            name: f.name.clone(),
            format: f.format,
            builtin: f.builtin,
            roles: f.roles.iter().map(|(k, r)| (k.clone(), FlowRoleSummary { label: r.label.clone() })).collect(),
            created_ms: f.created_ms,
            updated_ms: f.updated_ms,
            bounds: f.bounds,
            warnings: f.warnings.clone(),
            errors: f.errors.clone(),
        }
    }
}

/// `flow.list` 的结果：内置模板在前，人保存的按 `updated_ms` 从新到旧。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct FlowListResult {
    pub flows: Vec<FlowSummary>,
}

/// `flow.get` / `flow.delete` 的参数。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct FlowIdParams {
    pub id: String,
}

/// `flow.validate` 的参数：只校验，不保存；`flow.id` 可以缺省。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct FlowValidateParams {
    pub flow: Flow,
}

/// `flow.validate` 的结果；有错误时没有 `bounds`。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct FlowValidateResult {
    pub errors: Vec<FlowIssue>,
    pub warnings: Vec<FlowIssue>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bounds: Option<FlowBounds>,
}

/// `flow.put` 的参数：按 `flow.id` 新建或整份替换。给了 `if_updated_ms` 时，只在它正是现在的 `updated_ms` 时才写。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct FlowPutParams {
    pub flow: Flow,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub if_updated_ms: Option<u64>,
}

/// `flow.changed` 通知：保存或删除之后发给所有在线客户端。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct FlowChanged {
    pub id: String,
    /// 删除时没有。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flow: Option<FlowSummary>,
    pub deleted: bool,
}

// ---- 运行记录（§ 30.5） ----

/// `FlowRun.status`（§ 30.5）。
/// 更新的 daemon 发来的、这个版本不认识的取值，在线路上是它原来的字符串，不是字面的 `unknown`：TypeScript 代码要放在 default 分支里处理，不能去匹配 `"unknown"`。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FlowRunStatus {
    /// 在往下走，或者在等一个会话结束。
    Running,
    /// 停在一个 `gate` 上等人答复。
    Waiting,
    /// 停下来了，`pause.reason` 写明原因。
    Paused,
    /// 定义走完了。
    Done,
    /// 被人取消，或者在 `gate` 上选了停止。
    Cancelled,
    /// 这个版本不认识的取值；daemon 自己不产生它。
    #[serde(other)]
    Unknown,
}

/// 运行暂停的原因（§ 30.10）。
/// 更新的 daemon 发来的、这个版本不认识的取值，在线路上是它原来的字符串，不是字面的 `unknown`：TypeScript 代码要放在 default 分支里处理，不能去匹配 `"unknown"`。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FlowPauseReason {
    /// 人调了 `flow.run_pause`。
    User,
    /// 下一次派发会超过 `limits.max_dispatches`。
    Limit,
    /// 过了 `limits.deadline_ms`。
    Deadline,
    /// 节点今天的派发次数用完。
    Budget,
    /// 一个 `loop` 跑满了允许的轮数，条件还不成立。
    LoopMax,
    /// 一个 `loop` 这一轮和上一轮没有进展。
    NoProgress,
    /// 一个位置上的执行失败、允许的次数用完。
    Error,
    /// 同上，最近那次失败是输出不合格。
    BadOutput,
    /// 会话 2 小时没有任何事件。
    Stuck,
    /// 人在当前的会话里发了消息或取消了它。
    TakenOver,
    /// 限额类的错误。
    UsageLimit,
    /// 不能提交、不能存成引用，或者 worktree 不在运行的分支上。
    GitState,
    /// 运行的 worktree 建不出来或者复核不过。
    Worktree,
    Check,
    Judge,
    /// 这一步的角色是镜像 agent，它所在的节点不在线、断开了、或者拒绝了这一步（§ 30.16）；`pause.detail` 是
    /// `not_ready`、`offline`、`refused`。
    AgentUnavailable,
    /// 合并有冲突，需要人选择恢复方式。
    MergeConflict,
    /// 执行 `check` 步骤的节点不在线，或者拒绝了这一步（§ 30.22）；`pause.detail` 是 `offline`、`refused`。
    NodeUnavailable,
    /// 这个版本不认识的取值；daemon 自己不产生它。
    #[serde(other)]
    Unknown,
}

impl FlowPauseReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Limit => "limit",
            Self::Deadline => "deadline",
            Self::Budget => "budget",
            Self::LoopMax => "loop_max",
            Self::NoProgress => "no_progress",
            Self::Error => "error",
            Self::BadOutput => "bad_output",
            Self::Stuck => "stuck",
            Self::TakenOver => "taken_over",
            Self::UsageLimit => "usage_limit",
            Self::GitState => "git_state",
            Self::Worktree => "worktree",
            Self::Check => "check",
            Self::Judge => "judge",
            Self::AgentUnavailable => "agent_unavailable",
            Self::MergeConflict => "merge_conflict",
            Self::NodeUnavailable => "node_unavailable",
            Self::Unknown => "unknown",
        }
    }
}

/// `status = running` 但此刻没在往下走的原因（§ 30.7）；算出来的，不存。
/// 更新的 daemon 发来的、这个版本不认识的取值，在线路上是它原来的字符串，不是字面的 `unknown`：TypeScript 代码要放在 default 分支里处理，不能去匹配 `"unknown"`。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FlowHold {
    /// 节点上流程被整体暂停。
    NodePaused,
    /// 名额不够。
    Capacity,
    Judge,
    /// 这个版本不认识的取值；daemon 自己不产生它。
    #[serde(other)]
    Unknown,
}

/// `FlowRun.pause`：`status = paused` 时有（§ 30.10）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct FlowPause {
    pub reason: FlowPauseReason,
    /// 相关的步骤。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node: Option<String>,
    /// 相关的执行。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seq: Option<u64>,
    /// 到这个时间自动恢复（限额）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resume_at_ms: Option<u64>,
    /// 附加信息，如最近一次的错误码。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// `FlowRun.gate`：`status = waiting` 时有（§ 30.9）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct FlowGateWait {
    /// 那条 `waiting` 执行的 `seq`。
    pub seq: u64,
    pub node: String,
    pub form: FlowGateForm,
}

/// 开始时解析好的角色（§ 30.5 `FlowRun.roles`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct FlowRunRole {
    pub agent: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking: Option<String>,
    pub mode: String,
    pub no_push: bool,
}

/// 一个 `check` 步骤放在哪个节点、那个节点的哪个项目上执行（§ 30.22）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct FlowRemoteCheck {
    /// 执行检查的节点，必须是一条镜像连接的对端。
    pub node: DeviceId,
    /// 那个节点上的项目名。
    pub project: String,
}

/// 运行的上限，只由人在开始和恢复时给（§ 30.10）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct FlowLimits {
    /// 这次运行总共能派发几次。
    pub max_dispatches: u32,
    /// 过了这个时间不再启动新的一步。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deadline_ms: Option<u64>,
}

/// 一次流程运行（§ 30.5）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct FlowRun {
    /// 小写带连字符的 UUID。
    pub id: String,
    pub todo_id: String,
    /// 开始时用的流程；之后这个流程被改、被删都不影响这次运行。
    pub flow_id: String,
    pub flow_name: String,
    pub project: String,
    pub status: FlowRunStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pause: Option<FlowPause>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gate: Option<FlowGateWait>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hold: Option<FlowHold>,
    /// 开始时解析好的角色。
    pub roles: BTreeMap<String, FlowRunRole>,
    /// 放到别的节点上执行的 `check` 步骤，按步骤 id（§ 30.22）；开始时定下，之后不变。没列出的在本机执行。
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub checks: BTreeMap<String, FlowRemoteCheck>,
    pub limits: FlowLimits,
    /// 已经派发了几次。
    pub dispatches: u32,
    /// 建好之前没有。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree: Option<crate::SessionWorktree>,
    /// 还没合并或放弃的车道，按编号排序。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lanes: Vec<FlowLane>,
    /// 最新一条 `FlowExec` 的 `seq`。
    pub last_seq: u64,
    pub started_by: crate::TodoActor,
    pub started_ms: TimestampMs,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_ms: Option<TimestampMs>,
    /// 返工运行（§ 30.6「返工」）才有。要改什么的原话不在这里，见 [`FlowRunGetResult::rework_note`]。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rework: Option<FlowRework>,
}

/// 一次返工运行从哪里来（§ 30.5）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct FlowRework {
    /// 对哪一次已经结束的运行的交付提出修改。
    pub run_id: String,
    /// 人看过的那个交付提交：这次运行的分支从它开始。
    pub sha: String,
    /// 整件工作的比较起点：较早那次运行自己也是返工时沿用它的 `origin_sha`，否则是它开始时的提交。
    pub origin_sha: String,
}

/// `flow.start` 的 `rework`（§ 30.6「返工」）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct FlowReworkStart {
    /// 同一项上已经 `done` 的运行。
    pub run_id: String,
    /// 人看过的交付提交，40 或 64 位十六进制。
    pub sha: String,
    /// 要改什么：去掉首尾空白后非空，不超过 4 KiB。原样存下来，随总目标发给 agent。
    pub note: String,
}

/// 尚未合并的并行车道（§ 30.21）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct FlowLane {
    /// 运行内从 1 起的车道编号。
    pub no: u32,
    /// 所属 parallel 或 map 的标识符。
    pub node: String,
    /// 位置，同合并执行的位置。
    pub at: Vec<FlowAt>,
    /// 分支或条目的序号，从 1 起。
    pub index: u32,
    /// 上一层车道编号；运行自己的 worktree 没有编号。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<u32>,
    /// 此刻的执行或合并状态。
    pub status: FlowLaneStatus,
    /// 从上一层分叉时的提交。
    pub fork_sha: String,
    /// 车道的工作区，建好之后才有。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree: Option<crate::SessionWorktree>,
    /// 此刻没有继续执行的原因，算出来的、不存储。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hold: Option<FlowHold>,
}

/// 车道的执行和合并状态（§ 30.21）。
/// 更新的 daemon 发来的、这个版本不认识的取值，在线路上是它原来的字符串，不是字面的 `unknown`：TypeScript 代码要放在 default 分支里处理，不能去匹配 `"unknown"`。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FlowLaneStatus {
    /// 正在执行体。
    Running,
    /// 体执行完毕，等待合并。
    Done,
    /// 正在合并，包含解决冲突。
    Merging,
    /// 停在合并冲突上。
    Conflict,
    /// 这个版本不认识的状态。
    #[serde(other)]
    Unknown,
}

/// 一条车道的合并记录（§ 30.21）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct FlowMerge {
    /// 分支或条目的序号，从 1 起。
    pub index: u32,
    /// 被合并的车道编号。
    pub lane: u32,
    /// 冲突路径，按内容对待，不进入日志或审计。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub conflicts: Vec<String>,
    /// 这次合并的完成方式。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub how: Option<FlowMergeHow>,
}

/// 合并的完成方式（§ 30.21）。
/// 更新的 daemon 发来的、这个版本不认识的取值，在线路上是它原来的字符串，不是字面的 `unknown`：TypeScript 代码要放在 default 分支里处理，不能去匹配 `"unknown"`。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FlowMergeHow {
    /// git 直接合并成功。
    Clean,
    /// 由 agent 解决冲突。
    Agent,
    /// 由人解决冲突。
    Human,
    /// 放弃这条车道的改动。
    Dropped,
    /// 这个版本不认识的方式。
    #[serde(other)]
    Unknown,
}

/// 一次执行外面的一层：一个 `loop` 的轮次或一个 `map` 的条目序号（§ 30.5 `FlowExec.at`）。
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, schemars::JsonSchema)]
pub struct FlowAt {
    /// `loop` 或 `map` 的 id。
    pub node: String,
    /// 从 1 起。
    pub index: u32,
}

/// `FlowExec.status`（§ 30.5）。
/// 更新的 daemon 发来的、这个版本不认识的取值，在线路上是它原来的字符串，不是字面的 `unknown`：TypeScript 代码要放在 default 分支里处理，不能去匹配 `"unknown"`。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FlowExecStatus {
    /// `agent` 步骤从建出来到结束之前。
    Running,
    /// `gate` 等人。
    Waiting,
    /// 成功，或 `gate` 被放行。
    Ok,
    /// 失败，或 `gate` 选了停止。
    Failed,
    /// 这个版本不认识的取值；daemon 自己不产生它。
    #[serde(other)]
    Unknown,
}

/// agent 最后一段话的开头（§ 30.5）。agent 写的内容：不进日志、不进审计，客户端按不可信内容渲染。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct FlowReport {
    /// ≤ 4 KiB。
    pub text: String,
    pub truncated: bool,
}

/// 执行失败的原因（§ 30.5）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct FlowExecError {
    pub code: String,
}

/// 一步的一次执行（§ 30.5）。
///
/// `at` 按从外到内列出它外面各层 `loop` 的轮次和 `map` 的条目序号，都从 1 起；不在任何 `loop` / `map` 里时是空数组，
/// 但仍然序列化。`outputs`、`report`、`draft` 是 agent 写的内容：不进日志、不进审计，客户端按不可信内容渲染。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct FlowExec {
    /// 这次运行内从 1 递增。
    pub seq: u64,
    /// 步骤的 id。
    pub node: String,
    pub at: Vec<FlowAt>,
    /// 所在车道的编号；运行自己的 worktree 没有编号。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lane: Option<u32>,
    /// 合并的执行才有的记录。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub merge: Option<FlowMerge>,
    /// 在别的节点上执行的 `check`：那个节点的 id（§ 30.22）；本机执行的没有。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_node: Option<DeviceId>,
    /// 从 1 起；同一个位置每重来一次加 1。
    pub attempt: u32,
    pub status: FlowExecStatus,
    /// 会话建出来之后才有。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    /// 步骤开始时运行分支上的提交。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_sha: Option<String>,
    /// 步骤结束、提交之后的提交。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_sha: Option<String>,
    /// 校验过的声明输出；`review` 的 `gate` 是 `{ approved: [...] }`。
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    #[schemars(with = "BTreeMap<String, serde_json::Value>")]
    pub outputs: BTreeMap<String, serde_json::Value>,
    /// 选中的分支，从 1 起；0 表示没有条件成立。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<u32>,
    /// `review` 的 `gate` 等人时：`of` 指的那份列表，供人修改。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub draft: Option<Vec<serde_json::Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub report: Option<FlowReport>,
    /// `status = failed` 时。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<FlowExecError>,
    /// `gate` 被谁答复。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decided_by: Option<crate::TodoActor>,
    pub started_ms: TimestampMs,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_ms: Option<TimestampMs>,
}

// ---- 开始、读取、取消和节点设置（§ 30.6、§ 30.10、§ 30.12） ----

/// 开始和恢复运行时给出的上限（§ 30.10）：恢复时省略的字段保持原值。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, schemars::JsonSchema)]
pub struct FlowStartLimits {
    /// 开始时缺省是流程的 `bounds.max_dispatches`，取值 1–10000。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_dispatches: Option<u32>,
    /// 必须在未来。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deadline_ms: Option<u64>,
}

/// `flow.start` 的参数（§ 30.6）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct FlowStartParams {
    pub todo_id: String,
    /// 一份人保存的流程的 id，或 `builtin:` 开头的内置模板。
    pub flow_id: String,
    /// 调用方可以给：按它幂等。缺省由 daemon 生成。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    /// 缺省用这一项的项目。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    /// worktree 的基线，缺省和校验同 `session.create`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<String>,
    /// 按角色名覆盖流程里写的角色设置。
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub roles: BTreeMap<String, FlowRole>,
    /// 把哪些 `check` 步骤放到别的节点上执行，按步骤 id（§ 30.22）。节点公布 `capabilities.flow_remote_check` 时才有用。
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub checks: BTreeMap<String, FlowRemoteCheck>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limits: Option<FlowStartLimits>,
    /// 这次运行是哪个会话里的 agent 替用户开始的，含义和检查同 `todo.dispatch` 的 `origin_session`
    /// （docs/spec/daemon.md § 22.9）。anycon 拉起的 agent 里运行的 `anycon flow run` 总是带。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin_session: Option<crate::SessionId>,
    /// 对一次已经结束的运行的交付提出修改：开一次新的运行，分支从那次交付的提交开始。和 `base` 不能同时给。
    /// 节点公布 `capabilities.flow_rework` 时才认，旧节点会忽略它、当作普通的开始，所以客户端按能力位才提供。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rework: Option<FlowReworkStart>,
}

/// `flow.start` 的结果。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct FlowStartResult {
    pub run: FlowRun,
    pub todo: crate::Todo,
}

/// `flow.runs` 的参数：按 `started_ms` 从新到旧。
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, schemars::JsonSchema)]
pub struct FlowRunsParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub todo_id: Option<String>,
    /// 只给没结束的（`running` / `waiting` / `paused`）。
    #[serde(default)]
    pub active_only: bool,
    /// 缺省 50，上限 200。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
    /// 只给 `started_ms` 早于它的。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before_ms: Option<u64>,
}

/// `flow.runs` 的结果。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct FlowRunsResult {
    pub runs: Vec<FlowRun>,
    pub has_more: bool,
}

/// `flow.run_get` 的参数。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct FlowRunGetParams {
    pub id: String,
    /// 只给 `seq` 大于它的执行。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after_seq: Option<u64>,
}

/// 运行开始时清单项的标题和正文：这次运行里读清单项文字的地方都用它（§ 30.6）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct FlowGoal {
    pub title: String,
    pub body: String,
}

/// `flow.run_get` 的结果：`flow` 是开始时的快照（`id`、`name` 取自运行，时间戳为 0），`execs` 按 `seq` 升序，一页最多 200 条、1 MiB。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct FlowRunGetResult {
    pub run: FlowRun,
    pub flow: Flow,
    pub execs: Vec<FlowExec>,
    pub has_more: bool,
    /// 开始时清单项的标题和正文。没有记下它的运行（旧版本开始的）不带。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub goal: Option<FlowGoal>,
    /// 返工运行里人写的要改什么（§ 30.6「返工」）。和 `goal` 一样不放在 [`FlowRun`] 里；别的运行不带。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rework_note: Option<String>,
}

/// `flow.run_cancel` 等按运行 id 操作的方法的参数。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct FlowRunIdParams {
    pub id: String,
}

/// 恢复时可以清掉的上限（§ 30.10）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FlowClearLimit {
    DeadlineMs,
}

/// 人在循环暂停时的选择（§ 30.10）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FlowLoopDecision {
    Again,
    Proceed,
}

/// 人在合并冲突暂停时的选择（§ 30.21）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FlowMergeAction {
    /// 再派一个角色解决一次。
    Agent,
    /// 人已经解决，检查并接受。
    Resolved,
    /// 放弃这条车道的代码改动。
    Drop,
}

/// 恢复合并冲突的参数（§ 30.21）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct FlowResumeMerge {
    /// 要进行的恢复动作。
    pub action: FlowMergeAction,
    /// 解决冲突的角色；缺省用构件的 resolve.role。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
}

/// 恢复一次暂停的运行（§ 30.10）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct FlowRunResumeParams {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limits: Option<FlowStartLimits>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub clear: Vec<FlowClearLimit>,
    #[serde(rename = "loop", default, skip_serializing_if = "Option::is_none")]
    pub loop_decision: Option<FlowLoopDecision>,
    /// 合并冲突暂停时的恢复选择。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub merge: Option<FlowResumeMerge>,
}

/// 人对 gate 的决定（§ 30.9）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FlowGateDecision {
    Approve,
    Stop,
}

/// 答复正在等人的 gate（§ 30.9）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct FlowGateAnswerParams {
    pub run_id: String,
    pub seq: u64,
    pub decision: FlowGateDecision,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approved: Option<Vec<serde_json::Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub choice: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answer: Option<String>,
}

/// 起草流程，不保存（§ 30.20）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct FlowDraftParams {
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct FlowDraftResult {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flow: Option<Flow>,
    pub errors: Vec<FlowIssue>,
    pub warnings: Vec<FlowIssue>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bounds: Option<FlowBounds>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<crate::JudgeError>,
}

/// 本机按项目定义的检查命令（§ 30.18），命令行不进日志或审计。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct FlowCheck {
    pub project: String,
    pub name: String,
    pub command: Vec<String>,
    pub timeout_ms: u64,
    pub updated_ms: TimestampMs,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct FlowChecksParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct FlowChecksResult {
    pub checks: Vec<FlowCheck>,
}

/// 节点上流程的设置（§ 30.10）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct FlowConfig {
    /// 整体暂停：不能开始新的运行，所有运行都不启动新的一步。
    pub paused: bool,
    /// 每个本地日所有运行合计最多派发几次，1–1000。
    pub daily_dispatches: u32,
    /// 所有运行合计同时最多几个会话在跑。
    pub max_sessions: u32,
}

impl Default for FlowConfig {
    fn default() -> Self {
        FlowConfig { paused: false, daily_dispatches: 100, max_sessions: 2 }
    }
}

/// 今天（本地日）已经派发的次数。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct FlowToday {
    pub dispatches: u32,
}

/// `flow.config_get` / `flow.config_set` 的结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct FlowConfigGetResult {
    pub config: FlowConfig,
    pub today: FlowToday,
    /// 现在有几个运行的会话在跑。
    pub active_sessions: u32,
}

/// `flow.config_set` 的参数：只写给了的键。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, schemars::JsonSchema)]
pub struct FlowConfigSetParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paused: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub daily_dispatches: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_sessions: Option<u32>,
}

/// `flow.run_changed` 通知：运行的状态、暂停原因、`gate`、`hold`、`dispatches`、`worktree` 变了。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct FlowRunChanged {
    pub run: FlowRun,
}

/// `flow.config_changed` 通知。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct FlowConfigChanged {
    pub config: FlowConfig,
}

/// `flow.run_exec` 通知（§ 30.12）：一次运行多了一条执行，或者一条执行变了（开了会话、结束了、`gate` 被答复）。
/// `exec` 是这条执行此刻的全部内容，客户端按 `(run_id, exec.seq)` 整条替换。和 `flow.run_changed` 一样发给所有在线客户端，
/// Twin 设备收不到。`exec` 的 `outputs`、`report`、`draft` 是 agent 写的内容，客户端按不可信内容渲染。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct FlowRunExec {
    pub run_id: String,
    pub exec: FlowExec,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    #[test]
    fn map_parallel_defaults_and_omission() {
        let base = json!({"kind":"map","id":"m","over":{"step":"a","field":"items"},"max":2,"body":[]});
        for value in [base.clone(), {
            let mut v = base.clone();
            v["parallel"] = json!(1);
            v
        }] {
            let node: FlowNode = serde_json::from_value(value).unwrap();
            assert!(matches!(node, FlowNode::Map { parallel: 1, resolve: None, .. }));
            assert_eq!(serde_json::to_value(&node).unwrap(), base);
            let back: FlowNode = serde_json::from_value(serde_json::to_value(&node).unwrap()).unwrap();
            assert_eq!(back, node);
        }
        let mut value = base;
        value["parallel"] = json!(3);
        value["resolve"] = json!({"role":"r","prompt":"fix","retries":2});
        let node: FlowNode = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(serde_json::to_value(node).unwrap(), value);
    }

    #[test]
    fn parallel_definition_round_trips() {
        let value = json!({"kind":"parallel","id":"p","title":"并行",
            "branches":[{"title":"一支","body":[{"kind":"check","id":"c","name":"test"}]},
                        {"body":[{"kind":"judge","id":"j","question":"ok?","values":["yes","no"]}]}],
            "resolve":{"role":"r"}});
        let node: FlowNode = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(node.id(), Some("p"));
        assert_eq!(serde_json::to_value(&node).unwrap(), value);
        assert_eq!(serde_json::from_value::<FlowNode>(value).unwrap(), node);
    }

    #[test]
    fn lanes_merges_and_resume_round_trip() {
        let lane = json!({"no":1,"node":"p","at":[],"index":1,"parent":2,"status":"conflict",
            "fork_sha":"abc","hold":"capacity","worktree":{"id":"wt","path":"/p","branch":"b","base":"main","base_sha":"abc","state":"active"}});
        let parsed: FlowLane = serde_json::from_value(lane.clone()).unwrap();
        assert_eq!(serde_json::to_value(parsed).unwrap(), lane);
        let merge = FlowMerge { index: 1, lane: 2, conflicts: vec![], how: None };
        assert_eq!(serde_json::to_value(&merge).unwrap(), json!({"index":1,"lane":2}));
        for how in [FlowMergeHow::Clean, FlowMergeHow::Agent, FlowMergeHow::Human, FlowMergeHow::Dropped] {
            let record = FlowMerge { conflicts: vec!["a.rs".into()], how: Some(how), ..merge.clone() };
            assert_eq!(serde_json::from_value::<FlowMerge>(serde_json::to_value(&record).unwrap()).unwrap(), record);
        }
        for action in ["agent", "resolved", "drop"] {
            let value = json!({"id":"r","merge":{"action":action,"role":"dev"}});
            let params: FlowRunResumeParams = serde_json::from_value(value.clone()).unwrap();
            assert_eq!(serde_json::to_value(params).unwrap(), value);
        }
        // 请求参数和 loop 的选择一样，拒绝不认识的动作。
        assert!(serde_json::from_value::<FlowRunResumeParams>(json!({"id":"r","merge":{"action":"future"}})).is_err());
        assert!(serde_json::from_value::<FlowRunResumeParams>(json!({"id":"r","loop":"future"})).is_err());
        assert_eq!(FlowPauseReason::MergeConflict.as_str(), "merge_conflict");
        assert_eq!(FlowIssueCode::ParallelGate.as_str(), "parallel_gate");
        assert_eq!(FlowIssueCode::TooParallel.as_str(), "too_parallel");
    }

    #[test]
    fn future_lane_and_merge_values_are_unknown() {
        let status: FlowLaneStatus = serde_json::from_value(json!("future")).unwrap();
        assert_eq!(status, FlowLaneStatus::Unknown);
        assert_eq!(serde_json::to_value(status).unwrap(), "unknown");
        let how: FlowMergeHow = serde_json::from_value(json!("future")).unwrap();
        assert_eq!(how, FlowMergeHow::Unknown);
        assert_eq!(serde_json::to_value(how).unwrap(), "unknown");
    }

    fn sample() -> Flow {
        let mut roles = BTreeMap::new();
        roles.insert(
            "coder".to_string(),
            FlowRole { label: Some("Coder".into()), differ_from: Some("other".into()), ..Default::default() },
        );
        let mut outputs = BTreeMap::new();
        outputs.insert("verdict".to_string(), FlowOutput::Enum { values: vec!["pass".into(), "changes".into()] });
        outputs.insert("items".to_string(), FlowOutput::List { max_items: 3, fields: vec!["a".into()] });
        Flow {
            id: "f1".into(),
            name: "Sample".into(),
            format: FLOW_FORMAT,
            builtin: false,
            roles,
            body: vec![
                FlowNode::Agent {
                    id: "a".into(),
                    title: Some("A".into()),
                    role: "coder".into(),
                    prompt: "do".into(),
                    inputs: vec![FlowInput {
                        reference: FlowRef { step: "a".into(), field: "verdict".into() },
                        label: Some("L".into()),
                    }],
                    outputs,
                    changes: FlowChanges::Discard,
                    retries: 2,
                },
                FlowNode::Gate {
                    id: "g".into(),
                    title: None,
                    form: FlowGateForm::Review,
                    of: Some(FlowRef { step: "a".into(), field: "items".into() }),
                    options: vec![],
                    note: Some("n".into()),
                },
                FlowNode::Loop {
                    id: "l".into(),
                    title: None,
                    max: 3,
                    until: FlowCond {
                        all: vec![
                            FlowTest {
                                reference: FlowRef { step: "a".into(), field: "verdict".into() },
                                op: FlowOp::Eq,
                                value: FlowValue::Text("pass".into()),
                            },
                            FlowTest {
                                reference: FlowRef { step: "a".into(), field: "n".into() },
                                op: FlowOp::Ge,
                                value: FlowValue::Number(1.5),
                            },
                        ],
                    },
                    body: vec![FlowNode::Map {
                        parallel: 1,
                        resolve: None,
                        id: "m".into(),
                        title: None,
                        over: FlowRef { step: "g".into(), field: "approved".into() },
                        max: 5,
                        body: vec![],
                    }],
                },
            ],
            created_ms: 1,
            updated_ms: 2,
            bounds: FlowBounds { max_dispatches: 9, max_parallel: 1, max_judge_calls: 0 },
            warnings: vec![FlowIssue {
                node: Some("m".into()),
                code: FlowIssueCode::UngatedMap,
                field: Some("over".into()),
            }],
            errors: vec![],
        }
    }

    #[test]
    fn full_flow_round_trips() {
        let f = sample();
        let v = serde_json::to_value(&f).unwrap();
        let back: Flow = serde_json::from_value(v).unwrap();
        assert_eq!(back, f);
    }

    #[test]
    fn optional_and_empty_fields_are_omitted() {
        let node = FlowNode::Agent {
            id: "a".into(),
            title: None,
            role: "r".into(),
            prompt: "p".into(),
            inputs: vec![],
            outputs: BTreeMap::new(),
            changes: FlowChanges::Keep,
            retries: 0,
        };
        assert_eq!(
            serde_json::to_value(&node).unwrap(),
            json!({"kind": "agent", "id": "a", "role": "r", "prompt": "p"})
        );
        assert_eq!(serde_json::to_value(FlowRole::default()).unwrap(), json!({}));
        assert_eq!(serde_json::to_value(FlowOutput::Text { max_bytes: None }).unwrap(), json!({"type": "text"}));
        let issue = FlowIssue { node: None, code: FlowIssueCode::Empty, field: None };
        assert_eq!(serde_json::to_value(&issue).unwrap(), json!({"code": "empty"}));
        let mut f = sample();
        f.warnings.clear();
        assert!(serde_json::to_value(&f).unwrap().get("warnings").is_none());
    }

    #[test]
    fn wire_names() {
        let v: Value = serde_json::to_value(sample()).unwrap();
        assert_eq!(v["body"][0]["kind"], "agent");
        assert_eq!(v["body"][0]["changes"], "discard");
        assert_eq!(v["body"][0]["inputs"][0]["ref"]["step"], "a");
        assert_eq!(v["body"][0]["outputs"]["items"]["type"], "list");
        assert_eq!(v["body"][1]["form"], "review");
        assert_eq!(v["body"][2]["until"]["all"][1]["op"], "ge");
        assert_eq!(v["body"][2]["until"]["all"][1]["value"], 1.5);
        assert_eq!(v["body"][2]["until"]["all"][0]["value"], "pass");
        assert_eq!(v["warnings"][0]["code"], "ungated_map");
        assert_eq!(serde_json::to_value(FlowIssueCode::TooManyDispatches).unwrap(), "too_many_dispatches");
        assert_eq!(FlowIssueCode::MapOver.as_str(), "map_over");
        assert_eq!(FlowNode::Unknown.id(), None);
    }

    #[test]
    fn unknown_values_do_not_fail_parsing() {
        let n: FlowNode = serde_json::from_value(json!({"kind": "teleport", "id": "x"})).unwrap();
        assert_eq!(n, FlowNode::Unknown);
        let o: FlowOutput = serde_json::from_value(json!({"type": "blob"})).unwrap();
        assert_eq!(o, FlowOutput::Unknown);
        let g: FlowGateForm = serde_json::from_value(json!("vote")).unwrap();
        assert_eq!(g, FlowGateForm::Unknown);
        let op: FlowOp = serde_json::from_value(json!("like")).unwrap();
        assert_eq!(op, FlowOp::Unknown);
        let c: FlowChanges = serde_json::from_value(json!("stash")).unwrap();
        assert_eq!(c, FlowChanges::Unknown);
        let code: FlowIssueCode = serde_json::from_value(json!("brand_new")).unwrap();
        assert_eq!(code, FlowIssueCode::Unknown);
    }

    #[test]
    fn flow_value_parses_text_and_number() {
        assert_eq!(serde_json::from_value::<FlowValue>(json!("pass")).unwrap(), FlowValue::Text("pass".into()));
        assert_eq!(serde_json::from_value::<FlowValue>(json!(3)).unwrap(), FlowValue::Number(3.0));
        assert_eq!(serde_json::from_value::<FlowValue>(json!(0.5)).unwrap(), FlowValue::Number(0.5));
    }

    #[test]
    fn minimal_request_flow_parses_with_defaults() {
        let f: Flow = serde_json::from_value(json!({
            "name": "x", "format": 1, "roles": {"a": {}},
            "body": [{"kind": "gate", "id": "g", "form": "confirm"}]
        }))
        .unwrap();
        assert_eq!(f.id, "");
        assert_eq!(f.bounds, FlowBounds::default());
        assert!(!f.builtin);
    }

    #[test]
    fn summary_drops_body_and_keeps_labels() {
        let mut f = sample();
        f.roles.insert("x".into(), FlowRole { agent: Some("claude".into()), ..Default::default() });
        let s = FlowSummary::from(&f);
        assert_eq!(s.roles["coder"].label.as_deref(), Some("Coder"));
        assert_eq!(s.roles["x"], FlowRoleSummary::default());
        assert_eq!((s.id.as_str(), s.bounds, s.warnings.len()), ("f1", f.bounds, 1));
        let v = serde_json::to_value(&s).unwrap();
        assert!(v.get("body").is_none());
        assert_eq!(v["roles"]["x"], json!({}));
        assert_eq!(serde_json::from_value::<FlowSummary>(v).unwrap(), s);
    }

    #[test]
    fn rpc_params_and_results_round_trip() {
        let f = sample();
        let put = FlowPutParams { flow: f.clone(), if_updated_ms: Some(5) };
        assert_eq!(serde_json::from_value::<FlowPutParams>(serde_json::to_value(&put).unwrap()).unwrap(), put);
        let put = FlowPutParams { flow: f.clone(), if_updated_ms: None };
        assert!(serde_json::to_value(&put).unwrap().get("if_updated_ms").is_none());
        let val = FlowValidateResult { errors: vec![], warnings: vec![], bounds: None };
        assert_eq!(serde_json::to_value(&val).unwrap(), json!({"errors": [], "warnings": []}));
        let ch = FlowChanged { id: "x".into(), flow: None, deleted: true };
        assert_eq!(serde_json::to_value(&ch).unwrap(), json!({"id": "x", "deleted": true}));
        let ch = FlowChanged { id: "f1".into(), flow: Some((&f).into()), deleted: false };
        assert_eq!(serde_json::from_value::<FlowChanged>(serde_json::to_value(&ch).unwrap()).unwrap(), ch);
        let list = FlowListResult { flows: vec![(&f).into()] };
        assert_eq!(serde_json::from_value::<FlowListResult>(serde_json::to_value(&list).unwrap()).unwrap(), list);
        let id = FlowIdParams { id: "a".into() };
        assert_eq!(serde_json::to_value(&id).unwrap(), json!({"id": "a"}));
        let v = FlowValidateParams { flow: f };
        assert_eq!(serde_json::from_value::<FlowValidateParams>(serde_json::to_value(&v).unwrap()).unwrap(), v);
    }

    #[test]
    fn run_and_exec_round_trip() {
        let actor =
            crate::TodoActor { kind: crate::TodoSourceKind::Local, id: None, device_id: None, session_id: None };
        let run = FlowRun {
            lanes: vec![],
            id: "r".into(),
            todo_id: "t".into(),
            flow_id: "f".into(),
            flow_name: "F".into(),
            project: "/p".into(),
            status: FlowRunStatus::Paused,
            pause: Some(FlowPause {
                reason: FlowPauseReason::LoopMax,
                node: Some("work".into()),
                seq: Some(4),
                resume_at_ms: None,
                detail: None,
            }),
            gate: None,
            hold: Some(FlowHold::Capacity),
            roles: BTreeMap::from([(
                "coder".to_string(),
                FlowRunRole {
                    agent: "claude".into(),
                    model: None,
                    thinking: None,
                    mode: "default".into(),
                    no_push: true,
                },
            )]),
            checks: BTreeMap::new(),
            limits: FlowLimits { max_dispatches: 80, deadline_ms: None },
            dispatches: 3,
            worktree: None,
            last_seq: 4,
            started_by: actor.clone(),
            started_ms: 1,
            finished_ms: None,
            rework: None,
        };
        let v = serde_json::to_value(&run).unwrap();
        assert!(v.get("rework").is_none());
        let reworked = FlowRun {
            rework: Some(FlowRework { run_id: "e".into(), sha: "b".into(), origin_sha: "a".into() }),
            ..run.clone()
        };
        let w = serde_json::to_value(&reworked).unwrap();
        assert_eq!(w["rework"], json!({ "run_id": "e", "sha": "b", "origin_sha": "a" }));
        assert_eq!(serde_json::from_value::<FlowRun>(w).unwrap(), reworked);
        assert_eq!(v["status"], "paused");
        assert_eq!(v["pause"]["reason"], "loop_max");
        assert!(v.get("gate").is_none() && v.get("worktree").is_none() && v.get("lanes").is_none());
        assert!(v.get("checks").is_none());
        assert_eq!(serde_json::from_value::<FlowRun>(v).unwrap(), run);
        let mut remote_run = run.clone();
        remote_run.checks.insert("test".into(), FlowRemoteCheck { node: "c".into(), project: "p".into() });
        let v = serde_json::to_value(&remote_run).unwrap();
        assert_eq!(v["checks"], json!({"test": {"node": "c", "project": "p"}}));
        assert_eq!(serde_json::from_value::<FlowRun>(v).unwrap(), remote_run);
        let mut parallel_run = run.clone();
        parallel_run.lanes.push(FlowLane {
            no: 1,
            node: "p".into(),
            at: vec![],
            index: 1,
            parent: None,
            status: FlowLaneStatus::Running,
            fork_sha: "abc".into(),
            worktree: None,
            hold: None,
        });
        assert_eq!(
            serde_json::from_value::<FlowRun>(serde_json::to_value(&parallel_run).unwrap()).unwrap(),
            parallel_run
        );

        let exec = FlowExec {
            lane: None,
            merge: None,
            remote_node: None,
            branch: None,
            seq: 2,
            node: "build".into(),
            at: vec![FlowAt { node: "each".into(), index: 1 }],
            attempt: 1,
            status: FlowExecStatus::Ok,
            session_id: None,
            input_sha: Some("a".into()),
            output_sha: Some("b".into()),
            outputs: BTreeMap::from([("verdict".to_string(), json!("pass"))]),
            draft: Some(vec![json!({"title": "x"})]),
            report: Some(FlowReport { text: "t".into(), truncated: false }),
            error: Some(FlowExecError { code: "bad_output".into() }),
            decided_by: Some(actor),
            started_ms: 1,
            finished_ms: Some(2),
        };
        let v = serde_json::to_value(&exec).unwrap();
        assert!(v.get("remote_node").is_none());
        assert_eq!(v["at"][0], json!({"node": "each", "index": 1}));
        let remote = FlowExec { remote_node: Some("c".into()), ..exec.clone() };
        let remote_wire = serde_json::to_value(&remote).unwrap();
        assert_eq!(remote_wire["remote_node"], "c");
        assert_eq!(serde_json::from_value::<FlowExec>(remote_wire).unwrap(), remote);
        assert_eq!(serde_json::from_value::<FlowExec>(v).unwrap(), exec);
        let mut merging = exec.clone();
        merging.lane = Some(1);
        merging.merge =
            Some(FlowMerge { index: 2, lane: 3, conflicts: vec!["file.rs".into()], how: Some(FlowMergeHow::Agent) });
        assert_eq!(serde_json::from_value::<FlowExec>(serde_json::to_value(&merging).unwrap()).unwrap(), merging);

        let bare = FlowExec {
            at: vec![],
            outputs: BTreeMap::new(),
            draft: None,
            report: None,
            error: None,
            decided_by: None,
            input_sha: None,
            output_sha: None,
            finished_ms: None,
            status: FlowExecStatus::Running,
            ..exec
        };
        let v = serde_json::to_value(&bare).unwrap();
        assert_eq!(v["at"], json!([]));
        assert!(v.get("outputs").is_none() && v.get("draft").is_none());
        let s: FlowExecStatus = serde_json::from_value(json!("paused_x")).unwrap();
        assert_eq!(s, FlowExecStatus::Unknown);
        assert_eq!(FlowPauseReason::BadOutput.as_str(), "bad_output");
        assert_eq!(FlowPauseReason::AgentUnavailable.as_str(), "agent_unavailable");
        assert_eq!(serde_json::to_value(FlowPauseReason::AgentUnavailable).unwrap(), json!("agent_unavailable"));
        let r: FlowPauseReason = serde_json::from_value(json!("agent_unavailable")).unwrap();
        assert_eq!(r, FlowPauseReason::AgentUnavailable);
        assert_eq!(serde_json::to_value(FlowPauseReason::NodeUnavailable).unwrap(), json!("node_unavailable"));
        assert_eq!(FlowPauseReason::NodeUnavailable.as_str(), "node_unavailable");

        let note = FlowRunExec { run_id: "r".into(), exec: bare };
        let v = serde_json::to_value(&note).unwrap();
        assert_eq!(
            (v["run_id"].clone(), v["exec"]["seq"].clone(), v["exec"]["status"].clone()),
            (json!("r"), json!(2), json!("running"))
        );
        assert_eq!(serde_json::from_value::<FlowRunExec>(v).unwrap(), note);
    }

    #[test]
    fn start_and_config_types_round_trip() {
        let p: FlowStartParams = serde_json::from_value(json!({
            "todo_id": "t", "flow_id": "builtin:x", "roles": { "a": { "no_push": false } }, "limits": { "max_dispatches": 5 }
        }))
        .unwrap();
        assert_eq!(p.limits, Some(FlowStartLimits { max_dispatches: Some(5), deadline_ms: None }));
        assert_eq!(p.roles["a"].no_push, Some(false));
        let min = FlowStartParams {
            todo_id: "t".into(),
            flow_id: "f".into(),
            run_id: None,
            project: None,
            base: None,
            roles: BTreeMap::new(),
            checks: BTreeMap::new(),
            limits: None,
            origin_session: None,
            rework: None,
        };
        assert_eq!(serde_json::to_value(&min).unwrap(), json!({ "todo_id": "t", "flow_id": "f" }));
        let runs: FlowRunsParams = serde_json::from_value(json!({})).unwrap();
        assert_eq!(runs, FlowRunsParams::default());
        assert_eq!(
            serde_json::to_value(FlowConfig::default()).unwrap(),
            json!({ "paused": false, "daily_dispatches": 100, "max_sessions": 2 })
        );
        assert_eq!(serde_json::to_value(FlowConfigSetParams::default()).unwrap(), json!({}));
        let g = FlowRunGetParams { id: "r".into(), after_seq: Some(3) };
        assert_eq!(serde_json::from_value::<FlowRunGetParams>(serde_json::to_value(&g).unwrap()).unwrap(), g);
    }

    #[test]
    fn flow_events_in_the_todo_history_use_snake_case_kinds() {
        let ev = crate::TodoEventData::FlowFinished {
            run_id: "r".into(),
            outcome: crate::FlowRunOutcome::Cancelled,
            dispatches: 3,
        };
        assert_eq!(
            serde_json::to_value(&ev).unwrap(),
            json!({ "kind": "flow_finished", "run_id": "r", "outcome": "cancelled", "dispatches": 3 })
        );
        let w: crate::TodoEventData =
            serde_json::from_value(json!({ "kind": "flow_waiting", "run_id": "r", "reason": "gate" })).unwrap();
        assert!(matches!(w, crate::TodoEventData::FlowWaiting { node: None, .. }));
        let o: crate::FlowRunOutcome = serde_json::from_value(json!("choice")).unwrap();
        assert_eq!(o, crate::FlowRunOutcome::Unknown);
    }

    #[test]
    fn routing_round_trips_and_defaults() {
        let wire = json!([
            {"kind":"check","id":"c","name":"run-test"},
            {"kind":"judge","id":"j","question":"ok?","values":["y","n"]},
            {"kind":"choice","id":"b","branches":[{"when":{"all":[]},"body":[]}]},
            {"kind":"gate","id":"q","form":"question","note":"Which?","options":[{"value":"y"},{"value":"n","label":"No"}]},
            {"kind":"gate","id":"g","form":"confirm"}
        ]);
        let mut omitted = wire.clone();
        omitted[2]["branches"][0].as_object_mut().unwrap().remove("body");
        let nodes: Vec<FlowNode> = serde_json::from_value(omitted).unwrap();
        assert_eq!(nodes.iter().filter_map(FlowNode::id).collect::<Vec<_>>(), ["c", "j", "b", "q", "g"]);
        assert_eq!(serde_json::to_value(nodes).unwrap(), wire);
        let old = json!({"max_parallel":1,"max_dispatches":3});
        let bounds: FlowBounds = serde_json::from_value(old.clone()).unwrap();
        assert_eq!(bounds.max_judge_calls, 0);
        assert_eq!(serde_json::to_value(bounds).unwrap(), old);
        let mut caps = json!(crate::NodeCapabilities::default());
        caps.as_object_mut().unwrap().remove("flow_routing");
        assert!(!serde_json::from_value::<crate::NodeCapabilities>(caps).unwrap().flow_routing);
        for reason in [FlowPauseReason::Check, FlowPauseReason::Judge] {
            assert_eq!(serde_json::to_value(reason).unwrap(), reason.as_str());
        }
        assert_eq!(serde_json::from_value::<FlowHold>(json!("judge")).unwrap(), FlowHold::Judge);
        assert_eq!(serde_json::from_value::<FlowHold>(json!("other")).unwrap(), FlowHold::Unknown);
        assert_eq!(serde_json::from_value::<FlowPauseReason>(json!("other")).unwrap(), FlowPauseReason::Unknown);
        let exec = json!({"node":"b","at":[],"seq":1,"attempt":1,"started_ms":42,"branch":0,"status":"ok"});
        let parsed: FlowExec = serde_json::from_value(exec.clone()).unwrap();
        assert_eq!(parsed.branch, Some(0));
        assert_eq!(serde_json::to_value(parsed).unwrap(), exec);
    }

    #[test]
    fn routing_requests_and_results_round_trip() {
        fn round<T: for<'a> Deserialize<'a> + Serialize>(wire: Value) {
            let v: T = serde_json::from_value(wire.clone()).unwrap();
            assert_eq!(serde_json::to_value(v).unwrap(), wire);
        }
        round::<FlowGateAnswerParams>(json!({"run_id":"r","seq":1,"decision":"approve","choice":"y","answer":"yes"}));
        round::<FlowGateAnswerParams>(json!({"run_id":"r","seq":1,"decision":"stop"}));
        round::<FlowChecksParams>(json!({}));
        round::<FlowChecksResult>(
            json!({"checks":[{"name":"test","project":"p","command":["test"],"timeout_ms":10000,"updated_ms":20}]}),
        );
        round::<FlowDraftParams>(json!({"description":"test"}));
        round::<FlowDraftResult>(json!({"errors":[],"warnings":[],"error":{"code":"bad_output"}}));
    }
}
