//! 流程（docs/spec/daemon.md § 28，ADR-79）。
//!
//! 现在这里只有流程的定义类型（§ 28.2、§ 28.3）：`Flow` 和它的角色、步骤、构件、引用、条件，以及校验问题 `FlowIssue`。
//! 运行记录和 RPC 的 params / result 之后再加。
//!
//! 带 `#[serde(other)] Unknown` 的枚举是为了让旧客户端能解析新 daemon 发来的数据（遇到不认识的取值时不失败）；
//! daemon 在校验时拒绝含有 `Unknown` 的定义（`unsupported`）。

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::TimestampMs;

/// 定义的格式版本（§ 28.2 `Flow.format`）。
pub const FLOW_FORMAT: u32 = 1;
/// 内置模板的 `id` 前缀（§ 28.4）。
pub const FLOW_BUILTIN_PREFIX: &str = "builtin:";

fn is_keep(c: &FlowChanges) -> bool {
    *c == FlowChanges::Keep
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

/// 一份流程定义（§ 28.2）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct Flow {
    /// 人保存的：客户端生成的小写带连字符 UUID；内置模板：`builtin:<名字>`。只做校验的请求里可以不带。
    #[serde(default)]
    pub id: String,
    /// 单行，1–80 个码点。
    pub name: String,
    /// 定义的格式版本，目前只有 [`FLOW_FORMAT`]。
    pub format: u32,
    /// 内置模板，只读（§ 28.4）。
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
    /// daemon 算的（§ 28.3），请求里带了也忽略。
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

/// 最坏情形的上界（§ 28.3）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, schemars::JsonSchema)]
pub struct FlowBounds {
    /// 最坏派发次数。
    pub max_dispatches: u32,
    /// 同时执行的上限；没有并行的构件时恒为 1。
    pub max_parallel: u32,
}

/// 一个角色（§ 28.2 `FlowRole`）。所有字段都可省。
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
    /// 不推送（§ 28.6）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub no_push: Option<bool>,
    /// 另一个角色的 name：没指定 agent 时，尽量选和它不同的。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub differ_from: Option<String>,
}

/// 流程里的一个步骤（`agent`、`gate`）或构件（`loop`、`map`），`kind` 是标签（§ 28.2）。
/// `Unknown` 接住这个版本不认识的 `kind`，daemon 校验时拒绝。
/// 更新的 daemon 发来的、这个版本不认识的取值，在线路上是它原来的字符串（比如 `choice`），不是字面的 `unknown`：TypeScript 代码要放在 default 分支里处理，不能去匹配 `"unknown"`。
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
    },
    /// 这个版本不认识的 `kind`；daemon 自己不产生它。
    #[serde(other)]
    Unknown,
}

impl FlowNode {
    /// 节点的 id；`Unknown` 没有。
    pub fn id(&self) -> Option<&str> {
        match self {
            FlowNode::Agent { id, .. }
            | FlowNode::Gate { id, .. }
            | FlowNode::Loop { id, .. }
            | FlowNode::Map { id, .. } => Some(id),
            FlowNode::Unknown => None,
        }
    }
}

/// `agent` 步骤的文件改动去留（§ 28.2 `changes`）。
/// 更新的 daemon 发来的、这个版本不认识的取值，在线路上是它原来的字符串（比如 `choice`），不是字面的 `unknown`：TypeScript 代码要放在 default 分支里处理，不能去匹配 `"unknown"`。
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

/// `gate` 的形式（§ 28.2）。
/// 更新的 daemon 发来的、这个版本不认识的取值，在线路上是它原来的字符串（比如 `choice`），不是字面的 `unknown`：TypeScript 代码要放在 default 分支里处理，不能去匹配 `"unknown"`。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FlowGateForm {
    /// 只要人点一下放行。
    Confirm,
    /// 人审一个 `list`，产出 `approved`。
    Review,
    /// 这个版本不认识的取值；daemon 自己不产生它。
    #[serde(other)]
    Unknown,
}

/// `agent` 步骤的一个输出字段的类型，`type` 是标签（§ 28.2 `FlowOutput`）。
/// 更新的 daemon 发来的、这个版本不认识的取值，在线路上是它原来的字符串（比如 `choice`），不是字面的 `unknown`：TypeScript 代码要放在 default 分支里处理，不能去匹配 `"unknown"`。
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

/// 某一步的某个输出字段（§ 28.2 `FlowRef`）。
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, schemars::JsonSchema)]
pub struct FlowRef {
    pub step: String,
    pub field: String,
}

/// `agent` 步骤引用的一个上游输出（§ 28.2 `FlowInput`）。
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, schemars::JsonSchema)]
pub struct FlowInput {
    #[serde(rename = "ref")]
    pub reference: FlowRef,
    /// 消息里这一段的标题，1–60 个码点；缺省用被引用步骤的 title，再没有用它的 id。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

/// `loop.until` 的条件：`all` 里 1–4 个比较全部成立才成立（§ 28.2）。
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

/// 比较符。`eq` / `ne` 用于枚举和数字，其余四种只用于数字（§ 28.3 `cond`）。
/// 更新的 daemon 发来的、这个版本不认识的取值，在线路上是它原来的字符串（比如 `choice`），不是字面的 `unknown`：TypeScript 代码要放在 default 分支里处理，不能去匹配 `"unknown"`。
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

/// 校验出的一个问题（§ 28.3）。`node` 是出问题的步骤或构件的 `id`（整份定义的问题没有）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct FlowIssue {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node: Option<String>,
    pub code: FlowIssueCode,
    /// 出问题的字段，如 `roles.coder.label`、`inputs[0].ref`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub field: Option<String>,
}

/// 问题代码（§ 28.3 的两张表）。
/// 更新的 daemon 发来的、这个版本不认识的取值，在线路上是它原来的字符串（比如 `choice`），不是字面的 `unknown`：TypeScript 代码要放在 default 分支里处理，不能去匹配 `"unknown"`。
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

/// `flow.list` 的一项（docs/spec/daemon.md § 28.12）：`Flow` 去掉 `body`，`roles` 只留各角色的 `label`。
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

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
            bounds: FlowBounds { max_dispatches: 9, max_parallel: 1 },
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
}
