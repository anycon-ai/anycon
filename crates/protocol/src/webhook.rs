//! 登记公网上的 Webhook 入口，以及独立接收服务和节点之间的控制协议。

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

pub const PATH_PREFIX: &str = "/hooks/v1/";
pub const MAX_BODY_BYTES: usize = 1024 * 1024;
pub const MAX_HEADER_BYTES: usize = 16 * 1024;
pub const MAX_TUNNEL_FRAME: usize = 16 * 1024;
pub const HOSTED_RETENTION_MS: u64 = 48 * 60 * 60 * 1000;
pub const HOSTED_MAX_EVENTS: u64 = 1_000;
pub const HOSTED_MAX_BYTES: u64 = 64 * 1024 * 1024;

/// 入站路径、规则授权标记和队列 ID 使用 128 位不透明标识。
pub fn valid_id(id: &str) -> bool {
    valid_hex(id, 32)
}

pub fn valid_hex(value: &str, len: usize) -> bool {
    value.len() == len && value.bytes().all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

/// ASCII DNS 主机名，由配置和 SNI 使用同一种规范形式。
pub fn valid_hostname(host: &str) -> bool {
    host.len() <= 253
        && host.contains('.')
        && host.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label.bytes().all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
        })
}

pub fn valid_passthrough_hostname(suffix: &str, host: &str) -> bool {
    valid_hostname(host) && host.strip_suffix(suffix).and_then(|prefix| prefix.strip_suffix('.')).is_some_and(valid_id)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RouteMode {
    Hosted,
    Passthrough,
}

impl RouteMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Hosted => "hosted",
            Self::Passthrough => "passthrough",
        }
    }
}

/// hub 仅接收此类型中的入口元数据。路径和平台凭据由节点直接提交给接收服务。
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RouteRegistration {
    pub id: String,
    pub mode: RouteMode,
    pub hostname: Option<String>,
    pub bearer_hash: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RouteAccess {
    pub bearer: Option<String>,
}

/// 节点只将持久凭据交给 hub 以换取短期的接收服务票据。
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RouteTicketRequest {
    pub proof: String,
}

#[derive(Serialize, Deserialize)]
pub struct RouteTicket {
    pub bearer: String,
    /// 从签发起的剩余有效期。用相对值，节点的时钟不必和 hub 一致。
    pub expires_in_ms: u64,
}

#[derive(Serialize, Deserialize)]
pub struct RouteRevocation {
    pub route_id: String,
    pub was_registered: bool,
}

/// 只证明已存在的入口曾被吊销。证明本身不能吊销或访问数据。
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RouteRevocationProof {
    pub node_id: String,
    pub proof: String,
}

/// 只有已认证的登记端点可以回显此撤销结果。普通 HTTP 错误不表示已撤销。
#[derive(Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum RouteAccessResult {
    Active { owner: RouteOwner },
    Gone { route_id: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RouteOwner {
    pub account_id: String,
    pub node_id: String,
    pub mode: RouteMode,
    pub hostname: Option<String>,
    pub suspended: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RouteEntry {
    pub id: String,
    pub node_id: String,
    pub mode: RouteMode,
    pub hostname: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RouteListQuery {
    pub after: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostedVerifier {
    pub id: String,
    pub secrets: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostedOffer {
    pub operator: String,
    pub origin: String,
    pub notice_version: u32,
    pub retention_ms: u64,
    pub max_events: u64,
    pub max_bytes: u64,
    pub verifiers: Vec<HostedVerifier>,
}

impl HostedOffer {
    /// 单个入口的用户同意绑定实际告知条款与它选择的验证器。
    pub fn agrees_with(&self, confirmed: &Self, verifier: &str) -> bool {
        self.operator == confirmed.operator
            && self.origin == confirmed.origin
            && self.notice_version == confirmed.notice_version
            && self.retention_ms == confirmed.retention_ms
            && self.max_events == confirmed.max_events
            && self.max_bytes == confirmed.max_bytes
            && self
                .verifier_secrets(verifier)
                .zip(confirmed.verifier_secrets(verifier))
                .is_some_and(|(current, accepted)| current == accepted)
    }

    fn verifier_secrets(&self, verifier: &str) -> Option<BTreeSet<&str>> {
        let mut matching = self.verifiers.iter().filter(|item| item.id == verifier);
        let selected = matching.next()?;
        let names: BTreeSet<_> = selected.secrets.iter().map(String::as_str).collect();
        (matching.next().is_none() && names.len() == selected.secrets.len()).then_some(names)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PassthroughOffer {
    pub operator: String,
    pub origin: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PassthroughService {
    pub operator: String,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostedEnrollment {
    pub path: String,
    pub authorization: String,
    /// 旧收件箱中的登记没有代次，解密后按第 0 代读入。
    #[serde(default)]
    pub generation: u64,
    pub verifier: String,
    pub secrets: BTreeMap<String, String>,
    pub offer: HostedOffer,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostedRegistration {
    pub enrollment: HostedEnrollment,
    pub encryption_key: [u8; 32],
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostedAuthorization {
    pub authorization: String,
    pub generation: u64,
}

/// 外层字段同时在封装内容中认证，用于认领和提早丢弃过期条目。
#[derive(Serialize, Deserialize)]
pub struct SealedDelivery {
    pub id: String,
    pub expires_at_ms: u64,
    pub ciphertext: ByteString,
}

#[derive(Serialize, Deserialize)]
pub struct ClaimedDelivery {
    pub delivery: SealedDelivery,
    pub lease: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeliveryClaim {
    pub claimant: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeliveryReceipt {
    pub lease: String,
}

/// 原样保存的请求头和正文。接收时间由终止 TLS 的服务写入。
#[derive(Serialize, Deserialize)]
pub struct HostedDelivery {
    pub id: String,
    pub route_id: String,
    pub account_id: String,
    pub node_id: String,
    pub path: String,
    pub authorization: String,
    pub received_at_ms: u64,
    pub expires_at_ms: u64,
    pub headers: Vec<(String, ByteString)>,
    pub body: ByteString,
}

#[derive(Serialize, Deserialize)]
#[serde(transparent)]
pub struct ByteString(#[serde(with = "serde_bytes")] pub Vec<u8>);

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct HostedStatus {
    pub queued_events: u64,
    pub queued_bytes: u64,
    pub oldest_expiry_ms: Option<u64>,
    pub last_ack_ms: Option<u64>,
    pub expired_events: u64,
    pub rejected_events: u64,
    pub quarantined_events: u64,
}
