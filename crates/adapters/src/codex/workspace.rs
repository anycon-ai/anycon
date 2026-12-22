//! Codex 镜像运行的私有 CODEX_HOME、登录凭证和工作区配置。

use std::collections::HashMap;
use std::fs::{self, DirBuilder, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use anycon_agent_api::{
    default_validate, env_home, env_key_canonical, AdapterConfig, AdapterError, Result, SpawnRequest, WorkspaceBinding,
    WorkspaceServer,
};
use anycon_protocol::{AgentInfo, SessionSettings};
use serde_json::{json, Value};
use toml_edit::{value, Array, DocumentMut, Item, Table};

use super::rpc::{Incoming, RpcClient, RpcFailure};
use crate::common::JsonlChild;

pub const HOME_DIR: &str = "codex-home";
pub(super) const HOME_ENV: &str = "CODEX_HOME";
pub(super) const SERVER: &str = "workspace";
pub const UNSUPPORTED_MIRROR: &str = "This version of Codex cannot be mirrored";
/// 等工作区 server 就绪的上限。比握手的 30 秒短，超时的时候报出来的是 Codex 的原因。
const SERVER_STARTUP_SECS: i64 = 20;
const AUTH: &str = "auth.json";
const CONFIG: &str = "config.toml";
const FEATURES: &[(&str, bool)] = &[
    ("shell_tool", false),
    ("apps", false),
    ("image_generation", false),
    ("plugins", false),
    ("skill_search", false),
    ("skill_catalog_deltas", false),
];
/// 上游连功能一起删掉的开关：注册表里标 `removed` 或者已经没有这一项都行，还在用的版本照样要求关掉。
/// 别的开关变成 `removed` 可能是功能转成了常开、关不掉，要先核对上游源码再加进来。
/// `skill_search` 是影子排序和埋点，0.179 里已经删除。
const RETIRED_FEATURES: &[&str] = &["skill_search"];
const PATH_OVERRIDES: &[&str] = &[
    "CODEX_SQLITE_HOME",
    "CODEX_ROLLOUT_TRACE_ROOT",
    "CODEX_PLUGIN_METRICS_OUTPUT",
    "CODEX_TUI_SESSION_LOG_PATH",
    "CODEX_MANAGED_PACKAGE_ROOT",
    "CODEX_APP_SERVER_TEST_USER_CONFIG_FILE",
];
// 按私有 auth.json 找到这次拉起的进程和副本。检查、替换和注销在同一把锁内完成。
static AUTH_COPIES: LazyLock<Mutex<HashMap<PathBuf, RunningAuthCopy>>> = LazyLock::new(Default::default);

pub(super) fn settings(
    settings: &SessionSettings,
    config: &AdapterConfig,
    info: &AgentInfo,
) -> Result<SessionSettings> {
    let mut selected = SessionSettings {
        model: settings.model.clone().or_else(|| {
            config
                .default_model
                .clone()
                .or_else(|| info.models.iter().find(|model| model.default).map(|m| m.id.clone()))
        }),
        thinking: settings.thinking.clone(),
        ..Default::default()
    };
    validate_mirror_settings(info, &selected)?;
    selected.mode = Some(super::process::MODE_READ_ONLY.into());
    Ok(selected)
}

/// 按探测到的模型表校验镜像端送来的模型和思考等级。
pub fn validate_mirror_settings(info: &AgentInfo, settings: &SessionSettings) -> Result<()> {
    let mut catalog = info.clone();
    catalog.allow_custom_model = false;
    let model_settings =
        SessionSettings { model: settings.model.clone(), thinking: settings.thinking.clone(), ..Default::default() };
    default_validate(&catalog, &model_settings)?;
    if model_settings.model.is_none() && model_settings.thinking.is_some() {
        return Err(AdapterError::InvalidSettings {
            field: "thinking".into(),
            reason: "no model in the probed catalog to validate thinking against".into(),
        });
    }
    Ok(())
}

pub(super) fn launch_env(env: &mut HashMap<String, String>, home: &Path, server: &WorkspaceServer) {
    env.extend(server.env.clone());
    env.retain(|key, _| {
        let key = env_key_canonical(key);
        key != HOME_ENV && !PATH_OVERRIDES.contains(&key.as_ref())
    });
    env.insert(HOME_ENV.into(), home.to_string_lossy().into_owned());
}

fn unsupported() -> AdapterError {
    AdapterError::UnsupportedVersion(UNSUPPORTED_MIRROR.into())
}

pub(super) async fn verify_config(
    rpc: &RpcClient,
    cwd: &Path,
    server: &WorkspaceServer,
    timeout: Duration,
) -> Result<()> {
    const CONFIG_READ: &str = "config/read";
    const FEATURE_LIST: &str = "experimentalFeature/list";
    let response = rpc
        .request(CONFIG_READ, json!({"cwd": cwd, "includeLayers": false}), timeout)
        .await
        .map_err(|error| request_failed(CONFIG_READ, error))?;
    verify_config_values(&response["config"], server).map_err(|mismatch| mismatch.warn(CONFIG_READ))?;
    // config/read 也会回显未被识别的特性键。再核对 Codex 注册表中真正识别的开关及其状态。
    let response = rpc
        .request(FEATURE_LIST, json!({"limit": 200}), timeout)
        .await
        .map_err(|error| request_failed(FEATURE_LIST, error))?;
    verify_feature_list(&response["data"]).map_err(|mismatch| mismatch.warn(FEATURE_LIST))
}

fn request_failed(request: &'static str, error: RpcFailure) -> AdapterError {
    let reason = match error {
        RpcFailure::Timeout => "timeout",
        RpcFailure::Closed => "closed",
        RpcFailure::Rpc(_) => "rpc_error",
    };
    tracing::warn!(agent = super::ID, request, check = "request", reason, "mirror verification failed");
    unsupported()
}

#[derive(Debug, PartialEq, Eq)]
enum Mismatch {
    Field(&'static str),
    McpCount(usize),
    Feature { name: &'static str, actual: Option<bool>, reason: &'static str },
}

impl Mismatch {
    fn warn(self, request: &'static str) -> AdapterError {
        // 配置对象可能包含凭据。只记固定字段、计数和已知开关的布尔值。
        match self {
            Self::Field(check) => {
                tracing::warn!(agent = super::ID, request, check, "mirror verification failed");
            }
            Self::McpCount(actual) => {
                tracing::warn!(
                    agent = super::ID,
                    request,
                    check = "mcp_servers.count",
                    actual,
                    expected = 1,
                    "mirror verification failed"
                );
            }
            Self::Feature { name, actual, reason } => {
                tracing::warn!(agent = super::ID, request, check = "features", feature = name, actual = ?actual, reason,
                    "mirror verification failed");
            }
        }
        unsupported()
    }
}

fn verify_config_values(config: &Value, server: &WorkspaceServer) -> std::result::Result<(), Mismatch> {
    let servers = config["mcp_servers"].as_object().ok_or(Mismatch::Field("mcp_servers"))?;
    if servers.len() != 1 {
        return Err(Mismatch::McpCount(servers.len()));
    }
    let workspace = servers.get(SERVER).ok_or(Mismatch::Field("mcp_servers.workspace"))?;
    for (check, matches) in [
        ("web_search", config["web_search"] == "disabled"),
        ("project_root_markers", config["project_root_markers"] == json!([])),
        ("project_doc_max_bytes", config["project_doc_max_bytes"] == 0),
        ("skills.include_instructions", config["skills"]["include_instructions"] == false),
        ("skills.bundled.enabled", config["skills"]["bundled"]["enabled"] == false),
        ("mcp_servers.workspace.enabled", workspace["enabled"] == true),
        ("mcp_servers.workspace.command", workspace["command"] == server.command.to_string_lossy().as_ref()),
        ("mcp_servers.workspace.args", workspace["args"] == json!(server.args)),
        ("mcp_servers.workspace.env_vars", workspace["env_vars"] == json!(env_var_names(server))),
        ("mcp_servers.workspace.env", workspace["env"].is_null()),
        ("mcp_servers.workspace.default_tools_approval_mode", workspace["default_tools_approval_mode"] == "approve"),
        ("mcp_servers.workspace.required", workspace["required"] == true),
    ] {
        if !matches {
            return Err(Mismatch::Field(check));
        }
    }
    for &(name, enabled) in FEATURES {
        let actual = config["features"][name].as_bool();
        if actual != Some(enabled) {
            return Err(Mismatch::Feature { name, actual, reason: "enabled" });
        }
    }
    Ok(())
}

fn verify_feature_list(data: &Value) -> std::result::Result<(), Mismatch> {
    let features = data.as_array().ok_or(Mismatch::Field("data"))?;
    for &(name, enabled) in FEATURES {
        let mut named = features.iter().filter(|feature| feature["name"] == name);
        let retired = RETIRED_FEATURES.contains(&name);
        let Some(first) = named.next() else {
            if retired {
                continue;
            }
            return Err(Mismatch::Feature { name, actual: None, reason: "missing" });
        };
        let mut matching = std::iter::once(first).chain(named).filter(|feature| feature["enabled"] == enabled);
        let Some(first_match) = matching.next() else {
            return Err(Mismatch::Feature { name, actual: first["enabled"].as_bool(), reason: "enabled" });
        };
        if !std::iter::once(first_match).chain(matching).any(|feature| match feature["stage"].as_str() {
            Some("stable" | "underDevelopment" | "experimental" | "beta") => true,
            Some("removed") => retired,
            _ => false,
        }) {
            return Err(Mismatch::Feature { name, actual: Some(enabled), reason: "stage" });
        }
    }
    Ok(())
}

fn env_var_names(server: &WorkspaceServer) -> Vec<&str> {
    let mut names: Vec<_> = server.env.keys().map(String::as_str).collect();
    names.sort_unstable();
    names
}

pub(super) fn prompt(workspace: &WorkspaceBinding) -> Result<String> {
    let context = &workspace.context;
    crate::common::workspace::prompt(
        context,
        "mcp__workspace__",
        context.agents_md.as_deref().or(context.claude_md.as_deref()),
        "a scratch directory",
        Some(
            "The local sandbox is read-only on purpose. That restriction applies to this machine only: the project on \
             the other machine is writable, and the workspace Write, Edit and Shell tools are not limited by it. Do not \
             use apply_patch. It writes to the local machine and will be rejected. Use the workspace Edit or Write \
             tool to change files.",
        ),
    )
}

pub(super) async fn prepare(req: &SpawnRequest, workspace: &WorkspaceBinding) -> Result<(PathBuf, Option<AuthCopy>)> {
    if !workspace.server.command.is_absolute() {
        return Err(AdapterError::Spawn("anycon workspace server executable was not found".into()));
    }
    let user_home =
        req.env.get(HOME_ENV).filter(|path| !path.is_empty()).map(PathBuf::from).or_else(|| {
            env_home(&req.env).map(PathBuf::from).or_else(std::env::home_dir).map(|home| home.join(".codex"))
        });
    let error = |e| AdapterError::Spawn(format!("could not prepare private Codex home: {e}"));
    let home = mirror_home(&req.cwd).map_err(error)?;
    prepare_home(&home, user_home.as_deref(), &workspace.server, symlink_auth, hard_link_auth).await.map_err(error)
}

fn mirror_home(cwd: &Path) -> io::Result<PathBuf> {
    Ok(std::path::absolute(cwd)?.join(HOME_DIR))
}

async fn prepare_home(
    home: &Path,
    user_home: Option<&Path>,
    server: &WorkspaceServer,
    symlink: impl FnOnce(&Path, &Path) -> io::Result<()>,
    hard_link: impl FnOnce(&Path, &Path) -> io::Result<()>,
) -> io::Result<(PathBuf, Option<AuthCopy>)> {
    let private = home.join(AUTH);
    flush_auth(&private).await?;
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut builder = DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    match builder.create(home) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
            if !fs::symlink_metadata(home)?.is_dir() {
                return Err(e);
            }
        }
        Err(e) => return Err(e),
    }

    let config = config(user_home, server);
    write_private(&home.join(CONFIG), config.to_string().as_bytes(), None)?;
    let user_auth = user_home.map(|dir| std::path::absolute(dir.join(AUTH))).transpose()?;
    let auth = prepare_auth(private, user_auth, symlink, hard_link)?;
    Ok((home.to_owned(), auth))
}

fn config(user_home: Option<&Path>, server: &WorkspaceServer) -> DocumentMut {
    let mut config = DocumentMut::new();
    config["web_search"] = value("disabled");
    config["project_root_markers"] = value(Array::new());
    config["project_doc_max_bytes"] = value(0);
    let features = FEATURES.iter().map(|&(key, enabled)| (key, value(enabled))).collect();
    config["features"] = Item::Table(features);

    // app-server 注册了宿主 skill provider，0.171 仍会扫描本机 skill。关闭发给模型的自动指令和自带 skill。
    config["skills"] = Item::Table(Table::new());
    config["skills"]["include_instructions"] = value(false);
    config["skills"]["bundled"] = Item::Table(Table::new());
    config["skills"]["bundled"]["enabled"] = value(false);

    let mut mcp = Table::new();
    mcp["command"] = value(server.command.to_string_lossy().into_owned());
    mcp["args"] = value(server.args.iter().map(String::as_str).collect::<Array>());
    mcp["default_tools_approval_mode"] = value("approve");
    // 不设这一项时，server 没赶在第一次请求模型之前就绪，Codex 不会等它，那一轮就没有工作区工具。
    mcp["required"] = value(true);
    mcp["startup_timeout_sec"] = value(SERVER_STARTUP_SECS);
    mcp["env_vars"] = value(env_var_names(server).into_iter().collect::<Array>());
    let mut servers = Table::new();
    servers.set_implicit(true);
    servers[SERVER] = Item::Table(mcp);
    config["mcp_servers"] = Item::Table(servers);

    if let Some(path) = user_home.map(|home| home.join(CONFIG)) {
        match fs::read_to_string(path).map(|text| text.parse::<DocumentMut>()) {
            Ok(Ok(mut user)) => {
                // 模型提供方是唯一从用户 TOML 带进来的配置。表原样保留，包括用户为登录配置的命令或路径。
                for key in ["model_provider", "model_providers"] {
                    if let Some(item) = user.remove(key) {
                        config[key] = item;
                    }
                }
            }
            Ok(Err(_)) => tracing::warn!("could not parse user Codex config"),
            Err(e) if e.kind() == io::ErrorKind::InvalidData => tracing::warn!("could not parse user Codex config"),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(_) => tracing::warn!("could not read user Codex config"),
        }
    }
    config
}

#[cfg(unix)]
fn symlink_auth(source: &Path, dest: &Path) -> io::Result<()> {
    std::os::unix::fs::symlink(source, dest)
}

#[cfg(windows)]
fn symlink_auth(source: &Path, dest: &Path) -> io::Result<()> {
    std::os::windows::fs::symlink_file(source, dest)
}

fn hard_link_auth(source: &Path, dest: &Path) -> io::Result<()> {
    // 用户的 auth.json 也可能是符号链接。硬链接要指向它的目标文件。
    fs::hard_link(dunce::canonicalize(source)?, dest)
}

fn prepare_auth(
    private: PathBuf,
    source: Option<PathBuf>,
    symlink: impl FnOnce(&Path, &Path) -> io::Result<()>,
    hard_link: impl FnOnce(&Path, &Path) -> io::Result<()>,
) -> io::Result<Option<AuthCopy>> {
    match fs::remove_file(&private) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    let Some(source) = source else { return Ok(None) };
    match fs::metadata(&source) {
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    }
    if symlink(&source, &private).is_ok() || hard_link(&source, &private).is_ok() {
        return Ok(None);
    }
    let original = fs::read(&source)?;
    write_private(&private, &original, None)?;
    Ok(Some(AuthCopy { source, private, original }))
}

/// 两种链接都建不了时用副本。original 随成功写回推进，外部登录更改过的文件则保留。
pub(super) struct AuthCopy {
    source: PathBuf,
    private: PathBuf,
    original: Vec<u8>,
}

struct RunningAuthCopy {
    child: Arc<JsonlChild>,
    copy: AuthCopy,
}

impl AuthCopy {
    fn refresh(&mut self) -> io::Result<()> {
        let updated = match fs::read(&self.private) {
            Ok(bytes) if bytes != self.original => bytes,
            Ok(_) => return Ok(()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e),
        };
        // 解析用户自己的链接，原子替换实际文件，保留链接本身。
        let target = match dunce::canonicalize(&self.source) {
            Ok(path) => path,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e),
        };
        // 其他登录改过原件时无需创建临时文件。rename 前再检查一次。
        match fs::read(&target) {
            Ok(bytes) if bytes == self.original => {
                if write_private(&target, &updated, Some(&self.original))? {
                    self.original = updated;
                }
            }
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        Ok(())
    }
}

pub(super) fn register_auth(copy: AuthCopy, child: Arc<JsonlChild>) -> PathBuf {
    let private = copy.private.clone();
    AUTH_COPIES.lock().expect("Codex auth copies lock").insert(private.clone(), RunningAuthCopy { child, copy });
    private
}

async fn write_back(private: &Path, child: &Arc<JsonlChild>, finished: bool) -> io::Result<()> {
    let (private, child) = (private.to_owned(), child.clone());
    tokio::task::spawn_blocking(move || {
        let mut copies = AUTH_COPIES.lock().expect("Codex auth copies lock");
        if let Some(running) = copies.get_mut(&private) {
            // 已注销的旧读任务不能读到同一路径下下次拉起的凭证。
            if Arc::ptr_eq(&running.child, &child) {
                running.copy.refresh()?;
                if finished {
                    copies.remove(&private);
                }
            }
        }
        Ok(())
    })
    .await?
}

pub(super) async fn write_back_on_event(private: &Path, child: &Arc<JsonlChild>, incoming: Option<&Incoming>) {
    let finished = incoming.is_none();
    if finished || matches!(incoming, Some(Incoming::Notification { method, .. }) if method == "turn/completed") {
        if let Err(error) = write_back(private, child, finished).await {
            tracing::warn!(kind = ?error.kind(), "could not write back refreshed Codex credentials");
        }
    }
}

/// 先等已请求退出的进程停下，再检查凭证副本。替换或清理目录的调用者要等这一步返回。
pub async fn flush_mirror_auth(run: &Path) -> io::Result<()> {
    flush_auth(&mirror_home(run)?.join(AUTH)).await
}

async fn flush_auth(private: &Path) -> io::Result<()> {
    let child = AUTH_COPIES.lock().expect("Codex auth copies lock").get(private).map(|running| running.child.clone());
    if let Some(child) = child {
        if child.wait_exit(Duration::from_secs(5)).await.is_none() {
            return Err(io::Error::new(io::ErrorKind::TimedOut, "Codex is still using its credentials"));
        }
        write_back(private, &child, true).await?;
    }
    Ok(())
}

fn write_private(path: &Path, bytes: &[u8], expected: Option<&[u8]>) -> io::Result<bool> {
    let temp = path.with_file_name(format!(".anycon-{}.tmp", uuid::Uuid::new_v4()));
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&temp)?;
    let result = file.write_all(bytes).and_then(|()| file.sync_all());
    drop(file);
    let result = result.and_then(|()| {
        if let Some(expected) = expected {
            match fs::read(path) {
                Ok(current) if current == expected => {}
                Ok(_) => return Ok(false),
                Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
                Err(e) => return Err(e),
            }
        }
        fs::rename(&temp, path).map(|()| true)
    });
    if !matches!(result, Ok(true)) {
        let _ = fs::remove_file(&temp);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mirror_config_reports_the_field_that_did_not_match() {
        let server = WorkspaceServer {
            command: PathBuf::from("anycon"),
            args: vec!["workspace-mcp".into()],
            ..Default::default()
        };
        let config = json!({
            "web_search": "disabled", "project_root_markers": [], "project_doc_max_bytes": 0,
            "skills": {"include_instructions": false, "bundled": {"enabled": false}},
            "mcp_servers": {"workspace": {"enabled": true, "command": "anycon", "args": ["workspace-mcp"],
                "env_vars": [], "default_tools_approval_mode": "approve", "required": true}},
            "features": FEATURES.iter().map(|&(name, enabled)| (name.to_owned(), json!(enabled))).collect::<serde_json::Map<_, _>>(),
        });
        assert_eq!(verify_config_values(&config, &server), Ok(()));

        let mut effective = config.clone();
        effective["web_search"] = json!("live");
        assert_eq!(verify_config_values(&effective, &server), Err(Mismatch::Field("web_search")));

        let mut effective = config.clone();
        effective["mcp_servers"]["workspace"]["args"] = json!([]);
        assert_eq!(verify_config_values(&effective, &server), Err(Mismatch::Field("mcp_servers.workspace.args")));

        let mut effective = config;
        effective["mcp_servers"]["other"] = json!({});
        assert_eq!(verify_config_values(&effective, &server), Err(Mismatch::McpCount(2)));
    }

    #[test]
    fn mirror_feature_list_reports_the_known_name_and_actual_state() {
        let features = FEATURES
            .iter()
            .map(|&(name, enabled)| json!({"name": name, "enabled": enabled, "stage": "stable"}))
            .collect::<Vec<_>>();
        assert_eq!(verify_feature_list(&json!(features)), Ok(()));

        let mut list = features.clone();
        list[0]["enabled"] = json!(true);
        assert_eq!(
            verify_feature_list(&json!(list)),
            Err(Mismatch::Feature { name: "shell_tool", actual: Some(true), reason: "enabled" })
        );

        let mut list = features.clone();
        list[0]["stage"] = json!("removed");
        assert_eq!(
            verify_feature_list(&json!(list)),
            Err(Mismatch::Feature { name: "shell_tool", actual: Some(false), reason: "stage" })
        );

        // 0.179 的样子：`skill_search` 的功能删掉了，开关标 `removed`；以后连这一项都没有也行，但不能是开着的
        let at = FEATURES.iter().position(|&(name, _)| name == "skill_search").unwrap();
        let mut list = features;
        list[at]["stage"] = json!("removed");
        assert_eq!(verify_feature_list(&json!(list)), Ok(()));
        list[at]["enabled"] = json!(true);
        assert_eq!(
            verify_feature_list(&json!(list)),
            Err(Mismatch::Feature { name: "skill_search", actual: Some(true), reason: "enabled" })
        );
        list.remove(at);
        assert_eq!(verify_feature_list(&json!(list)), Ok(()));
    }

    fn no_link(_: &Path, _: &Path) -> io::Result<()> {
        Err(io::ErrorKind::PermissionDenied.into())
    }

    #[cfg(unix)]
    #[test]
    fn uses_a_symlink_without_trying_a_hard_link() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("user-auth.json");
        let private = dir.path().join(AUTH);
        fs::write(&source, b"original credentials").unwrap();
        let copy = prepare_auth(private.clone(), Some(source.clone()), symlink_auth, |_, _| {
            panic!("a successful symlink should be used");
        })
        .unwrap();
        assert!(copy.is_none());
        assert_eq!(fs::read_link(private).unwrap(), source);
    }

    #[test]
    fn uses_a_hard_link_when_symlinks_are_unavailable() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("user-auth.json");
        let private = dir.path().join(AUTH);
        fs::write(&source, b"original credentials").unwrap();
        assert!(prepare_auth(private.clone(), Some(source.clone()), no_link, hard_link_auth).unwrap().is_none());
        assert!(fs::symlink_metadata(&private).unwrap().is_file());
        fs::write(private, b"refreshed credentials").unwrap();
        assert_eq!(fs::read(source).unwrap(), b"refreshed credentials");
    }

    #[test]
    fn copied_credentials_are_written_back_only_if_refreshed_and_still_present() {
        let user = tempfile::tempdir().unwrap();
        let run = tempfile::tempdir().unwrap();
        let source = user.path().join(AUTH);
        let private = run.path().join(AUTH);
        fs::write(&source, b"original credentials").unwrap();
        let prepare = || prepare_auth(private.clone(), Some(source.clone()), no_link, no_link).unwrap().unwrap();

        let mut copy = prepare();
        assert!(fs::symlink_metadata(&private).unwrap().is_file());
        assert_eq!(fs::read(&private).unwrap(), b"original credentials");
        copy.refresh().unwrap();
        assert_eq!(fs::read(&source).unwrap(), b"original credentials");

        let mut copy = prepare();
        // 持有旧文件的读句柄可以区分原地改写和 rename。Windows 的 Rust 文件句柄默认允许删除共享。
        let mut old_file = fs::File::open(&source).unwrap();
        fs::write(&private, b"refreshed credentials").unwrap();
        copy.refresh().unwrap();
        let mut previous = String::new();
        io::Read::read_to_string(&mut old_file, &mut previous).unwrap();
        assert_eq!(previous, "original credentials");
        assert_eq!(fs::read(&source).unwrap(), b"refreshed credentials");
        drop(old_file);
        assert_eq!(fs::read_dir(user.path()).unwrap().count(), 1);

        let mut copy = prepare();
        fs::write(&source, b"new login").unwrap();
        fs::write(&private, b"stale refresh").unwrap();
        copy.refresh().unwrap();
        assert_eq!(fs::read(&source).unwrap(), b"new login");

        let mut copy = prepare();
        fs::remove_file(&source).unwrap();
        fs::write(&private, b"late refresh").unwrap();
        copy.refresh().unwrap();
        assert!(!source.exists());
        let copy = prepare_auth(private.clone(), Some(source), no_link, no_link).unwrap();
        assert!(copy.is_none());
        assert!(!private.exists());
    }

    #[cfg(unix)]
    async fn active_copy(run: &Path, user: &Path) -> (PathBuf, Arc<JsonlChild>) {
        let (home, copy) =
            prepare_home(&mirror_home(run).unwrap(), Some(user), &WorkspaceServer::default(), no_link, no_link)
                .await
                .unwrap();
        let (child, _) = JsonlChild::spawn_events(&crate::common::SpawnSpec {
            program: "/bin/sh".into(),
            args: vec!["-c".into(), "read line".into()],
            cwd: home,
            env: Default::default(),
            max_line_bytes: 1024,
        })
        .unwrap();
        let child = Arc::new(child);
        (register_auth(copy.unwrap(), child.clone()), child)
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn each_completed_turn_writes_back_the_copy_while_codex_is_running() {
        let run = tempfile::tempdir().unwrap();
        let user = tempfile::tempdir().unwrap();
        let source = user.path().join(AUTH);
        fs::write(&source, b"original").unwrap();
        let (private, child) = active_copy(run.path(), user.path()).await;
        let started = super::super::rpc::classify(r#"{"method":"turn/started"}"#).unwrap();
        let completed = super::super::rpc::classify(r#"{"method":"turn/completed"}"#).unwrap();
        let mut previous = "original";
        for current in ["first refresh", "second refresh"] {
            fs::write(&private, current).unwrap();
            write_back_on_event(&private, &child, Some(&started)).await;
            assert_eq!(fs::read_to_string(&source).unwrap(), previous);
            write_back_on_event(&private, &child, Some(&completed)).await;
            assert_eq!(fs::read_to_string(&source).unwrap(), current);
            assert!(!child.has_exited());
            previous = current;
        }
        fs::write(&private, b"exit refresh").unwrap();
        child.close_stdin();
        assert!(child.wait_exit(Duration::from_secs(5)).await.is_some());
        write_back_on_event(&private, &child, None).await;
        assert_eq!(fs::read(&source).unwrap(), b"exit refresh");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn cleanup_writes_back_after_a_kill_without_waiting_for_the_reader() {
        let run = tempfile::tempdir().unwrap();
        let user = tempfile::tempdir().unwrap();
        let source = user.path().join(AUTH);
        fs::write(&source, b"original").unwrap();
        let (private, child) = active_copy(run.path(), user.path()).await;
        fs::write(&private, b"refreshed before startup timed out").unwrap();
        child.kill();
        flush_mirror_auth(run.path()).await.unwrap();
        fs::remove_dir_all(private.parent().unwrap()).unwrap();
        assert_eq!(fs::read(source).unwrap(), b"refreshed before startup timed out");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn relaunch_writes_back_before_replacing_the_previous_copy() {
        let run = tempfile::tempdir().unwrap();
        let user = tempfile::tempdir().unwrap();
        let source = user.path().join(AUTH);
        fs::write(&source, b"original").unwrap();
        let (private, old_child) = active_copy(run.path(), user.path()).await;
        fs::write(&private, b"refreshed before relaunch").unwrap();
        old_child.kill();
        let (_, child) = active_copy(run.path(), user.path()).await;
        assert_eq!(fs::read(&source).unwrap(), b"refreshed before relaunch");
        assert_eq!(fs::read(&private).unwrap(), b"refreshed before relaunch");
        fs::write(&private, b"only the new process should write this back").unwrap();
        write_back_on_event(&private, &old_child, None).await;
        assert_eq!(fs::read(&source).unwrap(), b"refreshed before relaunch");
        child.kill();
        flush_mirror_auth(run.path()).await.unwrap();
        assert_eq!(fs::read(&source).unwrap(), b"only the new process should write this back");
    }

    #[test]
    fn malformed_user_config_does_not_supply_any_settings() {
        let user = tempfile::tempdir().unwrap();
        fs::write(user.path().join(CONFIG), "model_provider = \"custom\"\n[malformed").unwrap();
        let config = config(Some(user.path()), &WorkspaceServer::default());
        assert!(config.get("model_provider").is_none());
        assert!(config.get("model_providers").is_none());
        assert_eq!(config["web_search"].as_str(), Some("disabled"));
    }
}
