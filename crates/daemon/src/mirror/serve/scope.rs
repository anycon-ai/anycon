//! 每台镜像设备的范围、并发上限和本地日用量。

use anycon_protocol::{
    AgentInfo, AgentIssue, MirrorAgent, MirrorAgentIssue, MirrorScope, MirrorScopeGetParams, MirrorScopeGetResult,
    MirrorScopeSetParams, MirrorStatus, RpcError, MIRROR_DAILY_CHECKS_DEFAULT, MIRROR_MAX_CHECKS_DEFAULT,
};
use serde_json::{json, Value};
use sqlx::Row;

use super::{human, invalid, invalid_field, require_paired, storage_error};
use crate::clients::Caller;
use crate::config::Config;
use crate::daemon::Ctx;
use crate::store::Store;
use crate::util::now_ms;

const DEFAULT_DAILY_TURNS: u32 = 200;

fn defaults() -> MirrorScope {
    MirrorScope {
        paused: false,
        agents: Vec::new(),
        models: Vec::new(),
        max_runs: 2,
        daily_turns: DEFAULT_DAILY_TURNS,
        checks: Vec::new(),
        daily_checks: MIRROR_DAILY_CHECKS_DEFAULT,
        max_checks: MIRROR_MAX_CHECKS_DEFAULT,
    }
}

pub(crate) fn source_enabled(cfg: &Config) -> bool {
    cfg.mirror.source
}

pub(super) fn model_allowed(scope: &MirrorScope, model: Option<&str>) -> bool {
    model.is_none_or(|model| scope.models.is_empty() || scope.models.iter().any(|m| m == model))
}

pub(super) async fn read(store: &Store, requester: &str) -> Result<MirrorScope, RpcError> {
    let row =
        sqlx::query("SELECT paused, agents, models, max_runs, daily_turns FROM mirror_scopes WHERE requester = ?")
            .bind(requester)
            .fetch_optional(store.pool())
            .await
            .map_err(storage_error)?;
    let Some(row) = row else { return Ok(defaults()) };
    Ok(MirrorScope {
        paused: row.get("paused"),
        agents: serde_json::from_str(row.get("agents")).map_err(storage_error)?,
        models: serde_json::from_str(row.get("models")).map_err(storage_error)?,
        max_runs: row.get("max_runs"),
        daily_turns: row.get("daily_turns"),
        checks: Vec::new(),
        daily_checks: MIRROR_DAILY_CHECKS_DEFAULT,
        max_checks: MIRROR_MAX_CHECKS_DEFAULT,
    })
}

fn today() -> Result<i64, RpcError> {
    crate::judge::service::local_day_start(now_ms())
        .map(|day| day as i64)
        .ok_or_else(|| super::internal("cannot determine the local day"))
}

async fn used_turns(store: &Store, requester: &str) -> Result<u32, RpcError> {
    Ok(sqlx::query_scalar("SELECT turns FROM mirror_turns WHERE requester = ? AND day_ms = ?")
        .bind(requester)
        .bind(today()?)
        .fetch_optional(store.pool())
        .await
        .map_err(storage_error)?
        .unwrap_or(0))
}

pub(super) async fn remaining_turns(store: &Store, requester: &str, scope: &MirrorScope) -> Result<u32, RpcError> {
    Ok(scope.daily_turns.saturating_sub(used_turns(store, requester).await?))
}

/// 暂停判断、每日上限和加一是同一条写语句，不同运行也不能同时拿到最后一个名额。
pub(super) async fn accept_turn(store: &Store, requester: &str) -> Result<i64, RpcError> {
    let day = today()?;
    let affected = sqlx::query(
        "INSERT INTO mirror_turns (requester, day_ms, turns)
         SELECT ?1, ?2, 1
         WHERE NOT COALESCE((SELECT paused FROM mirror_scopes WHERE requester = ?1), 0)
           AND COALESCE((SELECT daily_turns FROM mirror_scopes WHERE requester = ?1), ?3) > 0
         ON CONFLICT (requester, day_ms) DO UPDATE SET turns = turns + 1
         WHERE turns < COALESCE((SELECT daily_turns FROM mirror_scopes WHERE requester = ?1), ?3)",
    )
    .bind(requester)
    .bind(day)
    .bind(DEFAULT_DAILY_TURNS)
    .execute(store.pool())
    .await
    .map_err(storage_error)?
    .rows_affected();
    if affected == 0 {
        return Err(invalid(if read(store, requester).await?.paused { "paused" } else { "budget" }));
    }
    Ok(day)
}

pub(super) async fn refund_turn(store: &Store, requester: &str, day: i64) -> Result<(), RpcError> {
    sqlx::query("UPDATE mirror_turns SET turns = MAX(0, turns - 1) WHERE requester = ? AND day_ms = ?")
        .bind(requester)
        .bind(day)
        .execute(store.pool())
        .await
        .map_err(storage_error)?;
    Ok(())
}

pub(crate) async fn get(c: &Ctx, caller: &Caller, p: MirrorScopeGetParams) -> Result<MirrorScopeGetResult, RpcError> {
    human(caller)?;
    require_paired(c, &p.requester)?;
    Ok(MirrorScopeGetResult {
        scope: read(&c.store, &p.requester).await?,
        used_turns: used_turns(&c.store, &p.requester).await?,
        used_checks: 0,
    })
}

pub(crate) fn check_field_types(p: &Value) -> Result<(), RpcError> {
    for field in ["agents", "models"] {
        if p.get(field).is_some_and(|value| {
            !value.is_null() && !value.as_array().is_some_and(|items| items.iter().all(Value::is_string))
        }) {
            return Err(invalid_field(field));
        }
    }
    for field in ["max_runs", "daily_turns"] {
        if p.get(field).is_some_and(|value| {
            !value.is_null() && !value.as_u64().is_some_and(|number| u32::try_from(number).is_ok())
        }) {
            return Err(invalid_field(field));
        }
    }
    if p.get("paused").is_some_and(|value| !value.is_null() && !value.is_boolean()) {
        return Err(invalid_field("paused"));
    }
    Ok(())
}

fn validate(p: &MirrorScopeSetParams) -> Result<(), RpcError> {
    if p.agents
        .as_ref()
        .is_some_and(|agents| agents.len() > 32 || agents.iter().any(|a| !crate::mirror::valid_agent_id(a)))
    {
        return Err(invalid_field("agents"));
    }
    if p.models.as_ref().is_some_and(|models| models.len() > 64 || models.iter().any(|m| m.len() > 128)) {
        return Err(invalid_field("models"));
    }
    if p.max_runs.is_some_and(|v| !(1..=16).contains(&v)) {
        return Err(invalid_field("max_runs"));
    }
    if p.daily_turns.is_some_and(|v| v > 100_000) {
        return Err(invalid_field("daily_turns"));
    }
    Ok(())
}

pub(crate) async fn set(c: &Ctx, caller: &Caller, p: MirrorScopeSetParams) -> Result<MirrorScope, RpcError> {
    human(caller)?;
    let device = c.mirror_runs.device(&p.requester);
    let admission = device.lock().await;
    c.mirror_runs.check_device(&p.requester)?;
    require_paired(c, &p.requester)?;
    validate(&p)?;
    let old = read(&c.store, &p.requester).await?;
    let scope = MirrorScope {
        paused: p.paused.unwrap_or(old.paused),
        agents: p.agents.unwrap_or_else(|| old.agents.clone()),
        models: p.models.unwrap_or_else(|| old.models.clone()),
        max_runs: p.max_runs.unwrap_or(old.max_runs),
        daily_turns: p.daily_turns.unwrap_or(old.daily_turns),
        checks: old.checks.clone(),
        daily_checks: old.daily_checks,
        max_checks: old.max_checks,
    };
    sqlx::query(
        "INSERT INTO mirror_scopes (requester, paused, agents, models, max_runs, daily_turns, updated_ms)
         VALUES (?, ?, ?, ?, ?, ?, ?) ON CONFLICT (requester) DO UPDATE SET
         paused = excluded.paused, agents = excluded.agents, models = excluded.models,
         max_runs = excluded.max_runs, daily_turns = excluded.daily_turns, updated_ms = excluded.updated_ms",
    )
    .bind(&p.requester)
    .bind(scope.paused)
    .bind(serde_json::to_string(&scope.agents).map_err(storage_error)?)
    .bind(serde_json::to_string(&scope.models).map_err(storage_error)?)
    .bind(scope.max_runs)
    .bind(scope.daily_turns)
    .bind(now_ms() as i64)
    .execute(c.store.pool())
    .await
    .map_err(storage_error)?;
    let to_pause = if scope.paused && !old.paused { c.mirror_runs.pause_commands(&p.requester) } else { Vec::new() };
    drop(admission);
    super::runs::pause(c, to_pause).await;

    let fields: Vec<_> = [
        ("paused", scope.paused != old.paused),
        ("agents", scope.agents != old.agents),
        ("models", scope.models != old.models),
        ("max_runs", scope.max_runs != old.max_runs),
        ("daily_turns", scope.daily_turns != old.daily_turns),
    ]
    .into_iter()
    .filter_map(|(name, changed)| changed.then_some(name))
    .collect();
    if !fields.is_empty() {
        c.clients.mirror_status.announce(&c.clients, Some(&p.requester));
    }
    let mut details = json!({"fields": fields});
    if scope.max_runs != old.max_runs {
        details["max_runs"] = json!(scope.max_runs);
    }
    if scope.daily_turns != old.daily_turns {
        details["daily_turns"] = json!(scope.daily_turns);
    }
    c.audit.record(caller, "mirror.scope_set", Some(&p.requester), details).await;
    Ok(scope)
}

fn public_issue(issue: &AgentIssue) -> MirrorAgentIssue {
    let home = crate::util::home_dir();
    let message = if issue.message.contains(['/', '\\', '~'])
        || home.as_ref().and_then(|p| p.to_str()).is_some_and(|p| !p.is_empty() && issue.message.contains(p))
    {
        format!("Agent unavailable ({})", issue.code)
    } else {
        issue.message.clone()
    };
    MirrorAgentIssue { code: issue.code.clone(), message }
}

fn public_agent(info: AgentInfo, scope: &MirrorScope) -> MirrorAgent {
    MirrorAgent {
        id: info.id,
        label: info.label,
        version: info.version,
        status: info.status,
        issue: info.issue.as_ref().map(public_issue),
        models: info.models.into_iter().filter(|m| model_allowed(scope, Some(&m.id))).collect(),
        allow_custom_model: info.allow_custom_model,
        reviewer: info.capabilities.mirror_reviewer,
    }
}

pub(crate) async fn status(c: &Ctx, caller: &Caller) -> Result<MirrorStatus, RpcError> {
    #[cfg(any(test, feature = "testing"))]
    c.clients.mirror_status.record_read(&caller.device_id);
    let scope = read(&c.store, &caller.device_id).await?;
    let cfg = c.config.get();
    let remaining_runs = c.mirror_runs.remaining(&caller.device_id, scope.max_runs, &cfg);
    let agents = c
        .agents
        .list()
        .agents
        .into_iter()
        .filter(|a| cfg.mirror.source && a.capabilities.mirrorable && scope.agents.contains(&a.id))
        .map(|a| public_agent(a, &scope))
        .collect();
    Ok(MirrorStatus {
        name: cfg.node_name(),
        enabled: source_enabled(&cfg),
        paused: scope.paused,
        agents,
        remaining_runs,
        remaining_turns: remaining_turns(&c.store, &caller.device_id, &scope).await?,
        checks: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mirror_status_hides_probe_paths_and_hints() {
        for message in ["/local/bin/agent missing", "Use C:\\agent.exe", "No agent under ~", "Sign in"] {
            let public = public_issue(&AgentIssue {
                code: "login_required".into(),
                message: message.into(),
                hint: Some("private hint".into()),
            });
            let expected = if message == "Sign in" { message } else { "Agent unavailable (login_required)" };
            assert_eq!(public.message, expected);
        }
    }
}
