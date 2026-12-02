//! 通过临时可执行文件跨进程测试试启动、exec 和回滚。子进程使用同一个测试二进制。

use std::io::Write;
use std::process::{ExitStatus, Stdio};
use std::time::Instant;

use super::*;

const ENTRY: &str = "ANYCON_UPDATE_TEST_ENTRY";
const TEST_BIN: &str = "ANYCON_UPDATE_TEST_BINARY";
const OLD: &str = "old";
const TEST_TIMEOUT: Duration = Duration::from_secs(90);

fn executable(path: &Path, entry: &str) {
    fs::write(
        path,
        format!(
            r#"#!/bin/sh
[ "$#" = 4 ] && [ "$1" = daemon ] && [ "$2" = --foreground ] &&
[ "$3" = --home ] && [ "$4" = "$ANYCON_HOME" ] || exit 90
export {ENTRY}='{entry}'
exec "${TEST_BIN}" --exact update::trial::processes::process_entry --nocapture
"#
        ),
    )
    .unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
}

struct Fixture {
    install: tempfile::TempDir,
    paths: Paths,
    exe: PathBuf,
}

impl Fixture {
    fn new(home: &Path) -> Self {
        let install = tempfile::tempdir().unwrap();
        let bin = install.path().join("bin");
        fs::create_dir(&bin).unwrap();
        let exe = bin.join("anycon");
        executable(&exe, OLD);
        let paths = Paths::new(home);
        Self { install, paths, exe }
    }

    fn stage(&self, version: &str, entry: &str) {
        self.stage_with_options(version, entry, StageOptions::default());
    }

    fn stage_with_options(&self, version: &str, entry: &str, options: StageOptions) {
        let directory = release::private_dir(&self.paths.home).unwrap();
        let binary = directory.path().join("anycon");
        executable(&binary, entry);
        stage(
            &self.paths,
            &self.exe,
            release::Prepared { directory, binary },
            Version::parse_strict(version).unwrap(),
            options,
        )
        .unwrap();
    }

    async fn init_daemon(&self) {
        let workspace = self.install.path().join("workspace");
        crate::setup::init(
            &self.paths,
            &crate::setup::InitOptions { workspace: Some(workspace.to_string_lossy().into()), ..Default::default() },
        )
        .await
        .unwrap();
    }

    fn start(&self, timeout: Duration) -> Process {
        let mut command = daemon_command(&self.exe, &self.paths);
        command
            .process_group(0)
            .env_clear()
            .env("HOME", &self.paths.home)
            .env("PATH", "/usr/bin:/bin")
            .env("ANYCON_HOME", &self.paths.home)
            .env(TEST_BIN, std::env::current_exe().unwrap())
            .env("ANYCON_UPDATE_TEST_TIMEOUT_MS", timeout.as_millis().to_string())
            .stdout(Stdio::null())
            .stderr(Stdio::inherit());
        let mut command = tokio::process::Command::from(command);
        let child = command.kill_on_drop(true).spawn().unwrap();
        Process { pgid: child.id().unwrap() as i32, child }
    }

    fn begin(&self, timeout: Duration) -> Process {
        fs::write(self.paths.home.join("handoff"), b"").unwrap();
        self.start(timeout)
    }

    async fn reached(&self, expected: &str) {
        wait_for(|| {
            fs::read_to_string(self.paths.home.join("trace"))
                .is_ok_and(|trace| trace.lines().any(|line| line.starts_with(expected)))
        })
        .await;
    }

    fn assert_last_entry(&self, expected: &str) {
        let trace = fs::read_to_string(self.paths.home.join("trace")).unwrap();
        assert_eq!(trace.lines().last(), Some(expected));
    }

    fn assert_rollback(&self, reason: UpdateReason) {
        let state = install::status_offline(&self.paths, &crate::config::Config::default());
        assert_eq!(state.phase, anycon_protocol::UpdatePhase::RolledBack);
        assert_eq!(state.last_rollback.unwrap().reason, reason);
        assert!(!recoverable(&self.paths).unwrap());
        assert!(fs::read_to_string(&self.exe).unwrap().contains(&format!("{ENTRY}='{OLD}'")));
    }
}

struct Process {
    child: tokio::process::Child,
    pgid: i32,
}

impl Process {
    async fn wait(&mut self) -> ExitStatus {
        tokio::time::timeout(TEST_TIMEOUT, self.child.wait()).await.expect("supervisor did not exit").unwrap()
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        // 每个测试单独建进程组，清掉断言失败时可能遗留的候选进程。
        unsafe { libc::kill(-self.pgid, libc::SIGKILL) };
    }
}

async fn wait_for(mut condition: impl FnMut() -> bool) {
    let deadline = Instant::now() + TEST_TIMEOUT;
    while !condition() {
        assert!(Instant::now() < deadline, "timed out waiting for the update subprocess");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

#[test]
fn process_entry() {
    let Ok(entry) = std::env::var(ENTRY) else { return };
    let captured = *PROCESS_ROLE.get_or_init(|| role_from_env(std::env::var_os(ROLE).as_deref()));
    let paths = Paths::new(std::env::var_os("ANYCON_HOME").unwrap());
    let mut trace = File::options().create(true).append(true).open(paths.home.join("trace")).unwrap();
    let role_label = std::env::var(ROLE).unwrap_or_else(|_| "normal".into());
    writeln!(trace, "{role_label} {entry} {}", std::process::id()).unwrap();
    let timeout = std::env::var("ANYCON_UPDATE_TEST_TIMEOUT_MS").unwrap().parse().unwrap();
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let result = runtime.block_on(async {
        if captured != Some(Role::Child) && without_handoff_marker(&paths) {
            return handoff(&paths);
        }
        if let Some(code) = startup_with_timeout(&paths, Duration::from_millis(timeout), STOP_TIMEOUT).await? {
            return Ok(code);
        }
        if captured != Some(Role::Child) {
            return Ok(0);
        }
        candidate(&paths, &entry).await
    });
    match result {
        Ok(code) => std::process::exit(code.into()),
        Err(error) => {
            eprintln!("{error}");
            std::process::exit(91);
        }
    }
}

fn without_handoff_marker(paths: &Paths) -> bool {
    fs::remove_file(paths.home.join("handoff")).is_ok()
}

async fn candidate(paths: &Paths, entry: &str) -> Result<u8, DaemonError> {
    if matches!(entry, "daemon" | "disk-full") {
        return crate::daemon::run_with_options(
            paths.clone(),
            crate::daemon::DaemonOptions {
                hub: false,
                login_shell: Some(false),
                adapters: Some(Vec::new()),
                update_check: crate::update::UpdateCheckOptions::off(),
                ..Default::default()
            },
        )
        .await;
    }
    let daemon_lock = crate::daemon::DaemonLock::acquire(paths)?;
    let snapshot = snapshot_path(paths)?.unwrap();
    match entry {
        "exit-1" => Ok(1),
        "exit-76" => Ok(SNAPSHOT_FAILED),
        "hang" => std::future::pending().await,
        "linger" => {
            write_private(&paths.home.join("holding-lock"), "yes")?;
            wait_for(|| paths.home.join("release-lock").is_file()).await;
            Ok(0)
        }
        "watch-parent" => {
            let _watch = watch_supervisor(paths)?.unwrap();
            write_private(&paths.home.join("holding-lock"), "yes")?;
            std::future::pending().await
        }
        "migrate" => {
            let store = match crate::store::Store::open_for_update(&paths.db(), Some(&snapshot)).await {
                Ok(store) => store,
                Err(crate::store::StoreError::UpdateSnapshot) => return Ok(SNAPSHOT_FAILED),
                Err(error) => return Err(error.into()),
            };
            sqlx::query("UPDATE sentinel SET value = 'after'").execute(store.pool()).await.unwrap();
            store.close().await;
            Ok(1)
        }
        "healthy" | "next" => {
            write_private(&snapshot.with_file_name(HEALTH), "healthy")?;
            wait_for(|| !recoverable(paths).unwrap()).await;
            if entry == "next" {
                write_private(&paths.home.join("ready-for-next"), "yes")?;
                wait_for(|| recoverable(paths).unwrap()).await;
                drop(daemon_lock);
                return handoff(paths);
            }
            Ok(0)
        }
        unknown => panic!("unexpected candidate entry {unknown}"),
    }
}

#[tokio::test]
async fn commits_the_candidate_and_preserves_the_old_executable() {
    if install::running_as_root() {
        // 真实 daemon 拒绝为 root 接管待提交的更新。
        return;
    }
    let home = tempfile::tempdir().unwrap();
    let fixture = Fixture::new(home.path());
    fixture.init_daemon().await;
    let old_log = fixture.paths.logs_dir().join("daemon.log.2000-01-01");
    File::create(&old_log).unwrap().set_modified(std::time::SystemTime::UNIX_EPOCH).unwrap();
    let old_bin = fs::read(&fixture.exe).unwrap();
    let claim_marker = fixture.exe.with_file_name(".anycon-install");
    fixture.stage_with_options("2.0.0", "daemon", StageOptions { claim: true, ..Default::default() });
    assert!(!claim_marker.exists());
    let mut process = fixture.begin(TEST_TIMEOUT);
    wait_for(|| !recoverable(&fixture.paths).unwrap()).await;
    assert_eq!(unsafe { libc::kill(process.pgid, libc::SIGTERM) }, 0);
    assert!(process.wait().await.success());
    fixture.reached(&format!("supervisor {OLD} {}", process.pgid)).await;
    assert_eq!(fs::read(fixture.exe.with_file_name(".anycon.previous")).unwrap(), old_bin);
    assert!(fs::read_to_string(&fixture.exe).unwrap().contains(&format!("{ENTRY}='daemon'")));
    assert!(old_log.exists());
    assert!(claim_marker.is_file());
    assert!(!recoverable(&fixture.paths).unwrap());
    assert_eq!(
        install::status_offline(&fixture.paths, &crate::config::Config::default()).phase,
        anycon_protocol::UpdatePhase::Updated
    );
}

#[tokio::test]
async fn offline_install_claims_only_after_the_candidate_has_committed() {
    if install::running_as_root() {
        return;
    }
    let home = tempfile::tempdir().unwrap();
    let fixture = Fixture::new(home.path());
    let marker = fixture.exe.with_file_name(".anycon-install");
    fixture.stage_with_options("2.0.0", "healthy", StageOptions { offline: true, claim: true });
    assert!(fs::read_to_string(&fixture.exe).unwrap().contains(&format!("{ENTRY}='healthy'")));
    assert!(!marker.exists());
    let mut process = fixture.start(TEST_TIMEOUT);
    assert!(process.wait().await.success());
    assert!(marker.is_file());
}

#[tokio::test]
async fn rolls_back_after_startup_failure_timeout_or_snapshot_exit_code() {
    for (mode, reason, timeout) in [
        ("exit-1", UpdateReason::StartupFailed, TEST_TIMEOUT),
        ("hang", UpdateReason::HealthTimeout, Duration::from_secs(2)),
        ("exit-76", UpdateReason::SnapshotFailed, TEST_TIMEOUT),
    ] {
        let home = tempfile::tempdir().unwrap();
        let fixture = Fixture::new(home.path());
        fixture.stage_with_options(
            "2.0.0",
            mode,
            StageOptions { claim: !install::running_as_root(), ..Default::default() },
        );
        let mut process = fixture.begin(timeout);
        assert!(process.wait().await.success(), "{mode}");
        fixture.reached(&format!("child {mode} ")).await;
        fixture.assert_last_entry(&format!("normal {OLD} {}", process.pgid));
        fixture.assert_rollback(reason);
        assert!(!fixture.exe.with_file_name(".anycon-install").exists());
    }
}

#[tokio::test]
async fn recovers_after_sigkill_and_waits_for_the_residual_candidate_lock() {
    let home = tempfile::tempdir().unwrap();
    let fixture = Fixture::new(home.path());
    fixture.stage("2.0.0", "linger");
    let mut supervisor = fixture.begin(TEST_TIMEOUT);
    wait_for(|| fixture.paths.home.join("holding-lock").exists()).await;
    assert_eq!(Journal::load(&fixture.paths).unwrap().unwrap().phase, Phase::Testing);
    supervisor.child.start_kill().unwrap();
    assert!(!supervisor.wait().await.success());

    let mut recovery = fixture.start(TEST_TIMEOUT);
    fixture.reached(&format!("recover {OLD} {}", recovery.pgid)).await;
    assert!(recovery.child.try_wait().unwrap().is_none());
    assert!(matches!(crate::daemon::DaemonLock::acquire(&fixture.paths), Err(DaemonError::AlreadyRunning(_))));
    assert!(recoverable(&fixture.paths).unwrap());
    write_private(&fixture.paths.home.join("release-lock"), "yes").unwrap();
    assert!(recovery.wait().await.success());
    fixture.assert_last_entry(&format!("normal {OLD} {}", recovery.pgid));
    fixture.assert_rollback(UpdateReason::Interrupted);
}

#[tokio::test]
async fn candidate_releases_the_daemon_lock_when_its_supervisor_is_killed() {
    let home = tempfile::tempdir().unwrap();
    let fixture = Fixture::new(home.path());
    fixture.stage("2.0.0", "watch-parent");
    let mut supervisor = fixture.begin(TEST_TIMEOUT);
    wait_for(|| fixture.paths.home.join("holding-lock").exists()).await;
    supervisor.child.start_kill().unwrap();
    assert!(!supervisor.wait().await.success());

    let mut recovery = fixture.start(TEST_TIMEOUT);
    assert!(recovery.wait().await.success());
    fixture.assert_last_entry(&format!("normal {OLD} {}", recovery.pgid));
    fixture.assert_rollback(UpdateReason::Interrupted);
}

#[tokio::test]
async fn defers_database_restore_while_preserving_the_backup_and_failure_reason() {
    let home = tempfile::tempdir().unwrap();
    let fixture = Fixture::new(home.path());
    fixture.stage("2.0.0", "healthy");
    let mut journal = Journal::load(&fixture.paths).unwrap().unwrap();
    journal.install(&fixture.paths).unwrap();
    fs::write(fixture.paths.db(), b"candidate database").unwrap();
    fs::write(journal.docs.join(SNAPSHOT), b"before migration").unwrap();
    let daemon_lock = crate::daemon::DaemonLock::acquire(&fixture.paths).unwrap();
    defer_rollback(&fixture.paths, &mut journal, UpdateReason::HealthTimeout).unwrap();
    assert_eq!(fs::read(fixture.paths.db()).unwrap(), b"candidate database");
    assert!(same_file(&fixture.exe, &journal.backup).unwrap());
    let config = crate::config::Config::default();
    let status = install::status_offline(&fixture.paths, &config);
    assert_eq!(status.reason, Some(UpdateReason::HealthTimeout));
    assert_eq!(status.phase, anycon_protocol::UpdatePhase::RollingBack);
    assert!(status.last_rollback.is_none());
    let mut doctor = crate::update::doctor_check(&fixture.paths, &config, None);
    crate::update::append_install_status(&mut doctor, &status);
    assert!(doctor.detail.contains("Waiting for the previous daemon process to exit before database recovery"));

    let mut recovery = fixture.start(TEST_TIMEOUT);
    fixture.reached(&format!("recover {OLD} {}", recovery.pgid)).await;
    assert!(recovery.child.try_wait().unwrap().is_none());
    let holder = format!("pid={}", std::process::id());
    wait_for(|| {
        crate::logging::latest_log(&fixture.paths.logs_dir()).and_then(|p| fs::read_to_string(p).ok()).is_some_and(
            |log| {
                log.lines().any(|line| line.contains("rollback waiting for residual daemon") && line.contains(&holder))
            },
        )
    })
    .await;
    drop(daemon_lock);
    assert!(recovery.wait().await.success());
    assert_eq!(fs::read(fixture.paths.db()).unwrap(), b"before migration");
    fixture.assert_rollback(UpdateReason::HealthTimeout);
}

#[tokio::test]
async fn running_child_can_handoff_to_the_next_backup_with_the_same_supervisor_pid() {
    let home = tempfile::tempdir().unwrap();
    let fixture = Fixture::new(home.path());
    fixture.stage("2.0.0", "next");
    let mut process = fixture.begin(TEST_TIMEOUT);
    wait_for(|| fixture.paths.home.join("ready-for-next").is_file()).await;
    let first_binary = fs::read(&fixture.exe).unwrap();
    fixture.stage("3.0.0", "healthy");

    assert!(process.wait().await.success());
    fixture.reached(&format!("supervisor {OLD} {}", process.pgid)).await;
    fixture.reached(&format!("supervisor next {}", process.pgid)).await;
    assert_eq!(fs::read(fixture.exe.with_file_name(".anycon.previous")).unwrap(), first_binary);
    let status = install::status_offline(&fixture.paths, &crate::config::Config::default());
    assert_eq!(status.version.as_deref(), Some("3.0.0"));
    assert_eq!(status.phase, anycon_protocol::UpdatePhase::Updated);
}

async fn seed_db(paths: &Paths, bytes: i64) {
    let options = sqlx::sqlite::SqliteConnectOptions::new().filename(paths.db()).create_if_missing(true);
    let pool = sqlx::SqlitePool::connect_with(options).await.unwrap();
    sqlx::raw_sql(
        "CREATE TABLE sentinel(value TEXT); INSERT INTO sentinel VALUES ('before'); CREATE TABLE padding(data BLOB)",
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO padding VALUES (zeroblob(?))").bind(bytes).execute(&pool).await.unwrap();
    pool.close().await;
}

async fn assert_original_db(paths: &Paths) {
    let options = sqlx::sqlite::SqliteConnectOptions::new().filename(paths.db());
    let pool = sqlx::SqlitePool::connect_with(options).await.unwrap();
    let value: String = sqlx::query_scalar("SELECT value FROM sentinel").fetch_one(&pool).await.unwrap();
    let migrated: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name = '_sqlx_migrations')")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(value, "before");
    assert!(!migrated);
    pool.close().await;
}

#[tokio::test]
async fn rolls_back_a_migrated_database_before_running_the_old_binary() {
    let home = tempfile::tempdir().unwrap();
    let fixture = Fixture::new(home.path());
    seed_db(&fixture.paths, 4096).await;
    fixture.stage("2.0.0", "migrate");
    let mut process = fixture.begin(TEST_TIMEOUT);
    assert!(process.wait().await.success());
    fixture.assert_rollback(UpdateReason::StartupFailed);
    assert_original_db(&fixture.paths).await;
}

#[cfg(target_os = "macos")]
mod disk {
    use super::*;

    struct Image {
        _image_dir: tempfile::TempDir,
        mount: PathBuf,
    }

    impl Image {
        async fn attach() -> Self {
            let image_dir = tempfile::tempdir().unwrap();
            let image_path = image_dir.path().join("update-test.dmg");
            let mount = image_dir.path().join("mount");
            fs::create_dir(&mount).unwrap();
            let mut create = tokio::process::Command::new("/usr/bin/hdiutil");
            create.args(["create", "-size", "16m", "-fs", "HFS+", "-volname", "anycon-update-test"]).arg(&image_path);
            run(create).await;
            let image = Self { _image_dir: image_dir, mount };
            let mut attach = tokio::process::Command::new("/usr/bin/hdiutil");
            attach.args(["attach", "-nobrowse", "-noverify", "-mountpoint"]).arg(&image.mount).arg(&image_path);
            run(attach).await;
            use std::os::unix::fs::MetadataExt;
            assert_ne!(
                fs::metadata(&image.mount).unwrap().dev(),
                fs::metadata(image.mount.parent().unwrap()).unwrap().dev()
            );
            image
        }
    }

    async fn run(mut command: tokio::process::Command) {
        let output = tokio::time::timeout(TEST_TIMEOUT, command.kill_on_drop(true).output()).await.unwrap().unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    }

    impl Drop for Image {
        fn drop(&mut self) {
            let result = std::process::Command::new("/usr/bin/hdiutil")
                .args(["detach", "-force"])
                .arg(&self.mount)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn();
            let Ok(mut child) = result else { return };
            let deadline = Instant::now() + Duration::from_secs(10);
            while child.try_wait().ok() == Some(None) && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(50));
            }
            if child.try_wait().ok() == Some(None) {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
    }

    #[tokio::test]
    async fn real_enospc_prevents_migration_and_rolls_back() {
        if install::running_as_root() {
            return;
        }
        let image = Image::attach().await;
        let data = image.mount.join("data");
        fs::create_dir(&data).unwrap();
        let fixture = Fixture::new(&data);
        fixture.init_daemon().await;
        seed_db(&fixture.paths, 2 * 1024 * 1024).await;
        fixture.stage("2.0.0", "disk-full");

        // 写满独立文件系统，再释放少量空间给日志和状态。快照仍装不下。
        let mut filler = File::create(data.join("filler")).unwrap();
        let block = vec![0; 64 * 1024];
        let error = (0..=256).find_map(|_| filler.write_all(&block).err()).expect("the 16 MiB image did not fill");
        assert_eq!(error.raw_os_error(), Some(libc::ENOSPC));
        filler.set_len(filler.metadata().unwrap().len() - 256 * 1024).unwrap();
        filler.sync_all().unwrap();
        drop(filler);
        let free = crate::sys::disk_free(&data).expect("free space on the test image");
        assert!((64 * 1024..1024 * 1024).contains(&free), "unexpected free space after filling the image: {free}");

        let mut process = fixture.begin(TEST_TIMEOUT);
        assert!(process.wait().await.success());
        fixture.assert_rollback(UpdateReason::SnapshotFailed);
        assert_original_db(&fixture.paths).await;
    }
}
