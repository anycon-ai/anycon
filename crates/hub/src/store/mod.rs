//! 存储抽象。hub 的其余部分只依赖 [`Store`] trait，有两个实现：默认的 [`SqliteStore`]，和给公共 hub 用的 [`PostgresStore`]
//! （ADR-12）。[`open`] 按 `ANYCON_DATABASE_URL` 的协议头选一个。
//!
//! 表结构见 `migrations/sqlite/`、`migrations/postgres/`（同样的编号和名字，一一对应）和 docs/spec/hub.md § 8：
//! 全是元数据，没有任何会话内容。所有 token / 邀请码 / cookie 值都只以哈希形式出现在这里（见 [`crate::util::hash_token`]）。
//!
//! 两个实现的行为要完全一致：`conformance.rs` 是两边共用的一套测试（Postgres 那一边要设 `ANYCON_TEST_POSTGRES_URL`）。

use std::path::Path;
use std::sync::Arc;

use anycon_protocol::{DeviceKind, NotifyCategory};
use async_trait::async_trait;
use serde::Serialize;

pub use crate::metrics::samples::Sample;
use crate::metrics::{Counter, CounterValues};

/// `hub_samples` 的列，顺序同 [`Sample::values`]（两个后端的 SQL 里用它拼列清单）。
macro_rules! sample_columns {
    () => {
        "ts_ms, online_accounts, online_devices, online_daemons, online_clients, connections, previews, accounts, \
         devices, login_ok, login_fail, accounts_created, ws_auth_fail, rate_limited, quota_rejected, \
         envelopes_forwarded, envelopes_undelivered, emails_sent, emails_failed, pushes_sent, pushes_failed"
    };
}

#[cfg(test)]
mod conformance;
mod oauth;
#[macro_use]
mod webhook;
mod postgres;
mod sqlite;

pub use oauth::{
    Identity, IdentityAccountOutcome, LinkIdentityOutcome, NewIdentityAccount, NewOAuthState, OAuthPurpose, OAuthState,
};
pub use postgres::PostgresStore;
pub use sqlite::SqliteStore;

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("storage backend error: {0}")]
    Backend(String),
    #[error("migration error: {0}")]
    Migrate(String),
    #[error("invalid stored value: {0}")]
    Corrupt(String),
}

/// 把迁移错误转成给用户看的文字：库里有本版本不认识的迁移记录时（降级）说明原因和办法，
/// `what` 是「the SQLite database」或「the Postgres database」。
fn migrate_error(e: sqlx::migrate::MigrateError, what: &str) -> StoreError {
    match e {
        sqlx::migrate::MigrateError::VersionMissing(version) => StoreError::Migrate(format!(
            "{what} was written by a newer version of anycon (database migration {version} is unknown to this \
             version); use the newer version, or restore the backup taken before the upgrade"
        )),
        e => StoreError::Migrate(e.to_string()),
    }
}

/// 记一条迁移前后的版本（没有新迁移就不记）。`None` 是还没有迁移记录（新库）。
fn log_migrated(before: Option<i64>, after: Option<i64>) {
    if before != after {
        tracing::info!(from = before.unwrap_or(0), to = after.unwrap_or(0), "database migrated");
    }
}

pub type StoreResult<T> = Result<T, StoreError>;

/// `ANYCON_DATABASE_URL` 指向 Postgres（`postgres://…` 或 `postgresql://…`，不区分大小写）。
pub fn is_postgres_url(url: &str) -> bool {
    let lower = url.trim_start().to_ascii_lowercase();
    lower.starts_with("postgres:") || lower.starts_with("postgresql:")
}

/// 按 `ANYCON_DATABASE_URL` 打开存储并跑完迁移：没设用 `<data_dir>/hub.db` 的 SQLite，`sqlite:…` 是 SQLite，
/// `postgres://…` / `postgresql://…` 是 Postgres，其它协议报错。
pub async fn open(database_url: Option<&str>, data_dir: &Path) -> StoreResult<Arc<dyn Store>> {
    Ok(match database_url {
        Some(url) if is_postgres_url(url) => Arc::new(PostgresStore::open(url.trim()).await?),
        other => Arc::new(SqliteStore::open(other, data_dir).await?),
    })
}

/// `LIKE` 的转义字符（SQL 里是 `ESCAPE '\'`）。
const LIKE_ESCAPE: char = '\\';

/// 把用户输入包成「包含」模式 `%…%`：`%`、`_` 和转义字符本身都转义，当字面字符匹配。账号搜索（两个后端）用它。
fn like_contains(needle: &str) -> String {
    let mut pattern = String::with_capacity(needle.len() + 2);
    pattern.push('%');
    for c in needle.chars() {
        if matches!(c, '%' | '_' | LIKE_ESCAPE) {
            pattern.push(LIKE_ESCAPE);
        }
        pattern.push(c);
    }
    pattern.push('%');
    pattern
}

#[derive(Debug, Clone, Serialize)]
pub struct Account {
    pub id: String,
    pub display_name: String,
    pub email: Option<String>,
    pub is_admin: bool,
    pub created_at_ms: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct AccountToken {
    pub id: String,
    pub label: String,
    pub created_at_ms: u64,
    pub last_used_ms: Option<u64>,
}

#[derive(Debug, Clone)]
pub struct WebSession {
    pub id: String,
    pub account_id: String,
    pub user_agent: String,
    pub ip_prefix: String,
    pub created_at_ms: u64,
    pub last_seen_ms: u64,
    pub expires_at_ms: u64,
}

#[derive(Debug, Clone)]
pub struct Invite {
    pub id: String,
    pub created_by: String,
    pub note: Option<String>,
    pub created_at_ms: u64,
    pub expires_at_ms: u64,
    pub used_by: Option<String>,
    pub used_at_ms: Option<u64>,
}

/// 兑换邀请的结果。
#[derive(Debug)]
pub enum RedeemOutcome {
    Redeemed(Account),
    NotFound,
    Expired,
    Used,
}

#[derive(Debug, Clone)]
pub struct Device {
    pub id: String,
    pub account_id: String,
    pub kind: DeviceKind,
    pub name: String,
    pub platform: String,
    pub origin: Option<String>,
    pub created_at_ms: u64,
    pub last_seen_ms: Option<u64>,
    pub revoked_at_ms: Option<u64>,
}

#[derive(Debug, Clone)]
pub struct NewDevice {
    pub id: String,
    pub account_id: String,
    pub kind: DeviceKind,
    pub name: String,
    pub platform: String,
    pub origin: Option<String>,
    pub token_hash: String,
}

/// 短期 Webhook 票据只保存哈希。入口的持久证明每次签发时重新核对。
pub struct NewWebhookTicket<'a> {
    pub account: &'a str,
    pub node: &'a str,
    pub route: &'a str,
    pub proof_hash: &'a str,
    pub ticket_hash: &'a str,
    pub expires_at_ms: u64,
}

/// 一台设备「此刻被看到了」：[`Store::touch_devices_seen`] 的一项。
///
/// `ip_prefix` 是这台设备当前连接的 IP 前缀（[`crate::util::ip_prefix`]：IPv4 /24、IPv6 /48），不是完整 IP。
/// 它只写进 `devices.last_ip_prefix`，不经任何 API 返回、不进日志；所以这里不派生 `Debug`，免得被顺手打出来。
#[derive(Clone)]
pub struct DeviceSeen {
    pub id: String,
    pub ip_prefix: String,
}

/// 审计保留多久（docs/spec/hub.md § 9：90 天），每小时清理一次。
pub const AUDIT_RETENTION_MS: u64 = 90 * 24 * 3600 * 1000;
/// 保留天数（`/api/admin/status.config.audit_retention_days`）。
pub const AUDIT_RETENTION_DAYS: u64 = AUDIT_RETENTION_MS / (24 * 3600 * 1000);

/// [`Store::touch_devices_seen`] 每个事务最多写几行：SQLite 只有一个写者，一个事务太大会让别的写入等太久。
const TOUCH_CHUNK: usize = 500;

/// [`Store::touch_devices_seen`] 的写入顺序：按设备 id 的字节序（和 Postgres 里别的事务锁 `devices` 行的顺序一致，
/// 不会互相死锁），同一设备只留最后一项。
fn touch_order(seen: &[DeviceSeen]) -> Vec<&DeviceSeen> {
    let mut by_id: std::collections::BTreeMap<&str, &DeviceSeen> = std::collections::BTreeMap::new();
    for s in seen {
        by_id.insert(&s.id, s);
    }
    by_id.into_values().collect()
}

/// [`Store::rotate_device_token`] 的结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RotateOutcome {
    /// 新 token 的哈希已经写入，旧的记为「上一个 token」。
    Rotated,
    /// 距离这台设备上一次轮换不到最短间隔，什么都没改。
    TooSoon,
    /// 设备还在，但请求方认证用的 token 已经不是当前 token（它是轮换之前的旧 token，在宽限期里连上来的），什么都没改。
    Stale,
    /// 设备不存在或已吊销，什么都没改。
    Unavailable,
}

#[derive(Debug, Clone, Default)]
pub struct NewAudit {
    pub event: &'static str,
    pub account_id: Option<String>,
    pub device_id: Option<String>,
    /// 管理员对别的账号做的操作：操作者的账号 id（ADR-68 第 4 条；`detail.by` 照旧写）。其余事件是 `None`。
    pub actor_id: Option<String>,
    pub ip_prefix: Option<String>,
    pub user_agent: Option<String>,
    /// 只放元数据（方式、对端设备 id……），绝不放任何内容或秘密。
    pub detail: Option<serde_json::Value>,
}

#[derive(Debug, Clone, Serialize)]
pub struct AuditEntry {
    pub id: i64,
    pub ts_ms: u64,
    pub event: String,
    pub account_id: Option<String>,
    pub device_id: Option<String>,
    /// 管理员发起的操作的操作者（升级之前的行和其余事件没有，不出现在 JSON 里）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub actor_id: Option<String>,
    pub ip_prefix: Option<String>,
    pub user_agent: Option<String>,
    pub detail: Option<serde_json::Value>,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct StoreStats {
    pub accounts: u64,
    pub devices: u64,
    pub db_size_bytes: u64,
}

/// 一条预览令牌（只有哈希，ADR-39）。`Debug` 不输出哈希。
#[derive(Clone)]
pub struct PreviewToken {
    pub token_hash: String,
    pub label: String,
    /// label 绑定的节点（daemon）。
    pub node_id: String,
    pub account_id: String,
    /// 签发它的设备。
    pub device_id: String,
    pub created_at_ms: u64,
    pub expires_at_ms: u64,
}

impl std::fmt::Debug for PreviewToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PreviewToken")
            .field("node_id", &self.node_id)
            .field("device_id", &self.device_id)
            .field("expires_at_ms", &self.expires_at_ms)
            .finish_non_exhaustive()
    }
}

/// 签发一条预览令牌的参数（`created_at_ms` 由 [`Store::issue_preview_token`] 的 `now_ms` 给）。
#[derive(Clone)]
pub struct NewPreviewToken {
    pub token_hash: String,
    pub label: String,
    pub node_id: String,
    pub account_id: String,
    pub device_id: String,
    pub expires_at_ms: u64,
}

/// 签发预览令牌时的上限（docs/spec/hub.md § 13.3）。
#[derive(Debug, Clone, Copy)]
pub struct PreviewIssueLimits {
    /// 一个节点最多绑定几个 label。
    pub labels_per_node: u32,
    /// 一台设备未过期的令牌最多几个，超过时删掉最旧的。
    pub tokens_per_device: u32,
}

/// [`Store::issue_preview_token`] 的结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IssueOutcome {
    Issued,
    /// label 已经绑定到别的节点。
    LabelTaken,
    /// label 是新的，但这个节点已经绑满了。
    TooManyLabels,
}

/// 邮箱验证码的用途：`Login` 用来登录，`Bind` 用来给已登录账号绑定 / 换绑邮箱。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EmailPurpose {
    Login,
    Bind,
}

impl EmailPurpose {
    pub fn as_str(self) -> &'static str {
        match self {
            EmailPurpose::Login => "login",
            EmailPurpose::Bind => "bind",
        }
    }
}

/// 库里的一条验证码（只有哈希）。`Debug` 不输出邮箱和哈希。
///
/// 同一组（邮箱，用途，账号）里可以同时有几条有效的码（[`Store::put_email_code`]）：登录码一组 = 一个邮箱，
/// 绑定码一组 = （发起绑定的账号，邮箱）。
#[derive(Clone)]
pub struct EmailCode {
    /// 规范化后的邮箱。
    pub email: String,
    pub purpose: EmailPurpose,
    /// `Bind` 时是发起绑定的账号；`Login` 时为 `None`。
    pub account_id: Option<String>,
    pub code_hash: String,
    pub expires_at_ms: u64,
    /// 这一条码已经被尝试了几次。
    pub attempts: u32,
    pub created_at_ms: u64,
}

impl std::fmt::Debug for EmailCode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EmailCode")
            .field("purpose", &self.purpose)
            .field("attempts", &self.attempts)
            .field("expires_at_ms", &self.expires_at_ms)
            .finish_non_exhaustive()
    }
}

/// [`Store::attempt_email_codes`] 交回来的一条码：刚被计过一次尝试的那一行。`id` 用来认领（[`Store::take_email_code`]）。
/// `Debug` 不输出哈希。
#[derive(Clone)]
pub struct CodeCandidate {
    pub id: i64,
    pub code_hash: String,
    /// 算上这一次提交，这条码已经被尝试了几次。
    pub attempts: u32,
}

impl std::fmt::Debug for CodeCandidate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CodeCandidate").field("id", &self.id).field("attempts", &self.attempts).finish_non_exhaustive()
    }
}

/// [`Store::create_account_with_email`] 的结果。
#[derive(Debug)]
pub enum CreateAccountOutcome {
    Created(Account),
    /// 邮箱已经属于别的账号（唯一约束），什么都没写。
    EmailTaken,
}

/// 给账号设邮箱的结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SetEmailOutcome {
    Done,
    /// 邮箱已经属于别的账号（唯一约束）。
    Taken,
}

/// 一条 Web Push 订阅（按设备存，一台设备一条）。`Debug` 不输出 endpoint 和密钥。
#[derive(Clone)]
pub struct PushSubscription {
    pub id: String,
    pub device_id: String,
    pub endpoint: String,
    pub p256dh: String,
    pub auth: String,
    pub created_at_ms: u64,
}

impl std::fmt::Debug for PushSubscription {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PushSubscription")
            .field("id", &self.id)
            .field("device_id", &self.device_id)
            .finish_non_exhaustive()
    }
}

/// 账号订阅列表里的一行：订阅 + 设备名。`Debug` 不输出 endpoint。
#[derive(Clone)]
pub struct PushSubscriptionRow {
    pub id: String,
    pub device_id: String,
    pub device_name: String,
    /// 只给 `Url` 解析出主机名用，不要整个打日志。
    pub endpoint: String,
    pub created_at_ms: u64,
}

impl std::fmt::Debug for PushSubscriptionRow {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PushSubscriptionRow")
            .field("id", &self.id)
            .field("device_id", &self.device_id)
            .finish_non_exhaustive()
    }
}

/// 通知偏好里的一行。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NotificationPref {
    pub category: NotifyCategory,
    pub push: bool,
    pub email: bool,
}

/// 新建设备时的配额上限（`multi`，来自 [`crate::config::QuotaLimits`]）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeviceLimits {
    /// 账号名下未吊销的设备数上限（所有种类，含 daemon）。
    pub devices: u32,
    /// 其中 daemon 的上限。
    pub daemons: u32,
}

/// 新建设备时撞上的是哪一项上限。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceLimit {
    Devices,
    Daemons,
}

/// [`Store::create_devices_within_limits`] 的结果。
#[derive(Debug)]
pub enum CreateDevicesOutcome {
    /// 全部建好了（顺序同传入）。
    Created(Vec<Device>),
    /// 会超出上限：一台都没建。
    Exceeded(DeviceLimit),
}

/// 账号的停用状态（docs/spec/hub.md § 2.7）。`Debug` 不输出备注（管理员写的、关于某个用户的文字）。
#[derive(Clone, PartialEq, Eq)]
pub struct Suspension {
    pub suspended_at_ms: u64,
    /// 操作者的账号 id。
    pub suspended_by: Option<String>,
    /// 管理员写给管理员看的备注。
    pub note: Option<String>,
}

impl std::fmt::Debug for Suspension {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Suspension")
            .field("suspended_at_ms", &self.suspended_at_ms)
            .field("suspended_by", &self.suspended_by)
            .field("note", &self.note.as_ref().map(|_| "…"))
            .finish()
    }
}

/// 一个账号单独设的配额（docs/spec/hub.md § 7.1）：每一项 `None` = 用全局默认（`ANYCON_QUOTA_*`）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct QuotaOverride {
    pub devices: Option<u32>,
    pub daemons: Option<u32>,
    pub connections: Option<u32>,
    pub daily_pairings: Option<u32>,
}

impl QuotaOverride {
    /// 四项都没设（库里没有这一行）。
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// 管理页审计列表的过滤条件（`GET /api/admin/audit`，docs/spec/hub.md § 2.4）：给了的每一项都要满足，都是正好相等。
#[derive(Debug, Clone, Default)]
pub struct AuditFilter {
    pub account_id: Option<String>,
    /// 事件名是其中之一；空 = 不限。
    pub events: Vec<String>,
    pub device_id: Option<String>,
    /// 操作者（`actor_id`）正好是这个账号。
    pub actor_id: Option<String>,
    /// 只要管理员发起的操作（`actor_id` 非空）。
    pub by_admin: bool,
    /// `ts_ms >= from_ms`。
    pub from_ms: Option<u64>,
    /// `ts_ms < to_ms`。
    pub to_ms: Option<u64>,
}

/// 管理页账号列表的过滤条件（`GET /api/admin/accounts`，ADR-68 第 2 条）。给了的每一项都要满足；过滤、排序、计数、
/// 分页都在 SQL 里做，不把账号表读进内存。
#[derive(Debug, Clone, Default)]
pub struct AccountFilter {
    /// 显示名或邮箱包含它（只有 ASCII 字母不区分大小写，`%`、`_` 是字面字符），或者账号 id 正好等于它。调用方已去掉首尾空白。
    pub query: Option<String>,
    /// `Some(true)` 只要被停用的，`Some(false)` 只要没停用的。
    pub suspended: Option<bool>,
    /// 只要有效管理员：库里的标记，或者邮箱在 [`AccountFilter::admin_emails`] 里。
    pub admins_only: bool,
    /// 算作管理员的邮箱（`multi` 的 `ANYCON_ADMIN_EMAILS`，规范化后的；`single` 是空的）。只在 `admins_only` 时用。
    pub admin_emails: Vec<String>,
    /// 只要有单独配额的（`account_quotas` 里有行）。
    pub custom_quota: bool,
    /// 只要 id 在这个集合里的（此刻有永久连接在线的账号，来自路由表）。`None` = 不限。
    pub online: Option<Vec<String>>,
}

/// 管理页账号列表的排序列。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccountSort {
    /// `created_at_ms, id`。
    Created,
    /// `last_seen_ms, id`（账号名下任一设备最近一次被看到的时间，0 = 从没有过）。
    LastSeen,
}

/// 账号列表的排序：列 + 方向。keyset 游标是这一列的值和 id。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AccountOrder {
    pub sort: AccountSort,
    pub desc: bool,
}

/// 管理页账号列表的一行：账号，加未吊销的设备数和最近在线时间。
#[derive(Debug, Clone)]
pub struct AdminAccountRow {
    pub account: Account,
    /// 未吊销的设备数。
    pub devices: u32,
    /// `accounts.last_seen_ms`：0 = 从没被看到过。
    pub last_seen_ms: u64,
}

impl AdminAccountRow {
    /// 这一行在当前排序列上的值（算 keyset 游标用）。
    pub fn sort_key(&self, sort: AccountSort) -> u64 {
        match sort {
            AccountSort::Created => self.account.created_at_ms,
            AccountSort::LastSeen => self.last_seen_ms,
        }
    }
}

/// `/api/admin/status` 里来自库的数字。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AdminStats {
    pub accounts: u64,
    pub suspended: u64,
    /// 有单独配额的账号。
    pub custom_quota: u64,
    /// `created_at_ms` 在最近 24 小时 / 7 天 / 30 天之内的账号。
    pub new_24h: u64,
    pub new_7d: u64,
    pub new_30d: u64,
    /// 未吊销的设备。
    pub devices: u64,
    /// `hub_audit` 的行数（一次 `COUNT(*)`）。
    pub audit_rows: u64,
    pub db_size_bytes: u64,
}

/// [`Store::admin_stats`] 里「新增」的三个窗口。
const NEW_ACCOUNT_WINDOWS_MS: [u64; 3] = [24 * 3600 * 1000, 7 * 24 * 3600 * 1000, 30 * 24 * 3600 * 1000];

/// 「新增账号」三个窗口的起点（`now_ms` 往回 24 小时 / 7 天 / 30 天）。
fn new_account_since(now_ms: u64) -> [i64; 3] {
    NEW_ACCOUNT_WINDOWS_MS.map(|w| now_ms.saturating_sub(w) as i64)
}

/// 字符串列表写成 JSON 数组（SQLite 用 `json_each(?)` 把它展开成集合，几万个 id 也只是一个参数）。
fn json_list(items: &[String]) -> String {
    serde_json::to_string(items).unwrap_or_else(|_| "[]".into())
}

impl Sample {
    /// 按 [`sample_columns!`] 的顺序展开成整数，写库用。
    fn values(&self) -> [i64; 21] {
        let mut out = [0i64; 21];
        let gauges = [
            self.ts_ms,
            self.online_accounts,
            self.online_devices,
            self.online_daemons,
            self.online_clients,
            self.connections,
            self.previews,
            self.accounts,
            self.devices,
        ];
        for (slot, v) in out.iter_mut().zip(gauges.into_iter().chain(Counter::ALL.map(|c| self.counters.get(c)))) {
            *slot = i64::try_from(v).unwrap_or(i64::MAX);
        }
        out
    }

    /// [`Sample::values`] 的反过来（读库用）。
    fn from_values(v: [u64; 21]) -> Sample {
        let mut counters = CounterValues::default();
        for (i, c) in Counter::ALL.into_iter().enumerate() {
            counters.set(c, v[9 + i]);
        }
        Sample {
            ts_ms: v[0],
            online_accounts: v[1],
            online_devices: v[2],
            online_daemons: v[3],
            online_clients: v[4],
            connections: v[5],
            previews: v[6],
            accounts: v[7],
            devices: v[8],
            counters,
        }
    }
}

/// [`sample_columns!`] 里的列名，按顺序（读库时按名字取列）。
const SAMPLE_COLUMNS: [&str; 21] = [
    "ts_ms",
    "online_accounts",
    "online_devices",
    "online_daemons",
    "online_clients",
    "connections",
    "previews",
    "accounts",
    "devices",
    "login_ok",
    "login_fail",
    "accounts_created",
    "ws_auth_fail",
    "rate_limited",
    "quota_rejected",
    "envelopes_forwarded",
    "envelopes_undelivered",
    "emails_sent",
    "emails_failed",
    "pushes_sent",
    "pushes_failed",
];

pub fn category_to_str(c: NotifyCategory) -> &'static str {
    match c {
        NotifyCategory::PermissionRequested => "permission_requested",
        NotifyCategory::TurnFinished => "turn_finished",
        NotifyCategory::Error => "error",
        NotifyCategory::SessionIdle => "session_idle",
        NotifyCategory::FollowUp => "follow_up",
        NotifyCategory::TwinQuestion => "twin_question",
        NotifyCategory::FlowWaiting => "flow_waiting",
        NotifyCategory::EnrollRequested => "enroll_requested",
        NotifyCategory::Security => "security",
    }
}

pub fn category_from_str(s: &str) -> Option<NotifyCategory> {
    Some(match s {
        "permission_requested" => NotifyCategory::PermissionRequested,
        "turn_finished" => NotifyCategory::TurnFinished,
        "error" => NotifyCategory::Error,
        "session_idle" => NotifyCategory::SessionIdle,
        "follow_up" => NotifyCategory::FollowUp,
        "twin_question" => NotifyCategory::TwinQuestion,
        "flow_waiting" => NotifyCategory::FlowWaiting,
        "enroll_requested" => NotifyCategory::EnrollRequested,
        "security" => NotifyCategory::Security,
        _ => return None,
    })
}

pub fn kind_to_str(kind: DeviceKind) -> &'static str {
    match kind {
        DeviceKind::Daemon => "daemon",
        DeviceKind::Web => "web",
        DeviceKind::Cli => "cli",
        DeviceKind::Sdk => "sdk",
        DeviceKind::Twin => "twin",
        DeviceKind::Mirror => "mirror",
        // 认证时就拒绝了不认识的种类，不会走到存储；这里只让匹配完整
        DeviceKind::Unknown => "unknown",
    }
}

pub fn kind_from_str(s: &str) -> StoreResult<DeviceKind> {
    Ok(match s {
        "daemon" => DeviceKind::Daemon,
        "web" => DeviceKind::Web,
        "cli" => DeviceKind::Cli,
        "sdk" => DeviceKind::Sdk,
        "twin" => DeviceKind::Twin,
        "mirror" => DeviceKind::Mirror,
        other => return Err(StoreError::Corrupt(format!("unknown device kind {other:?}"))),
    })
}

#[async_trait]
pub trait Store: Send + Sync + 'static {
    /// 后端的名字：`sqlite` / `postgres`（`/api/admin/status.storage.backend`）。
    fn backend_name(&self) -> &'static str;
    /// `/readyz`：数据库可用。
    async fn ping(&self) -> StoreResult<()>;
    async fn stats(&self) -> StoreResult<StoreStats>;

    // ---- 账号 ----
    async fn create_account(&self, display_name: &str, is_admin: bool, now_ms: u64) -> StoreResult<Account>;
    /// 建一个账号，并在**同一个事务**里把它的 id 写进 `kv[kv_key]`：要么账号和记录都在，要么都没有（bootstrap 管理员用它——
    /// 两步分开写的话，中间崩溃会留下一个没人记得的管理员账号，下次启动又建一个）。
    async fn create_account_and_record_id(
        &self,
        display_name: &str,
        is_admin: bool,
        kv_key: &str,
        now_ms: u64,
    ) -> StoreResult<Account>;
    /// 建一个普通账号（非管理员），可以直接带一个**已验证**的邮箱（规范化后的）：自助注册（`multi`）用它。
    /// 邮箱已被占用 → [`CreateAccountOutcome::EmailTaken`]，什么都不写——并发的两次注册靠唯一索引分出胜负。
    async fn create_account_with_email(
        &self,
        display_name: &str,
        email: Option<&str>,
        now_ms: u64,
    ) -> StoreResult<CreateAccountOutcome>;
    async fn get_account(&self, id: &str) -> StoreResult<Option<Account>>;
    /// single 模式的管理员账号（最早创建的 `is_admin`）。
    async fn first_admin(&self) -> StoreResult<Option<Account>>;
    async fn update_display_name(&self, id: &str, display_name: &str) -> StoreResult<()>;
    /// 最早创建的在前（`created_at_ms, id`）。`after` 是上一页最后一项的 `(created_at_ms, id)`，从它之后继续。
    async fn list_accounts(&self, limit: u32, after: Option<(u64, String)>) -> StoreResult<Vec<Account>>;

    // ---- 邮箱（ADR-37） ----
    /// 按规范化后的邮箱找账号。
    async fn find_account_by_email(&self, email: &str) -> StoreResult<Option<Account>>;
    /// 设置（`Some`）或清除（`None`）账号的邮箱。邮箱已被别的账号占用返回 [`SetEmailOutcome::Taken`]。
    async fn set_account_email(&self, account_id: &str, email: Option<&str>) -> StoreResult<SetEmailOutcome>;
    /// 登记一条验证码。同一组（邮箱，用途，账号）里最多留 `keep` 条：先清掉这一组里已经过期的，再把最旧的顶掉。
    /// 新码**不会**让还没过期的旧码作废——别人请求新码顶不掉你手里那个。
    async fn put_email_code(&self, code: EmailCode, keep: u32) -> StoreResult<()>;
    /// 这个（邮箱，用途）下所有账号的码，最旧的在前（诊断和测试用，验证走 [`Store::attempt_email_codes`]）。
    async fn list_email_codes(&self, email: &str, purpose: EmailPurpose) -> StoreResult<Vec<EmailCode>>;
    /// 一次验证提交：**一条语句**里给这一组（邮箱，用途，账号）所有没过期、还没用完 `max_attempts` 次的码各计一次尝试，
    /// 并把刚被计过数的这几行交回来（没有可猜的码就是空）。计数和取码是同一个原子操作，所以并发的猜测一共也只有
    /// `max_attempts` 次比较的机会；调用方拿交回来的哈希比较，不会再碰到「比较的是旧行、次数记在新行上」。
    /// 顺手清掉这一组里过期的；次数用完的由调用方比较失败之后按 `id` 删（`attempts` 随行交回）。
    async fn attempt_email_codes(
        &self,
        email: &str,
        purpose: EmailPurpose,
        account_id: Option<&str>,
        now_ms: u64,
        max_attempts: u32,
    ) -> StoreResult<Vec<CodeCandidate>>;
    /// 按 id 删除一条验证码，返回它是否还在。比对成功时用它「认领」：并发的两个验证请求只有一个能拿到 `true`。
    async fn take_email_code(&self, id: i64) -> StoreResult<bool>;
    async fn purge_expired_email_codes(&self, now_ms: u64) -> StoreResult<u64>;

    // ---- Web Push 订阅 ----
    /// 一台设备只留一条：已有的被顶掉（换新 id）。
    async fn upsert_push_subscription(
        &self,
        device_id: &str,
        endpoint: &str,
        p256dh: &str,
        auth: &str,
        now_ms: u64,
    ) -> StoreResult<PushSubscription>;
    /// 账号名下（未吊销设备）的全部订阅，带设备名。
    async fn list_push_subscriptions(&self, account_id: &str) -> StoreResult<Vec<PushSubscriptionRow>>;
    async fn get_push_subscription_of_device(&self, device_id: &str) -> StoreResult<Option<PushSubscription>>;
    /// 删账号名下的一条订阅。
    async fn delete_push_subscription(&self, account_id: &str, id: &str) -> StoreResult<bool>;
    /// 按订阅 id 删（推送服务回 404 / 410 时）。用 id 而不是设备 id：这期间设备可能已经换了新订阅，不能误删。
    async fn delete_push_subscription_by_id(&self, id: &str) -> StoreResult<bool>;

    // ---- 通知偏好 ----
    /// 库里存着的行（没有行的类别用默认值，由调用方补）。
    async fn get_notification_prefs(&self, account_id: &str) -> StoreResult<Vec<NotificationPref>>;
    async fn set_notification_prefs(&self, account_id: &str, prefs: &[NotificationPref]) -> StoreResult<()>;

    // ---- 登录 token ----
    async fn create_account_token(
        &self,
        account_id: &str,
        label: &str,
        token_hash: &str,
        now_ms: u64,
    ) -> StoreResult<AccountToken>;
    async fn list_account_tokens(&self, account_id: &str) -> StoreResult<Vec<AccountToken>>;
    async fn delete_account_token(&self, account_id: &str, id: &str) -> StoreResult<bool>;
    /// 按哈希找账号，并刷新 `last_used_ms`。
    async fn find_account_by_token_hash(&self, token_hash: &str, now_ms: u64) -> StoreResult<Option<Account>>;

    // ---- 浏览器会话 ----
    async fn create_web_session(
        &self,
        account_id: &str,
        token_hash: &str,
        user_agent: &str,
        ip_prefix: &str,
        now_ms: u64,
        expires_at_ms: u64,
    ) -> StoreResult<WebSession>;
    /// 只返回未过期的会话及其账号。
    async fn find_web_session(&self, token_hash: &str, now_ms: u64) -> StoreResult<Option<(WebSession, Account)>>;
    async fn touch_web_session(&self, id: &str, now_ms: u64, expires_at_ms: u64) -> StoreResult<()>;
    async fn list_web_sessions(&self, account_id: &str, now_ms: u64) -> StoreResult<Vec<WebSession>>;
    async fn delete_web_session(&self, account_id: &str, id: &str) -> StoreResult<bool>;
    async fn delete_web_session_by_hash(&self, token_hash: &str) -> StoreResult<bool>;
    async fn delete_web_sessions_of_account(&self, account_id: &str) -> StoreResult<u64>;
    async fn purge_expired_web_sessions(&self, now_ms: u64) -> StoreResult<u64>;

    // ---- OAuth 身份与授权 state（GitHub、Google） ----
    /// 按（提供方，提供方的用户 id）找身份。
    async fn find_identity(&self, provider: &str, subject: &str) -> StoreResult<Option<Identity>>;
    /// 账号的全部身份，先绑定的在前。
    async fn list_identities(&self, account_id: &str) -> StoreResult<Vec<Identity>>;
    /// 把身份绑到账号上。一个账号在一个提供方最多一个身份、一个外部身份只属于一个账号，由库里的唯一约束保证，
    /// 判断和写入是一个原子操作（见 [`LinkIdentityOutcome`]）。
    async fn link_identity(
        &self,
        account_id: &str,
        provider: &str,
        subject: &str,
        now_ms: u64,
    ) -> StoreResult<LinkIdentityOutcome>;
    /// 解绑账号在这个提供方的身份，返回原来有没有。
    async fn unlink_identity(&self, account_id: &str, provider: &str) -> StoreResult<bool>;
    /// 原子地「建账号 + 绑身份（+ 带邀请码时兑换邀请）」：任何一步失败都什么都不留（不会有绑不上身份的空账号，
    /// 也不会白白用掉一个邀请）。
    async fn create_account_with_identity(
        &self,
        new: NewIdentityAccount<'_>,
        now_ms: u64,
    ) -> StoreResult<IdentityAccountOutcome>;
    /// 登记一次授权流程（state 的哈希、用途、PKCE verifier……）。
    async fn put_oauth_state(&self, state: NewOAuthState, now_ms: u64) -> StoreResult<()>;
    /// 原子地取走一次授权流程（单次使用）：行被删掉，已过期的也一样，但过期的返回 `None`。
    async fn take_oauth_state(&self, state_hash: &str, now_ms: u64) -> StoreResult<Option<OAuthState>>;
    /// 删掉所有过期的授权 state。
    async fn purge_expired_oauth_states(&self, now_ms: u64) -> StoreResult<u64>;

    // ---- 邀请 ----
    async fn create_invite(
        &self,
        created_by: &str,
        code_hash: &str,
        note: Option<&str>,
        now_ms: u64,
        expires_at_ms: u64,
    ) -> StoreResult<Invite>;
    /// 最新的在前（`created_at_ms DESC, id DESC`）。`after` 是上一页最后一项的 `(created_at_ms, id)`，从它之后继续。
    async fn list_invites(&self, limit: u32, after: Option<(u64, String)>) -> StoreResult<Vec<Invite>>;
    async fn delete_invite(&self, id: &str) -> StoreResult<bool>;
    /// 原子地「校验邀请 + 建账号 + 标记已用」。
    async fn redeem_invite(&self, code_hash: &str, display_name: &str, now_ms: u64) -> StoreResult<RedeemOutcome>;

    // ---- 设备 ----
    async fn create_device(&self, device: NewDevice, now_ms: u64) -> StoreResult<Device>;
    async fn get_device(&self, id: &str) -> StoreResult<Option<Device>>;
    /// 按 token 哈希找设备：当前 token，或轮换之前的上一个 token（只在它的宽限截止时间 `now_ms` 之前）。
    /// 不看吊销：调用方自己比较 `revoked_at_ms`（吊销之后新旧 token 都认得出是哪台设备，认证时才能回 `revoked`）。
    async fn find_device_by_token_hash(&self, token_hash: &str, now_ms: u64) -> StoreResult<Option<Device>>;
    /// 轮换设备 token（docs/spec/hub.md § 5）：**一条语句**里把 `new_token_hash` 写成当前 token，原来的当前 token 记为
    /// 「上一个」并在 `now_ms + grace_ms` 之前继续有效，再记下轮换时间。
    ///
    /// 只有请求方认证用的 token 就是**当前** token（哈希是 `current_token_hash`）才轮换：在宽限期里用上一个 token 连上来的连接
    /// 活得过宽限期，不能让旧 token 的持有者靠它把设备抢走。其余情况都不改任何东西：设备已吊销 / 不存在返回
    /// [`RotateOutcome::Unavailable`]；`current_token_hash` 已经不是当前 token 返回 [`RotateOutcome::Stale`]；
    /// 距离上一次轮换不到 `min_interval_ms` 返回 [`RotateOutcome::TooSoon`]（`Stale` 优先）。
    /// 检查和写入在同一条 `UPDATE` 里，并发的请求只有一个能成功。
    async fn rotate_device_token(
        &self,
        id: &str,
        current_token_hash: &str,
        new_token_hash: &str,
        now_ms: u64,
        grace_ms: u64,
        min_interval_ms: u64,
    ) -> StoreResult<RotateOutcome>;
    /// 账号下未吊销的设备。
    async fn list_devices(&self, account_id: &str) -> StoreResult<Vec<Device>>;
    async fn rename_device(&self, id: &str, name: &str) -> StoreResult<()>;
    /// 记下设备此刻被看到：`last_seen_ms = now_ms`，`last_ip_prefix = ip_prefix`（覆盖，只留最近一次）；
    /// 它的账号的 `accounts.last_seen_ms` 也推到 `now_ms`（只增不减）。
    /// 已吊销的设备不动（吊销时留下的值原样保留），账号也不动；设备不存在什么都不做。
    async fn touch_device_seen(&self, id: &str, ip_prefix: &str, now_ms: u64) -> StoreResult<()>;
    /// 同 [`Store::touch_device_seen`]，一次处理一批（连着的设备定期刷新用）。按设备 id 的字节序分块写，每块一个事务，
    /// 每块写完再更新这些设备的账号的 `last_seen_ms`；中途失败时已经写完的块保留（刷新是幂等的，下一轮再写）。
    async fn touch_devices_seen(&self, seen: &[DeviceSeen], now_ms: u64) -> StoreResult<()>;
    /// 置 `revoked_at_ms` 并删除其全部配对、push 订阅，以及它签发的预览令牌和（它是节点时）它的全部预览 label 与令牌；
    /// 返回被删配对的另一端。设备不存在或已吊销返回空。
    async fn revoke_device(&self, id: &str, now_ms: u64) -> StoreResult<Vec<String>>;

    // ---- 配对 ----
    async fn insert_pairing(&self, a: &str, b: &str, now_ms: u64) -> StoreResult<()>;
    async fn peers_of(&self, device_id: &str) -> StoreResult<Vec<String>>;
    async fn is_paired(&self, a: &str, b: &str) -> StoreResult<bool>;
    /// 账号下所有配对（归一化顺序的两端）。
    async fn list_pairings_of_account(&self, account_id: &str) -> StoreResult<Vec<(String, String)>>;

    // ---- 预览（ADR-39，docs/spec/hub.md § 13） ----
    /// 原子地「绑定 label（第一次见到时）+ 签发令牌 + 清理这台设备的旧令牌」。
    /// label 已绑定到别的节点 → [`IssueOutcome::LabelTaken`]；label 是新的但节点已绑满 → [`IssueOutcome::TooManyLabels`]；
    /// 这两种情况下什么都不写。成功后这台设备未过期的令牌超过 `limits.tokens_per_device` 的，从最旧的开始删。
    async fn issue_preview_token(
        &self,
        token: NewPreviewToken,
        now_ms: u64,
        limits: PreviewIssueLimits,
    ) -> StoreResult<IssueOutcome>;
    /// 按哈希找令牌，**不看是否过期**（调用方比较 `expires_at_ms`）。
    async fn find_preview_token(&self, token_hash: &str) -> StoreResult<Option<PreviewToken>>;
    /// 令牌还在库里且没过期：已建立的预览连接用它周期性复核（令牌被删就关连接）。
    async fn preview_token_valid(&self, token_hash: &str, now_ms: u64) -> StoreResult<bool>;
    /// 删掉所有过期的令牌（label 的绑定保留）。返回删了几条。
    async fn purge_expired_preview_tokens(&self, now_ms: u64) -> StoreResult<u64>;
    /// 节点已绑定的 label，按绑定时间。
    async fn list_preview_labels(&self, node_id: &str) -> StoreResult<Vec<String>>;
    /// 设备签发的、库里还有的令牌（含过期未清的），按签发时间。
    async fn list_preview_tokens_of_device(&self, device_id: &str) -> StoreResult<Vec<PreviewToken>>;

    // ---- Webhook 入口 ----
    async fn register_webhook_route(
        &self,
        account: &str,
        node: &str,
        registration: &anycon_protocol::webhook::RouteRegistration,
        now_ms: u64,
    ) -> StoreResult<bool>;
    async fn authorize_webhook_route(
        &self,
        route: &str,
        bearer_hash: Option<&str>,
    ) -> StoreResult<Option<anycon_protocol::webhook::RouteOwner>>;
    async fn issue_webhook_ticket(&self, ticket: NewWebhookTicket<'_>) -> StoreResult<bool>;
    async fn list_webhook_routes(
        &self,
        account: &str,
        after: &str,
    ) -> StoreResult<Vec<anycon_protocol::webhook::RouteEntry>>;
    async fn revoke_webhook_route(
        &self,
        account: &str,
        node: Option<&str>,
        route: &str,
        now_ms: u64,
    ) -> StoreResult<bool>;
    async fn confirm_webhook_revocation(&self, route: &str, node: &str, proof_hash: &str) -> StoreResult<bool>;

    // ---- 审计 ----
    async fn insert_audit(&self, entry: NewAudit, now_ms: u64) -> StoreResult<()>;
    /// 最新的在前（`id DESC`）。`before_id` 是上一页最后一项的 id。
    async fn list_audit(&self, limit: u32, before_id: Option<i64>) -> StoreResult<Vec<AuditEntry>> {
        self.list_audit_where(limit, before_id, &AuditFilter::default()).await
    }
    /// 同 [`Store::list_audit`]，只要满足 `filter` 的行（管理页按账号、事件、设备、操作者、时间范围看）。
    async fn list_audit_where(
        &self,
        limit: u32,
        before_id: Option<i64>,
        filter: &AuditFilter,
    ) -> StoreResult<Vec<AuditEntry>>;
    async fn purge_audit_before(&self, ts_ms: u64) -> StoreResult<u64>;

    // ---- 管理控制台（ADR-68，docs/spec/hub.md § 2.4、§ 8） ----
    /// 管理页账号列表：满足 `filter` 的账号按 `order` 排，keyset 分页（`after` 是上一页最后一项的 `(排序列的值, id)`）。
    async fn admin_list_accounts(
        &self,
        filter: &AccountFilter,
        order: AccountOrder,
        limit: u32,
        after: Option<(u64, String)>,
    ) -> StoreResult<Vec<AdminAccountRow>>;
    /// 满足 `filter` 的账号有多少（`X-Total-Count`）。
    async fn admin_count_accounts(&self, filter: &AccountFilter) -> StoreResult<u64>;
    /// 一个账号的列表行（详情、授予管理员、停用的响应）。不存在是 `None`。
    async fn admin_account_row(&self, account_id: &str) -> StoreResult<Option<AdminAccountRow>>;
    /// 管理页状态里来自库的数字（`now_ms` 用来算「最近新增」）。
    async fn admin_stats(&self, now_ms: u64) -> StoreResult<AdminStats>;
    /// 写一行采样。同一个 `ts_ms` 已经有了就什么都不做。
    async fn insert_sample(&self, sample: &Sample) -> StoreResult<()>;
    /// `ts_ms >= from_ms` 的采样，按 `ts_ms` 升序。
    async fn list_samples(&self, from_ms: u64) -> StoreResult<Vec<Sample>>;
    /// 删掉 `ts_ms < ts_ms` 的采样，返回删了几行。
    async fn purge_samples_before(&self, ts_ms: u64) -> StoreResult<u64>;

    // ---- kv ----
    async fn kv_get(&self, key: &str) -> StoreResult<Option<String>>;
    async fn kv_set(&self, key: &str, value: &str) -> StoreResult<()>;

    // ---- multi：配额、账号删除、管理员标记 ----
    /// 账号名下未吊销的设备数，和其中 daemon 的数：`(devices, daemons)`。
    async fn count_devices(&self, account_id: &str) -> StoreResult<(u32, u32)>;
    /// 原子地「按配额检查 + 建设备」：`devices` 全建好，或者（会超出上限）一台都不建。
    ///
    /// 检查和插入在同一个写事务里，数的是库里**此刻**未吊销的设备（包括同一事务里前面刚插入的），所以并发的两次
    /// 配对 / 接入收尾对同一个账号不会一起冲过上限。`devices` 可以是几个账号的，每台按自己的账号数。
    /// `limits` 是全局默认；账号在 `account_quotas` 里单独设了的项以那里为准，在同一个事务里读。
    async fn create_devices_within_limits(
        &self,
        devices: Vec<NewDevice>,
        limits: DeviceLimits,
        now_ms: u64,
    ) -> StoreResult<CreateDevicesOutcome>;
    /// 设置 / 清除库里的管理员标记（不碰 `ANYCON_ADMIN_EMAILS` 派生的管理员）。账号不存在返回 `false`。
    async fn set_account_admin(&self, account_id: &str, is_admin: bool) -> StoreResult<bool>;
    /// 删账号：一个事务里删这个账号的 `hub_audit` 行、它兑换过的邀请（外键是 `SET NULL`，留着的话
    /// `used_by IS NULL` 会让这张邀请重新变得可用）、以它的邮箱发的登录码，然后删账号本身（其余表由外键级联删），
    /// 最后写入 `tombstone`（唯一留下的审计行）。账号不存在返回 `false`，什么都不写。
    async fn delete_account(&self, account_id: &str, tombstone: NewAudit, now_ms: u64) -> StoreResult<bool>;

    // ---- 管理员的账号处置：停用、单独配额（ADR-67，docs/spec/hub.md § 2.7、§ 7.1） ----
    /// 停用账号：一个事务里写停用的三列，并删掉这个账号的全部浏览器会话和预览令牌（预览 label 的绑定留着）。
    /// 已经停用的账号只替换备注，停用时间和操作者不动（会话和令牌照样再删一遍，停用期间本来也不该有）。
    /// 账号不存在返回 `None`，什么都不写；否则返回这一次是不是从「没停用」变成「停用」。
    async fn suspend_account(
        &self,
        account_id: &str,
        by: &str,
        note: Option<&str>,
        now_ms: u64,
    ) -> StoreResult<Option<bool>>;
    /// 恢复：清掉停用的三列。账号不存在返回 `None`；否则返回原来是不是停用的。
    async fn unsuspend_account(&self, account_id: &str) -> StoreResult<Option<bool>>;
    /// 账号的停用状态；没停用（或账号不存在）是 `None`。
    async fn get_suspension(&self, account_id: &str) -> StoreResult<Option<Suspension>>;
    /// 全部被停用的账号：`(账号 id, 停用时间)`。hub 启动时用它填内存里的集合。
    async fn list_suspended_accounts(&self) -> StoreResult<Vec<(String, u64)>>;
    /// 账号单独设的配额（没设过是全 `None`）。
    async fn get_account_quota(&self, account_id: &str) -> StoreResult<QuotaOverride>;
    /// 整体替换账号单独设的配额；`quota` 四项全空时删掉这一行。账号不存在返回 `false`，什么都不写。
    async fn set_account_quota(
        &self,
        account_id: &str,
        quota: QuotaOverride,
        by: &str,
        now_ms: u64,
    ) -> StoreResult<bool>;
    /// 全部单独设过的配额。hub 启动时用它填内存里的那一份。
    async fn list_account_quotas(&self) -> StoreResult<Vec<(String, QuotaOverride)>>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn postgres_urls_are_told_apart_by_their_scheme_only() {
        for url in ["postgres://u@h/db", "postgresql://u@h/db", "POSTGRES://u@h/db", "  postgresql:///db"] {
            assert!(is_postgres_url(url), "{url}");
        }
        for url in ["sqlite://x.db", "sqlite:x.db", "postgresx://h", "mysql://h", "/srv/postgres://", ""] {
            assert!(!is_postgres_url(url), "{url}");
        }
    }

    #[tokio::test]
    async fn open_picks_the_backend_from_the_url() {
        let dir = tempfile::tempdir().unwrap();
        // 没设：数据目录里的 SQLite
        open(None, dir.path()).await.unwrap().ping().await.unwrap();
        assert!(dir.path().join("hub.db").exists());
        // postgres:// 走 Postgres（端口 1 上没有服务，所以是连接错误，不是「不认识的协议」）
        let err = open(Some("postgres://u:pw@127.0.0.1:1/db"), dir.path()).await.err().expect("unreachable");
        assert!(err.to_string().contains("cannot connect to Postgres at 127.0.0.1:1/db"), "{err}");
        let err = open(Some("postgresql://u:pw@127.0.0.1:1/db"), dir.path()).await.err().expect("unreachable");
        assert!(err.to_string().contains("cannot connect to Postgres"), "{err}");
        // 别的协议：报错并说明认哪几种
        let err = open(Some("mysql://u@h/db"), dir.path()).await.err().expect("rejected");
        assert!(err.to_string().contains("sqlite://") && err.to_string().contains("postgres://"), "{err}");
    }

    /// 两个后端的迁移一一对应：同样的编号和名字。以后加迁移，两边按同一个编号各加一份。
    #[test]
    fn both_backends_have_the_same_migrations() {
        let list = |backend: &str| -> Vec<String> {
            let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("migrations").join(backend);
            let mut names: Vec<String> = std::fs::read_dir(&dir)
                .unwrap_or_else(|e| panic!("{}: {e}", dir.display()))
                .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
                .collect();
            names.sort();
            names
        };
        let (sqlite, postgres) = (list("sqlite"), list("postgres"));
        assert!(sqlite.len() >= 3, "{sqlite:?}");
        assert_eq!(sqlite, postgres, "migrations/sqlite and migrations/postgres must have the same files");
        for (i, name) in sqlite.iter().enumerate() {
            let expected = format!("{:04}_", i + 1);
            assert!(name.starts_with(&expected) && name.ends_with(".sql"), "{name}: numbered without gaps from 0001");
        }
    }
}
