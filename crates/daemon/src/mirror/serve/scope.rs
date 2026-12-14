//! 每台镜像设备的范围、并发上限和本地日用量。远程检查的范围（项目和检查名）也在这里（§ 30.22）。

use anycon_protocol::{
    AgentInfo, AgentIssue, ErrorCode, MirrorAgent, MirrorAgentIssue, MirrorCheckProject, MirrorCheckScope,
    MirrorChecksStatus, MirrorScope, MirrorScopeGetParams, MirrorScopeGetResult, MirrorScopeSetParams, MirrorStatus,
    RpcError, MIRROR_DAILY_CHECKS_DEFAULT, MIRROR_MAX_CHECKS_DEFAULT,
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
    let row = sqlx::query(
        "SELECT paused, agents, models, max_runs, daily_turns, checks, daily_checks, max_checks
         FROM mirror_scopes WHERE requester = ?",
    )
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
        checks: serde_json::from_str(row.get("checks")).map_err(storage_error)?,
        daily_checks: row.get("daily_checks"),
        max_checks: row.get("max_checks"),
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

pub(super) async fn used_checks(store: &Store, requester: &str) -> Result<u32, RpcError> {
    Ok(sqlx::query_scalar("SELECT checks FROM mirror_check_days WHERE requester = ? AND day_ms = ?")
        .bind(requester)
        .bind(today()?)
        .fetch_optional(store.pool())
        .await
        .map_err(storage_error)?
        .unwrap_or(0))
}

/// 计一次远程检查；今天的次数用完返回 `false`。判断上限和加一是同一条写语句。
pub(super) async fn accept_check(store: &Store, requester: &str, limit: u32) -> Result<bool, RpcError> {
    if limit == 0 {
        return Ok(false);
    }
    let affected = sqlx::query(
        "INSERT INTO mirror_check_days (requester, day_ms, checks) VALUES (?1, ?2, 1)
         ON CONFLICT (requester, day_ms) DO UPDATE SET checks = checks + 1 WHERE checks < ?3",
    )
    .bind(requester)
    .bind(today()?)
    .bind(limit)
    .execute(store.pool())
    .await
    .map_err(storage_error)?
    .rows_affected();
    Ok(affected > 0)
}

pub(crate) async fn get(c: &Ctx, caller: &Caller, p: MirrorScopeGetParams) -> Result<MirrorScopeGetResult, RpcError> {
    human(caller)?;
    require_paired(c, &p.requester)?;
    Ok(MirrorScopeGetResult {
        scope: read(&c.store, &p.requester).await?,
        used_turns: used_turns(&c.store, &p.requester).await?,
        used_checks: used_checks(&c.store, &p.requester).await?,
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
    for field in ["max_runs", "daily_turns", "daily_checks", "max_checks"] {
        if p.get(field).is_some_and(|value| {
            !value.is_null() && !value.as_u64().is_some_and(|number| u32::try_from(number).is_ok())
        }) {
            return Err(invalid_field(field));
        }
    }
    let check_entry = |value: &Value| {
        value["project"].is_string()
            && value["names"].as_array().is_some_and(|names| names.iter().all(Value::is_string))
    };
    if p.get("checks")
        .is_some_and(|value| !value.is_null() && !value.as_array().is_some_and(|items| items.iter().all(check_entry)))
    {
        return Err(invalid_field("checks"));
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
    if p.daily_checks.is_some_and(|v| !(1..=1000).contains(&v)) {
        return Err(invalid_field("daily_checks"));
    }
    if p.max_checks.is_some_and(|v| !(1..=4).contains(&v)) {
        return Err(invalid_field("max_checks"));
    }
    Ok(())
}

/// 检查范围：至多 20 个项目、每个至多 20 个名字，不重复。项目只要求名字合法、不要求现在存在（和查的时候一样按名字认），
/// 存成这台机器上的写法。
fn normalize_checks(c: &Ctx, checks: Vec<MirrorCheckScope>) -> Result<Vec<MirrorCheckScope>, RpcError> {
    let bad = || invalid_field("checks");
    if checks.len() > 20 {
        return Err(bad());
    }
    let mut out: Vec<MirrorCheckScope> = Vec::with_capacity(checks.len());
    for entry in checks {
        crate::workspace::validate_name(&entry.project).map_err(|_| bad())?;
        let project = c.workspace.canonical_project_name(&entry.project);
        if out.iter().any(|other| c.workspace.same_project_name(&other.project, &project)) {
            return Err(bad());
        }
        let mut names = std::collections::BTreeSet::new();
        let count = entry.names.len();
        if count == 0 || count > 20 {
            return Err(bad());
        }
        for name in &entry.names {
            if !crate::flows::validate::check_name(name) || !names.insert(name) {
                return Err(bad());
            }
        }
        out.push(MirrorCheckScope { project, names: entry.names });
    }
    Ok(out)
}

/// 经 hub（或直连）来的改动只能收紧：`checks` 是原来的子集，两个数不大于原来的。返回第一个放宽了的字段。
fn loosened(c: &Ctx, old: &MirrorScope, new: &MirrorScope) -> Option<&'static str> {
    let subset = new.checks.iter().all(|entry| {
        old.checks
            .iter()
            .find(|o| c.workspace.same_project_name(&o.project, &entry.project))
            .is_some_and(|o| entry.names.iter().all(|name| o.names.contains(name)))
    });
    if !subset {
        Some("checks")
    } else if new.daily_checks > old.daily_checks {
        Some("daily_checks")
    } else if new.max_checks > old.max_checks {
        Some("max_checks")
    } else {
        None
    }
}

pub(crate) async fn set(c: &Ctx, caller: &Caller, p: MirrorScopeSetParams) -> Result<MirrorScope, RpcError> {
    human(caller)?;
    let device = c.mirror_runs.device(&p.requester);
    let admission = device.lock().await;
    c.mirror_runs.check_device(&p.requester)?;
    require_paired(c, &p.requester)?;
    validate(&p)?;
    // 改检查范围时拿命名空间锁：项目改名会改同一列，读出来再写回去不能和它交错
    let namespace = match p.checks {
        Some(_) => Some(c.workspace.lock_namespace().await),
        None => None,
    };
    let checks = p.checks.map(|checks| normalize_checks(c, checks)).transpose()?;
    let old = read(&c.store, &p.requester).await?;
    let scope = MirrorScope {
        paused: p.paused.unwrap_or(old.paused),
        agents: p.agents.unwrap_or_else(|| old.agents.clone()),
        models: p.models.unwrap_or_else(|| old.models.clone()),
        max_runs: p.max_runs.unwrap_or(old.max_runs),
        daily_turns: p.daily_turns.unwrap_or(old.daily_turns),
        checks: checks.unwrap_or_else(|| old.checks.clone()),
        daily_checks: p.daily_checks.unwrap_or(old.daily_checks),
        max_checks: p.max_checks.unwrap_or(old.max_checks),
    };
    if !caller.local {
        if let Some(field) = loosened(c, &old, &scope) {
            return Err(crate::remote_config::field_error(
                ErrorCode::Forbidden,
                field,
                "local_only",
                format!("{field}: remote checks can only be widened on the machine itself"),
            ));
        }
    }
    // 新加进范围的项目此刻要在：不存在的项目一出现就会从范围里清掉（§ 30.22），提前写进去只会让人以为开放了。
    // 原来就在范围里的不复查，收紧时项目可能已经不在了
    let listed = |project: &str| old.checks.iter().any(|o| c.workspace.same_project_name(&o.project, project));
    if scope.checks.iter().any(|e| !listed(&e.project) && c.workspace.project_path(&e.project).is_err()) {
        return Err(crate::remote_config::field_error(
            ErrorCode::Invalid,
            "checks",
            "no_project",
            "checks: no such project".into(),
        ));
    }
    // 没给 `checks` 时不写这一列：这时没拿命名空间锁，不能把读出来的旧值写回去
    sqlx::query(
        "INSERT INTO mirror_scopes
         (requester, paused, agents, models, max_runs, daily_turns, updated_ms, checks, daily_checks, max_checks)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10) ON CONFLICT (requester) DO UPDATE SET
         paused = excluded.paused, agents = excluded.agents, models = excluded.models,
         max_runs = excluded.max_runs, daily_turns = excluded.daily_turns, updated_ms = excluded.updated_ms,
         checks = CASE WHEN ?11 THEN excluded.checks ELSE mirror_scopes.checks END,
         daily_checks = excluded.daily_checks, max_checks = excluded.max_checks",
    )
    .bind(&p.requester)
    .bind(scope.paused)
    .bind(serde_json::to_string(&scope.agents).map_err(storage_error)?)
    .bind(serde_json::to_string(&scope.models).map_err(storage_error)?)
    .bind(scope.max_runs)
    .bind(scope.daily_turns)
    .bind(now_ms() as i64)
    .bind(serde_json::to_string(&scope.checks).map_err(storage_error)?)
    .bind(scope.daily_checks)
    .bind(scope.max_checks)
    .bind(namespace.is_some())
    .execute(c.store.pool())
    .await
    .map_err(storage_error)?;
    drop(namespace);
    let to_pause = if scope.paused && !old.paused { c.mirror_runs.pause_commands(&p.requester) } else { Vec::new() };
    drop(admission);
    super::runs::pause(c, to_pause).await;

    let fields: Vec<_> = [
        ("paused", scope.paused != old.paused),
        ("agents", scope.agents != old.agents),
        ("models", scope.models != old.models),
        ("max_runs", scope.max_runs != old.max_runs),
        ("daily_turns", scope.daily_turns != old.daily_turns),
        ("checks", scope.checks != old.checks),
        ("daily_checks", scope.daily_checks != old.daily_checks),
        ("max_checks", scope.max_checks != old.max_checks),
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
    if scope.daily_checks != old.daily_checks {
        details["daily_checks"] = json!(scope.daily_checks);
    }
    if scope.max_checks != old.max_checks {
        details["max_checks"] = json!(scope.max_checks);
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

/// `mirror.status.checks`：开关开着、范围不空时给。不带命令行。
async fn checks_status(c: &Ctx, requester: &str, scope: &MirrorScope) -> Result<Option<MirrorChecksStatus>, RpcError> {
    let cfg = c.config.get();
    if !cfg.mirror.source || !cfg.mirror.checks || scope.checks.is_empty() {
        return Ok(None);
    }
    let mut projects = Vec::with_capacity(scope.checks.len());
    for entry in &scope.checks {
        let definitions = crate::flows::checks::definitions(c, &entry.project).await?;
        let defined = entry.names.iter().filter(|name| definitions.iter().any(|d| &d.name == *name)).cloned().collect();
        projects.push(MirrorCheckProject { project: entry.project.clone(), names: entry.names.clone(), defined });
    }
    Ok(Some(MirrorChecksStatus {
        projects,
        remaining: scope.daily_checks.saturating_sub(used_checks(&c.store, requester).await?),
        max: scope.max_checks,
    }))
}

/// 所有请求方的检查范围里出现过的项目名。
pub(super) async fn check_projects(store: &Store) -> Result<std::collections::BTreeSet<String>, sqlx::Error> {
    let rows = sqlx::query_scalar::<_, String>("SELECT checks FROM mirror_scopes WHERE checks != '[]'")
        .fetch_all(store.pool())
        .await?;
    Ok(rows
        .iter()
        .flat_map(|checks| serde_json::from_str::<Vec<MirrorCheckScope>>(checks).unwrap_or_default())
        .map(|entry| entry.project)
        .collect())
}

/// 这个项目的检查定义变了：告诉检查范围里有它的镜像设备重读 `mirror.status`。
pub(crate) async fn announce_project(c: &Ctx, project: &str) {
    let rows =
        sqlx::query_as::<_, (String, String)>("SELECT requester, checks FROM mirror_scopes WHERE checks != '[]'")
            .fetch_all(c.store.pool())
            .await;
    let rows = match rows {
        Ok(rows) => rows,
        Err(error) => {
            let kind = error.as_database_error().map(|db| db.kind());
            tracing::warn!(?kind, "cannot read mirror check scopes");
            return;
        }
    };
    for (requester, checks) in rows {
        let checks: Vec<MirrorCheckScope> = serde_json::from_str(&checks).unwrap_or_default();
        if checks.iter().any(|entry| c.workspace.same_project_name(&entry.project, project)) {
            c.clients.mirror_status.announce(&c.clients, Some(&requester));
        }
    }
}

/// 项目换主人时从检查范围里删掉的条目：操作失败时放回原项目名下的；目标名下遗留的不放回。
#[derive(Default)]
pub(crate) struct RemovedCheckScopes {
    restore: Vec<(String, MirrorCheckScope)>,
    /// 范围变了的请求方。
    pub(crate) requesters: Vec<String>,
}

impl Store {
    /// 规则和检查定义一样（§ 30.18「跟着项目名」）。调用方持命名空间锁。
    pub(crate) async fn remove_mirror_check_projects(
        &self,
        from: Option<&str>,
        to: Option<&str>,
        case_insensitive: bool,
    ) -> Result<RemovedCheckScopes, sqlx::Error> {
        let mut tx = self.pool().begin_with("BEGIN IMMEDIATE").await?;
        let mut removed = RemovedCheckScopes::default();
        let key = |name: &str| crate::linkrules::name_key(name, case_insensitive);
        let (from, to) = (from.map(key), to.map(key));
        let rows: Vec<(String, String)> =
            sqlx::query_as("SELECT requester, checks FROM mirror_scopes WHERE checks != '[]'")
                .fetch_all(&mut *tx)
                .await?;
        for (requester, checks) in rows {
            let checks: Vec<MirrorCheckScope> =
                serde_json::from_str(&checks).map_err(|e| sqlx::Error::Decode(Box::new(e)))?;
            let before = checks.len();
            let mut kept = Vec::with_capacity(before);
            for entry in checks {
                let k = key(&entry.project);
                if from.as_ref() == Some(&k) {
                    removed.restore.push((requester.clone(), entry));
                } else if to.as_ref() != Some(&k) {
                    kept.push(entry);
                }
            }
            if kept.len() != before {
                write_checks(&mut tx, &requester, &kept).await?;
                removed.requesters.push(requester);
            }
        }
        tx.commit().await?;
        Ok(removed)
    }
}

async fn write_checks(
    tx: &mut sqlx::SqliteConnection,
    requester: &str,
    checks: &[MirrorCheckScope],
) -> Result<(), sqlx::Error> {
    let json = serde_json::to_string(checks).map_err(|e| sqlx::Error::Encode(Box::new(e)))?;
    sqlx::query("UPDATE mirror_scopes SET checks = ? WHERE requester = ?")
        .bind(json)
        .bind(requester)
        .execute(tx)
        .await?;
    Ok(())
}

impl RemovedCheckScopes {
    pub(crate) async fn restore(self, store: &Store) -> Result<(), sqlx::Error> {
        if self.restore.is_empty() {
            return Ok(());
        }
        let mut tx = store.pool().begin_with("BEGIN IMMEDIATE").await?;
        for (requester, entry) in self.restore {
            let row: Option<String> = sqlx::query_scalar("SELECT checks FROM mirror_scopes WHERE requester = ?")
                .bind(&requester)
                .fetch_optional(&mut *tx)
                .await?;
            // 行没了（设备被吊销）就不放回
            let Some(row) = row else { continue };
            let mut checks: Vec<MirrorCheckScope> =
                serde_json::from_str(&row).map_err(|e| sqlx::Error::Decode(Box::new(e)))?;
            if !checks.iter().any(|other| other.project == entry.project) {
                checks.push(entry);
                write_checks(&mut tx, &requester, &checks).await?;
            }
        }
        tx.commit().await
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
        checks: checks_status(c, &caller.device_id, &scope).await?,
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
