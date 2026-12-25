//! 读登录账号的用量窗口（docs/spec/daemon.md § 5.8），不开 thread、不发模型请求。
//!
//! 起一个 `codex app-server`，`initialize` → `account/read` → `account/rateLimits/read`，然后关掉。Codex 自己带着登录凭证
//! 去问服务端，daemon 不碰凭证。实测 0.179.0：约 4 秒。

use anycon_agent_api::{AdapterError, ProbeContext, Result};
use anycon_protocol::UsageWindow;

use crate::common::effective_env;

use super::probe::{query_app_server, Wants};
use super::process;
use super::wire::{RateLimitSnapshot, RateLimitsRead};

/// `account/read` 说是 ChatGPT 登录：只有这种账号有用量窗口。
const CHATGPT: &str = "chatgpt";

pub(super) async fn read(ctx: &ProbeContext) -> Result<Vec<UsageWindow>> {
    let env = effective_env(ctx);
    let probed = ctx.previous.as_ref().and_then(|p| p.path.as_deref());
    let (program, prefix) = process::resolve_program(&ctx.config, probed, &env)?;
    let wants = Wants { account: true, usage: true, ..Wants::default() };
    let data = query_app_server(&program, &prefix, &env, &ctx.scratch_dir, ctx.deadline, wants)
        .await
        .map_err(AdapterError::Protocol)?;
    if let Some(usage) = &data.usage {
        return Ok(account_windows(usage));
    }
    // API key、Bedrock、自定义提供方的账号没有用量窗口，Codex 用错误回答；别的错误才是读不到
    if data.account.is_some_and(|a| a.account_type.as_deref() != Some(CHATGPT)) {
        return Ok(vec![]);
    }
    Err(AdapterError::Protocol(data.usage_error.unwrap_or_else(|| "account/rateLimits/read gave nothing".into())))
}

/// 账号级的桶在前，后面是各个模型自己的桶（`normalModelSlug`）；别的桶分不清算什么，不报。
fn account_windows(usage: &RateLimitsRead) -> Vec<UsageWindow> {
    let main = &usage.rate_limits;
    let scoped = usage.rate_limits_by_limit_id.iter().flat_map(|m| m.values());
    std::iter::once(main)
        .filter(|b| b.normal_model_slug.is_none())
        .chain(scoped.filter(|b| b.normal_model_slug.is_some()))
        .flat_map(windows)
        .collect()
}

/// 一个计量桶的窗口：`primary` 在前、`secondary` 在后。按模型的桶带上模型名。
pub(super) fn windows(bucket: &RateLimitSnapshot) -> impl Iterator<Item = UsageWindow> + '_ {
    [bucket.primary.as_ref(), bucket.secondary.as_ref()].into_iter().flatten().map(|w| UsageWindow {
        window_minutes: w.window_duration_mins.filter(|m| *m > 0).map(|m| m as u64),
        used_percent: w.used_percent.clamp(0, i64::from(u32::MAX)) as u32,
        resets_at_ms: w.resets_at.filter(|t| *t > 0).map(|t| (t as u64).saturating_mul(1000)),
        model: bucket.normal_model_slug.clone(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_account_bucket_comes_first_and_model_buckets_carry_their_model() {
        let bucket = |id: &str, slug: Option<&str>, used: i64| {
            json!({ "limitId": id, "normalModelSlug": slug,
                "primary": { "usedPercent": used, "windowDurationMins": 10080, "resetsAt": 1799366400 }, "secondary": null })
        };
        let read: RateLimitsRead = serde_json::from_value(json!({
            "rateLimits": bucket("codex", None, 26),
            "rateLimitsByLimitId": {
                "a_luna": bucket("a_luna", Some("gpt-6-luna"), 4),
                "codex": bucket("codex", None, 26),
                "other": bucket("other", None, 99),
            },
        }))
        .unwrap();
        let got = account_windows(&read);
        assert_eq!(
            got.iter().map(|w| (w.model.as_deref(), w.used_percent)).collect::<Vec<_>>(),
            [(None, 26), (Some("gpt-6-luna"), 4)]
        );
        assert_eq!((got[0].window_minutes, got[0].resets_at_ms), (Some(10_080), Some(1_799_366_400_000)));
        // 老版本没有 `rateLimitsByLimitId`
        let old: RateLimitsRead = serde_json::from_value(json!({ "rateLimits": bucket("codex", None, 26) })).unwrap();
        assert_eq!(account_windows(&old).len(), 1);
    }
}
