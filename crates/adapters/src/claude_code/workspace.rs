//! Claude Code 的镜像工具和启动配置。

use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};

use anycon_agent_api::{AdapterError, Result, WorkspaceBinding, WorkspaceServer};
use anycon_protocol::SessionSettings;
use serde_json::json;

// 2.1.332 用 Task 选择子 agent，system/init 也显示 Task；实际 tool_use 发的是 Agent。
// 2.1.332 在镜像参数下不显示 AskUserQuestion，但有默认工具表或 plan 模式的运行会显示它。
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

pub(super) fn launch(
    workspace: &WorkspaceBinding,
    opts: &super::process::LaunchOptions,
    cwd: &Path,
) -> Result<(Vec<String>, PromptFile)> {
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
         Paths refer to that machine: use paths relative to the project's working directory there, or absolute paths \
         on that machine. The working directory of this local process is an empty scratch directory that has nothing \
         to do with the project; never use it in a path. There are no project files on this machine."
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
    let prompt = PromptFile::write(cwd, &prompt)?;
    let mut args = vec![
        "--permission-mode=default".into(),
        format!("--tools={BUILTIN_TOOLS}"),
        "--strict-mcp-config".into(),
        format!("--mcp-config={config}"),
        format!("--allowedTools=mcp__{SERVER_NAME}"),
    ];
    opts.append_model_args(&mut args);
    args.push(format!("--append-system-prompt-file={}", prompt.0.display()));
    args.push("--setting-sources=".into());
    args.push(r#"--settings={"disableAllHooks":true}"#.into());
    opts.append_session_args(&mut args);
    Ok((args, prompt))
}

/// 每代进程各用一个文件。退出和拉起失败都通过同一处释放，旧进程收尾时不会删到新一代的提示。
pub(super) struct PromptFile(PathBuf);

impl PromptFile {
    fn write(cwd: &Path, prompt: &str) -> Result<Self> {
        let path = std::path::absolute(cwd)
            .map_err(|e| AdapterError::Spawn(format!("could not resolve mirror prompt directory: {e}")))?
            .join(format!("prompt-{}.md", uuid::Uuid::new_v4()));
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let fail = |e| AdapterError::Spawn(format!("could not write mirror prompt file: {e}"));
        let mut file = options.open(&path).map_err(fail)?;
        let prompt_file = Self(path);
        let result = file.write_all(prompt.as_bytes());
        drop(file);
        result.map_err(fail)?;
        Ok(prompt_file)
    }
}

impl Drop for PromptFile {
    fn drop(&mut self) {
        if let Err(error) = std::fs::remove_file(&self.0) {
            if error.kind() != std::io::ErrorKind::NotFound {
                tracing::warn!(%error, "could not remove mirror prompt file");
            }
        }
    }
}
