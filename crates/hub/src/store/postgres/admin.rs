//! Postgres 实现里管理员的账号处置（ADR-67，docs/spec/hub.md § 2.7、§ 7.1）：账号停用、单独配额；
//! 以及管理控制台的读（ADR-68）：账号列表的过滤 / 排序 / 计数、状态里的数字、采样表。
//!
//! 和 `multi.rs` 一样，`Store` 里对应的方法只是转到这里。并发语义见 `postgres.rs` 开头的表。

use sqlx::Row;

use super::{account_from, be, cursor, nul_opt, s_opt, u, u_opt, PostgresStore};
use crate::store::{
    like_contains, new_account_since, AccountFilter, AccountOrder, AccountSort, AdminAccountRow, AdminStats,
    QuotaOverride, Sample, StoreResult, Suspension, SAMPLE_COLUMNS,
};

/// 账号列表的过滤条件（`$1`–`$7`，绑定见 [`FilterBinds`]）。和 SQLite 版的规则一样：只有 ASCII 字母不区分大小写，所以用
/// `translate()` 只折叠 `A`–`Z`（`lower()` 会随数据库的 locale 折叠非 ASCII 字符）。集合参数是 `TEXT[]`，`= ANY(…)`。
macro_rules! account_filter {
    () => {
        "($1::TEXT IS NULL OR id = $1 \
            OR translate(display_name, 'ABCDEFGHIJKLMNOPQRSTUVWXYZ', 'abcdefghijklmnopqrstuvwxyz') LIKE $2 ESCAPE '\\' \
            OR translate(email, 'ABCDEFGHIJKLMNOPQRSTUVWXYZ', 'abcdefghijklmnopqrstuvwxyz') LIKE $2 ESCAPE '\\') \
         AND ($3::BOOLEAN IS NULL OR $3 = (suspended_at_ms IS NOT NULL)) \
         AND (NOT $4::BOOLEAN OR is_admin OR email = ANY($5::TEXT[])) \
         AND (NOT $6::BOOLEAN OR id IN (SELECT account_id FROM account_quotas)) \
         AND ($7::TEXT[] IS NULL OR id = ANY($7::TEXT[]))"
    };
}

/// 列表行的列：账号、`last_seen_ms`、未吊销的设备数。
macro_rules! account_row_select {
    () => {
        "SELECT id, display_name, email, is_admin, created_at_ms, last_seen_ms, \
         (SELECT COUNT(*) FROM devices d WHERE d.account_id = accounts.id AND d.revoked_at_ms IS NULL) AS devices \
         FROM accounts "
    };
}

/// 一种排序的分页查询（同 SQLite 版）。`id` 的比较和排序用 `COLLATE "C"`，和 Rust 里按字节比较一致。
macro_rules! account_page {
    ($col:literal, $cmp:literal, $dir:literal) => {
        concat!(
            account_row_select!(),
            "WHERE ",
            account_filter!(),
            " AND ($8::BIGINT IS NULL OR (",
            $col,
            ", id COLLATE \"C\") ",
            $cmp,
            " ($8::BIGINT, $9::TEXT)) ORDER BY ",
            $col,
            " ",
            $dir,
            ", id COLLATE \"C\" ",
            $dir,
            " LIMIT $10"
        )
    };
}

const PAGE_CREATED_ASC: &str = account_page!("created_at_ms", ">", "ASC");
const PAGE_CREATED_DESC: &str = account_page!("created_at_ms", "<", "DESC");
const PAGE_LAST_SEEN_ASC: &str = account_page!("last_seen_ms", ">", "ASC");
const PAGE_LAST_SEEN_DESC: &str = account_page!("last_seen_ms", "<", "DESC");

/// [`account_filter!`] 的七个参数。
struct FilterBinds<'a> {
    query: Option<&'a str>,
    pattern: Option<String>,
    suspended: Option<bool>,
    admins_only: bool,
    admin_emails: &'a [String],
    custom_quota: bool,
    online: Option<&'a [String]>,
}

impl<'a> FilterBinds<'a> {
    fn new(f: &'a AccountFilter) -> Self {
        let query = f.query.as_deref().map(str::trim).filter(|q| !q.is_empty());
        Self {
            query,
            pattern: query.map(|q| like_contains(&q.to_ascii_lowercase())),
            suspended: f.suspended,
            admins_only: f.admins_only,
            admin_emails: &f.admin_emails,
            custom_quota: f.custom_quota,
            online: f.online.as_deref(),
        }
    }

    fn bind<'q>(
        &'q self,
        q: sqlx::query::Query<'q, sqlx::Postgres, sqlx::postgres::PgArguments>,
    ) -> sqlx::query::Query<'q, sqlx::Postgres, sqlx::postgres::PgArguments> {
        q.bind(self.query)
            .bind(self.pattern.as_deref())
            .bind(self.suspended)
            .bind(self.admins_only)
            .bind(self.admin_emails)
            .bind(self.custom_quota)
            .bind(self.online)
    }
}

fn admin_row_from(row: &sqlx::postgres::PgRow) -> StoreResult<AdminAccountRow> {
    let devices: i64 = row.try_get("devices").map_err(be)?;
    Ok(AdminAccountRow {
        account: account_from(row)?,
        devices: u32::try_from(devices.max(0)).unwrap_or(u32::MAX),
        last_seen_ms: u(row, "last_seen_ms")?,
    })
}

/// 库里的配额列（`INTEGER`，可空）读成 `u32`。负数当作没设（应用层只写 1–10000）。
fn quota_col(row: &sqlx::postgres::PgRow, col: &str) -> StoreResult<Option<u32>> {
    let v: Option<i32> = row.try_get(col).map_err(be)?;
    Ok(v.and_then(|v| u32::try_from(v).ok()))
}

fn quota_from(row: &sqlx::postgres::PgRow) -> StoreResult<QuotaOverride> {
    Ok(QuotaOverride {
        devices: quota_col(row, "devices")?,
        daemons: quota_col(row, "daemons")?,
        connections: quota_col(row, "connections")?,
        daily_pairings: quota_col(row, "daily_pairings")?,
    })
}

/// 配额值写进 `INTEGER`。应用层只写 1–10000，超出 `i32` 的不会出现；万一出现按上限存。
fn quota_bind(v: Option<u32>) -> Option<i32> {
    v.map(|v| i32::try_from(v).unwrap_or(i32::MAX))
}

impl PostgresStore {
    async fn account_exists(&self, account_id: &str) -> StoreResult<bool> {
        let found: Option<i32> = sqlx::query_scalar("SELECT 1 FROM accounts WHERE id = $1")
            .bind(account_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(be)?;
        Ok(found.is_some())
    }

    /// 停用的事务体（[`super::with_retry`] 撞上死锁时整个重来）。
    pub(super) async fn suspend_account_tx(
        &self,
        account_id: &str,
        by: &str,
        note: Option<&str>,
        now_ms: u64,
    ) -> Result<Option<bool>, sqlx::Error> {
        let mut tx = self.pool.begin().await?;
        // 只有还没停用的账号才写时间和操作者：影响的行数就是「这次是不是新停用」。这条 UPDATE 拿到账号行的锁，
        // 并发的另一次停用等它提交，再在新版本上判断，看到已经停用了。
        let newly = sqlx::query(
            "UPDATE accounts SET suspended_at_ms = $1, suspended_by = $2 WHERE id = $3 AND suspended_at_ms IS NULL",
        )
        .bind(now_ms as i64)
        .bind(by)
        .bind(account_id)
        .execute(&mut *tx)
        .await?
        .rows_affected()
            > 0;
        let exists = sqlx::query("UPDATE accounts SET suspend_note = $1 WHERE id = $2")
            .bind(nul_opt(note))
            .bind(account_id)
            .execute(&mut *tx)
            .await?
            .rows_affected()
            > 0;
        if !exists {
            tx.rollback().await?;
            return Ok(None);
        }
        sqlx::query("DELETE FROM web_sessions WHERE account_id = $1").bind(account_id).execute(&mut *tx).await?;
        sqlx::query("DELETE FROM preview_tokens WHERE account_id = $1").bind(account_id).execute(&mut *tx).await?;
        tx.commit().await?;
        Ok(Some(newly))
    }

    pub(super) async fn unsuspend_account_impl(&self, account_id: &str) -> StoreResult<Option<bool>> {
        let changed = sqlx::query(
            "UPDATE accounts SET suspended_at_ms = NULL, suspended_by = NULL, suspend_note = NULL \
             WHERE id = $1 AND suspended_at_ms IS NOT NULL",
        )
        .bind(account_id)
        .execute(&self.pool)
        .await
        .map_err(be)?
        .rows_affected()
            > 0;
        if changed {
            return Ok(Some(true));
        }
        Ok(self.account_exists(account_id).await?.then_some(false))
    }

    pub(super) async fn get_suspension_impl(&self, account_id: &str) -> StoreResult<Option<Suspension>> {
        let row = sqlx::query(
            "SELECT suspended_at_ms, suspended_by, suspend_note FROM accounts \
             WHERE id = $1 AND suspended_at_ms IS NOT NULL",
        )
        .bind(account_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(be)?;
        row.map(|r| {
            Ok(Suspension {
                suspended_at_ms: u_opt(&r, "suspended_at_ms")?.unwrap_or(0),
                suspended_by: s_opt(&r, "suspended_by")?,
                note: s_opt(&r, "suspend_note")?,
            })
        })
        .transpose()
    }

    pub(super) async fn list_suspended_accounts_impl(&self) -> StoreResult<Vec<(String, u64)>> {
        let rows = sqlx::query(
            "SELECT id, suspended_at_ms FROM accounts WHERE suspended_at_ms IS NOT NULL ORDER BY id COLLATE \"C\"",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(be)?;
        rows.iter().map(|r| Ok((r.try_get::<String, _>("id").map_err(be)?, u(r, "suspended_at_ms")?))).collect()
    }

    pub(super) async fn get_account_quota_impl(&self, account_id: &str) -> StoreResult<QuotaOverride> {
        let row = sqlx::query(
            "SELECT devices, daemons, connections, daily_pairings FROM account_quotas WHERE account_id = $1",
        )
        .bind(account_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(be)?;
        row.map(|r| quota_from(&r)).transpose().map(Option::unwrap_or_default)
    }

    pub(super) async fn set_account_quota_impl(
        &self,
        account_id: &str,
        quota: QuotaOverride,
        by: &str,
        now_ms: u64,
    ) -> StoreResult<bool> {
        if quota.is_empty() {
            sqlx::query("DELETE FROM account_quotas WHERE account_id = $1")
                .bind(account_id)
                .execute(&self.pool)
                .await
                .map_err(be)?;
            return self.account_exists(account_id).await;
        }
        let written = sqlx::query(
            "INSERT INTO account_quotas \
               (account_id, devices, daemons, connections, daily_pairings, updated_at_ms, updated_by) \
             SELECT $1, $2, $3, $4, $5, $6, $7 WHERE EXISTS (SELECT 1 FROM accounts WHERE id = $1) \
             ON CONFLICT (account_id) DO UPDATE SET devices = EXCLUDED.devices, daemons = EXCLUDED.daemons, \
               connections = EXCLUDED.connections, daily_pairings = EXCLUDED.daily_pairings, \
               updated_at_ms = EXCLUDED.updated_at_ms, updated_by = EXCLUDED.updated_by",
        )
        .bind(account_id)
        .bind(quota_bind(quota.devices))
        .bind(quota_bind(quota.daemons))
        .bind(quota_bind(quota.connections))
        .bind(quota_bind(quota.daily_pairings))
        .bind(now_ms as i64)
        .bind(by)
        .execute(&self.pool)
        .await
        .map_err(be)?
        .rows_affected();
        Ok(written > 0)
    }

    pub(super) async fn list_account_quotas_impl(&self) -> StoreResult<Vec<(String, QuotaOverride)>> {
        let rows = sqlx::query(
            "SELECT account_id, devices, daemons, connections, daily_pairings FROM account_quotas \
             ORDER BY account_id COLLATE \"C\"",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(be)?;
        rows.iter().map(|r| Ok((r.try_get::<String, _>("account_id").map_err(be)?, quota_from(r)?))).collect()
    }

    pub(super) async fn admin_list_accounts_impl(
        &self,
        filter: &AccountFilter,
        order: AccountOrder,
        limit: u32,
        after: Option<(u64, String)>,
    ) -> StoreResult<Vec<AdminAccountRow>> {
        let sql = match (order.sort, order.desc) {
            (AccountSort::Created, false) => PAGE_CREATED_ASC,
            (AccountSort::Created, true) => PAGE_CREATED_DESC,
            (AccountSort::LastSeen, false) => PAGE_LAST_SEEN_ASC,
            (AccountSort::LastSeen, true) => PAGE_LAST_SEEN_DESC,
        };
        let (after_ms, after_id) = cursor(after);
        let binds = FilterBinds::new(filter);
        let rows = binds
            .bind(sqlx::query(sql))
            .bind(after_ms)
            .bind(after_id)
            .bind(i64::from(limit))
            .fetch_all(&self.pool)
            .await
            .map_err(be)?;
        rows.iter().map(admin_row_from).collect()
    }

    pub(super) async fn admin_count_accounts_impl(&self, filter: &AccountFilter) -> StoreResult<u64> {
        let binds = FilterBinds::new(filter);
        let row = binds
            .bind(sqlx::query(concat!("SELECT COUNT(*) AS n FROM accounts WHERE ", account_filter!())))
            .fetch_one(&self.pool)
            .await
            .map_err(be)?;
        u(&row, "n")
    }

    pub(super) async fn admin_account_row_impl(&self, account_id: &str) -> StoreResult<Option<AdminAccountRow>> {
        let row = sqlx::query(concat!(account_row_select!(), "WHERE id = $1"))
            .bind(account_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(be)?;
        row.as_ref().map(admin_row_from).transpose()
    }

    pub(super) async fn admin_stats_impl(&self, now_ms: u64) -> StoreResult<AdminStats> {
        let [day, week, month] = new_account_since(now_ms);
        let row = sqlx::query(
            "SELECT (SELECT COUNT(*) FROM accounts) AS accounts, \
                    (SELECT COUNT(*) FROM accounts WHERE suspended_at_ms IS NOT NULL) AS suspended, \
                    (SELECT COUNT(*) FROM account_quotas) AS custom_quota, \
                    (SELECT COUNT(*) FROM accounts WHERE created_at_ms >= $1) AS new_24h, \
                    (SELECT COUNT(*) FROM accounts WHERE created_at_ms >= $2) AS new_7d, \
                    (SELECT COUNT(*) FROM accounts WHERE created_at_ms >= $3) AS new_30d, \
                    (SELECT COUNT(*) FROM devices WHERE revoked_at_ms IS NULL) AS devices, \
                    (SELECT COUNT(*) FROM hub_audit) AS audit_rows, \
                    pg_database_size(current_database()) AS db_size_bytes",
        )
        .bind(day)
        .bind(week)
        .bind(month)
        .fetch_one(&self.pool)
        .await
        .map_err(be)?;
        Ok(AdminStats {
            accounts: u(&row, "accounts")?,
            suspended: u(&row, "suspended")?,
            custom_quota: u(&row, "custom_quota")?,
            new_24h: u(&row, "new_24h")?,
            new_7d: u(&row, "new_7d")?,
            new_30d: u(&row, "new_30d")?,
            devices: u(&row, "devices")?,
            audit_rows: u(&row, "audit_rows")?,
            db_size_bytes: u(&row, "db_size_bytes")?,
        })
    }

    pub(super) async fn insert_sample_impl(&self, sample: &Sample) -> StoreResult<()> {
        let mut q = sqlx::query(concat!(
            "INSERT INTO hub_samples (",
            sample_columns!(),
            ") VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18, $19, $20, $21) \
             ON CONFLICT (ts_ms) DO NOTHING"
        ));
        for v in sample.values() {
            q = q.bind(v);
        }
        q.execute(&self.pool).await.map_err(be)?;
        Ok(())
    }

    pub(super) async fn list_samples_impl(&self, from_ms: u64) -> StoreResult<Vec<Sample>> {
        let rows =
            sqlx::query(concat!("SELECT ", sample_columns!(), " FROM hub_samples WHERE ts_ms >= $1 ORDER BY ts_ms"))
                .bind(from_ms.min(i64::MAX as u64) as i64)
                .fetch_all(&self.pool)
                .await
                .map_err(be)?;
        rows.iter()
            .map(|r| {
                let mut v = [0u64; 21];
                for (slot, col) in v.iter_mut().zip(SAMPLE_COLUMNS) {
                    *slot = u(r, col)?;
                }
                Ok(Sample::from_values(v))
            })
            .collect()
    }

    pub(super) async fn purge_samples_before_impl(&self, ts_ms: u64) -> StoreResult<u64> {
        let r = sqlx::query("DELETE FROM hub_samples WHERE ts_ms < $1")
            .bind(ts_ms.min(i64::MAX as u64) as i64)
            .execute(&self.pool)
            .await
            .map_err(be)?;
        Ok(r.rows_affected())
    }
}
