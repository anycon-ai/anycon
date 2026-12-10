//! Claude Code 的镜像工具和启动配置。

use anycon_agent_api::{AdapterError, Result, WorkspaceBinding, WorkspaceServer};
use anycon_protocol::SessionSettings;
use serde_json::json;

const BUILTIN_TOOLS: &str = "Task,AskUserQuestion";
// Claude Code 2.1.332 把 workspace 列为保留名，会忽略同名的 --mcp-config 项。
const SERVER_NAME: &str = "anycon_workspace";
pub(super) const TOOL_PREFIX: &str = "mcp__anycon_workspace__";
pub(super) const TIMEOUT_ENV: &str = "MCP_TOOL_TIMEOUT";
pub(super) const TIMEOUT_MS: &str = "86400000";

pub(super) fn settings(settings: &SessionSettings) -> SessionSettings {
    let mut settings = SessionSettings {
        model: settings.model.clone(),
        thinking: settings.thinking.clone(),
        mode: Some("default".into()),
        ..Default::default()
    };
    settings.options.insert(super::probe::OPTION_FILE_CHECKPOINTS.into(), json!(false));
    settings
}

pub(super) fn args(workspace: &WorkspaceBinding, opts: &super::process::LaunchOptions) -> Result<Vec<String>> {
    let WorkspaceServer { command, args, env } = &workspace.server;
    if !command.is_absolute() {
        return Err(AdapterError::Spawn("anycon workspace server executable was not found".into()));
    }
    let config_env = env.keys().map(|key| (key, format!("${{{key}}}"))).collect::<std::collections::BTreeMap<_, _>>();
    // 由 Claude 展开 MCP 配置中的环境变量，令牌留在进程环境里。
    let config = json!({ "mcpServers": { (SERVER_NAME): { "command": command, "args": args, "env": config_env } } });
    let context = &workspace.context;
    let instructions = format!(
        "The project is on another machine. Read and write files and run commands only with the {TOOL_PREFIX}* tools. \
         Paths refer to that machine. There are no project files on this machine."
    );
    let prompt = [
        Some(instructions.as_str()),
        Some(context.environment.as_str()),
        context.claude_md.as_deref().or(context.agents_md.as_deref()),
        context.system_prompt_append.as_deref(),
    ]
    .into_iter()
    .flatten()
    .filter(|part| !part.is_empty())
    .collect::<Vec<_>>()
    .join("\n\n");
    if prompt.contains('\0') {
        return Err(AdapterError::Spawn("workspace context contains a NUL byte".into()));
    }
    let mut args = vec![
        "--permission-mode=default".into(),
        format!("--tools={BUILTIN_TOOLS}"),
        "--strict-mcp-config".into(),
        format!("--mcp-config={config}"),
        format!("--allowedTools=mcp__{SERVER_NAME}"),
    ];
    opts.append_model_args(&mut args);
    args.push(format!("--append-system-prompt={prompt}"));
    args.push(r#"--settings={"disableAllHooks":true}"#.into());
    opts.append_session_args(&mut args);
    Ok(args)
}
