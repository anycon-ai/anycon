//! 公开入口的本机授权、路由凭据与接收状态。

#[cfg(all(test, unix))]
mod publication_tests;

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use anycon_protocol::webhook::{HostedEnrollment, HostedOffer, PassthroughOffer};
use anycon_protocol::*;
use futures::stream::{self, StreamExt};
use serde::Serialize;
use sha2::{Digest, Sha256};
use tokio::task::{JoinHandle, JoinSet};

use super::{
    decode, encode, new_id, Connection, Error, Gateway, GatewayRoute, HostedGrantPublisher, Integrations, Result,
};

const PASSTHROUGH: &str = "passthrough";
const FOREGROUND_PUBLICATION_TIMEOUT: Duration = Duration::from_secs(3);

fn confirmation(value: impl Serialize) -> Result<String> {
    Ok(hex::encode(Sha256::digest(serde_json::to_vec(&value)?)))
}

impl Integrations {
    pub(super) fn gateway(&self) -> Result<&Gateway> {
        self.gateway.as_deref().ok_or(Error::Gateway)
    }

    pub(super) async fn status(&self, local: bool) -> Result<IntegrationStatus> {
        let plugins = sqlx::query_scalar::<_, String>("SELECT manifest FROM integration_plugins ORDER BY id")
            .fetch_all(self.store.pool())
            .await?;
        let mut plugins: Vec<IntegrationPluginManifest> =
            plugins.iter().map(|manifest| decode(manifest)).collect::<Result<_>>()?;
        let rows: Vec<Connection> = sqlx::query_as("SELECT * FROM integration_connections ORDER BY label,id")
            .fetch_all(self.store.pool())
            .await?;
        let hosted_generations: Vec<(String, String, i64)> = sqlx::query_as(
            "SELECT r.connection_id,r.route_id,COALESCE(a.generation,0) FROM integration_routes r \
             LEFT JOIN integration_authorization a ON a.source_id=r.connection_id",
        )
        .fetch_all(self.store.pool())
        .await?;
        let hosted_generations: HashMap<_, _> = hosted_generations
            .iter()
            .map(|(conn, route, generation)| (conn.as_str(), (route.as_str(), *generation as u64)))
            .collect();
        let connections = rows
            .iter()
            .map(|conn| {
                let mut result = conn.public(local)?;
                if conn.accepts_hosted_backlog() {
                    result.hosted_authorization_pending = hosted_generations
                        .get(conn.id.as_str())
                        .is_none_or(|(route, generation)| !self.hosted_grant_confirmed(route, *generation));
                }
                if let Some(cached) = self.gateway_status.lock().unwrap().get(&conn.id) {
                    result.hosted_status = Some(cached.0.clone());
                    result.hosted_status_at_ms = Some(cached.1);
                }
                Ok(result)
            })
            .collect::<Result<_>>()?;
        let rules = sqlx::query_scalar::<_, String>("SELECT rule FROM integration_rules ORDER BY id")
            .fetch_all(self.store.pool())
            .await?;
        let mut rules: Vec<IntegrationRule> = rules.iter().map(|rule| decode(rule)).collect::<Result<_>>()?;
        if !local {
            for plugin in &mut plugins {
                plugin.args.clear();
                plugin.entry.clear();
            }
            for rule in &mut rules {
                rule.target = None;
            }
        }
        Ok(IntegrationStatus {
            plugins,
            connections,
            rules,
            deliveries: self.deliveries().await?,
            local_listener_configured: self.listen.is_some(),
            local_listener_ready: self.listen_ready.load(std::sync::atomic::Ordering::Relaxed),
            dropped_notices: self.notice_dropped.load(std::sync::atomic::Ordering::Relaxed),
        })
    }

    async fn hosted_terms(&self, conn: &Connection) -> Result<(IntegrationHostedPreview, HostedOffer)> {
        if !conn.has(IntegrationCapability::ReceiveHttp) {
            return Err(Error::Invalid("connection has no HTTP capability"));
        }
        let (manifest, _) = self.manifest(&conn.plugin_id).await?;
        let settings = manifest.http.ok_or(Error::Gateway)?;
        let verifier = settings.hosted_verifier.ok_or(Error::Invalid("plugin has no hosted verifier"))?;
        let offer = self.gateway()?.preview().await.map_err(|_| Error::Gateway)?;
        let advertised = offer
            .verifiers
            .iter()
            .find(|item| item.id == verifier)
            .ok_or(Error::Invalid("receiver does not support the plugin's verifier"))?;
        let mut credentials = settings.hosted_secrets;
        credentials.sort();
        let mut accepted = advertised.secrets.clone();
        accepted.sort();
        if credentials != accepted {
            return Err(Error::Invalid("receiver and plugin require different credentials"));
        }
        let confirmation = confirmation((&conn.id, &conn.revision, &offer, &verifier, &credentials))?;
        let terms = IntegrationHostedPreview {
            operator: offer.operator.clone(),
            origin: offer.origin.clone(),
            notice_version: offer.notice_version,
            retention_ms: offer.retention_ms,
            max_events: offer.max_events,
            max_bytes: offer.max_bytes,
            verifier,
            credentials,
            confirmation,
        };
        Ok((terms, offer))
    }

    pub(super) async fn hosted_preview(&self, id: &str) -> Result<IntegrationHostedPreview> {
        let conn = self.connection(id).await?;
        let (terms, _) = self.hosted_terms(&conn).await?;
        Ok(terms)
    }

    pub(super) async fn hosted_enable(&self, p: IntegrationHostedEnableParams) -> Result<IntegrationConnection> {
        let _management = self.management.lock().await;
        let conn = self.connection(&p.id).await?;
        if conn.mode() != IntegrationMode::Local {
            return Err(Error::Invalid("disable the current public entrance first"));
        }
        let (terms, offer) = self.hosted_terms(&conn).await?;
        if p.confirmation != terms.confirmation {
            return Err(Error::Forbidden);
        }
        let secrets: IntegrationFields = self.read_secret(&conn.revision)?;
        let mut shared = IntegrationFields::new();
        for key in &terms.credentials {
            let secret = secrets
                .get(key)
                .filter(|v| !v.is_empty())
                .ok_or(Error::Invalid("required webhook verification credential is missing"))?;
            shared.insert(key.clone(), secret.clone());
        }
        let gateway = self.gateway()?;
        let route = gateway.new_route(&terms.operator);
        let path = new_id();
        self.stage_route(&conn, &route, "hosted_pending", &encode(&terms)?, &path).await?;
        let (authorization, generation) = self.authorization_snapshot(Some(&conn.id)).await?;
        let enrollment = HostedEnrollment {
            authorization,
            generation,
            path,
            verifier: terms.verifier.clone(),
            secrets: shared,
            offer,
        };
        if gateway.enroll_hosted(&route, enrollment).await.is_err() {
            if gateway.rollback(&route).await.is_ok() {
                self.clear_route(&conn.id, &conn.id).await?;
            }
            return Err(Error::Gateway);
        }
        *self.hosted_grant_publisher(&route.id).confirmed.lock().unwrap() = Some(generation);
        self.set_mode(&conn.id, "hosted").await?;
        self.connection(&p.id).await?.public(true)
    }

    async fn passthrough_terms(&self, conn: &Connection) -> Result<(IntegrationPassthroughPreview, PassthroughOffer)> {
        if !conn.has(IntegrationCapability::ReceiveHttp) {
            return Err(Error::Invalid("connection has no HTTP capability"));
        }
        let offer = self.gateway()?.passthrough_offer().await.map_err(|_| Error::Gateway)?;
        let confirmation = confirmation((&conn.id, &conn.revision, &offer))?;
        let terms = IntegrationPassthroughPreview {
            operator: offer.operator.clone(),
            origin: offer.origin.clone(),
            confirmation,
        };
        Ok((terms, offer))
    }

    pub(super) async fn passthrough_preview(&self, id: &str) -> Result<IntegrationPassthroughPreview> {
        let (terms, _) = self.passthrough_terms(&self.connection(id).await?).await?;
        Ok(terms)
    }

    pub(super) async fn passthrough_enable(&self, p: IntegrationHostedEnableParams) -> Result<IntegrationConnection> {
        let _management = self.management.lock().await;
        let conn = self.connection(&p.id).await?;
        if conn.mode() != IntegrationMode::Local {
            return Err(Error::Invalid("disable the current public entrance first"));
        }
        let (terms, offer) = self.passthrough_terms(&conn).await?;
        if p.confirmation != terms.confirmation {
            return Err(Error::Forbidden);
        }
        let gateway = self.gateway()?;
        let path = new_id();
        if self.route(PASSTHROUGH).await?.is_some() {
            let active: Option<String> =
                sqlx::query_scalar("SELECT terms FROM integration_connections WHERE mode='passthrough' LIMIT 1")
                    .fetch_optional(self.store.pool())
                    .await?;
            let active: IntegrationPassthroughPreview = decode(active.as_deref().ok_or(Error::Gateway)?)?;
            if active.origin != terms.origin || active.operator != terms.operator {
                return Err(Error::Forbidden);
            }
            self.set_connection_route(&conn.id, "passthrough_pending", &encode(&terms)?, &path).await?;
        } else {
            let route = gateway.new_route(&terms.operator);
            self.stage_route(&conn, &route, "passthrough_pending", &encode(&terms)?, &path).await?;
            if gateway.enroll_passthrough(&route, &offer).await.is_err() {
                if gateway.rollback(&route).await.is_ok() {
                    self.clear_route(&conn.id, PASSTHROUGH).await?;
                }
                return Err(Error::Gateway);
            }
        }
        self.set_mode(&conn.id, "passthrough").await?;
        self.connection(&p.id).await?.public(true)
    }

    pub(super) async fn hosted_disable(&self, id: &str, purge: bool) -> Result<IntegrationConnection> {
        let _management = self.management.lock().await;
        let conn = self.connection(id).await?;
        if conn.mode() != IntegrationMode::Hosted {
            return Err(Error::NotFound);
        }
        let route = self.route(id).await?.ok_or(Error::NotFound)?;
        let gateway = self.gateway()?;
        if conn.mode == "hosted_pending" {
            gateway.rollback(&route).await.map_err(|_| Error::Gateway)?;
            self.clear_route(id, id).await?;
        } else if purge || conn.mode == "hosted_revoke_pending" {
            self.set_mode(id, "hosted_revoke_pending").await?;
            gateway.revoke(&route).await.map_err(|_| Error::Gateway)?;
            self.clear_route(id, id).await?;
        } else {
            gateway.drain(&route).await.map_err(|_| Error::Gateway)?;
            self.set_mode(id, "hosted_draining").await?;
            self.refresh_active().await;
        }
        self.connection_status(id).await
    }

    pub(super) async fn passthrough_disable(&self, id: &str) -> Result<IntegrationConnection> {
        let _management = self.management.lock().await;
        let conn = self.connection(id).await?;
        if conn.mode() != IntegrationMode::Passthrough {
            return Err(Error::NotFound);
        }
        let shared: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM integration_connections WHERE id!=? AND mode='passthrough')",
        )
        .bind(id)
        .fetch_one(self.store.pool())
        .await?;
        if shared {
            self.set_connection_route(id, "local", "", &new_id()).await?;
        } else {
            if let Some(route) = self.route(PASSTHROUGH).await? {
                if conn.mode == "passthrough_pending" {
                    self.gateway()?.rollback(&route).await.map_err(|_| Error::Gateway)?;
                } else {
                    self.set_mode(id, "passthrough_revoke_pending").await?;
                    self.gateway()?.revoke(&route).await.map_err(|_| Error::Gateway)?;
                }
            }
            self.clear_route(id, PASSTHROUGH).await?;
        }
        self.connection(id).await?.public(true)
    }

    /// 外部入口已无法管理时，仅清理本机记录并暂停对应连接。
    pub(super) async fn forget_endpoint(&self, id: &str) -> Result<IntegrationConnection> {
        let _management = self.management.lock().await;
        let conn = self.connection(id).await?;
        let route_key = match conn.mode() {
            IntegrationMode::Hosted => id,
            IntegrationMode::Passthrough => PASSTHROUGH,
            IntegrationMode::Local => return Err(Error::NotFound),
        };
        let slot = self.slot(id);
        let mut process = slot.lock().await;
        let _writes = self.writes.lock().await;
        let mut tx = self.store.pool().begin().await?;
        let shared = route_key == PASSTHROUGH
            && sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT 1 FROM integration_connections WHERE id!=? \
                 AND mode IN ('passthrough','passthrough_pending','passthrough_revoke_pending'))",
            )
            .bind(id)
            .fetch_one(&mut *tx)
            .await?;
        let route_id: Option<String> = if shared {
            None
        } else {
            sqlx::query_scalar("DELETE FROM integration_routes WHERE connection_id=? RETURNING route_id")
                .bind(route_key)
                .fetch_optional(&mut *tx)
                .await?
        };
        sqlx::query(
            "UPDATE integration_connections SET mode='local',terms=NULL,path=?,enabled=0,condition='starting', \
             outbound_paused=0,stale_hosted_events=0 WHERE id=?",
        )
        .bind(new_id())
        .bind(id)
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "UPDATE integration_deliveries SET state='canceled',text=NULL,target=NULL,reply_ref=NULL,notice=NULL \
             WHERE connection_id=? AND state='queued'",
        )
        .bind(id)
        .execute(&mut *tx)
        .await?;
        Self::bump_authorization(&mut tx, Some(id)).await?;
        Self::bump_target_authorizations(&mut tx, id).await?;
        tx.commit().await?;
        if let Some(route_id) = route_id.filter(|id| anycon_protocol::webhook::valid_id(id)) {
            self.remove_secret(&route_id);
            self.hosted_grants.lock().unwrap().remove(&route_id);
        }
        *process = None;
        self.gateway_status.lock().unwrap().remove(id);
        self.refresh_active().await;
        self.connection(id).await?.public(true)
    }

    async fn set_connection_route(&self, id: &str, mode: &str, terms: &str, path: &str) -> Result<()> {
        let _writes = self.writes.lock().await;
        sqlx::query("UPDATE integration_connections SET mode=?,terms=?,path=? WHERE id=?")
            .bind(mode)
            .bind((!terms.is_empty()).then_some(terms))
            .bind(path)
            .bind(id)
            .execute(self.store.pool())
            .await?;
        Ok(())
    }

    async fn set_mode(&self, id: &str, mode: &str) -> Result<()> {
        let _writes = self.writes.lock().await;
        sqlx::query("UPDATE integration_connections SET mode=? WHERE id=?")
            .bind(mode)
            .bind(id)
            .execute(self.store.pool())
            .await?;
        Ok(())
    }

    async fn stage_route(
        &self,
        conn: &Connection,
        route: &GatewayRoute,
        mode: &str,
        terms: &str,
        path: &str,
    ) -> Result<()> {
        let key = if mode == "passthrough_pending" { PASSTHROUGH } else { &conn.id };
        self.initialize_disk()?;
        self.write_secret(&route.id, route)?;
        let result = async {
            let _writes = self.writes.lock().await;
            let mut tx = self.store.pool().begin().await?;
            sqlx::query("INSERT INTO integration_routes(connection_id,route_id) VALUES(?,?)")
                .bind(key)
                .bind(&route.id)
                .execute(&mut *tx)
                .await?;
            sqlx::query("UPDATE integration_connections SET mode=?,terms=?,path=? WHERE id=?")
                .bind(mode)
                .bind(terms)
                .bind(path)
                .bind(&conn.id)
                .execute(&mut *tx)
                .await?;
            tx.commit().await?;
            Ok(())
        }
        .await;
        if result.is_err() {
            self.remove_secret(&route.id);
        }
        result
    }

    async fn clear_route(&self, id: &str, key: &str) -> Result<()> {
        let _writes = self.writes.lock().await;
        let mut tx = self.store.pool().begin().await?;
        let route_id: Option<String> =
            sqlx::query_scalar("DELETE FROM integration_routes WHERE connection_id=? RETURNING route_id")
                .bind(key)
                .fetch_optional(&mut *tx)
                .await?;
        sqlx::query("UPDATE integration_connections SET mode='local',terms=NULL,path=? WHERE id=?")
            .bind(new_id())
            .bind(id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        if let Some(route_id) = route_id {
            self.remove_secret(&route_id);
            self.hosted_grants.lock().unwrap().remove(&route_id);
        }
        self.gateway_status.lock().unwrap().remove(id);
        Ok(())
    }

    async fn current_route_matches(&self, connection: &str, route: &GatewayRoute) -> bool {
        self.route(connection).await.is_ok_and(|stored| stored.is_some_and(|stored| stored.id == route.id))
    }

    async fn route(&self, key: &str) -> Result<Option<GatewayRoute>> {
        let id: Option<String> = sqlx::query_scalar("SELECT route_id FROM integration_routes WHERE connection_id=?")
            .bind(key)
            .fetch_optional(self.store.pool())
            .await?;
        id.as_deref().map(|id| self.read_secret(id)).transpose()
    }

    async fn hosted_routes(&self) -> Result<Vec<(String, GatewayRoute)>> {
        let rows: Vec<(String, String)> = sqlx::query_as(
            "SELECT c.id,r.route_id FROM integration_routes r JOIN integration_connections c ON c.id=r.connection_id \
             WHERE (c.mode='hosted' AND c.enabled=1) OR c.mode='hosted_draining'",
        )
        .fetch_all(self.store.pool())
        .await?;
        Ok(rows.into_iter().filter_map(|(conn, route)| self.read_secret(&route).ok().map(|r| (conn, r))).collect())
    }

    fn hosted_grant_publisher(&self, route_id: &str) -> Arc<HostedGrantPublisher> {
        self.hosted_grants.lock().unwrap().entry(route_id.to_owned()).or_default().clone()
    }

    fn hosted_grant_confirmed(&self, route_id: &str, generation: u64) -> bool {
        self.hosted_grants
            .lock()
            .unwrap()
            .get(route_id)
            .is_some_and(|publisher| *publisher.confirmed.lock().unwrap() == Some(generation))
    }

    async fn publish_hosted_authorization(&self, connection: &str, route: &GatewayRoute) -> Result<()> {
        let publisher = self.hosted_grant_publisher(&route.id);
        let writer = publisher.writer.clone().lock_owned().await;
        let current = self.connection(connection).await?;
        if !current.accepts_hosted_backlog() || !self.current_route_matches(connection, route).await {
            return Ok(());
        }
        let (authorization, generation) = self.authorization_snapshot(Some(connection)).await?;
        if *publisher.confirmed.lock().unwrap() == Some(generation) {
            return Ok(());
        }
        let route = route.clone();
        let gateway = self.gateway.clone().ok_or(Error::Gateway)?;
        // 前台超时只停止等待。正在提交的请求继续持有本路由的写锁。
        tokio::spawn(async move {
            let _writer = writer;
            gateway.update_authorization(&route, &authorization, generation).await.map_err(|_| Error::Gateway)?;
            *publisher.confirmed.lock().unwrap() = Some(generation);
            Ok(())
        })
        .await
        .map_err(|_| Error::Gateway)?
    }

    pub(super) async fn connection_status(&self, id: &str) -> Result<IntegrationConnection> {
        let conn = self.connection(id).await?;
        let mut result = conn.public(true)?;
        if conn.accepts_hosted_backlog() {
            let grant: Option<(String, i64)> = sqlx::query_as(
                "SELECT r.route_id,COALESCE(a.generation,0) FROM integration_routes r \
                 LEFT JOIN integration_authorization a ON a.source_id=r.connection_id WHERE r.connection_id=?",
            )
            .bind(id)
            .fetch_optional(self.store.pool())
            .await?;
            result.hosted_authorization_pending =
                grant.is_none_or(|(route, generation)| !self.hosted_grant_confirmed(&route, generation as u64));
        }
        Ok(result)
    }

    pub(super) async fn sync_hosted_authorizations(&self, sources: impl IntoIterator<Item = String>) {
        if self.gateway.is_none() {
            return;
        }
        let sources = sources.into_iter().collect::<BTreeSet<_>>();
        let publish = stream::iter(sources).for_each_concurrent(None, |source| async move {
            if let Ok(Some(route)) = self.route(&source).await {
                let _ = self.publish_hosted_authorization(&source, &route).await;
            }
        });
        let _ = tokio::time::timeout(FOREGROUND_PUBLICATION_TIMEOUT, publish).await;
    }

    pub(crate) async fn gateway_routes(&self) -> Vec<GatewayRoute> {
        self.hosted_routes().await.unwrap_or_default().into_iter().map(|(_, route)| route).collect()
    }

    pub(crate) async fn hosted_route_path(&self, route_id: &str) -> Option<String> {
        sqlx::query_scalar(
            "SELECT c.path FROM integration_routes r JOIN integration_connections c ON c.id=r.connection_id \
             WHERE r.route_id=? AND ((c.mode='hosted' AND c.enabled=1) OR c.mode='hosted_draining')",
        )
        .bind(route_id)
        .fetch_optional(self.store.pool())
        .await
        .ok()
        .flatten()
    }

    pub(crate) async fn passthrough_route(&self) -> Option<GatewayRoute> {
        let active: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM integration_connections WHERE mode='passthrough' AND enabled=1)",
        )
        .fetch_one(self.store.pool())
        .await
        .ok()?;
        if !active {
            return None;
        }
        self.route(PASSTHROUGH).await.ok().flatten()
    }
}

pub(super) fn spawn_authorization(i: Arc<Integrations>, gateway: Arc<Gateway>) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut timer = tokio::time::interval(Duration::from_secs(5));
        let mut tasks = JoinSet::new();
        let mut active = HashSet::new();
        loop {
            tokio::select! {
                Some(Ok(route_id)) = tasks.join_next(), if !tasks.is_empty() => { active.remove(&route_id); }
                _ = timer.tick() => {
                    for (connection, route) in i.hosted_routes().await.unwrap_or_default() {
                        if !active.insert(route.id.clone()) {
                            continue;
                        }
                        let (i, gateway) = (i.clone(), gateway.clone());
                        tasks.spawn(async move {
                            let _ = i.publish_hosted_authorization(&connection, &route).await;
                            i.refresh_hosted_status(&gateway, &connection, &route).await;
                            route.id.clone()
                        });
                    }
                }
            }
        }
    })
}

impl Integrations {
    async fn refresh_hosted_status(&self, gateway: &Gateway, connection: &str, route: &GatewayRoute) {
        let Ok(status) = gateway.status(route).await else { return };
        let _management = self.management.lock().await;
        if !self.current_route_matches(connection, route).await {
            return;
        }
        let now = crate::util::now_ms();
        let might_be_empty = status.queued_events == 0;
        self.gateway_status.lock().unwrap().insert(connection.to_owned(), (status, now));
        if might_be_empty && self.connection(connection).await.is_ok_and(|conn| conn.mode == "hosted_draining") {
            // drain 提交后重新查询，冻结前可能还有一条投递在途。
            if gateway.status(route).await.is_ok_and(|fresh| fresh.queued_events == 0)
                && gateway.revoke(route).await.is_ok()
            {
                let _ = self.clear_route(connection, connection).await;
                self.refresh_active().await;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::GatewayConfig;
    use crate::store::Store;

    #[tokio::test]
    async fn old_hosted_route_cannot_retire_a_new_route_for_the_same_connection() {
        let tmp = tempfile::tempdir().unwrap();
        let store = Store::open(&tmp.path().join("db.sqlite")).await.unwrap();
        let gateway = Gateway::new(
            GatewayConfig { receiver_url: "http://127.0.0.1:9001".into(), passthrough: None },
            "http://127.0.0.1:9002",
            tmp.path().join("token"),
        )
        .unwrap();
        let old = gateway.new_route("fixture operator");
        let replacement = gateway.new_route("fixture operator");
        let i = Integrations::new(store, tmp.path(), None, Some(gateway), Default::default());
        let id = new_id();
        sqlx::query(
            "INSERT INTO integration_connections(id,plugin_id,label,capabilities,config,revision,path,enabled) \
             VALUES(?,'fixture','fixture','[]','{}',?,?,1)",
        )
        .bind(&id)
        .bind(new_id())
        .bind(new_id())
        .execute(i.store.pool())
        .await
        .unwrap();
        let local = i.connection(&id).await.unwrap();
        i.stage_route(&local, &old, "hosted_pending", "{}", &new_id()).await.unwrap();
        i.set_mode(&id, "hosted_draining").await.unwrap();
        assert!(i.current_route_matches(&id, &old).await);
        i.clear_route(&id, &id).await.unwrap();
        let local = i.connection(&id).await.unwrap();
        i.stage_route(&local, &replacement, "hosted_pending", "{}", &new_id()).await.unwrap();
        i.set_mode(&id, "hosted_draining").await.unwrap();
        assert!(!i.current_route_matches(&id, &old).await);
        assert!(i.current_route_matches(&id, &replacement).await);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn forgetting_one_passthrough_leaves_the_other_connection_and_key_intact() {
        use crate::integrations::tests::{fixture_connection, fixture_host};

        let (_tmp, i) = fixture_host().await;
        let first = i.put_connection(fixture_connection("room-X")).await.unwrap();
        let second = i.put_connection(fixture_connection("room-Y")).await.unwrap();
        let first_before = i.connection(&first.id).await.unwrap();
        let second_path = new_id();
        let route = i.gateway().unwrap().new_route("fixture");
        i.stage_route(&first_before, &route, "passthrough_pending", "{}", &new_id()).await.unwrap();
        i.set_mode(&first.id, "passthrough").await.unwrap();
        // 仍在准备的另一个连接也引用共享路由。
        i.set_connection_route(&second.id, "passthrough_pending", "{}", &second_path).await.unwrap();
        let shared_secret = i.secret_dir().join(&route.id);
        let before = std::fs::read(&shared_secret).unwrap();
        let auth = i.authorization(Some(&second.id)).await.unwrap();

        let forgotten = i.forget_endpoint(&first.id).await.unwrap();
        assert_eq!(forgotten.mode, IntegrationMode::Local);
        assert_eq!(forgotten.condition, IntegrationCondition::Paused);
        assert!(!forgotten.enabled && forgotten.callback_path.is_none());
        assert_eq!(std::fs::read(&shared_secret).unwrap(), before);
        assert_eq!(i.route(PASSTHROUGH).await.unwrap().map(|stored| stored.id.clone()), Some(route.id.clone()));
        let remaining = i.connection(&second.id).await.unwrap();
        assert!(remaining.enabled);
        assert_eq!(remaining.mode, "passthrough_pending");
        assert_eq!(remaining.path, second_path);
        assert_eq!(i.authorization(Some(&second.id)).await.unwrap(), auth);
        i.set_mode(&second.id, "passthrough").await.unwrap();
        assert_eq!(i.passthrough_route().await.map(|stored| stored.id.clone()), Some(route.id.clone()));

        assert!(!i.forget_endpoint(&second.id).await.unwrap().enabled);
        assert!(i.route(PASSTHROUGH).await.unwrap().is_none());
        assert!(!shared_secret.exists());
    }
}
