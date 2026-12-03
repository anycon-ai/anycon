//! 被 `ANYCON_*` 环境变量覆盖的 `preview.allow_ports` / `judge.backends.<name>`：远程管理一律拒绝（`env_override`）。
//!
//! 单独一个测试文件（= 单独一个进程）：要改进程环境变量，不能和别的测试并行。

use anycon_daemon::testutil::TestDaemon;
use anycon_protocol::*;
use serde_json::{json, Value};

fn reason(e: &RpcError) -> (ErrorCode, Option<String>) {
    let d = e.data.clone().unwrap();
    (d.code, d.reason)
}

#[tokio::test]
async fn environment_overrides_make_the_remote_writes_refuse() {
    std::env::set_var("ANYCON_PREVIEW__ALLOW_PORTS", "[4321]");
    std::env::set_var("ANYCON_JUDGE__BACKENDS__ENVB__KIND", "agent");
    std::env::set_var("ANYCON_JUDGE__BACKENDS__ENVB__AGENT", "fake");
    let td = TestDaemon::start().await;
    let mut phone = td.hub_client("dev-phone", "Phone");
    let before = std::fs::read_to_string(td.paths.config_toml()).unwrap();

    for allowed in [true, false] {
        let e = phone
            .call::<Value>(&td, methods::PREVIEW_SET_PORT_ALLOWED, json!({ "port": 4321, "allowed": allowed }))
            .await
            .unwrap_err();
        assert_eq!(reason(&e), (ErrorCode::Forbidden, Some("env_override".into())));
    }
    for (method, p) in [
        (methods::NODE_SET_JUDGE_BACKEND, json!({ "name": "envb", "kind": "agent", "agent": "fake" })),
        (methods::NODE_DELETE_JUDGE_BACKEND, json!({ "name": "envb" })),
    ] {
        let e = phone.call::<Value>(&td, method, p).await.unwrap_err();
        assert_eq!(reason(&e), (ErrorCode::Forbidden, Some("env_override".into())), "{method}");
    }
    // 别的名字不受影响
    phone
        .call::<JudgeInfo>(
            &td,
            methods::NODE_SET_JUDGE_BACKEND,
            json!({ "name": "other", "kind": "agent", "agent": "fake" }),
        )
        .await
        .unwrap();
    let after = std::fs::read_to_string(td.paths.config_toml()).unwrap();
    assert!(after.contains("other") && !after.contains("envb") && !after.contains("4321"), "{before}\n---\n{after}");
    td.shutdown().await;
}
