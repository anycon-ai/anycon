//! 有界 SQLite 收件箱。回调密文只能在节点用独立私钥打开，接收配置用服务持有的密钥加密。

use std::path::Path;

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use anycon_protocol::webhook::{
    ByteString, ClaimedDelivery, HostedAuthorization, HostedRegistration, HostedStatus, RouteOwner, SealedDelivery,
};
use crypto_box::aead::OsRng;
use rand::RngCore;
use ring::{hkdf, hmac};
use sha2::{Digest, Sha256};
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous};
use sqlx::{SqliteConnection, SqlitePool};

use crate::ApiError;

const MAX_ROUTES: i64 = 1_024;
const MAX_ACCOUNT_ROUTES: i64 = 64;
const MAX_ROUTE_SEEN: i64 = 8_000;
const MAX_ACCOUNT_BYTES: i64 = 256 * 1024 * 1024;
const MAX_GLOBAL_BYTES: i64 = 1024 * 1024 * 1024;

pub(crate) fn digest(data: &[u8]) -> String {
    hex::encode(Sha256::digest(data))
}

pub(crate) struct Route {
    pub id: String,
    pub account_id: String,
    pub node_id: String,
    pub registration: HostedRegistration,
    pub draining: bool,
}

impl Route {
    pub fn matches(&self, owner: &RouteOwner) -> bool {
        self.account_id == owner.account_id && self.node_id == owner.node_id
    }
}

pub(crate) struct Queue {
    pub(crate) pool: SqlitePool,
    cipher: Aes256Gcm,
    dedup_key: hmac::Key,
}

impl Queue {
    pub async fn open(path: &Path, key: &[u8; 32]) -> anyhow::Result<Self> {
        let options = SqliteConnectOptions::new()
            .filename(path)
            .create_if_missing(true)
            .foreign_keys(true)
            .journal_mode(SqliteJournalMode::Wal)
            .synchronous(SqliteSynchronous::Full)
            .pragma("secure_delete", "ON")
            .pragma("journal_size_limit", "16777216");
        // 单写者保证额度检查和插入在同一事务中，也给积压清理和授权更新相同的串行顺序。
        let pool = SqlitePoolOptions::new().max_connections(1).connect_with(options).await?;
        sqlx::raw_sql(include_str!("queue.sql")).execute(&pool).await?;
        let mut dedup_key = [0u8; 32];
        let salt = hkdf::Salt::new(hkdf::HKDF_SHA256, b"anycon/webhook-receiver/v1");
        let key_material = salt.extract(key);
        key_material
            .expand(&[b"queue deduplication"], hkdf::HKDF_SHA256)
            .expect("valid HKDF output length")
            .fill(&mut dedup_key)
            .expect("32-byte HKDF output");
        let queue = Self {
            pool,
            cipher: Aes256Gcm::new_from_slice(key).expect("32-byte AES key"),
            dedup_key: hmac::Key::new(hmac::HMAC_SHA256, &dedup_key),
        };
        if let Some((id, config)) = sqlx::query_as::<_, (String, Vec<u8>)>("SELECT id, config FROM routes LIMIT 1")
            .fetch_optional(&queue.pool)
            .await?
        {
            queue
                .open_config(&id, &config)
                .map_err(|_| anyhow::anyhow!("storage key could not open the receiver database"))?;
        }
        Ok(queue)
    }

    pub fn delivery_digest(&self, route: &str, body: &[u8]) -> String {
        let mut digest = hmac::Context::with_key(&self.dedup_key);
        digest.update(route.as_bytes());
        digest.update(body);
        hex::encode(digest.sign().as_ref())
    }

    fn protect_config(&self, route: &str, registration: &HostedRegistration) -> Result<Vec<u8>, ApiError> {
        let mut nonce = [0u8; 12];
        OsRng.fill_bytes(&mut nonce);
        let data = rmp_serde::to_vec_named(registration).map_err(ApiError::internal)?;
        let cipher = self
            .cipher
            .encrypt(&Nonce::from(nonce), Payload { msg: &data, aad: route.as_bytes() })
            .map_err(ApiError::internal)?;
        let mut out = nonce.to_vec();
        out.extend(cipher);
        Ok(out)
    }

    fn open_config(&self, route: &str, encrypted: &[u8]) -> Result<HostedRegistration, ApiError> {
        let (nonce, data) = encrypted.split_at_checked(12).ok_or(ApiError::Unavailable)?;
        let nonce = Nonce::try_from(nonce).map_err(ApiError::internal)?;
        let clear =
            self.cipher.decrypt(&nonce, Payload { msg: data, aad: route.as_bytes() }).map_err(ApiError::internal)?;
        rmp_serde::from_slice(&clear).map_err(ApiError::internal)
    }

    pub async fn register(
        &self,
        id: &str,
        owner: &RouteOwner,
        registration: &HostedRegistration,
    ) -> Result<(), ApiError> {
        let mut tx = self.pool.begin().await?;
        let current = sqlx::query_as::<_, (String, String, Vec<u8>)>(
            "SELECT account_id, node_id, config FROM routes WHERE id = ?",
        )
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?;
        if let Some((account_id, node_id, config)) = current {
            let current = self.open_config(id, &config)?;
            let accepted = &current.enrollment;
            let submitted = &registration.enrollment;
            if account_id == owner.account_id
                && node_id == owner.node_id
                && accepted.path == submitted.path
                && accepted.authorization == submitted.authorization
                && accepted.generation == submitted.generation
                && accepted.verifier == submitted.verifier
                && accepted.secrets == submitted.secrets
                && accepted.offer.agrees_with(&submitted.offer, &accepted.verifier)
                && current.encryption_key == registration.encryption_key
            {
                return Ok(());
            }
            return Err(ApiError::Conflict);
        }
        let encrypted = self.protect_config(id, registration)?;
        let written = sqlx::query(
            "INSERT INTO routes (id, account_id, node_id, path_hash, config) SELECT ?, ?, ?, ?, ? \
             WHERE (SELECT COUNT(*) FROM routes) < ? AND (SELECT COUNT(*) FROM routes WHERE account_id = ?) < ? \
             ON CONFLICT DO NOTHING",
        )
        .bind(id)
        .bind(&owner.account_id)
        .bind(&owner.node_id)
        .bind(digest(registration.enrollment.path.as_bytes()))
        .bind(encrypted)
        .bind(MAX_ROUTES)
        .bind(&owner.account_id)
        .bind(MAX_ACCOUNT_ROUTES)
        .execute(&mut *tx)
        .await?;
        if written.rows_affected() == 0 {
            return Err(ApiError::Conflict);
        }
        tx.commit().await?;
        Ok(())
    }

    pub async fn update_authorization(
        &self,
        id: &str,
        owner: &RouteOwner,
        update: HostedAuthorization,
    ) -> Result<(), ApiError> {
        let mut tx = self.pool.begin().await?;
        let config = sqlx::query_scalar::<_, Vec<u8>>(
            "SELECT config FROM routes WHERE id = ? AND account_id = ? AND node_id = ?",
        )
        .bind(id)
        .bind(&owner.account_id)
        .bind(&owner.node_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(ApiError::NotFound)?;
        let mut registration = self.open_config(id, &config)?;
        let current = &mut registration.enrollment;
        match update.generation.cmp(&current.generation) {
            std::cmp::Ordering::Less => return Err(ApiError::Conflict),
            std::cmp::Ordering::Equal if update.authorization == current.authorization => return Ok(()),
            std::cmp::Ordering::Equal => return Err(ApiError::Conflict),
            std::cmp::Ordering::Greater => {}
        }
        current.authorization = update.authorization;
        current.generation = update.generation;
        let encrypted = self.protect_config(id, &registration)?;
        sqlx::query("UPDATE routes SET config = ? WHERE id = ?").bind(encrypted).bind(id).execute(&mut *tx).await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn by_path(&self, path: &str) -> Result<Route, ApiError> {
        let (id, account_id, node_id, encrypted, draining) =
            sqlx::query_as::<_, (String, String, String, Vec<u8>, bool)>(
                "SELECT id, account_id, node_id, config, draining FROM routes WHERE path_hash = ?",
            )
            .bind(digest(path.as_bytes()))
            .fetch_optional(&self.pool)
            .await?
            .ok_or(ApiError::NotFound)?;
        let registration = self.open_config(&id, &encrypted)?;
        if registration.enrollment.path != path {
            return Err(ApiError::NotFound);
        }
        Ok(Route { id, account_id, node_id, registration, draining })
    }

    pub async fn by_id(&self, id: &str, owner: &RouteOwner) -> Result<Route, ApiError> {
        let (encrypted, draining) = sqlx::query_as::<_, (Vec<u8>, bool)>(
            "SELECT config, draining FROM routes WHERE id = ? AND account_id = ? AND node_id = ?",
        )
        .bind(id)
        .bind(&owner.account_id)
        .bind(&owner.node_id)
        .fetch_optional(&self.pool)
        .await?
        .ok_or(ApiError::NotFound)?;
        Ok(Route {
            id: id.to_owned(),
            account_id: owner.account_id.clone(),
            node_id: owner.node_id.clone(),
            registration: self.open_config(id, &encrypted)?,
            draining,
        })
    }

    pub async fn enqueue(
        &self,
        route: &Route,
        delivery: SealedDelivery,
        received_at_ms: u64,
        digest: &str,
    ) -> Result<(), ApiError> {
        self.expire(received_at_ms).await?;
        let mut tx = self.pool.begin().await?;
        let draining = sqlx::query_scalar::<_, bool>(
            "SELECT draining FROM routes WHERE id = ? AND account_id = ? AND node_id = ?",
        )
        .bind(&route.id)
        .bind(&route.account_id)
        .bind(&route.node_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(ApiError::NotFound)?;
        if draining {
            return Err(ApiError::NotFound);
        }
        let seen = sqlx::query_scalar::<_, i64>("SELECT 1 FROM seen WHERE route_id = ? AND digest = ?")
            .bind(&route.id)
            .bind(digest)
            .fetch_optional(&mut *tx)
            .await?;
        if seen.is_some() {
            return Ok(());
        }
        let (events, bytes) = sqlx::query_as::<_, (i64, i64)>(
            "SELECT COUNT(*), COALESCE(SUM(size_bytes), 0) FROM deliveries WHERE route_id = ?",
        )
        .bind(&route.id)
        .fetch_one(&mut *tx)
        .await?;
        let seen_count = sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM seen WHERE route_id = ?")
            .bind(&route.id)
            .fetch_one(&mut *tx)
            .await?;
        let account_bytes = sqlx::query_scalar::<_, i64>(
            "SELECT COALESCE(SUM(d.size_bytes), 0) FROM deliveries d JOIN routes r ON r.id = d.route_id WHERE r.account_id = ?",
        )
        .bind(&route.account_id)
        .fetch_one(&mut *tx)
        .await?;
        let global_bytes = sqlx::query_scalar::<_, i64>("SELECT COALESCE(SUM(size_bytes), 0) FROM deliveries")
            .fetch_one(&mut *tx)
            .await?;
        let offer = &route.registration.enrollment.offer;
        let size = delivery.ciphertext.0.len() as i64;
        if events >= offer.max_events as i64
            || bytes + size > offer.max_bytes as i64
            || seen_count >= MAX_ROUTE_SEEN
            || account_bytes + size > MAX_ACCOUNT_BYTES
            || global_bytes + size > MAX_GLOBAL_BYTES
        {
            sqlx::query("UPDATE routes SET rejected_events = rejected_events + 1 WHERE id = ?")
                .bind(&route.id)
                .execute(&mut *tx)
                .await?;
            tx.commit().await?;
            return Err(ApiError::Full);
        }
        sqlx::query(
            "INSERT INTO deliveries (id, route_id, received_at_ms, expires_at_ms, size_bytes, ciphertext) VALUES (?, ?, ?, ?, ?, ?)",
        )
        .bind(&delivery.id)
        .bind(&route.id)
        .bind(received_at_ms as i64)
        .bind(delivery.expires_at_ms as i64)
        .bind(size)
        .bind(delivery.ciphertext.0)
        .execute(&mut *tx)
        .await?;
        sqlx::query("INSERT INTO seen (route_id, digest, expires_at_ms) VALUES (?, ?, ?)")
            .bind(&route.id)
            .bind(digest)
            .bind(delivery.expires_at_ms as i64)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(())
    }

    /// 拉取不删除亦不续期，节点提交后才独立确认。重复确认同一条是幂等的。
    pub async fn next(&self, route: &Route, claimant: &str, now_ms: u64) -> Result<Option<ClaimedDelivery>, ApiError> {
        let now = now_ms as i64;
        let mut tx = self.pool.begin().await?;
        ensure_owner(&mut tx, route).await?;
        let row = sqlx::query_as::<_, (String, i64, Vec<u8>, Option<String>, Option<i64>, Option<String>)>(
            "SELECT id, expires_at_ms, ciphertext, lease, lease_until_ms, lease_holder FROM deliveries \
             WHERE route_id = ? AND expires_at_ms > ? AND quarantined = 0 \
             ORDER BY received_at_ms, id LIMIT 1",
        )
        .bind(&route.id)
        .bind(now)
        .fetch_optional(&mut *tx)
        .await?;
        let Some((id, expires_at_ms, ciphertext, lease, lease_until, lease_holder)) = row else { return Ok(None) };
        let lease = match lease.filter(|_| lease_until.is_some_and(|until| until > now)) {
            Some(lease) if lease_holder.as_deref() == Some(claimant) => lease,
            Some(_) => return Ok(None),
            None => {
                let lease = crate::random_id();
                sqlx::query("UPDATE deliveries SET lease = ?, lease_until_ms = ?, lease_holder = ? WHERE id = ?")
                    .bind(&lease)
                    .bind((now + 30_000).min(expires_at_ms))
                    .bind(claimant)
                    .bind(&id)
                    .execute(&mut *tx)
                    .await?;
                lease
            }
        };
        tx.commit().await?;
        Ok(Some(ClaimedDelivery {
            delivery: SealedDelivery { id, expires_at_ms: expires_at_ms as u64, ciphertext: ByteString(ciphertext) },
            lease,
        }))
    }

    pub async fn ack(
        &self,
        route: &Route,
        id: &str,
        lease: &str,
        now_ms: u64,
        quarantine: bool,
    ) -> Result<(), ApiError> {
        let mut tx = self.pool.begin().await?;
        ensure_owner(&mut tx, route).await?;
        let sql = if quarantine {
            "UPDATE deliveries SET quarantined = 1, lease = NULL, lease_until_ms = NULL, lease_holder = NULL \
             WHERE route_id = ? AND id = ? AND lease = ? AND lease_until_ms > ?"
        } else {
            "DELETE FROM deliveries WHERE route_id = ? AND id = ? AND lease = ? AND lease_until_ms > ?"
        };
        let changed =
            sqlx::query(sql).bind(&route.id).bind(id).bind(lease).bind(now_ms as i64).execute(&mut *tx).await?;
        if changed.rows_affected() == 0 {
            let pending = sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT 1 FROM deliveries WHERE route_id = ? AND id = ? AND expires_at_ms > ? AND quarantined = 0)",
            )
            .bind(&route.id)
            .bind(id)
            .bind(now_ms as i64)
            .fetch_one(&mut *tx)
            .await?;
            if pending {
                return Err(ApiError::Conflict);
            }
        }
        if changed.rows_affected() != 0 && !quarantine {
            sqlx::query("UPDATE routes SET last_ack_ms = ? WHERE id = ?")
                .bind(now_ms as i64)
                .bind(&route.id)
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    pub async fn status(&self, route: &Route, now_ms: u64) -> Result<HostedStatus, ApiError> {
        self.expire(now_ms).await?;
        let row = sqlx::query_as::<_, (i64, i64, Option<i64>, Option<i64>, i64, i64, i64)>(
            "SELECT (SELECT COUNT(*) FROM deliveries WHERE route_id = r.id), \
             (SELECT COALESCE(SUM(size_bytes), 0) FROM deliveries WHERE route_id = r.id), \
             (SELECT MIN(expires_at_ms) FROM deliveries WHERE route_id = r.id), \
             r.last_ack_ms, r.expired_events, r.rejected_events, \
             (SELECT COUNT(*) FROM deliveries WHERE route_id = r.id AND quarantined = 1) FROM routes r \
             WHERE r.id = ? AND r.account_id = ? AND r.node_id = ?",
        )
        .bind(&route.id)
        .bind(&route.account_id)
        .bind(&route.node_id)
        .fetch_optional(&self.pool)
        .await?
        .ok_or(ApiError::NotFound)?;
        let (events, bytes, expiry, ack, expired, rejected, quarantined) = row;
        Ok(HostedStatus {
            queued_events: events as u64,
            queued_bytes: bytes as u64,
            oldest_expiry_ms: expiry.map(|v| v as u64),
            last_ack_ms: ack.map(|v| v as u64),
            expired_events: expired as u64,
            rejected_events: rejected as u64,
            quarantined_events: quarantined as u64,
        })
    }

    pub async fn expire(&self, now_ms: u64) -> Result<(), ApiError> {
        let now = now_ms as i64;
        let mut tx = self.pool.begin().await?;
        sqlx::query(
            "UPDATE routes SET expired_events = expired_events + \
             (SELECT COUNT(*) FROM deliveries WHERE route_id = routes.id AND expires_at_ms <= ?) \
             WHERE id IN (SELECT route_id FROM deliveries WHERE expires_at_ms <= ?)",
        )
        .bind(now)
        .bind(now)
        .execute(&mut *tx)
        .await?;
        sqlx::query("DELETE FROM deliveries WHERE expires_at_ms <= ?").bind(now).execute(&mut *tx).await?;
        sqlx::query("DELETE FROM seen WHERE expires_at_ms <= ?").bind(now).execute(&mut *tx).await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn routes(&self) -> Result<Vec<(String, String, String)>, ApiError> {
        Ok(sqlx::query_as("SELECT id, account_id, node_id FROM routes ORDER BY id").fetch_all(&self.pool).await?)
    }

    pub async fn drain(&self, route: &Route) -> Result<(), ApiError> {
        let updated = sqlx::query("UPDATE routes SET draining = 1 WHERE id = ? AND account_id = ? AND node_id = ?")
            .bind(&route.id)
            .bind(&route.account_id)
            .bind(&route.node_id)
            .execute(&self.pool)
            .await?;
        if updated.rows_affected() == 0 {
            return Err(ApiError::NotFound);
        }
        Ok(())
    }

    pub async fn purge(&self, route: &str, account: &str, node: &str) -> Result<(), ApiError> {
        sqlx::query("DELETE FROM routes WHERE id = ? AND account_id = ? AND node_id = ?")
            .bind(route)
            .bind(account)
            .bind(node)
            .execute(&self.pool)
            .await?;
        Ok(())
    }
}

// 清理和同 ID 重新登记可能在初次授权后发生。事务内复核归属，避免对新账号的队列操作。
async fn ensure_owner(tx: &mut SqliteConnection, route: &Route) -> Result<(), ApiError> {
    let matches = sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT 1 FROM routes WHERE id = ? AND account_id = ? AND node_id = ?)",
    )
    .bind(&route.id)
    .bind(&route.account_id)
    .bind(&route.node_id)
    .fetch_one(tx)
    .await?;
    if matches {
        Ok(())
    } else {
        Err(ApiError::NotFound)
    }
}
