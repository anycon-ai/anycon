//! 探测（docs/spec/daemon.md § 5.3）与诊断（§ 5.5）。
//!
//! 步骤：解析命令 → `--version`（semver，最低 2.1.0）→ `claude auth status` → 模型（`initialize` 的 `models[]`，问不到用
//! 内置表）+ 用户配置的模型。整个探测遵守 `ctx.deadline`，超时时错误里列出还没完成的步骤。
//!
//! 昂贵的只有模型这一步：要起一个 `claude` 进程发 `initialize`（约 4 秒）。cheap 探测不起，沿用同一个二进制、同一个版本上一次
//! 问到的清单（记在 adapter 实例里，daemon 一直用同一个实例）；版本变了 daemon 会补一次完整探测。探测用的进程不拉起用户的
//! MCP server（`--strict-mcp-config`）、不跑 hooks（`disableAllHooks`）、不写会话记录（`--no-session-persistence`），
//! cwd 是 workspace 之外的临时目录。

use std::collections::HashMap;
use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;

use anycon_agent_api::ProbeContext;
use anycon_protocol::{
    AgentCapabilities, AgentInfo, AgentIssue, AgentStatus, Choice, CommandInfo, ConfigOption, ConfigOptionKind,
    DiagnosticField, ModeInfo, ModeRisk, ModelInfo,
};
use semver::Version;
use serde_json::{json, Value};

use crate::common::bin::which_all;
use crate::common::probe_util::candidate_lines;
use crate::common::{
    effective_env, field, neutral_cwd, now_ms, parse_semver, resolve_binary, run_capture, shell_type_a,
    version_at_least, version_timeout, Budget, JsonlChild, Resolution, ResolveOptions, ShutdownTimings, SpawnSpec,
    DEFAULT_MAX_LINE_BYTES,
};

use super::commands;
use super::models::{self, CliModel};
use super::process;

pub const ID: &str = "claude-code";
pub const LABEL: &str = "Claude Code";
pub const DRIVER: &str = "claude-stream-json";
pub const DEFAULT_COMMAND: &str = "claude";
/// 低于它的 CLI 没有我们依赖的 stream-json 控制协议。
pub const MIN_CLI_VERSION: &str = "2.1.0";
/// 最早实测过镜像工具替换的版本。
pub const MIN_MIRROR_VERSION: &str = "2.1.332";
/// 实测过 auto 模式审查器（`--permission-mode=auto` 的分类器、`permission_denied` 帧）的最早版本。
pub const MIN_MIRROR_REVIEWER_VERSION: &str = "2.1.333";
/// 实测过插话的最早版本：`init.capabilities` 带 `msg_lifecycle_v1` 和 `interrupt_cancel_queued_v1`。
pub const MIN_INTERJECT_VERSION: &str = "2.1.332";
/// 实测过单独停任务、读后台命令输出（`stop_task` / `get_task_output`）的最早版本。
pub const MIN_TASK_CONTROL_VERSION: &str = "2.1.332";
pub const INSTALL_HINT: &str = "npm install -g @anthropic-ai/claude-code";
pub const UPGRADE_HINT: &str = "claude update";
pub const LOGIN_HINT: &str = "run `claude` on the machine to log in";

pub use crate::common::VERSION_TIMEOUT_ENV;
const AUTH_TIMEOUT: Duration = Duration::from_secs(10);
/// `initialize` 这一步的上限（实测冷启动约 4 秒，留足机器忙时的余量）。
const MODELS_TIMEOUT: Duration = Duration::from_secs(20);
/// 探测发的 `initialize` 控制请求的 id。
const MODELS_REQUEST_ID: &str = "anycon-probe-models";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuthState {
    LoggedIn {
        method: Option<String>,
        email: Option<String>,
    },
    LoggedOut,
    /// 没能确定（超时、CLI 不认识 `auth status`…）；不阻塞，真正失败时会话以 `auth_failed` 结束。
    Unknown(String),
}

impl AuthState {
    pub fn describe(&self) -> String {
        match self {
            AuthState::LoggedIn { method, email } => {
                let mut s = "logged in".to_string();
                if let Some(m) = method {
                    s.push_str(&format!(" via {m}"));
                }
                if let Some(e) = email {
                    s.push_str(&format!(" as {e}"));
                }
                s
            }
            AuthState::LoggedOut => "not logged in".to_string(),
            AuthState::Unknown(why) => format!("unknown ({why})"),
        }
    }
}

/// 一次探测的完整结果（`diagnose` 要用里面的细节）。
pub struct ProbeReport {
    pub info: AgentInfo,
    pub resolution: Option<Resolution>,
    pub version: Option<Version>,
    pub auth: Option<AuthState>,
    /// 模型清单的来源（`initialize` / 上一次的 / 内置表，以及为什么）。
    pub models_note: Option<String>,
}

/// `initialize` 回执里我们用的两样：模型行和斜杠命令行（后者没解析过，由 [`commands::from_cli`] 过滤）。
#[derive(Debug, Clone, Default)]
pub struct InitializeReply {
    pub models: Vec<CliModel>,
    pub commands: Vec<Value>,
}

/// 上一次 `initialize` 问到的模型表（[`models::from_cli`] 的结果）和斜杠命令（[`commands::from_cli`] 的结果），
/// 和当时的二进制路径、版本。cheap 探测只在二者都没变时沿用。
#[derive(Debug, Clone)]
pub struct CliModelsMemo {
    pub path: Option<String>,
    pub version: Option<String>,
    pub models: Vec<ModelInfo>,
    pub commands: Vec<CommandInfo>,
}

pub type CliModelsMemoCell = Mutex<Option<CliModelsMemo>>;

pub fn modes() -> Vec<ModeInfo> {
    let m = |id: &str, label: &str, description: &str, default: bool, risk: ModeRisk| ModeInfo {
        id: id.to_string(),
        label: label.to_string(),
        description: Some(description.to_string()),
        default,
        risk,
        unattended: id == "auto",
    };
    vec![
        m("default", "Always Ask", "Ask before every file edit and command", true, ModeRisk::Normal),
        m(
            "acceptEdits",
            "Accept File Edits",
            "Edit files without asking; still ask for commands",
            false,
            ModeRisk::Normal,
        ),
        m("plan", "Plan Mode", "Read-only planning; no edits or commands", false, ModeRisk::Safe),
        m("auto", "Auto", "A classifier approves routine actions automatically", false, ModeRisk::Normal),
        m("dontAsk", "Don't Ask", "Deny anything that is not pre-approved instead of asking", false, ModeRisk::Normal),
        m("bypassPermissions", "Bypass Permissions", "Run everything without asking", false, ModeRisk::Dangerous),
    ]
}

pub fn options(models: &[ModelInfo]) -> Vec<ConfigOption> {
    let mut advisor_choices = vec![Choice { id: ADVISOR_OFF.to_string(), label: "Off".to_string(), description: None }];
    advisor_choices.extend(models.iter().map(|m| Choice {
        id: m.id.clone(),
        label: m.label.clone(),
        description: m.description.clone(),
    }));
    vec![
        ConfigOption {
            id: "fast_mode".to_string(),
            label: "Fast mode".to_string(),
            description: Some("Faster output at a higher price (supported models only)".to_string()),
            kind: ConfigOptionKind::Bool,
            choices: vec![],
            default: Value::Bool(false),
        },
        ConfigOption {
            id: OPTION_FILE_CHECKPOINTS.to_string(),
            label: "File checkpoints".to_string(),
            description: Some("Save local copies of files before editing so they can be restored later.".to_string()),
            kind: ConfigOptionKind::Bool,
            choices: vec![],
            default: Value::Bool(true),
        },
        // `permissions.blockWritesOutsideWorkingDirectories`（2.1.314+；更老的 CLI 收下但不生效）。默认关：打开后项目外的写入
        // 直接被拒、连权限请求都没有（ADR-48）
        ConfigOption {
            id: OPTION_BLOCK_OUTSIDE_WRITES.to_string(),
            label: "Block file writes outside the project".to_string(),
            description: Some(
                "Write, Edit and NotebookEdit refuse paths outside the working directory in every permission mode, \
                 including Bypass Permissions. Shell commands are not covered. Needs Claude Code 2.1.314 or later."
                    .to_string(),
            ),
            kind: ConfigOptionKind::Bool,
            choices: vec![],
            default: Value::Bool(false),
        },
        // 「不 push、不开 PR」（docs/spec/daemon.md § 22.5）：`--settings` 的 `permissions.deny`。默认关；清单派发时 daemon 默认打开
        ConfigOption {
            id: OPTION_NO_PUSH.to_string(),
            label: "No push, no pull requests".to_string(),
            description: Some(
                "Deny `git push`, `gh pr create` and `gh pr merge` (permission rules in the launch settings). \
                 A guard rail against routine pushes, not a boundary: a script that pushes still gets through."
                    .to_string(),
            ),
            kind: ConfigOptionKind::Bool,
            choices: vec![],
            default: Value::Bool(false),
        },
        // `--chrome`：把 Claude in Chrome 扩展接进这个会话（无头模式下不带这个参数就没有 `claude-in-chrome` 这个 MCP server）。
        // 默认关：打开后 agent 能操作节点那台机器上的 Chrome，用的是浏览器里已有的登录状态
        ConfigOption {
            id: OPTION_CHROME.to_string(),
            label: "Claude in Chrome".to_string(),
            description: Some(
                "Let the agent use the Chrome browser on the node's machine through the Claude in Chrome extension \
                 (`--chrome`). It acts in that browser with the accounts signed in there. Needs the extension \
                 installed and connected, and a Claude Code version that has `--chrome`."
                    .to_string(),
            ),
            kind: ConfigOptionKind::Bool,
            choices: vec![],
            default: Value::Bool(false),
        },
        // `--advisor <model>`（2.1.325 实测；`--help` 不列出）：主模型在关键决策点咨询更强的模型（ADR-52）。
        // 声明成带 `choices` 的 `text` 而不是 `select`：模型列表每次探测都可能变，而 daemon 在每个 turn 之前都会按当前列表
        // 重新校验已存的 select 值，存着的 advisor 一旦掉出列表会话就会一直 `invalid_settings`。`text` 只检查是字符串（最长 4096 字节），
        // 列表只是给用户挑的；CLI 不认的值在启动时由 CLI 自己报错。
        ConfigOption {
            id: OPTION_ADVISOR_MODEL.to_string(),
            label: "Advisor model".to_string(),
            description: Some(
                "A stronger model the main model consults at key decisions. Ignored if Claude Code does not accept \
                 the pair."
                    .to_string(),
            ),
            kind: ConfigOptionKind::Text,
            choices: advisor_choices,
            default: Value::String(ADVISOR_OFF.to_string()),
        },
    ]
}

/// 选项 id：文件工具不许写工作目录以外的路径。
pub const OPTION_BLOCK_OUTSIDE_WRITES: &str = "block_outside_writes";
/// 选项 id：由 Claude Code 为编辑工具生成本地文件检查点。
pub const OPTION_FILE_CHECKPOINTS: &str = "file_checkpoints";
/// 选项 id：不 push、不开 PR。
pub const OPTION_NO_PUSH: &str = "no_push";
/// 选项 id：`--chrome`（Claude in Chrome 扩展）。
pub const OPTION_CHROME: &str = "chrome";
/// 选项 id：`--advisor` 的值。
pub const OPTION_ADVISOR_MODEL: &str = "advisor_model";
/// `advisor_model` 的「关」。
pub const ADVISOR_OFF: &str = "off";

pub fn capabilities() -> AgentCapabilities {
    AgentCapabilities {
        resume: true,
        interrupt: true,
        // 这两项看 CLI 的版本，`run_probe` 里填
        interject: false,
        task_control: false,
        // 图片：adapter 读 daemon 落盘的文件，转 base64 放进 stream-json 用户消息的 `image` block（ADR-35）
        attachments: crate::common::IMAGE_MIMES.iter().map(|m| m.to_string()).collect(),
        thinking_stream: true,
        usage: true,
        structured_output: true,
        env: true,
        rewind: true,
        rewind_files: true,
        fork: true,
        import: true,
        // `--append-system-prompt`
        system_prompt: true,
        mirrorable: false,
        mirror_reviewer: false,
        oneshot: false,
    }
}

fn base_info(ctx: &ProbeContext) -> AgentInfo {
    AgentInfo {
        host: None,
        id: ID.to_string(),
        label: LABEL.to_string(),
        driver: DRIVER.to_string(),
        enabled: ctx.config.enabled,
        status: AgentStatus::Ready,
        version: None,
        path: None,
        issue: None,
        models: vec![],
        commands: vec![],
        allow_custom_model: true,
        modes: vec![],
        options: vec![],
        capabilities: AgentCapabilities::default(),
        probed_at_ms: now_ms(),
    }
}

fn fail(info: &mut AgentInfo, status: AgentStatus, code: &str, message: String, hint: Option<&str>) {
    info.status = status;
    info.issue = Some(AgentIssue { code: code.to_string(), message, hint: hint.map(str::to_string) });
}

fn truthy(env: &HashMap<String, String>, key: &str) -> bool {
    env.get(key).map(|v| !v.is_empty() && v != "0" && !v.eq_ignore_ascii_case("false")).unwrap_or(false)
}

/// 环境里有不依赖 `claude login` 的凭证（API key、Bedrock / Vertex / Foundry）。
fn has_env_credentials(env: &HashMap<String, String>) -> bool {
    ["CLAUDE_CODE_USE_BEDROCK", "CLAUDE_CODE_USE_VERTEX", "CLAUDE_CODE_USE_FOUNDRY"].iter().any(|k| truthy(env, k))
        || ["ANTHROPIC_API_KEY", "ANTHROPIC_AUTH_TOKEN", "CLAUDE_CODE_OAUTH_TOKEN"]
            .iter()
            .any(|k| env.get(*k).is_some_and(|v| !v.is_empty()))
}

/// `claude auth status`：退出码 0 已登录 / 1 未登录，stdout 是 JSON（`loggedIn`、`authMethod`、`email`）。
pub async fn auth_status(res: &Resolution, env: &HashMap<String, String>, cwd: &Path, timeout: Duration) -> AuthState {
    let Some(path) = res.path() else { return AuthState::Unknown("no binary".to_string()) };
    let mut args = res.prefix_args.clone();
    args.push("auth".to_string());
    args.push("status".to_string());
    let out = run_capture(path, &args, env, cwd, timeout).await;
    let parsed: Option<Value> = serde_json::from_str(out.stdout.trim()).ok();
    let field = |k: &str| parsed.as_ref().and_then(|p| p.get(k)).and_then(Value::as_str).map(str::to_string);
    let logged_in_flag = parsed.as_ref().and_then(|p| p.get("loggedIn")).and_then(Value::as_bool);

    let state = match (out.code, logged_in_flag) {
        (Some(0), Some(false)) => AuthState::LoggedOut,
        (Some(0), _) => AuthState::LoggedIn { method: field("authMethod"), email: field("email") },
        (Some(1), _) => AuthState::LoggedOut,
        _ => AuthState::Unknown(out.failure_reason()),
    };
    // 用环境变量里的凭证（API key / Bedrock…）的人，`auth status` 可能报未登录；不挡他们。
    if state == AuthState::LoggedOut && has_env_credentials(env) {
        return AuthState::Unknown(
            "not logged in via `claude login`, but credentials are set in the environment".to_string(),
        );
    }
    state
}

/// 完整探测。`probe_all`：`--version` 把所有候选都跑一遍（`doctor` 用）。`memo`：cheap 探测沿用的模型清单。
pub async fn run_probe(ctx: &ProbeContext, probe_all: bool, memo: &CliModelsMemoCell) -> ProbeReport {
    let budget = Budget::new(ctx.deadline);
    let mut info = base_info(ctx);
    let report =
        |info: AgentInfo, resolution, version, auth| ProbeReport { info, resolution, version, auth, models_note: None };

    if !ctx.config.enabled {
        fail(
            &mut info,
            AgentStatus::Disabled,
            "disabled",
            "Claude Code is disabled in the config".to_string(),
            Some("set agents.claude-code.enabled = true"),
        );
        return report(info, None, None, None);
    }

    let env = effective_env(ctx);

    // 1. 解析命令
    let resolved = tokio::time::timeout(
        budget.remaining(),
        resolve_binary(ResolveOptions {
            env: &env,
            config_command: ctx.config.command.as_deref(),
            default_name: DEFAULT_COMMAND,
            probe_args: &["--version"],
            per_candidate_timeout: version_timeout(&env),
            cwd: &ctx.scratch_dir,
            probe_all,
        }),
    )
    .await;
    let Ok(resolution) = resolved else {
        fail(
            &mut info,
            AgentStatus::Error,
            "probe_timeout",
            "probe timed out while locating the claude binary; unfinished steps: version, auth, models".to_string(),
            None,
        );
        return report(info, None, None, None);
    };
    if resolution.chosen().is_none() {
        if let Some(summary) = resolution.failure_summary() {
            let code = if resolution.config_error.is_some() { "invalid_command" } else { "binary_failed" };
            fail(
                &mut info,
                AgentStatus::Error,
                code,
                format!("found Claude Code but it does not run: {summary}"),
                Some("check that `claude --version` works in a terminal"),
            );
        } else {
            fail(
                &mut info,
                AgentStatus::NotInstalled,
                "binary_not_found",
                "the claude command was not found".to_string(),
                Some(INSTALL_HINT),
            );
        }
        return report(info, Some(resolution), None, None);
    }
    info.path = resolution.path().map(|p| p.to_string_lossy().into_owned());

    // 2. 版本
    let version = resolution.version_output().and_then(parse_semver);
    info.version = version
        .as_ref()
        .map(|v| v.to_string())
        .or_else(|| resolution.version_output().map(|s| s.lines().next().unwrap_or("").to_string()));
    if let Some(v) = &version {
        if !version_at_least(v, MIN_CLI_VERSION) {
            fail(
                &mut info,
                AgentStatus::UnsupportedVersion,
                "version_too_old",
                format!("Claude Code {v} is older than the minimum supported {MIN_CLI_VERSION}"),
                Some(UPGRADE_HINT),
            );
            return report(info, Some(resolution), version, None);
        }
    } else {
        tracing::warn!(output = ?resolution.version_output(), "claude: could not parse a version, skipping the minimum-version check");
    }

    // 3. 认证
    let auth_budget = budget.cap(AUTH_TIMEOUT);
    if auth_budget.is_zero() {
        fail(
            &mut info,
            AgentStatus::Error,
            "probe_timeout",
            "probe timed out; unfinished steps: auth, models".to_string(),
            None,
        );
        return report(info, Some(resolution), version, None);
    }
    let auth = auth_status(&resolution, &env, &ctx.scratch_dir, auth_budget).await;

    // 4. 模型：完整探测问 CLI（`initialize`），cheap 探测沿用上一次问到的；都没有就用内置表
    let remembered_memo =
        memo.lock().expect("models memo lock").clone().filter(|m| m.path == info.path && m.version == info.version);
    let remembered = remembered_memo.as_ref().map(|m| m.models.clone());
    let remembered_commands = remembered_memo.map(|m| m.commands).unwrap_or_default();
    let (cli_models, cli_commands, models_note) = if ctx.cheap {
        let note = if remembered.is_some() {
            "from the last initialize (cheap probe)"
        } else {
            "built-in table (cheap probe)"
        };
        (remembered, remembered_commands, note.to_string())
    } else if budget.remaining().is_zero() {
        (remembered, remembered_commands, "initialize skipped: the probe ran out of time".to_string())
    } else {
        let program = resolution.path().expect("chosen candidate");
        let step = budget.cap(MODELS_TIMEOUT);
        let listed =
            query_cli_models(program, &resolution.prefix_args, &env, &ctx.scratch_dir, step)
                .await
                .map(|reply| (models::from_cli(&reply.models), commands::from_cli(&reply.commands)))
                .and_then(|(m, c)| {
                    if m.is_empty() {
                        Err("initialize listed no usable models".to_string())
                    } else {
                        Ok((m, c))
                    }
                });
        match listed {
            Ok((m, c)) => {
                *memo.lock().expect("models memo lock") = Some(CliModelsMemo {
                    path: info.path.clone(),
                    version: info.version.clone(),
                    models: m.clone(),
                    commands: c.clone(),
                });
                let note = format!("{} models from initialize", m.len());
                (Some(m), c, note)
            }
            Err(e) => {
                tracing::warn!(error = %e, "claude: could not list models via initialize");
                let fallback =
                    if remembered.is_some() { "kept the last initialize" } else { "using the built-in table" };
                (remembered, remembered_commands, format!("{e}; {fallback}"))
            }
        }
    };
    let settings_json = models::read_user_settings(&env);
    let user = models::user_configured_models(&env, settings_json.as_ref());
    info.models = models::assemble(
        cli_models.unwrap_or_else(|| models::builtin_models(models::BUILTIN, version.as_ref())),
        user,
        &ctx.config.additional_models,
    );
    info.commands = cli_commands;
    info.modes = modes();
    info.options = options(&info.models);
    info.capabilities = capabilities();
    info.capabilities.interject = version.as_ref().is_some_and(|v| version_at_least(v, MIN_INTERJECT_VERSION));
    info.capabilities.task_control = version.as_ref().is_some_and(|v| version_at_least(v, MIN_TASK_CONTROL_VERSION));
    // 镜像运行只启动可执行文件，配置中的命令前缀参数不会传给它。
    info.capabilities.mirrorable =
        crate::common::workspace::mirrorable(&resolution, version.as_ref(), MIN_MIRROR_VERSION);
    info.capabilities.mirror_reviewer = info.capabilities.mirrorable
        && version.as_ref().is_some_and(|v| version_at_least(v, MIN_MIRROR_REVIEWER_VERSION));
    info.capabilities.oneshot = version.as_ref().is_some_and(|v| version_at_least(v, super::oneshot::MIN_VERSION));

    if auth == AuthState::LoggedOut {
        fail(
            &mut info,
            AgentStatus::NotAuthenticated,
            "login_required",
            "Claude Code is not logged in".to_string(),
            Some(LOGIN_HINT),
        );
    }
    let mut out = report(info, Some(resolution), version, Some(auth));
    out.models_note = Some(models_note);
    out
}

/// 探测用的 `claude` 进程的参数：会话的固定参数 + 不拉起 MCP server、不跑 hooks、不写会话记录。
pub fn models_query_args() -> Vec<String> {
    let mut a = process::base_args();
    a.push("--strict-mcp-config".to_string());
    a.push("--no-session-persistence".to_string());
    a.push(format!("--settings={}", json!({ "disableAllHooks": true })));
    a
}

/// `initialize` 的回执里取 `models[]` 和 `commands[]`。不是我们那个请求的回执给 `None`；单项解析不了的模型跳过；
/// 没有 `commands`（老版本 CLI）或不是数组时给空表，不影响模型这条路。
pub fn parse_initialize_response(line: &str) -> Option<Result<InitializeReply, String>> {
    let v: Value = serde_json::from_str(line).ok()?;
    if v.get("type").and_then(Value::as_str) != Some("control_response") {
        return None;
    }
    let r = v.get("response")?;
    if r.get("request_id").and_then(Value::as_str) != Some(MODELS_REQUEST_ID) {
        return None;
    }
    if r.get("subtype").and_then(Value::as_str) == Some("error") {
        let why = r.get("error").and_then(Value::as_str).unwrap_or("unknown error");
        return Some(Err(format!("initialize failed: {why}")));
    }
    let Some(rows) = r.pointer("/response/models").and_then(Value::as_array) else {
        return Some(Err("the initialize response has no models list".to_string()));
    };
    let models = rows.iter().filter_map(|m| serde_json::from_value(m.clone()).ok()).collect();
    let commands = r.pointer("/response/commands").and_then(Value::as_array).cloned().unwrap_or_default();
    Some(Ok(InitializeReply { models, commands }))
}

/// 起一个 `claude` 进程，发 `initialize`，取回模型清单和斜杠命令，然后关掉进程。整个过程不超过 `timeout`（加上关进程的几秒）。
pub async fn query_cli_models(
    program: &Path,
    prefix_args: &[String],
    env: &HashMap<String, String>,
    cwd: &Path,
    timeout: Duration,
) -> Result<InitializeReply, String> {
    let request = json!({
        "type": "control_request",
        "request_id": MODELS_REQUEST_ID,
        "request": { "subtype": "initialize" },
    });
    let query = ControlQuery { what: "initialize", requests: &[request], parse: parse_initialize_response };
    control_query(program, prefix_args, env, cwd, timeout, query).await
}

/// 一次不开会话的询问：依次发 `requests`，等到 `parse` 认出要的那条回执。
pub(super) struct ControlQuery<'a, T> {
    /// 错误文字里说的是在等什么。
    pub what: &'static str,
    pub requests: &'a [Value],
    pub parse: fn(&str) -> Option<Result<T, String>>,
}

/// 用 [`models_query_args`] 起一个 `claude` 进程问一件事，然后关掉它。整个过程不超过 `timeout`（加上关进程的几秒）。
pub(super) async fn control_query<T>(
    program: &Path,
    prefix_args: &[String],
    env: &HashMap<String, String>,
    cwd: &Path,
    timeout: Duration,
    query: ControlQuery<'_, T>,
) -> Result<T, String> {
    let ControlQuery { what, requests, parse } = query;
    let mut args = prefix_args.to_vec();
    args.extend(models_query_args());
    let spec = SpawnSpec {
        program: program.to_path_buf(),
        args,
        cwd: if cwd.is_dir() { cwd.to_path_buf() } else { neutral_cwd() },
        env: env.clone(),
        max_line_bytes: DEFAULT_MAX_LINE_BYTES,
    };
    let (child, mut lines) =
        JsonlChild::spawn(&spec).map_err(|e| format!("failed to start {}: {e}", program.display()))?;
    let result = if requests.iter().all(|r| child.send_json(r)) {
        let wait = async {
            while let Some(line) = lines.recv().await {
                if let Some(r) = parse(&line) {
                    return r;
                }
            }
            let tail = child.stderr_tail();
            Err(format!("claude exited before answering {what}: {}", tail.trim()))
        };
        match tokio::time::timeout(timeout, wait).await {
            Ok(r) => r,
            Err(_) => Err(format!("{what} did not answer within {}s", timeout.as_secs())),
        }
    } else {
        Err("could not write to the stdin of claude".to_string())
    };
    child
        .shutdown(ShutdownTimings { after_stdin_close: Duration::from_millis(300), grace: Duration::from_secs(2) })
        .await;
    result
}

/// § 5.5 的诊断：命令来源、daemon 的 PATH / shell、`which -a`、`type -a`、各候选的探活结果、解析路径、版本、认证、模型数、状态。
pub async fn diagnose_fields(ctx: &ProbeContext) -> Vec<DiagnosticField> {
    let report = run_probe(ctx, true, &CliModelsMemoCell::default()).await;
    let env = effective_env(ctx);
    let name = ctx
        .config
        .command
        .as_deref()
        .and_then(|c| crate::common::parse_command(c).ok())
        .filter(|c| !c.is_path())
        .map(|c| c.program)
        .unwrap_or_else(|| DEFAULT_COMMAND.to_string());

    let mut f = vec![field("adapter", ID), field("enabled", ctx.config.enabled.to_string())];
    f.push(field(
        "command",
        match ctx.config.command.as_deref().filter(|s| !s.trim().is_empty()) {
            Some(c) => format!("{c} (from config)"),
            None => format!("{DEFAULT_COMMAND} (default)"),
        },
    ));
    f.push(field(
        "resolved from",
        report
            .resolution
            .as_ref()
            .and_then(|r| r.chosen())
            .map(|c| c.origin.as_str().to_string())
            .unwrap_or_else(|| "(not found)".to_string()),
    ));
    f.push(field("daemon PATH", env.get("PATH").cloned().unwrap_or_else(|| "(unset)".to_string())));
    f.push(field("daemon shell", env.get("SHELL").cloned().unwrap_or_else(|| "(unset)".to_string())));
    let which = env.get("PATH").map(|p| which_all(&name, p, &ctx.scratch_dir)).unwrap_or_default();
    f.push(field(
        &format!("which -a {name}"),
        if which.is_empty() {
            "(none)".to_string()
        } else {
            which.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join("\n")
        },
    ));
    f.push(field(&format!("$SHELL -lc 'type -a {name}'"), shell_type_a(&env, &name, &ctx.scratch_dir).await));
    if let Some(res) = &report.resolution {
        f.push(field("candidates", candidate_lines(res)));
    }
    f.push(field("resolved path", report.info.path.clone().unwrap_or_else(|| "(none)".to_string())));
    f.push(field("version", report.info.version.clone().unwrap_or_else(|| "(unknown)".to_string())));
    f.push(field("auth", report.auth.as_ref().map(AuthState::describe).unwrap_or_else(|| "(not checked)".to_string())));
    f.push(field("models", report.info.models.len().to_string()));
    if let Some(n) = &report.models_note {
        f.push(field("models source", n.clone()));
    }
    let status =
        serde_json::to_value(report.info.status).ok().and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default();
    f.push(field("status", status));
    if let Some(issue) = &report.info.issue {
        let mut s = format!("{}: {}", issue.code, issue.message);
        if let Some(h) = &issue.hint {
            s.push_str(&format!("\nhint: {h}"));
        }
        f.push(field("issue", s));
    }
    f
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_system_prompt_is_handed_to_the_agent() {
        // `--append-system-prompt`：决策档案的规则靠它注入（docs/spec/daemon.md § 23.5）
        assert!(super::capabilities().system_prompt);
    }

    use super::*;

    fn model(id: &str) -> ModelInfo {
        ModelInfo {
            id: id.to_string(),
            label: id.to_uppercase(),
            description: Some(format!("about {id}")),
            default: false,
            thinking: None,
            tags: vec![],
        }
    }

    #[test]
    fn no_push_is_a_boolean_option_that_defaults_to_off() {
        let opts = options(&[]);
        let o = opts.iter().find(|o| o.id == OPTION_NO_PUSH).expect("no_push option");
        assert_eq!((o.id.as_str(), o.kind, o.default.clone()), ("no_push", ConfigOptionKind::Bool, json!(false)));
        assert!(o.choices.is_empty());
    }

    #[test]
    fn chrome_is_a_boolean_option_that_defaults_to_off() {
        let opts = options(&[]);
        let o = opts.iter().find(|o| o.id == OPTION_CHROME).expect("chrome option");
        assert_eq!((o.id.as_str(), o.kind, o.default.clone()), ("chrome", ConfigOptionKind::Bool, json!(false)));
        assert!(o.choices.is_empty());
    }

    #[test]
    fn advisor_option_lists_off_then_the_models_in_order() {
        let opts = options(&[model("sonnet"), model("opus")]);
        let o = opts.iter().find(|o| o.id == OPTION_ADVISOR_MODEL).expect("advisor option");
        assert_eq!(o.kind, ConfigOptionKind::Text);
        assert_eq!(o.default, json!("off"));
        let ids: Vec<&str> = o.choices.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(ids, ["off", "sonnet", "opus"]);
        assert_eq!(o.choices[2].label, "OPUS");
        assert_eq!(o.choices[2].description.as_deref(), Some("about opus"));
        assert!(o.choices.iter().any(|c| c.id == o.default.as_str().unwrap()));
    }

    /// `commands` 不是数组、或者里面有不是对象的项：模型照常，命令表只留能用的项，不报错。
    #[test]
    fn a_malformed_commands_field_never_breaks_the_initialize_reply() {
        let line = |commands: Value| {
            json!({
                "type": "control_response",
                "response": { "subtype": "success", "request_id": MODELS_REQUEST_ID,
                    "response": { "models": [{ "value": "default", "displayName": "Default" }], "commands": commands } }
            })
            .to_string()
        };
        for bad in [json!("oops"), json!({ "name": "goal" }), json!(null), json!(7)] {
            let reply = parse_initialize_response(&line(bad.clone())).unwrap().unwrap();
            assert_eq!(reply.models.len(), 1, "{bad}");
            assert!(reply.commands.is_empty(), "{bad}");
        }
        let reply = parse_initialize_response(&line(json!(["goal", 3, null, { "name": "goal" }, { "name": 5 }])))
            .unwrap()
            .unwrap();
        assert_eq!(reply.models.len(), 1);
        let names: Vec<String> = commands::from_cli(&reply.commands).into_iter().map(|c| c.name).collect();
        assert_eq!(names, ["goal"]);
    }
}
