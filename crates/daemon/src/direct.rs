//! 回环上的 WebSocket 直连、试用窗口与常开状态（docs/spec/daemon.md § 28）。

use std::net::Ipv4Addr;
#[cfg(any(test, feature = "testing"))]
use std::sync::atomic::AtomicBool;
use std::sync::atomic::{AtomicU16, Ordering};
use std::sync::{Arc, OnceLock, Weak};
use std::time::Duration;

use anycon_protocol::{
    close_code, methods, Envelope, ErrorCode, Kind, NodeDirect, NodeDirectOpenResult, NodeSecurityEvent, RpcError,
    RpcId, RpcMessage, SecurityEventKind, DIRECT_HANDSHAKE_TIMEOUT, DIRECT_MAX_PENDING_HANDSHAKES, DIRECT_PATH,
    DIRECT_PORTS, DIRECT_TRIAL_WINDOW, ENVELOPE_VERSION,
};
use futures::stream::{SplitSink, SplitStream};
use futures::{SinkExt, StreamExt};
use serde_json::json;
use tokio::io::{self, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{watch, Mutex, Notify, OwnedSemaphorePermit, Semaphore};
use tokio::task::JoinHandle;
use tokio::time::{self, Instant};
use tokio_tungstenite::tungstenite::error::ProtocolError;
use tokio_tungstenite::tungstenite::handshake::server::{Request, Response};
use tokio_tungstenite::tungstenite::http::{self, StatusCode};
use tokio_tungstenite::tungstenite::protocol::frame::Frame;
use tokio_tungstenite::tungstenite::protocol::{CloseFrame, WebSocketConfig};
use tokio_tungstenite::tungstenite::{Error as WsError, Message};
use tokio_tungstenite::{accept_hdr_async_with_config, WebSocketStream};

use crate::clients::Caller;
use crate::config::{self, ConfigError, DirectConfigSnapshot};
use crate::peers::{short_id, PeerMessage, PeerQueue, PeerSession, Peers, STALL_LIMIT};
use crate::rpc::Rpc;
use crate::util::now_ms;

// docs/protocol.md § 12.2：与 hub 的信封大小缺省上限相同。
const MAX_ENVELOPE_BYTES: usize = 256 * 1024;
const PING_INTERVAL: Duration = Duration::from_secs(30);
const SILENCE_TIMEOUT: Duration = Duration::from_secs(75);
const CLOSE_TIMEOUT: Duration = Duration::from_secs(1);
const DRAIN_TIMEOUT: Duration = Duration::from_secs(3);
const RESPONSE_CLOSE_TIMEOUT: Duration = Duration::from_secs(30);
const HANDSHAKE_REJECTION_LOG_INTERVAL: Duration = Duration::from_secs(60);
const POLICY: u16 = 1008;
const TOO_BIG: u16 = 1009;
pub(crate) const GOING_AWAY: u16 = 1001;

type Ws = WebSocketStream<TcpStream>;

/// 直连的构造参数，可在测试中使用操作系统分配的端口和较短的等待时间。
#[derive(Clone, Debug)]
pub struct DirectOptions {
    pub ports: Vec<u16>,
    pub trial_window: Duration,
    pub handshake_timeout: Duration,
    /// 让测试控制端口何时可用，恢复时仍由操作系统分配端口。
    #[cfg(any(test, feature = "testing"))]
    pub simulate_ports_in_use: Option<Arc<AtomicBool>>,
    /// 测试在写关闭帧前通过同一个屏障确认到达、再放行写入。
    #[cfg(any(test, feature = "testing"))]
    pub hold_ws_close: Option<Arc<tokio::sync::Barrier>>,
}

impl Default for DirectOptions {
    fn default() -> Self {
        Self {
            ports: DIRECT_PORTS.collect(),
            trial_window: DIRECT_TRIAL_WINDOW,
            handshake_timeout: DIRECT_HANDSHAKE_TIMEOUT,
            #[cfg(any(test, feature = "testing"))]
            simulate_ports_in_use: None,
            #[cfg(any(test, feature = "testing"))]
            hold_ws_close: None,
        }
    }
}

#[derive(Clone)]
pub(crate) struct Closing {
    pub code: u16,
    pub after: CloseAfter,
}

#[derive(Clone)]
pub(crate) enum CloseAfter {
    Immediately,
    Queue,
    Response { id: RpcId, deadline: Instant },
}

impl Closing {
    pub(crate) fn now(code: u16) -> Self {
        Self { code, after: CloseAfter::Immediately }
    }

    pub(crate) fn after_response(code: u16, id: &RpcId) -> Self {
        Self { code, after: CloseAfter::Response { id: id.clone(), deadline: Instant::now() + RESPONSE_CLOSE_TIMEOUT } }
    }
}

struct Trial {
    deadline: Instant,
    expires_at_ms: u64,
}

struct Listener {
    generation: u64,
    port: u16,
    trial: Option<Trial>,
    stop: watch::Sender<Option<u16>>,
    task: JoinHandle<()>,
}

#[derive(Default)]
struct State {
    listener: Option<Listener>,
    generation: u64,
    // 即使端口全被占用，或写盘失败，也要保留进程内的开关状态。
    enabled: bool,
    file: Option<DirectConfigSnapshot>,
    // 关闭写盘失败时，文件里残留的 true 不能自动恢复监听。
    closed_after_failed_write: bool,
    stopping: bool,
}

pub(crate) struct Direct {
    options: DirectOptions,
    pending: Arc<Semaphore>,
    connections: watch::Sender<()>,
    state: Mutex<State>,
    port: AtomicU16,
    deadline_changed: Notify,
    rpc: OnceLock<Weak<Rpc>>,
}

impl Direct {
    pub(crate) fn new(options: DirectOptions) -> Self {
        Self {
            options,
            pending: Arc::new(Semaphore::new(DIRECT_MAX_PENDING_HANDSHAKES)),
            connections: watch::channel(()).0,
            state: Mutex::new(State::default()),
            port: AtomicU16::new(0),
            deadline_changed: Notify::new(),
            rpc: OnceLock::new(),
        }
    }

    pub(crate) fn info(&self) -> Option<NodeDirect> {
        let port = self.port.load(Ordering::Relaxed);
        (port != 0).then_some(NodeDirect { port })
    }

    pub(crate) async fn start(&self, rpc: &Arc<Rpc>) -> JoinHandle<()> {
        let mut rx = rpc.ctx().config.subscribe_direct();
        let weak = Arc::downgrade(rpc);
        let _ = self.rpc.set(weak.clone());
        self.apply_config(rpc, false).await;
        tokio::spawn(async move {
            loop {
                let Some(rpc) = weak.upgrade() else { return };
                let direct = &rpc.ctx().direct;
                let deadline =
                    direct.state.lock().await.listener.as_ref().and_then(|l| l.trial.as_ref()).map(|t| t.deadline);
                tokio::select! {
                    changed = rx.changed() => {
                        if changed.is_err() {
                            return;
                        }
                        direct.apply_config(&rpc, true).await;
                    }
                    _ = direct.deadline_changed.notified() => {}
                    _ = async {
                        match deadline {
                            Some(deadline) => time::sleep_until(deadline).await,
                            None => std::future::pending().await,
                        }
                    } => {
                        let mut state = direct.state.lock().await;
                        direct.expire(&rpc, &mut state).await;
                    }
                }
            }
        })
    }

    async fn listen(&self, state: &mut State, trial: bool) -> Result<(), RpcError> {
        #[cfg(any(test, feature = "testing"))]
        if self.options.simulate_ports_in_use.as_ref().is_some_and(|busy| busy.load(Ordering::Relaxed)) {
            return Err(ports_in_use());
        }
        for port in &self.options.ports {
            let Ok(socket) = TcpListener::bind((Ipv4Addr::LOCALHOST, *port)).await else { continue };
            let port = socket.local_addr().expect("bound loopback listener").port();
            let trial = trial.then(|| Trial {
                deadline: Instant::now() + self.options.trial_window,
                expires_at_ms: now_ms().saturating_add(self.options.trial_window.as_millis() as u64),
            });
            let (stop, rx) = watch::channel(None);
            state.generation += 1;
            let generation = state.generation;
            let rpc = self.rpc.get().expect("direct started before serving RPC").clone();
            let task = spawn_listener(socket, port, generation, rpc, rx, self.options.handshake_timeout);
            if trial.is_none() {
                self.port.store(port, Ordering::Relaxed);
            }
            state.listener = Some(Listener { generation, port, trial, stop, task });
            self.deadline_changed.notify_one();
            return Ok(());
        }
        Err(ports_in_use())
    }

    async fn stop_listener(&self, state: &mut State, code: u16) {
        if let Some(listener) = state.listener.take() {
            self.port.store(0, Ordering::Relaxed);
            listener.stop.send_replace(Some(code));
            let _ = listener.task.await;
            self.deadline_changed.notify_one();
        }
    }

    async fn expire(&self, rpc: &Rpc, state: &mut State) {
        if state.listener.as_ref().and_then(|l| l.trial.as_ref()).is_some_and(|t| t.deadline <= Instant::now()) {
            self.stop_listener(state, POLICY).await;
            rpc.ctx().audit.record(&Caller::daemon(), "direct.close", None, json!({ "trial": true })).await;
        }
    }

    async fn reconcile(&self, rpc: &Rpc, state: &mut State, announce: bool, retry_bind: bool) {
        if state.stopping {
            return;
        }
        let file = rpc.ctx().config.direct_snapshot();
        let mut entered_enabled = false;
        if state.file.is_none_or(|previous| previous.revision != file.revision) {
            let changed = state.file.is_none_or(|previous| previous.enabled != file.enabled);
            state.file = Some(file);
            if !file.enabled {
                state.closed_after_failed_write = false;
            }
            if changed && !state.closed_after_failed_write {
                let was_enabled = std::mem::replace(&mut state.enabled, file.enabled);
                entered_enabled = file.enabled && !was_enabled;
                if !file.enabled && (was_enabled || state.listener.is_some()) {
                    self.disable(rpc, state, (announce && was_enabled).then_some("local"), None).await;
                }
            }
        }
        if state.enabled {
            if let Some(listener) = &mut state.listener {
                if listener.trial.take().is_some() {
                    self.port.store(listener.port, Ordering::Relaxed);
                    self.deadline_changed.notify_one();
                }
            } else if retry_bind && self.listen(state, false).await.is_err() {
                tracing::warn!(reason = "ports_in_use", "local direct listener unavailable");
            }
            if announce && entered_enabled {
                announce_enabled(rpc, &Caller::local_cli()).await;
            }
        }
    }

    pub(crate) async fn apply_config(&self, rpc: &Rpc, announce: bool) {
        let mut state = self.state.lock().await;
        self.reconcile(rpc, &mut state, announce, true).await;
    }

    pub(crate) async fn open(&self, rpc: &Rpc, caller: &Caller) -> Result<NodeDirectOpenResult, RpcError> {
        let mut state = self.state.lock().await;
        if state.stopping {
            return Err(RpcError::new(ErrorCode::Busy, "daemon is shutting down"));
        }
        self.reconcile(rpc, &mut state, true, true).await;
        self.expire(rpc, &mut state).await;
        if state.listener.is_none() {
            if state.enabled {
                return Err(ports_in_use());
            }
            self.listen(&mut state, true).await?;
            let port = state.listener.as_ref().unwrap().port;
            rpc.ctx().audit.record(caller, "direct.open", None, json!({ "port": port })).await;
        }
        let listener = state.listener.as_ref().unwrap();
        Ok(NodeDirectOpenResult {
            port: listener.port,
            expires_at_ms: listener.trial.as_ref().map(|t| t.expires_at_ms),
        })
    }

    pub(crate) async fn close(
        &self,
        rpc: &Rpc,
        caller: &Caller,
        trial_only: bool,
        after: (u64, &RpcId),
    ) -> Result<(), RpcError> {
        let mut state = self.state.lock().await;
        if state.stopping {
            return Ok(());
        }
        self.reconcile(rpc, &mut state, true, false).await;
        self.expire(rpc, &mut state).await;
        let trial = state.listener.as_ref().is_some_and(|l| l.trial.is_some());
        if trial_only && !trial {
            return Ok(());
        }
        let enabled = std::mem::take(&mut state.enabled);
        let was_open = enabled || trial;
        let retry_write = !was_open && state.closed_after_failed_write;
        if !was_open && !retry_write {
            return Ok(());
        }
        if was_open {
            self.disable(rpc, &mut state, enabled.then_some(caller.device_id.as_str()), Some(after)).await;
        }
        let persisted = if enabled || retry_write { self.persist(rpc, &mut state, false).await } else { Ok(()) };
        if was_open {
            rpc.ctx().audit.record(caller, "direct.close", None, json!({ "trial": trial })).await;
        }
        self.reconcile(rpc, &mut state, true, true).await;
        persisted.map_err(|e| {
            let mut error = RpcError::new(ErrorCode::Internal, format!("cannot save direct.enabled: {e}"));
            if let Some(data) = &mut error.data {
                data.reason = Some("config_write_failed".into());
            }
            error
        })
    }

    async fn disable(&self, rpc: &Rpc, state: &mut State, by: Option<&str>, after: Option<(u64, &RpcId)>) {
        self.stop_listener(state, close_code::DIRECT_DISABLED).await;
        if let Some(by) = by {
            security_event(rpc, SecurityEventKind::DirectDisabled, by);
        }
        rpc.ctx().peers.close_direct(close_code::DIRECT_DISABLED, by.is_some(), after);
    }

    async fn persist(&self, rpc: &Rpc, state: &mut State, value: bool) -> Result<(), ConfigError> {
        let config = rpc.ctx().config.clone();
        let written =
            config::set_value_blocking(config.paths(), "direct.enabled", if value { "true" } else { "false" }).await;
        if !value {
            state.closed_after_failed_write = written.is_err();
        }
        match tokio::task::spawn_blocking(move || config.reload_direct()).await {
            Ok((reloaded, file)) => {
                if reloaded.is_ok() && !file.enabled {
                    state.closed_after_failed_write = false;
                }
                if written.is_err() || (reloaded.is_ok() && file.enabled == value) {
                    state.file = Some(file);
                }
                if let Err(error) = reloaded {
                    tracing::warn!(%error, "cannot reload configuration after writing direct.enabled");
                }
            }
            Err(error) => tracing::warn!(%error, "cannot reload configuration after writing direct.enabled"),
        }
        if written.is_ok() {
            // 重读可能失败或读到并发写入。下一次对账仍需以刚写入的开关为起点。
            if let Some(previous) = &mut state.file {
                previous.enabled = value;
            }
        }
        written
    }

    async fn handshake(
        &self,
        rpc: &Arc<Rpc>,
        generation: u64,
        envelope: &Envelope,
        close: watch::Sender<Option<Closing>>,
        pending: &mut PendingHandshake,
        ws: &mut Ws,
    ) -> Option<Arc<PeerSession>> {
        let mut state = time::timeout_at(pending.deadline, self.state.lock()).await.ok()?;
        let listener = state.listener.as_ref().filter(|l| l.generation == generation)?;
        let deadline = listener.trial.as_ref().map_or(pending.deadline, |trial| pending.deadline.min(trial.deadline));
        if deadline <= Instant::now() {
            return None;
        }
        let trial = listener.trial.is_some();
        let (session, caller, reply) = rpc.ctx().peers.direct_handshake(&envelope.from, &envelope.body, rpc, close)?;
        let reply = send_envelope(ws, &session, &envelope.to, Kind::Handshake, 1, reply);
        let sent = tokio::select! {
            biased;
            _ = time::sleep_until(deadline) => false,
            result = reply => result.is_ok(),
        };
        if !sent {
            rpc.ctx().peers.end_direct(&session);
            return None;
        }
        drop(pending.permit.take());
        if trial {
            let listener = state.listener.as_mut().unwrap();
            listener.trial = None;
            self.port.store(listener.port, Ordering::Relaxed);
            state.enabled = true;
            state.closed_after_failed_write = false;
            self.deadline_changed.notify_one();
            if let Err(error) = self.persist(rpc, &mut state, true).await {
                tracing::warn!(%error, "cannot persist local direct enablement");
            }
            announce_enabled(rpc, &caller).await;
            self.reconcile(rpc, &mut state, true, true).await;
        }
        Some(session)
    }

    pub(crate) async fn shutdown(&self, peers: &Peers) {
        let mut state = self.state.lock().await;
        state.stopping = true;
        self.stop_listener(&mut state, GOING_AWAY).await;
        peers.close_direct(GOING_AWAY, false, None);
        drop(state);
        // 退出进程前给直连发关闭帧和读回应的时间。
        let _ = time::timeout(CLOSE_TIMEOUT, self.connections.closed()).await;
    }
}

async fn announce_enabled(rpc: &Rpc, caller: &Caller) {
    rpc.ctx().audit.record(caller, "direct.enable", None, json!({})).await;
    security_event(rpc, SecurityEventKind::DirectEnabled, &caller.device_id);
}

fn ports_in_use() -> RpcError {
    let mut err = RpcError::new(ErrorCode::Busy, "all local direct ports are in use");
    if let Some(data) = &mut err.data {
        data.reason = Some("ports_in_use".into());
    }
    err
}

fn security_event(rpc: &Rpc, kind: SecurityEventKind, device: &str) {
    let c = rpc.ctx();
    c.clients.broadcast(
        methods::NODE_SECURITY_EVENT,
        NodeSecurityEvent {
            kind,
            ts_ms: now_ms(),
            by_device: Some(device.to_owned()),
            device_id: None,
            device_name: None,
            method: None,
            failures: None,
            password_set: None,
        },
    );
    c.notifier.security();
}

fn hub_origin(url: &str) -> Option<String> {
    let uri: http::Uri = url.trim().to_ascii_lowercase().parse().ok()?;
    let (scheme, default_port) = match uri.scheme_str()? {
        "ws" | "http" => ("http", 80),
        "wss" | "https" => ("https", 443),
        _ => return None,
    };
    let authority = uri.authority()?;
    let host = authority.host();
    if authority.as_str().contains('@') || host.is_empty() {
        return None;
    }
    if authority.as_str() == host || authority.port_u16() == Some(default_port) {
        Some(format!("{scheme}://{host}"))
    } else {
        Some(format!("{scheme}://{host}:{}", authority.port_u16()?))
    }
}

fn allowed(req: &Request, host: &str, origin: Option<&str>) -> bool {
    let header = |name| {
        let mut values = req.headers().get_all(name).iter();
        let first = values.next()?.to_str().ok()?;
        values.next().is_none().then_some(first)
    };
    req.uri().path_and_query().is_some_and(|path| path.as_str() == DIRECT_PATH)
        && req.uri().authority().is_none()
        && header("host") == Some(host)
        && header("origin").zip(origin).is_some_and(|(got, expected)| got.eq_ignore_ascii_case(expected))
}

fn spawn_listener(
    listener: TcpListener,
    port: u16,
    generation: u64,
    rpc: Weak<Rpc>,
    mut stop: watch::Receiver<Option<u16>>,
    handshake_timeout: Duration,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut rejected = 0u64;
        let mut report = time::interval(HANDSHAKE_REJECTION_LOG_INTERVAL);
        loop {
            tokio::select! {
                biased;
                _ = stop.changed() => return,
                _ = report.tick(), if rejected != 0 => {
                    tracing::debug!(rejected = std::mem::take(&mut rejected), "local direct handshake limit reached");
                    report.reset();
                }
                result = listener.accept() => match result {
                    Ok((tcp, _)) => {
                        let deadline = Instant::now() + handshake_timeout;
                        let Some(rpc) = rpc.upgrade() else { return };
                        let Ok(permit) = rpc.ctx().direct.pending.clone().try_acquire_owned() else {
                            rejected = rejected.saturating_add(1);
                            continue;
                        };
                        let active = rpc.ctx().direct.connections.subscribe();
                        let pending = PendingHandshake { deadline, permit: Some(permit) };
                        let connection = connection(tcp, port, generation, rpc, stop.clone(), pending);
                        tokio::spawn(async move {
                            connection.await;
                            drop(active);
                        });
                    }
                    Err(error) => {
                        tracing::warn!(%error, "cannot accept local direct connection");
                        time::sleep(Duration::from_millis(100)).await;
                    }
                }
            }
        }
    })
}

struct PendingHandshake {
    deadline: Instant,
    // 握手失败时留到 TCP 关闭，避免排空中的连接绕过并发上限。
    permit: Option<OwnedSemaphorePermit>,
}

async fn stop_code(stop: &mut watch::Receiver<Option<u16>>) -> u16 {
    stop.wait_for(Option::is_some).await.ok().and_then(|r| *r).unwrap_or(GOING_AWAY)
}

async fn connection(
    tcp: TcpStream,
    port: u16,
    generation: u64,
    rpc: Arc<Rpc>,
    mut stop: watch::Receiver<Option<u16>>,
    mut pending: PendingHandshake,
) {
    let host = format!("127.0.0.1:{port}");
    let check = |req: &Request, resp: Response| {
        let config = rpc.ctx().config.get();
        let origin = config.hub.url.as_deref().and_then(hub_origin);
        if allowed(req, &host, origin.as_deref()) {
            Ok(resp)
        } else {
            let mut denied = http::Response::new(None);
            *denied.status_mut() = StatusCode::FORBIDDEN;
            denied.headers_mut().insert(http::header::CONTENT_LENGTH, http::HeaderValue::from_static("0"));
            Err(denied)
        }
    };
    let ws_config = WebSocketConfig::default()
        .read_buffer_size(4096)
        .max_frame_size(Some(MAX_ENVELOPE_BYTES))
        .max_message_size(Some(MAX_ENVELOPE_BYTES));
    let mut deadline = std::pin::pin!(time::sleep_until(pending.deadline));
    let upgraded = tokio::select! {
        biased;
        _ = stop_code(&mut stop) => return,
        _ = &mut deadline => return,
        ws = accept_hdr_async_with_config(tcp, check, Some(ws_config)) => ws,
    };
    let Ok(mut ws) = upgraded else { return };
    let node = rpc.node_id();
    let first = tokio::select! {
        biased;
        code = stop_code(&mut stop) => {
            close_ws(&mut ws, Some(code)).await;
            return;
        }
        _ = &mut deadline => {
            tracing::debug!("local direct handshake timed out");
            close_ws(&mut ws, Some(POLICY)).await;
            return;
        }
        result = ws.next() => result,
    };
    let envelope = match first {
        Some(Ok(Message::Binary(bytes))) => Envelope::decode(&bytes).ok(),
        Some(Ok(Message::Ping(_))) => {
            reject_ping(&mut ws).await;
            return;
        }
        Some(Ok(Message::Close(_))) => {
            close_ws(&mut ws, None).await;
            return;
        }
        None => return,
        Some(Err(WsError::Capacity(_))) => {
            close_ws(&mut ws, Some(TOO_BIG)).await;
            return;
        }
        _ => None,
    };
    let Some(envelope) = envelope else {
        tracing::debug!("invalid or missing local direct handshake");
        close_ws(&mut ws, Some(POLICY)).await;
        return;
    };
    let device = short_id(&envelope.from);
    if envelope.to != node || envelope.v != ENVELOPE_VERSION || envelope.kind != Kind::Handshake {
        tracing::debug!(peer = %device, "invalid local direct handshake envelope");
        close_ws(&mut ws, Some(POLICY)).await;
        return;
    }
    let (close_tx, close_rx) = watch::channel(None);
    let established = rpc.ctx().direct.handshake(&rpc, generation, &envelope, close_tx, &mut pending, &mut ws).await;
    let Some(session) = established else {
        tracing::debug!(peer = %device, "local direct handshake refused");
        let code = close_rx.borrow().as_ref().map(|close| close.code).or(*stop.borrow()).unwrap_or(POLICY);
        close_ws(&mut ws, Some(code)).await;
        return;
    };
    tracing::debug!(peer = %device, "local direct session established");
    let peers = &rpc.ctx().peers;
    let (mut sink, mut stream) = ws.split();
    let code = tokio::select! {
        biased;
        code = closing_code(close_rx.clone()) => Some(code),
        code = read(&mut stream, peers, &session, &node) => code,
        code = write(&mut sink, &session, &node, &close_rx) => code,
    };
    peers.end_direct(&session);
    let revoke_after_close = || {
        matches!(*close_rx.borrow(), Some(Closing { code: close_code::REVOKED, after: CloseAfter::Response { .. } }))
    };
    let code = if revoke_after_close() { Some(close_code::REVOKED) } else { code };
    #[cfg(any(test, feature = "testing"))]
    if let Some(gate) = &rpc.ctx().direct.options.hold_ws_close {
        gate.wait().await;
        gate.wait().await;
    }
    let mut ws = sink.reunite(stream).expect("matching WebSocket halves");
    close_ws(&mut ws, code).await;
    drop(ws);
    // hub 的 4004 会断开整台设备，等这条直连关闭后才通知 hub。
    if revoke_after_close() {
        peers.notify_hub_revoke(&session.device_id);
    }
    tracing::debug!(peer = %device, "local direct session disconnected");
}

fn decode(bytes: &[u8], node: &str) -> Option<Envelope> {
    Envelope::decode(bytes).ok().filter(|e| e.to == node && e.v == ENVELOPE_VERSION && e.kind != Kind::Control)
}

async fn closing_code(mut close: watch::Receiver<Option<Closing>>) -> u16 {
    let closing = {
        let Ok(state) = close.wait_for(Option::is_some).await else { return GOING_AWAY };
        state.as_ref().unwrap().clone()
    };
    match closing.after {
        CloseAfter::Immediately => {}
        CloseAfter::Queue => time::sleep(DRAIN_TIMEOUT).await,
        CloseAfter::Response { deadline, .. } => time::sleep_until(deadline).await,
    }
    closing.code
}

async fn read(ws: &mut SplitStream<Ws>, peers: &Peers, session: &Arc<PeerSession>, node: &str) -> Option<u16> {
    loop {
        match time::timeout(SILENCE_TIMEOUT, ws.next()).await {
            Ok(Some(Ok(Message::Binary(bytes)))) => {
                let Some(env) = decode(&bytes, node).filter(|e| e.from == session.device_id) else {
                    return Some(POLICY);
                };
                match env.kind {
                    Kind::Data if peers.on_direct_data(session, &env.body) => {}
                    Kind::Notify => {}
                    _ => return Some(POLICY),
                }
            }
            Ok(Some(Ok(Message::Ping(_) | Message::Pong(_)))) => {}
            Ok(Some(Err(WsError::Capacity(_)))) => return Some(TOO_BIG),
            Ok(Some(Ok(Message::Close(_)))) | Ok(Some(Err(_))) | Ok(None) => return None,
            Ok(Some(Ok(_))) => return Some(POLICY),
            Err(_) => return Some(GOING_AWAY),
        }
    }
}

async fn write(
    sink: &mut SplitSink<Ws, Message>,
    session: &PeerSession,
    node: &str,
    closing: &watch::Receiver<Option<Closing>>,
) -> Option<u16> {
    let mut seq = 1;
    let mut ping = time::interval_at(Instant::now() + PING_INTERVAL, PING_INTERVAL);
    ping.set_missed_tick_behavior(time::MissedTickBehavior::Delay);
    loop {
        let item = tokio::select! {
            biased;
            _ = ping.tick() => {
                send_frame(sink, &session.queue, &session.device_id, Message::Ping(Default::default())).await.ok()?;
                continue;
            }
            item = session.queue.next() => item,
        };
        match item {
            PeerMessage::Rpc(msg, _mirror_bytes) => {
                let after = match &msg {
                    RpcMessage::Response(response) => closing
                        .borrow()
                        .as_ref()
                        .filter(|c| matches!(&c.after, CloseAfter::Response { id, .. } if *id == response.id))
                        .map(|c| c.code),
                    _ => None,
                };
                let Some(bodies) = session.seal(msg).await else {
                    if after.is_some() {
                        return after;
                    }
                    continue;
                };
                for body in bodies {
                    // WebSocket 的 ping 可以插在信封之间，不用等整条分片消息写完。
                    if futures::poll!(std::pin::pin!(ping.tick())).is_ready() {
                        send_frame(sink, &session.queue, &session.device_id, Message::Ping(Default::default()))
                            .await
                            .ok()?;
                    }
                    seq += 1;
                    send_envelope(sink, session, node, Kind::Data, seq, body).await.ok()?;
                }
                if after.is_some() {
                    return after;
                }
            }
            PeerMessage::Notify(bytes) => {
                seq += 1;
                send_envelope(sink, session, node, Kind::Notify, seq, bytes).await.ok()?;
            }
            PeerMessage::Close(code) => return Some(code),
        }
    }
}

async fn send_envelope(
    sink: &mut (impl futures::Sink<Message, Error = WsError> + Unpin),
    session: &PeerSession,
    node: &str,
    kind: Kind,
    seq: u64,
    body: Vec<u8>,
) -> Result<(), WsError> {
    let bytes = Envelope::new(node, &session.device_id, kind, seq, body).encode().map_err(std::io::Error::other)?;
    send_frame(sink, &session.queue, &session.device_id, Message::Binary(bytes.into())).await
}

async fn send_frame(
    sink: &mut (impl futures::Sink<Message, Error = WsError> + Unpin),
    queue: &PeerQueue,
    device: &str,
    msg: Message,
) -> Result<(), WsError> {
    let mut write = std::pin::pin!(sink.send(msg));
    let mut stall = time::interval_at(Instant::now() + STALL_LIMIT, STALL_LIMIT);
    stall.set_missed_tick_behavior(time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            result = &mut write => return result,
            _ = stall.tick() => {
                queue.drop_events();
                tracing::warn!(peer = %short_id(device), "local direct writer stalled; dropping queued session events");
            }
        }
    }
}

fn close_frame(code: u16) -> CloseFrame {
    let reason = match code {
        close_code::DIRECT_DISABLED => "direct_disabled",
        close_code::REVOKED => "revoked",
        close_code::SUPERSEDED => "superseded",
        _ => "",
    };
    CloseFrame { code: code.into(), reason: reason.into() }
}

async fn close_ws(ws: &mut Ws, code: Option<u16>) {
    let _ = time::timeout(CLOSE_TIMEOUT, async {
        let Some(code) = code else {
            // 对端发 close 时，tungstenite 已排好回应。
            return ws.flush().await;
        };
        match ws.send(Message::Close(Some(close_frame(code)))).await {
            Ok(()) => {}
            // 对端可能同时发起关闭，直接刷新已排队的回应。
            Err(WsError::Protocol(ProtocolError::SendAfterClosing)) => return ws.flush().await,
            Err(error) => return Err(error),
        }
        // RFC 6455 § 7.1：等对端的 Close，期间丢弃数据。Windows 关闭仍有未读数据的 TCP
        // socket 会发 RST，可能连已经发送的 Close 帧也一起丢掉。
        while let Some(Ok(message)) = ws.next().await {
            if matches!(message, Message::Close(_)) {
                return Ok(());
            }
        }
        // 帧过大等错误会终止 WebSocket 解码器。继续排空 TCP，不为违规帧分配缓冲。
        drain_tcp(ws.get_mut()).await.map_err(WsError::Io)
    })
    .await;
}

async fn reject_ping(ws: &mut Ws) {
    // 握手前不能应答 ping。直接写 Close，避免刷新 tungstenite 已排队的 pong。
    let _ = time::timeout(CLOSE_TIMEOUT, async {
        let tcp = ws.get_mut();
        let mut bytes = Vec::new();
        Frame::close(Some(close_frame(POLICY))).format(&mut bytes)?;
        tcp.write_all(&bytes).await?;
        drain_tcp(tcp).await.map_err(WsError::Io)
    })
    .await;
}

async fn drain_tcp(tcp: &mut TcpStream) -> io::Result<()> {
    tcp.shutdown().await?;
    io::copy(tcp, &mut io::sink()).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browser_origin_uses_only_scheme_host_and_non_default_port() {
        for (url, origin) in [
            (" HTTPS://Hub.Example.Test:443/setup ", "https://hub.example.test"),
            ("http://[::1]:80/app", "http://[::1]"),
            ("wss://[::1]:8443/app", "https://[::1]:8443"),
        ] {
            assert_eq!(hub_origin(url).as_deref(), Some(origin));
        }
        assert!(hub_origin("https://account@hub.example.test").is_none());
        assert!(hub_origin("file:///anycon").is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn stalled_write_discards_only_queued_session_events() {
        let queue = PeerQueue::default();
        queue.push(RpcMessage::notification(methods::SESSION_EVENT, json!({})));
        queue.push(RpcMessage::notification(methods::SESSION_CHANGED, json!({})));
        queue.push(RpcMessage::result(RpcId::Num(1), json!({})));
        let (release, waiting) = tokio::sync::oneshot::channel();
        let sink = futures::sink::unfold(Some(waiting), |waiting, _: Message| async move {
            waiting.unwrap().await.unwrap();
            Ok::<_, WsError>(None)
        });
        let mut sink = std::pin::pin!(sink);
        let mut send = std::pin::pin!(send_frame(&mut sink, &queue, "test", Message::Binary(Default::default())));
        assert!(futures::poll!(&mut send).is_pending());
        time::advance(STALL_LIMIT - Duration::from_secs(1)).await;
        assert!(futures::poll!(&mut send).is_pending());
        assert_eq!(queue.len(), 3);
        time::advance(Duration::from_secs(1)).await;
        assert!(futures::poll!(&mut send).is_pending());
        assert_eq!(queue.len(), 2);
        assert!(
            matches!(queue.next().await, PeerMessage::Rpc(RpcMessage::Notification(n), _) if n.method == methods::SESSION_CHANGED)
        );
        assert!(matches!(queue.next().await, PeerMessage::Rpc(RpcMessage::Response(r), _) if r.id == RpcId::Num(1)));
        release.send(()).unwrap();
        send.await.unwrap();
    }
}
