//! `anycon flow`：定义、运行、gate 与节点设置（docs/spec/cli.md § 3.11，docs/spec/daemon.md § 30.12）。

use std::collections::BTreeMap;
use std::path::Path;

use anycon_protocol::*;
use serde::{de::DeserializeOwned, Serialize};
use serde_json::{json, Value};

use crate::cli::{FlowCmd, FlowConfigArgs, FlowLimitArgs, FlowResumeArgs, FlowRunArgs};
use crate::commands::{refuse_inside_agent_session, App};
use crate::conn::Conn;
use crate::error::{CliError, Result, EXIT_ERROR, EXIT_USAGE};
use crate::output::visible;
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
                let result = decode(methods::FLOW_RUN_GET, value)?;
                print!("{}", render::flow_status(&result));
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
}
