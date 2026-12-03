//! `preview.ports { include_blocked }` 和 `preview.set_port_allowed`（docs/spec/daemon.md § 19.3）。

use std::sync::Arc;
use std::time::Duration;

use anycon_daemon::preview::ports::CommandRunner;
use anycon_daemon::testutil::preview::free_port;
use anycon_daemon::testutil::TestDaemon;
use anycon_protocol::*;
use serde_json::{json, Value};

/// 固定输出的 `lsof` / `ps`：pid 600 / 601 / 602 各监听一个端口。
struct FixedRunner {
    ports: Vec<u16>,
}

#[async_trait::async_trait]
impl CommandRunner for FixedRunner {
    async fn run(&self, program: &str, args: &[String]) -> Result<String, String> {
        match (program, args.iter().any(|a| a == "cwd")) {
            ("lsof", false) => Ok(self
                .ports
                .iter()
                .enumerate()
                .map(|(i, p)| format!("p{}\nc{}\nn127.0.0.1:{p}\n", 600 + i, if i == 0 { "node" } else { "other" }))
                .collect()),
            ("lsof", true) => Ok(String::new()),
            ("ps", _) => Ok("600 1 600 /usr/local/bin/node\n601 1 601 /usr/bin/other\n602 1 602 /usr/bin/hub\n".into()),
            _ => Err(format!("{program} is not installed")),
        }
    }
}

struct Missing;

#[async_trait::async_trait]
impl CommandRunner for Missing {
    async fn run(&self, program: &str, _: &[String]) -> Result<String, String> {
        Err(format!("{program} is not installed"))
    }
}

fn code(e: &RpcError) -> (ErrorCode, Option<String>, Option<String>) {
    let d = e.data.clone().expect("error data");
    (d.code, d.field, d.reason)
}

async fn call(
    td: &TestDaemon,
    phone: &mut anycon_daemon::testutil::TestClient,
    port: u32,
    allowed: bool,
) -> Result<PreviewSetPortAllowedResult, RpcError> {
    phone.call(td, methods::PREVIEW_SET_PORT_ALLOWED, json!({ "port": port, "allowed": allowed })).await
}

fn file(td: &TestDaemon) -> String {
    std::fs::read_to_string(td.paths.config_toml()).unwrap()
}

async fn actions(td: &TestDaemon, action: &str) -> Vec<AuditEntry> {
    td.ctx.audit.query(None, None, 500).await.into_iter().filter(|e| e.action == action).collect()
}

#[tokio::test]
async fn blocked_ports_are_listed_on_request_and_follow_the_allow_list() {
    let hub_port = free_port();
    let hub_url = format!("\"http://127.0.0.1:{hub_port}\"");
    let td = TestDaemon::start_with(&[("hub.url", &hub_url)], false).await;
    let (a, b) = (free_port(), free_port());
    td.ctx.preview.detector().set_runner(Arc::new(FixedRunner { ports: vec![b.max(a), a.min(b), hub_port] }));
    let (lo, hi) = (a.min(b), a.max(b));
    let mut phone = td.hub_client("dev-phone", "Phone");

    // 不带标志：和以前完全一样，没有 `blocked` 字段
    let raw: Value = phone.call(&td, methods::PREVIEW_PORTS, json!({})).await.unwrap();
    assert_eq!(raw, json!({ "ports": [], "detection": "ok" }));
    // 带 session_id 时忽略标志
    let raw: Value = phone
        .call(&td, methods::PREVIEW_PORTS, json!({ "include_blocked": true, "session_id": "nope" }))
        .await
        .unwrap();
    assert!(raw.get("blocked").is_none());

    // 带标志：按端口升序，没有本机 hub 的端口
    let r: PreviewPortsResult =
        phone.call(&td, methods::PREVIEW_PORTS, json!({ "include_blocked": true })).await.unwrap();
    assert!(r.ports.is_empty());
    let blocked = r.blocked.unwrap();
    assert_eq!(blocked.iter().map(|p| p.port).collect::<Vec<_>>(), vec![lo, hi]);
    let node_port = if lo == a.min(b) && hi == b.max(a) { hi } else { lo };
    let first = blocked.iter().find(|p| p.port == node_port).unwrap();
    assert_eq!((first.pid, first.process.as_deref()), (Some(600), Some("node")));

    // 放行其中一个：不再是 blocked，出现在 ports 里（source = config）
    let mut watcher = td.hub_client("dev-watch", "Watcher");
    let res: PreviewSetPortAllowedResult =
        phone.call(&td, methods::PREVIEW_SET_PORT_ALLOWED, json!({ "port": lo, "allowed": true })).await.unwrap();
    assert_eq!(res.allow_ports, vec![lo]);
    td.ctx.preview.detector().invalidate().await;
    let r: PreviewPortsResult =
        phone.call(&td, methods::PREVIEW_PORTS, json!({ "include_blocked": true })).await.unwrap();
    assert_eq!(r.blocked.unwrap().iter().map(|p| p.port).collect::<Vec<_>>(), vec![hi]);
    assert_eq!(r.ports.iter().map(|p| (p.port, p.source)).collect::<Vec<_>>(), vec![(lo, PreviewPortSource::Config)]);
    assert!(watcher
        .wait_notification(Duration::from_secs(5), |n| n.method == methods::NODE_SECURITY_EVENT
            && n.params["kind"] == "settings_changed"
            && n.params["by_device"] == "dev-phone")
        .await
        .is_some());

    // 探测不可用：空数组（不是缺字段）
    td.ctx.preview.detector().set_runner(Arc::new(Missing));
    td.ctx.preview.detector().invalidate().await;
    let raw: Value = phone.call(&td, methods::PREVIEW_PORTS, json!({ "include_blocked": true })).await.unwrap();
    assert_eq!(raw["detection"], "unavailable");
    assert_eq!(raw["blocked"], json!([]));
    td.shutdown().await;
}

#[tokio::test]
async fn set_port_allowed_adds_removes_and_does_nothing_for_no_ops() {
    let td = TestDaemon::start().await;
    std::fs::write(td.paths.config_toml(), format!("# my notes\n{}", file(&td))).unwrap();
    td.ctx.config.reload().unwrap();
    let mut phone = td.hub_client("dev-phone", "Phone");
    assert_eq!(call(&td, &mut phone, 8000, true).await.unwrap().allow_ports, vec![8000]);
    assert_eq!(call(&td, &mut phone, 3000, true).await.unwrap().allow_ports, vec![3000, 8000], "sorted");
    assert_eq!(td.ctx.config.get().preview_allow_ports(), vec![3000, 8000]);
    assert!(file(&td).contains("# my notes"));
    let before = file(&td);
    // 已经在的再加 / 不在的再删：成功，不写，不审计
    assert_eq!(call(&td, &mut phone, 3000, true).await.unwrap().allow_ports, vec![3000, 8000]);
    assert_eq!(call(&td, &mut phone, 9999, false).await.unwrap().allow_ports, vec![3000, 8000]);
    assert_eq!(file(&td), before);
    assert_eq!(actions(&td, "preview.port_allowed").await.len(), 2);
    assert!(actions(&td, "preview.port_disallowed").await.is_empty());
    assert_eq!(call(&td, &mut phone, 3000, false).await.unwrap().allow_ports, vec![8000]);
    let gone = actions(&td, "preview.port_disallowed").await;
    assert_eq!((gone.len(), gone[0].target.as_deref(), &gone[0].detail), (1, Some("3000"), &json!({ "port": 3000 })));
    // 范围
    for bad in [0u32, 65536, 100_000] {
        let e = call(&td, &mut phone, bad, true).await.unwrap_err();
        assert_eq!(code(&e), (ErrorCode::Invalid, Some("port".into()), Some("range".into())), "{bad}");
    }
    assert_eq!(td.ctx.config.get().preview_allow_ports(), vec![8000]);
    td.shutdown().await;
}

#[tokio::test]
async fn the_hub_port_and_the_cap_are_refused() {
    let hub_port = free_port();
    let hub_url = format!("\"http://127.0.0.1:{hub_port}\"");
    let td = TestDaemon::start_with(&[("hub.url", &hub_url)], false).await;
    let mut phone = td.hub_client("dev-phone", "Phone");
    let e = phone
        .call::<Value>(&td, methods::PREVIEW_SET_PORT_ALLOWED, json!({ "port": hub_port, "allowed": true }))
        .await
        .unwrap_err();
    assert_eq!(code(&e), (ErrorCode::Invalid, Some("port".into()), Some("hub_port".into())));
    for port in 10_001..=10_064u32 {
        phone
            .call::<Value>(&td, methods::PREVIEW_SET_PORT_ALLOWED, json!({ "port": port, "allowed": true }))
            .await
            .unwrap();
    }
    let e = phone
        .call::<Value>(&td, methods::PREVIEW_SET_PORT_ALLOWED, json!({ "port": 10_065, "allowed": true }))
        .await
        .unwrap_err();
    assert_eq!(code(&e), (ErrorCode::Invalid, Some("port".into()), Some("too_many".into())));
    // 已在名单里的再加是空操作，不算超；删一个就又能加
    phone
        .call::<Value>(&td, methods::PREVIEW_SET_PORT_ALLOWED, json!({ "port": 10_001, "allowed": true }))
        .await
        .unwrap();
    phone
        .call::<Value>(&td, methods::PREVIEW_SET_PORT_ALLOWED, json!({ "port": 10_001, "allowed": false }))
        .await
        .unwrap();
    let r: PreviewSetPortAllowedResult =
        phone.call(&td, methods::PREVIEW_SET_PORT_ALLOWED, json!({ "port": 10_065, "allowed": true })).await.unwrap();
    assert_eq!(r.allow_ports.len(), 64);
    td.shutdown().await;
}
