//! 流程定义的存储（`flows` 表，docs/spec/daemon.md § 30.13）：只有人保存的；内置模板在代码里。
//!
//! 一行里的 `definition` 是 JSON（`format`、`roles`、`body`），`name` 和 `definition` 是用户内容，不进日志和审计。
//! 读出来的 [`Flow`] 里 `builtin = false`，`bounds` 和 `warnings` 由 [`validate::check`] 在读的时候算，不存库。

use anycon_protocol::{Flow, FlowBounds, FlowIssue, FlowIssueCode, FlowNode, FlowRole, FlowSummary};
use serde::{Deserialize, Serialize};
use sqlx::Row;
use std::collections::BTreeMap;

use super::validate;
use crate::store::{Store, StoreError};

/// 库里的一行。
#[derive(Debug, Clone)]
pub struct FlowRow {
    pub id: String,
    pub name: String,
    /// JSON：[`StoredDef`]。
    pub definition: String,
    pub created_ms: u64,
    pub updated_ms: u64,
}

#[derive(Deserialize)]
struct StoredDef {
    format: u32,
    roles: BTreeMap<String, FlowRole>,
    body: Vec<FlowNode>,
}

#[derive(Serialize)]
struct StoredDefRef<'a> {
    format: u32,
    roles: &'a BTreeMap<String, FlowRole>,
    body: &'a [FlowNode],
}

/// 把定义序列化成 `definition` 列的 JSON。
pub fn encode_definition(
    format: u32,
    roles: &BTreeMap<String, FlowRole>,
    body: &[FlowNode],
) -> Result<String, StoreError> {
    Ok(serde_json::to_string(&StoredDefRef { format, roles, body })?)
}

/// 解析 `definition` 列（也是运行的快照）：`(format, roles, body)`。
pub fn decode_definition(json: &str) -> Option<(u32, BTreeMap<String, FlowRole>, Vec<FlowNode>)> {
    let def: StoredDef = serde_json::from_str(json).ok()?;
    Some((def.format, def.roles, def.body))
}

impl FlowRow {
    /// 解析成 `Flow`；`definition` 读不出来时是 `None`。`bounds`、`warnings` 和 `errors` 现算：有错误时 `bounds` 是 `{0, 1}`。
    pub fn parse(&self) -> Option<Flow> {
        let def: StoredDef = serde_json::from_str(&self.definition).ok()?;
        let mut flow = Flow {
            id: self.id.clone(),
            name: self.name.clone(),
            format: def.format,
            builtin: false,
            roles: def.roles,
            body: def.body,
            created_ms: self.created_ms,
            updated_ms: self.updated_ms,
            bounds: FlowBounds::default(),
            warnings: Vec::new(),
            errors: Vec::new(),
        };
        let check = validate::check(&flow);
        flow.bounds = check.bounds.unwrap_or(FlowBounds { max_dispatches: 0, max_parallel: 1, max_judge_calls: 0 });
        flow.warnings = check.warnings;
        flow.errors = check.errors;
        Some(flow)
    }

    /// 读不出来的行：只用行本身造一个摘要，让它在列表里看得见、删得掉。`errors` 里是 `format` / `definition`。
    pub fn unreadable_summary(&self) -> FlowSummary {
        FlowSummary {
            id: self.id.clone(),
            name: self.name.clone(),
            format: 0,
            builtin: false,
            roles: BTreeMap::new(),
            created_ms: self.created_ms,
            updated_ms: self.updated_ms,
            bounds: FlowBounds { max_dispatches: 0, max_parallel: 1, max_judge_calls: 0 },
            warnings: Vec::new(),
            errors: vec![FlowIssue { node: None, code: FlowIssueCode::Format, field: Some("definition".into()) }],
        }
    }
}

fn row_of(r: &sqlx::sqlite::SqliteRow) -> FlowRow {
    FlowRow {
        id: r.get("id"),
        name: r.get("name"),
        definition: r.get("definition"),
        created_ms: r.get::<i64, _>("created_ms") as u64,
        updated_ms: r.get::<i64, _>("updated_ms") as u64,
    }
}

impl Store {
    /// 全部流程，按 `updated_ms` 从新到旧，同一毫秒的按 `id`。
    pub async fn flows_all(&self) -> Result<Vec<FlowRow>, StoreError> {
        let rows = sqlx::query("SELECT * FROM flows ORDER BY updated_ms DESC, id").fetch_all(self.pool()).await?;
        Ok(rows.iter().map(row_of).collect())
    }

    pub async fn flow_get(&self, id: &str) -> Result<Option<FlowRow>, StoreError> {
        let r = sqlx::query("SELECT * FROM flows WHERE id = ?").bind(id).fetch_optional(self.pool()).await?;
        Ok(r.as_ref().map(row_of))
    }

    pub async fn flow_count(&self) -> Result<i64, StoreError> {
        Ok(sqlx::query("SELECT COUNT(*) FROM flows").fetch_one(self.pool()).await?.get(0))
    }

    /// 新建，或整份替换（`created_ms` 保持原值）。
    pub async fn flow_upsert(&self, r: &FlowRow) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO flows (id, name, definition, created_ms, updated_ms) VALUES (?,?,?,?,?) \
             ON CONFLICT(id) DO UPDATE SET name = excluded.name, definition = excluded.definition, \
             updated_ms = excluded.updated_ms",
        )
        .bind(&r.id)
        .bind(&r.name)
        .bind(&r.definition)
        .bind(r.created_ms as i64)
        .bind(r.updated_ms as i64)
        .execute(self.pool())
        .await?;
        Ok(())
    }

    /// 删除；返回有没有这一行。
    pub async fn flow_delete(&self, id: &str) -> Result<bool, StoreError> {
        Ok(sqlx::query("DELETE FROM flows WHERE id = ?").bind(id).execute(self.pool()).await?.rows_affected() > 0)
    }
}
