//! `anycon flow`：定义、运行、gate 与节点设置（docs/spec/cli.md § 3.11，docs/spec/daemon.md § 30.12）。

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use anycon_daemon::local_methods;
use anycon_protocol::*;
use serde::{de::DeserializeOwned, Serialize};
use serde_json::{json, Value};

use crate::cli::{
    FlowApproveOptions, FlowCheckCmd, FlowCmd, FlowConfigArgs, FlowLimitArgs, FlowResumeArgs, FlowRunArgs,
};
use crate::commands::{
    friendly_on_behalf, refuse_inside_agent_session, require_dispatch_from_session, resolve_mirror_agent,
    session_acting_for_user, App,
};
use crate::conn::Conn;
use crate::error::{CliError, Result, EXIT_ERROR, EXIT_USAGE};
use crate::node_links::by_id_or_name;
use crate::output::{table_cell, visible};
use crate::{mirror_cmds, render, todo_cmds};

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
        | FlowCmd::Check(FlowCheckCmd::Ls { .. })
        | FlowCmd::Runs { .. }
        | FlowCmd::Status { .. } => None,
        FlowCmd::Draft { .. } => Some("flow draft"),
        FlowCmd::Check(FlowCheckCmd::Set { .. }) => Some("flow check set"),
        FlowCmd::Check(FlowCheckCmd::Rm { .. }) => Some("flow check rm"),
        FlowCmd::Save { .. } => Some("flow save"),
        FlowCmd::Rm { .. } => Some("flow rm"),
        // 在 agent 里开始运行是替用户做的，由节点按会话检查（daemon.md § 22.9），不在这里一概拒绝
        FlowCmd::Run(_) => None,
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
    let origin_session = match &cmd {
        FlowCmd::Run(_) => session_acting_for_user("flow run")?,
        _ => None,
    };

    let conn = if matches!(cmd, FlowCmd::Check(FlowCheckCmd::Set { .. } | FlowCheckCmd::Rm { .. })) {
        if app.hub.is_some() || app.node.is_some() {
            return Err(CliError::usage(
                "flow check set and rm must be run on the node's machine without --hub or --node",
            ));
        }
        app.local_conn().await?
    } else {
        app.conn().await?
    };
    let info: NodeInfo = conn.call(methods::NODE_INFO, Empty {}).await?;
    if !info.capabilities.flow {
        return Err(CliError::new(
            EXIT_ERROR,
            "unsupported",
            "this node does not advertise flow support (capabilities.flow)",
        ));
    }
    if origin_session.is_some() {
        require_dispatch_from_session(&info, "flow run")?;
    }
    if matches!(cmd, FlowCmd::Draft { .. } | FlowCmd::Check(_)) && !info.capabilities.flow_routing {
        return Err(CliError::new(EXIT_ERROR, "unsupported", "this node does not advertise capabilities.flow_routing"));
    }

    match cmd {
        FlowCmd::Ls => display(app, &conn, methods::FLOW_LIST, Empty {}, render::flow_list).await?,
        FlowCmd::Show { id } => {
            display(app, &conn, methods::FLOW_GET, FlowIdParams { id }, render::flow_definition).await?
        }
        FlowCmd::Export { id } => {
            let value = conn.call_raw(methods::FLOW_GET, FlowIdParams { id }).await?;
            print_definition(&value, app.json(), std::io::stdout().lock())?;
        }
        FlowCmd::Validate { file } => {
            let value = conn.call_raw(methods::FLOW_VALIDATE, json!({ "flow": read_definition(&file)? })).await?;
            let result: FlowValidateResult = decode(methods::FLOW_VALIDATE, value.clone())?;
            print_response(app, &value, || render::flow_validation(&result));
            if !result.errors.is_empty() {
                return Ok(EXIT_USAGE);
            }
        }
        FlowCmd::Draft { description, project } => {
            let params = FlowDraftParams { description, project };
            let value = conn.call_timeout(methods::FLOW_DRAFT, params, draft_timeout(conn.timeout())).await?;
            return print_draft(&value, app.json(), std::io::stdout().lock(), std::io::stderr().lock());
        }
        FlowCmd::Check(FlowCheckCmd::Ls { project }) => {
            display(app, &conn, methods::FLOW_CHECKS, FlowChecksParams { project }, |result: &FlowChecksResult| {
                render::flow_checks(&result.checks)
            })
            .await?;
        }
        FlowCmd::Check(FlowCheckCmd::Set { project, name, timeout_ms, command }) => {
            let params = json!({ "project": project, "name": name, "timeout_ms": timeout_ms, "command": command });
            display(app, &conn, local_methods::FLOW_CHECK_SET, params, |check: &FlowCheck| {
                render::flow_checks(std::slice::from_ref(check))
            })
            .await?;
        }
        FlowCmd::Check(FlowCheckCmd::Rm { project, name }) => {
            let params = json!({ "project": project, "name": name });
            display(app, &conn, local_methods::FLOW_CHECK_DELETE, params, |_: &Empty| {
                format!("Removed check {} from {}\n", visible(&name), visible(&project))
            })
            .await?;
        }
        FlowCmd::Save { file } => {
            let mut flow = read_definition(&file)?;
            check_parallel_support(&flow, info.capabilities.flow_parallel)?;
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
            if !args.check.is_empty() {
                check_remote_support(info.capabilities.flow_remote_check)?;
            }
            let todo = todo_id(&conn, &args.todo).await?;
            let mut args = args;
            resolve_role_agents(&conn, &mut args.role).await?;
            let checks = resolve_checks(&conn, &todo, args.project.as_deref(), &args.check).await?;
            let params = FlowStartParams { checks, origin_session, ..start_params(todo, args) };
            display(app, &conn, methods::FLOW_START, params, |result: &FlowStartResult| render::flow_run(&result.run))
                .await
                .map_err(|e| friendly_on_behalf(e, "flow run"))?;
        }
        FlowCmd::Runs { todo } => {
            let todo_id = match todo {
                Some(id) => Some(todo_id(&conn, &id).await?),
                None => None,
            };
            let params = FlowRunsParams { todo_id, ..Default::default() };
            display(app, &conn, methods::FLOW_RUNS, params, render::flow_runs).await?;
        }
        FlowCmd::Status { run, verbose } => {
            let value = run_status(&conn, run).await?;
            if app.json() {
                app.out.json_line(&value);
            } else {
                let result: FlowRunGetResult = decode(methods::FLOW_RUN_GET, value)?;
                let agents = status_agents(&conn, &result).await;
                let links = status_links(&conn, &result).await;
                print!("{}", render::flow_status(&result, &agents, &links, verbose));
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
        FlowCmd::Approve { run, options } => gate_answer(app, &conn, run, Some(options)).await?,
        FlowCmd::Stop { run } => gate_answer(app, &conn, run, None).await?,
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

fn draft_timeout(timeout: Duration) -> Duration {
    timeout.max(Duration::from_secs(16 * 60))
}

fn print_definition(value: &Value, json: bool, mut stdout: impl std::io::Write) -> Result<()> {
    if json {
        let _ = writeln!(stdout, "{value}");
        let _ = stdout.flush();
        return Ok(());
    }
    let pretty = serde_json::to_string_pretty(value)?;
    match write_pretty_definition(&pretty, stdout) {
        Err(err) if err.kind() != std::io::ErrorKind::BrokenPipe => Err(err.into()),
        _ => Ok(()),
    }
}

// serde_json 已转义字符串里的 C0。补上终端控制字符和双向控制符，保留 JSON 语法和原值（cli.md § 3.11）。
fn write_pretty_definition(pretty: &str, mut stdout: impl std::io::Write) -> std::io::Result<()> {
    let mut start = 0;
    for (index, c) in pretty.char_indices() {
        if matches!(c, '\x7f'..='\u{9f}' | '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        {
            write!(stdout, "{}\\u{:04x}", &pretty[start..index], c as u32)?;
            start = index + c.len_utf8();
        }
    }
    writeln!(stdout, "{}", &pretty[start..])
}

fn print_draft(
    value: &Value,
    json: bool,
    mut stdout: impl std::io::Write,
    mut stderr: impl std::io::Write,
) -> Result<u8> {
    let result: FlowDraftResult = decode(methods::FLOW_DRAFT, value.clone())?;
    if json || result.flow.is_some() {
        // 保留线路上没有 id 的定义，方便直接交给 flow save（daemon.md § 30.20）。
        print_definition(if json { value } else { &value["flow"] }, json, &mut stdout)?;
    }
    write!(stderr, "{}", render::flow_issues("error", &result.errors))?;
    write!(stderr, "{}", render::flow_issues("warning", &result.warnings))?;
    if result.flow.is_none() {
        let code = value["error"]["code"].as_str().unwrap_or("error");
        let status = result.error.and_then(|err| err.status).map(|s| format!(" (status {s})")).unwrap_or_default();
        return Err(CliError::new(
            EXIT_ERROR,
            visible(code),
            format!("the judge did not return a flow{status}. The call may have counted toward the daily limit."),
        ));
    }
    Ok(if result.errors.is_empty() { 0 } else { EXIT_USAGE })
}

async fn status_agents(conn: &Conn, result: &FlowRunGetResult) -> Vec<AgentInfo> {
    if !render::flow_status_needs_agents(result) {
        return Vec::new();
    }
    agents_or_empty(conn.call(methods::AGENT_LIST, json!({})).await)
}

/// 镜像连接只用来把执行检查的节点写成名字，读不到时仍照常显示状态。
async fn status_links(conn: &Conn, result: &FlowRunGetResult) -> Vec<MirrorLink> {
    if result.run.checks.is_empty() && result.execs.iter().all(|exec| exec.remote_node.is_none()) {
        return Vec::new();
    }
    mirror_cmds::links(conn).await.map(|result| result.links).unwrap_or_default()
}

/// 旧节点会忽略 `checks`、把这几步放在本机跑，所以在发请求之前拦下。
fn check_remote_support(supported: bool) -> Result<()> {
    if supported {
        return Ok(());
    }
    Err(CliError::new(
        EXIT_ERROR,
        "unsupported",
        "this node does not advertise capabilities.flow_remote_check, so --check cannot be used. Update the daemon first",
    ))
}

/// 把 `--check <步骤>=<节点>[:<项目>]` 解析成 `flow.start` 的 `checks`；项目缺省是运行的项目名。
async fn resolve_checks(
    conn: &Conn,
    todo: &str,
    project: Option<&str>,
    checks: &[(String, String)],
) -> Result<BTreeMap<String, FlowRemoteCheck>> {
    if checks.is_empty() {
        return Ok(BTreeMap::new());
    }
    let links = mirror_cmds::links(conn).await?.links;
    let mut targets = Vec::with_capacity(checks.len());
    for (step, target) in checks {
        let (node, named) = resolve_check_target(&links, target)?;
        targets.push((step.clone(), node.node_id.clone(), named));
    }
    let run_project = match project {
        Some(project) => Some(project.to_owned()),
        None if targets.iter().any(|(_, _, named)| named.is_none()) => {
            let item: Todo = conn.call(methods::TODO_GET, TodoIdParams { id: todo.to_owned() }).await?;
            item.project
        }
        None => None,
    };
    targets
        .into_iter()
        .map(|(step, node, named)| {
            let project = named.or_else(|| run_project.clone()).ok_or_else(|| {
                CliError::usage("this to-do has no project; pass --project or write --check STEP=NODE:PROJECT")
            })?;
            Ok((step, FlowRemoteCheck { node, project }))
        })
        .collect()
}

/// 节点名和项目名都可以含 `:`，做法同 `resolve_role_agent`：每个 `:` 都试一次切法，恰好一种能对上才用。
fn resolve_check_target<'a>(links: &'a [MirrorLink], target: &str) -> Result<(&'a MirrorLink, Option<String>)> {
    let cuts = target.match_indices(':').map(|(at, _)| at).filter(|&at| at + 1 < target.len());
    let mut readings = Vec::new();
    let mut ambiguous = None;
    for cut in std::iter::once(None).chain(cuts.map(Some)) {
        let (node, project) = match cut {
            Some(at) => (&target[..at], Some(target[at + 1..].to_owned())),
            None => (target, None),
        };
        match by_id_or_name(links, node, |link| &link.node_id, |link| &link.name) {
            Ok(link) => readings.push((link, project)),
            Err(matches) if !matches.is_empty() && ambiguous.is_none() => {
                let ids = matches.iter().map(|link| table_cell(&link.node_id)).collect::<Vec<_>>().join(", ");
                ambiguous = Some(CliError::usage(format!(
                    "More than one linked node matches {:?}. Use a full ID ({ids}). See `anycon mirror links`.",
                    table_cell(node)
                )));
            }
            Err(_) => {}
        }
    }
    match readings.len() {
        1 => Ok(readings.remove(0)),
        0 => Err(ambiguous.unwrap_or_else(|| {
            let node = target.split_once(':').map_or(target, |(node, _)| node);
            CliError::usage(format!("No linked node matches {:?}. See `anycon mirror links`.", table_cell(node)))
        })),
        _ => {
            let shown = readings
                .iter()
                .map(|(link, project)| match project {
                    Some(project) => format!("{} with project {}", table_cell(&link.node_id), table_cell(project)),
                    None => table_cell(&link.node_id),
                })
                .collect::<Vec<_>>()
                .join("; ");
            Err(CliError::usage(format!(
                "{:?} can be read in more than one way: {shown}. Use the full node ID to say which.",
                table_cell(target)
            )))
        }
    }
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

fn check_parallel_support(flow: &serde_json::Map<String, Value>, supported: bool) -> Result<()> {
    fn needs_parallel(node: &Value) -> bool {
        let Some(node) = node.as_object() else { return false };
        node.get("kind").and_then(Value::as_str) == Some("parallel")
            || node.get("resolve").is_some_and(|resolve| !resolve.is_null())
            || (node.get("kind").and_then(Value::as_str) == Some("map")
                && node.get("parallel").and_then(Value::as_u64).is_some_and(|n| n > 1))
            || node.get("body").is_some_and(body_needs_parallel)
            || node.get("otherwise").is_some_and(body_needs_parallel)
            || node.get("branches").is_some_and(body_needs_parallel)
    }
    fn body_needs_parallel(body: &Value) -> bool {
        body.as_array().is_some_and(|body| body.iter().any(needs_parallel))
    }
    if !supported && flow.get("body").is_some_and(body_needs_parallel) {
        return Err(CliError::new(
            EXIT_ERROR,
            "unsupported",
            "this node does not advertise capabilities.flow_parallel; an older daemon would ignore map.parallel \
             and resolve and save a parallel map as serial. Upgrade the daemon before saving this definition",
        ));
    }
    Ok(())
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
        rework: None,
        todo_id,
        flow_id: args.flow,
        run_id: None,
        project: args.project,
        base: args.base,
        roles,
        checks: Default::default(),
        limits: limits(args.limits),
        origin_session: None,
    }
}

fn resume_params(args: FlowResumeArgs) -> FlowRunResumeParams {
    let args = args.0;
    FlowRunResumeParams {
        merge: args.merge.map(|action| FlowResumeMerge {
            action: match action.as_str() {
                "agent" => FlowMergeAction::Agent,
                "resolved" => FlowMergeAction::Resolved,
                "drop" => FlowMergeAction::Drop,
                _ => unreachable!("clap validates merge actions"),
            },
            role: args.merge_role,
        }),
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

// 问题和选项只在运行快照里，等待的 gate 也可能在分支或循环里（daemon.md § 30.9）。
fn question<'a>(body: &'a [FlowNode], target: &str) -> Option<(&'a str, &'a [FlowOption])> {
    body.iter().find_map(|node| match node {
        FlowNode::Gate { id, form: FlowGateForm::Question, note: Some(note), options, .. } if id == target => {
            Some((note.as_str(), options.as_slice()))
        }
        FlowNode::Loop { body, .. } | FlowNode::Map { body, .. } => question(body, target),
        FlowNode::Choice { branches, otherwise, .. } => {
            branches.iter().find_map(|branch| question(&branch.body, target)).or_else(|| question(otherwise, target))
        }
        _ => None,
    })
}

fn validate_approval(gate: &FlowGateWait, body: &[FlowNode], args: &FlowApproveOptions) -> Result<()> {
    if gate.form == FlowGateForm::Unknown {
        return Err(CliError::new(EXIT_ERROR, "unsupported", "this version of anycon cannot approve this gate form"));
    }
    if gate.form != FlowGateForm::Review && args.file.is_some() {
        return Err(CliError::usage("--file can only be used to approve a review gate"));
    }
    if gate.form != FlowGateForm::Question {
        if args.choice.is_some() || args.text.is_some() {
            return Err(CliError::usage("--choice and --text can only be used to answer a question gate"));
        }
        return Ok(());
    }
    let (note, options) = question(body, &gate.node)
        .ok_or_else(|| CliError::general("the node did not return the waiting question in the run snapshot"))?;
    let hint = if options.is_empty() {
        if args.choice.is_some() {
            return Err(CliError::usage("this question has no choices. Use --text to answer it"));
        }
        if args.text.as_ref().is_some_and(|text| !text.trim().is_empty()) {
            return Ok(());
        }
        "answer with --text <answer>"
    } else {
        if let Some(choice) = &args.choice {
            if options.iter().any(|option| &option.value == choice) {
                return Ok(());
            }
        }
        "select a listed value with --choice <value> and optionally add --text <answer>"
    };
    Err(CliError::usage(format!("{hint}\n{}", render::flow_question(note, options, "").trim_end())))
}

async fn gate_answer(app: &App, conn: &Conn, id: String, approval: Option<FlowApproveOptions>) -> Result<()> {
    let detail: FlowRunGetResult =
        conn.call(methods::FLOW_RUN_GET, FlowRunGetParams { id: id.clone(), after_seq: None }).await?;
    let not_waiting = || CliError::usage("the flow run is not waiting on that gate (not_waiting)");
    let gate = detail.run.gate.filter(|_| detail.run.status == FlowRunStatus::Waiting).ok_or_else(not_waiting)?;
    let mut params = FlowGateAnswerParams {
        run_id: id,
        seq: gate.seq,
        decision: FlowGateDecision::Stop,
        approved: None,
        choice: None,
        answer: None,
    };
    if let Some(args) = approval {
        validate_approval(&gate, &detail.flow.body, &args)?;
        params.decision = FlowGateDecision::Approve;
        params.choice = args.choice;
        params.answer = args.text;
        if let Some(file) = args.file {
            params.approved = Some(read_json(&file)?);
        } else if gate.form == FlowGateForm::Review {
            let exec = if let Some(exec) = detail.execs.into_iter().find(|exec| exec.seq == gate.seq) {
                exec
            } else {
                let page_params =
                    FlowRunGetParams { id: params.run_id.clone(), after_seq: Some(gate.seq.saturating_sub(1)) };
                let page: FlowRunGetResult = conn.call(methods::FLOW_RUN_GET, page_params).await?;
                page.execs.into_iter().find(|exec| exec.seq == gate.seq).ok_or_else(not_waiting)?
            };
            if exec.status != FlowExecStatus::Waiting {
                return Err(not_waiting());
            }
            params.approved = Some(
                exec.draft
                    .ok_or_else(|| CliError::general("the node did not return the waiting review gate's draft"))?,
            );
        }
    }
    display(app, conn, methods::FLOW_GATE_ANSWER, params, render::flow_run).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::{Cli, Command};
    use clap::Parser;

    #[test]
    fn saving_parallel_definitions_requires_the_capability_even_in_nested_bodies() {
        for node in [
            json!({"kind":"parallel","id":"p","branches":[]}),
            json!({"kind":"map","id":"m","parallel":2}),
            json!({"kind":"map","id":"m","resolve":{"role":"worker"}}),
        ] {
            for body in [
                json!([node.clone()]),
                json!([{"kind":"loop","body":[node.clone()]}]),
                json!([{"kind":"choice","branches":[{"body":[node.clone()]}]}]),
                json!([{"kind":"choice","otherwise":[node.clone()]}]),
            ] {
                let flow = json!({"body":body});
                let err = check_parallel_support(flow.as_object().unwrap(), false).unwrap_err();
                assert_eq!((err.exit, err.code.as_str()), (1, "unsupported"));
                assert!(err.message.contains("capabilities.flow_parallel") && err.message.contains("serial"));
                assert!(check_parallel_support(flow.as_object().unwrap(), true).is_ok());
            }
        }
        for node in [
            json!({"kind":"map","parallel":1,"resolve":null}),
            json!({"kind":"map"}),
            json!({"kind":"future","extra":{"kind":"parallel"}}),
            json!({"kind":"agent","outputs":{"resolve":{"kind":"text"}}}),
        ] {
            let flow = json!({"body":[node]});
            assert!(check_parallel_support(flow.as_object().unwrap(), false).is_ok());
        }
    }

    #[test]
    fn resume_merge_actions_serialize_without_loop_fields_and_accept_limits() {
        for (flags, merge) in [
            (vec!["--merge", "agent"], json!({"action":"agent"})),
            (vec!["--merge", "agent", "--merge-role", "worker"], json!({"action":"agent","role":"worker"})),
            (vec!["--merge", "resolved"], json!({"action":"resolved"})),
            (vec!["--merge", "drop"], json!({"action":"drop"})),
        ] {
            let mut args = vec!["anycon", "flow", "resume", "run"];
            args.extend(flags);
            args.extend(["--no-deadline", "--max-dispatches", "42"]);
            let Command::Flow(FlowCmd::Resume(args)) = Cli::try_parse_from(args).unwrap().command else {
                panic!("expected resume");
            };
            assert_eq!(
                serde_json::to_value(resume_params(args)).unwrap(),
                json!({
                    "id":"run", "merge":merge, "clear":["deadline_ms"], "limits":{"max_dispatches":42}
                })
            );
        }
    }

    #[test]
    fn clap_rejects_invalid_merge_combinations_before_connecting() {
        for flags in [
            vec!["--merge-role", "worker"],
            vec!["--merge", "resolved", "--merge-role", "worker"],
            vec!["--merge-role", "worker", "--merge", "drop"],
            vec!["--merge", "agent", "--again"],
            vec!["--merge", "resolved", "--proceed"],
            vec!["--again", "--merge", "drop"],
            vec!["--merge", "future"],
            vec!["--merge", "agent", "--merge-role", "bad-role"],
        ] {
            let mut args = vec!["anycon", "flow", "resume", "run"];
            args.extend(flags);
            let err = Cli::try_parse_from(&args).unwrap_err();
            assert_eq!(err.exit_code(), 2, "{args:?}: {err}");
        }
        let help = Cli::try_parse_from(["anycon", "flow", "resume", "--help"]).unwrap_err().to_string();
        for expected in [
            "--merge",
            "agent",
            "resolved",
            "drop",
            "--merge-role",
            "resolve.role",
            "git reference",
            "staged or already committed merge",
        ] {
            assert!(help.contains(expected), "{expected}: {help}");
        }
        let show_help = Cli::try_parse_from(["anycon", "flow", "show", "--help"]).unwrap_err().to_string();
        assert!(show_help.contains("step outline"), "{show_help}");
    }

    #[test]
    fn draft_waits_at_least_sixteen_minutes_and_respects_longer_rpc_timeouts() {
        for (seconds, expected) in [(30, 960), (960, 960), (1800, 1800)] {
            assert_eq!(draft_timeout(Duration::from_secs(seconds)), Duration::from_secs(expected));
        }
    }

    #[test]
    fn flow_export_ignores_closed_pipes_and_only_reports_other_write_errors_in_pretty_mode() {
        use std::io::{self, ErrorKind};

        struct FailingWriter(ErrorKind);
        impl io::Write for FailingWriter {
            fn write(&mut self, _: &[u8]) -> io::Result<usize> {
                Err(self.0.into())
            }
            fn flush(&mut self) -> io::Result<()> {
                Err(self.0.into())
            }
        }

        for flow in [json!({"name":"plain"}), json!({"name":"\u{202e}"})] {
            for json in [true, false] {
                print_definition(&flow, json, FailingWriter(ErrorKind::BrokenPipe)).unwrap();
                assert_eq!(print_definition(&flow, json, FailingWriter(ErrorKind::Other)).is_ok(), json);
            }
        }
    }

    #[test]
    fn draft_and_export_escape_terminal_controls_only_in_pretty_json() {
        let controls: String = ('\x7f'..='\u{9f}')
            .chain('\u{202a}'..='\u{202e}')
            .chain('\u{2066}'..='\u{2069}')
            .chain(['\u{200e}', '\u{200f}', '\u{61c}'])
            .collect();
        let flow = json!({
            "name":"Test", "format":1, "roles":{"worker":{}},
            "body":[{"kind":"gate","id":"ask","form":"question","note":format!("问题\\{controls}\n\\u007f?")}]
        });
        let draft = json!({"flow":flow, "errors":[], "warnings":[]});
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("flow.json");
        for json in [false, true] {
            let (mut exported, mut drafted) = (Vec::new(), Vec::new());
            print_definition(&flow, json, &mut exported).unwrap();
            assert_eq!(print_draft(&draft, json, &mut drafted, Vec::new()).unwrap(), 0);
            if json {
                assert_eq!(exported, format!("{flow}\n").as_bytes());
                assert_eq!(drafted, format!("{draft}\n").as_bytes());
                continue;
            }
            assert_eq!(drafted, exported);
            let pretty = String::from_utf8(drafted).unwrap();
            for c in controls.chars() {
                assert!(!pretty.contains(c));
                assert!(pretty.contains(&format!("\\u{:04x}", c as u32)));
            }
            std::fs::write(&path, pretty).unwrap();
            assert_eq!(Value::Object(read_definition(&path).unwrap()), flow);
        }
    }

    #[test]
    fn draft_keeps_the_wire_json_separate_from_issues_even_on_failure() {
        let mut value = json!({
            "flow":{"name":"Test","format":1,"roles":{"worker":{}},"body":[{"kind":"future"}]},
            "warnings":[{"code":"ungated_map","node":"each"}],
            "errors":[{"code":"unsupported","node":"step"}],
        });
        for json in [false, true] {
            let (mut out, mut err) = (Vec::new(), Vec::new());
            assert_eq!(print_draft(&value, json, &mut out, &mut err).unwrap(), 2);
            let expected = if json { &value } else { &value["flow"] };
            assert_eq!(&serde_json::from_slice::<Value>(&out).unwrap(), expected);
            assert_eq!(String::from_utf8(out).unwrap().lines().count() == 1, json);
            assert_eq!(String::from_utf8(err).unwrap(), "error: unsupported (step)\nwarning: ungated_map (each)\n");
        }
        value["errors"] = json!([]);
        assert_eq!(print_draft(&value, false, Vec::new(), Vec::new()).unwrap(), 0);
        let failed = json!({"error":{"code":"bad_output"},"warnings":[],"errors":[]});
        for json in [false, true] {
            let mut out = Vec::new();
            let err = print_draft(&failed, json, &mut out, Vec::new()).unwrap_err();
            assert_eq!((err.exit, err.code.as_str()), (1, "bad_output"));
            assert!(err.message.contains("may have counted"));
            if json {
                assert_eq!(serde_json::from_slice::<Value>(&out).unwrap(), failed);
            } else {
                assert!(out.is_empty());
            }
        }
        let http = json!({"error":{"code":"http","status":502},"warnings":[],"errors":[]});
        let err = print_draft(&http, false, Vec::new(), Vec::new()).unwrap_err();
        assert_eq!((err.exit, err.code.as_str()), (1, "http"));
        assert!(err.message.contains("502") && err.message.contains("may have counted"));
    }

    #[test]
    fn approval_checks_the_waiting_gate_in_the_snapshot_before_answering() {
        let body: Vec<FlowNode> = serde_json::from_value(json!([
            {"kind":"choice", "id":"route", "branches":[{"when":{"all":[]}, "body":[
                {"kind":"gate","id":"pick","form":"question","note":"Which?\r\n\u{1b}[2JPick one","options":[
                    {"value":"a","label":"First"},{"value":"b"}]}
            ]}], "otherwise":[{"kind":"gate","id":"ask","form":"question","note":"Why?"}]},
            {"kind":"gate","id":"deploy","form":"question","note":"Pick one:\nmerge — Merge to main now",
             "options":[{"value":"wait","label":"Wait"}]}
        ]))
        .unwrap();
        let validate = |node: &str, form, flags: &[&str]| {
            let mut args = vec!["anycon", "flow", "approve", "run"];
            args.extend(flags);
            let Command::Flow(FlowCmd::Approve { options, .. }) = Cli::try_parse_from(args).unwrap().command else {
                panic!("expected approve")
            };
            validate_approval(&FlowGateWait { node: node.into(), form, seq: 1 }, &body, &options)
        };
        use FlowGateForm::*;
        let err = validate("other", Unknown, &[]).unwrap_err();
        assert_eq!((err.exit, err.code.as_str()), (1, "unsupported"));
        let prompt = validate("deploy", Question, &[]).unwrap_err().message;
        assert!(prompt.contains("Pick one:\n    | merge — Merge to main now\n  wait — Wait"), "{prompt}");
        assert!(!prompt.contains("\n  merge —"), "{prompt}");
        for flags in [&[][..], &["--text", "First"], &["--choice", "First"]] {
            let err = validate("pick", Question, flags).unwrap_err();
            assert_eq!(err.exit, 2);
            assert!(err.message.contains("Which?\n    | \\x1b[2JPick one"));
            assert!(err.message.contains("a — First") && err.message.contains("  b"));
        }
        validate("pick", Question, &["--choice", "a"]).unwrap();
        validate("pick", Question, &["--choice", "b", "--text", "yes"]).unwrap();
        assert!(validate("ask", Question, &[]).unwrap_err().message.contains("Why?"));
        assert!(validate("ask", Question, &["--choice", "a"]).is_err());
        validate("ask", Question, &["--text", "yes"]).unwrap();
        for form in [Confirm, Review] {
            validate("other", form, &[]).unwrap();
            for flag in ["--choice", "--text"] {
                assert_eq!(validate("other", form, &[flag, "answer"]).unwrap_err().exit, 2);
            }
        }
        for form in [Confirm, Question] {
            assert_eq!(validate("pick", form, &["--file", "path"]).unwrap_err().exit, 2);
        }
    }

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

    #[test]
    fn check_targets_resolve_the_node_and_an_optional_project() {
        let link = |node_id: &str, name: &str| {
            serde_json::from_value::<MirrorLink>(json!({
                "node_id": node_id, "name": name, "fingerprint": "f", "paired_ms": 0, "online": true,
            }))
            .unwrap()
        };
        let links = [link("aaa111", "Lab"), link("aaa222", "Rack: 2"), link("bbb333", "Twin"), link("ccc444", "Twin")];
        let read =
            |target: &str| resolve_check_target(&links, target).map(|(link, project)| (link.node_id.as_str(), project));
        assert_eq!(read("Lab").unwrap(), ("aaa111", None));
        assert_eq!(read("Rack: 2").unwrap(), ("aaa222", None));
        assert_eq!(read("Rack: 2:my:app").unwrap(), ("aaa222", Some("my:app".into())));
        assert_eq!(read("bbb:app").unwrap(), ("bbb333", Some("app".into())));
        assert!(read("aaa").unwrap_err().message.contains("More than one linked node matches"));
        assert!(read("Twin:app").unwrap_err().message.contains("bbb333, ccc444"));
        assert!(read("nobody:app").unwrap_err().message.starts_with("No linked node matches \"nobody\""));
        // `a` 是节点、项目 `b` 的读法和节点名 `a:b` 同时成立时要求写节点 id。
        let both = [link("n1", "a"), link("n2", "a:b")];
        let error = resolve_check_target(&both, "a:b").unwrap_err();
        assert!(error.message.contains("more than one way"), "{}", error.message);
    }

    #[test]
    fn check_flag_needs_a_node_that_advertises_remote_checks() {
        assert!(check_remote_support(true).is_ok());
        let error = check_remote_support(false).unwrap_err();
        assert_eq!(error.code, "unsupported");
        assert!(error.message.contains("capabilities.flow_remote_check"));
    }

    type Calls = std::sync::Arc<std::sync::Mutex<Vec<(String, Value)>>>;

    /// 按方法名回话的假连接；记下收到的每个请求。
    fn recording_conn(todo_project: Option<&'static str>) -> (Conn, Calls) {
        use std::sync::{Arc, Mutex};
        use tokio::sync::mpsc;

        let (tx, mut requests) = mpsc::unbounded_channel::<crate::conn::Req>();
        let (_note_tx, notes) = mpsc::unbounded_channel();
        let calls = Arc::new(Mutex::new(Vec::new()));
        let seen = calls.clone();
        tokio::spawn(async move {
            while let Some(request) = requests.recv().await {
                seen.lock().unwrap().push((request.method.clone(), request.params.clone()));
                let link = |node_id: &str, name: &str| json!({"node_id": node_id, "name": name, "fingerprint": "f", "paired_ms": 0, "online": true});
                let reply = match request.method.as_str() {
                    methods::MIRROR_LINKS => json!({"links": [link("aaa111", "Lab"), link("bbb222", "Twin")]}),
                    methods::TODO_GET => {
                        let mut item = json!({
                            "id": "todo-id", "title": "t", "body": "", "state": "open",
                            "source": {"kind": "local"}, "unreviewed": false, "created_ms": 0, "updated_ms": 0,
                        });
                        if let Some(project) = todo_project {
                            item["project"] = project.into();
                        }
                        item
                    }
                    other => panic!("unexpected RPC {other}"),
                };
                let _ = request.reply.send(Ok(reply));
            }
        });
        (Conn::from_parts(tx, notes, false, None, Arc::new(Mutex::new(None))), calls)
    }

    fn checks(values: &[(&str, &str)]) -> Vec<(String, String)> {
        values.iter().map(|(step, target)| (step.to_string(), target.to_string())).collect()
    }

    fn remote(node: &str, project: &str) -> FlowRemoteCheck {
        FlowRemoteCheck { node: node.into(), project: project.into() }
    }

    #[tokio::test]
    async fn a_check_without_a_project_uses_the_project_of_the_to_do() {
        let (conn, calls) = recording_conn(Some("app"));
        let resolved =
            resolve_checks(&conn, "todo-id", None, &checks(&[("test", "Lab"), ("lint", "Twin:web")])).await.unwrap();
        assert_eq!(
            resolved,
            BTreeMap::from([("test".into(), remote("aaa111", "app")), ("lint".into(), remote("bbb222", "web"))])
        );
        let calls = calls.lock().unwrap();
        let methods_called: Vec<_> = calls.iter().map(|(method, _)| method.as_str()).collect();
        assert_eq!(methods_called, [methods::MIRROR_LINKS, methods::TODO_GET]);
        assert_eq!(calls[1].1, json!({"id": "todo-id"}));
    }

    #[tokio::test]
    async fn the_project_flag_replaces_the_project_of_the_to_do() {
        let (conn, calls) = recording_conn(Some("app"));
        let resolved = resolve_checks(&conn, "todo-id", Some("other"), &checks(&[("test", "Lab")])).await.unwrap();
        assert_eq!(resolved["test"], remote("aaa111", "other"));
        assert!(calls.lock().unwrap().iter().all(|(method, _)| method != methods::TODO_GET));
    }

    #[tokio::test]
    async fn a_check_needs_a_project_from_somewhere() {
        let (conn, _calls) = recording_conn(None);
        let error = resolve_checks(&conn, "todo-id", None, &checks(&[("test", "Lab")])).await.unwrap_err();
        assert_eq!((error.exit, error.message.contains("this to-do has no project")), (EXIT_USAGE, true));
        // 目标里写了项目就用不到清单项的。
        let resolved = resolve_checks(&conn, "todo-id", None, &checks(&[("test", "Lab:web")])).await.unwrap();
        assert_eq!(resolved["test"], remote("aaa111", "web"));
    }

    #[tokio::test]
    async fn the_later_of_two_targets_for_one_step_wins() {
        let (conn, _calls) = recording_conn(Some("app"));
        let resolved =
            resolve_checks(&conn, "todo-id", None, &checks(&[("test", "Twin:web"), ("test", "Lab")])).await.unwrap();
        assert_eq!(resolved, BTreeMap::from([("test".into(), remote("aaa111", "app"))]));
    }
}
