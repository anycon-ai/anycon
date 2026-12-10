//! 内置 ACP agent 的镜像配置与预检。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anycon_agent_api::{AdapterError, Result, SpawnRequest, WorkspaceServer};
use anycon_protocol::SessionSettings;
use serde_json::{json, Map, Value};

use crate::common::workspace::{self, PromptFile};
use crate::common::{parse_command, run_capture};

use super::conn::LaunchSpec;

const SERVER: &str = "workspace";
// 1.19.6 的 MCP 调用只有 title 带工具名，rawInput 是工具入参，ACP 没有提供 server 元数据。
const TOOL_PREFIX: &str = "workspace_";
// 每加一个主、次版本组合都要重跑真实 OpenCode 测试。禁用清单覆盖已知工具，预检看不到只在其他模型上出现的工具。
const TESTED_VERSIONS: &[(u64, u64)] = &[(1, 19)];
const PREFLIGHT_TIMEOUT: Duration = Duration::from_secs(10);
const DENIED: &[&str] = &[
    "bash",
    "read",
    "edit",
    "glob",
    "grep",
    "list",
    "webfetch",
    "websearch",
    "task",
    "todowrite",
    "todoread",
    "skill",
    "external_directory",
];
const DISABLE_ENV: &[&str] = &[
    "OPENCODE_DISABLE_PROJECT_CONFIG",
    "OPENCODE_DISABLE_CLAUDE_CODE",
    "OPENCODE_DISABLE_CLAUDE_CODE_PROMPT",
    "OPENCODE_DISABLE_CLAUDE_CODE_SKILLS",
    "OPENCODE_DISABLE_EXTERNAL_SKILLS",
    "OPENCODE_DISABLE_DEFAULT_PLUGINS",
    "OPENCODE_DISABLE_AUTOUPDATE",
];
const CERT_ENV: &[&str] = &["NODE_EXTRA_CA_CERTS", "REQUESTS_CA_BUNDLE", "CURL_CA_BUNDLE"];
// 提供方凭据和端点按后缀放行，其他提供方设置按厂商前缀放行。
const PROVIDER_SUFFIXES: &[&str] = &["_API_KEY", "_TOKEN", "_BASE_URL"];
const PROVIDER_PREFIXES: &[&str] = &["OPENAI_", "ANTHROPIC_", "OPENROUTER_", "AWS_", "GOOGLE_", "AZURE_", "MINIMAX_"];

const CONFIG_ENV: &str = "OPENCODE_CONFIG_CONTENT";
pub const ISOLATION_ERROR: &str = "OpenCode's configuration cannot guarantee isolation for a mirrored workspace";

/// ACP 注册表条目可以选择的镜像对接层。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mirror {
    OpenCode,
}

impl Mirror {
    /// OpenCode 特有的配置环境变量。daemon 另行放行代理及通用证书变量。
    pub fn allows_config_env(self, key: &str) -> bool {
        match self {
            Self::OpenCode => {
                !key.starts_with("OPENCODE_")
                    && !key.starts_with("ANYCON_")
                    && (CERT_ENV.contains(&key)
                        || PROVIDER_SUFFIXES.iter().any(|suffix| key.ends_with(suffix))
                        || PROVIDER_PREFIXES.iter().any(|prefix| key.starts_with(prefix)))
            }
        }
    }

    pub(super) fn supports(self, command_override: Option<&str>, version: Option<&semver::Version>) -> bool {
        let no_args = command_override.map(str::trim).filter(|command| !command.is_empty()).is_none_or(|command| {
            parse_command(command).is_ok_and(|spec| workspace::mirror_command_supported(&spec.args))
        });
        match self {
            Self::OpenCode => {
                no_args && version.is_some_and(|version| TESTED_VERSIONS.contains(&(version.major, version.minor)))
            }
        }
    }

    pub(super) async fn prepare(self, req: &SpawnRequest, launch: &mut LaunchSpec) -> Result<PromptFile> {
        match self {
            Self::OpenCode => prepare_opencode(req, launch).await,
        }
    }

    pub(super) fn is_workspace_tool(self, update: &Value) -> bool {
        match self {
            Self::OpenCode => update["title"].as_str().is_some_and(|title| title.starts_with(TOOL_PREFIX)),
        }
    }
}

pub(super) fn settings(settings: &SessionSettings) -> SessionSettings {
    SessionSettings { model: settings.model.clone(), thinking: settings.thinking.clone(), ..Default::default() }
}

pub(super) fn mcp_servers(server: &WorkspaceServer) -> Value {
    let mut env = server.env.iter().collect::<Vec<_>>();
    env.sort_unstable_by_key(|(name, _)| *name);
    let env = env.into_iter().map(|(name, value)| json!({ "name": name, "value": value })).collect::<Vec<_>>();
    json!([{ "name": SERVER, "command": server.command, "args": server.args, "env": env }])
}

fn isolation_failure(step: &str) -> AdapterError {
    AdapterError::Spawn(format!("{ISOLATION_ERROR} ({step})"))
}

async fn debug_json(launch: &LaunchSpec, cwd: &Path, env: &HashMap<String, String>, args: &[&str]) -> Result<Value> {
    // --pure 也用于预检，避免 debug agent 为了枚举工具加载外部插件。
    let args = args.iter().copied().chain(["--pure"]).map(str::to_owned).collect::<Vec<_>>();
    let out = run_capture(&launch.program, &args, env, cwd, PREFLIGHT_TIMEOUT).await;
    // 配置输出可能含凭据或本机路径，失败时也不引用 stdout / stderr。
    let step = if args[1] == "agent" { "debug agent build" } else { "debug config" };
    if !out.success() || out.truncated {
        return Err(isolation_failure(step));
    }
    let result: Value = serde_json::from_str(&out.stdout).map_err(|_| isolation_failure(step))?;
    if !result.is_object() {
        return Err(isolation_failure(step));
    }
    Ok(result)
}

fn config_entries<'a>(value: &'a Value, key: &str) -> Result<Option<&'a Map<String, Value>>> {
    value.get(key).map(|entry| entry.as_object().ok_or_else(|| isolation_failure("debug config"))).transpose()
}

fn reject_local_tool_modules(env: &HashMap<String, String>, cwd: &Path) -> Result<()> {
    // --pure 不阻止 OpenCode 在 debug agent 和正式会话中 import 全局 tool(s)/*.js 或 *.ts。
    let home_key = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    let home = env
        .get(home_key)
        .filter(|home| !home.is_empty())
        .map(PathBuf::from)
        .or_else(std::env::home_dir)
        .ok_or_else(|| isolation_failure("global tools"))?;
    let global = env
        .get("XDG_CONFIG_HOME")
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".config"))
        .join("opencode");
    for base in [global, home.join(".opencode")] {
        for kind in ["tool", "tools"] {
            let path = cwd.join(&base).join(kind);
            let entries = match std::fs::read_dir(path) {
                Ok(entries) => entries,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                Err(_) => return Err(isolation_failure("global tools")),
            };
            for entry in entries {
                let entry = entry.map_err(|_| isolation_failure("global tools"))?;
                if matches!(entry.path().extension().and_then(|ext| ext.to_str()), Some("js" | "ts")) {
                    return Err(isolation_failure("global tools"));
                }
            }
        }
    }
    Ok(())
}

async fn prepare_opencode(req: &SpawnRequest, launch: &mut LaunchSpec) -> Result<PromptFile> {
    let binding = req.workspace.as_ref().expect("workspace launch");
    if !binding.server.command.is_absolute() {
        return Err(AdapterError::Spawn("anycon workspace server executable was not found".into()));
    }
    let mut env = (*launch.env).clone();
    env.retain(|key, _| !key.starts_with("OPENCODE_") && !key.starts_with("ANYCON_WORKSPACE_"));
    reject_local_tool_modules(&env, &req.cwd)?;
    env.extend(DISABLE_ENV.iter().map(|key| (key.to_string(), "1".to_string())));

    let context = &binding.context;
    let prompt = workspace::prompt(
        context,
        TOOL_PREFIX,
        context.agents_md.as_deref().or(context.claude_md.as_deref()),
        "an empty scratch directory",
        Some("If you need clarification, ask in your reply. Interactive questions are unavailable in this session."),
    )?;
    let prompt = PromptFile::write(&req.cwd, &prompt)?;

    let permission = DENIED.iter().map(|key| (key.to_string(), json!("deny"))).collect::<Map<_, _>>();
    // instructions 会与用户的全局 instructions 合并；OpenCode 也会加载全局 AGENTS.md。
    // 固定使用预检的 build，避免全局默认 agent 选中另一张工具表。
    let mut config = json!({
        "permission": permission, "plugin": [], "instructions": [prompt.path()], "default_agent": "build",
    });
    env.insert(CONFIG_ENV.into(), config.to_string());

    let existing = debug_json(launch, &req.cwd, &env, &["debug", "config"]).await?;
    for (key, disabled) in [("mcp", json!({"enabled": false})), ("agent", json!({"disable": true}))] {
        if let Some(entries) = config_entries(&existing, key)? {
            config[key] = Value::Object(entries.keys().map(|name| (name.clone(), disabled.clone())).collect());
        }
    }
    env.insert(CONFIG_ENV.into(), config.to_string());

    let build = debug_json(launch, &req.cwd, &env, &["debug", "agent", "build"]).await?;
    let tools = build["tools"].as_object().ok_or_else(|| isolation_failure("debug agent build"))?;
    // 此列表是当前缺省模型实际看到的工具。write / apply_patch 共用 edit 权限。
    if tools.is_empty()
        || tools.iter().any(|(name, enabled)| match enabled.as_bool() {
            Some(false) => false,
            Some(true) => !matches!(name.as_str(), "question" | "invalid"),
            None => true,
        })
    {
        return Err(isolation_failure("debug agent build"));
    }
    let effective = debug_json(launch, &req.cwd, &env, &["debug", "config"]).await?;
    let mcp = config_entries(&effective, "mcp")?;
    let agents = config_entries(&effective, "agent")?;
    if effective["plugin"].as_array().is_none_or(|plugins| !plugins.is_empty())
        || effective["default_agent"] != "build"
        || DENIED.iter().any(|key| effective["permission"][*key] != "deny")
        || mcp.is_some_and(|entries| entries.values().any(|server| server["enabled"] != false))
        || agents.is_some_and(|entries| entries.values().any(|agent| agent["disable"] != true))
    {
        return Err(isolation_failure("debug config"));
    }
    // 预检与正式拉起之间如果全局配置被改动，这里无法发现。
    launch.args = vec!["acp".into(), "--pure".into()];
    launch.env = std::sync::Arc::new(env);
    launch.mirrored = Some(Mirror::OpenCode);
    launch.cwd = Some(req.cwd.clone());
    Ok(prompt)
}

pub(super) fn reject_request(method: &str, params: &Value) -> Value {
    // 1.19.6 只转发 permission.asked。question.asked 不会发送 ACP 请求，不能把普通审批当作提问。
    if method == super::permissions::M_ELICITATION {
        return json!({ "action": "decline" });
    }
    let reject = params["options"].as_array().and_then(|options| {
        ["reject_once", "reject_always"].into_iter().find_map(|kind| {
            options.iter().find(|option| option["kind"] == kind).and_then(|option| option["optionId"].as_str())
        })
    });
    match reject {
        Some(id) => json!({ "outcome": { "outcome": "selected", "optionId": id } }),
        None => json!({ "outcome": { "outcome": "cancelled" } }),
    }
}
