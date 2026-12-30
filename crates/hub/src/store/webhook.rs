//! SQLite 和 Postgres 共用的 Webhook 入口登记查询，仅保存元数据。

use anycon_protocol::webhook::RouteMode;

use super::{StoreError, StoreResult};

pub(super) fn webhook_mode(mode: &str) -> StoreResult<RouteMode> {
    match mode {
        "hosted" => Ok(RouteMode::Hosted),
        "passthrough" => Ok(RouteMode::Passthrough),
        _ => Err(StoreError::Corrupt("invalid webhook route mode".into())),
    }
}

macro_rules! webhook_store_methods {
    ($lock_device:literal) => {
        async fn register_webhook_route_impl(
            &self,
            account: &str,
            node: &str,
            registration: &anycon_protocol::webhook::RouteRegistration,
            now_ms: u64,
        ) -> StoreResult<bool> {
            let mut tx = self.pool.begin().await.map_err(be)?;
            sqlx::query($lock_device).bind(node).execute(&mut *tx).await.map_err(be)?;
            // 锁定节点后查已登记的元数据。只有完全一致的活动记录可以重试。
            let existing = sqlx::query_as::<_, (String, String, String, Option<String>, String, Option<i64>)>(
                "SELECT w.account_id, w.node_id, w.mode, w.hostname, w.bearer_hash, w.revoked_at_ms FROM webhook_routes w \
                 JOIN devices d ON d.id = w.node_id AND d.account_id = w.account_id JOIN accounts a ON a.id = w.account_id \
                 WHERE w.id = $1 AND d.revoked_at_ms IS NULL AND a.suspended_at_ms IS NULL",
            )
            .bind(&registration.id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(be)?;
            if let Some((owner, registered_node, mode, hostname, hash, revoked)) = existing {
                tx.commit().await.map_err(be)?;
                return Ok(owner == account
                    && registered_node == node
                    && mode == registration.mode.as_str()
                    && hostname == registration.hostname
                    && crate::util::ct_eq(&hash, &registration.bearer_hash)
                    && revoked.is_none());
            }
            if let Some(hostname) = &registration.hostname {
                let host_hash = crate::util::hash_token(hostname);
                let owner_hash = crate::util::hash_token(&format!("webhook-host-v1:{account}:{node}"));
                let reserved = sqlx::query(
                    "INSERT INTO webhook_hostname_tombstones (hostname_hash, owner_hash) VALUES ($1, $2) \
                     ON CONFLICT (hostname_hash) DO UPDATE SET owner_hash = EXCLUDED.owner_hash \
                     WHERE webhook_hostname_tombstones.owner_hash = EXCLUDED.owner_hash",
                )
                .bind(host_hash)
                .bind(owner_hash)
                .execute(&mut *tx)
                .await
                .map_err(be)?;
                if reserved.rows_affected() == 0 {
                    return Ok(false);
                }
            }
            let inserted = sqlx::query(
                "INSERT INTO webhook_routes (id, account_id, node_id, mode, hostname, bearer_hash, created_at_ms) \
                 SELECT $1, a.id, d.id, $2, $3, $4, $7 FROM devices d JOIN accounts a ON a.id = d.account_id \
                 WHERE d.id = $5 AND a.id = $6 AND d.kind = 'daemon' AND d.revoked_at_ms IS NULL \
                 AND a.suspended_at_ms IS NULL \
                 AND (SELECT COUNT(*) FROM webhook_routes WHERE node_id = $5 AND revoked_at_ms IS NULL) < 16 \
                 AND (SELECT COUNT(*) FROM webhook_routes WHERE node_id = $5 AND created_at_ms > $8) < 256 \
                 ON CONFLICT DO NOTHING",
            )
            .bind(&registration.id)
            .bind(registration.mode.as_str())
            .bind(&registration.hostname)
            .bind(&registration.bearer_hash)
            .bind(node)
            .bind(account)
            .bind(now_ms as i64)
            .bind((now_ms as i64) - 24 * 60 * 60 * 1000)
            .execute(&mut *tx)
            .await
            .map_err(be)?;
            if inserted.rows_affected() == 0 {
                return Ok(false);
            }
            tx.commit().await.map_err(be)?;
            Ok(true)
        }

        async fn authorize_webhook_route_impl(
            &self,
            route: &str,
            bearer_hash: Option<&str>,
        ) -> StoreResult<Option<anycon_protocol::webhook::RouteOwner>> {
            let found = sqlx::query_as::<_, (String, String, String, Option<String>, Option<String>, Option<i64>, Option<i64>)>(
                "SELECT w.account_id, w.node_id, w.mode, w.hostname, w.ticket_hash, w.ticket_until_ms, a.suspended_at_ms FROM webhook_routes w \
                 JOIN devices d ON d.id = w.node_id AND d.account_id = w.account_id \
                 JOIN accounts a ON a.id = w.account_id \
                 WHERE w.id = $1 AND w.revoked_at_ms IS NULL AND d.kind = 'daemon' \
                 AND d.revoked_at_ms IS NULL",
            )
            .bind(route)
            .fetch_optional(&self.pool)
            .await
            .map_err(be)?;
            let Some((account_id, node_id, mode, hostname, hash, expires, suspended)) = found else { return Ok(None) };
            if bearer_hash.is_some_and(|provided| {
                !expires.is_some_and(|expires| expires > crate::util::now_ms() as i64)
                    || !hash.is_some_and(|hash| crate::util::ct_eq(&hash, provided))
            }) {
                return Ok(None);
            }
            Ok(Some(anycon_protocol::webhook::RouteOwner {
                account_id,
                node_id,
                mode: super::webhook::webhook_mode(&mode)?,
                hostname,
                suspended: suspended.is_some(),
            }))
        }

        async fn issue_webhook_ticket_impl(&self, ticket: super::NewWebhookTicket<'_>) -> StoreResult<bool> {
            let result = sqlx::query(
                "UPDATE webhook_routes SET ticket_hash = $1, ticket_until_ms = $2 \
                 WHERE id = $3 AND account_id = $4 AND node_id = $5 AND bearer_hash = $6 AND revoked_at_ms IS NULL \
                 AND EXISTS (SELECT 1 FROM devices d JOIN accounts a ON a.id = d.account_id \
                 WHERE d.id = $5 AND a.id = $4 AND d.kind = 'daemon' AND d.revoked_at_ms IS NULL AND a.suspended_at_ms IS NULL)",
            )
            .bind(ticket.ticket_hash)
            .bind(ticket.expires_at_ms as i64)
            .bind(ticket.route)
            .bind(ticket.account)
            .bind(ticket.node)
            .bind(ticket.proof_hash)
            .execute(&self.pool)
            .await
            .map_err(be)?;
            Ok(result.rows_affected() != 0)
        }

        async fn list_webhook_routes_impl(&self, account: &str, after: &str) -> StoreResult<Vec<anycon_protocol::webhook::RouteEntry>> {
            let rows = sqlx::query_as::<_, (String, String, String, Option<String>)>(
                "SELECT w.id, w.node_id, w.mode, w.hostname FROM webhook_routes w JOIN devices d ON d.id = w.node_id \
                 WHERE w.account_id = $1 AND w.id > $2 AND w.revoked_at_ms IS NULL AND d.revoked_at_ms IS NULL \
                 ORDER BY w.id LIMIT 256",
            )
            .bind(account)
            .bind(after)
            .fetch_all(&self.pool)
            .await
            .map_err(be)?;
            rows.into_iter()
                .map(|(id, node_id, mode, hostname)| Ok(anycon_protocol::webhook::RouteEntry {
                    id, node_id, mode: super::webhook::webhook_mode(&mode)?, hostname,
                }))
                .collect()
        }

        async fn revoke_webhook_route_impl(
            &self,
            account: &str,
            node: Option<&str>,
            route: &str,
            now_ms: u64,
        ) -> StoreResult<bool> {
            let result = sqlx::query(
                "UPDATE webhook_routes SET revoked_at_ms = COALESCE(revoked_at_ms, $1), ticket_hash = NULL, ticket_until_ms = NULL \
                 WHERE account_id = $2 AND id = $3 AND node_id = COALESCE($4, node_id)",
            )
            .bind(now_ms as i64)
            .bind(account)
            .bind(route)
            .bind(node)
            .execute(&self.pool)
            .await
            .map_err(be)?;
            Ok(result.rows_affected() != 0)
        }

        async fn confirm_webhook_revocation_impl(&self, route: &str, node: &str, proof_hash: &str) -> StoreResult<bool> {
            let hash = sqlx::query_scalar::<_, String>(
                "SELECT w.bearer_hash FROM webhook_routes w JOIN devices d ON d.id = w.node_id AND d.account_id = w.account_id \
                 WHERE w.id = $1 AND w.node_id = $2 AND (w.revoked_at_ms IS NOT NULL OR d.revoked_at_ms IS NOT NULL)",
            )
            .bind(route)
            .bind(node)
            .fetch_optional(&self.pool)
            .await
            .map_err(be)?;
            Ok(hash.is_some_and(|hash| crate::util::ct_eq(&hash, proof_hash)))
        }
    };
}
