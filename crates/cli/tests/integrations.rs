//! 用实际 CLI 和 daemon 测试本机插件审批、收件和回信。夹具走轮询接口，不发网络请求。

#![cfg(unix)]

mod common;

use std::path::Path;
use std::time::Duration;

use serde_json::{json, Value};

const MANIFEST: &str = r#"
id = "fixture.cli"
version = "1.0.0"
protocol = 1
entry = "fixture"
capabilities = ["receive.poll", "reply.text"]
sender_config = "allowed_senders"

[secrets]
reply_secret = ["reply.text"]

[source_fields]
room_id = "room_id"

[[fields]]
key = "room_id"
kind = "id"
required = true

[[fields]]
key = "allowed_senders"
kind = "text"
required = true

[[events]]
name = "message.command"
kind = "message"
filters = ["room_id"]
reply = true
"#;

const PLUGIN: &str = r#"#!/bin/sh
request_id=0
while IFS= read -r line; do
    request_id=$((request_id+1))
    case "$line" in
        *'"method":"plugin.initialize"'*) result='{"protocol":1,"plugin_id":"fixture.cli"}' ;;
        *'"method":"connection.open"'*)
            case "$line" in
                *'"reply_secret":"cli-test-credential"'*) result='{"account_id":"fixture-cli"}' ;;
                *) exit 2 ;;
            esac ;;
        *'"method":"receive.poll"'*)
            result='{"events":[]}'
            if [ -f "$1" ]; then
                case "$line" in
                    *'"cursor":"done"'*) result='{"events":[],"cursor":"done"}' ;;
                    *)
                        good='{"id":"good","name":"message.command","kind":"message","fields":{"room_id":"room-cli"},"sender":"alice","text":"Review this task","reply_ref":"room-cli/original"}'
                        second='{"id":"good-second","name":"message.command","kind":"message","fields":{"room_id":"room-cli"},"sender":"alice","text":"Review another task","reply_ref":"room-cli/second"}'
                        other_sender='{"id":"other-sender","name":"message.command","kind":"message","fields":{"room_id":"room-cli"},"sender":"stranger","text":"Reject this sender","reply_ref":"room-cli/untrusted"}'
                        other_rule='{"id":"other-rule","name":"message.command","kind":"message","fields":{"room_id":"room-other"},"sender":"alice","text":"Reject this room","reply_ref":"room-other/untrusted"}'
                        result="{\"cursor\":\"done\",\"events\":[$good,$second,$other_sender,$other_rule]}" ;;
                esac
            fi ;;
        *'"method":"delivery.send"'*)
            case "$line" in
                *cli-test-credential*) exit 3 ;;
                *'"reply_ref":"room-cli/original"'*'"text":"Acknowledged by CLI"'*|*'"text":"Acknowledged by CLI"'*'"reply_ref":"room-cli/original"'*) result='{"status":"sent","external_id":"fixture-receipt"}' ;;
                *) result='{"status":"failed"}' ;;
            esac ;;
        *) exit 1 ;;
    esac
    printf '{"jsonrpc":"2.0","id":%s,"result":%s}\n' "$request_id" "$result"
done
"#;

#[tokio::test]
async fn integration_cli_requires_confirmation_and_replies_to_a_bound_inbox_item() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let package = dir.path().join("package");
    let ready = dir.path().join("start-polling");
    std::fs::create_dir(&package).unwrap();
    std::fs::write(package.join("plugin.toml"), format!("args = [{}]\n{MANIFEST}", json!(ready.to_str().unwrap())))
        .unwrap();
    std::fs::write(package.join("fixture"), PLUGIN).unwrap();

    common::init(&home, &dir.path().join("workspace"), "integration-test", None).await;
    let mut disabled: Vec<_> =
        anycon_daemon::config::Config::default().acp_names().map(|id| format!("agents.acp.{id}.enabled")).collect();
    disabled.extend(anycon_daemon::config::BUILTIN_AGENTS.iter().map(|id| format!("agents.{id}.enabled")));
    let overrides: Vec<_> = disabled.iter().map(|key| (key.as_str(), "false")).collect();
    anycon_daemon::config::set_values(&anycon_daemon::config::Paths::new(&home), &overrides).unwrap();
    let daemon = common::start_daemon(&home, &[]).await;

    let package = package.to_str().unwrap();
    let install = ["plugin", "install", package];
    let declined = common::anycon(&home, &install, Some("yes\n"), &[]).await;
    assert_eq!(declined.code, 5, "{}", declined.stderr);
    assert!(declined.stderr.contains("confirmation declined"), "{}", declined.stderr);
    assert_eq!(command(&home, &["--json", "plugin", "list"]).await, json!([]));
    let installed = command(&home, &["--json", "plugin", "install", package, "--yes"]).await;
    assert_eq!(installed["id"], "fixture.cli");

    let configured = common::anycon_stdin_eof(
        &home,
        &[
            "--json",
            "integration",
            "configure",
            "fixture.cli",
            "--label",
            "CLI fixture",
            "--capability",
            "receive.poll",
            "--capability",
            "reply.text",
            "--field",
            "room_id=room-cli",
            "--field",
            "allowed_senders=alice",
            "--secrets-stdin",
        ],
        "{\"reply_secret\":\"cli-test-credential\"}",
        &[],
    )
    .await;
    assert_eq!(configured.code, 0, "{}", configured.stderr);
    assert!(!configured.stdout.contains("cli-test-credential") && !configured.stderr.contains("cli-test-credential"));
    let configured = configured.json();
    let connection = configured["id"].as_str().unwrap();
    let rule = common::anycon(
        &home,
        &[
            "--json",
            "integration",
            "rule",
            "message.command",
            "inbox",
            "--source",
            connection,
            "--filter",
            "room_id=room-cli",
        ],
        None,
        &[],
    )
    .await;
    assert_eq!(rule.code, 0, "{}", rule.stderr);
    assert!(rule.stderr.is_empty(), "a local rule does not warn about hosted synchronization: {}", rule.stderr);
    assert_eq!(rule.json()["source_connection_id"], connection);
    std::fs::write(ready, "").unwrap();
    let page_args = ["--json", "integration", "inbox", "--limit", "1", "--pending-only"];
    let first = wait_until(&home, &page_args, |value| value["next_cursor"].is_string()).await;
    let cursor = first["next_cursor"].as_str().unwrap();
    let human = common::anycon(&home, &page_args[1..], None, &[]).await;
    assert_eq!(human.code, 0, "{}", human.stderr);
    assert!(human.stdout.contains(&format!("--cursor {cursor}")), "{}", human.stdout);

    let second = command(&home, &[&page_args[..], &["--cursor", cursor]].concat()).await;
    assert_eq!(first["items"].as_array().unwrap().len(), 1);
    assert_eq!(second["items"].as_array().unwrap().len(), 1);
    assert!(second.get("next_cursor").is_none());
    let mut items = [&first["items"][0], &second["items"][0]];
    items.sort_by_key(|&item| item["text"].as_str().unwrap());
    assert!(items.iter().all(|item| item["sender"] == "alice"));
    assert_eq!(items[0]["text"], "Review another task");
    assert_eq!(items[1]["text"], "Review this task");
    let inbox_id = items[1]["id"].as_str().unwrap();
    let todo = command(&home, &["--json", "integration", "accept", inbox_id, "--title", "Review this task"]).await;
    assert_eq!(todo["title"], "Review this task");
    let pending = command(&home, &page_args).await;
    assert_eq!(pending["items"], json!([items[0]]));
    assert!(pending.get("next_cursor").is_none());

    let reply = ["--json", "integration", "reply", inbox_id, "--text", "Acknowledged by CLI"];
    let declined = common::anycon(&home, &reply, None, &[]).await;
    assert_eq!(declined.code, 5, "{}", declined.stderr);
    assert!(declined.stderr.contains("confirmation declined"), "{}", declined.stderr);
    let confirmed = [&reply[..], &["--yes", "--request-id", "cli-fixture-reply"]].concat();
    let forbidden = common::anycon(&home, &confirmed, None, &[("ANYCON_AGENT", "1")]).await;
    assert_eq!(forbidden.code, 5, "{}", forbidden.stderr);
    assert!(forbidden.stderr.contains("agent session"), "{}", forbidden.stderr);
    let status = ["--json", "integration", "status"];
    assert_eq!(command(&home, &status).await["deliveries"], json!([]));

    let queued = command(&home, &confirmed).await;
    assert_eq!(command(&home, &confirmed).await["id"], queued["id"]);
    let receipt = wait_until(&home, &status, |value| value["deliveries"][0]["state"] == "sent").await;
    assert_eq!(receipt["deliveries"].as_array().unwrap().len(), 1);
    assert_eq!(receipt["deliveries"][0]["id"], queued["id"]);
    assert!(!receipt.to_string().contains("cli-test-credential"));
    daemon.stop().await;
}

async fn command(home: &Path, args: &[&str]) -> Value {
    let run = common::anycon(home, args, None, &[]).await;
    assert_eq!(run.code, 0, "{args:?}\nstdout: {}\nstderr: {}", run.stdout, run.stderr);
    run.json()
}

async fn wait_until(home: &Path, args: &[&str], ready: impl Fn(&Value) -> bool) -> Value {
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            let value = command(home, args).await;
            if ready(&value) {
                return value;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("CLI did not reach the expected state: {args:?}"))
}
