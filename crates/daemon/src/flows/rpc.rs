//! `flow.*` 的处理（docs/spec/daemon.md § 30.12）：`list`、`get`、`validate` 任何调用者都能调（包括自报 `mcp` 的），
//! `put`、`delete` 只由人调。写操作在 [`Store::flow_lock`](crate::store::Store::flow_lock) 里串行：
//! 「`if_updated_ms`」「100 份的上限」「相同就不写」都是读了再写。
//!
//! 流程的 `name`、`title`、`label`、`prompt`、`note` 是用户内容：不进日志，不进审计，也不放进错误消息（审计只记个数）。

use anycon_protocol::*;
use serde_json::json;

use super::{builtin, store::encode_definition, store::FlowRow, validate};
use crate::clients::Caller;
use crate::daemon::Ctx;
use crate::store::StoreError;
use crate::util::now_ms;

/// 人保存的流程最多这么多份。
pub const MAX_FLOWS: i64 = 100;

type RpcResult<T> = Result<T, RpcError>;

pub(crate) fn internal(e: impl Into<StoreError>) -> RpcError {
    let e = e.into();
    // 只带数据库错误本身，不带流程内容
    tracing::warn!(error = %e, "flow storage error");
    RpcError::new(ErrorCode::Internal, "flow storage error")
}

pub(crate) fn invalid(field: &str, reason: &str, message: &str) -> RpcError {
    let mut e = RpcError::new(ErrorCode::Invalid, message);
    if let Some(d) = e.data.as_mut() {
        d.field = Some(field.to_string());
        d.reason = Some(reason.to_string());
    }
    e
}

pub(crate) fn not_found(_id: &str) -> RpcError {
    RpcError::new(ErrorCode::NotFound, "flow not found")
}

pub(crate) fn forbidden_agent() -> RpcError {
    RpcError::new(ErrorCode::Forbidden, "an agent connection cannot save or delete a flow")
}

fn forbidden_builtin() -> RpcError {
    let mut e = RpcError::new(ErrorCode::Forbidden, "a built-in flow is read-only; save a copy under a new id");
    if let Some(d) = e.data.as_mut() {
        d.reason = Some("builtin".into());
    }
    e
}

/// 只由人调的流程方法被自报 `mcp` 的连接调了。
pub(crate) fn forbidden_human() -> RpcError {
    RpcError::new(ErrorCode::Forbidden, "an agent connection cannot change flows or flow runs")
}

fn is_builtin(id: &str) -> bool {
    id.starts_with(FLOW_BUILTIN_PREFIX)
}

/// 行读不出来：只记 id，跳过或报 `internal`。
fn parse_row(row: &FlowRow) -> Option<Flow> {
    let f = row.parse();
    if f.is_none() {
        tracing::warn!(flow_id = %row.id, "a stored flow definition cannot be read");
    }
    f
}

/// `flow.list`：内置模板在前，人保存的按 `updated_ms` 从新到旧。读不出来的行也列出来（`errors` 里有 `format` / `definition`），
/// 它们占 100 份的名额，要看得见、删得掉。
pub async fn list(c: &Ctx) -> RpcResult<FlowListResult> {
    let mut flows: Vec<FlowSummary> = builtin::all().iter().map(FlowSummary::from).collect();
    for row in c.store.flows_all().await.map_err(internal)? {
        flows.push(match parse_row(&row) {
            Some(f) => FlowSummary::from(&f),
            None => row.unreadable_summary(),
        });
    }
    Ok(FlowListResult { flows })
}

/// `flow.get`。
pub async fn get(c: &Ctx, p: FlowIdParams) -> RpcResult<Flow> {
    if is_builtin(&p.id) {
        return builtin::get(&p.id).ok_or_else(|| not_found(&p.id));
    }
    crate::todos::check_id(&p.id)?;
    let row = c.store.flow_get(&p.id).await.map_err(internal)?.ok_or_else(|| not_found(&p.id))?;
    parse_row(&row).ok_or_else(|| RpcError::new(ErrorCode::Internal, "the stored flow cannot be read"))
}

/// `flow.validate`：只校验，不保存；不看 `flow.id`。
pub fn validate(p: FlowValidateParams) -> FlowValidateResult {
    let check = validate::check(&p.flow);
    FlowValidateResult { errors: check.errors, warnings: check.warnings, bounds: check.bounds }
}

/// `flow.put`：按 `flow.id` 新建或整份替换。
pub async fn put(c: &Ctx, caller: &Caller, p: FlowPutParams) -> RpcResult<Flow> {
    if caller.is_mcp() {
        return Err(forbidden_agent());
    }
    let req = p.flow;
    if is_builtin(&req.id) {
        return Err(forbidden_builtin());
    }
    crate::todos::check_id(&req.id)?;
    let check = validate::check(&req);
    if let Some(first) = check.errors.first() {
        let code = if first.code == FlowIssueCode::Unsupported { ErrorCode::Unsupported } else { ErrorCode::Invalid };
        let mut e = RpcError::new(code, "the flow definition is not valid");
        if let Some(d) = e.data.as_mut() {
            d.field = Some("flow".into());
            d.reason = Some(first.code.as_str().to_string());
            d.issues = check.errors.clone();
        }
        return Err(e);
    }
    let name = req.name.trim().to_string();

    let _w = c.store.flow_lock().lock().await;
    let existing = c.store.flow_get(&req.id).await.map_err(internal)?;
    if let Some(expected) = p.if_updated_ms {
        let cur = existing.as_ref().ok_or_else(|| not_found(&req.id))?;
        if cur.updated_ms != expected {
            let mut e = invalid("if_updated_ms", "changed", "the flow changed since it was read");
            if let Some(d) = e.data.as_mut() {
                d.updated_ms = Some(cur.updated_ms);
            }
            return Err(e);
        }
    }
    if existing.is_none() && c.store.flow_count().await.map_err(internal)? >= MAX_FLOWS {
        return Err(invalid("flows", "too_many", "too many saved flows; delete one first"));
    }
    // 内容没变：什么都不写，也不审计、不通知
    if let Some(old) = existing.as_ref().and_then(|r| r.parse()) {
        if old.name == name && old.format == req.format && old.roles == req.roles && old.body == req.body {
            return Ok(old);
        }
    }
    let now = now_ms();
    let (created_ms, updated_ms) = match &existing {
        Some(r) => (r.created_ms, crate::todos::next_updated_ms(now, r.updated_ms)),
        None => (now, now),
    };
    let row = FlowRow {
        id: req.id.clone(),
        name: name.clone(),
        definition: encode_definition(req.format, &req.roles, &req.body).map_err(internal)?,
        created_ms,
        updated_ms,
    };
    c.store.flow_upsert(&row).await.map_err(internal)?;
    let flow = Flow {
        id: req.id,
        name,
        format: req.format,
        builtin: false,
        roles: req.roles,
        body: req.body,
        created_ms,
        updated_ms,
        bounds: check.bounds.unwrap_or_default(),
        warnings: check.warnings,
        errors: Vec::new(),
    };
    c.audit
        .record(
            caller,
            "flow.put",
            Some(&flow.id),
            json!({
                "replaced": existing.is_some(),
                "nodes": validate::stats(&flow.body).nodes,
                "roles": flow.roles.len(),
                "max_dispatches": flow.bounds.max_dispatches,
            }),
        )
        .await;
    c.clients.broadcast(
        methods::FLOW_CHANGED,
        FlowChanged { id: flow.id.clone(), flow: Some(FlowSummary::from(&flow)), deleted: false },
    );
    Ok(flow)
}

/// `flow.delete`：物理删除。已经开始的运行用的是快照，不受影响。
pub async fn delete(c: &Ctx, caller: &Caller, p: FlowIdParams) -> RpcResult<()> {
    if caller.is_mcp() {
        return Err(forbidden_agent());
    }
    if is_builtin(&p.id) {
        return Err(forbidden_builtin());
    }
    crate::todos::check_id(&p.id)?;
    let _w = c.store.flow_lock().lock().await;
    if !c.store.flow_delete(&p.id).await.map_err(internal)? {
        return Err(not_found(&p.id));
    }
    c.audit.record(caller, "flow.delete", Some(&p.id), json!({})).await;
    c.clients.broadcast(methods::FLOW_CHANGED, FlowChanged { id: p.id, flow: None, deleted: true });
    Ok(())
}
