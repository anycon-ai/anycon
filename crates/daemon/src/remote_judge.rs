//! 远程管理判断后端：`node.set_judge_backend` / `node.delete_judge_backend`（docs/spec/daemon.md § 25）。
//!
//! 以前 `[judge.backends.<name>]` 只能在 `config.toml` 里手写。这里让已配对的客户端新建 / 整体替换 / 删除后端，
//! 但守住几条边界：
//!
//! - **没有 `api_key_env`**：远程调用方可以把 `base_url` 指向自己的服务器、再指定本机任意环境变量，daemon 就会把它发出去。
//!   所以用了 `api_key_env` 或者地址不是 `https`（回环 `http`）的后端是在机器上定义的（`local_backend`），远程不能替换、不能删；
//! - **`kind = api` 要主人确认**（节点口令，和 `node.set_config` 放宽类改动同一套校验、退避和 `forbidden` 原因）：
//!   `api` 后端让 daemon 把分拣 / 提炼的内容发到调用方选的主机，而且设备被吊销之后还会继续发。`kind = agent` 不要：
//!   已配对的设备本来就能在完整会话里跑这个 agent，一次不带工具的单次调用只会更少；
//! - **密钥只写不读**：不进结果、日志、审计、错误和 `Debug` 输出。替换已有的 `api` 后端时省略 `api_key` 只在 `format` 和
//!   生效的 `base_url` 都没变时才沿用已存的密钥，否则只改地址就会把已存的密钥发到新主机；
//! - 校验规则复用读 `config.toml` 时的 `resolve`，写入复用 `edit_toml`（保留注释、整份配置校验、原子替换、进程内锁 + `config.toml.lock`），
//!   并和 `node.set_config` 共用 [`SET_LOCK`](crate::remote_config::SET_LOCK)、先从磁盘重读再判断。

use anycon_protocol::{
    ErrorCode, JudgeApiFormat, JudgeBackendKind, JudgeEffort, JudgeInfo, NodeDeleteJudgeBackendParams,
    NodeSetJudgeBackendParams, RpcError,
};
use serde_json::json;

use crate::clients::Caller;
use crate::config::judge::{valid_backend_name, RemoteBackend, MAX_REMOTE_BACKENDS};
use crate::config::{table_in, ConfigError, JudgeBackendConfig};
use crate::daemon::Ctx;
use crate::judge::{ApiFormat, ApiKeySource, Effort};
use crate::remote_config::{forbidden, human_only, invalid, process_env_overrides, reload, SET_LOCK};

/// 各字符串字段的长度上限（字符数）：防止把配置文件撑大，也挡掉明显不是密钥 / 地址的输入。
const MAX_KEY_CHARS: usize = 4096;
const MAX_URL_CHARS: usize = 2048;
const MAX_TEXT_CHARS: usize = 200;
const SLOTS: [&str; 4] = ["extract", "triage", "advisor", "flow"];

fn too_long(field: &str, max: usize) -> RpcError {
    invalid(field, "range", format!("at most {max} characters"))
}

/// 去掉首尾空白；空串当没给。
fn text(v: &Option<String>, field: &str, max: usize) -> Result<Option<String>, RpcError> {
    let Some(s) = v.as_deref().map(str::trim).filter(|s| !s.is_empty()) else { return Ok(None) };
    if s.chars().count() > max {
        return Err(too_long(field, max));
    }
    Ok(Some(s.to_string()))
}

fn local_backend(name: &str) -> RpcError {
    forbidden(
        name,
        "local_backend",
        "this backend was defined on the machine (environment-variable key or plain-http address) and can only be changed there",
    )
}

fn env_override(key: &str) -> RpcError {
    forbidden(key, "env_override", "is set by an environment variable, which overrides config.toml")
}

fn config_error(e: ConfigError) -> RpcError {
    match e {
        // 逐项校验比整份配置的校验窄，走到这里说明有遗漏：按参数不合法回（消息只描述字段要求，不带值）
        ConfigError::Invalid(m) | ConfigError::Parse(m) => RpcError::new(ErrorCode::Invalid, m),
        ConfigError::Io(e) => RpcError::new(ErrorCode::Internal, format!("cannot write config.toml: {e}")),
    }
}

fn format_of(f: JudgeApiFormat) -> Option<ApiFormat> {
    match f {
        JudgeApiFormat::Anthropic => Some(ApiFormat::Anthropic),
        JudgeApiFormat::Openai => Some(ApiFormat::Openai),
        JudgeApiFormat::Unknown => None,
    }
}

fn effort_of(e: JudgeEffort) -> Effort {
    match e {
        JudgeEffort::Low => Effort::Low,
        JudgeEffort::Medium => Effort::Medium,
        JudgeEffort::High => Effort::High,
        JudgeEffort::Xhigh => Effort::Xhigh,
        JudgeEffort::Max => Effort::Max,
    }
}

/// 模型 id 的格式。`agent` 后端的 `model` 会作为一个 argv 元素交给 agent CLI，所以不能以 `-` 开头（会被当成选项），
/// 也不能有空白或控制字符；`api` 后端的 `model` 只进请求体的 JSON 字段，只拒控制字符（模型 id 不含空白，但没必要在这里卡死）。
/// 去掉首尾空白和长度上限已经在 [`text`] 里处理。
fn check_model(model: &str, argv: bool) -> Result<(), RpcError> {
    let bad = |what: &str| invalid("model", "format", what.to_string());
    if model.chars().any(char::is_control) {
        return Err(bad("must not contain control characters"));
    }
    if argv {
        if model.chars().any(char::is_whitespace) {
            return Err(bad("must not contain whitespace"));
        }
        if model.starts_with('-') {
            return Err(bad("must not start with '-'"));
        }
    }
    Ok(())
}

/// 把请求参数整理成 [`RemoteBackend`]（还没校验取值）：kind 和字段是否搭配、必填项、长度。
fn input(p: &NodeSetJudgeBackendParams) -> Result<RemoteBackend, RpcError> {
    let model = text(&p.model, "model", MAX_TEXT_CHARS)?;
    if let Some(m) = &model {
        check_model(m, p.kind == JudgeBackendKind::Agent)?;
    }
    let timeout = text(&p.timeout, "timeout", 32)?;
    match p.kind {
        JudgeBackendKind::Agent => {
            for (field, present) in [
                ("format", p.format.is_some()),
                ("base_url", p.base_url.is_some()),
                ("api_key", p.api_key.is_some()),
                ("max_output_tokens", p.max_output_tokens.is_some()),
                ("effort", p.effort.is_some()),
            ] {
                if present {
                    return Err(invalid(field, "not_for_agent", "only applies to kind = api".into()));
                }
            }
            let agent = text(&p.agent, "agent", MAX_TEXT_CHARS)?
                .ok_or_else(|| invalid("agent", "required", "is required for kind = agent".into()))?;
            Ok(RemoteBackend { api: false, agent: Some(agent), model, timeout, ..Default::default() })
        }
        JudgeBackendKind::Api => {
            if p.agent.is_some() {
                return Err(invalid("agent", "not_for_api", "only applies to kind = agent".into()));
            }
            let format = match p.format {
                None => return Err(invalid("format", "required", "is required for kind = api".into())),
                Some(f) => {
                    format_of(f).ok_or_else(|| invalid("format", "format", "expected anthropic or openai".into()))?
                }
            };
            if model.is_none() {
                return Err(invalid("model", "required", "is required for kind = api".into()));
            }
            Ok(RemoteBackend {
                api: true,
                model,
                timeout,
                format: Some(format),
                base_url: text(&p.base_url, "base_url", MAX_URL_CHARS)?,
                max_output_tokens: p.max_output_tokens,
                effort: p.effort.map(effort_of),
                ..Default::default()
            })
        }
        JudgeBackendKind::Unknown => Err(invalid("kind", "format", "expected api or agent".into())),
    }
}

/// `node.set_judge_backend`。
pub async fn set(c: &Ctx, caller: &Caller, p: NodeSetJudgeBackendParams) -> Result<JudgeInfo, RpcError> {
    human_only(caller)?;
    let name = p.name.clone();
    if !valid_backend_name(&name) {
        return Err(invalid("name", "format", "must be 1-40 characters from [A-Za-z0-9_-]".into()));
    }
    // 形状、必填、长度：不碰盘，不需要锁
    let mut backend = input(&p)?;
    let supplied_key = match &p.api_key {
        None => None,
        Some(k) => {
            let k = k.trim();
            if k.is_empty() {
                return Err(invalid("api_key", "empty", "must not be empty".into()));
            }
            if k.chars().count() > MAX_KEY_CHARS {
                return Err(too_long("api_key", MAX_KEY_CHARS));
            }
            Some(k.to_string())
        }
    };

    let _one_at_a_time = SET_LOCK.lock().await;
    // 先让内存里的配置和磁盘一致：下面所有判断（有没有、是不是本机定义的、密钥能不能沿用）都以此为准
    reload(&c.config).await?;
    let cfg = c.config.get();
    let key_path = format!("judge.backends.{name}");
    if process_env_overrides(&key_path) {
        return Err(env_override(&key_path));
    }
    let existing = cfg.judge.backends.get(&name);
    if existing.is_some_and(JudgeBackendConfig::is_local_only) {
        return Err(local_backend(&name));
    }
    if existing.is_none() && cfg.judge.backends.len() >= MAX_REMOTE_BACKENDS {
        return Err(invalid("name", "too_many", format!("at most {MAX_REMOTE_BACKENDS} backends")));
    }
    if let Some(agent) = &backend.agent {
        if cfg.adapter_config(agent).is_none() {
            return Err(invalid("agent", "unknown_agent", "is not an agent configured on this node".into()));
        }
    }
    // 密钥：新建必须给；替换时只有 format 和生效的地址都没变才能沿用已存的
    if backend.api {
        backend.api_key = supplied_key;
    }
    // 先不带密钥校验一遍取值（`resolve` 不要求密钥），拿到生效的地址
    let resolved = backend.resolve().map_err(|(field, msg)| invalid(field.unwrap_or("backend"), "format", msg))?;
    if let JudgeBackendConfig::Api(api) = &resolved {
        if !api.base_url.starts_with("https://") {
            return Err(invalid("base_url", "https_required", "must use https".into()));
        }
        if backend.api_key.is_none() {
            match existing {
                Some(JudgeBackendConfig::Api(old)) if old.format == api.format && old.base_url == api.base_url => {
                    match &old.api_key {
                        ApiKeySource::Literal(k) => backend.api_key = Some(k.clone()),
                        _ => return Err(key_required()),
                    }
                }
                _ => return Err(key_required()),
            }
        }
        // 主人确认（校验错误已经先报了）：`api` 后端让 daemon 把分拣 / 提炼的内容发到调用方选的主机，而且设备被吊销之后
        // 还会继续发，所以和 `node.set_config` 放宽类的改动一样要节点口令
        c.enroll
            .confirm_owner_as(
                caller,
                p.password.as_deref(),
                "judge.owner_rejected",
                "password",
                json!({ "name": name }),
            )
            .await?;
    }

    let table = backend.to_table();
    let target = name.clone();
    crate::config::edit_toml_blocking(&c.paths, move |doc| {
        let judge = table_in(doc.as_table_mut(), "judge")?;
        let backends = table_in(judge, "backends")?;
        backends.insert(&target, toml_edit::Item::Table(table));
        Ok(())
    })
    .await
    .map_err(config_error)?;
    // 和 `anycon config set`、`node.set_config` 同一条热加载路径
    reload(&c.config).await?;

    let mut detail = json!({ "kind": if backend.api { "api" } else { "agent" }, "replaced": existing.is_some() });
    if let Some(format) = backend.format {
        detail["format"] = json!(if format == ApiFormat::Anthropic { "anthropic" } else { "openai" });
    }
    if backend.api {
        detail["model"] = json!(backend.model);
        detail["owner_confirmed"] = json!(true);
    } else {
        detail["agent"] = json!(backend.agent);
    }
    c.audit.record(caller, "judge.backend_set", Some(&name), detail).await;
    // 只记名字和种类：地址和密钥不进日志
    tracing::info!(name = %name, api = backend.api, device = %caller.device_id, "judge backend set by a client");
    if backend.api {
        c.enroll.announce_owner_change(caller).await;
    }
    Ok(c.judge.info())
}

fn key_required() -> RpcError {
    invalid(
        "api_key",
        "key_required",
        "a new api_key is required when the format or the address changes, or the backend has no stored key".into(),
    )
}

/// `node.delete_judge_backend`。
pub async fn delete(c: &Ctx, caller: &Caller, p: NodeDeleteJudgeBackendParams) -> Result<JudgeInfo, RpcError> {
    human_only(caller)?;
    let name = p.name;
    let _one_at_a_time = SET_LOCK.lock().await;
    reload(&c.config).await?;
    let cfg = c.config.get();
    let key_path = format!("judge.backends.{name}");
    let Some(existing) = cfg.judge.backends.get(&name) else {
        return Err(RpcError::new(ErrorCode::NotFound, format!("judge backend {name} does not exist")));
    };
    if process_env_overrides(&key_path) {
        return Err(env_override(&key_path));
    }
    if existing.is_local_only() {
        return Err(local_backend(&name));
    }
    let kind = if matches!(existing, JudgeBackendConfig::Api(_)) { "api" } else { "agent" };
    // 指向它的位置一并清掉（同一次原子写）；被环境变量覆盖的位置写了也不生效，跳过
    let current = |slot: &str| match slot {
        "extract" => &cfg.judge.extract,
        "triage" => &cfg.judge.triage,
        "flow" => &cfg.judge.flow,
        _ => &cfg.judge.advisor,
    };
    let cleared: Vec<&str> = SLOTS
        .into_iter()
        .filter(|slot| current(slot) == &name && !process_env_overrides(&format!("judge.{slot}")))
        .collect();
    let (target, to_clear) = (name.clone(), cleared.clone());
    crate::config::edit_toml_blocking(&c.paths, move |doc| {
        let judge = table_in(doc.as_table_mut(), "judge")?;
        table_in(judge, "backends")?.remove(&target);
        for slot in to_clear {
            judge.insert(slot, toml_edit::value(""));
        }
        Ok(())
    })
    .await
    .map_err(config_error)?;
    reload(&c.config).await?;
    c.audit.record(caller, "judge.backend_deleted", Some(&name), json!({ "kind": kind, "cleared": cleared })).await;
    tracing::info!(name = %name, device = %caller.device_id, "judge backend deleted by a client");
    Ok(c.judge.info())
}
