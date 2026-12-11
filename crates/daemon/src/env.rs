//! 子进程环境解析（docs/spec/daemon.md § 5.5）。
//!
//! launchd / systemd 起的 daemon 没有用户 shell 的 `PATH`。启动时用 `$SHELL -ilc 'printenv -0'` 取登录 shell 的环境
//! （15 秒超时，失败再试 `-lc`，都失败退回进程自身环境），剔除 `ENV_STRIP`，再叠加配置里的 `agents.env` / `agents.<id>.env`。
//!
//! Windows 上没有登录 shell 这回事：用户的环境变量在注册表里，进程（包括由计划任务拉起的 daemon）启动时就拿到了，直接用进程环境。
//! Windows 的变量名不区分大小写，表里的键统一按 [`anycon_agent_api::env_key_canonical`] 存（大写），叠加配置时同名变量互相覆盖，
//! 不会以两种写法并存。

use std::collections::{BTreeMap, HashMap};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use anycon_agent_api::{env_key_canonical, ENV_STRIP};
use tokio::io::AsyncReadExt;
use tokio::process::Command;

use crate::config::Config;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnvSource {
    /// `$SHELL -ilc`
    LoginShellInteractive,
    /// `$SHELL -lc`
    LoginShell,
    /// 退回进程自身环境。
    Process,
}

impl EnvSource {
    pub fn as_str(&self) -> &'static str {
        match self {
            EnvSource::LoginShellInteractive => "login shell (-ilc)",
            EnvSource::LoginShell => "login shell (-lc)",
            EnvSource::Process => "process environment",
        }
    }
}

/// 解析结果：daemon 环境。
#[derive(Debug, Clone)]
pub struct DaemonEnv {
    /// 已剔除 `ENV_STRIP`，**未**叠加配置。
    pub base: Arc<HashMap<String, String>>,
    pub source: EnvSource,
    pub shell: Option<String>,
    pub warning: Option<String>,
}

impl DaemonEnv {
    pub fn path(&self) -> String {
        self.base.get("PATH").cloned().unwrap_or_default()
    }

    /// 镜像 adapter 只从配置接收各自允许的变量。daemon 的基础环境和会话标记沿用普通拉起规则。
    pub(crate) fn for_mirrored_agent(
        &self,
        cfg: &Config,
        agent: &str,
        agent_env: &HashMap<String, String>,
        session_id: &str,
    ) -> Arc<HashMap<String, String>> {
        let acp = anycon_adapters::acp::registry_entry(agent).and_then(|entry| entry.mirror);
        let (names, prefixes) = if agent == anycon_adapters::codex::ID {
            (MIRRORED_CODEX_ENV, MIRRORED_CODEX_ENV_PREFIXES)
        } else {
            (MIRRORED_CLAUDE_ENV, MIRRORED_CLAUDE_ENV_PREFIXES)
        };
        let mut env = (*self.base).clone();
        for vars in [&cfg.agents.env, agent_env] {
            for (key, value) in vars {
                let key = env_key_canonical(key);
                // CODEX_HOME 只交给 adapter 定位用户凭证和提供方配置，子进程得到的是私有目录。
                let codex_home = agent == anycon_adapters::codex::ID && key == "CODEX_HOME";
                let allowed = acp.map_or_else(
                    || codex_home || names.contains(&key.as_ref()) || prefixes.iter().any(|p| key.starts_with(p)),
                    |mirror| mirror.allows_config_env(&key),
                );
                if allowed || MIRRORED_NETWORK_ENV.contains(&key.as_ref()) {
                    env.insert(key.into_owned(), value.clone());
                }
            }
        }
        mark_agent_session(&mut env, acp.is_none().then_some(session_id));
        Arc::new(env)
    }

    /// 叠加 `agents.env` 与 `agents.<id>.env` 后的环境（探测与拉起 agent 用）。
    pub fn for_agent(&self, cfg: &Config, agent_id: &str) -> Arc<HashMap<String, String>> {
        let mut m: HashMap<String, String> = (*self.base).clone();
        for (k, v) in &cfg.agents.env {
            m.insert(env_key_canonical(k).into_owned(), v.clone());
        }
        if let Some(a) = cfg.adapter_config(agent_id) {
            for (k, v) in &a.env {
                m.insert(env_key_canonical(k).into_owned(), v.clone());
            }
        }
        Arc::new(m)
    }

    /// 在 `for_agent` 的基础上叠加会话级 `settings.env`。
    ///
    /// `session_id` 是会话 id，放进 `ANYCON_SESSION_ID`；`None` 用于一个进程服务多个会话的 agent（ACP）：
    /// 进程环境里放一个会话的 id 对别的会话是错的，而且按环境区分进程的连接池会因此一个会话一个进程。
    ///
    /// 校验阶段（[`validate_session_env`]）已经拒绝了不合规的键；这里再防御一次：`permissions.allow_session_env = false`
    /// 时整体忽略，键不在 `permissions.session_env_allow` 里、不过 `env_key_allowed`、或者是运维在 `agents.env` /
    /// `agents.<id>.env` 里配置过的就丢弃（会话 env 不能覆盖运维配置）。
    pub fn for_session(
        &self,
        cfg: &Config,
        agent_id: &str,
        session_id: Option<&str>,
        session_env: &BTreeMap<String, String>,
    ) -> Arc<HashMap<String, String>> {
        let mut m: HashMap<String, String> = (*self.for_agent(cfg, agent_id)).clone();
        if !cfg.permissions.allow_session_env {
            if !session_env.is_empty() {
                tracing::warn!("session env ignored: permissions.allow_session_env is false");
            }
        } else {
            for (k, v) in session_env {
                if anycon_agent_api::env_key_allowed(k).is_err()
                    || !anycon_agent_api::env_key_in_allowlist(k, &cfg.permissions.session_env_allow)
                    || operator_sets(cfg, agent_id, k)
                    || v.contains('\0')
                {
                    tracing::warn!(key = %k, "dropping a session env variable that is not allowed");
                    continue;
                }
                m.insert(env_key_canonical(k).into_owned(), v.clone());
            }
        }
        mark_agent_session(&mut m, session_id);
        Arc::new(m)
    }
}

// 代理和 CA 用于联网，提供方变量用于选择端点、区域和凭据，配置目录用于沿用已登录的账号。
const MIRRORED_NETWORK_ENV: &[&str] = &[
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "NO_PROXY",
    "ALL_PROXY",
    "http_proxy",
    "https_proxy",
    "no_proxy",
    "all_proxy",
    "SSL_CERT_FILE",
    "SSL_CERT_DIR",
];
const MIRRORED_CLAUDE_ENV: &[&str] = &[
    "NODE_EXTRA_CA_CERTS",
    "CLAUDE_CODE_USE_BEDROCK",
    "CLAUDE_CODE_USE_VERTEX",
    "CLAUDE_CODE_USE_FOUNDRY",
    "CLOUD_ML_REGION",
    "CLAUDE_CONFIG_DIR",
];
const MIRRORED_CLAUDE_ENV_PREFIXES: &[&str] = &["ANTHROPIC_", "AWS_", "GOOGLE_"];
const MIRRORED_CODEX_ENV: &[&str] = &["CODEX_API_KEY", "CODEX_CA_CERTIFICATE", "REQUESTS_CA_BUNDLE", "CURL_CA_BUNDLE"];
const MIRRORED_CODEX_ENV_PREFIXES: &[&str] = &["OPENAI_", "AZURE_OPENAI_"];

fn mark_agent_session(env: &mut HashMap<String, String>, session_id: Option<&str>) {
    // 在配置和会话变量之后设置，避免两者冒充 daemon 标记。
    env.insert(env_key_canonical(AGENT_MARKER_ENV).into_owned(), AGENT_MARKER_VALUE.to_string());
    match session_id {
        Some(id) => {
            env.insert(env_key_canonical(SESSION_ID_ENV).into_owned(), id.to_string());
        }
        None => {
            env.remove(&*env_key_canonical(SESSION_ID_ENV));
        }
    }
}

/// 标记「这个进程是 daemon 拉起的 agent，或它的子进程」的环境变量。`anycon mcp` 看到它就默认拒绝会改状态的工具，防止 agent 在
/// anycon 会话里再经 MCP 开会话（ADR-49）。它是防误用的护栏，不是安全边界：agent 能改自己的环境。
/// 在 [`DaemonEnv::for_session`] 的最后一步注入，所以会话 `env`、`agents.env` 都覆盖不了它（`ANYCON_` 前缀本来也在
/// `ENV_DENY_PREFIXES` 里，会话 env 设不了）。
pub const AGENT_MARKER_ENV: &str = "ANYCON_AGENT";
/// [`AGENT_MARKER_ENV`] 的值。
pub const AGENT_MARKER_VALUE: &str = "1";
/// 拉起的 agent 所在会话的 id。`anycon mcp` 和 `anycon todo add` 读到它，在 `todo.add` 里带上 `origin_session`（docs/spec/daemon.md § 21.2）。
/// 和 [`AGENT_MARKER_ENV`] 一起在 [`DaemonEnv::for_session`] 的最后一步注入，会话 `env`、`agents.env` 都覆盖不了。
pub const SESSION_ID_ENV: &str = "ANYCON_SESSION_ID";

/// 运维是否在配置里设置过这个环境变量（`agents.env` 或 `agents.<id>.env`；Windows 上不区分大小写）。
fn operator_sets(cfg: &Config, agent_id: &str, key: &str) -> bool {
    let key = env_key_canonical(key);
    let sets = |env: &HashMap<String, String>| env.keys().any(|k| env_key_canonical(k) == key);
    sets(&cfg.agents.env) || cfg.adapter_config(agent_id).is_some_and(|a| sets(&a.env))
}

/// 会话 env 最多这么多个、键值最长这么长。
const SESSION_ENV_MAX_ENTRIES: usize = 64;
const SESSION_ENV_MAX_VALUE: usize = 8 * 1024;

/// 校验 `settings.env`（ADR-31，2026-10 修订：允许列表为主、黑名单兜底）。返回第一个违规的 `(field, reason)`，
/// `field` 形如 `env` 或 `env.<KEY>`。
///
/// - 非空 env 要求 `permissions.allow_session_env = true`，否则 `field = "env"`；
/// - 每个键依次要过三关：
///   1. `anycon_agent_api::env_key_allowed`（合法标识符、不在 `ENV_PROTECTED`、不命中黑名单）——**黑名单优先报**，
///      这是永久的，不管运维怎么配置；
///   2. 在运维配置的 `permissions.session_env_allow` 里（`env_key_in_allowlist`：精确键名或 `PREFIX_*`；默认空）；
///   3. 不覆盖运维在配置里设置的键（`agents.env` / `agents.<id>.env`）；
/// - 值不含 NUL、长度有上限。
pub fn validate_session_env(
    cfg: &Config,
    agent_id: &str,
    env: &BTreeMap<String, String>,
) -> Result<(), (String, String)> {
    if env.is_empty() {
        return Ok(());
    }
    if !cfg.permissions.allow_session_env {
        return Err((
            "env".into(),
            "per-session environment variables are disabled on this node (permissions.allow_session_env = false)"
                .into(),
        ));
    }
    if env.len() > SESSION_ENV_MAX_ENTRIES {
        return Err(("env".into(), format!("at most {SESSION_ENV_MAX_ENTRIES} variables")));
    }
    for (k, v) in env {
        let field = format!("env.{k}");
        anycon_agent_api::env_key_allowed(k).map_err(|reason| (field.clone(), format!("{reason} (denylisted)")))?;
        if !anycon_agent_api::env_key_in_allowlist(k, &cfg.permissions.session_env_allow) {
            return Err((
                field,
                "not in permissions.session_env_allow; the node's operator must list the variables clients may set"
                    .into(),
            ));
        }
        if operator_sets(cfg, agent_id, k) {
            return Err((field, "set in the node's config (agents.env); it cannot be overridden per session".into()));
        }
        if v.contains('\0') || v.len() > SESSION_ENV_MAX_VALUE {
            return Err((field, "value must not contain NUL and must be at most 8 KiB".into()));
        }
    }
    Ok(())
}

/// 解析 `printenv -0` 输出。
pub fn parse_printenv0(raw: &[u8]) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for entry in raw.split(|b| *b == 0) {
        if entry.is_empty() {
            continue;
        }
        let s = String::from_utf8_lossy(entry);
        if let Some((k, v)) = s.split_once('=') {
            if !k.is_empty() && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
                out.insert(k.to_string(), v.to_string());
            }
        }
    }
    out
}

/// 环境变量表，键按 [`env_key_canonical`] 规范化（Windows 上统一大写）。
pub fn canonical_env(vars: impl IntoIterator<Item = (String, String)>) -> HashMap<String, String> {
    vars.into_iter().map(|(k, v)| (env_key_canonical(&k).into_owned(), v)).collect()
}

/// 剔除 `ENV_STRIP`（「我正在某个 agent 会话里」的标记）。**整个系统里只有这一处**剥离：adapters 不再自己剥，
/// 它们拿到的环境（探测和拉起都一样）已经是干净的。
fn strip(mut m: HashMap<String, String>) -> HashMap<String, String> {
    for k in ENV_STRIP {
        m.remove(*k);
    }
    m
}

async fn run_shell(shell: &str, flags: &str, timeout: Duration) -> Result<HashMap<String, String>, String> {
    let mut cmd = Command::new(shell);
    // macOS 的 BSD printenv 没有 -0（会报 illegal option），`env -0` 两边都有：先试 printenv，失败再退到 env
    cmd.arg(flags)
        .arg("printenv -0 2>/dev/null || env -0")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    let mut child = cmd.spawn().map_err(|e| format!("spawn {shell}: {e}"))?;
    let mut stdout = child.stdout.take().ok_or("no stdout")?;
    let work = async {
        let mut buf = Vec::new();
        stdout.read_to_end(&mut buf).await.map_err(|e| e.to_string())?;
        let status = child.wait().await.map_err(|e| e.to_string())?;
        Ok::<_, String>((buf, status))
    };
    match tokio::time::timeout(timeout, work).await {
        Err(_) => Err(format!("{shell} {flags}: timed out after {}s", timeout.as_secs())),
        Ok(Err(e)) => Err(e),
        Ok(Ok((buf, status))) => {
            let m = parse_printenv0(&buf);
            if m.is_empty() {
                Err(format!("{shell} {flags}: exit {:?}, no variables", status.code()))
            } else {
                Ok(m)
            }
        }
    }
}

/// 解析 daemon 环境。`use_login_shell = false` 时（以及在 Windows 上）直接用进程环境。
pub async fn resolve(use_login_shell: bool, timeout: Duration) -> DaemonEnv {
    let process_env = canonical_env(std::env::vars());
    if cfg!(windows) {
        // 从 Git Bash 里启动时 `SHELL` 是 `/usr/bin/bash` 这种 MSYS 路径，不能拿来用
        return DaemonEnv {
            base: Arc::new(strip(process_env)),
            source: EnvSource::Process,
            shell: None,
            warning: None,
        };
    }
    let shell = std::env::var("SHELL").ok().filter(|s| !s.is_empty());
    if !use_login_shell {
        return DaemonEnv { base: Arc::new(strip(process_env)), source: EnvSource::Process, shell, warning: None };
    }
    let Some(sh) = shell.clone() else {
        return DaemonEnv {
            base: Arc::new(strip(process_env)),
            source: EnvSource::Process,
            shell: None,
            warning: Some("$SHELL is not set; using the process environment".into()),
        };
    };
    let mut errors = Vec::new();
    match run_shell(&sh, "-ilc", timeout).await {
        Ok(m) => {
            return DaemonEnv {
                base: Arc::new(strip(m)),
                source: EnvSource::LoginShellInteractive,
                shell,
                warning: None,
            }
        }
        Err(e) => errors.push(e),
    }
    match run_shell(&sh, "-lc", timeout).await {
        Ok(m) => {
            return DaemonEnv {
                base: Arc::new(strip(m)),
                source: EnvSource::LoginShell,
                shell,
                warning: Some(format!("interactive login shell failed ({}); used non-interactive", errors.join("; "))),
            }
        }
        Err(e) => errors.push(e),
    }
    tracing::warn!(errors = ?errors, "could not resolve login-shell environment; falling back to the process environment");
    DaemonEnv {
        base: Arc::new(strip(process_env)),
        source: EnvSource::Process,
        shell,
        warning: Some(format!(
            "login shell environment unavailable ({}); using the process environment",
            errors.join("; ")
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    fn fake_shell(dir: &std::path::Path, name: &str, body: &str) -> String {
        use std::os::unix::fs::PermissionsExt;
        let p = dir.join(name);
        std::fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        p.to_string_lossy().into_owned()
    }

    #[test]
    fn parses_nul_separated() {
        let m = parse_printenv0(b"A=1\0B=two words\0C=\0=bad\0weird key=x\0PATH=/a:/b\0");
        assert_eq!(m.get("A").unwrap(), "1");
        assert_eq!(m.get("B").unwrap(), "two words");
        assert_eq!(m.get("C").unwrap(), "");
        assert_eq!(m.get("PATH").unwrap(), "/a:/b");
        assert!(!m.contains_key("weird key"));
        assert_eq!(m.len(), 4);
    }

    #[test]
    fn mirror_claude_filters_config_without_overwriting_daemon_environment() {
        let daemon = DaemonEnv {
            base: Arc::new(HashMap::from([
                ("PATH".into(), "daemon tools".into()),
                ("NODE_OPTIONS".into(), "daemon options".into()),
            ])),
            source: EnvSource::Process,
            shell: None,
            warning: None,
        };
        let mut cfg = Config::default();
        cfg.agents.env.insert("HTTPS_PROXY".into(), "shared proxy".into());
        cfg.agents.env.insert("GLOBAL_EXTRA".into(), "shared extra".into());
        let agent = cfg.agents.agent.get_mut("claude-code").unwrap();
        for key in [
            "HTTPS_PROXY",
            "http_proxy",
            "SSL_CERT_FILE",
            "NODE_EXTRA_CA_CERTS",
            "ANTHROPIC_BASE_URL",
            "CLAUDE_CODE_USE_BEDROCK",
            "CLAUDE_CODE_USE_VERTEX",
            "CLAUDE_CODE_USE_FOUNDRY",
            "AWS_PROFILE",
            "GOOGLE_APPLICATION_CREDENTIALS",
            "CLOUD_ML_REGION",
            "CLAUDE_CONFIG_DIR",
            "PATH",
            "NODE_OPTIONS",
            "AGENT_EXTRA",
        ] {
            agent.env.insert(key.into(), "agent config".into());
        }
        let normal = daemon.for_session(&cfg, "claude-code", Some("session"), &BTreeMap::new());
        let mirror = daemon.for_mirrored_agent(&cfg, "claude-code", &cfg.agents.agent["claude-code"].env, "mirror");
        assert_eq!(normal["PATH"], "agent config");
        assert_eq!(normal["GLOBAL_EXTRA"], "shared extra");
        assert_eq!(mirror["PATH"], "daemon tools");
        assert_eq!(mirror["NODE_OPTIONS"], "daemon options");
        assert_eq!(mirror["HTTPS_PROXY"], "agent config");
        assert_eq!(mirror[&*env_key_canonical("http_proxy")], "agent config");
        assert_eq!(mirror["AWS_PROFILE"], "agent config");
        assert_eq!(mirror["GOOGLE_APPLICATION_CREDENTIALS"], "agent config");
        assert_eq!(mirror["CLAUDE_CONFIG_DIR"], "agent config");
        assert_eq!(mirror[SESSION_ID_ENV], "mirror");
        assert!(!mirror.contains_key("GLOBAL_EXTRA"));
        assert!(!mirror.contains_key("AGENT_EXTRA"));
    }

    #[test]
    fn mirror_opencode_accepts_only_network_and_provider_configuration() {
        let daemon = DaemonEnv {
            base: Arc::new(HashMap::from([
                ("HOME".into(), "daemon home".into()),
                ("XDG_CONFIG_HOME".into(), "global config".into()),
                ("NODE_OPTIONS".into(), "daemon options".into()),
            ])),
            source: EnvSource::Process,
            shell: None,
            warning: None,
        };
        let mut cfg = Config::default();
        cfg.agents.env.insert("MINIMAX_API_KEY".into(), "shared key".into());
        cfg.agents.env.insert("EXTRA".into(), "ignored".into());
        let allowed = [
            "HTTP_PROXY",
            "https_proxy",
            "SSL_CERT_FILE",
            "SSL_CERT_DIR",
            "NODE_EXTRA_CA_CERTS",
            "CURL_CA_BUNDLE",
            "REQUESTS_CA_BUNDLE",
            "OPENAI_ENDPOINT",
            "ANTHROPIC_ENDPOINT",
            "OPENROUTER_ENDPOINT",
            "AWS_PROFILE",
            "GOOGLE_APPLICATION_CREDENTIALS",
            "AZURE_ENDPOINT",
            "MINIMAX_API_KEY",
            "PROVIDER_API_KEY",
            "PROVIDER_TOKEN",
            "PROVIDER_BASE_URL",
        ];
        let blocked = [
            "HOME",
            "XDG_CONFIG_HOME",
            "NODE_OPTIONS",
            "PATH",
            "BASH_ENV",
            "OPENCODE_CONFIG",
            "OPENCODE_CONFIG_CONTENT",
            "OPENCODE_SOME_TOKEN",
            "ANYCON_WORKSPACE_TOKEN",
        ];
        let agent_env = allowed.into_iter().chain(blocked).map(|k| (k.into(), "agent config".into())).collect();
        let mirror = daemon.for_mirrored_agent(&cfg, "opencode", &agent_env, "mirror");
        for key in allowed {
            assert_eq!(mirror[&*env_key_canonical(key)], "agent config", "{key}");
        }
        for key in blocked {
            assert_ne!(mirror.get(key).map(String::as_str), Some("agent config"), "{key}");
        }
        assert_eq!(mirror["HOME"], "daemon home");
        assert_eq!(mirror["XDG_CONFIG_HOME"], "global config");
        assert_eq!(mirror["NODE_OPTIONS"], "daemon options");
        assert!(!mirror.contains_key("EXTRA"));
        assert!(!mirror.contains_key(SESSION_ID_ENV));
        assert_eq!(mirror[AGENT_MARKER_ENV], "1");
    }

    // 注意：这些测试会改进程环境变量 SHELL，所以放在同一个测试里顺序执行。
    #[cfg(unix)]
    #[tokio::test]
    async fn login_shell_resolution_and_fallbacks() {
        let d = tempfile::tempdir().unwrap();
        // 1) 交互式登录 shell 成功；CLAUDECODE 被剔除
        let ok = fake_shell(
            d.path(),
            "shell-ok",
            r#"if [ "$1" = "-ilc" ]; then printf 'PATH=/fake/bin:/usr/bin\0FOO=from-shell\0CLAUDECODE=1\0CLAUDE_CODE_ENTRYPOINT=cli\0ANYCON_AGENT=1\0ANYCON_SESSION_ID=sess_x\0'; else exit 1; fi"#,
        );
        std::env::set_var("SHELL", &ok);
        let e = resolve(true, Duration::from_secs(5)).await;
        assert_eq!(e.source, EnvSource::LoginShellInteractive);
        assert_eq!(e.base.get("FOO").unwrap(), "from-shell");
        assert_eq!(e.path(), "/fake/bin:/usr/bin");
        assert!(!e.base.contains_key("CLAUDECODE"));
        assert!(!e.base.contains_key("CLAUDE_CODE_ENTRYPOINT"));
        // 从 anycon 会话里前台启动的 daemon，自身环境里的 ANYCON_AGENT 也不进 daemon 环境（探测用的环境不带它）；
        // 拉起 agent 时 `for_session` 再放回去
        assert!(!e.base.contains_key("ANYCON_AGENT"));
        assert!(!e.base.contains_key("ANYCON_SESSION_ID"));
        let cfg = Config::default();
        assert!(!e.for_agent(&cfg, "x").contains_key("ANYCON_AGENT"), "probes do not get the marker");
        assert_eq!(
            e.for_session(&cfg, "x", Some("sess_t"), &BTreeMap::new())["ANYCON_AGENT"],
            "1",
            "spawned agents do"
        );

        // 2) -ilc 失败、-lc 成功
        let second = fake_shell(
            d.path(),
            "shell-lc",
            r#"if [ "$1" = "-lc" ]; then printf 'FOO=lc\0PATH=/lc\0'; else exit 3; fi"#,
        );
        std::env::set_var("SHELL", &second);
        let e = resolve(true, Duration::from_secs(5)).await;
        assert_eq!(e.source, EnvSource::LoginShell);
        assert_eq!(e.base.get("FOO").unwrap(), "lc");
        assert!(e.warning.is_some());

        // 3) 两次都失败：退回进程环境并带警告
        let bad = fake_shell(d.path(), "shell-bad", "exit 1");
        std::env::set_var("SHELL", &bad);
        let e = resolve(true, Duration::from_secs(5)).await;
        assert_eq!(e.source, EnvSource::Process);
        assert!(e.warning.unwrap().contains("process environment"));

        // 4) 超时
        let slow = fake_shell(d.path(), "shell-slow", "sleep 5");
        std::env::set_var("SHELL", &slow);
        let t = std::time::Instant::now();
        let e = resolve(true, Duration::from_millis(300)).await;
        assert_eq!(e.source, EnvSource::Process);
        assert!(t.elapsed() < Duration::from_secs(4));

        // 5) 关闭登录 shell 解析
        let e = resolve(false, Duration::from_secs(1)).await;
        assert_eq!(e.source, EnvSource::Process);
    }

    /// Windows：不跑登录 shell，进程环境的键统一成大写；配置里换个大小写写的同名变量覆盖它，而不是并存。
    #[cfg(windows)]
    #[tokio::test]
    async fn windows_uses_the_process_environment_with_canonical_keys() {
        let env = resolve(true, Duration::from_secs(1)).await;
        assert_eq!(env.source, EnvSource::Process);
        assert!(env.base.contains_key("PATH"), "the Windows `Path` is stored as `PATH`");
        assert!(env.base.keys().all(|k| !k.bytes().any(|b| b.is_ascii_lowercase())));
        let mut cfg = Config::default();
        cfg.agents.env.insert("Path".into(), r"C:\tools".into());
        let m = env.for_agent(&cfg, "x");
        assert_eq!(m["PATH"], r"C:\tools");
        assert!(!m.contains_key("Path"));
    }

    #[test]
    fn layering_and_session_env_rules() {
        let base: HashMap<String, String> =
            [("PATH".to_string(), "/usr/bin".to_string()), ("A".to_string(), "base".to_string())].into();
        let env = DaemonEnv { base: Arc::new(base), source: EnvSource::Process, shell: None, warning: None };
        let mut cfg = Config::default();
        cfg.agents.env.insert("A".into(), "global".into());
        cfg.agents.env.insert("G".into(), "g".into());
        let mut ac = anycon_agent_api::AdapterConfig { enabled: true, ..Default::default() };
        ac.env.insert("A".into(), "agent".into());
        cfg.agents.agent.insert("x".into(), ac);
        let m = env.for_agent(&cfg, "x");
        assert_eq!(m["A"], "agent");
        assert_eq!(m["G"], "g");
        assert_eq!(env.for_agent(&cfg, "other")["A"], "global");

        // 默认关闭：任何非空 env 都被拒绝，且不会进子进程环境
        let mut sess = BTreeMap::new();
        sess.insert("FOO".to_string(), "bar".to_string());
        let (field, _) = validate_session_env(&cfg, "x", &sess).unwrap_err();
        assert_eq!(field, "env");
        assert!(!env.for_session(&cfg, "x", Some("sess_t"), &sess).contains_key("FOO"));
        assert!(validate_session_env(&cfg, "x", &BTreeMap::new()).is_ok());

        // 开关打开了、允许列表还是空：一个都不行，reason 指向允许列表
        cfg.permissions.allow_session_env = true;
        let (field, reason) = validate_session_env(&cfg, "x", &sess).unwrap_err();
        assert_eq!(field, "env.FOO");
        assert!(reason.contains("session_env_allow"), "{reason}");
        assert!(
            !env.for_session(&cfg, "x", Some("sess_t"), &sess).contains_key("FOO"),
            "defence in depth: not in the allowlist"
        );

        // 列进允许列表（精确名或 PREFIX_*）之后：合规的键通过，不在列表里的仍然不行
        cfg.permissions.session_env_allow = vec!["FOO".into(), "FEATURE_*".into()];
        assert!(validate_session_env(&cfg, "x", &sess).is_ok());
        assert_eq!(env.for_session(&cfg, "x", Some("sess_t"), &sess)["FOO"], "bar");
        let feature: BTreeMap<String, String> = [("FEATURE_X".to_string(), "1".to_string())].into();
        assert!(validate_session_env(&cfg, "x", &feature).is_ok());
        // Windows 的变量名不区分大小写：`feature_x` 就是 `FEATURE_X`，在允许列表里
        let rejected: &[&str] =
            if cfg!(windows) { &["OTHER", "FOO2", "FEATURE"] } else { &["OTHER", "FOO2", "feature_x", "FEATURE"] };
        for k in rejected {
            let e: BTreeMap<String, String> = [(k.to_string(), "v".to_string())].into();
            let (field, reason) = validate_session_env(&cfg, "x", &e).unwrap_err();
            assert_eq!(field, format!("env.{k}"));
            assert!(reason.contains("not in permissions.session_env_allow"), "{k}: {reason}");
        }

        // 即使运维把它们都写进了允许列表：运维配置过的键、受保护的键、黑名单键（含已知能执行代码的那些）仍然不行
        cfg.permissions.session_env_allow = [
            "A",
            "G",
            "PATH",
            "ANYCON_*",
            "BAD KEY",
            "1ABC",
            "SHELLOPTS",
            "PS4",
            "LESSOPEN",
            "LUA_INIT",
            "npm_config_registry",
            "RUSTC_WRAPPER",
        ]
        .map(String::from)
        .to_vec();
        for (k, why) in [
            ("A", "set in the node's config"),
            ("G", "set in the node's config"),
            ("PATH", "may not be set per session"),
            ("ANYCON_X", "ANYCON_"),
            ("BAD KEY", "invalid variable name"),
            ("1ABC", "invalid variable name"),
            ("SHELLOPTS", "may not be set per session"),
            ("PS4", "may not be set per session"),
            ("LESSOPEN", "may not be set per session"),
            ("LUA_INIT", "may not be set per session"),
            ("npm_config_registry", "may not be set per session"),
            ("RUSTC_WRAPPER", "may not be set per session"),
        ] {
            let e: BTreeMap<String, String> = [(k.to_string(), "v".to_string())].into();
            let (field, reason) = validate_session_env(&cfg, "x", &e).unwrap_err();
            assert_eq!(field, format!("env.{k}"));
            assert!(reason.contains(why), "{k}: {reason}");
            // 防御：即使绕过校验，for_session 也不会放行
            let m = env.for_session(&cfg, "x", Some("sess_t"), &e);
            assert_ne!(m.get(k).map(String::as_str), Some("v"), "{k}");
        }
        cfg.permissions.session_env_allow = vec!["A".into(), "G".into(), "OK".into(), "K*".into()];
        // 另一个 agent 没有配置 A 的覆盖，但 G（全局）仍然受保护
        let e: BTreeMap<String, String> = [("G".to_string(), "v".to_string())].into();
        assert!(validate_session_env(&cfg, "other", &e).is_err());
        let e: BTreeMap<String, String> = [("A".to_string(), "v".to_string())].into();
        assert!(validate_session_env(&cfg, "other", &e).is_err(), "A is in agents.env");
        // 值里的 NUL、过多的键
        let e: BTreeMap<String, String> = [("OK".to_string(), "a\0b".to_string())].into();
        assert!(validate_session_env(&cfg, "x", &e).is_err());
        let many: BTreeMap<String, String> = (0..65).map(|i| (format!("K{i}"), "v".to_string())).collect();
        assert_eq!(validate_session_env(&cfg, "x", &many).unwrap_err().0, "env");
    }

    /// 拉起 agent 的环境里有 `ANYCON_AGENT=1`，而且谁都覆盖不了：daemon 自己的环境、`agents.env`、`agents.<id>.env`、会话 env
    /// （含运维把 `ANYCON_*` 写进允许列表的情形）。
    #[test]
    fn spawned_agents_carry_the_marker_and_nothing_can_override_it() {
        let base: HashMap<String, String> =
            [("PATH".to_string(), "/usr/bin".to_string()), (AGENT_MARKER_ENV.to_string(), "from-parent".to_string())]
                .into();
        let env = DaemonEnv { base: Arc::new(base), source: EnvSource::Process, shell: None, warning: None };
        let mut cfg = Config::default();
        let none = BTreeMap::new();
        assert_eq!(
            env.for_session(&cfg, "x", Some("sess_t"), &none)[AGENT_MARKER_ENV],
            AGENT_MARKER_VALUE,
            "daemon env"
        );

        cfg.agents.env.insert(AGENT_MARKER_ENV.into(), "0".into());
        let mut ac = anycon_agent_api::AdapterConfig { enabled: true, ..Default::default() };
        ac.env.insert(AGENT_MARKER_ENV.into(), "0".into());
        cfg.agents.agent.insert("x".into(), ac);
        assert_eq!(
            env.for_session(&cfg, "x", Some("sess_t"), &none)[AGENT_MARKER_ENV],
            AGENT_MARKER_VALUE,
            "agents.env"
        );

        // 会话 env：默认关闭、开启后也不过黑名单
        let sess: BTreeMap<String, String> = [(AGENT_MARKER_ENV.to_string(), "0".to_string())].into();
        assert_eq!(
            env.for_session(&cfg, "x", Some("sess_t"), &sess)[AGENT_MARKER_ENV],
            AGENT_MARKER_VALUE,
            "env disabled"
        );
        cfg.permissions.allow_session_env = true;
        cfg.permissions.session_env_allow = vec![AGENT_MARKER_ENV.into(), "ANYCON_*".into()];
        assert!(validate_session_env(&cfg, "other", &sess).is_err(), "ANYCON_ is on the denylist");
        assert_eq!(
            env.for_session(&cfg, "x", Some("sess_t"), &sess)[AGENT_MARKER_ENV],
            AGENT_MARKER_VALUE,
            "even if it slipped through"
        );
        assert_eq!(env.for_session(&cfg, "other", Some("sess_t"), &sess)[AGENT_MARKER_ENV], AGENT_MARKER_VALUE);
    }

    /// `ANYCON_SESSION_ID` 和 `ANYCON_AGENT` 一样：拉起 agent 时注入，daemon 自己的环境、`agents.env`、会话 env 都覆盖不了；
    /// 探测用的环境（`for_agent`）里没有它。
    #[test]
    fn spawned_agents_carry_their_session_id_and_nothing_can_override_it() {
        let base: HashMap<String, String> =
            [("PATH".to_string(), "/usr/bin".to_string()), (SESSION_ID_ENV.to_string(), "sess_parent".to_string())]
                .into();
        let env = DaemonEnv { base: Arc::new(base), source: EnvSource::Process, shell: None, warning: None };
        let mut cfg = Config::default();
        let none = BTreeMap::new();
        assert_eq!(env.for_session(&cfg, "x", Some("sess_mine"), &none)[SESSION_ID_ENV], "sess_mine", "daemon env");

        cfg.agents.env.insert(SESSION_ID_ENV.into(), "sess_evil".into());
        let mut ac = anycon_agent_api::AdapterConfig { enabled: true, ..Default::default() };
        ac.env.insert(SESSION_ID_ENV.into(), "sess_evil".into());
        cfg.agents.agent.insert("x".into(), ac);
        assert_eq!(env.for_session(&cfg, "x", Some("sess_mine"), &none)[SESSION_ID_ENV], "sess_mine", "agents.env");

        cfg.permissions.allow_session_env = true;
        cfg.permissions.session_env_allow = vec![SESSION_ID_ENV.into(), "ANYCON_*".into()];
        let sess: BTreeMap<String, String> = [(SESSION_ID_ENV.to_string(), "sess_evil".to_string())].into();
        assert!(validate_session_env(&cfg, "other", &sess).is_err(), "ANYCON_ is on the denylist");
        assert_eq!(env.for_session(&cfg, "other", Some("sess_mine"), &sess)[SESSION_ID_ENV], "sess_mine");

        // 一个进程服务多个会话的 agent（ACP）不放会话 id，`ANYCON_AGENT` 照放；父进程继承来的那个也不会漏进去
        let shared = env.for_session(&cfg, "other", None, &none);
        assert!(!shared.contains_key(SESSION_ID_ENV), "{shared:?}");
        assert_eq!(shared[AGENT_MARKER_ENV], AGENT_MARKER_VALUE);

        // 探测环境里没有会话 id（也不带上从父进程继承来的那个，见 `ENV_STRIP`）
        let probe_base = strip([(SESSION_ID_ENV.to_string(), "sess_parent".to_string())].into());
        assert!(!probe_base.contains_key(SESSION_ID_ENV));
    }
}
