//! 更新事务和独立启动监督。服务的主 PID 在试启动前 exec 到旧版备份。

use std::fs::{self, File};
use std::future::Future;
use std::io;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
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
const STABILITY: Duration = Duration::from_secs(5);
pub(crate) const RESTART: u8 = 75;
pub(crate) const SNAPSHOT_FAILED: u8 = 76;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum Phase {
    Staged,
    Testing,
    Committed,
}

#[derive(Debug, Serialize, Deserialize)]
struct Journal {
    version: String,
    executable: PathBuf,
    backup: PathBuf,
    candidate: PathBuf,
    docs: PathBuf,
    offline: bool,
    phase: Phase,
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

pub(super) fn stage(
    paths: &Paths,
    executable: &Path,
    prepared: release::Prepared,
    version: Version,
    offline: bool,
) -> io::Result<()> {
    let parent = executable.parent().ok_or_else(|| io::Error::other("missing install directory"))?;
    let _lock = lock(&executable.with_file_name(".anycon-update.lock"))?;
    if recoverable(paths)? {
        return Err(io::Error::other("an update is already staged"));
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
        offline,
        phase: Phase::Staged,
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
    if offline {
        fs::rename(&journal.candidate, executable)?;
        journal.sync_install_dir()?;
    }
    Ok(())
}

pub(crate) fn child() -> bool {
    has_role("child")
}

fn has_role(role: &str) -> bool {
    std::env::var_os(ROLE).is_some_and(|v| v == role)
}

pub(crate) fn snapshot_path(paths: &Paths) -> io::Result<Option<PathBuf>> {
    if !child() {
        return Ok(None);
    }
    Ok(Journal::load(paths)?.filter(|j| j.phase == Phase::Testing).map(|j| j.docs.join(SNAPSHOT)))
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
    if child() {
        return Ok(None);
    }
    let Some(journal) = Journal::load(paths)? else { return Ok(None) };
    if has_role("supervisor") || has_role("recover") {
        return supervise(paths, journal).await.map(Some);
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

async fn supervise(paths: &Paths, mut journal: Journal) -> Result<u8, DaemonError> {
    let stop = crate::daemon::wait_for_stop_signal();
    tokio::pin!(stop);
    let update_lock = lock(&journal.executable.with_file_name(".anycon-update.lock"))?;
    let daemon_lock = crate::daemon::DaemonLock::acquire(paths)?;
    if has_role("recover") {
        rollback(paths, &journal, UpdateReason::Interrupted)?;
        drop(daemon_lock);
        drop(update_lock);
        return Err(exec(&journal.executable, paths, None));
    }
    let health = journal.docs.join(HEALTH);
    without_file(&health)?;
    journal.install(paths)?;
    drop(daemon_lock);
    let mut cmd = tokio::process::Command::from(daemon_command(&journal.executable, paths));
    cmd.env(ROLE, "child").kill_on_drop(true);
    let mut child = match cmd.spawn() {
        Ok(child) => child,
        Err(_) => {
            rollback(paths, &journal, UpdateReason::StartupFailed)?;
            drop(update_lock);
            return Err(exec(&journal.executable, paths, None));
        }
    };
    let result = watch_candidate(&mut child, &health, TIMEOUT, &mut stop).await;
    if let Err((reason, stop)) = result {
        let _ = child.start_kill();
        tokio::time::timeout(Duration::from_secs(10), child.wait())
            .await
            .map_err(|_| io::Error::other("cannot stop the candidate daemon"))??;
        let _daemon_lock = crate::daemon::DaemonLock::acquire(paths)?;
        rollback(paths, &journal, reason)?;
        drop(_daemon_lock);
        drop(update_lock);
        return if stop { Ok(0) } else { Err(exec(&journal.executable, paths, None)) };
    }
    journal.phase = Phase::Committed;
    journal.save(paths)?;
    finalize(paths, &journal)?;
    drop(update_lock);
    let status = tokio::select! {
        result = child.wait() => result?,
        _ = &mut stop => {
            if let Some(pid) = child.id() {
                // child 尚未 wait，pid 不会被复用。
                unsafe { libc::kill(pid as libc::pid_t, libc::SIGTERM) };
            }
            return match tokio::time::timeout(Duration::from_secs(20), child.wait()).await {
                Ok(result) => result.map(|_| 0).map_err(Into::into),
                Err(_) => { child.kill().await?; Ok(0) }
            };
        }
    };
    if status.code() == Some(RESTART as i32) {
        let next = Journal::load(paths)?.ok_or_else(|| io::Error::other("update trial is missing"))?;
        return Err(exec(&next.backup, paths, Some("supervisor")));
    }
    Ok(u8::try_from(status.code().unwrap_or(1)).unwrap_or(1))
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

fn rollback(paths: &Paths, journal: &Journal, reason: UpdateReason) -> io::Result<()> {
    let result = (|| {
        // 存在候选文件代表还没有 swap，例如在等待 exec 时停止了服务。
        if !journal.candidate.exists()
            && !same_file(&journal.executable, &journal.backup).or_else(|e| {
                if e.kind() == io::ErrorKind::NotFound {
                    Ok(false)
                } else {
                    Err(e)
                }
            })?
        {
            let parent = journal.executable.parent().ok_or_else(|| io::Error::other("missing install directory"))?;
            let temp = release::private_dir(parent)?;
            let previous = temp.path().join("restore");
            fs::hard_link(&journal.backup, &previous)?;
            fs::rename(previous, &journal.executable)?;
            journal.sync_install_dir()?;
        }
        restore_snapshot(paths, &journal.docs.join(SNAPSHOT))
    })();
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
        stage(paths, exe, release::Prepared { directory, binary }, version, offline).unwrap();
        Journal::load(paths).unwrap().unwrap()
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
