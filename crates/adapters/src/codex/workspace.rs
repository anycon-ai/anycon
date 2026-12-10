//! Codex 镜像运行的私有 CODEX_HOME、登录凭证和工作区配置。

use std::fs::{self, DirBuilder, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use anycon_agent_api::{env_home, AdapterError, Result, SpawnRequest, WorkspaceBinding, WorkspaceServer};
use anycon_protocol::SessionSettings;
use toml_edit::{value, Array, DocumentMut, Item, Table};

pub const HOME_DIR: &str = "codex-home";
pub(super) const HOME_ENV: &str = "CODEX_HOME";
pub(super) const SERVER: &str = "workspace";
const AUTH: &str = "auth.json";
const CONFIG: &str = "config.toml";
static AUTH_WRITE_LOCK: Mutex<()> = Mutex::new(());

pub(super) fn settings(settings: &SessionSettings) -> SessionSettings {
    SessionSettings {
        model: settings.model.clone(),
        thinking: settings.thinking.clone(),
        mode: Some(super::process::MODE_READ_ONLY.into()),
        ..Default::default()
    }
}

pub(super) fn prompt(workspace: &WorkspaceBinding) -> Result<String> {
    let context = &workspace.context;
    crate::common::workspace::prompt(
        context,
        "mcp__workspace__",
        context.agents_md.as_deref().or(context.claude_md.as_deref()),
        "a scratch directory",
        Some("Do not use apply_patch. It writes to the local machine and will be rejected. Use the workspace Edit or Write tool to change files."),
    )
}

pub(super) fn prepare(req: &SpawnRequest, workspace: &WorkspaceBinding) -> Result<(PathBuf, Option<AuthCopy>)> {
    if !workspace.server.command.is_absolute() {
        return Err(AdapterError::Spawn("anycon workspace server executable was not found".into()));
    }
    let user_home =
        req.env.get(HOME_ENV).filter(|path| !path.is_empty()).map(PathBuf::from).or_else(|| {
            env_home(&req.env).map(PathBuf::from).or_else(std::env::home_dir).map(|home| home.join(".codex"))
        });
    prepare_home(&req.cwd, user_home.as_deref(), &workspace.server, link_auth)
        .map_err(|e| AdapterError::Spawn(format!("could not prepare private Codex home: {e}")))
}

fn prepare_home(
    cwd: &Path,
    user_home: Option<&Path>,
    server: &WorkspaceServer,
    link: impl FnOnce(&Path, &Path) -> io::Result<()>,
) -> io::Result<(PathBuf, Option<AuthCopy>)> {
    let home = std::path::absolute(cwd)?.join(HOME_DIR);
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut builder = DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    match builder.create(&home) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
            if !fs::symlink_metadata(&home)?.is_dir() {
                return Err(e);
            }
        }
        Err(e) => return Err(e),
    }

    let config = config(user_home, server);
    write_private(&home.join(CONFIG), config.to_string().as_bytes(), false)?;
    let user_auth = user_home.map(|dir| std::path::absolute(dir.join(AUTH))).transpose()?;
    let auth = prepare_auth(home.join(AUTH), user_auth, link)?;
    Ok((home, auth))
}

fn config(user_home: Option<&Path>, server: &WorkspaceServer) -> DocumentMut {
    let mut config = DocumentMut::new();
    config["web_search"] = value("disabled");
    let features = ["shell_tool", "apps", "image_generation"].into_iter().map(|key| (key, value(false))).collect();
    config["features"] = Item::Table(features);

    let mut mcp = Table::new();
    mcp["command"] = value(server.command.to_string_lossy().into_owned());
    mcp["args"] = value(server.args.iter().map(String::as_str).collect::<Array>());
    mcp["default_tools_approval_mode"] = value("approve");
    let env = server.env.iter().map(|(key, val)| (key.as_str(), value(val.as_str()))).collect();
    mcp["env"] = Item::Table(env);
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
fn link_auth(source: &Path, dest: &Path) -> io::Result<()> {
    std::os::unix::fs::symlink(source, dest)
}

#[cfg(windows)]
fn link_auth(source: &Path, dest: &Path) -> io::Result<()> {
    std::os::windows::fs::symlink_file(source, dest)
}

fn prepare_auth(
    private: PathBuf,
    source: Option<PathBuf>,
    link: impl FnOnce(&Path, &Path) -> io::Result<()>,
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
    if link(&source, &private).is_ok() {
        return Ok(None);
    }
    let original = fs::read(&source)?;
    write_private(&private, &original, false)?;
    Ok(Some(AuthCopy { source, private, original }))
}

/// 创建失败就用副本。仅进程退出后检查刷新；多个运行共用一个登录时，保留其间已经改过的原文件。
pub(super) struct AuthCopy {
    source: PathBuf,
    private: PathBuf,
    original: Vec<u8>,
}

impl AuthCopy {
    pub(super) fn write_back(self) {
        if let Err(error) = self.refresh() {
            tracing::warn!(kind = ?error.kind(), "could not write back refreshed Codex credentials");
        }
    }

    fn refresh(&self) -> io::Result<()> {
        let updated = match fs::read(&self.private) {
            Ok(bytes) if bytes != self.original => bytes,
            Ok(_) => return Ok(()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e),
        };
        // 同一 daemon 的多个镜像可能共用凭证；把检查和替换串起来，保留先刷新的凭证。
        let _guard = AUTH_WRITE_LOCK.lock().expect("Codex auth write lock");
        // 解析用户自己的链接，原子替换实际文件，保留链接本身。
        let target = match dunce::canonicalize(&self.source) {
            Ok(path) => path,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e),
        };
        match fs::read(&target) {
            Ok(bytes) if bytes == self.original => write_private(&target, &updated, true),
            Ok(_) => Ok(()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e),
        }
    }
}

fn write_private(path: &Path, bytes: &[u8], only_if_present: bool) -> io::Result<()> {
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
        if only_if_present && !path.try_exists()? {
            return Ok(());
        }
        fs::rename(&temp, path)
    });
    if result.is_err() || only_if_present {
        let _ = fs::remove_file(&temp);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn no_symlink(_: &Path, _: &Path) -> io::Result<()> {
        Err(io::ErrorKind::PermissionDenied.into())
    }

    #[test]
    fn copied_credentials_are_written_back_only_if_refreshed_and_still_present() {
        let user = tempfile::tempdir().unwrap();
        let run = tempfile::tempdir().unwrap();
        let source = user.path().join(AUTH);
        fs::write(&source, b"original credentials").unwrap();
        let prepare = || {
            let (home, copy) =
                prepare_home(run.path(), Some(user.path()), &WorkspaceServer::default(), no_symlink).unwrap();
            (home.join(AUTH), copy.unwrap())
        };

        let (private, copy) = prepare();
        assert!(fs::symlink_metadata(&private).unwrap().is_file());
        assert_eq!(fs::read(&private).unwrap(), b"original credentials");
        copy.refresh().unwrap();
        assert_eq!(fs::read(&source).unwrap(), b"original credentials");

        let (private, copy) = prepare();
        // 持有旧文件的读句柄可以区分原地改写和 rename。Windows 的 Rust 文件句柄默认允许删除共享。
        let mut old_file = fs::File::open(&source).unwrap();
        fs::write(private, b"refreshed credentials").unwrap();
        copy.refresh().unwrap();
        let mut previous = String::new();
        io::Read::read_to_string(&mut old_file, &mut previous).unwrap();
        assert_eq!(previous, "original credentials");
        assert_eq!(fs::read(&source).unwrap(), b"refreshed credentials");
        drop(old_file);
        assert_eq!(fs::read_dir(user.path()).unwrap().count(), 1);

        let (private, copy) = prepare();
        fs::write(&source, b"new login").unwrap();
        fs::write(&private, b"stale refresh").unwrap();
        copy.refresh().unwrap();
        assert_eq!(fs::read(&source).unwrap(), b"new login");

        let (private, copy) = prepare();
        fs::remove_file(&source).unwrap();
        fs::write(&private, b"late refresh").unwrap();
        copy.refresh().unwrap();
        assert!(!source.exists());
        let (_, copy) = prepare_home(run.path(), Some(user.path()), &WorkspaceServer::default(), no_symlink).unwrap();
        assert!(copy.is_none());
        assert!(!private.exists());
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
