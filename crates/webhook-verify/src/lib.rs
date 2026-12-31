//! 平台 Webhook 回调的验签和分类，供独立托管接收服务和官方平台插件仓库复用。

use std::collections::BTreeMap;

use aes::cipher::{block_padding::Pkcs7, BlockModeDecrypt, KeyIvInit};
use base64::{engine::general_purpose::STANDARD, Engine};
use http::HeaderMap;
use ring::hmac;
use serde_json::Value;
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

/// 回调请求体的字节上限。
pub const BODY_LIMIT: usize = 1024 * 1024;
const FEISHU_SKEW_MS: u64 = 5 * 60 * 1000;

/// 只含分类的验证结果，不带事件内容。
#[derive(Debug, PartialEq, Eq)]
pub enum Verification {
    Event,
    Ignore,
    Challenge(String),
}

/// 固定分类，不含平台数据或秘密。
#[derive(Debug, thiserror::Error)]
pub enum PlatformError {
    #[error("unsupported webhook verifier")]
    Unsupported,
    #[error("webhook is not authenticated")]
    Authentication,
    #[error("invalid webhook format")]
    Format,
}

/// 验证通过后的结果，事件带解析（飞书为解密）后的 JSON。
pub enum Verified {
    Event(Value),
    Ignore,
    Challenge(String),
}

/// 按连接的验证配置处理原始请求。托管方只需要知道验证结果。
pub fn verify_webhook(
    platform: &str,
    secrets: &BTreeMap<String, String>,
    headers: &HeaderMap,
    body: &[u8],
    received_at_ms: u64,
) -> Result<Verification, PlatformError> {
    if optional_header(headers, "content-type")?.is_none() {
        return Err(PlatformError::Format);
    }
    match verify(platform, secrets, headers, body, received_at_ms)? {
        Verified::Event(data) => {
            drop(data);
            Ok(Verification::Event)
        }
        Verified::Ignore => Ok(Verification::Ignore),
        Verified::Challenge(challenge) => Ok(Verification::Challenge(challenge)),
    }
}

/// 验签并解析原始请求。不要求带 `content-type`，带了就必须是 JSON。
pub fn verify(
    platform: &str,
    secrets: &BTreeMap<String, String>,
    headers: &HeaderMap,
    body: &[u8],
    received_at_ms: u64,
) -> Result<Verified, PlatformError> {
    if body.len() > BODY_LIMIT || headers.contains_key("content-encoding") {
        return Err(PlatformError::Format);
    }
    if optional_header(headers, "content-type")?
        .is_some_and(|s| !s.split(';').next().unwrap_or("").trim().eq_ignore_ascii_case("application/json"))
    {
        return Err(PlatformError::Format);
    }
    match platform {
        "github" | "github.hmac.v1" => verify_github(secrets, headers, body),
        "feishu-app" | "feishu.events.v1" => verify_feishu(secrets, headers, body, received_at_ms),
        "telegram" | "telegram.token.v1" => verify_telegram(secrets, headers, body),
        _ => Err(PlatformError::Unsupported),
    }
}

fn verify_github(
    secrets: &BTreeMap<String, String>,
    headers: &HeaderMap,
    body: &[u8],
) -> Result<Verified, PlatformError> {
    let signature = header(headers, "x-hub-signature-256")?
        .strip_prefix("sha256=")
        .and_then(decode_hash)
        .ok_or(PlatformError::Authentication)?;
    let key = hmac::Key::new(hmac::HMAC_SHA256, secret(secrets, "webhook_secret")?.as_bytes());
    hmac::verify(&key, body, &signature).map_err(|_| PlatformError::Authentication)?;
    let event = header(headers, "x-github-event")?;
    let delivery = header(headers, "x-github-delivery")?;
    if delivery.len() != 36 || !delivery.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-') {
        return Err(PlatformError::Format);
    }
    let data = json_object(body)?;
    match event {
        "ping" if data["hook_id"].is_u64() && data["zen"].is_string() => Ok(Verified::Ignore),
        "pull_request" | "pull_request_review" | "workflow_run" | "issue_comment" => Ok(Verified::Event(data)),
        _ => Ok(Verified::Ignore),
    }
}

fn verify_feishu(
    secrets: &BTreeMap<String, String>,
    headers: &HeaderMap,
    body: &[u8],
    received_at_ms: u64,
) -> Result<Verified, PlatformError> {
    let encrypt_key = secret(secrets, "encrypt_key")?;
    let signed = if let Some(signature) = optional_header(headers, "x-lark-signature")? {
        let timestamp = header(headers, "x-lark-request-timestamp")?;
        let nonce = header(headers, "x-lark-request-nonce")?;
        let signed_at_ms = timestamp.parse::<u64>().ok().and_then(|v| v.checked_mul(1000));
        if !signed_at_ms.is_some_and(|v| v.abs_diff(received_at_ms) <= FEISHU_SKEW_MS) || nonce.len() > 128 {
            return Err(PlatformError::Authentication);
        }
        let expected = Sha256::new()
            .chain_update(timestamp)
            .chain_update(nonce)
            .chain_update(encrypt_key)
            .chain_update(body)
            .finalize();
        let signature = decode_hash(signature).ok_or(PlatformError::Authentication)?;
        if !bool::from(expected[..].ct_eq(&signature)) {
            return Err(PlatformError::Authentication);
        }
        true
    } else {
        false
    };
    let outer = json_object(body)?;
    let encrypted = outer.get("encrypt").and_then(Value::as_str);
    let has_encryption = encrypted.is_some();
    let data = match encrypted {
        Some(ciphertext) => decrypt_feishu(encrypt_key, ciphertext)?,
        None => outer,
    };
    let token = secret(secrets, "verification_token")?.as_bytes();
    if data["type"] == "url_verification" {
        let received = data["token"].as_str().ok_or(PlatformError::Authentication)?;
        if !bool::from(token.ct_eq(received.as_bytes())) {
            return Err(PlatformError::Authentication);
        }
        let challenge = data["challenge"]
            .as_str()
            .filter(|v| !v.is_empty() && v.len() <= 256 && v.bytes().all(|b| b.is_ascii_graphic()))
            .ok_or(PlatformError::Format)?;
        return Ok(Verified::Challenge(challenge.to_owned()));
    }
    if !signed || !has_encryption {
        return Err(PlatformError::Authentication);
    }
    let received = data.pointer("/header/token").and_then(Value::as_str).ok_or(PlatformError::Authentication)?;
    if !bool::from(token.ct_eq(received.as_bytes())) {
        return Err(PlatformError::Authentication);
    }
    if data["schema"] == "2.0" && data["header"]["event_type"] == "im.message.receive_v1" {
        Ok(Verified::Event(data))
    } else {
        Ok(Verified::Ignore)
    }
}

fn decrypt_feishu(key: &str, input: &str) -> Result<Value, PlatformError> {
    let mut encrypted = STANDARD.decode(input).map_err(|_| PlatformError::Authentication)?;
    if encrypted.len() < 32 {
        return Err(PlatformError::Authentication);
    }
    let (iv, ciphertext) = encrypted.split_at_mut(16);
    let decoder = cbc::Decryptor::<aes::Aes256>::new_from_slices(&Sha256::digest(key), iv)
        .map_err(|_| PlatformError::Authentication)?;
    let plaintext = decoder.decrypt_padded::<Pkcs7>(ciphertext).map_err(|_| PlatformError::Authentication)?;
    json_object(plaintext).map_err(|_| PlatformError::Authentication)
}

fn verify_telegram(
    secrets: &BTreeMap<String, String>,
    headers: &HeaderMap,
    body: &[u8],
) -> Result<Verified, PlatformError> {
    let expected = secret(secrets, "secret_token")?.as_bytes();
    let supplied = header(headers, "x-telegram-bot-api-secret-token")?;
    if !bool::from(expected.ct_eq(supplied.as_bytes())) {
        return Err(PlatformError::Authentication);
    }
    let data = json_object(body)?;
    if !data["update_id"].is_u64() {
        return Err(PlatformError::Format);
    }
    if data["message"].is_object() {
        Ok(Verified::Event(data))
    } else {
        Ok(Verified::Ignore)
    }
}

/// 取一项非空的验证密钥，缺少时按未认证处理。
pub fn secret<'a>(secrets: &'a BTreeMap<String, String>, key: &str) -> Result<&'a str, PlatformError> {
    secrets.get(key).map(String::as_str).filter(|s| !s.is_empty()).ok_or(PlatformError::Authentication)
}

/// 取一个必须出现且只出现一次的请求头。
pub fn header<'a>(headers: &'a HeaderMap, name: &str) -> Result<&'a str, PlatformError> {
    optional_header(headers, name)?.ok_or(PlatformError::Authentication)
}

fn optional_header<'a>(headers: &'a HeaderMap, name: &str) -> Result<Option<&'a str>, PlatformError> {
    let values = headers.get_all(name);
    let mut iter = values.iter();
    let Some(value) = iter.next() else {
        return Ok(None);
    };
    let value = value.to_str().map_err(|_| PlatformError::Format)?;
    if value.is_empty() || value.len() > 256 || iter.next().is_some() {
        return Err(PlatformError::Format);
    }
    Ok(Some(value))
}

fn json_object(data: &[u8]) -> Result<Value, PlatformError> {
    let value: Value = serde_json::from_slice(data).map_err(|_| PlatformError::Format)?;
    if !value.is_object() {
        return Err(PlatformError::Format);
    }
    Ok(value)
}

fn decode_hash(text: &str) -> Option<[u8; 32]> {
    let mut bytes = [0; 32];
    hex::decode_to_slice(text, &mut bytes).ok()?;
    Some(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use aes::cipher::BlockModeEncrypt;
    use serde_json::json;

    const TIME_MS: u64 = 1_700_000_000_000;

    fn secret_map(values: &[(&str, &str)]) -> BTreeMap<String, String> {
        values.iter().map(|(key, value)| (key.to_string(), value.to_string())).collect()
    }

    fn feishu_body(payload: Value, key: &str) -> Vec<u8> {
        let iv = [7; 16];
        let raw = payload.to_string();
        let mut buffer = vec![0; raw.len() + 16];
        buffer[..raw.len()].copy_from_slice(raw.as_bytes());
        let encrypted = cbc::Encryptor::<aes::Aes256>::new_from_slices(&Sha256::digest(key), &iv)
            .unwrap()
            .encrypt_padded::<Pkcs7>(&mut buffer, raw.len())
            .unwrap();
        json!({"encrypt": STANDARD.encode([iv.as_slice(), encrypted].concat())}).to_string().into_bytes()
    }

    #[test]
    fn feishu_verifies_signed_bytes_and_time_and_supports_url_challenge() {
        let key = "synthetic-encryption-key";
        let token = "synthetic-verification-token";
        let secrets = secret_map(&[("encrypt_key", key), ("verification_token", token)]);
        let event =
            feishu_body(json!({"schema":"2.0", "header":{"event_type":"im.message.receive_v1","token":token}}), key);
        let mut headers = HeaderMap::new();
        headers.insert("content-type", "application/json".parse().unwrap());
        headers.insert("x-lark-request-timestamp", "1700000000".parse().unwrap());
        headers.insert("x-lark-request-nonce", "nonce".parse().unwrap());
        assert!(verify_webhook("feishu.events.v1", &secrets, &headers, &event, TIME_MS).is_err());
        let signature =
            Sha256::new().chain_update(b"1700000000nonce").chain_update(key).chain_update(&event).finalize();
        headers.insert("x-lark-signature", hex::encode(signature).parse().unwrap());
        assert_eq!(
            verify_webhook("feishu.events.v1", &secrets, &headers, &event, TIME_MS).unwrap(),
            Verification::Event
        );
        assert!(verify_webhook("feishu.events.v1", &secrets, &headers, &event, TIME_MS + FEISHU_SKEW_MS + 1).is_err());
        let mut modified = event;
        modified.push(b' ');
        assert!(verify_webhook("feishu.events.v1", &secrets, &headers, &modified, TIME_MS).is_err());

        let challenge =
            feishu_body(json!({"type":"url_verification","token":token,"challenge":"synthetic-challenge"}), key);
        let mut challenge_headers = HeaderMap::new();
        challenge_headers.insert("content-type", "application/json".parse().unwrap());
        assert_eq!(
            verify_webhook("feishu.events.v1", &secrets, &challenge_headers, &challenge, TIME_MS).unwrap(),
            Verification::Challenge("synthetic-challenge".into())
        );
    }

    #[test]
    fn telegram_rejects_wrong_or_duplicate_secret_headers() {
        let secrets = secret_map(&[("secret_token", "synthetic-token")]);
        let mut headers = HeaderMap::new();
        headers.insert("content-type", "application/json".parse().unwrap());
        headers.insert("x-telegram-bot-api-secret-token", "wrong".parse().unwrap());
        let body = br#"{"update_id":28,"message":{"message_id":25}}"#;
        assert!(verify_webhook("telegram.token.v1", &secrets, &headers, body, TIME_MS).is_err());
        headers.insert("x-telegram-bot-api-secret-token", "synthetic-token".parse().unwrap());
        assert_eq!(
            verify_webhook("telegram.token.v1", &secrets, &headers, body, TIME_MS).unwrap(),
            Verification::Event
        );
        headers.append("x-telegram-bot-api-secret-token", "another".parse().unwrap());
        assert!(verify_webhook("telegram.token.v1", &secrets, &headers, body, TIME_MS).is_err());
    }

    #[test]
    fn hosted_verification_requires_one_json_content_type() {
        let secrets = secret_map(&[("secret_token", "synthetic-token")]);
        let body = br#"{"update_id":28,"message":{"message_id":25}}"#;
        let mut headers = HeaderMap::new();
        headers.insert("x-telegram-bot-api-secret-token", "synthetic-token".parse().unwrap());
        assert!(verify_webhook("telegram.token.v1", &secrets, &headers, body, TIME_MS).is_err());
        headers.insert("content-type", "text/plain".parse().unwrap());
        assert!(verify_webhook("telegram.token.v1", &secrets, &headers, body, TIME_MS).is_err());
        headers.insert("content-type", "application/json; charset=utf-8".parse().unwrap());
        assert_eq!(
            verify_webhook("telegram.token.v1", &secrets, &headers, body, TIME_MS).unwrap(),
            Verification::Event
        );
        headers.append("content-type", "application/json".parse().unwrap());
        assert!(verify_webhook("telegram.token.v1", &secrets, &headers, body, TIME_MS).is_err());
    }
}
