//! 平台集成宿主、接收入口、待处理和投递队列。

pub mod gateway;
mod hooks;
mod inbox;
mod management;
mod node;
mod outbox;
mod plugin;
mod rpc;
#[cfg(all(test, unix))]
mod tests;

pub(crate) use hooks::HookError;
pub(crate) use outbox::Notice;
pub(crate) use rpc::dispatch;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex as SyncMutex};
use std::time::Duration;

use anycon_protocol::*;
use serde::{de::DeserializeOwned, Serialize};
use sqlx::{FromRow, Sqlite, Transaction};
use tokio::sync::{mpsc, watch, Mutex};

use crate::store::{Store, StoreError};
use gateway::{Gateway, GatewayRoute};

type Result<T> = std::result::Result<T, Error>;
type Tx<'a> = Transaction<'a, Sqlite>;
type PluginSlot = Arc<Mutex<Option<(String, plugin::Process)>>>;

#[derive(Default)]
struct HostedGrantPublisher {
    writer: Arc<Mutex<()>>,
    confirmed: SyncMutex<Option<u64>>,
}

const MAX_CONNECTIONS: i64 = 32;
const MAX_RULES: i64 = 128;
const MAX_ITEMS: i64 = 1_000;
const MAX_SEEN: i64 = 50_000;
const DAY_MS: u64 = 24 * 60 * 60 * 1000;

#[derive(Debug, thiserror::Error)]
enum Error {
    #[error("{0}")]
    Invalid(&'static str),
    #[error("integration item not found")]
    NotFound,
    #[error("integration needs local authorization")]
    Forbidden,
    #[error("integration request too large")]
    TooLarge,
    #[error("integration temporarily unavailable")]
    Busy,
    #[error("platform plugin could not complete the request")]
    Plugin,
    /// 请求没有完整写给插件进程，插件不可能执行过它。
    #[error("platform plugin could not complete the request")]
    NotSent,
    #[error("public webhook gateway is unavailable")]
    Gateway,
    #[error("integration storage is unavailable")]
    Sql(#[from] sqlx::Error),
    #[error("integration storage is unavailable")]
    Store(#[from] StoreError),
    #[error("integration file is unavailable")]
    Io(#[from] std::io::Error),
    #[error("integration data is invalid")]
    Json(#[from] serde_json::Error),
}

impl From<Error> for RpcError {
    fn from(value: Error) -> Self {
        let code = match value {
            Error::Invalid(_) | Error::TooLarge => ErrorCode::Invalid,
            Error::NotFound => ErrorCode::NotFound,
            Error::Forbidden => ErrorCode::Forbidden,
            Error::Plugin | Error::NotSent | Error::Busy | Error::Gateway => ErrorCode::Busy,
            _ => ErrorCode::Internal,
        };
        RpcError::new(code, value.to_string())
    }
}

#[derive(FromRow)]
struct Connection {
    id: String,
    plugin_id: String,
    label: String,
    capabilities: String,
    config: String,
    revision: String,
    path: String,
    enabled: bool,
    outbound_paused: bool,
    cursor: Option<String>,
    account_id: Option<String>,
    mode: String,
    terms: Option<String>,
    condition: String,
    stale_hosted_events: i64,
}

impl Connection {
    fn accepts_hosted_backlog(&self) -> bool {
        (self.mode == "hosted" && self.enabled) || self.mode == "hosted_draining"
    }

    fn has(&self, capability: IntegrationCapability) -> bool {
        self.enabled
            && decode::<Vec<IntegrationCapability>>(&self.capabilities)
                .is_ok_and(|capabilities| capabilities.contains(&capability))
    }

    fn can_deliver(&self, capability: IntegrationCapability) -> bool {
        !self.outbound_paused && self.has(capability)
    }

    fn mode(&self) -> IntegrationMode {
        match self.mode.as_str() {
            "hosted" | "hosted_pending" | "hosted_revoke_pending" | "hosted_draining" => IntegrationMode::Hosted,
            "passthrough" | "passthrough_pending" | "passthrough_revoke_pending" => IntegrationMode::Passthrough,
            _ => IntegrationMode::Local,
        }
    }

    fn public(&self, local: bool) -> Result<IntegrationConnection> {
        let mut hosted: Option<IntegrationHostedPreview> = self.terms.as_deref().map(decode).transpose().ok().flatten();
        if !local {
            if let Some(terms) = &mut hosted {
                terms.confirmation.clear();
            }
        }
        let callback_path = if local && self.has(IntegrationCapability::ReceiveHttp) && !self.mode.ends_with("_pending")
        {
            Some(match self.mode() {
                IntegrationMode::Hosted => {
                    format!("{}/hooks/v1/{}", hosted.as_ref().ok_or(Error::Gateway)?.origin, self.path)
                }
                IntegrationMode::Passthrough => {
                    let terms: IntegrationPassthroughPreview = decode(self.terms.as_deref().ok_or(Error::Gateway)?)?;
                    format!("{}/hooks/v1/{}", terms.origin, self.path)
                }
                IntegrationMode::Local => format!("/hooks/v1/{}", self.path),
            })
        } else {
            None
        };
        Ok(IntegrationConnection {
            id: self.id.clone(),
            plugin_id: self.plugin_id.clone(),
            label: self.label.clone(),
            capabilities: decode(&self.capabilities)?,
            enabled: self.enabled,
            outbound_paused: self.outbound_paused,
            mode: self.mode(),
            condition: if self.mode.ends_with("_pending") || self.outbound_paused || self.condition == "failed" {
                IntegrationCondition::Failed
            } else if !self.enabled {
                IntegrationCondition::Paused
            } else {
                match self.condition.as_str() {
                    "ready" => IntegrationCondition::Ready,
                    "failed" => IntegrationCondition::Failed,
                    _ => IntegrationCondition::Starting,
                }
            },
            callback_path,
            hosted,
            stale_hosted_events: self.stale_hosted_events as u64,
            hosted_draining: self.mode == "hosted_draining",
            hosted_authorization_pending: false,
            hosted_status: None,
            hosted_status_at_ms: None,
        })
    }
}

pub(crate) struct Integrations {
    store: Store,
    dir: PathBuf,
    listen: Option<SocketAddr>,
    node: node::Finder,
    listen_ready: AtomicBool,
    active: watch::Sender<bool>,
    gateway: Option<Arc<Gateway>>,
    gateway_status: SyncMutex<HashMap<String, (anycon_protocol::webhook::HostedStatus, u64)>>,
    hosted_grants: SyncMutex<HashMap<String, Arc<HostedGrantPublisher>>>,
    slots: SyncMutex<HashMap<String, PluginSlot>>,
    management: Mutex<()>,
    writes: Mutex<()>,
    notice: mpsc::Sender<Notice>,
    notice_rx: SyncMutex<Option<mpsc::Receiver<Notice>>>,
    notice_dropped: AtomicU64,
}

impl Integrations {
    pub(crate) fn new(
        store: Store,
        home: &Path,
        listen: Option<SocketAddr>,
        gateway: Option<Gateway>,
        env: Arc<HashMap<String, String>>,
    ) -> Arc<Self> {
        let (notice, notice_rx) = mpsc::channel(64);
        let dir = home.join("integrations");
        Arc::new(Self {
            store,
            node: node::Finder::new(env, dir.clone()),
            dir,
            listen,
            listen_ready: AtomicBool::new(false),
            active: watch::Sender::new(false),
            gateway: gateway.map(Arc::new),
            gateway_status: Default::default(),
            hosted_grants: Default::default(),
            slots: Default::default(),
            management: Default::default(),
            writes: Default::default(),
            notice,
            notice_rx: SyncMutex::new(Some(notice_rx)),
            notice_dropped: AtomicU64::default(),
        })
    }

    pub(crate) fn spawn(self: &Arc<Self>) -> Vec<tokio::task::JoinHandle<()>> {
        let mut tasks = vec![outbox::spawn(self.clone()), hooks::spawn_receivers(self.clone())];
        if let Some(addr) = self.listen {
            tasks.push(hooks::spawn_http(self.clone(), addr));
        }
        if let Some(gateway) = &self.gateway {
            tasks.extend(gateway.clone().start(self.clone()));
            tasks.push(management::spawn_authorization(self.clone(), gateway.clone()));
        }
        tasks
    }

    pub(crate) fn shutdown(&self) {
        self.slots.lock().unwrap().clear();
    }

    pub(crate) fn notice(&self, notice: Notice) {
        if !*self.active.borrow() {
            return;
        }
        if self.notice.try_send(notice).is_err() {
            self.notice_dropped.fetch_add(1, Ordering::Relaxed);
        }
    }

    pub(crate) async fn refresh_active(&self) {
        if let Ok(active) = sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT 1 FROM integration_connections WHERE enabled=1 OR mode='hosted_draining')",
        )
        .fetch_one(self.store.pool())
        .await
        {
            self.active.send_if_modified(|current| {
                let changed = *current != active;
                *current = active;
                changed
            });
        }
    }

    fn package_dir(&self) -> PathBuf {
        self.dir.join("plugins")
    }

    fn secret_dir(&self) -> PathBuf {
        self.dir.join("secrets")
    }

    fn initialize_disk(&self) -> Result<()> {
        for path in [&self.dir, &self.package_dir(), &self.secret_dir()] {
            std::fs::create_dir_all(path)?;
            crate::sys::restrict_to_owner(path)?;
        }
        Ok(())
    }

    fn write_secret<T: Serialize>(&self, name: &str, value: &T) -> Result<()> {
        let mut file = tempfile::NamedTempFile::new_in(self.secret_dir())?;
        crate::sys::restrict_to_owner(file.path())?;
        serde_json::to_writer(file.as_file_mut(), value)?;
        file.as_file().sync_all()?;
        file.persist(self.secret_dir().join(name)).map_err(|err| err.error)?;
        Ok(())
    }

    fn read_secret<T: DeserializeOwned>(&self, name: &str) -> Result<T> {
        let file = std::fs::File::open(self.secret_dir().join(name))?;
        Ok(serde_json::from_reader(file)?)
    }

    fn remove_secret(&self, name: &str) {
        let _ = std::fs::remove_file(self.secret_dir().join(name));
    }

    async fn connection(&self, id: &str) -> Result<Connection> {
        sqlx::query_as("SELECT * FROM integration_connections WHERE id = ?")
            .bind(id)
            .fetch_optional(self.store.pool())
            .await?
            .ok_or(Error::NotFound)
    }

    async fn manifest(&self, id: &str) -> Result<(IntegrationPluginManifest, String)> {
        let (manifest, digest): (String, String) =
            sqlx::query_as("SELECT manifest,digest FROM integration_plugins WHERE id = ?")
                .bind(id)
                .fetch_optional(self.store.pool())
                .await?
                .ok_or(Error::NotFound)?;
        Ok((decode(&manifest)?, digest))
    }

    async fn authorization(&self, source: Option<&str>) -> Result<String> {
        Ok(self.authorization_snapshot(source).await?.0)
    }

    async fn authorization_snapshot(&self, source: Option<&str>) -> Result<(String, u64)> {
        let (revision, generation): (String, i64) =
            sqlx::query_as("SELECT revision,generation FROM integration_authorization WHERE source_id=?")
                .bind(source.unwrap_or_default())
                .fetch_optional(self.store.pool())
                .await?
                .unwrap_or_default();
        Ok((revision, generation as u64))
    }

    async fn bump_authorization(tx: &mut Tx<'_>, source: Option<&str>) -> Result<()> {
        sqlx::query(
            "INSERT INTO integration_authorization(source_id,revision,generation) VALUES(?,?,1) \
             ON CONFLICT(source_id) DO UPDATE SET revision=excluded.revision,generation=generation+1",
        )
        .bind(source.unwrap_or_default())
        .bind(new_id())
        .execute(&mut **tx)
        .await?;
        Ok(())
    }

    async fn bump_target_authorizations(tx: &mut Tx<'_>, target: &str) -> Result<Vec<String>> {
        let sources: Vec<Option<String>> =
            sqlx::query_scalar("SELECT DISTINCT source_id FROM integration_rules WHERE target_id=?")
                .bind(target)
                .fetch_all(&mut **tx)
                .await?;
        for source in &sources {
            Self::bump_authorization(tx, source.as_deref()).await?;
        }
        Ok(sources.into_iter().flatten().collect())
    }

    async fn install(&self, p: IntegrationInstallParams) -> Result<IntegrationPluginManifest> {
        let _management = self.management.lock().await;
        let total: i64 =
            sqlx::query_scalar("SELECT count(*) FROM integration_plugins").fetch_one(self.store.pool()).await?;
        if total >= MAX_CONNECTIONS {
            return Err(Error::Busy);
        }
        self.initialize_disk()?;
        let package = tokio::task::spawn_blocking(move || {
            plugin::read_package(
                Path::new(&p.path),
                p.expected_sha256.as_deref(),
                p.expected_manifest_sha256.as_deref(),
            )
        })
        .await
        .map_err(|_| Error::Plugin)??;
        if package.manifest.runtime == Some(IntegrationRuntime::Node) && self.node.find().await.is_none() {
            return Err(Error::Invalid(node::MISSING));
        }
        let dir = self.package_dir();
        let (manifest, digest) =
            tokio::task::spawn_blocking(move || package.write(&dir)).await.map_err(|_| Error::Plugin)??;
        let result = sqlx::query("INSERT INTO integration_plugins (id,manifest,digest) VALUES (?,?,?)")
            .bind(&manifest.id)
            .bind(encode(&manifest)?)
            .bind(digest)
            .execute(self.store.pool())
            .await;
        if let Err(error) = result {
            let _ = std::fs::remove_dir_all(self.package_dir().join(&manifest.id));
            return Err(error.into());
        }
        Ok(manifest)
    }

    async fn uninstall(&self, id: &str) -> Result<()> {
        if !key(id) {
            return Err(Error::Invalid("invalid plugin ID"));
        }
        let _management = self.management.lock().await;
        self.manifest(id).await?;
        let in_use: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM integration_connections WHERE plugin_id=?)")
            .bind(id)
            .fetch_one(self.store.pool())
            .await?;
        if in_use {
            return Err(Error::Invalid("revoke the plugin's connections before uninstalling it"));
        }
        let path = self.package_dir().join(id);
        let retired = self.package_dir().join(format!(".retired-{id}"));
        let moved = match std::fs::symlink_metadata(&path) {
            Ok(metadata) if metadata.is_dir() => {
                std::fs::rename(&path, &retired)?;
                true
            }
            Ok(_) => return Err(Error::Invalid("installed package path must be a directory")),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => false,
            Err(err) => return Err(err.into()),
        };
        if let Err(err) =
            sqlx::query("DELETE FROM integration_plugins WHERE id=?").bind(id).execute(self.store.pool()).await
        {
            if moved {
                let _ = std::fs::rename(&retired, &path);
            }
            return Err(err.into());
        }
        let _ = tokio::fs::remove_dir_all(retired).await;
        Ok(())
    }

    async fn put_connection(&self, p: IntegrationConnectionPutParams) -> Result<IntegrationConnection> {
        let _management = self.management.lock().await;
        let (manifest, digest) = self.manifest(&p.plugin_id).await?;
        let caps: BTreeSet<_> = p.capabilities.iter().copied().collect();
        if p.label.trim().is_empty()
            || p.label.len() > 160
            || caps.is_empty()
            || caps.len() != p.capabilities.len()
            || !caps.iter().all(|cap| manifest.capabilities.contains(cap))
            || manifest.exclusive.iter().any(|group| group.iter().filter(|cap| caps.contains(cap)).count() > 1)
            || !valid_fields(&p.config, 2048)
            || !valid_fields(&p.secrets, 16 * 1024)
        {
            return Err(Error::Invalid("invalid connection settings"));
        }
        if p.config.keys().any(|key| !manifest.fields.iter().any(|f| &f.key == key))
            || manifest
                .fields
                .iter()
                .any(|field| field.required && p.config.get(&field.key).is_none_or(String::is_empty))
            || p.secrets
                .keys()
                .any(|key| !manifest.secrets.get(key).is_some_and(|used| used.iter().any(|c| caps.contains(c))))
        {
            return Err(Error::Invalid("invalid connection fields or credentials"));
        }
        let (id, old) = match p.id {
            Some(id) => {
                let old = self.connection(&id).await?;
                if old.plugin_id != p.plugin_id || old.mode() != IntegrationMode::Local {
                    return Err(Error::Invalid("disable the public entrance first; a connection cannot change plugin"));
                }
                (id, Some(old))
            }
            None => {
                let count: i64 = sqlx::query_scalar("SELECT count(*) FROM integration_connections")
                    .fetch_one(self.store.pool())
                    .await?;
                if count >= MAX_CONNECTIONS {
                    return Err(Error::Busy);
                }
                (new_id(), None)
            }
        };
        self.initialize_disk()?;
        let revision = new_id();
        let path = old.as_ref().map_or_else(new_id, |old| old.path.clone());
        let mut connection = Connection {
            id,
            plugin_id: p.plugin_id,
            label: p.label,
            capabilities: encode(&p.capabilities)?,
            config: encode(&p.config)?,
            revision,
            path,
            enabled: p.enabled,
            outbound_paused: false,
            // 和 `save_connection` 保留游标的条件一致；账号变了这次配置会被拒绝。
            cursor: old.as_ref().filter(|old| old.account_id.is_some()).and_then(|old| old.cursor.clone()),
            account_id: None,
            mode: "local".into(),
            terms: None,
            condition: "starting".into(),
            stale_hosted_events: 0,
        };
        let prepared = if connection.enabled {
            let (proc, account) = self.open(&connection, &manifest, &digest, p.secrets.clone()).await?;
            if let Some(expected) = old.as_ref().and_then(|old| old.account_id.as_ref()) {
                if account.as_ref() != Some(expected) {
                    return Err(Error::Invalid("create a new connection to bind a different account"));
                }
            }
            if let Some(account) = &account {
                let duplicate: bool = sqlx::query_scalar(
                    "SELECT EXISTS(SELECT 1 FROM integration_connections WHERE plugin_id = ? AND account_id = ? AND id != ?)"
                ).bind(&connection.plugin_id).bind(account).bind(&connection.id)
                    .fetch_one(self.store.pool()).await?;
                if duplicate {
                    return Err(Error::Invalid("the platform account is already bound"));
                }
            }
            connection.account_id = account;
            connection.condition = "ready".into();
            Some((connection.revision.clone(), proc))
        } else {
            connection.account_id = old.as_ref().and_then(|old| old.account_id.clone());
            None
        };
        self.write_secret(&connection.revision, &p.secrets)?;
        let slot = self.slot(&connection.id);
        let mut process = slot.lock().await;
        let result = self.save_connection(&connection, old.as_ref()).await;
        if result.is_err() {
            self.remove_secret(&connection.revision);
            if old.is_none() {
                self.slots.lock().unwrap().remove(&connection.id);
            }
        }
        let affected = result?;
        if let Some(old) = old {
            self.remove_secret(&old.revision);
        }
        *process = prepared;
        self.refresh_active().await;
        drop(process);
        drop(_management);
        self.sync_hosted_authorizations(affected).await;
        connection.public(true)
    }

    /// 账号没变就保留轮询游标，否则换令牌期间的事件会丢；账号未知时来源可能已经变了，要清空。
    async fn save_connection(&self, c: &Connection, old: Option<&Connection>) -> Result<Vec<String>> {
        let _writes = self.writes.lock().await;
        let mut tx = self.store.pool().begin().await?;
        sqlx::query(
            "INSERT INTO integration_connections (id,plugin_id,label,capabilities,config,revision,path,enabled,account_id,condition) \
             VALUES (?,?,?,?,?,?,?,?,?,?) ON CONFLICT(id) DO UPDATE SET label=excluded.label,capabilities=excluded.capabilities,\
             config=excluded.config,revision=excluded.revision,enabled=excluded.enabled,account_id=excluded.account_id,\
             cursor=CASE WHEN account_id=excluded.account_id THEN cursor END,condition=excluded.condition,outbound_paused=0"
        ).bind(&c.id).bind(&c.plugin_id).bind(&c.label).bind(&c.capabilities).bind(&c.config).bind(&c.revision)
            .bind(&c.path).bind(c.enabled).bind(&c.account_id).bind(&c.condition).execute(&mut *tx).await?;
        let affected = if old.is_some() {
            sqlx::query("UPDATE integration_inbox SET reply_ref=NULL WHERE connection_id=?")
                .bind(&c.id)
                .execute(&mut *tx)
                .await?;
            Self::bump_target_authorizations(&mut tx, &c.id).await?
        } else {
            Vec::new()
        };
        Self::bump_authorization(&mut tx, Some(&c.id)).await?;
        tx.commit().await?;
        Ok(affected)
    }

    async fn set_enabled(&self, id: &str, enabled: bool) -> Result<IntegrationConnection> {
        let _management = self.management.lock().await;
        let conn = self.connection(id).await?;
        if !enabled && conn.mode() != IntegrationMode::Local {
            return Err(Error::Invalid("disable the public entrance before pausing the connection"));
        }
        let slot = self.slot(id);
        let mut process = slot.lock().await;
        let affected = if enabled {
            let conn = self.connection(id).await?;
            if conn.outbound_paused {
                *process = None;
            }
            let prepared = self.prepare(&conn, &mut process).await?;
            let _writes = self.writes.lock().await;
            sqlx::query("UPDATE integration_connections SET enabled=1,condition='ready',outbound_paused=0 WHERE id=?")
                .bind(id)
                .execute(self.store.pool())
                .await?;
            *process = Some((conn.revision, prepared));
            Vec::new()
        } else {
            let affected = self.pause_connection(&conn).await?;
            *process = None;
            affected
        };
        self.refresh_active().await;
        let result = self.connection_status(id).await?;
        drop(process);
        drop(_management);
        self.sync_hosted_authorizations(affected).await;
        Ok(result)
    }

    async fn revoke(&self, id: &str) -> Result<()> {
        let _management = self.management.lock().await;
        let conn = self.connection(id).await?;
        if conn.mode() != IntegrationMode::Local {
            return Err(Error::Invalid("disable the public entrance before revoking the connection"));
        }
        let slot = self.slot(id);
        let mut process = slot.lock().await;
        let _writes = self.writes.lock().await;
        let mut tx = self.store.pool().begin().await?;
        sqlx::query("DELETE FROM integration_connections WHERE id=?").bind(id).execute(&mut *tx).await?;
        sqlx::query("DELETE FROM integration_inbox WHERE connection_id=?").bind(id).execute(&mut *tx).await?;
        let affected = Self::bump_target_authorizations(&mut tx, id).await?;
        sqlx::query("DELETE FROM integration_authorization WHERE source_id=?").bind(id).execute(&mut *tx).await?;
        sqlx::query("DELETE FROM integration_rules WHERE source_id=? OR target_id=?")
            .bind(id)
            .bind(id)
            .execute(&mut *tx)
            .await?;
        sqlx::query(
            "UPDATE integration_deliveries SET state='canceled',text=NULL,target=NULL,reply_ref=NULL,notice=NULL \
                     WHERE connection_id=? AND state='queued'",
        )
        .bind(id)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        self.remove_secret(&conn.revision);
        *process = None;
        self.slots.lock().unwrap().remove(id);
        self.refresh_active().await;
        drop(_writes);
        drop(process);
        drop(_management);
        self.sync_hosted_authorizations(affected).await;
        Ok(())
    }

    async fn pause_connection(&self, conn: &Connection) -> Result<Vec<String>> {
        let _writes = self.writes.lock().await;
        let mut tx = self.store.pool().begin().await?;
        sqlx::query("UPDATE integration_connections SET enabled=0,condition='starting' WHERE id=? AND revision=?")
            .bind(&conn.id)
            .bind(&conn.revision)
            .execute(&mut *tx)
            .await?;
        sqlx::query(
            "UPDATE integration_deliveries SET state='canceled',text=NULL,target=NULL,reply_ref=NULL,notice=NULL \
                     WHERE connection_id=? AND revision=? AND state='queued'",
        )
        .bind(&conn.id)
        .bind(&conn.revision)
        .execute(&mut *tx)
        .await?;
        Self::bump_authorization(&mut tx, Some(&conn.id)).await?;
        let affected = Self::bump_target_authorizations(&mut tx, &conn.id).await?;
        tx.commit().await?;
        Ok(affected)
    }

    fn slot(&self, id: &str) -> PluginSlot {
        self.slots.lock().unwrap().entry(id.to_owned()).or_default().clone()
    }

    async fn open(
        &self,
        conn: &Connection,
        manifest: &IntegrationPluginManifest,
        digest: &str,
        secrets: IntegrationFields,
    ) -> Result<(plugin::Process, Option<String>)> {
        let mut process = plugin::Process::start(&self.package_dir(), manifest, digest, &self.node).await?;
        let p = IntegrationPluginOpen {
            connection_id: conn.id.clone(),
            capabilities: decode(&conn.capabilities)?,
            config: decode(&conn.config)?,
            secrets,
            cursor: conn.cursor.clone(),
        };
        let opened: IntegrationPluginOpened = process.call("connection.open", &p, Duration::from_secs(5)).await?;
        if opened.account_id.as_ref().is_some_and(|id| !opaque(id, 256)) {
            return Err(Error::Plugin);
        }
        Ok((process, opened.account_id))
    }

    async fn prepare(
        &self,
        conn: &Connection,
        slot: &mut Option<(String, plugin::Process)>,
    ) -> Result<plugin::Process> {
        if let Some((revision, mut process)) = slot.take() {
            // 插件可以随时退出，缓存的进程已经退出时换一个新的。
            if revision == conn.revision && !process.exited() {
                return Ok(process);
            }
        }
        let (manifest, digest) = self.manifest(&conn.plugin_id).await?;
        let (process, account) = self.open(conn, &manifest, &digest, self.read_secret(&conn.revision)?).await?;
        if conn.account_id.is_some() && account != conn.account_id {
            return Err(Error::Forbidden);
        }
        if let Some(account) = account.filter(|_| conn.account_id.is_none()) {
            let _writes = self.writes.lock().await;
            let duplicate: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM integration_connections WHERE plugin_id = ? AND account_id = ? AND id != ?)"
            ).bind(&conn.plugin_id).bind(&account).bind(&conn.id).fetch_one(self.store.pool()).await?;
            if duplicate {
                return Err(Error::Forbidden);
            }
            sqlx::query("UPDATE integration_connections SET account_id=? WHERE id=? AND revision=?")
                .bind(account)
                .bind(&conn.id)
                .bind(&conn.revision)
                .execute(self.store.pool())
                .await?;
        }
        Ok(process)
    }

    async fn set_condition(&self, conn: &Connection, condition: &str) {
        let _ =
            sqlx::query("UPDATE integration_connections SET condition=? WHERE id=? AND revision=? AND condition!=?")
                .bind(condition)
                .bind(&conn.id)
                .bind(&conn.revision)
                .bind(condition)
                .execute(self.store.pool())
                .await;
    }
}

fn encode<T: Serialize>(value: &T) -> Result<String> {
    Ok(serde_json::to_string(value)?)
}
fn decode<T: DeserializeOwned>(value: &str) -> Result<T> {
    Ok(serde_json::from_str(value)?)
}
fn new_id() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}
fn key(value: &str) -> bool {
    value.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
        && value.len() <= 96
        && value.bytes().all(|c| c.is_ascii_alphanumeric() || b"_.-".contains(&c))
}
fn opaque(value: &str, max: usize) -> bool {
    !value.is_empty() && value.len() <= max && !value.chars().any(char::is_control)
}
fn valid_fields(fields: &BTreeMap<String, String>, max: usize) -> bool {
    fields.len() <= 32 && fields.iter().all(|(key_, value)| key(key_) && value.len() <= max && !value.contains('\0'))
}
