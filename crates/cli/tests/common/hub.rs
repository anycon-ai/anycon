//! 进程内 hub 和测试账号配对。

use std::time::Duration;

use anycon_crypto::Keypair;
use anycon_daemon::testutil::{eventually, FakeWeb, TestDaemon};
use anycon_protocol::{methods, NodePairBeginResult};
use serde_json::json;

pub struct TestHub {
    handle: anycon_hub::Handle,
    _dir: tempfile::TempDir,
}

impl TestHub {
    pub async fn start() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let mut config = anycon_hub::Config::new("http://127.0.0.1", dir.path()).unwrap();
        config.listen = "127.0.0.1:0".parse().unwrap();
        let handle = anycon_hub::run(config).await.expect("hub starts");
        Self { handle, _dir: dir }
    }

    pub fn url(&self) -> String {
        format!("http://127.0.0.1:{}", self.handle.addr.port())
    }

    async fn admin_cookie(&self) -> String {
        let res = reqwest::Client::new()
            .post(format!("{}/auth/token", self.url()))
            .header("x-anycon", "1")
            .json(&json!({ "token": self.handle.generated_admin_token.clone().unwrap() }))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), 204);
        res.headers().get("set-cookie").unwrap().to_str().unwrap().split(';').next().unwrap().to_string()
    }

    pub async fn account(&self, td: &TestDaemon, wait: Duration) -> FakeWeb {
        self.account_with_name(td, wait, "test-node").await
    }

    pub async fn account_with_name(&self, td: &TestDaemon, wait: Duration, name: &str) -> FakeWeb {
        assert!(eventually(wait, || async { td.ctx.hub_state.get().connected }).await);
        let mut local = td.client("setup");
        let begin: NodePairBeginResult = local.call(td, methods::NODE_PAIR_BEGIN, json!({})).await.unwrap();
        let mut web =
            FakeWeb::connect(&self.url(), None, Some(&self.admin_cookie().await), "Setup", Keypair::generate()).await;
        web.pair_named(&begin.code, name).await;
        assert!(eventually(wait, || async { td.ctx.identity.device_token().is_some() }).await);
        web
    }
}
