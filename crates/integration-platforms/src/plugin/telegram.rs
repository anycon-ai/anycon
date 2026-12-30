//! Telegram Bot API 的群命令、私聊和原消息回复。

use anycon_protocol::integration::{
    IntegrationEvent, IntegrationFields, IntegrationPluginSend, IntegrationPluginSendResult as Outcome,
};
use http::Uri;
use serde_json::{json, Value};

use super::{command_text, message, positive_id, positive_number, token, Capability, Connection};
use crate::api::{retry_after, sent, Api};

fn chat_id(value: &str) -> Option<i64> {
    value.parse::<i64>().ok().filter(|id| *id != 0 && id.to_string() == value)
}

fn thread_id(connection: &Connection) -> Option<u64> {
    connection.config("thread_id").and_then(positive_number)
}

fn bot_token(connection: &Connection) -> Option<&str> {
    let token_value = connection.secret("bot_token")?;
    (token_bot_id(token_value)? == connection.config("bot_id")?).then_some(token_value)
}

fn token_bot_id(value: &str) -> Option<&str> {
    let (id, secret) = value.split_once(':')?;
    positive_number(id)?;
    token(secret, 128).then_some(id)
}

#[derive(Debug, thiserror::Error)]
pub enum TelegramSetupError {
    #[error("Provide a node HTTPS callback address and valid Telegram credentials in JSON on standard input.")]
    Invalid,
    #[error("This bot already has a callback. Confirm the change with --replace-existing to replace it.")]
    Existing,
    #[error("Telegram could not confirm the operation. Check the credentials and webhook status in Telegram.")]
    Platform,
}

/// 将节点已经配置的 HTTPS 回调登记在 Telegram。平台响应不进入错误文字。
pub async fn configure_webhook(
    callback: &str,
    bot: &str,
    secret: &str,
    replace: bool,
) -> Result<(), TelegramSetupError> {
    let uri = callback.parse::<Uri>().map_err(|_| TelegramSetupError::Invalid)?;
    if uri.scheme_str() != Some("https")
        || uri.host().is_none()
        || uri.query().is_some()
        || callback.contains('#')
        || uri.authority().is_none_or(|authority| authority.as_str().contains('@'))
        || !uri.path().strip_prefix("/hooks/v1/").is_some_and(|path| token(path, 128))
        || token_bot_id(bot).is_none()
        || !token(secret, 256)
    {
        return Err(TelegramSetupError::Invalid);
    }
    let api = Api::new();
    if !replace {
        let result = api
            .request("api.telegram.org", &format!("/bot{bot}/getWebhookInfo"), None, None, false)
            .await
            .map_err(|_| TelegramSetupError::Platform)?;
        let current = result.data["result"]["url"]
            .as_str()
            .filter(|_| result.data["ok"] == true)
            .ok_or(TelegramSetupError::Platform)?;
        if !current.is_empty() {
            return Err(TelegramSetupError::Existing);
        }
    }
    let body =
        json!({"url":callback, "secret_token":secret, "allowed_updates":["message"], "drop_pending_updates":false});
    let result = api
        .request("api.telegram.org", &format!("/bot{bot}/setWebhook"), None, Some(body), true)
        .await
        .map_err(|_| TelegramSetupError::Platform)?;
    if result.data["ok"] == true && result.data["result"] == true {
        Ok(())
    } else {
        Err(TelegramSetupError::Platform)
    }
}

pub(super) fn account(connection: &Connection) -> Option<String> {
    let bot_id = connection.config("bot_id")?;
    positive_number(bot_id)?;
    let chat = connection.config("chat_id").and_then(chat_id)?;
    if connection.config("thread_id").is_some() && (chat.is_positive() || thread_id(connection).is_none()) {
        return None;
    }
    if connection.allows(Capability::ReceiveHttp) {
        if !token(connection.secret("secret_token")?, 256) || connection.config("allowed_senders").is_none() {
            return None;
        }
        connection.command()?;
        if chat.is_negative() && !token(connection.config("bot_username")?, 32) {
            return None;
        }
    }
    if connection.allows(Capability::SendText) || connection.allows(Capability::ReplyText) {
        bot_token(connection)?;
    }
    Some(bot_id.to_owned())
}

pub(super) fn event(connection: &Connection, update: &Value) -> Option<IntegrationEvent> {
    let id = update["update_id"].as_u64()?.to_string();
    let received = &update["message"];
    let chat = received["chat"]["id"].as_i64()?;
    if Some(chat) != connection.config("chat_id").and_then(chat_id) {
        return None;
    }
    // 普通超级群的回复也带 `message_thread_id`，只有 `is_topic_message` 为真才是话题消息。
    let thread = if received["is_topic_message"] == true {
        Some(received["message_thread_id"].as_u64().filter(|id| *id > 0)?)
    } else {
        None
    };
    if thread != thread_id(connection)
        || received.get("sender_chat").is_some()
        || received.get("forward_origin").is_some()
    {
        return None;
    }
    let author = &received["from"];
    if author["is_bot"].as_bool()? {
        return None;
    }
    let sender = positive_id(&author["id"])?;
    if sender == connection.config("bot_id")? || !connection.sender_allowed(&sender) {
        return None;
    }
    let command = connection.command()?;
    let input = received["text"].as_str()?;
    let text = match received["chat"]["type"].as_str()? {
        "private" => command_text(input, &format!("/{command}"))?,
        "group" | "supergroup" => {
            let username = connection.config("bot_username")?;
            let lower = input.split_whitespace().next()?.to_ascii_lowercase();
            if lower != format!("/{command}@{}", username.to_ascii_lowercase()) {
                return None;
            }
            command_text(input, input.split_whitespace().next()?)?
        }
        _ => return None,
    };
    let message_id = received["message_id"].as_u64().filter(|id| *id > 0)?;
    let mut fields =
        IntegrationFields::from([("chat_id".into(), chat.to_string()), ("message_id".into(), message_id.to_string())]);
    if let Some(thread) = thread {
        fields.insert("thread_id".into(), thread.to_string());
    }
    let reply = if connection.allows(Capability::ReplyText) {
        Some(serde_json::to_string(&(chat, thread, message_id)).ok()?)
    } else {
        None
    };
    let mut event = message(id, "message.command", format!("{chat}:{message_id}"), fields, sender, text, reply);
    event.occurred_at_ms = received["date"].as_u64().and_then(|v| v.checked_mul(1000));
    Some(event)
}

pub(super) async fn send(connection: &Connection, request: IntegrationPluginSend) -> Result<Outcome, Outcome> {
    if request.text.chars().count() > 4096 {
        return Err(Outcome::Failed);
    }
    let chat = connection.config("chat_id").and_then(chat_id).ok_or(Outcome::Failed)?;
    let thread = thread_id(connection);
    let mut body = json!({"chat_id": chat, "text": request.text, "link_preview_options": {"is_disabled": true}});
    if let Some(thread) = thread {
        body["message_thread_id"] = json!(thread);
    }
    let reply_to = if let Some(reference) = request.reply_ref {
        let (reply_chat, reply_thread, message_id): (i64, Option<u64>, u64) =
            serde_json::from_str(&reference).map_err(|_| Outcome::Failed)?;
        if reply_chat != chat || reply_thread != thread || message_id == 0 {
            return Err(Outcome::Failed);
        }
        body["reply_parameters"] = json!({"message_id": message_id, "allow_sending_without_reply": false});
        Some(message_id)
    } else {
        let target = request.target.ok_or(Outcome::Failed)?;
        if target.len() != 1 + usize::from(thread.is_some())
            || target.get("chat_id").and_then(|s| chat_id(s)) != Some(chat)
            || target.get("thread_id").and_then(|s| positive_number(s)) != thread
        {
            return Err(Outcome::Failed);
        }
        None
    };
    let token = bot_token(connection).ok_or(Outcome::Failed)?;
    let response =
        connection.api.request("api.telegram.org", &format!("/bot{token}/sendMessage"), None, Some(body), true).await?;
    if response.data["ok"] == true {
        let message = &response.data["result"];
        // 指定话题时响应须是同一话题。未指定时响应不能落在话题里，回复串标识不算话题。
        let misplaced = match thread {
            Some(thread) => message["message_thread_id"].as_u64() != Some(thread),
            None => message["is_topic_message"] == true,
        };
        if message["chat"]["id"].as_i64() != Some(chat)
            || misplaced
            || reply_to.is_some_and(|id| message["reply_to_message"]["message_id"].as_u64() != Some(id))
        {
            return Err(Outcome::Uncertain);
        }
        return positive_id(&message["message_id"]).map(sent).ok_or(Outcome::Uncertain);
    }
    Err(match response.data["error_code"].as_u64() {
        Some(429) => retry_after(response.data.pointer("/parameters/retry_after").and_then(Value::as_u64)),
        Some(401 | 403) => Outcome::Unauthorized,
        Some(400..=499) => Outcome::Failed,
        _ => Outcome::Uncertain,
    })
}
