//! 开始一次流程运行（`flow.start`，docs/spec/daemon.md § 30.6）。
//!
//! 校验按 § 30.6 编号的顺序，第一个不过的返回；通过之后在清单的锁里、同一个事务里写运行、清单项的修改和「经过」。
//! 这一步只记下运行：不建 worktree、不开会话、不调度，运行停在 `running`，之后的调度再接手。
//! 流程的名字、标题和提示是用户内容：不进日志，不进审计，也不放进错误消息。

use std::collections::BTreeMap;

use anycon_protocol::*;
use serde_json::json;

use super::builtin;
use super::rpc::{forbidden_human, internal, invalid};
use super::run_store::{flow_run_insert_on, NewRun, MAX_RUNS_PER_TODO};
use super::store::encode_definition;
use super::validate::{self, name_in_field};
use crate::clients::Caller;
use crate::daemon::Ctx;
use crate::todo_dispatch::{actor_of, broadcast_event, compute_activity, event_append_on, OPTION_NO_PUSH};

type RpcResult<T> = Result<T, RpcError>;

/// `limits.max_dispatches` 的取值范围。
pub(super) const MAX_DISPATCHES_RANGE: std::ops::RangeInclusive<u32> = 1..=10000;

fn todo_not_found() -> RpcError {
    RpcError::new(ErrorCode::NotFound, "todo not found")
}

fn with_field(mut e: RpcError, field: String) -> RpcError {
    if let Some(d) = e.data.as_mut() {
        d.field = Some(field);
    }
    e
}

/// `flow.start`。
pub async fn start(c: &Ctx, caller: &Caller, p: FlowStartParams) -> RpcResult<FlowStartResult> {
    // 1. 参数的写法
    crate::todos::check_id(&p.todo_id)
        .map_err(|_| invalid("todo_id", "format", "todo_id must be a lowercase hyphenated UUID"))?;
    if let Some(r) = &p.run_id {
        crate::todos::check_id(r)
            .map_err(|_| invalid("run_id", "format", "run_id must be a lowercase hyphenated UUID"))?;
    }
    if !p.flow_id.starts_with(FLOW_BUILTIN_PREFIX) && crate::todos::check_id(&p.flow_id).is_err() {
        return Err(invalid("flow_id", "format", "flow_id must be a lowercase hyphenated UUID or a built-in id"));
    }
    // 2. 自报了 `mcp` 的本机连接不能开始运行
    if caller.is_mcp() {
        return Err(forbidden_human());
    }
    let run_id = p.run_id.clone().unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    let (_w, old, flow, bounds, given, project, (base, base_display, base_sha)) = loop {
        // 3. 这一项存在
        let _w = c.store.todo_lock().lock().await;
        let old = c.store.todo_get(&p.todo_id).await.map_err(internal)?.ok_or_else(todo_not_found)?;
        // 4. `run_id` 已经是一次运行：同一项、同一份流程 → 原样返回（回执丢了的重试）
        if p.run_id.is_some() {
            if let Some(existing) = c.store.flow_run_get(&run_id).await.map_err(internal)? {
                if existing.todo_id == old.id && existing.flow_id == p.flow_id {
                    let mut todo = old;
                    let mut existing = existing;
                    c.flows.fill_hold(&mut existing);
                    todo.activity = compute_activity(&c.sessions, &todo).await;
                    // 第一次的回执丢了：那次的唤醒也可能还没被调度器取走，再叫一次（多叫无害）
                    c.sessions.flow_signal().wake(&existing.id);
                    return Ok(FlowStartResult { run: existing, todo });
                }
                return Err(invalid("run_id", "used", "run_id was already used by a different run"));
            }
        }
        // 5. 这一项的状态
        if old.source.kind == TodoSourceKind::Twin {
            return Err(invalid(
                "todo_id",
                "twin_source",
                "a todo added by another node's twin cannot start a flow run",
            ));
        }
        if old.state.is_closed() {
            return Err(invalid("todo_id", "closed", "a closed todo cannot start a flow run; reopen it first"));
        }
        if old.repeat.is_some() {
            return Err(invalid(
                "todo_id",
                "repeat_template",
                "a repeating todo is a template and cannot start a flow run",
            ));
        }
        if let Some(active) = c.store.flow_run_active_for(&old.id).await.map_err(internal)? {
            let mut e = invalid("todo_id", "run_active", "this todo already has a flow run that has not finished");
            if let Some(d) = e.data.as_mut() {
                d.run_id = Some(active.id);
            }
            return Err(e);
        }
        if old.runs.len() >= MAX_RUNS_PER_TODO {
            return Err(invalid("todo_id", "too_many_runs", "a todo can start at most 20 flow runs"));
        }
        // 6. 流程：存在，并且按当前版本重新校验没有错误
        let flow = load_flow(c, &p.flow_id).await?;
        let check = validate::check(&flow);
        if let Some(first) = check.errors.first() {
            let code =
                if first.code == FlowIssueCode::Unsupported { ErrorCode::Unsupported } else { ErrorCode::Invalid };
            let mut e = RpcError::new(code, "the flow definition is not valid");
            if let Some(d) = e.data.as_mut() {
                d.field = Some("flow_id".into());
                d.reason = Some(first.code.as_str().to_string());
            }
            return Err(e);
        }
        let bounds = check.bounds.unwrap_or_default();
        // 7. 项目和 base
        let given = match p.project.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(s) => Some(crate::todos::check_project(s)?),
            None => None,
        };
        let project = given
            .clone()
            .or_else(|| old.project.clone())
            .ok_or_else(|| invalid("project", "missing", "the todo has no project; pass one to start a run"))?;
        // 文件系统和 git 在清单锁外做；期间项或幂等键发生变化就从第 3 条重新看。
        drop(_w);
        let dir = c.workspace.project_path(&project)?;
        let base = c.worktrees.check_base(&dir, p.base.as_deref()).await;
        let lock = c.store.todo_lock().lock().await;
        if c.store.todo_get(&p.todo_id).await.map_err(internal)?.as_ref() != Some(&old)
            || (p.run_id.is_some() && c.store.flow_run_get(&run_id).await.map_err(internal)?.is_some())
        {
            continue;
        }
        break (lock, old, flow, bounds, given, project, base?);
    };
    // 8. 本机定义，包括所有分支。先去重，再按字节序返回缺少的名字。
    let mut missing = super::engine::check_names(&flow.body);
    if !missing.is_empty() {
        for check in super::checks::definitions(c, &project).await? {
            missing.remove(check.name.as_str());
        }
        if !missing.is_empty() {
            let mut e = invalid("checks", "undefined", "undefined project checks");
            if let Some(d) = e.data.as_mut() {
                d.names = missing.into_iter().map(str::to_owned).collect();
            }
            return Err(e);
        }
    }
    // 9. 这里只看后端，不占用调用或查看预算。
    if bounds.max_judge_calls > 0 && !super::judge::usable(c) {
        return Err(invalid("judge", "not_configured", "flow judge is unavailable"));
    }
    // 10. 角色
    let roles = resolve_roles(c, &flow, &p.roles)?;
    // 11. 上限
    let now = c.judge.clock().now();
    let max_dispatches = p.limits.and_then(|l| l.max_dispatches).unwrap_or(bounds.max_dispatches.max(1));
    if !MAX_DISPATCHES_RANGE.contains(&max_dispatches) {
        return Err(invalid("limits.max_dispatches", "range", "limits.max_dispatches must be 1-10000"));
    }
    let deadline_ms = p.limits.and_then(|l| l.deadline_ms);
    if deadline_ms.is_some_and(|d| d <= now) {
        return Err(invalid("limits.deadline_ms", "past", "limits.deadline_ms must be in the future"));
    }
    let limits = FlowLimits { max_dispatches, deadline_ms };
    // 12. 节点：整体暂停、今天的次数
    let config = c.store.flow_config_get().await.map_err(internal)?;
    if config.paused {
        return Err(invalid("flow", "paused", "flow runs are paused on this node"));
    }
    if super::runs::today_dispatches(c).await? >= config.daily_dispatches {
        return Err(invalid("flow", "budget", "today's flow dispatch budget is used up"));
    }

    // ---- 全部或全无：运行、清单项的修改和「经过」在同一个事务里
    // 所有运行的开始时间严格递增：一个排序（`started_ms`，同一毫秒的按 id）到处通用，`before_ms` 翻页因此不丢项
    let started_ms =
        c.store.flow_run_max_started().await.map_err(internal)?.map_or(now, |m| now.max(m.saturating_add(1)));
    let run = FlowRun {
        id: run_id.clone(),
        todo_id: old.id.clone(),
        flow_id: p.flow_id.clone(),
        flow_name: flow.name.clone(),
        project: project.clone(),
        status: FlowRunStatus::Running,
        pause: None,
        gate: None,
        hold: None,
        roles,
        limits,
        dispatches: 0,
        worktree: None,
        last_seq: 0,
        started_by: actor_of(caller),
        started_ms,
        finished_ms: None,
    };
    let new_run = NewRun {
        run: run.clone(),
        base,
        base_display,
        base_sha,
        definition: encode_definition(flow.format, &flow.roles, &flow.body).map_err(internal)?,
    };
    let mut new = old.clone();
    let project_changed =
        given.as_deref().is_some_and(|g| old.project.as_deref().is_none_or(|o| !c.workspace.same_project_name(g, o)));
    if project_changed {
        new.project = given.clone();
    }
    let unreviewed_cleared = old.unreviewed;
    new.unreviewed = false;
    let handler_changed = old.handler == TodoHandler::Twin;
    if handler_changed {
        new.handler = TodoHandler::Me;
    }
    let by = actor_of(caller);
    // 项自己的内容变了（项目、收下、处理人）才动 `updated_ms`；多一次运行不算修改内容
    let item_changed = project_changed || unreviewed_cleared || handler_changed;
    if item_changed {
        new.updated_ms = crate::todos::next_updated_ms(now, old.updated_ms);
    }
    let committed: Result<Vec<TodoEvent>, crate::store::StoreError> = async {
        let mut tx = c.store.pool().begin().await?;
        flow_run_insert_on(&mut tx, &new_run).await?;
        let mut events = Vec::new();
        if item_changed {
            crate::todos::save_todo_on(&mut *tx, &new).await?;
        }
        if handler_changed {
            events.push(
                event_append_on(
                    &mut tx,
                    &new.id,
                    started_ms,
                    TodoEventData::Handler { from: TodoHandler::Twin, to: TodoHandler::Me, by: by.clone() },
                )
                .await?,
            );
        }
        events.push(
            event_append_on(
                &mut tx,
                &new.id,
                started_ms,
                TodoEventData::FlowStarted {
                    run_id: run.id.clone(),
                    flow_id: run.flow_id.clone(),
                    flow_name: run.flow_name.clone(),
                    by,
                },
            )
            .await?,
        );
        tx.commit().await?;
        Ok(events)
    }
    .await;
    let events = committed.map_err(internal)?;
    if handler_changed {
        // 人接手了：Twin 还开着的问题作废（和 `todo.update`、人在会话里接手同一个做法），仍在清单的锁里
        // 运行已经提交了：作废失败不能让这次开始报错（重试只会拿回这次运行，审计和通知就再也不会补上），记下来接着走
        if let Err(e) = crate::twin::void_questions(c, &new.id).await {
            tracing::warn!(todo = %new.id, code = ?e.data.as_ref().map(|d| d.code), "cannot void the twin's questions after starting a flow run");
        }
    }

    let role_audit: BTreeMap<&String, serde_json::Value> = run
        .roles
        .iter()
        .map(|(name, r)| {
            let mut v = json!({ "agent": r.agent, "mode": r.mode, "no_push": r.no_push });
            if let Some(m) = &r.model {
                v["model"] = json!(m);
            }
            (name, v)
        })
        .collect();
    c.audit
        .record(
            caller,
            "flow.start",
            Some(&run.id),
            json!({
                "todo": new.id,
                "flow": run.flow_id,
                "project": run.project,
                "roles": role_audit,
                "limits": run.limits,
            }),
        )
        .await;
    new.runs.push(run.id.clone());
    new.activity = compute_activity(&c.sessions, &new).await;
    c.sessions.todo_signal().note_sent(&new.id, new.activity);
    crate::todos::notify_changed(
        &c.clients,
        TodoChanged { id: new.id.clone(), todo: Some(new.clone()), deleted: false },
    );
    for ev in events {
        broadcast_event(&c.clients, &new.id, ev);
    }
    c.clients.broadcast(methods::FLOW_RUN_CHANGED, FlowRunChanged { run: run.clone() });
    c.sessions.flow_signal().wake(&run.id);
    Ok(FlowStartResult { run, todo: new })
}

/// 内置模板，或人保存的流程；读不出来的存档是 `internal`。
async fn load_flow(c: &Ctx, id: &str) -> RpcResult<Flow> {
    let not_found = || RpcError::new(ErrorCode::NotFound, "flow not found");
    if id.starts_with(FLOW_BUILTIN_PREFIX) {
        return builtin::get(id).ok_or_else(not_found);
    }
    let row = c.store.flow_get(id).await.map_err(internal)?.ok_or_else(not_found)?;
    row.parse().ok_or_else(|| RpcError::new(ErrorCode::Internal, "the stored flow cannot be read"))
}

/// 解析每个角色（§ 30.6「角色的解析」）：按名字的字节序，`differ_from` 指向的角色先解析。
pub(crate) fn resolve_roles(
    c: &Ctx,
    flow: &Flow,
    requested: &BTreeMap<String, FlowRole>,
) -> RpcResult<BTreeMap<String, FlowRunRole>> {
    if let Some(name) = requested.keys().find(|n| !flow.roles.contains_key(*n)) {
        return Err(invalid(
            &format!("roles.{}", name_in_field(name)),
            "unknown_role",
            "the request overrides a role the flow does not declare",
        ));
    }
    let ready = ready_agents(c);
    let mut out: BTreeMap<String, FlowRunRole> = BTreeMap::new();
    for name in flow.roles.keys() {
        resolve_one(c, flow, requested, &ready, name, &mut out)?;
    }
    Ok(out)
}

/// ready 的 agent，按 id 排序。
fn ready_agents(c: &Ctx) -> Vec<String> {
    let mut ids: Vec<String> = c
        .agents
        .list()
        .agents
        .iter()
        .filter(|a| a.status == AgentStatus::Ready && usable_for_flow(a))
        .map(|a| a.id.clone())
        .collect();
    ids.sort();
    ids
}

fn resolve_one(
    c: &Ctx,
    flow: &Flow,
    requested: &BTreeMap<String, FlowRole>,
    ready: &[String],
    name: &str,
    out: &mut BTreeMap<String, FlowRunRole>,
) -> RpcResult<()> {
    if out.contains_key(name) {
        return Ok(());
    }
    let declared = &flow.roles[name];
    if let Some(target) = declared.differ_from.as_deref().filter(|t| flow.roles.contains_key(*t)) {
        // 校验过的流程没有环；`out` 没有它就是还没解析，先解析
        if !out.contains_key(target) && target != name {
            resolve_one(c, flow, requested, ready, target, out)?;
        }
    }
    let req = requested.get(name);
    // 请求给的 agent 和流程里写的不同：model / thinking / mode 是为流程里那个 agent 写的，不能带到另一个 agent 上，
    // 只看请求（没给的用新 agent 的缺省）。流程没写 agent 时请求给的 agent 也算「不同」。
    let switched = req.and_then(|r| r.agent.as_ref()).is_some_and(|a| declared.agent.as_ref() != Some(a));
    let pick = |f: fn(&FlowRole) -> Option<&String>| {
        req.and_then(f).or_else(|| if switched { None } else { f(declared) }).cloned()
    };
    // agent 本身不受这条影响：请求的优先，没有就用流程里的
    let pick_agent_field = || req.and_then(|r| r.agent.as_ref()).or(declared.agent.as_ref()).cloned();
    let field = |f: &str| format!("roles.{name}.{f}");

    // agent
    let agent = match pick_agent_field() {
        Some(a) => a,
        None => {
            let other = declared.differ_from.as_deref().and_then(|t| out.get(t)).map(|r| r.agent.as_str());
            match pick_agent(ready, other) {
                Some(a) => a,
                None => {
                    return Err(with_field(
                        RpcError::new(ErrorCode::AgentUnavailable, "no agent is ready"),
                        field("agent"),
                    ))
                }
            }
        }
    };
    let info = c
        .agents
        .info(&agent)
        .ok_or_else(|| with_field(RpcError::new(ErrorCode::AgentUnavailable, "unknown agent"), field("agent")))?;
    if !usable_for_flow(&info) {
        return Err(invalid(&field("agent"), "mirrored", "a flow run cannot use a mirrored agent"));
    }
    if info.status != AgentStatus::Ready {
        return Err(with_field(crate::sessions::unavailable(&info.status, &agent), field("agent")));
    }

    // model / thinking / mode
    let given_mode = pick(|r| r.mode.as_ref());
    let mut selected = c.agents.apply_defaults(
        &agent,
        &info,
        SessionSettings {
            model: pick(|r| r.model.as_ref()),
            thinking: pick(|r| r.thinking.as_ref()),
            mode: given_mode.clone(),
            ..Default::default()
        },
    );
    if given_mode.is_none() {
        if let Some(m) = info.modes.iter().find(|m| m.unattended && !c.agents.is_dangerous_mode(&agent, &info, &m.id)) {
            selected.mode = Some(m.id.clone());
        }
    }
    if selected.mode.as_ref().is_some_and(|m| c.agents.is_dangerous_mode(&agent, &info, m)) {
        return Err(invalid(&field("mode"), "dangerous", "a flow run cannot use a dangerous mode"));
    }

    // no_push
    // 只有这次开始的请求才算确认：存档里的 `no_push` 只是客户端预填用的提示，这里不看
    let given_no_push = req.and_then(|r| r.no_push);
    let supports = info.options.iter().any(|o| o.id == OPTION_NO_PUSH && o.kind == ConfigOptionKind::Bool);
    let no_push = if supports {
        let v = given_no_push.unwrap_or(true);
        selected.options.insert(OPTION_NO_PUSH.to_string(), json!(v));
        v
    } else if given_no_push == Some(false) {
        false
    } else {
        let mut e = RpcError::new(
            ErrorCode::Unsupported,
            "this agent cannot block pushes and pull requests; pass no_push = false for the role to use it anyway",
        );
        if let Some(d) = e.data.as_mut() {
            d.field = Some(field("no_push"));
            d.reason = Some("no_push".into());
        }
        return Err(e);
    };
    c.agents.validate_settings(&agent, &info, &selected).map_err(|mut e| {
        if let Some(d) = e.data.as_mut() {
            d.field = Some(match d.field.take() {
                Some(f) => format!("roles.{name}.{f}"),
                None => format!("roles.{name}"),
            });
        }
        e
    })?;
    out.insert(
        name.to_string(),
        FlowRunRole {
            agent,
            model: selected.model,
            thinking: selected.thinking,
            mode: selected.mode.unwrap_or_default(),
            no_push,
        },
    );
    Ok(())
}

/// 没指定 agent 的角色选哪个（§ 30.6）：`other` 是 `differ_from` 指向的角色已经解析出的 agent。有它就取第一个和它不同的 ready agent，
/// 没有不同的就用同一个；没有 `differ_from` 就取第一个 ready 的。`ready` 已按 id 排序。
/// 能担任流程角色的 agent：本机的。镜像 agent（`host` 有值）的进程在别的节点上，收尾要的「先收掉进程、确认它退出了再提交」
/// 在这里确认不了（docs/spec/daemon.md § 30.6）。
fn usable_for_flow(info: &AgentInfo) -> bool {
    info.host.is_none()
}

pub(crate) fn pick_agent(ready: &[String], other: Option<&str>) -> Option<String> {
    match other {
        Some(o) => ready.iter().find(|a| a.as_str() != o).or_else(|| ready.iter().find(|a| a.as_str() == o)).cloned(),
        None => ready.first().cloned(),
    }
}

#[cfg(test)]
mod tests {
    use super::{pick_agent, usable_for_flow};

    fn ready(ids: &[&str]) -> Vec<String> {
        ids.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn a_role_that_differs_from_another_takes_a_different_ready_agent() {
        assert_eq!(pick_agent(&ready(&["a", "b", "c"]), None).as_deref(), Some("a"));
        assert_eq!(pick_agent(&ready(&["a", "b", "c"]), Some("a")).as_deref(), Some("b"));
        assert_eq!(pick_agent(&ready(&["a", "b", "c"]), Some("b")).as_deref(), Some("a"));
        // 只有一个 ready 的：用同一个
        assert_eq!(pick_agent(&ready(&["a"]), Some("a")).as_deref(), Some("a"));
        // 目标的 agent 已经不在 ready 里：取第一个 ready 的
        assert_eq!(pick_agent(&ready(&["b", "c"]), Some("a")).as_deref(), Some("b"));
        assert_eq!(pick_agent(&[], Some("a")), None);
        assert_eq!(pick_agent(&[], None), None);
    }

    #[test]
    fn a_mirrored_agent_cannot_take_a_role() {
        let agent = |host: serde_json::Value| -> anycon_protocol::AgentInfo {
            serde_json::from_value(serde_json::json!({
                "id": "claude-code", "label": "Claude Code", "driver": "claude-code", "enabled": true,
                "status": "ready", "probed_at_ms": 0, "host": host,
            }))
            .unwrap()
        };
        assert!(usable_for_flow(&agent(serde_json::Value::Null)));
        assert!(!usable_for_flow(&agent(serde_json::json!({ "node_id": "n1", "name": "Mac" }))));
    }
}
