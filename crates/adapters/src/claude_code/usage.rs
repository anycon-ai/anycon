//! 读登录账号的用量窗口（docs/spec/daemon.md § 5.8），不开会话、不发模型请求。
//!
//! 起一个和取模型清单一样的 `claude` 进程（不拉起 MCP server、不跑 hooks、不写会话记录），发 `initialize` 和控制请求
//! `get_usage { skip_behaviors: true }`，取回执里的 `rate_limits`，然后关掉进程。CLI 自己带着登录凭证去问服务端，
//! daemon 不碰凭证。实测 2.1.354：约 4 秒，`session.total_cost_usd` 为 0。
//!
//! 回执里的占用是 0–100 的百分比，恢复时间是 RFC 3339 文字；会话里的 `rate_limit_event` 用的是 0–1 的比例和 Unix 秒。

use anycon_agent_api::{AdapterError, ProbeContext, Result};
use anycon_protocol::UsageWindow;
use serde_json::{json, Value};
use time::{format_description::well_known::Rfc3339, OffsetDateTime};

use crate::common::effective_env;

use super::probe::{control_query, ControlQuery};
use super::process;

const REQUEST_ID: &str = "anycon-usage";
const FIVE_HOURS: u64 = 300;
const ONE_WEEK: u64 = 10_080;

pub(super) async fn read(ctx: &ProbeContext) -> Result<Vec<UsageWindow>> {
    let env = effective_env(ctx);
    let probed = ctx.previous.as_ref().and_then(|p| p.path.as_deref());
    let (program, prefix) = process::resolve_program(&ctx.config, probed, &env)?;
    let requests = [
        json!({ "type": "control_request", "request_id": "anycon-usage-init", "request": { "subtype": "initialize" } }),
        // `skip_behaviors`：不要「什么在消耗额度」的分析，那一项要扫本机的会话记录
        json!({
            "type": "control_request",
            "request_id": REQUEST_ID,
            "request": { "subtype": "get_usage", "skip_behaviors": true },
        }),
    ];
    let query = ControlQuery { what: "get_usage", requests: &requests, parse: parse_response };
    control_query(&program, &prefix, &env, &ctx.scratch_dir, ctx.deadline, query).await.map_err(AdapterError::Protocol)
}

/// `get_usage` 的回执；不是我们那个请求的回执给 `None`。
fn parse_response(line: &str) -> Option<std::result::Result<Vec<UsageWindow>, String>> {
    let v: Value = serde_json::from_str(line).ok()?;
    if v["type"] != "control_response" || v["response"]["request_id"] != REQUEST_ID {
        return None;
    }
    let r = &v["response"];
    if r["subtype"] == "error" {
        return Some(Err(format!("get_usage failed: {}", r["error"].as_str().unwrap_or("unknown error"))));
    }
    let body = &r["response"];
    let limits = &body["rate_limits"];
    if limits.is_object() {
        return Some(Ok(windows(limits)));
    }
    // 不是订阅登录（API key、Bedrock…）的账号没有用量窗口；说有却没给，是服务端这次没答上来
    Some(match body["rate_limits_available"].as_bool() {
        Some(false) => Ok(vec![]),
        _ => Err("get_usage returned no rate limits".to_string()),
    })
}

/// 新一些的 CLI 有 `limits[]`（`kind` 说是哪种窗口，按模型的带模型名）；没有时看固定名字的那几个窗口。
/// 不认识的种类不报。
fn windows(limits: &Value) -> Vec<UsageWindow> {
    let window = |minutes: u64, percent: &Value, resets_at: &Value, model: Option<&str>| {
        Some(UsageWindow {
            window_minutes: Some(minutes),
            used_percent: percent.as_f64()?.clamp(0.0, f64::from(u32::MAX)).round() as u32,
            resets_at_ms: resets_at.as_str().and_then(rfc3339_ms),
            model: model.map(str::to_string),
        })
    };
    let mut out: Vec<UsageWindow> = match limits["limits"].as_array() {
        Some(rows) => rows
            .iter()
            .filter_map(|row| {
                let (minutes, model) = match row["kind"].as_str()? {
                    "session" => (FIVE_HOURS, None),
                    "weekly_all" => (ONE_WEEK, None),
                    "weekly_scoped" => (ONE_WEEK, Some(row["scope"]["model"]["display_name"].as_str()?)),
                    _ => return None,
                };
                window(minutes, &row["percent"], &row["resets_at"], model)
            })
            .collect(),
        None => [
            ("five_hour", FIVE_HOURS, None),
            ("seven_day", ONE_WEEK, None),
            ("seven_day_opus", ONE_WEEK, Some("opus")),
            ("seven_day_sonnet", ONE_WEEK, Some("sonnet")),
        ]
        .into_iter()
        .filter_map(|(key, minutes, model)| {
            window(minutes, &limits[key]["utilization"], &limits[key]["resets_at"], model)
        })
        .collect(),
    };
    out.sort_by(|a, b| (&a.model, a.window_minutes).cmp(&(&b.model, b.window_minutes)));
    out
}

fn rfc3339_ms(s: &str) -> Option<u64> {
    let t = OffsetDateTime::parse(s, &Rfc3339).ok()?;
    u64::try_from(t.unix_timestamp_nanos() / 1_000_000).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 真实 2.1.354 的回执（套餐、占用和时间换成占位，去掉了为空和用不到的字段）。
    const REAL: &str = include_str!("../../tests/fixtures/claude/real_get_usage.json");

    fn w(minutes: u64, percent: u32, resets_at_ms: Option<u64>, model: Option<&str>) -> UsageWindow {
        UsageWindow {
            window_minutes: Some(minutes),
            used_percent: percent,
            resets_at_ms,
            model: model.map(str::to_string),
        }
    }

    fn reply(response: Value) -> Option<std::result::Result<Vec<UsageWindow>, String>> {
        let line = json!({ "type": "control_response",
            "response": { "subtype": "success", "request_id": REQUEST_ID, "response": response } });
        parse_response(&line.to_string())
    }

    #[test]
    fn the_recorded_reply_gives_account_windows_first_then_the_scoped_one() {
        let line = serde_json::to_string(&serde_json::from_str::<Value>(REAL).unwrap()).unwrap();
        assert_eq!(
            parse_response(&line).unwrap().unwrap(),
            [
                w(300, 12, Some(1_799_038_800_000), None),
                w(10_080, 40, Some(1_799_366_400_000), None),
                w(10_080, 7, Some(1_799_366_400_000), Some("Fable")),
            ]
        );
    }

    #[test]
    fn without_a_limits_list_the_named_windows_are_used() {
        let got = reply(json!({ "rate_limits_available": true, "rate_limits": {
            "five_hour": { "utilization": 12.6, "resets_at": "2027-01-04T05:00:00+00:00" },
            "seven_day": { "utilization": 0, "resets_at": null },
            "seven_day_opus": null,
            "seven_day_sonnet": { "utilization": 7, "resets_at": "not a date" },
        }}));
        let want =
            [w(300, 13, Some(1_799_038_800_000), None), w(10_080, 0, None, None), w(10_080, 7, None, Some("sonnet"))];
        assert_eq!(got.unwrap().unwrap(), want);
    }

    #[test]
    fn unknown_kinds_and_rows_without_a_number_are_left_out() {
        let got = reply(json!({ "rate_limits": { "limits": [
            { "kind": "monthly", "percent": 5 },
            { "kind": "session", "percent": null },
            { "kind": "weekly_scoped", "percent": 5, "scope": { "model": null, "surface": "x" } },
            { "kind": "weekly_all", "percent": 140 },
        ]}}));
        assert_eq!(got.unwrap().unwrap(), [w(10_080, 140, None, None)]);
    }

    #[test]
    fn no_plan_is_an_empty_list_and_a_missing_answer_is_an_error() {
        assert_eq!(reply(json!({ "rate_limits_available": false, "rate_limits": null })), Some(Ok(vec![])));
        assert!(reply(json!({ "rate_limits_available": true, "rate_limits": null })).unwrap().is_err());
        let refused = json!({ "type": "control_response",
            "response": { "subtype": "error", "request_id": REQUEST_ID, "error": "unknown request" } });
        assert_eq!(parse_response(&refused.to_string()), Some(Err("get_usage failed: unknown request".into())));
        // 别的请求的回执、别的行都不认
        let other = json!({ "type": "control_response", "response": { "subtype": "success", "request_id": "x" } });
        assert_eq!(parse_response(&other.to_string()), None);
        assert_eq!(parse_response("not json"), None);
    }
}
