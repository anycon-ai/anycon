//! 浏览器登录会话：cookie 读写、会话查找、Axum 提取器。
//!
//! cookie 的值是 32 字节随机数的 hex（库里只存哈希）。
//! 属性：`HttpOnly; SameSite=Lax; Path=/`，**不设 Domain**；`Secure` 当 `ANYCON_PUBLIC_URL` 是 https（始终设），
//! 或者请求经由 https（可信代理转发的 `X-Forwarded-Proto: https`）。会话滑动续期。
//!
//! 名字跟着 `Secure` 走（ADR-66）：带 `Secure` 时叫 `__Host-anycon_session`，不带时叫 `anycon_session`。
//! 浏览器只接受安全来源、不带 `Domain`、`Path=/` 的 `__Host-` cookie，所以同一个可注册域名下的别的子域
//! （比如同站的预览页）种不出这个名字，没法用自己的会话顶掉 hub 的登录态。`ANYCON_PUBLIC_URL` 是 https 时
//! 只认带前缀的名字（[`own_cookie_value`]）。

use std::net::SocketAddr;
use std::sync::Arc;

use axum::extract::{ConnectInfo, FromRequestParts};
use axum::http::request::Parts;
use axum::http::{header, HeaderMap, HeaderValue};

use crate::accounts;
use crate::app::AppState;
use crate::clientip::{self, ClientCtx};
use crate::config::Config;
use crate::error::{ApiError, ApiResult};
use crate::store::{Account, Device, WebSession};
use crate::util::{clip, hash_token, ip_prefix, new_secret, now_ms};

/// 不带 `Secure` 时的名字（http：本机开发、局域网直连）。
pub const COOKIE_NAME: &str = "anycon_session";
/// 带 `Secure` 时的名字。
pub const HOST_COOKIE_NAME: &str = "__Host-anycon_session";

/// 从 `Cookie` 头里取指定名字的值。
pub fn cookie_value(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|kv| kv.trim().split_once('='))
        .find(|(k, _)| *k == name)
        .map(|(_, v)| v.trim().to_string())
}

/// 读 hub 自己种的 cookie：有两个名字，带 `Secure` 时种的 `host_name`（`__Host-` 前缀）和不带时种的 `plain_name`。
/// `ANYCON_PUBLIC_URL` 是 https 时只认 `host_name`：不带前缀的名字同站的子域也种得出来。
/// 是 http 时（没有 `Secure`，也就没有前缀可用）两个都认，带前缀的优先。空值当作没有。
pub fn own_cookie_value(config: &Config, headers: &HeaderMap, plain_name: &str, host_name: &str) -> Option<String> {
    let non_empty = |name: &str| cookie_value(headers, name).filter(|v| !v.is_empty());
    match non_empty(host_name) {
        Some(v) => Some(v),
        None if config.public_url.scheme() == "https" => None,
        None => non_empty(plain_name),
    }
}

/// 请求带的登录 cookie 的值（[`own_cookie_value`]）。
pub fn session_cookie_value(config: &Config, headers: &HeaderMap) -> Option<String> {
    own_cookie_value(config, headers, COOKIE_NAME, HOST_COOKIE_NAME)
}

pub fn set_cookie_header(value: &str, max_age_secs: u64, secure: bool) -> HeaderValue {
    let (name, secure) = if secure { (HOST_COOKIE_NAME, "; Secure") } else { (COOKIE_NAME, "") };
    HeaderValue::from_str(&format!("{name}={value}; Path=/; Max-Age={max_age_secs}; HttpOnly; SameSite=Lax{secure}"))
        .expect("cookie header is ascii")
}

pub fn clear_cookie_header(secure: bool) -> HeaderValue {
    set_cookie_header("", 0, secure)
}

/// 查 cookie 对应的会话（未过期），并按需滑动续期。返回的账号 `is_admin` 已经是有效值（[`accounts::is_effective_admin`]）。
/// 账号被停用时当作没有会话（停用时会话已经删了，这里兜住停用之前一刻建出来的会话，docs/spec/hub.md § 2.7）。
pub async fn lookup_session(state: &Arc<AppState>, headers: &HeaderMap) -> ApiResult<Option<(WebSession, Account)>> {
    let Some(raw) = session_cookie_value(&state.config, headers) else { return Ok(None) };
    if raw.len() > 256 {
        return Ok(None);
    }
    let now = now_ms();
    let Some((session, mut account)) = state.store.find_web_session(&hash_token(&raw), now).await? else {
        return Ok(None);
    };
    if state.registry.is_suspended(&account.id) {
        return Ok(None);
    }
    // 授权用的账号带的是**有效**管理员标记（库里的标记，或 multi 里邮箱在 ANYCON_ADMIN_EMAILS），不是裸的库字段。
    account.is_admin = accounts::is_effective_admin(&state.config, &account);
    // 每分钟至多写一次库。
    if now.saturating_sub(session.last_seen_ms) >= 60_000 {
        let expires = now + state.config.timing.session_ttl.as_millis() as u64;
        if let Err(e) = state.store.touch_web_session(&session.id, now, expires).await {
            tracing::warn!(error = %e, "failed to refresh web session");
        }
    }
    Ok(Some((session, account)))
}

/// WebSocket 升级用：请求带的登录 cookie 对应的账号（无效 / 没带都返回 `None`）。
pub async fn account_from_cookie(state: &Arc<AppState>, headers: &HeaderMap) -> Option<String> {
    match lookup_session(state, headers).await {
        Ok(found) => found.map(|(_, a)| a.id),
        Err(_) => None,
    }
}

/// 为账号创建浏览器会话，返回 `Set-Cookie` 头的值。所有登录途径都经过这里：账号被停用时不建会话，回
/// `403 account_suspended`（调用方先校验凭据，所以凭据不对的请求看不到账号状态）。
pub async fn start_session(state: &Arc<AppState>, account_id: &str, client: &Client) -> ApiResult<HeaderValue> {
    if state.registry.is_suspended(account_id) {
        return Err(ApiError::account_suspended());
    }
    let raw = new_secret();
    let now = now_ms();
    let ttl = state.config.timing.session_ttl;
    state
        .store
        .create_web_session(
            account_id,
            &hash_token(&raw),
            &clip(&client.user_agent, 300),
            &ip_prefix(client.ctx.ip),
            now,
            now + ttl.as_millis() as u64,
        )
        .await?;
    Ok(set_cookie_header(&raw, ttl.as_secs(), cookie_secure(state, client)))
}

/// cookie 要不要带 `Secure`：`ANYCON_PUBLIC_URL` 是 https 就一定要（反代不在信任列表里、`X-Forwarded-Proto`
/// 不被采信时也不例外）；否则看请求是否经由 https。
pub fn cookie_secure(state: &AppState, client: &Client) -> bool {
    state.config.public_url.scheme() == "https" || client.ctx.secure
}

/// 真实客户端 IP / 协议 / UA。
pub struct Client {
    pub ctx: ClientCtx,
    pub user_agent: String,
}

impl FromRequestParts<Arc<AppState>> for Client {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &Arc<AppState>) -> Result<Self, Self::Rejection> {
        let peer = parts
            .extensions
            .get::<ConnectInfo<SocketAddr>>()
            .map(|c| c.0)
            .unwrap_or_else(|| SocketAddr::from(([0, 0, 0, 0], 0)));
        let ctx = clientip::resolve(peer, &parts.headers, &state.config.trusted_proxies);
        let user_agent = parts.headers.get(header::USER_AGENT).and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
        Ok(Client { ctx, user_agent })
    }
}

/// 已登录账号（`401 unauthorized` 当 cookie 缺失 / 过期）。
pub struct Authed {
    pub account: Account,
    pub session: WebSession,
}

impl Authed {
    pub fn require_admin(&self) -> ApiResult<()> {
        if self.account.is_admin {
            Ok(())
        } else {
            Err(ApiError::forbidden())
        }
    }
}

impl FromRequestParts<Arc<AppState>> for Authed {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &Arc<AppState>) -> Result<Self, Self::Rejection> {
        match lookup_session(state, &parts.headers).await? {
            Some((session, account)) => Ok(Authed { account, session }),
            None => Err(ApiError::unauthorized()),
        }
    }
}

/// `Authorization: Bearer <token>` 里的 token。没有 `Authorization` 头返回 `Ok(None)`；有但不是 `Bearer`、或 token 为空 /
/// 过长是 `401 unauthorized`。
pub(super) fn bearer_token(headers: &HeaderMap) -> ApiResult<Option<&str>> {
    let Some(raw) = headers.get(header::AUTHORIZATION) else { return Ok(None) };
    raw.to_str()
        .ok()
        .and_then(|v| v.split_once(' '))
        .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("bearer"))
        .map(|(_, t)| t.trim())
        .filter(|t| !t.is_empty() && t.len() <= 256)
        .map(Some)
        .ok_or_else(ApiError::unauthorized)
}

/// 只读接口用的登录态：登录 cookie，或设备 token（`Authorization: Bearer <device token>`）。
///
/// 带了 `Authorization` 头就只看它（不回退到 cookie）：不是 `Bearer`、token 不存在、设备已吊销都是
/// `401 unauthorized`。设备 token 只能读（目前只有 `GET /api/devices`），写操作仍然要登录 cookie；
/// 例外是 `POST /api/preview/tokens`，它用 [`DeviceBearer`]。
/// CLI 已经是这个 hub 上的设备时用它列出账号里的节点，不必再登录一次（spec/cli.md § 3.3）。
pub struct AccountReader {
    pub account_id: String,
}

impl FromRequestParts<Arc<AppState>> for AccountReader {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &Arc<AppState>) -> Result<Self, Self::Rejection> {
        if let Some(token) = bearer_token(&parts.headers)? {
            return match state.store.find_device_by_token_hash(&hash_token(token), now_ms()).await? {
                Some(d) if d.revoked_at_ms.is_none() && state.registry.is_suspended(&d.account_id) => {
                    Err(ApiError::account_suspended())
                }
                Some(d) if d.revoked_at_ms.is_none() => Ok(AccountReader { account_id: d.account_id }),
                _ => Err(ApiError::unauthorized()),
            };
        }
        match lookup_session(state, &parts.headers).await? {
            Some((_, account)) => Ok(AccountReader { account_id: account.id }),
            None => Err(ApiError::unauthorized()),
        }
    }
}

/// 只认设备 token 的调用者（`Authorization: Bearer <device token>`）：不看 cookie，没有 `Authorization` 头、
/// 不是 `Bearer`、token 不存在、设备已吊销都是 `401 unauthorized`。`POST /api/preview/tokens` 用它
/// （docs/spec/hub.md § 13.3）：预览令牌由已配对的设备申请，浏览器的登录会话不行。
pub struct DeviceBearer {
    pub device: Device,
}

impl FromRequestParts<Arc<AppState>> for DeviceBearer {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &Arc<AppState>) -> Result<Self, Self::Rejection> {
        let token = bearer_token(&parts.headers)?.ok_or_else(ApiError::unauthorized)?;
        match state.store.find_device_by_token_hash(&hash_token(token), now_ms()).await? {
            Some(device) if device.revoked_at_ms.is_none() && state.registry.is_suspended(&device.account_id) => {
                Err(ApiError::account_suspended())
            }
            Some(device) if device.revoked_at_ms.is_none() => Ok(DeviceBearer { device }),
            _ => Err(ApiError::unauthorized()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_cookie_header() {
        let mut h = HeaderMap::new();
        h.insert(header::COOKIE, HeaderValue::from_static("a=1; anycon_session=abc123; b=2"));
        assert_eq!(cookie_value(&h, COOKIE_NAME).as_deref(), Some("abc123"));
        assert_eq!(cookie_value(&h, "a").as_deref(), Some("1"));
        assert!(cookie_value(&h, "zzz").is_none());
    }

    #[test]
    fn bearer_tokens_are_read_from_the_authorization_header_only() {
        let with = |v: &'static str| {
            let mut h = HeaderMap::new();
            h.insert(header::AUTHORIZATION, HeaderValue::from_static(v));
            h
        };
        assert_eq!(bearer_token(&HeaderMap::new()).unwrap(), None, "no header: the caller decides what that means");
        assert_eq!(bearer_token(&with("Bearer abc")).unwrap(), Some("abc"));
        assert_eq!(
            bearer_token(&with("bearer abc ")).unwrap(),
            Some("abc"),
            "scheme is case-insensitive, token trimmed"
        );
        // 有头但不是合格的 Bearer：401，不回退到别的认证方式
        for bad in ["Basic abc", "Bearer", "Bearer ", "abc", ""] {
            assert!(bearer_token(&with(bad)).is_err(), "{bad:?}");
        }
        let long = format!("Bearer {}", "a".repeat(257));
        let mut h = HeaderMap::new();
        h.insert(header::AUTHORIZATION, HeaderValue::from_str(&long).unwrap());
        assert!(bearer_token(&h).is_err(), "over-long tokens are not even looked up");
        // cookie 不是 Authorization
        let mut h = HeaderMap::new();
        h.insert(header::COOKIE, HeaderValue::from_static("anycon_session=abc"));
        assert_eq!(bearer_token(&h).unwrap(), None);
    }

    #[test]
    fn cookie_attributes() {
        let plain = set_cookie_header("v", 100, false);
        assert_eq!(plain.to_str().unwrap(), "anycon_session=v; Path=/; Max-Age=100; HttpOnly; SameSite=Lax");
        // 带 Secure 时名字有 `__Host-` 前缀；前缀要求的三样都在：Secure、Path=/、没有 Domain
        let secure = set_cookie_header("v", 100, true);
        assert_eq!(
            secure.to_str().unwrap(),
            "__Host-anycon_session=v; Path=/; Max-Age=100; HttpOnly; SameSite=Lax; Secure"
        );
        assert_eq!(
            clear_cookie_header(false).to_str().unwrap(),
            "anycon_session=; Path=/; Max-Age=0; HttpOnly; SameSite=Lax"
        );
        // 清的是同一个名字
        assert!(clear_cookie_header(true).to_str().unwrap().starts_with("__Host-anycon_session=; Path=/; Max-Age=0;"));
    }

    #[test]
    fn an_https_hub_only_reads_the_host_prefixed_cookie() {
        let headers = |cookie: &'static str| {
            let mut h = HeaderMap::new();
            h.insert(header::COOKIE, HeaderValue::from_static(cookie));
            h
        };
        let config = |url: &str| Config::new(url, std::path::Path::new("/nonexistent")).unwrap();
        let https = config("https://hub.example.com");
        let http = config("http://192.168.1.10:8900");

        // https：不带前缀的名字（同站的子域种得出来）不认，哪怕它排在前面
        assert_eq!(session_cookie_value(&https, &headers("anycon_session=tossed")), None);
        assert_eq!(
            session_cookie_value(&https, &headers("anycon_session=tossed; __Host-anycon_session=real")).as_deref(),
            Some("real")
        );
        assert_eq!(session_cookie_value(&https, &headers("__Host-anycon_session=")), None);
        assert_eq!(session_cookie_value(&https, &headers("other=1")), None);

        // http：没有 Secure 就没有前缀可用，认不带前缀的；两个都在时带前缀的优先（请求经 https 的反代进来时种的）
        assert_eq!(session_cookie_value(&http, &headers("anycon_session=lan")).as_deref(), Some("lan"));
        assert_eq!(
            session_cookie_value(&http, &headers("anycon_session=lan; __Host-anycon_session=tls")).as_deref(),
            Some("tls")
        );
        assert_eq!(
            session_cookie_value(&http, &headers("__Host-anycon_session=; anycon_session=lan")).as_deref(),
            Some("lan")
        );
        assert_eq!(session_cookie_value(&http, &headers("anycon_session=")), None);
    }
}
