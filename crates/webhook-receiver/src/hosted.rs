//! 独立 HTTPS 回调处理，以及用路由专用凭据登记、领取和确认密文。

use std::sync::Arc;
use std::time::Duration;

use anycon_integration_platforms::{verify_webhook, PlatformError, Verification};
use anycon_protocol::webhook::{
    valid_hex, valid_id, ByteString, DeliveryClaim, DeliveryReceipt, HostedAuthorization, HostedDelivery, HostedOffer,
    HostedRegistration, HostedStatus, RouteMode, RouteOwner, SealedDelivery, MAX_BODY_BYTES, MAX_HEADER_BYTES,
};
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Path, Request, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use crypto_box::PublicKey;
use futures::stream::{self, StreamExt};

use crate::queue::Route;
use crate::{now_ms, random_id, ApiError, App, Hosted};

const REQUEST_TIMEOUT: Duration = Duration::from_secs(8);
const MSGPACK: &str = "application/msgpack";

pub(crate) fn router(app: Arc<App>) -> Router {
    Router::new()
        .route("/v1/offer", get(offer))
        .route("/v1/passthrough", get(crate::passthrough::offer))
        .route("/v1/passthrough/{id}", get(crate::passthrough::upgrade))
        .route("/v1/routes/{id}", put(register))
        .route("/v1/routes/{id}/authorization", put(update_authorization))
        .route("/v1/routes/{id}/drain", post(drain))
        .route("/v1/routes/{id}/next", post(next))
        .route("/v1/routes/{id}/status", get(status))
        .route("/v1/routes/{id}/deliveries/{delivery}/ack", post(ack))
        .route("/v1/routes/{id}/deliveries/{delivery}/quarantine", post(quarantine))
        .route("/hooks/v1/{path}", post(ingest))
        .layer(DefaultBodyLimit::max(MAX_BODY_BYTES))
        .layer(middleware::from_fn_with_state(Arc::clone(&app), bounded))
        .with_state(app)
}

async fn bounded(State(app): State<Arc<App>>, req: Request, next: Next) -> Response {
    let Some(authority) = req.headers().get(header::HOST).and_then(|host| host.to_str().ok()) else {
        return ApiError::NotFound.into_response();
    };
    if !authority.eq_ignore_ascii_case(&app.authority) {
        return ApiError::NotFound.into_response();
    }
    let header_bytes: usize =
        req.headers().iter().map(|(name, value)| name.as_str().len() + value.as_bytes().len() + 4).sum();
    if header_bytes > MAX_HEADER_BYTES || req.uri().query().is_some() || req.uri().path().len() > 256 {
        return StatusCode::REQUEST_HEADER_FIELDS_TOO_LARGE.into_response();
    }
    let Ok(_permit) = app.http.try_acquire() else { return StatusCode::TOO_MANY_REQUESTS.into_response() };
    match tokio::time::timeout(REQUEST_TIMEOUT, next.run(req)).await {
        Ok(mut response) => {
            response.headers_mut().insert(header::CACHE_CONTROL, header::HeaderValue::from_static("no-store"));
            response
        }
        Err(_) => ApiError::Unavailable.into_response(),
    }
}

pub(crate) fn bearer(headers: &HeaderMap) -> Result<&str, ApiError> {
    let mut headers = headers.get_all(header::AUTHORIZATION).iter();
    let token = headers
        .next()
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .filter(|value| valid_hex(value, 64))
        .ok_or(ApiError::Denied)?;
    if headers.next().is_some() {
        return Err(ApiError::Denied);
    }
    Ok(token)
}

fn hosted(app: &App) -> Result<&Hosted, ApiError> {
    app.hosted.as_ref().ok_or(ApiError::NotFound)
}

async fn offer(State(app): State<Arc<App>>) -> Result<Json<HostedOffer>, ApiError> {
    Ok(Json(hosted(&app)?.offer.clone()))
}

fn valid_path(path: &str) -> bool {
    (32..=128).contains(&path.len()) && path.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

async fn authorize(app: &App, id: &str, headers: &HeaderMap) -> Result<RouteOwner, ApiError> {
    if !valid_id(id) {
        return Err(ApiError::NotFound);
    }
    app.hub.require(id, RouteMode::Hosted, Some(bearer(headers)?)).await
}

async fn current<'a>(app: &'a App, id: &str, headers: &HeaderMap) -> Result<(&'a Hosted, Route), ApiError> {
    let service = hosted(app)?;
    let owner = authorize(app, id, headers).await?;
    let route = service.queue.by_id(id, &owner).await?;
    if !service.offer.agrees_with(&route.registration.enrollment.offer, &route.registration.enrollment.verifier) {
        return Err(ApiError::Conflict);
    }
    Ok((service, route))
}

async fn register(
    State(app): State<Arc<App>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<StatusCode, ApiError> {
    let service = hosted(&app)?;
    let owner = authorize(&app, &id, &headers).await?;
    if body.len() > 8 * 1024 {
        return Err(ApiError::Format);
    }
    let registration: HostedRegistration = serde_json::from_slice(&body).map_err(|_| ApiError::Format)?;
    let enrollment = &registration.enrollment;
    if !service.offer.agrees_with(&enrollment.offer, &enrollment.verifier) {
        return Err(ApiError::Conflict);
    }
    let verifier =
        service.offer.verifiers.iter().find(|entry| entry.id == enrollment.verifier).ok_or(ApiError::Format)?;
    if !valid_path(&enrollment.path)
        || !valid_id(&enrollment.authorization)
        || enrollment.secrets.len() != verifier.secrets.len()
        || !verifier.secrets.iter().all(|key| {
            enrollment.secrets.get(key).is_some_and(|secret| {
                !secret.is_empty() && secret.len() <= 256 && !secret.chars().any(char::is_control)
            })
        })
        || registration.encryption_key == [0; 32]
    {
        return Err(ApiError::Format);
    }
    service.queue.register(&id, &owner, &registration).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn update_authorization(
    State(app): State<Arc<App>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<StatusCode, ApiError> {
    let service = hosted(&app)?;
    let owner = authorize(&app, &id, &headers).await?;
    let route = service.queue.by_id(&id, &owner).await?;
    if !service.offer.agrees_with(&route.registration.enrollment.offer, &route.registration.enrollment.verifier) {
        return Err(ApiError::Conflict);
    }
    if body.len() > 256 {
        return Err(ApiError::Format);
    }
    let update: HostedAuthorization = serde_json::from_slice(&body).map_err(|_| ApiError::Format)?;
    if !valid_id(&update.authorization) {
        return Err(ApiError::Format);
    }
    service.queue.update_authorization(&id, &owner, update).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn ingest(
    State(app): State<Arc<App>>,
    Path(path): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, ApiError> {
    let service = hosted(&app)?;
    if !valid_path(&path) {
        return Err(ApiError::NotFound);
    }
    let received_at_ms = now_ms();
    let route = service.queue.by_path(&path).await?;
    if route.draining {
        return Err(ApiError::NotFound);
    }
    let enrollment = &route.registration.enrollment;
    if !service.offer.agrees_with(&enrollment.offer, &enrollment.verifier) {
        return Err(ApiError::Conflict);
    }
    let outcome = verify_webhook(&enrollment.verifier, &enrollment.secrets, &headers, &body, received_at_ms).map_err(
        |error| match error {
            PlatformError::Authentication => ApiError::Denied,
            PlatformError::Unsupported | PlatformError::Format => ApiError::Format,
        },
    )?;
    let owner = app.hub.require(&route.id, RouteMode::Hosted, None).await?;
    if !route.matches(&owner) {
        return Err(ApiError::NotFound);
    }
    match outcome {
        Verification::Ignore => return Ok(StatusCode::OK.into_response()),
        Verification::Challenge(challenge) => {
            return Ok(Json(serde_json::json!({ "challenge": challenge })).into_response())
        }
        Verification::Event => {}
    }
    let event_digest = service.queue.delivery_digest(&route.id, &body);
    let expires_at_ms = received_at_ms + enrollment.offer.retention_ms;
    let id = random_id();
    let delivery = HostedDelivery {
        id: id.clone(),
        route_id: route.id.clone(),
        account_id: owner.account_id,
        node_id: owner.node_id,
        path,
        authorization: enrollment.authorization.clone(),
        received_at_ms,
        expires_at_ms,
        headers: allowed_headers(&headers),
        body: ByteString(body.to_vec()),
    };
    let clear = rmp_serde::to_vec_named(&delivery).map_err(ApiError::internal)?;
    let ciphertext = PublicKey::from(route.registration.encryption_key)
        .seal(&mut rand::rngs::OsRng, &clear)
        .map_err(ApiError::internal)?;
    service
        .queue
        .enqueue(
            &route,
            SealedDelivery { id, expires_at_ms, ciphertext: ByteString(ciphertext) },
            received_at_ms,
            &event_digest,
        )
        .await?;
    Ok(StatusCode::OK.into_response())
}

fn allowed_headers(headers: &HeaderMap) -> Vec<(String, ByteString)> {
    headers
        .iter()
        .filter(|(name, _)| {
            matches!(
                name.as_str(),
                "content-type"
                    | "x-hub-signature-256"
                    | "x-github-event"
                    | "x-github-delivery"
                    | "x-lark-signature"
                    | "x-lark-request-timestamp"
                    | "x-lark-request-nonce"
                    | "x-telegram-bot-api-secret-token"
            )
        })
        .map(|(name, value)| (name.to_string(), ByteString(value.as_bytes().to_vec())))
        .collect()
}

async fn next(
    State(app): State<Arc<App>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, ApiError> {
    let (service, route) = current(&app, &id, &headers).await?;
    if body.len() > 256 {
        return Err(ApiError::Format);
    }
    let claim: DeliveryClaim = serde_json::from_slice(&body).map_err(|_| ApiError::Format)?;
    if !valid_id(&claim.claimant) {
        return Err(ApiError::Format);
    }
    let Some(item) = service.queue.next(&route, &claim.claimant, now_ms()).await? else {
        return Ok(StatusCode::NO_CONTENT.into_response());
    };
    let bytes = rmp_serde::to_vec_named(&item).map_err(ApiError::internal)?;
    Ok(([(header::CONTENT_TYPE, MSGPACK)], bytes).into_response())
}

async fn drain(
    State(app): State<Arc<App>>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    let (service, route) = current(&app, &id, &headers).await?;
    service.queue.drain(&route).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn status(
    State(app): State<Arc<App>>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<HostedStatus>, ApiError> {
    let (service, route) = current(&app, &id, &headers).await?;
    Ok(Json(service.queue.status(&route, now_ms()).await?))
}

async fn ack(
    State(app): State<Arc<App>>,
    Path((id, delivery)): Path<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<StatusCode, ApiError> {
    receipt(&app, &id, &delivery, &headers, &body, false).await
}

async fn quarantine(
    State(app): State<Arc<App>>,
    Path((id, delivery)): Path<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<StatusCode, ApiError> {
    receipt(&app, &id, &delivery, &headers, &body, true).await
}

async fn receipt(
    app: &App,
    id: &str,
    delivery: &str,
    headers: &HeaderMap,
    body: &[u8],
    quarantine: bool,
) -> Result<StatusCode, ApiError> {
    let (service, route) = current(app, id, headers).await?;
    if !valid_id(delivery) || body.len() > 256 {
        return Err(ApiError::Format);
    }
    let receipt: DeliveryReceipt = serde_json::from_slice(body).map_err(|_| ApiError::Format)?;
    if !valid_id(&receipt.lease) {
        return Err(ApiError::Format);
    }
    service.queue.ack(&route, delivery, &receipt.lease, now_ms(), quarantine).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub(crate) async fn maintain(app: Arc<App>) {
    let Some(service) = &app.hosted else { return };
    // hub 不可达时仍按接收服务自己的时钟清理过期条目。
    tokio::join!(
        async {
            loop {
                let _ = service.queue.expire(now_ms()).await;
                tokio::time::sleep(Duration::from_secs(15)).await;
            }
        },
        async {
            loop {
                purge_revoked(&app, service).await;
                tokio::time::sleep(Duration::from_secs(15)).await;
            }
        },
    );
}

pub(crate) async fn purge_revoked(app: &App, service: &Hosted) {
    if let Ok(routes) = service.queue.routes().await {
        stream::iter(routes)
            .for_each_concurrent(16, |(id, account, node)| async move {
                if let Ok(current) = app.hub.access(&id, None).await {
                    let owner_matches = current.is_some_and(|owner| {
                        owner.account_id == account && owner.node_id == node && owner.mode == RouteMode::Hosted
                    });
                    if !owner_matches {
                        let _ = service.queue.purge(&id, &account, &node).await;
                    }
                }
            })
            .await;
    }
}
