//! 公网 Webhook 登记和出站领取。hub 只处理路由元数据，节点直接连接用户同意的接收服务。

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex as SyncMutex;
use std::time::Duration;

use anycon_protocol::webhook::{
    valid_hex, valid_id, ClaimedDelivery, DeliveryClaim, DeliveryReceipt, HostedAuthorization, HostedDelivery,
    HostedEnrollment, HostedOffer, HostedRegistration, HostedStatus, PassthroughOffer, PassthroughService, RouteMode,
    RouteOwner, RouteRegistration, RouteRevocation, RouteRevocationProof, RouteTicket, RouteTicketRequest,
    HOSTED_MAX_BYTES, HOSTED_MAX_EVENTS, HOSTED_RETENTION_MS, MAX_BODY_BYTES, MAX_HEADER_BYTES,
};
use bytes::Bytes;
use futures::stream::{self, StreamExt};
use http::{header, HeaderMap, HeaderName, HeaderValue, Method, Request, StatusCode};
use http_body_util::Full;
use rand::{rngs::OsRng, RngCore};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::task::JoinHandle;
use tokio::{sync::Mutex, time::Instant};
use zeroize::Zeroize;

use crate::https::{self, Target};
use crate::util::now_ms;

use super::{HookError, Integrations};

mod passthrough;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GatewayConfig {
    pub receiver_url: String,
    pub passthrough: Option<PassthroughConfig>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PassthroughConfig {
    pub origin: String,
    pub cert: PathBuf,
    pub key: PathBuf,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GatewayRoute {
    pub id: String,
    proof: String,
    hub_url: String,
    node_id: Option<String>,
    receiver_origin: String,
    operator: String,
    decryption_key: [u8; 32],
}

impl std::fmt::Debug for GatewayRoute {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GatewayRoute").field("id", &self.id).finish_non_exhaustive()
    }
}

impl Drop for GatewayRoute {
    fn drop(&mut self) {
        self.decryption_key.zeroize();
        self.proof.zeroize();
    }
}

#[derive(Debug, thiserror::Error)]
pub enum GatewayError {
    #[error("invalid webhook gateway configuration")]
    Configuration,
    #[error("the node must be registered with the hub")]
    NotRegistered,
    #[error("webhook gateway authorization changed")]
    AuthorizationChanged,
    #[error("webhook gateway temporarily unavailable")]
    Unavailable,
    #[error("webhook gateway returned HTTP {0}")]
    Rejected(u16),
    #[error("a valid TLS certificate and private key are required for the passthrough hostname")]
    Certificate,
}

pub(crate) struct Gateway {
    hub_url: String,
    receiver_url: String,
    token_file: PathBuf,
    passthrough: Option<PassthroughConfig>,
    claimant: String,
    tickets: Mutex<BTreeMap<String, TicketSlot>>,
    failures: SyncMutex<HeadFailures>,
    /// 发过时钟落后告警的入口。该入口有条目能正常打开后才会再发。
    clock_warned: SyncMutex<BTreeSet<String>>,
}

/// 插件调用失败可能只是一时的。同一条目失败达到这个次数、并且跨过这段单调时间后才隔离。
const CALL_FAILURES_MIN: u32 = 5;
const CALL_FAILURE_SPAN: Duration = Duration::from_secs(10 * 60);

/// 接收服务只交付队首，所以每个入口记一条。只存在内存里。
#[derive(Default)]
struct HeadFailures(BTreeMap<String, HeadFailure>);

struct HeadFailure {
    delivery: String,
    count: u32,
    first: Instant,
}

impl HeadFailures {
    /// 记一次调用失败，返回这个条目是否应当隔离。队首换了就重新计数。
    fn record(&mut self, route: &str, delivery: &str, now: Instant) -> bool {
        let fresh = || HeadFailure { delivery: delivery.to_owned(), count: 0, first: now };
        let head = self.0.entry(route.to_owned()).or_insert_with(fresh);
        if head.delivery != delivery {
            *head = fresh();
        }
        head.count = head.count.saturating_add(1);
        head.count >= CALL_FAILURES_MIN && now.duration_since(head.first) >= CALL_FAILURE_SPAN
    }

    fn clear(&mut self, route: &str) {
        self.0.remove(route);
    }

    fn retain(&mut self, routes: &[GatewayRoute]) {
        self.0.retain(|id, _| routes.iter().any(|route| &route.id == id));
    }
}

type TicketSlot = Arc<Mutex<Option<CachedTicket>>>;

struct CachedTicket {
    bearer: String,
    renew_at: Instant,
    expires_at_ms: u64,
}

/// 早于 hub 的有效期续签。
const TICKET_RENEW: Duration = Duration::from_secs(60);
/// 剩余有效期不超过这个值的票据不用。
const TICKET_MARGIN_MS: u64 = 5_000;
/// hub 给出的有效期超过这个值时按这个值算。
const TICKET_LIFETIME_MAX_MS: u64 = 90_000;

impl CachedTicket {
    /// `now` 和 `local_ms` 在发请求之前读取，算出的本机截止时间只会偏早。单调时钟在 macOS 睡眠期间停走，
    /// 所以除了按它续签，还要按本机墙钟检查截止时间。两者都只和本机读数比较。
    fn issued(ticket: RouteTicket, now: Instant, local_ms: u64) -> Option<Self> {
        let RouteTicket { bearer, expires_in_ms } = ticket;
        if !valid_hex(&bearer, 64) || expires_in_ms <= TICKET_MARGIN_MS {
            return None;
        }
        Some(Self {
            bearer,
            renew_at: now + TICKET_RENEW,
            expires_at_ms: local_ms.saturating_add(expires_in_ms.min(TICKET_LIFETIME_MAX_MS)),
        })
    }

    fn usable(&self, now: Instant, soon: u64) -> bool {
        self.renew_at > now && self.expires_at_ms > soon
    }
}

impl Drop for CachedTicket {
    fn drop(&mut self) {
        self.bearer.zeroize();
    }
}

type Result<T> = std::result::Result<T, GatewayError>;

fn random_hex<const N: usize>() -> String {
    let mut bytes = [0; N];
    OsRng.fill_bytes(&mut bytes);
    hex::encode(bytes)
}

fn origin(url: &str) -> Result<(String, Target)> {
    let url = url.trim_end_matches('/');
    let target = https::parse_target(url).map_err(|_| GatewayError::Configuration)?;
    if target.path != "/" || target.authority.to_ascii_lowercase() != target.authority {
        return Err(GatewayError::Configuration);
    }
    let default_port = if target.tls { 443 } else { 80 };
    let scheme = if target.tls { "https" } else { "http" };
    let host = if target.host.contains(':') { format!("[{}]", target.host) } else { target.host.clone() };
    let origin = if target.port == default_port {
        format!("{scheme}://{host}")
    } else {
        format!("{scheme}://{host}:{}", target.port)
    };
    Ok((origin, target))
}

impl Gateway {
    pub fn new(config: GatewayConfig, hub_url: &str, token_file: PathBuf) -> Result<Self> {
        let hub_url = if let Some(rest) = hub_url.strip_prefix("wss://") {
            format!("https://{rest}")
        } else if let Some(rest) = hub_url.strip_prefix("ws://") {
            format!("http://{rest}")
        } else {
            hub_url.to_owned()
        };
        let target = https::parse_target(&hub_url).map_err(|_| GatewayError::Configuration)?;
        let scheme = if target.tls { "https" } else { "http" };
        let (hub_origin, _) = origin(&format!("{scheme}://{}", target.authority))?;
        let hub_url = format!("{hub_origin}{}", target.path.trim_end_matches('/'));
        let (receiver_url, receiver) = origin(&config.receiver_url)?;
        if target.tls == receiver.tls
            && target.host.eq_ignore_ascii_case(&receiver.host)
            && target.port == receiver.port
        {
            return Err(GatewayError::Configuration);
        }
        if let Some(pass) = &config.passthrough {
            let (_, target) = origin(&pass.origin)?;
            if !target.tls || !anycon_protocol::webhook::valid_hostname(&target.host) {
                return Err(GatewayError::Configuration);
            }
        }
        Ok(Self {
            hub_url,
            receiver_url,
            token_file,
            passthrough: config.passthrough,
            claimant: random_hex::<16>(),
            tickets: Mutex::new(BTreeMap::new()),
            failures: Default::default(),
            clock_warned: Default::default(),
        })
    }

    pub fn new_route(&self, operator: &str) -> GatewayRoute {
        let node = std::fs::read_to_string(self.token_file.with_file_name("device-id")).ok();
        let node_id = node.as_deref().map(str::trim).filter(|id| valid_id(id)).map(str::to_owned);
        GatewayRoute {
            id: random_hex::<16>(),
            proof: random_hex::<32>(),
            hub_url: self.hub_url.clone(),
            node_id,
            receiver_origin: self.receiver_url.clone(),
            operator: operator.to_owned(),
            decryption_key: crypto_box::SecretKey::generate(&mut OsRng).to_bytes(),
        }
    }

    pub async fn preview(&self) -> Result<HostedOffer> {
        let offer: HostedOffer = self.get_service("/v1/offer").await?;
        if offer.origin != self.receiver_url
            || !valid_operator(&offer.operator)
            || offer.notice_version != 1
            || offer.retention_ms == 0
            || offer.retention_ms > HOSTED_RETENTION_MS
            || offer.max_events == 0
            || offer.max_events > HOSTED_MAX_EVENTS
            || offer.max_bytes == 0
            || offer.max_bytes > HOSTED_MAX_BYTES
        {
            return Err(GatewayError::AuthorizationChanged);
        }
        Ok(offer)
    }

    pub async fn passthrough_offer(&self) -> Result<PassthroughOffer> {
        let pass = self.passthrough.as_ref().ok_or(GatewayError::Configuration)?;
        let (origin, _) = origin(&pass.origin)?;
        let service: PassthroughService = self.get_service("/v1/passthrough").await?;
        if !valid_operator(&service.operator) {
            return Err(GatewayError::AuthorizationChanged);
        }
        Ok(PassthroughOffer { operator: service.operator, origin })
    }

    pub async fn enroll_hosted(&self, route: &GatewayRoute, enrollment: HostedEnrollment) -> Result<()> {
        let current = self.preview().await?;
        self.check_route(route, &current.operator)?;
        if !current.agrees_with(&enrollment.offer, &enrollment.verifier) {
            return Err(GatewayError::AuthorizationChanged);
        }
        self.register(route, RouteMode::Hosted, None).await?;
        let encryption_key = *crypto_box::SecretKey::from(route.decryption_key).public_key().as_bytes();
        let registration = HostedRegistration { enrollment, encryption_key };
        self.receiver(route, Method::PUT, "", Some(&registration), 0).await?;
        Ok(())
    }

    pub async fn enroll_passthrough(&self, route: &GatewayRoute, offer: &PassthroughOffer) -> Result<()> {
        let current = self.passthrough_offer().await?;
        self.check_route(route, &current.operator)?;
        if offer != &current {
            return Err(GatewayError::AuthorizationChanged);
        }
        let (_, target) = origin(&offer.origin)?;
        let pass = self.passthrough.as_ref().ok_or(GatewayError::Configuration)?;
        passthrough::tls(pass, &target.host).await?;
        self.register(route, RouteMode::Passthrough, Some(target.host)).await
    }

    pub async fn update_authorization(&self, route: &GatewayRoute, authorization: &str, generation: u64) -> Result<()> {
        self.check_route(route, &self.preview().await?.operator)?;
        let update = HostedAuthorization { authorization: authorization.to_owned(), generation };
        self.receiver(route, Method::PUT, "/authorization", Some(&update), 0).await?;
        Ok(())
    }

    pub async fn status(&self, route: &GatewayRoute) -> Result<HostedStatus> {
        self.check_route(route, &self.preview().await?.operator)?;
        let bytes = self.receiver::<()>(route, Method::GET, "/status", None, 8192).await?;
        serde_json::from_slice(&bytes).map_err(|_| GatewayError::Unavailable)
    }

    pub async fn drain(&self, route: &GatewayRoute) -> Result<()> {
        self.check_route(route, &self.preview().await?.operator)?;
        self.receiver::<()>(route, Method::POST, "/drain", None, 0).await?;
        Ok(())
    }

    pub async fn revoke(&self, route: &GatewayRoute) -> Result<()> {
        self.withdraw(route, false).await
    }

    pub async fn rollback(&self, route: &GatewayRoute) -> Result<()> {
        self.withdraw(route, true).await
    }

    async fn withdraw(&self, route: &GatewayRoute, pending: bool) -> Result<()> {
        self.check_hub(route)?;
        if pending && route.node_id.is_none() {
            // 未绑定设备时登记始终失败，本机只需移除暂存的配置。
            return Ok(());
        }
        let endpoint = format!("{}/api/webhook/routes/{}", self.hub_url, route.id);
        let result = match self.device_token(route).await {
            Ok(token) => http::<()>(Method::DELETE, &endpoint, Some(&token), None, 4096).await,
            Err(error) => Err(error),
        };
        let (bytes, used_proof) = match result {
            Ok(bytes) => (bytes, false),
            Err(
                GatewayError::Rejected(401 | 403) | GatewayError::NotRegistered | GatewayError::AuthorizationChanged,
            ) => {
                let node_id = route.node_id.clone().ok_or(GatewayError::NotRegistered)?;
                let old = RouteRevocationProof { node_id, proof: route.proof.clone() };
                // 更换设备后只能证明旧入口已经吊销，本机不能用旧证明吊销活动入口。
                (http(Method::POST, &format!("{endpoint}/revocation"), None, Some(&old), 4096).await?, true)
            }
            Err(error) => return Err(error),
        };
        let revoked: RouteRevocation = serde_json::from_slice(&bytes).map_err(|_| GatewayError::Unavailable)?;
        if revoked.route_id != route.id {
            return Err(GatewayError::Unavailable);
        }
        if !revoked.was_registered && (!pending || used_proof) {
            return Err(GatewayError::AuthorizationChanged);
        }
        self.tickets.lock().await.remove(&route.id);
        Ok(())
    }

    async fn register(&self, route: &GatewayRoute, mode: RouteMode, hostname: Option<String>) -> Result<()> {
        let token = self.device_token(route).await?;
        let registration = RouteRegistration {
            id: route.id.clone(),
            mode,
            hostname,
            bearer_hash: hex::encode(Sha256::digest(route.proof.as_bytes())),
        };
        http(Method::POST, &format!("{}/api/webhook/routes", self.hub_url), Some(&token), Some(&registration), 0)
            .await?;
        Ok(())
    }

    async fn owner(&self, route: &GatewayRoute, mode: RouteMode) -> Result<RouteOwner> {
        let token = self.device_token(route).await?;
        let bytes = http::<()>(
            Method::GET,
            &format!("{}/api/webhook/routes/{}", self.hub_url, route.id),
            Some(&token),
            None,
            4096,
        )
        .await?;
        let owner: RouteOwner = serde_json::from_slice(&bytes).map_err(|_| GatewayError::Unavailable)?;
        if owner.mode != mode || owner.suspended || route.node_id.as_deref() != Some(&owner.node_id) {
            return Err(GatewayError::AuthorizationChanged);
        }
        Ok(owner)
    }

    async fn device_token(&self, route: &GatewayRoute) -> Result<String> {
        self.check_hub(route)?;
        let expected = route.node_id.as_deref().ok_or(GatewayError::NotRegistered)?;
        let current = tokio::fs::read_to_string(self.token_file.with_file_name("device-id"))
            .await
            .map_err(|_| GatewayError::NotRegistered)?;
        if current.trim() != expected {
            return Err(GatewayError::AuthorizationChanged);
        }
        let token = tokio::fs::read_to_string(&self.token_file).await.map_err(|_| GatewayError::NotRegistered)?;
        let token = token.trim();
        if !valid_hex(token, 64) {
            return Err(GatewayError::NotRegistered);
        }
        Ok(token.to_owned())
    }

    async fn ticket(&self, route: &GatewayRoute) -> Result<String> {
        let token = self.device_token(route).await?;
        let slot = {
            let mut tickets = self.tickets.lock().await;
            let now = Instant::now();
            let soon = now_ms().saturating_add(TICKET_MARGIN_MS);
            tickets.retain(|_, slot| {
                Arc::strong_count(slot) > 1
                    || slot.try_lock().ok().is_some_and(|cached| cached.as_ref().is_some_and(|t| t.usable(now, soon)))
            });
            Arc::clone(tickets.entry(route.id.clone()).or_default())
        };
        // hub 只接受每个入口当前的一张票据。同一入口串行续签，其他入口无需等这一趟网络请求。
        let mut cached = slot.lock().await;
        let now = Instant::now();
        let local_ms = now_ms();
        let soon = local_ms.saturating_add(TICKET_MARGIN_MS);
        if let Some(ticket) = cached.as_ref().filter(|ticket| ticket.usable(now, soon)) {
            return Ok(ticket.bearer.clone());
        }
        let request = RouteTicketRequest { proof: route.proof.clone() };
        let bytes = http(
            Method::POST,
            &format!("{}/api/webhook/routes/{}/ticket", self.hub_url, route.id),
            Some(&token),
            Some(&request),
            4096,
        )
        .await?;
        let ticket: RouteTicket = serde_json::from_slice(&bytes).map_err(|_| GatewayError::Unavailable)?;
        let ticket = CachedTicket::issued(ticket, now, local_ms).ok_or(GatewayError::Unavailable)?;
        let bearer = ticket.bearer.clone();
        *cached = Some(ticket);
        Ok(bearer)
    }

    fn check_route(&self, route: &GatewayRoute, operator: &str) -> Result<()> {
        self.check_hub(route)?;
        if route.receiver_origin != self.receiver_url || route.operator != operator {
            return Err(GatewayError::AuthorizationChanged);
        }
        Ok(())
    }

    fn check_hub(&self, route: &GatewayRoute) -> Result<()> {
        if !valid_id(&route.id) || !valid_hex(&route.proof, 64) || route.hub_url != self.hub_url {
            return Err(GatewayError::AuthorizationChanged);
        }
        Ok(())
    }

    async fn get_service<T: DeserializeOwned>(&self, path: &str) -> Result<T> {
        let bytes = http::<()>(Method::GET, &format!("{}{path}", self.receiver_url), None, None, 16 * 1024).await?;
        serde_json::from_slice(&bytes).map_err(|_| GatewayError::Unavailable)
    }

    async fn receiver<T: Serialize>(
        &self,
        route: &GatewayRoute,
        method: Method,
        path: &str,
        payload: Option<&T>,
        max: usize,
    ) -> Result<Bytes> {
        let ticket = self.ticket(route).await?;
        http(method, &format!("{}/v1/routes/{}{path}", self.receiver_url, route.id), Some(&ticket), payload, max).await
    }

    pub fn start(self: Arc<Self>, integrations: Arc<Integrations>) -> Vec<JoinHandle<()>> {
        let mut tasks = Vec::new();
        let gateway = Arc::clone(&self);
        let hosted = Arc::clone(&integrations);
        tasks.push(tokio::spawn(async move { gateway.poll_hosted(hosted).await }));
        if self.passthrough.is_some() {
            for _ in 0..4 {
                let gateway = Arc::clone(&self);
                let pass = Arc::clone(&integrations);
                tasks.push(tokio::spawn(async move { passthrough::uplink(gateway, pass).await }));
            }
        }
        tasks
    }

    async fn poll_hosted(&self, integrations: Arc<Integrations>) {
        loop {
            let routes = integrations.gateway_routes().await;
            self.failures.lock().unwrap().retain(&routes);
            self.clock_warned.lock().unwrap().retain(|id| routes.iter().any(|route| &route.id == id));
            if !routes.is_empty() {
                if let Ok(offer) = self.preview().await {
                    stream::iter(routes)
                        .for_each_concurrent(4, |route| {
                            let integrations = Arc::clone(&integrations);
                            let offer = &offer;
                            async move {
                                let _ = self.poll_route(&route, offer, &integrations).await;
                            }
                        })
                        .await;
                }
            }
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    }

    async fn poll_route(&self, route: &GatewayRoute, offer: &HostedOffer, integrations: &Integrations) -> Result<()> {
        self.check_route(route, &offer.operator)?;
        let owner = self.owner(route, RouteMode::Hosted).await?;
        let claim = DeliveryClaim { claimant: self.claimant.clone() };
        for _ in 0..8 {
            let Some(path) = integrations.hosted_route_path(&route.id).await else { return Ok(()) };
            let bytes = self
                .receiver(route, Method::POST, "/next", Some(&claim), MAX_BODY_BYTES + 2 * MAX_HEADER_BYTES + 4096)
                .await?;
            if bytes.is_empty() {
                self.failures.lock().unwrap().clear(&route.id);
                return Ok(());
            }
            let item: ClaimedDelivery = rmp_serde::from_slice(&bytes).map_err(|_| GatewayError::Unavailable)?;
            if !valid_id(&item.delivery.id) || !valid_id(&item.lease) {
                return Err(GatewayError::Unavailable);
            }
            let operation = match open_delivery(route, &owner, offer, &path, &item, now_ms()) {
                Ok((delivery, headers)) => {
                    self.clock_warned.lock().unwrap().remove(&route.id);
                    match integrations
                        .receive(
                            &delivery.path,
                            &headers,
                            &delivery.body.0,
                            delivery.received_at_ms,
                            Some(&delivery.authorization),
                        )
                        .await
                    {
                        Ok(response) if response.challenge.is_none() => {
                            self.failures.lock().unwrap().clear(&route.id);
                            "ack"
                        }
                        Err(HookError::Unavailable) => return Err(GatewayError::Unavailable),
                        Err(HookError::PluginFailed)
                            if !self.failures.lock().unwrap().record(&route.id, &item.delivery.id, Instant::now()) =>
                        {
                            return Err(GatewayError::Unavailable)
                        }
                        _ => "quarantine",
                    }
                }
                // 不确认也不隔离，时钟校准后再处理。接收服务按原到期时间保留它。
                Err(OpenError::ClockBehind) => {
                    if self.clock_warned.lock().unwrap().insert(route.id.clone()) {
                        tracing::warn!("node clock is behind the webhook receiver; hosted deliveries stay queued");
                    }
                    return Ok(());
                }
                Err(OpenError::Invalid) => "quarantine",
            };
            if operation == "quarantine" {
                tracing::warn!("hosted webhook delivery quarantined");
            }
            let receipt = DeliveryReceipt { lease: item.lease };
            self.receiver(
                route,
                Method::POST,
                &format!("/deliveries/{}/{operation}", item.delivery.id),
                Some(&receipt),
                0,
            )
            .await?;
            self.failures.lock().unwrap().clear(&route.id);
        }
        Ok(())
    }
}

fn valid_operator(operator: &str) -> bool {
    !operator.trim().is_empty() && operator.len() <= 256 && !operator.chars().any(char::is_control)
}

/// 节点时钟可以比接收服务慢这么多。
const CLOCK_SKEW_MS: u64 = 5 * 60_000;

#[derive(Debug, PartialEq, Eq)]
enum OpenError {
    /// 解封或复核失败，应当隔离。
    Invalid,
    /// 内容核对无误，但接收时间超出了本机时钟的容许范围。
    ClockBehind,
}

fn open_delivery(
    route: &GatewayRoute,
    owner: &RouteOwner,
    offer: &HostedOffer,
    expected_path: &str,
    item: &ClaimedDelivery,
    now: u64,
) -> std::result::Result<(HostedDelivery, HeaderMap), OpenError> {
    let (delivery, headers) =
        unseal_delivery(route, owner, offer, expected_path, item, now).ok_or(OpenError::Invalid)?;
    if delivery.received_at_ms > now.saturating_add(CLOCK_SKEW_MS) {
        return Err(OpenError::ClockBehind);
    }
    Ok((delivery, headers))
}

fn unseal_delivery(
    route: &GatewayRoute,
    owner: &RouteOwner,
    offer: &HostedOffer,
    expected_path: &str,
    item: &ClaimedDelivery,
    now: u64,
) -> Option<(HostedDelivery, HeaderMap)> {
    if item.delivery.expires_at_ms <= now {
        return None;
    }
    let secret = crypto_box::SecretKey::from(route.decryption_key);
    let mut clear = secret.unseal(&item.delivery.ciphertext.0).ok()?;
    let result = rmp_serde::from_slice::<HostedDelivery>(&clear).ok();
    clear.zeroize();
    let delivery = result?;
    if delivery.id != item.delivery.id
        || delivery.expires_at_ms != item.delivery.expires_at_ms
        || delivery.route_id != route.id
        || delivery.account_id != owner.account_id
        || delivery.node_id != owner.node_id
        || delivery.received_at_ms.checked_add(offer.retention_ms) != Some(delivery.expires_at_ms)
        || !valid_id(&delivery.authorization)
        || delivery.path != expected_path
        || delivery.body.0.len() > MAX_BODY_BYTES
    {
        return None;
    }
    let mut headers = HeaderMap::new();
    let mut size = 0;
    for (name, value) in &delivery.headers {
        size += name.len() + value.0.len() + 4;
        if size > MAX_HEADER_BYTES {
            return None;
        }
        headers.append(HeaderName::from_bytes(name.as_bytes()).ok()?, HeaderValue::from_bytes(&value.0).ok()?);
    }
    Some((delivery, headers))
}

async fn http<T: Serialize>(
    method: Method,
    url: &str,
    bearer: Option<&str>,
    payload: Option<&T>,
    max: usize,
) -> Result<Bytes> {
    let target = https::parse_target(url).map_err(|_| GatewayError::Configuration)?;
    let mut req = Request::builder()
        .method(method)
        .uri(&target.path)
        .header(header::HOST, &target.authority)
        .header("x-anycon", "1")
        .header(header::CONNECTION, "close");
    if let Some(token) = bearer {
        let mut header = HeaderValue::from_str(&format!("Bearer {token}")).map_err(|_| GatewayError::Configuration)?;
        header.set_sensitive(true);
        req = req.header(header::AUTHORIZATION, header);
    }
    let body = if let Some(payload) = payload {
        req = req.header(header::CONTENT_TYPE, "application/json");
        serde_json::to_vec(payload).map_err(|_| GatewayError::Configuration)?
    } else {
        Vec::new()
    };
    let request = req.body(Full::new(Bytes::from(body))).map_err(|_| GatewayError::Configuration)?;
    https::request(&target, request, Duration::from_secs(8), max, |status: StatusCode| status.is_success())
        .await
        .map_err(|error| match error {
            https::Error::Status(status) => GatewayError::Rejected(status),
            _ => GatewayError::Unavailable,
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use anycon_protocol::webhook::{ByteString, SealedDelivery};

    #[tokio::test]
    async fn a_route_cannot_revoke_or_mint_tickets_using_another_hub_or_node() {
        let temp = tempfile::tempdir().unwrap();
        let token_file = temp.path().join("device-token");
        let id_file = temp.path().join("device-id");
        tokio::fs::write(&token_file, random_hex::<32>()).await.unwrap();
        tokio::fs::write(&id_file, random_hex::<16>()).await.unwrap();
        let gateway = |hub| {
            Gateway::new(
                GatewayConfig { receiver_url: "https://receipts.example.test".into(), passthrough: None },
                hub,
                token_file.clone(),
            )
            .unwrap()
        };
        let former = gateway("wss://hub.example.test:443/team/");
        let same = gateway("https://hub.example.test/team");
        let other = gateway("https://replacement.example.test/team");
        let changed_path = gateway("https://hub.example.test/another-team");
        let route = former.new_route("Example Receiver");
        assert!(same.device_token(&route).await.is_ok());
        assert!(matches!(other.revoke(&route).await, Err(GatewayError::AuthorizationChanged)));
        assert!(matches!(changed_path.rollback(&route).await, Err(GatewayError::AuthorizationChanged)));
        assert!(matches!(other.ticket(&route).await, Err(GatewayError::AuthorizationChanged)));

        tokio::fs::write(&id_file, random_hex::<16>()).await.unwrap();
        assert!(matches!(same.device_token(&route).await, Err(GatewayError::AuthorizationChanged)));
        assert!(matches!(same.ticket(&route).await, Err(GatewayError::AuthorizationChanged)));
    }

    #[tokio::test]
    async fn re_paired_node_can_only_clear_a_route_really_revoked_on_the_original_hub() {
        let temp = tempfile::tempdir().unwrap();
        let mut config = anycon_hub::Config::new("https://hub.example.test", temp.path().join("hub")).unwrap();
        config.listen = "127.0.0.1:0".parse().unwrap();
        config.webhook_service_token = Some(random_hex::<32>());
        let hub = anycon_hub::run(config).await.unwrap();
        let store = hub.store();
        let first = hub.state.admin.as_ref().unwrap().account_id.clone();
        let old_node = random_hex::<16>();
        let local_node = random_hex::<16>();
        let old_token = random_hex::<32>();
        let local_token = random_hex::<32>();
        for (id, token) in [(&old_node, &old_token), (&local_node, &local_token)] {
            store
                .create_device(
                    anycon_hub::store::NewDevice {
                        id: id.clone(),
                        account_id: first.clone(),
                        kind: anycon_protocol::DeviceKind::Daemon,
                        name: "Test node".into(),
                        platform: "test".into(),
                        origin: None,
                        token_hash: anycon_hub::util::hash_token(token),
                    },
                    now_ms(),
                )
                .await
                .unwrap();
        }
        let token_file = temp.path().join("device-token");
        let id_file = temp.path().join("device-id");
        tokio::fs::write(&token_file, old_token).await.unwrap();
        tokio::fs::write(&id_file, &old_node).await.unwrap();
        let gateway = Gateway::new(
            GatewayConfig { receiver_url: "https://receipts.example.test".into(), passthrough: None },
            &hub.base_url(),
            token_file.clone(),
        )
        .unwrap();
        let route = gateway.new_route("Example Receiver");
        gateway.register(&route, RouteMode::Hosted, None).await.unwrap();
        tokio::fs::write(&token_file, local_token).await.unwrap();
        tokio::fs::write(&id_file, &local_node).await.unwrap();
        assert!(matches!(gateway.revoke(&route).await, Err(GatewayError::Rejected(404))));
        assert!(store.authorize_webhook_route(&route.id, None).await.unwrap().is_some());
        store.revoke_device(&old_node, now_ms()).await.unwrap();
        assert!(gateway.revoke(&route).await.is_ok());
        hub.shutdown().await;
    }

    struct Sample {
        route: GatewayRoute,
        owner: RouteOwner,
        offer: HostedOffer,
        path: String,
        item: ClaimedDelivery,
        received_at_ms: u64,
    }

    impl Sample {
        fn new(received_at_ms: u64) -> Self {
            let gateway = Gateway::new(
                GatewayConfig { receiver_url: "https://receipts.example.test".into(), passthrough: None },
                "https://hub.example.test",
                PathBuf::new(),
            )
            .unwrap();
            let route = gateway.new_route("Example Receiver");
            let offer = offer_for("https://receipts.example.test");
            let owner = RouteOwner {
                account_id: random_hex::<16>(),
                node_id: random_hex::<16>(),
                mode: RouteMode::Hosted,
                hostname: None,
                suspended: false,
            };
            let path = random_hex::<16>();
            let item = seal(&route, &owner, &path, &random_hex::<16>(), received_at_ms, "application/json");
            Self { route, owner, offer, path, item, received_at_ms }
        }

        fn open(&self, now: u64) -> std::result::Result<(HostedDelivery, HeaderMap), OpenError> {
            open_delivery(&self.route, &self.owner, &self.offer, &self.path, &self.item, now)
        }
    }

    fn offer_for(origin: &str) -> HostedOffer {
        HostedOffer {
            operator: "Example Receiver".into(),
            origin: origin.into(),
            notice_version: 1,
            retention_ms: HOSTED_RETENTION_MS,
            max_events: HOSTED_MAX_EVENTS,
            max_bytes: HOSTED_MAX_BYTES,
            verifiers: Vec::new(),
        }
    }

    fn seal(
        route: &GatewayRoute,
        owner: &RouteOwner,
        path: &str,
        authorization: &str,
        received_at_ms: u64,
        content_type: &str,
    ) -> ClaimedDelivery {
        let expires_at_ms = received_at_ms + HOSTED_RETENTION_MS;
        let delivery = HostedDelivery {
            id: random_hex::<16>(),
            route_id: route.id.clone(),
            account_id: owner.account_id.clone(),
            node_id: owner.node_id.clone(),
            path: path.to_owned(),
            authorization: authorization.to_owned(),
            received_at_ms,
            expires_at_ms,
            headers: vec![("content-type".into(), ByteString(content_type.as_bytes().to_vec()))],
            body: ByteString(b"{\"test\":true}".to_vec()),
        };
        let bytes = rmp_serde::to_vec_named(&delivery).unwrap();
        let key = crypto_box::SecretKey::from(route.decryption_key).public_key();
        let ciphertext = key.seal(&mut OsRng, &bytes).unwrap();
        ClaimedDelivery {
            delivery: SealedDelivery { id: delivery.id, expires_at_ms, ciphertext: ByteString(ciphertext) },
            lease: random_hex::<16>(),
        }
    }

    #[test]
    fn a_slow_node_clock_keeps_hosted_deliveries_instead_of_rejecting_them() {
        let sample = Sample::new(1_000_000);
        for behind in [6_000, 4 * 60_000, CLOCK_SKEW_MS] {
            assert!(sample.open(sample.received_at_ms - behind).is_ok());
        }
        assert_eq!(sample.open(sample.received_at_ms - 6 * 60_000).err(), Some(OpenError::ClockBehind));
        let mut tampered = Sample::new(1_000_000);
        tampered.item.delivery.ciphertext.0[40] ^= 1;
        assert_eq!(tampered.open(tampered.received_at_ms - 6 * 60_000).err(), Some(OpenError::Invalid));
    }

    #[test]
    fn hosted_ciphertext_is_bound_to_local_route_owner_path_and_expiry() {
        let Sample { route, owner, offer, path, mut item, received_at_ms } = Sample::new(1000);
        let expires = received_at_ms + HOSTED_RETENTION_MS;
        let (valid, headers) = open_delivery(&route, &owner, &offer, &path, &item, expires - 1).unwrap();
        assert_eq!(valid.received_at_ms, received_at_ms);
        assert_eq!(headers[header::CONTENT_TYPE], "application/json");
        assert!(open_delivery(&route, &owner, &offer, &path, &item, expires).is_err());
        assert!(open_delivery(&route, &owner, &offer, &random_hex::<16>(), &item, expires - 1).is_err());
        let wrong = RouteOwner { account_id: random_hex::<16>(), ..owner.clone() };
        assert!(open_delivery(&route, &wrong, &offer, &path, &item, expires - 1).is_err());
        item.delivery.expires_at_ms += 1;
        assert!(open_delivery(&route, &owner, &offer, &path, &item, expires - 1).is_err());
    }

    #[test]
    fn a_failing_head_is_quarantined_only_after_enough_attempts_over_enough_time() {
        let mut failures = HeadFailures::default();
        let start = Instant::now();
        let late = start + CALL_FAILURE_SPAN;
        // 次数够了但时间不够。
        for _ in 0..50 {
            assert!(!failures.record("route", "head", start));
        }
        assert!(failures.record("route", "head", late));
        // 队首换了重新计数。时间够了但次数不够。
        assert!(!failures.record("route", "next", start));
        for _ in 0..3 {
            assert!(!failures.record("route", "next", late));
        }
        assert!(failures.record("route", "next", late));
        failures.clear("route");
        assert!(!failures.record("route", "next", late));
        failures.retain(&[]);
        assert!(failures.0.is_empty());
    }

    /// 只交付队首的接收服务。回执按到达顺序记录。
    #[cfg(unix)]
    #[derive(Default)]
    struct FakeReceiver {
        queue: std::collections::VecDeque<ClaimedDelivery>,
        receipts: Vec<(String, String)>,
    }

    #[cfg(unix)]
    async fn fake_receiver(state: Arc<SyncMutex<FakeReceiver>>) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            loop {
                let (stream, _) = listener.accept().await.unwrap();
                let state = Arc::clone(&state);
                let service = hyper::service::service_fn(move |req: Request<hyper::body::Incoming>| {
                    let mut state = state.lock().unwrap();
                    let parts: Vec<_> = req.uri().path().split('/').collect();
                    let body = match parts.as_slice() {
                        [.., "next"] => {
                            state.queue.front().map(|item| rmp_serde::to_vec_named(item).unwrap()).unwrap_or_default()
                        }
                        [.., "deliveries", id, operation] => {
                            state.receipts.push(((*id).to_owned(), (*operation).to_owned()));
                            state.queue.pop_front();
                            Vec::new()
                        }
                        _ => Vec::new(),
                    };
                    async move { Ok::<_, std::convert::Infallible>(http::Response::new(Full::new(Bytes::from(body)))) }
                });
                tokio::spawn(
                    hyper::server::conn::http1::Builder::new()
                        .serve_connection(hyper_util::rt::TokioIo::new(stream), service),
                );
            }
        });
        url
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_bad_head_does_not_block_later_hosted_deliveries() {
        use crate::integrations::tests::{fixture_connection, fixture_headers, fixture_host_with_gateway};

        let temp = tempfile::tempdir().unwrap();
        let service = random_hex::<32>();
        let mut config = anycon_hub::Config::new("https://hub.example.test", temp.path().join("hub")).unwrap();
        config.listen = "127.0.0.1:0".parse().unwrap();
        config.webhook_service_token = Some(service);
        let hub = anycon_hub::run(config).await.unwrap();
        let account = hub.state.admin.as_ref().unwrap().account_id.clone();
        let (node, token) = (random_hex::<16>(), random_hex::<32>());
        hub.store()
            .create_device(
                anycon_hub::store::NewDevice {
                    id: node.clone(),
                    account_id: account.clone(),
                    kind: anycon_protocol::DeviceKind::Daemon,
                    name: "Test node".into(),
                    platform: "test".into(),
                    origin: None,
                    token_hash: anycon_hub::util::hash_token(&token),
                },
                now_ms(),
            )
            .await
            .unwrap();

        let receiver = Arc::new(SyncMutex::new(FakeReceiver::default()));
        let receiver_url = fake_receiver(Arc::clone(&receiver)).await;
        let mut gateway_slot = None;
        let (_dir, integrations) = fixture_host_with_gateway(|path| {
            std::fs::write(path.join("device-token"), &token).unwrap();
            std::fs::write(path.join("device-id"), &node).unwrap();
            let make = || {
                let config = GatewayConfig { receiver_url: receiver_url.clone(), passthrough: None };
                Gateway::new(config, &hub.base_url(), path.join("device-token")).unwrap()
            };
            gateway_slot = Some(make());
            make()
        })
        .await;
        let gateway = gateway_slot.unwrap();
        let route = gateway.new_route("Example Receiver");
        gateway.register(&route, RouteMode::Hosted, None).await.unwrap();

        let connection = integrations.put_connection(fixture_connection("room-X")).await.unwrap();
        let path = integrations.connection(&connection.id).await.unwrap().path;
        let authorization = integrations.authorization(Some(&connection.id)).await.unwrap();
        sqlx::query("UPDATE integration_connections SET mode='hosted' WHERE id=?")
            .bind(&connection.id)
            .execute(integrations.store.pool())
            .await
            .unwrap();
        sqlx::query("INSERT INTO integration_routes(connection_id,route_id) VALUES(?,?)")
            .bind(&connection.id)
            .bind(&route.id)
            .execute(integrations.store.pool())
            .await
            .unwrap();

        // 两种失败分别走到各自的错误和状态码。
        let mut headers = fixture_headers();
        for (marker, status) in [
            ("synthetic-undeclared", StatusCode::UNPROCESSABLE_ENTITY),
            ("synthetic-crash", StatusCode::SERVICE_UNAVAILABLE),
        ] {
            headers.insert("x-test-token", HeaderValue::from_static(marker));
            let error = integrations.receive(&path, &headers, b"{}", now_ms(), Some(&authorization)).await.unwrap_err();
            assert_eq!(error.status(), status);
            assert_eq!(matches!(error, HookError::PluginFailed), marker == "synthetic-crash");
        }
        let stored: i64 = sqlx::query_scalar("SELECT count(*) FROM integration_seen")
            .fetch_one(integrations.store.pool())
            .await
            .unwrap();
        assert_eq!(stored, 0);

        let owner = gateway.owner(&route, RouteMode::Hosted).await.unwrap();
        let offer = offer_for(&receiver_url);
        let item = |marker: &str| {
            let mut item = seal(&route, &owner, &path, &authorization, now_ms(), "application/json");
            let secret = crypto_box::SecretKey::from(route.decryption_key);
            let clear = secret.unseal(&item.delivery.ciphertext.0).unwrap();
            let mut delivery: HostedDelivery = rmp_serde::from_slice(&clear).unwrap();
            delivery.headers.push(("x-test-token".into(), ByteString(marker.as_bytes().to_vec())));
            let clear = rmp_serde::to_vec_named(&delivery).unwrap();
            item.delivery.ciphertext = ByteString(secret.public_key().seal(&mut OsRng, &clear).unwrap());
            item
        };
        let receipts = || std::mem::take(&mut receiver.lock().unwrap().receipts);
        let queue = |items: Vec<ClaimedDelivery>| {
            let ids: Vec<_> = items.iter().map(|item| item.delivery.id.clone()).collect();
            receiver.lock().unwrap().queue.extend(items);
            ids
        };

        let ids = queue(vec![item("synthetic-undeclared"), item("synthetic")]);
        gateway.poll_route(&route, &offer, &integrations).await.unwrap();
        assert_eq!(receipts(), [(ids[0].clone(), "quarantine".into()), (ids[1].clone(), "ack".into())]);

        // 插件调用失败先留在队首。
        let ids = queue(vec![item("synthetic-crash"), item("synthetic-secondary")]);
        assert!(gateway.poll_route(&route, &offer, &integrations).await.is_err());
        assert!(receipts().is_empty());
        // 补上此前跨过时限的失败，下一次轮询达到阈值。
        let earlier = Instant::now() - CALL_FAILURE_SPAN;
        {
            let mut failures = gateway.failures.lock().unwrap();
            failures.clear(&route.id);
            for _ in 1..CALL_FAILURES_MIN {
                assert!(!failures.record(&route.id, &ids[0], earlier));
            }
        }
        gateway.poll_route(&route, &offer, &integrations).await.unwrap();
        assert_eq!(receipts(), [(ids[0].clone(), "quarantine".into()), (ids[1].clone(), "ack".into())]);
        hub.shutdown().await;
    }

    #[test]
    fn ticket_deadline_follows_the_node_clock_not_the_hub_clock() {
        let now = Instant::now();
        let ticket = |expires_in_ms| RouteTicket { bearer: random_hex::<32>(), expires_in_ms };
        // 本机墙钟远远落后或超前时，新票据都可用。
        for local_ms in [1_000, 4_000_000_000_000] {
            let cached = CachedTicket::issued(ticket(90_000), now, local_ms).unwrap();
            assert!(cached.usable(now, local_ms + TICKET_MARGIN_MS));
            assert!(!cached.usable(now + TICKET_RENEW, local_ms + TICKET_MARGIN_MS));
            // 单调时钟因睡眠停走时，墙钟截止时间仍然生效。
            assert!(!cached.usable(now, local_ms + 90_000));
        }
        assert!(CachedTicket::issued(ticket(TICKET_MARGIN_MS), now, 1_000).is_none());
        assert_eq!(CachedTicket::issued(ticket(u64::MAX), now, 1_000).unwrap().expires_at_ms, 91_000);
    }
}
