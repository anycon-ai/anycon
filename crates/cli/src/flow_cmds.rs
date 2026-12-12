//! `anycon flow`：定义、运行、gate 与节点设置（docs/spec/cli.md § 3.11，docs/spec/daemon.md § 30.12）。

use std::collections::BTreeMap;
use std::path::Path;

use anycon_protocol::*;
use serde::{de::DeserializeOwned, Serialize};
use serde_json::{json, Value};

use crate::cli::{FlowCmd, FlowConfigArgs, FlowLimitArgs, FlowResumeArgs, FlowRunArgs};
use crate::commands::{refuse_inside_agent_session, resolve_mirror_agent, App};
use crate::conn::Conn;
use crate::error::{CliError, Result, EXIT_ERROR, EXIT_USAGE};
use crate::output::{table_cell, visible};
use crate::{render, todo_cmds};

impl FlowConfigArgs {
    fn params(&self) -> FlowConfigSetParams {
        let paused = if self.pause {
            Some(true)
        } else if self.unpause {
            Some(false)
        } else {
            None
        };
        FlowConfigSetParams { paused, daily_dispatches: self.daily_dispatches, max_sessions: self.max_sessions }
    }
}

pub async fn flow(app: &App, cmd: FlowCmd) -> Result<u8> {
    let write = match &cmd {
        FlowCmd::Ls
        | FlowCmd::Show { .. }
        | FlowCmd::Export { .. }
        | FlowCmd::Validate { .. }
        | FlowCmd::Runs { .. }
        | FlowCmd::Status { .. } => None,
        FlowCmd::Save { .. } => Some("flow save"),
        FlowCmd::Rm { .. } => Some("flow rm"),
        FlowCmd::Run(_) => Some("flow run"),
        FlowCmd::Pause { .. } => Some("flow pause"),
        FlowCmd::Cancel { .. } => Some("flow cancel"),
        FlowCmd::Resume(_) => Some("flow resume"),
        FlowCmd::Approve { .. } => Some("flow approve"),
        FlowCmd::Stop { .. } => Some("flow stop"),
        FlowCmd::Config(args) => (args.params() != FlowConfigSetParams::default()).then_some("flow config"),
    };
    if let Some(command) = write {
        refuse_inside_agent_session(command)?;
    }

    let conn = app.conn().await?;
    let info: NodeInfo = conn.call(methods::NODE_INFO, Empty {}).await?;
    if !info.capabilities.flow {
        return Err(CliError::new(
            EXIT_ERROR,
            "unsupported",
            "this node does not advertise flow support (capabilities.flow)",
        ));
    }

    match cmd {
        FlowCmd::Ls => display(app, &conn, methods::FLOW_LIST, Empty {}, render::flow_list).await?,
        FlowCmd::Show { id } => {
            display(app, &conn, methods::FLOW_GET, FlowIdParams { id }, render::flow_definition).await?
        }
        FlowCmd::Export { id } => {
            let value = conn.call_raw(methods::FLOW_GET, FlowIdParams { id }).await?;
            if app.json() {
                app.out.json_line(&value);
            } else {
                println!("{}", serde_json::to_string_pretty(&value)?);
            }
        }
        FlowCmd::Validate { file } => {
            let value = conn.call_raw(methods::FLOW_VALIDATE, json!({ "flow": read_definition(&file)? })).await?;
            let result: FlowValidateResult = decode(methods::FLOW_VALIDATE, value.clone())?;
            print_response(app, &value, || render::flow_validation(&result));
            if !result.errors.is_empty() {
                return Ok(EXIT_USAGE);
            }
        }
        FlowCmd::Save { file } => {
            let mut flow = read_definition(&file)?;
            flow.entry("id").or_insert_with(|| json!(uuid::Uuid::new_v4().to_string()));
            display(app, &conn, methods::FLOW_PUT, json!({ "flow": flow }), |saved: &Flow| {
                format!(
                    "Saved {} ({})\n{}",
                    visible(&saved.name),
                    visible(&saved.id),
                    render::flow_issues("warning", &saved.warnings)
                )
            })
            .await?;
        }
        FlowCmd::Rm { id } => {
            display(app, &conn, methods::FLOW_DELETE, FlowIdParams { id: id.clone() }, |_: &Empty| {
                format!("Removed {}\n", visible(&id))
            })
            .await?;
        }
        FlowCmd::Run(args) => {
            let todo = todo_id(&conn, &args.todo).await?;
            let mut args = args;
            resolve_role_agents(&conn, &mut args.role).await?;
            display(app, &conn, methods::FLOW_START, start_params(todo, args), |result: &FlowStartResult| {
                render::flow_run(&result.run)
            })
            .await?;
        }
        FlowCmd::Runs { todo } => {
            let todo_id = match todo {
                Some(id) => Some(todo_id(&conn, &id).await?),
                None => None,
            };
            let params = FlowRunsParams { todo_id, ..Default::default() };
            display(app, &conn, methods::FLOW_RUNS, params, render::flow_runs).await?;
        }
        FlowCmd::Status { run } => {
            let value = run_status(&conn, run).await?;
            if app.json() {
                app.out.json_line(&value);
            } else {
                let result: FlowRunGetResult = decode(methods::FLOW_RUN_GET, value)?;
                let agents = status_agents(&conn, &result).await;
                print!("{}", render::flow_status(&result, &agents));
            }
        }
        FlowCmd::Pause { run } => {
            display(app, &conn, methods::FLOW_RUN_PAUSE, FlowRunIdParams { id: run }, render::flow_run).await?;
        }
        FlowCmd::Cancel { run } => {
            display(app, &conn, methods::FLOW_RUN_CANCEL, FlowRunIdParams { id: run }, render::flow_run).await?;
        }
        FlowCmd::Resume(args) => {
            display(app, &conn, methods::FLOW_RUN_RESUME, resume_params(args), render::flow_run).await?;
        }
        FlowCmd::Approve { run, file } => {
            gate_answer(app, &conn, run, FlowGateDecision::Approve, file.as_deref()).await?
        }
        FlowCmd::Stop { run } => gate_answer(app, &conn, run, FlowGateDecision::Stop, None).await?,
        FlowCmd::Config(args) => {
            let params = args.params();
            if params == FlowConfigSetParams::default() {
                display(app, &conn, methods::FLOW_CONFIG_GET, Empty {}, render::flow_config).await?;
            } else {
                display(app, &conn, methods::FLOW_CONFIG_SET, params, render::flow_config).await?;
            }
        }
    }
    Ok(0)
}

async fn status_agents(conn: &Conn, result: &FlowRunGetResult) -> Vec<AgentInfo> {
    if !render::flow_status_needs_agents(result) {
        return Vec::new();
    }
    agents_or_empty(conn.call(methods::AGENT_LIST, json!({})).await)
}

/// 列表只用来补充暂停说明，读不到时仍照常显示状态。
fn agents_or_empty(list: Result<AgentListResult>) -> Vec<AgentInfo> {
    list.map(|list| list.agents).unwrap_or_default()
}

fn decode<T: DeserializeOwned>(method: &str, value: Value) -> Result<T> {
    serde_json::from_value(value).map_err(|e| CliError::general(format!("unexpected response to {method}: {e}")))
}

fn print_response(app: &App, value: &Value, human: impl FnOnce() -> String) {
    if app.json() {
        app.out.json_line(value);
    } else {
        print!("{}", human());
    }
}

/// JSON 输出直接使用线路上的形状，保留新节点发来的字段和枚举值（docs/protocol.md § 5.11）。
async fn display<T: DeserializeOwned>(
    app: &App,
    conn: &Conn,
    method: &str,
    params: impl Serialize,
    human: impl FnOnce(&T) -> String,
) -> Result<()> {
    let value = conn.call_raw(method, params).await?;
    if app.json() {
        app.out.json_line(&value);
    } else {
        print!("{}", human(&decode(method, value)?));
    }
    Ok(())
}

fn read_json<T: DeserializeOwned>(path: &Path) -> Result<T> {
    let label = visible(&path.display().to_string());
    let bytes = std::fs::read(path).map_err(|e| CliError::general(format!("cannot read {label}: {e}")))?;
    serde_json::from_slice(&bytes).map_err(|e| CliError::usage(format!("invalid JSON in {label}: {e}")))
}

fn read_definition(path: &Path) -> Result<serde_json::Map<String, Value>> {
    // 由目标节点按自己的协议版本解读和校验定义，保留本机 CLI 不认识的步骤和字段。
    read_json(path)
}

async fn todo_id(conn: &Conn, key: &str) -> Result<String> {
    Ok(match todo_cmds::resolve_todo(conn, key, false).await? {
        Ok(todo) => todo.id,
        Err(id) => id,
    })
}

fn limits(args: FlowLimitArgs) -> Option<FlowStartLimits> {
    let limits = FlowStartLimits { max_dispatches: args.max_dispatches, deadline_ms: args.deadline };
    (limits != FlowStartLimits::default()).then_some(limits)
}

/// 把 `--role` 里的镜像 agent（`<agent>@<节点>`）解析成完整的 agent id，规则同 `anycon new --agent`。
/// 没有镜像 agent 时不查 agent 列表。
async fn resolve_role_agents(conn: &Conn, roles: &mut [(String, String, Option<String>)]) -> Result<()> {
    if !roles.iter().any(|(_, agent, _)| agent.contains('@')) {
        return Ok(());
    }
    let r: AgentListResult = conn.call(methods::AGENT_LIST, json!({})).await?;
    for (_, agent, model) in roles.iter_mut().filter(|(_, agent, _)| agent.contains('@')) {
        (*agent, *model) = resolve_role_agent(&r.agents, agent, model.take())?;
    }
    Ok(())
}

/// 节点名可以含 `:`（节点 id 是 32 位十六进制，不含），而 `:` 又分隔模型，所以每个 `:` 都试一次切法：
/// 恰好一种能解析就用它；两种以上都能解析就报错，要求写完整的节点 id；都不能解析时，
/// 有「不唯一」的错误就优先报它（带候选），否则报第一个 `:` 切法的「没有匹配」。
fn resolve_role_agent(agents: &[AgentInfo], agent: &str, model: Option<String>) -> Result<(String, Option<String>)> {
    let Some((name, rest)) = agent.split_once('@') else {
        return Ok((agent.to_owned(), model));
    };
    let rest = match &model {
        Some(model) => format!("{rest}:{model}"),
        None => rest.to_owned(),
    };
    let cuts = rest.match_indices(':').map(|(at, _)| at).filter(|&at| at + 1 < rest.len());
    let mut readings: Vec<(String, Option<String>)> = Vec::new();
    let mut errors = Vec::new();
    for cut in std::iter::once(None).chain(cuts.map(Some)) {
        let (node, model) = match cut {
            Some(at) => (&rest[..at], Some(rest[at + 1..].to_owned())),
            None => (rest.as_str(), None),
        };
        match resolve_mirror_agent(agents, &format!("{name}@{node}"), name, node, "--role") {
            Ok(info) => readings.push((info.id.clone(), model)),
            Err(err) => errors.push(err),
        }
    }
    match readings.len() {
        1 => Ok(readings.remove(0)),
        0 => {
            let ambiguous = errors.iter().position(|err| err.message.starts_with("More than one"));
            // 没有「不唯一」时，保留第一个 `:` 切法（最后一个）的错误，最贴近用户写的原样。
            let at = ambiguous.unwrap_or(errors.len() - 1);
            Err(errors.swap_remove(at))
        }
        _ => {
            let shown = readings
                .iter()
                .map(|(id, model)| match model {
                    Some(model) => format!("{} with model {}", table_cell(id), table_cell(model)),
                    None => table_cell(id),
                })
                .collect::<Vec<_>>()
                .join("; ");
            Err(CliError::usage(format!(
                "{:?} can be read in more than one way: {shown}. Use the full <agent>@<node ID> to say which.",
                table_cell(agent)
            )))
        }
    }
}

fn start_params(todo_id: String, args: FlowRunArgs) -> FlowStartParams {
    let mut roles: BTreeMap<String, FlowRole> = BTreeMap::new();
    for (name, agent, model) in args.role {
        let role = roles.entry(name).or_default();
        role.agent = Some(agent);
        role.model = model;
    }
    for (name, mode) in args.mode {
        roles.entry(name).or_default().mode = Some(mode);
    }
    for name in args.allow_push {
        roles.entry(name).or_default().no_push = Some(false);
    }
    FlowStartParams {
        todo_id,
        flow_id: args.flow,
        run_id: None,
        project: args.project,
        base: args.base,
        roles,
        limits: limits(args.limits),
    }
}

fn resume_params(args: FlowResumeArgs) -> FlowRunResumeParams {
    FlowRunResumeParams {
        id: args.run,
        limits: limits(args.limits),
        clear: args.no_deadline.then_some(FlowClearLimit::DeadlineMs).into_iter().collect(),
        loop_decision: if args.again {
            Some(FlowLoopDecision::Again)
        } else if args.proceed {
            Some(FlowLoopDecision::Proceed)
        } else {
            None
        },
    }
}

/// 展开到第一次读取时的最后一个 seq。运行中可能继续生成记录，翻页仍以第一次读的运行状态为准。
async fn run_status(conn: &Conn, id: String) -> Result<Value> {
    let mut result = conn.call_raw(methods::FLOW_RUN_GET, FlowRunGetParams { id: id.clone(), after_seq: None }).await?;
    let bad_page = || CliError::general("unexpected response to flow.run_get: invalid execution page");
    let last_seq = result["run"]["last_seq"].as_u64().ok_or_else(bad_page)?;
    let mut has_more = result["has_more"].as_bool().ok_or_else(bad_page)?;
    let execs = result["execs"].as_array_mut().ok_or_else(bad_page)?;
    let mut after_seq = 0;
    while has_more {
        let seq =
            execs.last().and_then(|exec| exec["seq"].as_u64()).filter(|&seq| seq > after_seq).ok_or_else(bad_page)?;
        if seq >= last_seq {
            break;
        }
        after_seq = seq;
        let mut page = conn
            .call_raw(methods::FLOW_RUN_GET, FlowRunGetParams { id: id.clone(), after_seq: Some(after_seq) })
            .await?;
        has_more = page["has_more"].as_bool().ok_or_else(bad_page)?;
        execs.append(page["execs"].as_array_mut().ok_or_else(bad_page)?);
    }
    execs.retain(|exec| exec["seq"].as_u64().is_some_and(|seq| seq <= last_seq));
    result["has_more"] = json!(false);
    Ok(result)
}

async fn gate_answer(
    app: &App,
    conn: &Conn,
    id: String,
    decision: FlowGateDecision,
    file: Option<&Path>,
) -> Result<()> {
    let detail: FlowRunGetResult =
        conn.call(methods::FLOW_RUN_GET, FlowRunGetParams { id: id.clone(), after_seq: None }).await?;
    let not_waiting = || CliError::usage("the flow run is not waiting on that gate (not_waiting)");
    let gate = detail.run.gate.filter(|_| detail.run.status == FlowRunStatus::Waiting).ok_or_else(not_waiting)?;
    let approved = match (decision, gate.form, file) {
        (FlowGateDecision::Stop, _, _) | (FlowGateDecision::Approve, FlowGateForm::Confirm, None) => None,
        (FlowGateDecision::Approve, FlowGateForm::Confirm, Some(_)) => {
            return Err(CliError::usage("--file can only be used to approve a review gate"));
        }
        (FlowGateDecision::Approve, FlowGateForm::Review, Some(file)) => Some(read_json(file)?),
        (FlowGateDecision::Approve, FlowGateForm::Review, None) => {
            let exec = if let Some(exec) = detail.execs.into_iter().find(|exec| exec.seq == gate.seq) {
                exec
            } else {
                let params = FlowRunGetParams { id: id.clone(), after_seq: Some(gate.seq.saturating_sub(1)) };
                let page: FlowRunGetResult = conn.call(methods::FLOW_RUN_GET, params).await?;
                page.execs.into_iter().find(|exec| exec.seq == gate.seq).ok_or_else(not_waiting)?
            };
            if exec.status != FlowExecStatus::Waiting {
                return Err(not_waiting());
            }
            Some(
                exec.draft
                    .ok_or_else(|| CliError::general("the node did not return the waiting review gate's draft"))?,
            )
        }
        (FlowGateDecision::Approve, FlowGateForm::Unknown, _) => {
            return Err(CliError::new(
                EXIT_ERROR,
                "unsupported",
                "this version of anycon cannot approve this gate form",
            ));
        }
    };
    let params = FlowGateAnswerParams { run_id: id, seq: gate.seq, decision, approved };
    display(app, conn, methods::FLOW_GATE_ANSWER, params, render::flow_run).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::{Cli, Command};
    use clap::Parser;

    #[test]
    fn start_combines_role_overrides_and_only_allows_push_for_named_roles() {
        let cli = Cli::try_parse_from([
            "anycon",
            "flow",
            "run",
            "todo-id",
            "--role",
            "a=agent:old",
            "--role",
            "a=agent:model",
            "--mode",
            "a=ask",
            "--allow-push",
            "a",
            "--mode",
            "b=plan",
            "--allow-push",
            "c",
        ])
        .unwrap();
        let Command::Flow(FlowCmd::Run(args)) = cli.command else { panic!("expected flow run") };
        let value = serde_json::to_value(start_params(args.todo.clone(), args)).unwrap();
        assert_eq!(
            value,
            json!({
                "todo_id": "todo-id", "flow_id": "builtin:plan-build-review",
                "roles": {
                    "a": {"agent": "agent", "model": "model", "mode": "ask", "no_push": false},
                    "b": {"mode": "plan"},
                    "c": {"no_push": false},
                },
            })
        );
    }

    #[test]
    fn resume_serializes_the_loop_decision_and_deadline_clear() {
        let cli = Cli::try_parse_from([
            "anycon",
            "flow",
            "resume",
            "run-id",
            "--proceed",
            "--no-deadline",
            "--max-dispatches",
            "7",
        ])
        .unwrap();
        let Command::Flow(FlowCmd::Resume(args)) = cli.command else { panic!("expected flow resume") };
        let value = serde_json::to_value(resume_params(args)).unwrap();
        assert_eq!(
            value,
            json!({
                "id": "run-id", "limits": {"max_dispatches": 7}, "clear": ["deadline_ms"], "loop": "proceed",
            })
        );
    }

    fn mirrored(id: &str, node_id: &str, name: &str) -> AgentInfo {
        serde_json::from_value(json!({
            "id": id, "label": "Claude", "driver": "mock", "enabled": true, "status": "ready", "probed_at_ms": 0,
            "host": {"node_id": node_id, "name": name},
        }))
        .unwrap()
    }

    fn node_agents() -> Vec<AgentInfo> {
        vec![
            mirrored("claude-code@0123456789abcdef0123456789abcdef", "0123456789abcdef0123456789abcdef", "Lab"),
            mirrored("claude-code@0123aaaaaaaaaaaaaaaaaaaaaaaaaaaa", "0123aaaaaaaaaaaaaaaaaaaaaaaaaaaa", "Lab: big"),
            mirrored("claude-code@ffff0000ffff0000ffff0000ffff0000", "ffff0000ffff0000ffff0000ffff0000", "Lab"),
            mirrored("claude-code@ee00000000000000000000000000000e", "ee00000000000000000000000000000e", "Studio"),
        ]
    }

    fn resolve(agent: &str, model: Option<&str>) -> Result<(String, Option<String>)> {
        resolve_role_agent(&node_agents(), agent, model.map(str::to_string))
    }

    #[test]
    fn role_agent_without_a_node_is_left_alone() {
        assert_eq!(resolve("claude-code", Some("opus")).unwrap(), ("claude-code".into(), Some("opus".into())));
    }

    #[test]
    fn role_agent_resolves_by_full_id_unique_name_and_unique_prefix() {
        let studio = "claude-code@ee00000000000000000000000000000e".to_string();
        assert_eq!(resolve("claude-code@ee00000000000000000000000000000e", None).unwrap().0, studio);
        assert_eq!(resolve("claude-code@Studio", Some("opus")).unwrap(), (studio.clone(), Some("opus".into())));
        assert_eq!(resolve("claude-code@ee00", None).unwrap().0, studio);
        assert_eq!(resolve("claude-code@0123a", None).unwrap().0, "claude-code@0123aaaaaaaaaaaaaaaaaaaaaaaaaaaa");
    }

    #[test]
    fn role_agent_with_an_ambiguous_or_unknown_node_lists_the_candidates() {
        let err = resolve("claude-code@Lab", None).unwrap_err().message;
        assert!(err.contains("More than one mirrored agent matches"), "{err}");
        assert!(err.contains("Choose --role from: ") && err.contains("0123456789abcdef"), "{err}");
        let err = resolve("claude-code@0123", None).unwrap_err().message;
        assert!(err.contains("More than one") && err.contains("0123aaaa"), "{err}");
        let err = resolve("claude-code@Nowhere", Some("opus")).unwrap_err().message;
        assert!(err.contains("No mirrored agent matches") && err.contains("claude-code@Nowhere"), "{err}");
        assert!(resolve("codex@Studio", None).is_err());
    }

    #[test]
    fn a_colon_in_a_node_name_is_not_taken_for_the_model_separator() {
        // 解析阶段按第一个 `:` 切开，节点名里的 `:` 在这里并回去。
        let cli =
            Cli::try_parse_from(["anycon", "flow", "run", "t", "--role", "coder=claude-code@Lab: big:opus"]).unwrap();
        let Command::Flow(FlowCmd::Run(args)) = cli.command else { panic!("expected flow run") };
        let (_, agent, model) = args.role.into_iter().next().unwrap();
        assert_eq!((agent.as_str(), model.as_deref()), ("claude-code@Lab", Some(" big:opus")));
        let (agent, model) = resolve_role_agent(&node_agents(), &agent, model).unwrap();
        assert_eq!((agent.as_str(), model), ("claude-code@0123aaaaaaaaaaaaaaaaaaaaaaaaaaaa", Some("opus".into())));
        assert_eq!(resolve("claude-code@Lab: big", None).unwrap().0, "claude-code@0123aaaaaaaaaaaaaaaaaaaaaaaaaaaa");
        // 名字里没有 `:` 时，第一个 `:` 之后仍是模型（模型自己也可以含 `:`）
        assert_eq!(resolve("claude-code@Studio", Some("p:m")).unwrap().1.as_deref(), Some("p:m"));
    }

    #[test]
    fn a_node_name_read_two_ways_is_an_error_that_lists_both_readings() {
        let mut agents = node_agents();
        agents.push(mirrored("claude-code@aa000000000000000000000000000001", "aa000000000000000000000000000001", "a"));
        agents.push(mirrored(
            "claude-code@bb000000000000000000000000000002",
            "bb000000000000000000000000000002",
            "a:opus",
        ));
        let err = resolve_role_agent(&agents, "claude-code@a", Some("opus".into())).unwrap_err().message;
        assert!(err.contains("more than one way"), "{err}");
        assert!(err.contains("aa00000000") && err.contains("with model opus") && err.contains("bb00000000"), "{err}");
        assert!(err.contains("full <agent>@<node ID>"), "{err}");
    }

    #[test]
    fn an_ambiguous_reading_is_reported_in_preference_to_no_match() {
        // `Lab` 对不上唯一的节点（两个同名），`Lab:opus` 整体没有匹配：应当看到候选
        let err = resolve("claude-code@Lab", Some("opus")).unwrap_err().message;
        assert!(err.contains("More than one mirrored agent matches"), "{err}");
        assert!(err.contains("Choose --role from: "), "{err}");
    }

    #[test]
    fn a_failed_agent_list_leaves_status_with_no_agents_instead_of_failing() {
        assert!(agents_or_empty(Err(CliError::general("boom"))).is_empty());
        let list = AgentListResult { agents: node_agents(), etag: String::new(), not_modified: false };
        assert_eq!(agents_or_empty(Ok(list)).len(), 4);
    }

    #[tokio::test]
    async fn status_does_not_fetch_agents_for_a_local_role_with_invalid_settings() {
        use std::sync::{Arc, Mutex};
        use tokio::sync::mpsc;

        let flow = anycon_daemon::flows::builtin::plan_build_review();
        let mut result: FlowRunGetResult = serde_json::from_value(json!({
            "flow": flow,
            "run": {
                "id": "run", "todo_id": "todo", "flow_id": flow.id, "flow_name": flow.name,
                "project": "project", "status": "paused", "last_seq": 3, "dispatches": 1,
                "pause": {"reason": "error", "node": "build", "detail": "invalid_settings"},
                "roles": {"coder": {"agent": "claude-code", "mode": "auto", "no_push": true}},
                "limits": {"max_dispatches": 8}, "started_by": {"kind": "local"}, "started_ms": 0,
            },
            "execs": [], "has_more": false,
        }))
        .unwrap();
        let (tx, mut requests) = mpsc::unbounded_channel();
        let (_note_tx, notes) = mpsc::unbounded_channel();
        let conn = Conn::from_parts(tx, notes, false, None, Arc::new(Mutex::new(None)));

        for other_role in [
            None,
            Some(FlowRunRole {
                agent: "claude-code@node".into(),
                mode: "auto".into(),
                model: None,
                thinking: None,
                no_push: true,
            }),
        ] {
            if let Some(role) = other_role {
                result.run.roles.insert("planner".into(), role);
            }
            tokio::select! {
                agents = status_agents(&conn, &result) => assert!(agents.is_empty()),
                request = requests.recv() => panic!("unexpected RPC {}", request.unwrap().method),
            }
        }
    }
}
