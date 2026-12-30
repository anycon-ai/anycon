//! 节点登记 Webhook 入口，账号紧急关停，以及独立接收服务查询活动入口。

use std::sync::Arc;

use anycon_protocol::webhook::{
    valid_hex, valid_id, RouteAccess, RouteAccessResult, RouteEntry, RouteMode, RouteOwner, RouteRegistration,
    RouteRevocation, RouteRevocationProof, RouteTicket, RouteTicketRequest,
};
use anycon_protocol::DeviceKind;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::Json;
use sha2::{Digest, Sha256};

use crate::app::AppState;
use crate::error::{ApiError, ApiResult};
use crate::store::NewWebhookTicket;
use crate::util::{ct_eq, new_secret, now_ms};

use super::json::ApiJson;
use super::session::{bearer_token, AccountReader, Authed, Client, DeviceBearer};

const TICKET_LIFETIME_MS: u64 = 90_000;

fn assigned_hostname(state: &AppState, hostname: Option<&str>, node: &str) -> bool {
    hostname
        .and_then(|hostname| state.config.webhook_passthrough_nodes.get(hostname))
        .is_some_and(|owner| owner == node)
}

pub(super) async fn register(
    State(state): State<Arc<AppState>>,
    caller: DeviceBearer,
    ApiJson(reg): ApiJson<RouteRegistration>,
) -> ApiResult<StatusCode> {
    if state.config.webhook_service_token.is_none() {
        return Err(ApiError::not_found());
    }
    if caller.device.kind != DeviceKind::Daemon {
        return Err(ApiError::forbidden());
    }
    let hostname_valid = match reg.mode {
        RouteMode::Hosted => reg.hostname.is_none(),
        RouteMode::Passthrough => assigned_hostname(&state, reg.hostname.as_deref(), &caller.device.id),
    };
    if !valid_id(&reg.id) || !valid_hex(&reg.bearer_hash, 64) || !hostname_valid {
        return Err(ApiError::bad_request("invalid webhook route registration"));
    }
    if !state.store.register_webhook_route(&caller.device.account_id, &caller.device.id, &reg, now_ms()).await? {
        return Err(ApiError::new(StatusCode::CONFLICT, "webhook_route_unavailable", "webhook route unavailable"));
    }
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn list(
    State(state): State<Arc<AppState>>,
    caller: AccountReader,
    Query(query): Query<anycon_protocol::webhook::RouteListQuery>,
) -> ApiResult<Json<Vec<RouteEntry>>> {
    if query.after.as_deref().is_some_and(|after| !valid_id(after)) {
        return Err(ApiError::bad_request("invalid webhook route cursor"));
    }
    Ok(Json(state.store.list_webhook_routes(&caller.account_id, query.after.as_deref().unwrap_or_default()).await?))
}

pub(super) async fn revoke_node(
    State(state): State<Arc<AppState>>,
    caller: DeviceBearer,
    Path(route): Path<String>,
) -> ApiResult<Json<RouteRevocation>> {
    if caller.device.kind != DeviceKind::Daemon {
        return Err(ApiError::forbidden());
    }
    if !valid_id(&route) {
        return Err(ApiError::not_found());
    }
    let was_registered =
        state.store.revoke_webhook_route(&caller.device.account_id, Some(&caller.device.id), &route, now_ms()).await?;
    Ok(Json(RouteRevocation { route_id: route, was_registered }))
}

pub(super) async fn own(
    State(state): State<Arc<AppState>>,
    caller: DeviceBearer,
    Path(id): Path<String>,
) -> ApiResult<Json<RouteOwner>> {
    if caller.device.kind != DeviceKind::Daemon || !valid_id(&id) {
        return Err(ApiError::not_found());
    }
    let owner = state
        .store
        .authorize_webhook_route(&id, None)
        .await?
        .filter(|owner| {
            owner.account_id == caller.device.account_id && owner.node_id == caller.device.id && !owner.suspended
        })
        .ok_or_else(ApiError::not_found)?;
    Ok(Json(owner))
}

pub(super) async fn revoke_account(
    State(state): State<Arc<AppState>>,
    caller: Authed,
    Path(route): Path<String>,
) -> ApiResult<StatusCode> {
    revoke(&state, &caller.account.id, None, &route).await
}

async fn revoke(state: &AppState, account: &str, node: Option<&str>, route: &str) -> ApiResult<StatusCode> {
    if !valid_id(route) || !state.store.revoke_webhook_route(account, node, route, now_ms()).await? {
        return Err(ApiError::not_found());
    }
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn access(
    State(state): State<Arc<AppState>>,
    Path(route): Path<String>,
    headers: HeaderMap,
    ApiJson(req): ApiJson<RouteAccess>,
) -> ApiResult<Json<RouteAccessResult>> {
    let expected = state.config.webhook_service_token.as_deref().ok_or_else(ApiError::unauthorized)?;
    if !bearer_token(&headers)?.is_some_and(|token| ct_eq(token, expected)) {
        return Err(ApiError::unauthorized());
    }
    if !valid_id(&route) || req.bearer.as_deref().is_some_and(|bearer| !valid_hex(bearer, 64)) {
        return Err(ApiError::not_found());
    }
    let hash = req.bearer.map(|bearer| hex::encode(Sha256::digest(bearer.as_bytes())));
    let Some(owner) = state.store.authorize_webhook_route(&route, hash.as_deref()).await? else {
        return Ok(Json(RouteAccessResult::Gone { route_id: route }));
    };
    if owner.mode == RouteMode::Passthrough && !assigned_hostname(&state, owner.hostname.as_deref(), &owner.node_id) {
        return Err(ApiError::unauthorized());
    }
    Ok(Json(RouteAccessResult::Active { owner }))
}

pub(super) async fn ticket(
    State(state): State<Arc<AppState>>,
    caller: DeviceBearer,
    Path(route): Path<String>,
    ApiJson(req): ApiJson<RouteTicketRequest>,
) -> ApiResult<Json<RouteTicket>> {
    if state.config.webhook_service_token.is_none()
        || caller.device.kind != DeviceKind::Daemon
        || !valid_id(&route)
        || !valid_hex(&req.proof, 64)
    {
        return Err(ApiError::not_found());
    }
    if let Err(wait) = state.account_limits.webhook_ticket.check(&caller.device.id) {
        return Err(ApiError::rate_limited(wait));
    }
    let bearer = new_secret();
    let expires_at_ms = now_ms() + TICKET_LIFETIME_MS;
    let issued = state
        .store
        .issue_webhook_ticket(NewWebhookTicket {
            account: &caller.device.account_id,
            node: &caller.device.id,
            route: &route,
            proof_hash: &hex::encode(Sha256::digest(req.proof.as_bytes())),
            ticket_hash: &hex::encode(Sha256::digest(bearer.as_bytes())),
            expires_at_ms,
        })
        .await?;
    if !issued {
        return Err(ApiError::not_found());
    }
    Ok(Json(RouteTicket { bearer, expires_in_ms: TICKET_LIFETIME_MS }))
}

pub(super) async fn confirm_revocation(
    State(state): State<Arc<AppState>>,
    Path(route): Path<String>,
    client: Client,
    ApiJson(req): ApiJson<RouteRevocationProof>,
) -> ApiResult<Json<RouteRevocation>> {
    if let Err(wait) = state.limits.webhook_revocation.check(client.ctx.ip) {
        return Err(ApiError::rate_limited(wait));
    }
    if !valid_id(&route) || !valid_id(&req.node_id) || !valid_hex(&req.proof, 64) {
        return Err(ApiError::not_found());
    }
    let hash = hex::encode(Sha256::digest(req.proof.as_bytes()));
    if !state.store.confirm_webhook_revocation(&route, &req.node_id, &hash).await? {
        return Err(ApiError::not_found());
    }
    Ok(Json(RouteRevocation { route_id: route, was_registered: true }))
}
