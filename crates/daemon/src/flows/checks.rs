//! 按项目保存本机定义的检查命令（docs/spec/daemon.md § 30.18）。命令行只在读取和设置时返回，日志和审计里不出现。
//! 写入持工作区命名空间锁，项目检查、数量上限和写入不会和另一次定义或项目改名、移除交错。

use anycon_protocol::{ErrorCode, FlowCheck, FlowChecksParams, FlowChecksResult, RpcError};
use serde_json::{json, Value};
use sqlx::Row;

use super::rpc::{internal, invalid};
use crate::{
    clients::Caller,
    daemon::Ctx,
    store::{Store, StoreError},
};

type Result<T> = std::result::Result<T, RpcError>;

impl Store {
    /// 按项目名、命令名的字节序列出；目录在外部被删除后仍能按原名查到定义。
    pub async fn flow_checks(&self, project: Option<&str>) -> std::result::Result<Vec<FlowCheck>, StoreError> {
        let rows = sqlx::query(
            "SELECT project, name, command, timeout_ms, updated_ms FROM flow_checks \
             WHERE ? IS NULL OR project = ? ORDER BY project, name",
        )
        .bind(project)
        .bind(project)
        .fetch_all(self.pool())
        .await?;
        rows.iter()
            .map(|r| {
                Ok(FlowCheck {
                    project: r.get("project"),
                    name: r.get("name"),
                    // 解码失败时 serde 的错误可能包含原文。
                    command: serde_json::from_str(r.get("command"))
                        .map_err(|_| sqlx::Error::Protocol("invalid stored check command".into()))?,
                    timeout_ms: r.get::<i64, _>("timeout_ms") as u64,
                    updated_ms: r.get::<i64, _>("updated_ms") as u64,
                })
            })
            .collect()
    }

    /// 调用方持命名空间锁。先提交删除，再交给调用方移动项目。只保留原项目的定义供失败时恢复。
    pub(crate) async fn remove_flow_checks(
        &self,
        from: Option<&str>,
        to: Option<&str>,
        case_insensitive: bool,
    ) -> std::result::Result<RemovedChecks, sqlx::Error> {
        let mut tx = self.pool().begin_with("BEGIN IMMEDIATE").await?;
        let mut removed = RemovedChecks::default();
        let key = |name: &str| crate::linkrules::name_key(name, case_insensitive);
        let (from, to) = (from.map(key), to.map(key));
        let projects: Vec<String> =
            sqlx::query_scalar("SELECT DISTINCT project FROM flow_checks").fetch_all(&mut *tx).await?;
        for project in projects {
            let k = key(&project);
            if from.as_ref() == Some(&k) {
                removed.0.extend(sqlx::query_as::<_, (String, String, String, i64, i64)>(
                    "DELETE FROM flow_checks WHERE project=? RETURNING project, name, command, timeout_ms, updated_ms",
                ).bind(project).fetch_all(&mut *tx).await?);
            } else if to.as_ref() == Some(&k) {
                sqlx::query("DELETE FROM flow_checks WHERE project=?").bind(project).execute(&mut *tx).await?;
            }
        }
        tx.commit().await?;
        Ok(removed)
    }
}

/// 按库中原样保存，恢复时不解析命令、不更新时间，也不覆盖别的写入。
#[derive(Default)]
pub(crate) struct RemovedChecks(Vec<(String, String, String, i64, i64)>);

impl RemovedChecks {
    pub(crate) async fn restore(self, store: &Store) -> std::result::Result<(), sqlx::Error> {
        if self.0.is_empty() {
            return Ok(());
        }
        let mut tx = store.pool().begin().await?;
        for (project, name, command, timeout, updated) in self.0 {
            sqlx::query("INSERT INTO flow_checks (project, name, command, timeout_ms, updated_ms) VALUES (?,?,?,?,?)")
                .bind(project)
                .bind(name)
                .bind(command)
                .bind(timeout)
                .bind(updated)
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await
    }
}

pub(super) fn project_name(c: &Ctx, name: &str) -> Result<String> {
    c.workspace.project_path(name).map_err(|_| RpcError::new(ErrorCode::NotFound, "project not found"))?;
    Ok(c.workspace.canonical_project_name(name))
}

/// 按库里实际的拼写查，项目不在了也沿用工作区的比较规则。这里不访问文件系统。
async fn stored_project(c: &Ctx, name: &str) -> Result<String> {
    let projects: Vec<String> = sqlx::query_scalar("SELECT DISTINCT project FROM flow_checks")
        .fetch_all(c.store.pool())
        .await
        .map_err(internal)?;
    Ok(projects.into_iter().find(|p| c.workspace.same_project_name(p, name)).unwrap_or_else(|| name.to_owned()))
}

pub(crate) async fn definitions(c: &Ctx, project: &str) -> Result<Vec<FlowCheck>> {
    let project = stored_project(c, project).await?;
    c.store.flow_checks(Some(&project)).await.map_err(internal)
}

pub async fn list(c: &Ctx, p: FlowChecksParams) -> Result<FlowChecksResult> {
    let checks = match p.project {
        Some(project) => definitions(c, &project).await?,
        None => c.store.flow_checks(None).await.map_err(internal)?,
    };
    Ok(FlowChecksResult { checks })
}

fn command(p: &Value) -> Result<(Vec<String>, u64)> {
    let bad = || invalid("command", "format", "invalid check command");
    let args = p["command"].as_array().filter(|a| (1..=64).contains(&a.len())).ok_or_else(bad)?;
    let mut total = 0;
    let mut argv = Vec::with_capacity(args.len());
    for arg in args {
        let s = arg.as_str().filter(|s| (1..=4096).contains(&s.len()) && !s.contains('\0')).ok_or_else(bad)?;
        total += s.len();
        if total > 16 * 1024 {
            return Err(bad());
        }
        argv.push(s.to_owned());
    }
    let timeout = match p.get("timeout_ms") {
        None | Some(Value::Null) => 600_000,
        Some(v) => v
            .as_u64()
            .filter(|n| (10_000..=7_200_000).contains(n))
            .ok_or_else(|| invalid("timeout_ms", "range", "invalid check timeout"))?,
    };
    Ok((argv, timeout))
}

/// 本机通道的设置和删除。参数按字段读取，错误不回显值。
pub(crate) async fn edit(c: &Ctx, caller: &Caller, p: Value, delete: bool) -> Result<Value> {
    if !caller.local || caller.is_mcp() {
        return Err(super::rpc::forbidden_human());
    }
    let ns = c.workspace.lock_namespace().await;
    let project = p["project"].as_str().ok_or_else(|| invalid("project", "format", "invalid params"))?;
    let project = if delete { stored_project(c, project).await? } else { project_name(c, project)? };
    let name = p["name"]
        .as_str()
        .filter(|s| super::validate::check_name(s))
        .ok_or_else(|| invalid("name", "format", "invalid check name"))?;
    let target = format!("{project}/{name}");
    let now = c.judge.clock().now();
    let (action, detail, result) = if delete {
        let done = sqlx::query("DELETE FROM flow_checks WHERE project=? AND name=?")
            .bind(&project)
            .bind(name)
            .execute(c.store.pool())
            .await
            .map_err(internal)?;
        if done.rows_affected() == 0 {
            return Err(RpcError::new(ErrorCode::NotFound, "check not found"));
        }
        ("flow.check_delete", json!({"project":project,"name":name}), json!({}))
    } else {
        let (command, timeout_ms) = command(&p)?;
        let previous = stored_project(c, &project).await?;
        let mut tx = c.store.pool().begin_with("BEGIN IMMEDIATE").await.map_err(internal)?;
        if previous != project {
            sqlx::query("UPDATE flow_checks SET project=? WHERE project=?")
                .bind(&project)
                .bind(previous)
                .execute(&mut *tx)
                .await
                .map_err(internal)?;
        }
        let row = sqlx::query("SELECT count(*),count(*) FILTER (WHERE name=?) FROM flow_checks WHERE project=?")
            .bind(name)
            .bind(&project)
            .fetch_one(&mut *tx)
            .await
            .map_err(internal)?;
        let replaced = row.get::<i64, _>(1) > 0;
        if !replaced && row.get::<i64, _>(0) >= 20 {
            return Err(invalid("name", "too_many", "too many project checks"));
        }
        sqlx::query(
            "INSERT INTO flow_checks (project, name, command, timeout_ms, updated_ms) VALUES (?,?,?,?,?) \
             ON CONFLICT(project, name) DO UPDATE SET command=excluded.command, \
             timeout_ms=excluded.timeout_ms, updated_ms=excluded.updated_ms",
        )
        .bind(&project)
        .bind(name)
        .bind(serde_json::to_string(&command).map_err(internal)?)
        .bind(timeout_ms as i64)
        .bind(now as i64)
        .execute(&mut *tx)
        .await
        .map_err(internal)?;
        tx.commit().await.map_err(internal)?;
        let detail =
            json!({"project":project,"name":name,"replaced":replaced,"args":command.len(),"timeout_ms":timeout_ms});
        (
            "flow.check_set",
            detail,
            json!(FlowCheck { project: project.clone(), name: name.into(), command, timeout_ms, updated_ms: now }),
        )
    };
    drop(ns);
    crate::mirror::serve::scope::announce_project(c, &project).await;
    c.audit.record_at(caller, action, Some(&target), detail, now).await;
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_limits_are_in_bytes() {
        let valid = vec!["é".repeat(2048); 4];
        assert_eq!(command(&json!({"command":valid})).unwrap(), (valid, 600_000));
        for args in [
            json!([]),
            json!([""]),
            json!(["x\0"]),
            json!(["é".repeat(2049)]),
            json!(vec!["x"; 65]),
            json!(vec!["x".repeat(4000); 5]),
        ] {
            assert!(command(&json!({"command":args})).is_err());
        }
        assert_eq!(command(&json!({"command":["run"],"timeout_ms":null})).unwrap().1, 600_000);
        for ms in [10_000, 7_200_000] {
            assert_eq!(command(&json!({"command":vec!["a";64],"timeout_ms":ms})).unwrap().1, ms);
        }
        for ms in [-1, 9999, 7_200_001] {
            assert!(command(&json!({"command":["a"],"timeout_ms":ms})).is_err());
        }
    }
}
