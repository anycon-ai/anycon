//! 镜像连接的建立、查看、忘记，以及镜像设备的范围管理。

use std::collections::HashSet;
use std::fmt::Write as _;

use anycon_protocol::*;
use serde_json::json;

use crate::cli::{MirrorCmd, MirrorSetScopeArgs};
use crate::commands::App;
use crate::conn::Conn;
use crate::error::{CliError, Result, EXIT_ERROR};
use crate::node_links::{by_id_or_name, devices, link_code_pairing_hint, link_error, write_allowed};
use crate::output::{sanitize_label, table, table_cell};
use crate::render;

pub async fn mirror(app: &App, cmd: MirrorCmd) -> Result<u8> {
    if matches!(
        cmd,
        MirrorCmd::LinkCode
            | MirrorCmd::SetScope(_)
            | MirrorCmd::Link { .. }
            | MirrorCmd::Unlink { .. }
            | MirrorCmd::Trust { .. }
    ) {
        write_allowed("mirror")?;
    }
    let conn = app.conn().await?;
    match cmd {
        MirrorCmd::LinkCode => link_code(app, &conn).await?,
        MirrorCmd::Scope { requester } => {
            let requester = requester_id(&conn, requester.as_deref()).await?;
            let result = get_scope(&conn, &requester).await?;
            if app.json() {
                app.out.json_line(&result);
            } else {
                let info: NodeInfo = conn.call(methods::NODE_INFO, Empty {}).await?;
                print_scope(&requester, &result.scope, checks_switch(&info));
                println!("Turns used today: {}", result.used_turns);
                if checks_switch(&info).is_some() {
                    println!("Checks used today: {}", result.used_checks);
                }
            }
        }
        MirrorCmd::SetScope(args) => {
            let info: NodeInfo = conn.call(methods::NODE_INFO, Empty {}).await?;
            let requester = requester_id(&conn, Some(&args.requester)).await?;
            let params = scope_params(args, requester.clone());
            check_scope_support(&params, info.capabilities.mirror_checks)?;
            let scope: MirrorScope = conn
                .call(methods::MIRROR_SCOPE_SET, params.clone())
                .await
                .map_err(|error| scope_error(error, &params))?;
            if app.json() {
                app.out.json_line(&scope);
            } else {
                print_scope(&requester, &scope, checks_switch(&info));
            }
        }
        MirrorCmd::Devices => print_devices(app, &conn).await?,
        MirrorCmd::Link { code, peer } => link(app, &conn, code, peer).await?,
        MirrorCmd::Links => print_links(app, &conn).await?,
        MirrorCmd::Unlink { target } => {
            let result = links(&conn).await?;
            let linked = by_id_or_name(&result.links, &target, |l| &l.node_id, |l| &l.name).map_err(|matches| {
                selection_error(&target, &matches, |l| &l.node_id, "linked node", "anycon mirror links")
            })?;
            let _: Empty =
                conn.call(methods::MIRROR_UNLINK, MirrorUnlinkParams { node_id: linked.node_id.clone() }).await?;
            if app.json() {
                app.out.json_line(&json!({ "unlinked": linked.node_id }));
            } else {
                println!(
                    "Unlinked {} ({}). The mirror device stays paired on the node that has the agent. Run \
                     `anycon mirror devices` there to find its ID, then `anycon revoke <device ID>` to remove it.",
                    sanitize_label(&linked.name, 64, "node"),
                    table_cell(&linked.node_id)
                );
            }
        }
        MirrorCmd::Trust { target, off } => trust(app, &conn, &target, !off).await?,
    }
    Ok(0)
}

async fn trust(app: &App, conn: &Conn, target: &str, on: bool) -> Result<()> {
    let result = links(conn).await?;
    let linked = by_id_or_name(&result.links, target, |l| &l.node_id, |l| &l.name)
        .map_err(|matches| selection_error(target, &matches, |l| &l.node_id, "linked node", "anycon mirror links"))?;
    // 本机调用不带口令；远程调用不在 CLI 里问口令，直接用 daemon 的拒绝说明指向那台节点本身。
    let linked: MirrorLink = conn
        .call(
            methods::MIRROR_LINK_SET,
            MirrorLinkSetParams { node_id: linked.node_id.clone(), trust_reviewer: on, confirm: None },
        )
        .await
        .map_err(|error| trust_error(error, target))?;
    if app.json() {
        app.out.json_line(&linked);
    } else {
        for line in trust_lines(&linked, on) {
            println!("{line}");
        }
    }
    Ok(())
}

fn trust_lines(linked: &MirrorLink, on: bool) -> Vec<String> {
    let name = sanitize_label(&linked.name, 64, "node");
    if !on {
        return vec![format!("Trust in the reviewer on {name} is off.")];
    }
    let mut lines = vec![format!(
        "Trust in the reviewer on {name} is on. In Auto mode, agents from {name} can run commands on this node \
         without your approval when their reviewer allows them."
    )];
    // 对方的状态还没读到时不知道有没有审查器，不下结论。
    if linked.status.as_ref().is_some_and(|status| !status.agents.iter().any(|agent| agent.reviewer)) {
        lines.push(format!(
            "No agent on {name} offers a reviewer yet (Claude Code 2.1.333 or later is needed), so Auto mode will not \
             appear until one does."
        ));
    }
    lines
}

fn trust_error(mut error: CliError, target: &str) -> CliError {
    let target = table_cell(target);
    match error.reason.as_deref() {
        Some("target_off") => {
            error.message = "Using other nodes' agents is turned off on this node. Run `anycon config set mirror.target true` first, then turn trust on."
                .into();
        }
        Some("owner_required" | "confirm") => {
            error.message.push_str(&format!(
                ". Turning trust on from another device needs the node password: run `anycon mirror trust {target}` \
                 in a terminal on the node that has the project, or turn it on in the Web UI."
            ));
        }
        Some("owner_password_unset" | "owner_password_untrusted") => {
            error.message.push_str(&format!(
                ". Turning trust on needs the node owner's confirmation: run `anycon mirror trust {target}` in a \
                 terminal on the node that has the project."
            ));
        }
        _ if error.code == "not_found" => {
            error.message = "No such linked node. See `anycon mirror links`.".into();
        }
        _ => {}
    }
    error
}

async fn link_code(app: &App, conn: &Conn) -> Result<()> {
    let result: NodeMirrorLinkCodeResult =
        conn.call(methods::NODE_MIRROR_LINK_CODE, Empty {}).await.map_err(link_code_error)?;
    let info: NodeInfo = conn.call(methods::NODE_INFO, Empty {}).await?;
    if app.json() {
        app.out.json_line(&json!({ "code": result.code, "expires_ms": result.expires_ms, "node_id": info.node_id }));
    } else {
        println!("Mirror link code: {}", app.out.bold(&result.code));
        println!("Valid until {} UTC (10 minutes).", anycon_daemon::util::fmt_utc(result.expires_ms));
        println!("Run this command on the node that has the project.");
        println!("  anycon mirror link {} --peer {}", result.code, info.node_id);
    }
    Ok(())
}

fn link_code_error(mut error: CliError) -> CliError {
    match error.reason.as_deref() {
        Some("source_off") => {
            error.message = "Sharing agents is disabled here. Run `anycon config set mirror.source true` on the node that has the agent.".into();
        }
        Some("not_paired") => return link_code_pairing_hint(error, "mirror"),
        _ if error.code == "unsupported" => {
            return CliError::offline(format!(
                "{}. Connect the node that has the agent to the same hub as the node that has the project, then try again.",
                error.message.trim_end().trim_end_matches('.')
            ));
        }
        _ => {}
    }
    error
}

async fn requester_id(conn: &Conn, key: Option<&str>) -> Result<String> {
    let devices = devices(conn, DeviceKind::Mirror).await?;
    let device = match key {
        Some(key) => by_id_or_name(&devices, key, |d| &d.device_id, |d| &d.name).map_err(|matches| {
            selection_error(key, &matches, |d| &d.device_id, "mirror device", "anycon mirror devices")
        })?,
        None => match devices.as_slice() {
            [device] => device,
            [] => return Err(CliError::usage("No mirror devices are paired. Run `anycon mirror link-code` to start.")),
            _ => {
                return Err(CliError::usage(
                    "Several mirror devices are paired. Choose one with --requester. See `anycon mirror devices`.",
                ));
            }
        },
    };
    Ok(device.device_id.clone())
}

fn selection_error<T>(key: &str, matches: &[&T], id: impl Fn(&T) -> &str, kind: &str, list: &str) -> CliError {
    let key = sanitize_label(key, 100, "");
    if matches.is_empty() {
        CliError::usage(format!("No {kind} matches {key:?}. See `{list}`."))
    } else {
        let ids = matches.iter().map(|item| table_cell(id(item))).collect::<Vec<_>>().join(", ");
        CliError::usage(format!("More than one {kind} matches {key:?}. Use a full ID ({ids}). See `{list}`."))
    }
}

async fn get_scope(conn: &Conn, requester: &str) -> Result<MirrorScopeGetResult> {
    conn.call(methods::MIRROR_SCOPE_GET, MirrorScopeGetParams { requester: requester.into() }).await
}

fn scope_params(args: MirrorSetScopeArgs, requester: String) -> MirrorScopeSetParams {
    MirrorScopeSetParams {
        requester,
        agents: (args.no_agents || !args.agent.is_empty()).then_some(args.agent),
        models: (args.all_models || !args.model.is_empty()).then_some(args.model),
        max_runs: args.max_runs,
        daily_turns: args.daily_turns,
        paused: (args.pause || args.resume).then_some(args.pause),
        checks: (args.no_checks || !args.check.is_empty()).then(|| group_checks(args.check)),
        daily_checks: args.daily_checks,
        max_checks: args.max_checks,
    }
}

/// 按项目归组，项目和名字都保持第一次出现的顺序。
fn group_checks(checks: Vec<(String, String)>) -> Vec<MirrorCheckScope> {
    let mut grouped: Vec<MirrorCheckScope> = Vec::new();
    for (project, name) in checks {
        match grouped.iter_mut().find(|entry| entry.project == project) {
            Some(entry) if entry.names.contains(&name) => {}
            Some(entry) => entry.names.push(name),
            None => grouped.push(MirrorCheckScope { project, names: vec![name] }),
        }
    }
    grouped
}

/// 节点公布了远程检查时返回开关的当前值；旧节点返回 `None`，不显示这几项。
fn checks_switch(info: &NodeInfo) -> Option<bool> {
    info.capabilities.mirror_checks.then_some(info.mirror_checks)
}

/// 旧节点会忽略不认识的字段并回成功，所以在发请求之前拦下。
fn check_scope_support(params: &MirrorScopeSetParams, supported: bool) -> Result<()> {
    let wanted = params.checks.is_some() || params.daily_checks.is_some() || params.max_checks.is_some();
    if wanted && !supported {
        return Err(CliError::new(
            EXIT_ERROR,
            "unsupported",
            "this node does not advertise capabilities.mirror_checks; update it before changing remote check settings",
        ));
    }
    Ok(())
}

/// 经 hub 放宽远程检查被拒时，给出要在那台机器上运行的命令。只带远程检查的参数：别的项远程就能改。
fn scope_error(mut error: CliError, params: &MirrorScopeSetParams) -> CliError {
    if error.reason.as_deref() != Some("local_only") {
        return error;
    }
    let mut command = format!("anycon mirror set-scope --requester {}", table_cell(&params.requester));
    if let Some(checks) = &params.checks {
        if checks.is_empty() {
            command.push_str(" --no-checks");
        }
        for entry in checks {
            for name in &entry.names {
                command.push_str(" --check ");
                command.push_str(&render::check_arg(&format!("{}:{name}", entry.project)));
            }
        }
    }
    if let Some(n) = params.daily_checks {
        let _ = write!(command, " --daily-checks {n}");
    }
    if let Some(n) = params.max_checks {
        let _ = write!(command, " --max-checks {n}");
    }
    error.message = format!(
        "Widening remote checks is only possible on the node's own machine, and nothing was changed. Run this there, \
         without --hub or --node: {command}"
    );
    error
}

fn print_scope(requester: &str, scope: &MirrorScope, checks: Option<bool>) {
    for line in scope_lines(requester, scope, checks) {
        println!("{line}");
    }
}

fn scope_lines(requester: &str, scope: &MirrorScope, checks: Option<bool>) -> Vec<String> {
    let list = |values: &[String], empty: &str| {
        if values.is_empty() {
            empty.to_owned()
        } else {
            values.iter().map(|value| table_cell(value)).collect::<Vec<_>>().join(", ")
        }
    };
    let mut lines = vec![
        format!("Mirror device {}", table_cell(requester)),
        format!("Paused: {}", yes_no(scope.paused)),
        format!("Agents: {}", list(&scope.agents, "none")),
        format!("Models: {}", list(&scope.models, "all models of shared agents")),
        format!("Concurrent run limit: {}", scope.max_runs),
        format!("Daily turn limit: {}", scope.daily_turns),
    ];
    if let Some(on) = checks {
        let allowed: Vec<String> = scope
            .checks
            .iter()
            .flat_map(|entry| entry.names.iter().map(|name| format!("{}:{name}", entry.project)))
            .collect();
        lines.push(
            if on {
                "Remote checks on this node: on"
            } else {
                "Remote checks on this node: off (turn on with `anycon config set mirror.checks true` on this machine)"
            }
            .into(),
        );
        lines.push(format!("Allowed checks: {}", list(&allowed, "none")));
        lines.push(format!("Daily check limit: {}", scope.daily_checks));
        lines.push(format!("Concurrent check limit: {}", scope.max_checks));
    }
    lines
}

fn yes_no(value: bool) -> &'static str {
    if value {
        "yes"
    } else {
        "no"
    }
}

async fn print_devices(app: &App, conn: &Conn) -> Result<()> {
    let devices = devices(conn, DeviceKind::Mirror).await?;
    let mut views = Vec::with_capacity(devices.len());
    for device in devices {
        let scope = match get_scope(conn, &device.device_id).await {
            Ok(result) => result.scope,
            // 设备可能在列表返回之后被吊销。
            Err(e) if e.code == "not_found" => continue,
            Err(e) => return Err(e),
        };
        let agent_count = scope.agents.iter().collect::<HashSet<_>>().len();
        views.push((device, scope.paused, agent_count));
    }
    if app.json() {
        let devices: Vec<_> = views
            .iter()
            .map(|(device, paused, agent_count)| {
                json!({
                    "device_id": device.device_id,
                    "name": device.name,
                    "online": device.online,
                    "paused": paused,
                    "agent_count": agent_count,
                })
            })
            .collect();
        app.out.json_line(&json!({ "devices": devices }));
    } else if views.is_empty() {
        println!("No mirror devices yet. Run `anycon mirror link-code` to start a connection.");
    } else {
        let mut rows = vec![vec!["ID".into(), "NAME".into(), "ONLINE".into(), "PAUSED".into(), "AGENTS".into()]];
        rows.extend(views.into_iter().map(|(device, paused, agent_count)| {
            vec![
                device.device_id,
                device.name,
                yes_no(device.online).into(),
                yes_no(paused).into(),
                agent_count.to_string(),
            ]
        }));
        print!("{}", table(&rows));
    }
    Ok(())
}

async fn link(app: &App, conn: &Conn, code: String, peer: String) -> Result<()> {
    if !conn.local {
        let mut error = CliError::denied("forbidden", "");
        error.reason = Some("local_only".into());
        return Err(link_error(error, DeviceKind::Mirror));
    }
    let linked: MirrorLink = conn
        .call_slow(methods::MIRROR_LINK, MirrorLinkParams { code, node_id: peer, confirm: None })
        .await
        .map_err(|error| link_error(error, DeviceKind::Mirror))?;
    if app.json() {
        app.out.json_line(&linked);
    } else {
        println!(
            "Linked {}. Fingerprint: {}",
            sanitize_label(&linked.name, 64, "node"),
            table_cell(&linked.fingerprint)
        );
        print_agents(&linked, true);
        if linked.status.as_ref().is_some_and(|status| status.enabled && status.agents.is_empty()) {
            println!("{}", share_agent_hint(linked.device_id.as_deref()));
        }
    }
    Ok(())
}

fn share_agent_hint(device_id: Option<&str>) -> String {
    match device_id {
        Some(id) => format!(
            "To share an agent, run this command on the node that has the agent.\n  \
             anycon mirror set-scope --requester {} --agent <id>",
            table_cell(id)
        ),
        None => "On the node that has the agent, run `anycon mirror devices` to find this device's ID, then run \
                 `anycon mirror set-scope --requester <device ID> --agent <id>` to share an agent."
            .into(),
    }
}

pub(crate) async fn links(conn: &Conn) -> Result<MirrorLinksResult> {
    conn.call(methods::MIRROR_LINKS, Empty {}).await
}

async fn print_links(app: &App, conn: &Conn) -> Result<()> {
    let result = links(conn).await?;
    if app.json() {
        app.out.json_line(&result);
    } else if result.links.is_empty() {
        println!("No linked nodes. Run `anycon mirror link-code` on the node that has the agent to start.");
    } else {
        let info: NodeInfo = conn.call(methods::NODE_INFO, Empty {}).await?;
        for linked in &result.links {
            println!(
                "{} ({})  {}",
                sanitize_label(&linked.name, 64, "node"),
                table_cell(&linked.node_id),
                if linked.online { "online" } else { "offline" }
            );
            if let Some(id) = &linked.device_id {
                println!("  Mirror device ID: {}", table_cell(id));
            }
            if linked.trust_reviewer {
                println!("  Trusts the reviewer on that node: yes");
            }
            print_agents(linked, info.mirror_target);
        }
    }
    Ok(())
}

fn print_agents(linked: &MirrorLink, target_enabled: bool) {
    let Some(status) = &linked.status else {
        println!("  Agent sharing status unavailable. Check again with `anycon mirror links`.");
        return;
    };
    println!("  Paused by the node that has the agent: {}", yes_no(status.paused));
    if !status.enabled {
        println!("  Agent sharing is disabled on that node.");
    } else if status.agents.is_empty() {
        println!("  Agents: none shared");
    } else {
        println!("  Agents:");
        for agent in &status.agents {
            let availability = agent_availability(agent, target_enabled, linked.online, status.paused);
            println!(
                "    {}@{}  {} ({})",
                table_cell(&agent.id),
                table_cell(&linked.node_id),
                sanitize_label(&agent.label, 100, "agent"),
                table_cell(availability),
            );
        }
    }
}

fn agent_availability(agent: &MirrorAgent, target_enabled: bool, online: bool, paused: bool) -> &str {
    let issue = agent.issue.as_ref();
    if !target_enabled {
        TARGET_OFF
    } else if !online {
        issue
            .filter(|issue| issue.code == "link_revoked")
            .and_then(|issue| issue_message(&issue.code))
            .unwrap_or(HOST_OFFLINE)
    } else if paused {
        SOURCE_PAUSED
    } else if agent.status == AgentStatus::Ready {
        "available"
    } else {
        issue.map_or("unavailable", |issue| issue_message(&issue.code).unwrap_or(&issue.message))
    }
}

const HOST_OFFLINE: &str = "The node that has the agent is offline.";
const LINK_REVOKED: &str = "The node that has the agent revoked or no longer accepts this node's mirror device. Link again: run `anycon mirror link-code` on that node, then `anycon mirror link` here.";
const SOURCE_PAUSED: &str = "The node that has the agent paused this connection.";
const TARGET_OFF: &str = "Mirroring is disabled on the node that has the project.";

pub(crate) fn issue_message(code: &str) -> Option<&'static str> {
    Some(match code {
        "host_offline" => HOST_OFFLINE,
        "link_revoked" => LINK_REVOKED,
        "source_paused" => SOURCE_PAUSED,
        "target_off" => TARGET_OFF,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::{Cli, Command};
    use clap::Parser;

    #[test]
    fn offline_link_preserves_the_revoked_agent_issue() {
        let mut agent = MirrorAgent {
            id: "mock".into(),
            label: "Mock".into(),
            status: AgentStatus::Error,
            version: None,
            issue: Some(MirrorAgentIssue { code: "link_revoked".into(), message: "Mirror device was revoked".into() }),
            models: vec![],
            allow_custom_model: false,
            reviewer: false,
        };
        assert_eq!(agent_availability(&agent, true, false, true), LINK_REVOKED);
        assert_eq!(agent_availability(&agent, true, true, false), LINK_REVOKED);
        assert_eq!(agent_availability(&agent, false, false, false), TARGET_OFF);
        agent.issue = None;
        assert_eq!(agent_availability(&agent, true, false, false), HOST_OFFLINE);
    }

    fn trust_link(reviewer: bool) -> MirrorLink {
        MirrorLink {
            node_id: "node-1".into(),
            name: "build-host".into(),
            fingerprint: "f".into(),
            paired_ms: 1,
            online: true,
            status: Some(MirrorStatus {
                name: "build-host".into(),
                remaining_runs: 1,
                remaining_turns: 1,
                checks: None,
                enabled: true,
                paused: false,
                agents: vec![MirrorAgent {
                    id: "claude".into(),
                    label: "Claude".into(),
                    status: AgentStatus::Ready,
                    version: None,
                    issue: None,
                    models: vec![],
                    allow_custom_model: false,
                    reviewer,
                }],
            }),
            trust_reviewer: true,
            device_id: None,
        }
    }

    #[test]
    fn trust_parses_node_and_off_flag() {
        let parse = |args: &[&str]| {
            let mut all = vec!["anycon", "mirror", "trust"];
            all.extend_from_slice(args);
            Cli::try_parse_from(all)
        };
        let Command::Mirror(MirrorCmd::Trust { target, off }) = parse(&["build"]).unwrap().command else {
            unreachable!();
        };
        assert_eq!((target.as_str(), off), ("build", false));
        let Command::Mirror(MirrorCmd::Trust { off, .. }) = parse(&["build", "--off"]).unwrap().command else {
            unreachable!();
        };
        assert!(off);
        assert!(parse(&[]).is_err());
    }

    #[test]
    fn trust_request_omits_confirm() {
        let params = MirrorLinkSetParams { node_id: "n".into(), trust_reviewer: true, confirm: None };
        assert_eq!(serde_json::to_value(params).unwrap(), json!({"node_id":"n","trust_reviewer":true}));
    }

    #[test]
    fn trust_output_for_on_and_off() {
        let lines = trust_lines(&trust_link(true), true);
        assert_eq!(
            lines,
            ["Trust in the reviewer on build-host is on. In Auto mode, agents from build-host can run commands on \
              this node without your approval when their reviewer allows them."]
        );
        assert_eq!(trust_lines(&trust_link(true), false), ["Trust in the reviewer on build-host is off."]);
        let hostile = MirrorLink { name: "build\u{1b}-host".into(), ..trust_link(true) };
        assert!(trust_lines(&hostile, true).iter().all(|line| !line.contains('\u{1b}')));
    }

    #[test]
    fn trust_on_hints_when_no_agent_offers_a_reviewer() {
        let lines = trust_lines(&trust_link(false), true);
        assert_eq!(lines.len(), 2);
        assert_eq!(
            lines[1],
            "No agent on build-host offers a reviewer yet (Claude Code 2.1.333 or later is needed), so Auto mode \
             will not appear until one does."
        );
        // 对方状态未知时不猜。
        assert_eq!(trust_lines(&MirrorLink { status: None, ..trust_link(false) }, true).len(), 1);
    }

    #[test]
    fn trust_errors_are_plain_sentences() {
        let with_reason = |code: ErrorCode, reason: &str| {
            let rpc = anycon_daemon::worktree::err_reason(code, "refused", reason);
            trust_error(rpc.into(), "build")
        };
        let off = with_reason(ErrorCode::Forbidden, "target_off");
        assert!(off.message.contains("turned off on this node") && off.message.contains("mirror.target true"));
        let missing = trust_error(CliError::new(1, "not_found", "no such link"), "build");
        assert!(missing.message.contains("anycon mirror links"));
        let required = with_reason(ErrorCode::Forbidden, "owner_required");
        assert_eq!(
            required.message,
            "refused (owner_required). Turning trust on from another device needs the node password: run `anycon \
             mirror trust build` in a terminal on the node that has the project, or turn it on in the Web UI."
        );
        assert_eq!(
            with_reason(ErrorCode::Forbidden, "confirm").message.split(". ").nth(1),
            required.message.split(". ").nth(1)
        );
        let unset = with_reason(ErrorCode::Forbidden, "owner_password_unset");
        assert_eq!(
            unset.message,
            "refused (owner_password_unset). Turning trust on needs the node owner's confirmation: run `anycon mirror \
             trust build` in a terminal on the node that has the project."
        );
        let wrong = with_reason(ErrorCode::Forbidden, "owner_wrong_password");
        assert_eq!(wrong.message, "refused (owner_wrong_password)");
    }

    #[test]
    fn link_code_error_adds_one_period() {
        for message in ["Hub unavailable", "Hub unavailable."] {
            let error = link_code_error(CliError::new(1, "unsupported", message));
            assert_eq!(error.exit, 3);
            assert!(error.message.starts_with("Hub unavailable. Connect"), "{}", error.message);
        }
    }

    #[test]
    fn link_code_error_explains_how_to_pair() {
        let rpc = anycon_daemon::worktree::err_reason(
            ErrorCode::Invalid,
            "this node has not been paired with any device",
            "not_paired",
        );
        let error = link_code_error(rpc.into());
        assert_eq!(error.exit, crate::error::EXIT_USAGE);
        assert_eq!(error.code, "invalid");
        assert_eq!(error.reason.as_deref(), Some("not_paired"));
        assert_eq!(
            error.message,
            "this node has not been paired with any device (not_paired). Run `anycon pair` on this node and enter the \
             pairing code in a browser or on your phone while signed in to your account. Then run `anycon mirror \
             link-code` again."
        );
    }

    #[test]
    fn link_prints_a_scope_command_with_the_registered_device_id() {
        let hint = share_agent_hint(Some("project-mirror"));
        assert!(hint.contains("on the node that has the agent"));
        assert!(hint
            .lines()
            .any(|line| line.trim() == "anycon mirror set-scope --requester project-mirror --agent <id>"));
        let fallback = share_agent_hint(None);
        assert!(fallback.contains("`anycon mirror devices`"));
        assert!(fallback.contains("anycon mirror set-scope --requester <device ID> --agent <id>"));
    }

    fn set_scope_params(flags: &[&str]) -> MirrorScopeSetParams {
        let mut args = vec!["anycon", "mirror", "set-scope", "--requester", "device"];
        args.extend_from_slice(flags);
        let Command::Mirror(MirrorCmd::SetScope(args)) = Cli::try_parse_from(args).unwrap().command else {
            unreachable!();
        };
        scope_params(args, "device".into())
    }

    #[test]
    fn set_scope_groups_checks_by_project() {
        let flags = ["--check", "app:test", "--check", "web:lint", "--check", "app:lint", "--check", "app:test"];
        assert_eq!(
            serde_json::to_value(set_scope_params(&flags)).unwrap(),
            json!({"requester":"device","checks":[
                {"project":"app","names":["test","lint"]},
                {"project":"web","names":["lint"]},
            ]})
        );
        assert_eq!(
            serde_json::to_value(set_scope_params(&["--no-checks", "--daily-checks", "5", "--max-checks", "2"]))
                .unwrap(),
            json!({"requester":"device","checks":[],"daily_checks":5,"max_checks":2})
        );
    }

    #[test]
    fn set_scope_refuses_check_settings_on_an_old_node() {
        for flags in [&["--no-checks"][..], &["--daily-checks", "5"], &["--max-checks", "2"]] {
            let error = check_scope_support(&set_scope_params(flags), false).unwrap_err();
            assert_eq!(error.code, "unsupported");
            assert!(check_scope_support(&set_scope_params(flags), true).is_ok());
        }
        assert!(check_scope_support(&set_scope_params(&["--pause"]), false).is_ok());
    }

    #[test]
    fn set_scope_explains_where_widening_checks_works() {
        let params = set_scope_params(&["--check", "my app:test", "--max-checks", "2", "--agent", "mock"]);
        let rpc = anycon_daemon::worktree::err_reason(ErrorCode::Forbidden, "refused", "local_only");
        let error = scope_error(rpc.into(), &params);
        assert_eq!((error.exit, error.reason.as_deref()), (crate::error::EXIT_DENIED, Some("local_only")));
        assert!(
            error.message.ends_with(
                "without --hub or --node: anycon mirror set-scope --requester device --check 'my app:test' --max-checks 2"
            ),
            "{}",
            error.message
        );
        let other = scope_error(CliError::new(1, "not_found", "no such device"), &params);
        assert_eq!(other.message, "no such device");
    }

    #[test]
    fn scope_shows_check_settings_only_when_the_node_supports_them() {
        let mut scope: MirrorScope =
            serde_json::from_value(json!({"paused":false,"agents":[],"models":[],"max_runs":1,"daily_turns":20}))
                .unwrap();
        assert!(!scope_lines("device", &scope, None).iter().any(|line| line.to_lowercase().contains("check")));
        let lines = scope_lines("device", &scope, Some(false));
        assert!(lines.iter().any(|line| line.contains("off (turn on with `anycon config set mirror.checks true`")));
        assert!(lines.contains(&"Allowed checks: none".to_owned()));
        assert!(lines.contains(&"Daily check limit: 20".to_owned()));
        assert!(lines.contains(&"Concurrent check limit: 1".to_owned()));
        scope.checks = vec![MirrorCheckScope { project: "app\u{1b}".into(), names: vec!["test".into()] }];
        let lines = scope_lines("device", &scope, Some(true));
        assert!(lines.contains(&"Remote checks on this node: on".to_owned()));
        assert!(lines.iter().any(|line| line.starts_with("Allowed checks: app") && line.ends_with(":test")));
        assert!(lines.iter().all(|line| !line.contains('\u{1b}')));
    }

    #[test]
    fn set_scope_serializes_only_fields_the_user_changes() {
        let params = |flags: &[&str]| {
            let mut args = vec!["anycon", "mirror", "set-scope", "--requester", "device"];
            args.extend_from_slice(flags);
            let Command::Mirror(MirrorCmd::SetScope(args)) = Cli::try_parse_from(args).unwrap().command else {
                unreachable!();
            };
            serde_json::to_value(scope_params(args, "device".into())).unwrap()
        };
        assert_eq!(params(&[]), json!({"requester":"device"}));
        assert_eq!(
            params(&["--agent", "mock", "--agent", "fake", "--daily-turns", "0", "--pause"]),
            json!({"requester":"device","agents":["mock","fake"],"daily_turns":0,"paused":true})
        );
        assert_eq!(
            params(&["--no-agents", "--all-models", "--resume"]),
            json!({"requester":"device","agents":[],"models":[],"paused":false})
        );
    }
}
