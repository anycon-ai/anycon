//! 项目节点 B 的镜像连接、身份、状态同步和动态 agent 登记。对源只发送镜像运行协议。

mod checks;
mod run;
#[cfg(test)]
pub(crate) use checks::test_status;
pub(crate) use checks::{CheckWatch, RequestError};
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
    methods, AgentStatus, DeviceKind, Empty, ErrorCode, MirrorAgentIssue, MirrorLink, MirrorLinkParams,
    MirrorLinkSetParams, MirrorLinksResult, MirrorStatus, MirrorUnlinkParams, RpcError, SecurityEventKind,
};
use serde_json::json;
use tokio::sync::{broadcast, watch};
use tokio::task::JoinHandle;
use tokio::time::Instant;

use self::source::{NetworkSource, Peer, OFFLINE_GRACE};
use self::status::{
    Refresh, ACTIVE_STATUS_INTERVAL, STATUS_FALLBACK, STATUS_PROBE_AGE, STATUS_PUSH_INTERVAL, STATUS_TIMEOUT,
};
use crate::client::{self, client_info, host_of, Client, ClientError, ClientEvent, ClientOptions, HubState};
use crate::clients::Caller;
use crate::daemon::Ctx;
use crate::mirror::{adapter::source_status_issue, MirrorAdapter};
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

fn check_target(c: &Ctx) -> Result<()> {
    if c.config.get().mirror.target {
        Ok(())
    } else {
        Err(err_reason(ErrorCode::Forbidden, "mirror target is disabled", "target_off"))
    }
}

fn pairing_error(error: ClientError) -> RpcError {
    client::link_error(error, DeviceKind::Mirror)
}

fn storage_error(_: crate::store::StoreError) -> RpcError {
    tracing::warn!("mirror link storage operation failed");
    RpcError::new(ErrorCode::Internal, "mirror link storage error")
}

fn mirror_device_id(c: &Ctx) -> Option<String> {
    HubState::load(&c.paths.mirror_dir(), &hub_url(c).unwrap_or_default()).device_id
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
    /// `mirror_links.trust_reviewer` 的内存副本，连接上的 adapter 和工具门现读它。
    trust: crate::mirror::TrustFlag,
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
    handshake_timeout: Mutex<Option<Duration>>,
    offline_grace_ms: Arc<AtomicU64>,
    status_fallback_ms: AtomicU64,
    active_status_interval_ms: AtomicU64,
    status_probe_age_ms: AtomicU64,
    status_push_interval_ms: AtomicU64,
    /// 连接上下线、建立或断开时变一次（远程检查按节点等）。
    nodes_changed: watch::Sender<()>,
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
            handshake_timeout: Default::default(),
            offline_grace_ms: Arc::new(AtomicU64::new(OFFLINE_GRACE.as_millis() as u64)),
            status_fallback_ms: AtomicU64::new(STATUS_FALLBACK.as_millis() as u64),
            active_status_interval_ms: AtomicU64::new(ACTIVE_STATUS_INTERVAL.as_millis() as u64),
            status_probe_age_ms: AtomicU64::new(STATUS_PROBE_AGE.as_millis() as u64),
            status_push_interval_ms: AtomicU64::new(STATUS_PUSH_INTERVAL.as_millis() as u64),
            nodes_changed: watch::channel(()).0,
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
            let peer = client.clone().map(|client| Peer::new(client, row.node_id.clone(), self.routes.clone()));
            self.add(c, &row, peer, None);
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
        let mut options = ClientOptions::new(client_info(&name, DeviceKind::Mirror));
        options.handshake_timeout = self.handshake_timeout.lock().unwrap().unwrap_or(options.handshake_timeout);
        let client =
            Client::start_with_routes(state, options, |client| self.routes.install(client)).map_err(pairing_error)?;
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
        check_target(c)?;
        if params.node_id.trim().is_empty() {
            return Err(err_reason(ErrorCode::Invalid, "node_id is required", "node_id"));
        }
        if !caller.local {
            c.enroll
                .confirm_owner_as(caller, params.confirm.as_deref(), "mirror.owner_rejected", "confirm", json!({}))
                .await?;
        }
        let MirrorLinkParams { code, node_id, confirm } = params;
        drop(confirm);
        let _op = self.ops.lock().await;
        check_target(c)?;
        let client = self.ensure_client(c)?;
        let mut events = client.subscribe();
        let entry = match client.pair(&code, Some(&node_id)).await {
            Ok(entry) => entry,
            Err(error) => {
                if client.nodes().is_empty() {
                    self.stop_client().await;
                }
                return Err(pairing_error(error));
            }
        };
        let mut row = match store::save(&c.store, &entry).await {
            Ok(row) => {
                // 换了对端密钥的重新配对在库里已经把信任清掉；已有连接的内存开关立刻跟上，不等后面的状态读取
                if let Some(connection) = self.sources.lock().unwrap().get(&entry.id) {
                    connection.trust.store(row.trust_reviewer, Ordering::Release);
                }
                row
            }
            Err(error) => {
                // 库里的状态不确定时不信任
                if let Some(connection) = self.sources.lock().unwrap().get(&entry.id) {
                    connection.trust.store(false, Ordering::Release);
                }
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
        let previous = self.sources.lock().unwrap().get(&row.node_id).cloned();
        // 只有同一个 Client 才能沿用连接：旧 Peer 和监视任务都绑定在原来的 Client 上。
        let previous_peer = previous
            .as_ref()
            .and_then(|connection| connection.source.peer.as_ref())
            .filter(|peer| peer.client.same_as(&client))
            .cloned();
        let reuse_connection = previous_peer.is_some();
        let peer = previous_peer.unwrap_or_else(|| Peer::new(client, entry.id.clone(), self.routes.clone()));
        // 读取之前的失效通知已包含在这次读取中，读取期间到达的通知由 monitor 继续处理。
        for _ in 0..events.len() {
            let _ = events.try_recv();
        }
        let last_read = (peer.client.node_status(&entry.id) == client::NodeStatus::Ready).then(Instant::now);
        if last_read.is_some() {
            if let Ok(status) = peer.request(methods::MIRROR_STATUS, Empty {}, STATUS_TIMEOUT).await {
                peer.refused.send_if_modified(std::mem::take);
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
        let connection = match previous {
            Some(connection) if reuse_connection => {
                // 换了对端密钥的重新配对会把信任清掉，沿用的连接要跟上
                connection.trust.store(row.trust_reviewer, Ordering::Release);
                if let Some(status) = row.status.as_ref() {
                    connection.apply_status(c, &row.node_id, status).await;
                }
                connection
            }
            previous => {
                if let Some(previous) = previous {
                    previous.close();
                }
                self.add(c, &row, Some(peer), Some((events, last_read)))
            }
        };
        // 配对成功表示对端已接受设备，hub 重连前只报告实际在线状态。
        row.online = connection.source.online();
        row.device_id = mirror_device_id(c);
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

    /// 打开或关掉对这条连接上审查器的信任（docs/spec/daemon.md § 29.14）。
    pub(crate) async fn link_set(&self, c: &Ctx, caller: &Caller, params: MirrorLinkSetParams) -> Result<MirrorLink> {
        let MirrorLinkSetParams { node_id, trust_reviewer: on, confirm } = params;
        let find = || async {
            store::rows(&c.store)
                .await
                .map_err(storage_error)?
                .into_iter()
                .find(|row| row.node_id == node_id)
                .ok_or_else(|| RpcError::new(ErrorCode::NotFound, "no such mirror link"))
        };
        // 正在生效的值：有连接时是内存里的开关（重新配对时库写失败，内存已关而行可能还是开），否则是行里的
        let in_effect = |row: &MirrorLink| {
            self.sources.lock().unwrap().get(&node_id).map_or(row.trust_reviewer, |c| c.trust.load(Ordering::Acquire))
        };
        // 口令确认可能很慢（退避、哈希），不能占着连接操作锁：先在锁外看一眼、确认，进锁后再读一次。
        let needs_confirm = |row: &MirrorLink| on && in_effect(row) != on && !caller.local;
        let mut confirmed = false;
        let row = find().await?;
        let confirmed_identity = row.fingerprint.clone();
        if on {
            check_target(c)?;
        }
        if needs_confirm(&row) {
            c.enroll
                .confirm_owner_as(caller, confirm.as_deref(), "mirror.owner_rejected", "confirm", json!({}))
                .await?;
            confirmed = true;
        }
        drop(confirm);
        let _op = self.ops.lock().await;
        let row = find().await?;
        if on {
            check_target(c)?;
            // 等锁期间换了对端密钥的重新配对：刚才的确认是对原来那个身份给的
            if identity_changed(&confirmed_identity, &row.fingerprint) {
                return Err(err_reason(ErrorCode::Forbidden, "the linked node changed, confirm again", "confirm"));
            }
        }
        // 关掉时，内存和行都已经是关才是空操作：上一次关掉时库写失败的话，内存是关的、行还是开，
        // 重试必须把行补写成关，否则重启或同一密钥重新配对后信任会在没有确认的情况下回到开
        let memory_on = self.sources.lock().unwrap().get(&node_id).map(|c| c.trust.load(Ordering::Acquire));
        let changes = if on { in_effect(&row) != on } else { row.trust_reviewer || memory_on == Some(true) };
        if changes {
            // 锁外读到的值在等锁时变了（刚才是空操作，现在要打开）：这种情况没有确认过，不能放行
            if needs_confirm(&row) && !confirmed {
                return Err(err_reason(ErrorCode::Forbidden, "owner confirmation is required", "confirm"));
            }
            let connection = self.sources.lock().unwrap().get(&node_id).cloned();
            if on {
                if !store::set_trust(&c.store, &node_id, on).await.map_err(storage_error)? {
                    return Err(RpcError::new(ErrorCode::NotFound, "no such mirror link"));
                }
                if let Some(connection) = &connection {
                    connection.trust.store(on, Ordering::Release);
                }
            } else {
                // 关掉要保证工具门先不再信任：库写失败时返回错误，内存里已经是关的
                if let Some(connection) = &connection {
                    connection.trust.store(false, Ordering::Release);
                }
                if !store::set_trust(&c.store, &node_id, on).await.map_err(storage_error)? {
                    return Err(RpcError::new(ErrorCode::NotFound, "no such mirror link"));
                }
            }
            c.audit.record(caller, "mirror.trust", Some(&node_id), json!({ "node": node_id, "on": on })).await;
            c.peers.link_security_event(
                if on { SecurityEventKind::MirrorTargetTrustOn } else { SecurityEventKind::MirrorTargetTrustOff },
                &node_id,
                &row.name,
                Some(&caller.device_id),
            );
            if let Some(connection) = &connection {
                // 模式列表随开关变：等探测完成再返回，下一次 `agent.list` 和会话的复核已经是新的
                connection.reprobe_now(c).await;
            }
            changed(c);
        }
        let mut view = find().await?;
        if let Some(connection) = self.sources.lock().unwrap().get(&node_id) {
            connection.update_link_view(&mut view);
        }
        view.device_id = mirror_device_id(c);
        Ok(view)
    }

    pub(crate) async fn links(&self, c: &Ctx) -> Result<MirrorLinksResult> {
        let mut links = store::rows(&c.store).await.map_err(storage_error)?;
        let device_id = mirror_device_id(c);
        let sources = self.sources.lock().unwrap();
        for row in &mut links {
            if let Some(connection) = sources.get(&row.node_id) {
                connection.update_link_view(row);
            }
            row.device_id.clone_from(&device_id);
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
        self.bump_nodes();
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
        peer: Option<Peer>,
        initial: Option<(broadcast::Receiver<ClientEvent>, Option<Instant>)>,
    ) -> Arc<Connection> {
        let (events, last_read) = initial.map_or_else(
            || (peer.as_ref().map(|peer| peer.client.subscribe()), None),
            |(events, last)| (Some(events), last),
        );
        let refresh =
            Arc::new(Refresh::new(last_read, Duration::from_millis(self.status_probe_age_ms.load(Ordering::Relaxed))));
        let connection = Arc::new(Connection {
            source: Arc::new(NetworkSource::new(peer, row.status.clone(), self.offline_grace_ms.clone(), refresh)),
            trust: Arc::new(AtomicBool::new(row.trust_reviewer)),
            adapters: Mutex::default(),
            monitor: Mutex::default(),
        });
        self.sources.lock().unwrap().insert(row.node_id.clone(), connection.clone());
        self.bump_nodes();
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
                    Duration::from_millis(self.active_status_interval_ms.load(Ordering::Relaxed)),
                ),
            )));
        }
        connection
    }

    /// 不经 hub 登记一条离线连接，让别的测试不用配对也能调 `mirror.link_set` 这类方法。
    #[cfg(any(test, feature = "testing"))]
    pub(crate) async fn seed(&self, c: &Ctx, id: &str, name: &str) {
        let entry = client::NodeEntry { id: id.into(), name: name.into(), pubkey: String::new(), paired_at_ms: 0 };
        let row = store::save(&c.store, &entry).await.unwrap();
        self.add(c, &row, None, None);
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

    #[cfg(any(test, feature = "testing"))]
    pub(crate) fn set_handshake_timeout(&self, timeout: Duration) {
        *self.handshake_timeout.lock().unwrap() = Some(timeout);
    }
}

fn group(node: &str) -> String {
    format!("mirror:{node}")
}

impl Connection {
    fn update_link_view(&self, row: &mut MirrorLink) {
        // 报内存里正在生效的信任值，库里的行在写失败时可能落后
        row.trust_reviewer = self.trust.load(Ordering::Acquire);
        row.online = self.source.online();
        if let Some(error) = self.source.disconnect_reason() {
            row.online = false;
            if let Some(status) = &mut row.status {
                // 连接错误只加到当前视图，保留源报告的快照以便恢复连接。
                let (code, message) = source_status_issue(error);
                let issue = MirrorAgentIssue { code, message };
                for agent in &mut status.agents {
                    agent.status = AgentStatus::Error;
                    agent.issue = Some(issue.clone());
                }
            }
        }
    }

    fn close(&self) -> Vec<String> {
        if let Some(task) = self.monitor.lock().unwrap().take() {
            task.abort();
        }
        self.source.close()
    }

    async fn reprobe_now(&self, c: &Ctx) {
        let ids: Vec<String> = self.adapters.lock().unwrap().values().map(|a| a.adapter.id().to_string()).collect();
        for id in ids {
            c.agents.probe(&id, true).await;
        }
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
                        adapter: Arc::new(adapter.with_config(c.config.clone()).with_trust(self.trust.clone())),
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
    (fallback, push_interval, active_interval): (Duration, Duration, Duration),
) {
    let Some(source) = connection.upgrade().map(|connection| connection.source.clone()) else { return };
    let mut tick = tokio::time::interval_at(Instant::now() + fallback, fallback);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut active_tick = tokio::time::interval_at(Instant::now() + active_interval, active_interval);
    active_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let Some(peer) = source.peer.as_ref() else { return };
    let mut refused = peer.refused.subscribe();
    let mut online = already_read;
    let mut reason = None;
    let mut initial = !already_read && source.online();
    let mut push_pending = false;
    let mut push_not_before = Instant::now();
    loop {
        let (read, liveness) = if initial {
            initial = false;
            (true, false)
        } else {
            tokio::select! {
                _ = tick.tick() => (true, false),
                _ = active_tick.tick() => (source.has_active_turn(), true),
                _ = refused.changed() => (false, false),
                _ = source.refresh.requested.notified() => (true, false),
                _ = tokio::time::sleep_until(push_not_before), if push_pending => {
                    push_pending = false;
                    push_not_before = Instant::now() + push_interval;
                    // 只合并此刻已经排队的通知。开始读取后到的推送留给下一次读取。
                    events = events.resubscribe();
                    (true, false)
                }
                notice = events.recv() => match notice {
                    Ok(ClientEvent::NodeReady { node_id }) if node_id == node => {
                        peer.refused.send_if_modified(std::mem::take);
                        (true, false)
                    },
                    Ok(ClientEvent::NodeOffline { node_id }) if node_id == node => (false, false),
                    Ok(ClientEvent::HubDisconnected) => (false, false),
                    Ok(ClientEvent::Notification { node_id, notification })
                        if node_id == node && notification.method == methods::MIRROR_STATUS_CHANGED => {
                            push_pending = true;
                            (false, false)
                        },
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        push_pending = true;
                        (false, false)
                    },
                    Err(broadcast::error::RecvError::Closed) => return,
                    _ => continue,
                }
            }
        };
        let (Some(c), Some(connection)) = (ctx.upgrade(), connection.upgrade()) else { return };
        let ready = source.online();
        let reconnected = ready && !online;
        let current_reason = source.disconnect_reason().map(|reason| reason.to_string());
        if online != ready || reason != current_reason {
            online = ready;
            reason = current_reason;
            changed(&c);
            c.mirror_links.bump_nodes();
            connection.reprobe(&c);
        }
        if !ready {
            source.refresh.complete();
            continue;
        }
        if read || reconnected {
            source.refresh.begin();
            refresh_status(&c, &connection, &node, read && liveness).await;
            source.refresh.complete();
        }
    }
}

async fn refresh_status(c: &Ctx, connection: &Arc<Connection>, node: &str, liveness: bool) {
    let Ok(status) = connection.source.fetch_status(liveness).await else { return };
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

/// 两次读到的指纹不同：这条连接在两次读取之间换成了另一个身份。
fn identity_changed(confirmed: &str, now: &str) -> bool {
    confirmed != now
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::{NodeEntry, TestTransport};
    use crate::testutil::{eventually, TestDaemon};

    use crate::testutil::TestClient;
    use anycon_protocol::{
        AgentStatus, MirrorAgent, NodeInfo, PermissionListResult, PermissionRequest, Project, SessionSendResult,
        SessionStatus, SessionSummary,
    };
    use uuid::Uuid;

    const WAIT: Duration = Duration::from_secs(5);

    #[tokio::test]
    async fn mirror_links_reports_the_project_device_while_offline() {
        let td = TestDaemon::start().await;
        let mut state = HubState::load(&td.paths.mirror_dir(), "");
        state.device_id = Some("project-mirror".into());
        let source = NodeEntry { id: "source".into(), name: "Source".into(), pubkey: String::new(), paired_at_ms: 0 };
        state.nodes.push(source.clone());
        state.save().unwrap();
        store::save(&td.ctx.store, &source).await.unwrap();

        let links: MirrorLinksResult = td.local_cli_client().call(&td, methods::MIRROR_LINKS, json!({})).await.unwrap();
        let [link] = links.links.as_slice() else { panic!("expected one offline link") };
        assert_eq!(link.node_id, source.id);
        assert_eq!(link.device_id.as_deref(), Some("project-mirror"));
        assert!(!link.online);
        td.shutdown().await;
    }

    fn memory_trust(td: &TestDaemon, node: &str) -> bool {
        td.ctx.mirror_links.sources.lock().unwrap().get(node).unwrap().trust.load(Ordering::Acquire)
    }

    #[tokio::test]
    async fn turning_trust_off_takes_effect_in_memory_even_when_the_store_write_fails() {
        let td = TestDaemon::start().await;
        td.seed_mirror_link("a", "Source").await;
        let mut client = td.local_cli_client();
        let set = |on: bool| json!({"node_id": "a", "trust_reviewer": on});
        let _: MirrorLink = client.call(&td, methods::MIRROR_LINK_SET, set(true)).await.unwrap();
        assert!(memory_trust(&td, "a"));
        sqlx::query(
            "CREATE TRIGGER fail_trust_write BEFORE UPDATE ON mirror_links BEGIN SELECT RAISE(ABORT, 'disk'); END",
        )
        .execute(td.ctx.store.pool())
        .await
        .unwrap();
        client.call::<MirrorLink>(&td, methods::MIRROR_LINK_SET, set(false)).await.unwrap_err();
        assert!(!memory_trust(&td, "a"), "the gate no longer trusts although the row could not be written");
        let stored = store::rows(&td.ctx.store).await.unwrap();
        assert!(stored[0].trust_reviewer, "the row is unchanged");
        td.shutdown().await;
    }

    #[tokio::test]
    async fn trust_reported_and_checked_is_the_value_in_effect_when_the_row_is_stale() {
        let td = TestDaemon::start().await;
        td.seed_mirror_link("a", "Source").await;
        let mut client = td.local_cli_client();
        let set = |on: bool| json!({"node_id": "a", "trust_reviewer": on});
        let _: MirrorLink = client.call(&td, methods::MIRROR_LINK_SET, set(true)).await.unwrap();
        // 重新配对时库写失败的结果：内存已关，行还是开
        td.ctx.mirror_links.sources.lock().unwrap().get("a").unwrap().trust.store(false, Ordering::Release);
        assert!(store::rows(&td.ctx.store).await.unwrap()[0].trust_reviewer);
        let links: MirrorLinksResult = client.call(&td, methods::MIRROR_LINKS, json!({})).await.unwrap();
        assert!(!links.links[0].trust_reviewer, "the list reports what the gate uses");
        // 打开不是空操作：库写失败时报错，说明走了正常路径
        sqlx::query(
            "CREATE TRIGGER fail_trust_write BEFORE UPDATE ON mirror_links BEGIN SELECT RAISE(ABORT, 'disk'); END",
        )
        .execute(td.ctx.store.pool())
        .await
        .unwrap();
        client.call::<MirrorLink>(&td, methods::MIRROR_LINK_SET, set(true)).await.unwrap_err();
        assert!(!memory_trust(&td, "a"), "a failed write must not turn trust on");
        sqlx::query("DROP TRIGGER fail_trust_write").execute(td.ctx.store.pool()).await.unwrap();
        let view: MirrorLink = client.call(&td, methods::MIRROR_LINK_SET, set(true)).await.unwrap();
        assert!(view.trust_reviewer);
        assert!(memory_trust(&td, "a"), "the mode comes back");
        td.shutdown().await;
    }

    #[test]
    fn a_confirmation_given_for_one_key_does_not_carry_over_to_another() {
        assert!(!identity_changed("aa:bb", "aa:bb"));
        assert!(identity_changed("aa:bb", "cc:dd"));
    }

    async fn connected_target(td: &TestDaemon, interval: Duration) -> (TestTransport, TestClient, SessionSummary) {
        let (client, peer) = TestTransport::connected("a");
        let links = &td.ctx.mirror_links;
        links.active_status_interval_ms.store(interval.as_millis() as u64, Ordering::Relaxed);
        links.routes.install(&client);
        let mut row = store::save(
            &td.ctx.store,
            &NodeEntry { id: "a".into(), name: "Source".into(), pubkey: String::new(), paired_at_ms: 0 },
        )
        .await
        .unwrap();
        row.status = Some(MirrorStatus {
            name: "Source".into(),
            enabled: true,
            paused: false,
            agents: vec![MirrorAgent {
                id: "mock".into(),
                label: "Mock".into(),
                status: AgentStatus::Ready,
                version: None,
                issue: None,
                models: vec![],
                allow_custom_model: false,
                reviewer: false,
            }],
            remaining_runs: 2,
            remaining_turns: 20,
            checks: None,
        });
        let notes = client.subscribe();
        let peer_client = Peer::new(client, row.node_id.clone(), links.routes.clone());
        store::update(&td.ctx.store, &row.node_id, row.status.as_ref().unwrap()).await.unwrap();
        links.add(&td.ctx, &row, Some(peer_client), Some((notes, Some(Instant::now()))));
        let mut owner = td.local_cli_client();
        let _: Project =
            owner.call(td, methods::WORKSPACE_CREATE, json!({"name":"project","git_init":false})).await.unwrap();
        wait_ready(td, "registered mirror agent is ready before creating a session").await;
        let session: SessionSummary = owner
            .call(
                td,
                methods::SESSION_CREATE,
                json!({"agent":"mock@a","project":"project","settings":{"mode":"default"}}),
            )
            .await
            .unwrap();
        let _: Empty = owner.call(td, methods::SESSION_WATCH, json!({"session_id":session.id})).await.unwrap();
        (peer, owner, session)
    }

    async fn wait_ready(td: &TestDaemon, step: &str) {
        assert!(
            eventually(WAIT, || async {
                td.ctx.agents.info("mock@a").is_some_and(|info| info.status == AgentStatus::Ready)
            })
            .await,
            "{step}"
        );
    }

    async fn open_turn(
        td: &TestDaemon,
        peer: &mut TestTransport,
        owner: &mut TestClient,
        session: &SessionSummary,
        message: &str,
    ) -> (serde_json::Value, serde_json::Value) {
        let _: SessionSendResult = owner
            .call(
                td,
                methods::SESSION_SEND,
                json!({
                    "session_id":session.id, "message_id":message, "content":"run a turn"
                }),
            )
            .await
            .unwrap();
        let spawn = peer.next().await;
        assert_eq!(spawn.method, methods::MIRROR_SPAWN, "B opens or resumes the source run");
        let run = spawn.params["run_id"].clone();
        spawn.reply(json!({"resumed":message == "second"}));
        let send = peer.next().await;
        assert_eq!(send.method, methods::MIRROR_SEND, "B sends the turn after the spawn reply");
        assert_eq!(send.params["run_id"], run);
        let turn = send.params["turn"].clone();
        send.reply(json!({}));
        (run, turn)
    }

    fn send_write(peer: &TestTransport, run: &serde_json::Value, seq: u64, id: &str) {
        peer.notify(
            methods::MIRROR_CALL,
            json!({
                "run_id":run,"seq":seq,"call_id":id,"tool":"Write","input":{"file_path":id,"content":"blocked"}
            }),
        );
    }

    async fn waiting_write(owner: &mut TestClient, session: &SessionSummary) -> PermissionRequest {
        let note = owner
            .wait_notification(WAIT, |note| {
                note.method == methods::PERMISSION_REQUEST && note.params["session_id"] == session.id
            })
            .await
            .expect("B requests approval for the source's Write call");
        serde_json::from_value(note.params).unwrap()
    }

    async fn assert_interrupted(
        td: &TestDaemon,
        owner: &mut TestClient,
        session: &SessionSummary,
        p: PermissionRequest,
        wait: Duration,
    ) {
        owner
            .wait_notification(wait, |note| {
                note.method == methods::PERMISSION_RESOLVED && note.params["request_id"] == p.request_id
            })
            .await
            .expect("the pending approval is withdrawn");
        assert!(
            eventually(wait, || async {
                td.ctx.sessions.get_summary(&session.id).await.unwrap().status == SessionStatus::Interrupted
            })
            .await,
            "B marks the interrupted turn as interrupted"
        );
        let pending: PermissionListResult = owner.call(td, methods::PERMISSION_LIST, json!({})).await.unwrap();
        assert!(pending.requests.is_empty());
        let history: anycon_protocol::SessionHistoryResult =
            owner.call(td, methods::SESSION_HISTORY, json!({"session_id":session.id})).await.unwrap();
        assert!(history.events.iter().any(|entry| matches!(
            &entry.event,
            anycon_protocol::Event::Notice { code, .. } if code == "agent_unavailable"
        )));
        assert!(!td.workspace.join("project/first-write").exists());
        assert!(!td
            .ctx
            .audit
            .query(None, None, 100)
            .await
            .iter()
            .any(|entry| { entry.target.as_deref() == Some(&session.id) && entry.action.starts_with("mirror.tool") }));
    }

    async fn send_message(td: &TestDaemon, owner: &mut TestClient, session: &SessionSummary, message: &str) {
        let _: SessionSendResult = owner
            .call(td, methods::SESSION_SEND, json!({"session_id":session.id,"message_id":message,"content":"hi"}))
            .await
            .unwrap();
    }

    async fn session_event(
        owner: &mut TestClient,
        session: &SessionSummary,
        kind: &str,
        code: &str,
    ) -> serde_json::Value {
        let note = owner
            .wait_notification(WAIT, |note| {
                note.method == methods::SESSION_EVENT
                    && note.params["session_id"] == session.id
                    && note.params["event"]["type"] == kind
                    && note.params["event"]["code"] == code
            })
            .await
            .unwrap_or_else(|| panic!("the session reports {code}"));
        note.params["event"].clone()
    }

    async fn interrupted_run(
        td: &TestDaemon,
        peer: &mut TestTransport,
        owner: &mut TestClient,
        session: &SessionSummary,
    ) -> serde_json::Value {
        send_message(td, owner, session, "first").await;
        let spawn = peer.next().await;
        assert_eq!(spawn.method, methods::MIRROR_SPAWN);
        let run = spawn.params["run_id"].clone();
        spawn.reply(json!({"resumed":false}));
        let send = peer.next().await;
        assert_eq!(send.method, methods::MIRROR_SEND);
        assert_eq!(send.params["run_id"], run);
        send.reject(err_reason(ErrorCode::Forbidden, "run is owned by another device", "mirror_device"));
        session_event(owner, session, "notice", "agent_disconnected").await;
        assert_eq!(td.ctx.sessions.get_summary(&session.id).await.unwrap().status, SessionStatus::Interrupted);
        assert!(td.ctx.mirror_links.links(&td.ctx).await.unwrap().links[0].online);
        run
    }

    #[tokio::test]
    async fn mirror_run_owned_by_another_device_starts_and_saves_a_new_conversation() {
        let td = TestDaemon::start().await;
        let (mut peer, mut owner, session) = connected_target(&td, ACTIVE_STATUS_INTERVAL).await;
        let old_run = interrupted_run(&td, &mut peer, &mut owner, &session).await;

        send_message(&td, &mut owner, &session, "second").await;
        let spawn = peer.next().await;
        assert_eq!(spawn.method, methods::MIRROR_SPAWN);
        assert_eq!(spawn.params["run_id"], old_run);
        spawn.reject(err_reason(ErrorCode::Forbidden, "run is owned by another device", "mirror_device"));
        let spawn = peer.next().await;
        assert_eq!(spawn.method, methods::MIRROR_SPAWN);
        let new_run = spawn.params["run_id"].clone();
        assert_ne!(new_run, old_run);
        assert_eq!(Uuid::parse_str(new_run.as_str().unwrap()).unwrap().get_version_num(), 4);
        spawn.reply(json!({"resumed":false}));

        let send = peer.next().await;
        assert_eq!(send.method, methods::MIRROR_SEND);
        assert_eq!(send.params["run_id"], new_run);
        assert_eq!(send.params["message_id"], "second");
        assert_eq!(send.params["text"], "hi");
        let error = session_event(&mut owner, &session, "error", "agent_context_reset").await;
        assert_eq!(error["recoverable"], true);
        let row = td.ctx.store.get_session(&session.id).await.unwrap().unwrap();
        assert_eq!(row.agent_session_id.as_deref(), new_run.as_str());
        assert!(row.launch_args.is_null());
        assert!(td.ctx.mirror_links.links(&td.ctx).await.unwrap().links[0].online);
        let agent = td.ctx.agents.info("mock@a").unwrap();
        assert_eq!(agent.status, AgentStatus::Ready);
        assert!(agent.issue.is_none());
        send.reply(json!({}));

        peer.notify(methods::MIRROR_EVENT, json!({"run_id":new_run,"seq":1,"event":{"type":"exited"}}));
        session_event(&mut owner, &session, "notice", "agent_disconnected").await;
        send_message(&td, &mut owner, &session, "third").await;
        let mut spawn = peer.next().await;
        while spawn.method == methods::MIRROR_ACK {
            spawn.reply(json!({}));
            spawn = peer.next().await;
        }
        assert_eq!(spawn.method, methods::MIRROR_SPAWN);
        assert_eq!(spawn.params["run_id"], new_run);
        spawn.reply(json!({"resumed":true}));
        let send = peer.next().await;
        assert_eq!(send.method, methods::MIRROR_SEND);
        assert_eq!(send.params["message_id"], "third");
        send.reply(json!({}));
        drop(peer);
        td.shutdown().await;
    }

    #[tokio::test]
    async fn mirror_spawn_does_not_replace_the_run_id_twice() {
        let td = TestDaemon::start().await;
        let (mut peer, mut owner, session) = connected_target(&td, ACTIVE_STATUS_INTERVAL).await;
        let old_run = interrupted_run(&td, &mut peer, &mut owner, &session).await;

        send_message(&td, &mut owner, &session, "second").await;
        let spawn = peer.next().await;
        assert_eq!(spawn.method, methods::MIRROR_SPAWN);
        assert_eq!(spawn.params["run_id"], old_run);
        spawn.reject(err_reason(ErrorCode::Forbidden, "run is owned by another device", "mirror_device"));
        let spawn = peer.next().await;
        assert_eq!(spawn.method, methods::MIRROR_SPAWN);
        assert_ne!(spawn.params["run_id"], old_run);
        spawn.reject(err_reason(ErrorCode::Forbidden, "run is owned by another device", "mirror_device"));
        let error = session_event(&mut owner, &session, "error", "agent_request_rejected").await;
        assert_eq!(error["recoverable"], true);
        let row = td.ctx.store.get_session(&session.id).await.unwrap().unwrap();
        assert_eq!(row.agent_session_id.as_deref(), old_run.as_str());
        assert!(td.ctx.mirror_links.links(&td.ctx).await.unwrap().links[0].online);
        drop(peer);
        td.shutdown().await;
    }

    async fn assert_link_revoked(td: &TestDaemon) {
        assert!(!td.ctx.mirror_links.links(&td.ctx).await.unwrap().links[0].online);
        assert!(
            eventually(WAIT, || async {
                td.ctx
                    .agents
                    .info("mock@a")
                    .and_then(|info| info.issue.clone())
                    .is_some_and(|issue| issue.code == "link_revoked")
            })
            .await,
            "the agent link is marked as revoked"
        );
    }

    #[tokio::test]
    async fn mirror_spawn_not_paired_interrupts_the_session_and_marks_the_link_revoked() {
        let td = TestDaemon::start().await;
        let (mut peer, mut owner, session) = connected_target(&td, ACTIVE_STATUS_INTERVAL).await;
        send_message(&td, &mut owner, &session, "first").await;
        let spawn = peer.next().await;
        assert_eq!(spawn.method, methods::MIRROR_SPAWN);
        spawn.reject(err_reason(ErrorCode::Forbidden, "mirror device is not paired", "not_paired"));
        session_event(&mut owner, &session, "notice", "agent_unavailable").await;
        assert_eq!(td.ctx.sessions.get_summary(&session.id).await.unwrap().status, SessionStatus::Interrupted);
        assert_link_revoked(&td).await;
        drop(peer);
        td.shutdown().await;
    }

    #[tokio::test]
    async fn mirror_status_mirror_device_marks_the_link_revoked() {
        let td = TestDaemon::start().await;
        let (mut peer, _owner, _session) = connected_target(&td, ACTIVE_STATUS_INTERVAL).await;
        peer.notify(methods::MIRROR_STATUS_CHANGED, json!({}));
        let status = peer.next().await;
        assert_eq!(status.method, methods::MIRROR_STATUS);
        status.reject(err_reason(ErrorCode::Forbidden, "mirror device is forbidden", "mirror_device"));
        assert!(
            eventually(WAIT, || async { !td.ctx.mirror_links.links(&td.ctx).await.unwrap().links[0].online }).await
        );
        assert_link_revoked(&td).await;
        drop(peer);
        td.shutdown().await;
    }

    #[tokio::test]
    async fn mirror_spawn_and_send_refusals_reread_status_and_update_agent_list() {
        for (method, reason, problem, action) in [
            (methods::MIRROR_SPAWN, "no_capacity", "no free session slot", "Restart agent"),
            (methods::MIRROR_SEND, "budget", "today's message allowance", "Try again tomorrow"),
        ] {
            let td = TestDaemon::start().await;
            let notifications = Arc::new(crate::notify::testing::Recorder::default());
            td.ctx.notifier.set_out(notifications.clone());
            let (mut peer, mut owner, session) = connected_target(&td, ACTIVE_STATUS_INTERVAL).await;
            let _: SessionSendResult = owner
                .call(&td, methods::SESSION_SEND, json!({"session_id":session.id,"message_id":"first","content":"hi"}))
                .await
                .unwrap();
            let spawn = peer.next().await;
            assert_eq!(spawn.method, methods::MIRROR_SPAWN);
            let refused = if method == methods::MIRROR_SEND {
                spawn.reply(json!({"resumed":false}));
                peer.next().await
            } else {
                spawn
            };
            assert_eq!(refused.method, method);
            refused.reject(crate::worktree::err_reason(ErrorCode::Invalid, "mirror request rejected", reason));

            // 只回复拒绝触发的查询，不发送状态变更推送。
            tokio::time::timeout(WAIT, async {
                loop {
                    let request = peer.next().await;
                    if request.method == methods::MIRROR_STATUS {
                        let mut status =
                            td.ctx.mirror_links.links(&td.ctx).await.unwrap().links.remove(0).status.unwrap();
                        status.agents[0].version = Some("2.0".into());
                        request.reply(json!(status));
                        break;
                    }
                    assert_eq!(request.method, methods::MIRROR_SHUTDOWN);
                    request.reply(json!({}));
                }
            })
            .await
            .expect("the refusal triggers mirror.status");

            let note = owner
                .wait_notification(WAIT, |note| {
                    note.method == methods::SESSION_EVENT
                        && note.params["session_id"] == session.id
                        && note.params["event"]["type"] == "error"
                })
                .await
                .expect("the project session reports the refusal");
            let error = &note.params["event"];
            assert_eq!(error["code"], "agent_request_rejected");
            assert_eq!(error["recoverable"], true);
            let message = error["message"].as_str().unwrap();
            assert!(message.contains(problem) && message.contains(action), "{message}");
            assert_eq!(td.ctx.sessions.get_summary(&session.id).await.unwrap().status, SessionStatus::Error);
            assert!(
                eventually(WAIT, || async {
                    notifications.0.lock().unwrap().iter().any(|n| {
                        n.category == anycon_protocol::NotifyCategory::Error
                            && n.session_id.as_deref() == Some(session.id.as_str())
                    })
                })
                .await,
                "the rejected request sends an error push for the session"
            );

            let mut observer = td.local_cli_client();
            tokio::time::timeout(WAIT, async {
                // agent.list 只读缓存，版本必须来自拒绝触发的那次查询。
                loop {
                    let agents: anycon_protocol::AgentListResult =
                        observer.call(&td, methods::AGENT_LIST, json!({})).await.unwrap();
                    if agents.agents.iter().any(|agent| agent.id == "mock@a" && agent.version.as_deref() == Some("2.0"))
                    {
                        break;
                    }
                    observer.wait_notification(WAIT, |note| note.method == methods::AGENT_CHANGED).await.unwrap();
                }
            })
            .await
            .expect("agent.list includes the refreshed metadata");
            drop(peer);
            td.shutdown().await;
        }
    }

    #[tokio::test]
    async fn mirror_active_status_interrupts_an_approval_when_a_no_longer_recognizes_b() {
        let a = TestDaemon::start_mirror_serve(&[]).await;
        let mut a_owner = a.local_cli_client();
        let mut b_device = a.mirror_device_client("b", "B").await;
        let b = TestDaemon::start_with(&[("hub.url", r#""http://127.0.0.1:1""#)], false).await;
        let interval = Duration::from_secs(1);
        let (mut peer, mut owner, session) = connected_target(&b, interval).await;
        assert!(
            tokio::time::timeout(interval + Duration::from_millis(100), peer.next()).await.is_err(),
            "there is no active status probe for an idle connection"
        );

        let (run, _) = open_turn(&b, &mut peer, &mut owner, &session, "first").await;
        send_write(&peer, &run, 1, "first-write");
        let permission = waiting_write(&mut owner, &session).await;
        let next_status = async |peer: &mut TestTransport| loop {
            let request = peer.next().await;
            if request.method == methods::MIRROR_STATUS {
                return request;
            }
            assert_eq!(request.method, methods::MIRROR_ACK, "only an ACK can precede the active status probe");
            request.reply(json!({}));
        };
        next_status(&mut peer).await.reject(RpcError::new(ErrorCode::Busy, "try again"));
        assert_ne!(b.ctx.sessions.get_summary(&session.id).await.unwrap().status, SessionStatus::Interrupted);
        let _: Empty = a_owner.call(&a, methods::NODE_REVOKE_DEVICE, json!({"device_id":"b"})).await.unwrap();
        assert!(a.ctx.peers.record("b").is_none());
        // 不转发吊销通知或 RESET，测试通道继续在线。下一次定时读取交给 A 的 RPC 实现。
        let request = tokio::time::timeout(interval + Duration::from_millis(200), next_status(&mut peer))
            .await
            .expect("B sends the next active probe while still waiting for approval");
        let error =
            b_device.call::<MirrorStatus>(&a, methods::MIRROR_STATUS, request.params.clone()).await.unwrap_err();
        assert_eq!(error.data.as_ref().unwrap().reason.as_deref(), Some("not_paired"));
        request.reject(error);
        assert_interrupted(&b, &mut owner, &session, permission, interval).await;
        let links = b.ctx.mirror_links.links(&b.ctx).await.unwrap().links;
        assert!(!links[0].online);
        let agent = &links[0].status.as_ref().unwrap().agents[0];
        assert_eq!(agent.issue.as_ref().unwrap().code, "link_revoked");
        assert!(
            eventually(WAIT, || async {
                b.ctx
                    .agents
                    .info("mock@a")
                    .and_then(|info| info.issue.clone())
                    .is_some_and(|issue| issue.code == "link_revoked")
            })
            .await,
            "agent list reports the refusal rather than an ordinary loss of transport"
        );

        let links = &b.ctx.mirror_links;
        let previous = links.sources.lock().unwrap()["a"].clone();
        *links.client.lock().unwrap() = Some(previous.source.peer.as_ref().unwrap().client.clone());
        peer.online(false);
        let entry = NodeEntry { id: "a".into(), name: "Source".into(), pubkey: String::new(), paired_at_ms: 1 };
        let params = json!({"node_id":"a","code":"new code"});
        let (linked, ()) = tokio::join!(
            owner.call::<MirrorLink>(&b, methods::MIRROR_LINK, params.clone()),
            peer.accept_pair(entry.clone()),
        );
        let linked = linked.unwrap();
        assert!(!linked.online);
        let agent = &linked.status.as_ref().unwrap().agents[0];
        assert_eq!(agent.status, AgentStatus::Ready);
        assert!(agent.issue.is_none(), "the pairing response shows the cached status while the hub reconnects");
        assert!(Arc::ptr_eq(&links.sources.lock().unwrap()["a"], &previous));
        let listed = links.links(&b.ctx).await.unwrap().links;
        assert!(!listed[0].online);
        let issue = listed[0].status.as_ref().unwrap().agents[0].issue.as_ref().unwrap();
        assert_eq!(issue.code, "link_revoked", "the list still reflects the current transport refusal");

        let (new_client, mut new_peer) = TestTransport::connected("a");
        *links.client.lock().unwrap() = Some(new_client.clone());
        let (linked, ()) = tokio::join!(owner.call::<MirrorLink>(&b, methods::MIRROR_LINK, params), async {
            new_peer.accept_pair(entry).await;
            let request = new_peer.next().await;
            assert_eq!(request.method, methods::MIRROR_STATUS);
            request.reply(json!(linked.status));
        });
        assert!(linked.unwrap().online);
        let current = links.sources.lock().unwrap()["a"].clone();
        assert!(current.source.peer.as_ref().unwrap().client.same_as(&new_client));
        assert!(previous.monitor.lock().unwrap().is_none());
        drop(new_peer);
        b.shutdown().await;
        a.shutdown().await;
    }

    #[tokio::test]
    async fn mirror_target_off_refuses_calls_interrupts_and_resumes_on_the_same_connection() {
        let td = TestDaemon::start().await;
        let (mut peer, mut owner, session) = connected_target(&td, ACTIVE_STATUS_INTERVAL).await;
        let (run, _) = open_turn(&td, &mut peer, &mut owner, &session, "first").await;
        send_write(&peer, &run, 1, "first-write");
        let permission = waiting_write(&mut owner, &session).await;

        crate::config::set_value(&td.paths, "mirror.target", "false").unwrap();
        td.ctx.config.reload().unwrap();
        send_write(&peer, &run, 2, "late-write");
        let finish = async {
            let mut rejected = std::collections::BTreeSet::new();
            loop {
                let request = peer.next().await;
                match request.method.as_str() {
                    methods::MIRROR_ACK => request.reply(json!({})),
                    methods::MIRROR_RESULT => {
                        assert_eq!(request.params["is_error"], true, "an unstarted tool call receives an error");
                        rejected.insert(request.params["call_id"].as_str().unwrap().to_owned());
                        request.reply(json!({}));
                    }
                    methods::MIRROR_SHUTDOWN => {
                        assert_eq!(request.params["run_id"], run, "B asks A to stop the interrupted run");
                        request.reply(json!({}));
                        break;
                    }
                    other => panic!("unexpected request while target is off: {other}"),
                }
            }
            assert_eq!(rejected, ["first-write".into(), "late-write".into()].into_iter().collect());
        };
        tokio::time::timeout(WAIT, finish)
            .await
            .expect("B rejects the tools and requests shutdown on the existing connection");
        assert_interrupted(&td, &mut owner, &session, permission, WAIT).await;
        assert!(!td.workspace.join("project/late-write").exists());
        let info: NodeInfo = owner.call(&td, methods::NODE_INFO, json!({})).await.unwrap();
        assert!(info.mirror_source && !info.mirror_target && info.capabilities.mirror_target);
        let listed: anycon_protocol::AgentListResult = owner.call(&td, methods::AGENT_LIST, json!({})).await.unwrap();
        let agent = listed.agents.iter().find(|agent| agent.id == "mock@a").unwrap();
        assert_eq!((agent.status, agent.issue.as_ref().unwrap().code.as_str()), (AgentStatus::Disabled, "target_off"));
        for (method, params) in [
            (methods::SESSION_CREATE, json!({"agent":"mock@a","project":"project"})),
            (methods::SESSION_SEND, json!({"session_id":session.id,"message_id":"blocked","content":"blocked"})),
        ] {
            let error = owner.call::<serde_json::Value>(&td, method, params).await.unwrap_err();
            assert_eq!(error.stable_code(), Some(ErrorCode::AgentUnavailable), "{method}");
        }
        let error = owner
            .call::<MirrorLink>(&td, methods::MIRROR_LINK, json!({"code":"unused","node_id":"a"}))
            .await
            .unwrap_err();
        assert_eq!(error.stable_code(), Some(ErrorCode::Forbidden));
        assert_eq!(error.data.unwrap().reason.as_deref(), Some("target_off"));
        assert!(td.ctx.mirror_links.links(&td.ctx).await.unwrap().links[0].online);
        let absent = owner.call::<Empty>(&td, methods::MIRROR_UNLINK, json!({"node_id":"unknown"})).await.unwrap_err();
        assert_eq!(absent.stable_code(), Some(ErrorCode::NotFound), "unlink remains available");

        crate::config::set_value(&td.paths, "mirror.target", "true").unwrap();
        td.ctx.config.reload().unwrap();
        wait_ready(&td, "the mirror agent is available after reopening target").await;
        let (resumed, turn) = open_turn(&td, &mut peer, &mut owner, &session, "second").await;
        assert_eq!(resumed, run, "B resumes the original run id");
        peer.notify(
            methods::MIRROR_EVENT,
            json!({
                "run_id":run,"seq":1,"event":{"type":"turn_done","turn":turn,"reason":"completed"}
            }),
        );
        assert!(
            eventually(WAIT, || async {
                td.ctx.sessions.get_summary(&session.id).await.unwrap().status == SessionStatus::Idle
            })
            .await,
            "the resumed turn completes"
        );
        td.shutdown().await;
    }

    #[tokio::test]
    async fn mirror_remote_link_uses_the_shared_owner_backoff_and_audit() {
        let td = TestDaemon::start().await;
        let mut remote = td.hub_client("phone", "Phone");
        let mut local = td.local_cli_client();
        let password = "trusted test passphrase";
        let wrong = "wrong test passphrase";
        let base = json!({"node_id":"a","code":"not logged"});
        let verify = |error: RpcError, reason: &str| {
            assert_eq!(error.stable_code(), Some(ErrorCode::Forbidden));
            assert!(!error.message.contains(wrong));
            let data = error.data.unwrap();
            assert_eq!(data.field.as_deref(), Some("confirm"));
            assert_eq!(data.reason.as_deref(), Some(reason));
            data
        };
        let error = remote.call::<MirrorLink>(&td, methods::MIRROR_LINK, base.clone()).await.unwrap_err();
        verify(error, "owner_password_unset");
        let _: Empty = remote.call(&td, methods::NODE_SET_ENROLL_PASSWORD, json!({"password":password})).await.unwrap();
        let mut confirmed = base.clone();
        confirmed["confirm"] = json!(password);
        let error = remote.call::<MirrorLink>(&td, methods::MIRROR_LINK, confirmed.clone()).await.unwrap_err();
        verify(error, "owner_password_untrusted");
        let _: Empty = local.call(&td, methods::NODE_SET_ENROLL_PASSWORD, json!({"password":password})).await.unwrap();
        let error = remote.call::<MirrorLink>(&td, methods::MIRROR_LINK, base.clone()).await.unwrap_err();
        verify(error, "owner_required");
        let mut bad = base.clone();
        bad["confirm"] = json!(wrong);
        for _ in 0..crate::enroll::OWNER_BACKOFF_FROM {
            let error = remote.call::<MirrorLink>(&td, methods::MIRROR_LINK, bad.clone()).await.unwrap_err();
            verify(error, "owner_wrong_password");
        }
        let error = remote.call::<MirrorLink>(&td, methods::MIRROR_LINK, confirmed.clone()).await.unwrap_err();
        assert!(verify(error, "owner_backoff").retry_after_ms.is_some());
        crate::config::set_value(&td.paths, "mirror.source", "false").unwrap();
        td.ctx.config.reload().unwrap();
        let config_error = remote
            .call::<serde_json::Value>(
                &td,
                methods::NODE_SET_CONFIG,
                json!({
                    "changes":[{"key":"mirror.source","value":true}],"password":password
                }),
            )
            .await
            .unwrap_err();
        assert_eq!(
            config_error.data.unwrap().reason.as_deref(),
            Some("owner_backoff"),
            "config shares the mirror link backoff"
        );
        let password_row = td.ctx.store.enroll_password_get().await.unwrap().unwrap();
        assert_eq!(password_row.owner_failures, crate::enroll::OWNER_BACKOFF_FROM);
        let local_error = local.call::<MirrorLink>(&td, methods::MIRROR_LINK, base).await.unwrap_err();
        assert_eq!(local_error.data.unwrap().reason.as_deref(), Some("no_hub"));
        assert!(td.ctx.mirror_links.client().is_none());
        let _: Empty = local.call(&td, methods::NODE_SET_ENROLL_PASSWORD, json!({"password":password})).await.unwrap();
        let error = remote.call::<MirrorLink>(&td, methods::MIRROR_LINK, confirmed).await.unwrap_err();
        assert_eq!(error.data.unwrap().reason.as_deref(), Some("no_hub"), "correct confirmation reaches pairing");
        let audit = td.ctx.audit.query(None, None, 100).await;
        let rejected: Vec<_> = audit.iter().filter(|entry| entry.action == "mirror.owner_rejected").collect();
        for reason in [
            "owner_password_unset",
            "owner_password_untrusted",
            "owner_required",
            "owner_wrong_password",
            "owner_backoff",
        ] {
            assert!(rejected.iter().any(|entry| entry.detail["reason"] == reason), "{reason}");
        }
        assert!(!serde_json::to_string(&rejected).unwrap().contains("passphrase"));
        assert!(!serde_json::to_string(&rejected).unwrap().contains("not logged"));
        td.shutdown().await;
    }

    #[tokio::test]
    async fn mirror_remote_link_reaches_the_owner_lock_with_prior_config_failures() {
        let td = TestDaemon::start().await;
        let mut remote = td.hub_client("phone", "Phone");
        let mut local = td.local_cli_client();
        let password = "local owner passphrase";
        let wrong = "wrong passphrase";
        let _: Empty = local.call(&td, methods::NODE_SET_ENROLL_PASSWORD, json!({"password":password})).await.unwrap();
        crate::config::set_value_blocking(&td.paths, "mirror.source", "false").await.unwrap();
        td.ctx.config.reload().unwrap();
        let reason = |error: &RpcError| error.data.as_ref().unwrap().reason.clone().unwrap();
        for _ in 1..crate::enroll::OWNER_BACKOFF_FROM {
            let error = remote
                .call::<serde_json::Value>(
                    &td,
                    methods::NODE_SET_CONFIG,
                    json!({"changes":[{"key":"mirror.source","value":true}],"password":wrong}),
                )
                .await
                .unwrap_err();
            assert_eq!(reason(&error), "owner_wrong_password");
        }
        let config_failures = td.ctx.store.enroll_password_get().await.unwrap().unwrap().owner_failures;
        assert_eq!(config_failures, crate::enroll::OWNER_BACKOFF_FROM - 1);

        let args = |confirm| json!({"node_id":"a","code":"unused","confirm":confirm});
        let error = remote.call::<MirrorLink>(&td, methods::MIRROR_LINK, args(wrong)).await.unwrap_err();
        assert_eq!(reason(&error), "owner_wrong_password");
        let error = remote.call::<MirrorLink>(&td, methods::MIRROR_LINK, args(password)).await.unwrap_err();
        assert_eq!(reason(&error), "owner_backoff");
        let wait = error.data.unwrap().retry_after_ms.unwrap();
        assert!((50_000..=60_000).contains(&wait), "{wait}");
        let row = td.ctx.store.enroll_password_get().await.unwrap().unwrap();
        assert_eq!(row.owner_failures, crate::enroll::OWNER_BACKOFF_FROM);

        td.ctx.enroll.clock().advance(61_000);
        let error = remote.call::<MirrorLink>(&td, methods::MIRROR_LINK, args(password)).await.unwrap_err();
        assert_eq!(reason(&error), "no_hub", "the correct password reaches pairing after the lock expires");
        let row = td.ctx.store.enroll_password_get().await.unwrap().unwrap();
        assert_eq!((row.owner_failures, row.owner_next_allowed_at_ms), (0, 0));
        td.shutdown().await;
    }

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
        let peer_client = Peer::new(client, row.node_id.clone(), links.routes.clone());
        let connection = links.add(&td.ctx, &row, Some(peer_client), Some((notes, Some(Instant::now()))));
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
