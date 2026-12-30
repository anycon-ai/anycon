//! 用真实插件进程和回环 HTTP 验证 GitHub 指令的收件流程。

#![cfg(feature = "plugin")]

use std::net::{SocketAddr, TcpListener};
use std::time::Duration;

use anycon_daemon::{rpc::local_methods, testutil::TestDaemon};
use anycon_protocol::{
    integration::{IntegrationConnection, IntegrationInbox, IntegrationPluginManifest, IntegrationStatus},
    methods, Todo,
};
use ring::hmac;
use serde_json::json;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    process::Command,
    time::{sleep, timeout},
};

const SECRET: &[u8] = b"synthetic-github-test-secret";
const TEST_TIMEOUT: Duration = Duration::from_secs(40);

#[tokio::test]
async fn signed_github_comment_is_reviewed_and_accepted_once() {
    timeout(TEST_TIMEOUT, exercise()).await.expect("platform integration test timed out");
}

async fn exercise() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    drop(listener);
    let listen_setting = format!("\"{addr}\"");
    let mut daemon = TestDaemon::start_with(&[("integration_listen", &listen_setting)], false).await;
    let package = tempfile::tempdir().unwrap();
    let package = package.path().join("github");
    let result = Command::new(env!("CARGO_BIN_EXE_anycon-integration-platforms"))
        .args(["package", "github"])
        .arg(&package)
        .kill_on_drop(true)
        .output()
        .await
        .unwrap();
    assert!(result.status.success());
    let mut node = daemon.local_cli_client();
    let manifest: IntegrationPluginManifest =
        node.call(&daemon, local_methods::INTEGRATION_INSTALL, json!({ "path": package })).await.unwrap();
    assert_eq!(manifest.id, "github");
    let connection: IntegrationConnection = node
        .call(
            &daemon,
            local_methods::INTEGRATION_CONNECTION_PUT,
            json!({
                "plugin_id": "github",
                "label": "Demo",
                "enabled": true,
                "capabilities": ["receive.http"],
                "config": {"repository_id": "12", "allowed_senders": "56"},
                "secrets": {"webhook_secret": std::str::from_utf8(SECRET).unwrap()},
            }),
        )
        .await
        .unwrap();
    let _: serde_json::Value = node
        .call(
            &daemon,
            local_methods::INTEGRATION_RULE_PUT,
            json!({
                "source_connection_id": connection.id,
                "event": "issue_comment.created",
                "action": "inbox",
                "filters": {},
            }),
        )
        .await
        .unwrap();

    loop {
        let status: IntegrationStatus = node.call(&daemon, methods::INTEGRATION_STATUS, json!({})).await.unwrap();
        if status.local_listener_ready {
            break;
        }
        sleep(Duration::from_millis(20)).await;
    }

    let path = connection.callback_path.unwrap();
    let payload = json!({
        "action": "created",
        "repository": {"id":12},
        "sender": {"id":56,"type":"User"},
        "issue": {"number":23},
        "comment": {"id":42,"body":"/todo Review synthetic output","user":{"id":56,"type":"User"}},
    })
    .to_string();
    let wrong = hex::encode(hmac::sign(&hmac::Key::new(hmac::HMAC_SHA256, b"wrong-key"), payload.as_bytes()));
    let right = hex::encode(hmac::sign(&hmac::Key::new(hmac::HMAC_SHA256, SECRET), payload.as_bytes()));
    assert_eq!(post(addr, &path, "97d4149d-da1b-4db6-b62b-23c61cd6718e", &wrong, &payload).await, 401);
    assert_eq!(post(addr, &path, "97d4149d-da1b-4db6-b62b-23c61cd6718e", &right, &payload).await, 200);
    assert_eq!(post(addr, &path, "97d4149d-da1b-4db6-b62b-23c61cd6718e", &right, &payload).await, 200);
    assert_eq!(post(addr, &path, "bff8b561-cf2b-4c76-bead-6f02079f2685", &right, &payload).await, 200);

    let mut browser = daemon.hub_client("paired-test-browser", "Test browser");
    let inbox: IntegrationInbox = browser.call(&daemon, methods::INTEGRATION_INBOX, json!({})).await.unwrap();
    assert_eq!(inbox.items.len(), 1);
    let item = &inbox.items[0];
    assert_eq!(item.text.as_deref(), Some("Review synthetic output"));
    assert_eq!(item.connection_label, "Demo");
    assert_eq!(item.source["repository_id"], "12");
    assert!(item.todo_id.is_none());
    let accept = json!({"id":item.id, "title":"Review synthetic output", "description":"Confirmed by test"});
    let todo: Todo = browser.call(&daemon, methods::INTEGRATION_ACCEPT, &accept).await.unwrap();
    let duplicate: Todo = browser.call(&daemon, methods::INTEGRATION_ACCEPT, &accept).await.unwrap();
    assert_eq!(todo.id, duplicate.id);
    let linked: IntegrationInbox =
        browser.call(&daemon, methods::INTEGRATION_INBOX, json!({"todo_id":todo.id})).await.unwrap();
    assert_eq!(linked.items.len(), 1);
    assert_eq!(linked.items[0].id, item.id);
    assert!(linked.items[0].text.is_none());
    daemon.stop().await;
}

async fn post(addr: SocketAddr, path: &str, id: &str, signature: &str, body: &str) -> u16 {
    let mut stream = TcpStream::connect(addr).await.unwrap();
    let request = format!(
        "POST {path} HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nX-GitHub-Event: issue_comment\r\nX-GitHub-Delivery: {id}\r\nX-Hub-Signature-256: sha256={signature}\r\nConnection: close\r\n\r\n{body}",
        body.len(),
    );
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).await.unwrap();
    response.split_whitespace().nth(1).unwrap().parse().unwrap()
}
