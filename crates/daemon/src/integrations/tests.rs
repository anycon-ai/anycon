//! 用本地合成平台验证宿主、HTTP 接收、规则、人工收件与回复。

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use anycon_protocol::{methods, *};
use http::{header, HeaderMap, HeaderValue};
use serde_json::json;

use super::{HookError, Integrations};
use crate::config::GatewayConfig;
use crate::integrations::gateway::Gateway;
use crate::rpc::local_methods as local;
use crate::store::Store;
use crate::testutil::TestDaemon;
use crate::util::now_ms;

const MANIFEST: &str = r#"
id = "fixture.test"
version = "1.0.0"
protocol = 1
entry = "fixture"
capabilities = ["receive.http", "receive.poll", "send.text", "reply.text"]
sender_config = "allowed_senders"

[http]
headers = ["x-test-token"]
content_types = ["application/json"]
timeout_ms = 3000

[secrets]
webhook_secret = ["receive.http"]
reply_secret = ["reply.text"]

[source_fields]
room_id = "room_id"

[[fields]]
key = "room_id"
kind = "id"
required = true

[[fields]]
key = "allowed_senders"
kind = "id"
required = true

[[events]]
name = "message.command"
kind = "message"
label = { en = "Message received", zh = "收到消息" }
filters = ["room_id"]
reply = true
"#;

const PLUGIN: &str = r#"#!/bin/sh
echo start >> "$0.starts"
if [ -e "$0.fail-once" ]; then rm "$0.fail-once"; exit 1; fi
n=0
while IFS= read -r line; do
    n=$((n+1))
    case "$line" in
        *plugin.initialize*) result='{"protocol":1,"plugin_id":"fixture.test"}' ;;
        *connection.open*)
            printf '%s\n' "$line" > "$0.open"
            case "$line" in
                *room-without-account*) result='{"account_id":null}' ;;
                *room-Y*outbound-fixture-secret*inbound-fixture-secret*) result='{"account_id":"fixture-other-account"}' ;;
                *outbound-fixture-secret*inbound-fixture-secret*) result='{"account_id":"fixture-account"}' ;;
                *'"secrets":{}'*) result='{"account_id":"fixture-account"}' ;;
                *) exit 2 ;;
            esac ;;
        *webhook.handle*)
            case "$line" in
                *not-in-forwarded-request*) exit 3 ;;
                *x-test-token*synthetic-crash*) exit 6 ;;
                *x-test-token*synthetic-undeclared*) result='{"kind":"events","events":[{"id":"delivery-3","name":"message.unknown","kind":"message","fields":{}}]}' ;;
                *x-test-token*synthetic-ignore*) result='{"kind":"ignore"}' ;;
                *x-test-token*synthetic-secondary*) result='{"kind":"events","events":[{"id":"delivery-2","name":"message.command","kind":"message","fields":{"room_id":"room-X"},"business_key":"message-2","sender":"sender-A","text":"external second","reply_ref":"room-X/message-2"}]}' ;;
                *x-test-token*synthetic*) result='{"kind":"events","events":[{"id":"delivery-1","name":"message.command","kind":"message","fields":{"room_id":"room-X"},"business_key":"message-1","sender":"sender-A","text":"external original","reply_ref":"room-X/message-1"}]}' ;;
                *) result='{"kind":"reject"}' ;;
            esac ;;
        *receive.poll*)
            case "$line" in
                *fresh-cursor*) result='{"events":[],"cursor":"cursor-after-poll"}' ;;
                *) exit 5 ;;
            esac ;;
        *delivery.send*)
            case "$line" in
                *"exit after sending"*)
                    printf '{"jsonrpc":"2.0","id":%s,"result":{"status":"sent"}}\n' "$n"
                    exit 0 ;;
                *"close input after sending"*)
                    exec 0<&-
                    printf '{"jsonrpc":"2.0","id":%s,"result":{"status":"sent"}}\n' "$n"
                    sleep 30
                    exit 0 ;;
                *"outbound-fixture-secret"*|*"inbound-fixture-secret"*|*"external original"*) exit 4 ;;
                *"rate limited"*) result='{"status":"retry","retry_after_ms":25000}' ;;
                *"delivery uncertain"*) result='{"status":"uncertain"}' ;;
                *"sender rejected"*) result='{"status":"unauthorized"}' ;;
                *) result='{"status":"sent"}' ;;
            esac ;;
        *) exit 1 ;;
    esac
    printf '{"jsonrpc":"2.0","id":%s,"result":%s}\n' "$n" "$result"
    if [ -e "$0.exit-after-open" ]; then
        case "$line" in *connection.open*) exit 0 ;; esac
    fi
done
"#;

fn make_package(dir: &Path) {
    std::fs::write(dir.join("plugin.toml"), MANIFEST).unwrap();
    std::fs::write(dir.join("fixture"), PLUGIN).unwrap();
}

pub(super) async fn fixture_host() -> (tempfile::TempDir, Arc<Integrations>) {
    fixture_host_with_gateway(|path| {
        Gateway::new(
            GatewayConfig { receiver_url: "http://127.0.0.1:9001".into(), passthrough: None },
            "http://127.0.0.1:9002",
            path.join("token"),
        )
        .unwrap()
    })
    .await
}

pub(super) async fn fixture_host_with_gateway(
    make_gateway: impl FnOnce(&Path) -> Gateway,
) -> (tempfile::TempDir, Arc<Integrations>) {
    let dir = tempfile::tempdir().unwrap();
    let package = dir.path().join("package");
    std::fs::create_dir(&package).unwrap();
    make_package(&package);
    let store = Store::open(&dir.path().join("test.sqlite")).await.unwrap();
    let gateway = make_gateway(dir.path());
    let i = Integrations::new(store, dir.path(), None, Some(gateway), Default::default());
    i.install(IntegrationInstallParams {
        path: package.to_string_lossy().into_owned(),
        expected_sha256: None,
        expected_manifest_sha256: None,
    })
    .await
    .unwrap();
    (dir, i)
}

pub(super) fn fixture_connection(room: &str) -> IntegrationConnectionPutParams {
    serde_json::from_value(json!({
        "plugin_id":"fixture.test", "label":"Local fixture", "enabled":true,
        "capabilities":["receive.http","send.text","reply.text"],
        "config":{"room_id":room,"allowed_senders":"sender-A"},
        "secrets":{"webhook_secret":"inbound-fixture-secret","reply_secret":"outbound-fixture-secret"}
    }))
    .unwrap()
}

pub(super) fn fixture_headers() -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json"));
    headers.insert("x-test-token", HeaderValue::from_static("synthetic"));
    headers
}

async fn post(i: &Integrations, path: &str, headers: &HeaderMap) -> Result<(), HookError> {
    i.receive(path, headers, b"{}", now_ms(), None).await.map(|_| ())
}

#[tokio::test]
async fn an_executable_plugin_starts_when_the_data_directory_is_relative() {
    // 不改进程的当前目录，所以临时目录直接建在当前目录下。不能用一串 `..` 指向别处：多出来的 `..` 停在根目录，
    // 从插件的工作目录解析也可能正好找到同一个文件。
    let dir = tempfile::Builder::new().prefix(".relative-home-").tempdir_in(".").unwrap();
    let home = Path::new(dir.path().file_name().unwrap());
    assert!(home.is_relative() && home.is_dir());
    let package = std::path::absolute(home.join("package")).unwrap();
    std::fs::create_dir(&package).unwrap();
    make_package(&package);
    let store = Store::open(&dir.path().join("test.sqlite")).await.unwrap();
    let i = Integrations::new(store, home, None, None, Default::default());
    i.install(IntegrationInstallParams {
        path: package.to_string_lossy().into_owned(),
        expected_sha256: None,
        expected_manifest_sha256: None,
    })
    .await
    .unwrap();
    i.put_connection(fixture_connection("room-X")).await.unwrap();
}

#[tokio::test]
async fn reconfiguring_keeps_the_cursor_only_for_the_same_known_account() {
    let (tmp, i) = fixture_host().await;
    let opened = tmp.path().join("integrations/plugins/fixture.test/plugin.open");
    for (room, kept) in [("room-X", Some("saved-cursor")), ("room-without-account", None)] {
        let id = i.put_connection(fixture_connection(room)).await.unwrap().id;
        for enabled in [true, false] {
            sqlx::query("UPDATE integration_connections SET cursor='saved-cursor' WHERE id=?")
                .bind(&id)
                .execute(i.store.pool())
                .await
                .unwrap();
            let mut p = fixture_connection(room);
            p.id = Some(id.clone());
            p.enabled = enabled;
            let _ = std::fs::remove_file(&opened);
            i.put_connection(p).await.unwrap();
            // 暂停状态不启动插件。
            let sent = std::fs::read_to_string(&opened).ok().map(|line| line.contains("saved-cursor"));
            assert_eq!(sent, enabled.then_some(kept.is_some()), "{room}, enabled: {enabled}");
            let cursor = i.connection(&id).await.unwrap().cursor;
            assert_eq!(cursor.as_deref(), kept, "{room}, enabled: {enabled}");
        }
    }
}

#[tokio::test]
async fn verified_inbox_is_idempotent_and_reply_sends_only_confirmed_text() {
    let td = TestDaemon::start().await;
    let package = tempfile::tempdir().unwrap();
    make_package(package.path());
    let mut local = td.local_cli_client();
    let mut remote = td.hub_client("integration-reader", "reader");
    let mut mcp = td.local_mcp_client();
    let install = json!({ "path": package.path() });
    assert_eq!(
        local
            .call::<IntegrationPluginManifest>(
                &td,
                local::INTEGRATION_INSTALL,
                json!({
                    "path": package.path(), "expected_sha256":"wrong"
                })
            )
            .await
            .unwrap_err()
            .stable_code(),
        Some(ErrorCode::Invalid)
    );
    for client in [&mut remote, &mut mcp] {
        let error =
            client.call::<IntegrationStatus>(&td, local::INTEGRATION_INSTALL, install.clone()).await.err().unwrap();
        assert_eq!(error.stable_code(), Some(ErrorCode::Forbidden));
    }
    let _: IntegrationPluginManifest = local.call(&td, local::INTEGRATION_INSTALL, install).await.unwrap();
    let connection: IntegrationConnection = local
        .call(
            &td,
            local::INTEGRATION_CONNECTION_PUT,
            json!({
                "plugin_id":"fixture.test", "label":"Local fixture", "enabled":true,
                "capabilities":["receive.http","send.text","reply.text"],
                "config":{"room_id":"room-X","allowed_senders":"sender-A"},
                "secrets":{"webhook_secret":"inbound-fixture-secret","reply_secret":"outbound-fixture-secret"}
            }),
        )
        .await
        .unwrap();
    let path = connection.callback_path.as_deref().unwrap().strip_prefix("/hooks/v1/").unwrap();
    for action in ["inbox", "send", "send"] {
        let (target_connection_id, target) =
            if action == "send" { (Some(&connection.id), Some(json!({"chat":"configured"}))) } else { (None, None) };
        let _: IntegrationRule = local
            .call(
                &td,
                local::INTEGRATION_RULE_PUT,
                json!({
                    "source_connection_id":connection.id, "event":"message.command",
                    "action":action, "target_connection_id":target_connection_id, "target":target
                }),
            )
            .await
            .unwrap();
    }
    let public: serde_json::Value = remote.call(&td, methods::INTEGRATION_STATUS, json!({})).await.unwrap();
    let public = public.to_string();
    for secret in [path, "inbound-fixture-secret", "outbound-fixture-secret", "\"chat\":\"configured\""] {
        assert!(!public.contains(secret));
    }
    let mut headers = HeaderMap::new();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json"));
    let i = &td.ctx.integrations;
    assert!(matches!(post(i, path, &headers).await, Err(HookError::Authentication)));
    headers.insert("x-test-token", HeaderValue::from_static("synthetic"));
    headers.insert(header::COOKIE, HeaderValue::from_static("not-in-forwarded-request"));
    let (first, second) = tokio::join!(post(i, path, &headers), post(i, path, &headers));
    first.unwrap();
    second.unwrap();
    assert_eq!(td.ctx.store.todo_count_open().await.unwrap(), 0);
    let inbox: IntegrationInbox = remote.call(&td, methods::INTEGRATION_INBOX, json!({})).await.unwrap();
    assert_eq!(inbox.items.len(), 1);
    let item = &inbox.items[0];
    assert_eq!(item.text.as_deref(), Some("external original"));
    assert_eq!(item.source.get("room_id").map(String::as_str), Some("room-X"));
    assert!(item.can_reply);
    let input = json!({ "id":item.id, "title":"Reviewed title", "description":"Reviewed body" });
    let (first, second) = tokio::join!(
        remote.call::<Todo>(&td, methods::INTEGRATION_ACCEPT, input.clone()),
        local.call::<Todo>(&td, methods::INTEGRATION_ACCEPT, input)
    );
    let todo = first.unwrap();
    assert_eq!(todo.id, second.unwrap().id);
    assert_eq!(todo.body, "Reviewed body");
    assert_eq!(td.ctx.store.todo_count_open().await.unwrap(), 1);
    assert!(td.ctx.store.load_sessions().await.unwrap().is_empty());
    let inbox: IntegrationInbox =
        remote.call(&td, methods::INTEGRATION_INBOX, json!({"todo_id":todo.id})).await.unwrap();
    assert_eq!(inbox.items.len(), 1);
    assert!(inbox.items[0].text.is_none());
    let input = json!({"id":item.id,"request_id":"test-1","text":"Reviewed reply"});
    let first: IntegrationDelivery = remote.call(&td, methods::INTEGRATION_REPLY, input.clone()).await.unwrap();
    let second: IntegrationDelivery = remote.call(&td, methods::INTEGRATION_REPLY, input).await.unwrap();
    assert_eq!(first.id, second.id);
    tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            let status: IntegrationStatus = remote.call(&td, methods::INTEGRATION_STATUS, json!({})).await.unwrap();
            if status.deliveries.len() == 2
                && status.deliveries.iter().all(|d| d.state == IntegrationDeliveryState::Sent)
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
    })
    .await
    .expect("one routed message and one reply should send");
    let _: Empty = local.call(&td, methods::TODO_DELETE, json!({"id":todo.id})).await.unwrap();
    let error = remote
        .call::<IntegrationDelivery>(
            &td,
            methods::INTEGRATION_REPLY,
            json!({
                "id":item.id,"request_id":"test-2","text":"This reply has no binding"
            }),
        )
        .await
        .err()
        .unwrap();
    assert_eq!(error.stable_code(), Some(ErrorCode::NotFound));
    let old_authorization = i.authorization(Some(&connection.id)).await.unwrap();
    let _: IntegrationRule = local
        .call(
            &td,
            local::INTEGRATION_RULE_PUT,
            json!({
                "source_connection_id":connection.id, "event":"message.command",
                "action":"send", "target_connection_id":connection.id, "target":{"chat":"replacement"}
            }),
        )
        .await
        .unwrap();
    let new_authorization = i.authorization(Some(&connection.id)).await.unwrap();
    assert_ne!(new_authorization, old_authorization);
    sqlx::query("UPDATE integration_connections SET mode='hosted' WHERE id=?")
        .bind(&connection.id)
        .execute(td.ctx.store.pool())
        .await
        .unwrap();
    headers.insert("x-test-token", HeaderValue::from_static("synthetic-secondary"));
    i.receive(path, &headers, b"{}", now_ms(), Some(&old_authorization)).await.unwrap();
    i.receive(path, &headers, b"{}", now_ms(), Some(&new_authorization)).await.unwrap();
    let status: IntegrationStatus = remote.call(&td, methods::INTEGRATION_STATUS, json!({})).await.unwrap();
    assert_eq!(status.connections[0].stale_hosted_events, 1);
    assert_eq!(status.deliveries.len(), 2);
    headers.insert("x-test-token", HeaderValue::from_static("synthetic-ignore"));
    for _ in 0..2 {
        i.receive(path, &headers, b"{}", now_ms(), Some(&new_authorization)).await.unwrap();
    }
    let ignored: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM integration_seen WHERE event_key LIKE ?")
        .bind("%hosted-ignored%")
        .fetch_one(td.ctx.store.pool())
        .await
        .unwrap();
    assert_eq!(ignored, 1);
    sqlx::query("UPDATE integration_connections SET mode='local' WHERE id=?")
        .bind(&connection.id)
        .execute(td.ctx.store.pool())
        .await
        .unwrap();
    let paused: IntegrationConnection =
        remote.call(&td, methods::INTEGRATION_PAUSE, json!({"id":connection.id})).await.unwrap();
    assert!(!paused.enabled);
    assert!(matches!(post(i, path, &headers).await, Err(HookError::NotFound)));
    let installed = json!({"id":"fixture.test"});
    let error = local.call::<Empty>(&td, local::INTEGRATION_UNINSTALL, installed.clone()).await.err().unwrap();
    assert_eq!(error.stable_code(), Some(ErrorCode::Invalid));
    let _: Empty = local.call(&td, local::INTEGRATION_CONNECTION_REVOKE, json!({"id":connection.id})).await.unwrap();
    let _: Empty = local.call(&td, local::INTEGRATION_UNINSTALL, installed).await.unwrap();
    let status: IntegrationStatus = local.call(&td, methods::INTEGRATION_STATUS, json!({})).await.unwrap();
    assert!(status.plugins.is_empty());
    td.shutdown().await;
}

#[tokio::test]
async fn forgetting_a_lost_hosted_endpoint_is_local_audited_and_pauses_ingress() {
    let td = TestDaemon::start().await;
    let package = tempfile::tempdir().unwrap();
    make_package(package.path());
    let i = &td.ctx.integrations;
    i.install(IntegrationInstallParams {
        path: package.path().to_string_lossy().into_owned(),
        expected_sha256: None,
        expected_manifest_sha256: None,
    })
    .await
    .unwrap();
    let conn = i.put_connection(fixture_connection("room-X")).await.unwrap();
    let upstream = i.put_connection(fixture_connection("room-Y")).await.unwrap();
    i.put_rule(IntegrationRulePutParams {
        id: None,
        source_connection_id: Some(upstream.id.clone()),
        event: "message.command".into(),
        filters: Default::default(),
        action: IntegrationAction::Send,
        target_connection_id: Some(conn.id.clone()),
        target: Some(Default::default()),
        source_label: None,
    })
    .await
    .unwrap();
    let upstream_auth = i.authorization(Some(&upstream.id)).await.unwrap();
    let old_path = i.connection(&conn.id).await.unwrap().path;
    let route_id = super::new_id();
    let old_auth = i.authorization(Some(&conn.id)).await.unwrap();
    sqlx::query("INSERT INTO integration_routes(connection_id,route_id) VALUES(?,?)")
        .bind(&conn.id)
        .bind(&route_id)
        .execute(i.store.pool())
        .await
        .unwrap();
    sqlx::query(
        "UPDATE integration_connections SET mode='hosted_draining',terms='{}',stale_hosted_events=1 WHERE id=?",
    )
    .bind(&conn.id)
    .execute(i.store.pool())
    .await
    .unwrap();
    i.gateway_status.lock().unwrap().insert(conn.id.clone(), (Default::default(), now_ms()));

    let mut local = td.local_cli_client();
    let mut remote = td.hub_client("integration-reader", "reader");
    let mut mcp = td.local_mcp_client();
    let p = json!({"id":conn.id});
    for client in [&mut remote, &mut mcp] {
        let err = client
            .call::<IntegrationConnection>(&td, local::INTEGRATION_FORGET_ENDPOINT, p.clone())
            .await
            .err()
            .unwrap();
        assert_eq!(err.stable_code(), Some(ErrorCode::Forbidden));
    }
    assert_eq!(i.hosted_route_path(&route_id).await.as_deref(), Some(old_path.as_str()));
    let result: IntegrationConnection = local.call(&td, local::INTEGRATION_FORGET_ENDPOINT, p.clone()).await.unwrap();
    assert_eq!(result.mode, IntegrationMode::Local);
    assert_eq!(result.condition, IntegrationCondition::Paused);
    assert!(!result.enabled);
    assert!(result.callback_path.is_none() && result.hosted.is_none());
    assert_eq!(result.stale_hosted_events, 0);

    let detached = i.connection(&conn.id).await.unwrap();
    assert_ne!(detached.path, old_path);
    assert_ne!(i.authorization(Some(&conn.id)).await.unwrap(), old_auth);
    assert_ne!(i.authorization(Some(&upstream.id)).await.unwrap(), upstream_auth);
    assert!(i.hosted_route_path(&route_id).await.is_none());
    assert!(!i.gateway_status.lock().unwrap().contains_key(&conn.id));
    assert!(matches!(
        i.receive(&old_path, &fixture_headers(), b"{}", now_ms(), Some(&old_auth)).await,
        Err(HookError::NotFound)
    ));
    assert!(matches!(post(i, &detached.path, &fixture_headers()).await, Err(HookError::NotFound)));
    let audit = td.ctx.audit.query(None, None, 30).await;
    let entry = audit.iter().find(|entry| entry.action == local::INTEGRATION_FORGET_ENDPOINT).unwrap();
    assert_eq!(entry.target.as_deref(), Some(conn.id.as_str()));
    assert_eq!(entry.detail, json!({}));

    let _: Empty = local.call(&td, local::INTEGRATION_CONNECTION_REVOKE, p).await.unwrap();
    let _: Empty = local.call(&td, local::INTEGRATION_CONNECTION_REVOKE, json!({"id":upstream.id})).await.unwrap();
    let _: Empty = local.call(&td, local::INTEGRATION_UNINSTALL, json!({"id":"fixture.test"})).await.unwrap();
    td.shutdown().await;
}

#[tokio::test]
async fn inbox_cursor_survives_ties_and_deletion_and_preserves_filters() {
    let (_tmp, i) = fixture_host().await;
    let conn = i.put_connection(fixture_connection("room-X")).await.unwrap();
    let revision = i.connection(&conn.id).await.unwrap().revision;
    let id = |n: u32| format!("{n:032x}");
    let older_todo = uuid::Uuid::new_v4().to_string();
    let newer_todo = uuid::Uuid::new_v4().to_string();
    let missing_todo = uuid::Uuid::new_v4().to_string();
    let mut tx = i.store.pool().begin().await.unwrap();
    for todo in [&older_todo, &newer_todo] {
        sqlx::query("INSERT INTO todos(id,title,source_kind,created_ms,updated_ms) VALUES(?,'reviewed','local',10,10)")
            .bind(todo)
            .execute(&mut *tx)
            .await
            .unwrap();
    }
    let pending = (1..=105).map(|n| (n, 100, None));
    let accepted = [(106, 200, Some(&older_todo)), (107, 200, Some(&newer_todo)), (108, 300, Some(&missing_todo))];
    for (n, received_at_ms, todo) in pending.chain(accepted) {
        sqlx::query(
            "INSERT INTO integration_inbox(id,connection_id,revision,event,text,source,reply_ref,received_at_ms,todo_id) \
             VALUES(?,?,?,'message.command','private message','{}','room-X/thread',?,?)"
        ).bind(id(n)).bind(&conn.id).bind(&revision).bind(received_at_ms).bind(todo)
            .execute(&mut *tx).await.unwrap();
    }
    tx.commit().await.unwrap();
    let params =
        |cursor, limit, pending_only| IntegrationInboxParams { id: None, todo_id: None, cursor, limit, pending_only };
    let ids = |page: &IntegrationInbox| page.items.iter().map(|item| item.id.clone()).collect::<Vec<_>>();

    let default = i.inbox(params(None, None, None)).await.unwrap();
    assert_eq!(default.items.len(), 40);
    assert!(default.next_cursor.is_some());
    assert!(default.items[0].can_reply);
    let first_pending = i.inbox(params(None, Some(2), Some(true))).await.unwrap();
    assert_eq!(ids(&first_pending), [id(105), id(104)]);
    let removed_cursor = first_pending.next_cursor.unwrap();
    i.ignore(&id(104)).await.unwrap();
    let second_pending = i.inbox(params(Some(removed_cursor), Some(100), Some(true))).await.unwrap();
    assert_eq!(ids(&second_pending), (4..=103).rev().map(id).collect::<Vec<_>>());
    let tail_pending = i.inbox(params(second_pending.next_cursor, Some(100), Some(true))).await.unwrap();
    assert_eq!(ids(&tail_pending), [id(3), id(2), id(1)]);
    assert!(tail_pending.next_cursor.is_none());

    let first = i.inbox(params(None, Some(1_000), None)).await.unwrap();
    assert_eq!(first.items.len(), 100);
    let first_accepted = i.inbox(params(first.next_cursor, Some(5), None)).await.unwrap();
    assert_eq!(ids(&first_accepted), [id(4), id(3), id(2), id(1), id(107)]);
    let tail = i.inbox(params(first_accepted.next_cursor, Some(20), None)).await.unwrap();
    assert_eq!(ids(&tail), [id(106)]);
    assert!(tail.next_cursor.is_none());
    assert!(serde_json::to_value(tail).unwrap().get("next_cursor").is_none());

    let by_id = i.inbox(IntegrationInboxParams { id: Some(id(1)), ..params(None, None, None) }).await.unwrap();
    assert_eq!(ids(&by_id), [id(1)]);
    let by_todo =
        i.inbox(IntegrationInboxParams { todo_id: Some(older_todo), ..params(None, None, None) }).await.unwrap();
    assert_eq!(ids(&by_todo), [id(106)]);

    for cursor in ["invalid cursor".into(), "A".repeat(257)] {
        let err = i.inbox(params(Some(cursor), None, None)).await.err().unwrap();
        assert_eq!(RpcError::from(err).stable_code(), Some(ErrorCode::Invalid));
    }
}

#[tokio::test]
async fn accepting_without_a_description_keeps_the_incoming_text() {
    let td = TestDaemon::start().await;
    let package = tempfile::tempdir().unwrap();
    make_package(package.path());
    let i = &td.ctx.integrations;
    i.install(IntegrationInstallParams {
        path: package.path().to_string_lossy().into_owned(),
        expected_sha256: None,
        expected_manifest_sha256: None,
    })
    .await
    .unwrap();
    let conn = i.put_connection(fixture_connection("room-X")).await.unwrap();
    let revision = i.connection(&conn.id).await.unwrap().revision;
    let mut local = td.local_cli_client();
    for (description, body) in [(None, "external request"), (Some(""), ""), (Some("Reviewed body"), "Reviewed body")] {
        let id = super::new_id();
        // 用当前时间：daemon 的后台清理会删掉超过 7 天的待处理消息，启动时就先跑一次，可能落在插入和接收之间
        sqlx::query(
            "INSERT INTO integration_inbox(id,connection_id,revision,event,text,source,received_at_ms) \
             VALUES(?,?,?,'message.command','external request','{}',?)",
        )
        .bind(&id)
        .bind(&conn.id)
        .bind(&revision)
        .bind(now_ms() as i64)
        .execute(i.store.pool())
        .await
        .unwrap();
        let mut input = json!({"id":id,"title":"Reviewed title"});
        if let Some(description) = description {
            input["description"] = json!(description);
        }
        let todo: Todo = local.call(&td, methods::INTEGRATION_ACCEPT, input).await.unwrap();
        assert_eq!(todo.body, body, "{description:?}");
    }
    td.shutdown().await;
}

fn write_executable(path: &Path, body: &str) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::write(path, body).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).unwrap();
}

/// 冒充 Node 插件宿主环境：`shim` 是 `PATH` 里的转发程序，只能回答版本和真实路径；`node` 是真实的那个，
/// 把 `.mjs` 当 shell 脚本运行。
struct FakeNode {
    dir: tempfile::TempDir,
    package: std::path::PathBuf,
    host: Arc<Integrations>,
}

impl FakeNode {
    async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let node = dir.path().join("node");
        let report = format!("echo '22.11.0 {}'", node.display());
        write_executable(
            &node,
            &format!(
                "#!/bin/sh\nif [ \"$1\" = -p ]; then {report}; exit 0; fi\necho \"$*\" > \"$1.argv\"\nexec /bin/sh \"$@\"\n"
            ),
        );
        write_executable(
            &dir.path().join("shim"),
            &format!(
                "#!/bin/sh\npwd -P > \"$0.cwd\"\n[ \"$1\" = -p ] && [ \"$LOGIN_ONLY\" = set ] || exit 1\n{report}\n"
            ),
        );
        let package = dir.path().join("package");
        std::fs::create_dir(&package).unwrap();
        let store = Store::open(&dir.path().join("test.sqlite")).await.unwrap();
        let env = Arc::new([("LOGIN_ONLY".to_string(), "set".to_string())].into());
        let host = Integrations::new(store, dir.path(), None, None, env);
        let fixture = Self { dir, package, host };
        fixture.write_package("plugin.mjs", "node");
        fixture.node_present(true);
        fixture
    }

    fn write_package(&self, entry: &str, runtime: &str) {
        let manifest = MANIFEST.replace(
            "entry = \"fixture\"",
            &format!("entry = \"{entry}\"\nruntime = \"{runtime}\"\nargs = [\"--example\"]"),
        );
        std::fs::write(self.package.join("plugin.toml"), manifest).unwrap();
        let plugin = PLUGIN.replacen('\n', "\n/usr/bin/env > \"$0.env\"\n", 1);
        std::fs::write(self.package.join(entry), plugin).unwrap();
    }

    fn node_present(&self, present: bool) {
        let candidates = if present { vec![self.dir.path().join("shim")] } else { Vec::new() };
        *self.host.node.candidates.lock().unwrap() = Some(candidates);
    }

    async fn install(&self) -> super::Result<IntegrationPluginManifest> {
        self.host
            .install(IntegrationInstallParams {
                path: self.package.to_string_lossy().into_owned(),
                expected_sha256: None,
                expected_manifest_sha256: None,
            })
            .await
    }

    fn installed(&self) -> std::path::PathBuf {
        self.dir.path().join("integrations/plugins/fixture.test")
    }
}

#[tokio::test]
async fn a_node_plugin_is_installed_only_when_it_can_run() {
    use std::os::unix::fs::PermissionsExt;
    let f = FakeNode::new().await;

    f.write_package("plugin.js", "node");
    assert!(matches!(f.install().await, Err(super::Error::Invalid("a Node plugin entry must be an .mjs file"))));
    f.write_package("plugin.mjs", "deno");
    assert!(matches!(f.install().await, Err(super::Error::Invalid("invalid plugin manifest"))));
    f.write_package("plugin.mjs", "node");
    f.node_present(false);
    assert!(matches!(f.install().await, Err(super::Error::Invalid(super::node::MISSING))));
    assert!(!f.installed().exists());

    f.node_present(true);
    assert_eq!(f.install().await.unwrap().runtime, Some(IntegrationRuntime::Node));
    let cwd = std::fs::read_to_string(f.dir.path().join("shim.cwd")).unwrap();
    assert_eq!(Path::new(cwd.trim_end()), f.dir.path().join("integrations").canonicalize().unwrap());
    let entry = f.installed().join("plugin.mjs");
    assert_eq!(std::fs::metadata(entry).unwrap().permissions().mode() & 0o777, 0o600);
    assert!(!f.installed().join("plugin").exists());
}

#[tokio::test]
async fn a_node_plugin_runs_isolated_and_recovers_when_node_returns() {
    let f = FakeNode::new().await;
    f.install().await.unwrap();
    let i = &f.host;
    let id = i.put_connection(fixture_connection("room-X")).await.unwrap().id;
    let conn = i.connection(&id).await.unwrap();
    assert_eq!(conn.account_id.as_deref(), Some("fixture-account"));
    post(i, &conn.path, &fixture_headers()).await.unwrap();

    let entry = f.installed().join("plugin.mjs");
    let argv = std::fs::read_to_string(f.installed().join("plugin.mjs.argv")).unwrap();
    assert_eq!(argv.trim(), format!("{} --example", entry.display()));
    // 只剩 shell 自己设的变量。
    let env = std::fs::read_to_string(f.installed().join("plugin.mjs.env")).unwrap();
    for line in env.lines() {
        assert!(["PWD=", "OLDPWD=", "SHLVL=", "_="].iter().any(|own| line.starts_with(own)), "{line}");
    }

    let original = std::fs::read(&entry).unwrap();
    std::fs::write(&entry, [original.as_slice(), b"# changed\n"].concat()).unwrap();
    let changed = i.prepare(&conn, &mut None).await;
    assert!(matches!(changed, Err(super::Error::Invalid("installed plugin digest changed"))));
    std::fs::write(&entry, original).unwrap();

    *i.slot(&id).lock().await = None;
    f.node_present(false);
    let missing = i.prepare(&conn, &mut None).await;
    assert!(matches!(missing, Err(super::Error::Invalid(super::node::MISSING))));
    assert!(matches!(post(i, &conn.path, &fixture_headers()).await, Err(HookError::Unavailable)));

    let delivery = i
        .send(IntegrationSendParams {
            id: id.clone(),
            request_id: "test-1".into(),
            text: "Reviewed text".into(),
            target: Default::default(),
        })
        .await
        .unwrap();
    i.refresh_active().await;
    let tasks = i.spawn();
    let wait_for = |state: &'static str| {
        let delivery = delivery.id.clone();
        async move {
            tokio::time::timeout(Duration::from_secs(20), async {
                loop {
                    let row: (String, i64) =
                        sqlx::query_as("SELECT state,attempts FROM integration_deliveries WHERE id=?")
                            .bind(&delivery)
                            .fetch_one(i.store.pool())
                            .await
                            .unwrap();
                    assert!(!matches!(row.0.as_str(), "uncertain" | "failed"), "{row:?}");
                    if row.0 == state && row.1 > 0 {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(40)).await;
                }
            })
            .await
            .expect("delivery state");
        }
    };
    wait_for("queued").await;
    f.node_present(true);
    wait_for("sent").await;
    for task in tasks {
        task.abort();
    }
}
