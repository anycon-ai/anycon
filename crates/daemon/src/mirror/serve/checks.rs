//! 远程检查的执行侧（§ 30.22）：接受镜像设备的 `mirror.check_start`，导入提交，在临时 worktree 里执行本机定义的同名
//! 检查命令，把结果记进 `mirror_checks` 并推给发起的设备；开关关掉、设备吊销、daemon 重启时收拾干净。
//!
//! 命令行、输出和 bundle 内容不进日志、不进审计；日志只带 `check_id`、设备 id 和错误码。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anycon_protocol::{
    methods, DeviceKind, ErrorCode, FlowExecError, MirrorCheck, MirrorCheckExit, MirrorCheckIdParams,
    MirrorCheckStartParams, MirrorCheckStartResult, MirrorCheckStatus, MirrorCheckVerdict, RpcError, RpcNotification,
};
use serde_json::json;
use sqlx::Row;
use tokio::sync::{oneshot, watch, Mutex as AsyncMutex};

use super::storage_error;
use super::{canonical_uuid, internal, invalid, invalid_field, mirror_device_forbidden, require_paired, scope};
use crate::clients::{Caller, NotificationExt};
use crate::daemon::Ctx;
use crate::flows::check::CheckRun;
use crate::gitops::Git;
use crate::util::now_ms;
use crate::worktree::{err_reason, WorktreeMgr, WORKTREES_REL};

/// 结束多久之后删掉记录。
const KEEP_MS: u64 = 24 * 60 * 60 * 1000;
/// 每台设备至多留几行。
const KEEP_PER_DEVICE: u32 = 200;
/// 清理过期记录和 bundle 的间隔。
const SWEEP_EVERY: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stop {
    /// 取消、开关关掉、设备吊销：记 `cancelled`。
    Cancel,
    /// daemon 关停：只杀进程，记录留着 `running`，下次启动按 `interrupted` 收拾。
    Shutdown,
}

/// 一条还没收尾的检查（包括正在接受中的）。
struct Live {
    requester: String,
    /// 占着按 `check_id` 前 8 位起名的临时 worktree 目录：只有占到的那条才能动它。
    owns_directory: bool,
    stop: watch::Sender<Option<Stop>>,
    /// 执行任务结束时发送端被丢掉。
    done: watch::Receiver<()>,
}

impl Live {
    fn signal(&self, how: Stop) {
        self.stop.send_if_modified(|current| {
            let first = current.is_none();
            if first {
                *current = Some(how);
            }
            first
        });
    }
}

#[derive(Default)]
struct State {
    live: HashMap<String, Live>,
    /// 同一台设备的接受过程串行：次数、同时几条的判断和登记是一个整体。
    admission: HashMap<String, Arc<AsyncMutex<()>>>,
    closing: bool,
}

#[derive(Default)]
pub(crate) struct Checks(Mutex<State>);

impl Checks {
    fn admission(&self, requester: &str) -> Arc<AsyncMutex<()>> {
        self.0.lock().unwrap().admission.entry(requester.into()).or_default().clone()
    }

    /// 登记一条正在接受的检查。关停中、或者这个 id 正被别人用着时返回 `None`。
    fn register(&self, requester: &str, check_id: &str) -> Option<(watch::Receiver<Option<Stop>>, watch::Sender<()>)> {
        let mut state = self.0.lock().unwrap();
        if state.closing || state.live.contains_key(check_id) {
            return None;
        }
        let (stop, stopped) = watch::channel(None);
        let (finished, done) = watch::channel(());
        state.live.insert(check_id.into(), Live { requester: requester.into(), owns_directory: false, stop, done });
        Some((stopped, finished))
    }

    fn remove(&self, check_id: &str) {
        self.0.lock().unwrap().live.remove(check_id);
    }

    fn requester(&self, check_id: &str) -> Option<String> {
        self.0.lock().unwrap().live.get(check_id).map(|l| l.requester.clone())
    }

    /// 除 `check_id` 之外，这台设备还有几条没收尾。
    fn others(&self, requester: &str, check_id: &str) -> usize {
        self.0.lock().unwrap().live.iter().filter(|(id, l)| l.requester == requester && *id != check_id).count()
    }

    /// 占住 `check_id` 的临时 worktree 目录。别的正在跑的检查已经占着同名的就返回 `false`。
    fn claim_directory(&self, check_id: &str) -> bool {
        let mut state = self.0.lock().unwrap();
        let prefix = &check_id[..8];
        let taken = state.live.iter().any(|(id, l)| id != check_id && l.owns_directory && id.starts_with(prefix));
        match state.live.get_mut(check_id) {
            Some(live) if !taken => {
                live.owns_directory = true;
                true
            }
            _ => false,
        }
    }

    fn owns_directory(&self, check_id: &str) -> bool {
        self.0.lock().unwrap().live.get(check_id).is_some_and(|l| l.owns_directory)
    }

    /// 让符合条件的检查停下，返回等它们收尾用的接收端。
    fn signal(&self, how: Stop, requester: Option<&str>) -> Vec<watch::Receiver<()>> {
        self.0
            .lock()
            .unwrap()
            .live
            .values()
            .filter(|l| requester.is_none_or(|r| l.requester == r))
            .map(|l| {
                l.signal(how);
                l.done.clone()
            })
            .collect()
    }
}

async fn wait_all(done: Vec<watch::Receiver<()>>) {
    futures::future::join_all(done.into_iter().map(|mut rx| async move { while rx.changed().await.is_ok() {} })).await;
}

fn forbidden(reason: &'static str) -> RpcError {
    err_reason(ErrorCode::Forbidden, "remote check rejected", reason)
}

fn busy(reason: &'static str) -> RpcError {
    err_reason(ErrorCode::Busy, "remote check rejected", reason)
}

fn not_found() -> RpcError {
    RpcError::new(ErrorCode::NotFound, "check not found")
}

/// 设备 id 放进引用名之前只留字母数字和 `-` `_`。
fn ref_name(requester: &str, check_id: &str) -> String {
    let device: String =
        requester.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') { c } else { '-' }).collect();
    format!("refs/anycon/remote/{device}/{check_id}")
}

fn worktree_path(project_dir: &Path, check_id: &str) -> PathBuf {
    let name = format!("remote-{}", &check_id[..8]);
    WORKTREES_REL.split('/').fold(project_dir.to_path_buf(), |path, seg| path.join(seg)).join(name)
}

fn is_commit_id(s: &str) -> bool {
    matches!(s.len(), 40 | 64) && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn validate(p: &MirrorCheckStartParams) -> Result<(), RpcError> {
    if !canonical_uuid(&p.check_id) {
        return Err(invalid_field("check_id"));
    }
    crate::workspace::validate_name(&p.project).map_err(|_| invalid_field("project"))?;
    if !crate::flows::validate::check_name(&p.name) {
        return Err(invalid_field("name"));
    }
    if !is_commit_id(&p.base_sha) {
        return Err(invalid_field("base_sha"));
    }
    if !is_commit_id(&p.input_sha) {
        return Err(invalid_field("input_sha"));
    }
    if p.bundle.as_deref().is_some_and(|id| !crate::blobs::is_blob_id(id)) {
        return Err(invalid_field("bundle"));
    }
    Ok(())
}

/// 接受了、等着执行的一条检查。
struct Admitted {
    caller: Caller,
    check_id: String,
    project: String,
    name: String,
    project_dir: PathBuf,
}

enum Outcome {
    Done(CheckRun),
    Failed(&'static str),
    Cancelled,
    Shutdown,
}

type Reply = oneshot::Sender<Result<MirrorCheckStartResult, RpcError>>;

/// `mirror.check_start`。接受和执行在独立的任务里：请求被丢掉（连接断开）也不会停在半截。
pub(crate) async fn start(
    c: &Arc<Ctx>,
    caller: &Caller,
    p: MirrorCheckStartParams,
) -> Result<MirrorCheckStartResult, RpcError> {
    validate(&p)?;
    let (reply, response) = oneshot::channel();
    tokio::spawn(run(c.clone(), caller.clone(), p, reply));
    response.await.map_err(|_| internal("cannot start the check"))?
}

async fn run(c: Arc<Ctx>, caller: Caller, p: MirrorCheckStartParams, reply: Reply) {
    let admission = c.mirror_checks.admission(&caller.device_id);
    let guard = admission.lock().await;
    match previous(&c, &caller, &p).await {
        Ok(None) => {}
        Ok(Some(accepted_ms)) => {
            let _ = reply.send(Ok(MirrorCheckStartResult { accepted_ms }));
            return;
        }
        Err(error) => {
            let _ = reply.send(Err(error));
            return;
        }
    }
    let Some((mut stop, _finished)) = c.mirror_checks.register(&caller.device_id, &p.check_id) else {
        let _ = reply.send(Err(invalid_field("check_id")));
        return;
    };
    c.clients.mirror_owners().insert_check(p.check_id.clone(), caller.device_id.clone());
    let (admitted, accepted_ms) = match admit(&c, &caller, &p).await {
        Ok(admitted) => admitted,
        Err(error) => {
            c.mirror_checks.remove(&p.check_id);
            c.clients.mirror_owners().remove_check(&p.check_id);
            let _ = reply.send(Err(error));
            return;
        }
    };
    drop(guard);
    let _ = reply.send(Ok(MirrorCheckStartResult { accepted_ms }));

    let outcome = tokio::select! {
        biased;
        outcome = stopped(&mut stop) => outcome,
        outcome = execute(&c, &admitted, &p.input_sha) => outcome,
    };
    if matches!(outcome, Outcome::Shutdown) {
        return;
    }
    let refname = ref_name(&admitted.caller.device_id, &admitted.check_id);
    if c.mirror_checks.owns_directory(&admitted.check_id) {
        remove_worktree(&c, &admitted.project_dir, &worktree_path(&admitted.project_dir, &admitted.check_id)).await;
    }
    delete_ref(&c, &admitted.project_dir, &refname).await;
    finish(&c, &admitted.caller, &admitted.check_id, &admitted.project, &admitted.name, outcome).await;
}

async fn stopped(stop: &mut watch::Receiver<Option<Stop>>) -> Outcome {
    let how = stop.wait_for(Option::is_some).await.ok().and_then(|how| *how);
    match how {
        Some(Stop::Cancel) => Outcome::Cancelled,
        _ => Outcome::Shutdown,
    }
}

/// 同一个 `check_id` 以前接受过：参数相同就原样返回，不跑第二遍。
async fn previous(c: &Ctx, caller: &Caller, p: &MirrorCheckStartParams) -> Result<Option<u64>, RpcError> {
    let row = sqlx::query(
        "SELECT requester, project, name, base_sha, input_sha, started_ms FROM mirror_checks WHERE check_id = ?",
    )
    .bind(&p.check_id)
    .fetch_optional(c.store.pool())
    .await
    .map_err(storage_error)?;
    let Some(row) = row else { return Ok(None) };
    let same = [
        ("requester", &caller.device_id),
        ("project", &p.project),
        ("name", &p.name),
        ("base_sha", &p.base_sha),
        ("input_sha", &p.input_sha),
    ]
    .into_iter()
    .all(|(column, value)| row.get::<&str, _>(column) == value.as_str());
    if !same {
        return Err(invalid_field("check_id"));
    }
    Ok(Some(row.get::<i64, _>("started_ms") as u64))
}

/// 按 § 30.22 的顺序依次检查，导入提交，记一次每日次数和一行记录。第一个不过的返回。
async fn admit(c: &Ctx, caller: &Caller, p: &MirrorCheckStartParams) -> Result<(Admitted, u64), RpcError> {
    let requester = caller.device_id.as_str();
    c.mirror_runs.check_device(requester)?;
    require_paired(c, requester)?;
    let config = c.config.get();
    if !config.mirror.source || !config.mirror.checks {
        return Err(forbidden("checks_off"));
    }
    let scope = scope::read(&c.store, requester).await?;
    let in_scope = scope
        .checks
        .iter()
        .any(|entry| c.workspace.same_project_name(&entry.project, &p.project) && entry.names.contains(&p.name));
    if !in_scope {
        return Err(forbidden("out_of_scope"));
    }
    let project_dir = c.workspace.project_path(&p.project).map_err(|_| invalid("no_project"))?;
    if !c.worktrees.available() || !crate::workspace::worktree_ready_fresh(&c.env.base, &project_dir).await {
        return Err(invalid("no_project"));
    }
    let definitions = crate::flows::checks::definitions(c, &p.project).await?;
    if !definitions.iter().any(|d| d.name == p.name) {
        return Err(invalid("undefined"));
    }
    if scope::used_checks(&c.store, requester).await? >= scope.daily_checks {
        return Err(busy("budget"));
    }
    if c.mirror_checks.others(requester, &p.check_id) >= scope.max_checks as usize {
        return Err(busy("no_capacity"));
    }
    if c.worktrees.resolve_commit(&project_dir, &p.base_sha).await.is_none() {
        return Err(invalid("base_missing"));
    }
    let refname = ref_name(requester, &p.check_id);
    import(c, requester, p, &project_dir, &refname).await?;
    let accepted_ms = now_ms();
    let recorded = record(c, requester, p, scope.daily_checks, accepted_ms).await;
    if let Err(error) = recorded {
        delete_ref(c, &project_dir, &refname).await;
        return Err(error);
    }
    let admitted = Admitted {
        caller: caller.clone(),
        check_id: p.check_id.clone(),
        project: p.project.clone(),
        name: p.name.clone(),
        project_dir,
    };
    Ok((admitted, accepted_ms))
}

async fn record(
    c: &Ctx,
    requester: &str,
    p: &MirrorCheckStartParams,
    daily_checks: u32,
    now: u64,
) -> Result<(), RpcError> {
    if !scope::accept_check(&c.store, requester, daily_checks).await? {
        return Err(busy("budget"));
    }
    sqlx::query(
        "INSERT INTO mirror_checks (check_id, requester, project, name, base_sha, input_sha, status, started_ms)
         VALUES (?, ?, ?, ?, ?, ?, 'running', ?)",
    )
    .bind(&p.check_id)
    .bind(requester)
    .bind(&p.project)
    .bind(&p.name)
    .bind(&p.base_sha)
    .bind(&p.input_sha)
    .bind(now as i64)
    .execute(c.store.pool())
    .await
    .map_err(storage_error)?;
    Ok(())
}

fn git(c: &Ctx) -> Git {
    Git::new(c.env.base.clone())
}

async fn git_succeeds(git: &Git, dir: &Path, args: &[&str], secs: u64) -> bool {
    git.at(dir).args(args).secs(secs).run().await.is_ok_and(|out| out.success())
}

/// 建指向 `input_sha` 的引用（执行当中不会被垃圾回收清掉）；本机没有这个提交时从 bundle 导入。
async fn import(
    c: &Ctx,
    requester: &str,
    p: &MirrorCheckStartParams,
    project_dir: &Path,
    refname: &str,
) -> Result<(), RpcError> {
    let git = git(c);
    let input = p.input_sha.as_str();
    if c.worktrees.resolve_commit(project_dir, input).await.as_deref() == Some(input) {
        if let Some(id) = &p.bundle {
            // 用不着：不导入，直接删掉
            drop(c.bundles.take(requester, id));
        }
        if !git_succeeds(&git, project_dir, &["update-ref", refname, input], 30).await {
            tracing::warn!(check_id = %p.check_id, device = %requester, code = "git", "cannot create the check ref");
            return Err(internal("cannot create the check ref"));
        }
        return Ok(());
    }
    let id = p.bundle.as_deref().ok_or_else(|| invalid("need_bundle"))?;
    let bundle = c.bundles.take(requester, id).ok_or_else(|| invalid("bundle_missing"))?;
    let file = bundle.path.to_string_lossy().into_owned();
    if !git_succeeds(&git, project_dir, &["bundle", "verify", "--quiet", &file], 60).await {
        return Err(invalid("bad_bundle"));
    }
    let refspec = format!("refs/anycon/check/{}:{refname}", p.check_id);
    let fetched = git_succeeds(
        &git,
        project_dir,
        &[
            "-c",
            "protocol.ext.allow=never",
            "-c",
            "gc.auto=0",
            "-c",
            "maintenance.auto=false",
            "fetch",
            "--no-tags",
            "--no-recurse-submodules",
            "--no-write-fetch-head",
            &file,
            &refspec,
        ],
        120,
    )
    .await;
    if !fetched || c.worktrees.resolve_commit(project_dir, refname).await.as_deref() != Some(input) {
        delete_ref(c, project_dir, refname).await;
        return Err(invalid("bad_bundle"));
    }
    Ok(())
}

async fn delete_ref(c: &Ctx, project_dir: &Path, refname: &str) {
    git_succeeds(&git(c), project_dir, &["update-ref", "-d", refname], 30).await;
}

/// 建临时 worktree，执行本机此刻的定义。
async fn execute(c: &Ctx, check: &Admitted, input_sha: &str) -> Outcome {
    let requester = check.caller.device_id.as_str();
    let path = worktree_path(&check.project_dir, &check.check_id);
    let failed = |code: &'static str| {
        tracing::warn!(check_id = %check.check_id, device = %requester, code, "remote check failed");
        Outcome::Failed(code)
    };
    if !c.mirror_checks.claim_directory(&check.check_id)
        || WorktreeMgr::ensure_dirs(&check.project_dir).is_err()
        || c.worktrees.ensure_exclude(&check.project_dir).await.is_err()
    {
        return failed("git");
    }
    // 上次没清干净的同名目录
    remove_worktree(c, &check.project_dir, &path).await;
    let target = path.to_string_lossy();
    let add = ["worktree", "add", "--detach", &target, input_sha];
    if !git_succeeds(&git(c), &check.project_dir, &add, 300).await {
        return failed("git");
    }
    let definitions = match crate::flows::checks::definitions(c, &check.project).await {
        Ok(definitions) => definitions,
        Err(_) => return failed("spawn"),
    };
    let Some(definition) = definitions.into_iter().find(|d| d.name == check.name) else { return failed("spawn") };
    match crate::flows::check::execute(&c.env, &definition, &path).await {
        Some(run) => Outcome::Done(run),
        None => failed("spawn"),
    }
}

/// 移除临时 worktree。`--force --force`：建到一半被打断的 worktree 是锁着的。
async fn remove_worktree(c: &Ctx, project_dir: &Path, path: &Path) {
    let Ok(metadata) = std::fs::symlink_metadata(path) else { return };
    let git = git(c);
    if metadata.file_type().is_symlink() {
        // 不顺着链接删：`git worktree remove` 会解析它
        let _ = std::fs::remove_file(path);
    } else {
        let target = path.to_string_lossy();
        git_succeeds(&git, project_dir, &["worktree", "remove", "--force", "--force", &target], 120).await;
    }
    if std::fs::symlink_metadata(path).is_ok_and(|m| m.is_dir()) {
        let path = path.to_path_buf();
        let _ = tokio::task::spawn_blocking(move || std::fs::remove_dir_all(path)).await;
    }
    git_succeeds(&git, project_dir, &["worktree", "prune"], 60).await;
}

/// 记下结果、推给发起的设备、记审计。
async fn finish(c: &Ctx, caller: &Caller, check_id: &str, project: &str, name: &str, outcome: Outcome) {
    let requester = caller.device_id.as_str();
    let mut check = MirrorCheck {
        check_id: check_id.into(),
        status: MirrorCheckStatus::Cancelled,
        result: None,
        output: None,
        exit: None,
        error: None,
    };
    let mut audit = json!({"requester":requester,"check_id":check_id,"project":project,"name":name});
    match outcome {
        Outcome::Done(run) => {
            check.status = MirrorCheckStatus::Done;
            check.result = Some(if run.pass { MirrorCheckVerdict::Pass } else { MirrorCheckVerdict::Fail });
            audit["result"] = json!(run.result());
            audit["timed_out"] = json!(run.timed_out);
            if let Some(code) = run.exit_code {
                audit["exit_code"] = json!(code);
            }
            check.exit = Some(MirrorCheckExit {
                code: run.exit_code,
                signal: run.exit_code.is_none() && !run.timed_out,
                timed_out: run.timed_out,
            });
            check.output = Some(run.output);
        }
        Outcome::Failed(code) => {
            check.status = MirrorCheckStatus::Failed;
            check.error = Some(FlowExecError { code: code.into() });
        }
        Outcome::Cancelled | Outcome::Shutdown => {}
    }
    audit["status"] = json!(status_name(check.status));
    let updated = sqlx::query(
        "UPDATE mirror_checks SET status = ?, result = ?, output = ?, exit = ?, error = ?, finished_ms = ?
         WHERE check_id = ? AND status = 'running'",
    )
    .bind(status_name(check.status))
    .bind(check.result.map(|r| if r == MirrorCheckVerdict::Pass { "pass" } else { "fail" }))
    .bind(&check.output)
    .bind(check.exit.and_then(|exit| serde_json::to_string(&exit).ok()))
    .bind(check.error.as_ref().map(|e| e.code.as_str()))
    .bind(now_ms() as i64)
    .bind(check_id)
    .execute(c.store.pool())
    .await;
    if updated.is_err() {
        tracing::warn!(check_id = %check_id, device = %requester, code = "storage", "cannot store the check result");
    }
    c.audit.record(caller, "mirror.check", Some(check_id), audit).await;
    // 先让出名额再推：对端收到结果马上开下一条时不该撞上上限
    c.mirror_checks.remove(check_id);
    if let (Some(client), Some(notice)) =
        (c.clients.by_device(requester), RpcNotification::new(methods::MIRROR_CHECK_DONE, &check))
    {
        client.notify(&notice);
    }
    c.clients.mirror_owners().remove_check(check_id);
    sweep(c).await;
}

fn status_name(status: MirrorCheckStatus) -> &'static str {
    match status {
        MirrorCheckStatus::Done => "done",
        MirrorCheckStatus::Failed => "failed",
        MirrorCheckStatus::Cancelled => "cancelled",
        MirrorCheckStatus::Running | MirrorCheckStatus::Unknown => "running",
    }
}

/// `mirror.check_get`。
pub(crate) async fn get(c: &Ctx, caller: &Caller, p: MirrorCheckIdParams) -> Result<MirrorCheck, RpcError> {
    if !canonical_uuid(&p.check_id) {
        return Err(invalid_field("check_id"));
    }
    let row =
        sqlx::query("SELECT requester, status, result, output, exit, error FROM mirror_checks WHERE check_id = ?")
            .bind(&p.check_id)
            .fetch_optional(c.store.pool())
            .await
            .map_err(storage_error)?;
    let Some(row) = row else {
        // 还在接受当中
        let requester = c.mirror_checks.requester(&p.check_id).ok_or_else(not_found)?;
        if requester != caller.device_id {
            return Err(mirror_device_forbidden());
        }
        return Ok(MirrorCheck {
            check_id: p.check_id,
            status: MirrorCheckStatus::Running,
            result: None,
            output: None,
            exit: None,
            error: None,
        });
    };
    if row.get::<&str, _>("requester") != caller.device_id {
        return Err(mirror_device_forbidden());
    }
    let status = match row.get::<&str, _>("status") {
        "done" => MirrorCheckStatus::Done,
        "failed" => MirrorCheckStatus::Failed,
        "cancelled" => MirrorCheckStatus::Cancelled,
        _ => MirrorCheckStatus::Running,
    };
    let result = row.get::<Option<&str>, _>("result").map(|r| match r {
        "pass" => MirrorCheckVerdict::Pass,
        "fail" => MirrorCheckVerdict::Fail,
        _ => MirrorCheckVerdict::Unknown,
    });
    Ok(MirrorCheck {
        check_id: p.check_id,
        status,
        result,
        output: row.get("output"),
        exit: row.get::<Option<&str>, _>("exit").and_then(|exit| serde_json::from_str(exit).ok()),
        error: row.get::<Option<String>, _>("error").map(|code| FlowExecError { code }),
    })
}

/// `mirror.check_cancel`：发出停下的信号就返回；已经结束的是空操作。
pub(crate) async fn cancel(c: &Ctx, caller: &Caller, p: MirrorCheckIdParams) -> Result<(), RpcError> {
    if !canonical_uuid(&p.check_id) {
        return Err(invalid_field("check_id"));
    }
    {
        let state = c.mirror_checks.0.lock().unwrap();
        if let Some(live) = state.live.get(&p.check_id) {
            if live.requester != caller.device_id {
                return Err(mirror_device_forbidden());
            }
            live.signal(Stop::Cancel);
            return Ok(());
        }
    }
    let requester: Option<String> = sqlx::query_scalar("SELECT requester FROM mirror_checks WHERE check_id = ?")
        .bind(&p.check_id)
        .fetch_optional(c.store.pool())
        .await
        .map_err(storage_error)?;
    match requester {
        None => Err(not_found()),
        Some(requester) if requester != caller.device_id => Err(mirror_device_forbidden()),
        Some(_) => Ok(()),
    }
}

/// 删掉结束超过 24 小时的记录；每台设备超过上限的删最早结束的。
async fn sweep(c: &Ctx) {
    let expired = sqlx::query("DELETE FROM mirror_checks WHERE status != 'running' AND finished_ms <= ?")
        .bind(now_ms().saturating_sub(KEEP_MS) as i64)
        .execute(c.store.pool())
        .await;
    let surplus = sqlx::query(
        "DELETE FROM mirror_checks WHERE status != 'running' AND check_id IN (
             SELECT check_id FROM (
                 SELECT check_id, ROW_NUMBER() OVER (
                     PARTITION BY requester ORDER BY finished_ms IS NULL DESC, finished_ms DESC, started_ms DESC
                 ) AS n FROM mirror_checks
             ) WHERE n > ?
         )",
    )
    .bind(KEEP_PER_DEVICE)
    .execute(c.store.pool())
    .await;
    if expired.is_err() || surplus.is_err() {
        tracing::warn!(code = "storage", "cannot prune remote check records");
    }
}

/// 启动时：上次没跑完的记为 `failed`（`interrupted`），清掉它们留下的临时 worktree 和引用。
pub(crate) async fn recover(c: &Ctx) {
    let rows = sqlx::query_as::<_, (String, String, String, String)>(
        "SELECT check_id, requester, project, name FROM mirror_checks WHERE status = 'running'",
    )
    .fetch_all(c.store.pool())
    .await;
    let Ok(rows) = rows else {
        tracing::warn!(code = "storage", "cannot read unfinished remote checks");
        return;
    };
    for (check_id, requester, project, name) in rows {
        if check_id.len() >= 8 {
            if let Ok(dir) = c.workspace.project_path(&project) {
                remove_worktree(c, &dir, &worktree_path(&dir, &check_id)).await;
                delete_ref(c, &dir, &ref_name(&requester, &check_id)).await;
            }
        }
        let device_name = c.peers.record(&requester).map_or_else(|| requester.clone(), |peer| peer.name);
        let caller = Caller { device_id: requester, device_name, kind: DeviceKind::Mirror, local: false };
        finish(c, &caller, &check_id, &project, &name, Outcome::Failed("interrupted")).await;
    }
    sweep(c).await;
}

/// `[mirror] checks` 或 `source` 关掉时杀掉正在跑的；开关变了告诉镜像设备重读状态；顺带定期清理。
pub(crate) fn spawn_watcher(c: &Arc<Ctx>) -> tokio::task::JoinHandle<()> {
    fn switches(c: &Ctx) -> (u64, u64, bool) {
        (c.config.mirror_source_stops(), c.config.mirror_checks_stops(), c.config.get().mirror.checks)
    }
    let mut config = c.config.subscribe();
    let mut seen = switches(c);
    let c = Arc::downgrade(c);
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(SWEEP_EVERY);
        loop {
            tokio::select! {
                changed = config.changed() => {
                    let (Ok(()), Some(c)) = (changed, c.upgrade()) else { return };
                    let (source, checks, on) = switches(&c);
                    let (source_before, checks_before, on_before) = std::mem::replace(&mut seen, (source, checks, on));
                    if on != on_before || checks != checks_before {
                        c.clients.mirror_status.announce(&c.clients, None);
                    }
                    if source != source_before || checks != checks_before {
                        wait_all(c.mirror_checks.signal(Stop::Cancel, None)).await;
                    }
                }
                _ = tick.tick() => {
                    let Some(c) = c.upgrade() else { return };
                    c.bundles.expire();
                    sweep(&c).await;
                }
            }
        }
    })
}

/// 设备被吊销：等接受中的那条登记完，停掉它的检查，丢掉它的 bundle。库里的行随配对记录一起删。
pub(crate) async fn stop_device(c: &Ctx, requester: &str) {
    let admission = c.mirror_checks.admission(requester);
    let guard = admission.lock().await;
    let done = c.mirror_checks.signal(Stop::Cancel, Some(requester));
    drop(guard);
    wait_all(done).await;
    c.bundles.remove_device(requester);
}

/// daemon 关停：杀掉进程树，记录留给下次启动收拾。
pub(crate) async fn shutdown(c: &Ctx) {
    c.mirror_checks.0.lock().unwrap().closing = true;
    wait_all(c.mirror_checks.signal(Stop::Shutdown, None)).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_one_running_check_owns_a_temporary_directory_name() {
        let checks = Checks::default();
        let (first, second) = ("0123abcd-1111-4222-8333-444444444444", "0123abcd-5555-4222-8333-444444444444");
        let _keep = [checks.register("a", first), checks.register("b", second)];
        assert!(checks.claim_directory(first));
        assert!(!checks.claim_directory(second));
        assert!(!checks.owns_directory(second));
        checks.remove(first);
        assert!(checks.claim_directory(second));
    }
}
