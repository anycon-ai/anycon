//! Claude Code 的镜像工具和启动配置。

use std::path::Path;

use crate::common::workspace::PromptFile;

use anycon_agent_api::{AdapterError, Result, WorkspaceBinding, WorkspaceContext, WorkspaceServer, WorkspaceTool};
use anycon_protocol::SessionSettings;
use serde_json::json;

// 2.1.332 用 Task 选择子 agent，system/init 也显示 Task；实际 tool_use 发的是 Agent。
// 2.1.332 在镜像参数下不显示 AskUserQuestion，但有默认工具表或 plan 模式的运行会显示它。
const BUILTIN_TOOLS: &str = "Task,AskUserQuestion";
// Claude Code 2.1.332 把 workspace 列为保留名，会忽略同名的 --mcp-config 项。
const SERVER_NAME: &str = "anycon_workspace";
/// 审查的运行里 `autoMode.environment` 追加的说明：让分类器知道工作区工具操作的是用户在另一台机器上的项目。
/// 这句话是 anycon 写的：拉起之后原样报告给 daemon（`agent_input` 的 `mirror_reviewer`，docs/spec/daemon.md § 31）。
pub(super) const REVIEW_ENVIRONMENT: &str = "The mcp__anycon_workspace tools act on the user's own project, which is on another machine that belongs to the user. That project directory is the working directory and repository of this session. The local working directory is an empty scratch directory and is not the project.";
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
    if workspace.review.is_some() {
        check_tool_names(&workspace.tools).map_err(|(check, error)| warn_launch_check(check, error))?;
    }
    let prompt = launch_prompt(&workspace.server, &workspace.context)
        .map_err(|(check, error)| warn_launch_check(check, error))?;
    let prompt = PromptFile::write(cwd, &prompt).map_err(|error| warn_launch_check("prompt_file", error))?;
    let WorkspaceServer { command, args, env } = &workspace.server;
    let config_env = env.keys().map(|key| (key, format!("${{{key}}}"))).collect::<std::collections::BTreeMap<_, _>>();
    // 由 Claude 展开 MCP 配置中的环境变量，令牌留在进程环境里。
    let config = json!({ "mcpServers": { (SERVER_NAME): { "command": command, "args": args, "env": config_env } } });
    let reviewed = workspace.review.is_some();
    let mut args = vec![
        format!("--permission-mode={}", if reviewed { "auto" } else { "default" }),
        format!("--tools={BUILTIN_TOOLS}"),
        "--strict-mcp-config".into(),
        format!("--mcp-config={config}"),
    ];
    if !reviewed {
        args.push(format!("--allowedTools=mcp__{SERVER_NAME}"));
    } else {
        // 整个 server 的放行规则在分类器之前求值，带着它就没有调用被审查：只逐个放行不需要审查的工具。
        let allowed =
            workspace.tools.iter().filter(|tool| !tool.review).map(|tool| format!("{TOOL_PREFIX}{}", tool.name));
        let allowed = allowed.collect::<Vec<_>>().join(",");
        if !allowed.is_empty() {
            args.push(format!("--allowedTools={allowed}"));
        }
    }
    opts.append_model_args(&mut args);
    args.push(format!("--append-system-prompt-file={}", prompt.path().display()));
    args.push("--setting-sources=".into());
    args.push(if reviewed {
        let settings =
            json!({ "disableAllHooks": true, "autoMode": { "environment": ["$defaults", REVIEW_ENVIRONMENT] } });
        format!("--settings={settings}")
    } else {
        r#"--settings={"disableAllHooks":true}"#.into()
    });
    opts.append_session_args(&mut args);
    Ok((args, prompt))
}

fn warn_launch_check(check: &'static str, error: AdapterError) -> AdapterError {
    tracing::warn!(agent = super::ID, check, "mirror launch check failed");
    error
}

/// 审查的启动把工具名拼进放行规则，工具表来自另一台节点，不能默认已校验：名字只许 ASCII 字母、数字、`_`、`-`，
/// 长 1 到 64，首字符是字母，不含连续两个下划线（`__` 在 agent 的规则语法里分隔 server 和工具），且表内唯一。
/// 规则与 daemon `mirror/serve/runs.rs` 的 `validate_payload` 完全一致，改一处要改另一处。逗号、通配符、空名或与需审查工具重名的名字都会让放行规则盖住必须审查的工具。
/// 错误里不带工具名。
fn check_tool_names(tools: &[WorkspaceTool]) -> std::result::Result<(), (&'static str, AdapterError)> {
    let mut seen = std::collections::HashSet::new();
    for tool in tools {
        let name = tool.name.as_str();
        let valid = (1..=64).contains(&name.len())
            && name.starts_with(|c: char| c.is_ascii_alphabetic())
            && !name.contains("__")
            && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
        if !valid || !seen.insert(name) {
            return Err((
                "workspace.tools",
                AdapterError::Spawn("workspace tool table has an invalid or duplicate tool name".into()),
            ));
        }
    }
    Ok(())
}

fn launch_prompt(
    server: &WorkspaceServer,
    context: &WorkspaceContext,
) -> std::result::Result<String, (&'static str, AdapterError)> {
    if !server.command.is_absolute() {
        return Err((
            "workspace.command",
            AdapterError::Spawn("anycon workspace server executable was not found".into()),
        ));
    }
    crate::common::workspace::prompt(
        context,
        TOOL_PREFIX,
        context.claude_md.as_deref().or(context.agents_md.as_deref()),
        "an empty scratch directory",
        None,
    )
    .map_err(|error| ("workspace.context", error))
}

#[cfg(test)]
mod tests {
    use super::*;
    use anycon_agent_api::{WorkspaceCall, WorkspaceCallResult, WorkspaceCaller, WorkspaceReview, WorkspaceTool};
    use std::sync::Arc;

    struct NoCalls;
    #[async_trait::async_trait]
    impl WorkspaceCaller for NoCalls {
        async fn call(&self, _: WorkspaceCall) -> WorkspaceCallResult {
            panic!("no calls expected")
        }
    }

    fn tool(name: &str, review: bool) -> WorkspaceTool {
        WorkspaceTool {
            name: name.into(),
            description: String::new(),
            input_schema: json!({}),
            read_only: false,
            review,
        }
    }

    fn binding(tools: Vec<WorkspaceTool>, review: bool) -> WorkspaceBinding {
        WorkspaceBinding {
            tools,
            context: context("Remote"),
            caller: Arc::new(NoCalls),
            server: WorkspaceServer { command: std::env::current_exe().unwrap(), ..Default::default() },
            parents: Default::default(),
            review: review.then(WorkspaceReview::default),
        }
    }

    /// 返回去掉拉起方（不属于本函数）加的和提示文件路径之外的全部参数。
    fn launch_args(workspace: &WorkspaceBinding) -> Vec<String> {
        try_launch_args(workspace).unwrap()
    }

    fn try_launch_args(workspace: &WorkspaceBinding) -> Result<Vec<String>> {
        let dir = tempfile::tempdir().unwrap();
        let info = anycon_protocol::AgentInfo {
            host: None,
            id: super::super::ID.into(),
            label: "Claude Code".into(),
            driver: "claude-stream-json".into(),
            enabled: true,
            status: anycon_protocol::AgentStatus::Ready,
            version: Some("2.1.333".into()),
            path: None,
            issue: None,
            models: super::super::models::assemble(
                super::super::models::builtin_models(super::super::models::BUILTIN, None),
                vec![],
                &[],
            ),
            commands: Vec::new(),
            allow_custom_model: true,
            modes: super::super::probe::modes(),
            options: super::super::probe::options(&[]),
            capabilities: Default::default(),
            probed_at_ms: 0,
        };
        let opts = super::super::process::LaunchOptions::resolve(
            &SessionSettings::default(),
            &Default::default(),
            &info,
            None,
        )
        .unwrap();
        let (args, _prompt) = launch(workspace, &opts, dir.path())?;
        Ok(args
            .into_iter()
            .map(|arg| match arg.split_once('=') {
                Some((flag @ ("--append-system-prompt-file" | "--session-id"), _)) => flag.to_string(),
                _ => arg,
            })
            .collect())
    }

    fn mcp_config(workspace: &WorkspaceBinding) -> String {
        format!(
            "--mcp-config={}",
            json!({"mcpServers":{SERVER_NAME:{"command":workspace.server.command,"args":[],"env":{}}}})
        )
    }

    #[test]
    fn unreviewed_launch_arguments_are_pinned() {
        let workspace = binding(vec![tool("Read", false), tool("Shell", true)], false);
        assert_eq!(
            launch_args(&workspace),
            vec![
                "--permission-mode=default".to_string(),
                "--tools=Task,AskUserQuestion".into(),
                "--strict-mcp-config".into(),
                mcp_config(&workspace),
                "--allowedTools=mcp__anycon_workspace".into(),
                "--model=claude-opus-5-5".into(),
                "--effort=medium".into(),
                "--append-system-prompt-file".into(),
                "--setting-sources=".into(),
                r#"--settings={"disableAllHooks":true}"#.into(),
                "--session-id".into(),
            ]
        );
    }

    #[test]
    fn reviewed_launch_uses_auto_mode_and_lists_only_unreviewed_tools() {
        let workspace = binding(vec![tool("Read", false), tool("Shell", true), tool("Write", false)], true);
        let settings = json!({
            "disableAllHooks": true,
            "autoMode": { "environment": ["$defaults", REVIEW_ENVIRONMENT] }
        });
        assert_eq!(
            launch_args(&workspace),
            vec![
                "--permission-mode=auto".to_string(),
                "--tools=Task,AskUserQuestion".into(),
                "--strict-mcp-config".into(),
                mcp_config(&workspace),
                "--allowedTools=mcp__anycon_workspace__Read,mcp__anycon_workspace__Write".into(),
                "--model=claude-opus-5-5".into(),
                "--effort=medium".into(),
                "--append-system-prompt-file".into(),
                "--setting-sources=".into(),
                format!("--settings={settings}"),
                "--session-id".into(),
            ]
        );
    }

    #[test]
    fn reviewed_launch_without_unreviewed_tools_omits_the_allow_list() {
        let workspace = binding(vec![tool("Shell", true)], true);
        assert!(launch_args(&workspace).iter().all(|arg| !arg.starts_with("--allowedTools")));
        assert!(REVIEW_ENVIRONMENT.starts_with("The mcp__anycon_workspace tools"));
    }

    #[test]
    fn reviewed_launch_rejects_unsafe_or_duplicate_tool_names() {
        let long = "a".repeat(65);
        let tables = [
            vec![tool("Read,Shell", false)],
            vec![tool("*", false)],
            vec![tool("", false)],
            vec![tool(&long, false)],
            vec![tool("Re ad", false)],
            vec![tool("_a", false)],
            vec![tool("1a", false)],
            vec![tool("-a", false)],
            vec![tool("a__b", false)],
            vec![tool("Read", false), tool("Read", false)],
            vec![tool("Shell", true), tool("Shell", false)],
            vec![tool("Shell", false), tool("Shell", true)],
        ];
        for tools in tables {
            assert!(try_launch_args(&binding(tools.clone(), true)).is_err());
            // 没按审查拉起时不检查，启动不变。
            assert!(try_launch_args(&binding(tools, false)).is_ok());
        }
        let ok = binding(vec![tool(&"a".repeat(64), false), tool("a-b_C1", true)], true);
        assert!(try_launch_args(&ok).is_ok());
        let real = ["Read", "Write", "Edit", "Glob", "Grep", "Diff", "Shell"].map(|n| tool(n, n == "Shell"));
        assert!(try_launch_args(&binding(real.to_vec(), true)).is_ok());
        assert!(try_launch_args(&binding(vec![tool("a_b-C9", false)], true)).is_ok());
    }

    fn context(environment: &str) -> WorkspaceContext {
        WorkspaceContext {
            environment: environment.into(),
            claude_md: None,
            agents_md: None,
            system_prompt_append: None,
        }
    }

    #[test]
    fn mirror_launch_reports_relative_workspace_command() {
        let server = WorkspaceServer { command: "anycon".into(), ..Default::default() };
        let (check, _) = launch_prompt(&server, &context("")).unwrap_err();
        assert_eq!(check, "workspace.command");
    }

    #[test]
    fn mirror_launch_reports_invalid_workspace_context() {
        let server = WorkspaceServer { command: std::env::current_exe().unwrap(), ..Default::default() };
        let (check, _) = launch_prompt(&server, &context("invalid\0context")).unwrap_err();
        assert_eq!(check, "workspace.context");
    }
}
