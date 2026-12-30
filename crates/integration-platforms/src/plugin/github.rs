//! GitHub 的签名结构化事件和 GitHub App 评论回信。

use std::time::{SystemTime, UNIX_EPOCH};

use anycon_protocol::integration::{
    IntegrationEvent, IntegrationFields, IntegrationPluginSend, IntegrationPluginSendResult as Outcome,
};
use base64::{
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
    Engine,
};
use http::{HeaderMap, StatusCode};
use ring::{
    rand::SystemRandom,
    signature::{RsaKeyPair, RSA_PKCS1_SHA256},
};
use serde_json::{json, Value};

use super::{command_text, message, positive_id, positive_number, signal, Capability, Connection};
use crate::{api::sent, header};

pub(super) fn account(connection: &Connection) -> Option<String> {
    let repo = connection.config("repository_id").and_then(positive_number)?;
    let install = connection.config("installation_id").unwrap_or("");
    if !install.is_empty() {
        positive_number(install)?;
    }
    if connection.allows(Capability::ReceiveHttp) {
        connection.secret("webhook_secret")?;
        connection.command()?;
    }
    if connection.allows(Capability::ReplyText) {
        positive_number(install)?;
        connection.config("app_id").and_then(positive_number)?;
        repo_name(connection.config("repository")?)?;
        private_key(connection.secret("app_private_key")?)?;
    }
    Some(format!("{repo}:{install}"))
}

pub(super) fn event(connection: &Connection, headers: &HeaderMap, data: &Value) -> Option<IntegrationEvent> {
    let repository = positive_id(&data["repository"]["id"])?;
    if connection.config("repository_id")? != repository {
        return None;
    }
    if let Some(install) = connection.config("installation_id") {
        if positive_id(&data["installation"]["id"])? != install {
            return None;
        }
    }
    if let Some(repository) = connection.config("repository") {
        if !data["repository"]["full_name"].as_str()?.eq_ignore_ascii_case(repository) {
            return None;
        }
    }
    let id = header(headers, "x-github-delivery").ok()?.to_owned();
    let action = data["action"].as_str()?;
    let mut fields = IntegrationFields::from([("repository_id".into(), repository)]);
    match (header(headers, "x-github-event").ok()?, action) {
        ("workflow_run", "completed") => {
            let run = &data["workflow_run"];
            let run_id = positive_id(&run["id"])?;
            let attempt = positive_id(&run["run_attempt"])?;
            let conclusion = run["conclusion"].as_str()?;
            if !matches!(
                conclusion,
                "success"
                    | "failure"
                    | "cancelled"
                    | "neutral"
                    | "skipped"
                    | "timed_out"
                    | "action_required"
                    | "stale"
                    | "startup_failure"
            ) {
                return None;
            }
            fields.insert("workflow_id".into(), positive_id(&run["workflow_id"])?);
            fields.insert("run_id".into(), run_id.clone());
            fields.insert("run_attempt".into(), attempt.clone());
            fields.insert("conclusion".into(), conclusion.to_owned());
            Some(signal(id, "workflow_run.completed", format!("run:{run_id}:{attempt}"), fields))
        }
        ("pull_request", "opened" | "reopened" | "closed") => {
            let pr = &data["pull_request"];
            let pr_id = positive_id(&pr["id"])?;
            let name = match action {
                "opened" => "pull_request.opened",
                "reopened" => "pull_request.reopened",
                "closed" if pr["merged"].as_bool()? => "pull_request.merged",
                _ => "pull_request.closed",
            };
            let revision = pr["updated_at"].as_str().filter(|v| v.len() <= 40 && v.is_ascii())?;
            fields.insert("number".into(), positive_id(&data["number"])?);
            Some(signal(id, name, format!("pr:{pr_id}:{name}:{revision}"), fields))
        }
        ("pull_request_review", "submitted") => {
            let review = &data["review"];
            let review_id = positive_id(&review["id"])?;
            let state = review["state"].as_str()?;
            if !matches!(state, "approved" | "changes_requested" | "commented" | "dismissed" | "pending") {
                return None;
            }
            fields.insert("number".into(), positive_id(&data["pull_request"]["number"])?);
            fields.insert("state".into(), state.to_owned());
            Some(signal(id, "pull_request_review.submitted", format!("review:{review_id}"), fields))
        }
        ("issue_comment", "created") => {
            let comment = &data["comment"];
            let author = &comment["user"];
            let sender = positive_id(&author["id"])?;
            if data["sender"]["type"] != "User"
                || author["type"] != "User"
                || positive_id(&data["sender"]["id"])? != sender
                || !connection.sender_allowed(&sender)
            {
                return None;
            }
            let issue_number = positive_id(&data["issue"]["number"])?;
            let comment_id = positive_id(&comment["id"])?;
            let command = format!("/{}", connection.command()?);
            let text = command_text(comment["body"].as_str()?, &command)?;
            fields.insert("number".into(), issue_number.clone());
            fields.insert("comment_id".into(), comment_id.clone());
            let reply = connection.allows(Capability::ReplyText).then_some(issue_number);
            Some(message(id, "issue_comment.created", format!("comment:{comment_id}"), fields, sender, text, reply))
        }
        _ => None,
    }
}

fn repo_name(value: &str) -> Option<(&str, &str)> {
    let (owner, repo) = value.split_once('/')?;
    let valid = |component: &str| {
        !component.is_empty()
            && component.len() <= 100
            && component != "."
            && component != ".."
            && component.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
    };
    (valid(owner) && valid(repo)).then_some((owner, repo))
}

fn private_key(pem: &str) -> Option<RsaKeyPair> {
    let mut lines = pem.lines();
    let begin = lines.next()?;
    let (end, pkcs8) = match begin {
        "-----BEGIN RSA PRIVATE KEY-----" => ("-----END RSA PRIVATE KEY-----", false),
        "-----BEGIN PRIVATE KEY-----" => ("-----END PRIVATE KEY-----", true),
        _ => return None,
    };
    let encoded: String = lines.by_ref().take_while(|line| *line != end).collect();
    let der = STANDARD.decode(encoded).ok()?;
    if pkcs8 {
        RsaKeyPair::from_pkcs8(&der).ok()
    } else {
        RsaKeyPair::from_der(&der).ok()
    }
}

fn app_jwt(id: &str, key: &RsaKeyPair) -> Option<String> {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
    let header = URL_SAFE_NO_PAD.encode(br#"{"alg":"RS256","typ":"JWT"}"#);
    let claims =
        URL_SAFE_NO_PAD.encode(json!({"iat": now.saturating_sub(60), "exp": now + 480, "iss": id}).to_string());
    let signed = format!("{header}.{claims}");
    let mut signature = vec![0; key.public().modulus_len()];
    key.sign(&RSA_PKCS1_SHA256, &SystemRandom::new(), signed.as_bytes(), &mut signature).ok()?;
    Some(format!("{signed}.{}", URL_SAFE_NO_PAD.encode(signature)))
}

pub(super) async fn reply(connection: &Connection, request: IntegrationPluginSend) -> Result<Outcome, Outcome> {
    let repo_id = connection.config("repository_id").and_then(positive_number).ok_or(Outcome::Failed)?;
    let repo = connection.config("repository").ok_or(Outcome::Failed)?;
    let reply_ref = request.reply_ref.as_deref().ok_or(Outcome::Failed)?;
    let comment_path = comment_path(repo, reply_ref).ok_or(Outcome::Failed)?;
    let app_id = connection.config("app_id").ok_or(Outcome::Failed)?;
    let installation = connection.config("installation_id").ok_or(Outcome::Failed)?;
    let key = connection.secret("app_private_key").and_then(private_key).ok_or(Outcome::Failed)?;
    let jwt = app_jwt(app_id, &key).ok_or(Outcome::Failed)?;
    let (token_path, token_body) = installation_request(installation, repo_id);
    let auth = connection.api.request("api.github.com", &token_path, Some(&jwt), Some(token_body), false).await?;
    let token =
        auth.data["token"].as_str().filter(|token| !token.is_empty()).ok_or_else(|| crate::api::retry_after(None))?;
    let res = connection
        .api
        .request("api.github.com", &comment_path, Some(token), Some(json!({"body": request.text})), true)
        .await?;
    if res.status != StatusCode::CREATED {
        return Err(Outcome::Uncertain);
    }
    positive_id(&res.data["id"]).map(sent).ok_or(Outcome::Uncertain)
}

fn installation_request(installation: &str, repo_id: u64) -> (String, Value) {
    (
        format!("/app/installations/{installation}/access_tokens"),
        json!({"repository_ids": [repo_id], "permissions": {"issues": "write"}}),
    )
}

fn comment_path(repository: &str, reply: &str) -> Option<String> {
    let (owner, repo) = repo_name(repository)?;
    let number = positive_number(reply)?;
    Some(format!("/repos/{owner}/{repo}/issues/{number}/comments"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn github_reply_uses_a_repository_scoped_issues_token_and_fixed_comment_path() {
        let (path, body) = installation_request("672", 12);
        assert_eq!(path, "/app/installations/672/access_tokens");
        assert_eq!(body, json!({"repository_ids":[12],"permissions":{"issues":"write"}}));
        assert_eq!(comment_path("a/repository", "42").as_deref(), Some("/repos/a/repository/issues/42/comments"));
        assert!(comment_path("elsewhere/../", "42").is_none());
        assert!(comment_path("a/repository", "42/comments?another=true").is_none());
        assert!(comment_path("a/repository", "https://example.test/issue/42").is_none());
    }
}
