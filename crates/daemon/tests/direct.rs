//! 本地直连端到端：本机 socket、WebSocket / Noise、hub 会话切换和配置热加载。

use std::net::Ipv4Addr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use anycon_crypto::{Handshake, Keypair, Role, Transport};
use anycon_daemon::clients::{testing::ChanSink, Caller};
use anycon_daemon::config::{self, Config, Paths};
use anycon_daemon::daemon::DirectOptions;
use anycon_daemon::hub::WireEnvelope;
use anycon_daemon::identity::Identity;
use anycon_daemon::setup::{self, InitOptions};
use anycon_daemon::store::PeerRow;
use anycon_daemon::testutil::eventually;
use anycon_daemon::{Daemon, DaemonOptions};
use anycon_protocol::envelope::frame;
use anycon_protocol::*;
use futures::{SinkExt, StreamExt};
use serde::de::DeserializeOwned;
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::handshake::client::Request;
use tokio_tungstenite::tungstenite::{Error as WsError, Message};
use tokio_tungstenite::{client_async, connect_async, MaybeTlsStream, WebSocketStream};

const WAIT: Duration = Duration::from_secs(10);
const NODE: &str = "0123456789abcdef0123456789abcdef";
const ALICE: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const BOB: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const TWIN: &str = "cccccccccccccccccccccccccccccccc";
const ORIGIN: &str = "https://hub.example.test";
type Ws = WebSocketStream<MaybeTlsStream<TcpStream>>;

struct Fixture {
    daemon: Daemon,
    paths: Paths,
    hub: mpsc::UnboundedReceiver<WireEnvelope>,
    _dir: tempfile::TempDir,
}

impl Fixture {
    async fn start(direct: DirectOptions, enabled: bool) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::new(dir.path().join("home"));
        setup::init(
            &paths,
            &InitOptions {
                hub: Some("https://HUB.Example.Test:443/account".into()),
                workspace: Some(dir.path().join("ws").to_string_lossy().into_owned()),
                name: Some("direct-test".into()),
                force: false,
            },
        )
        .await
        .unwrap();
        if enabled {
            config::set_value_blocking(&paths, "direct.enabled", "true").await.unwrap();
        }
        Identity::load(&paths).unwrap().set_device(Some(NODE), Some("test-token")).unwrap();
        let daemon = Daemon::start(
            paths.clone(),
            DaemonOptions {
                adapters: Some(vec![]),
                login_shell: Some(false),
                hub: false,
                direct,
                update_check: anycon_daemon::update::UpdateCheckOptions::off(),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        let (tx, hub) = mpsc::unbounded_channel();
        daemon.ctx.outbox.attach(NODE, tx);
        Self { daemon, paths, hub, _dir: dir }
    }

    async fn ephemeral() -> Self {
        Self::start(DirectOptions { ports: vec![0], ..Default::default() }, false).await
    }

    async fn add(&self, id: &str, kind: DeviceKind) -> Keypair {
        let key = Keypair::generate();
        self.daemon
            .ctx
            .peers
            .add_test_peer(PeerRow {
                device_id: id.into(),
                pubkey: key.public,
                name: format!("{kind:?} device"),
                kind,
                paired_at_ms: 1,
                last_seen_ms: None,
            })
            .await;
        key
    }

    async fn local<T: DeserializeOwned>(&self, method: &str, params: Value) -> Result<T, RpcError> {
        timeout(WAIT, async {
            let mut socket = BufReader::new(anycon_daemon::local::connect(&self.paths.sock()).await.unwrap());
            let mut line = RpcMessage::request(1, method, params).encode();
            line.push(b'\n');
            socket.write_all(&line).await.unwrap();
            loop {
                line.clear();
                assert_ne!(socket.read_until(b'\n', &mut line).await.unwrap(), 0);
                if let RpcMessage::Response(response) = RpcMessage::decode(&line).unwrap() {
                    return match response.error {
                        Some(error) => Err(error),
                        None => Ok(serde_json::from_value(response.result.unwrap()).unwrap()),
                    };
                }
            }
        })
        .await
        .expect("local RPC timed out")
    }

    async fn open(&self) -> NodeDirectOpenResult {
        self.local(methods::NODE_DIRECT_OPEN, json!({})).await.unwrap()
    }

    async fn info(&self) -> NodeInfo {
        self.local(methods::NODE_INFO, json!({})).await.unwrap()
    }

    async fn direct(&self, port: u16, id: &str, key: &Keypair) -> DirectPeer {
        self.direct_with_origin(port, id, key, ORIGIN).await
    }

    async fn direct_with_origin(&self, port: u16, id: &str, key: &Keypair, origin: &str) -> DirectPeer {
        let mut ws = connect(port, DIRECT_PATH, &format!("127.0.0.1:{port}"), origin).await.unwrap();
        let mut ik = self.initiator(key);
        send_env(&mut ws, id, NODE, Kind::Handshake, 1, ik.write(&[]).unwrap()).await;
        let env = next_env(&mut ws).await;
        assert_eq!((env.kind, env.from.as_str(), env.to.as_str()), (Kind::Handshake, NODE, id));
        ik.read(&env.body).unwrap();
        DirectPeer {
            ws,
            id: id.into(),
            transport: ik.into_transport().unwrap(),
            seq: 1,
            received_seq: env.seq,
            reassembly: frame::Reassembler::new(),
            notes: Vec::new(),
            notifies: Vec::new(),
        }
    }

    fn initiator(&self, key: &Keypair) -> Handshake {
        Handshake::reconnect(Role::Initiator, key, Some(&self.daemon.ctx.identity.public())).unwrap()
    }

    async fn hub_handshake(&mut self, id: &str, key: &Keypair) -> Transport {
        let mut ik = self.initiator(key);
        self.daemon.ctx.peers.on_handshake(id, &ik.write(&[]).unwrap(), &self.daemon.rpc).await;
        let env = timeout(WAIT, async {
            loop {
                let bytes = self.hub.recv().await.unwrap();
                self.daemon.ctx.outbox.wire_done(bytes.len());
                let env = Envelope::decode(&bytes).unwrap();
                if env.to == id && env.kind == Kind::Handshake {
                    break env;
                }
            }
        })
        .await
        .expect("no hub IK response");
        ik.read(&env.body).unwrap();
        ik.into_transport().unwrap()
    }

    fn hub_pending(&mut self) -> Vec<Envelope> {
        std::iter::from_fn(|| self.hub.try_recv().ok())
            .map(|bytes| {
                self.daemon.ctx.outbox.wire_done(bytes.len());
                Envelope::decode(&bytes).unwrap()
            })
            .collect()
    }

    fn hub_revokes(&mut self) -> Vec<String> {
        self.hub_pending()
            .into_iter()
            .filter_map(|env| match env.control_body() {
                Ok(Control::Revoke { device }) => Some(device),
                _ => None,
            })
            .collect()
    }

    fn observe(&self, id: &str, kind: DeviceKind) -> mpsc::UnboundedReceiver<RpcNotification> {
        let (tx, rx) = mpsc::unbounded_channel();
        self.daemon.ctx.clients.register(
            Caller { device_id: id.into(), device_name: id.into(), kind, local: false },
            Box::new(ChanSink(tx)),
        );
        rx
    }

    async fn shutdown(self) {
        self.daemon.shutdown().await;
    }
}

fn upgrade_request(port: u16, path: &str, host: &str, origin: &str) -> Request {
    let mut request = format!("ws://127.0.0.1:{port}{path}").into_client_request().unwrap();
    request.headers_mut().insert("Host", host.parse().unwrap());
    request.headers_mut().insert("Origin", origin.parse().unwrap());
    request
}

async fn connect(port: u16, path: &str, host: &str, origin: &str) -> Result<Ws, WsError> {
    timeout(WAIT, connect_async(upgrade_request(port, path, host, origin)))
        .await
        .expect("WebSocket upgrade timed out")
        .map(|(ws, _)| ws)
}

async fn connect_ok(port: u16) -> Ws {
    connect(port, DIRECT_PATH, &format!("127.0.0.1:{port}"), ORIGIN).await.unwrap()
}

async fn send_env(ws: &mut Ws, from: &str, to: &str, kind: Kind, seq: u64, body: Vec<u8>) {
    let bytes = Envelope::new(from, to, kind, seq, body).encode().unwrap();
    ws.send(Message::Binary(bytes.into())).await.unwrap();
}

async fn next_env(ws: &mut Ws) -> Envelope {
    timeout(WAIT, async {
        loop {
            match ws.next().await.expect("WebSocket closed unexpectedly").unwrap() {
                Message::Binary(bytes) => break Envelope::decode(&bytes).unwrap(),
                Message::Ping(_) | Message::Pong(_) => {}
                msg => panic!("expected an envelope, got {msg:?}"),
            }
        }
    })
    .await
    .expect("no WebSocket envelope")
}

async fn expect_close(ws: &mut WebSocketStream<impl AsyncReadExt + AsyncWriteExt + Unpin>, code: u16) {
    timeout(WAIT, async {
        loop {
            match ws.next().await.expect("no close frame").unwrap() {
                Message::Close(Some(close)) => {
                    assert_eq!(u16::from(close.code), code);
                    return;
                }
                Message::Ping(_) | Message::Pong(_) => {}
                msg => panic!("expected close {code}, got {msg:?}"),
            }
        }
    })
    .await
    .expect("no WebSocket close");
}

async fn reply_to_close(ws: &mut WebSocketStream<impl AsyncReadExt + AsyncWriteExt + Unpin>) {
    timeout(WAIT, async {
        // 客户端收到 Close 时，tungstenite 会排队回应。
        ws.flush().await.unwrap();
        assert!(ws.next().await.is_none(), "TCP must close after both Close frames");
    })
    .await
    .expect("close handshake did not finish");
}

async fn expect_tcp_close(tcp: &mut TcpStream) {
    use std::io::ErrorKind;
    let mut data = [0];
    match tcp.read(&mut data).await {
        Ok(0) => {}
        Err(e) if matches!(e.kind(), ErrorKind::ConnectionReset | ErrorKind::ConnectionAborted) => {}
        result => panic!("expected TCP close with no HTTP response, got {result:?}"),
    }
}

struct DirectPeer {
    ws: Ws,
    id: String,
    transport: Transport,
    seq: u64,
    received_seq: u64,
    reassembly: frame::Reassembler,
    notes: Vec<RpcNotification>,
    notifies: Vec<NotifyBody>,
}

impl DirectPeer {
    async fn next(&mut self) -> Option<RpcMessage> {
        let env = next_env(&mut self.ws).await;
        assert_eq!((env.from.as_str(), env.to.as_str()), (NODE, self.id.as_str()));
        assert!(env.seq > self.received_seq);
        self.received_seq = env.seq;
        match env.kind {
            Kind::Notify => self.notifies.push(rmp_serde::from_slice(&env.body).unwrap()),
            Kind::Data => {
                if let Some(ct) = self.reassembly.push(frame::decode(&env.body).unwrap()).unwrap() {
                    return Some(RpcMessage::decode(&self.transport.open(&ct).unwrap()).unwrap());
                }
            }
            other => panic!("unexpected envelope kind {other:?}"),
        }
        None
    }

    async fn request(&mut self, method: &str, params: Value) -> RpcId {
        let id = self.seq + 1;
        let req = RpcMessage::request(id, method, params);
        let ct = self.transport.seal(&req.encode(), None).unwrap();
        for body in frame::encode(&ct, id as u32) {
            self.seq += 1;
            send_env(&mut self.ws, &self.id, NODE, Kind::Data, self.seq, body).await;
        }
        RpcId::Num(id)
    }

    async fn call<T: DeserializeOwned>(&mut self, method: &str, params: Value) -> T {
        let id = self.request(method, params).await;
        let response = self.response(&id).await;
        assert!(response.error.is_none(), "{:?}", response.error);
        serde_json::from_value(response.result.unwrap()).unwrap()
    }

    async fn response(&mut self, id: &RpcId) -> RpcResponse {
        loop {
            match self.next().await {
                Some(RpcMessage::Notification(n)) => self.notes.push(n),
                Some(RpcMessage::Response(r)) => {
                    assert_eq!(&r.id, id);
                    return r;
                }
                Some(other) => panic!("unexpected {other:?}"),
                None => {}
            }
        }
    }

    async fn notify(&mut self, category: NotifyCategory) {
        while !self.notifies.iter().any(|body| body.category == category) {
            if let Some(RpcMessage::Notification(n)) = self.next().await {
                self.notes.push(n);
            }
        }
    }
}

async fn security(rx: &mut mpsc::UnboundedReceiver<RpcNotification>) -> NodeSecurityEvent {
    timeout(WAIT, async {
        loop {
            let note = rx.recv().await.unwrap();
            if note.method == methods::NODE_SECURITY_EVENT {
                break serde_json::from_value(note.params).unwrap();
            }
        }
    })
    .await
    .expect("no node.security_event")
}

fn assert_no_security(rx: &mut mpsc::UnboundedReceiver<RpcNotification>) {
    while let Ok(note) = rx.try_recv() {
        assert_ne!(note.method, methods::NODE_SECURITY_EVENT, "{note:?}");
    }
}

#[tokio::test]
async fn trial_promotes_on_ik_and_can_be_closed_from_the_direct_rpc() {
    let mut f = Fixture::ephemeral().await;
    let alice = f.add(ALICE, DeviceKind::Web).await;
    f.add(BOB, DeviceKind::Web).await;
    f.add(TWIN, DeviceKind::Twin).await;
    let mut bob = f.observe(BOB, DeviceKind::Web);
    let mut twin = f.observe(TWIN, DeviceKind::Twin);
    let path = f.paths.config_toml();
    let original = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, format!("{original}\n[direct]\nenabled  =  false # keep this comment\n")).unwrap();

    let opened = f.open().await;
    assert!(opened.expires_at_ms.is_some());
    assert_eq!(opened, f.open().await);
    let info = f.info().await;
    assert!(info.capabilities.direct);
    assert_eq!(info.direct, None);
    assert_no_security(&mut bob);

    let mut peer = f.direct(opened.port, ALICE, &alice).await;
    let info: NodeInfo = peer.call(methods::NODE_INFO, json!({})).await;
    assert!(info.capabilities.direct);
    assert_eq!(info.direct, Some(NodeDirect { port: opened.port }));
    assert!(Config::load(&f.paths).unwrap().direct.enabled);
    assert!(std::fs::read_to_string(&path).unwrap().contains("enabled  =  true # keep this comment"));
    assert_eq!(f.open().await.expires_at_ms, None);
    let event = security(&mut bob).await;
    assert_eq!((event.kind, event.by_device.as_deref()), (SecurityEventKind::DirectEnabled, Some(ALICE)));
    assert_ne!(event.ts_ms, 0);
    assert!(event.device_id.is_none());
    assert_no_security(&mut twin);
    peer.notify(NotifyCategory::Security).await;
    assert!(peer.notes.iter().any(|n| n.method == methods::NODE_SECURITY_EVENT));
    let notify_targets: Vec<_> = f.hub_pending().into_iter().filter(|e| e.kind == Kind::Notify).map(|e| e.to).collect();
    assert_eq!(notify_targets, vec![BOB]);

    let _: Empty = f.local(methods::NODE_DIRECT_CLOSE, json!({"trial_only": true})).await.unwrap();
    assert!(Config::load(&f.paths).unwrap().direct.enabled);
    assert_no_security(&mut bob);
    let _: Empty = peer.call(methods::NODE_DIRECT_CLOSE, json!({})).await;
    expect_close(&mut peer.ws, close_code::DIRECT_DISABLED).await;
    assert!(TcpStream::connect((Ipv4Addr::LOCALHOST, opened.port)).await.is_err());
    assert!(!Config::load(&f.paths).unwrap().direct.enabled);
    assert_eq!(f.info().await.direct, None);
    let event = security(&mut bob).await;
    assert_eq!((event.kind, event.by_device.as_deref()), (SecurityEventKind::DirectDisabled, Some(ALICE)));

    let _: Value = f.local("local.config_reload", json!({})).await.unwrap();
    let _: Empty = f.local(methods::NODE_DIRECT_CLOSE, json!({})).await.unwrap();
    assert_no_security(&mut bob);
    assert_no_security(&mut twin);

    let audit = f.daemon.ctx.audit.query(None, None, 50).await;
    let direct: Vec<_> = audit.iter().filter(|entry| entry.action.starts_with("direct.")).collect();
    assert_eq!(direct.len(), 3, "{direct:?}");
    for (action, by, detail) in [
        ("direct.open", "local", json!({ "port": opened.port })),
        ("direct.enable", ALICE, json!({})),
        ("direct.close", ALICE, json!({ "trial": false })),
    ] {
        let row = direct.iter().find(|row| row.action == action).unwrap();
        assert_eq!((row.device_id.as_str(), &row.detail), (by, &detail));
    }
    f.shutdown().await;
}

#[tokio::test]
async fn listener_tries_the_next_port_and_reports_exhaustion() {
    let first = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let occupied = first.local_addr().unwrap().port();
    let f = Fixture::start(DirectOptions { ports: vec![occupied, 0], ..Default::default() }, false).await;
    assert_ne!(f.open().await.port, occupied);
    f.shutdown().await;

    let second = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let next = second.local_addr().unwrap().port();
    let f = Fixture::start(DirectOptions { ports: vec![occupied, next], ..Default::default() }, true).await;
    assert!(f.info().await.direct.is_none());
    let err = f.local::<Value>(methods::NODE_DIRECT_OPEN, json!({})).await.unwrap_err();
    assert_eq!(err.stable_code(), Some(ErrorCode::Busy));
    assert_eq!(err.data.unwrap().reason.as_deref(), Some("ports_in_use"));
    f.shutdown().await;
}

#[tokio::test]
async fn rebinding_enabled_listener_does_not_repeat_security_event() {
    for reload in [false, true] {
        let busy = Arc::new(AtomicBool::new(true));
        let f = Fixture::start(
            DirectOptions { ports: vec![0], simulate_ports_in_use: Some(busy.clone()), ..Default::default() },
            false,
        )
        .await;
        f.add(BOB, DeviceKind::Web).await;
        let mut bob = f.observe(BOB, DeviceKind::Web);
        config::set_value_blocking(&f.paths, "direct.enabled", "true").await.unwrap();
        let _: Value = f.local("local.config_reload", json!({})).await.unwrap();
        assert_eq!(f.info().await.direct, None);
        let event = security(&mut bob).await;
        assert_eq!((event.kind, event.by_device.as_deref()), (SecurityEventKind::DirectEnabled, Some("local")));

        busy.store(false, Ordering::Relaxed);
        if reload {
            let _: Value = f.local("local.config_reload", json!({})).await.unwrap();
        } else {
            let opened = f.open().await;
            assert_eq!(opened.expires_at_ms, None);
            assert_eq!(f.info().await.direct, Some(NodeDirect { port: opened.port }));
        }
        let _ws = connect_ok(f.info().await.direct.unwrap().port).await;
        assert_no_security(&mut bob);
        f.shutdown().await;
    }
}

#[tokio::test]
async fn closing_enabled_listener_with_no_available_port_persists_and_notifies() {
    let occupied = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let port = occupied.local_addr().unwrap().port();
    let f = Fixture::start(DirectOptions { ports: vec![port], ..Default::default() }, true).await;
    f.add(BOB, DeviceKind::Web).await;
    let mut bob = f.observe(BOB, DeviceKind::Web);
    assert_eq!(f.info().await.direct, None);
    let _: Empty = f.local(methods::NODE_DIRECT_CLOSE, json!({"trial_only": true})).await.unwrap();
    assert!(Config::load(&f.paths).unwrap().direct.enabled);
    assert_no_security(&mut bob);

    let _: Empty = f.local(methods::NODE_DIRECT_CLOSE, json!({})).await.unwrap();
    assert!(!Config::load(&f.paths).unwrap().direct.enabled);
    let event = security(&mut bob).await;
    assert_eq!((event.kind, event.by_device.as_deref()), (SecurityEventKind::DirectDisabled, Some("local")));
    let rows = f.daemon.ctx.audit.query(None, None, 50).await;
    let closed: Vec<_> = rows.iter().filter(|row| row.action == "direct.close").collect();
    assert_eq!(closed.len(), 1);
    assert_eq!((closed[0].device_id.as_str(), &closed[0].detail), ("local", &json!({ "trial": false })));
    drop(occupied);
    let _: Value = f.local("local.config_reload", json!({})).await.unwrap();
    assert_eq!(f.info().await.direct, None);
    assert_no_security(&mut bob);
    f.shutdown().await;
}

#[tokio::test]
async fn upgrade_and_ik_refusals_do_not_send_data() {
    let f = Fixture::ephemeral().await;
    let alice = f.add(ALICE, DeviceKind::Web).await;
    let bob = f.add(BOB, DeviceKind::Web).await;
    let twin = f.add(TWIN, DeviceKind::Twin).await;
    let port = f.open().await.port;
    let host = format!("127.0.0.1:{port}");
    for (path, host, origin) in [
        ("/wrong", host.as_str(), ORIGIN),
        (DIRECT_PATH, "rebinding.example.test", ORIGIN),
        (DIRECT_PATH, host.as_str(), "https://other.example.test"),
    ] {
        let WsError::Http(response) = connect(port, path, host, origin).await.unwrap_err() else {
            panic!("expected an HTTP refusal")
        };
        assert_eq!(response.status(), 403);
        assert!(response.body().as_ref().is_none_or(Vec::is_empty));
    }
    for (from, to, kind, key) in [
        ("unpaired", NODE, Kind::Handshake, &alice),
        (ALICE, NODE, Kind::Handshake, &bob),
        (TWIN, NODE, Kind::Handshake, &twin),
        (ALICE, BOB, Kind::Handshake, &alice),
        (ALICE, NODE, Kind::Control, &alice),
    ] {
        let mut ws = connect_ok(port).await;
        send_env(&mut ws, from, to, kind, 1, f.initiator(key).write(&[]).unwrap()).await;
        expect_close(&mut ws, 1008).await;
        reply_to_close(&mut ws).await;
    }
    let mut ws = connect_ok(port).await;
    let mut bytes = Envelope::new(ALICE, NODE, Kind::Handshake, 1, vec![]).encode().unwrap();
    let kind = bytes.windows(b"handshake".len()).position(|bytes| bytes == b"handshake").unwrap();
    bytes[kind..kind + b"handshake".len()].copy_from_slice(b"unhandled");
    ws.send(Message::Binary(bytes.into())).await.unwrap();
    expect_close(&mut ws, 1008).await;
    reply_to_close(&mut ws).await;
    let mut ws = connect_ok(port).await;
    ws.send(Message::Binary(vec![0; 256 * 1024 + 1].into())).await.unwrap();
    expect_close(&mut ws, 1009).await;
    reply_to_close(&mut ws).await;
    drop(ws);

    // Twin 仍可经 hub 读节点信息，但不能打开、关闭或得到监听端口。
    let _peer = f.direct(port, ALICE, &alice).await;
    let (tx, _rx) = mpsc::unbounded_channel();
    let caller = Caller { device_id: TWIN.into(), device_name: "twin".into(), kind: DeviceKind::Twin, local: false };
    let client = f.daemon.ctx.clients.register(caller, Box::new(ChanSink(tx)));
    for method in [methods::NODE_DIRECT_OPEN, methods::NODE_DIRECT_CLOSE, methods::NODE_INFO] {
        let req = RpcRequest { jsonrpc: "2.0".into(), id: RpcId::Num(1), method: method.into(), params: json!({}) };
        let RpcMessage::Response(response) = f.daemon.rpc.handle_request(&client, req).await else {
            panic!("expected RPC response")
        };
        if method == methods::NODE_INFO {
            let info: NodeInfo = serde_json::from_value(response.result.unwrap()).unwrap();
            assert!(info.capabilities.direct);
            assert_eq!(info.direct, None);
        } else {
            assert_eq!(response.error.unwrap().stable_code(), Some(ErrorCode::Forbidden));
        }
    }
    f.shutdown().await;
}

#[tokio::test]
async fn refusal_drains_queued_data_and_waits_for_the_clients_close() {
    let f = Fixture::ephemeral().await;
    let mut ws = connect_ok(f.open().await.port).await;
    // 在服务端发 Close 前送两帧。Windows 在 TCP 还有未读数据时关闭 socket
    // 可能发 RST，客户端会连 Close 码一起丢掉。
    ws.feed(Message::Binary(vec![0xc1].into())).await.unwrap();
    ws.send(Message::Binary(vec![0; 16 * 1024].into())).await.unwrap();
    expect_close(&mut ws, 1008).await;

    // 直接看 TCP，避免驱动 WebSocket 把它排队的 Close 回应发出去。
    let MaybeTlsStream::Plain(tcp) = ws.get_mut() else { panic!("expected loopback TCP") };
    let mut byte = [0];
    let premature = timeout(Duration::from_millis(100), tcp.peek(&mut byte)).await;
    assert!(premature.is_err(), "TCP ended or sent more frames before the Close reply: {premature:?}");
    reply_to_close(&mut ws).await;
    f.shutdown().await;
}

#[tokio::test]
async fn a_ping_before_authentication_gets_only_a_close() {
    let f = Fixture::ephemeral().await;
    let mut ws = connect_ok(f.open().await.port).await;
    ws.send(Message::Ping(vec![1].into())).await.unwrap();
    let message = timeout(WAIT, ws.next()).await.unwrap().unwrap().unwrap();
    let Message::Close(Some(close)) = message else { panic!("expected only Close, got {message:?}") };
    assert_eq!(u16::from(close.code), 1008);
    reply_to_close(&mut ws).await;
    drop(ws);
    f.shutdown().await;
}

#[tokio::test]
async fn accept_limits_idle_tcp_connections_and_uses_one_handshake_deadline() {
    let handshake_timeout = Duration::from_secs(4);
    let f = Fixture::start(DirectOptions { ports: vec![0], handshake_timeout, ..Default::default() }, true).await;
    let alice = f.add(ALICE, DeviceKind::Web).await;
    let port = f.open().await.port;
    let addr = (Ipv4Addr::LOCALHOST, port);
    let mut pending = Vec::new();
    for _ in 0..DIRECT_MAX_PENDING_HANDSHAKES {
        pending.push(TcpStream::connect(addr).await.unwrap());
    }
    let mut extra = TcpStream::connect(addr).await.unwrap();
    timeout(Duration::from_secs(1), expect_tcp_close(&mut extra)).await.expect("extra TCP connection was accepted");

    // 在同一批连接里留一条空 TCP，另一条到期限过半才请求升级。
    tokio::time::pause();
    tokio::time::advance(handshake_timeout / 2).await;
    tokio::time::resume();
    let request = upgrade_request(port, DIRECT_PATH, &format!("127.0.0.1:{port}"), ORIGIN);
    let (mut ws, _) = timeout(WAIT, client_async(request, pending.pop().unwrap())).await.unwrap().unwrap();
    tokio::time::pause();
    tokio::time::advance(handshake_timeout / 2).await;
    tokio::time::resume();
    timeout(Duration::from_secs(1), async {
        for mut tcp in pending {
            expect_tcp_close(&mut tcp).await;
        }
        expect_close(&mut ws, 1008).await;
    })
    .await
    .expect("TCP upgrade and Noise must use the original deadline");
    reply_to_close(&mut ws).await;
    let mut peer = f.direct(port, ALICE, &alice).await;
    let _: NodeInfo = peer.call(methods::NODE_INFO, json!({})).await;
    f.shutdown().await;
}

#[tokio::test]
async fn handshake_timeout_and_trial_expiry_leave_config_untouched() {
    let f = Fixture::start(
        DirectOptions {
            ports: vec![0],
            trial_window: Duration::from_secs(2),
            handshake_timeout: Duration::from_millis(300),
            ..Default::default()
        },
        false,
    )
    .await;
    let config_before = std::fs::read(f.paths.config_toml()).unwrap();
    let port = f.open().await.port;
    let mut ws = connect_ok(port).await;
    expect_close(&mut ws, 1008).await;
    assert!(eventually(WAIT, || async { TcpStream::connect((Ipv4Addr::LOCALHOST, port)).await.is_err() }).await);
    assert_eq!(std::fs::read(f.paths.config_toml()).unwrap(), config_before);
    let _: Empty = f.local(methods::NODE_DIRECT_CLOSE, json!({"trial_only": true})).await.unwrap();
    f.open().await;
    let _: Empty = f.local(methods::NODE_DIRECT_CLOSE, json!({"trial_only": true})).await.unwrap();
    assert_eq!(std::fs::read(f.paths.config_toml()).unwrap(), config_before);
    let rows = f.daemon.ctx.audit.query(None, None, 50).await;
    let closed: Vec<_> = rows.iter().filter(|row| row.action == "direct.close").collect();
    assert_eq!(closed.len(), 2);
    assert!(closed.iter().any(|row| row.device_id == "daemon"));
    assert!(closed.iter().any(|row| row.device_id == "local"));
    assert!(closed.iter().all(|row| row.detail == json!({ "trial": true })));
    f.shutdown().await;
}

#[tokio::test]
async fn replacing_sessions_and_revoking_close_the_right_connection() {
    let mut f = Fixture::ephemeral().await;
    let alice = f.add(ALICE, DeviceKind::Web).await;
    let _hub = f.hub_handshake(ALICE, &alice).await;
    let port = f.open().await.port;
    let mut first = f.direct(port, ALICE, &alice).await;
    let info: NodeInfo = first.call(methods::NODE_INFO, json!({})).await;
    assert_eq!(info.direct.unwrap().port, port);
    let mut second = f.direct(port, ALICE, &alice).await;
    expect_close(&mut first.ws, close_code::SUPERSEDED).await;

    // 处理到已收到的握手帧时，hub 可能已经断开，回复发不出去。
    f.daemon.ctx.outbox.detach();
    let hello = f.initiator(&alice).write(&[]).unwrap();
    f.daemon.ctx.peers.on_handshake(ALICE, &hello, &f.daemon.rpc).await;
    let _: NodeInfo = second.call(methods::NODE_INFO, json!({})).await;
    let (tx, rx) = mpsc::unbounded_channel();
    f.daemon.ctx.outbox.attach(NODE, tx);
    f.hub = rx;

    let _hub = f.hub_handshake(ALICE, &alice).await;
    expect_close(&mut second.ws, close_code::SUPERSEDED).await;
    let mut third = f.direct(port, ALICE, &alice).await;
    let _: Empty = f.local(methods::NODE_REVOKE_DEVICE, json!({"device_id": ALICE})).await.unwrap();
    expect_close(&mut third.ws, close_code::REVOKED).await;
    assert!(f
        .hub_pending()
        .into_iter()
        .any(|e| matches!(e.control_body(), Ok(Control::Revoke { device }) if device == ALICE)));
    let mut refused = connect_ok(port).await;
    send_env(&mut refused, ALICE, NODE, Kind::Handshake, 1, f.initiator(&alice).write(&[]).unwrap()).await;
    expect_close(&mut refused, 1008).await;
    f.shutdown().await;
}

#[tokio::test]
async fn hub_handshake_clears_late_reset_placeholders_from_direct_session() {
    let mut f = Fixture::ephemeral().await;
    let alice = f.add(ALICE, DeviceKind::Web).await;
    let _hub = f.hub_handshake(ALICE, &alice).await;
    let outbox = f.daemon.ctx.outbox.clone();
    let old_seq = outbox.send_envelope(ALICE, Kind::Data, frame::reset_body()).unwrap();
    f.hub_pending();
    let port = f.open().await.port;
    let mut peer = f.direct(port, ALICE, &alice).await;
    let _: NodeInfo = peer.call(methods::NODE_INFO, json!({})).await;
    assert_eq!(outbox.peer_of_seq(old_seq), None);

    // 一条旧的退回回执在切到直连之后才到，留下待重发的 RESET。
    outbox.on_rate_limited(60_000);
    f.daemon.ctx.peers.on_backpressure(ALICE, old_seq);
    assert_eq!(outbox.peer_of_seq(old_seq).as_deref(), Some(ALICE));
    assert_eq!(outbox.outstanding(ALICE), 1);
    let mut ik = f.initiator(&alice);
    f.daemon.ctx.peers.on_handshake(ALICE, &ik.write(&[]).unwrap(), &f.daemon.rpc).await;
    let wire: Vec<_> = f
        .hub_pending()
        .into_iter()
        .filter(|env| env.to == ALICE && (env.seq == old_seq || env.kind == Kind::Handshake))
        .collect();
    let [reset, reply] = wire.as_slice() else { panic!("expected RESET and then hub IK reply, got {wire:?}") };
    assert_eq!((reset.kind, reset.seq, reset.body.as_slice()), (Kind::Data, old_seq, frame::reset_body().as_slice()));
    assert_eq!(reply.kind, Kind::Handshake);
    ik.read(&reply.body).unwrap();
    assert_eq!(outbox.peer_of_seq(old_seq), None);
    assert_eq!(outbox.outstanding(ALICE), 0);
    expect_close(&mut peer.ws, close_code::SUPERSEDED).await;
    f.shutdown().await;
}

#[tokio::test]
async fn direct_self_revoke_sends_response_before_close_even_with_slow_audit() {
    let mut f = Fixture::start(DirectOptions { ports: vec![0], ..Default::default() }, true).await;
    let alice = f.add(ALICE, DeviceKind::Web).await;
    let port = f.info().await.direct.unwrap().port;
    let mut peer = f.direct(port, ALICE, &alice).await;
    let (waiting, release) = f.daemon.ctx.audit.hold_revoke_write();
    let id = peer.request(methods::NODE_REVOKE_DEVICE, json!({ "device_id": ALICE })).await;
    timeout(WAIT, waiting).await.unwrap().unwrap();

    tokio::time::pause();
    tokio::time::sleep(Duration::from_secs(4)).await;
    tokio::time::resume();
    let early = timeout(Duration::from_millis(100), peer.response(&id)).await;
    assert!(early.is_err(), "received revoke response before audit finished: {early:?}");
    assert!(f.hub_revokes().is_empty());

    release.send(()).unwrap();
    let response = peer.response(&id).await;
    assert!(response.error.is_none());
    let _: Empty = serde_json::from_value(response.result.unwrap()).unwrap();
    expect_close(&mut peer.ws, close_code::REVOKED).await;
    assert!(f.hub_revokes().is_empty());
    reply_to_close(&mut peer.ws).await;
    assert_eq!(f.hub_revokes(), [ALICE]);
    let rows = f.daemon.ctx.audit.query(None, Some(ALICE), 10).await;
    let revoke = rows.iter().find(|row| row.action == methods::NODE_REVOKE_DEVICE).unwrap();
    assert_eq!(revoke.detail["hub_notified"], false);
    f.shutdown().await;
}

#[tokio::test]
async fn stalled_direct_self_revoke_closes_after_thirty_seconds_and_queues_hub_revoke() {
    let mut f = Fixture::start(DirectOptions { ports: vec![0], ..Default::default() }, true).await;
    let alice = f.add(ALICE, DeviceKind::Web).await;
    let mut peer = f.direct(f.info().await.direct.unwrap().port, ALICE, &alice).await;
    let (waiting, release) = f.daemon.ctx.audit.hold_revoke_write();
    f.daemon.ctx.outbox.detach();
    let id = peer.request(methods::NODE_REVOKE_DEVICE, json!({ "device_id": ALICE })).await;
    timeout(WAIT, waiting).await.unwrap().unwrap();

    // 等响应时重连 hub，也不能拿到延后的 Revoke。
    let (tx, rx) = mpsc::unbounded_channel();
    f.daemon.ctx.outbox.attach(NODE, tx);
    f.hub = rx;
    f.daemon.ctx.peers.set_online_list(&[]);
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(29)).await;
    tokio::time::resume();
    assert!(timeout(Duration::from_millis(100), peer.response(&id)).await.is_err());
    assert!(f.hub_revokes().is_empty());

    f.daemon.ctx.outbox.detach();
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(1)).await;
    tokio::time::resume();
    timeout(Duration::from_secs(1), expect_close(&mut peer.ws, close_code::REVOKED))
        .await
        .expect("revoke did not close at its response deadline");
    reply_to_close(&mut peer.ws).await;

    let (tx, rx) = mpsc::unbounded_channel();
    f.daemon.ctx.outbox.attach(NODE, tx);
    f.hub = rx;
    assert!(f.hub_revokes().is_empty());
    f.daemon.ctx.peers.set_online_list(&[]);
    assert_eq!(f.hub_revokes(), [ALICE]);
    f.daemon.ctx.peers.set_online_list(&[]);
    assert!(f.hub_revokes().is_empty());
    release.send(()).unwrap();
    f.shutdown().await;
}

#[tokio::test]
async fn hub_presence_and_offline_notifies_follow_the_active_transport() {
    let mut f = Fixture::ephemeral().await;
    let alice = f.add(ALICE, DeviceKind::Web).await;
    f.add(BOB, DeviceKind::Web).await;
    let port = f.open().await.port;
    let mut peer = f.direct(port, ALICE, &alice).await;
    peer.notify(NotifyCategory::Security).await;
    f.hub_pending();
    f.daemon.ctx.peers.set_peer_online(ALICE, false);
    f.daemon.ctx.peers.set_peer_online(ALICE, true);
    f.daemon.ctx.peers.on_undeliverable(ALICE);
    f.daemon.ctx.peers.on_hub_down().await;
    let _: NodeInfo = peer.call(methods::NODE_INFO, json!({})).await;

    f.daemon.ctx.notifier.permission_requested("s1");
    peer.notify(NotifyCategory::PermissionRequested).await;
    let targets: Vec<_> = f.hub_pending().into_iter().filter(|e| e.kind == Kind::Notify).map(|e| e.to).collect();
    assert_eq!(targets, vec![BOB]);

    peer.ws.close(None).await.unwrap();
    assert!(eventually(WAIT, || async { f.daemon.ctx.peers.online_count() == 0 }).await);
    f.daemon.ctx.notifier.permission_requested("s2");
    let mut targets: Vec<_> = f.hub_pending().into_iter().filter(|e| e.kind == Kind::Notify).map(|e| e.to).collect();
    targets.sort();
    assert_eq!(targets, vec![ALICE, BOB]);
    f.shutdown().await;
}

#[tokio::test]
async fn notify_uses_the_hub_while_the_direct_socket_is_closing() {
    let gate = Arc::new(tokio::sync::Barrier::new(2));
    let options = DirectOptions { ports: vec![0], hold_ws_close: Some(gate.clone()), ..Default::default() };
    let mut f = Fixture::start(options, true).await;
    let alice = f.add(ALICE, DeviceKind::Web).await;
    let mut peer = f.direct(f.info().await.direct.unwrap().port, ALICE, &alice).await;

    peer.ws.close(None).await.unwrap();
    timeout(WAIT, gate.wait()).await.expect("daemon did not start closing the direct socket");
    f.daemon.ctx.notifier.permission_requested("after_disconnect");
    let wire = f.hub_pending();
    let notify = wire.iter().find(|env| env.kind == Kind::Notify && env.to == ALICE).expect("notify must use the hub");
    let body: NotifyBody = rmp_serde::from_slice(&notify.body).unwrap();
    assert_eq!(body.category, NotifyCategory::PermissionRequested);
    assert_eq!(body.session_id.as_deref(), Some("after_disconnect"));
    timeout(WAIT, gate.wait()).await.unwrap();
    f.shutdown().await;
}

#[tokio::test]
async fn reload_changes_enabled_and_uses_the_new_hub_origin_for_upgrades() {
    let f = Fixture::ephemeral().await;
    let alice = f.add(ALICE, DeviceKind::Web).await;
    f.add(BOB, DeviceKind::Web).await;
    let mut bob = f.observe(BOB, DeviceKind::Web);
    assert!(config::is_hot_key("direct.enabled"));
    let rejected = f
        .local::<Value>(methods::NODE_SET_CONFIG, json!({"changes": [{"key": "direct.enabled", "value": true}]}))
        .await
        .unwrap_err();
    assert_eq!(rejected.stable_code(), Some(ErrorCode::Forbidden));
    assert_eq!(rejected.data.unwrap().reason.as_deref(), Some("not_editable"));
    config::set_value_blocking(&f.paths, "direct.enabled", "true").await.unwrap();
    assert!(eventually(WAIT, || async { f.info().await.direct.is_some() }).await);
    let port = f.info().await.direct.unwrap().port;
    let event = security(&mut bob).await;
    assert_eq!((event.kind, event.by_device.as_deref()), (SecurityEventKind::DirectEnabled, Some("local")));
    let mut peer = f.direct(port, ALICE, &alice).await;

    let new_origin = "https://new.example.test:8443";
    config::set_value_blocking(&f.paths, "hub.url", &format!("{new_origin}/nested")).await.unwrap();
    let _: Value = f.local("local.config_reload", json!({})).await.unwrap();
    let WsError::Http(denied) = connect(port, DIRECT_PATH, &format!("127.0.0.1:{port}"), ORIGIN).await.unwrap_err()
    else {
        panic!("expected the stale origin to be refused");
    };
    assert_eq!(denied.status(), 403);
    let _: NodeInfo = peer.call(methods::NODE_INFO, json!({})).await;
    let mut new_peer = f.direct_with_origin(port, ALICE, &alice, "HTTPS://NEW.EXAMPLE.TEST:8443").await;
    expect_close(&mut peer.ws, close_code::SUPERSEDED).await;

    config::set_value_blocking(&f.paths, "direct.enabled", "false").await.unwrap();
    loop {
        let Some(RpcMessage::Notification(note)) = new_peer.next().await else { continue };
        if note.method != methods::NODE_SECURITY_EVENT {
            continue;
        }
        let event: NodeSecurityEvent = serde_json::from_value(note.params).unwrap();
        assert_eq!((event.kind, event.by_device.as_deref()), (SecurityEventKind::DirectDisabled, Some("local")));
        break;
    }
    expect_close(&mut new_peer.ws, close_code::DIRECT_DISABLED).await;
    assert!(TcpStream::connect((Ipv4Addr::LOCALHOST, port)).await.is_err());
    assert_eq!(f.info().await.direct, None);
    let event = security(&mut bob).await;
    assert_eq!((event.kind, event.by_device.as_deref()), (SecurityEventKind::DirectDisabled, Some("local")));
    let rows = f.daemon.ctx.audit.query(None, None, 50).await;
    let direct: Vec<_> = rows.iter().filter(|row| row.action.starts_with("direct.")).collect();
    assert_eq!(direct.len(), 1);
    assert_eq!((direct[0].action.as_str(), direct[0].device_id.as_str()), ("direct.enable", "local"));
    f.shutdown().await;
}

#[tokio::test]
async fn failed_promotion_write_keeps_the_listener_enabled_in_memory() {
    let f = Fixture::ephemeral().await;
    let key = f.add(ALICE, DeviceKind::Web).await;
    let port = f.open().await.port;
    let path = f.paths.config_toml();
    let original = std::fs::read(&path).unwrap();
    std::fs::write(&path, "[misconfigured").unwrap();
    let mut p = f.direct(port, ALICE, &key).await;
    let info: NodeInfo = p.call(methods::NODE_INFO, json!({})).await;
    assert_eq!(info.direct, Some(NodeDirect { port }));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "[misconfigured");
    std::fs::write(&path, original).unwrap();
    config::set_value_blocking(&f.paths, "hub.group", "new-group").await.unwrap();
    let _: Value = f.local("local.config_reload", json!({})).await.unwrap();
    assert!(!Config::load(&f.paths).unwrap().direct.enabled);
    assert_eq!(f.info().await.direct, Some(NodeDirect { port }));
    f.shutdown().await;
}

#[tokio::test]
async fn failed_close_write_stays_disabled_until_the_file_switch_is_reset() {
    let f = Fixture::start(DirectOptions { ports: vec![0], ..Default::default() }, true).await;
    let key = f.add(ALICE, DeviceKind::Web).await;
    f.add(BOB, DeviceKind::Web).await;
    let mut bob = f.observe(BOB, DeviceKind::Web);
    let port = f.info().await.direct.unwrap().port;
    let mut peer = f.direct(port, ALICE, &key).await;
    let path = f.paths.config_toml();
    let original = std::fs::read(&path).unwrap();
    std::fs::write(&path, "[misconfigured").unwrap();

    let error = f.local::<Empty>(methods::NODE_DIRECT_CLOSE, json!({})).await.unwrap_err();
    assert_eq!(error.stable_code(), Some(ErrorCode::Internal));
    assert_eq!(error.data.unwrap().reason.as_deref(), Some("config_write_failed"));
    assert_eq!(f.info().await.direct, None);
    assert!(TcpStream::connect((Ipv4Addr::LOCALHOST, port)).await.is_err());
    let event = security(&mut bob).await;
    assert_eq!((event.kind, event.by_device.as_deref()), (SecurityEventKind::DirectDisabled, Some("local")));
    loop {
        let Some(RpcMessage::Notification(note)) = peer.next().await else { continue };
        if note.method == methods::NODE_SECURITY_EVENT {
            let event: NodeSecurityEvent = serde_json::from_value(note.params).unwrap();
            assert_eq!((event.kind, event.by_device.as_deref()), (SecurityEventKind::DirectDisabled, Some("local")));
            break;
        }
    }
    peer.notify(NotifyCategory::Security).await;
    expect_close(&mut peer.ws, close_code::DIRECT_DISABLED).await;
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "[misconfigured");

    // 文件重新可读、其他键改变，仍然保留内存里的关闭状态。
    std::fs::write(&path, original).unwrap();
    config::set_value_blocking(&f.paths, "log.level", "warn").await.unwrap();
    let _: Value = f.local("local.config_reload", json!({})).await.unwrap();
    assert!(Config::load(&f.paths).unwrap().direct.enabled);
    assert_eq!(f.info().await.direct, None);
    assert_no_security(&mut bob);

    config::set_value_blocking(&f.paths, "direct.enabled", "false").await.unwrap();
    let _: Value = f.local("local.config_reload", json!({})).await.unwrap();
    assert_eq!(f.info().await.direct, None);
    assert_no_security(&mut bob);
    config::set_value_blocking(&f.paths, "direct.enabled", "true").await.unwrap();
    let _: Value = f.local("local.config_reload", json!({})).await.unwrap();
    let event = security(&mut bob).await;
    assert_eq!((event.kind, event.by_device.as_deref()), (SecurityEventKind::DirectEnabled, Some("local")));
    let rows = f.daemon.ctx.audit.query(None, Some("local"), 50).await;
    let enabled: Vec<_> = rows.iter().filter(|row| row.action == "direct.enable").collect();
    assert_eq!(enabled.len(), 1);
    assert_eq!(enabled[0].detail, json!({}));
    let port = f.info().await.direct.unwrap().port;
    let mut peer = f.direct(port, ALICE, &key).await;
    let _: NodeInfo = peer.call(methods::NODE_INFO, json!({})).await;
    f.shutdown().await;
}

#[tokio::test]
async fn closing_again_retries_a_failed_config_write_without_repeating_events() {
    let f = Fixture::start(DirectOptions { ports: vec![0], ..Default::default() }, true).await;
    f.add(BOB, DeviceKind::Web).await;
    let mut bob = f.observe(BOB, DeviceKind::Web);
    let path = f.paths.config_toml();
    let original = std::fs::read(&path).unwrap();
    std::fs::write(&path, "[misconfigured").unwrap();

    let error = f.local::<Empty>(methods::NODE_DIRECT_CLOSE, json!({})).await.unwrap_err();
    assert_eq!(error.data.unwrap().reason.as_deref(), Some("config_write_failed"));
    assert_eq!(security(&mut bob).await.kind, SecurityEventKind::DirectDisabled);
    let error = f.local::<Empty>(methods::NODE_DIRECT_CLOSE, json!({})).await.unwrap_err();
    assert_eq!(error.stable_code(), Some(ErrorCode::Internal));
    assert_eq!(error.data.unwrap().reason.as_deref(), Some("config_write_failed"));
    assert_no_security(&mut bob);

    std::fs::write(&path, original).unwrap();
    let _: Empty = f.local(methods::NODE_DIRECT_CLOSE, json!({})).await.unwrap();
    assert!(!Config::load(&f.paths).unwrap().direct.enabled);
    assert_eq!(f.info().await.direct, None);
    assert_no_security(&mut bob);
    let rows = f.daemon.ctx.audit.query(None, Some("local"), 50).await;
    assert_eq!(rows.iter().filter(|row| row.action == "direct.close").count(), 1);
    f.shutdown().await;
}

#[tokio::test]
async fn opening_after_a_failed_close_requires_a_new_trial_handshake() {
    let f = Fixture::start(DirectOptions { ports: vec![0], ..Default::default() }, true).await;
    let alice = f.add(ALICE, DeviceKind::Web).await;
    f.add(BOB, DeviceKind::Web).await;
    let mut observer = f.observe(BOB, DeviceKind::Web);
    let path = f.paths.config_toml();
    let original = std::fs::read(&path).unwrap();
    std::fs::write(&path, "[misconfigured").unwrap();
    let error = f.local::<Empty>(methods::NODE_DIRECT_CLOSE, json!({})).await.unwrap_err();
    assert_eq!(error.data.unwrap().reason.as_deref(), Some("config_write_failed"));
    assert_eq!(security(&mut observer).await.kind, SecurityEventKind::DirectDisabled);
    std::fs::write(&path, original).unwrap();

    let opened = f.open().await;
    assert!(opened.expires_at_ms.is_some());
    assert_eq!(f.info().await.direct, None);
    assert_no_security(&mut observer);
    let _peer = f.direct(opened.port, ALICE, &alice).await;
    let event = security(&mut observer).await;
    assert_eq!((event.kind, event.by_device.as_deref()), (SecurityEventKind::DirectEnabled, Some(ALICE)));
    assert_eq!(f.info().await.direct, Some(NodeDirect { port: opened.port }));
    f.shutdown().await;
}

#[tokio::test]
async fn established_connection_pings_and_closes_after_silence() {
    let f = Fixture::start(DirectOptions { ports: vec![0], ..Default::default() }, true).await;
    let key = f.add(ALICE, DeviceKind::Web).await;
    let port = f.info().await.direct.unwrap().port;
    let mut peer = f.direct(port, ALICE, &key).await;
    let _: NodeInfo = peer.call(methods::NODE_INFO, json!({})).await;

    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(30)).await;
    tokio::time::resume();
    timeout(WAIT, async {
        loop {
            match peer.ws.next().await.unwrap().unwrap() {
                Message::Ping(_) => break,
                Message::Binary(_) => {}
                msg => panic!("expected a ping, got {msg:?}"),
            }
        }
    })
    .await
    .expect("no WebSocket ping");
    // 停止读 WebSocket，客户端自动排队的 pong 不会写给 daemon。
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(46)).await;
    tokio::time::resume();
    assert!(eventually(WAIT, || async { f.daemon.ctx.peers.online_count() == 0 }).await);
    // daemon 启动后的广播（Twin 调度器第一次读完状态发的 `twin.changed`）可能排在第一个 ping 之后才到，
    // 和上面等 ping 时一样跳过数据帧；这条测试只看静默之后的关闭帧。
    timeout(WAIT, async {
        loop {
            match peer.ws.next().await.expect("no close frame").unwrap() {
                Message::Close(Some(close)) => {
                    assert_eq!(u16::from(close.code), 1001);
                    return;
                }
                Message::Ping(_) | Message::Pong(_) | Message::Binary(_) => {}
                msg => panic!("expected close 1001, got {msg:?}"),
            }
        }
    })
    .await
    .expect("no WebSocket close");
    f.shutdown().await;
}

#[tokio::test]
async fn remote_check_scope_can_only_be_tightened_over_a_direct_connection() {
    let f = Fixture::ephemeral().await;
    let phone = f.add(ALICE, DeviceKind::Web).await;
    f.add("mirror-b", DeviceKind::Mirror).await;
    let port = f.open().await.port;
    let mut peer = f.direct(port, ALICE, &phone).await;
    let wider = json!({"requester":"mirror-b","daily_checks":30});
    let id = peer.request(methods::MIRROR_SCOPE_SET, wider).await;
    let data = peer.response(&id).await.error.expect("loosening is rejected").data.unwrap();
    assert_eq!((data.field.as_deref(), data.reason.as_deref()), (Some("daily_checks"), Some("local_only")));
    let scope: Value = peer.call(methods::MIRROR_SCOPE_SET, json!({"requester":"mirror-b","daily_checks":5})).await;
    assert_eq!(scope["daily_checks"], 5);
    f.shutdown().await;
}
