//! 管理员对单个账号的查看和处置（docs/spec/hub.md § 2.4，ADR-67）：
//!
//! - `GET /api/admin/accounts/:id`：账号详情（只读元数据：登录方式的种类、未吊销的设备、浏览器会话的个数、`multi` 的配额）；
//! - `POST` / `DELETE /api/admin/accounts/:id/suspend`：停用 / 恢复（过程在 [`crate::account_suspend`]）；
//! - `PUT` / `DELETE /api/admin/accounts/:id/quota`：单独配额（仅 `multi`）；
//! - `DELETE /api/admin/accounts/:id/sessions`：踢掉它的浏览器会话；
//! - `DELETE /api/admin/accounts/:id/devices/:device_id`：吊销它的一台设备。
//!
//! 详情里**没有** IP 前缀（设备的 `last_ip_prefix` 从不经接口返回）、浏览器会话的 UA，也没有任何会话内容（hub 本来就没有）。
//! 停用、踢会话、吊销设备不能对自己用（`400 cannot_modify_self`）；单独配额可以给自己设。

use std::sync::Arc;

use anycon_protocol::DeviceKind;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::{Deserialize, Serialize};

use crate::account_suspend::{self, NOTE_MAX_CHARS};
use crate::accounts;
use crate::app::AppState;
use crate::config::Mode;
use crate::error::{ApiError, ApiResult};
use crate::quota::{self, QuotaView};
use crate::store::{Account, NewAudit, QuotaOverride};
use crate::util::{ip_prefix, now_ms};

use super::accounts::cannot_modify_self;
use super::api::{admin_account_view, AdminAccountView};
use super::json::ApiJson;
use super::session::{Authed, Client};

/// 单独配额每一项的取值范围（docs/spec/hub.md § 2.4）：上限只防手误。
pub const QUOTA_RANGE: std::ops::RangeInclusive<u32> = 1..=10_000;

fn target_is_admin() -> ApiError {
    ApiError::new(
        StatusCode::CONFLICT,
        "target_is_admin",
        "admins cannot be suspended; revoke the admin role first (or remove the email from ANYCON_ADMIN_EMAILS)",
    )
}

/// 管理员 + 目标账号存在。
async fn target(state: &AppState, auth: &Authed, id: &str) -> ApiResult<Account> {
    auth.require_admin()?;
    state.store.get_account(id).await?.ok_or_else(ApiError::not_found)
}

/// 带停用信息的账号行（详情和停用接口的响应）。
async fn account_row(state: &AppState, account: Account) -> ApiResult<AdminAccountView> {
    let suspension = state.store.get_suspension(&account.id).await?;
    Ok(admin_account_view(state, account).with_suspension(suspension))
}

// ---------------------------------------------------------------------------
// 详情
// ---------------------------------------------------------------------------

/// 详情里的一台设备。`version` 只在设备此刻在线时有（来自它这条连接自报的 `client`，库里不存）。
#[derive(Serialize)]
pub struct AdminDeviceView {
    id: String,
    name: String,
    kind: DeviceKind,
    platform: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    origin: Option<String>,
    created_at_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    last_seen_ms: Option<u64>,
    online: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    version: Option<String>,
}

/// 详情里的配额（`multi`）：`GET /api/quota` 的八项（上限是生效值），加上单独设的值。
#[derive(Serialize)]
pub struct AdminQuotaView {
    #[serde(flatten)]
    usage: QuotaView,
    #[serde(rename = "override")]
    own: QuotaOverride,
}

#[derive(Serialize)]
pub struct AdminAccountDetail {
    account: AdminAccountView,
    login_methods: Vec<&'static str>,
    devices: Vec<AdminDeviceView>,
    browser_sessions: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    quota: Option<AdminQuotaView>,
}

async fn quota_view(state: &AppState, account_id: &str) -> ApiResult<Option<AdminQuotaView>> {
    if state.config.mode != Mode::Multi {
        return Ok(None);
    }
    Ok(Some(AdminQuotaView {
        usage: quota::usage(state, account_id).await?,
        own: state.store.get_account_quota(account_id).await?,
    }))
}

/// `GET /api/admin/accounts/:id`。
pub async fn account_detail(
    State(state): State<Arc<AppState>>,
    auth: Authed,
    Path(id): Path<String>,
) -> ApiResult<Json<AdminAccountDetail>> {
    let account = target(&state, &auth, &id).await?;
    let login_methods = accounts::account_login_methods(&state, &account).await?;
    let mut devices: Vec<AdminDeviceView> = state
        .store
        .list_devices(&id)
        .await?
        .into_iter()
        .map(|d| {
            let conn = state.registry.get(&d.id).filter(|c| c.is_permanent());
            AdminDeviceView {
                online: conn.is_some(),
                version: conn.map(|c| c.client.version.clone()),
                id: d.id,
                name: d.name,
                kind: d.kind,
                platform: d.platform,
                origin: d.origin,
                created_at_ms: d.created_at_ms,
                last_seen_ms: d.last_seen_ms,
            }
        })
        .collect();
    devices.sort_by(|a, b| a.created_at_ms.cmp(&b.created_at_ms).then_with(|| a.id.cmp(&b.id)));
    let browser_sessions = state.store.list_web_sessions(&id, now_ms()).await?.len();
    let quota = quota_view(&state, &id).await?;
    Ok(Json(AdminAccountDetail {
        account: account_row(&state, account).await?,
        login_methods,
        devices,
        browser_sessions,
        quota,
    }))
}

// ---------------------------------------------------------------------------
// 停用
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
pub struct SuspendReq {
    #[serde(default)]
    note: Option<String>,
}

/// `POST /api/admin/accounts/:id/suspend { note? }`。
pub async fn suspend(
    State(state): State<Arc<AppState>>,
    auth: Authed,
    client: Client,
    Path(id): Path<String>,
    ApiJson(req): ApiJson<SuspendReq>,
) -> ApiResult<Json<AdminAccountView>> {
    let account = target(&state, &auth, &id).await?;
    if id == auth.account.id {
        return Err(cannot_modify_self());
    }
    // 有效管理员（库里的标记、ANYCON_ADMIN_EMAILS、bootstrap 管理员）都不能停用。
    if accounts::is_effective_admin(&state.config, &account) || accounts::is_bootstrap_admin(&state, &id) {
        return Err(target_is_admin());
    }
    let note = req.note.as_deref().map(str::trim).filter(|n| !n.is_empty());
    if note.is_some_and(|n| n.chars().count() > NOTE_MAX_CHARS) {
        return Err(ApiError::bad_request(format!("note is longer than {NOTE_MAX_CHARS} characters")));
    }
    let note = note.map(|n| n.replace('\0', ""));
    if account_suspend::suspend(&state, &id, &auth.account.id, note.as_deref(), &ip_prefix(client.ctx.ip))
        .await?
        .is_none()
    {
        return Err(ApiError::not_found());
    }
    let account = state.store.get_account(&id).await?.ok_or_else(ApiError::not_found)?;
    Ok(Json(account_row(&state, account).await?))
}

/// `DELETE /api/admin/accounts/:id/suspend`。
pub async fn unsuspend(
    State(state): State<Arc<AppState>>,
    auth: Authed,
    client: Client,
    Path(id): Path<String>,
) -> ApiResult<Json<AdminAccountView>> {
    target(&state, &auth, &id).await?;
    if id == auth.account.id {
        return Err(cannot_modify_self());
    }
    if account_suspend::unsuspend(&state, &id, &auth.account.id, &ip_prefix(client.ctx.ip)).await?.is_none() {
        return Err(ApiError::not_found());
    }
    let account = state.store.get_account(&id).await?.ok_or_else(ApiError::not_found)?;
    Ok(Json(account_row(&state, account).await?))
}

// ---------------------------------------------------------------------------
// 单独配额
// ---------------------------------------------------------------------------

/// `PUT /api/admin/accounts/:id/quota` 的请求体：整体替换，没写的项和 `null` 一样，都是「用默认」。
#[derive(Deserialize)]
pub struct QuotaReq {
    #[serde(default)]
    devices: Option<u32>,
    #[serde(default)]
    daemons: Option<u32>,
    #[serde(default)]
    connections: Option<u32>,
    #[serde(default)]
    daily_pairings: Option<u32>,
}

impl QuotaReq {
    fn validated(&self) -> ApiResult<QuotaOverride> {
        for (name, value) in [
            ("devices", self.devices),
            ("daemons", self.daemons),
            ("connections", self.connections),
            ("daily_pairings", self.daily_pairings),
        ] {
            if value.is_some_and(|v| !QUOTA_RANGE.contains(&v)) {
                return Err(ApiError::bad_request(format!(
                    "{name} must be between {} and {}, or null",
                    QUOTA_RANGE.start(),
                    QUOTA_RANGE.end()
                )));
            }
        }
        Ok(QuotaOverride {
            devices: self.devices,
            daemons: self.daemons,
            connections: self.connections,
            daily_pairings: self.daily_pairings,
        })
    }
}

/// 写单独配额：库 → 内存 → 给账号在线的永久连接发 `quota_update` → 审计。`single` 里 `404`（没有配额）。
async fn set_quota(
    state: &AppState,
    auth: &Authed,
    client: &Client,
    id: &str,
    quota: QuotaOverride,
) -> ApiResult<Json<AdminQuotaView>> {
    auth.require_admin()?;
    if state.config.mode != Mode::Multi {
        return Err(ApiError::not_found());
    }
    if !state.store.set_account_quota(id, quota, &auth.account.id, now_ms()).await? {
        return Err(ApiError::not_found());
    }
    state.quota_overrides.set(id, quota);
    quota::broadcast(state, id, None).await;
    tracing::info!(cleared = quota.is_empty(), "account quota changed by an admin");
    state
        .audit(NewAudit {
            event: "quota_changed",
            account_id: Some(id.to_string()),
            ip_prefix: Some(ip_prefix(client.ctx.ip)),
            detail: Some(serde_json::json!({ "by": auth.account.id, "limits": quota })),
            ..Default::default()
        })
        .await;
    Ok(Json(quota_view(state, id).await?.ok_or_else(ApiError::not_found)?))
}

/// `PUT /api/admin/accounts/:id/quota`。
pub async fn put_quota(
    State(state): State<Arc<AppState>>,
    auth: Authed,
    client: Client,
    Path(id): Path<String>,
    ApiJson(req): ApiJson<QuotaReq>,
) -> ApiResult<Json<AdminQuotaView>> {
    auth.require_admin()?;
    let quota = req.validated()?;
    set_quota(&state, &auth, &client, &id, quota).await
}

/// `DELETE /api/admin/accounts/:id/quota`：全部恢复默认。
pub async fn delete_quota(
    State(state): State<Arc<AppState>>,
    auth: Authed,
    client: Client,
    Path(id): Path<String>,
) -> ApiResult<Json<AdminQuotaView>> {
    set_quota(&state, &auth, &client, &id, QuotaOverride::default()).await
}

// ---------------------------------------------------------------------------
// 止损：踢会话、吊销设备
// ---------------------------------------------------------------------------

/// `DELETE /api/admin/accounts/:id/sessions`。
pub async fn revoke_sessions(
    State(state): State<Arc<AppState>>,
    auth: Authed,
    client: Client,
    Path(id): Path<String>,
) -> ApiResult<Response> {
    target(&state, &auth, &id).await?;
    if id == auth.account.id {
        return Err(cannot_modify_self());
    }
    account_suspend::revoke_sessions(&state, &id, &auth.account.id, &ip_prefix(client.ctx.ip)).await?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

/// `DELETE /api/admin/accounts/:id/devices/:device_id`。
pub async fn revoke_device(
    State(state): State<Arc<AppState>>,
    auth: Authed,
    Path((id, device_id)): Path<(String, String)>,
) -> ApiResult<Response> {
    target(&state, &auth, &id).await?;
    if id == auth.account.id {
        return Err(cannot_modify_self());
    }
    match state.store.get_device(&device_id).await? {
        Some(d) if d.account_id == id && d.revoked_at_ms.is_none() => {}
        _ => return Err(ApiError::not_found()),
    }
    if !state.revoke_device_by_admin(&device_id, &auth.account.id).await? {
        return Err(ApiError::not_found());
    }
    Ok(StatusCode::NO_CONTENT.into_response())
}
