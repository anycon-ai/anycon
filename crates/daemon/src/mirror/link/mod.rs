//! 项目节点 B 的镜像连接、身份、状态同步和动态 agent 登记。对源只发送镜像运行协议。

mod run;
pub(crate) use run::RunEvents;
mod source;
mod status;
mod store;
mod wire;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{
    atomic::{AtomicBool, AtomicU64, Ordering},
    Arc, Mutex, Weak,
};
use std::time::Duration;

use anycon_agent_api::Adapter;
use anycon_protocol::{
    methods, DeviceKind, Empty, ErrorCode, MirrorLink, MirrorLinkParams, MirrorLinksResult, MirrorStatus,
    MirrorUnlinkParams, RpcError, SecurityEventKind,
};
use serde_json::json;
use tokio::sync::broadcast;
use tokio::task::JoinHandle;
use tokio::time::Instant;

use self::source::{NetworkSource, Peer, OFFLINE_GRACE};
use self::status::{Refresh, STATUS_FALLBACK, STATUS_PROBE_AGE, STATUS_PUSH_INTERVAL, STATUS_TIMEOUT};
use crate::client::{self, client_info, host_of, Client, ClientError, ClientEvent, ClientOptions, HubState};
use crate::clients::Caller;
use crate::daemon::Ctx;
use crate::mirror::MirrorAdapter;
use crate::worktree::err_reason;

type Result<T> = std::result::Result<T, RpcError>;

pub(crate) fn human(caller: &Caller) -> Result<()> {
    if caller.kind == DeviceKind::Twin {
        return Err(crate::twin_device::twin_device_forbidden());
    }
    if caller.is_mcp() || matches!(caller.kind, DeviceKind::Daemon | DeviceKind::Mirror) {
        return Err(RpcError::new(ErrorCode::Forbidden, "method requires a human client"));
    }
    Ok(())
}

pub(crate) fn local_human(caller: &Caller) -> Result<()> {
    human(caller)?;
    if !caller.local {
        return Err(err_reason(ErrorCode::Forbidden, "mirror.link requires the local socket", "local_only"));
    }
    Ok(())
}

fn pairing_error(error: ClientError) -> RpcError {
    client::link_error(error, DeviceKind::Mirror)
}

fn storage_error(_: crate::store::StoreError) -> RpcError {
    tracing::warn!("mirror link storage operation failed");
    RpcError::new(ErrorCode::Internal, "mirror link storage error")
}

fn hub_url(c: &Ctx) -> Option<String> {
    c.config.get().hub.url.clone().filter(|url| !url.trim().is_empty())
}

fn changed(c: &Ctx) {
    c.clients.broadcast(methods::MIRROR_CHANGED, Empty {});
}

struct Registered {
    name: String,
    label: String,
    adapter: Arc<dyn Adapter>,
}

struct Connection {
    source: Arc<NetworkSource>,
    adapters: Mutex<BTreeMap<String, Registered>>,
    monitor: Mutex<Option<JoinHandle<()>>>,
}

/// B 的配对记录、长连接和镜像 agent。Client 不离开本模块。
pub(crate) struct Links {
    ops: tokio::sync::Mutex<()>,
    client: Mutex<Option<Client>>,
    routes: Arc<run::RunRoutes>,
    sources: Mutex<HashMap<String, Arc<Connection>>>,
    ctx: Mutex<Weak<Ctx>>,
    closed: AtomicBool,
    offline_grace_ms: Arc<AtomicU64>,
    status_fallback_ms: AtomicU64,
    status_probe_age_ms: AtomicU64,
    status_push_interval_ms: AtomicU64,
}

impl Default for Links {
    fn default() -> Self {
        Self {
            ops: Default::default(),
            client: Default::default(),
            routes: Default::default(),
            sources: Default::default(),
            ctx: Default::default(),
            closed: Default::default(),
            offline_grace_ms: Arc::new(AtomicU64::new(OFFLINE_GRACE.as_millis() as u64)),
            status_fallback_ms: AtomicU64::new(STATUS_FALLBACK.as_millis() as u64),
            status_probe_age_ms: AtomicU64::new(STATUS_PROBE_AGE.as_millis() as u64),
            status_push_interval_ms: AtomicU64::new(STATUS_PUSH_INTERVAL.as_millis() as u64),
        }
    }
}

impl Links {
    pub(crate) async fn start(&self, c: &Arc<Ctx>) {
        *self.ctx.lock().unwrap() = Arc::downgrade(c);
        let _op = self.ops.lock().await;
        let state = HubState::load(&c.paths.mirror_dir(), &hub_url(c).unwrap_or_default());
        if state.check().is_err() {
            tracing::warn!("mirror device state is unusable");
            return;
        }
        let rows = match store::reconcile(&c.store, &state).await {
            Ok(rows) => rows,
            Err(e) => {
                storage_error(e);
                return;
            }
        };
        if rows.is_empty() {
            return;
        }
        let client = match self.ensure_client(c) {
            Ok(client) => Some(client),
            Err(error) => {
                tracing::warn!(code = ?error.stable_code(), "mirror connection did not start");
                None
            }
        };
        for row in rows {
            self.add(c, &row, client.clone(), None);
        }
    }

    fn client(&self) -> Option<Client> {
        self.client.lock().unwrap().clone()
    }

    fn ensure_client(&self, c: &Ctx) -> Result<Client> {
        let url =
            hub_url(c).ok_or_else(|| err_reason(ErrorCode::Unsupported, "hub.url is not configured", "no_hub"))?;
        let mut state = HubState::load(&c.paths.mirror_dir(), &url);
        state.check().map_err(pairing_error)?;
        if !state.nodes.is_empty()
            && host_of(&state.hub_url).map_err(pairing_error)? != host_of(&url).map_err(pairing_error)?
        {
            return Err(err_reason(ErrorCode::Unsupported, "mirror links were paired on another hub", "hub_changed"));
        }
        let mut running = self.client.lock().unwrap();
        if self.closed.load(Ordering::Acquire) {
            return Err(err_reason(ErrorCode::Unsupported, "the daemon is shutting down", "shutting_down"));
        }
        if let Some(client) = running.as_ref() {
            return Ok(client.clone());
        }
        state.hub_url = url;
        let name = format!("{}'s mirror", client::sanitize_label(&c.config.get().node_name(), 48, "node"));
        let client =
            Client::start_with_routes(state, ClientOptions::new(client_info(&name, DeviceKind::Mirror)), |client| {
                self.routes.install(client)
            })
            .map_err(pairing_error)?;
        *running = Some(client.clone());
        Ok(client)
    }

    async fn stop_client(&self) {
        let client = self.client.lock().unwrap().take();
        if let Some(client) = client {
            client.shutdown().await;
        }
    }

    pub(crate) async fn shutdown(&self) {
        self.closed.store(true, Ordering::Release);
        self.stop_client().await;
        let _op = self.ops.lock().await;
        for connection in self.sources.lock().unwrap().drain().map(|(_, connection)| connection) {
            connection.close();
        }
    }

    pub(crate) async fn link(&self, c: &Ctx, caller: &Caller, params: MirrorLinkParams) -> Result<MirrorLink> {
        if params.node_id.trim().is_empty() {
            return Err(err_reason(ErrorCode::Invalid, "node_id is required", "node_id"));
        }
        let _op = self.ops.lock().await;
        let client = self.ensure_client(c)?;
        let mut events = client.subscribe();
        let entry = match client.pair(&params.code, Some(&params.node_id)).await {
            Ok(entry) => entry,
            Err(error) => {
                if client.nodes().is_empty() {
                    self.stop_client().await;
                }
                return Err(pairing_error(error));
            }
        };
        let mut row = match store::save(&c.store, &entry).await {
            Ok(row) => row,
            Err(error) => {
                // nodes.json 是配对真源。首次登记失败时撤回本地配对，下次可以从头重试。
                if !self.sources.lock().unwrap().contains_key(&entry.id) {
                    let _ = client.remove_node(&entry.id).await;
                    if client.nodes().is_empty() {
                        self.stop_client().await;
                    }
                }
                return Err(storage_error(error));
            }
        };
        let _ = tokio::time::timeout(STATUS_TIMEOUT, async {
            while client.node_status(&entry.id) != client::NodeStatus::Ready {
                if matches!(events.recv().await, Err(broadcast::error::RecvError::Closed)) {
                    break;
                }
            }
        })
        .await;
        let peer = Peer { client: client.clone(), node: entry.id.clone(), routes: self.routes.clone() };
        // 读取之前的失效通知已包含在这次读取中，读取期间到达的通知由 monitor 继续处理。
        for _ in 0..events.len() {
            let _ = events.try_recv();
        }
        let last_read = peer.online().then(Instant::now);
        if last_read.is_some() {
            if let Ok(status) = peer.request(methods::MIRROR_STATUS, Empty {}, STATUS_TIMEOUT).await {
                if let Some(status) = status::clean(status, &row.name) {
                    match store::update(&c.store, &row.node_id, &status).await {
                        Ok(()) => {
                            row.name.clone_from(&status.name);
                            row.status = Some(status);
                        }
                        Err(error) => {
                            storage_error(error);
                        }
                    }
                }
            }
        }
        let previous = self.sources.lock().unwrap().get(&row.node_id).cloned();
        let connection = match previous {
            Some(connection) if connection.source.peer.is_some() => {
                if let Some(status) = row.status.as_ref() {
                    connection.apply_status(c, &row.node_id, status).await;
                }
                connection
            }
            previous => {
                if let Some(previous) = previous {
                    previous.close();
                }
                self.add(c, &row, Some(client), Some((events, last_read)))
            }
        };
        row.online = connection.source.online();
        c.audit.record(caller, methods::MIRROR_LINK, Some(&row.node_id), json!({})).await;
        c.peers.link_security_event(
            SecurityEventKind::MirrorTargetLinked,
            &row.node_id,
            &row.name,
            Some(&caller.device_id),
        );
        changed(c);
        Ok(row)
    }

    pub(crate) async fn links(&self, c: &Ctx) -> Result<MirrorLinksResult> {
        let mut links = store::rows(&c.store).await.map_err(storage_error)?;
        let sources = self.sources.lock().unwrap();
        for row in &mut links {
            row.online = sources.get(&row.node_id).is_some_and(|connection| connection.source.online());
        }
        Ok(MirrorLinksResult { links })
    }

    pub(crate) async fn unlink(&self, c: &Ctx, caller: &Caller, params: MirrorUnlinkParams) -> Result<Empty> {
        let _op = self.ops.lock().await;
        let node = params.node_id;
        let connection = self.sources.lock().unwrap().get(&node).cloned();
        let row = store::rows(&c.store).await.map_err(storage_error)?.into_iter().find(|row| row.node_id == node);
        if let Some(connection) = connection.as_ref() {
            let mut remembered: HashSet<_> = connection.close().into_iter().collect();
            c.agents.set_dynamic(&group(&node), Vec::new());
            if let Ok(runs) = store::remembered(&c.store, &node).await {
                remembered.extend(runs);
            }
            connection.source.forget(remembered).await;
        }
        let removed = if let Some(client) = self.client() {
            let removed = client.remove_node(&node).await.map_err(pairing_error)?;
            if client.nodes().is_empty() {
                self.stop_client().await;
            }
            removed
        } else {
            let mut state = HubState::load(&c.paths.mirror_dir(), &hub_url(c).unwrap_or_default());
            state.check().map_err(pairing_error)?;
            let before = state.nodes.len();
            state.nodes.retain(|entry| entry.id != node);
            let removed = state.nodes.len() != before;
            if removed {
                state.save().map_err(pairing_error)?;
            }
            removed
        };
        let had_row = store::delete(&c.store, &node).await.map_err(storage_error)?;
        self.sources.lock().unwrap().remove(&node);
        if !removed && !had_row {
            return Err(RpcError::new(ErrorCode::NotFound, "no such mirror link"));
        }
        c.audit.record(caller, methods::MIRROR_UNLINK, Some(&node), json!({})).await;
        c.peers.link_security_event(
            SecurityEventKind::MirrorTargetUnlinked,
            &node,
            row.as_ref().map_or("", |r| &r.name),
            Some(&caller.device_id),
        );
        changed(c);
        Ok(Empty {})
    }

    fn add(
        &self,
        c: &Ctx,
        row: &MirrorLink,
        client: Option<Client>,
        initial: Option<(broadcast::Receiver<ClientEvent>, Option<Instant>)>,
    ) -> Arc<Connection> {
        let peer = client.map(|client| Peer { client, node: row.node_id.clone(), routes: self.routes.clone() });
        let (events, last_read) = initial.map_or_else(
            || (peer.as_ref().map(|peer| peer.client.subscribe()), None),
            |(events, last)| (Some(events), last),
        );
        let refresh =
            Arc::new(Refresh::new(last_read, Duration::from_millis(self.status_probe_age_ms.load(Ordering::Relaxed))));
        let connection = Arc::new(Connection {
            source: Arc::new(NetworkSource::new(peer, row.status.clone(), self.offline_grace_ms.clone(), refresh)),
            adapters: Mutex::default(),
            monitor: Mutex::default(),
        });
        self.sources.lock().unwrap().insert(row.node_id.clone(), connection.clone());
        connection.register(c, &row.node_id, row.status.as_ref());
        if let Some(events) = events {
            let ctx = self.ctx.lock().unwrap().clone();
            let node = row.node_id.clone();
            let weak = Arc::downgrade(&connection);
            *connection.monitor.lock().unwrap() = Some(tokio::spawn(monitor(
                ctx,
                weak,
                node,
                events,
                last_read.is_some(),
                (
                    Duration::from_millis(self.status_fallback_ms.load(Ordering::Relaxed)),
                    Duration::from_millis(self.status_push_interval_ms.load(Ordering::Relaxed)),
                ),
            )));
        }
        connection
    }

    #[cfg(any(test, feature = "testing"))]
    pub(crate) fn set_status_timing(&self, fallback: Duration, probe_age: Duration) {
        self.status_fallback_ms.store(fallback.as_millis() as u64, Ordering::Relaxed);
        self.status_probe_age_ms.store(probe_age.as_millis() as u64, Ordering::Relaxed);
    }

    #[cfg(any(test, feature = "testing"))]
    pub(crate) async fn wait_for_update(&self) {
        let _op = self.ops.lock().await;
    }

    #[cfg(any(test, feature = "testing"))]
    pub(crate) fn set_offline_grace(&self, grace: Duration) {
        self.offline_grace_ms.store(grace.as_millis() as u64, Ordering::Relaxed);
    }
}

fn group(node: &str) -> String {
    format!("mirror:{node}")
}

impl Connection {
    fn close(&self) -> Vec<String> {
        if let Some(task) = self.monitor.lock().unwrap().take() {
            task.abort();
        }
        self.source.close()
    }

    fn reprobe(&self, c: &Ctx) {
        for agent in self.adapters.lock().unwrap().values() {
            c.agents.reprobe_soon(agent.adapter.id());
        }
    }

    async fn apply_status(&self, c: &Ctx, node: &str, status: &MirrorStatus) -> bool {
        let Some(removed) = self.source.update_status(status.clone()) else { return false };
        self.register(c, node, Some(status));
        self.reprobe(c);
        self.source.stop_removed(removed).await;
        true
    }

    fn register(&self, c: &Ctx, node: &str, status: Option<&MirrorStatus>) {
        let mut current = self.adapters.lock().unwrap();
        let mut next = BTreeMap::new();
        if let Some(status) = status {
            for agent in &status.agents {
                let registered =
                    current.remove(&agent.id).filter(|old| old.name == status.name && old.label == agent.label);
                let registered = registered.or_else(|| {
                    MirrorAdapter::new(
                        node,
                        &status.name,
                        &agent.id,
                        &agent.label,
                        self.source.clone(),
                        Arc::new(c.audit.clone()),
                        c.config.get().max_attachment_bytes(),
                    )
                    .map(|adapter| Registered {
                        name: status.name.clone(),
                        label: agent.label.clone(),
                        adapter: Arc::new(adapter),
                    })
                });
                if let Some(registered) = registered {
                    next.insert(agent.id.clone(), registered);
                }
            }
        }
        c.agents.set_dynamic(&group(node), next.values().map(|agent| agent.adapter.clone()).collect());
        *current = next;
    }
}

async fn monitor(
    ctx: Weak<Ctx>,
    connection: Weak<Connection>,
    node: String,
    mut events: broadcast::Receiver<ClientEvent>,
    already_read: bool,
    (fallback, push_interval): (Duration, Duration),
) {
    let Some(source) = connection.upgrade().map(|connection| connection.source.clone()) else { return };
    let mut tick = tokio::time::interval_at(Instant::now() + fallback, fallback);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut online = already_read;
    let mut revoked = false;
    let mut initial = !already_read && source.online();
    let mut push_pending = false;
    let mut push_not_before = Instant::now();
    loop {
        let read = if initial {
            initial = false;
            true
        } else {
            tokio::select! {
                _ = tick.tick() => true,
                _ = source.refresh.requested.notified() => true,
                _ = tokio::time::sleep_until(push_not_before), if push_pending => {
                    push_pending = false;
                    push_not_before = Instant::now() + push_interval;
                    // 只合并此刻已经排队的通知。开始读取后到的推送留给下一次读取。
                    events = events.resubscribe();
                    true
                }
                notice = events.recv() => match notice {
                    Ok(ClientEvent::NodeReady { node_id }) if node_id == node => true,
                    Ok(ClientEvent::NodeOffline { node_id }) if node_id == node => false,
                    Ok(ClientEvent::HubDisconnected) => false,
                    Ok(ClientEvent::Notification { node_id, notification })
                        if node_id == node && notification.method == methods::MIRROR_STATUS_CHANGED => {
                            push_pending = true;
                            false
                        },
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        push_pending = true;
                        false
                    },
                    Err(broadcast::error::RecvError::Closed) => return,
                    _ => continue,
                }
            }
        };
        let (Some(c), Some(connection)) = (ctx.upgrade(), connection.upgrade()) else { return };
        let ready = source.online();
        let reconnected = ready && !online;
        if online != ready || revoked != source.revoked() {
            if online != ready {
                online = ready;
                changed(&c);
            }
            revoked = source.revoked();
            connection.reprobe(&c);
        }
        if !ready {
            source.refresh.complete();
            continue;
        }
        if read || reconnected {
            source.refresh.begin();
            refresh_status(&c, &connection, &node).await;
            source.refresh.complete();
        }
    }
}

async fn refresh_status(c: &Ctx, connection: &Arc<Connection>, node: &str) {
    let Ok(status) = connection.source.fetch_status().await else { return };
    let _op = c.mirror_links.ops.lock().await;
    if !c.mirror_links.sources.lock().unwrap().get(node).is_some_and(|current| Arc::ptr_eq(current, connection)) {
        return;
    }
    let old = connection.source.status_snapshot();
    let Some(status) = status::clean(status, old.as_ref().map_or("", |s| &s.name)) else { return };
    if old.as_ref() == Some(&status) {
        return;
    }
    if let Err(error) = store::update(&c.store, node, &status).await {
        storage_error(error);
        return;
    }
    if connection.apply_status(c, node, &status).await {
        changed(c);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::{NodeEntry, TestTransport};
    use crate::testutil::{eventually, TestDaemon};

    #[tokio::test]
    async fn mirror_status_push_burst_coalesces_and_refreshes_after_an_inflight_read() {
        let td = TestDaemon::start().await;
        let (client, mut peer) = TestTransport::connected("a");
        let links = &td.ctx.mirror_links;
        let interval = Duration::from_millis(100);
        links.status_push_interval_ms.store(interval.as_millis() as u64, Ordering::Relaxed);
        links.routes.install(&client);
        let row = store::save(
            &td.ctx.store,
            &NodeEntry { id: "a".into(), name: "Source".into(), pubkey: String::new(), paired_at_ms: 0 },
        )
        .await
        .unwrap();
        let notes = client.subscribe();
        let connection = links.add(&td.ctx, &row, Some(client), Some((notes, Some(Instant::now()))));
        let status = |paused, remaining_turns| {
            json!({
                "name":"Source", "enabled":true, "paused":paused, "agents":[], "remaining_runs":1,
                "remaining_turns":remaining_turns,
            })
        };

        let started = Instant::now();
        peer.notify(methods::MIRROR_STATUS_CHANGED, json!({}));
        let first = peer.next().await;
        assert_eq!(first.method, methods::MIRROR_STATUS);
        for _ in 0..50 {
            peer.notify(methods::MIRROR_STATUS_CHANGED, json!({}));
        }
        first.reply(status(false, 1));
        let second = peer.next().await;
        assert_eq!(second.method, methods::MIRROR_STATUS);
        assert!(started.elapsed() >= interval);
        let second_at = Instant::now();
        peer.notify(methods::MIRROR_STATUS_CHANGED, json!({}));
        second.reply(status(true, 2));
        let third = peer.next().await;
        assert_eq!(third.method, methods::MIRROR_STATUS);
        // 从收到请求起算时，留出本地转发请求的调度时间。
        assert!(second_at.elapsed() >= interval / 2);
        third.reply(status(false, 3));
        assert!(
            eventually(Duration::from_secs(5), || async {
                connection.source.status_snapshot().is_some_and(|status| !status.paused && status.remaining_turns == 3)
            })
            .await,
            "the final push was reflected in the cached status"
        );
        assert!(
            tokio::time::timeout(interval * 3, peer.next()).await.is_err(),
            "the burst triggered exactly three reads"
        );
        td.shutdown().await;
    }
}
