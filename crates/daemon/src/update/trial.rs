//! 更新事务和独立启动监督。服务的主 PID 在试启动前 exec 到旧版备份。

use std::ffi::OsStr;
use std::fs::{self, File};
use std::future::Future;
use std::io;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

use anycon_protocol::UpdateReason;
use serde::{Deserialize, Serialize};

use crate::config::Paths;
use crate::daemon::DaemonError;
use crate::identity::write_private;

use super::{install, release, Version};

const JOURNAL: &str = "update-trial.json";
const SNAPSHOT: &str = "before-migration.sqlite";
const HEALTH: &str = "healthy";
const ROLE: &str = "ANYCON_UPDATE_ROLE";
const TIMEOUT: Duration = Duration::from_secs(120);
const STOP_TIMEOUT: Duration = Duration::from_secs(10);
const STABILITY: Duration = Duration::from_secs(5);
const RECOVERY_WARN_INTERVAL: Duration = Duration::from_secs(30);
pub(crate) const RESTART: u8 = 75;
pub(crate) const SNAPSHOT_FAILED: u8 = 76;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum Phase {
    Staged,
    Testing,
    Committed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Role {
    Child,
    Supervisor,
    Recover,
}

static PROCESS_ROLE: OnceLock<Option<Role>> = OnceLock::new();

fn role_from_env(value: Option<&OsStr>) -> Option<Role> {
    match value.and_then(OsStr::to_str) {
        Some("child") => Some(Role::Child),
        Some("supervisor") => Some(Role::Supervisor),
        Some("recover") => Some(Role::Recover),
        _ => None,
    }
}

pub(crate) unsafe fn capture_role() {
    PROCESS_ROLE.get_or_init(|| role_from_env(std::env::var_os(ROLE).as_deref()));
    // 调用方保证当前进程还没有其他线程。
    unsafe { std::env::remove_var(ROLE) };
}

fn role() -> Option<Role> {
    PROCESS_ROLE.get().copied().flatten()
}

#[derive(Debug, Serialize, Deserialize)]
struct Journal {
    version: String,
    executable: PathBuf,
    backup: PathBuf,
    candidate: PathBuf,
    docs: PathBuf,
    offline: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    claim: bool,
    phase: Phase,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    supervisor_pid: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    rollback_reason: Option<UpdateReason>,
}

impl Journal {
    fn load(paths: &Paths) -> io::Result<Option<Self>> {
        match fs::read(paths.home.join(JOURNAL)) {
            Ok(bytes) => serde_json::from_slice(&bytes).map(Some).map_err(io::Error::other),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    fn save(&self, paths: &Paths) -> io::Result<()> {
        write_private(&paths.home.join(JOURNAL), &serde_json::to_string(self)?)?;
        sync_dir(&paths.home)
    }

    fn version(&self) -> io::Result<Version> {
        Version::parse_strict(&self.version).ok_or_else(|| io::Error::other("invalid staged update version"))
    }

    fn sync_install_dir(&self) -> io::Result<()> {
        sync_dir(self.executable.parent().ok_or_else(|| io::Error::other("missing install directory"))?)
    }

    fn install(&mut self, paths: &Paths) -> io::Result<()> {
        if self.candidate.exists() {
            if !same_file(&self.executable, &self.backup)? {
                return Err(io::Error::other("installed binary changed while an update was staged"));
            }
            fs::rename(&self.candidate, &self.executable)?;
            self.sync_install_dir()?;
        }
        self.phase = Phase::Testing;
        self.save(paths)
    }
}

fn sync_dir(dir: &Path) -> io::Result<()> {
    File::open(dir)?.sync_all()
}

fn same_file(a: &Path, b: &Path) -> io::Result<bool> {
    let a = fs::metadata(a)?;
    let b = fs::metadata(b)?;
    Ok(a.dev() == b.dev() && a.ino() == b.ino())
}

fn lock(path: &Path) -> io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;
    let file = File::options().read(true).write(true).create(true).truncate(false).mode(0o600).open(path)?;
    file.try_lock().map_err(|e| match e {
        std::fs::TryLockError::WouldBlock => io::Error::from(io::ErrorKind::WouldBlock),
        std::fs::TryLockError::Error(e) => e,
    })?;
    Ok(file)
}

fn without_file(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

pub(crate) fn recoverable(paths: &Paths) -> io::Result<bool> {
    Ok(Journal::load(paths)?.is_some())
}

/// 只清理有明确更新前缀的目录，进行中的事务还要用它保存快照和健康标记。
pub(crate) fn clean_downloads(paths: &Paths) -> io::Result<()> {
    let home = paths.home.canonicalize()?;
    let active = Journal::load(paths)?.map(|j| j.docs);
    for entry in fs::read_dir(home)? {
        let entry = entry?;
        let path = entry.path();
        if entry.file_name().to_string_lossy().starts_with(release::DOWNLOAD_DIR_PREFIX)
            && entry.file_type()?.is_dir()
            && active.as_ref() != Some(&path)
        {
            crate::util::warn_err("remove a leftover update download", fs::remove_dir_all(path));
        }
    }
    Ok(())
}

#[derive(Default)]
pub(super) struct StageOptions {
    pub offline: bool,
    pub claim: bool,
}

pub(super) fn stage(
    paths: &Paths,
    executable: &Path,
    prepared: release::Prepared,
    version: Version,
    options: StageOptions,
) -> io::Result<()> {
    let parent = executable.parent().ok_or_else(|| io::Error::other("missing install directory"))?;
    let _lock = lock(&executable.with_file_name(".anycon-update.lock"))?;
    if recoverable(paths)? {
        return Err(io::Error::other("an update is already staged"));
    }
    if options.claim {
        install::validate_claim(executable).map_err(io::Error::other)?;
    }
    let mut candidate = tempfile::Builder::new().prefix(".anycon-candidate-").tempfile_in(parent)?;
    io::copy(&mut File::open(&prepared.binary)?, candidate.as_file_mut())?;
    candidate.as_file().set_permissions(fs::Permissions::from_mode(0o755))?;
    candidate.as_file().sync_all()?;
    let backup = candidate.path().with_extension("backup");
    fs::hard_link(executable, &backup)?;
    let journal = Journal {
        version: version.to_string(),
        executable: executable.to_owned(),
        backup,
        candidate: candidate.path().to_owned(),
        docs: prepared.directory.path().canonicalize()?,
        offline: options.offline,
        claim: options.claim,
        phase: Phase::Staged,
        supervisor_pid: None,
        rollback_reason: None,
    };
    let _ = candidate.into_temp_path().keep()?;
    let _ = prepared.directory.keep();
    if let Err(e) = sync_dir(parent).and_then(|_| journal.save(paths)) {
        // journal 可能已 rename，只是目录同步失败。留下恢复需要的文件。
        if !paths.home.join(JOURNAL).exists() {
            let _ = without_file(&journal.candidate);
            let _ = without_file(&journal.backup);
            let _ = fs::remove_dir_all(&journal.docs);
        }
        return Err(e);
    }
    if options.offline {
        fs::rename(&journal.candidate, executable)?;
        journal.sync_install_dir()?;
    }
    Ok(())
}

pub(crate) fn child() -> bool {
    role() == Some(Role::Child)
}

pub(crate) fn snapshot_path(paths: &Paths) -> io::Result<Option<PathBuf>> {
    if !child() {
        return Ok(None);
    }
    let journal = Journal::load(paths)?;
    if let Some(journal) = journal.filter(|j| j.phase == Phase::Testing && j.rollback_reason.is_none()) {
        if !parent_alive(journal.supervisor_pid) {
            return Err(io::Error::other("the update supervisor has exited"));
        }
        return Ok(Some(journal.docs.join(SNAPSHOT)));
    }
    Err(io::Error::other("no active trial for the candidate daemon"))
}

fn parent_alive(expected: Option<u32>) -> bool {
    expected.is_none_or(|pid| unsafe { libc::getppid() } as u32 == pid)
}

/// 父进程异常退出时，试启动的子进程不能继续持有数据库锁等待健康提交。
pub(crate) fn watch_supervisor(paths: &Paths) -> io::Result<Option<tokio::task::JoinHandle<()>>> {
    if !child() {
        return Ok(None);
    }
    let Some(pid) = Journal::load(paths)?.and_then(|j| j.supervisor_pid) else { return Ok(None) };
    let paths = paths.clone();
    Ok(Some(tokio::spawn(async move {
        loop {
            match Journal::load(&paths) {
                Ok(None | Some(Journal { phase: Phase::Committed, .. })) => return,
                _ if !parent_alive(Some(pid)) => std::process::exit(1),
                _ => tokio::time::sleep(Duration::from_millis(100)).await,
            }
        }
    })))
}

/// 迁移前写完并同步快照之后才能开始写新版本的库。
pub(crate) fn save_snapshot(temp: tempfile::NamedTempFile, destination: &Path) -> io::Result<()> {
    temp.as_file().sync_all()?;
    temp.persist(destination)?;
    sync_dir(destination.parent().ok_or_else(|| io::Error::other("missing snapshot directory"))?)
}

fn daemon_command(exe: &Path, paths: &Paths) -> std::process::Command {
    let mut cmd = std::process::Command::new(exe);
    cmd.arg("daemon").arg("--foreground").arg("--home").arg(&paths.home);
    cmd
}

fn exec(exe: &Path, paths: &Paths, role: Option<&str>) -> DaemonError {
    let mut cmd = daemon_command(exe, paths);
    if let Some(role) = role {
        cmd.env(ROLE, role);
    } else {
        cmd.env_remove(ROLE);
    }
    cmd.exec().into()
}

pub(crate) fn handoff(paths: &Paths) -> Result<u8, DaemonError> {
    if child() {
        return Ok(RESTART);
    }
    let journal = Journal::load(paths)?.ok_or_else(|| io::Error::other("update trial is missing"))?;
    Err(exec(&journal.backup, paths, Some("supervisor")))
}

/// 普通启动遇上上次未完成的事务，先进入旧版监督进程再碰数据库或 workspace。
pub(crate) async fn startup(paths: &Paths) -> Result<Option<u8>, DaemonError> {
    if install::running_as_root() && recoverable(paths)? {
        return Err(io::Error::other(
            "a pending update requires recovery by the installation owner; restart anycon without root",
        )
        .into());
    }
    startup_with_timeout(paths, TIMEOUT, STOP_TIMEOUT).await
}

async fn startup_with_timeout(
    paths: &Paths,
    timeout: Duration,
    stop_timeout: Duration,
) -> Result<Option<u8>, DaemonError> {
    if child() {
        return Ok(None);
    }
    let Some(journal) = Journal::load(paths)? else { return Ok(None) };
    if let Some(role @ (Role::Supervisor | Role::Recover)) = role() {
        return supervise(paths, journal, role, timeout, stop_timeout).await.map(Some);
    }
    if journal.phase == Phase::Committed {
        let _lock = lock(&journal.executable.with_file_name(".anycon-update.lock"))?;
        finalize(paths, &journal)?;
        return Ok(None);
    }
    let role = if journal.offline && journal.phase == Phase::Staged { "supervisor" } else { "recover" };
    Err(exec(&journal.backup, paths, Some(role)))
}

pub(crate) async fn mark_healthy(paths: &Paths) -> io::Result<()> {
    let Some(snapshot) = snapshot_path(paths)? else {
        return Ok(());
    };
    tokio::time::sleep(STABILITY).await;
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
    tokio::time::timeout(Duration::from_secs(5), async {
        let mut socket = crate::local::connect(&paths.sock()).await?;
        let mut bytes =
            serde_json::to_vec(&anycon_protocol::RpcMessage::request(1u64, crate::rpc::local_methods::STATUS, ()))?;
        bytes.push(b'\n');
        socket.write_all(&bytes).await?;
        let mut reader = BufReader::new(socket).take(16 * 1024);
        let mut line = String::new();
        while reader.read_line(&mut line).await? != 0 {
            if let anycon_protocol::RpcMessage::Response(r) = serde_json::from_str(&line)? {
                if r.id == 1u64.into() && r.result.is_some() && r.error.is_none() {
                    return Ok(());
                }
            }
            line.clear();
        }
        Err(io::Error::other("daemon health probe failed"))
    })
    .await
    .map_err(|_| io::Error::other("daemon health probe timed out"))??;
    write_private(&snapshot.with_file_name(HEALTH), "healthy")?;
    while recoverable(paths)? {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    Ok(())
}

async fn supervise(
    paths: &Paths,
    mut journal: Journal,
    role: Role,
    timeout: Duration,
    stop_timeout: Duration,
) -> Result<u8, DaemonError> {
    // 日志保留策略由正常启动的 daemon 按配置执行，监督进程只追加日志。
    let log_guard = crate::logging::init(&paths.logs_dir(), "info", 0, true);
    let result = supervise_inner(paths, &mut journal, role, timeout, stop_timeout).await;
    if let Err(error) = &result {
        tracing::error!(version = journal.version, %error, "update supervisor failed");
    }
    drop(log_guard); // exec 不会执行析构，先刷日志。
    match result? {
        Next::Exit(code) => Ok(code),
        Next::Launch => Err(exec(&journal.executable, paths, None)),
        Next::Trial(backup) => Err(exec(&backup, paths, Some("supervisor"))),
    }
}

enum Next {
    Exit(u8),
    Launch,
    Trial(PathBuf),
}

async fn supervise_inner(
    paths: &Paths,
    journal: &mut Journal,
    role: Role,
    timeout: Duration,
    stop_timeout: Duration,
) -> Result<Next, DaemonError> {
    let stop = crate::daemon::wait_for_stop_signal();
    tokio::pin!(stop);
    let update_lock = lock(&journal.executable.with_file_name(".anycon-update.lock"))?;
    if role == Role::Recover {
        let reason = journal.rollback_reason.unwrap_or(UpdateReason::Interrupted);
        tracing::info!(version = journal.version, ?reason, "recovering an interrupted update");
        restore_binary(journal)?;
        crate::util::warn_err(
            "save pending rollback status",
            install::pending_rollback(paths, &journal.version()?, reason),
        );
        let recovered_lock = tokio::select! {
            biased;
            _ = &mut stop => None,
            result = recovery_lock(paths) => Some(result?),
        };
        let Some(_daemon_lock) = recovered_lock else {
            return Ok(Next::Exit(0));
        };
        rollback(paths, journal, reason)?;
        return Ok(Next::Launch);
    }
    let daemon_lock = crate::daemon::DaemonLock::acquire(paths)?;
    let health = journal.docs.join(HEALTH);
    without_file(&health)?;
    journal.supervisor_pid = Some(std::process::id());
    journal.install(paths)?;
    drop(daemon_lock);
    let mut cmd = tokio::process::Command::from(daemon_command(&journal.executable, paths));
    cmd.env(ROLE, "child").kill_on_drop(true);
    tracing::info!(version = journal.version, "starting update trial");
    let mut child = match cmd.spawn() {
        Ok(child) => child,
        Err(error) => {
            tracing::warn!(%error, "could not start the candidate daemon");
            rollback(paths, journal, UpdateReason::StartupFailed)?;
            return Ok(Next::Launch);
        }
    };
    let result = watch_candidate(&mut child, &health, timeout, &mut stop).await;
    if let Err((reason, stop)) = result {
        let _ = child.start_kill();
        if !matches!(tokio::time::timeout(stop_timeout, child.wait()).await, Ok(Ok(_))) {
            // 候选尚可能持有 SQLite，先恢复可执行文件并记录原因。恢复进程等单实例锁再动数据库。
            defer_rollback(paths, journal, reason)?;
            tracing::warn!(version = journal.version, ?reason, "candidate did not exit; database recovery is pending");
            return Ok(Next::Exit(if stop { 0 } else { 1 }));
        }
        let _daemon_lock = crate::daemon::DaemonLock::acquire(paths)?;
        rollback(paths, journal, reason)?;
        return Ok(if stop { Next::Exit(0) } else { Next::Launch });
    }
    journal.phase = Phase::Committed;
    journal.save(paths)?;
    finalize(paths, journal)?;
    tracing::info!(version = journal.version, "update trial committed");
    drop(update_lock);
    let status = tokio::select! {
        result = child.wait() => result?,
        _ = &mut stop => {
            if let Some(pid) = child.id() {
                // child 尚未 wait，pid 不会被复用。
                unsafe { libc::kill(pid as libc::pid_t, libc::SIGTERM) };
            }
            return match tokio::time::timeout(Duration::from_secs(20), child.wait()).await {
                Ok(result) => result.map(|_| Next::Exit(0)).map_err(Into::into),
                Err(_) => { let _ = child.start_kill(); Ok(Next::Exit(0)) }
            };
        }
    };
    if status.code() == Some(RESTART as i32) {
        let next = Journal::load(paths)?.ok_or_else(|| io::Error::other("update trial is missing"))?;
        return Ok(Next::Trial(next.backup));
    }
    Ok(Next::Exit(u8::try_from(status.code().unwrap_or(1)).unwrap_or(1)))
}

async fn recovery_lock(paths: &Paths) -> Result<crate::daemon::DaemonLock, DaemonError> {
    let mut next_warning = tokio::time::Instant::now();
    loop {
        match crate::daemon::DaemonLock::acquire(paths) {
            Err(DaemonError::AlreadyRunning(pid)) => {
                let now = tokio::time::Instant::now();
                if now >= next_warning {
                    let pid = if pid.parse::<u32>().is_ok() { pid.as_str() } else { "unknown" };
                    tracing::warn!(%pid, "rollback waiting for residual daemon to release its lock");
                    next_warning = now + RECOVERY_WARN_INTERVAL;
                }
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
            result => return result,
        }
    }
}

async fn watch_candidate(
    child: &mut tokio::process::Child,
    health: &Path,
    timeout: Duration,
    stop: impl Future<Output = ()>,
) -> Result<(), (UpdateReason, bool)> {
    tokio::select! {
        biased;
        _ = stop => Err((UpdateReason::Interrupted, true)),
        result = child.wait() => Err((if result.ok().and_then(|s| s.code()) == Some(SNAPSHOT_FAILED as i32) {
            UpdateReason::SnapshotFailed
        } else {
            UpdateReason::StartupFailed
        }, false)),
        result = tokio::time::timeout(timeout, async {
            while !health.is_file() {
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        }) => result.map_err(|_| (UpdateReason::HealthTimeout, false)),
    }
}

fn restore_snapshot(paths: &Paths, snapshot: &Path) -> io::Result<()> {
    if !snapshot.exists() {
        return Ok(());
    }
    let db = paths.db();
    for suffix in ["daemon.db-wal", "daemon.db-shm", "daemon.db-journal"] {
        without_file(&paths.home.join(suffix))?;
    }
    let temp = release::private_dir(&paths.home)?;
    let copy = temp.path().join("restore");
    fs::hard_link(snapshot, &copy)?;
    fs::rename(copy, db)?;
    sync_dir(&paths.home)
}

fn restore_binary(journal: &Journal) -> io::Result<()> {
    // 候选文件还在代表没有 swap，例如在等待 exec 时停止了服务。
    if journal.candidate.exists() {
        return Ok(());
    }
    match same_file(&journal.executable, &journal.backup) {
        Ok(true) => return Ok(()),
        Ok(false) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    let parent = journal.executable.parent().ok_or_else(|| io::Error::other("missing install directory"))?;
    let temp = release::private_dir(parent)?;
    let previous = temp.path().join("restore");
    fs::hard_link(&journal.backup, &previous)?;
    fs::rename(previous, &journal.executable)?;
    journal.sync_install_dir()
}

fn defer_rollback(paths: &Paths, journal: &mut Journal, reason: UpdateReason) -> io::Result<()> {
    journal.rollback_reason = Some(reason);
    let saved = journal.save(paths);
    if let Err(error) = restore_binary(journal) {
        let _ = install::finish_trial(paths, &journal.version()?, Some(UpdateReason::RestoreFailed));
        return Err(error);
    }
    crate::util::warn_err(
        "save pending rollback status",
        install::pending_rollback(paths, &journal.version()?, reason),
    );
    saved
}

fn rollback(paths: &Paths, journal: &Journal, reason: UpdateReason) -> io::Result<()> {
    tracing::warn!(version = journal.version, ?reason, "rolling back update trial");
    let result = restore_binary(journal).and_then(|_| restore_snapshot(paths, &journal.docs.join(SNAPSHOT)));
    if let Err(error) = result {
        let _ = install::finish_trial(paths, &journal.version()?, Some(UpdateReason::RestoreFailed));
        return Err(error);
    }
    install::finish_trial(paths, &journal.version()?, Some(reason))?;
    cleanup(paths, journal)?;
    without_file(&journal.backup)
}

fn finalize(paths: &Paths, journal: &Journal) -> io::Result<()> {
    if journal.backup.exists() {
        fs::rename(&journal.backup, journal.executable.with_file_name(".anycon.previous"))?;
        journal.sync_install_dir()?;
    }
    let doc_dir = journal.executable.parent().and_then(Path::parent).map(|p| p.join("share/doc/anycon"));
    if let Some(doc_dir) = doc_dir.filter(|p| fs::create_dir_all(p).is_ok()) {
        for name in release::LICENSES {
            let _ = (|| -> io::Result<()> {
                let mut temp = tempfile::NamedTempFile::new_in(&doc_dir)?;
                io::copy(&mut File::open(journal.docs.join(name))?, temp.as_file_mut())?;
                temp.as_file().set_permissions(fs::Permissions::from_mode(0o644))?;
                temp.persist(doc_dir.join(name))?;
                Ok(())
            })();
        }
    }
    install::finish_trial(paths, &journal.version()?, None)?;
    if journal.claim {
        crate::util::warn_err(
            "record standalone installation after successful update",
            install::record_claim(&journal.executable),
        );
    }
    cleanup(paths, journal)
}

fn cleanup(paths: &Paths, journal: &Journal) -> io::Result<()> {
    without_file(&paths.home.join(JOURNAL))?;
    sync_dir(&paths.home)?;
    let _ = without_file(&journal.candidate);
    let _ = fs::remove_dir_all(&journal.docs);
    Ok(())
}

#[cfg(test)]
mod processes;

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn detects_startup_failure_snapshot_failure_and_a_hung_candidate() {
        let home = tempfile::tempdir().unwrap();
        let health = home.path().join(HEALTH);
        for (script, reason) in [
            ("exit 1", UpdateReason::StartupFailed),
            ("exit 76", UpdateReason::SnapshotFailed),
            ("exec sleep 10", UpdateReason::HealthTimeout),
        ] {
            let mut child =
                tokio::process::Command::new("/bin/sh").args(["-c", script]).kill_on_drop(true).spawn().unwrap();
            let result = watch_candidate(&mut child, &health, Duration::from_secs(2), std::future::pending()).await;
            assert_eq!(result, Err((reason, false)));
        }
    }

    #[tokio::test]
    async fn candidate_health_is_accepted_while_the_process_is_still_running() {
        let home = tempfile::tempdir().unwrap();
        let health = home.path().join(HEALTH);
        let mut child = tokio::process::Command::new("/bin/sh")
            .arg("-c")
            .arg("printf healthy > \"$1\"; exec sleep 10")
            .arg("anycon-test")
            .arg(&health)
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        assert_eq!(watch_candidate(&mut child, &health, Duration::from_secs(5), std::future::pending()).await, Ok(()));
        assert!(child.try_wait().unwrap().is_none());
    }

    fn stage_fixture(paths: &Paths, exe: &Path, version: Version, offline: bool) -> Journal {
        let directory = release::private_dir(&paths.home).unwrap();
        let binary = directory.path().join("anycon");
        fs::write(&binary, b"new binary").unwrap();
        stage(
            paths,
            exe,
            release::Prepared { directory, binary },
            version,
            StageOptions { offline, ..Default::default() },
        )
        .unwrap();
        Journal::load(paths).unwrap().unwrap()
    }

    #[test]
    fn journal_shape_is_compatible_across_releases() {
        let value = serde_json::json!({
            "version": "2.0.0",
            "executable": "/install/anycon",
            "backup": "/install/.anycon-candidate-example.backup",
            "candidate": "/install/.anycon-candidate-example",
            "docs": "/data/.anycon-update-download-example",
            "offline": false,
            "claim": true,
            "phase": "Testing",
            "supervisor_pid": 123,
            "rollback_reason": "health_timeout"
        });
        let journal: Journal = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(serde_json::to_value(journal).unwrap(), value);
        let mut extended = value.clone();
        extended["future_field"] = serde_json::json!({"ignored": true});
        let extended: Journal = serde_json::from_value(extended).unwrap();
        assert_eq!(serde_json::to_value(extended).unwrap(), value);
        let mut old = value;
        old.as_object_mut().unwrap().remove("supervisor_pid");
        old.as_object_mut().unwrap().remove("rollback_reason");
        old.as_object_mut().unwrap().remove("claim");
        let old_journal: Journal = serde_json::from_value(old.clone()).unwrap();
        assert_eq!(serde_json::to_value(old_journal).unwrap(), old);
        for (phase, json) in [(Phase::Staged, "Staged"), (Phase::Testing, "Testing"), (Phase::Committed, "Committed")] {
            assert_eq!(serde_json::to_value(phase).unwrap(), json);
        }
        assert_eq!(ROLE, "ANYCON_UPDATE_ROLE");
        assert_eq!(role_from_env(Some(OsStr::new("child"))), Some(Role::Child));
        assert_eq!(role_from_env(Some(OsStr::new("supervisor"))), Some(Role::Supervisor));
        assert_eq!(role_from_env(Some(OsStr::new("recover"))), Some(Role::Recover));
        assert_eq!(RESTART, 75);
        assert_eq!(SNAPSHOT_FAILED, 76);
        assert_eq!(HEALTH, "healthy");
        assert_eq!(SNAPSHOT, "before-migration.sqlite");
    }

    #[test]
    fn cleans_abandoned_downloads_and_preserves_the_active_trial() {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::new(home.path());
        let exe = home.path().join("anycon");
        fs::write(&exe, b"old binary").unwrap();
        let active_dir = tempfile::Builder::new().prefix(release::DOWNLOAD_DIR_PREFIX).tempdir_in(home.path()).unwrap();
        let stale =
            tempfile::Builder::new().prefix(release::DOWNLOAD_DIR_PREFIX).tempdir_in(home.path()).unwrap().keep();
        let unrelated = release::private_dir(home.path()).unwrap();
        let binary = active_dir.path().join("anycon");
        fs::write(&binary, b"new binary").unwrap();
        stage(
            &paths,
            &exe,
            release::Prepared { directory: active_dir, binary },
            Version::parse_strict("2.0.0").unwrap(),
            StageOptions::default(),
        )
        .unwrap();
        let journal = Journal::load(&paths).unwrap().unwrap();

        clean_downloads(&paths).unwrap();

        assert!(!stale.exists());
        assert!(journal.docs.is_dir());
        assert!(unrelated.path().is_dir());
    }

    #[test]
    fn replacement_and_rollback_are_atomic_and_leave_the_previous_successful_backup() {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::new(home.path());
        let dir = home.path().join("bin");
        fs::create_dir(&dir).unwrap();
        let exe = dir.join("anycon");
        fs::write(&exe, b"first binary").unwrap();
        let mut journal = stage_fixture(&paths, &exe, Version::parse_strict("2.0.0").unwrap(), false);
        assert_eq!(fs::read(&exe).unwrap(), b"first binary");
        journal.install(&paths).unwrap();
        assert_eq!(fs::read(&exe).unwrap(), b"new binary");
        finalize(&paths, &journal).unwrap();
        assert_eq!(fs::read(dir.join(".anycon.previous")).unwrap(), b"first binary");

        fs::write(&exe, b"second binary").unwrap();
        let journal = stage_fixture(&paths, &exe, Version::parse_strict("3.0.0").unwrap(), true);
        let stale = release::private_dir(home.path()).unwrap();
        fs::write(stale.path().join(SNAPSHOT), "old snapshot").unwrap();
        fs::write(paths.db(), "current database").unwrap();
        assert_eq!(fs::read(&exe).unwrap(), b"new binary");
        rollback(&paths, &journal, UpdateReason::HealthTimeout).unwrap();
        assert_eq!(fs::read(&exe).unwrap(), b"second binary");
        assert_eq!(fs::read_to_string(paths.db()).unwrap(), "current database");
        assert_eq!(fs::read(dir.join(".anycon.previous")).unwrap(), b"first binary");
        assert!(!recoverable(&paths).unwrap());
        let status = install::status_offline(&paths, &crate::config::Config::default());
        assert_eq!(status.last_rollback.unwrap().reason, UpdateReason::HealthTimeout);
    }

    #[tokio::test]
    async fn snapshot_restores_the_database_preceding_migration() {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::new(home.path());
        let db = paths.db();
        let options = sqlx::sqlite::SqliteConnectOptions::new().filename(&db).create_if_missing(true);
        let pool = sqlx::SqlitePool::connect_with(options.clone()).await.unwrap();
        sqlx::raw_sql("CREATE TABLE sentinel(value TEXT); INSERT INTO sentinel VALUES ('before')")
            .execute(&pool)
            .await
            .unwrap();
        pool.close().await;
        let missing = home.path().join("missing/snapshot.sqlite");
        assert!(matches!(
            crate::store::Store::open_for_update(&db, Some(&missing)).await,
            Err(crate::store::StoreError::UpdateSnapshot)
        ));
        let pool = sqlx::SqlitePool::connect_with(options.clone()).await.unwrap();
        let migrated: bool =
            sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name = '_sqlx_migrations')")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert!(!migrated);
        pool.close().await;
        let snapshot = home.path().join(SNAPSHOT);
        let store = crate::store::Store::open_for_update(&db, Some(&snapshot)).await.unwrap();
        sqlx::query("UPDATE sentinel SET value = 'after'").execute(store.pool()).await.unwrap();
        store.close().await;
        restore_snapshot(&paths, &snapshot).unwrap();
        let pool = sqlx::SqlitePool::connect_with(options).await.unwrap();
        let value: String = sqlx::query_scalar("SELECT value FROM sentinel").fetch_one(&pool).await.unwrap();
        assert_eq!(value, "before");
    }
}
