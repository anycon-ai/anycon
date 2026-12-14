//! 每个网络运行独立排队、确认和接回。接收循环只入队，句柄取走通知时推进确认。

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use anycon_agent_api::{PermissionDecision, SettingsApply};
use anycon_protocol::{
    methods, Empty, MirrorAckParams, MirrorAttachParams, MirrorAttachResult, MirrorCancelParams, MirrorRespondParams,
    MirrorResultParams, MirrorSendParams, MirrorSetSettingsParams, MirrorSetSettingsResult, RpcNotification,
};
use futures::future::BoxFuture;
use futures::{stream, StreamExt};
use tokio::sync::{broadcast, mpsc, watch, Notify};
use tokio::time::Instant;

use super::{
    checks::CheckRoutes,
    source::{Peer, REQUEST_TIMEOUT},
    wire,
};
use crate::client::{Client, ClientEvent};
use crate::mirror::{source::*, CallResult};

const ACK_COUNT: u64 = 32;
const ACK_DELAY: Duration = Duration::from_millis(200);
const MAX_PENDING_RESULTS: usize = 64;
const MAX_QUEUE_BYTES: usize = 16 * 1024 * 1024;
// 只有断线期间检查随后到达的 hub 认证拒绝；不发送任何网络请求。
const REVOKED_RECHECK: Duration = Duration::from_millis(200);

#[derive(Default)]
pub(super) struct RunRoutes(Mutex<HashMap<String, HashMap<String, Weak<Run>>>>, CheckRoutes);

impl RunRoutes {
    pub(super) fn install(self: &Arc<Self>, client: &Client) {
        client.filter_notification_broadcast(|notice| {
            notice.method == methods::MIRROR_STATUS_CHANGED && notice.params.as_object().is_some_and(|p| p.is_empty())
        });
        let receiver = Arc::downgrade(self);
        client.route_notifications(
            &[methods::MIRROR_EVENT, methods::MIRROR_CALL, methods::MIRROR_CALL_CANCEL],
            move |node, notice| {
                if let Some(routes) = receiver.upgrade() {
                    routes.dispatch(node, notice);
                }
            },
        );
        let receiver = Arc::downgrade(self);
        client.route_notifications(&[methods::MIRROR_CHECK_DONE], move |node, notice| {
            if let Some(routes) = receiver.upgrade() {
                routes.checks().dispatch(node, notice);
            }
        });
    }

    pub(super) fn checks(&self) -> &CheckRoutes {
        &self.1
    }

    fn dispatch(&self, node: &str, notice: RpcNotification) {
        let Some(id) = notice.params.get("run_id").and_then(serde_json::Value::as_str) else { return };
        let run = self.0.lock().unwrap().get(node).and_then(|runs| runs.get(id)).and_then(Weak::upgrade);
        if let Some(run) = run {
            run.enqueue(notice);
        }
    }
}

#[derive(Default)]
struct Inbox {
    entries: VecDeque<(u64, RpcNotification, usize)>,
    bytes: usize,
    received: u64,
    consumed: u64,
    acknowledged: u64,
    due: Option<Instant>,
    gap: bool,
}

pub(crate) struct RunEvents(Arc<Run>);

impl RunEvents {
    pub(crate) fn len(&self) -> usize {
        self.0.inbox.lock().unwrap().entries.len()
    }

    pub(crate) fn positions(&self) -> (u64, u64) {
        let inbox = self.0.inbox.lock().unwrap();
        (inbox.consumed, inbox.received)
    }

    #[cfg(test)]
    pub(crate) fn is_closed(&self) -> bool {
        *self.0.stop.borrow()
    }

    pub(crate) fn try_recv(&mut self) -> Result<SourceEvent, mpsc::error::TryRecvError> {
        let run = &self.0;
        let limit = self.len();
        for _ in 0..limit {
            let note = {
                let mut inbox = run.inbox.lock().unwrap();
                if *run.stop.borrow() {
                    break;
                }
                let Some((seq, note, bytes)) = inbox.entries.pop_front() else { break };
                inbox.bytes -= bytes;
                inbox.consumed = seq;
                let now = Instant::now();
                if seq - inbox.acknowledged >= ACK_COUNT {
                    inbox.due = Some(now);
                } else {
                    inbox.due.get_or_insert(now + ACK_DELAY);
                }
                note
            };
            run.progress.notify_one();
            if let Some(event) = wire::notice(note) {
                run.observe_event(&event);
                return Ok(event);
            }
        }
        Err(if *run.stop.borrow() { mpsc::error::TryRecvError::Disconnected } else { mpsc::error::TryRecvError::Empty })
    }

    pub(crate) async fn recv(&mut self) -> Option<SourceEvent> {
        loop {
            match self.try_recv() {
                Ok(event) => return Some(event),
                Err(mpsc::error::TryRecvError::Disconnected) => return None,
                Err(mpsc::error::TryRecvError::Empty) => self.0.available.notified().await,
            }
        }
    }
}

impl Drop for RunEvents {
    fn drop(&mut self) {
        self.0.close();
    }
}

#[derive(Default)]
struct Activity {
    user: Option<UserTurnId>,
    source: Option<u64>,
    pending: HashMap<String, Arc<MirrorResultParams>>,
}

pub(super) struct Run {
    pub(super) peer: Peer,
    pub(super) agent: String,
    id: String,
    stop: watch::Sender<bool>,
    activity: Mutex<Activity>,
    result_lost: Notify,
    inbox: Mutex<Inbox>,
    available: Notify,
    progress: Notify,
    refresh: Arc<super::status::Refresh>,
    /// 连接的运行表，关停没被 A 确认时在这里记下 id。
    connection: Arc<Mutex<super::source::State>>,
    /// A 已经确认过关停。之后再调 `shutdown`（句柄收尾时可能重复）不能把它当成没确认的。
    shutdown_acked: AtomicBool,
    /// 源接受了这次拉起（`mirror.spawn` 成功）。补发关停以此判断「源上这个运行又被用起来了」。
    claimed: AtomicBool,
}

impl Run {
    pub(super) fn new(
        peer: Peer,
        id: String,
        agent: String,
        refresh: Arc<super::status::Refresh>,
        connection: Arc<Mutex<super::source::State>>,
    ) -> Self {
        Self {
            connection,
            shutdown_acked: AtomicBool::new(false),
            claimed: AtomicBool::new(false),
            peer,
            agent,
            id,
            refresh,
            stop: watch::channel(false).0,
            activity: Mutex::default(),
            result_lost: Notify::new(),
            inbox: Mutex::default(),
            available: Notify::new(),
            progress: Notify::new(),
        }
    }

    pub(super) fn stopped(&self) -> bool {
        *self.stop.borrow()
    }

    pub(super) fn claimed(&self) -> bool {
        self.claimed.load(Ordering::Acquire)
    }

    pub(super) fn claim(self: &Arc<Self>) {
        self.claimed.store(true, Ordering::Release);
        let mut routes = self.peer.routes.0.lock().unwrap();
        if !*self.stop.borrow() {
            routes.entry(self.peer.node.clone()).or_default().insert(self.id.clone(), Arc::downgrade(self));
        }
    }

    pub(super) fn events(self: &Arc<Self>) -> RunEvents {
        RunEvents(self.clone())
    }

    #[cfg(test)]
    pub(super) fn queued(&self) -> usize {
        self.inbox.lock().unwrap().entries.len()
    }

    pub(super) fn close(&self) {
        self.stop.send_replace(true);
        let mut routes = self.peer.routes.0.lock().unwrap();
        if let Some(runs) = routes.get_mut(&self.peer.node) {
            if runs.get(&self.id).is_some_and(|run| std::ptr::eq(run.as_ptr(), self)) {
                runs.remove(&self.id);
            }
            if runs.is_empty() {
                routes.remove(&self.peer.node);
            }
        }
        drop(routes);
        let mut inbox = self.inbox.lock().unwrap();
        inbox.entries.clear();
        inbox.bytes = 0;
        self.available.notify_one();
    }

    fn enqueue(&self, notice: RpcNotification) {
        let Some(seq) = notice.params.get("seq").and_then(serde_json::Value::as_u64) else {
            tracing::warn!(method = %notice.method, "mirror notification has no sequence");
            return;
        };
        let mut inbox = self.inbox.lock().unwrap();
        if *self.stop.borrow() || seq <= inbox.received {
            return;
        }
        if seq != inbox.received + 1 {
            inbox.gap = true;
            self.progress.notify_one();
            return;
        }
        let Ok(length) = crate::mirror::encoded_size(&notice) else { return };
        if inbox.entries.len() >= crate::mirror::RUN_NOTICE_CAPACITY || length > MAX_QUEUE_BYTES - inbox.bytes {
            tracing::warn!(run_id = %self.id, length, "mirror run notification queue overflow");
            drop(inbox);
            self.close();
            return;
        }
        inbox.received = seq;
        inbox.bytes += length;
        inbox.entries.push_back((seq, notice, length));
        self.available.notify_one();
    }

    pub(super) fn stop_receiver(&self) -> watch::Receiver<bool> {
        self.stop.subscribe()
    }

    fn received(&self) -> u64 {
        self.inbox.lock().unwrap().received
    }

    pub(super) fn active(&self) -> bool {
        if *self.stop.borrow() {
            return false;
        }
        let activity = self.activity.lock().unwrap();
        activity.user.is_some() || activity.source.is_some()
    }

    async fn request<T: serde::de::DeserializeOwned>(
        &self,
        method: &'static str,
        params: impl serde::Serialize,
    ) -> SourceResult<T> {
        if *self.stop.borrow() || !self.peer.online() {
            return Err(self.disconnect_reason());
        }
        let mut stop = self.stop.subscribe();
        if *stop.borrow_and_update() {
            return Err(SourceError::Offline);
        }
        tokio::select! {
            biased;
            _ = stop.changed() => Err(SourceError::Offline),
            response = self.peer.request(method, params, REQUEST_TIMEOUT) => response,
        }
    }

    async fn send_result(&self, params: Arc<MirrorResultParams>) -> SourceResult<()> {
        let result = self.request::<Empty>(methods::MIRROR_RESULT, params.as_ref()).await;
        if !matches!(result, Err(SourceError::Offline)) {
            let mut activity = self.activity.lock().unwrap();
            if activity.pending.get(&params.call_id).is_some_and(|p| Arc::ptr_eq(p, &params)) {
                activity.pending.remove(&params.call_id);
            }
        }
        result.map(|_| ())
    }

    async fn resend_results(&self) {
        while self.peer.online() && !*self.stop.borrow() {
            let pending: Vec<_> = self.activity.lock().unwrap().pending.values().cloned().collect();
            if pending.is_empty() {
                return;
            }
            stream::iter(pending)
                .for_each_concurrent(MAX_PENDING_RESULTS, |params| async move {
                    let _ = self.send_result(params).await;
                })
                .await;
            if !self.activity.lock().unwrap().pending.is_empty() {
                tokio::time::sleep(ACK_DELAY).await;
            }
        }
    }

    fn observe_event(&self, event: &SourceEvent) {
        let mut activity = self.activity.lock().unwrap();
        match event {
            SourceEvent::TurnStarted(marker) => activity.source = Some(*marker),
            SourceEvent::TurnDone { turn: TurnId::User(id), .. } if activity.user == Some(*id) => {
                activity.user = None;
                activity.pending.clear();
            }
            SourceEvent::TurnDone { turn: TurnId::Source(marker), .. } if activity.source == Some(*marker) => {
                activity.source = None;
                activity.pending.clear();
            }
            SourceEvent::CallCancel(id) => {
                activity.pending.remove(id);
            }
            _ => {}
        }
    }

    fn attach(self: &Arc<Self>, seq: u64) -> BoxFuture<'static, SourceResult<MirrorAttachResult>> {
        let run = self.clone();
        Box::pin(async move {
            run.request(methods::MIRROR_ATTACH, MirrorAttachParams { run_id: run.id.clone(), after_seq: seq }).await
        })
    }

    pub(super) async fn drive(
        self: Arc<Self>,
        mut notes: broadcast::Receiver<ClientEvent>,
        mut stop: watch::Receiver<bool>,
        grace: Duration,
    ) {
        let mut offline = (!self.peer.online()).then(Instant::now);
        let mut refused = self.peer.refused.subscribe();
        let mut attach = None;
        let mut ack: Option<BoxFuture<'static, SourceResult<Empty>>> = None;
        let mut retry: Option<BoxFuture<'static, ()>> = None;

        while !*stop.borrow() {
            if self.peer.disconnect_reason().is_some() {
                self.refresh.requested.notify_one();
                break;
            }
            // 离线时只有正在运行的轮次需要期限。空闲的句柄在节点恢复后同样尝试 attach。
            let deadline = offline.filter(|_| self.active()).map(|at| at + grace);
            let (gap, ack_due) = {
                let mut inbox = self.inbox.lock().unwrap();
                (std::mem::take(&mut inbox.gap), inbox.due)
            };
            if gap && attach.is_none() && self.peer.online() {
                attach = Some(self.attach(self.received()));
            }
            tokio::select! {
                biased;
                _ = stop.changed() => break,
                _ = refused.changed() => {},
                _ = async { tokio::time::sleep_until(deadline.unwrap()).await }, if deadline.is_some() => break,
                _ = tokio::time::sleep(REVOKED_RECHECK), if offline.is_some() => {}
                response = async { attach.as_mut().unwrap().await }, if attach.is_some() => {
                    attach = None;
                    if !matches!(response, Ok(MirrorAttachResult { gap: false })) {
                        break;
                    }
                    let run = self.clone();
                    retry = Some(Box::pin(async move { run.resend_results().await }));
                }
                _ = async { ack.as_mut().unwrap().await }, if ack.is_some() => ack = None,
                _ = async { retry.as_mut().unwrap().await }, if retry.is_some() => retry = None,
                _ = async { tokio::time::sleep_until(ack_due.unwrap()).await },
                    if ack_due.is_some() && ack.is_none() && attach.is_none() && offline.is_none() => {
                    let seq = {
                        let mut inbox = self.inbox.lock().unwrap();
                        inbox.due = None;
                        inbox.acknowledged = inbox.consumed;
                        inbox.consumed
                    };
                    let run = self.clone();
                    let params = MirrorAckParams { run_id: run.id.clone(), seq };
                    ack = Some(Box::pin(async move { run.request(methods::MIRROR_ACK, params).await }));
                }
                _ = self.result_lost.notified(), if attach.is_none() && self.peer.online() => {
                    attach = Some(self.attach(self.received()));
                }
                _ = self.progress.notified() => {}
                notice = notes.recv() => {
                    match notice {
                        Ok(ClientEvent::NodeOffline { node_id }) if node_id == self.peer.node => {
                            offline.get_or_insert_with(Instant::now);
                            attach = None;
                            retry = None;
                            ack = None;
                        }
                        Ok(ClientEvent::HubDisconnected) => {
                            offline.get_or_insert_with(Instant::now);
                            attach = None;
                            retry = None;
                            ack = None;
                        }
                        Ok(ClientEvent::NodeReady { node_id }) if node_id == self.peer.node => {
                            offline = None;
                            attach = Some(self.attach(self.received()));
                        }
                        Err(broadcast::error::RecvError::Closed) => break,
                        Err(broadcast::error::RecvError::Lagged(_)) => {
                            notes = self.peer.client.subscribe();
                            if self.peer.online() {
                                offline = None;
                                attach = Some(self.attach(self.received()));
                            } else {
                                offline.get_or_insert_with(Instant::now);
                                attach = None;
                                retry = None;
                                ack = None;
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
        self.close();
    }
}

impl Drop for Run {
    fn drop(&mut self) {
        self.close();
    }
}

#[async_trait::async_trait]
impl SourceRun for Run {
    fn disconnect_reason(&self) -> SourceError {
        self.peer.disconnect_reason().unwrap_or(SourceError::Offline)
    }

    async fn send(&self, id: UserTurnId, message_id: &str, text: &str) -> SourceResult<()> {
        self.activity.lock().unwrap().user = Some(id);
        let result = self
            .request::<Empty>(
                methods::MIRROR_SEND,
                MirrorSendParams {
                    run_id: self.id.clone(),
                    turn: TurnId::User(id).into(),
                    message_id: message_id.into(),
                    text: text.into(),
                },
            )
            .await;
        if result.as_ref().is_err_and(super::status::refresh_on) {
            self.refresh.requested.notify_one();
        }
        if result.is_err() {
            let mut activity = self.activity.lock().unwrap();
            if activity.user == Some(id) {
                activity.user = None;
            }
        }
        result.map(|_| ())
    }

    async fn respond(&self, id: &str, decision: PermissionDecision) -> SourceResult<()> {
        self.request::<Empty>(
            methods::MIRROR_RESPOND,
            MirrorRespondParams { run_id: self.id.clone(), request_id: id.into(), decision: wire::decision(decision) },
        )
        .await
        .map(|_| ())
    }

    async fn result(&self, result: CallResult) -> SourceResult<()> {
        let params = Arc::new(wire::call_result(&self.id, result));
        {
            let mut activity = self.activity.lock().unwrap();
            if activity.pending.len() >= MAX_PENDING_RESULTS && !activity.pending.contains_key(&params.call_id) {
                return Err(SourceError::Other);
            }
            activity.pending.insert(params.call_id.clone(), params.clone());
        }
        match self.send_result(params).await {
            Err(SourceError::Offline) => {
                if self.peer.online() && !*self.stop.borrow() {
                    self.result_lost.notify_one();
                }
                Ok(())
            }
            other => other,
        }
    }

    async fn cancel(&self, turn: TurnId) -> SourceResult<()> {
        self.request::<Empty>(methods::MIRROR_CANCEL, MirrorCancelParams { run_id: self.id.clone(), turn: turn.into() })
            .await
            .map(|_| ())
    }

    async fn set_settings(&self, settings: SourceSettings) -> SourceResult<SettingsApply> {
        self.request::<MirrorSetSettingsResult>(
            methods::MIRROR_SET_SETTINGS,
            MirrorSetSettingsParams { run_id: self.id.clone(), settings: settings.into() },
        )
        .await
        .inspect_err(|error| {
            if super::status::refresh_on(error) {
                self.refresh.requested.notify_one();
            }
        })
        .map(wire::settings_applied)
    }

    async fn shutdown(&self) -> SourceResult<()> {
        self.shutdown_within(REQUEST_TIMEOUT).await
    }

    async fn shutdown_within(&self, limit: Duration) -> SourceResult<()> {
        let mut stop = self.stop.subscribe();
        let (result, acknowledged) = if *stop.borrow_and_update() || !self.peer.online() {
            (Err(self.disconnect_reason()), false)
        } else {
            tokio::select! {
                biased;
                _ = stop.changed() => (Err(SourceError::Offline), false),
                response = self.peer.shutdown_run(&self.id, limit) => response,
            }
        };
        self.close();
        if acknowledged {
            self.shutdown_acked.store(true, Ordering::Release);
        } else if !self.shutdown_acked.load(Ordering::Acquire) {
            // 关停没送到 A：A 上的进程可能还在，连接下次读状态时补发
            self.connection.lock().unwrap().remember_unacked(&self.id);
        }
        result.map(|_| ())
    }
}
