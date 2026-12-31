//! 节点平台集成的数据与本机插件 v1 协议。

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub const INTEGRATION_PLUGIN_PROTOCOL: u32 = 1;
pub const INTEGRATION_PLUGIN_BINARY_MAX: u64 = 128 * 1024 * 1024;
pub const INTEGRATION_WEBHOOK_BODY_MAX: usize = crate::webhook::MAX_BODY_BYTES;

pub type IntegrationFields = BTreeMap<String, String>;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema)]
pub enum IntegrationCapability {
    #[serde(rename = "receive.http")]
    ReceiveHttp,
    #[serde(rename = "receive.poll")]
    ReceivePoll,
    #[serde(rename = "receive.stream")]
    ReceiveStream,
    #[serde(rename = "send.text")]
    SendText,
    #[serde(rename = "reply.text")]
    ReplyText,
}

/// 运行插件 `entry` 所需的运行时。清单不写就是可执行文件；`Node` 表示 `entry` 是一个 `.mjs` 文件，由本机的
/// Node.js 运行。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum IntegrationRuntime {
    Node,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct IntegrationPluginManifest {
    pub id: String,
    pub version: String,
    pub protocol: u32,
    pub entry: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime: Option<IntegrationRuntime>,
    #[serde(default)]
    pub args: Vec<String>,
    pub capabilities: Vec<IntegrationCapability>,
    #[serde(default)]
    pub secrets: BTreeMap<String, Vec<IntegrationCapability>>,
    pub http: Option<IntegrationHttpManifest>,
    #[serde(default)]
    pub label: IntegrationFields,
    #[serde(default)]
    pub fields: Vec<IntegrationFieldManifest>,
    #[serde(default)]
    pub events: Vec<IntegrationEventManifest>,
    #[serde(default)]
    pub source_fields: IntegrationFields,
    pub sender_config: Option<String>,
    #[serde(default)]
    pub exclusive: Vec<Vec<IntegrationCapability>>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct IntegrationHttpManifest {
    pub content_types: Vec<String>,
    pub headers: Vec<String>,
    pub timeout_ms: u64,
    pub hosted_verifier: Option<String>,
    #[serde(default)]
    pub hosted_secrets: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct IntegrationFieldManifest {
    pub key: String,
    pub kind: String,
    #[serde(default)]
    pub required: bool,
    #[serde(default)]
    pub label: IntegrationFields,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum IntegrationEventKind {
    Signal,
    Message,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct IntegrationEventManifest {
    pub name: String,
    pub kind: IntegrationEventKind,
    #[serde(default)]
    pub label: IntegrationFields,
    #[serde(default)]
    pub filters: Vec<String>,
    #[serde(default)]
    pub reply: bool,
}

#[derive(Serialize, Deserialize, JsonSchema)]
pub struct IntegrationPluginInitialize {
    pub protocol: u32,
    pub plugin_id: String,
}

#[derive(Serialize, Deserialize, JsonSchema)]
pub struct IntegrationPluginOpen {
    pub connection_id: String,
    pub capabilities: Vec<IntegrationCapability>,
    pub config: IntegrationFields,
    pub secrets: IntegrationFields,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
}

#[derive(Serialize, Deserialize, JsonSchema)]
pub struct IntegrationPluginOpened {
    pub account_id: Option<String>,
}

#[derive(Serialize, Deserialize, JsonSchema)]
pub struct IntegrationWebhookRequest {
    pub headers: IntegrationFields,
    pub body_base64: String,
    pub received_at_ms: u64,
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum IntegrationWebhookResult {
    Reject,
    Ignore,
    Challenge { challenge: String },
    Events { events: Vec<IntegrationEvent> },
}

#[derive(Clone, Serialize, Deserialize, JsonSchema)]
pub struct IntegrationEvent {
    pub id: String,
    pub name: String,
    pub kind: IntegrationEventKind,
    pub occurred_at_ms: Option<u64>,
    #[serde(default)]
    pub fields: IntegrationFields,
    pub business_key: Option<String>,
    pub sender: Option<String>,
    pub text: Option<String>,
    pub reply_ref: Option<String>,
}

#[derive(Serialize, Deserialize, JsonSchema)]
pub struct IntegrationPluginPoll {
    pub cursor: Option<String>,
}

#[derive(Serialize, Deserialize, JsonSchema)]
pub struct IntegrationPluginPollResult {
    pub events: Vec<IntegrationEvent>,
    pub cursor: Option<String>,
}

#[derive(Serialize, Deserialize, JsonSchema)]
pub struct IntegrationPluginSend {
    pub delivery_id: String,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<IntegrationFields>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_ref: Option<String>,
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum IntegrationPluginSendResult {
    Sent { external_id: Option<String> },
    Retry { retry_after_ms: Option<u64> },
    Failed,
    Uncertain,
    Unauthorized,
}

#[derive(Clone, Serialize, Deserialize, JsonSchema)]
pub struct IntegrationConnection {
    pub id: String,
    pub plugin_id: String,
    pub label: String,
    pub capabilities: Vec<IntegrationCapability>,
    pub enabled: bool,
    /// 外发认证失效后暂停发送和回复。接收及托管暂存状态独立。
    #[serde(default)]
    pub outbound_paused: bool,
    pub mode: IntegrationMode,
    pub condition: IntegrationCondition,
    pub callback_path: Option<String>,
    pub hosted: Option<IntegrationHostedPreview>,
    pub stale_hosted_events: u64,
    pub hosted_draining: bool,
    /// 接收服务尚未确认当前规则授权。
    #[serde(default)]
    pub hosted_authorization_pending: bool,
    pub hosted_status: Option<crate::webhook::HostedStatus>,
    pub hosted_status_at_ms: Option<u64>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum IntegrationMode {
    #[default]
    Local,
    Hosted,
    Passthrough,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum IntegrationCondition {
    Ready,
    Starting,
    Paused,
    Failed,
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct IntegrationConnectionPutParams {
    pub id: Option<String>,
    pub plugin_id: String,
    pub label: String,
    pub capabilities: Vec<IntegrationCapability>,
    #[serde(default)]
    pub config: IntegrationFields,
    #[serde(default)]
    pub secrets: IntegrationFields,
    pub enabled: bool,
}

#[derive(Serialize, Deserialize, JsonSchema)]
pub struct IntegrationSetEnabledParams {
    pub id: String,
    pub enabled: bool,
}

#[derive(Serialize, Deserialize, JsonSchema)]
pub struct IntegrationInstallParams {
    pub path: String,
    pub expected_sha256: Option<String>,
    pub expected_manifest_sha256: Option<String>,
}

#[derive(Serialize, Deserialize, JsonSchema)]
pub struct IntegrationIdParams {
    pub id: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum IntegrationAction {
    Inbox,
    Send,
}

#[derive(Clone, Serialize, Deserialize, JsonSchema)]
pub struct IntegrationRulePutParams {
    pub id: Option<String>,
    pub source_connection_id: Option<String>,
    pub event: String,
    #[serde(default)]
    pub filters: IntegrationFields,
    pub action: IntegrationAction,
    pub target_connection_id: Option<String>,
    pub target: Option<IntegrationFields>,
    pub source_label: Option<String>,
}

#[derive(Clone, Serialize, Deserialize, JsonSchema)]
pub struct IntegrationRule {
    pub id: String,
    pub source_connection_id: Option<String>,
    pub event: String,
    pub filters: IntegrationFields,
    pub action: IntegrationAction,
    pub target_connection_id: Option<String>,
    pub target: Option<IntegrationFields>,
    pub source_label: Option<String>,
}

#[derive(Serialize, Deserialize, JsonSchema)]
pub struct IntegrationStatus {
    pub plugins: Vec<IntegrationPluginManifest>,
    pub connections: Vec<IntegrationConnection>,
    pub rules: Vec<IntegrationRule>,
    pub deliveries: Vec<IntegrationDelivery>,
    pub dropped_notices: u64,
    pub local_listener_configured: bool,
    pub local_listener_ready: bool,
}

#[derive(Serialize, Deserialize, JsonSchema)]
pub struct IntegrationInboxParams {
    pub id: Option<String>,
    pub todo_id: Option<String>,
    pub limit: Option<u32>,
    /// 以相同筛选条件请求下一页时，回传上一页的游标。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_only: Option<bool>,
}

#[derive(Serialize, Deserialize, JsonSchema)]
pub struct IntegrationInbox {
    pub items: Vec<IntegrationInboxItem>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
}

#[derive(Serialize, Deserialize, JsonSchema)]
pub struct IntegrationInboxItem {
    pub id: String,
    pub connection_id: String,
    pub event: String,
    pub sender: Option<String>,
    pub connection_label: String,
    pub source: IntegrationFields,
    pub text: Option<String>,
    pub received_at_ms: u64,
    pub todo_id: Option<String>,
    pub can_reply: bool,
}

#[derive(Serialize, Deserialize, JsonSchema)]
pub struct IntegrationAcceptParams {
    pub id: String,
    pub title: String,
    pub description: Option<String>,
    pub project: Option<String>,
}

#[derive(Serialize, Deserialize, JsonSchema)]
pub struct IntegrationReplyParams {
    pub id: String,
    pub request_id: String,
    pub text: String,
}

#[derive(Serialize, Deserialize, JsonSchema)]
pub struct IntegrationSendParams {
    pub id: String,
    pub request_id: String,
    pub text: String,
    pub target: IntegrationFields,
}

#[derive(Serialize, Deserialize, JsonSchema)]
pub struct IntegrationDelivery {
    pub id: String,
    pub connection_id: String,
    pub state: IntegrationDeliveryState,
    pub attempts: u32,
    pub created_at_ms: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum IntegrationDeliveryState {
    Queued,
    Sending,
    Sent,
    Failed,
    Uncertain,
    Canceled,
}

#[derive(Clone, Serialize, Deserialize, JsonSchema)]
pub struct IntegrationHostedPreview {
    pub operator: String,
    pub origin: String,
    pub notice_version: u32,
    pub retention_ms: u64,
    pub max_events: u64,
    pub max_bytes: u64,
    pub verifier: String,
    pub credentials: Vec<String>,
    pub confirmation: String,
}

#[derive(Clone, Serialize, Deserialize, JsonSchema)]
pub struct IntegrationPassthroughPreview {
    pub operator: String,
    pub origin: String,
    pub confirmation: String,
}

#[derive(Serialize, Deserialize, JsonSchema)]
pub struct IntegrationHostedEnableParams {
    pub id: String,
    pub confirmation: String,
}

#[derive(Serialize, Deserialize, JsonSchema)]
pub struct IntegrationHostedDisableParams {
    pub id: String,
    #[serde(default)]
    pub purge: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manifest_runtime_is_optional_and_closed() {
        let base = serde_json::json!({
            "id": "example", "version": "1", "protocol": 1, "entry": "plugin.mjs", "capabilities": ["send.text"]
        });
        let parse = |runtime: Option<&str>| {
            let mut value = base.clone();
            if let Some(runtime) = runtime {
                value["runtime"] = runtime.into();
            }
            serde_json::from_value::<IntegrationPluginManifest>(value)
        };
        let node = parse(Some("node")).unwrap();
        assert_eq!(node.runtime, Some(IntegrationRuntime::Node));
        assert_eq!(serde_json::to_value(node).unwrap()["runtime"], "node");
        let executable = parse(None).unwrap();
        assert_eq!(executable.runtime, None);
        assert!(serde_json::to_value(executable).unwrap().get("runtime").is_none());
        assert!(parse(Some("deno")).is_err());
    }
}
