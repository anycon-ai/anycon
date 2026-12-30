//! HTTP 表面：路由装配、健康检查、中间件（CSRF 头、安全头、请求日志）。
//!
//! 路由清单见 docs/spec/hub.md § 2。配了 `ANYCON_PREVIEW_URL` 时，预览域名上的请求在最外层由 [`preview`] 接走
//! （docs/spec/hub.md § 13.2），不经过下面的路由和安全头层。

pub mod accounts;
pub mod admin;
pub mod api;
mod assets;
pub mod auth;
pub mod console;
pub mod email;
pub mod json;
pub mod notifications;
pub mod oauth;
pub mod preview;
pub mod preview_api;
pub mod session;
mod webhook;

use std::sync::Arc;
use std::time::Instant;

use axum::extract::{DefaultBodyLimit, MatchedPath, Request, State};
use axum::http::{header, HeaderName, HeaderValue, Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, patch, post, put};
use axum::{Json, Router};
use serde_json::json;

use crate::app::AppState;
use crate::config::{Mode, PreviewUrl};
use crate::error::ApiError;
use crate::ws;

/// JSON API 的请求体上限。信封走 WebSocket，不受它约束。
const API_BODY_LIMIT: usize = 64 * 1024;

pub fn router(state: Arc<AppState>) -> Router {
    // 登录 token、邀请只有 `single` 有：`multi` 里这些路径不挂，落到各自 fallback 的 `404 not_found`
    // （不论有没有登录，也和「根本没有这个功能」一样，不泄露任何东西）。
    let single = state.config.mode == Mode::Single;
    let mut api = Router::new()
        .route("/config", get(api::config))
        .route("/me", get(api::me).patch(api::patch_me).delete(accounts::delete_me))
        .route("/me/email", post(email::bind_send).delete(email::unbind))
        .route("/me/email/verify", post(email::bind_verify))
        .route("/me/identities", get(oauth::list_identities))
        .route("/me/identities/{provider}", delete(oauth::delete_identity))
        .route("/me/notifications", get(notifications::get_prefs).put(notifications::put_prefs))
        .route("/push/subscriptions", get(notifications::list_subscriptions).post(notifications::create_subscription))
        .route("/push/subscriptions/{id}", delete(notifications::delete_subscription))
        .route("/push/test", post(notifications::test_push))
        .route("/me/sessions", get(api::list_sessions))
        .route("/me/sessions/{id}", delete(api::delete_session))
        .route("/quota", get(accounts::get_quota))
        .route("/devices", get(api::list_devices))
        .route("/devices/{id}", patch(api::patch_device).delete(api::delete_device))
        .route("/preview/tokens", post(preview_api::create_token))
        .route("/webhook/routes", get(webhook::list).post(webhook::register))
        .route("/webhook/routes/{id}", get(webhook::own).delete(webhook::revoke_node))
        .route("/webhook/routes/{id}/account", delete(webhook::revoke_account))
        .route("/webhook/routes/{id}/access", post(webhook::access))
        .route("/webhook/routes/{id}/ticket", post(webhook::ticket))
        .route("/webhook/routes/{id}/revocation", post(webhook::confirm_revocation))
        .route("/admin/status", get(console::admin_status))
        .route("/admin/series", get(console::admin_series))
        .route("/admin/lookup", get(console::admin_lookup))
        .route("/admin/accounts", get(console::admin_accounts))
        .route("/admin/accounts/{id}", get(admin::account_detail).delete(accounts::admin_delete_account))
        .route("/admin/accounts/{id}/admin", post(accounts::admin_grant).delete(accounts::admin_revoke))
        .route("/admin/accounts/{id}/suspend", post(admin::suspend).delete(admin::unsuspend))
        .route("/admin/accounts/{id}/quota", put(admin::put_quota).delete(admin::delete_quota))
        .route("/admin/accounts/{id}/sessions", delete(admin::revoke_sessions))
        .route("/admin/accounts/{id}/devices/{device_id}", delete(admin::revoke_device))
        .route("/admin/audit", get(console::admin_audit));
    if single {
        api = api
            .route("/me/tokens", get(api::list_tokens).post(api::create_token))
            .route("/me/tokens/{id}", delete(api::delete_token))
            .route("/invites", get(api::list_invites).post(api::create_invite))
            .route("/invites/{id}", delete(api::delete_invite));
    }
    let api = api
        .fallback(|| async { ApiError::not_found() })
        .layer(middleware::from_fn(csrf))
        .layer(DefaultBodyLimit::max(API_BODY_LIMIT));

    let mut auth = Router::new()
        .route("/logout", post(auth::logout))
        .route("/email/send", post(email::login_send))
        .route("/email/verify", post(email::login_verify))
        .route("/oauth/{provider}/start", get(oauth::start))
        .route("/callback/{provider}", get(oauth::callback));
    if single {
        auth = auth.route("/token", post(auth::login_token)).route("/invite", post(auth::login_invite));
    }
    let auth = auth
        .fallback(|| async { ApiError::not_found() })
        .layer(middleware::from_fn(csrf))
        .layer(DefaultBodyLimit::max(API_BODY_LIMIT));

    let csp = HeaderValue::from_str(&content_security_policy(state.config.preview.as_ref())).expect("CSP is ascii");
    let router = Router::new()
        .route("/healthz", get(healthz))
        .route("/readyz", get(readyz))
        .route("/metrics", get(console::metrics))
        .route("/v1/ws", get(ws::ws_upgrade))
        .route("/capture", get(assets::serve).post(capture_redirect))
        .nest("/api", api)
        .nest("/auth", auth)
        .fallback(assets::serve)
        .layer(middleware::from_fn_with_state(csp, security_headers))
        .layer(middleware::from_fn(log_requests));
    // 配了预览：预览域名上的请求在最外层按 `Host` 分流，绕开上面的安全头层（预览页要能被 Web UI 嵌入）。
    let router = match preview::PreviewSurface::new(&state) {
        Some(surface) => router.layer(middleware::from_fn_with_state(surface, preview::dispatch)),
        None => router,
    };
    router.with_state(state)
}

/// 写操作（POST / PUT / PATCH / DELETE）必须带 `X-Anycon: 1`。
/// 自定义头无法被跨站表单 / 简单请求带上，配合 `SameSite=Lax` cookie 挡 CSRF；hub 不开 CORS。
async fn csrf(req: Request, next: Next) -> Response {
    let safe = matches!(*req.method(), Method::GET | Method::HEAD | Method::OPTIONS);
    if !safe && req.headers().get("x-anycon").and_then(|v| v.to_str().ok()) != Some("1") {
        return ApiError::csrf().into_response();
    }
    next.run(req).await
}

/// 嵌入的 Web UI（HTML 响应）的内容安全策略。
///
/// - `script-src 'self' 'wasm-unsafe-eval'`：只允许同源脚本，加上 Noise 的 wasm 需要的编译权限；
///   **没有** `unsafe-inline`——`index.html` 里不能有内联脚本（主题脚本已外置成文件）；
/// - `connect-src`：允许访问 hub 同源，以及本地直连所需的 10 个回环 WebSocket 源（ADR-80）；
/// - `img-src 'self' data: blob:`：没有 `https:`，远程图片（Markdown 里的外泄通道）加载不出来；
/// - `style-src 'self' 'unsafe-inline'`：样式允许内联（组件库 / 动态样式需要），脚本不行；
/// - `frame-ancestors 'none'` 替代 `X-Frame-Options`，`base-uri` / `form-action` 收紧到同源。
pub const CONTENT_SECURITY_POLICY: &str = "default-src 'self'; script-src 'self' 'wasm-unsafe-eval'; \
connect-src 'self' ws://127.0.0.1:18900 ws://127.0.0.1:18901 ws://127.0.0.1:18902 ws://127.0.0.1:18903 \
ws://127.0.0.1:18904 ws://127.0.0.1:18905 ws://127.0.0.1:18906 ws://127.0.0.1:18907 ws://127.0.0.1:18908 \
ws://127.0.0.1:18909; img-src 'self' data: blob:; style-src 'self' 'unsafe-inline'; font-src 'self' data:; \
worker-src 'self'; manifest-src 'self'; frame-ancestors 'none'; base-uri 'self'; form-action 'self'";

/// 嵌入的 Web UI 的 CSP。配了预览（`ANYCON_PREVIEW_URL`）时在 `frame-ancestors` 前面加一段
/// `frame-src <预览 scheme>://*.<预览域名>[:端口];`，Web UI 才能用 iframe 内嵌预览（docs/spec/hub.md § 2.1）；
/// 没配时就是 [`CONTENT_SECURITY_POLICY`]，一个字符都不变。
pub fn content_security_policy(preview: Option<&PreviewUrl>) -> String {
    match preview {
        None => CONTENT_SECURITY_POLICY.to_string(),
        Some(p) => CONTENT_SECURITY_POLICY.replacen(
            "frame-ancestors",
            &format!("frame-src {}; frame-ancestors", p.frame_src()),
            1,
        ),
    }
}

/// 所有响应加基础安全头；HTML 响应（嵌入的 Web UI，含 SPA 回退）另外加 CSP 和 COOP。
async fn security_headers(State(csp): State<HeaderValue>, req: Request, next: Next) -> Response {
    // 304 没有 Content-Type：按路径判断是不是在重新验证一个 HTML 页面（`/`、SPA 路由、`*.html`）。
    let last_segment = req.uri().path().rsplit('/').next().unwrap_or("").to_string();
    let html_path = !last_segment.contains('.') || last_segment.ends_with(".html");
    let mut res = next.run(req).await;
    let is_html = res
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.trim_start().to_ascii_lowercase().starts_with("text/html"))
        || (res.status() == StatusCode::NOT_MODIFIED && html_path);
    let h = res.headers_mut();
    for (name, value) in
        [("x-content-type-options", "nosniff"), ("referrer-policy", "no-referrer"), ("x-frame-options", "DENY")]
    {
        h.entry(HeaderName::from_static(name)).or_insert(HeaderValue::from_static(value));
    }
    if is_html {
        h.insert(header::CONTENT_SECURITY_POLICY, csp);
        h.insert(HeaderName::from_static("cross-origin-opener-policy"), HeaderValue::from_static("same-origin"));
    }
    res
}

/// 请求日志：方法、**路由模板**、状态码、耗时。不记实际 URI（邀请码等在路径里）、不记头、不记 body。
async fn log_requests(req: Request, next: Next) -> Response {
    let method = req.method().clone();
    let route =
        req.extensions().get::<MatchedPath>().map(|m| m.as_str().to_string()).unwrap_or_else(|| "(static)".to_string());
    let start = Instant::now();
    let res = next.run(req).await;
    let status = res.status().as_u16();
    let elapsed_ms = start.elapsed().as_millis() as u64;
    if route.starts_with("/api") || route.starts_with("/auth") {
        tracing::info!(%method, route = %route, status, elapsed_ms, "http");
    } else {
        tracing::debug!(%method, route = %route, status, elapsed_ms, "http");
    }
    res
}

/// `POST /capture` 丢弃请求体时最多读这么多字节（1 MiB）；再多就不读了，直接回答。
const CAPTURE_DRAIN_CAP: usize = 1024 * 1024;
/// 丢弃请求体的总时限：对端发得太慢就不等了。
const CAPTURE_DRAIN_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

/// Web UI 的「分享到 anycon」（PWA `share_target`，`POST /capture`，multipart）：有这个处理的 service worker 接管时它自己拦下这个 POST，
/// 请求到不了这里。没有这个处理的 service worker 接管时（还没有已激活的、升级后旧版本仍在管、service worker 不可用）这一次 POST 会发到 hub：
/// 回 `303 See Other` 到 `/capture`。
///
/// 请求体的字节会经过 hub 进程（在它前面还经过终止 TLS 的反代），hub **不解析、不存、不进日志地把它丢掉**：这里只按帧读出来、立刻丢弃，
/// 不缓冲、不解析（没有 `Multipart` / `Bytes` / `String` 这类提取器，也不受 `DefaultBodyLimit` 管），最多读 `CAPTURE_DRAIN_CAP`，读完（或到上限、
/// 超时、出错）再回 303。为什么要读：回应之后 hyper 会自己丢弃很小的、没读的请求体，大一点的它就直接关连接，对端还在发的时候连接被关，
/// 有的平台上（Windows）客户端会丢掉已经收到的响应、只看到连接中止——浏览器分享一大段文字时就看不到重定向。读掉 1 MiB 以内的就不会这样；
/// 超过上限的我们不再读就回答，对端可能看到连接中止，这是接受的（分享的内容这一次本来就丢了）。日志里（`log_requests`）只有方法、路由和状态码。
/// 不在 `/api` / `/auth` 下面，所以也不过 CSRF 头检查：跨站表单 POST 到这里只会得到一个重定向（docs/spec/hub.md § 2.1）。
async fn capture_redirect(body: axum::body::Body) -> Response {
    use http_body_util::BodyExt;
    let mut body = body;
    let drain = async {
        let mut seen = 0usize;
        while let Some(frame) = body.frame().await {
            match frame {
                Ok(f) => {
                    seen += f.data_ref().map_or(0, |d| d.len());
                    if seen > CAPTURE_DRAIN_CAP {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
    };
    let _ = tokio::time::timeout(CAPTURE_DRAIN_TIMEOUT, drain).await;
    let mut res = StatusCode::SEE_OTHER.into_response();
    res.headers_mut().insert(header::LOCATION, HeaderValue::from_static("/capture"));
    res
}

async fn healthz() -> Json<serde_json::Value> {
    Json(json!({ "status": "ok", "version": env!("CARGO_PKG_VERSION") }))
}

async fn readyz(State(state): State<Arc<AppState>>) -> Response {
    match state.store.ping().await {
        Ok(()) => Json(json!({ "status": "ready" })).into_response(),
        Err(e) => {
            tracing::warn!(error = %e, "readyz: database not available");
            (StatusCode::SERVICE_UNAVAILABLE, Json(json!({ "status": "unavailable" }))).into_response()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use anycon_protocol::DIRECT_PORTS;
    use axum::{body::Body, response::Html};
    use hyper::service::Service;
    use hyper_util::service::TowerToHyperService;

    #[tokio::test]
    async fn html_csp_connect_src_lists_only_self_and_direct_ports() {
        let preview = PreviewUrl { scheme: "https", domain: "preview-example.net".into(), port: None };
        let expected = std::iter::once("connect-src 'self'".to_owned())
            .chain(DIRECT_PORTS.map(|port| format!("ws://127.0.0.1:{port}")))
            .collect::<Vec<_>>()
            .join(" ");
        for preview in [None, Some(&preview)] {
            let csp = HeaderValue::from_str(&content_security_policy(preview)).unwrap();
            let router = Router::new()
                .route("/", get(|| async { Html("<html></html>") }))
                .layer(middleware::from_fn_with_state(csp, security_headers));
            let response = TowerToHyperService::new(router).call(Request::new(Body::empty())).await.unwrap();
            let csp = response.headers()[header::CONTENT_SECURITY_POLICY].to_str().unwrap();
            assert_eq!(
                csp.split("; ").filter(|directive| directive.starts_with("connect-src")).collect::<Vec<_>>(),
                [expected.as_str()]
            );
        }
    }

    #[test]
    fn csp_gets_a_frame_src_only_when_preview_is_configured() {
        assert_eq!(content_security_policy(None), CONTENT_SECURITY_POLICY);
        let p = PreviewUrl { scheme: "https", domain: "preview-example.net".into(), port: None };
        let csp = content_security_policy(Some(&p));
        assert!(
            csp.contains("manifest-src 'self'; frame-src https://*.preview-example.net; frame-ancestors 'none';"),
            "{csp}"
        );
        assert_eq!(csp.replace("frame-src https://*.preview-example.net; ", ""), CONTENT_SECURITY_POLICY);
        let p = PreviewUrl { scheme: "http", domain: "preview.localhost".into(), port: Some(8080) };
        assert!(
            content_security_policy(Some(&p)).contains("frame-src http://*.preview.localhost:8080; frame-ancestors")
        );
    }
}
