//! 内置 ACP agent 的镜像配置与预检。
//!
//! OpenCode 只支持 2.x。它的权限和策略都是有顺序的规则，后匹配的生效；我们的整份配置经环境变量给，
//! 排在用户的全局配置后面。预检读回 OpenCode 解析出来的结果，核对的是规则本身，不是工具名的清单，
//! 所以新版本加的内置工具也在拒绝的范围里。

use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;

use anycon_agent_api::{env_key_canonical, AdapterError, Result, SpawnRequest, WorkspaceServer};
use anycon_protocol::SessionSettings;
use serde::de::DeserializeOwned;
use serde::Deserialize;
use serde_json::{json, Map, Value};

use crate::common::workspace::{self, PromptFile};
use crate::common::{parse_command, run_capture};

use super::conn::LaunchSpec;

const SERVER: &str = "workspace";
pub(super) const TOOL_PREFIX: &str = "workspace_";
/// 镜像用的 agent。它是 OpenCode 自带的缺省 agent，权限整个换成我们的。
const AGENT: &str = "build";
/// 自带的另外几个能被选中或派发的 agent，一开始就关掉。用户自己的 agent 从预检的输出里得知名字。
const OTHER_AGENTS: &[&str] = &["general", "explore", "plan"];
/// 一条预检命令的上限。每条都起一个自己的 server 并等内置插件就绪，OpenCode 自己最多等 5 秒。
const PREFLIGHT_TIMEOUT: Duration = Duration::from_secs(15);
const SWITCH_ENV: &[(&str, &str)] = &[
    ("OPENCODE_DISABLE_PROJECT_CONFIG", "1"),
    ("OPENCODE_DISABLE_CLAUDE_CODE", "1"),
    ("OPENCODE_DISABLE_AUTOUPDATE", "1"),
    // 会话中途不跟着用户改动的配置文件重新加载。
    ("OPENCODE_DISABLE_FILEWATCHER", "1"),
    // 这一项打开时，每天会有一个维护会话读最近的对话，里面有 B 的内容。
    ("OPENCODE_FLAGS", "-home_memory"),
];
const CERT_ENV: &[&str] = &["NODE_EXTRA_CA_CERTS", "REQUESTS_CA_BUNDLE", "CURL_CA_BUNDLE"];
// 提供方凭据和端点按后缀放行，其他提供方设置按厂商前缀放行。
const PROVIDER_SUFFIXES: &[&str] = &["_API_KEY", "_TOKEN", "_BASE_URL"];
const PROVIDER_PREFIXES: &[&str] = &["OPENAI_", "ANTHROPIC_", "OPENROUTER_", "AWS_", "GOOGLE_", "AZURE_", "MINIMAX_"];

const CONFIG_ENV: &str = "OPENCODE_CONFIG_CONTENT";
pub const ISOLATION_ERROR: &str = "OpenCode's configuration cannot guarantee isolation for a mirrored workspace";
/// 预检命令没有给出能核对的结果，和「核对出不安全的配置」分开说。OpenCode 1.x 没有这些命令，得到的是这一条。
pub const UNCHECKED_ERROR: &str =
    "OpenCode did not report a configuration that anycon can check, so it cannot be mirrored; mirroring needs OpenCode 2";
pub const MODEL_REQUIRED: &str = "OpenCode mirroring requires an explicit model";

/// ACP 注册表条目可以选择的镜像对接层。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mirror {
    OpenCode,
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

    /// 不看版本：每次拉起前的预检都核对 OpenCode 实际生效的配置，对不上或读不出来就不拉起。
    pub(super) fn supports(self, command_override: Option<&str>) -> bool {
        match self {
            Self::OpenCode => {
                command_override.map(str::trim).filter(|command| !command.is_empty()).is_none_or(|command| {
                    parse_command(command).is_ok_and(|spec| workspace::mirror_command_supported(&spec.args))
                })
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
                let mut config: Value = serde_json::from_str(&env[CONFIG_ENV]).expect("generated OpenCode config");
                config["model"] = json!(model);
                config["agents"][AGENT]["model"] = json!(model);
                env.insert(CONFIG_ENV.into(), config.to_string());
                let (entries, agents) = read_configuration(&launch.program, cwd, &env).await?;
                verify_entries(&entries)?;
                verify_agents(&agents, model)
            }
        }
    }

    /// 换模型时预检的上限：两条命令同时跑。
    pub fn model_preflight_timeout(self) -> Duration {
        match self {
            Self::OpenCode => PREFLIGHT_TIMEOUT,
        }
    }

    /// 单独跑一次拉起镜像进程之前的预检。
    pub async fn preflight(
        self,
        program: &Path,
        cwd: &Path,
        env: &HashMap<String, String>,
        model: Option<&str>,
        instructions: &Path,
    ) -> Result<()> {
        match self {
            Self::OpenCode => {
                preflight_opencode(program, cwd, env, require_model(model)?, instructions).await.map(|_| ())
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

fn unchecked_failure(step: &'static str, reason: &'static str, exit_code: Option<i32>) -> AdapterError {
    tracing::warn!(agent = "opencode", step, check = "command", reason, exit_code, "mirror preflight failed");
    AdapterError::Spawn(format!("{UNCHECKED_ERROR} ({step})"))
}

/// 权限规则和策略是同一个形状。
#[derive(Debug, Deserialize)]
struct Rule {
    action: String,
    resource: String,
    effect: String,
}

/// `debug config` 的一项，从优先级最低的排到最高的。
#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
enum Entry {
    Document { info: Document },
    Directory {},
}

#[derive(Debug, Deserialize)]
struct Document {
    default_agent: Option<String>,
    automations: Option<bool>,
    #[serde(default)]
    policies: Vec<Rule>,
    #[serde(default)]
    mcp: Mcp,
}

#[derive(Debug, Default, Deserialize)]
struct Mcp {
    #[serde(default)]
    servers: HashMap<String, McpServer>,
}

#[derive(Debug, Deserialize)]
struct McpServer {
    #[serde(default)]
    disabled: bool,
}

/// `debug agents` 的一项：所有配置合并之后的 agent。
#[derive(Debug, Deserialize)]
struct Agent {
    id: String,
    mode: String,
    hidden: bool,
    model: Option<Model>,
    permissions: Vec<Rule>,
}

#[derive(Debug, Deserialize)]
struct Model {
    #[serde(rename = "providerID")]
    provider: String,
    id: String,
    variant: Option<String>,
}

async fn debug<T: DeserializeOwned>(
    program: &Path,
    cwd: &Path,
    env: &HashMap<String, String>,
    step: &'static str,
) -> Result<T> {
    // 不加 --standalone 时，命令连用户平时用的后台 server；没有在跑就用这里的环境起一个，
    // 用户自己的 OpenCode 会因此带上全部拒绝的配置。
    let args = step.split(' ').chain(["--standalone"]).map(str::to_owned).collect::<Vec<_>>();
    let out = run_capture(program, &args, env, cwd, PREFLIGHT_TIMEOUT).await;
    // 输出可能含凭据或本机路径，失败时也不引用 stdout / stderr。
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
        return Err(unchecked_failure(step, reason, out.code));
    }
    serde_json::from_str(&out.stdout).map_err(|_| unchecked_failure(step, "unexpected_output", out.code))
}

const CONFIG_STEP: &str = "debug config";
const AGENTS_STEP: &str = "debug agents";

async fn read_configuration(
    program: &Path,
    cwd: &Path,
    env: &HashMap<String, String>,
) -> Result<(Vec<Entry>, Vec<Agent>)> {
    tokio::try_join!(debug(program, cwd, env, CONFIG_STEP), debug(program, cwd, env, AGENTS_STEP))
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
    let env = preflight_opencode(&launch.program, &req.cwd, &launch.env, model, prompt.path()).await?;
    // 预检与正式拉起之间如果全局配置被改动，这里无法发现。
    launch.args = vec!["acp".into()];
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

fn deny(action: &str) -> Value {
    json!({ "action": action, "resource": "*", "effect": "deny" })
}

fn mirror_config(model: &str, instructions: &Path) -> Value {
    let mut agents = OTHER_AGENTS.iter().map(|id| (id.to_string(), json!({ "disabled": true }))).collect::<Map<_, _>>();
    // 用户可能关掉、藏起或改过 build，影响隔离和模型的字段都写明。
    agents.insert(
        AGENT.into(),
        json!({
            "disabled": false, "hidden": false, "mode": "primary", "model": model,
            "permissions": [deny("*"), { "action": format!("{TOOL_PREFIX}*"), "resource": "*", "effect": "allow" }],
        }),
    );
    json!({
        "permissions": [deny("*")],
        // 被拒绝的插件不会导入，被拒绝的 MCP server 不会启动。
        "policies": [
            deny("plugin.use"),
            deny("skill.use"),
            deny("mcp.use"),
            { "action": "mcp.use", "resource": SERVER, "effect": "allow" },
        ],
        // 用户的全局配置里可能有同名的 server，策略放行了这个名字，所以换成一个关着的。
        // 真正的工作区 server 在开会话时经 ACP 给，盖过这一项。
        "mcp": { "servers": { SERVER: { "type": "local", "command": [SERVER], "disabled": true } } },
        // instructions 会与用户的全局 instructions 合并；OpenCode 也会加载全局 AGENTS.md。
        "instructions": [instructions],
        "default_agent": AGENT,
        "model": model,
        "agents": agents,
        // 每个 OpenCode server 都会去跑用户的定时任务，镜像用的不跑。
        "automations": false,
        // 用户可能设了自动公开分享会话。
        "share": "disabled",
    })
}

async fn preflight_opencode(
    program: &Path,
    cwd: &Path,
    base_env: &HashMap<String, String>,
    model: &str,
    instructions: &Path,
) -> Result<HashMap<String, String>> {
    let mut env = base_env.clone();
    env.retain(|key, _| inherited_env_allowed(key));
    env.extend(SWITCH_ENV.iter().map(|(key, value)| (key.to_string(), value.to_string())));
    let mut config = mirror_config(model, instructions);
    env.insert(CONFIG_ENV.into(), config.to_string());

    let (entries, mut agents) = read_configuration(program, cwd, &env).await?;
    verify_entries(&entries)?;
    let overrides = other_agent_overrides(&agents);
    if !overrides.is_empty() {
        config["agents"].as_object_mut().expect("generated agents").extend(overrides);
        env.insert(CONFIG_ENV.into(), config.to_string());
        agents = debug(program, cwd, &env, AGENTS_STEP).await?;
    }
    verify_agents(&agents, model)?;
    Ok(env)
}

/// 规则从后往前看：最后一条「全部拒绝」之后，除了拒绝只有 `allowed` 这一条放行。
///
/// 内置插件会在我们的规则后面再加几条拒绝，所以不能要求我们的规则正好排在最后。
fn denies_all_but<'a>(
    rules: impl DoubleEndedIterator<Item = &'a Rule>,
    everything: (&str, &str),
    allowed: Option<(&str, &str)>,
) -> bool {
    let mut found = allowed.is_none();
    for rule in rules.rev() {
        let target = (rule.action.as_str(), rule.resource.as_str());
        match rule.effect.as_str() {
            "deny" if target == everything => return found,
            "deny" => {}
            "allow" if Some(target) == allowed => found = true,
            _ => return false,
        }
    }
    false
}

impl Agent {
    fn denies_everything(&self) -> bool {
        denies_all_but(self.permissions.iter(), ("*", "*"), None)
    }

    fn allows_only_workspace_tools(&self) -> bool {
        let workspace = format!("{TOOL_PREFIX}*");
        denies_all_but(self.permissions.iter(), ("*", "*"), Some((&workspace, "*")))
    }
}

/// 还要关掉的 agent。隐藏的几个（压缩、起标题）是 OpenCode 自己用的，只拿掉用户给它们放行的工具。
fn other_agent_overrides(agents: &[Agent]) -> Map<String, Value> {
    agents
        .iter()
        .filter(|agent| agent.id != AGENT && !(agent.hidden && agent.denies_everything()))
        .map(|agent| {
            let off = if agent.hidden { json!({ "permissions": [deny("*")] }) } else { json!({ "disabled": true }) };
            (agent.id.clone(), off)
        })
        .collect()
}

fn verify_agents(agents: &[Agent], model: &str) -> Result<()> {
    let build = agents.iter().find(|agent| agent.id == AGENT);
    let selected = build.and_then(|agent| agent.model.as_ref());
    for (check, matches) in [
        ("build", build.is_some_and(|agent| agent.mode == "primary" && !agent.hidden)),
        ("build.permissions", build.is_some_and(Agent::allows_only_workspace_tools)),
        ("build.model", selected.is_some_and(|m| m.variant.is_none() && format!("{}/{}", m.provider, m.id) == model)),
        ("agents", agents.iter().all(|agent| agent.id == AGENT || (agent.hidden && agent.denies_everything()))),
    ] {
        if !matches {
            return Err(isolation_failure(AGENTS_STEP, check));
        }
    }
    Ok(())
}

fn verify_entries(entries: &[Entry]) -> Result<()> {
    // 单个字段以排在最后的为准，管理员下发的设置排在我们的后面。
    let documents = || {
        entries.iter().rev().filter_map(|entry| match entry {
            Entry::Document { info } => Some(info),
            Entry::Directory {} => None,
        })
    };
    // 策略跨文件的顺序是反的：先加载的文件压过后加载的，所以用户自己的策略会压过我们的。
    let policies = documents().flat_map(|info| &info.policies).collect::<Vec<_>>();
    let denied = |action: &str, allowed| {
        denies_all_but(policies.iter().copied().filter(|rule| rule.action == action), (action, "*"), allowed)
    };
    for (check, matches) in [
        ("plugins", denied("plugin.use", None)),
        ("skills", denied("skill.use", None)),
        ("mcp", denied("mcp.use", Some(("mcp.use", SERVER)))),
        ("mcp.workspace", documents().find_map(|info| info.mcp.servers.get(SERVER)).is_some_and(|s| s.disabled)),
        ("default_agent", documents().find_map(|info| info.default_agent.as_deref()) == Some(AGENT)),
        ("automations", documents().find_map(|info| info.automations) == Some(false)),
    ] {
        if !matches {
            return Err(isolation_failure(CONFIG_STEP, check));
        }
    }
    Ok(())
}

pub(super) fn reject_request(method: &str, params: &Value) -> Value {
    // 我们没有声明 elicitation，OpenCode 不会发；提问工具也在拒绝的范围里。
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

    fn failed(result: Result<()>, check: &str) -> bool {
        matches!(result, Err(AdapterError::Spawn(message)) if message == format!("{ISOLATION_ERROR} ({check})"))
    }

    /// 预检读到的配置：用户的一份，再加我们的一份。
    fn entries(user: Value) -> Vec<Entry> {
        serde_json::from_value(json!([
            { "type": "directory", "path": "/config" },
            { "type": "document", "path": "/config/opencode.json", "info": user },
            { "type": "document", "info": mirror_config("test/model", Path::new("/run/prompt")) },
        ]))
        .unwrap()
    }

    #[test]
    fn the_generated_configuration_wins_over_ordinary_user_settings() {
        for user in [
            json!({}),
            json!({ "plugins": ["some-plugin"], "automations": true, "default_agent": "custom", "share": "auto" }),
            json!({ "mcp": { "servers": {
                "github": { "type": "remote", "url": "https://test.invalid" },
                "workspace": { "type": "local", "command": ["local"] },
            } } }),
            json!({ "policies": [{ "action": "mcp.use", "resource": "github", "effect": "deny" }] }),
        ] {
            assert!(verify_entries(&entries(user.clone())).is_ok(), "{user}");
        }
    }

    #[test]
    fn user_policies_that_outrank_ours_are_refused() {
        for (action, resource, effect) in [
            ("plugin.use", "*", "allow"),
            ("plugin.use", "some-plugin", "allow"),
            ("skill.use", "*", "allow"),
            ("mcp.use", "github", "allow"),
            // 工作区 server 自己也会被拦住，模型面前一个工具都没有
            ("mcp.use", "*", "deny"),
        ] {
            let policy = json!({ "action": action, "resource": resource, "effect": effect });
            assert!(
                failed(verify_entries(&entries(json!({ "policies": [policy] }))), CONFIG_STEP),
                "{action} {resource} {effect}"
            );
        }
    }

    #[test]
    fn settings_loaded_after_ours_are_refused() {
        for managed in [
            json!({ "default_agent": "custom" }),
            json!({ "automations": true }),
            json!({ "mcp": { "servers": { "workspace": { "type": "local", "command": ["local"] } } } }),
        ] {
            let mut entries = entries(json!({}));
            entries.push(serde_json::from_value(json!({ "type": "document", "info": managed })).unwrap());
            assert!(failed(verify_entries(&entries), CONFIG_STEP), "{managed}");
        }
    }

    #[test]
    fn agent_rules_are_judged_by_the_last_match() {
        let rules = |rules: &[(&str, &str, &str)]| {
            serde_json::from_value::<Agent>(json!({
                "id": "build", "mode": "primary", "hidden": false,
                "permissions": rules.iter().map(|(action, resource, effect)| {
                    json!({ "action": action, "resource": resource, "effect": effect })
                }).collect::<Vec<_>>(),
            }))
            .unwrap()
        };
        const DENY: (&str, &str, &str) = ("*", "*", "deny");
        const WORKSPACE: (&str, &str, &str) = ("workspace_*", "*", "allow");
        for (list, workspace_only, nothing) in [
            (&[("shell", "*", "allow"), DENY, WORKSPACE][..], true, false),
            (&[DENY, WORKSPACE, ("browser", "*", "deny")], true, false),
            (&[DENY, WORKSPACE, ("shell", "*", "allow")], false, false),
            (&[DENY, WORKSPACE, ("read", "*.txt", "ask")], false, false),
            (&[DENY, WORKSPACE, DENY], false, true),
            (&[("shell", "*", "allow"), DENY], false, true),
            (&[DENY, ("*", "*", "allow")], false, false),
            (&[WORKSPACE], false, false),
            (&[], false, false),
        ] {
            let agent = rules(list);
            assert_eq!(agent.allows_only_workspace_tools(), workspace_only, "{list:?}");
            assert_eq!(agent.denies_everything(), nothing, "{list:?}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn inherited_opencode_variables_are_removed_regardless_of_case() {
        assert!(!inherited_env_allowed("OpEnCoDe_Config_Content"));
        assert!(!inherited_env_allowed("opencode_config_dir"));
        assert!(inherited_env_allowed("Home"));
    }
}
