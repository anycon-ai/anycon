//! 飞书群自定义机器人与企业自建应用机器人的收发。

use std::time::{SystemTime, UNIX_EPOCH};

use anycon_protocol::integration::{
    IntegrationEvent, IntegrationFields, IntegrationPluginSend, IntegrationPluginSendResult as Outcome,
};
use base64::{engine::general_purpose::STANDARD, Engine};
use ring::hmac;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use super::{command_text, message, token, valid_id, Capability, Connection};
use crate::api::{retry_after, sent};

const HOST: &str = "open.feishu.cn";
const CUSTOM_PREFIX: &str = "https://open.feishu.cn/open-apis/bot/v2/hook/";

fn custom_hook(connection: &Connection) -> Option<&str> {
    let hook = connection.secret("webhook_url")?.strip_prefix(CUSTOM_PREFIX)?;
    token(hook, 128).then_some(hook)
}

pub(super) fn custom_account(connection: &Connection) -> Option<String> {
    let hook = custom_hook(connection)?;
    connection.secret("signing_secret")?;
    // URL 中的随机路径本身也是出站凭据。
    Some(hex::encode(Sha256::digest(hook)))
}

pub(super) fn app_account(connection: &Connection) -> Option<String> {
    let app = connection.config("app_id")?;
    let tenant = connection.config("tenant_key")?;
    let chat = connection.config("chat_id")?;
    if !app.starts_with("cli_")
        || !token(app, 128)
        || !token(tenant, 128)
        || !chat.starts_with("oc_")
        || !token(chat, 128)
    {
        return None;
    }
    if connection.allows(Capability::ReceiveHttp) {
        connection.secret("encrypt_key")?;
        connection.secret("verification_token")?;
        connection.config("allowed_senders")?;
        connection.command()?;
        if !connection.config("bot_open_id").is_some_and(|s| s.starts_with("ou_") && token(s, 128)) {
            return None;
        }
    }
    if connection.allows(Capability::SendText) || connection.allows(Capability::ReplyText) {
        connection.secret("app_secret")?;
    }
    Some(format!("{app}:{tenant}"))
}

pub(super) fn event(connection: &Connection, payload: &Value) -> Option<IntegrationEvent> {
    let header = &payload["header"];
    if header["app_id"].as_str()? != connection.config("app_id")?
        || header["tenant_key"].as_str()? != connection.config("tenant_key")?
    {
        return None;
    }
    let event = &payload["event"];
    let author = &event["sender"];
    if author["sender_type"] != "user" || author["tenant_key"].as_str()? != connection.config("tenant_key")? {
        return None;
    }
    let sender = valid_id(&author["sender_id"]["open_id"], "ou_")?;
    if sender == connection.config("bot_open_id")? || !connection.sender_allowed(&sender) {
        return None;
    }
    let received = &event["message"];
    let chat = valid_id(&received["chat_id"], "oc_")?;
    if chat != connection.config("chat_id")? || received["message_type"] != "text" {
        return None;
    }
    let mut content: Value = serde_json::from_str(received["content"].as_str()?).ok()?;
    let input = content["text"].take();
    let mut text = input.as_str()?.trim_start();
    if let Some(tag) = text.split_whitespace().next() {
        if tag.starts_with("@_user_") {
            let bot = connection.config("bot_open_id")?;
            let mentions = received["mentions"].as_array()?;
            if !mentions.iter().any(|mention| mention["key"] == tag && mention["id"]["open_id"] == bot) {
                return None;
            }
            text = text.strip_prefix(tag)?.trim_start();
        } else if received["chat_type"] != "p2p" {
            return None;
        }
    }
    if !matches!(received["chat_type"].as_str(), Some("p2p" | "group")) {
        return None;
    }
    let text = command_text(text, &format!("/{}", connection.command()?))?;
    let id = valid_id(&header["event_id"], "")?;
    let message_id = valid_id(&received["message_id"], "om_")?;
    let thread = valid_id(&received["thread_id"], "omt_");
    let reply = if connection.allows(Capability::ReplyText) {
        Some(serde_json::to_string(&(&chat, &message_id, thread.is_some())).ok()?)
    } else {
        None
    };
    let mut fields = IntegrationFields::from([("chat_id".into(), chat), ("message_id".into(), message_id.clone())]);
    if let Some(thread) = thread {
        fields.insert("thread_id".into(), thread);
    }
    let mut event = message(id, "message.command", message_id, fields, sender, text, reply);
    event.occurred_at_ms = received["create_time"].as_str().and_then(|time| time.parse().ok());
    Some(event)
}

pub(super) async fn send_custom(connection: &Connection, request: IntegrationPluginSend) -> Result<Outcome, Outcome> {
    if request.target.is_none_or(|t| !t.is_empty()) || request.text.to_ascii_lowercase().contains("<at") {
        return Err(Outcome::Failed);
    }
    let hook = custom_hook(connection).ok_or(Outcome::Failed)?;
    let secret = connection.secret("signing_secret").ok_or(Outcome::Failed)?;
    let timestamp = SystemTime::now().duration_since(UNIX_EPOCH).map_err(|_| Outcome::Failed)?.as_secs().to_string();
    let key = hmac::Key::new(hmac::HMAC_SHA256, format!("{timestamp}\n{secret}").as_bytes());
    let signature = STANDARD.encode(hmac::sign(&key, b""));
    let body = json!({"timestamp":timestamp, "sign":signature, "msg_type":"text", "content":{"text":request.text}});
    let response =
        connection.api.request(HOST, &format!("/open-apis/bot/v2/hook/{hook}"), None, Some(body), true).await?;
    let code = custom_code(&response.data);
    if response.status.is_success() && code == Some(0) {
        return Ok(Outcome::Sent { external_id: None });
    }
    Err(feishu_failure(code, response.status.is_success()))
}

pub(super) async fn send_app(connection: &Connection, request: IntegrationPluginSend) -> Result<Outcome, Outcome> {
    if request.text.to_ascii_lowercase().contains("<at") {
        return Err(Outcome::Failed);
    }
    let chat = connection.config("chat_id").ok_or(Outcome::Failed)?;
    let content = json!({"text":request.text}).to_string();
    let mut body = json!({"msg_type":"text", "content":content});
    if request.delivery_id.len() <= 50 {
        body["uuid"] = json!(request.delivery_id);
    }
    let path = if let Some(reference) = request.reply_ref {
        let (reply_chat, message, thread): (String, String, bool) =
            serde_json::from_str(&reference).map_err(|_| Outcome::Failed)?;
        if reply_chat != chat || !message.starts_with("om_") || !token(&message, 128) {
            return Err(Outcome::Failed);
        }
        body["reply_in_thread"] = json!(thread);
        format!("/open-apis/im/v1/messages/{message}/reply")
    } else {
        let target = request.target.ok_or(Outcome::Failed)?;
        if target.len() != 1 || target.get("chat_id").map(String::as_str) != Some(chat) {
            return Err(Outcome::Failed);
        }
        body["receive_id"] = json!(chat);
        "/open-apis/im/v1/messages?receive_id_type=chat_id".into()
    };
    let app_id = connection.config("app_id").ok_or(Outcome::Failed)?;
    let secret = connection.secret("app_secret").ok_or(Outcome::Failed)?;
    let auth = connection
        .api
        .request(
            HOST,
            "/open-apis/auth/v3/tenant_access_token/internal",
            None,
            Some(json!({"app_id":app_id, "app_secret":secret})),
            false,
        )
        .await?;
    let auth_code = auth.data["code"].as_i64();
    if auth.status.is_success() && auth_code.is_none() {
        return Err(retry_after(None));
    }
    if auth_code != Some(0) {
        return Err(feishu_failure(auth_code, false));
    }
    let token = auth.data["tenant_access_token"]
        .as_str()
        .filter(|token| token.starts_with("t-") && token.len() > 2)
        .ok_or_else(|| retry_after(None))?;
    let res = connection.api.request(HOST, &path, Some(token), Some(body), true).await?;
    let code = res.data["code"].as_i64();
    if res.status.is_success() && code == Some(0) {
        return valid_id(&res.data["data"]["message_id"], "om_").map(sent).ok_or(Outcome::Uncertain);
    }
    Err(feishu_failure(code, res.status.is_success()))
}

fn custom_code(data: &Value) -> Option<i64> {
    match (data.get("code"), data.get("StatusCode")) {
        (Some(code), Some(legacy)) => {
            let code = code.as_i64()?;
            (legacy.as_i64()? == code).then_some(code)
        }
        (code, legacy) => code.or(legacy)?.as_i64(),
    }
}

fn feishu_failure(code: Option<i64>, may_have_sent: bool) -> Outcome {
    match code {
        Some(11232 | 11233 | 230020 | 230049 | 99991400) => retry_after(None),
        // 应用身份、令牌或发信权限被拒绝。原帖和聊天的错误只影响本次投递。
        Some(
            10005 | 10014 | 10015 | 19021 | 19022 | 230006 | 230027 | 99991662 | 99991663 | 99991665 | 99991668
            | 99991672 | 99991673 | 99991676,
        ) => Outcome::Unauthorized,
        None if may_have_sent => Outcome::Uncertain,
        _ => Outcome::Failed,
    }
}
