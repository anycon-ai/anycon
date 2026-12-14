//! 更新的机器级策略、触发互斥和持久状态。

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use anycon_protocol::{
    NodeUpdateChanged, NodeUpdateStatus, UpdateManagedBy, UpdatePhase, UpdateReason, UpdateRollback,
};
use serde::{Deserialize, Serialize};

use crate::config::{Config, Paths};

use super::{is_newer, Version, RUNNING_VERSION};

const STATE: &str = "update-install.json";
const MARKER: &str = ".anycon-install";
const MARKER_CONTENT: &str = "anycon-release-install-v1\n";

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct State {
    phase: UpdatePhase,
    version: Option<String>,
    reason: Option<UpdateReason>,
    last_rollback: Option<UpdateRollback>,
    rejected: std::collections::BTreeSet<String>,
}

impl State {
    fn active(&self) -> bool {
        matches!(
            self.phase,
            UpdatePhase::Downloading
                | UpdatePhase::Verifying
                | UpdatePhase::WaitingForIdle
                | UpdatePhase::Installing
                | UpdatePhase::RollingBack
        )
    }

    fn status(&self, cfg: &Config, managed_by: UpdateManagedBy) -> NodeUpdateStatus {
        NodeUpdateStatus {
            managed_by,
            auto: cfg.update.auto,
            remote: cfg.update.remote,
            phase: self.phase,
            version: self.version.clone(),
            reason: self.reason,
            last_rollback: self.last_rollback.clone(),
            last_check_ms: None,
            check_disabled: false,
        }
    }
}

#[cfg(all(any(target_os = "macos", target_os = "linux"), any(target_arch = "x86_64", target_arch = "aarch64")))]
pub(super) fn pending_rollback(paths: &Paths, version: &Version, reason: UpdateReason) -> std::io::Result<()> {
    let mut state = load(paths);
    state.phase = UpdatePhase::RollingBack;
    state.version = Some(version.to_string());
    state.reason = Some(reason);
    save(paths, &state)
}

fn load(paths: &Paths) -> State {
    std::fs::read(paths.home.join(STATE)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

fn save(paths: &Paths, state: &State) -> std::io::Result<()> {
    crate::identity::write_private(&paths.home.join(STATE), &serde_json::to_string(state)?)
}

#[cfg(all(any(target_os = "macos", target_os = "linux"), any(target_arch = "x86_64", target_arch = "aarch64")))]
pub(super) fn finish_trial(paths: &Paths, version: &Version, reason: Option<UpdateReason>) -> std::io::Result<()> {
    let mut state = load(paths);
    let version = version.to_string();
    state.version = Some(version.clone());
    state.reason = reason;
    state.phase = match reason {
        Some(UpdateReason::RestoreFailed) => UpdatePhase::Failed,
        Some(reason) => {
            if matches!(
                reason,
                UpdateReason::StartupFailed | UpdateReason::HealthTimeout | UpdateReason::SnapshotFailed
            ) {
                state.rejected.insert(version.clone());
            }
            state.last_rollback = Some(UpdateRollback { version, reason });
            UpdatePhase::RolledBack
        }
        None => UpdatePhase::Updated,
    };
    save(paths, &state)
}

#[derive(Debug, thiserror::Error)]
#[error("{message}")]
pub struct InstallError {
    pub reason: UpdateReason,
    message: &'static str,
}

pub(crate) fn failure(reason: UpdateReason) -> InstallError {
    InstallError { reason, message: reason_message(reason) }
}

pub fn reason_message(reason: UpdateReason) -> &'static str {
    match reason {
        UpdateReason::RemoteDisabled => "remote updates are disabled on this machine",
        UpdateReason::NoUpdate => "no newer stable version is known",
        UpdateReason::Busy => "an update is already in progress",
        UpdateReason::AlreadyRolledBack => "this version was rolled back; retry it locally with anycon update",
        UpdateReason::UnsupportedInstallation => "this installation cannot update itself",
        UpdateReason::CheckFailed => "could not check anycon.ai for a newer release",
        UpdateReason::CheckDisabled => {
            "update checks are turned off on this machine; run `anycon config set update.check true` there to turn them on"
        }
        UpdateReason::DownloadFailed => "could not download the GitHub release assets",
        UpdateReason::ProvenanceFailed => "could not verify GitHub build provenance; check the system clock and upgrade manually if verification still fails",
        UpdateReason::InvalidArchive => "the release archive has unexpected contents",
        UpdateReason::VersionProbeFailed => "the downloaded executable did not report the expected version",
        UpdateReason::InstallFailed => "could not replace the installed executable",
        UpdateReason::Interrupted => "the update was interrupted",
        UpdateReason::StartupFailed => "the new daemon exited before becoming healthy",
        UpdateReason::HealthTimeout if cfg!(target_os = "macos") => "the new daemon did not become healthy before the deadline. macOS may be waiting for workspace access. Check System Settings > Privacy & Security > Files and Folders and the daemon logs (`anycon logs`)",
        UpdateReason::HealthTimeout => "the new daemon did not become healthy before the deadline",
        UpdateReason::SnapshotFailed => "could not make a database snapshot before migration",
        UpdateReason::RestoreFailed => "could not restore the previous daemon or database",
        UpdateReason::Unknown => "unknown update reason",
    }
}

pub fn managed_by(paths: &Paths) -> UpdateManagedBy {
    discover(paths).0
}

pub fn installation_help(managed_by: UpdateManagedBy) -> Option<&'static str> {
    use UpdateManagedBy::*;
    Some(match managed_by {
        Installer => return None,
        Homebrew => "Upgrade this Homebrew installation with `brew upgrade anycon`",
        Cargo => "Upgrade from a source checkout with `cargo install --path crates/cli --locked`",
        Dev => "Rebuild this development installation from source",
        Readonly => "Upgrade manually with write access to the installation directory",
        Unmanaged => "Run `anycon update` locally to confirm this standalone installation, or reinstall with the release install script",
        Root => "Self-update is unavailable as root. Run anycon as the installation owner or upgrade manually",
        Unsupported => "Self-update is unavailable on this platform. Run the release installer to upgrade",
        Unknown => "The installation type is unknown. Check the installation on the machine",
    })
}

fn discover(_paths: &Paths) -> (UpdateManagedBy, Option<PathBuf>) {
    use UpdateManagedBy::*;
    if !cfg!(all(any(target_os = "macos", target_os = "linux"), any(target_arch = "aarch64", target_arch = "x86_64"))) {
        return (Unsupported, None);
    }
    if running_as_root() {
        return (Root, None);
    }
    if cfg!(debug_assertions) {
        return (Dev, None);
    }
    let Some(exe) = std::env::current_exe().ok().and_then(|p| p.canonicalize().ok()) else {
        return (Unmanaged, None);
    };
    let reason = classify_current(&exe);
    let eligible = matches!(reason, Installer | Unmanaged) && exe.file_name().is_some_and(|n| n == "anycon");
    (reason, eligible.then_some(exe))
}

pub fn running_as_root() -> bool {
    #[cfg(unix)]
    {
        (unsafe { libc::geteuid() }) == 0
    }
    #[cfg(not(unix))]
    {
        false
    }
}

fn classify_current(exe: &Path) -> UpdateManagedBy {
    let cargo = std::env::var_os("CARGO_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".cargo")));
    let brew = std::env::var_os("HOMEBREW_PREFIX").map(PathBuf::from);
    classify(exe, cargo.as_deref(), brew.as_deref())
}

fn marked(exe: &Path) -> bool {
    std::fs::read(exe.with_file_name(MARKER)).is_ok_and(|m| m == MARKER_CONTENT.as_bytes())
}

fn cargo_registers_anycon(root: &Path) -> std::io::Result<Option<bool>> {
    use figment::providers::{Format, Toml};
    use std::collections::BTreeMap;
    use std::fs;
    use std::io::{Error, ErrorKind};

    #[derive(Deserialize)]
    struct Install {
        bins: Vec<String>,
    }

    #[derive(Deserialize)]
    struct V2 {
        installs: BTreeMap<String, Install>,
    }

    #[derive(Deserialize)]
    struct V1 {
        v1: BTreeMap<String, Vec<String>>,
    }

    let read = |path: &Path| {
        if !fs::metadata(path)?.is_file() {
            return Err(Error::from(ErrorKind::InvalidData));
        }
        fs::read_to_string(path)
    };
    let contains_anycon = |bins: &[String]| bins.iter().any(|bin| bin == "anycon");
    let json = root.join(".crates2.json");
    match json.symlink_metadata() {
        Ok(_) => {
            let cargo: V2 = serde_json::from_str(&read(&json)?)?;
            return Ok(Some(cargo.installs.values().any(|install| contains_anycon(&install.bins))));
        }
        Err(e) if e.kind() == ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }

    let toml = root.join(".crates.toml");
    match toml.symlink_metadata() {
        Ok(_) => {
            let cargo: V1 = Toml::from_str(&read(&toml)?).map_err(|e| Error::new(ErrorKind::InvalidData, e))?;
            Ok(Some(cargo.v1.values().any(|bins| contains_anycon(bins))))
        }
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn classify(exe: &Path, cargo_home: Option<&Path>, brew_prefix: Option<&Path>) -> UpdateManagedBy {
    use UpdateManagedBy::*;
    let Some(parent) = exe.parent() else { return Unmanaged };
    let canonical_or_original = |p: PathBuf| p.canonicalize().unwrap_or(p);
    let standalone = exe.file_name().is_some_and(|n| n == "anycon") && marked(exe);
    let cargo_metadata = if parent.file_name().is_some_and(|name| name == "bin") {
        parent.parent().map_or(Ok(None), cargo_registers_anycon)
    } else {
        Ok(None)
    };
    let cargo = match cargo_metadata {
        Ok(Some(registered)) => registered,
        Ok(None) => cargo_home.is_some_and(|p| exe.starts_with(canonical_or_original(p.join("bin")))),
        Err(_) => !standalone,
    };
    if cargo {
        return Cargo;
    }
    let brew_cellar = exe.components().any(|c| c.as_os_str() == "Cellar");
    let brew_prefix = brew_prefix.is_some_and(|p| exe.starts_with(canonical_or_original(p.into())));
    if brew_cellar || brew_prefix || exe.starts_with("/opt/homebrew") || exe.starts_with("/home/linuxbrew/.linuxbrew") {
        return Homebrew;
    }
    if tempfile::NamedTempFile::new_in(parent).is_err() {
        return Readonly;
    }
    if standalone {
        Installer
    } else {
        Unmanaged
    }
}

fn unavailable(managed_by: UpdateManagedBy) -> InstallError {
    let mut error = failure(UpdateReason::UnsupportedInstallation);
    if let Some(message) = installation_help(managed_by) {
        error.message = message;
    }
    error
}

fn authorize_install(managed_by: UpdateManagedBy, exe: Option<&Path>, claim: bool) -> Result<bool, InstallError> {
    use UpdateManagedBy::*;
    match (managed_by, exe, claim) {
        (Installer, Some(_), _) => Ok(false),
        (Unmanaged, Some(exe), true) => match classify_current(exe) {
            Unmanaged => Ok(true),
            Installer => Ok(false),
            other => Err(unavailable(other)),
        },
        _ => Err(unavailable(managed_by)),
    }
}

#[cfg(all(any(target_os = "macos", target_os = "linux"), any(target_arch = "x86_64", target_arch = "aarch64")))]
pub(super) fn validate_claim(exe: &Path) -> Result<(), InstallError> {
    authorize_install(if running_as_root() { UpdateManagedBy::Root } else { classify_current(exe) }, Some(exe), true)
        .map(|_| ())
}

#[cfg(all(any(target_os = "macos", target_os = "linux"), any(target_arch = "x86_64", target_arch = "aarch64")))]
pub(super) fn record_claim(exe: &Path) -> Result<(), InstallError> {
    validate_claim(exe)?;
    if marked(exe) {
        return Ok(());
    }
    let result = (|| -> std::io::Result<()> {
        use std::io::Write;
        let mut marker = tempfile::NamedTempFile::new_in(
            exe.parent().ok_or_else(|| std::io::Error::other("missing install directory"))?,
        )?;
        marker.write_all(MARKER_CONTENT.as_bytes())?;
        marker.as_file().sync_all()?;
        marker.persist_noclobber(exe.with_file_name(MARKER))?;
        Ok(())
    })();
    if result.is_err() && !marked(exe) {
        return Err(failure(UpdateReason::InstallFailed));
    }
    Ok(())
}

pub fn status_offline(paths: &Paths, cfg: &Config) -> NodeUpdateStatus {
    load(paths).status(cfg, managed_by(paths))
}

pub async fn check_locally() -> Result<Option<String>, InstallError> {
    super::fetch_latest(super::RELEASES_URL, super::REQUEST_TIMEOUT)
        .await
        .map_err(|_| failure(UpdateReason::CheckFailed))
        .map(|v| is_newer(&v, RUNNING_VERSION).then(|| v.to_string()))
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Trigger {
    Automatic,
    Remote,
    Local { now: bool, claim: bool },
}

pub(crate) struct Installer {
    paths: Paths,
    managed_by: UpdateManagedBy,
    exe: Option<PathBuf>,
    state: Mutex<State>,
    published: Mutex<Option<NodeUpdateChanged>>,
    pub activity: Arc<tokio::sync::RwLock<()>>,
    #[cfg(all(any(target_os = "macos", target_os = "linux"), any(target_arch = "x86_64", target_arch = "aarch64")))]
    ready: tokio::sync::Notify,
    #[cfg(all(any(target_os = "macos", target_os = "linux"), any(target_arch = "x86_64", target_arch = "aarch64")))]
    restart_gate: Mutex<Option<tokio::sync::OwnedRwLockWriteGuard<()>>>,
}

impl Installer {
    pub fn new(paths: &Paths, embedded: bool) -> Arc<Self> {
        let (managed_by, exe) =
            if embedded && !running_as_root() { (UpdateManagedBy::Dev, None) } else { discover(paths) };
        let mut state = load(paths);
        #[cfg(all(
            any(target_os = "macos", target_os = "linux"),
            any(target_arch = "x86_64", target_arch = "aarch64")
        ))]
        let trial_in_progress = matches!(state.phase, UpdatePhase::Installing | UpdatePhase::RollingBack)
            && super::trial::recoverable(paths).unwrap_or(false);
        #[cfg(not(all(
            any(target_os = "macos", target_os = "linux"),
            any(target_arch = "x86_64", target_arch = "aarch64")
        )))]
        let trial_in_progress = false;
        if state.active() && !trial_in_progress {
            state.phase = UpdatePhase::Failed;
            state.reason = Some(UpdateReason::Interrupted);
            crate::util::warn_err("save interrupted update state", save(paths, &state));
        }
        Arc::new(Self {
            paths: paths.clone(),
            managed_by,
            exe,
            state: Mutex::new(state),
            published: Default::default(),
            activity: Arc::new(tokio::sync::RwLock::new(())),
            #[cfg(all(
                any(target_os = "macos", target_os = "linux"),
                any(target_arch = "x86_64", target_arch = "aarch64")
            ))]
            ready: Default::default(),
            #[cfg(all(
                any(target_os = "macos", target_os = "linux"),
                any(target_arch = "x86_64", target_arch = "aarch64")
            ))]
            restart_gate: Default::default(),
        })
    }

    /// 安装状态（不含检查器的字段，离线路径也用它）。daemon 里对外发的状态走 [`Installer::status_in`]。
    pub fn status(&self, cfg: &Config) -> NodeUpdateStatus {
        self.state.lock().unwrap().status(cfg, self.managed_by())
    }

    /// 带上更新检查器的字段（`last_check_ms`、`check_disabled`）的完整状态。
    pub fn status_in(&self, ctx: &crate::Ctx) -> NodeUpdateStatus {
        let mut status = self.status(&ctx.config.get());
        ctx.updates.fill_status(&mut status);
        status
    }

    fn managed_by(&self) -> UpdateManagedBy {
        if self.managed_by == UpdateManagedBy::Unmanaged && self.exe.as_deref().is_some_and(marked) {
            return UpdateManagedBy::Installer;
        }
        self.managed_by
    }

    #[cfg(all(any(target_os = "macos", target_os = "linux"), any(target_arch = "x86_64", target_arch = "aarch64")))]
    pub fn load_finished(&self, ctx: &crate::Ctx) {
        *self.state.lock().unwrap() = load(&self.paths);
        self.publish(ctx);
    }

    pub fn publish(&self, ctx: &crate::Ctx) {
        let mut published = self.published.lock().unwrap();
        let change = NodeUpdateChanged { update: self.status_in(ctx), update_available: ctx.updates.available() };
        if published.as_ref() != Some(&change) {
            *published = Some(change.clone());
            ctx.clients.broadcast(anycon_protocol::methods::NODE_UPDATE_CHANGED, change);
        }
    }

    pub fn spawn(self: &Arc<Self>, ctx: &Arc<crate::Ctx>) -> tokio::task::JoinHandle<()> {
        let ctx = ctx.clone();
        let installer = self.clone();
        tokio::spawn(async move {
            let mut checks = ctx.updates.subscribe();
            let mut config = ctx.config.subscribe();
            let mut shutdown = ctx.shutdown_tx.subscribe();
            let mut last = None;
            loop {
                let auto = ctx.config.get().update.auto;
                installer.publish(&ctx);
                if auto {
                    if let Some(available) = ctx.updates.available() {
                        if last != Some(available.checked_at_ms) {
                            let result = installer.trigger(
                                &ctx,
                                &crate::clients::Caller::daemon(),
                                Trigger::Automatic,
                                Version::parse_strict(&available.latest),
                            );
                            if !result.is_err_and(|e| e.reason == UpdateReason::Busy) {
                                last = Some(available.checked_at_ms);
                            }
                        }
                    }
                } else {
                    last = None;
                }
                tokio::select! {
                    _ = checks.changed() => {}
                    _ = config.changed() => {}
                    _ = shutdown.changed() => {}
                }
                if *shutdown.borrow() {
                    break;
                }
            }
        })
    }

    pub fn trigger(
        self: &Arc<Self>,
        ctx: &Arc<crate::Ctx>,
        caller: &crate::clients::Caller,
        trigger: Trigger,
        version: Option<Version>,
    ) -> Result<NodeUpdateStatus, InstallError> {
        let cfg = ctx.config.get();
        if trigger == Trigger::Remote && !cfg.update.remote {
            return Err(failure(UpdateReason::RemoteDisabled));
        }
        let claim = authorize_install(
            self.managed_by(),
            self.exe.as_deref(),
            matches!(trigger, Trigger::Local { claim: true, .. }),
        )?;
        let version =
            version.filter(|v| is_newer(v, RUNNING_VERSION)).ok_or_else(|| failure(UpdateReason::NoUpdate))?;
        let version_string = version.to_string();
        self.reserve(trigger, &version_string)?;
        self.publish(ctx);
        let status = self.status_in(ctx);
        #[cfg(all(
            any(target_os = "macos", target_os = "linux"),
            any(target_arch = "x86_64", target_arch = "aarch64")
        ))]
        {
            let caller = caller.clone();
            let ctx = Arc::downgrade(ctx);
            let installer = self.clone();
            tokio::spawn(async move {
                let Some(ctx) = ctx.upgrade() else { return };
                ctx.audit.record(&caller, "node.update", Some(&version_string), serde_json::json!({
                    "source": match trigger { Trigger::Local { .. } => "local", Trigger::Automatic => "automatic", Trigger::Remote => "remote" }
                })).await;
                if let Err(e) = installer.prepare(&ctx, trigger, version, claim).await {
                    tracing::warn!(reason = ?e.reason, "update failed");
                    let _ = installer.transition(&ctx, UpdatePhase::Failed, Some(e.reason));
                }
            });
        }
        #[cfg(not(all(
            any(target_os = "macos", target_os = "linux"),
            any(target_arch = "x86_64", target_arch = "aarch64")
        )))]
        let _ = (caller, claim);
        Ok(status)
    }

    fn reserve(&self, trigger: Trigger, version: &str) -> Result<(), InstallError> {
        let mut state = self.state.lock().unwrap();
        if state.active() {
            return Err(failure(UpdateReason::Busy));
        }
        if !matches!(trigger, Trigger::Local { .. }) && state.rejected.contains(version) {
            return Err(failure(UpdateReason::AlreadyRolledBack));
        }
        state.phase = UpdatePhase::Downloading;
        state.version = Some(version.to_owned());
        state.reason = None;
        save(&self.paths, &state).map_err(|_| {
            state.phase = UpdatePhase::Failed;
            state.reason = Some(UpdateReason::InstallFailed);
            failure(UpdateReason::InstallFailed)
        })
    }

    #[cfg(all(any(target_os = "macos", target_os = "linux"), any(target_arch = "x86_64", target_arch = "aarch64")))]
    async fn prepare(
        &self,
        ctx: &crate::Ctx,
        trigger: Trigger,
        version: Version,
        claim: bool,
    ) -> Result<(), InstallError> {
        use super::release;
        check_trigger(ctx, trigger)?;
        let download = release::fetch(&self.paths.home, &version).await.map_err(InstallError::from)?;
        self.transition(ctx, UpdatePhase::Verifying, None)?;
        let prepared = tokio::task::spawn_blocking(move || download.verify(&version))
            .await
            .map_err(|_| failure(UpdateReason::InvalidArchive))??;
        release::probe(&prepared.binary, &version.to_string()).await?;
        let exe = self.exe.as_ref().ok_or_else(|| failure(UpdateReason::UnsupportedInstallation))?;
        self.transition(ctx, UpdatePhase::WaitingForIdle, None)?;
        loop {
            check_trigger(ctx, trigger)?;
            let forced = matches!(trigger, Trigger::Local { now: true, .. });
            let gate = if forced { None } else { self.try_idle_gate(ctx).await };
            if forced || gate.is_some() {
                check_trigger(ctx, trigger)?;
                self.transition(ctx, UpdatePhase::Installing, None)?;
                super::trial::stage(
                    &self.paths,
                    exe,
                    prepared,
                    version,
                    super::trial::StageOptions { offline: false, claim },
                )
                .map_err(|_| failure(UpdateReason::InstallFailed))?;
                *self.restart_gate.lock().unwrap() = gate;
                self.ready.notify_one();
                return Ok(());
            }
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        }
    }

    #[cfg(all(any(target_os = "macos", target_os = "linux"), any(target_arch = "x86_64", target_arch = "aarch64")))]
    async fn try_idle_gate(&self, ctx: &crate::Ctx) -> Option<tokio::sync::OwnedRwLockWriteGuard<()>> {
        if !idle(ctx).await {
            return None;
        }
        let gate = self.activity.clone().try_write_owned().ok()?;
        idle(ctx).await.then_some(gate)
    }

    #[cfg(all(any(target_os = "macos", target_os = "linux"), any(target_arch = "x86_64", target_arch = "aarch64")))]
    fn transition(
        &self,
        ctx: &crate::Ctx,
        phase: UpdatePhase,
        reason: Option<UpdateReason>,
    ) -> Result<(), InstallError> {
        {
            let mut s = self.state.lock().unwrap();
            s.phase = phase;
            s.reason = reason;
            save(&self.paths, &s).map_err(|_| failure(UpdateReason::InstallFailed))?;
        }
        self.publish(ctx);
        Ok(())
    }

    #[cfg(unix)]
    pub async fn restart_requested(&self) {
        #[cfg(all(
            any(target_os = "macos", target_os = "linux"),
            any(target_arch = "x86_64", target_arch = "aarch64")
        ))]
        self.ready.notified().await;
        #[cfg(not(all(
            any(target_os = "macos", target_os = "linux"),
            any(target_arch = "x86_64", target_arch = "aarch64")
        )))]
        std::future::pending::<()>().await;
    }
}

#[cfg(all(any(target_os = "macos", target_os = "linux"), any(target_arch = "x86_64", target_arch = "aarch64")))]
async fn idle(ctx: &crate::Ctx) -> bool {
    ctx.sessions.busy_agents().await.is_empty()
        && ctx.twin.is_idle()
        && ctx.judge.is_idle()
        && ctx.extractor.is_idle()
        && ctx.mirror_checks.is_idle()
        && ctx.store.update_jobs_idle().await.unwrap_or(false)
}

#[cfg(all(any(target_os = "macos", target_os = "linux"), any(target_arch = "x86_64", target_arch = "aarch64")))]
fn check_trigger(ctx: &crate::Ctx, trigger: Trigger) -> Result<(), InstallError> {
    let cfg = ctx.config.get();
    if *ctx.shutdown_tx.borrow() || (trigger == Trigger::Automatic && !cfg.update.auto) {
        return Err(failure(UpdateReason::Interrupted));
    }
    if trigger == Trigger::Remote && !cfg.update.remote {
        return Err(failure(UpdateReason::RemoteDisabled));
    }
    Ok(())
}

#[cfg(all(any(target_os = "macos", target_os = "linux"), any(target_arch = "x86_64", target_arch = "aarch64")))]
impl From<super::release::Error> for InstallError {
    fn from(error: super::release::Error) -> Self {
        use super::release::Error;
        failure(match error {
            Error::Download(_) => UpdateReason::DownloadFailed,
            Error::Provenance => UpdateReason::ProvenanceFailed,
            Error::Archive => UpdateReason::InvalidArchive,
            Error::VersionProbe => UpdateReason::VersionProbeFailed,
            Error::Io(_) => UpdateReason::InstallFailed,
        })
    }
}

/// 本机 CLI 只有在拿到 daemon 单实例锁之后才能离线安装。
pub async fn install_offline(paths: &Paths, version: &str, claim: bool) -> Result<(), InstallError> {
    #[cfg(all(any(target_os = "macos", target_os = "linux"), any(target_arch = "x86_64", target_arch = "aarch64")))]
    {
        let (managed_by, exe) = discover(paths);
        let claim = authorize_install(managed_by, exe.as_deref(), claim)?;
        let exe = exe.ok_or_else(|| unavailable(managed_by))?;
        let version = Version::parse_strict(version)
            .filter(|v| is_newer(v, RUNNING_VERSION))
            .ok_or_else(|| failure(UpdateReason::NoUpdate))?;
        std::fs::create_dir_all(&paths.home).map_err(|_| failure(UpdateReason::InstallFailed))?;
        let _daemon = crate::daemon::DaemonLock::acquire(paths).map_err(|e| match e {
            crate::daemon::DaemonError::AlreadyRunning(_) => InstallError {
                reason: UpdateReason::Busy,
                message: "the daemon holds its lock but its local socket is unavailable; restore the connection or stop the daemon and retry",
            },
            _ => failure(UpdateReason::InstallFailed),
        })?;
        if super::trial::recoverable(paths).map_err(|_| failure(UpdateReason::InstallFailed))? {
            return Err(failure(UpdateReason::Busy));
        }
        let mut state = load(paths);
        state.phase = UpdatePhase::Downloading;
        state.version = Some(version.to_string());
        state.reason = None;
        save(paths, &state).map_err(|_| failure(UpdateReason::InstallFailed))?;
        let result = async {
            let download = super::release::fetch(&paths.home, &version).await?;
            state.phase = UpdatePhase::Verifying;
            save(paths, &state).map_err(|_| failure(UpdateReason::InstallFailed))?;
            let prepared = tokio::task::spawn_blocking(move || download.verify(&version))
                .await
                .map_err(|_| failure(UpdateReason::InvalidArchive))??;
            super::release::probe(&prepared.binary, &version.to_string()).await?;
            state.phase = UpdatePhase::Installing;
            save(paths, &state).map_err(|_| failure(UpdateReason::InstallFailed))?;
            super::trial::stage(paths, &exe, prepared, version, super::trial::StageOptions { offline: true, claim })
                .map_err(|_| failure(UpdateReason::InstallFailed))
        }
        .await;
        if let Err(e) = &result {
            state.phase = UpdatePhase::Failed;
            state.reason = Some(e.reason);
            crate::util::warn_err("save failed update state", save(paths, &state));
        }
        result
    }
    #[cfg(not(all(
        any(target_os = "macos", target_os = "linux"),
        any(target_arch = "x86_64", target_arch = "aarch64")
    )))]
    {
        let _ = (paths, version, claim);
        Err(failure(UpdateReason::UnsupportedInstallation))
    }
}

#[cfg(all(test, any(target_os = "macos", target_os = "linux"), any(target_arch = "x86_64", target_arch = "aarch64")))]
mod tests {
    use super::*;

    #[test]
    fn distinguishes_install_script_homebrew_and_cargo_paths() {
        let root = tempfile::tempdir().unwrap();
        let cargo = root.path().join("cargo");
        let brew = root.path().join("brew");
        let bin = root.path().join("standalone");
        std::fs::create_dir(&bin).unwrap();
        let standalone = bin.join("anycon");
        std::fs::write(&standalone, b"exe").unwrap();
        assert_eq!(classify(&standalone, Some(&cargo), Some(&brew)), UpdateManagedBy::Unmanaged);
        assert!(!bin.join(MARKER).exists());
        std::fs::write(bin.join(MARKER), MARKER_CONTENT).unwrap();
        assert_eq!(classify(&standalone, Some(&cargo), Some(&brew)), UpdateManagedBy::Installer);
        assert_eq!(classify(&cargo.join("bin/anycon"), Some(&cargo), None), UpdateManagedBy::Cargo);
        assert_eq!(classify(&brew.join("bin/anycon"), None, Some(&brew)), UpdateManagedBy::Homebrew);
        assert_eq!(
            classify(&root.path().join("prefix/Cellar/anycon/1.0.0/bin/anycon"), None, None),
            UpdateManagedBy::Homebrew
        );
        if running_as_root() {
            assert_eq!(managed_by(&Paths::new(root.path())), UpdateManagedBy::Root);
        } else if cfg!(debug_assertions) {
            assert_eq!(managed_by(&Paths::new(root.path())), UpdateManagedBy::Dev);
        } else {
            assert_ne!(managed_by(&Paths::new(root.path())), UpdateManagedBy::Dev);
        }
        // root 的 POSIX 目录写权限与普通用户不同。
        if !running_as_root() {
            use std::os::unix::fs::PermissionsExt;
            let old = std::fs::metadata(&bin).unwrap().permissions();
            std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o555)).unwrap();
            let readonly = classify(&standalone, None, None);
            std::fs::set_permissions(&bin, old).unwrap();
            assert_eq!(readonly, UpdateManagedBy::Readonly);
        }
    }

    #[test]
    fn detects_custom_cargo_install_roots_without_the_shell_environment() {
        for (name, other, anycon) in [
            (
                ".crates.toml",
                "[v1]\n\"other 1.0.0 (registry+https://example.test/index)\" = [\"anycon-helper\"]",
                "[v1]\n\"anycon-cli 1.0.0 (registry+https://example.test/index)\" = [\"anycon\"]",
            ),
            (
                ".crates2.json",
                r#"{"installs":{"other 1.0.0 (registry+https://example.test/index)":{"bins":["anycon-helper"]}}}"#,
                r#"{"installs":{"anycon-cli 1.0.0 (registry+https://example.test/index)":{"bins":["anycon"]}}}"#,
            ),
        ] {
            let root = tempfile::tempdir().unwrap();
            let bin = root.path().join("bin");
            std::fs::create_dir(&bin).unwrap();
            let exe = bin.join("anycon");
            std::fs::write(&exe, b"exe").unwrap();
            assert_eq!(classify(&exe, None, None), UpdateManagedBy::Unmanaged);
            let metadata = root.path().join(name);
            std::fs::write(&metadata, other).unwrap();
            std::fs::write(bin.join(MARKER), MARKER_CONTENT).unwrap();
            let managed_by = classify(&exe, None, None);
            assert_eq!(managed_by, UpdateManagedBy::Installer);
            assert_eq!(classify(&exe, Some(root.path()), None), UpdateManagedBy::Installer);
            assert!(!authorize_install(managed_by, Some(&exe), false).unwrap());

            std::fs::write(&metadata, anycon).unwrap();
            assert_eq!(classify(&exe, None, None), UpdateManagedBy::Cargo);
            std::fs::remove_file(bin.join(MARKER)).unwrap();
            let error = authorize_install(UpdateManagedBy::Unmanaged, Some(&exe), true).unwrap_err();
            assert_eq!(error.reason, UpdateReason::UnsupportedInstallation);
            assert!(error.to_string().contains("cargo install"));
            assert!(!bin.join(MARKER).exists());
        }
    }

    #[test]
    fn prefers_current_cargo_metadata_and_falls_back_to_the_marker_on_errors() {
        let root = tempfile::tempdir().unwrap();
        let bin = root.path().join("bin");
        std::fs::create_dir(&bin).unwrap();
        let exe = bin.join("anycon");
        std::fs::write(&exe, b"exe").unwrap();
        let json = root.path().join(".crates2.json");
        std::fs::write(root.path().join(".crates.toml"), "[v1]\n'legacy' = ['anycon']").unwrap();

        std::fs::write(&json, r#"{"installs":{"other":{"bins":["other"]}}}"#).unwrap();
        assert_eq!(classify(&exe, None, None), UpdateManagedBy::Unmanaged);
        std::fs::write(&json, r#"{"unsupported_format":true}"#).unwrap();
        assert_eq!(classify(&exe, None, None), UpdateManagedBy::Cargo);
        std::fs::write(bin.join(MARKER), MARKER_CONTENT).unwrap();
        assert_eq!(classify(&exe, None, None), UpdateManagedBy::Installer);

        std::fs::remove_file(&json).unwrap();
        std::fs::create_dir(&json).unwrap();
        assert_eq!(classify(&exe, None, None), UpdateManagedBy::Installer);
        std::fs::remove_file(bin.join(MARKER)).unwrap();
        assert_eq!(classify(&exe, None, None), UpdateManagedBy::Cargo);
    }

    #[test]
    fn root_installation_cannot_be_updated_or_claimed() {
        let exe = Path::new("/fake/bin/anycon");
        for claim in [false, true] {
            let error = authorize_install(UpdateManagedBy::Root, Some(exe), claim).unwrap_err();
            assert_eq!(error.reason, UpdateReason::UnsupportedInstallation);
            assert!(error.to_string().contains("unavailable as root"));
        }
    }

    #[test]
    fn only_one_request_reserves_the_installer_and_rollback_blocks_automatic_retry() {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::new(home.path());
        let installer = Installer::new(&paths, true);
        std::thread::scope(|scope| {
            let auto = scope.spawn(|| installer.reserve(Trigger::Automatic, "9.0.0"));
            let local = scope.spawn(|| installer.reserve(Trigger::Local { now: false, claim: false }, "9.0.0"));
            let results = [auto.join().unwrap(), local.join().unwrap()];
            assert_eq!(results.iter().filter(|r| r.is_ok()).count(), 1);
            assert_eq!(results.iter().filter(|r| r.as_ref().is_err_and(|e| e.reason == UpdateReason::Busy)).count(), 1);
        });
        finish_trial(&paths, &Version::parse_strict("9.0.0").unwrap(), Some(UpdateReason::HealthTimeout)).unwrap();
        let restarted = Installer::new(&paths, true);
        assert_eq!(restarted.reserve(Trigger::Automatic, "9.0.0").unwrap_err().reason, UpdateReason::AlreadyRolledBack);
        restarted.reserve(Trigger::Local { now: false, claim: false }, "9.0.0").unwrap();
    }

    #[test]
    fn interrupted_install_without_a_journal_can_be_retried() {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::new(home.path());
        save(&paths, &State { phase: UpdatePhase::Installing, ..Default::default() }).unwrap();
        let installer = Installer::new(&paths, true);
        let status = installer.status(&Config::default());
        assert_eq!(status.phase, UpdatePhase::Failed);
        assert_eq!(status.reason, Some(UpdateReason::Interrupted));
        installer.reserve(Trigger::Local { now: false, claim: false }, "9.0.0").unwrap();
    }

    #[test]
    fn only_candidate_failures_block_automatic_and_remote_retry() {
        for reason in [
            UpdateReason::Interrupted,
            UpdateReason::StartupFailed,
            UpdateReason::HealthTimeout,
            UpdateReason::SnapshotFailed,
        ] {
            let home = tempfile::tempdir().unwrap();
            let paths = Paths::new(home.path());
            finish_trial(&paths, &Version::parse_strict("9.0.0").unwrap(), Some(reason)).unwrap();
            let state = load(&paths);
            assert_eq!(state.last_rollback.unwrap().reason, reason);
            assert_eq!(state.rejected.contains("9.0.0"), reason != UpdateReason::Interrupted);
        }
    }

    #[tokio::test]
    async fn automatic_and_remote_requests_do_not_claim_an_installation() {
        let daemon = crate::testutil::TestDaemon::start().await;
        let root = tempfile::tempdir().unwrap();
        let exe = root.path().join("anycon");
        std::fs::write(&exe, b"exe").unwrap();
        let mut installer = Installer::new(&daemon.paths, true);
        let fixture = Arc::get_mut(&mut installer).unwrap();
        fixture.managed_by = UpdateManagedBy::Unmanaged;
        fixture.exe = Some(exe);
        let caller = crate::clients::Caller::daemon();
        let version = Version::parse_strict("99.0.0");
        for trigger in [Trigger::Automatic, Trigger::Remote] {
            let error = installer.trigger(&daemon.ctx, &caller, trigger, version).unwrap_err();
            assert_eq!(error.reason, UpdateReason::UnsupportedInstallation);
            assert!(!root.path().join(MARKER).exists());
        }
        let result = installer.trigger(&daemon.ctx, &caller, Trigger::Local { now: false, claim: true }, None);
        assert_eq!(result.unwrap_err().reason, UpdateReason::NoUpdate);
        assert!(!root.path().join(MARKER).exists());
        assert_eq!(installer.status(&daemon.ctx.config.get()).managed_by, UpdateManagedBy::Unmanaged);
        daemon.shutdown().await;
    }

    #[tokio::test]
    async fn checking_for_idle_does_not_block_rpc_even_when_the_database_is_busy() {
        let daemon = crate::testutil::TestDaemon::start().await;
        let pool = daemon.ctx.store.pool();
        let mut connections = Vec::new();
        for _ in 0..pool.options().get_max_connections() {
            connections.push(pool.acquire().await.unwrap());
        }
        {
            let idle_check = daemon.ctx.installer.try_idle_gate(&daemon.ctx);
            tokio::pin!(idle_check);
            assert!(tokio::time::timeout(std::time::Duration::from_millis(100), &mut idle_check).await.is_err());
            // 用一个不读库的方法：连接池这时是满的，读库的方法（比如 `node.get_config` 要查节点口令的状态）等的是连接，不是空闲检查
            let result = daemon
                .client("while-waiting")
                .call::<serde_json::Value>(&daemon, anycon_protocol::methods::AGENT_LIST, serde_json::json!({}))
                .await;
            assert!(result.is_ok(), "ordinary RPC failed while checking for idle: {result:?}");
            drop(connections);
            assert!(idle_check.await.is_some());
        }
        daemon.shutdown().await;
    }

    #[tokio::test]
    async fn scratch_fork_holds_the_restart_gate_until_the_copy_finishes() {
        use anycon_protocol::{methods, AgentListResult, SessionStatus, SessionSummary};
        use serde_json::json;
        use std::sync::atomic::Ordering;
        use std::time::Duration;

        let mut daemon = crate::testutil::TestDaemon::start().await;
        daemon.fake.fork_supported.store(true, Ordering::SeqCst);
        let mut client = daemon.client("scratch fork");
        let _: AgentListResult = client.call(&daemon, methods::AGENT_LIST, json!({"refresh": true})).await.unwrap();
        let source: SessionSummary = client.call(&daemon, methods::SESSION_CREATE, json!({
            "agent": "fake", "prompt": "start a scratch conversation", "message_id": uuid::Uuid::new_v4().to_string()
        })).await.unwrap();
        let timeout = Duration::from_secs(15);
        assert!(
            crate::testutil::eventually(timeout, || async {
                let row = daemon.ctx.store.get_session(&source.id).await.unwrap().unwrap();
                row.status == SessionStatus::Idle && row.agent_session_id.is_some()
            })
            .await
        );
        let installer = &daemon.ctx.installer;
        assert!(installer.try_idle_gate(&daemon.ctx).await.is_some());

        let (reached, resume) = daemon.ctx.sessions.pause_next_scratch_copy();
        let child = {
            let fork = client.call::<SessionSummary>(&daemon, methods::SESSION_FORK, json!({"session_id": source.id}));
            tokio::pin!(fork);
            tokio::select! {
                reached = tokio::time::timeout(timeout, reached) => reached.unwrap().unwrap(),
                result = &mut fork => panic!("fork returned before copying scratch: {result:?}"),
            }
            assert!(idle(&daemon.ctx).await);
            assert!(installer.try_idle_gate(&daemon.ctx).await.is_none());
            resume.send(()).unwrap();
            tokio::time::timeout(timeout, fork).await.unwrap().unwrap()
        };
        assert!(daemon.ctx.store.get_session(&child.id).await.unwrap().unwrap().pending_fork.is_some());
        assert!(installer.try_idle_gate(&daemon.ctx).await.is_some());
        daemon.restart().await;
        assert!(daemon.ctx.store.get_session(&child.id).await.unwrap().unwrap().pending_fork.is_some());
        daemon.shutdown().await;
    }

    #[tokio::test]
    async fn detached_native_queries_share_the_update_restart_gate() {
        use std::sync::atomic::Ordering;
        use std::time::Duration;

        use anycon_protocol::{methods, AgentListResult, ErrorCode, RpcMessage};
        use serde_json::json;
        use tokio::sync::mpsc;

        let daemon = crate::testutil::TestDaemon::start().await;
        daemon.fake.import_supported.store(true, Ordering::SeqCst);
        let mut client = daemon.client("native import");
        let _: AgentListResult = client.call(&daemon, methods::AGENT_LIST, json!({"refresh": true})).await.unwrap();
        std::fs::create_dir(daemon.workspace.join("project")).unwrap();
        let (send, recv) = mpsc::unbounded_channel();
        let (out, mut replies) = mpsc::unbounded_channel();
        let worker = crate::rpc::spawn_serial_worker(daemon.rpc(), client.handle, recv, move |message| {
            let _ = out.send(message);
        });
        let installer = &daemon.ctx.installer;
        let timeout = Duration::from_secs(10);
        for method in [methods::SESSION_IMPORT_LIST, methods::SESSION_IMPORT] {
            let send_request = |id: u64| {
                let RpcMessage::Request(req) = RpcMessage::request(
                    id,
                    method,
                    json!({
                        "project": "project", "agent": "fake", "agent_session_id": "missing",
                    }),
                ) else {
                    unreachable!()
                };
                send.send(req).unwrap();
            };
            let (entered, release) = daemon.fake.pause_next_native_list();
            send_request(1);
            tokio::time::timeout(timeout, entered).await.unwrap().unwrap();
            assert!(idle(&daemon.ctx).await);
            assert!(installer.try_idle_gate(&daemon.ctx).await.is_none(), "{method} must block restart");
            release.send(()).unwrap();
            let RpcMessage::Response(reply) = tokio::time::timeout(timeout, replies.recv()).await.unwrap().unwrap()
            else {
                panic!("expected response")
            };
            assert_eq!(
                reply.error.and_then(|e| e.stable_code()),
                (method == methods::SESSION_IMPORT).then_some(ErrorCode::NotFound)
            );

            let installing = installer.try_idle_gate(&daemon.ctx).await.expect("request released the update gate");
            send_request(2);
            let RpcMessage::Response(reply) = tokio::time::timeout(timeout, replies.recv()).await.unwrap().unwrap()
            else {
                panic!("expected response")
            };
            assert_eq!(reply.error.unwrap().stable_code(), Some(ErrorCode::Busy));
            drop(installing);
        }
        drop(send);
        tokio::time::timeout(timeout, worker).await.unwrap().unwrap();
        daemon.shutdown().await;
    }

    #[tokio::test]
    async fn a_running_remote_check_prevents_an_idle_restart() {
        let daemon = crate::testutil::TestDaemon::start().await;
        assert!(idle(&daemon.ctx).await);
        let check = "0123abcd-1111-4222-8333-444444444444";
        let held = daemon.ctx.mirror_checks.register("b", "demo", check).unwrap();
        assert!(!idle(&daemon.ctx).await);
        drop(held);
        daemon.ctx.mirror_checks.remove(check);
        assert!(idle(&daemon.ctx).await);
        daemon.shutdown().await;
    }

    #[tokio::test]
    async fn active_background_jobs_prevent_an_idle_restart() {
        let daemon = crate::testutil::TestDaemon::start().await;
        assert!(idle(&daemon.ctx).await);
        let mut job = crate::store::JobRow {
            id: "update-test-job".into(),
            kind: "test".into(),
            target: None,
            status: "running".into(),
            error: None,
            started_ms: 1,
            ended_ms: None,
        };
        daemon.ctx.store.upsert_job(&job).await.unwrap();
        assert!(!idle(&daemon.ctx).await);
        job.status = "done".into();
        daemon.ctx.store.upsert_job(&job).await.unwrap();
        assert!(idle(&daemon.ctx).await);
        daemon.shutdown().await;
    }
}
