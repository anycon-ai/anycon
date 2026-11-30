//! 管理控制台的读接口（ADR-68，docs/spec/hub.md § 2.4）：
//!
//! - `GET /api/admin/status`：分组的运行状态（实例、在线、账号、存储、依赖、计数器、客户端版本、生效配置）；
//! - `GET /api/admin/accounts`：账号列表，过滤、排序、总数（`X-Total-Count`）、keyset 分页；
//! - `GET /api/admin/lookup?q=`：账号 id、设备 id 或邮箱正好相等时跳到账号；
//! - `GET /api/admin/audit`：全局审计，按事件、账号、设备、操作者、时间范围过滤；
//! - `GET /api/admin/series?range=`：采样的趋势；
//! - `GET /metrics`：Prometheus 格式（`ANYCON_METRICS_TOKEN`）。
//!
//! 全部只有元数据和数量：没有会话内容（hub 本来就没有），没有 IP 前缀以外的连接信息；状态和 `/metrics` 里没有任何账号、设备、IP。
//! `/api/admin/*` 都经 [`Authed::require_admin`] 授权。

use std::collections::HashSet;
use std::sync::Arc;

use anycon_protocol::DeviceKind;
use axum::extract::{Query, State};
use axum::http::{header, HeaderMap, HeaderName, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::{Deserialize, Serialize};

use crate::accounts;
use crate::app::AppState;
use crate::config::Mode;
use crate::error::{ApiError, ApiResult};
use crate::metrics::prometheus::{self, Gauge};
use crate::metrics::samples::{bucket, SeriesRange, SAMPLE_RETENTION_DAYS};
use crate::metrics::{CounterValues, Dependency};
use crate::store::{
    AccountFilter, AccountOrder, AccountSort, AdminAccountRow, AuditFilter, Sample, Suspension, AUDIT_RETENTION_DAYS,
};
use crate::util::{ct_eq, hash_token, now_ms};
use crate::ws::registry::OnlineStats;

use super::api::{page_response, split_page, PageQuery, MAX_SEARCH_CHARS};
use super::session::Authed;

const VERSION: &str = env!("CARGO_PKG_VERSION");

/// 「最近有流量」的窗口：`online.active_1m`。
const ACTIVE_WINDOW_MS: u64 = 60_000;
/// `X-Total-Count`：账号列表里符合过滤条件的总数。
pub const TOTAL_COUNT_HEADER: &str = "x-total-count";
/// 审计的 `event=` 最多几个事件名。
const MAX_AUDIT_EVENTS: usize = 20;
/// 客户端自报的版本号截到几个字符再分组。
const MAX_VERSION_CHARS: usize = 32;
/// 版本分布列出前几组。
const TOP_CLIENT_VERSIONS: usize = 20;

/// 搜索 / 过滤参数的通用规整：去首尾空白，空的当没给，超过 [`MAX_SEARCH_CHARS`] 个字符 `400`。
fn search_value(raw: Option<String>, name: &str) -> ApiResult<Option<String>> {
    let Some(v) = raw.map(|v| v.trim().to_string()).filter(|v| !v.is_empty()) else { return Ok(None) };
    if v.chars().count() > MAX_SEARCH_CHARS {
        return Err(ApiError::bad_request(format!("{name} must be at most {MAX_SEARCH_CHARS} characters")));
    }
    Ok(Some(v))
}

/// 一个只能取固定几个值的参数：空的当没给，认不出来 `400`。
fn choice<T: Copy>(raw: Option<&str>, name: &str, options: &[(&str, T)]) -> ApiResult<Option<T>> {
    let Some(v) = raw.map(str::trim).filter(|v| !v.is_empty()) else { return Ok(None) };
    options
        .iter()
        .find(|(k, _)| *k == v)
        .map(|(_, t)| Some(*t))
        .ok_or_else(|| ApiError::bad_request(format!("unknown value for {name}")))
}

// ---------------------------------------------------------------------------
// 账号行
// ---------------------------------------------------------------------------

/// 管理页的账号行：账号元数据，`is_admin` 是**有效**值，`admin_by_config` 标出它是靠 `ANYCON_ADMIN_EMAILS` 当上的
/// （这种管理员改不了库里的标记，要改配置）。`suspended_at_ms` 只在账号被停用时有（来自内存里的停用集合）；
/// `suspended_by`、`suspend_note` 只在详情和停用接口的响应里有（[`AdminAccountView::with_suspension`]）。
/// `devices` 是未吊销的设备数，`last_seen_ms` 是任一设备最近一次被看到的时间（从没有过就不出现），`online` 是此刻有没有
/// 永久连接在线（来自路由表）。
#[derive(Serialize)]
pub struct AdminAccountView {
    id: String,
    display_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    email: Option<String>,
    is_admin: bool,
    admin_by_config: bool,
    created_at_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    suspended_at_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    suspended_by: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    suspend_note: Option<String>,
    devices: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    last_seen_ms: Option<u64>,
    online: bool,
}

impl AdminAccountView {
    /// 带上库里的停用信息（操作者、备注）。没停用就清掉停用的字段。
    pub fn with_suspension(mut self, suspension: Option<Suspension>) -> Self {
        match suspension {
            Some(s) => {
                self.suspended_at_ms = Some(s.suspended_at_ms);
                self.suspended_by = s.suspended_by;
                self.suspend_note = s.note;
            }
            None => {
                self.suspended_at_ms = None;
                self.suspended_by = None;
                self.suspend_note = None;
            }
        }
        self
    }
}

/// 一行账号在管理页里的样子。`online` 由调用方给（列表一次取一整份在线集合，不逐行锁路由表）。
fn admin_account_view(state: &AppState, row: AdminAccountRow, online: bool) -> AdminAccountView {
    let a = row.account;
    AdminAccountView {
        is_admin: accounts::is_effective_admin(&state.config, &a),
        admin_by_config: accounts::admin_by_config(&state.config, &a),
        suspended_at_ms: state.registry.suspended_at(&a.id),
        suspended_by: None,
        suspend_note: None,
        devices: row.devices,
        last_seen_ms: (row.last_seen_ms != 0).then_some(row.last_seen_ms),
        online,
        id: a.id,
        display_name: a.display_name,
        email: a.email,
        created_at_ms: a.created_at_ms,
    }
}

/// 一个账号的行（详情、授予 / 取消管理员、停用的响应）。不存在 `404 not_found`。
pub async fn account_view(state: &AppState, account_id: &str) -> ApiResult<AdminAccountView> {
    let row = state.store.admin_account_row(account_id).await?.ok_or_else(ApiError::not_found)?;
    let online = state.registry.permanent_count_of(account_id) > 0;
    Ok(admin_account_view(state, row, online))
}

// ---------------------------------------------------------------------------
// 账号列表
// ---------------------------------------------------------------------------

/// `GET /api/admin/accounts` 的过滤和排序参数（分页参数在 [`PageQuery`]）。
#[derive(Deserialize)]
pub struct AccountListQuery {
    #[serde(default)]
    q: Option<String>,
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    role: Option<String>,
    #[serde(default)]
    quota: Option<String>,
    #[serde(default)]
    online: Option<String>,
    #[serde(default)]
    sort: Option<String>,
    #[serde(default)]
    order: Option<String>,
}

/// 账号列表的游标：`<排序><方向>.<排序列的值>.<id>`，比如 `cd.1700000000000.abc`（按创建时间、从新到旧）。
/// 游标带着排序方式：换了排序再用旧游标是 `400`，不会从一个不相干的位置接着翻。
fn encode_account_cursor(order: AccountOrder, key: u64, id: &str) -> String {
    format!("{}.{key}.{id}", order_tag(order))
}

fn order_tag(order: AccountOrder) -> &'static str {
    match (order.sort, order.desc) {
        (AccountSort::Created, false) => "ca",
        (AccountSort::Created, true) => "cd",
        (AccountSort::LastSeen, false) => "la",
        (AccountSort::LastSeen, true) => "ld",
    }
}

fn decode_account_cursor(raw: &str, order: AccountOrder) -> ApiResult<(u64, String)> {
    let bad = || ApiError::bad_request("invalid cursor");
    let (tag, rest) = raw.split_once('.').ok_or_else(bad)?;
    if tag != order_tag(order) {
        return Err(ApiError::bad_request("the cursor belongs to a different sort order"));
    }
    let (key, id) = rest.split_once('.').ok_or_else(bad)?;
    let key: u64 = key.parse().map_err(|_| bad())?;
    if id.is_empty() || id.len() > 64 || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_') {
        return Err(bad());
    }
    Ok((key, id.to_string()))
}

/// 解析过滤和排序参数。`online` 集合由调用方给（这次请求取的那一份）。
fn account_filter(
    state: &AppState,
    q: AccountListQuery,
    online_ids: &HashSet<String>,
) -> ApiResult<(AccountFilter, AccountOrder)> {
    let query = search_value(q.q, "q")?;
    let suspended = choice(q.status.as_deref(), "status", &[("active", false), ("suspended", true)])?;
    let admins_only = choice(q.role.as_deref(), "role", &[("admin", ())])?.is_some();
    let custom_quota = choice(q.quota.as_deref(), "quota", &[("custom", ())])?.is_some();
    let online_only = choice(q.online.as_deref(), "online", &[("1", ())])?.is_some();
    let sort =
        choice(q.sort.as_deref(), "sort", &[("created", AccountSort::Created), ("last_seen", AccountSort::LastSeen)])?
            .unwrap_or(AccountSort::Created);
    let desc = choice(q.order.as_deref(), "order", &[("asc", false), ("desc", true)])?.unwrap_or(true);
    // 有效管理员 = 库里的标记，或者（`multi` 且）邮箱在 `ANYCON_ADMIN_EMAILS` 里：和 `accounts::is_effective_admin` 同一条规则，
    // 写成 SQL。`single` 里配置的邮箱不算。
    let admin_emails =
        if admins_only && state.config.mode == Mode::Multi { state.config.admin_emails.clone() } else { Vec::new() };
    let filter = AccountFilter {
        query,
        suspended,
        admins_only,
        admin_emails,
        custom_quota,
        online: online_only.then(|| online_ids.iter().cloned().collect()),
    };
    Ok((filter, AccountOrder { sort, desc }))
}

/// `GET /api/admin/accounts?q=&status=&role=&quota=&online=&sort=&order=&limit=&cursor=`（docs/spec/hub.md § 2.4）。
/// 缺省最新注册的在前。过滤、排序、计数和分页都在 SQL 里；在线集合每个请求从路由表取一次。
pub async fn admin_accounts(
    State(state): State<Arc<AppState>>,
    auth: Authed,
    Query(page): Query<PageQuery>,
    Query(q): Query<AccountListQuery>,
) -> ApiResult<Response> {
    auth.require_admin()?;
    let limit = page.limit()?;
    let online_ids = state.registry.online_account_ids();
    let (filter, order) = account_filter(&state, q, &online_ids)?;
    let after = page.cursor().map(|c| decode_account_cursor(c, order)).transpose()?;
    let total = state.store.admin_count_accounts(&filter).await?;
    let rows = state.store.admin_list_accounts(&filter, order, limit + 1, after).await?;
    let (rows, next) = split_page(rows, limit, |r| encode_account_cursor(order, r.sort_key(order.sort), &r.account.id));
    let views: Vec<AdminAccountView> = rows
        .into_iter()
        .map(|r| {
            let online = online_ids.contains(&r.account.id);
            admin_account_view(&state, r, online)
        })
        .collect();
    let mut res = page_response(views, next);
    res.headers_mut().insert(HeaderName::from_static(TOTAL_COUNT_HEADER), HeaderValue::from(total));
    Ok(res)
}

// ---------------------------------------------------------------------------
// 跳转
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
pub struct LookupQuery {
    #[serde(default)]
    q: Option<String>,
}

#[derive(Serialize)]
pub struct LookupView {
    account_id: String,
    /// `account` | `device` | `email`：`q` 正好等于的是什么。
    matched: &'static str,
}

/// `GET /api/admin/lookup?q=`：`q` 正好等于一个账号 id、一个设备 id（包括已吊销的）或一个账号的邮箱（规范化后比较）时
/// 回这个账号；都不是 `404 not_found`。不做子串匹配（那是账号列表的 `q`）。`q` 是空的或太长 `400`。
pub async fn admin_lookup(
    State(state): State<Arc<AppState>>,
    auth: Authed,
    Query(q): Query<LookupQuery>,
) -> ApiResult<Json<LookupView>> {
    auth.require_admin()?;
    let q = search_value(q.q, "q")?.ok_or_else(|| ApiError::bad_request("q is required"))?;
    let found = |account_id: String, matched: &'static str| Ok(Json(LookupView { account_id, matched }));
    if let Some(a) = state.store.get_account(&q).await? {
        return found(a.id, "account");
    }
    if let Some(d) = state.store.get_device(&q).await? {
        return found(d.account_id, "device");
    }
    if let Some(email) = crate::mail::normalize_email(&q) {
        if let Some(a) = state.store.find_account_by_email(&email).await? {
            return found(a.id, "email");
        }
    }
    Err(ApiError::not_found())
}

// ---------------------------------------------------------------------------
// 审计
// ---------------------------------------------------------------------------

/// 审计列表的过滤参数：都是正好相等，可以同时给；空的当没给。
#[derive(Deserialize)]
pub struct AuditQuery {
    #[serde(default)]
    account: Option<String>,
    /// 逗号分隔的事件名，最多 [`MAX_AUDIT_EVENTS`] 个。
    #[serde(default)]
    event: Option<String>,
    #[serde(default)]
    device: Option<String>,
    #[serde(default)]
    actor: Option<String>,
    /// `1` = 只要管理员发起的操作（`actor_id` 非空）。
    #[serde(default)]
    by_admin: Option<String>,
    /// 毫秒时间戳，含。
    #[serde(default)]
    from: Option<String>,
    /// 毫秒时间戳，不含。
    #[serde(default)]
    to: Option<String>,
}

fn audit_events(raw: Option<String>) -> ApiResult<Vec<String>> {
    let Some(raw) = raw else { return Ok(Vec::new()) };
    let mut events: Vec<String> = Vec::new();
    for name in raw.split(',').map(str::trim).filter(|n| !n.is_empty()) {
        if name.chars().count() > MAX_SEARCH_CHARS {
            return Err(ApiError::bad_request(format!("event names must be at most {MAX_SEARCH_CHARS} characters")));
        }
        if !events.iter().any(|e| e == name) {
            events.push(name.to_string());
        }
    }
    if events.len() > MAX_AUDIT_EVENTS {
        return Err(ApiError::bad_request(format!("at most {MAX_AUDIT_EVENTS} event names")));
    }
    Ok(events)
}

fn timestamp(raw: Option<&str>, name: &str) -> ApiResult<Option<u64>> {
    let Some(v) = raw.map(str::trim).filter(|v| !v.is_empty()) else { return Ok(None) };
    v.parse::<u64>().map(Some).map_err(|_| ApiError::bad_request(format!("{name} must be a timestamp in milliseconds")))
}

/// `GET /api/admin/audit?limit=&cursor=&account=&event=&device=&actor=&by_admin=&from=&to=`：最新的在前，
/// 游标是上一页最后一条的 id（docs/spec/hub.md § 2.4 / § 2.5）。
pub async fn admin_audit(
    State(state): State<Arc<AppState>>,
    auth: Authed,
    Query(page): Query<PageQuery>,
    Query(f): Query<AuditQuery>,
) -> ApiResult<Response> {
    auth.require_admin()?;
    let limit = page.limit()?;
    let before =
        page.cursor().map(|c| c.parse::<i64>().map_err(|_| ApiError::bad_request("invalid cursor"))).transpose()?;
    let filter = AuditFilter {
        account_id: search_value(f.account, "account")?,
        events: audit_events(f.event)?,
        device_id: search_value(f.device, "device")?,
        actor_id: search_value(f.actor, "actor")?,
        by_admin: choice(f.by_admin.as_deref(), "by_admin", &[("1", ())])?.is_some(),
        from_ms: timestamp(f.from.as_deref(), "from")?,
        to_ms: timestamp(f.to.as_deref(), "to")?,
    };
    let rows = state.store.list_audit_where(limit + 1, before, &filter).await?;
    let (entries, next) = split_page(rows, limit, |e| e.id.to_string());
    Ok(page_response(entries, next))
}

// ---------------------------------------------------------------------------
// 趋势
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
pub struct SeriesQuery {
    #[serde(default)]
    range: Option<String>,
}

#[derive(Serialize)]
pub struct SeriesView {
    step_ms: u64,
    points: Vec<Sample>,
}

/// `GET /api/admin/series?range=24h|7d|30d`（缺省 `24h`）：`24h` 是原始的采样行，`7d` 合成 1 小时一点，`30d` 合成 4 小时一点；
/// 在线计数和总数取桶里的最大值，计数器的增量求和，没有数据的桶不出现。按 `ts_ms` 升序。
pub async fn admin_series(
    State(state): State<Arc<AppState>>,
    auth: Authed,
    Query(q): Query<SeriesQuery>,
) -> ApiResult<Json<SeriesView>> {
    auth.require_admin()?;
    let range = match q.range.as_deref().map(str::trim).filter(|r| !r.is_empty()) {
        None => SeriesRange::Day,
        Some(r) => SeriesRange::parse(r).ok_or_else(|| ApiError::bad_request("range must be 24h, 7d or 30d"))?,
    };
    let rows = state.store.list_samples(now_ms().saturating_sub(range.window_ms())).await?;
    let points = if range.bucketed() { bucket(&rows, range.step_ms()) } else { rows };
    Ok(Json(SeriesView { step_ms: range.step_ms(), points }))
}

// ---------------------------------------------------------------------------
// 状态
// ---------------------------------------------------------------------------

#[derive(Serialize)]
pub struct AdminStatus {
    instance: InstanceView,
    online: OnlineView,
    accounts: AccountsView,
    storage: StorageView,
    dependencies: Vec<DependencyView>,
    counters: CounterValues,
    client_versions: ClientVersionsView,
    config: ConfigView,
}

#[derive(Serialize)]
struct InstanceView {
    mode: &'static str,
    version: &'static str,
    started_at_ms: u64,
    uptime_ms: u64,
}

/// 此刻 hub 内存里的在线计数（路由表、撮合表、接入会话表）。只有数量：不含账号 id、设备 id 和 IP；重启后从零开始。
#[derive(Serialize)]
struct OnlineView {
    /// 全部连接：永久连接、临时连接（配对用）、预览连接。
    connections: usize,
    /// 永久连接（设备）。
    devices: usize,
    /// 有至少一条永久连接在线的账号。
    accounts: usize,
    /// 有至少一台非 daemon 设备（web / cli / sdk）在线的账号。
    accounts_with_client: usize,
    daemons: usize,
    clients: usize,
    /// 最近 60 秒内转发过或收到过 `data` 信封的永久连接。
    active_1m: usize,
    /// 进行中的配对撮合加接入会话。
    pairing_in_progress: usize,
    previews: usize,
}

#[derive(Serialize)]
struct AccountsView {
    total: u64,
    suspended: u64,
    custom_quota: u64,
    new_24h: u64,
    new_7d: u64,
    new_30d: u64,
}

#[derive(Serialize)]
struct StorageView {
    backend: &'static str,
    db_size_bytes: u64,
    devices: u64,
    audit_rows: u64,
    queue_enabled: bool,
}

/// 一个依赖的状态。`ok` 只有 `database` 有（这次请求现查）；其余的只有被动记下的最近成功 / 失败时间（还没调用过就都没有）。
#[derive(Serialize)]
struct DependencyView {
    name: &'static str,
    configured: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    ok: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    last_ok_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    last_error_ms: Option<u64>,
}

#[derive(Serialize)]
struct ClientVersionView {
    kind: DeviceKind,
    version: String,
    count: usize,
}

#[derive(Serialize)]
struct ClientVersionsView {
    items: Vec<ClientVersionView>,
    /// 前 [`TOP_CLIENT_VERSIONS`] 组之外的连接数。
    other: usize,
}

#[derive(Serialize)]
struct QuotaDefaultsView {
    devices: u32,
    daemons: u32,
    connections: u32,
    daily_pairings: Option<u32>,
}

/// 生效配置里不敏感的部分：没有 secret，没有邮箱地址（`admin_emails` 只给个数）。
#[derive(Serialize)]
struct ConfigView {
    login_methods: Vec<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    quota_defaults: Option<QuotaDefaultsView>,
    preview_enabled: bool,
    support_email_set: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    admin_emails: Option<usize>,
    audit_retention_days: u64,
    sample_retention_days: u64,
    metrics_enabled: bool,
}

fn online_view(state: &AppState, online: &OnlineStats) -> OnlineView {
    OnlineView {
        connections: online.connections,
        devices: online.devices,
        accounts: online.accounts,
        accounts_with_client: online.accounts_with_client,
        daemons: online.daemons,
        clients: online.clients,
        active_1m: online.active,
        pairing_in_progress: state.broker.matches_in_progress() + state.enrolls.in_progress(),
        previews: online.previews,
    }
}

fn dependency_configured(state: &AppState, d: Dependency) -> bool {
    match d {
        Dependency::Smtp => state.email_enabled(),
        // VAPID 密钥缺失 hub 起不来：推送总是可用的。
        Dependency::Push => true,
        Dependency::Github => state.config.oauth_client(crate::config::OAuthProvider::Github).is_some(),
        Dependency::Google => state.config.oauth_client(crate::config::OAuthProvider::Google).is_some(),
    }
}

fn client_versions(state: &AppState) -> ClientVersionsView {
    let mut all = state.registry.client_versions(MAX_VERSION_CHARS);
    let rest = if all.len() > TOP_CLIENT_VERSIONS { all.split_off(TOP_CLIENT_VERSIONS) } else { Vec::new() };
    ClientVersionsView {
        items: all.into_iter().map(|(kind, version, count)| ClientVersionView { kind, version, count }).collect(),
        other: rest.iter().map(|(_, _, n)| n).sum(),
    }
}

fn config_view(state: &AppState) -> ConfigView {
    let multi = state.config.mode == Mode::Multi;
    ConfigView {
        login_methods: accounts::config_login_methods(state),
        quota_defaults: state.config.quota.as_ref().filter(|_| multi).map(|q| QuotaDefaultsView {
            devices: q.devices,
            daemons: q.daemons,
            connections: q.connections,
            daily_pairings: state.config.limits.daily_pairings_per_account,
        }),
        preview_enabled: state.config.preview.is_some(),
        support_email_set: state.config.support_email.is_some(),
        admin_emails: multi.then_some(state.config.admin_emails.len()),
        audit_retention_days: AUDIT_RETENTION_DAYS,
        sample_retention_days: SAMPLE_RETENTION_DAYS,
        metrics_enabled: state.config.metrics_token.is_some(),
    }
}

/// `GET /api/admin/status`（docs/spec/hub.md § 2.4）。数据库这一项现查一次（和 `/readyz` 一样）；查不到库时它是
/// `ok: false`，依赖库的那几组照样要查库，整个请求回 `500`。
pub async fn admin_status(State(state): State<Arc<AppState>>, auth: Authed) -> ApiResult<Json<AdminStatus>> {
    auth.require_admin()?;
    let now = now_ms();
    let database_ok = state.store.ping().await.is_ok();
    let stats = state.store.admin_stats(now).await?;
    let online = state.registry.online_stats(now, ACTIVE_WINDOW_MS);
    let mut dependencies = vec![DependencyView {
        name: "database",
        configured: true,
        ok: Some(database_ok),
        last_ok_ms: None,
        last_error_ms: None,
    }];
    for d in Dependency::ALL {
        let times = state.metrics.dependency(d);
        dependencies.push(DependencyView {
            name: d.name(),
            configured: dependency_configured(&state, d),
            ok: None,
            last_ok_ms: times.last_ok_ms,
            last_error_ms: times.last_error_ms,
        });
    }
    Ok(Json(AdminStatus {
        instance: InstanceView {
            mode: state.config.mode.as_str(),
            version: VERSION,
            started_at_ms: state.started_at_ms,
            uptime_ms: now.saturating_sub(state.started_at_ms),
        },
        online: online_view(&state, &online),
        accounts: AccountsView {
            total: stats.accounts,
            suspended: stats.suspended,
            custom_quota: stats.custom_quota,
            new_24h: stats.new_24h,
            new_7d: stats.new_7d,
            new_30d: stats.new_30d,
        },
        storage: StorageView {
            backend: state.store.backend_name(),
            db_size_bytes: stats.db_size_bytes,
            devices: stats.devices,
            audit_rows: stats.audit_rows,
            queue_enabled: false,
        },
        dependencies,
        counters: state.metrics.snapshot(),
        client_versions: client_versions(&state),
        config: config_view(&state),
    }))
}

// ---------------------------------------------------------------------------
// /metrics
// ---------------------------------------------------------------------------

/// `GET /metrics`（ADR-68 第 8 条）：没配 `ANYCON_METRICS_TOKEN` 是 `404`；`Authorization: Bearer <token>` 不对或没带是 `401`
/// （常数时间比较，比的是两边的哈希，长度也不泄露）。Prometheus 文本格式，只有计数和在线数，标签里没有账号、设备、IP。
/// token 不进日志（请求日志只有方法、路由和状态码）。
pub async fn metrics(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let Some(token) = state.config.metrics_token.as_deref() else {
        return ApiError::not_found().into_response();
    };
    let given = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(str::trim)
        .unwrap_or("");
    if given.is_empty() || !ct_eq(&hash_token(given), &hash_token(token)) {
        let mut res = ApiError::unauthorized().into_response();
        res.headers_mut().insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
        return res;
    }
    let online = state.registry.online_stats(now_ms(), ACTIVE_WINDOW_MS);
    let o = online_view(&state, &online);
    let gauge = |name, help, value: usize| Gauge { name, help, value: value as u64 };
    let gauges = [
        gauge("online_connections", "All connections (devices, pairing and preview)", o.connections),
        gauge("online_devices", "Devices connected", o.devices),
        gauge("online_accounts", "Accounts with at least one device connected", o.accounts),
        gauge("online_accounts_with_client", "Accounts with a non-daemon device connected", o.accounts_with_client),
        gauge("online_daemons", "Daemons connected", o.daemons),
        gauge("online_clients", "Non-daemon devices connected", o.clients),
        gauge("active_connections_1m", "Devices that forwarded data in the last minute", o.active_1m),
        gauge("pairing_in_progress", "Pairings and enrollments in progress", o.pairing_in_progress),
        gauge("online_previews", "Preview connections", o.previews),
    ];
    let body = prometheus::render(&state.metrics.snapshot(), &gauges, VERSION, state.config.mode.as_str());
    (StatusCode::OK, [(header::CONTENT_TYPE, HeaderValue::from_static(prometheus::CONTENT_TYPE))], body).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn account_cursors_carry_the_sort_order() {
        let created_desc = AccountOrder { sort: AccountSort::Created, desc: true };
        let seen_asc = AccountOrder { sort: AccountSort::LastSeen, desc: false };
        let c = encode_account_cursor(created_desc, 1_700_000_000_123, "abc123");
        assert_eq!(c, "cd.1700000000123.abc123");
        assert_eq!(decode_account_cursor(&c, created_desc).unwrap(), (1_700_000_000_123, "abc123".to_string()));
        assert!(decode_account_cursor(&c, seen_asc).is_err(), "a cursor from another sort is rejected");
        let c = encode_account_cursor(seen_asc, 0, "x");
        assert_eq!(decode_account_cursor(&c, seen_asc).unwrap(), (0, "x".to_string()));
        for bad in ["", "123.abc", "cd", "cd.", "cd.x.abc", "cd.12.", "cd.12.a b", &format!("cd.1.{}", "a".repeat(65))]
        {
            assert!(decode_account_cursor(bad, created_desc).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn audit_events_are_a_short_list_of_names() {
        assert!(audit_events(None).unwrap().is_empty());
        assert!(audit_events(Some(" , ,".into())).unwrap().is_empty());
        assert_eq!(audit_events(Some("login_ok, login_fail,login_ok".into())).unwrap(), ["login_ok", "login_fail"]);
        let twenty: Vec<String> = (0..20).map(|i| format!("e{i}")).collect();
        assert_eq!(audit_events(Some(twenty.join(","))).unwrap().len(), 20);
        let many: Vec<String> = (0..21).map(|i| format!("e{i}")).collect();
        assert!(audit_events(Some(many.join(","))).is_err());
        assert!(audit_events(Some("x".repeat(MAX_SEARCH_CHARS + 1))).is_err());
        assert_eq!(timestamp(Some(" 12 "), "from").unwrap(), Some(12));
        assert_eq!(timestamp(Some(""), "from").unwrap(), None);
        assert!(timestamp(Some("yesterday"), "from").is_err());
        assert!(timestamp(Some("-1"), "from").is_err());
    }
}
