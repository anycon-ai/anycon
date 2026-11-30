//! SQLite 实现里管理员的账号处置（ADR-67，docs/spec/hub.md § 2.7、§ 7.1）：账号停用、单独配额。
//!
//! 和 `multi.rs` 一样，`Store` 里对应的方法只是转到这里。会写库的事务第一条语句就是写：SQLite 的写锁在那一刻拿到，
//! 不会先读到旧快照、再在升级成写的时候失败。

use sqlx::Row;

use super::{be, s_opt, u, u_opt, SqliteStore};
use crate::store::{QuotaOverride, StoreResult, Suspension};

/// 库里的配额列（`INTEGER`，可空）读成 `u32`。负数和超出范围的值当作没设（应用层只写 1–10000）。
fn quota_col(row: &sqlx::sqlite::SqliteRow, col: &str) -> StoreResult<Option<u32>> {
    let v: Option<i64> = row.try_get(col).map_err(be)?;
    Ok(v.and_then(|v| u32::try_from(v).ok()))
}

fn quota_from(row: &sqlx::sqlite::SqliteRow) -> StoreResult<QuotaOverride> {
    Ok(QuotaOverride {
        devices: quota_col(row, "devices")?,
        daemons: quota_col(row, "daemons")?,
        connections: quota_col(row, "connections")?,
        daily_pairings: quota_col(row, "daily_pairings")?,
    })
}

impl SqliteStore {
    async fn account_exists(&self, account_id: &str) -> StoreResult<bool> {
        let found: Option<i64> = sqlx::query_scalar("SELECT 1 FROM accounts WHERE id = ?")
            .bind(account_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(be)?;
        Ok(found.is_some())
    }

    pub(super) async fn suspend_account_impl(
        &self,
        account_id: &str,
        by: &str,
        note: Option<&str>,
        now_ms: u64,
    ) -> StoreResult<Option<bool>> {
        let mut tx = self.pool.begin().await.map_err(be)?;
        // 第一条是写：只有还没停用的账号才写时间和操作者，影响的行数就是「这次是不是新停用」。
        let newly = sqlx::query(
            "UPDATE accounts SET suspended_at_ms = ?, suspended_by = ? WHERE id = ? AND suspended_at_ms IS NULL",
        )
        .bind(now_ms as i64)
        .bind(by)
        .bind(account_id)
        .execute(&mut *tx)
        .await
        .map_err(be)?
        .rows_affected()
            > 0;
        // 备注总是替换；影响 0 行 = 账号不存在。
        let exists = sqlx::query("UPDATE accounts SET suspend_note = ? WHERE id = ?")
            .bind(note)
            .bind(account_id)
            .execute(&mut *tx)
            .await
            .map_err(be)?
            .rows_affected()
            > 0;
        if !exists {
            tx.rollback().await.map_err(be)?;
            return Ok(None);
        }
        sqlx::query("DELETE FROM web_sessions WHERE account_id = ?")
            .bind(account_id)
            .execute(&mut *tx)
            .await
            .map_err(be)?;
        sqlx::query("DELETE FROM preview_tokens WHERE account_id = ?")
            .bind(account_id)
            .execute(&mut *tx)
            .await
            .map_err(be)?;
        tx.commit().await.map_err(be)?;
        Ok(Some(newly))
    }

    pub(super) async fn unsuspend_account_impl(&self, account_id: &str) -> StoreResult<Option<bool>> {
        let changed = sqlx::query(
            "UPDATE accounts SET suspended_at_ms = NULL, suspended_by = NULL, suspend_note = NULL \
             WHERE id = ? AND suspended_at_ms IS NOT NULL",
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
             WHERE id = ? AND suspended_at_ms IS NOT NULL",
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
        let rows =
            sqlx::query("SELECT id, suspended_at_ms FROM accounts WHERE suspended_at_ms IS NOT NULL ORDER BY id")
                .fetch_all(&self.pool)
                .await
                .map_err(be)?;
        rows.iter().map(|r| Ok((r.try_get::<String, _>("id").map_err(be)?, u(r, "suspended_at_ms")?))).collect()
    }

    pub(super) async fn get_account_quota_impl(&self, account_id: &str) -> StoreResult<QuotaOverride> {
        let row = sqlx::query(
            "SELECT devices, daemons, connections, daily_pairings FROM account_quotas WHERE account_id = ?",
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
            sqlx::query("DELETE FROM account_quotas WHERE account_id = ?")
                .bind(account_id)
                .execute(&self.pool)
                .await
                .map_err(be)?;
            return self.account_exists(account_id).await;
        }
        // 一条语句：账号不存在时 `SELECT` 一行都没有，影响 0 行（不会撞外键）。
        let written = sqlx::query(
            "INSERT INTO account_quotas \
               (account_id, devices, daemons, connections, daily_pairings, updated_at_ms, updated_by) \
             SELECT ?1, ?2, ?3, ?4, ?5, ?6, ?7 WHERE EXISTS (SELECT 1 FROM accounts WHERE id = ?1) \
             ON CONFLICT (account_id) DO UPDATE SET devices = excluded.devices, daemons = excluded.daemons, \
               connections = excluded.connections, daily_pairings = excluded.daily_pairings, \
               updated_at_ms = excluded.updated_at_ms, updated_by = excluded.updated_by",
        )
        .bind(account_id)
        .bind(quota.devices.map(i64::from))
        .bind(quota.daemons.map(i64::from))
        .bind(quota.connections.map(i64::from))
        .bind(quota.daily_pairings.map(i64::from))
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
            "SELECT account_id, devices, daemons, connections, daily_pairings FROM account_quotas ORDER BY account_id",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(be)?;
        rows.iter().map(|r| Ok((r.try_get::<String, _>("account_id").map_err(be)?, quota_from(r)?))).collect()
    }
}
