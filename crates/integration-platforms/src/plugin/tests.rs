//! 验证官方平台的真实请求构造与状态处理，不建立外部连接。

use anycon_protocol::integration::IntegrationFields;
use http::{header, Method, StatusCode};
use ring::hmac;
use serde_json::json;

use super::*;
use crate::api::{FakeResponse, RecordedRequests};

fn fields(values: &[(&str, &str)]) -> IntegrationFields {
    values.iter().map(|(key, value)| (key.to_string(), value.to_string())).collect()
}

fn mock(
    platform: Platform,
    capabilities: Vec<Capability>,
    config: &[(&str, &str)],
    secrets: &[(&str, &str)],
    responses: impl IntoIterator<Item = FakeResponse>,
) -> (Connection, RecordedRequests) {
    let (mut connection, _) = Connection::open(
        platform,
        IntegrationPluginOpen {
            connection_id: "synthetic".into(),
            capabilities,
            config: fields(config),
            secrets: fields(secrets),
            cursor: None,
        },
    )
    .unwrap();
    let (api, requests) = Api::with_fake(responses);
    connection.api = api;
    (connection, requests)
}

fn send(target: &[(&str, &str)]) -> IntegrationPluginSend {
    IntegrationPluginSend {
        delivery_id: "delivery-1".into(),
        text: "Synthetic status".into(),
        target: Some(fields(target)),
        reply_ref: None,
    }
}

fn reply(reference: &str) -> IntegrationPluginSend {
    IntegrationPluginSend { target: None, reply_ref: Some(reference.into()), ..send(&[]) }
}

#[tokio::test]
async fn feishu_custom_sends_signed_plain_text_to_a_fixed_webhook() {
    let secret = "synthetic-signature-secret";
    let (connection, requests) = mock(
        Platform::FeishuCustom,
        vec![Capability::SendText],
        &[],
        &[("webhook_url", "https://open.feishu.cn/open-apis/bot/v2/hook/test-hook"), ("signing_secret", secret)],
        [FakeResponse::json(StatusCode::OK, json!({"code":0}))],
    );

    assert!(matches!(connection.send(send(&[("chat_id", "oc_other")])).await, Outcome::Failed));
    assert!(matches!(connection.send(reply("unexpected reference")).await, Outcome::Failed));
    let mut mention = send(&[]);
    mention.text = r#"<at user_id="all">everyone</at>"#.into();
    assert!(matches!(connection.send(mention).await, Outcome::Failed));
    assert!(requests.lock().unwrap().is_empty());
    assert!(matches!(connection.send(send(&[])).await, Outcome::Sent { external_id: None }));
    let requests = requests.lock().unwrap();
    let request = &requests[0];
    assert_eq!(request.method, Method::POST);
    assert_eq!(request.uri.host(), Some("open.feishu.cn"));
    assert_eq!(request.uri.path(), "/open-apis/bot/v2/hook/test-hook");
    assert_eq!(request.data["content"]["text"], "Synthetic status");
    let timestamp = request.data["timestamp"].as_str().unwrap();
    let key = hmac::Key::new(hmac::HMAC_SHA256, format!("{timestamp}\n{secret}").as_bytes());
    let signature = STANDARD.decode(request.data["sign"].as_str().unwrap()).unwrap();
    assert!(hmac::verify(&key, b"", &signature).is_ok());
}

#[tokio::test]
async fn feishu_app_replies_to_the_original_message_in_its_thread() {
    let (connection, requests) = mock(
        Platform::FeishuApp,
        vec![Capability::ReplyText],
        &[("chat_id", "oc_demo"), ("app_id", "cli_demo"), ("tenant_key", "test_tenant")],
        &[("app_secret", "synthetic-secret")],
        [
            FakeResponse::json(StatusCode::OK, json!({"code":0, "tenant_access_token":"t-synthetic-token"})),
            FakeResponse::json(StatusCode::OK, json!({"code":0, "data":{"message_id":"om_replied"}})),
        ],
    );
    assert!(matches!(connection.send(reply(r#"["oc_wrong","om_orig",true]"#)).await, Outcome::Failed));
    assert!(matches!(connection.send(reply("malformed reference")).await, Outcome::Failed));
    assert!(requests.lock().unwrap().is_empty());
    assert!(matches!(connection.send(reply(r#"["oc_demo","om_orig",true]"#)).await,
        Outcome::Sent { external_id: Some(id) } if id == "om_replied"));
    let requests = requests.lock().unwrap();
    assert_eq!(requests[0].uri.path(), "/open-apis/auth/v3/tenant_access_token/internal");
    assert_eq!(requests[0].data["app_id"], "cli_demo");
    assert_eq!(requests[1].uri.path(), "/open-apis/im/v1/messages/om_orig/reply");
    assert_eq!(requests[1].headers[header::AUTHORIZATION], "Bearer t-synthetic-token");
    assert_eq!(requests[1].data["reply_in_thread"], true);
    assert_eq!(requests[1].data["uuid"], "delivery-1");
}

#[tokio::test(start_paused = true)]
async fn telegram_keeps_the_original_topic_and_distinguishes_rate_limit_timeout_and_invalid_response() {
    let (connection, requests) = mock(
        Platform::Telegram,
        vec![Capability::ReplyText, Capability::SendText],
        &[("chat_id", "-14"), ("bot_id", "29"), ("thread_id", "7")],
        &[("bot_token", "29:synthetic-bot-token")],
        [
            FakeResponse::json(StatusCode::TOO_MANY_REQUESTS, json!({"parameters":{"retry_after":7200}})),
            FakeResponse::Timeout,
            FakeResponse::json(StatusCode::OK, json!({"ok":true,"result":{}})),
            FakeResponse::json(
                StatusCode::OK,
                json!({"ok":true,"result":{
                    "message_id":99,"chat":{"id":-14},"message_thread_id":8,"reply_to_message":{"message_id":77}
                }}),
            ),
            FakeResponse::json(
                StatusCode::OK,
                json!({"ok":true,"result":{
                    "message_id":99,"chat":{"id":-14},"message_thread_id":7,"reply_to_message":{"message_id":77}
                }}),
            ),
        ],
    );

    assert!(matches!(connection.send(reply(r#"[-14,8,77]"#)).await, Outcome::Failed));
    assert!(matches!(connection.send(reply(r#"[-14,null,77]"#)).await, Outcome::Failed));
    assert!(matches!(connection.send(reply(r#"[-14,"7",77]"#)).await, Outcome::Failed));
    assert!(matches!(connection.send(send(&[("chat_id", "-14"), ("thread_id", "invalid")])).await, Outcome::Failed));
    assert!(matches!(connection.send(send(&[("chat_id", "-16"), ("thread_id", "7")])).await, Outcome::Failed));
    assert!(requests.lock().unwrap().is_empty());

    let reference = r#"[-14,7,77]"#;
    assert!(matches!(connection.send(reply(reference)).await, Outcome::Retry { retry_after_ms: Some(7_200_000) }));
    assert!(matches!(connection.send(reply(reference)).await, Outcome::Uncertain));
    assert!(matches!(connection.send(reply(reference)).await, Outcome::Uncertain));
    assert!(matches!(connection.send(reply(reference)).await, Outcome::Uncertain));
    assert!(matches!(connection.send(reply(reference)).await, Outcome::Sent { external_id: Some(id) } if id == "99"));
    let requests = requests.lock().unwrap();
    assert_eq!(requests.len(), 5);
    let first = &requests[0];
    assert_eq!(first.uri.host(), Some("api.telegram.org"));
    assert_eq!(first.uri.path(), "/bot29:synthetic-bot-token/sendMessage");
    assert_eq!(first.data["message_thread_id"], 7);
    assert_eq!(first.data["reply_parameters"]["message_id"], 77);
    assert_eq!(first.data["reply_parameters"]["allow_sending_without_reply"], false);
    assert!(first.data.get("parse_mode").is_none());
}

#[tokio::test]
async fn feishu_distinguishes_platform_permissions_from_target_errors_and_ambiguous_success() {
    let auth = || FakeResponse::json(StatusCode::OK, json!({"code":0,"tenant_access_token":"t-synthetic-token"}));
    let (connection, requests) = mock(
        Platform::FeishuApp,
        vec![Capability::SendText],
        &[("chat_id", "oc_demo"), ("app_id", "cli_demo"), ("tenant_key", "test_tenant")],
        &[("app_secret", "synthetic-secret")],
        [
            auth(),
            FakeResponse::json(StatusCode::BAD_REQUEST, json!({"code":230002})),
            auth(),
            FakeResponse::json(StatusCode::OK, json!({"code":0,"data":{}})),
            auth(),
            FakeResponse::json(StatusCode::OK, json!({"code":"0"})),
            auth(),
            FakeResponse::json(StatusCode::BAD_REQUEST, json!({"code":230027})),
            FakeResponse::json(StatusCode::OK, json!({"code":10015})),
        ],
    );
    let delivery = || send(&[("chat_id", "oc_demo")]);
    assert!(matches!(connection.send(delivery()).await, Outcome::Failed));
    assert!(matches!(connection.send(delivery()).await, Outcome::Uncertain));
    assert!(matches!(connection.send(delivery()).await, Outcome::Uncertain));
    assert!(matches!(connection.send(delivery()).await, Outcome::Unauthorized));
    assert!(matches!(connection.send(delivery()).await, Outcome::Unauthorized));
    assert_eq!(requests.lock().unwrap().len(), 9);
}

#[tokio::test]
async fn feishu_custom_requires_an_unambiguous_delivery_confirmation() {
    let (connection, _) = mock(
        Platform::FeishuCustom,
        vec![Capability::SendText],
        &[],
        &[
            ("webhook_url", "https://open.feishu.cn/open-apis/bot/v2/hook/test-hook"),
            ("signing_secret", "synthetic-secret"),
        ],
        [
            FakeResponse::json(StatusCode::OK, json!({"StatusCode":0,"code":19021})),
            FakeResponse::json(StatusCode::OK, json!({"code":19021})),
        ],
    );
    assert!(matches!(connection.send(send(&[])).await, Outcome::Uncertain));
    assert!(matches!(connection.send(send(&[])).await, Outcome::Unauthorized));
}

fn telegram_update(config: &[(&str, &str)], extra: serde_json::Value) -> Option<IntegrationEvent> {
    let mut base = vec![("chat_id", "-14"), ("bot_id", "29"), ("bot_username", "demo_bot"), ("allowed_senders", "31")];
    base.extend_from_slice(config);
    let (connection, _) = mock(
        Platform::Telegram,
        vec![Capability::ReceiveHttp],
        &base,
        &[("secret_token", "synthetic-secret-token")],
        [],
    );
    let mut update = json!({"update_id":5, "message":{
        "message_id":77, "date":1, "chat":{"id":-14,"type":"supergroup"},
        "from":{"id":31,"is_bot":false}, "text":"/todo@demo_bot synthetic task"
    }});
    update["message"].as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    telegram::event(&connection, &update)
}

#[tokio::test]
async fn telegram_treats_only_topic_messages_as_threaded() {
    let topic = [("thread_id", "7")];
    let reply = json!({"message_thread_id":7});
    let in_topic = json!({"message_thread_id":7, "is_topic_message":true});

    let event = telegram_update(&[], reply.clone()).expect("a plain reply is outside any topic");
    assert!(!event.fields.contains_key("thread_id"));
    assert!(telegram_update(&[], json!({})).is_some());
    assert!(telegram_update(&[], in_topic.clone()).is_none());

    let event = telegram_update(&topic, in_topic).unwrap();
    assert_eq!(event.fields["thread_id"], "7");
    assert!(telegram_update(&topic, reply).is_none());
    assert!(telegram_update(&topic, json!({})).is_none());
    assert!(telegram_update(&topic, json!({"message_thread_id":8, "is_topic_message":true})).is_none());
    assert!(telegram_update(&topic, json!({"is_topic_message":true})).is_none());
}

#[tokio::test]
async fn telegram_checks_that_the_sent_message_landed_outside_or_inside_the_topic() {
    let response = |extra: serde_json::Value| {
        let mut result = json!({"message_id":99, "chat":{"id":-14}, "reply_to_message":{"message_id":77}});
        result.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        FakeResponse::json(StatusCode::OK, json!({"ok":true, "result":result}))
    };
    let (connection, _) = mock(
        Platform::Telegram,
        vec![Capability::ReplyText],
        &[("chat_id", "-14"), ("bot_id", "29")],
        &[("bot_token", "29:synthetic-bot-token")],
        [response(json!({"message_thread_id":12})), response(json!({"message_thread_id":12,"is_topic_message":true}))],
    );
    assert!(matches!(connection.send(reply("[-14,null,77]")).await, Outcome::Sent { .. }));
    assert!(matches!(connection.send(reply("[-14,null,77]")).await, Outcome::Uncertain));

    let (connection, _) = mock(
        Platform::Telegram,
        vec![Capability::ReplyText],
        &[("chat_id", "-14"), ("bot_id", "29"), ("thread_id", "7")],
        &[("bot_token", "29:synthetic-bot-token")],
        [response(json!({"message_thread_id":7,"is_topic_message":true})), response(json!({}))],
    );
    assert!(matches!(connection.send(reply("[-14,7,77]")).await, Outcome::Sent { .. }));
    assert!(matches!(connection.send(reply("[-14,7,77]")).await, Outcome::Uncertain));
}
