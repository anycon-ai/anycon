//! 拉起 `claude` 的参数与环境（docs/spec/daemon.md § 6.3 / § 7.4）。
//!
//! 固定部分：`claude -p --output-format stream-json --input-format stream-json --verbose --include-partial-messages
//! --permission-prompt-tool stdio`。**`--permission-prompt-tool stdio` 必须带**：不带的话 CLI（2.1.x）在需要确认时直接
//! 自动拒绝（`permission_denied`），根本不会发 `can_use_tool` 控制请求。
//!
//! 可变部分来自会话设置，且总是显式传：模型 / 思考 / 权限模式缺省时取配置里的默认值，再取 `AgentInfo` 里标 default 的，
//! 这样 UI 上显示的「当前值」就是 CLI 实际用的值，不会悄悄继承用户 `~/.claude/settings.json` 里更宽松的设置。
//!
//! **argv 安全**：每个带值的选项都写成单个 argv 元素 `--flag=value`，所以无论值长什么样（以 `-` 开头、含空格…）
//! 都不可能被 CLI 解析成另一个选项。值本身也在 [`LaunchOptions::resolve`] / [`validate_settings_values`] 里校验：
//! 模型 / 思考 / 会话 id 限字符集和长度，`--append-system-prompt` 限长且不含控制字符，预算必须是有限正数。
//! 唯一例外是 `--advisor` 的值：没有人校验它（它是带 `choices` 的 text 选项，daemon 只检查是字符串（最长 4096 字节），adapter 只检查类型）。
//! 它作为 argv 是安全的，因为它是单个元素 `--advisor=<值>`；CLI 不接受的值会让 CLI 启动时自己报错退出。
//! 校验同时挂在 `Adapter::validate_settings` 上，daemon 在 `session.create` / `set_settings` 时就能拒绝。

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;

use anycon_agent_api::{AdapterConfig, AdapterError, Result, ResumeHandle};
use anycon_protocol::{AgentInfo, SessionSettings};
use serde_json::{json, Value};

use super::models::LEVELS_5X;
use super::probe::{self, DEFAULT_COMMAND};

pub const MODE_BYPASS: &str = "bypassPermissions";
/// 关思考：不传 `--effort`，改用环境变量。
pub const THINKING_OFF: &str = "off";

/// `launch_args` 里 adapter 私有的标记：CLI 是否为这个会话 id 发过 `system/init`。缺省（旧数据）按 `true` 处理。
pub const MARKER_CONVERSATION_STARTED: &str = "conversation_started";
/// CLI 2.1.341 起，对话是在另一个登录账号下开始的，不带这个参数就不肯在 `-p` 下续接。只在用户确认过的那一次拉起时带
/// （`SpawnRequest::allow_account_switch`）：续接会把整段对话（包括读过的文件）交给现在的账号。
pub(crate) const ALLOW_ACCOUNT_SWITCH: &str = "--allow-account-switch";
/// 上面这种拒绝的 `Event::Error.code`。
pub(crate) const ACCOUNT_SWITCH_REQUIRED: &str = "account_switch_required";
pub(crate) const CHECKPOINT_ENV: &str = "CLAUDE_CODE_ENABLE_SDK_FILE_CHECKPOINTING";
pub(crate) const CHECKPOINT_FROM_START: &str = "file_checkpointing_from_start";
pub(crate) const REWIND_PENDING: &str = "rewind_pending";
pub(crate) const REWIND_EMPTY: &str = "rewind_to_empty";
pub(crate) const FORK_MESSAGE: &str = "fork_message_uuid";

/// 分叉边界（`Adapter::fork_boundary`）：句柄当 `fork_from` 时用 `--resume-session-at` 指向的 assistant 消息 UUID。
/// 回到空对话之前（`rewind_to_empty`）的句柄分叉出的是全新对话，没有边界。
pub(super) fn fork_boundary(resume: &ResumeHandle) -> Option<Value> {
    if resume.launch_args[REWIND_EMPTY] == true {
        return None;
    }
    resume.launch_args[FORK_MESSAGE].as_str().filter(|id| !id.is_empty()).map(|id| Value::String(id.to_owned()))
}

pub(super) fn checkpoint_option<'a>(settings: &'a SessionSettings, config: &'a AdapterConfig) -> Option<&'a Value> {
    let key = probe::OPTION_FILE_CHECKPOINTS;
    settings.options.get(key).or_else(|| config.default_options.get(key))
}

/// 每个 `claude` 进程固定带的参数（带值的选项一律 `--flag=value`）。
pub fn base_args() -> Vec<String> {
    [
        "-p",
        "--output-format=stream-json",
        "--input-format=stream-json",
        "--verbose",
        "--include-partial-messages",
        "--permission-prompt-tool=stdio",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect()
}

/// 模型 id 最长。放得下 Bedrock 的 inference profile ARN。
pub const MAX_MODEL_LEN: usize = 200;
/// 思考等级（`--effort`）最长。
pub const MAX_EFFORT_LEN: usize = 32;
/// 会话 id（`--session-id` / `--resume`）最长。
pub const MAX_SESSION_ID_LEN: usize = 128;
/// `--append-system-prompt` 的值最大字节数（单个 argv 元素的上限是 128 KiB，留足余量）。
pub const MAX_SYSTEM_PROMPT_APPEND_BYTES: usize = 32 * 1024;

/// 首字符必须是字母或数字（所以不会以 `-` 开头），其余字符是字母 / 数字 / `extra` 里的符号。
fn token_ok(s: &str, max_len: usize, extra: &str) -> bool {
    !s.is_empty()
        && s.len() <= max_len
        && s.chars().next().is_some_and(|c| c.is_ascii_alphanumeric())
        && s.chars().all(|c| c.is_ascii_alphanumeric() || extra.contains(c))
}

fn bad_value(field: &str, what: &str) -> AdapterError {
    AdapterError::InvalidSettings { field: field.to_string(), reason: what.to_string() }
}

/// 模型 id：字母数字开头，之后允许 `. _ : / @ [ ] + -`（别名、`name[1m]`、Bedrock ARN、Vertex `name@date` 都在内）。
pub fn check_model(model: &str) -> Result<()> {
    if token_ok(model, MAX_MODEL_LEN, "._:/@[]+-") {
        Ok(())
    } else {
        Err(bad_value(
            "model",
            &format!(
                "model ids must start with a letter or digit, use only letters, digits and . _ : / @ [ ] + -, and be at most {MAX_MODEL_LEN} characters"
            ),
        ))
    }
}

/// 思考等级：字母数字开头，之后允许 `_ -`，最长 [`MAX_EFFORT_LEN`]。
pub fn check_effort(thinking: &str) -> Result<()> {
    if token_ok(thinking, MAX_EFFORT_LEN, "_-") {
        Ok(())
    } else {
        Err(bad_value("thinking", "invalid thinking level"))
    }
}

/// 会话 id：字母数字开头，之后允许 `_ -`，最长 [`MAX_SESSION_ID_LEN`]。
pub fn check_session_id(field: &str, id: &str) -> Result<()> {
    if token_ok(id, MAX_SESSION_ID_LEN, "_-") {
        Ok(())
    } else {
        Err(bad_value(field, "invalid agent session id"))
    }
}

/// `system_prompt_append`：最多 [`MAX_SYSTEM_PROMPT_APPEND_BYTES`] 字节，不含 NUL 等控制字符（换行 / 制表符可以）。
pub fn check_system_prompt_append(text: &str) -> Result<()> {
    if text.len() > MAX_SYSTEM_PROMPT_APPEND_BYTES {
        return Err(bad_value(
            "system_prompt_append",
            &format!("too long ({} bytes; the limit is {MAX_SYSTEM_PROMPT_APPEND_BYTES})", text.len()),
        ));
    }
    if text.chars().any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t')) {
        return Err(bad_value("system_prompt_append", "control characters are not allowed"));
    }
    Ok(())
}

/// 预算：有限的正数（CLI 本身也要求 > 0）。
pub fn check_budget(usd: f64) -> Result<()> {
    if usd.is_finite() && usd > 0.0 {
        Ok(())
    } else {
        Err(bad_value("max_budget_usd", "must be a finite number greater than 0"))
    }
}

/// 只看设置本身的值检查（不需要 `AgentInfo`）。`Adapter::validate_settings` 和 [`LaunchOptions::resolve`] 都会调，
/// 所以 daemon 在 `session.create` / `session.set_settings` 时就能以 `invalid_settings` 拒绝。
pub fn validate_settings_values(settings: &SessionSettings) -> Result<()> {
    if let Some(m) = &settings.model {
        check_model(m)?;
    }
    if let Some(t) = &settings.thinking {
        check_effort(t)?;
    }
    if let Some(s) = &settings.system_prompt_append {
        check_system_prompt_append(s)?;
    }
    if let Some(x) = settings.max_budget_usd {
        check_budget(x)?;
    }
    Ok(())
}

/// 「不 push、不开 PR」打开时写进 `--settings` 的 `permissions.deny`（docs/spec/daemon.md § 22.5）。Claude Code 的规则语法：
/// `Bash(<命令>)` 精确匹配，`Bash(<命令> *)` 匹配带任意参数的同一条命令；复合命令（`a && b`、管道）按子命令逐个匹配。
/// 每条命令各写「不带参数」和「带参数」两种，不依赖 `*` 是否匹配空参数；`git -C <目录> push` 是 agent 常见的写法，也列上。
/// 这是按命令模式匹配的规则，不是边界：绕不开的写法（脚本里再调 `git`、`git -c k=v push`、`gh api` 直接调 REST）它挡不住。
pub const NO_PUSH_DENY_RULES: &[&str] = &[
    "Bash(git push)",
    "Bash(git push *)",
    "Bash(git -C * push)",
    "Bash(git -C * push *)",
    "Bash(gh pr create)",
    "Bash(gh pr create *)",
    "Bash(gh pr new)",
    "Bash(gh pr new *)",
    "Bash(gh pr merge)",
    "Bash(gh pr merge *)",
];

/// 一个 `claude` 进程启动时用的设置（也是 `ResumeHandle.launch_args` 的内容）。
#[derive(Debug, Clone, PartialEq)]
pub struct LaunchOptions {
    pub model: Option<String>,
    /// `off` 或 `--effort` 的取值。
    pub thinking: Option<String>,
    pub mode: String,
    pub system_prompt_append: Option<String>,
    pub max_turns: Option<u32>,
    pub max_budget_usd: Option<f64>,
    pub fast_mode: bool,
    /// `permissions.blockWritesOutsideWorkingDirectories`：Write / Edit / NotebookEdit 在任何权限模式下都不写工作目录以外的路径。
    pub block_outside_writes: bool,
    pub file_checkpoints: bool,
    /// 「不 push、不开 PR」（docs/spec/daemon.md § 22.5）：`permissions.deny` 里拒绝 [`NO_PUSH_DENY_RULES`]。
    pub no_push: bool,
    /// `--chrome`：接上 Claude in Chrome 扩展（无头模式下不带就没有 `claude-in-chrome` 这个 MCP server）。
    pub chrome: bool,
    /// `--advisor` 的值；`None` = 不开。
    pub advisor_model: Option<String>,
    /// 会话设置里的 `env` 覆盖（进程环境本身由 daemon 合并好放在 `SpawnRequest.env`）。
    pub env: BTreeMap<String, String>,
    /// 续接：`--resume <id>`。
    pub resume_id: Option<String>,
    /// 新会话：`--session-id <uuid>`，这样不用等 `system/init` 就知道 agent 会话 id。
    pub session_id: Option<String>,
    /// 这个进程启动时 CLI 是否已经为这个会话 id 发过 `system/init`（= 对话真的建立过）的**初值**，由 `resolve` 决定。
    /// 进程拉起之后翻译器才是它的唯一所有者（`system/init` 是它看到的），这里的值不再更新。不是设置，不进 argv，也不参与
    /// 「要不要重启」的比较；写进 `launch_args.conversation_started`，下次拉起时据此决定 `--resume` 还是新的 `--session-id`。
    pub conversation_started: bool,
}

fn invalid(field: &str, reason: impl Into<String>) -> AdapterError {
    AdapterError::InvalidSettings { field: field.to_string(), reason: reason.into() }
}

impl LaunchOptions {
    /// 拉起（含 resume）时用：`settings` 是 daemon 传来的**完整目标设置**，没给的字段 = 清除，回到配置 /
    /// `AgentInfo` 的默认值（或「没有」），和 [`Self::resolve_desired`] 同一套语义。
    ///
    /// **不把 `resume.launch_args` 当设置读**：它只是上次进程启动时有效设置的快照，每一项（模型 / 思考 / 模式 /
    /// `system_prompt_append` / `max_*` / `fast_mode` / `block_outside_writes` / `no_push` / `chrome` / `advisor_model`）在 `SessionSettings` 里都有对应字段，没有哪一项是只有进程才知道的。
    /// daemon 在没有存活进程时（idle 关闭、daemon 重启、ended）改设置只会改库里的 `settings`，`launch_args` 可能已经过期；
    /// 要是在这里回落到它，用户清掉的系统提示追加 / 预算 / 轮数上限会在 resume 时悄悄复活。
    /// 所以设置一律不取自它；从 `resume` 里取 `agent_session_id`（拼 `--resume=<id>`），没有 `resume` 就生成新的 `--session-id`。
    ///
    /// 唯一的例外是私有标记 `conversation_started`：它不是设置，是只有 adapter 才知道的事实（CLI 有没有为这个会话 id 发过
    /// `system/init`），不会被用户清掉，所以读它是安全的。标记为 `false` = 对话从没建立过（上次进程启动时就死了，比如 CLI
    /// 不认某个启动参数），磁盘上没有这段对话，`--resume` 会失败，改成生成新的 `--session-id`；标记为 `true`、缺省（旧数据）
    /// 或没有 `launch_args` 都照常 `--resume`。
    pub fn resolve(
        settings: &SessionSettings,
        config: &AdapterConfig,
        info: &AgentInfo,
        resume: Option<&ResumeHandle>,
    ) -> Result<Self> {
        // 对话从没建立过（上次进程在 `system/init` 之前就死了）：`--resume` 会报 `No conversation found`，改用新的 `--session-id`
        let never_started =
            resume.is_some_and(|r| r.launch_args.get(MARKER_CONVERSATION_STARTED) == Some(&Value::Bool(false)));
        let (resume_id, session_id) = match resume {
            Some(r) if !never_started => (Some(r.agent_session_id.clone()), None),
            _ => (None, Some(uuid::Uuid::new_v4().to_string())),
        };
        Self::build(settings, config, info, resume_id, session_id, !never_started && resume.is_some())
    }

    /// `AgentHandle::set_settings` 用：`settings` 是**完整的目标设置**（daemon 传的就是合并后的整份设置），
    /// 没给的字段 = 清除，回到配置 / `AgentInfo` 的默认值（或「没有」）。会话 id 沿用 `current` 的。
    pub fn resolve_desired(
        settings: &SessionSettings,
        config: &AdapterConfig,
        info: &AgentInfo,
        current: &LaunchOptions,
    ) -> Result<Self> {
        Self::build(
            settings,
            config,
            info,
            current.resume_id.clone(),
            current.session_id.clone(),
            current.conversation_started,
        )
    }

    fn build(
        settings: &SessionSettings,
        config: &AdapterConfig,
        info: &AgentInfo,
        resume_id: Option<String>,
        session_id: Option<String>,
        conversation_started: bool,
    ) -> Result<Self> {
        validate_settings_values(settings)?;

        let model = settings
            .model
            .clone()
            .or_else(|| config.default_model.clone())
            .or_else(|| info.models.iter().find(|m| m.default).map(|m| m.id.clone()));

        // 思考：显式设置必须合法；推导出来的值不合法就回落到模型默认。
        let model_thinking =
            model.as_ref().and_then(|id| info.models.iter().find(|m| &m.id == id)).and_then(|m| m.thinking.as_ref());
        let allowed = |t: &str| match model_thinking {
            Some(opts) => opts.options.iter().any(|o| o.id == t),
            None => t == THINKING_OFF || LEVELS_5X.contains(&t),
        };
        let thinking = match &settings.thinking {
            Some(t) => {
                if !allowed(t) {
                    return Err(invalid(
                        "thinking",
                        format!("{t} is not supported by {}", model.as_deref().unwrap_or("this model")),
                    ));
                }
                Some(t.clone())
            }
            None => config
                .default_thinking
                .clone()
                .filter(|t| allowed(t))
                .or_else(|| model_thinking.and_then(|o| o.default.clone())),
        };

        let mode = settings
            .mode
            .clone()
            .or_else(|| config.default_mode.clone())
            .or_else(|| info.modes.iter().find(|m| m.default).map(|m| m.id.clone()))
            .unwrap_or_else(|| "default".to_string());
        if !probe::modes().iter().any(|m| m.id == mode) {
            return Err(invalid("mode", format!("unknown mode {mode}")));
        }

        let bool_option = |id: &str| match settings.options.get(id) {
            Some(Value::Bool(b)) => Ok(*b),
            Some(_) => Err(invalid(&format!("options.{id}"), "expected a boolean")),
            None => Ok(false),
        };
        let fast_mode = bool_option("fast_mode")?;
        let block_outside_writes = bool_option(probe::OPTION_BLOCK_OUTSIDE_WRITES)?;
        let file_checkpoints = match checkpoint_option(settings, config) {
            Some(Value::Bool(value)) => *value,
            Some(_) => return Err(invalid("options.file_checkpoints", "expected a boolean")),
            None => true,
        };
        let no_push = bool_option(probe::OPTION_NO_PUSH)?;
        let chrome = bool_option(probe::OPTION_CHROME)?;

        let advisor_model = match settings.options.get(probe::OPTION_ADVISOR_MODEL) {
            None => None,
            Some(Value::String(s)) if s.is_empty() || s == probe::ADVISOR_OFF => None,
            Some(Value::String(s)) => Some(s.clone()),
            Some(_) => return Err(invalid(&format!("options.{}", probe::OPTION_ADVISOR_MODEL), "expected a string")),
        };

        let opts = Self {
            model,
            thinking,
            mode,
            system_prompt_append: settings.system_prompt_append.clone(),
            max_turns: settings.max_turns,
            max_budget_usd: settings.max_budget_usd,
            fast_mode,
            block_outside_writes,
            file_checkpoints,
            no_push,
            chrome,
            advisor_model,
            env: settings.env.clone(),
            resume_id,
            session_id,
            conversation_started,
        };
        opts.validate()?;
        Ok(opts)
    }

    /// 检查要写进 argv 的值（`--advisor` 的值除外，它原样传，见模块文档）。`resolve*` 会调；`ClaudeHandle::start` 在拼 argv 前再调一次，
    /// 所以手工构造的 `LaunchOptions` 也过不了这一关。
    pub fn validate(&self) -> Result<()> {
        if let Some(m) = &self.model {
            check_model(m)?;
        }
        if let Some(t) = &self.thinking {
            check_effort(t)?;
        }
        if !probe::modes().iter().any(|m| m.id == self.mode) {
            return Err(invalid("mode", format!("unknown mode {}", self.mode)));
        }
        if let Some(s) = &self.system_prompt_append {
            check_system_prompt_append(s)?;
        }
        if let Some(x) = self.max_budget_usd {
            check_budget(x)?;
        }
        if let Some(id) = &self.resume_id {
            check_session_id("resume", id)?;
        }
        if let Some(id) = &self.session_id {
            check_session_id("session_id", id)?;
        }
        Ok(())
    }

    /// `bypassPermissions` 需要启动时就带 `--dangerously-skip-permissions`，之后才能在会话里切过去。
    pub fn dangerous(&self) -> bool {
        self.mode == MODE_BYPASS
    }

    /// 可变参数（不含 [`base_args`]）。带值的选项一律是单个 `--flag=value` 元素；除 `--advisor` 的值外，值须已通过 [`Self::validate`]。
    pub fn to_args(&self) -> Vec<String> {
        fn kv(a: &mut Vec<String>, k: &str, v: &str) {
            a.push(format!("{k}={v}"));
        }
        let mut a: Vec<String> = Vec::new();
        self.append_model_args(&mut a);
        if let Some(m) = &self.advisor_model {
            kv(&mut a, "--advisor", m);
        }
        // 关 = 不传（不用 `--no-chrome`：没有这个参数的老 CLI 会因为不认识的选项直接退出）
        if self.chrome {
            a.push("--chrome".to_string());
        }
        kv(&mut a, "--permission-mode", &self.mode);
        if self.dangerous() {
            a.push("--dangerously-skip-permissions".to_string());
        }
        if let Some(s) = &self.system_prompt_append {
            kv(&mut a, "--append-system-prompt", s);
        }
        if let Some(n) = self.max_turns {
            kv(&mut a, "--max-turns", &n.to_string());
        }
        if let Some(x) = self.max_budget_usd {
            kv(&mut a, "--max-budget-usd", &x.to_string());
        }
        // settings.json 的键用一个内联 JSON 传（`--settings` 只取最后一个，所以合在一起）。2.1.316 实测两个键都生效：
        // `initialize` 回 `fast_mode_state: on`；项目外的 Write 在 `can_use_tool` 之前就被拒（`system/permission_denied`）
        let mut extra = serde_json::Map::new();
        if self.fast_mode {
            extra.insert("fastMode".into(), json!(true));
        }
        // `permissions` 只有一个：两个开关各加自己的键
        let mut permissions = serde_json::Map::new();
        if self.block_outside_writes {
            permissions.insert("blockWritesOutsideWorkingDirectories".into(), json!(true));
        }
        if self.no_push {
            permissions.insert("deny".into(), json!(NO_PUSH_DENY_RULES));
        }
        if !permissions.is_empty() {
            extra.insert("permissions".into(), Value::Object(permissions));
        }
        if !extra.is_empty() {
            kv(&mut a, "--settings", &Value::Object(extra).to_string());
        }
        self.append_session_args(&mut a);
        a
    }

    pub(super) fn append_model_args(&self, args: &mut Vec<String>) {
        if let Some(model) = &self.model {
            args.push(format!("--model={model}"));
        }
        if let Some(thinking) = self.thinking.as_ref().filter(|t| t.as_str() != THINKING_OFF) {
            args.push(format!("--effort={thinking}"));
        }
    }

    pub(super) fn append_session_args(&self, args: &mut Vec<String>) {
        if let Some(id) = &self.resume_id {
            args.push(format!("--resume={id}"));
        } else if let Some(id) = &self.session_id {
            args.push(format!("--session-id={id}"));
        }
    }

    /// 写进 `ResumeHandle.launch_args`。
    pub fn to_json(&self) -> Value {
        json!({
            "model": self.model,
            "thinking": self.thinking,
            "mode": self.mode,
            "system_prompt_append": self.system_prompt_append,
            "max_turns": self.max_turns,
            "max_budget_usd": self.max_budget_usd,
            "fast_mode": self.fast_mode,
            "block_outside_writes": self.block_outside_writes,
            "file_checkpoints": self.file_checkpoints,
            "no_push": self.no_push,
            "chrome": self.chrome,
            "advisor_model": self.advisor_model,
            MARKER_CONVERSATION_STARTED: self.conversation_started,
        })
    }

    /// 沿用 daemon 给的环境，启用文件检查点，关思考时再设置 `MAX_THINKING_TOKENS=0`。
    /// 嵌套会话标记由 daemon 在 `env.rs` 清理。
    pub fn child_env(&self, base: &HashMap<String, String>) -> HashMap<String, String> {
        let mut env = base.clone();
        if self.file_checkpoints {
            env.insert(CHECKPOINT_ENV.into(), "1".into());
        } else {
            env.remove(CHECKPOINT_ENV);
        }
        if self.thinking.as_deref() == Some(THINKING_OFF) {
            env.insert("MAX_THINKING_TOKENS".to_string(), "0".to_string());
        }
        env
    }
}

/// 找到要执行的程序 + 固定前置参数（见 [`crate::common::bin::resolve_program`]）。
pub fn resolve_program(
    config: &AdapterConfig,
    probed_path: Option<&str>,
    env: &HashMap<String, String>,
) -> Result<(PathBuf, Vec<String>)> {
    crate::common::bin::resolve_program(config, probed_path, env, DEFAULT_COMMAND, probe::INSTALL_HINT)
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;
    use crate::claude_code::models::{assemble, builtin_models, BUILTIN};
    use anycon_protocol::{AgentCapabilities, AgentStatus};

    fn info() -> AgentInfo {
        AgentInfo {
            host: None,
            id: "claude-code".into(),
            label: "Claude Code".into(),
            driver: "claude-stream-json".into(),
            enabled: true,
            status: AgentStatus::Ready,
            version: Some("2.1.293".into()),
            path: None,
            issue: None,
            models: assemble(builtin_models(BUILTIN, None), vec![], &[]),
            commands: Vec::new(),
            allow_custom_model: true,
            modes: probe::modes(),
            options: probe::options(&[]),
            capabilities: AgentCapabilities::default(),
            probed_at_ms: 0,
        }
    }

    /// `to_json()`，且标成对话已经建立过（真实流程里是 CLI 发过 `system/init` 之后）。
    fn started_args(o: &LaunchOptions) -> Value {
        let mut v = o.to_json();
        v[MARKER_CONVERSATION_STARTED] = json!(true);
        v
    }

    fn resolve(settings: SessionSettings, resume: Option<ResumeHandle>) -> Result<LaunchOptions> {
        LaunchOptions::resolve(&settings, &AdapterConfig::default(), &info(), resume.as_ref())
    }

    #[test]
    fn base_args_are_stable() {
        assert_eq!(
            base_args(),
            [
                "-p",
                "--output-format=stream-json",
                "--input-format=stream-json",
                "--verbose",
                "--include-partial-messages",
                "--permission-prompt-tool=stdio"
            ]
        );
    }

    #[test]
    fn defaults_are_explicit() {
        let o = resolve(SessionSettings::default(), None).unwrap();
        assert_eq!(o.model.as_deref(), Some("claude-opus-5-5"));
        assert_eq!(o.thinking.as_deref(), Some("medium"));
        assert_eq!(o.mode, "default");
        let args = o.to_args();
        assert_eq!(&args[..3], ["--model=claude-opus-5-5", "--effort=medium", "--permission-mode=default"]);
        assert_eq!(args.len(), 4);
        assert!(uuid::Uuid::parse_str(args[3].strip_prefix("--session-id=").unwrap()).is_ok());
        assert!(!o.dangerous());
    }

    #[test]
    fn config_defaults_beat_info_defaults() {
        let cfg = AdapterConfig {
            default_model: Some("claude-haiku-5-5".into()),
            default_thinking: Some("low".into()),
            default_mode: Some("acceptEdits".into()),
            ..Default::default()
        };
        let o = LaunchOptions::resolve(&SessionSettings::default(), &cfg, &info(), None).unwrap();
        assert_eq!(
            (o.model.as_deref(), o.thinking.as_deref(), o.mode.as_str()),
            (Some("claude-haiku-5-5"), Some("low"), "acceptEdits")
        );
    }

    #[test]
    fn launch_args_use_settings_field_names_plus_the_private_marker() {
        let o = resolve(SessionSettings::default(), None).unwrap();
        assert!(!o.conversation_started, "a fresh session has no conversation until the CLI emits system/init");
        let j = o.to_json();
        assert_eq!(j["conversation_started"], false);
        assert!(!o.to_args().iter().any(|a| a.contains("conversation")), "the marker never reaches argv");
    }

    #[test]
    fn resume_follows_the_conversation_started_marker() {
        let handle = |launch_args: Value| ResumeHandle { agent_session_id: "sid-1".into(), launch_args };
        // true：照常 --resume
        let o = resolve(SessionSettings::default(), Some(handle(json!({"conversation_started": true})))).unwrap();
        assert_eq!((o.resume_id.as_deref(), o.session_id.as_deref()), (Some("sid-1"), None));
        assert!(o.conversation_started);
        // 缺省（旧数据）/ 没有 launch_args：同上
        for args in [json!({"model": "m"}), Value::Null] {
            let o = resolve(SessionSettings::default(), Some(handle(args))).unwrap();
            assert_eq!(o.resume_id.as_deref(), Some("sid-1"));
            assert!(o.conversation_started);
        }
        // false：对话从没建立过，不 --resume，换新的 --session-id
        let o = resolve(SessionSettings::default(), Some(handle(json!({"conversation_started": false})))).unwrap();
        assert_eq!(o.resume_id, None);
        let sid = o.session_id.clone().unwrap();
        assert_ne!(sid, "sid-1");
        assert!(!o.conversation_started);
        let args = o.to_args();
        assert!(args.contains(&format!("--session-id={sid}")) && !args.iter().any(|a| a.starts_with("--resume")));
    }

    #[test]
    fn advisor_model_becomes_one_advisor_arg() {
        let with = |v: Option<Value>| SessionSettings {
            options: v.into_iter().map(|v| ("advisor_model".to_string(), v)).collect(),
            ..Default::default()
        };
        let advisor_args = |o: &LaunchOptions| -> Vec<String> {
            o.to_args().into_iter().filter(|a| a.starts_with("--advisor")).collect()
        };
        let o = resolve(with(Some(json!("opus"))), None).unwrap();
        assert_eq!(o.advisor_model.as_deref(), Some("opus"));
        assert_eq!(advisor_args(&o), vec!["--advisor=opus".to_string()]);
        assert_eq!(o.to_json()["advisor_model"], "opus");
        // 关 / 空 / 没给：不带 `--advisor`
        for v in [Some(json!("off")), Some(json!("")), None] {
            let o = resolve(with(v), None).unwrap();
            assert_eq!(o.advisor_model, None);
            assert!(advisor_args(&o).is_empty());
            assert_eq!(o.to_json()["advisor_model"], Value::Null);
        }
        // 不是字符串
        let err = resolve(with(Some(json!(true))), None).unwrap_err();
        assert!(
            matches!(err, AdapterError::InvalidSettings { ref field, .. } if field == "options.advisor_model"),
            "{err:?}"
        );
        // 值不检查（`check_model` 会拒绝的值原样进同一个 argv 元素）
        let o = resolve(with(Some(json!("-x y"))), None).unwrap();
        assert_eq!(advisor_args(&o), vec!["--advisor=-x y".to_string()]);
    }

    #[test]
    fn block_outside_writes_shares_one_settings_json_with_fast_mode() {
        let settings_args = |o: &LaunchOptions| -> Vec<String> {
            o.to_args().into_iter().filter(|a| a.starts_with("--settings=")).collect()
        };
        let with = |pairs: &[(&str, Value)]| SessionSettings {
            options: pairs.iter().map(|(k, v)| (k.to_string(), v.clone())).collect(),
            ..Default::default()
        };
        let o = resolve(with(&[("block_outside_writes", json!(true))]), None).unwrap();
        assert_eq!(
            settings_args(&o),
            vec![r#"--settings={"permissions":{"blockWritesOutsideWorkingDirectories":true}}"#.to_string()]
        );
        assert_eq!(o.to_json()["block_outside_writes"], true);
        // 两个都开：还是一个 `--settings`（CLI 只取最后一个）
        let o = resolve(with(&[("fast_mode", json!(true)), ("block_outside_writes", json!(true))]), None).unwrap();
        let args = settings_args(&o);
        assert_eq!(args.len(), 1);
        let v: Value = serde_json::from_str(args[0].trim_start_matches("--settings=")).unwrap();
        assert_eq!(v, json!({"fastMode": true, "permissions": {"blockWritesOutsideWorkingDirectories": true}}));
        // 都不开：没有 `--settings`
        assert!(settings_args(&resolve(SessionSettings::default(), None).unwrap()).is_empty());
        // 不是布尔
        let err = resolve(with(&[("block_outside_writes", json!("yes"))]), None).unwrap_err();
        assert!(
            matches!(err, AdapterError::InvalidSettings { ref field, .. } if field == "options.block_outside_writes"),
            "{err:?}"
        );
    }

    #[test]
    fn chrome_adds_the_flag_only_when_on() {
        let with = |v: Value| SessionSettings {
            options: [("chrome".to_string(), v)].into_iter().collect(),
            ..Default::default()
        };
        let o = resolve(with(json!(true)), None).unwrap();
        assert!(o.chrome && o.to_args().contains(&"--chrome".to_string()));
        assert_eq!(o.to_json()["chrome"], true);
        // 关（显式 false / 没给）：不传，也不传 `--no-chrome`
        for s in [with(json!(false)), SessionSettings::default()] {
            let o = resolve(s, None).unwrap();
            assert!(!o.chrome && !o.to_args().iter().any(|a| a.contains("chrome")));
            assert_eq!(o.to_json()["chrome"], false);
        }
        // 续接（resume）时同样带上
        let o = resolve(
            with(json!(true)),
            Some(ResumeHandle { agent_session_id: "abc-123".into(), launch_args: Value::Null }),
        )
        .unwrap();
        assert!(o.to_args().contains(&"--chrome".to_string()));
        // 不是布尔
        let err = resolve(with(json!("yes")), None).unwrap_err();
        assert!(matches!(err, AdapterError::InvalidSettings { ref field, .. } if field == "options.chrome"), "{err:?}");
    }

    #[test]
    fn no_push_adds_deny_rules_to_the_single_settings_json() {
        let settings_args = |o: &LaunchOptions| -> Vec<String> {
            o.to_args().into_iter().filter(|a| a.starts_with("--settings=")).collect()
        };
        let with = |pairs: &[(&str, Value)]| SessionSettings {
            options: pairs.iter().map(|(k, v)| (k.to_string(), v.clone())).collect(),
            ..Default::default()
        };
        let deny = json!(NO_PUSH_DENY_RULES);
        // 只开 no_push
        let o = resolve(with(&[("no_push", json!(true))]), None).unwrap();
        let args = settings_args(&o);
        assert_eq!(args.len(), 1);
        let v: Value = serde_json::from_str(args[0].trim_start_matches("--settings=")).unwrap();
        assert_eq!(v, json!({ "permissions": { "deny": deny } }));
        assert_eq!(o.to_json()["no_push"], true);
        // 和另外两个开关合在同一个 `--settings`、同一个 `permissions` 里
        let o = resolve(
            with(&[("fast_mode", json!(true)), ("block_outside_writes", json!(true)), ("no_push", json!(true))]),
            None,
        )
        .unwrap();
        let args = settings_args(&o);
        assert_eq!(args.len(), 1);
        let v: Value = serde_json::from_str(args[0].trim_start_matches("--settings=")).unwrap();
        assert_eq!(
            v,
            json!({ "fastMode": true, "permissions": { "blockWritesOutsideWorkingDirectories": true, "deny": deny } })
        );
        // 关（显式 false / 没给）：没有 deny，也没有多余的 `--settings`
        for opts in [with(&[("no_push", json!(false))]), SessionSettings::default()] {
            let o = resolve(opts, None).unwrap();
            assert!(!o.no_push && settings_args(&o).is_empty());
            assert_eq!(o.to_json()["no_push"], false);
        }
        // 只开 no_push 之外的一个：deny 不出现
        let o = resolve(with(&[("block_outside_writes", json!(true))]), None).unwrap();
        assert!(!settings_args(&o)[0].contains("deny"));
        // 续接（resume）时同样带上
        let o = resolve(
            with(&[("no_push", json!(true))]),
            Some(ResumeHandle { agent_session_id: "abc-123".into(), launch_args: Value::Null }),
        )
        .unwrap();
        assert!(
            settings_args(&o)[0].contains("Bash(git push)") && o.to_args().contains(&"--resume=abc-123".to_string())
        );
        // 不是布尔
        let err = resolve(with(&[("no_push", json!("yes"))]), None).unwrap_err();
        assert!(
            matches!(err, AdapterError::InvalidSettings { ref field, .. } if field == "options.no_push"),
            "{err:?}"
        );
    }

    #[test]
    fn no_push_rules_cover_push_and_pull_request_commands() {
        for needle in ["git push", "gh pr create", "gh pr new", "gh pr merge"] {
            assert!(NO_PUSH_DENY_RULES.iter().any(|r| *r == format!("Bash({needle})")), "bare form of {needle}");
            assert!(
                NO_PUSH_DENY_RULES.iter().any(|r| *r == format!("Bash({needle} *)")),
                "with arguments form of {needle}"
            );
        }
        // 全是 Bash 规则，没有重复
        let mut seen = std::collections::HashSet::new();
        for r in NO_PUSH_DENY_RULES {
            assert!(r.starts_with("Bash(") && r.ends_with(')') && seen.insert(*r), "{r}");
        }
    }

    #[test]
    fn full_settings_to_args() {
        let mut options = serde_json::Map::new();
        options.insert("fast_mode".into(), json!(true));
        let o = resolve(
            SessionSettings {
                model: Some("claude-sonnet-5-5".into()),
                thinking: Some("xhigh".into()),
                mode: Some("plan".into()),
                options,
                system_prompt_append: Some("Be terse.".into()),
                max_turns: Some(7),
                max_budget_usd: Some(1.5),
                ..Default::default()
            },
            Some(ResumeHandle { agent_session_id: "abc-123".into(), launch_args: Value::Null }),
        )
        .unwrap();
        assert_eq!(
            o.to_args(),
            vec![
                "--model=claude-sonnet-5-5",
                "--effort=xhigh",
                "--permission-mode=plan",
                "--append-system-prompt=Be terse.",
                "--max-turns=7",
                "--max-budget-usd=1.5",
                "--settings={\"fastMode\":true}",
                "--resume=abc-123",
            ]
        );
    }

    /// ADR-34 第 9 条：argv 只由设置决定、和 cwd 无关——cwd 是 worktree 时同样不加 `--add-dir`
    /// （不把主仓库 `.git` 放进可写目录）。
    #[test]
    fn argv_never_adds_extra_directories() {
        for mode in ["default", "acceptEdits", "plan", "bypassPermissions"] {
            let o = resolve(SessionSettings { mode: Some(mode.into()), ..Default::default() }, None).unwrap();
            let all: Vec<String> = base_args().into_iter().chain(o.to_args()).collect();
            assert!(!all.iter().any(|a| a.contains("add-dir")), "{mode}: {all:?}");
        }
    }

    #[test]
    fn bypass_mode_adds_dangerous_flag() {
        let o =
            resolve(SessionSettings { mode: Some("bypassPermissions".into()), ..Default::default() }, None).unwrap();
        let a = o.to_args();
        assert!(a.contains(&"--permission-mode=bypassPermissions".to_string()));
        assert!(a.contains(&"--dangerously-skip-permissions".to_string()));
        assert!(o.dangerous());
    }

    #[test]
    fn thinking_off_uses_env_not_flag() {
        let o = resolve(
            SessionSettings {
                model: Some("claude-opus-4-6".into()),
                thinking: Some("off".into()),
                ..Default::default()
            },
            None,
        )
        .unwrap();
        assert!(!o.to_args().iter().any(|a| a.starts_with("--effort")));
        let env = o.child_env(&HashMap::from([("PATH".to_string(), "/bin".to_string())]));
        assert_eq!(env.get("MAX_THINKING_TOKENS").map(String::as_str), Some("0"));
        // 其它情况不设
        let o = resolve(SessionSettings::default(), None).unwrap();
        assert!(!o.child_env(&HashMap::new()).contains_key("MAX_THINKING_TOKENS"));
    }

    #[test]
    fn env_is_passed_through_with_checkpoints_enabled() {
        // 剔除「嵌套会话」标记是 daemon 的事（env.rs，只做一次）；adapter 不再动它们
        let base = HashMap::from([
            ("CLAUDECODE".to_string(), "1".to_string()),
            ("CLAUDE_CODE_ENTRYPOINT".to_string(), "cli".to_string()),
            ("KEEP".to_string(), "me".to_string()),
        ]);
        let env = resolve(SessionSettings::default(), None).unwrap().child_env(&base);
        let mut want = base.clone();
        want.insert(CHECKPOINT_ENV.into(), "1".into());
        assert_eq!(env, want);
        // 关思考时再追加 MAX_THINKING_TOKENS
        let off = resolve(
            SessionSettings {
                model: Some("claude-opus-4-6".into()),
                thinking: Some("off".into()),
                ..Default::default()
            },
            None,
        )
        .unwrap()
        .child_env(&base);
        want.insert("MAX_THINKING_TOKENS".into(), "0".into());
        assert_eq!(off, want);
    }

    #[test]
    fn invalid_settings_rejected() {
        // 5.x 不能关思考
        assert!(matches!(
            resolve(
                SessionSettings {
                    model: Some("claude-opus-5-5".into()),
                    thinking: Some("off".into()),
                    ..Default::default()
                },
                None
            ),
            Err(AdapterError::InvalidSettings { .. })
        ));
        assert!(resolve(SessionSettings { mode: Some("nope".into()), ..Default::default() }, None).is_err());
        let mut options = serde_json::Map::new();
        options.insert("fast_mode".into(), json!("yes"));
        assert!(resolve(SessionSettings { options, ..Default::default() }, None).is_err());
    }

    #[test]
    fn derived_invalid_thinking_falls_back_to_model_default() {
        // 配置默认 xhigh，但所选 4.6 模型没有 xhigh
        let cfg = AdapterConfig { default_thinking: Some("xhigh".into()), ..Default::default() };
        let o = LaunchOptions::resolve(
            &SessionSettings { model: Some("claude-opus-4-6".into()), ..Default::default() },
            &cfg,
            &info(),
            None,
        )
        .unwrap();
        assert_eq!(o.thinking.as_deref(), Some("medium"));
    }

    #[test]
    fn custom_model_without_thinking_options_passes_effort_only_if_asked() {
        let o = resolve(SessionSettings { model: Some("my-proxy-model".into()), ..Default::default() }, None).unwrap();
        assert_eq!(o.thinking, None);
        assert!(!o.to_args().iter().any(|a| a.starts_with("--effort")));
        let o = resolve(
            SessionSettings {
                model: Some("my-proxy-model".into()),
                thinking: Some("high".into()),
                ..Default::default()
            },
            None,
        )
        .unwrap();
        assert!(o.to_args().contains(&"--effort=high".to_string()));
    }

    #[test]
    fn resume_takes_only_the_session_id_from_the_prior_launch_args() {
        let first = resolve(
            SessionSettings {
                model: Some("claude-haiku-5-5".into()),
                thinking: Some("high".into()),
                mode: Some("acceptEdits".into()),
                max_turns: Some(3),
                max_budget_usd: Some(2.0),
                system_prompt_append: Some("hi".into()),
                options: serde_json::Map::from_iter([
                    ("fast_mode".to_string(), json!(true)),
                    ("advisor_model".to_string(), json!("opus")),
                ]),
                ..Default::default()
            },
            None,
        )
        .unwrap();
        assert!(first.to_json()["advisor_model"] == "opus");
        let resume = ResumeHandle { agent_session_id: "sid-1".into(), launch_args: started_args(&first) };
        // daemon 传的是完整目标设置：什么都没给 = 全部清除 / 回到默认，上次的 launch_args 一项也不补回来
        let again = resolve(SessionSettings::default(), Some(resume.clone())).unwrap();
        let fresh = resolve(SessionSettings::default(), None).unwrap();
        assert_eq!(again.model, fresh.model);
        assert_eq!(again.thinking, fresh.thinking);
        assert_eq!(again.mode, "default");
        assert_eq!(again.system_prompt_append, None);
        assert_eq!((again.max_turns, again.max_budget_usd, again.fast_mode), (None, None, false));
        assert_eq!(again.advisor_model, None);
        // 只有会话 id 取自 resume
        assert_eq!(again.resume_id.as_deref(), Some("sid-1"));
        assert_eq!(again.session_id, None);
        let args = again.to_args();
        for flag in ["--append-system-prompt", "--max-turns", "--max-budget-usd", "--settings", "--advisor"] {
            assert!(!args.iter().any(|a| a.starts_with(flag)), "{flag} came back from launch_args: {args:?}");
        }
        assert!(args.contains(&"--resume=sid-1".to_string()));

        // 对照：settings 里带了值就用 settings 的（不是 launch_args 的）
        let changed = resolve(
            SessionSettings {
                thinking: Some("low".into()),
                system_prompt_append: Some("new".into()),
                max_turns: Some(9),
                ..Default::default()
            },
            Some(resume),
        )
        .unwrap();
        assert_eq!(changed.thinking.as_deref(), Some("low"));
        assert_eq!(changed.model, fresh.model, "model comes from the settings / defaults, not from launch_args");
        assert_eq!(changed.system_prompt_append.as_deref(), Some("new"));
        assert_eq!((changed.max_turns, changed.max_budget_usd), (Some(9), None));
    }

    #[test]
    fn program_resolution_order() {
        let tmp = tempfile::tempdir().unwrap();
        let env = HashMap::from([
            ("PATH".to_string(), "/usr/bin:/bin".to_string()),
            ("HOME".to_string(), tmp.path().to_string_lossy().into_owned()),
        ]);
        // 配置里的绝对路径直接用，带前置参数（Windows 上绝对路径要带盘符）
        let abs = if cfg!(windows) { r"C:\opt\x\claude" } else { "/opt/x/claude" };
        let cfg = AdapterConfig { command: Some(format!("{abs} --profile a")), ..Default::default() };
        let (p, pre) = resolve_program(&cfg, Some("/probed"), &env).unwrap();
        assert_eq!((p, pre), (PathBuf::from(abs), vec!["--profile".to_string(), "a".to_string()]));
        // 否则用探测时选中的路径
        let probed = tmp.path().join("claude");
        std::fs::write(&probed, "").unwrap();
        let (p, _) = resolve_program(&AdapterConfig::default(), probed.to_str(), &env).unwrap();
        assert_eq!(p, probed);
        // 都没有 → NotInstalled
        // （已知目录里的 /opt/homebrew/bin、/usr/local/bin 不受临时 HOME 影响，机器上真装在那里时跳过这条断言）
        if !Path::new("/opt/homebrew/bin/claude").exists() && !Path::new("/usr/local/bin/claude").exists() {
            let err = resolve_program(&AdapterConfig::default(), None, &env);
            assert!(matches!(err, Err(AdapterError::NotInstalled(_))));
        }
        // 配置写坏了
        let cfg = AdapterConfig { command: Some("claude 'oops".into()), ..Default::default() };
        assert!(matches!(resolve_program(&cfg, None, &env), Err(AdapterError::Spawn(_))));
    }

    #[test]
    fn relative_paths_never_resolve_against_the_project() {
        let env = HashMap::from([("PATH".to_string(), "/usr/bin:/bin".to_string())]);
        // 配置里的相对路径（会按子进程 cwd = 项目目录解析）：拒绝
        for cmd in ["./claude", "bin/claude --x"] {
            let cfg = AdapterConfig { command: Some(cmd.into()), ..Default::default() };
            assert!(matches!(resolve_program(&cfg, None, &env), Err(AdapterError::Spawn(_))), "{cmd}");
        }
        // 探测记下的路径是相对的：不采用，退回现找（找到的一定是绝对路径）
        if let Ok((p, _)) = resolve_program(&AdapterConfig::default(), Some("claude"), &env) {
            assert!(p.is_absolute(), "{p:?}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn lookup_ignores_relative_path_entries_and_uses_a_neutral_cwd() {
        use std::os::unix::fs::PermissionsExt;
        // 「克隆下来的仓库」：里面有个可执行的 `claude`，PATH 里有 `.` 和 `./node_modules/.bin` 和空项
        let repo = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(repo.path().join("node_modules/.bin")).unwrap();
        for p in [repo.path().join("claude"), repo.path().join("node_modules/.bin/claude")] {
            std::fs::write(&p, "#!/bin/sh\n").unwrap();
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let home = tempfile::tempdir().unwrap();
        let env = HashMap::from([
            ("PATH".to_string(), ".:./node_modules/.bin::/nonexistent".to_string()),
            ("HOME".to_string(), home.path().to_string_lossy().into_owned()),
        ]);
        // 即使进程 cwd / 传入的 cwd 就是这个仓库，也不会把相对项解析过去
        let found = crate::common::bin::collect_candidates("claude", &env, repo.path());
        assert!(
            found.iter().all(|(p, _)| !p.starts_with(repo.path())),
            "a relative PATH entry resolved into the project: {found:?}"
        );
        assert!(crate::common::bin::which_all("claude", ".:./node_modules/.bin:", repo.path()).is_empty());
        // 相对的 HOME 同理：已知目录不会按进程 cwd 解析
        let rel_home =
            HashMap::from([("PATH".to_string(), "/nonexistent".to_string()), ("HOME".to_string(), ".".to_string())]);
        assert!(crate::common::bin::collect_candidates("claude", &rel_home, repo.path())
            .iter()
            .all(|(p, _)| p.is_absolute()));
    }

    #[test]
    fn argv_values_cannot_become_flags() {
        // 以 - 开头 / 含空白或控制字符的模型 id 一律拒绝
        for bad in ["--dangerously-skip-permissions", "-x", " m", "m x", "m\nx", "m\0", "", "é", &"m".repeat(201)] {
            let r = resolve(SessionSettings { model: Some(bad.into()), ..Default::default() }, None);
            assert!(matches!(r, Err(AdapterError::InvalidSettings { ref field, .. }) if field == "model"), "{bad:?}");
        }
        // 正常的写法都在
        for ok in [
            "claude-opus-5-5",
            "opus",
            "sonnet[1m]",
            "claude-opus@20250101",
            "us.anthropic.claude-sonnet-5-5-v1:0",
            "arn:aws:bedrock:us-east-1:123456789012:inference-profile/us.anthropic.claude-x",
            "my-proxy-model",
        ] {
            let o = resolve(SessionSettings { model: Some(ok.into()), ..Default::default() }, None).unwrap();
            assert_eq!(o.to_args()[0], format!("--model={ok}"));
        }
        // 每个带值的选项都是单个 `--flag=value` 元素：值里再有空格 / 以 - 开头的内容也不会拆开
        let o = resolve(
            SessionSettings {
                system_prompt_append: Some("--model evil\n--dangerously-skip-permissions".into()),
                ..Default::default()
            },
            None,
        )
        .unwrap();
        let a = o.to_args();
        assert!(a.contains(&"--append-system-prompt=--model evil\n--dangerously-skip-permissions".to_string()));
        assert!(!a.contains(&"--dangerously-skip-permissions".to_string()));
        assert!(base_args()
            .iter()
            .chain(a.iter())
            .all(|x| !x.starts_with("--") || x.contains('=') || !x.contains(' ')));
        for flag in ["--model", "--effort", "--permission-mode", "--append-system-prompt", "--output-format"] {
            assert!(!base_args().iter().chain(a.iter()).any(|x| x == flag), "{flag} must carry its value inline");
        }
    }

    #[test]
    fn system_prompt_append_is_capped_and_clean() {
        let ok = "x".repeat(MAX_SYSTEM_PROMPT_APPEND_BYTES);
        assert!(resolve(SessionSettings { system_prompt_append: Some(ok), ..Default::default() }, None).is_ok());
        let too_long = "x".repeat(MAX_SYSTEM_PROMPT_APPEND_BYTES + 1);
        assert!(resolve(SessionSettings { system_prompt_append: Some(too_long), ..Default::default() }, None).is_err());
        // 换行 / 制表符可以，NUL 和其它控制字符不行
        assert!(resolve(
            SessionSettings { system_prompt_append: Some("a\n\tb\r\n".into()), ..Default::default() },
            None
        )
        .is_ok());
        for bad in ["a\0b", "a\u{1b}[31m", "a\u{7f}"] {
            let r = resolve(SessionSettings { system_prompt_append: Some(bad.into()), ..Default::default() }, None);
            assert!(
                matches!(r, Err(AdapterError::InvalidSettings { ref field, .. }) if field == "system_prompt_append"),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn budget_must_be_a_finite_positive_number() {
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -1.0, 0.0, -0.0] {
            let r = resolve(SessionSettings { max_budget_usd: Some(bad), ..Default::default() }, None);
            assert!(
                matches!(r, Err(AdapterError::InvalidSettings { ref field, .. }) if field == "max_budget_usd"),
                "{bad}"
            );
        }
        let o = resolve(SessionSettings { max_budget_usd: Some(0.25), ..Default::default() }, None).unwrap();
        assert!(o.to_args().contains(&"--max-budget-usd=0.25".to_string()));
    }

    #[test]
    fn session_ids_are_checked() {
        for bad in ["--resume", "-x", "a b", "a\nb", "", &"a".repeat(129)] {
            let resume = ResumeHandle { agent_session_id: bad.into(), launch_args: Value::Null };
            let r = resolve(SessionSettings::default(), Some(resume));
            assert!(matches!(r, Err(AdapterError::InvalidSettings { ref field, .. }) if field == "resume"), "{bad:?}");
        }
        let resume =
            ResumeHandle { agent_session_id: "0d9d5f1e-6b1c-4a52-9a43-1d6f3a2b7c11".into(), launch_args: Value::Null };
        assert!(resolve(SessionSettings::default(), Some(resume)).is_ok());
        // 落库的 launch_args 不参与解析：里面被篡改的值根本到不了 argv
        let resume = ResumeHandle {
            agent_session_id: "sid-1".into(),
            launch_args: json!({"model": "--dangerously-skip-permissions", "system_prompt_append": "--x"}),
        };
        let o = resolve(SessionSettings::default(), Some(resume)).unwrap();
        assert!(!o.to_args().iter().any(|a| a.contains("dangerously") || a.contains("--x")), "{:?}", o.to_args());
        // 手工构造的选项在拼 argv 前也能被 validate 拦住
        let mut o = resolve(SessionSettings::default(), None).unwrap();
        o.model = Some("-x".into());
        assert!(o.validate().is_err());
    }

    #[test]
    fn thinking_level_is_a_clean_token() {
        let r = resolve(
            SessionSettings {
                model: Some("my-proxy-model".into()),
                thinking: Some("--x".into()),
                ..Default::default()
            },
            None,
        );
        assert!(matches!(r, Err(AdapterError::InvalidSettings { ref field, .. }) if field == "thinking"));
    }

    #[test]
    fn desired_settings_clear_what_is_missing() {
        let full = resolve(
            SessionSettings {
                model: Some("claude-haiku-5-5".into()),
                thinking: Some("high".into()),
                mode: Some("acceptEdits".into()),
                system_prompt_append: Some("hi".into()),
                max_turns: Some(3),
                max_budget_usd: Some(2.0),
                ..Default::default()
            },
            None,
        )
        .unwrap();
        // 什么都不给 = 回到默认 / 清除（不会从 `current` 里补）
        let cleared =
            LaunchOptions::resolve_desired(&SessionSettings::default(), &AdapterConfig::default(), &info(), &full)
                .unwrap();
        assert_eq!(cleared.model.as_deref(), Some("claude-opus-5-5"));
        assert_eq!(cleared.mode, "default");
        assert_eq!(cleared.system_prompt_append, None);
        assert_eq!((cleared.max_turns, cleared.max_budget_usd), (None, None));
        assert!(!cleared.fast_mode);
        // 会话 id 沿用
        assert_eq!(cleared.session_id, full.session_id);
        // resolve（spawn / resume 路径）同一套语义：不会用上次的 launch_args 补，只取会话 id
        let resume = ResumeHandle { agent_session_id: "sid".into(), launch_args: started_args(&full) };
        let respawned = resolve(SessionSettings::default(), Some(resume)).unwrap();
        assert_eq!(respawned.system_prompt_append, None);
        assert_eq!((respawned.max_turns, respawned.max_budget_usd), (None, None));
        assert_eq!(respawned.model, cleared.model);
        assert_eq!(respawned.mode, cleared.mode);
        assert_eq!(respawned.resume_id.as_deref(), Some("sid"));
    }

    #[test]
    fn fork_boundary_is_the_resume_at_message_unless_rewound_to_empty() {
        let handle = |args: Value| ResumeHandle { agent_session_id: "s".into(), launch_args: args };
        assert_eq!(fork_boundary(&handle(json!({ FORK_MESSAGE: "u1" }))), Some(json!("u1")));
        assert_eq!(fork_boundary(&handle(json!({ FORK_MESSAGE: "u1", REWIND_EMPTY: true }))), None);
        assert_eq!(fork_boundary(&handle(json!({ FORK_MESSAGE: "" }))), None);
        assert_eq!(fork_boundary(&handle(json!({}))), None);
        assert_eq!(fork_boundary(&handle(Value::Null)), None);
    }
}
