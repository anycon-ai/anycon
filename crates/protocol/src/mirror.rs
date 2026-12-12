//! 镜像连接的内层协议。A 提供 agent，B 持有项目和工作区工具。

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::{
    AgentStatus, DeviceId, Event, ModelInfo, PermissionDetail, PermissionKind, PermissionOption, TimestampMs,
    TurnDoneReason, Usage,
};

/// A → B，mirror.status 返回本连接能使用的 agent 和额度。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct MirrorStatus {
    /// 源节点的显示名。
    pub name: String,
    /// A 的镜像源总开关。
    pub enabled: bool,
    /// 是否暂停这条连接。
    pub paused: bool,
    /// 范围内可镜像的 agent。
    pub agents: Vec<MirrorAgent>,
    /// 可再启动的并发运行数。
    pub remaining_runs: u32,
    /// 本地日内还可开启的用户轮数。
    pub remaining_turns: u32,
}

/// A → B，源节点公开的一个镜像 agent。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct MirrorAgent {
    /// A 上的 agent 标识。
    pub id: String,
    /// 显示名称。
    pub label: String,
    /// 安装版本。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// 当前可用性。
    pub status: AgentStatus,
    /// 不可用的原因。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub issue: Option<MirrorAgentIssue>,
    /// 模型、思考等级及缺省值。
    pub models: Vec<ModelInfo>,
    /// 是否支持用户直接指定模型。
    pub allow_custom_model: bool,
    /// A 上这个 agent 被镜像时带有可用的审查器，B 可以为它选择 Auto 模式。缺省 false。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub reviewer: bool,
}

/// A → B，镜像 agent 不可用的原因。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct MirrorAgentIssue {
    /// 稳定的原因码。
    pub code: String,
    /// 显示给用户的说明。
    pub message: String,
}

/// B → A，启动或修改运行时使用的设置。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct MirrorSettings {
    /// 模型 id，省略时使用源的缺省模型。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// 思考等级，省略时使用模型的缺省等级。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking: Option<String>,
    /// B 要这个运行用 A 上 agent 自己的审查器（会话的模式是 auto）。缺省 false。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub review: bool,
}

/// B → A，每次启动或续接时从项目重新收集的上下文。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct MirrorContext {
    /// 工作目录和所在机器的说明。
    pub environment: String,
    /// 项目根目录的 CLAUDE.md。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claude_md: Option<String>,
    /// 项目根目录的 AGENTS.md。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agents_md: Option<String>,
    /// 本会话追加的系统提示。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system_prompt_append: Option<String>,
}

/// B → A，提供给模型的一个工作区工具。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct MirrorToolSpec {
    /// 工具名。
    pub name: String,
    /// 模型可见的用法说明。
    pub description: String,
    /// 工具参数的 JSON Schema。
    pub input_schema: Value,
    /// 是否只读。
    pub read_only: bool,
    /// 这个工具的调用在审查的运行里要先过审查器。缺省 false。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub review: bool,
}

/// 工作区 server → A，读取该运行的工具表。
#[derive(Serialize, Deserialize, schemars::JsonSchema)]
pub struct MirrorToolListParams {
    pub token: String,
}

#[derive(Serialize, Deserialize, schemars::JsonSchema)]
pub struct MirrorToolListResult {
    pub tools: Vec<MirrorToolSpec>,
}

/// 工作区 server → A，执行一次工具调用。
#[derive(Serialize, Deserialize, schemars::JsonSchema)]
pub struct MirrorToolCallParams {
    pub token: String,
    pub id: String,
    pub tool: String,
    pub input: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_use_id: Option<String>,
}

#[derive(Serialize, Deserialize, schemars::JsonSchema)]
pub struct MirrorToolCallResult {
    pub content: Vec<MirrorContent>,
    pub is_error: bool,
}

/// 工作区 server → A，撤回仍在等待结果的调用。
#[derive(Serialize, Deserialize, schemars::JsonSchema)]
pub struct MirrorToolCancelParams {
    pub token: String,
    pub id: String,
}

/// B → A，启动或续接指定运行。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct MirrorSpawnParams {
    /// B 生成的运行 UUID，续接时沿用。
    pub run_id: String,
    /// A 上的 agent 标识。
    pub agent: String,
    /// 交给源 agent 的模型和思考等级。
    pub settings: MirrorSettings,
    /// B 当前的项目上下文。
    pub context: MirrorContext,
    /// B 提供的工具表。
    pub tools: Vec<MirrorToolSpec>,
}

/// A → B，mirror.spawn 的结果。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct MirrorSpawnResult {
    /// 是否续接了已有对话。
    pub resumed: bool,
}

/// 两端在开轮、取消和结束时传递的轮次标识。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum MirrorTurnId {
    /// B 开轮。
    User {
        /// B 随机生成的连接代，使用小写带连字符的 UUID 文本。接收方须校验格式。
        generation: String,
        /// 序号在这一代内从 1 递增。
        sequence: u64,
    },
    /// A 自发开轮：标记在本运行内唯一，跨重连仍有效。
    Source { marker: u64 },
}

/// B → A，发送用户消息并开启一个 B 分配的轮次。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct MirrorSendParams {
    /// B 生成的运行 UUID，续接时沿用。
    pub run_id: String,
    /// B 分配的 User 轮次标识，结束时原样回传。
    pub turn: MirrorTurnId,
    /// B 的用户消息标识。
    pub message_id: String,
    /// 用户消息的文字。
    pub text: String,
}

/// B → A，对源 agent 提问的答复，与 permission.respond 的答复字段相同。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct MirrorDecision {
    /// 所选选项 id。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub option_id: Option<String>,
    /// 附给 agent 的说明。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// 按问题 id 索引的表单答案。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answers: Option<Map<String, Value>>,
}

/// B → A，答复源 agent 的提问。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct MirrorRespondParams {
    /// B 生成的运行 UUID，续接时沿用。
    pub run_id: String,
    /// A 分配的提问标识。
    pub request_id: String,
    /// 用户选择和表单答案。
    pub decision: MirrorDecision,
}

/// B → A，取消指定轮次。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct MirrorCancelParams {
    /// B 生成的运行 UUID，续接时沿用。
    pub run_id: String,
    /// 要操作的轮次及其发起方。
    pub turn: MirrorTurnId,
}

/// B → A，修改这个运行的设置。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct MirrorSetSettingsParams {
    /// B 生成的运行 UUID，续接时沿用。
    pub run_id: String,
    /// 交给源 agent 的模型和思考等级。
    pub settings: MirrorSettings,
}

/// A → B，mirror.set_settings 的结果。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct MirrorSetSettingsResult {
    /// 新设置是否需要重启进程才能生效。
    pub restart_required: bool,
}

/// B → A，shutdown 停止进程并保留记录，forget 删除运行记录。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct MirrorRunParams {
    /// B 生成的运行 UUID，续接时沿用。
    pub run_id: String,
}

/// B → A，重连后订阅同一运行并请求补发。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct MirrorAttachParams {
    /// B 生成的运行 UUID，续接时沿用。
    pub run_id: String,
    /// B 已连续收到的最后一个序号。mirror.event、mirror.call、mirror.call_cancel 共用序号，每个运行从 1 递增。
    /// 0 表示从头补发。
    pub after_seq: u64,
}

/// A → B，告知断线期间的消息能否完整补发。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct MirrorAttachResult {
    /// 为真表示无法补齐，B 需要中断会话。
    pub gap: bool,
}

/// B → A，累计确认同一运行的事件、调用和撤回。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct MirrorAckParams {
    /// B 生成的运行 UUID，续接时沿用。
    pub run_id: String,
    /// 已连续收到的最后一个序号。mirror.event、mirror.call、mirror.call_cancel 共用序号，每个运行从 1 递增。
    pub seq: u64,
}

/// B → A，给模型的一个工具结果内容块。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum MirrorContent {
    /// 工具返回的原始文本。
    Text { text: String },
    /// 图片的 MIME 类型和按 base64 编码的原始字节。
    Image { mime: String, data: String },
}

/// B → A，交付一次工作区工具调用的结果。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct MirrorResultParams {
    /// B 生成的运行 UUID，续接时沿用。
    pub run_id: String,
    /// A 分配的调用标识，在本运行内唯一。
    pub call_id: String,
    /// 按原顺序返回的文本和图片。
    pub content: Vec<MirrorContent>,
    /// 工具执行是否失败。
    pub is_error: bool,
}

/// A → B，一个源运行对项目节点可见的事件。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum MirrorEvent {
    /// 普通会话事件；轮次边界通过带标记的 TurnStarted / TurnDone 发送。
    Session { event: Event },
    /// 源 agent 提问，带请求标识、提问类型、标题、详情和选项。
    Permission {
        request_id: String,
        kind: PermissionKind,
        title: String,
        detail: PermissionDetail,
        options: Vec<PermissionOption>,
        /// 可选的答复时限，单位为毫秒。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expires_in_ms: Option<u64>,
    },
    /// 源撤回先前发出的提问。
    PermissionWithdrawn { request_id: String },
    /// A 自发开轮，marker 是源在本运行内分配的标记。
    TurnStarted { marker: u64 },
    /// 任一方发起的轮次结束，附发起方的编号、结束原因及可选的本轮用量。
    TurnDone {
        turn: MirrorTurnId,
        reason: TurnDoneReason,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        usage: Option<Usage>,
    },
    /// 源进程仍在执行的后台任务数。
    Background { tasks: u32 },
    /// 源建议的会话标题。
    Title { title: String },
    /// 源进程退出，可带进程退出码和出错说明。
    Exited {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        code: Option<i32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    /// 源主动断开，并给出用户可见的原因。
    Disconnected { message: String },
    /// 接收方跳过不认识的事件，但照常推进和确认这个序号。
    #[serde(other)]
    Unknown,
}

/// A → B，mirror.event 通知，与工作区调用和撤回按序交付。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct MirrorEventNotice {
    /// B 生成的运行 UUID，续接时沿用。
    pub run_id: String,
    /// 本运行中 mirror.event、mirror.call、mirror.call_cancel 共用的序号，从 1 递增。
    pub seq: u64,
    /// 源发出的事件。
    pub event: MirrorEvent,
}

/// A → B，mirror.call 通知，请求在项目节点执行工作区工具。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct MirrorCall {
    /// B 生成的运行 UUID，续接时沿用。
    pub run_id: String,
    /// 本运行中 mirror.event、mirror.call、mirror.call_cancel 共用的序号，从 1 递增。
    pub seq: u64,
    /// A 分配的调用标识，在本运行内唯一。
    pub call_id: String,
    /// 工作区工具名。
    pub tool: String,
    /// 给工具的完整 JSON 参数。
    pub input: Value,
    /// 模型给出的工具调用标识。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_use_id: Option<String>,
    /// 子代理所属的父调用标识。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_tool_use_id: Option<String>,
    /// A 报的：这次调用被审查器放行过。缺省 false。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub reviewed: bool,
}

/// A → B，撤回指定工作区调用。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct MirrorCallCancel {
    /// B 生成的运行 UUID，续接时沿用。
    pub run_id: String,
    /// 本运行中 mirror.event、mirror.call、mirror.call_cancel 共用的序号，从 1 递增。
    pub seq: u64,
    /// A 分配的调用标识，在本运行内唯一。
    pub call_id: String,
}

/// A → 人的客户端，开一条只接受镜像设备的短码。
#[derive(Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct NodeMirrorLinkCodeResult {
    /// 镜像配对短码。
    pub code: String,
    /// 短码过期的 Unix 毫秒时间。
    pub expires_ms: TimestampMs,
}

/// A → 人的客户端，源节点对单个镜像设备开放的范围。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct MirrorScope {
    /// 是否暂停这条连接。
    pub paused: bool,
    /// 允许镜像的 agent id；空列表不开放任何 agent。
    pub agents: Vec<String>,
    /// 允许的模型 id；空列表允许范围内 agent 的全部模型。
    pub models: Vec<String>,
    /// 同时进行的运行数上限。
    pub max_runs: u32,
    /// 源节点每个本地日接受的用户轮数上限。
    pub daily_turns: u32,
}

/// 人的客户端 → A，读取这台设备的范围和用量。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct MirrorScopeGetParams {
    /// 镜像设备 B 的设备 id。
    pub requester: DeviceId,
}

/// A → 人的客户端，返回范围和今天的用量。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct MirrorScopeGetResult {
    /// 连接目前的范围。
    pub scope: MirrorScope,
    /// 源节点本地日内这台设备已使用的轮数。
    pub used_turns: u32,
}

/// 人的客户端 → A，仅修改请求中出现的字段，空列表清除相应名单。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct MirrorScopeSetParams {
    /// 镜像设备 B 的设备 id。
    pub requester: DeviceId,
    /// 是否暂停这条连接。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paused: Option<bool>,
    /// 允许镜像的 agent id；空列表不开放任何 agent。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agents: Option<Vec<String>>,
    /// 允许的模型 id；空列表允许范围内 agent 的全部模型。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub models: Option<Vec<String>>,
    /// 同时进行的运行数上限。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_runs: Option<u32>,
    /// 源节点每个本地日接受的用户轮数上限。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub daily_turns: Option<u32>,
}

/// 人的客户端 → B，用 A 签发的短码建立镜像连接。
#[derive(Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct MirrorLinkParams {
    /// 源节点签发的镜像短码。
    pub code: String,
    /// 源节点 A 的设备 id。
    pub node_id: DeviceId,
    /// 主人确认用的 B 的节点口令，本机调用可省略。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirm: Option<String>,
}

impl std::fmt::Debug for NodeMirrorLinkCodeResult {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NodeMirrorLinkCodeResult").field("expires_ms", &self.expires_ms).finish_non_exhaustive()
    }
}

impl std::fmt::Debug for MirrorLinkParams {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MirrorLinkParams").field("node_id", &self.node_id).finish_non_exhaustive()
    }
}

/// B → 人的客户端，描述项目节点到一个源节点的连接。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct MirrorLink {
    /// 源节点 A 的设备 id。
    pub node_id: DeviceId,
    /// 项目节点 B 在 A 上登记的镜像设备 id。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_id: Option<DeviceId>,
    /// 源节点显示名。
    pub name: String,
    /// 源节点的静态公钥指纹。
    pub fingerprint: String,
    /// 配对时的 Unix 毫秒时间。
    pub paired_ms: TimestampMs,
    /// B 当前是否连着 A。
    pub online: bool,
    /// 上一次收到的 mirror.status，尚未取到时省略。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<MirrorStatus>,
    /// B 的主人是否信任这条连接上 A 的审查器。缺省 false。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub trust_reviewer: bool,
}

/// 人的客户端 → B，打开或关掉对这条连接上审查器的信任。
#[derive(Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct MirrorLinkSetParams {
    /// 源节点 A 的设备 id。
    pub node_id: DeviceId,
    /// 是否信任这条连接上 A 的审查器。
    pub trust_reviewer: bool,
    /// 打开信任时主人确认用的 B 的节点口令，本机调用可省略。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirm: Option<String>,
}

impl std::fmt::Debug for MirrorLinkSetParams {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MirrorLinkSetParams")
            .field("node_id", &self.node_id)
            .field("trust_reviewer", &self.trust_reviewer)
            .finish_non_exhaustive()
    }
}

/// B → 人的客户端，返回曾建立且尚未忘掉的连接。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct MirrorLinksResult {
    /// 已配对的源节点列表。
    pub links: Vec<MirrorLink>,
}

/// 人的客户端 → B，忘掉到指定源节点的连接。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct MirrorUnlinkParams {
    /// 源节点 A 的设备 id。
    pub node_id: DeviceId,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::AgentInfo;
    use serde::de::DeserializeOwned;
    use serde_json::json;

    fn wire<T: DeserializeOwned + Serialize>(value: Value) {
        let decoded: T = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(serde_json::to_value(decoded).unwrap(), value);
    }

    #[test]
    fn mirror_link_device_id_is_optional() {
        let mut link = json!({
            "node_id":"source","name":"Source","fingerprint":"abc","paired_ms":1,"online":false
        });
        wire::<MirrorLink>(link.clone());
        link["device_id"] = json!("project-mirror");
        wire::<MirrorLink>(link);
    }

    #[test]
    fn tagged_turns_content_and_events() {
        let user = json!({"type":"user","generation":"67352a34-b6be-4381-adaf-8238d8b2227c","sequence":1});
        let source = json!({"type":"source","marker":1});
        wire::<MirrorTurnId>(user.clone());
        wire::<MirrorTurnId>(source.clone());
        for event in [
            json!({"type":"session","event":{"type":"text_delta","text":"hello"}}),
            json!({"type":"permission","request_id":"q","kind":"question","title":"Which?","detail":{},"options":[],"expires_in_ms":500}),
            json!({"type":"permission_withdrawn","request_id":"q"}),
            json!({"type":"turn_started","marker":1}),
            json!({"type":"turn_done","turn":source,"reason":"completed","usage":{"duration_ms":20}}),
            json!({"type":"turn_done","turn":user,"reason":"cancelled"}),
            json!({"type":"background","tasks":3}),
            json!({"type":"title","title":"demo"}),
            json!({"type":"exited","code":1,"error":"stopped"}),
            json!({"type":"disconnected","message":"offline"}),
        ] {
            wire::<MirrorEventNotice>(json!({"run_id":"r","seq":2,"event":event}));
        }
        wire::<MirrorResultParams>(json!({"run_id":"r","call_id":"c","content":[
            {"type":"text","text":"preview"},{"type":"image","mime":"image/png","data":"AQID"}],"is_error":false}));
        assert!(serde_json::from_value::<MirrorTurnId>(json!({"type":"future"})).is_err());
        assert!(serde_json::from_value::<MirrorContent>(json!({"type":"future"})).is_err());
    }

    #[test]
    fn unknown_events_keep_the_sequence_and_discard_the_payload() {
        for event in
            [json!({"type":"future_event","value":2}), json!({"type":"resume_updated","resume_handle":"private"})]
        {
            let notice: MirrorEventNotice =
                serde_json::from_value(json!({"run_id":"r","seq":7,"event":event})).unwrap();
            assert_eq!(notice.event, MirrorEvent::Unknown);
            assert_eq!(serde_json::to_value(notice).unwrap(), json!({"run_id":"r","seq":7,"event":{"type":"unknown"}}));
        }
    }

    #[test]
    fn call_cancel_uses_the_shared_sequence() {
        wire::<MirrorCallCancel>(json!({"run_id":"r","seq":6,"call_id":"c"}));
        assert!(serde_json::from_value::<MirrorCallCancel>(json!({"run_id":"r","call_id":"c"})).is_err());
    }

    #[test]
    fn run_requests_and_notifications() {
        wire::<MirrorSpawnParams>(json!({"run_id":"r","agent":"a","settings":{"model":"m","thinking":"high"},
            "context":{"environment":"linux","claude_md":"guide","agents_md":"rules","system_prompt_append":"hint"},
            "tools":[{"name":"Read","description":"read text","input_schema":{"type":"object"},"read_only":true}]}));
        wire::<MirrorSpawnParams>(json!({"run_id":"r","agent":"a","settings":{"review":true},
            "context":{"environment":"linux"},
            "tools":[{"name":"Shell","description":"run","input_schema":{"type":"object"},"read_only":false,"review":true}]}));
        wire::<MirrorSpawnResult>(json!({"resumed":true}));
        wire::<MirrorSendParams>(
            json!({"run_id":"r","turn":{"type":"user","generation":"2c71d151-c0d6-4298-ae94-a2ee91aaef09","sequence":1},"message_id":"m","text":"hi"}),
        );
        wire::<MirrorRespondParams>(
            json!({"run_id":"r","request_id":"q","decision":{"option_id":"ok","message":"yes","answers":{"q":["a"]}}}),
        );
        wire::<MirrorCancelParams>(json!({"run_id":"r","turn":{"type":"source","marker":7}}));
        wire::<MirrorSetSettingsParams>(json!({"run_id":"r","settings":{}}));
        wire::<MirrorSetSettingsResult>(json!({"restart_required":true}));
        wire::<MirrorRunParams>(json!({"run_id":"r"}));
        wire::<MirrorAttachParams>(json!({"run_id":"r","after_seq":0}));
        wire::<MirrorAttachResult>(json!({"gap":true}));
        wire::<MirrorAckParams>(json!({"run_id":"r","seq":4}));
        wire::<MirrorCall>(
            json!({"run_id":"r","seq":5,"call_id":"c","tool":"Read","input":{"path":"a"},"tool_use_id":"u","parent_tool_use_id":"p"}),
        );
        wire::<MirrorCall>(json!({"run_id":"r","seq":5,"call_id":"c","tool":"Shell","input":{},"reviewed":true}));
    }

    #[test]
    fn status_exposes_only_mirror_agent_metadata() {
        let agent = json!({
            "id":"a","label":"Agent","version":"1.2.3","status":"not_authenticated",
            "issue":{"code":"login_required","message":"Sign in"},
            "models":[{"id":"m","label":"Model","default":true}],"allow_custom_model":true
        });
        let status = json!({"name":"source","enabled":true,"paused":false,"agents":[agent],
            "remaining_runs":1,"remaining_turns":2});
        wire::<MirrorStatus>(status.clone());
        let mut payload = status.clone();
        let raw_agent = &mut payload["agents"][0];
        raw_agent["path"] = json!("/local/bin/agent");
        raw_agent["account"] = json!("someone@example.test");
        raw_agent["issue"]["hint"] = json!("/local/bin/agent login");
        let decoded: MirrorStatus = serde_json::from_value(payload).unwrap();
        assert_eq!(serde_json::to_value(decoded).unwrap(), status);
    }

    #[test]
    fn connection_and_scope() {
        let status =
            json!({"name":"source","enabled":true,"paused":false,"agents":[],"remaining_runs":1,"remaining_turns":2});
        let link =
            json!({"node_id":"a","name":"source","fingerprint":"ab:cd","paired_ms":1,"online":false,"status":status});
        wire::<MirrorLinksResult>(json!({"links":[link]}));
        wire::<NodeMirrorLinkCodeResult>(json!({"code":"ABCD-EFGH-JKMN-PQRS","expires_ms":60}));
        wire::<MirrorLinkParams>(json!({"code":"test-code","node_id":"a","confirm":"test-password"}));
        wire::<MirrorLinkParams>(json!({"code":"test-code","node_id":"a"}));
        wire::<MirrorUnlinkParams>(json!({"node_id":"a"}));
        wire::<MirrorScopeGetParams>(json!({"requester":"b"}));
        let scope = json!({"paused":false,"agents":["a"],"models":["m"],"max_runs":3,"daily_turns":10});
        wire::<MirrorScopeGetResult>(json!({"scope":scope,"used_turns":2}));
        wire::<MirrorScopeSetParams>(json!({"requester":"b","agents":[],"paused":true}));
        wire::<MirrorScopeSetParams>(json!({"requester":"b"}));
    }

    #[test]
    fn reviewer_flags_default_to_false_and_are_not_serialised_when_false() {
        let agent = json!({"id":"a","label":"A","status":"ready","models":[],"allow_custom_model":false});
        let decoded: MirrorAgent = serde_json::from_value(agent.clone()).unwrap();
        assert!(!decoded.reviewer);
        assert_eq!(serde_json::to_value(&decoded).unwrap(), agent);
        wire::<MirrorAgent>(
            json!({"id":"a","label":"A","status":"ready","models":[],"allow_custom_model":false,"reviewer":true}),
        );

        let settings: MirrorSettings = serde_json::from_value(json!({})).unwrap();
        assert!(!settings.review);
        assert_eq!(serde_json::to_value(&settings).unwrap(), json!({}));
        wire::<MirrorSettings>(json!({"review":true}));

        let tool = json!({"name":"Read","description":"d","input_schema":{},"read_only":true});
        let decoded: MirrorToolSpec = serde_json::from_value(tool.clone()).unwrap();
        assert!(!decoded.review);
        assert_eq!(serde_json::to_value(&decoded).unwrap(), tool);
        wire::<MirrorToolSpec>(
            json!({"name":"Shell","description":"d","input_schema":{},"read_only":false,"review":true}),
        );

        let call = json!({"run_id":"r","seq":1,"call_id":"c","tool":"Read","input":{}});
        let decoded: MirrorCall = serde_json::from_value(call.clone()).unwrap();
        assert!(!decoded.reviewed);
        assert_eq!(serde_json::to_value(&decoded).unwrap(), call);
        wire::<MirrorCall>(json!({"run_id":"r","seq":1,"call_id":"c","tool":"Shell","input":{},"reviewed":true}));

        let link = json!({"node_id":"a","name":"s","fingerprint":"f","paired_ms":1,"online":false});
        let decoded: MirrorLink = serde_json::from_value(link.clone()).unwrap();
        assert!(!decoded.trust_reviewer);
        assert_eq!(serde_json::to_value(&decoded).unwrap(), link);
        wire::<MirrorLink>(
            json!({"node_id":"a","name":"s","fingerprint":"f","paired_ms":1,"online":false,"trust_reviewer":true}),
        );

        let caps = serde_json::to_value(crate::AgentCapabilities::default()).unwrap();
        assert!(caps.get("mirror_reviewer").is_none());
        let decoded: crate::AgentCapabilities = serde_json::from_value(caps).unwrap();
        assert!(!decoded.mirror_reviewer);
        let mut caps = decoded;
        caps.mirror_reviewer = true;
        let encoded = serde_json::to_value(&caps).unwrap();
        assert_eq!(encoded["mirror_reviewer"], json!(true));
        assert_eq!(serde_json::from_value::<crate::AgentCapabilities>(encoded).unwrap(), caps);
    }

    #[test]
    fn link_set_params_hide_the_password() {
        wire::<MirrorLinkSetParams>(json!({"node_id":"a","trust_reviewer":true,"confirm":"test-password"}));
        wire::<MirrorLinkSetParams>(json!({"node_id":"a","trust_reviewer":false}));
        let params: MirrorLinkSetParams =
            serde_json::from_value(json!({"node_id":"a","trust_reviewer":true,"confirm":"test-password"})).unwrap();
        assert!(!format!("{params:?}").contains("test-password"));
        assert!(serde_json::from_value::<MirrorLinkSetParams>(json!({"node_id":"a"})).is_err());
    }

    #[test]
    fn old_agent_info_and_mirror_enums() {
        let mut caps = serde_json::to_value(crate::AgentCapabilities::default()).unwrap();
        caps.as_object_mut().unwrap().remove("mirrorable");
        let old = json!({"id":"a","label":"Agent","driver":"acp","enabled":true,"status":"ready","probed_at_ms":0,"capabilities":caps});
        let mut agent: AgentInfo = serde_json::from_value(old).unwrap();
        assert!(!agent.capabilities.mirrorable && agent.host.is_none());
        assert!(serde_json::to_value(&agent).unwrap().get("host").is_none());
        agent.host = Some(crate::AgentHost { node_id: "a".into(), name: "Source".into() });
        agent.capabilities.mirrorable = true;
        let encoded = serde_json::to_value(&agent).unwrap();
        assert_eq!(encoded["host"], json!({"node_id":"a","name":"Source"}));
        assert_eq!(serde_json::from_value::<AgentInfo>(encoded).unwrap(), agent);
        wire::<crate::EnrollRejectReason>(json!("mirror_not_allowed"));
        for kind in [
            "mirror_source_linked",
            "mirror_source_unlinked",
            "mirror_target_linked",
            "mirror_target_unlinked",
            "mirror_target_trust_on",
            "mirror_target_trust_off",
        ] {
            wire::<crate::SecurityEventKind>(json!(kind));
        }
    }
}
