//! 镜像源的网络入口。每个源共享一个身份连接，成功拉起后建立运行的接收路线。

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc, Mutex, Weak,
};
use std::time::Duration;

use anycon_protocol::{methods, Empty, ErrorCode, MirrorRunParams, MirrorSpawnResult, MirrorStatus};
use futures::future::join_all;
use serde::{de::DeserializeOwned, Serialize};

use super::{
    run::{Run, RunRoutes},
    status::{self, Refresh, STATUS_TIMEOUT},
    wire,
};
use crate::client::{Client, ClientError, NodeStatus};
use crate::mirror::source::*;
use tokio::sync::watch;

pub(super) const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const SPAWN_TIMEOUT: Duration = Duration::from_secs(60);
const CLEANUP_TIMEOUT: Duration = Duration::from_secs(3);
pub(super) const OFFLINE_GRACE: Duration = Duration::from_secs(60);

#[derive(Clone)]
pub(super) struct Peer {
    pub(super) client: Client,
    pub(super) node: String,
    pub(super) routes: Arc<RunRoutes>,
    pub(super) refused: Arc<watch::Sender<bool>>,
}

impl Peer {
    pub(super) fn new(client: Client, node: String, routes: Arc<RunRoutes>) -> Self {
        Self { client, node, routes, refused: Arc::new(watch::channel(false).0) }
    }

    pub(super) fn online(&self) -> bool {
        self.disconnect_reason().is_none() && self.client.node_status(&self.node) == NodeStatus::Ready
    }

    pub(super) fn disconnect_reason(&self) -> Option<SourceError> {
        if self.client.is_revoked() {
            Some(SourceError::Revoked)
        } else if *self.refused.borrow() {
            Some(SourceError::Refused)
        } else {
            None
        }
    }

    pub(super) fn request_error(&self, method: &'static str, error: ClientError) -> SourceError {
        if method == methods::MIRROR_STATUS && error.rpc.is_none() && error.code == "timeout" {
            tracing::debug!(node_id = %self.node, "mirror status read timed out");
        }
        let reason = wire::source_error(method, error);
        if matches!(reason, SourceError::Refused) {
            self.refused.send_if_modified(|old| !std::mem::replace(old, true));
        }
        reason
    }

    /// 请求 A 关停一个运行。返回请求结果，以及 A 是否确认了：成功，或者 A 答复运行不存在、没在跑，都算确认。
    pub(super) async fn shutdown_run(&self, run_id: &str, timeout: Duration) -> (SourceResult<Empty>, bool) {
        let params = MirrorRunParams { run_id: run_id.to_string() };
        let result = self.client.request(&self.node, methods::MIRROR_SHUTDOWN, params, timeout).await;
        let acknowledged = match &result {
            Ok(_) => true,
            Err(error) => error.rpc.as_ref().and_then(|rpc| rpc.data.as_deref()).is_some_and(|data| {
                // 运行不存在、没在跑，或者属于 A 上的另一台设备（以后也不会成功）：都不用再发
                data.code == ErrorCode::NotFound
                    || data.reason.as_deref() == Some("not_running")
                    || (data.code == ErrorCode::Forbidden && data.reason.as_deref() == Some("mirror_device"))
            }),
        };
        let result = match result {
            Ok(value) => serde_json::from_value(value).map_err(|_| SourceError::Other),
            Err(error) => Err(self.request_error(methods::MIRROR_SHUTDOWN, error)),
        };
        (result, acknowledged)
    }

    pub(super) async fn request<T: DeserializeOwned>(
        &self,
        method: &'static str,
        params: impl Serialize,
        timeout: Duration,
    ) -> SourceResult<T> {
        let value = self
            .client
            .request(&self.node, method, params, timeout)
            .await
            .map_err(|error| self.request_error(method, error))?;
        serde_json::from_value(value).map_err(|_| SourceError::Other)
    }
}

/// 每条连接最多记住的、A 没确认过关停的运行数。
const MAX_UNACKED: usize = 256;

pub(super) struct State {
    closed: bool,
    // 保留运行 id，句柄退出后 unlink 仍会尽力忘掉该运行。
    runs: HashMap<String, Weak<Run>>,
    status: Option<MirrorStatus>,
    /// A 没确认过 `mirror.shutdown` 的运行 id，最早的在前。只在内存里，重启后不再补发。
    unacked: VecDeque<String>,
    /// 正在补发关停的 id。同一个 id 的拉起要等补发结束，免得关停在新进程拉起之后才到 A。
    resending: HashSet<String>,
    resend_done: watch::Sender<()>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            closed: false,
            runs: HashMap::new(),
            status: None,
            unacked: VecDeque::new(),
            resending: HashSet::new(),
            resend_done: watch::channel(()).0,
        }
    }
}

impl State {
    /// 记下一个关停没被确认的运行。满了丢最早的。
    pub(super) fn remember_unacked(&mut self, run_id: &str) {
        if self.unacked.iter().any(|id| id == run_id) {
            return;
        }
        self.unacked.push_back(run_id.to_string());
        while self.unacked.len() > MAX_UNACKED {
            self.unacked.pop_front();
        }
    }
}

pub(super) struct NetworkSource {
    pub(super) peer: Option<Peer>,
    state: Arc<Mutex<State>>,
    offline_grace_ms: Arc<AtomicU64>,
    pub(super) refresh: Arc<Refresh>,
}

impl NetworkSource {
    pub(super) fn new(
        peer: Option<Peer>,
        status: Option<MirrorStatus>,
        offline_grace_ms: Arc<AtomicU64>,
        refresh: Arc<Refresh>,
    ) -> Self {
        Self { peer, state: Arc::new(Mutex::new(State { status, ..State::default() })), offline_grace_ms, refresh }
    }

    pub(super) fn online(&self) -> bool {
        self.peer.as_ref().is_some_and(Peer::online)
    }

    pub(super) fn disconnect_reason(&self) -> Option<SourceError> {
        self.peer.as_ref().and_then(Peer::disconnect_reason)
    }

    pub(super) fn has_active_turn(&self) -> bool {
        self.state.lock().unwrap().runs.values().filter_map(Weak::upgrade).any(|run| run.active())
    }

    pub(super) async fn fetch_status(&self, liveness: bool) -> SourceResult<MirrorStatus> {
        let peer = self.peer.as_ref().ok_or(SourceError::Offline)?;
        let result = peer.client.request(&peer.node, methods::MIRROR_STATUS, Empty {}, STATUS_TIMEOUT).await;
        let value = result.map_err(|error| {
            if liveness && error.rpc.is_none() && error.code == "timeout" {
                peer.client.retry_handshake(&peer.node);
            }
            peer.request_error(methods::MIRROR_STATUS, error)
        })?;
        let status = serde_json::from_value(value).map_err(|_| SourceError::Other)?;
        self.resend_unacked();
        Ok(status)
    }

    /// 读到状态之后，把 A 没确认过的关停再发一遍。不等结果：状态刷新不被它拖住。
    /// 又在 B 上活着的运行（会话用同一个 `run_id` 重新拉起了）不发，直接丢掉。
    /// 检查和标记都在保护运行表的锁里做；拉起同一个 id 时在同一把锁里看到标记，会等补发结束。
    fn resend_unacked(&self) {
        let Some(peer) = self.peer.clone().filter(Peer::online) else { return };
        let ids: Vec<String> = {
            let mut state = self.state.lock().unwrap();
            if state.closed || state.unacked.is_empty() {
                return;
            }
            let pending = std::mem::take(&mut state.unacked);
            let mut send = Vec::new();
            for id in pending {
                let run = state.runs.get(&id).and_then(Weak::upgrade).filter(|run| !run.stopped());
                match run {
                    // 源已经接受了新的拉起：那个进程是新的，不能再关
                    Some(run) if run.claimed() => {}
                    // 拉起还在路上：等它的结果。被拒绝了，旧进程还要关
                    Some(_) => state.unacked.push_back(id),
                    None => {
                        if state.resending.insert(id.clone()) {
                            send.push(id);
                        }
                    }
                }
            }
            send
        };
        if ids.is_empty() {
            return;
        }
        tracing::debug!(count = ids.len(), "resending unacknowledged mirror shutdowns");
        let state = self.state.clone();
        tokio::spawn(async move {
            join_all(ids.into_iter().map(|id| {
                let (peer, state) = (peer.clone(), state.clone());
                async move {
                    let (_, acknowledged) = peer.shutdown_run(&id, CLEANUP_TIMEOUT).await;
                    let mut state = state.lock().unwrap();
                    state.resending.remove(&id);
                    if !acknowledged {
                        state.remember_unacked(&id);
                    }
                }
            }))
            .await;
            state.lock().unwrap().resend_done.send_replace(());
        });
    }

    pub(super) fn update_status(&self, status: MirrorStatus) -> Option<Vec<String>> {
        let mut state = self.state.lock().unwrap();
        if state.closed {
            return None;
        }
        let view_changed = status::view_changed(state.status.as_ref(), &status);
        if !view_changed {
            state.status = Some(status);
            return None;
        }
        let mut removed = Vec::new();
        for (id, run) in &state.runs {
            if let Some(run) = run.upgrade().filter(|run| !status.agents.iter().any(|agent| agent.id == run.agent)) {
                run.close();
                removed.push(id.clone());
            }
        }
        state.status = Some(status);
        Some(removed)
    }

    pub(super) fn status_snapshot(&self) -> Option<MirrorStatus> {
        self.state.lock().unwrap().status.clone()
    }

    pub(super) fn close(&self) -> Vec<String> {
        let mut state = self.state.lock().unwrap();
        state.closed = true;
        self.refresh.complete();
        for run in state.runs.values().filter_map(Weak::upgrade) {
            run.close();
        }
        state.runs.keys().cloned().collect()
    }

    pub(super) async fn forget(&self, ids: impl IntoIterator<Item = String>) {
        self.cleanup(methods::MIRROR_FORGET, ids).await;
    }

    pub(super) async fn stop_removed(&self, ids: Vec<String>) {
        let Some(peer) = self.peer.as_ref().filter(|peer| peer.online()) else {
            self.remember_all(ids);
            return;
        };
        let unacked = join_all(ids.into_iter().map(|id| async move {
            let (_, acknowledged) = peer.shutdown_run(&id, CLEANUP_TIMEOUT).await;
            (!acknowledged).then_some(id)
        }))
        .await;
        self.remember_all(unacked.into_iter().flatten());
    }

    fn remember_all(&self, ids: impl IntoIterator<Item = String>) {
        let mut state = self.state.lock().unwrap();
        for id in ids {
            state.remember_unacked(&id);
        }
    }

    async fn cleanup(&self, method: &'static str, ids: impl IntoIterator<Item = String>) {
        let Some(peer) = self.peer.as_ref().filter(|peer| peer.online()) else { return };
        join_all(ids.into_iter().map(|run_id| async move {
            let _ = peer.request::<Empty>(method, MirrorRunParams { run_id }, CLEANUP_TIMEOUT).await;
        }))
        .await;
    }
}

#[async_trait::async_trait]
impl MirrorSource for NetworkSource {
    fn reviewer(&self, agent: &str) -> bool {
        if !self.online() {
            return false;
        }
        let state = self.state.lock().unwrap();
        !state.closed
            && state
                .status
                .as_ref()
                .is_some_and(|s| s.enabled && !s.paused && s.agents.iter().any(|a| a.id == agent && a.reviewer))
    }

    async fn status(&self, refresh: bool) -> SourceResult<Vec<SourceAgent>> {
        if let Some(reason) = self.disconnect_reason() {
            return Err(reason);
        }
        if !self.online() || self.state.lock().unwrap().closed {
            return Err(SourceError::Offline);
        }
        if refresh {
            self.refresh.if_stale().await;
        }
        if !self.online() || self.state.lock().unwrap().closed {
            return Err(self.disconnect_reason().unwrap_or(SourceError::Offline));
        }
        let status = self.status_snapshot().ok_or(SourceError::Other)?;
        if !status.enabled {
            return Err(SourceError::Rejected(Refusal::SourceOff));
        }
        if status.paused {
            return Err(SourceError::Rejected(Refusal::Paused));
        }
        Ok(status.agents.into_iter().map(Into::into).collect())
    }

    async fn spawn(&self, req: SourceSpawn) -> SourceResult<StartedRun> {
        let peer = self
            .peer
            .as_ref()
            .filter(|peer| peer.online())
            .ok_or_else(|| self.disconnect_reason().unwrap_or(SourceError::Offline))?;
        let run = Arc::new(Run::new(
            peer.clone(),
            req.run_id.clone(),
            req.agent.clone(),
            self.refresh.clone(),
            self.state.clone(),
        ));
        let mut stop = run.stop_receiver();
        loop {
            let mut resend = {
                let mut state = self.state.lock().unwrap();
                if state.closed {
                    return Err(SourceError::Offline);
                }
                if state.status.as_ref().is_some_and(|status| !status.agents.iter().any(|agent| agent.id == req.agent))
                {
                    return Err(SourceError::Rejected(Refusal::OutOfScope));
                }
                if state.resending.contains(&req.run_id) {
                    // 这个 id 的关停正在补发，等它结束再登记，关停不会撞上新拉起的进程
                    state.resend_done.subscribe()
                } else {
                    if let Some(old) =
                        state.runs.insert(req.run_id.clone(), Arc::downgrade(&run)).and_then(|old| old.upgrade())
                    {
                        old.close();
                    }
                    break;
                }
            };
            tokio::select! {
                biased;
                _ = stop.changed() => return Err(SourceError::Offline),
                _ = resend.changed() => {}
            }
        }
        let (cursor_tx, cursor) = tokio::sync::oneshot::channel();
        let client = peer.client.clone();
        let candidate = Arc::downgrade(&run);
        let request = peer.client.request_on_success(
            &peer.node,
            methods::MIRROR_SPAWN,
            anycon_protocol::MirrorSpawnParams::from(req),
            SPAWN_TIMEOUT,
            move |value| {
                if let Some(run) =
                    candidate.upgrade().filter(|_| serde_json::from_value::<MirrorSpawnResult>(value.clone()).is_ok())
                {
                    let _ = cursor_tx.send(client.subscribe());
                    run.claim();
                }
            },
        );
        let result = tokio::select! {
            biased;
            _ = stop.changed() => return Err(SourceError::Offline),
            response = request => response.map_err(|error| peer.request_error(methods::MIRROR_SPAWN, error)),
        };
        if result.as_ref().is_err_and(status::refresh_on) {
            self.refresh.requested.notify_one();
        }
        serde_json::from_value::<MirrorSpawnResult>(result?).map_err(|_| SourceError::Other)?;
        let cursor = cursor.await.map_err(|_| SourceError::Offline)?;
        let events = SourceEvents::network(run.events());
        let grace = Duration::from_millis(self.offline_grace_ms.load(Ordering::Relaxed));
        let disconnected = Some(stop.clone());
        tokio::spawn(run.clone().drive(cursor, stop, grace));
        Ok(StartedRun { run, events, disconnected })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::TestTransport;
    use crate::mirror::CallResult;
    use crate::wstools::ToolContent;
    use anycon_protocol::RpcError;
    use serde_json::json;

    struct NoAudit;

    #[async_trait::async_trait]
    impl crate::mirror::MirrorAudit for NoAudit {
        async fn record_tool(&self, _: &str, _: crate::mirror::AuditRecord) {}
    }

    fn notice(peer: &TestTransport, seq: u64, event: serde_json::Value) {
        notice_for(peer, "run", seq, event);
    }

    fn notice_for(peer: &TestTransport, run_id: &str, seq: u64, event: serde_json::Value) {
        peer.notify(methods::MIRROR_EVENT, json!({"run_id":run_id,"seq":seq,"event":event}));
    }

    async fn spawn(source: Arc<NetworkSource>, peer: &mut TestTransport) -> StartedRun {
        spawn_run(source, peer, "run").await
    }

    fn spawn_request(run_id: &str) -> SourceSpawn {
        SourceSpawn {
            run_id: run_id.into(),
            agent: "mock".into(),
            settings: SourceSettings::default(),
            context: SourceContext {
                environment: "workspace".into(),
                claude_md: None,
                agents_md: None,
                system_prompt_append: None,
            },
            tools: vec![],
        }
    }

    async fn spawn_run(source: Arc<NetworkSource>, peer: &mut TestTransport, run_id: &str) -> StartedRun {
        let req = spawn_request(run_id);
        let spawn = tokio::spawn(async move { source.spawn(req).await.unwrap() });
        let request = peer.next().await;
        assert_eq!(request.method, methods::MIRROR_SPAWN);
        // 上一代的通知先到，下一代的第一条可能紧跟应答到。
        notice_for(peer, run_id, 1, json!({"type":"turn_started","marker":99}));
        request.reply(json!({"resumed":false}));
        notice_for(peer, run_id, 1, json!({"type":"turn_started","marker":1}));
        spawn.await.unwrap()
    }

    fn fixture() -> (Arc<NetworkSource>, TestTransport) {
        let (client, peer) = TestTransport::connected("a");
        let routes = Arc::new(RunRoutes::default());
        routes.install(&client);
        let source = NetworkSource::new(
            Some(Peer::new(client, "a".into(), routes)),
            None,
            Arc::new(AtomicU64::new(1000)),
            Arc::new(Refresh::new(None, super::super::status::STATUS_PROBE_AGE)),
        );
        (Arc::new(source), peer)
    }

    #[tokio::test(start_paused = true)]
    async fn mirror_spawn_cursor_and_gap_replay_are_ordered() {
        let (source, mut peer) = fixture();
        let mut started = spawn(source, &mut peer).await;
        assert!(matches!(started.events.recv().await, Some(SourceEvent::TurnStarted(1))));
        notice(&peer, 3, json!({"type":"turn_started","marker":3}));
        let attach = peer.next().await;
        assert_eq!(attach.method, methods::MIRROR_ATTACH);
        assert_eq!(attach.params["after_seq"], 1);
        notice(&peer, 1, json!({"type":"turn_started","marker":99}));
        notice(&peer, 2, json!({"type":"new_unknown_event"}));
        notice(&peer, 3, json!({"type":"turn_started","marker":3}));
        attach.reply(json!({"gap":false}));
        assert!(matches!(started.events.recv().await, Some(SourceEvent::TurnStarted(3))));
        let ack = peer.next().await;
        assert_eq!(ack.method, methods::MIRROR_ACK);
        assert_eq!(ack.params["seq"], 3);
        ack.reply(json!({}));
        assert!(started.events.try_recv().is_err());
    }

    #[tokio::test(start_paused = true)]
    async fn mirror_reconnect_retries_unanswered_results_and_idle_runs_attach() {
        let (source, mut peer) = fixture();
        let mut started = spawn(source, &mut peer).await;
        assert!(matches!(started.events.recv().await, Some(SourceEvent::TurnStarted(1))));
        peer.online(false);
        started
            .run
            .result(CallResult {
                call_id: "call".into(),
                content: vec![ToolContent::Text("text".into())],
                is_error: false,
            })
            .await
            .unwrap();
        peer.online(true);
        let attach = peer.next().await;
        assert_eq!(attach.method, methods::MIRROR_ATTACH);
        assert_eq!(attach.params["after_seq"], 1);
        attach.reply(json!({"gap":false}));
        let result = peer.next().await;
        assert_eq!(result.method, methods::MIRROR_RESULT);
        assert_eq!(result.params["call_id"], "call");
        result.reply(json!({}));
        notice(&peer, 2, json!({"type":"turn_done","turn":{"type":"source","marker":1},"reason":"completed"}));
        assert!(matches!(started.events.recv().await, Some(SourceEvent::TurnDone { .. })));
        peer.online(false);
        tokio::time::advance(Duration::from_secs(2)).await;
        assert!(!started.events.is_closed(), "idle runs have no offline deadline");
        peer.online(true);
        let attach = loop {
            let request = peer.next().await;
            if request.method != methods::MIRROR_ACK {
                break request;
            }
            // 如果确认的定时器和恢复在线同时就绪，可以先收到已经交付序号的确认。
            assert_eq!(request.params["seq"], 2);
            request.reply(json!({}));
        };
        assert_eq!(attach.method, methods::MIRROR_ATTACH);
        assert_eq!(attach.params["after_seq"], 2);
        attach.reply(json!({"gap":true}));
        assert!(started.events.recv().await.is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn mirror_scope_removal_closes_running_handles_and_stops_the_remote_process() {
        let (source, mut peer) = fixture();
        let mut started = spawn(source.clone(), &mut peer).await;
        assert!(matches!(started.events.recv().await, Some(SourceEvent::TurnStarted(1))));
        let removed = source
            .update_status(MirrorStatus {
                name: "A".into(),
                enabled: true,
                paused: false,
                agents: vec![],
                remaining_runs: 2,
                remaining_turns: 10,
                checks: None,
            })
            .unwrap();
        assert_eq!(removed, ["run"]);
        assert!(started.events.recv().await.is_none());
        let stop = tokio::spawn(async move { source.stop_removed(removed).await });
        let shutdown = peer.next().await;
        assert_eq!(shutdown.method, methods::MIRROR_SHUTDOWN);
        assert_eq!(shutdown.params["run_id"], "run");
        shutdown.reply(json!({}));
        stop.await.unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn mirror_offline_grace_closes_an_active_event_stream() {
        let (source, mut peer) = fixture();
        let mut started = spawn(source, &mut peer).await;
        assert!(matches!(started.events.recv().await, Some(SourceEvent::TurnStarted(1))));
        // Noise 握手没有应答时，Client 只报告节点离线，hub 连接与设备身份仍在。
        peer.online(false);
        assert!(tokio::time::timeout(Duration::from_millis(999), started.events.recv()).await.is_err());
        assert!(!started.events.is_closed());
        assert!(started.events.recv().await.is_none());
    }

    #[tokio::test]
    async fn mirror_push_refresh_timeout_leaves_the_inflight_send_connected() {
        use super::super::store;
        use crate::client::NodeEntry;
        use crate::testutil::TestDaemon;
        use tokio::time::Instant;

        let td = TestDaemon::start().await;
        let (client, mut peer) = TestTransport::connected("a");
        let row = store::save(
            &td.ctx.store,
            &NodeEntry { id: "a".into(), name: "Source".into(), pubkey: String::new(), paired_at_ms: 0 },
        )
        .await
        .unwrap();
        let links = &td.ctx.mirror_links;
        links.routes.install(&client);
        let notes = client.subscribe();
        let peer_client = Peer::new(client, row.node_id.clone(), links.routes.clone());
        let connection = links.add(&td.ctx, &row, Some(peer_client), Some((notes, Some(Instant::now()))));
        let source = connection.source.clone();
        let started = spawn(source.clone(), &mut peer).await;
        let send = tokio::spawn(async move {
            started.run.send(UserTurnId { generation: uuid::Uuid::nil(), sequence: 1 }, "message", "text").await
        });
        let in_flight = peer.next().await;
        assert_eq!(in_flight.method, methods::MIRROR_SEND);

        assert!(source.has_active_turn());
        tokio::time::pause();
        peer.notify(methods::MIRROR_STATUS_CHANGED, serde_json::json!({}));
        let unanswered = peer.next().await;
        assert_eq!(unanswered.method, methods::MIRROR_STATUS);
        tokio::time::sleep(STATUS_TIMEOUT + Duration::from_millis(100)).await;
        drop(unanswered);
        assert!(source.online());
        in_flight.reply(json!({}));
        send.await.unwrap().unwrap();
        tokio::time::resume();
        td.shutdown().await;
    }

    #[tokio::test(start_paused = true)]
    async fn mirror_unanswered_status_and_handshakes_allow_an_active_turn_to_recover() {
        let (source, mut peer) = fixture();
        source.offline_grace_ms.store(OFFLINE_GRACE.as_millis() as u64, Ordering::Relaxed);
        let mut started = spawn(source.clone(), &mut peer).await;
        assert!(matches!(started.events.recv().await, Some(SourceEvent::TurnStarted(1))));

        assert!(source.has_active_turn());
        let probe = tokio::spawn({
            let source = source.clone();
            async move { source.fetch_status(true).await }
        });
        let unanswered = peer.next().await;
        assert_eq!(unanswered.method, methods::MIRROR_STATUS);
        let ack = peer.next().await;
        assert_eq!(ack.method, methods::MIRROR_ACK);
        ack.reply(json!({}));
        assert!(matches!(probe.await.unwrap(), Err(SourceError::Offline)));
        drop(unanswered);
        peer.expect_rehandshake().await;
        assert!(!source.online());
        assert!(source.disconnect_reason().is_none());

        // 即使前三次握手已超时，活跃的轮次仍可在断线等待内续上。
        assert!(tokio::time::timeout(Duration::from_secs(20), started.events.recv()).await.is_err());
        peer.online(true);
        let attach = peer.next().await;
        assert_eq!(attach.method, methods::MIRROR_ATTACH);
        assert_eq!(attach.params["run_id"], "run");
        assert_eq!(attach.params["after_seq"], 1);
        attach.reply(json!({"gap":false}));
        notice(&peer, 2, json!({"type":"turn_done","turn":{"type":"source","marker":1},"reason":"completed"}));
        let done = tokio::time::timeout(Duration::from_secs(1), started.events.recv())
            .await
            .expect("the original turn completes after reconnection");
        assert!(matches!(done, Some(SourceEvent::TurnDone { turn: TurnId::Source(1), .. })));
    }

    #[tokio::test(start_paused = true)]
    async fn mirror_explicit_revocation_after_an_uncoded_disconnect_skips_the_grace() {
        let (source, mut peer) = fixture();
        source.offline_grace_ms.store(300_000, Ordering::Relaxed);
        let mut started = spawn(source, &mut peer).await;
        assert!(matches!(started.events.recv().await, Some(SourceEvent::TurnStarted(1))));
        peer.online(false);
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert!(!started.events.is_closed());
        // hub 可能来不及送达带关闭码的帧；重连认证仍会明确报告吊销。
        peer.auth_revoked();
        assert!(tokio::time::timeout(Duration::from_secs(1), started.events.recv()).await.unwrap().is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn mirror_hub_revoked_close_skips_the_offline_grace() {
        let (source, mut peer) = fixture();
        source.offline_grace_ms.store(300_000, Ordering::Relaxed);
        let mut started = spawn(source, &mut peer).await;
        assert!(matches!(started.events.recv().await, Some(SourceEvent::TurnStarted(1))));
        // Client 处理 REVOKED 关闭码时，先标记吊销，再发布节点离线。
        peer.auth_revoked();
        peer.online(false);
        assert!(tokio::time::timeout(Duration::from_secs(1), started.events.recv())
            .await
            .expect("revoked run does not wait for the grace period")
            .is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn mirror_notices_bypass_broadcast_and_a_full_run_does_not_block_another() {
        let (source, mut peer) = fixture();
        let client = &source.peer.as_ref().unwrap().client;
        let mut broadcast = client.subscribe();
        let first = spawn(source.clone(), &mut peer).await;
        let mut second = spawn_run(source.clone(), &mut peer, "second").await;
        for seq in 2..=4096 {
            notice(&peer, seq, json!({"type":"turn_started","marker":seq}));
        }
        assert_eq!(first.events.len(), 4096);
        assert!(!first.events.is_closed());
        notice(&peer, 4097, json!({"type":"turn_started","marker":0}));
        assert!(first.events.is_closed());
        assert_eq!(first.events.len(), 0);
        // 没人认领的运行和任何已经停止的运行都不会被广播。
        for method in [methods::MIRROR_CALL, methods::MIRROR_CALL_CANCEL, methods::MIRROR_EVENT] {
            peer.notify(method, json!({"run_id":"unclaimed","seq":1}));
        }
        notice_for(&peer, "second", 2, json!({"type":"turn_started","marker":2}));
        peer.notify("unknown", json!({"payload":"not a mirror notification"}));
        peer.notify(methods::MIRROR_STATUS_CHANGED, json!({"unexpected":"payload"}));
        peer.notify(methods::MIRROR_STATUS_CHANGED, json!({}));
        assert!(matches!(broadcast.try_recv().unwrap(), crate::client::ClientEvent::Notification { notification, .. }
            if notification.method == methods::MIRROR_STATUS_CHANGED));
        assert!(broadcast.try_recv().is_err());
        assert!(matches!(second.events.recv().await, Some(SourceEvent::TurnStarted(1))));
        assert!(matches!(second.events.recv().await, Some(SourceEvent::TurnStarted(2))));
    }

    #[tokio::test(start_paused = true)]
    async fn mirror_run_queue_counts_encoded_bytes_and_releases_them_when_consumed() {
        let (source, mut peer) = fixture();
        let mut started = spawn(source, &mut peer).await;
        assert!(matches!(started.events.recv().await, Some(SourceEvent::TurnStarted(1))));
        let title = "\"".repeat(1024 * 1024);
        for seq in 2..=8 {
            notice(&peer, seq, json!({"type":"title","title":title}));
        }
        assert_eq!(started.events.len(), 7);
        assert!(!started.events.is_closed());
        assert!(matches!(started.events.recv().await, Some(SourceEvent::Agent(_))));
        notice(&peer, 9, json!({"type":"title","title":title}));
        assert_eq!(started.events.len(), 7);
        notice(&peer, 10, json!({"type":"title","title":title}));
        assert!(started.events.is_closed());
    }

    #[tokio::test(start_paused = true)]
    async fn mirror_ack_advances_only_when_the_handle_consumes_the_queue() {
        let (source, mut peer) = fixture();
        let mut started = spawn(source, &mut peer).await;
        notice(&peer, 2, json!({"type":"future"}));
        notice(
            &peer,
            3,
            json!({
                "type":"turn_done","turn":{"type":"user","generation":"bad","sequence":1},"reason":"completed"
            }),
        );
        peer.notify(methods::MIRROR_CALL, json!({"run_id":"run","seq":4,"call_id":"","tool":"Write","input":{}}));
        notice(&peer, 5, json!({"type":"turn_started","marker":5}));
        assert!(tokio::time::timeout(Duration::from_secs(1), peer.next()).await.is_err());
        assert!(matches!(started.events.recv().await, Some(SourceEvent::TurnStarted(1))));
        let ack = peer.next().await;
        assert_eq!(ack.method, methods::MIRROR_ACK);
        assert_eq!(ack.params["seq"], 1);
        ack.reply(json!({}));
        assert!(matches!(started.events.recv().await, Some(SourceEvent::TurnStarted(5))));
        let ack = peer.next().await;
        assert_eq!(ack.method, methods::MIRROR_ACK);
        assert_eq!(ack.params["seq"], 5);
        ack.reply(json!({}));
    }

    #[tokio::test]
    async fn mirror_handle_backs_up_acknowledgements_by_event_count() {
        handle_backpressure("x".into(), 310..=325).await;
    }

    #[tokio::test]
    async fn mirror_handle_backs_up_acknowledgements_by_encoded_bytes() {
        handle_backpressure("x".repeat(64 * 1024), 125..=135).await;
    }

    async fn handle_backpressure(body: String, expected_ack: std::ops::RangeInclusive<u64>) {
        use crate::mirror::{handle::MirrorHandle, ToolGate};
        use crate::wstools::{policy::Mode, Workspace};
        use anycon_agent_api::{AgentEvent, AgentHandle, PermissionDecision, ResumeHandle};
        use anycon_protocol::{Event, SessionSettings};

        let (source, mut peer) = fixture();
        let started = spawn(source.clone(), &mut peer).await;
        let run = source.state.lock().unwrap().runs["run"].upgrade().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::new(dir.path(), Default::default(), None, 0).unwrap();
        let mut handle = MirrorHandle::start(
            started,
            ToolGate::new(workspace, Mode::Default),
            SessionSettings::default(),
            ResumeHandle { agent_session_id: "run".into(), launch_args: json!(null) },
            Default::default(),
            "session".into(),
            Arc::new(NoAudit),
        );
        peer.notify(
            methods::MIRROR_CALL,
            json!({"run_id":"run","seq":2,"call_id":"write","tool":"Write",
            "input":{"file_path":"can-write","content":"approved"}}),
        );
        let wait = Duration::from_secs(5);
        let approval = tokio::time::timeout(wait, async {
            loop {
                if let AgentEvent::Permission(request) = handle.events().recv().await.expect("running handle") {
                    break request;
                }
            }
        })
        .await
        .expect("workspace approval delivered before saturating the session");

        let push = |peer: &TestTransport, seq, body: &str| {
            notice(peer, seq, json!({"type":"session","event":{"type":"text_delta","text":format!("{seq}:{body}")}}));
        };
        // 先装满会话通道，再用指定的负载触发 out 的条数或字节水位。
        for seq in 3..=66 {
            push(&peer, seq, "");
        }
        let flooded = 66 + (8 * 1024 * 1024 / body.len()).min(350) as u64;
        for seq in 67..=flooded {
            push(&peer, seq, &body);
        }
        let quiet = Duration::from_millis(500);
        let mut acknowledged = 0;
        loop {
            let request = if acknowledged < *expected_ack.start() {
                peer.next().await
            } else {
                let Ok(request) = tokio::time::timeout(quiet, peer.next()).await else { break };
                request
            };
            assert_eq!(request.method, methods::MIRROR_ACK);
            let seq = request.params["seq"].as_u64().unwrap();
            assert!(seq > acknowledged);
            acknowledged = seq;
            request.reply(json!({}));
        }
        assert!(expected_ack.contains(&acknowledged), "ACK stopped at {acknowledged}");

        let last = acknowledged + 4096;
        for seq in flooded + 1..=last {
            push(&peer, seq, "");
        }
        assert_eq!(run.queued(), 4096);
        assert!(
            tokio::time::timeout(quiet, peer.next()).await.is_err(),
            "ACK stayed fixed while the session was stalled"
        );

        let decision = PermissionDecision {
            option_id: Some("allow".into()),
            by_device: Some("owner".into()),
            ..Default::default()
        };
        tokio::time::timeout(wait, handle.respond_permission(&approval.request_id, decision))
            .await
            .expect("approval must not wait for session reads")
            .unwrap();
        let result = peer.next().await;
        assert_eq!(result.method, methods::MIRROR_RESULT);
        assert_eq!(result.params["call_id"], "write");
        assert_eq!(result.params["is_error"], false);
        result.reply(json!({}));
        assert_eq!(run.queued(), 4096);

        let cancel = async {
            let request = peer.next().await;
            assert_eq!(request.method, methods::MIRROR_CANCEL);
            request.reply(json!({}));
        };
        let (result, ()) = tokio::time::timeout(wait, async { tokio::join!(handle.cancel(), cancel) })
            .await
            .expect("cancel must not wait for session reads");
        result.unwrap();

        let drain = async {
            let mut next = 3;
            let mut results = 0;
            while next <= last || results == 0 {
                match handle.events().recv().await.expect("session event") {
                    AgentEvent::Event(Event::TextDelta { text }) => {
                        assert_eq!(text.split_once(':').unwrap().0.parse::<u64>().unwrap(), next);
                        next += 1;
                    }
                    AgentEvent::Event(Event::ToolResult { .. }) => results += 1,
                    _ => {}
                }
            }
            assert_eq!(next, last + 1);
            assert_eq!(results, 1);
        };
        let ack = async {
            while acknowledged < last {
                let request = peer.next().await;
                assert_eq!(request.method, methods::MIRROR_ACK);
                let seq = request.params["seq"].as_u64().unwrap();
                assert!((acknowledged + 1..=last).contains(&seq));
                acknowledged = seq;
                request.reply(json!({}));
            }
        };
        tokio::time::timeout(wait, async {
            tokio::join!(drain, ack);
        })
        .await
        .expect("draining the session advances ACKs to the last notification");
        assert_eq!(run.queued(), 0);
        notice(&peer, last + 1, json!({"type":"title","title":"end of stream"}));
        assert!(matches!(tokio::time::timeout(wait, handle.events().recv()).await.unwrap(),
            Some(AgentEvent::Title(title)) if title == "end of stream"));
    }

    #[tokio::test(start_paused = true)]
    async fn mirror_remote_admission_refusals_request_a_status_refresh() {
        let (source, mut peer) = fixture();
        let refused_spawn = {
            let source = source.clone();
            tokio::spawn(async move { source.spawn(spawn_request("refused")).await })
        };
        let request = peer.next().await;
        assert_eq!(request.method, methods::MIRROR_SPAWN);
        request.reject(crate::worktree::err_reason(anycon_protocol::ErrorCode::Invalid, "rejected", "paused"));
        assert!(matches!(refused_spawn.await.unwrap(), Err(SourceError::Rejected(Refusal::Paused))));
        tokio::time::timeout(Duration::from_secs(1), source.refresh.requested.notified()).await.unwrap();

        let started = spawn(source.clone(), &mut peer).await;
        let run = started.run;
        for (reason, expected_refresh) in [
            ("out_of_scope", true),
            ("paused", true),
            ("budget", true),
            ("no_capacity", true),
            ("source_off", true),
            ("agent_not_ready", true),
            ("busy", false),
            ("rate_limited", false),
        ] {
            let run = run.clone();
            let send = tokio::spawn(async move {
                run.send(UserTurnId { generation: uuid::Uuid::nil(), sequence: 1 }, "message", "text").await
            });
            let request = peer.next().await;
            assert_eq!(request.method, methods::MIRROR_SEND);
            request.reject(crate::worktree::err_reason(anycon_protocol::ErrorCode::Invalid, "rejected", reason));
            assert!(matches!(send.await.unwrap(), Err(SourceError::Rejected(_))));
            assert_eq!(
                tokio::time::timeout(Duration::from_secs(1), source.refresh.requested.notified()).await.is_ok(),
                expected_refresh,
                "{reason}"
            );
        }
    }

    fn status_reply() -> serde_json::Value {
        serde_json::to_value(MirrorStatus {
            name: "A".into(),
            enabled: true,
            paused: false,
            agents: vec![anycon_protocol::MirrorAgent {
                id: "mock".into(),
                label: "Mock".into(),
                version: None,
                status: anycon_protocol::AgentStatus::Ready,
                issue: None,
                models: vec![],
                allow_custom_model: false,
                reviewer: false,
            }],
            remaining_runs: 2,
            remaining_turns: 10,
            checks: None,
        })
        .unwrap()
    }

    /// 读一次状态：应答状态请求，返回随后补发的关停请求的 run id（等到安静为止）。
    async fn read_status(
        source: &Arc<NetworkSource>,
        peer: &mut TestTransport,
        answer: impl Fn(&str) -> Option<RpcError>,
    ) -> Vec<String> {
        let read = tokio::spawn({
            let source = source.clone();
            async move { source.fetch_status(false).await }
        });
        let request = peer.next().await;
        assert_eq!(request.method, methods::MIRROR_STATUS);
        request.reply(status_reply());
        read.await.unwrap().unwrap();
        let mut sent = Vec::new();
        while let Ok(request) = tokio::time::timeout(Duration::from_secs(1), peer.next()).await {
            assert_eq!(request.method, methods::MIRROR_SHUTDOWN);
            let id = request.params["run_id"].as_str().unwrap().to_string();
            match answer(&id) {
                None => request.reply(json!({})),
                Some(error) => request.reject(error),
            }
            sent.push(id);
        }
        // 补发的任务收尾（把没确认的放回去）
        tokio::task::yield_now().await;
        sent
    }

    fn internal() -> RpcError {
        RpcError::new(anycon_protocol::ErrorCode::Internal, "failed")
    }

    /// 让 A 不确认 `run` 的关停：请求被拒绝。
    async fn unacknowledged_shutdown(started: &StartedRun, peer: &mut TestTransport) {
        let run = started.run.clone();
        let shutdown = tokio::spawn(async move { run.shutdown().await });
        let request = peer.next().await;
        assert_eq!(request.method, methods::MIRROR_SHUTDOWN);
        request.reject(internal());
        assert!(shutdown.await.unwrap().is_err());
    }

    #[tokio::test(start_paused = true)]
    async fn mirror_unacknowledged_shutdown_is_resent_on_the_next_status_read_until_acknowledged() {
        let (source, mut peer) = fixture();
        let started = spawn(source.clone(), &mut peer).await;
        unacknowledged_shutdown(&started, &mut peer).await;
        // 这次补发 A 还是不确认：id 仍然记着
        assert_eq!(read_status(&source, &mut peer, |_| Some(internal())).await, ["run"]);
        assert_eq!(read_status(&source, &mut peer, |_| None).await, ["run"]);
        // 确认之后不再补发
        assert!(read_status(&source, &mut peer, |_| None).await.is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn mirror_a_run_that_does_not_exist_on_the_source_counts_as_acknowledged() {
        for error in [
            RpcError::new(anycon_protocol::ErrorCode::NotFound, "mirror run not found"),
            crate::worktree::err_reason(anycon_protocol::ErrorCode::Invalid, "not running", "not_running"),
        ] {
            let (source, mut peer) = fixture();
            let started = spawn(source.clone(), &mut peer).await;
            unacknowledged_shutdown(&started, &mut peer).await;
            assert_eq!(read_status(&source, &mut peer, |_| Some(error.clone())).await, ["run"]);
            assert!(read_status(&source, &mut peer, |_| None).await.is_empty());
        }
    }

    #[tokio::test(start_paused = true)]
    async fn mirror_a_shutdown_for_a_run_that_is_live_again_is_dropped_not_sent() {
        let (source, mut peer) = fixture();
        let first = spawn(source.clone(), &mut peer).await;
        unacknowledged_shutdown(&first, &mut peer).await;
        let _second = spawn(source.clone(), &mut peer).await;
        assert!(read_status(&source, &mut peer, |_| None).await.is_empty());
        // 这个 id 已经丢掉，不会留到以后
        assert!(source.state.lock().unwrap().unacked.is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn mirror_unacknowledged_shutdowns_are_bounded_and_drop_the_oldest() {
        let (source, mut peer) = fixture();
        {
            let mut state = source.state.lock().unwrap();
            for i in 0..257 {
                state.remember_unacked(&format!("run-{i}"));
            }
        }
        let sent = read_status(&source, &mut peer, |_| None).await;
        assert_eq!(sent.len(), 256);
        assert!(!sent.contains(&"run-0".to_string()));
        assert!(sent.contains(&"run-1".to_string()) && sent.contains(&"run-256".to_string()));
    }

    #[tokio::test(start_paused = true)]
    async fn mirror_a_shutdown_the_source_never_answers_is_remembered_after_the_deadline() {
        let (source, mut peer) = fixture();
        let started = spawn(source.clone(), &mut peer).await;
        let run = started.run.clone();
        let shutdown = tokio::spawn(async move { run.shutdown_within(Duration::from_secs(3)).await });
        let request = peer.next().await;
        assert_eq!(request.method, methods::MIRROR_SHUTDOWN);
        assert!(shutdown.await.unwrap().is_err());
        drop(request);
        assert_eq!(source.state.lock().unwrap().unacked, ["run"]);
        assert_eq!(read_status(&source, &mut peer, |_| None).await, ["run"]);
    }

    #[tokio::test(start_paused = true)]
    async fn mirror_a_run_owned_by_another_device_counts_as_acknowledged() {
        let (source, mut peer) = fixture();
        let started = spawn(source.clone(), &mut peer).await;
        unacknowledged_shutdown(&started, &mut peer).await;
        let forbidden =
            crate::worktree::err_reason(anycon_protocol::ErrorCode::Forbidden, "not yours", "mirror_device");
        assert_eq!(read_status(&source, &mut peer, |_| Some(forbidden.clone())).await, ["run"]);
        assert!(read_status(&source, &mut peer, |_| None).await.is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn mirror_a_refused_respawn_keeps_the_pending_shutdown() {
        let (source, mut peer) = fixture();
        let first = spawn(source.clone(), &mut peer).await;
        unacknowledged_shutdown(&first, &mut peer).await;
        let respawn = {
            let source = source.clone();
            tokio::spawn(async move { source.spawn(spawn_request("run")).await })
        };
        let request = peer.next().await;
        assert_eq!(request.method, methods::MIRROR_SPAWN);
        // 拉起还在路上：不发关停，也不丢
        assert!(read_status(&source, &mut peer, |_| None).await.is_empty());
        request.reject(crate::worktree::err_reason(anycon_protocol::ErrorCode::Invalid, "rejected", "paused"));
        assert!(respawn.await.unwrap().is_err());
        assert_eq!(read_status(&source, &mut peer, |_| None).await, ["run"]);
    }

    #[tokio::test(start_paused = true)]
    async fn mirror_nothing_is_resent_while_the_link_is_offline() {
        let (source, mut peer) = fixture();
        source.state.lock().unwrap().remember_unacked("run");
        peer.online(false);
        source.resend_unacked();
        assert!(tokio::time::timeout(Duration::from_secs(1), peer.next()).await.is_err());
        assert_eq!(source.state.lock().unwrap().unacked, ["run"]);
    }

    #[tokio::test(start_paused = true)]
    async fn mirror_a_spawn_waits_for_the_resend_of_the_same_run_id() {
        let (source, mut peer) = fixture();
        source.state.lock().unwrap().remember_unacked("run");
        source.resend_unacked();
        let shutdown = peer.next().await;
        assert_eq!(shutdown.method, methods::MIRROR_SHUTDOWN);
        let respawn = {
            let source = source.clone();
            tokio::spawn(async move { source.spawn(spawn_request("run")).await })
        };
        assert!(
            tokio::time::timeout(Duration::from_secs(1), peer.next()).await.is_err(),
            "spawn waits for the shutdown"
        );
        shutdown.reply(json!({}));
        let spawn = peer.next().await;
        assert_eq!(spawn.method, methods::MIRROR_SPAWN);
        spawn.reject(crate::worktree::err_reason(anycon_protocol::ErrorCode::Invalid, "rejected", "paused"));
        assert!(respawn.await.unwrap().is_err());
    }

    #[tokio::test(start_paused = true)]
    async fn mirror_scope_removal_remembers_a_shutdown_the_source_did_not_acknowledge() {
        let (source, mut peer) = fixture();
        let _started = spawn(source.clone(), &mut peer).await;
        let removed = source
            .update_status(MirrorStatus {
                name: "A".into(),
                enabled: true,
                paused: false,
                agents: vec![],
                remaining_runs: 2,
                remaining_turns: 10,
                checks: None,
            })
            .unwrap();
        let stop = tokio::spawn({
            let source = source.clone();
            async move { source.stop_removed(removed).await }
        });
        let request = peer.next().await;
        assert_eq!(request.method, methods::MIRROR_SHUTDOWN);
        request.reject(internal());
        stop.await.unwrap();
        assert_eq!(source.state.lock().unwrap().unacked, ["run"]);
        // 离线时没发出去的也记着
        peer.online(false);
        source.stop_removed(vec!["other".into()]).await;
        assert_eq!(source.state.lock().unwrap().unacked, ["run", "other"]);
    }
}
