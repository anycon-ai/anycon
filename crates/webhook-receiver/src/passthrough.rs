//! 只读 ClientHello 的 SNI，将完整 TLS 字节流转至节点主动建立的 WebSocket。公网 TLS 由节点终止。

use std::collections::HashMap;
use std::hash::Hash;
use std::io::Cursor;
use std::net::IpAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anycon_protocol::webhook::{
    valid_hostname, valid_id, PassthroughService, RouteMode, MAX_BODY_BYTES, MAX_TUNNEL_FRAME,
};
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, State};
use axum::http::HeaderMap;
use axum::response::Response;
use axum::Json;
use rustls::server::Acceptor;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{oneshot, Notify, Semaphore};
use tokio::time::Instant;

use crate::{random_id, ApiError, App};

const CLIENT_HELLO_TIMEOUT: Duration = Duration::from_secs(4);
const SLOT_MIN_MS: u64 = 20_000;
const SLOT_JITTER_MS: u64 = 5_000;
const RECENT_HOST: Duration = Duration::from_secs(45);
const REPLACEMENT_WAIT: Duration = Duration::from_secs(1);
const TLS_CONNECTION_TIMEOUT: Duration = Duration::from_secs(15);
const TLS_CONNECTION_BYTES: usize = 3 * MAX_BODY_BYTES;
const MAX_UPLINKS: usize = 512;

struct Socket {
    io: TcpStream,
    initial: Vec<u8>,
    _global: tokio::sync::OwnedSemaphorePermit,
    _address: Option<CountPermit<IpAddr>>,
}

struct Slot {
    id: String,
    hostname: String,
    tcp: oneshot::Sender<Socket>,
}

#[derive(Default)]
struct Slots {
    idle: Vec<Slot>,
    recent: HashMap<String, Instant>,
}

pub(crate) struct Ingress {
    slots: Mutex<Slots>,
    replacement: Notify,
    uplinks: Arc<Semaphore>,
    connections: Arc<Semaphore>,
    per_address: Counts<IpAddr>,
    per_node: Counts<String>,
    per_account: Counts<String>,
}

impl Ingress {
    pub fn new() -> Self {
        Self {
            slots: Mutex::new(Slots::default()),
            replacement: Notify::new(),
            uplinks: Arc::new(Semaphore::new(MAX_UPLINKS)),
            connections: Arc::new(Semaphore::new(128)),
            per_address: Counts::default(),
            per_node: Counts::default(),
            per_account: Counts::default(),
        }
    }

    fn add_slot(&self, slot: Slot) {
        let now = Instant::now();
        {
            let mut slots = self.slots.lock().unwrap_or_else(|e| e.into_inner());
            slots.recent.retain(|_, expires| *expires > now);
            if slots.recent.len() >= MAX_UPLINKS && !slots.recent.contains_key(&slot.hostname) {
                let oldest = slots.recent.iter().min_by_key(|(_, expires)| **expires).map(|(name, _)| name.clone());
                if let Some(oldest) = oldest {
                    slots.recent.remove(&oldest);
                }
            }
            slots.recent.insert(slot.hostname.clone(), now + RECENT_HOST);
            slots.idle.push(slot);
        }
        self.replacement.notify_waiters();
    }

    fn remove_slot(&self, id: &str) {
        self.slots.lock().unwrap_or_else(|e| e.into_inner()).idle.retain(|slot| slot.id != id);
    }

    async fn handoff(&self, hostname: &str, mut socket: Socket) {
        let work = async {
            loop {
                // 先订阅补位再检查空闲槽，避免漏掉刚就绪的连接。
                let replaced = self.replacement.notified();
                tokio::pin!(replaced);
                replaced.as_mut().enable();
                let recently_online = {
                    let mut slots = self.slots.lock().unwrap_or_else(|e| e.into_inner());
                    while let Some(index) = slots.idle.iter().position(|slot| slot.hostname == hostname) {
                        match slots.idle.swap_remove(index).tcp.send(socket) {
                            Ok(()) => return,
                            Err(returned) => socket = returned,
                        }
                    }
                    slots.recent.get(hostname).is_some_and(|expires| *expires > Instant::now())
                };
                if !recently_online {
                    return;
                }
                // 等待期间只持有尚未完成握手的 socket 及原有配额，不再读取 TCP。
                replaced.await;
            }
        };
        let _ = tokio::time::timeout(REPLACEMENT_WAIT, work).await;
    }

    #[cfg(test)]
    pub fn ready(&self, hostname: &str) -> bool {
        self.slots.lock().unwrap().idle.iter().any(|slot| slot.hostname == hostname)
    }
}

struct Counts<K>(Arc<Mutex<HashMap<K, usize>>>);

impl<K> Default for Counts<K> {
    fn default() -> Self {
        Self(Arc::new(Mutex::new(HashMap::new())))
    }
}

impl<K: Clone + Eq + Hash> Counts<K> {
    fn enter(&self, key: K, max: usize) -> Option<CountPermit<K>> {
        let mut map = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let count = map.entry(key.clone()).or_default();
        if *count == max {
            return None;
        }
        *count += 1;
        Some(CountPermit { counts: Arc::clone(&self.0), key })
    }
}

struct CountPermit<K: Eq + Hash> {
    counts: Arc<Mutex<HashMap<K, usize>>>,
    key: K,
}

impl<K: Eq + Hash> Drop for CountPermit<K> {
    fn drop(&mut self) {
        let mut map = self.counts.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(count) = map.get_mut(&self.key) {
            *count -= 1;
            if *count == 0 {
                map.remove(&self.key);
            }
        }
    }
}

pub(crate) async fn offer(State(app): State<Arc<App>>) -> Result<Json<PassthroughService>, ApiError> {
    app.passthrough.as_ref().ok_or(ApiError::NotFound)?;
    Ok(Json(PassthroughService { operator: app.operator.clone() }))
}

pub(crate) async fn upgrade(
    State(app): State<Arc<App>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Result<Response, ApiError> {
    let ingress = app.passthrough.as_ref().ok_or(ApiError::NotFound)?;
    if !valid_id(&id) {
        return Err(ApiError::NotFound);
    }
    let bearer = crate::hosted::bearer(&headers)?;
    let permit = Arc::clone(&ingress.uplinks).try_acquire_owned().map_err(|_| ApiError::Full)?;
    let owner = app.hub.require(&id, RouteMode::Passthrough, Some(bearer)).await?;
    let hostname = owner.hostname.clone().filter(|host| valid_hostname(host)).ok_or(ApiError::NotFound)?;
    let node = ingress.per_node.enter(owner.node_id.clone(), 4).ok_or(ApiError::Full)?;
    let account = ingress.per_account.enter(owner.account_id.clone(), 16).ok_or(ApiError::Full)?;
    Ok(ws
        .max_frame_size(MAX_TUNNEL_FRAME)
        .max_message_size(MAX_TUNNEL_FRAME)
        .write_buffer_size(0)
        .max_write_buffer_size(4 * MAX_TUNNEL_FRAME)
        .on_upgrade(move |mut ws| async move {
            let (_global, _node, _account) = (permit, node, account);
            let Some(ingress) = &app.passthrough else { return };
            let slot_id = random_id();
            let (tcp, assigned) = oneshot::channel();
            ingress.add_slot(Slot { id: slot_id.clone(), hostname, tcp });
            let slot_timeout = Duration::from_millis(SLOT_MIN_MS + rand::random::<u64>() % SLOT_JITTER_MS);
            let assigned = tokio::time::timeout(slot_timeout, wait_for_socket(&mut ws, assigned)).await;
            ingress.remove_slot(&slot_id);
            let Ok(Some(socket)) = assigned else { return };
            let Ok(current) = app.hub.require(&id, RouteMode::Passthrough, None).await else { return };
            if current == owner {
                let revoked = async {
                    loop {
                        tokio::time::sleep(Duration::from_secs(3)).await;
                        if app.hub.require(&id, RouteMode::Passthrough, None).await.ok().as_ref() != Some(&owner) {
                            return;
                        }
                    }
                };
                tokio::select! {
                    _ = tokio::time::timeout(TLS_CONNECTION_TIMEOUT, relay(socket, ws)) => {}
                    _ = revoked => {}
                }
            }
        }))
}

async fn wait_for_socket(ws: &mut WebSocket, mut assigned: oneshot::Receiver<Socket>) -> Option<Socket> {
    loop {
        tokio::select! {
            tcp = &mut assigned => return tcp.ok(),
            message = ws.recv() => match message {
                Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
                _ => return None,
            }
        }
    }
}

pub(crate) async fn serve(app: Arc<App>, listener: TcpListener) {
    loop {
        let Ok((mut io, peer)) = listener.accept().await else {
            tokio::time::sleep(Duration::from_millis(50)).await;
            continue;
        };
        let Some(ingress) = &app.passthrough else { return };
        let Ok(global) = Arc::clone(&ingress.connections).try_acquire_owned() else { continue };
        let address = match address_key(peer.ip()) {
            Some(key) => match ingress.per_address.enter(key, 8) {
                Some(permit) => Some(permit),
                None => continue,
            },
            None => None,
        };
        let app = Arc::clone(&app);
        tokio::spawn(async move {
            let Ok(Some((hostname, initial))) = tokio::time::timeout(CLIENT_HELLO_TIMEOUT, server_name(&mut io)).await
            else {
                return;
            };
            if let Some(ingress) = &app.passthrough {
                ingress.handoff(&hostname, Socket { io, initial, _global: global, _address: address }).await;
            }
        });
    }
}

/// 返回按来源限数时用的地址。回环来的连接返回 `None`：前置四层代理不附加 PROXY 头，
/// 经它转发的所有连接都是同一个回环地址，这时只有全局上限有效，按来源限制由代理负责。
fn address_key(peer: IpAddr) -> Option<IpAddr> {
    let peer = peer.to_canonical();
    (!peer.is_loopback()).then_some(peer)
}

async fn server_name(io: &mut TcpStream) -> Option<(String, Vec<u8>)> {
    let mut acceptor = Acceptor::default();
    let mut initial = Vec::new();
    let mut buffer = [0u8; 4096];
    loop {
        let count = io.read(&mut buffer).await.ok()?;
        if count == 0 || initial.len() + count > MAX_TUNNEL_FRAME {
            return None;
        }
        let chunk = &buffer[..count];
        initial.extend_from_slice(chunk);
        let mut cursor = Cursor::new(chunk);
        while (cursor.position() as usize) < count {
            if acceptor.read_tls(&mut cursor).ok()? == 0 {
                return None;
            }
            if let Some(hello) = acceptor.accept().ok()? {
                let hostname = hello.client_hello().server_name()?.to_ascii_lowercase();
                return valid_hostname(&hostname).then_some((hostname, initial));
            }
        }
    }
}

async fn relay(mut socket: Socket, mut ws: WebSocket) -> Option<()> {
    let mut bytes = socket.initial.len();
    ws.send(Message::Binary(std::mem::take(&mut socket.initial).into())).await.ok()?;
    let mut buffer = [0u8; MAX_TUNNEL_FRAME];
    loop {
        tokio::select! {
            read = socket.io.read(&mut buffer) => {
                let count = read.ok()?;
                bytes += count;
                if count == 0 || bytes > TLS_CONNECTION_BYTES {
                    return None;
                }
                ws.send(Message::Binary(buffer[..count].to_vec().into())).await.ok()?;
            }
            frame = ws.recv() => match frame?.ok()? {
                Message::Binary(data) => {
                    bytes += data.len();
                    if bytes > TLS_CONNECTION_BYTES { return None; }
                    socket.io.write_all(&data).await.ok()?;
                }
                Message::Ping(_) | Message::Pong(_) => {}
                _ => return None,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_direct_peers_are_limited_per_address() {
        for loopback in ["127.0.0.1", "127.8.9.10", "::1", "::ffff:127.0.0.1"] {
            assert_eq!(address_key(loopback.parse().unwrap()), None, "{loopback}");
        }
        let public: IpAddr = "203.0.113.7".parse().unwrap();
        assert_eq!(address_key(public), Some(public));
        assert_eq!(address_key("::ffff:203.0.113.7".parse().unwrap()), Some(public));
    }
}
