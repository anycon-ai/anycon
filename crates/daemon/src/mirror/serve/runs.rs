//! 镜像运行的登记、容量和进程生命周期。持久记录与普通会话表独立。
//!
//! 每次成功的 spawn 都从序号 1 开始。B 从发送 spawn 到收到应答期间丢弃这个运行的通知，
//! 因为旧进程的通知可能已经进入连接的发送队列。

use std::collections::{HashMap, HashSet, VecDeque};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::Duration;

use anycon_agent_api::{
    AdapterError, ResumeHandle, WorkspaceBinding, WorkspaceContext, WorkspaceReview, WorkspaceTool,
};
use anycon_protocol::{
    AgentStatus, Empty, ErrorCode, MirrorAckParams, MirrorAttachParams, MirrorAttachResult, MirrorCancelParams,
    MirrorRespondParams, MirrorResultParams, MirrorRunParams, MirrorSendParams, MirrorSetSettingsParams,
    MirrorSetSettingsResult, MirrorSpawnParams, MirrorSpawnResult, MirrorTurnId, RpcError, SessionSettings,
};
use serde_json::json;
use tokio::sync::{mpsc, oneshot, Mutex as AsyncMutex};
use tokio::time::Instant;

use super::calls::{self, Calls};
use super::driver::{self, Command, Driver, Live, Stop, SHUTDOWN_TIMEOUT};
use super::failures::{self, History, Stage};
use super::wire::{self, Events};
use super::workspace::{self, Workspace};
use super::{
    canonical_uuid, internal, invalid, invalid_field, mirror_device_forbidden, mirror_device_not_paired,
    require_paired, scope, storage_error, Owners,
};
use crate::clients::{Caller, ClientHandle};
use crate::config::Config;
use crate::daemon::Ctx;
use crate::store::Store;
use crate::util::now_ms;

/// 源端的运行容量、补发队列和超时。
pub struct MirrorLimits {
    /// 每台设备保留的运行记录数。
    pub stored_runs: usize,
    /// 每台设备在限速窗口内可启动的新运行数。
    pub new_runs_per_window: usize,
    /// 每台设备在限速窗口内可发起的拉起次数，包含续接。
    pub spawns_per_window: usize,
    /// 拉起限速的滑动窗口长度。
    pub spawn_rate_window: Duration,
    /// 每个序号空间可保留的通知大小（未确认通知和仍待结果的调用）。
    pub outbox_bytes: usize,
    /// 断线后等待多久取消当前轮次。
    pub disconnected_turn: Duration,
    /// 无人接收时等待多久关闭空闲运行。
    pub disconnected_idle: Duration,
    /// 发起取消后等待一轮结束的最长时间。
    pub cancel_grace: Duration,
}

impl Default for MirrorLimits {
    fn default() -> Self {
        Self {
            stored_runs: 512,
            new_runs_per_window: 30,
            spawns_per_window: 120,
            spawn_rate_window: Duration::from_secs(60),
            outbox_bytes: 8 * 1024 * 1024,
            disconnected_turn: Duration::from_secs(60),
            disconnected_idle: Duration::from_secs(600),
            cancel_grace: crate::sessions::CANCEL_GRACE,
        }
    }
}

impl MirrorLimits {
    pub(crate) fn configured(limits: &OnceLock<Self>) -> &Self {
        static DEFAULTS: std::sync::LazyLock<MirrorLimits> = std::sync::LazyLock::new(MirrorLimits::default);
        limits.get().unwrap_or(&DEFAULTS)
    }
}

impl Ctx {
    pub(super) fn mirror_limits(&self) -> &MirrorLimits {
        MirrorLimits::configured(&self.clients.mirror_limits)
    }
}

#[derive(Default)]
pub(crate) struct Registry(Mutex<State>);

#[derive(Default)]
struct State {
    runs: HashMap<String, Run>,
    failures: History,
    workspace_tokens: HashMap<String, String>,
    lifecycle: HashMap<String, Weak<AsyncMutex<()>>>,
    devices: HashMap<String, Weak<AsyncMutex<()>>>,
    spawn_rates: HashMap<String, SpawnRate>,
    revoking: HashSet<String>,
    closing: bool,
    source_stopping: bool,
}

#[derive(Default)]
struct SpawnRate {
    requests: VecDeque<Instant>,
    creations: VecDeque<Instant>,
}

fn expire(times: &mut VecDeque<Instant>, now: Instant, window: Duration) {
    while times.front().is_some_and(|time| now.duration_since(*time) >= window) {
        times.pop_front();
    }
}

struct Run {
    requester: String,
    starting: bool,
    new: bool,
    live: Option<Arc<Live>>,
    workspace: Option<Arc<Workspace>>,
}

impl Run {
    fn occupies_slot(&self) -> bool {
        self.starting || self.live.as_ref().is_some_and(|live| !live.is_finished())
    }

    fn running(&self) -> Option<&Arc<Live>> {
        self.live.as_ref().filter(|live| !self.starting && live.is_running())
    }
}

impl State {
    fn remove_run(&mut self, id: &str) {
        if let Some(workspace) = self.runs.remove(id).and_then(|run| run.workspace) {
            self.workspace_tokens.remove(workspace.token());
        }
    }

    fn remaining(&self, requester: &str, max_runs: u32, cfg: &Config, replacing: Option<&str>) -> u32 {
        let (device, total) = self
            .runs
            .iter()
            .filter(|(id, run)| Some(id.as_str()) != replacing && run.occupies_slot())
            .fold((0u32, 0usize), |(device, total), (_, run)| {
                (device + u32::from(run.requester == requester), total + 1)
            });
        let global = cfg.sessions.max_concurrent.saturating_sub(1).saturating_sub(total);
        max_runs.saturating_sub(device).min(global.try_into().unwrap_or(u32::MAX))
    }
}

impl Registry {
    fn warn_spawn_failure(&self, id: &str, requester: &str, agent: &str, stored: bool, kind: &'static str) {
        let should_warn = self.0.lock().unwrap().failures.record_spawn_failure(id, requester, agent, stored, kind);
        if should_warn {
            failures::warn(id, agent, Stage::Spawn, kind, None);
        }
    }

    #[cfg(test)]
    pub(crate) fn outbox_connection(&self, id: &str) -> Option<u64> {
        self.live(id)?.calls.connection().ok().map(|client| client.conn_id)
    }

    pub(super) fn remaining(&self, requester: &str, max_runs: u32, cfg: &Config) -> u32 {
        self.0.lock().unwrap().remaining(requester, max_runs, cfg, None)
    }

    fn lifecycle(&self, id: &str) -> Arc<AsyncMutex<()>> {
        lock_for(&mut self.0.lock().unwrap().lifecycle, id)
    }

    // 同一设备的入库、存量裁剪和范围写入串行化。等待 adapter 前释放。
    pub(super) fn device(&self, id: &str) -> Arc<AsyncMutex<()>> {
        lock_for(&mut self.0.lock().unwrap().devices, id)
    }

    pub(super) fn check_device(&self, requester: &str) -> Result<(), RpcError> {
        if self.0.lock().unwrap().revoking.contains(requester) {
            return Err(mirror_device_not_paired());
        }
        Ok(())
    }

    fn reserve(
        &self,
        id: &str,
        requester: &str,
        max_runs: u32,
        config: &crate::config::ConfigStore,
        new: bool,
    ) -> Result<Reservation<'_>, RpcError> {
        let mut state = self.0.lock().unwrap();
        let cfg = config.get();
        if state.closing || state.source_stopping || !scope::source_enabled(&cfg) {
            return Err(invalid("source_off"));
        }
        if state.remaining(requester, max_runs, &cfg, Some(id)) == 0 {
            return Err(invalid("no_capacity"));
        }
        let State { runs, workspace_tokens, .. } = &mut *state;
        runs.retain(|_, run| {
            let keep = run.occupies_slot();
            if let Some(workspace) = run.workspace.as_ref().filter(|_| !keep) {
                workspace_tokens.remove(workspace.token());
            }
            keep
        });
        let run = state.runs.entry(id.into()).or_insert_with(|| Run {
            requester: requester.into(),
            starting: false,
            new: false,
            live: None,
            workspace: None,
        });
        run.starting = true;
        run.new = new;
        Ok(Reservation { registry: self, id: id.into() })
    }

    fn track_spawn(&self, requester: &str, limits: &MirrorLimits) -> Result<(), RpcError> {
        let mut state = self.0.lock().unwrap();
        let now = Instant::now();
        state.spawn_rates.retain(|_, rate| {
            expire(&mut rate.requests, now, limits.spawn_rate_window);
            expire(&mut rate.creations, now, limits.spawn_rate_window);
            !rate.requests.is_empty() || !rate.creations.is_empty()
        });
        let rate = state.spawn_rates.entry(requester.into()).or_default();
        if rate.requests.len() >= limits.spawns_per_window {
            return Err(invalid("rate_limited"));
        }
        // 后续因 paused、out_of_scope、budget 或 no_capacity 被拒绝也计数，持续重试会触发一个窗口的限速。
        rate.requests.push_back(now);
        Ok(())
    }

    fn check_creation_rate(&self, requester: &str, limits: &MirrorLimits) -> Result<(), RpcError> {
        let mut state = self.0.lock().unwrap();
        let rate = state.spawn_rates.entry(requester.into()).or_default();
        expire(&mut rate.creations, Instant::now(), limits.spawn_rate_window);
        if rate.creations.len() >= limits.new_runs_per_window {
            return Err(invalid("rate_limited"));
        }
        Ok(())
    }

    fn track_creation(&self, requester: &str) {
        self.0.lock().unwrap().spawn_rates.entry(requester.into()).or_default().creations.push_back(Instant::now());
    }

    #[cfg(any(test, feature = "testing"))]
    pub(crate) fn workspace_token_for_test(&self, id: &str) -> Option<String> {
        self.0.lock().unwrap().runs.get(id)?.workspace.as_ref().map(|ws| ws.token().to_string())
    }

    pub(crate) fn workspace(&self, token: &str) -> Result<Arc<Workspace>, RpcError> {
        let state = self.0.lock().unwrap();
        let workspace = state
            .workspace_tokens
            .get(token)
            .and_then(|id| state.runs.get(id))
            .filter(|run| !state.closing && !state.source_stopping && !state.revoking.contains(&run.requester))
            .and_then(|run| run.workspace.as_ref())
            .filter(|workspace| workspace.is_active());
        workspace.cloned().ok_or_else(workspace::bad_token)
    }

    fn live(&self, id: &str) -> Option<Arc<Live>> {
        self.0.lock().unwrap().runs.get(id).and_then(|run| run.live.clone())
    }

    fn lookup(&self, owners: &Owners, id: &str, requester: &str) -> Result<RunLookup, RpcError> {
        let state = self.0.lock().unwrap();
        let owned = owners.owned(id, requester)?;
        if state.revoking.contains(requester) {
            return Err(mirror_device_not_paired());
        }
        if let Some(live) = state.runs.get(id).and_then(Run::running) {
            Ok(RunLookup::Running(live.clone()))
        } else if owned {
            Ok(RunLookup::Inactive)
        } else {
            Ok(RunLookup::Missing)
        }
    }

    pub(super) fn pause_commands(&self, requester: &str) -> Vec<mpsc::Sender<Command>> {
        self.0
            .lock()
            .unwrap()
            .runs
            .values()
            .filter(|run| run.requester == requester)
            .filter_map(Run::running)
            .map(|live| live.commands.clone())
            .collect()
    }
}

enum RunLookup {
    Running(Arc<Live>),
    Inactive,
    Missing,
}

fn lock_for(locks: &mut HashMap<String, Weak<AsyncMutex<()>>>, id: &str) -> Arc<AsyncMutex<()>> {
    if let Some(lock) = locks.get(id).and_then(Weak::upgrade) {
        return lock;
    }
    locks.retain(|_, lock| lock.strong_count() > 0);
    let lock = Arc::new(AsyncMutex::new(()));
    locks.insert(id.into(), Arc::downgrade(&lock));
    lock
}

struct Reservation<'a> {
    registry: &'a Registry,
    id: String,
}

impl Reservation<'_> {
    fn register_workspace(&self, workspace: Arc<Workspace>) {
        let token = workspace.token().to_string();
        let mut state = self.registry.0.lock().unwrap();
        let run = state.runs.get_mut(&self.id).expect("run reserved");
        if let Some(old) = run.workspace.replace(workspace) {
            state.workspace_tokens.remove(old.token());
        }
        state.workspace_tokens.insert(token, self.id.clone());
    }

    fn publish(&self, owners: &Owners, agent: &str, live: Live) {
        let mut state = self.registry.0.lock().unwrap();
        let State { runs, failures, .. } = &mut *state;
        let run = runs.get_mut(&self.id).expect("run reserved");
        owners.insert(self.id.clone(), run.requester.clone());
        run.live = Some(Arc::new(live));
        run.starting = false;
        if run.new {
            failures.promote_pending(&self.id, &run.requester, agent);
        }
        run.new = false;
    }
}

impl Drop for Reservation<'_> {
    fn drop(&mut self) {
        let mut state = self.registry.0.lock().unwrap();
        if let Some(run) = state.runs.get_mut(&self.id) {
            run.starting = false;
            run.new = false;
            if !run.occupies_slot() {
                state.remove_run(&self.id);
            }
        }
    }
}

struct Revocation<'a> {
    registry: &'a Registry,
    requester: &'a str,
}

impl Drop for Revocation<'_> {
    fn drop(&mut self) {
        self.registry.0.lock().unwrap().revoking.remove(self.requester);
    }
}

#[derive(sqlx::FromRow)]
struct RunRecord {
    requester: String,
    agent: String,
    resume: Option<String>,
}

async fn record(store: &Store, run_id: &str) -> Result<Option<RunRecord>, RpcError> {
    sqlx::query_as("SELECT requester, agent, resume FROM mirror_runs WHERE run_id = ?")
        .bind(run_id)
        .fetch_optional(store.pool())
        .await
        .map_err(storage_error)
}

fn run_path(c: &Ctx, id: &str) -> PathBuf {
    c.paths.mirror_dir().join("runs").join(id)
}

async fn create_dir(path: &Path) -> Result<bool, RpcError> {
    // 权限位只在 Unix 上设；Windows 上这个变量不会被改。
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut builder = tokio::fs::DirBuilder::new();
    #[cfg(unix)]
    builder.mode(0o700);
    match builder.create(path).await {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            if tokio::fs::symlink_metadata(path).await.is_ok_and(|meta| meta.is_dir()) {
                Ok(false)
            } else {
                Err(internal("mirror run path is not a directory"))
            }
        }
        Err(_) => Err(internal("could not create mirror run directory")),
    }
}

/// 运行目录的每一级都必须是实际目录。调用方持有运行的生命周期锁。
async fn find_run_dir(c: &Ctx, id: &str) -> io::Result<Option<PathBuf>> {
    let mirror = c.paths.mirror_dir();
    let path = run_path(c, id);
    for dir in [&mirror, &mirror.join("runs"), &path] {
        match tokio::fs::symlink_metadata(dir).await {
            Ok(meta) if meta.is_dir() => {}
            Ok(_) => return Ok(None),
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e),
        }
    }
    Ok(Some(path))
}

/// 清掉上一次进程未能释放的提示文件。
async fn clear_run_prompts(path: &Path) -> io::Result<()> {
    let mut entries = tokio::fs::read_dir(path).await?;
    while let Some(entry) = entries.next_entry().await? {
        let name = entry.file_name();
        let name = name.as_encoded_bytes();
        if !name.starts_with(b"prompt-") || !name.ends_with(b".md") || !entry.file_type().await?.is_file() {
            continue;
        }
        if let Err(e) = tokio::fs::remove_file(entry.path()).await {
            // 正常退出的进程也可能刚刚释放了这个文件。
            if e.kind() != io::ErrorKind::NotFound {
                return Err(e);
            }
        }
    }
    Ok(())
}

async fn remove_dir(c: &Ctx, id: &str) {
    let result = async {
        let Some(path) = find_run_dir(c, id).await? else { return Ok(()) };
        remove_codex_home(&path).await?;
        clear_run_prompts(&path).await?;
        tokio::fs::remove_dir(path).await
    }
    .await;
    if let Err(e) = result {
        if e.kind() != io::ErrorKind::NotFound {
            tracing::warn!(run_id = %id, "could not remove mirror run directory");
        }
    }
}

async fn remove_codex_home(run: &Path) -> io::Result<()> {
    let path = run.join(anycon_adapters::codex::MIRROR_HOME_DIR);
    let meta = match tokio::fs::symlink_metadata(&path).await {
        Ok(meta) => meta,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    // remove_dir_all 不跟符号链接。凭证的硬链接也只删私有目录里的名字。
    if meta.is_dir() {
        anycon_adapters::codex::flush_mirror_auth(run).await?;
        return tokio::fs::remove_dir_all(path).await;
    }
    let kind = meta.file_type();
    if kind.is_symlink() {
        #[cfg(windows)]
        {
            use std::os::windows::fs::FileTypeExt;
            if kind.is_symlink_dir() {
                return tokio::fs::remove_dir(path).await;
            }
        }
        return tokio::fs::remove_file(path).await;
    }
    Ok(())
}

fn validate_payload(p: &MirrorSpawnParams) -> Result<(), RpcError> {
    const KIB: usize = 1024;
    if p.tools.len() > 64 {
        return Err(invalid_field("tools"));
    }
    // 工具名会被拼进 agent 的放行规则：逗号或通配符会让一条规则盖住别的工具；
    // 同名的两项一份要审、一份不要审时，对接层和 daemon 各认一份。所以只收
    // 字母、数字、`_`、`-`，首字符是字母，不含连续两个下划线（`__` 在 agent 的规则语法里分隔
    // server 和工具），且不重复。规则与 `anycon-adapters` 的 `check_tool_names` 完全一致，改一处要改另一处。
    let mut seen = std::collections::HashSet::new();
    for tool in &p.tools {
        let name_ok = !tool.name.is_empty()
            && tool.name.len() <= 64
            && tool.name.starts_with(|c: char| c.is_ascii_alphabetic())
            && !tool.name.contains("__")
            && tool.name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
        if !name_ok || !seen.insert(tool.name.as_str()) {
            return Err(invalid_field("tools.name"));
        }
        if tool.description.len() > 8 * KIB {
            return Err(invalid_field("tools.description"));
        }
        if serde_json::to_vec(&tool.input_schema).map_err(|_| invalid_field("tools.input_schema"))?.len() > 32 * KIB {
            return Err(invalid_field("tools.input_schema"));
        }
    }
    let ctx = &p.context;
    for (field, len, cap) in [
        ("context.environment", ctx.environment.len(), 8 * KIB),
        ("context.claude_md", ctx.claude_md.as_ref().map_or(0, String::len), 40 * KIB),
        ("context.agents_md", ctx.agents_md.as_ref().map_or(0, String::len), 40 * KIB),
        ("context.system_prompt_append", ctx.system_prompt_append.as_ref().map_or(0, String::len), 64 * KIB),
    ] {
        if len > cap {
            return Err(invalid_field(field));
        }
    }
    Ok(())
}

pub(crate) async fn spawn(
    c: &Ctx,
    caller: &Caller,
    client: &Arc<ClientHandle>,
    p: MirrorSpawnParams,
) -> Result<(MirrorSpawnResult, oneshot::Sender<()>), RpcError> {
    let id = &p.run_id;
    let requester = &caller.device_id;
    let registry = &c.mirror_runs;
    let lifecycle = registry.lifecycle(id);
    let _lifecycle = lifecycle.lock().await;
    let device = registry.device(requester);
    let admission = device.lock().await;
    let owners = c.clients.mirror_owners();
    owners.check(id, requester)?;
    require_paired(c, requester).map_err(|_| mirror_device_not_paired())?;
    registry.check_device(requester)?;
    let limits = c.mirror_limits();
    let cfg = c.config.get();
    {
        let state = registry.0.lock().unwrap();
        if state.closing || state.source_stopping || !scope::source_enabled(&cfg) {
            return Err(invalid("source_off"));
        }
    }
    registry.track_spawn(requester, limits)?;
    let scope = scope::read(&c.store, requester).await?;
    if scope.paused {
        return Err(invalid("paused"));
    }
    let old = record(&c.store, id).await?;
    let stored = old.is_some();
    if old.as_ref().is_some_and(|row| row.requester != *requester) {
        return Err(mirror_device_forbidden());
    }
    if !scope.agents.contains(&p.agent)
        || !scope::model_allowed(&scope, p.settings.model.as_deref())
        || old.as_ref().is_some_and(|row| row.agent != p.agent)
    {
        return Err(invalid("out_of_scope"));
    }
    let info = c
        .agents
        .info(&p.agent)
        .filter(|info| info.enabled && info.status == AgentStatus::Ready && info.capabilities.mirrorable)
        .ok_or_else(|| invalid("agent_not_ready"))?;
    let adapter = c.agents.adapter(&p.agent).ok_or_else(|| invalid("agent_not_ready"))?;
    if p.settings.review && !info.capabilities.mirror_reviewer {
        return Err(invalid("no_reviewer"));
    }

    let acp_mirror = anycon_adapters::acp::registry_entry(&p.agent).and_then(|entry| entry.mirror).is_some();
    let uses_mcp =
        acp_mirror || matches!(p.agent.as_str(), anycon_adapters::claude_code::ID | anycon_adapters::codex::ID);
    let executable = if uses_mcp {
        crate::sys::anycon_executable()
            .ok_or_else(|| internal("could not find the anycon executable for the workspace server"))?
    } else {
        // 使用 WorkspaceCaller 的 adapter 不启动本机 MCP 进程。
        PathBuf::new()
    };

    if registry.0.lock().unwrap().remaining(requester, scope.max_runs, &cfg, Some(id)) == 0 {
        return Err(invalid("no_capacity"));
    }
    if scope::remaining_turns(&c.store, requester, &scope).await? == 0 {
        return Err(invalid("budget"));
    }
    validate_payload(&p)?;
    let reviewed = p.settings.review;
    let requested = SessionSettings { model: p.settings.model, thinking: p.settings.thinking, ..Default::default() };
    let codex_settings = if p.agent == anycon_adapters::codex::ID {
        let settings = c.agents.apply_defaults(&p.agent, &info, requested.clone());
        anycon_adapters::codex::validate_mirror_settings(&info, &settings).map_err(|error| {
            registry.warn_spawn_failure(id, requester, &p.agent, stored, wire::error_kind(&error));
            mirror_spawn_error(&p.agent, error)
        })?;
        Some(settings)
    } else {
        None
    };
    if old.is_none() {
        registry.check_creation_rate(requester, limits)?;
    }
    let reservation = registry.reserve(id, requester, scope.max_runs, &c.config, old.is_none())?;
    if old.is_none() {
        make_storage_room(c, requester).await?;
        // 拉起失败也占额度，防止无限重试。同一分钟内反复拉起失败时，从第 31 次起会收到 rate_limited。
        registry.track_creation(requester);
    }
    drop(admission);

    // 所有检查通过后才关旧进程。换代期间旧名额继续占用。
    if let Some(live) = registry.live(id) {
        live.stop(Stop::Replace).await;
    }
    let resume = match old {
        Some(_) => record(&c.store, id)
            .await?
            .and_then(|row| row.resume)
            .map(|resume| serde_json::from_str::<ResumeHandle>(&resume))
            .transpose()
            .map_err(storage_error)?,
        None => None,
    };
    let resumed = resume.is_some();
    let settings = codex_settings.unwrap_or_else(|| c.agents.apply_defaults(&p.agent, &info, requested));
    let model = settings.model.clone();

    let mirror_dir = c.paths.mirror_dir();
    create_dir(&mirror_dir).await?;
    create_dir(&mirror_dir.join("runs")).await?;
    let cwd = run_path(c, id);
    let created = create_dir(&cwd).await?;
    if !created {
        let path = find_run_dir(c, id)
            .await
            .map_err(|_| internal("could not open mirror run directory"))?
            .ok_or_else(|| internal("mirror run path is not a directory"))?;
        clear_run_prompts(&path).await.map_err(|_| internal("could not remove stale mirror prompt files"))?;
    }
    let mut req = c.agents.spawn_request(adapter.as_ref(), info.clone(), id, cwd, settings);
    req.resume = resume;
    if uses_mcp {
        req.env = c.env.for_mirrored_agent(&cfg, &p.agent, &req.config.env, id);
    }
    let review = reviewed.then(WorkspaceReview::default);
    let calls = Calls::reviewed(id.clone(), client.clone(), limits.outbox_bytes, review.clone(), &p.tools);
    let wire = Events::new(p.tools.iter().map(|tool| tool.name.clone()).collect());
    let workspace = Arc::new(Workspace::new(p.tools.clone(), &calls));
    let socket = c.paths.sock();
    let socket = if socket.is_absolute() { socket } else { std::path::absolute(socket).map_err(storage_error)? };
    let server = workspace.server(&socket, executable);
    reservation.register_workspace(workspace);
    req.workspace = Some(WorkspaceBinding {
        server,
        parents: calls.parents.clone(),
        review,
        tools: p
            .tools
            .into_iter()
            .map(|t| WorkspaceTool {
                name: t.name,
                description: t.description,
                input_schema: t.input_schema,
                read_only: t.read_only,
                review: t.review,
            })
            .collect(),
        context: WorkspaceContext {
            environment: p.context.environment,
            claude_md: p.context.claude_md,
            agents_md: p.context.agents_md,
            system_prompt_append: p.context.system_prompt_append,
        },
        caller: Arc::new(calls::Caller(Arc::downgrade(&calls))),
    });
    // ACP 镜像须给两轮预检和初始化、续接及设置请求留出各自的超时预算。
    let spawn_timeout = if acp_mirror { Duration::from_secs(55) } else { SHUTDOWN_TIMEOUT };
    let spawned = match tokio::time::timeout(spawn_timeout, adapter.spawn(req)).await {
        Ok(Ok(handle)) => Ok(handle),
        Ok(Err(error)) => {
            registry.warn_spawn_failure(id, requester, &p.agent, stored, wire::error_kind(&error));
            Err(mirror_spawn_error(&p.agent, error))
        }
        Err(_) => {
            registry.warn_spawn_failure(id, requester, &p.agent, stored, "timeout");
            Err(internal("could not start mirror agent (timeout)"))
        }
    };
    let mut handle = match spawned {
        Ok(handle) => handle,
        Err(error) => {
            if created {
                remove_dir(c, id).await;
            }
            return Err(error);
        }
    };

    let admission = device.lock().await;
    if let Err(e) = save(c, id, requester, &p.agent, handle.resume_handle()).await {
        drop(admission);
        calls.close(true);
        driver::shutdown_handle(handle.as_mut()).await;
        if created {
            remove_dir(c, id).await;
        }
        return Err(e);
    }
    let (live, ready) = Driver::start(c, id.clone(), requester.clone(), calls, info, wire, handle);
    reservation.publish(owners, &p.agent, live);
    drop(admission);
    c.audit
        .record(
            caller,
            "mirror.spawn",
            Some(id),
            json!({
                "requester": requester, "agent": p.agent, "model": model, "resumed": resumed,
                "review": reviewed
            }),
        )
        .await;
    Ok((MirrorSpawnResult { resumed }, ready))
}

fn mirror_spawn_error(agent: &str, error: AdapterError) -> RpcError {
    match error {
        AdapterError::InvalidSettings { field, reason }
            if agent == anycon_adapters::codex::ID
                || (field == "model" && reason == anycon_adapters::acp::MIRROR_MODEL_REQUIRED) =>
        {
            RpcError::invalid_settings(field, reason)
        }
        AdapterError::UnsupportedVersion(reason)
            if agent == anycon_adapters::codex::ID && reason == anycon_adapters::codex::UNSUPPORTED_MIRROR =>
        {
            internal(anycon_adapters::codex::UNSUPPORTED_MIRROR)
        }
        AdapterError::Spawn(reason) if reason.starts_with(anycon_adapters::acp::MIRROR_ISOLATION_ERROR) => {
            internal(anycon_adapters::acp::MIRROR_ISOLATION_ERROR)
        }
        AdapterError::Spawn(reason) if reason.starts_with(anycon_adapters::acp::MIRROR_UNCHECKED_ERROR) => {
            internal(anycon_adapters::acp::MIRROR_UNCHECKED_ERROR)
        }
        other => {
            RpcError::new(ErrorCode::Internal, format!("could not start mirror agent ({})", wire::error_kind(&other)))
        }
    }
}

async fn save(c: &Ctx, id: &str, requester: &str, agent: &str, resume: Option<ResumeHandle>) -> Result<(), RpcError> {
    let ts = now_ms() as i64;
    let resume = resume.as_ref().map(serde_json::to_string).transpose().map_err(storage_error)?;
    sqlx::query(
        "INSERT INTO mirror_runs (run_id, requester, agent, resume, created_ms, last_used_ms)
         VALUES (?, ?, ?, ?, ?, ?)
         ON CONFLICT (run_id) DO UPDATE SET last_used_ms = MAX(mirror_runs.last_used_ms, excluded.last_used_ms),
         resume = COALESCE(excluded.resume, mirror_runs.resume)",
    )
    .bind(id)
    .bind(requester)
    .bind(agent)
    .bind(resume)
    .bind(ts)
    .bind(ts)
    .execute(c.store.pool())
    .await
    .map_err(storage_error)?;
    Ok(())
}

async fn command<T>(
    commands: &mpsc::Sender<Command>,
    make: impl FnOnce(oneshot::Sender<Result<T, RpcError>>) -> Command,
) -> Result<T, RpcError> {
    let (tx, rx) = oneshot::channel();
    commands.send(make(tx)).await.map_err(|_| driver::not_running())?;
    rx.await.map_err(|_| driver::not_running())?
}

fn live_commands(c: &Ctx, caller: &Caller, id: &str) -> Result<mpsc::Sender<Command>, RpcError> {
    match c.mirror_runs.lookup(c.clients.mirror_owners(), id, &caller.device_id)? {
        RunLookup::Running(live) => Ok(live.commands.clone()),
        RunLookup::Inactive => Err(driver::not_running()),
        RunLookup::Missing => Err(not_found()),
    }
}

fn not_found() -> RpcError {
    RpcError::new(ErrorCode::NotFound, "mirror run not found")
}

pub(super) async fn pause(c: &Ctx, commands: Vec<mpsc::Sender<Command>>) {
    let _ = futures::future::join_all(
        commands.iter().map(|tx| tokio::time::timeout(c.mirror_limits().cancel_grace, command(tx, Command::Pause))),
    )
    .await;
}

pub(crate) async fn send(c: &Ctx, caller: &Caller, p: MirrorSendParams) -> Result<Empty, RpcError> {
    if c.mirror_runs.0.lock().unwrap().source_stopping || !scope::source_enabled(&c.config.get()) {
        return Err(invalid("source_off"));
    }
    if !matches!(&p.turn, MirrorTurnId::User { generation, sequence } if canonical_uuid(generation) && *sequence > 0) {
        return Err(invalid_field("turn"));
    }
    let commands = live_commands(c, caller, &p.run_id)?;
    command(&commands, |reply| Command::Send(p, reply)).await?;
    Ok(Empty {})
}

pub(crate) async fn cancel(c: &Ctx, caller: &Caller, p: MirrorCancelParams) -> Result<Empty, RpcError> {
    let commands = live_commands(c, caller, &p.run_id)?;
    command(&commands, |reply| Command::Cancel(p, reply)).await?;
    Ok(Empty {})
}

pub(crate) async fn respond(c: &Ctx, caller: &Caller, p: MirrorRespondParams) -> Result<Empty, RpcError> {
    let commands = live_commands(c, caller, &p.run_id)?;
    command(&commands, |reply| Command::Respond(p, reply)).await?;
    Ok(Empty {})
}

pub(crate) async fn settings(
    c: &Ctx,
    caller: &Caller,
    p: MirrorSetSettingsParams,
) -> Result<MirrorSetSettingsResult, RpcError> {
    let commands = live_commands(c, caller, &p.run_id)?;
    command(&commands, |reply| Command::Settings(p.settings, reply)).await
}

pub(crate) fn attach(
    c: &Ctx,
    caller: &Caller,
    client: &Arc<ClientHandle>,
    p: MirrorAttachParams,
) -> Result<MirrorAttachResult, RpcError> {
    if c.mirror_runs.0.lock().unwrap().source_stopping || !scope::source_enabled(&c.config.get()) {
        return Ok(MirrorAttachResult { gap: true });
    }
    let gap = match c.mirror_runs.lookup(c.clients.mirror_owners(), &p.run_id, &caller.device_id)? {
        RunLookup::Running(live) => !live.calls.attach(client, p.after_seq),
        RunLookup::Inactive => true,
        RunLookup::Missing => return Err(not_found()),
    };
    Ok(MirrorAttachResult { gap })
}

pub(crate) fn ack(c: &Ctx, caller: &Caller, p: MirrorAckParams) -> Result<Empty, RpcError> {
    if let RunLookup::Running(live) = c.mirror_runs.lookup(c.clients.mirror_owners(), &p.run_id, &caller.device_id)? {
        live.calls.ack(p.seq);
    }
    Ok(Empty {})
}

#[cfg(any(test, feature = "testing"))]
pub(crate) fn outbox_stats(c: &Ctx, id: &str) -> Option<(bool, usize)> {
    c.mirror_runs.live(id).map(|live| live.calls.stats())
}

pub(crate) fn result(c: &Ctx, caller: &Caller, p: MirrorResultParams) -> Result<Empty, RpcError> {
    let run = c.mirror_runs.lookup(c.clients.mirror_owners(), &p.run_id, &caller.device_id)?;
    calls::validate(&p)?;
    if let RunLookup::Running(live) = run {
        live.calls.result(p);
    }
    Ok(Empty {})
}

pub(crate) async fn shutdown(c: &Ctx, caller: &Caller, p: MirrorRunParams) -> Result<Empty, RpcError> {
    let lifecycle = c.mirror_runs.lifecycle(&p.run_id);
    let _lifecycle = lifecycle.lock().await;
    let owners = c.clients.mirror_owners();
    let owned = owners.owned(&p.run_id, &caller.device_id)?;
    c.mirror_runs.check_device(&caller.device_id)?;
    stop(c, &p.run_id, Stop::Shutdown).await;
    if owned {
        let cleanup = async {
            if let Some(path) = find_run_dir(c, &p.run_id).await? {
                clear_run_prompts(&path).await?;
            }
            Ok::<(), io::Error>(())
        };
        if cleanup.await.is_err() {
            tracing::warn!(run_id = %p.run_id, "could not remove stale mirror prompt files");
        }
    }
    Ok(Empty {})
}

pub(crate) async fn forget(c: &Ctx, caller: &Caller, p: MirrorRunParams) -> Result<Empty, RpcError> {
    let id = &p.run_id;
    let lifecycle = c.mirror_runs.lifecycle(id);
    let _lifecycle = lifecycle.lock().await;
    let owners = c.clients.mirror_owners();
    owners.check(id, &caller.device_id)?;
    c.mirror_runs.check_device(&caller.device_id)?;
    if owners.is_owned_by(id, &caller.device_id) {
        stop(c, id, Stop::Shutdown).await;
        let device = c.mirror_runs.device(&caller.device_id);
        let _device = device.lock().await;
        delete_record(c, id).await?;
    } else {
        c.mirror_runs.0.lock().unwrap().failures.forget_pending(id, &caller.device_id);
    }
    Ok(Empty {})
}

async fn delete_record(c: &Ctx, id: &str) -> Result<(), RpcError> {
    sqlx::query("DELETE FROM mirror_runs WHERE run_id = ?")
        .bind(id)
        .execute(c.store.pool())
        .await
        .map_err(storage_error)?;
    {
        let mut state = c.mirror_runs.0.lock().unwrap();
        c.clients.mirror_owners().remove(id);
        state.failures.forget(id);
        // 自动裁剪也可能遇到已退出但尚未从登记表清走的进程。
        state.remove_run(id);
    }
    remove_dir(c, id).await;
    Ok(())
}

async fn make_storage_room(c: &Ctx, requester: &str) -> Result<(), RpcError> {
    let ids: Vec<String> = sqlx::query_scalar(
        "SELECT run_id FROM mirror_runs WHERE requester = ? ORDER BY last_used_ms, created_ms, run_id",
    )
    .bind(requester)
    .fetch_all(c.store.pool())
    .await
    .map_err(storage_error)?;
    let registry = &c.mirror_runs;
    let reserved = registry.0.lock().unwrap().runs.values().filter(|run| run.requester == requester && run.new).count();
    let excess = (ids.len() + reserved).saturating_sub(c.mirror_limits().stored_runs);
    if excess == 0 {
        return Ok(());
    }
    let mut victims = Vec::new();
    for id in ids {
        // 只裁剪休眠记录。续接它的请求可能已持有生命周期锁、正在等待设备锁。
        let Ok(victim) = registry.lifecycle(&id).try_lock_owned() else { continue };
        if registry.0.lock().unwrap().runs.get(&id).is_some_and(Run::occupies_slot) {
            continue;
        }
        victims.push((id, victim));
        if victims.len() == excess {
            break;
        }
    }
    if victims.len() < excess {
        return Err(invalid("no_capacity"));
    }
    for (id, _victim) in victims {
        delete_record(c, &id).await?;
    }
    Ok(())
}

async fn stop(c: &Ctx, id: &str, how: Stop) {
    if let Some(live) = c.mirror_runs.live(id) {
        live.stop(how).await;
        c.mirror_runs.0.lock().unwrap().remove_run(id);
    }
}

async fn stop_all(c: &Ctx, ids: Vec<String>, requester: Option<&str>, how: Stop) {
    futures::future::join_all(ids.iter().map(|id| async {
        let lifecycle = c.mirror_runs.lifecycle(id);
        let _lifecycle = lifecycle.lock().await;
        let matches = requester.is_none_or(|requester| {
            c.mirror_runs.0.lock().unwrap().runs.get(id).is_some_and(|run| run.requester == requester)
        });
        if matches {
            stop(c, id, how).await;
        }
    }))
    .await;
}

pub(crate) async fn revoke(
    c: &Ctx,
    id: &str,
    caller: &Caller,
    conn_id: u64,
    req: &anycon_protocol::RpcId,
) -> Result<bool, RpcError> {
    let registry = &c.mirror_runs;
    let device = registry.device(id);
    let admission = device.lock().await;
    require_paired(c, id)?;
    registry.check_device(id)?;
    let active = {
        let mut state = registry.0.lock().unwrap();
        state.revoking.insert(id.into());
        state.runs.iter().filter(|(_, run)| run.requester == id).map(|(run, _)| run.clone()).collect()
    };
    let _revoking = Revocation { registry, requester: id };
    drop(admission);
    // 由 hub 的关闭码结束 B 上的会话，避免普通退出先到并把这一轮标为失败。
    tokio::join!(stop_all(c, active, Some(id), Stop::Revoke), super::checks::stop_device(c, id));

    let admission = device.lock().await;
    let runs: Vec<String> = sqlx::query_scalar("SELECT run_id FROM mirror_runs WHERE requester = ?")
        .bind(id)
        .fetch_all(c.store.pool())
        .await
        .map_err(storage_error)?;
    // 与配对记录在一个事务里删除三张表中的数据。
    let notified = c.peers.revoke(id, caller, conn_id, req).await?;
    c.clients.unregister_device(id);
    {
        let mut state = registry.0.lock().unwrap();
        state.spawn_rates.remove(id);
        state.failures.revoke(id);
        for run in &runs {
            c.clients.mirror_owners().remove(run);
            state.failures.forget(run);
        }
    }
    // 持有运行锁清目录，避免删掉另一台设备刚以这个 UUID 创建的目录。
    drop(admission);
    futures::future::join_all(runs.iter().map(|id| async {
        let lifecycle = registry.lifecycle(id);
        let _lifecycle = lifecycle.lock().await;
        if record(&c.store, id).await.is_ok_and(|row| row.is_none()) {
            remove_dir(c, id).await;
        }
    }))
    .await;
    Ok(notified)
}

pub(crate) fn spawn_config_watcher(c: &Arc<Ctx>) -> tokio::task::JoinHandle<()> {
    let mut config = c.config.subscribe();
    let mut stops = c.config.mirror_source_stops();
    let c = Arc::downgrade(c);
    tokio::spawn(async move {
        while config.changed().await.is_ok() {
            let Some(c) = c.upgrade() else { return };
            let current = c.config.mirror_source_stops();
            if current == stops {
                continue;
            }
            stops = current;
            let ids = {
                let mut state = c.mirror_runs.0.lock().unwrap();
                state.source_stopping = true;
                state.runs.keys().cloned().collect()
            };
            // 先断开传输，让在途通知随旧通道作废；运行随后走吊销用的静默关停。
            c.peers.disconnect_mirror_devices().await;
            stop_all(&c, ids, None, Stop::Revoke).await;
            c.mirror_runs.0.lock().unwrap().source_stopping = false;
        }
    })
}

pub(crate) async fn shutdown_all(c: &Ctx) {
    let ids = {
        let mut state = c.mirror_runs.0.lock().unwrap();
        state.closing = true;
        state.runs.keys().cloned().collect()
    };
    stop_all(c, ids, None, Stop::Shutdown).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn mirror_spawn_reports_not_paired_if_device_is_revoked_after_dispatch() {
        use anycon_protocol::methods;

        let td = crate::testutil::TestDaemon::start_mirror_serve(&[]).await;
        let mut owner = td.local_cli_client();
        let mut device = td.mirror_device_client("b", "B").await;
        let run_id = uuid::Uuid::new_v4().to_string();
        let lifecycle = td.ctx.mirror_runs.lifecycle(&run_id);
        let guard = lifecycle.lock().await;
        let mut spawn = Box::pin(device.call::<MirrorSpawnResult>(
            &td,
            methods::MIRROR_SPAWN,
            json!({"run_id":run_id,"agent":"mock","settings":{},"context":{"environment":"test"},"tools":[]}),
        ));
        // 让请求通过分发的配对检查，停在运行的生命周期锁上。
        assert!(futures::poll!(&mut spawn).is_pending());
        let _: Empty = owner.call(&td, methods::NODE_REVOKE_DEVICE, json!({"device_id":"b"})).await.unwrap();
        assert!(td.ctx.peers.record("b").is_none());
        drop(guard);

        let error = spawn.await.unwrap_err();
        assert_eq!(error.stable_code(), Some(ErrorCode::Forbidden));
        assert_eq!(error.data.unwrap().reason.as_deref(), Some("not_paired"));
        td.shutdown().await;
    }

    #[tokio::test]
    async fn bundle_uploads_are_refused_once_revocation_has_started() {
        use anycon_protocol::{BlobPurpose, BlobPutBeginParams, DeviceKind};

        let td = crate::testutil::TestDaemon::start_mirror_serve(&[("mirror.checks", "true")]).await;
        let _device = td.mirror_device_client("b", "B").await;
        // 吊销进行中：配对记录还在
        td.ctx.mirror_runs.0.lock().unwrap().revoking.insert("b".into());
        let caller = Caller { device_id: "b".into(), device_name: "B".into(), kind: DeviceKind::Mirror, local: false };
        let params = BlobPutBeginParams {
            name: "check.bundle".into(),
            mime: "application/octet-stream".into(),
            size: 1,
            sha256: "0".repeat(64),
            purpose: Some(BlobPurpose::GitBundle),
        };
        let error = super::super::checks::put_bundle(&td.ctx, &caller, params).await.unwrap_err();
        assert_eq!(error.data.unwrap().reason.as_deref(), Some("not_paired"));
        assert_eq!(std::fs::read_dir(td.ctx.bundles.dir()).unwrap().count(), 0);
        td.shutdown().await;
    }

    #[tokio::test]
    async fn mirror_cleanup_removes_the_private_hard_link_and_keeps_user_credentials() {
        let dir = tempfile::tempdir().unwrap();
        let run = dir.path().join("run");
        let home = run.join(anycon_adapters::codex::MIRROR_HOME_DIR);
        let source = dir.path().join("auth.json");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(&source, "user credentials").unwrap();
        std::fs::hard_link(&source, home.join("auth.json")).unwrap();

        remove_codex_home(&run).await.unwrap();
        assert!(!home.exists());
        assert_eq!(std::fs::read_to_string(source).unwrap(), "user credentials");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn mirror_cleanup_unlinks_a_symlinked_codex_home_without_following_it() {
        let run = tempfile::tempdir().unwrap();
        let user = tempfile::tempdir().unwrap();
        let auth = user.path().join("auth.json");
        std::fs::write(&auth, "user credentials").unwrap();
        let link = run.path().join(anycon_adapters::codex::MIRROR_HOME_DIR);
        std::os::unix::fs::symlink(user.path(), &link).unwrap();
        remove_codex_home(run.path()).await.unwrap();
        assert!(std::fs::symlink_metadata(link).is_err());
        assert_eq!(std::fs::read_to_string(auth).unwrap(), "user credentials");
    }

    #[tokio::test(start_paused = true)]
    async fn mirror_spawn_rate_windows_expire_individual_attempts() {
        let limits = MirrorLimits {
            new_runs_per_window: 1,
            spawns_per_window: 2,
            spawn_rate_window: Duration::from_secs(2),
            ..Default::default()
        };
        let registry = Registry::default();
        registry.track_spawn("b", &limits).unwrap();
        registry.check_creation_rate("b", &limits).unwrap();
        registry.track_creation("b");

        tokio::time::advance(limits.spawn_rate_window / 2).await;
        registry.track_spawn("b", &limits).unwrap();
        for result in [registry.track_spawn("b", &limits), registry.check_creation_rate("b", &limits)] {
            let error = result.unwrap_err();
            assert_eq!(error.stable_code(), Some(ErrorCode::Invalid));
            assert_eq!(error.data.unwrap().reason.as_deref(), Some("rate_limited"));
        }

        tokio::time::advance(limits.spawn_rate_window / 2).await;
        registry.check_creation_rate("b", &limits).unwrap();
        registry.track_spawn("b", &limits).unwrap();
        assert_eq!(
            registry.track_spawn("b", &limits).unwrap_err().data.unwrap().reason.as_deref(),
            Some("rate_limited")
        );
    }
}
