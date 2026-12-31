//! 加载本机核准的平台插件包，限量调用独立进程。

use std::collections::BTreeSet;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use anycon_adapters::common::proctree;
use anycon_protocol::{
    IntegrationPluginInitialize, IntegrationPluginManifest, IntegrationRuntime, INTEGRATION_PLUGIN_BINARY_MAX,
    INTEGRATION_PLUGIN_PROTOCOL,
};
use figment::{
    providers::{Format, Toml},
    Figment,
};
use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};

use super::{node, Error, Result};

const MAX_MANIFEST: usize = 64 * 1024;
const MAX_ENTRY: usize = INTEGRATION_PLUGIN_BINARY_MAX as usize;
const MAX_FRAME: usize = 2 * 1024 * 1024;
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);

fn open_regular(path: &Path) -> Result<std::fs::File> {
    if !std::fs::symlink_metadata(path)?.file_type().is_file() {
        return Err(Error::Invalid("plugin files must be regular files"));
    }
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW);
    }
    Ok(options.open(path)?)
}

fn read_regular(path: &Path, max: usize) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    open_regular(path)?.take(max as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > max {
        return Err(Error::Invalid("plugin file too large"));
    }
    Ok(bytes)
}

/// 读进内存并核对过摘要、还没写盘的包。
pub(super) struct Package {
    pub(super) manifest: IntegrationPluginManifest,
    digest: String,
    binary: Vec<u8>,
}

pub(super) fn read_package(source: &Path, expected: Option<&str>, expected_manifest: Option<&str>) -> Result<Package> {
    if !source.is_absolute() {
        return Err(Error::Invalid("plugin package path must be absolute"));
    }
    let source = source.canonicalize()?;
    let manifest = read_regular(&source.join("plugin.toml"), MAX_MANIFEST)?;
    if expected_manifest.is_some_and(|expected| expected != hex::encode(Sha256::digest(&manifest))) {
        return Err(Error::Invalid("plugin manifest digest changed since confirmation"));
    }
    let manifest = std::str::from_utf8(&manifest).map_err(|_| Error::Invalid("invalid plugin manifest"))?;
    let manifest: IntegrationPluginManifest =
        Figment::from(Toml::string(manifest)).extract().map_err(|_| Error::Invalid("invalid plugin manifest"))?;
    validate(&manifest)?;
    let mut entry = source;
    for item in Path::new(&manifest.entry).components() {
        let Component::Normal(item) = item else {
            return Err(Error::Invalid("plugin entry must be relative to its package"));
        };
        entry.push(item);
        if std::fs::symlink_metadata(&entry)?.file_type().is_symlink() {
            return Err(Error::Invalid("plugin entry cannot traverse symbolic links"));
        }
    }
    let binary = read_regular(&entry, MAX_ENTRY)?;
    let digest = hex::encode(Sha256::digest(&binary));
    if expected.is_some_and(|expected| expected != digest) {
        return Err(Error::Invalid("plugin digest changed since confirmation"));
    }
    Ok(Package { manifest, digest, binary })
}

impl Package {
    pub(super) fn write(self, packages: &Path) -> Result<(IntegrationPluginManifest, String)> {
        let Self { manifest, digest, binary } = self;
        let package = packages.join(&manifest.id);
        std::fs::create_dir(&package).map_err(|err| match err.kind() {
            std::io::ErrorKind::AlreadyExists => Error::Invalid("plugin ID already installed"),
            _ => err.into(),
        })?;
        let result = (|| -> Result<()> {
            crate::sys::restrict_to_owner(&package)?;
            let entry = installed_entry(&package, manifest.runtime);
            std::fs::write(&entry, binary)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                // Node 插件只被读取，不需要执行权限。
                let mode = if manifest.runtime == Some(IntegrationRuntime::Node) { 0o600 } else { 0o700 };
                std::fs::set_permissions(&entry, std::fs::Permissions::from_mode(mode))?;
            }
            Ok(())
        })();
        if result.is_err() {
            let _ = std::fs::remove_dir_all(package);
        }
        result?;
        Ok((manifest, digest))
    }
}

fn installed_entry(dir: &Path, runtime: Option<IntegrationRuntime>) -> PathBuf {
    dir.join(match runtime {
        // Node 按扩展名决定模块格式。
        Some(IntegrationRuntime::Node) => "plugin.mjs",
        None if cfg!(windows) => "plugin.exe",
        None => "plugin",
    })
}

fn validate(m: &IntegrationPluginManifest) -> Result<()> {
    use anycon_protocol::IntegrationCapability::ReceiveHttp;
    if !super::key(&m.id)
        || m.version.is_empty()
        || m.version.len() > 64
        || m.entry.is_empty()
        || m.protocol != INTEGRATION_PLUGIN_PROTOCOL
        || m.capabilities.is_empty()
        || m.args.len() > 16
        || m.args.iter().any(|arg| arg.len() > 256 || arg.contains('\0'))
        || m.fields.len() > 32
        || m.events.len() > 128
        || m.fields.iter().any(|field| !super::key(&field.key) || m.secrets.contains_key(&field.key))
        || m.events.iter().any(|event| !super::key(&event.name) || event.filters.iter().any(|f| !super::key(f)))
        || m.secrets.iter().any(|(key, caps)| {
            !super::key(key) || caps.is_empty() || caps.iter().any(|cap| !m.capabilities.contains(cap))
        })
    {
        return Err(Error::Invalid("incompatible plugin manifest"));
    }
    if m.runtime == Some(IntegrationRuntime::Node) && !m.entry.ends_with(".mjs") {
        return Err(Error::Invalid("a Node plugin entry must be an .mjs file"));
    }
    let caps: BTreeSet<_> = m.capabilities.iter().collect();
    let fields: BTreeSet<_> = m.fields.iter().map(|field| field.key.as_str()).collect();
    let events: BTreeSet<_> = m.events.iter().map(|event| event.name.as_str()).collect();
    if caps.len() != m.capabilities.len()
        || fields.len() != m.fields.len()
        || events.len() != m.events.len()
        || m.source_fields.iter().any(|(field, config)| !super::key(field) || !fields.contains(config.as_str()))
        || m.sender_config.as_deref().is_some_and(|field| !fields.contains(field))
        || m.exclusive.iter().any(|group| group.len() < 2 || group.iter().any(|cap| !caps.contains(cap)))
        || m.events.iter().any(|event| {
            event.filters.len() > 32
                || event.reply && !caps.contains(&anycon_protocol::IntegrationCapability::ReplyText)
        })
    {
        return Err(Error::Invalid("invalid plugin capability or event declarations"));
    }
    if m.http.is_some() != m.capabilities.contains(&ReceiveHttp) {
        return Err(Error::Invalid("HTTP capability must declare HTTP settings"));
    }
    if let Some(http) = &m.http {
        let allowed = |name: &str| {
            let Ok(header) = http::header::HeaderName::from_bytes(name.as_bytes()) else { return false };
            name == header.as_str()
                && !matches!(name, "authorization" | "proxy-authorization" | "cookie" | "set-cookie" | "host")
        };
        if !(250..=9_000).contains(&http.timeout_ms)
            || http.headers.len() > 24
            || http.headers.iter().collect::<BTreeSet<_>>().len() != http.headers.len()
            || !http.headers.iter().all(|name| allowed(name))
            || http.content_types.is_empty()
            || http.content_types.iter().any(|value| value.is_empty() || value.len() > 128 || value.contains(';'))
            || http.hosted_secrets.iter().any(|key| m.secrets.get(key).map(Vec::as_slice) != Some(&[ReceiveHttp]))
            || http.hosted_verifier.is_some() == http.hosted_secrets.is_empty()
        {
            return Err(Error::Invalid("invalid plugin HTTP settings"));
        }
    }
    Ok(())
}

pub(super) struct Process {
    tree: proctree::Tree,
    child: Child,
    _work: tempfile::TempDir,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
    id: u64,
}

impl Drop for Process {
    fn drop(&mut self) {
        self.tree.kill();
    }
}

impl Process {
    pub(super) async fn start(
        packages: &Path,
        manifest: &IntegrationPluginManifest,
        digest: &str,
        node: &node::Finder,
    ) -> Result<Self> {
        // 找 Node 可能要几秒，放在摘要检查之前，让检查紧挨着启动。
        let node = match manifest.runtime {
            Some(IntegrationRuntime::Node) => Some(node.find().await.ok_or_else(|| {
                tracing::warn!(plugin_id = %manifest.id, "Node.js 22 or later was not found; plugin not started");
                Error::Invalid(node::MISSING)
            })?),
            None => None,
        };
        // 插件的工作目录换成了临时目录，数据目录是相对路径时要先转成绝对路径。
        let entry = std::path::absolute(installed_entry(&packages.join(&manifest.id), manifest.runtime))?;
        let expected = digest.to_string();
        let entry = tokio::task::spawn_blocking(move || -> Result<PathBuf> {
            let mut file = open_regular(&entry)?.take(MAX_ENTRY as u64 + 1);
            let mut sha = Sha256::new();
            let mut buffer = [0u8; 16 * 1024];
            loop {
                let count = file.read(&mut buffer)?;
                if count == 0 {
                    break;
                }
                sha.update(&buffer[..count]);
            }
            if file.limit() == 0 || hex::encode(sha.finalize()) != expected {
                return Err(Error::Invalid("installed plugin digest changed"));
            }
            Ok(entry)
        })
        .await
        .map_err(|_| Error::Plugin)??;
        let work = tempfile::tempdir_in(packages)?;
        let mut cmd = match node {
            Some(node) => {
                let mut cmd = Command::new(node);
                cmd.arg(entry);
                cmd
            }
            None => Command::new(entry),
        };
        cmd.args(&manifest.args)
            .env_clear()
            .current_dir(work.path())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        #[cfg(windows)]
        if let Some(root) = std::env::var_os("SystemRoot") {
            cmd.env("SystemRoot", root);
        }
        proctree::isolate(&mut cmd);
        let mut child = cmd.spawn()?;
        let tree = proctree::Tree::attach(&child);
        let input = child.stdin.take().ok_or(Error::Plugin)?;
        let output = BufReader::new(child.stdout.take().ok_or(Error::Plugin)?);
        let mut proc = Self { tree, child, _work: work, input, output, id: 0 };
        let initialize =
            IntegrationPluginInitialize { protocol: INTEGRATION_PLUGIN_PROTOCOL, plugin_id: manifest.id.clone() };
        let negotiated: IntegrationPluginInitialize =
            proc.call("plugin.initialize", &initialize, HANDSHAKE_TIMEOUT).await?;
        if negotiated.protocol != initialize.protocol || negotiated.plugin_id != initialize.plugin_id {
            return Err(Error::Plugin);
        }
        Ok(proc)
    }

    /// 进程是否已经退出；查不到状态时也按退出处理。
    pub(super) fn exited(&mut self) -> bool {
        !matches!(self.child.try_wait(), Ok(None))
    }

    pub(super) async fn call<P: Serialize, T: DeserializeOwned>(
        &mut self,
        method: &str,
        params: &P,
        limit: Duration,
    ) -> Result<T> {
        self.id += 1;
        let id = self.id;
        let request = serde_json::to_vec(&json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}))?;
        if request.len() > MAX_FRAME {
            return Err(Error::TooLarge);
        }
        tokio::time::timeout(limit, async {
            // 换行写出之前插件拿不到完整的一帧，无从执行，这两步失败返回 `NotSent`。之后的任何失败和超时，
            // 请求都可能已经被处理。Windows 上 `write_all` 返回时还没有真正写出，错误要到下一次写或 flush 才出现，
            // 所以写换行前先 flush（unix 上 flush 什么也不做）。
            self.input.write_all(&request).await.map_err(|_| Error::NotSent)?;
            self.input.flush().await.map_err(|_| Error::NotSent)?;
            self.input.write_all(b"\n").await?;
            self.input.flush().await?;
            let mut reply = Vec::new();
            loop {
                let chunk = self.output.fill_buf().await?;
                if chunk.is_empty() {
                    return Err(Error::Plugin);
                }
                let newline = chunk.iter().position(|b| *b == b'\n');
                let take = newline.map_or(chunk.len(), |position| position + 1);
                if reply.len() + take > MAX_FRAME {
                    return Err(Error::Plugin);
                }
                reply.extend_from_slice(&chunk[..take]);
                self.output.consume(take);
                if newline.is_some() {
                    break;
                }
            }
            #[derive(serde::Deserialize)]
            struct Response<T> {
                jsonrpc: String,
                id: u64,
                result: T,
            }
            let response: Response<T> = serde_json::from_slice(&reply).map_err(|_| Error::Plugin)?;
            if response.jsonrpc != "2.0" || response.id != id {
                return Err(Error::Plugin);
            }
            Ok(response.result)
        })
        .await
        .map_err(|_| Error::Plugin)?
    }
}
