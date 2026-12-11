//! 进程内 hub 和账号配对夹具。

use std::time::Duration;

use anycon_crypto::Keypair;
use anycon_daemon::testutil::{eventually, FakeWeb, TestDaemon};
use anycon_hub::Config as HubConfig;
use anycon_protocol::{methods, NodePairBeginResult};
use serde_json::json;

pub struct TestHub {
    handle: anycon_hub::Handle,
    _dir: tempfile::TempDir,
    http: reqwest::Client,
}

impl TestHub {
    pub async fn start() -> TestHub {
        Self::start_with(|_| {}).await
    }

    pub async fn start_with(tweak: impl FnOnce(&mut HubConfig)) -> TestHub {
        let dir = tempfile::tempdir().unwrap();
        let mut c = HubConfig::new("http://127.0.0.1", dir.path()).unwrap();
        c.listen = "127.0.0.1:0".parse().unwrap();
        tweak(&mut c);
        let handle = anycon_hub::run(c).await.expect("hub starts");
        TestHub { handle, _dir: dir, http: reqwest::Client::new() }
    }

    pub fn url(&self) -> String {
        format!("http://127.0.0.1:{}", self.handle.addr.port())
    }

    pub fn store(&self) -> std::sync::Arc<dyn anycon_hub::store::Store> {
        self.handle.store()
    }

    pub async fn admin_cookie(&self) -> String {
        let token = self.handle.generated_admin_token.clone().unwrap();
        let res = self
            .http
            .post(format!("{}/auth/token", self.url()))
            .header("x-anycon", "1")
            .json(&json!({ "token": token }))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), 204);
        let c = res.headers().get("set-cookie").unwrap().to_str().unwrap().to_string();
        c.split(';').next().unwrap().to_string()
    }
}

/// 给节点建立所属账号，并返回可接收安全事件的已配对设备。
pub async fn account(hub: &TestHub, td: &TestDaemon, timeout: Duration) -> FakeWeb {
    assert!(eventually(timeout, || async { td.ctx.hub_state.get().connected }).await, "node connected to hub");
    let mut local = td.client("setup");
    let begin: NodePairBeginResult = local.call(td, methods::NODE_PAIR_BEGIN, json!({})).await.unwrap();
    let mut web =
        FakeWeb::connect(&hub.url(), None, Some(&hub.admin_cookie().await), "Setup", Keypair::generate()).await;
    web.pair(&begin.code).await;
    assert!(eventually(timeout, || async { td.ctx.identity.device_token().is_some() }).await);
    web
}

/// 只断开通过此入口的 hub 连接。测试可在恢复网络前检查掉线后的行为。
pub struct HubProxy {
    address: std::net::SocketAddr,
    paused: tokio::sync::watch::Sender<bool>,
    listener: tokio::task::JoinHandle<()>,
}

impl HubProxy {
    pub async fn start(hub: &TestHub) -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let upstream = hub.handle.addr;
        let (paused, state) = tokio::sync::watch::channel(false);
        let listener = tokio::spawn(async move {
            let mut connections = tokio::task::JoinSet::new();
            loop {
                tokio::select! {
                    accepted = listener.accept() => {
                        let Ok((mut incoming, _)) = accepted else { return };
                        let mut state = state.clone();
                        if *state.borrow_and_update() { continue; }
                        connections.spawn(async move {
                            tokio::select! {
                                _ = state.changed() => {}
                                _ = async {
                                    if let Ok(mut outgoing) = tokio::net::TcpStream::connect(upstream).await {
                                        let _ = tokio::io::copy_bidirectional(&mut incoming, &mut outgoing).await;
                                    }
                                } => {}
                            }
                        });
                    }
                    _ = connections.join_next(), if !connections.is_empty() => {}
                }
            }
        });
        Self { address, paused, listener }
    }

    pub fn url(&self) -> String {
        format!("http://{}", self.address)
    }

    pub fn pause(&self, paused: bool) {
        self.paused.send_replace(paused);
    }
}

impl Drop for HubProxy {
    fn drop(&mut self) {
        self.listener.abort();
    }
}
