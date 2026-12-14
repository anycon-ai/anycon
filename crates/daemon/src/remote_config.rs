//! 远程查看 / 修改节点配置：`node.get_config` / `node.set_config`（[ADR-43](../../../docs/decisions.md)，docs/spec/daemon.md § 3）。
//!
//! `config.toml` 是机器主人的最后一道边界，而配对过的客户端可能被盗用，所以远程能碰的只有一张白名单（[`SPECS`]，外加按 agent
//! 展开的 [`AGENT_SPECS`]）：只收热加载的键。白名单之外的键（`agents.<id>.command` / `env`、`workspace.root` / `extra_roots`、
//! `hub.url` / `hub.name`、`enroll.*`……）既不会返回，也不接受。
//!
//! 安全相关的键（`TightenOnly`）往严的方向改不需要确认，往松的方向改（每个键自己的判断，见 [`Loosen`]）要带节点口令作为
//! 主人确认（`NodeSetConfigParams.password`）：口令必须是在节点本机设的（`trusted`），连续输错有独立于接入的退避
//! （[`crate::enroll::Enroll::confirm_owner`]）。校验顺序：先整体校验全部改动（任何 `invalid` / `not_editable` / `env_override`
//! 优先），再确认主人，最后才写盘——任何一步失败都一项不写。
//!
//! 写入、热加载、审计复用本机 CLI 的同一套逻辑：[`crate::config::set_toml_values`]（保留注释和格式、整份配置校验通过才原子替换）
//! → [`crate::config::ConfigStore::reload`] → 审计 `config.changed`。

use std::sync::Arc;
use std::time::Duration;

use anycon_protocol::{
    ConfigChange, ConfigEditable, ConfigItem, ConfigValueKind, ErrorCode, NodeConfigResult, NodeGetConfigParams,
    NodeSetConfigParams, RpcError,
};
use serde_json::{json, Value};

use crate::clients::Caller;
use crate::config::{
    validate_abs_entry, validate_branch_prefix, validate_env_allow_entry, validate_history_retention,
    validate_node_group, Config, ConfigError, ConfigStore, NODE_GROUP_MAX_CHARS, PREVIEW_TTL_MAX, PREVIEW_TTL_MIN,
    START_TIMEOUT_DEFAULT, START_TIMEOUT_MAX, START_TIMEOUT_MIN,
};
use crate::daemon::Ctx;
use crate::util::{parse_duration, parse_size};

const WEEK: Duration = Duration::from_secs(7 * 24 * 3600);
const DAY: Duration = Duration::from_secs(24 * 3600);
const MIB: u64 = 1024 * 1024;
const GIB: u64 = 1024 * MIB;

/// 一个键的取值规则。
#[derive(Debug, Clone, Copy)]
enum Rule {
    Bool,
    /// 闭区间。
    Int {
        min: u64,
        max: u64,
    },
    /// 闭区间；`0` 在 `sessions.idle_timeout` / `permissions.request_timeout` 上表示「不限」，所以下限是 0。
    Duration {
        min: Duration,
        max: Duration,
    },
    Enum(&'static [&'static str]),
    JudgeBackend,
    /// 字符数上限，外加这个键自己的格式规则。
    Text {
        max_chars: u64,
        check: fn(&str) -> Result<(), String>,
    },
    /// 字符串数组：条目数上限、每个条目的字符数上限，外加每个条目自己的格式规则。重复的条目只留第一个。
    List {
        max_items: u64,
        max_chars: u64,
        check: fn(&str) -> Result<(), String>,
    },
}

/// 往哪个方向改算「放宽」（需要主人确认）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Loosen {
    /// 开关：`false` → `true` 是放宽。
    BoolOn,
    /// 列表：条目越多越松（允许的目录、环境变量）：新列表里有旧列表没有的条目就是放宽。
    ListGrows,
    /// 列表：条目越少越松（`dangerous_modes` 标得少，危险模式就少被拦）：旧列表里有新列表没有的条目就是放宽。
    ListShrinks,
    /// 保留期：变短（会删更多历史）是放宽；`forever` 最长。
    RetentionShorter,
    /// 天数（回收站 / scratch 的保留期）：变少（更早永久删除）是放宽；`0`（不自动清理）最长。
    DaysShorter,
}

/// 一个键能不能远程改：任意改，或者收紧自由、放宽要主人确认。
#[derive(Debug, Clone, Copy)]
enum Edit {
    Any,
    Tighten(Loosen),
    /// 远程只能关掉：打开只能在机器上（`config set`），带节点口令也不行。
    LocalOnly,
}

impl Edit {
    fn editable(self) -> ConfigEditable {
        match self {
            Edit::Any => ConfigEditable::Any,
            Edit::Tighten(_) => ConfigEditable::TightenOnly,
            Edit::LocalOnly => ConfigEditable::LocalOnly,
        }
    }
}

/// 天数的长度：`None` = `0`（不自动清理，最长）。读不出数字的旧值按最长算（最保守：任何新值都是缩短）。
fn days_len(v: &Value) -> Option<u64> {
    v.as_u64().filter(|d| *d > 0)
}

/// 保留期的长度：`None` = `forever`（最长）。解析不了的旧值按 `forever` 算（最保守：任何新值都是缩短）。
fn retention_len(v: &Value) -> Option<Duration> {
    match v.as_str() {
        Some("forever") | None => None,
        Some(s) => parse_duration(s).ok(),
    }
}

fn str_items(v: &Value) -> Vec<&str> {
    v.as_array().map(|a| a.iter().filter_map(Value::as_str).collect()).unwrap_or_default()
}

/// 这次改动是不是放宽。
fn is_loosening(how: Loosen, old: &Value, new: &Value) -> bool {
    match how {
        Loosen::BoolOn => old == &json!(false) && new == &json!(true),
        Loosen::ListGrows => {
            let old = str_items(old);
            str_items(new).iter().any(|e| !old.contains(e))
        }
        Loosen::ListShrinks => {
            let new = str_items(new);
            str_items(old).iter().any(|e| !new.contains(e))
        }
        Loosen::RetentionShorter => match (retention_len(old), retention_len(new)) {
            (None, None) => false,
            (None, Some(_)) => true,
            (Some(_), None) => false,
            (Some(o), Some(n)) => n < o,
        },
        Loosen::DaysShorter => match (days_len(old), days_len(new)) {
            (None, None) => false,
            (None, Some(_)) => true,
            (Some(_), None) => false,
            (Some(o), Some(n)) => n < o,
        },
    }
}

/// 白名单的一项。
struct Spec {
    key: &'static str,
    rule: Rule,
    edit: Edit,
}

/// `sessions.max_attachment_bytes`：不低于 1 MiB，不高于一条消息的附件合计上限（[`crate::blobs::MAX_MESSAGE_BYTES`]，固定值）——
/// 再大的单个附件也发不出去。
fn check_attachment_size(s: &str) -> Result<(), String> {
    let n = parse_size(s)?;
    let max = crate::blobs::MAX_MESSAGE_BYTES;
    if !(MIB..=max).contains(&n) {
        return Err(format!("must be between 1MiB and {}MiB", max / MIB));
    }
    Ok(())
}

/// `worktree.include_max_bytes`：1 MiB – 1 GiB。
fn check_include_size(s: &str) -> Result<(), String> {
    let n = parse_size(s)?;
    if !(MIB..=GIB).contains(&n) {
        return Err("must be between 1MiB and 1GiB".into());
    }
    Ok(())
}

/// `sessions.history_retention`：`forever` 或时长（和 `config.toml` 同一条规则），远程再加一个下限：至少 1 天——
/// `0` 之类的值会让下一次清理删掉全部历史。
fn check_history_retention(s: &str) -> Result<(), String> {
    validate_history_retention(s)?;
    if s != "forever" && parse_duration(s)? < DAY {
        return Err("must be at least 1d, or forever".into());
    }
    Ok(())
}

/// `agents.<id>.dangerous_modes` 的一项：模式 id，不含空白和控制字符。
fn check_mode_id(s: &str) -> Result<(), String> {
    if s.is_empty() || s.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(format!("{s:?} is not a mode id"));
    }
    Ok(())
}

/// 可以远程查看 / 修改的键，也是 `node.get_config` 返回的顺序（按配置段分组）。
///
/// 只放热加载的键（`config::is_hot_key`），所以改完不需要重启 daemon。刻意**不**在这里的：`agents.<id>.command` / `env`
/// （等于远程执行任意命令）、`workspace.root` / `extra_roots`（启动时读）、`preview.allow_ports`、`hub.url` / `hub.name`、
/// `enroll.*`（已有专门的 RPC）。
const SPECS: &[Spec] = &[
    Spec {
        key: "hub.group",
        rule: Rule::Text { max_chars: NODE_GROUP_MAX_CHARS, check: validate_node_group },
        edit: Edit::Any,
    },
    Spec {
        key: "workspace.link_roots",
        rule: Rule::List { max_items: 32, max_chars: 1024, check: validate_abs_entry },
        edit: Edit::Tighten(Loosen::ListGrows),
    },
    // 0 = 不自动清理；缩短会让删除更早变成永久的，和 `sessions.history_retention` 同一类危害
    Spec {
        key: "workspace.trash_retention_days",
        rule: Rule::Int { min: 0, max: 3650 },
        edit: Edit::Tighten(Loosen::DaysShorter),
    },
    Spec {
        key: "workspace.scratch_retention_days",
        rule: Rule::Int { min: 0, max: 3650 },
        edit: Edit::Tighten(Loosen::DaysShorter),
    },
    Spec { key: "transport.compression", rule: Rule::Bool, edit: Edit::Any },
    Spec { key: "transport.compress_min_bytes", rule: Rule::Int { min: 256, max: 1048576 }, edit: Edit::Any },
    Spec { key: "sessions.max_concurrent", rule: Rule::Int { min: 1, max: 32 }, edit: Edit::Any },
    Spec { key: "sessions.idle_timeout", rule: Rule::Duration { min: Duration::ZERO, max: WEEK }, edit: Edit::Any },
    Spec {
        key: "sessions.max_attachment_bytes",
        rule: Rule::Text { max_chars: 32, check: check_attachment_size },
        edit: Edit::Any,
    },
    Spec {
        key: "sessions.history_retention",
        rule: Rule::Text { max_chars: 32, check: check_history_retention },
        edit: Edit::Tighten(Loosen::RetentionShorter),
    },
    Spec { key: "permissions.allow_dangerous_modes", rule: Rule::Bool, edit: Edit::Tighten(Loosen::BoolOn) },
    Spec { key: "permissions.allow_session_env", rule: Rule::Bool, edit: Edit::Tighten(Loosen::BoolOn) },
    Spec {
        key: "permissions.session_env_allow",
        rule: Rule::List { max_items: 64, max_chars: 128, check: validate_env_allow_entry },
        edit: Edit::Tighten(Loosen::ListGrows),
    },
    Spec {
        key: "permissions.request_timeout",
        rule: Rule::Duration { min: Duration::ZERO, max: WEEK },
        edit: Edit::Any,
    },
    Spec { key: "worktree.default", rule: Rule::Enum(&["worktree", "local"]), edit: Edit::Any },
    Spec {
        key: "worktree.branch_prefix",
        rule: Rule::Text { max_chars: 40, check: validate_branch_prefix },
        edit: Edit::Any,
    },
    Spec { key: "worktree.auto_archive_on_pr_close", rule: Rule::Bool, edit: Edit::Any },
    Spec { key: "worktree.include_max_files", rule: Rule::Int { min: 1, max: 100_000 }, edit: Edit::Any },
    Spec {
        key: "worktree.include_max_bytes",
        rule: Rule::Text { max_chars: 32, check: check_include_size },
        edit: Edit::Any,
    },
    Spec { key: "preview.enabled", rule: Rule::Bool, edit: Edit::Tighten(Loosen::BoolOn) },
    Spec {
        key: "preview.ticket_ttl",
        rule: Rule::Duration { min: PREVIEW_TTL_MIN, max: PREVIEW_TTL_MAX },
        edit: Edit::Any,
    },
    Spec { key: "rules.inject_manual_sessions", rule: Rule::Bool, edit: Edit::Any },
    Spec { key: "rules.extract_auto", rule: Rule::Bool, edit: Edit::Any },
    Spec { key: "judge.extract", rule: Rule::JudgeBackend, edit: Edit::Any },
    Spec { key: "judge.triage", rule: Rule::JudgeBackend, edit: Edit::Any },
    Spec { key: "judge.advisor", rule: Rule::JudgeBackend, edit: Edit::Any },
    Spec { key: "judge.flow", rule: Rule::JudgeBackend, edit: Edit::Any },
    Spec { key: "twin.enabled", rule: Rule::Bool, edit: Edit::Tighten(Loosen::BoolOn) },
    Spec { key: "twin.accept_links", rule: Rule::Bool, edit: Edit::Tighten(Loosen::BoolOn) },
    Spec { key: "mirror.source", rule: Rule::Bool, edit: Edit::Tighten(Loosen::BoolOn) },
    Spec { key: "mirror.target", rule: Rule::Bool, edit: Edit::Tighten(Loosen::BoolOn) },
    Spec { key: "mirror.checks", rule: Rule::Bool, edit: Edit::LocalOnly },
    Spec { key: "judge.daily_calls", rule: Rule::Int { min: 0, max: 1000 }, edit: Edit::Any },
    Spec { key: "notify.turn_finished", rule: Rule::Enum(&["always", "when_unwatched", "never"]), edit: Edit::Any },
    Spec { key: "notify.session_idle_after", rule: Rule::Duration { min: Duration::ZERO, max: WEEK }, edit: Edit::Any },
    Spec {
        key: "agents.probe_interval",
        rule: Rule::Duration { min: Duration::from_secs(60), max: DAY },
        edit: Edit::Any,
    },
    Spec { key: "log.level", rule: Rule::Enum(&["error", "warn", "info", "debug", "trace"]), edit: Edit::Any },
];

/// 按 agent 展开的白名单项：配置里的每个 agent 一个键，`agents.<id>.<tail>`（ACP agent 是 `agents.acp.<id>.<tail>`），
/// 排在 [`SPECS`] 之后（ADR-64）。只放只有 daemon 自己用、改了不扩大 agent 能做什么的键，或者放宽要主人确认的键；
/// `command` / `env` 等于远程执行任意命令，`default_*`（有 `node.set_agent_defaults`，带危险模式门禁）都不在这里。
struct AgentSpec {
    tail: &'static str,
    rule: Rule,
    edit: Edit,
    /// 当前生效的值：文件里没写时是缺省值，客户端照样看得到。
    current: fn(&Config, &str) -> Value,
}

const AGENT_SPECS: &[AgentSpec] = &[
    AgentSpec {
        tail: "start_timeout",
        rule: Rule::Duration { min: START_TIMEOUT_MIN, max: START_TIMEOUT_MAX },
        edit: Edit::Any,
        current: |cfg, id| match cfg.adapter_config(id).and_then(|c| c.start_timeout.clone()) {
            Some(s) => json!(s),
            None => json!(format!("{}m", START_TIMEOUT_DEFAULT.as_secs() / 60)),
        },
    },
    AgentSpec {
        tail: "enabled",
        rule: Rule::Bool,
        // 重新启用主人停掉的 agent，等于放开远程设备能拉起的可执行文件
        edit: Edit::Tighten(Loosen::BoolOn),
        current: |cfg, id| json!(cfg.adapter_config(id).is_none_or(|c| c.enabled)),
    },
    AgentSpec {
        tail: "dangerous_modes",
        rule: Rule::List { max_items: 32, max_chars: 64, check: check_mode_id },
        edit: Edit::Tighten(Loosen::ListShrinks),
        current: |cfg, id| json!(cfg.adapter_config(id).map(|c| c.dangerous_modes.clone()).unwrap_or_default()),
    },
];

/// 白名单里的全部固定键（测试和文档核对用）；按 agent 展开的见 [`agent_spec_tails`]。
pub fn whitelisted_keys() -> impl Iterator<Item = &'static str> {
    SPECS.iter().map(|s| s.key)
}

/// 按 agent 展开的键的最后一段（`start_timeout`）。
pub fn agent_spec_tails() -> impl Iterator<Item = &'static str> {
    AGENT_SPECS.iter().map(|s| s.tail)
}

/// 一个具体的白名单项：固定键，或某个 agent 的按 agent 键。
struct Resolved {
    key: String,
    rule: Rule,
    edit: Edit,
    current: Value,
}

/// 当前配置下的全部白名单项，按 `node.get_config` 返回的顺序：固定键，然后每个 agent（先内置 / `[agents.<id>]`，再 ACP）的按 agent 键。
fn resolved(cfg: &Config) -> Vec<Resolved> {
    let root = serde_json::to_value(cfg).unwrap_or(Value::Null);
    let fixed = SPECS.iter().map(|spec| Resolved {
        key: spec.key.to_string(),
        rule: spec.rule,
        edit: spec.edit,
        current: lookup(&root, spec.key).cloned().unwrap_or(Value::Null),
    });
    let agents = cfg
        .agents
        .agent
        .keys()
        .map(|id| (format!("agents.{id}"), id))
        .chain(cfg.agents.acp.keys().map(|id| (format!("agents.acp.{id}"), id)));
    let per_agent = agents.flat_map(|(prefix, id)| {
        AGENT_SPECS.iter().map(move |spec| Resolved {
            key: format!("{prefix}.{}", spec.tail),
            rule: spec.rule,
            edit: spec.edit,
            current: (spec.current)(cfg, id),
        })
    });
    fixed.chain(per_agent).collect()
}

/// 这个键是不是被进程环境覆盖：`ANYCON_<段>__<键>`（和加载配置时是同一个判断），`log.level` 还包括接管日志过滤的
/// `ANYCON_LOG` / `RUST_LOG`。
pub fn process_env_overrides(key: &str) -> bool {
    crate::config::env_overrides(key) || (key == "log.level" && crate::logging::env_filter_override())
}

fn lookup<'a>(root: &'a Value, key: &str) -> Option<&'a Value> {
    key.split('.').try_fold(root, |cur, seg| cur.get(seg))
}

fn kind_of(rule: &Rule) -> ConfigValueKind {
    match rule {
        Rule::Bool => ConfigValueKind::Bool,
        Rule::Int { .. } => ConfigValueKind::Int,
        Rule::Duration { .. } => ConfigValueKind::Duration,
        Rule::Enum(_) | Rule::JudgeBackend => ConfigValueKind::Enum,
        Rule::Text { .. } => ConfigValueKind::Text,
        Rule::List { .. } => ConfigValueKind::List,
    }
}

/// 白名单里的每个键，带当前生效值、能不能改、取值约束（包括 `kind = list` 的项）。`env_overridden` 判断一个键是不是被环境变量覆盖。
pub fn items(cfg: &Config, env_overridden: &dyn Fn(&str) -> bool) -> Vec<ConfigItem> {
    resolved(cfg)
        .into_iter()
        .map(|spec| {
            let env_override = env_overridden(&spec.key);
            let (mut options, mut min, mut max) = (Vec::new(), None, None);
            match spec.rule {
                Rule::Bool => {}
                Rule::Int { min: lo, max: hi } => (min, max) = (Some(lo), Some(hi)),
                Rule::Duration { min: lo, max: hi } => {
                    (min, max) = (Some(lo.as_millis() as u64), Some(hi.as_millis() as u64));
                }
                Rule::JudgeBackend => {
                    options = std::iter::once(String::new()).chain(cfg.judge.backends.keys().cloned()).collect()
                }
                Rule::Enum(values) => options = values.iter().map(|v| (*v).to_string()).collect(),
                Rule::Text { max_chars, .. } => max = Some(max_chars),
                Rule::List { max_items, .. } => max = Some(max_items),
            }
            ConfigItem {
                key: spec.key,
                value: spec.current,
                kind: kind_of(&spec.rule),
                editable: if env_override { ConfigEditable::No } else { spec.edit.editable() },
                env_override,
                options,
                min,
                max,
            }
        })
        .collect()
}

/// 旧客户端（请求里没带 `extended: true`）认识的项：不是 `kind = list`，也不是非开关的 `tighten_only`。
/// 旧客户端把 `tighten_only` 一律当成「只能关掉的开关」，非开关的收紧型项（保留期、天数）它没法正确呈现。
fn known_to_old_clients(i: &ConfigItem) -> bool {
    i.kind != ConfigValueKind::List && !(i.editable == ConfigEditable::TightenOnly && i.kind != ConfigValueKind::Bool)
}

/// [`items`]，`extended = false`（旧客户端）时只留旧客户端认识的项（[`known_to_old_clients`]），看到的形状和以前完全一样：
/// `local_only` 对它们按 `tighten_only` 报。
/// 被环境变量覆盖的项 `editable` 是 `no`，按它自己的种类判断，不受影响。
pub fn items_for(cfg: &Config, env_overridden: &dyn Fn(&str) -> bool, extended: bool) -> Vec<ConfigItem> {
    let mut all = items(cfg, env_overridden);
    if !extended {
        for item in &mut all {
            if item.editable == ConfigEditable::LocalOnly {
                item.editable = ConfigEditable::TightenOnly;
            }
        }
        all.retain(known_to_old_clients);
    }
    all
}

/// 校验过、待写入的一项改动。
#[derive(Debug)]
pub struct Planned {
    pub key: String,
    pub old: Value,
    pub new: Value,
    /// 这一项是放宽（需要主人确认）。
    pub loosens: bool,
    toml: toml_edit::Value,
}

pub(crate) fn field_error(code: ErrorCode, key: &str, reason: &str, message: String) -> RpcError {
    let mut e = RpcError::new(code, message);
    if let Some(d) = e.data.as_mut() {
        d.field = Some(key.to_string());
        d.reason = Some(reason.to_string());
    }
    e
}

pub(crate) fn forbidden(key: &str, reason: &str, message: &str) -> RpcError {
    field_error(ErrorCode::Forbidden, key, reason, format!("{key}: {message}"))
}

pub(crate) fn invalid(key: &str, reason: &str, message: String) -> RpcError {
    field_error(ErrorCode::Invalid, key, reason, format!("{key}: {message}"))
}

/// 按规则检查一个新值；通过时返回（规范化后的 JSON 值，要写进 TOML 的值）。出错返回（`data.reason`，英文说明）。
fn check(cfg: &Config, rule: &Rule, value: &Value) -> Result<(Value, toml_edit::Value), (&'static str, String)> {
    match rule {
        Rule::Bool => {
            let b = value.as_bool().ok_or(("type", "expected true or false".to_string()))?;
            Ok((json!(b), toml_edit::Value::from(b)))
        }
        Rule::Int { min, max } => {
            let n = value.as_u64().ok_or(("type", "expected a whole number".to_string()))?;
            if !(*min..=*max).contains(&n) {
                return Err(("range", format!("must be between {min} and {max}")));
            }
            Ok((json!(n), toml_edit::Value::from(n as i64)))
        }
        Rule::Duration { min, max } => {
            let s = value.as_str().ok_or(("type", "expected a duration string such as \"20m\"".to_string()))?.trim();
            if s.len() > 32 {
                return Err(("format", "is too long".to_string()));
            }
            let d = parse_duration(s).map_err(|e| ("format", e))?;
            if d < *min || d > *max {
                return Err(("range", format!("must be between {}ms and {}ms", min.as_millis(), max.as_millis())));
            }
            Ok((json!(s), toml_edit::Value::from(s)))
        }
        Rule::JudgeBackend => {
            let s = value.as_str().ok_or(("type", "expected a string".to_string()))?;
            if !s.is_empty() && !cfg.judge.backends.contains_key(s) {
                return Err(("format", "expected an empty string or a configured backend name".into()));
            }
            Ok((json!(s), toml_edit::Value::from(s)))
        }
        Rule::Enum(values) => {
            let s = value.as_str().ok_or(("type", "expected a string".to_string()))?;
            if !values.contains(&s) {
                return Err(("format", format!("expected one of: {}", values.join(" | "))));
            }
            Ok((json!(s), toml_edit::Value::from(s)))
        }
        Rule::Text { max_chars, check: valid } => {
            let s = value.as_str().ok_or(("type", "expected a string".to_string()))?;
            if s.chars().count() as u64 > *max_chars {
                return Err(("range", format!("at most {max_chars} characters")));
            }
            valid(s).map_err(|e| ("format", e))?;
            Ok((json!(s), toml_edit::Value::from(s)))
        }
        Rule::List { max_items, max_chars, check: valid } => {
            let arr = value.as_array().ok_or(("type", "expected an array of strings".to_string()))?;
            let mut items: Vec<&str> = Vec::with_capacity(arr.len());
            for v in arr {
                let s = v.as_str().ok_or(("type", "expected an array of strings".to_string()))?;
                if s.chars().count() as u64 > *max_chars {
                    return Err(("range", format!("each entry has at most {max_chars} characters")));
                }
                valid(s).map_err(|e| ("format", e))?;
                if !items.contains(&s) {
                    items.push(s);
                }
            }
            if items.len() as u64 > *max_items {
                return Err(("range", format!("at most {max_items} entries")));
            }
            let toml: toml_edit::Array = items.iter().copied().collect();
            Ok((json!(items), toml_edit::Value::Array(toml)))
        }
    }
}

/// 整体校验一次 `node.set_config`，不碰磁盘：任何一项出问题就返回错误（一项都不写）。按请求里的顺序检查，报第一个问题。
/// 返回真正有变化的项（和当前值相同的改动是空操作，不写文件、不进审计），每一项标明是不是放宽（`loosens`）；
/// 主人确认由调用方（[`set`]）在这之后做。
///
/// - 键重复、`changes` 为空、值的类型或取值不对 → `invalid`（`data.field` 是键，`data.reason` 是 `duplicate` / `type` / `range` / `format`）
/// - 键不在白名单（`not_editable`）、被环境变量覆盖（`env_override`）、打开只能在机器上打开的开关（`local_only`）→ `forbidden`
pub fn plan(
    cfg: &Config,
    changes: &[ConfigChange],
    env_overridden: &dyn Fn(&str) -> bool,
) -> Result<Vec<Planned>, RpcError> {
    if changes.is_empty() {
        return Err(RpcError::new(ErrorCode::Invalid, "nothing to change: give at least one change"));
    }
    let specs = resolved(cfg);
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for ch in changes {
        if !seen.insert(ch.key.as_str()) {
            return Err(invalid(&ch.key, "duplicate", "appears more than once".into()));
        }
        let Some(spec) = specs.iter().find(|s| s.key == ch.key) else {
            return Err(forbidden(&ch.key, "not_editable", "this key cannot be changed remotely"));
        };
        let key = spec.key.as_str();
        if env_overridden(key) {
            return Err(forbidden(
                key,
                "env_override",
                "is set by an environment variable, which overrides config.toml",
            ));
        }
        let (new, toml) = check(cfg, &spec.rule, &ch.value).map_err(|(reason, msg)| invalid(key, reason, msg))?;
        // 旧值是当前生效的值（文件里没写的按 agent 键是缺省值）：改成和缺省值一样是空操作
        let old = spec.current.clone();
        if new != old {
            if matches!(spec.edit, Edit::LocalOnly) && new == json!(true) {
                return Err(forbidden(key, "local_only", "can only be turned on on the machine itself"));
            }
            let loosens = matches!(spec.edit, Edit::Tighten(how) if is_loosening(how, &old, &new));
            out.push(Planned { key: key.to_string(), old, new, loosens, toml });
        }
    }
    Ok(out)
}

/// 同一台 daemon 上的 `node.set_config` 一次只处理一个：「读当前值 → 校验 → 主人确认 → 写 → 热加载 → 审计」是一个整体，
/// 并发的两次不会拿着过时的旧值互相覆盖（文件本身另有进程内锁 + `config.toml.lock` 保证每次读-改-写是原子的）。
/// 主人口令的校验另有 `Enroll` 里的 `pw_lock` 串行化（和远程改口令共用），不靠这把锁。
pub(crate) static SET_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// 远程管理类方法（判断后端、预览端口）只给人用：自报是 `mcp` 的本机连接和 Twin 设备一律 `forbidden`。
pub(crate) fn human_only(caller: &Caller) -> Result<(), RpcError> {
    if caller.is_mcp() {
        return Err(RpcError::new(ErrorCode::Forbidden, "this setting must be changed by a person"));
    }
    if caller.is_twin_device() {
        return Err(crate::twin_device::twin_device_forbidden());
    }
    Ok(())
}

/// 重读 `config.toml`。figment 解析是同步的，放进阻塞线程。
pub(crate) async fn reload(config: &Arc<ConfigStore>) -> Result<bool, RpcError> {
    let config = config.clone();
    tokio::task::spawn_blocking(move || config.reload())
        .await
        .map_err(|e| RpcError::new(ErrorCode::Internal, format!("cannot reload the config: {e}")))?
        .map_err(|e| RpcError::new(ErrorCode::Internal, format!("cannot reload the config: {e}")))
}

async fn result(c: &Ctx, cfg: &Config, extended: bool) -> NodeConfigResult {
    NodeConfigResult {
        items: items_for(cfg, &process_env_overrides, extended),
        owner_confirm: c.enroll.owner_status().await.ok(),
    }
}

/// `node.get_config`。`extended` 为假时只返回旧客户端认识的项（见 [`items_for`]）。
pub async fn get(c: &Ctx, p: NodeGetConfigParams) -> NodeConfigResult {
    result(c, &c.config.get(), p.extended).await
}

/// `node.set_config`：校验全部改动 → 有放宽的改动就确认主人 → 写 `config.toml` → 热加载 → 审计 → 返回新的配置项列表。
pub async fn set(c: &Ctx, caller: &Caller, p: NodeSetConfigParams) -> Result<NodeConfigResult, RpcError> {
    let _one_at_a_time = SET_LOCK.lock().await;
    // 先让内存里的配置和磁盘一致：`anycon config set` 可能刚改过文件，热加载轮询还没到。旧值、「是不是放宽」的判断都以此为准
    reload(&c.config).await?;
    let cfg = c.config.get();
    let planned = plan(&cfg, &p.changes, &process_env_overrides)?;
    if planned.is_empty() {
        return Ok(result(c, &cfg, p.extended).await);
    }
    let loosened: Vec<String> = planned.iter().filter(|x| x.loosens).map(|x| x.key.clone()).collect();
    if !loosened.is_empty() {
        c.enroll.confirm_owner(caller, p.password.as_deref(), &loosened).await?;
    }
    let edits = planned.iter().map(|x| (x.key.clone(), x.toml.clone())).collect();
    crate::config::set_toml_values_blocking(&c.paths, edits).await.map_err(|e| match e {
        // 整份配置的校验没过：上面逐项校验的规则比 `Config::validate` 窄，走到这里说明有遗漏，按参数不合法回
        ConfigError::Invalid(m) | ConfigError::Parse(m) => RpcError::new(ErrorCode::Invalid, m),
        ConfigError::Io(e) => RpcError::new(ErrorCode::Internal, format!("cannot write config.toml: {e}")),
    })?;
    // 和 `anycon config set`、`node.set_enroll_enabled` 同一条热加载路径：重读文件，订阅者（日志级别、预览、agent 列表……）各自生效
    reload(&c.config).await?;
    for x in &planned {
        let mut detail = json!({ "old": x.old, "new": x.new });
        if x.loosens {
            detail["owner_confirmed"] = json!(true);
        }
        c.audit.record(caller, "config.changed", Some(&x.key), detail).await;
    }
    // 只记键名，不记值
    tracing::info!(keys = ?planned.iter().map(|x| x.key.as_str()).collect::<Vec<_>>(), device = %caller.device_id, "config changed by a client");
    if !loosened.is_empty() {
        c.enroll.announce_owner_change(caller).await;
    }
    Ok(result(c, &c.config.get(), p.extended).await)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn no_env(_: &str) -> bool {
        false
    }

    fn ch(key: &str, value: Value) -> ConfigChange {
        ConfigChange { key: key.into(), value }
    }

    fn err_of(r: Result<Vec<Planned>, RpcError>) -> (ErrorCode, Option<String>, Option<String>) {
        let e = r.expect_err("expected an error");
        let d = e.data.expect("error data");
        (d.code, d.field, d.reason)
    }

    #[test]
    fn remote_config_lists_and_edits_mirror_but_direct_uses_its_own_rpc() {
        let cfg = Config::default();
        let visible = items(&cfg, &no_env);
        for key in ["mirror.source", "mirror.target"] {
            assert!(visible.iter().any(|item| item.key == key));
            assert!(plan(&cfg, &[ch(key, json!(false))], &no_env).is_ok());
        }
        assert!(visible.iter().all(|item| item.key != "direct.enabled"));
        let (code, field, reason) = err_of(plan(&cfg, &[ch("direct.enabled", json!(true))], &no_env));
        assert_eq!(code, ErrorCode::Forbidden);
        assert_eq!(field.as_deref(), Some("direct.enabled"));
        assert_eq!(reason.as_deref(), Some("not_editable"));
    }

    #[test]
    fn remote_checks_can_only_be_turned_off_remotely() {
        let mut cfg = Config::default();
        assert!(!cfg.mirror.checks);
        let item = items(&cfg, &no_env).into_iter().find(|i| i.key == "mirror.checks").unwrap();
        assert_eq!((item.editable, item.kind), (ConfigEditable::LocalOnly, ConfigValueKind::Bool));
        let old = items_for(&cfg, &no_env, false).into_iter().find(|i| i.key == "mirror.checks").unwrap();
        assert_eq!(old.editable, ConfigEditable::TightenOnly);
        assert_eq!(
            err_of(plan(&cfg, &[ch("mirror.checks", json!(true))], &no_env)),
            (ErrorCode::Forbidden, Some("mirror.checks".into()), Some("local_only".into()))
        );
        // 整个请求一起拒绝：同一批里别的改动也不写
        assert!(plan(&cfg, &[ch("mirror.source", json!(false)), ch("mirror.checks", json!(true))], &no_env).is_err());
        assert!(plan(&cfg, &[ch("mirror.checks", json!(false))], &no_env).unwrap().is_empty());
        cfg.mirror.checks = true;
        let planned = plan(&cfg, &[ch("mirror.checks", json!(false))], &no_env).unwrap();
        assert_eq!((planned.len(), planned[0].loosens), (1, false));
        assert!(plan(&cfg, &[ch("mirror.checks", json!(true))], &no_env).unwrap().is_empty());
    }

    #[test]
    fn judge_options_are_sorted_and_backend_details_are_never_editable() {
        let cfg: Config = serde_json::from_value(json!({"judge":{"backends":{
            "z":{"kind":"agent","agent":"fake"},
            "a":{"kind":"api","format":"openai","model":"m","api_key":"SECRET"}
        }}}))
        .unwrap();
        let items = items(&cfg, &no_env);
        for key in ["judge.extract", "judge.triage", "judge.advisor", "judge.flow"] {
            let item = items.iter().find(|i| i.key == key).unwrap();
            assert_eq!(item.kind, ConfigValueKind::Enum);
            assert_eq!(item.options, vec!["", "a", "z"]);
            for name in ["", "a", "z"] {
                assert!(plan(&cfg, &[ch(key, json!(name))], &no_env).is_ok());
            }
            assert_eq!(err_of(plan(&cfg, &[ch(key, json!("missing"))], &no_env)).0, ErrorCode::Invalid);
            assert_eq!(err_of(plan(&cfg, &[ch(key, json!("a"))], &|_| true)).2.as_deref(), Some("env_override"));
        }
        let serialized = serde_json::to_string(&items).unwrap();
        assert!(!serialized.contains("SECRET") && !serialized.contains("judge.backends"));
        for value in [0, 1000] {
            assert!(plan(&cfg, &[ch("judge.daily_calls", json!(value))], &no_env).is_ok());
        }
        for value in [-1, 1001] {
            assert_eq!(err_of(plan(&cfg, &[ch("judge.daily_calls", json!(value))], &no_env)).0, ErrorCode::Invalid);
        }
        assert!(plan(&cfg, &[ch("rules.extract_auto", json!(true))], &no_env).is_ok());
    }

    #[test]
    fn every_whitelisted_key_is_hot_and_exists_in_the_config() {
        let root = serde_json::to_value(Config::default()).unwrap();
        for key in whitelisted_keys() {
            assert!(
                crate::config::is_hot_key(key),
                "{key} is not hot-reloadable, so it cannot be changed without a restart"
            );
            assert!(lookup(&root, key).is_some(), "{key} is not a config key");
        }
        for tail in agent_spec_tails() {
            for key in [format!("agents.claude-code.{tail}"), format!("agents.acp.opencode.{tail}")] {
                assert!(crate::config::is_hot_key(&key), "{key} is not hot-reloadable");
            }
        }
    }

    #[test]
    fn the_whitelist_leaves_out_everything_that_widens_the_attack_surface() {
        let keys: Vec<_> = whitelisted_keys().collect();
        assert!(keys.contains(&"hub.group"));
        for k in &keys {
            // 只有 `workspace.*` 里这三个（目录范围要主人确认，保留天数是清理节奏）；根目录本身启动时才读，不在
            assert!(
                !k.starts_with("workspace.")
                    || matches!(
                        *k,
                        "workspace.link_roots" | "workspace.trash_retention_days" | "workspace.scratch_retention_days"
                    ),
                "{k}"
            );
            for banned in ["agents.env", "enroll"] {
                assert!(!k.starts_with(&format!("{banned}.")) && *k != banned, "{k}");
            }
            // `hub.group` 是显示用的标签，在名单里；`hub.url` / `hub.name` 不在
            assert!(!matches!(*k, "hub.url" | "hub.name"), "{k}");
        }
        // 固定的 agents.* 键只有探测周期
        assert!(keys.iter().filter(|k| k.starts_with("agents.")).eq(["agents.probe_interval"].iter()));
        // 按 agent 的键：命令、环境、默认值（有自己的带门禁的接口）都不在；放宽类的（`dangerous_modes`）要主人确认
        for tail in agent_spec_tails() {
            assert!(
                !matches!(tail, "command" | "env" | "additional_models") && !tail.starts_with("default_"),
                "{tail}"
            );
        }
        for banned in ["workspace.root", "workspace.extra_roots", "preview.allow_ports", "hub.url", "enroll.approval"] {
            assert!(!keys.contains(&banned), "{banned}");
        }
        // 每个放宽类的键都有放宽判断，也只有它们有
        for spec in SPECS {
            assert_eq!(
                matches!(spec.edit, Edit::Tighten(_)),
                matches!(
                    spec.key,
                    "workspace.link_roots"
                        | "workspace.trash_retention_days"
                        | "workspace.scratch_retention_days"
                        | "sessions.history_retention"
                        | "permissions.allow_dangerous_modes"
                        | "permissions.allow_session_env"
                        | "permissions.session_env_allow"
                        | "preview.enabled"
                        | "twin.enabled"
                        | "twin.accept_links"
                        | "mirror.source"
                        | "mirror.target"
                ),
                "{}",
                spec.key
            );
        }
    }

    #[test]
    fn items_report_current_values_constraints_and_editability() {
        let mut cfg = Config::default();
        cfg.sessions.max_concurrent = 5;
        cfg.permissions.allow_dangerous_modes = false;
        let list = items(&cfg, &no_env);
        let agents = cfg.agents.agent.len() + cfg.agents.acp.len();
        assert_eq!(list.len(), SPECS.len() + agents * AGENT_SPECS.len());
        assert_eq!(
            list[..SPECS.len()].iter().map(|i| i.key.as_str()).collect::<Vec<_>>(),
            whitelisted_keys().collect::<Vec<_>>(),
            "fixed keys come first"
        );
        let get = |k: &str| list.iter().find(|i| i.key == k).unwrap();

        let c = get("sessions.max_concurrent");
        assert_eq!(
            (c.value.clone(), c.kind, c.editable, c.env_override),
            (json!(5), ConfigValueKind::Int, ConfigEditable::Any, false)
        );
        assert_eq!((c.min, c.max), (Some(1), Some(32)));

        let t = get("preview.ticket_ttl");
        assert_eq!((t.value.clone(), t.kind), (json!("24h"), ConfigValueKind::Duration));
        assert_eq!((t.min, t.max), (Some(5 * 60_000), Some(7 * 24 * 3_600_000)));

        let n = get("notify.turn_finished");
        assert_eq!(n.kind, ConfigValueKind::Enum);
        assert_eq!(n.options, vec!["always", "when_unwatched", "never"]);

        let d = get("permissions.allow_dangerous_modes");
        assert_eq!((d.value.clone(), d.editable), (json!(false), ConfigEditable::TightenOnly));
        assert_eq!(get("preview.enabled").editable, ConfigEditable::TightenOnly);

        let p = get("worktree.branch_prefix");
        assert_eq!((p.value.clone(), p.kind, p.max), (json!("anycon"), ConfigValueKind::Text, Some(40)));
        assert_eq!(get("sessions.idle_timeout").min, Some(0));
    }

    #[test]
    fn an_environment_override_makes_the_item_read_only() {
        let cfg = Config::default();
        let overridden = |k: &str| k == "sessions.max_concurrent" || k == "preview.enabled";
        let list = items(&cfg, &overridden);
        for i in &list {
            let want = i.key == "sessions.max_concurrent" || i.key == "preview.enabled";
            assert_eq!(i.env_override, want, "{}", i.key);
            if want {
                assert_eq!(i.editable, ConfigEditable::No, "{}", i.key);
            }
        }
        let e = plan(&cfg, &[ch("sessions.max_concurrent", json!(2))], &overridden);
        assert_eq!(
            err_of(e),
            (ErrorCode::Forbidden, Some("sessions.max_concurrent".into()), Some("env_override".into()))
        );
        // 收紧也不行：环境变量盖着，写进文件不生效
        let e = plan(&cfg, &[ch("preview.enabled", json!(false))], &overridden);
        assert_eq!(err_of(e).2.as_deref(), Some("env_override"));
    }

    #[test]
    fn keys_outside_the_whitelist_are_forbidden() {
        let cfg = Config::default();
        for key in [
            "agents.claude-code.command",
            "agents.claude-code.env",
            "agents.claude-code.default_mode",
            "agents.claude-code.additional_models",
            // 不认识的 agent、写错了位置的 ACP / 内置 agent
            "agents.ghost.start_timeout",
            "agents.acp.claude-code.start_timeout",
            "agents.opencode.start_timeout",
            "agents.env",
            "judge.backends.local.api_key",
            "judge.backends.local.kind",
            "workspace.root",
            "workspace.extra_roots",
            "hub.url",
            "enroll.approval",
            "preview.allow_ports",
            "agents.probe_timeout",
            // 更新检查是机器主人在 config.toml / 环境变量里的决定，不远程改（ADR-57）
            "update.check",
            "update.auto",
            "update.remote",
            "no.such.key",
        ] {
            let e = plan(&cfg, &[ch(key, json!(true))], &no_env);
            assert_eq!(err_of(e), (ErrorCode::Forbidden, Some(key.into()), Some("not_editable".into())), "{key}");
        }
    }

    #[test]
    fn every_agent_has_its_own_start_timeout_with_the_default_filled_in() {
        let mut cfg = Config::default();
        cfg.agents.agent.get_mut("codex").unwrap().start_timeout = Some("5m".into());
        let list = items(&cfg, &no_env);
        let get = |k: &str| list.iter().find(|i| i.key == k).unwrap_or_else(|| panic!("{k} is not listed"));
        // 没写的是缺省值；内置 agent 在 `agents.<id>`，ACP agent 在 `agents.acp.<id>`
        for (key, value) in [
            ("agents.claude-code.start_timeout", "2m"),
            ("agents.codex.start_timeout", "5m"),
            ("agents.acp.opencode.start_timeout", "2m"),
        ] {
            let i = get(key);
            assert_eq!(
                (i.value.clone(), i.kind, i.editable, i.min, i.max),
                (json!(value), ConfigValueKind::Duration, ConfigEditable::Any, Some(10_000), Some(3_600_000)),
                "{key}"
            );
        }
        // 改：范围 10s–1h；和当前生效值一样（包括没写时的缺省值）是空操作
        let p = plan(&cfg, &[ch("agents.claude-code.start_timeout", json!("5m"))], &no_env).unwrap();
        assert_eq!(
            (p[0].key.as_str(), p[0].old.clone(), p[0].new.clone()),
            ("agents.claude-code.start_timeout", json!("2m"), json!("5m"))
        );
        assert!(plan(&cfg, &[ch("agents.claude-code.start_timeout", json!("2m"))], &no_env).unwrap().is_empty());
        assert!(plan(&cfg, &[ch("agents.acp.opencode.start_timeout", json!("10s"))], &no_env).is_ok());
        for (v, reason) in
            [(json!("9s"), "range"), (json!("61m"), "range"), (json!("soon"), "format"), (json!(120), "type")]
        {
            let e = plan(&cfg, &[ch("agents.codex.start_timeout", v.clone())], &no_env);
            assert_eq!(err_of(e).2.as_deref(), Some(reason), "{v}");
        }
    }

    fn loosens(cfg: &Config, key: &str, v: Value) -> bool {
        let p = plan(cfg, &[ch(key, v)], &no_env).unwrap();
        assert!(p.len() <= 1);
        p.first().is_some_and(|x| x.loosens)
    }

    /// 平台上的绝对路径：Windows 上 `/srv` 不是绝对路径（没有盘符），`workspace.link_roots` 的校验会拒绝它。
    fn abs(p: &str) -> String {
        if cfg!(windows) {
            format!("C:{p}")
        } else {
            p.to_string()
        }
    }

    #[test]
    fn a_bool_switch_loosens_only_from_false_to_true() {
        let mut cfg = Config::default();
        for key in [
            "permissions.allow_dangerous_modes",
            "permissions.allow_session_env",
            "preview.enabled",
            "twin.enabled",
            "twin.accept_links",
            "mirror.source",
            "mirror.target",
        ] {
            for (old, new, want) in [(true, false, false), (false, true, true)] {
                cfg.permissions.allow_dangerous_modes = old;
                cfg.permissions.allow_session_env = old;
                cfg.preview.enabled = old;
                cfg.twin.enabled = old;
                cfg.twin.accept_links = old;
                cfg.mirror = crate::config::MirrorConfig { source: old, target: old, checks: old };
                let p = plan(&cfg, &[ch(key, json!(new))], &no_env).unwrap();
                assert_eq!((p.len(), p[0].old.clone(), p[0].new.clone()), (1, json!(old), json!(new)), "{key}");
                assert_eq!(p[0].loosens, want, "{key}: {old} -> {new}");
                // 和现在一样：空操作，不是放宽
                assert!(plan(&cfg, &[ch(key, json!(old))], &no_env).unwrap().is_empty(), "{key}");
            }
        }
    }

    #[test]
    fn a_grow_list_loosens_when_an_entry_is_added() {
        let mut cfg = Config::default();
        cfg.workspace.link_roots = vec!["~/a".into(), "~/b".into()];
        cfg.permissions.session_env_allow = vec!["FOO".into(), "BAR_*".into()];
        for (key, same, fewer, more, swapped) in [
            (
                "workspace.link_roots",
                json!(["~/a", "~/b"]),
                json!(["~/a"]),
                json!(["~/a", "~/b", abs("/srv")]),
                json!(["~/a", abs("/srv")]),
            ),
            (
                "permissions.session_env_allow",
                json!(["FOO", "BAR_*"]),
                json!(["FOO"]),
                json!(["FOO", "BAR_*", "BAZ"]),
                json!(["FOO", "BAZ"]),
            ),
        ] {
            assert!(plan(&cfg, &[ch(key, same.clone())], &no_env).unwrap().is_empty(), "{key}: no-op");
            assert!(!loosens(&cfg, key, fewer), "{key}: removing is free");
            assert!(!loosens(&cfg, key, json!([])), "{key}: clearing is free");
            assert!(loosens(&cfg, key, more), "{key}: adding needs the password");
            assert!(loosens(&cfg, key, swapped), "{key}: replacing one entry adds one");
            // 只是调换顺序：写，但不是放宽
            let mut reordered = same.as_array().unwrap().clone();
            reordered.reverse();
            assert!(!loosens(&cfg, key, Value::Array(reordered)), "{key}: reordering is free");
        }
    }

    #[test]
    fn a_shrink_list_loosens_when_an_entry_is_removed() {
        let mut cfg = Config::default();
        cfg.agents.agent.get_mut("codex").unwrap().dangerous_modes = vec!["yolo".into(), "full".into()];
        let key = "agents.codex.dangerous_modes";
        assert!(plan(&cfg, &[ch(key, json!(["yolo", "full"]))], &no_env).unwrap().is_empty());
        assert!(!loosens(&cfg, key, json!(["yolo", "full", "extra"])), "marking more modes dangerous is free");
        assert!(loosens(&cfg, key, json!(["yolo"])), "unmarking one is a loosening");
        assert!(loosens(&cfg, key, json!([])));
        assert!(loosens(&cfg, key, json!(["yolo", "other"])), "replacing drops `full`");
        assert!(!loosens(&cfg, key, json!(["full", "yolo"])));
    }

    #[test]
    fn a_shorter_history_retention_is_the_loosening() {
        let mut cfg = Config::default();
        assert_eq!(cfg.sessions.history_retention, "forever");
        let key = "sessions.history_retention";
        // forever -> 有期限：缩短
        assert!(loosens(&cfg, key, json!("90d")));
        assert!(plan(&cfg, &[ch(key, json!("forever"))], &no_env).unwrap().is_empty());
        cfg.sessions.history_retention = "30d".into();
        assert!(loosens(&cfg, key, json!("7d")));
        assert!(loosens(&cfg, key, json!("24h")));
        assert!(!loosens(&cfg, key, json!("90d")));
        assert!(!loosens(&cfg, key, json!("forever")));
        assert!(!loosens(&cfg, key, json!("5w")), "5w = 35d is longer than 30d");
        assert!(!loosens(&cfg, key, json!("720h")), "same length, different spelling");
        // 格式和下限
        let bad = |v: Value| err_of(plan(&cfg, &[ch(key, v)], &no_env));
        assert_eq!(bad(json!("soon")).2.as_deref(), Some("format"));
        assert_eq!(bad(json!("0")).2.as_deref(), Some("format"), "0 would delete all history");
        assert_eq!(bad(json!("12h")).2.as_deref(), Some("format"));
        assert_eq!(bad(json!(7)).2.as_deref(), Some("type"));
        assert_eq!(bad(json!("x".repeat(33))).2.as_deref(), Some("range"));
    }

    #[test]
    fn loosening_is_reported_per_change_and_validation_still_comes_first() {
        let mut cfg = Config::default();
        cfg.preview.enabled = false;
        let p = plan(
            &cfg,
            &[ch("log.level", json!("debug")), ch("preview.enabled", json!(true)), ch("twin.enabled", json!(false))],
            &no_env,
        )
        .unwrap();
        assert_eq!(
            p.iter().map(|x| (x.key.as_str(), x.loosens)).collect::<Vec<_>>(),
            [("log.level", false), ("preview.enabled", true), ("twin.enabled", false)]
        );
        // 同时有放宽和不合法的值：先报不合法
        let e = plan(&cfg, &[ch("preview.enabled", json!(true)), ch("log.level", json!("loud"))], &no_env);
        assert_eq!(err_of(e), (ErrorCode::Invalid, Some("log.level".into()), Some("format".into())));
        // 放宽的键被环境变量覆盖：env_override
        let e = plan(&cfg, &[ch("preview.enabled", json!(true))], &|k| k == "preview.enabled");
        assert_eq!(err_of(e).2.as_deref(), Some("env_override"));
    }

    #[test]
    fn list_values_are_validated_per_entry_and_capped() {
        let cfg = Config::default();
        let bad = |key: &str, v: Value| err_of(plan(&cfg, &[ch(key, v)], &no_env));
        let k = "permissions.session_env_allow";
        assert_eq!(bad(k, json!("FOO")).2.as_deref(), Some("type"));
        assert_eq!(bad(k, json!(["FOO", 3])).2.as_deref(), Some("type"));
        assert_eq!(bad(k, json!(["*"])).2.as_deref(), Some("format"), "a bare * is not a wildcard");
        assert_eq!(bad(k, json!(["A B"])).2.as_deref(), Some("format"));
        assert_eq!(bad(k, json!([""])).2.as_deref(), Some("format"));
        assert_eq!(bad(k, json!(["A".repeat(129)])).2.as_deref(), Some("range"));
        let many: Vec<String> = (0..65).map(|i| format!("V{i}")).collect();
        assert_eq!(bad(k, json!(many)).2.as_deref(), Some("range"));
        let k = "workspace.link_roots";
        assert_eq!(bad(k, json!(["relative/path"])).2.as_deref(), Some("format"));
        assert_eq!(bad(k, json!(["~user/x"])).2.as_deref(), Some("format"));
        assert_eq!(bad(k, json!([abs("/ok"), abs("/a\u{7}b")])).2.as_deref(), Some("format"));
        assert_eq!(bad(k, json!([abs(&format!("/{}", "a".repeat(1024)))])).2.as_deref(), Some("range"));
        for ok in [json!(["~"]), json!(["~/work", abs("/srv/x")]), json!([])] {
            assert!(plan(&cfg, &[ch(k, ok)], &no_env).is_ok());
        }
        // 重复的条目只留第一个，写进 TOML 的是数组
        let p = plan(&cfg, &[ch("permissions.session_env_allow", json!(["B", "A", "B"]))], &no_env).unwrap();
        assert_eq!(p[0].new, json!(["B", "A"]));
        assert_eq!(p[0].toml.to_string().trim(), r#"["B", "A"]"#);
        let k = "agents.codex.dangerous_modes";
        assert_eq!(bad(k, json!(["has space"])).2.as_deref(), Some("format"));
        assert_eq!(bad(k, json!(["x".repeat(65)])).2.as_deref(), Some("range"));
        assert!(plan(&cfg, &[ch(k, json!(["bypassPermissions"]))], &no_env).is_ok());
    }

    #[test]
    fn list_items_are_hidden_unless_asked_for_and_keep_the_old_shape_otherwise() {
        let cfg = Config::default();
        let all = items(&cfg, &no_env);
        let plain = items_for(&cfg, &no_env, false);
        let extended = items_for(&cfg, &no_env, true);
        assert_eq!(extended, all);
        assert!(plain.iter().all(|i| i.kind != ConfigValueKind::List));
        assert!(all.iter().any(|i| i.kind == ConfigValueKind::List));
        assert_eq!(plain.len() + all.iter().filter(|i| !known_to_old_clients(i)).count(), all.len());
        let l = all.iter().find(|i| i.key == "workspace.link_roots").unwrap();
        assert_eq!((l.value.clone(), l.editable, l.max), (json!(["~"]), ConfigEditable::TightenOnly, Some(32)));
        let d = all.iter().find(|i| i.key == "agents.codex.dangerous_modes").unwrap();
        assert_eq!((d.value.clone(), d.editable, d.max), (json!([]), ConfigEditable::TightenOnly, Some(32)));
    }

    #[test]
    fn exactly_the_lists_and_the_non_switch_tighten_only_items_are_hidden_without_extended() {
        let cfg = Config::default();
        let all = items(&cfg, &no_env);
        let shown: Vec<String> = items_for(&cfg, &no_env, false).into_iter().map(|i| i.key).collect();
        let mut hidden: Vec<String> = all.iter().map(|i| i.key.clone()).filter(|k| !shown.contains(k)).collect();
        hidden.sort_unstable();
        let mut want: Vec<String> = [
            "workspace.link_roots",
            "workspace.trash_retention_days",
            "workspace.scratch_retention_days",
            "sessions.history_retention",
            "permissions.session_env_allow",
        ]
        .map(String::from)
        .into();
        want.extend(cfg.agents.agent.keys().map(|id| format!("agents.{id}.dangerous_modes")));
        want.extend(cfg.agents.acp.keys().map(|id| format!("agents.acp.{id}.dangerous_modes")));
        want.sort_unstable();
        assert_eq!(hidden, want);
        // 开关型的 tighten_only（旧客户端懂「只能关掉」）照常给
        for k in ["preview.enabled", "twin.enabled", "permissions.allow_dangerous_modes", "agents.codex.enabled"] {
            assert!(shown.iter().any(|s| s == k), "{k}");
        }
    }

    #[test]
    fn re_enabling_an_agent_is_loosening_and_turning_it_off_is_not() {
        let mut cfg = Config::default();
        let enabled = |cfg: &Config, key: &str, v: bool| {
            plan(cfg, &[ch(key, json!(v))], &no_env).unwrap().first().is_some_and(|x| x.loosens)
        };
        assert!(!enabled(&cfg, "agents.codex.enabled", false));
        assert!(!enabled(&cfg, "agents.acp.opencode.enabled", false));
        cfg.agents.agent.get_mut("codex").unwrap().enabled = false;
        assert!(enabled(&cfg, "agents.codex.enabled", true));
        assert!(!enabled(&cfg, "agents.codex.enabled", false));
        let item = items(&cfg, &no_env).into_iter().find(|i| i.key == "agents.codex.enabled").unwrap();
        assert_eq!(item.editable, ConfigEditable::TightenOnly);
    }

    #[test]
    fn shortening_trash_and_scratch_retention_loosens_and_zero_is_the_longest() {
        let mut cfg = Config::default();
        for key in ["workspace.trash_retention_days", "workspace.scratch_retention_days"] {
            let set_old = |cfg: &mut Config, days: u32| {
                if key == "workspace.trash_retention_days" {
                    cfg.workspace.trash_retention_days = days;
                } else {
                    cfg.workspace.scratch_retention_days = days;
                }
            };
            let loosens = |cfg: &Config, new: u64| {
                plan(cfg, &[ch(key, json!(new))], &no_env).unwrap().first().is_some_and(|x| x.loosens)
            };
            set_old(&mut cfg, 30);
            assert!(loosens(&cfg, 7), "{key}: 30 -> 7 shortens");
            assert!(loosens(&cfg, 1), "{key}");
            assert!(!loosens(&cfg, 90), "{key}: lengthening is free");
            assert!(!loosens(&cfg, 0), "{key}: 0 (never clean up) is the longest");
            assert!(!loosens(&cfg, 30), "{key}: no change");
            set_old(&mut cfg, 0);
            assert!(loosens(&cfg, 365), "{key}: 0 -> 365 shortens");
            assert!(!loosens(&cfg, 0), "{key}");
            let item = items(&cfg, &no_env).into_iter().find(|i| i.key == key).unwrap();
            assert_eq!((item.kind, item.editable), (ConfigValueKind::Int, ConfigEditable::TightenOnly));
        }
    }

    #[test]
    fn the_new_any_keys_have_sane_ranges() {
        let cfg = Config::default();
        let bad = |key: &str, v: Value| err_of(plan(&cfg, &[ch(key, v)], &no_env));
        let ok = |key: &str, v: Value| plan(&cfg, &[ch(key, v)], &no_env).is_ok();
        for value in [256, 1024, 1048576] {
            assert!(ok("transport.compress_min_bytes", json!(value)));
        }
        for value in [0, 255, 1048577] {
            assert_eq!(bad("transport.compress_min_bytes", json!(value)).2.as_deref(), Some("range"));
        }
        for value in [true, false] {
            assert!(ok("transport.compression", json!(value)));
        }
        for key in ["transport.compression", "transport.compress_min_bytes"] {
            assert_eq!(items(&cfg, &no_env).iter().find(|i| i.key == key).unwrap().editable, ConfigEditable::Any);
        }
        // 附件：1 MiB – 20 MiB（一条消息的附件合计上限）
        assert!(
            ok("sessions.max_attachment_bytes", json!("1MiB")) && ok("sessions.max_attachment_bytes", json!("20MiB"))
        );
        assert_eq!(bad("sessions.max_attachment_bytes", json!("512KiB")).2.as_deref(), Some("format"));
        assert_eq!(bad("sessions.max_attachment_bytes", json!("21MiB")).2.as_deref(), Some("format"));
        assert_eq!(bad("sessions.max_attachment_bytes", json!("lots")).2.as_deref(), Some("format"));
        assert_eq!(bad("sessions.max_attachment_bytes", json!(5)).2.as_deref(), Some("type"));
        assert!(ok("worktree.include_max_bytes", json!("1MiB")) && ok("worktree.include_max_bytes", json!("1GiB")));
        assert_eq!(bad("worktree.include_max_bytes", json!("2GiB")).2.as_deref(), Some("format"));
        assert_eq!(bad("worktree.include_max_bytes", json!("1KiB")).2.as_deref(), Some("format"));
        // 天数：0 = 不自动清理
        for key in ["workspace.trash_retention_days", "workspace.scratch_retention_days"] {
            assert!(ok(key, json!(0)) && ok(key, json!(3650)), "{key}");
            assert_eq!(bad(key, json!(3651)).2.as_deref(), Some("range"), "{key}");
            assert_eq!(bad(key, json!(-1)).2.as_deref(), Some("type"), "{key}");
        }
        assert!(ok("worktree.include_max_files", json!(1)) && ok("worktree.include_max_files", json!(100_000)));
        assert_eq!(bad("worktree.include_max_files", json!(0)).2.as_deref(), Some("range"));
        assert!(ok("agents.probe_interval", json!("1m")) && ok("agents.probe_interval", json!("24h")));
        assert_eq!(bad("agents.probe_interval", json!("59s")).2.as_deref(), Some("range"));
        assert_eq!(bad("agents.probe_interval", json!("25h")).2.as_deref(), Some("range"));
        // 每个 agent 的 enabled
        assert!(ok("agents.codex.enabled", json!(false)) && ok("agents.acp.opencode.enabled", json!(false)));
        assert_eq!(bad("agents.codex.enabled", json!("no")).2.as_deref(), Some("type"));
        let mut cfg = Config::default();
        cfg.agents.agent.get_mut("codex").unwrap().enabled = false;
        let p = plan(&cfg, &[ch("agents.codex.enabled", json!(true))], &no_env).unwrap();
        assert_eq!((p[0].old.clone(), p[0].loosens), (json!(false), true));
    }

    #[test]
    fn values_are_checked_against_each_keys_own_rule() {
        let cfg = Config::default();
        let bad = |key: &str, v: Value| err_of(plan(&cfg, &[ch(key, v)], &no_env));
        let inv = |key: &str, reason: &str| (ErrorCode::Invalid, Some(key.to_string()), Some(reason.to_string()));

        // 整数：1–32，必须是整数
        assert_eq!(bad("sessions.max_concurrent", json!(0)), inv("sessions.max_concurrent", "range"));
        assert_eq!(bad("sessions.max_concurrent", json!(33)), inv("sessions.max_concurrent", "range"));
        assert_eq!(bad("sessions.max_concurrent", json!(-1)), inv("sessions.max_concurrent", "type"));
        assert_eq!(bad("sessions.max_concurrent", json!(2.5)), inv("sessions.max_concurrent", "type"));
        assert_eq!(bad("sessions.max_concurrent", json!("3")), inv("sessions.max_concurrent", "type"));
        assert!(plan(&cfg, &[ch("sessions.max_concurrent", json!(1))], &no_env).is_ok());
        assert!(plan(&cfg, &[ch("sessions.max_concurrent", json!(32))], &no_env).is_ok());

        // 时长
        assert_eq!(bad("sessions.idle_timeout", json!("soon")), inv("sessions.idle_timeout", "format"));
        assert_eq!(bad("sessions.idle_timeout", json!("")), inv("sessions.idle_timeout", "format"));
        assert_eq!(bad("sessions.idle_timeout", json!("8d")), inv("sessions.idle_timeout", "range"));
        assert_eq!(bad("sessions.idle_timeout", json!(60)), inv("sessions.idle_timeout", "type"));
        assert_eq!(bad("preview.ticket_ttl", json!("1m")), inv("preview.ticket_ttl", "range"));
        assert_eq!(bad("preview.ticket_ttl", json!("8d")), inv("preview.ticket_ttl", "range"));
        for ok in ["5m", "7d", "24h", "90m"] {
            assert!(plan(&cfg, &[ch("preview.ticket_ttl", json!(ok))], &no_env).is_ok(), "{ok}");
        }
        // 0 = 不限：这两个键允许
        assert!(plan(&cfg, &[ch("sessions.idle_timeout", json!("0"))], &no_env).is_ok());
        assert!(plan(&cfg, &[ch("permissions.request_timeout", json!("0"))], &no_env).is_ok());

        // 枚举
        assert_eq!(bad("notify.turn_finished", json!("sometimes")), inv("notify.turn_finished", "format"));
        assert_eq!(bad("worktree.default", json!("WORKTREE")), inv("worktree.default", "format"));
        assert_eq!(bad("log.level", json!("INFO")), inv("log.level", "format"));
        assert_eq!(bad("log.level", json!(3)), inv("log.level", "type"));

        // 布尔
        assert_eq!(
            bad("worktree.auto_archive_on_pr_close", json!("true")),
            inv("worktree.auto_archive_on_pr_close", "type")
        );
        assert_eq!(
            bad("worktree.auto_archive_on_pr_close", json!(1)),
            inv("worktree.auto_archive_on_pr_close", "type")
        );

        // 文本：沿用 `validate_branch_prefix` 的规则
        assert_eq!(bad("worktree.branch_prefix", json!("main")), inv("worktree.branch_prefix", "format"));
        assert_eq!(bad("worktree.branch_prefix", json!("has space")), inv("worktree.branch_prefix", "format"));
        assert_eq!(bad("worktree.branch_prefix", json!("a".repeat(41))), inv("worktree.branch_prefix", "range"));
        assert_eq!(bad("worktree.branch_prefix", json!(null)), inv("worktree.branch_prefix", "type"));
        assert!(plan(&cfg, &[ch("worktree.branch_prefix", json!(""))], &no_env).is_ok());
        assert!(
            plan(&cfg, &[ch("worktree.branch_prefix", json!("team/x"))], &no_env).is_err(),
            "'/' is not in the allowed set"
        );
        assert!(plan(&cfg, &[ch("worktree.branch_prefix", json!("123"))], &no_env).is_ok());
    }

    #[test]
    fn the_group_name_is_a_short_single_line_text() {
        let cfg = Config::default();
        let g = items(&cfg, &no_env).into_iter().find(|i| i.key == "hub.group").unwrap();
        assert_eq!(
            (g.value, g.kind, g.editable, g.max),
            (json!(""), ConfigValueKind::Text, ConfigEditable::Any, Some(40))
        );
        let bad = |v: Value| err_of(plan(&cfg, &[ch("hub.group", v)], &no_env));
        assert_eq!(bad(json!("a".repeat(41))).2.as_deref(), Some("range"));
        assert_eq!(bad(json!("a\nb")).2.as_deref(), Some("format"));
        assert_eq!(bad(json!(3)).2.as_deref(), Some("type"));
        assert_eq!(plan(&cfg, &[ch("hub.group", json!("a".repeat(40)))], &no_env).unwrap().len(), 1);
        assert_eq!(plan(&cfg, &[ch("hub.group", json!("团队"))], &no_env).unwrap()[0].new, json!("团队"));
        // 和缺省值（空）相同：空操作
        assert!(plan(&cfg, &[ch("hub.group", json!(""))], &no_env).unwrap().is_empty());
        for key in ["hub.url", "hub.name"] {
            assert_eq!(err_of(plan(&cfg, &[ch(key, json!("x"))], &no_env)).2.as_deref(), Some("not_editable"));
        }
    }

    #[test]
    fn a_request_is_all_or_nothing_and_reports_the_first_problem() {
        let cfg = Config::default();
        let e = plan(
            &cfg,
            &[ch("sessions.max_concurrent", json!(4)), ch("log.level", json!("loud")), ch("agents.env", json!("x"))],
            &no_env,
        );
        assert_eq!(err_of(e), (ErrorCode::Invalid, Some("log.level".into()), Some("format".into())));

        let e = plan(&cfg, &[ch("log.level", json!("debug")), ch("log.level", json!("info"))], &no_env);
        assert_eq!(err_of(e), (ErrorCode::Invalid, Some("log.level".into()), Some("duplicate".into())));

        let e = plan(&cfg, &[], &no_env);
        assert_eq!(err_of(e).0, ErrorCode::Invalid);
    }

    #[test]
    fn unchanged_values_are_dropped_from_the_plan() {
        let cfg = Config::default();
        let p = plan(
            &cfg,
            &[
                ch("sessions.max_concurrent", json!(6)),
                ch("log.level", json!("debug")),
                ch("sessions.idle_timeout", json!("20m")),
            ],
            &no_env,
        )
        .unwrap();
        assert_eq!(p.iter().map(|x| x.key.as_str()).collect::<Vec<_>>(), vec!["log.level"]);
        assert_eq!((p[0].old.clone(), p[0].new.clone()), (json!("info"), json!("debug")));
    }

    #[test]
    fn durations_are_trimmed_before_they_are_stored() {
        let cfg = Config::default();
        let p = plan(&cfg, &[ch("sessions.idle_timeout", json!("  45m "))], &no_env).unwrap();
        assert_eq!(p[0].new, json!("45m"));
    }
}
