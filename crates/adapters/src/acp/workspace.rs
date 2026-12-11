//! 内置 ACP agent 的镜像配置与预检。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anycon_agent_api::{env_key_canonical, AdapterError, Result, SpawnRequest, WorkspaceServer};
use anycon_protocol::SessionSettings;
use serde_json::{json, Map, Value};

use crate::common::workspace::{self, PromptFile};
use crate::common::{parse_command, run_capture};

use super::conn::LaunchSpec;

const SERVER: &str = "workspace";
pub(super) const TOOL_PREFIX: &str = "workspace_";
// 每加一个主、次版本组合都要重跑真实 OpenCode 测试。
const TESTED_VERSIONS: &[(u64, u64)] = &[(1, 19)];
const PREFLIGHT_TIMEOUT: Duration = Duration::from_secs(10);
// 全局配置原有键的顺序不会因覆盖而改变，可能仍排在通配符后面。
// write / apply_patch 共用 edit 权限，MCP resource 工具共用 read 权限。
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
    "question",
    "codesearch",
    "invalid",
    "lsp",
    "plan_enter",
    "plan_exit",
    "execute",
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
pub const MODEL_REQUIRED: &str = "OpenCode mirroring requires an explicit model";

/// ACP 注册表条目可以选择的镜像对接层。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mirror {
    OpenCode,
}

/// 镜像预检的结论，不包含 OpenCode 配置和工具表。
#[derive(Debug, PartialEq, Eq)]
pub struct PreflightReport {
    pub no_enabled_builtin_tools: bool,
    pub no_enabled_mcp_servers: bool,
    pub no_enabled_custom_agents: bool,
    pub no_plugins: bool,
}

impl Mirror {
    /// OpenCode 特有的配置环境变量。daemon 另行放行代理及通用证书变量。
    pub fn allows_config_env(self, key: &str) -> bool {
        let key = env_key_canonical(key);
        let key = key.as_ref();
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
        self.unsupported_check(command_override, version).is_none()
    }

    pub(super) fn unsupported_check(
        self,
        command_override: Option<&str>,
        version: Option<&semver::Version>,
    ) -> Option<&'static str> {
        let no_args = command_override.map(str::trim).filter(|command| !command.is_empty()).is_none_or(|command| {
            parse_command(command).is_ok_and(|spec| workspace::mirror_command_supported(&spec.args))
        });
        match self {
            Self::OpenCode => {
                if !no_args {
                    return Some("command_override");
                }
                (!version.is_some_and(|version| TESTED_VERSIONS.contains(&(version.major, version.minor))))
                    .then_some("version")
            }
        }
    }

    pub(super) async fn prepare(self, req: &SpawnRequest, launch: &mut LaunchSpec) -> Result<PromptFile> {
        match self {
            Self::OpenCode => prepare_opencode(req, launch).await,
        }
    }

    /// 已经拉起的镜像会话换模型时，用原来的配置覆盖和新模型重新核对。
    pub(super) async fn preflight_model(self, launch: &LaunchSpec, model: &str) -> Result<()> {
        match self {
            Self::OpenCode => {
                let cwd = launch.cwd.as_deref().expect("mirrored cwd");
                let mut env = (*launch.env).clone();
                reject_local_tool_modules(&env, cwd)?;
                let mut config: Value = serde_json::from_str(&env[CONFIG_ENV]).expect("generated OpenCode config");
                config["model"] = json!(model);
                env.insert(CONFIG_ENV.into(), config.to_string());
                verify_opencode(&launch.program, cwd, &env, model).await?;
                Ok(())
            }
        }
    }

    /// 换模型时，两条预检命令各自使用的超时之和。
    pub fn model_preflight_timeout(self) -> Duration {
        match self {
            Self::OpenCode => 2 * PREFLIGHT_TIMEOUT,
        }
    }

    /// 使用拉起镜像进程时的预检，返回核对结论供诊断。
    pub async fn preflight(
        self,
        program: &Path,
        cwd: &Path,
        env: &HashMap<String, String>,
        model: Option<&str>,
        instructions: &Path,
    ) -> Result<PreflightReport> {
        match self {
            Self::OpenCode => {
                let (_, report) = preflight_opencode(program, cwd, env, require_model(model)?, instructions).await?;
                Ok(report)
            }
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

fn isolation_failure(step: &'static str, check: &'static str) -> AdapterError {
    tracing::warn!(agent = "opencode", step, check, "mirror preflight failed");
    AdapterError::Spawn(format!("{ISOLATION_ERROR} ({step})"))
}

async fn debug_json(program: &Path, cwd: &Path, env: &HashMap<String, String>, args: &[&str]) -> Result<Value> {
    // --pure 也用于预检，避免 debug agent 为了枚举工具加载外部插件。
    let args = args.iter().copied().chain(["--pure"]).map(str::to_owned).collect::<Vec<_>>();
    let out = run_capture(program, &args, env, cwd, PREFLIGHT_TIMEOUT).await;
    // 配置输出可能含凭据或本机路径，失败时也不引用 stdout / stderr。
    let step = if args[1] == "agent" { "debug agent build" } else { "debug config" };
    let reason = if out.timed_out {
        Some("timeout")
    } else if out.spawn_error.is_some() {
        Some("spawn")
    } else if out.wait_error.is_some() {
        Some("wait")
    } else if !out.success() {
        Some("exited")
    } else if out.truncated {
        Some("truncated")
    } else {
        None
    };
    if let Some(reason) = reason {
        tracing::warn!(
            agent = "opencode",
            step,
            check = "command",
            reason,
            exit_code = out.code,
            "mirror preflight failed"
        );
        return Err(AdapterError::Spawn(format!("{ISOLATION_ERROR} ({step})")));
    }
    let result: Value = serde_json::from_str(&out.stdout).map_err(|_| isolation_failure(step, "invalid_json"))?;
    if !result.is_object() {
        return Err(isolation_failure(step, "response_object"));
    }
    Ok(result)
}

fn config_entries<'a>(
    value: &'a Value,
    key: &'static str,
) -> std::result::Result<Option<&'a Map<String, Value>>, &'static str> {
    value.get(key).map(|entry| entry.as_object().ok_or(key)).transpose()
}

fn reject_local_tool_modules(env: &HashMap<String, String>, cwd: &Path) -> Result<()> {
    // --pure 不阻止 OpenCode 在 debug agent 和正式会话中 import 全局 tool(s)/*.js 或 *.ts。
    let home_key = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    let home = env
        .get(home_key)
        .filter(|home| !home.is_empty())
        .map(PathBuf::from)
        .or_else(std::env::home_dir)
        .ok_or_else(|| isolation_failure("global tools", "home_directory"))?;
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
                Err(_) => return Err(isolation_failure("global tools", "read_directory")),
            };
            for entry in entries {
                let entry = entry.map_err(|_| isolation_failure("global tools", "read_entry"))?;
                if matches!(entry.path().extension().and_then(|ext| ext.to_str()), Some("js" | "ts")) {
                    return Err(isolation_failure("global tools", "local_tool_module"));
                }
            }
        }
    }
    Ok(())
}

async fn prepare_opencode(req: &SpawnRequest, launch: &mut LaunchSpec) -> Result<PromptFile> {
    let model = require_model(req.settings.model.as_deref())?;
    let binding = req.workspace.as_ref().expect("workspace launch");
    if !binding.server.command.is_absolute() {
        tracing::warn!(agent = "opencode", check = "workspace.command", "mirror launch check failed");
        return Err(AdapterError::Spawn("anycon workspace server executable was not found".into()));
    }
    let context = &binding.context;
    let prompt = workspace::prompt(
        context,
        TOOL_PREFIX,
        context.agents_md.as_deref().or(context.claude_md.as_deref()),
        "an empty scratch directory",
        Some("If you need clarification, ask in your reply."),
    )
    .inspect_err(|_| tracing::warn!(agent = "opencode", check = "workspace.context", "mirror launch check failed"))?;
    let prompt = PromptFile::write(&req.cwd, &prompt)
        .inspect_err(|_| tracing::warn!(agent = "opencode", check = "prompt_file", "mirror launch check failed"))?;
    let (env, _) = preflight_opencode(&launch.program, &req.cwd, &launch.env, model, prompt.path()).await?;
    // 预检与正式拉起之间如果全局配置被改动，这里无法发现。
    launch.args = vec!["acp".into(), "--pure".into()];
    launch.env = std::sync::Arc::new(env);
    launch.mirrored = Some(Mirror::OpenCode);
    launch.cwd = Some(req.cwd.clone());
    Ok(prompt)
}

fn inherited_env_allowed(key: &str) -> bool {
    let key = env_key_canonical(key);
    !key.starts_with("OPENCODE_") && !key.starts_with("ANYCON_WORKSPACE_")
}

fn require_model(model: Option<&str>) -> Result<&str> {
    model.filter(|model| !model.trim().is_empty()).ok_or_else(|| {
        tracing::warn!(agent = "opencode", check = "model", reason = "missing", "mirror launch check failed");
        AdapterError::InvalidSettings { field: "model".into(), reason: MODEL_REQUIRED.into() }
    })
}

async fn preflight_opencode(
    program: &Path,
    cwd: &Path,
    base_env: &HashMap<String, String>,
    model: &str,
    instructions: &Path,
) -> Result<(HashMap<String, String>, PreflightReport)> {
    let mut env = base_env.clone();
    env.retain(|key, _| inherited_env_allowed(key));
    reject_local_tool_modules(&env, cwd)?;
    env.extend(DISABLE_ENV.iter().map(|key| (key.to_string(), "1".to_string())));

    let mut permission = DENIED.iter().map(|key| (key.to_string(), json!("deny"))).collect::<Map<_, _>>();
    permission.insert("*".into(), json!("deny"));
    permission.insert("workspace_*".into(), json!("allow"));
    // instructions 会与用户的全局 instructions 合并；OpenCode 也会加载全局 AGENTS.md。
    // 固定使用预检的 build，避免全局默认 agent 选中另一张工具表。
    let mut config = json!({
        "permission": permission, "plugin": [], "instructions": [instructions], "default_agent": "build",
        "model": model,
    });
    env.insert(CONFIG_ENV.into(), config.to_string());

    let existing = debug_json(program, cwd, &env, &["debug", "config"]).await?;
    for (key, disabled) in [("mcp", json!({"enabled": false})), ("agent", json!({"disable": true}))] {
        if let Some(entries) =
            config_entries(&existing, key).map_err(|check| isolation_failure("debug config", check))?
        {
            config[key] = Value::Object(entries.keys().map(|name| (name.clone(), disabled.clone())).collect());
        }
    }
    // 1.19.6 深合并配置对象，同名键覆盖时保留原来的顺序。config.ts 在合并后转换顶层 tools，
    // ConfigAgentV1 在载入每份配置时转换 agent.tools。两处都把 write/patch 映射到 edit，
    // 并让同层显式 permission 覆盖转换出的同名权限。agent.ts 按内置、顶层、agent 的顺序
    // 追加权限规则，匹配时以最后一条为准。
    let existing_build = &existing["agent"]["build"];
    let mut build = json!({ "disable": false, "permission": config["permission"] });
    if let Some(tools) =
        config_entries(existing_build, "tools").map_err(|_| isolation_failure("debug config", "agent.build.tools"))?
    {
        // 空对象不能清除深合并保留的旧键，逐一按镜像的工作区范围覆盖旧开关。
        build["tools"] =
            Value::Object(tools.keys().map(|name| (name.clone(), json!(name.starts_with(TOOL_PREFIX)))).collect());
    }
    if existing_build.get("model").is_some() {
        // 省略字段会保留全局模型。1.19.6 将空字符串当作未指定，
        // debug agent build 因此使用顶层由 B 提供的模型枚举工具。
        build["model"] = json!("");
    }
    config["agent"]["build"] = build;
    env.insert(CONFIG_ENV.into(), config.to_string());

    let report = verify_opencode(program, cwd, &env, model).await?;
    Ok((env, report))
}

async fn verify_opencode(
    program: &Path,
    cwd: &Path,
    env: &HashMap<String, String>,
    model: &str,
) -> Result<PreflightReport> {
    let build = debug_json(program, cwd, env, &["debug", "agent", "build"]).await?;
    verify_build(&build).map_err(|check| isolation_failure("debug agent build", check))?;
    let effective = debug_json(program, cwd, env, &["debug", "config"]).await?;
    verify_effective_config(&effective, model).map_err(|check| isolation_failure("debug config", check))
}

fn verify_build(build: &Value) -> std::result::Result<(), &'static str> {
    let tools = build["tools"].as_object().ok_or("tools")?;
    if tools.is_empty() || !tools.values().all(|enabled| enabled.as_bool() == Some(false)) {
        return Err("tools");
    }
    if !build["model"].is_null() {
        return Err("model");
    }
    Ok(())
}

fn verify_effective_config(effective: &Value, model: &str) -> std::result::Result<PreflightReport, &'static str> {
    let report = PreflightReport {
        no_enabled_builtin_tools: true,
        no_enabled_mcp_servers: config_entries(effective, "mcp")?
            .is_none_or(|entries| entries.values().all(|server| server["enabled"] == false)),
        no_enabled_custom_agents: config_entries(effective, "agent")?
            .is_none_or(|entries| entries.iter().all(|(name, agent)| name == "build" || agent["disable"] == true)),
        no_plugins: effective["plugin"].as_array().is_some_and(Vec::is_empty),
    };
    for (check, matches) in [
        ("plugin", report.no_plugins),
        ("mcp", report.no_enabled_mcp_servers),
        ("agent", report.no_enabled_custom_agents),
        ("default_agent", effective["default_agent"] == "build"),
        ("agent.build.disable", effective["agent"]["build"]["disable"] == false),
        ("model", effective["model"] == model),
        ("permission.*", effective["permission"]["*"] == "deny"),
        ("permission.workspace_*", effective["permission"]["workspace_*"] == "allow"),
    ] {
        if !matches {
            return Err(check);
        }
    }
    if let Some(&key) = DENIED.iter().find(|&&key| effective["permission"][key] != "deny") {
        return Err(key);
    }
    Ok(report)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opencode_mirror_preflight_reports_unsafe_build_fields() {
        assert_eq!(verify_build(&json!({"tools": {"bash": true}})), Err("tools"));
        assert_eq!(verify_build(&json!({"tools": {"bash": false}, "model": "override"})), Err("model"));
        assert_eq!(verify_build(&json!({"tools": {"bash": false}})), Ok(()));
    }

    #[test]
    fn opencode_mirror_preflight_reports_unsafe_config_fields() {
        let mut permission = DENIED.iter().map(|key| (key.to_string(), json!("deny"))).collect::<Map<_, _>>();
        permission.insert("*".into(), json!("deny"));
        permission.insert("workspace_*".into(), json!("allow"));
        let mut effective = json!({"plugin": [], "mcp": {}, "agent": {"build": {"disable": false}},
            "default_agent": "build", "model": "test/model", "permission": permission});
        assert!(verify_effective_config(&effective, "test/model").is_ok());
        assert_eq!(verify_effective_config(&effective, "test/other"), Err("model"));
        effective["permission"]["bash"] = json!("allow");
        assert_eq!(verify_effective_config(&effective, "test/model"), Err("bash"));
        effective["mcp"] = json!({"user-server": {"enabled": true}});
        assert_eq!(verify_effective_config(&effective, "test/model"), Err("mcp"));
    }

    #[cfg(windows)]
    #[test]
    fn inherited_opencode_variables_are_removed_regardless_of_case() {
        assert!(!inherited_env_allowed("OpEnCoDe_Config_Content"));
        assert!(!inherited_env_allowed("opencode_config_dir"));
        assert!(inherited_env_allowed("Home"));
    }
}
