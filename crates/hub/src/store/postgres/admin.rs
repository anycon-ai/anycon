//! Postgres 实现里管理员的账号处置（ADR-67，docs/spec/hub.md § 2.7、§ 7.1）：账号停用、单独配额。
//!
//! 和 `multi.rs` 一样，`Store` 里对应的方法只是转到这里。并发语义见 `postgres.rs` 开头的表。

use sqlx::Row;

use super::{be, nul_opt, s_opt, u, u_opt, PostgresStore};
use crate::store::{QuotaOverride, StoreResult, Suspension};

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
}
