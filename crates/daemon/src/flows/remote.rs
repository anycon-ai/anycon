//! 远程检查在 B 这一侧的部分（docs/spec/daemon.md § 30.22）：把一个 `check` 步骤放到节点 C 上执行。
//!
//! 和本机的 `check` 一样是后台任务、结果在内存里交接（[`super::background`]）。任务里做取回（`mirror.check_get`）、
//! 发送（`mirror.check_start`，需要时打包上传）和等结果；暂停、收尾和写库都在调度器的 pass 里（[`super::exec`]）。
//! 任务丢掉（取消、daemon 停下）不影响 C：B 重启之后先向 C 取结果。
//!
//! 同一个节点上同时进行的检查不超过它给的 `max_checks`（[`Remote`] 的槽位），多出来的在 B 上等。
//! 日志只带 `check_id`、节点 id 和错误码：检查的输出、命令行、bundle 的内容都不进日志和审计。

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anycon_protocol::{
    methods, AttachmentRef, BlobIdParams, BlobPurpose, BlobPutBeginParams, BlobPutBeginResult, BlobPutChunkParams,
    ErrorCode, FlowPause, FlowRunStatus, MirrorCheck, MirrorCheckIdParams, MirrorCheckStartParams,
    MirrorCheckStartResult, MirrorCheckStatus, MirrorCheckVerdict,
};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio::sync::{Notify, Semaphore};
use tokio::time::Instant;

use super::background::{Blocked, Completion};
use crate::daemon::Ctx;
use crate::mirror::link::{CheckWatch, RequestError};
use crate::sessions::Sessions;
use crate::store::StoreError;

const START_TIMEOUT: Duration = Duration::from_secs(30);
/// 带 bundle 的 `mirror.check_start` 要在应答之前导入。
const BUNDLE_START_TIMEOUT: Duration = Duration::from_secs(120);
const GET_TIMEOUT: Duration = Duration::from_secs(30);
const UPLOAD_TIMEOUT: Duration = Duration::from_secs(60);
const CANCEL_TIMEOUT: Duration = Duration::from_secs(10);
/// bundle 的上限，和 C 收 `git_bundle` 的上限一样。
pub(super) const MAX_BUNDLE_BYTES: u64 = 64 * 1024 * 1024;
/// C 每台镜像设备同时至多存 2 个 bundle。
const UPLOADS_PER_NODE: usize = 2;
const CHUNKS_IN_FLIGHT: usize = 2;
/// 分块大小由 C 定；超过这个数的应答不认。
const MAX_CHUNK_BYTES: u32 = 4 * 1024 * 1024;
/// C 给的输出只留末尾这么多：它自己的上限是 8 KiB 加一行，多出来的不进 B 的库和下游提示。
const MAX_OUTPUT_BYTES: usize = 16 * 1024;

/// 一个因为节点不在线而暂停的运行在等什么。
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct NodeWait {
    pub(crate) node: String,
    /// 登记时运行的暂停：恢复时核对运行还停在这一次暂停上。
    pub(crate) pause: FlowPause,
}

type Key = (String, u64);

/// 节点 → 占着槽位的执行（值是占用的编号，防止旧任务丢掉时撤掉新任务的）。
type Slots = Arc<Mutex<HashMap<String, HashMap<Key, u64>>>>;

/// 远程检查在内存里的状态，放在 [`super::sched::Flows`]。
#[derive(Default)]
pub(crate) struct Remote {
    slots: Slots,
    freed: Arc<Notify>,
    tokens: AtomicU64,
    uploads: Mutex<HashMap<String, Arc<Semaphore>>>,
    /// 人或定时刚恢复过的执行：下一个任务发现节点不在就直接报，不先等它回来。
    probes: Mutex<HashSet<Key>>,
    /// 等节点回来的运行，键是运行 id。
    waits: Mutex<HashMap<String, NodeWait>>,
    waiting: AtomicUsize,
}

/// 占着节点的一个名额。丢掉时放开，并叫醒等名额的运行。
pub(super) struct Slot {
    slots: Slots,
    freed: Arc<Notify>,
    sessions: Arc<Sessions>,
    node: String,
    key: Key,
    token: u64,
}

impl Drop for Slot {
    fn drop(&mut self) {
        {
            let mut slots = self.slots.lock().unwrap();
            let Some(held) = slots.get_mut(&self.node) else { return };
            if held.get(&self.key) != Some(&self.token) {
                return;
            }
            held.remove(&self.key);
        }
        self.freed.notify_waiters();
        self.sessions.flow_signal().capacity_changed();
    }
}

impl Remote {
    fn slot(&self, sessions: &Arc<Sessions>, node: &str, key: &Key, max: Option<u32>) -> Option<Slot> {
        let mut slots = self.slots.lock().unwrap();
        let held = slots.entry(node.to_string()).or_default();
        if !held.contains_key(key) && max.is_some_and(|max| held.len() >= max as usize) {
            return None;
        }
        let token = self.tokens.fetch_add(1, Ordering::Relaxed);
        held.insert(key.clone(), token);
        Some(Slot {
            slots: self.slots.clone(),
            freed: self.freed.clone(),
            sessions: sessions.clone(),
            node: node.to_string(),
            key: key.clone(),
            token,
        })
    }

    /// 等到节点上有空名额（至多 `max` 个）再占。
    async fn acquire(&self, sessions: &Arc<Sessions>, node: &str, key: &Key, max: u32) -> Slot {
        loop {
            let freed = self.freed.notified();
            tokio::pin!(freed);
            freed.as_mut().enable();
            if let Some(slot) = self.slot(sessions, node, key, Some(max)) {
                return slot;
            }
            freed.await;
        }
    }

    pub(super) fn held(&self, node: &str) -> Vec<Key> {
        self.slots.lock().unwrap().get(node).map(|held| held.keys().cloned().collect()).unwrap_or_default()
    }

    fn uploads(&self, node: &str) -> Arc<Semaphore> {
        self.uploads
            .lock()
            .unwrap()
            .entry(node.to_string())
            .or_insert_with(|| Arc::new(Semaphore::new(UPLOADS_PER_NODE)))
            .clone()
    }

    pub(super) fn probe_next(&self, run_id: &str, seq: u64) {
        self.probes.lock().unwrap().insert((run_id.to_string(), seq));
    }

    pub(super) fn take_probe(&self, run_id: &str, seq: u64) -> bool {
        self.probes.lock().unwrap().remove(&(run_id.to_string(), seq))
    }

    pub(super) fn forget_run(&self, run_id: &str) {
        self.probes.lock().unwrap().retain(|(run, _)| run != run_id);
    }

    pub(super) fn set_wait(&self, run_id: &str, wait: Option<NodeWait>) {
        let mut waits = self.waits.lock().unwrap();
        match wait {
            Some(wait) => {
                waits.insert(run_id.to_string(), wait);
            }
            None => {
                waits.remove(run_id);
            }
        }
        self.waiting.store(waits.len(), Ordering::SeqCst);
    }

    pub(super) fn waiting(&self) -> usize {
        self.waiting.load(Ordering::SeqCst)
    }

    pub(super) fn waits(&self) -> Vec<(String, NodeWait)> {
        self.waits.lock().unwrap().iter().map(|(run, wait)| (run.clone(), wait.clone())).collect()
    }
}

/// C 最近一次给的同时上限；没读到就当 1。
async fn max_checks(c: &Ctx, node: &str) -> u32 {
    let status = c.mirror_links.remote_node(c, node).await.ok().flatten().and_then(|n| n.checks);
    status.map_or(1, |checks| checks.max.clamp(1, 4))
}

/// 这个节点还能不能再开始一条（所有运行、所有车道合计）：库里在跑的和内存里占着名额的合起来算。
pub(super) async fn has_room(c: &Ctx, node: &str) -> Result<bool, StoreError> {
    let mut busy: HashSet<Key> = c.store.flow_remote_running(node).await?.into_iter().collect();
    busy.extend(c.flows.remote.held(node));
    Ok(busy.len() < max_checks(c, node).await as usize)
}

/// 一条远程检查要的全部东西。
pub(super) struct Job {
    pub(super) run_id: String,
    pub(super) seq: u64,
    pub(super) node: String,
    /// C 上的项目名。
    pub(super) project: String,
    /// B 上运行的项目名（打包在它的仓库里做）。
    pub(super) local_project: String,
    pub(super) name: String,
    pub(super) base_sha: String,
    pub(super) input_sha: String,
    pub(super) check_id: String,
    /// 这条执行刚建：C 上一定没有，直接发，不先取。
    pub(super) fresh: bool,
}

impl Job {
    fn key(&self) -> Key {
        (self.run_id.clone(), self.seq)
    }

    fn params(&self, bundle: Option<String>) -> MirrorCheckStartParams {
        MirrorCheckStartParams {
            check_id: self.check_id.clone(),
            project: self.project.clone(),
            name: self.name.clone(),
            base_sha: self.base_sha.clone(),
            input_sha: self.input_sha.clone(),
            bundle,
        }
    }
}

/// 任务的结论。
enum End {
    Check(MirrorCheck),
    /// B 这边出的错（打包），执行失败。
    Failed(&'static str),
    Blocked(Blocked),
}

enum Phase {
    Get,
    Send,
    Wait,
}

/// 后台任务的主体。
pub(super) async fn run(c: Arc<Ctx>, job: Job, probe: bool) -> Completion {
    let end = drive(&c, &job, probe || job.fresh).await;
    completion(&job, end)
}

async fn drive(c: &Arc<Ctx>, job: &Job, probe: bool) -> End {
    let mut watch = c.mirror_links.watch_check(&job.node, &job.check_id);
    let mut nodes = c.mirror_links.subscribe_nodes();
    let mut slot: Option<Slot> = None;
    let mut phase = if job.fresh { Phase::Send } else { Phase::Get };
    let mut lost: Option<Instant> = None;
    loop {
        match phase {
            Phase::Get => match get(c, job).await {
                Ok(check) if check.status == MirrorCheckStatus::Running => {
                    // C 已经在跑它了：名额不管够不够都算占着
                    slot = slot.or_else(|| c.flows.remote.slot(&c.sessions, &job.node, &job.key(), None));
                    phase = Phase::Wait;
                }
                Ok(check) => return End::Check(check),
                Err(e) if not_found(&e) => phase = Phase::Send,
                Err(e) => {
                    let Some(blocked) = transient(&e) else { return End::Blocked(classify(&e)) };
                    let since = *lost.get_or_insert_with(Instant::now);
                    let window = offline_window(c);
                    if (probe && blocked == Blocked::Offline) || since.elapsed() >= window {
                        return End::Blocked(blocked);
                    }
                    let pause = poll_interval(c).min(window.saturating_sub(since.elapsed()));
                    tokio::select! {
                        _ = nodes.changed() => {}
                        _ = tokio::time::sleep(pause) => {}
                    }
                }
            },
            Phase::Send => {
                if slot.is_none() {
                    let max = max_checks(c, &job.node).await;
                    slot = Some(c.flows.remote.acquire(&c.sessions, &job.node, &job.key(), max).await);
                }
                match send(c, job).await {
                    Ok(()) => phase = Phase::Wait,
                    Err(end) => return end,
                }
            }
            Phase::Wait => match wait(c, job, &mut watch, &mut nodes).await {
                Some(end) => return end,
                None => phase = Phase::Send,
            },
        }
    }
}

fn poll_interval(c: &Ctx) -> Duration {
    Duration::from_millis(c.flows.timings().remote_poll_ms)
}

fn offline_window(c: &Ctx) -> Duration {
    Duration::from_millis(c.flows.timings().remote_offline_ms)
}

async fn get(c: &Ctx, job: &Job) -> Result<MirrorCheck, RequestError> {
    let params = MirrorCheckIdParams { check_id: job.check_id.clone() };
    let check: MirrorCheck =
        c.mirror_links.request(c, &job.node, methods::MIRROR_CHECK_GET, params, GET_TIMEOUT).await?;
    if check.check_id != job.check_id {
        return Err(RequestError::Rejected { code: ErrorCode::Internal, reason: Some("bad_reply".into()) });
    }
    Ok(check)
}

/// C 接受之后等结果：通知，或者每隔一段、每次连接变化时去取。`None` = C 上没有这条，要重新发。
async fn wait(c: &Ctx, job: &Job, watch: &mut CheckWatch, nodes: &mut tokio::sync::watch::Receiver<()>) -> Option<End> {
    let mut next_poll = Instant::now() + poll_interval(c);
    let mut lost: Option<Instant> = None;
    loop {
        let deadline = lost.map(|since| since + offline_window(c));
        let poll = tokio::select! {
            Ok(()) = watch.events.changed() => {
                let check = watch.events.borrow_and_update().clone();
                if let Some(check) = check {
                    return Some(End::Check(check));
                }
                false
            }
            _ = tokio::time::sleep_until(next_poll) => true,
            changed = nodes.changed() => {
                if changed.is_err() {
                    return Some(End::Blocked(Blocked::Offline));
                }
                let online = c.mirror_links.node_online(c, &job.node);
                if !online {
                    lost.get_or_insert_with(Instant::now);
                }
                online
            }
            _ = tokio::time::sleep_until(deadline.unwrap_or(next_poll)), if deadline.is_some() => {
                return Some(End::Blocked(Blocked::Offline));
            }
        };
        if !poll {
            continue;
        }
        next_poll = Instant::now() + poll_interval(c);
        match get(c, job).await {
            Ok(check) if check.status == MirrorCheckStatus::Running => lost = None,
            Ok(check) => return Some(End::Check(check)),
            Err(e) if not_found(&e) => return None,
            Err(e) if transient(&e).is_some() => {
                lost.get_or_insert_with(Instant::now);
            }
            Err(e) => return Some(End::Blocked(classify(&e))),
        }
    }
}

fn not_found(e: &RequestError) -> bool {
    matches!(e, RequestError::Rejected { code: ErrorCode::NotFound, .. })
}

/// 过一会儿可能就好的错误，和取结果时一直失败时该报什么。
fn transient(e: &RequestError) -> Option<Blocked> {
    match classify(e) {
        blocked @ (Blocked::Offline | Blocked::Refused { .. }) => Some(blocked),
        Blocked::Check(_) | Blocked::Deferred => None,
    }
}

/// § 30.22「C 不可用」。认不出的拒绝按要人处理算，原因照原样放进 `pause.detail`。
fn classify(e: &RequestError) -> Blocked {
    let RequestError::Rejected { code, reason } = e else { return Blocked::Offline };
    let refused = Blocked::Refused { cancelled: false };
    match reason.as_deref() {
        // C 关掉了镜像、暂时不接：过一会儿自己再试
        Some("not_paired" | "source_off" | "rate_limited") => refused,
        _ if matches!(code, ErrorCode::Busy | ErrorCode::NodeBusy | ErrorCode::Internal) => refused,
        Some(reason) => {
            Blocked::Check(reason.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '_').take(64).collect())
        }
        None => Blocked::Check(
            serde_json::to_value(code).ok().and_then(|v| v.as_str().map(str::to_owned)).unwrap_or_default(),
        ),
    }
}

/// 发东西之前重读运行：等名额、打包上传期间人可能暂停了它，不在 `running` 的运行不让节点开始新的工作。
/// 读不出来也先不发。
async fn ensure_running(c: &Ctx, job: &Job) -> Result<(), End> {
    match c.store.flow_run_get(&job.run_id).await {
        Ok(Some(run)) if run.status == FlowRunStatus::Running => Ok(()),
        _ => Err(End::Blocked(Blocked::Deferred)),
    }
}

/// `mirror.check_start`，需要时打包、上传、带着 bundle 再发一次。`Ok` = C 接受了。
async fn send(c: &Arc<Ctx>, job: &Job) -> Result<(), End> {
    ensure_running(c, job).await?;
    let error = match start(c, job, job.params(None), START_TIMEOUT).await {
        Ok(()) => return Ok(()),
        Err(e) => e,
    };
    if error.reason() != Some("need_bundle") {
        return Err(End::Blocked(classify(&error)));
    }
    let uploads = c.flows.remote.uploads(&job.node);
    for _ in 0..2 {
        let _permit = uploads.acquire().await.map_err(|_| End::Blocked(Blocked::Offline))?;
        ensure_running(c, job).await?;
        let bundle = build_bundle(c, job).await.map_err(End::Failed)?;
        let unsent = match upload(c, job, &bundle).await {
            Ok(unsent) => unsent,
            // 节点上这次上传没了（重启、过期）：和 `bundle_missing` 一样重新打包上传一次
            Err(UploadError::Gone) => continue,
            Err(UploadError::End(end)) => return Err(end),
        };
        drop(bundle);
        ensure_running(c, job).await?;
        match start(c, job, job.params(Some(unsent.hand_over())), BUNDLE_START_TIMEOUT).await {
            Ok(()) => return Ok(()),
            // C 重启过、bundle 被回收了：重新打包上传一次
            Err(e) if e.reason() == Some("bundle_missing") => {}
            Err(e) => return Err(End::Blocked(classify(&e))),
        }
    }
    Err(End::Blocked(Blocked::Check("bad_bundle".into())))
}

/// 放在单独的任务里发：运行在请求途中被取消时，这边的 future 会被丢掉，应答还是要处理。C 可能已经接受了，
/// 要补一个取消；没接受的话带去的 bundle 它不会用掉，回收之前一直占着名额，要丢掉。
async fn start(c: &Arc<Ctx>, job: &Job, params: MirrorCheckStartParams, timeout: Duration) -> Result<(), RequestError> {
    let (c, node, run_id, check_id) = (c.clone(), job.node.clone(), job.run_id.clone(), job.check_id.clone());
    let bundle = params.bundle.clone();
    tokio::spawn(async move {
        let result = c
            .mirror_links
            .request::<MirrorCheckStartResult>(&c, &node, methods::MIRROR_CHECK_START, params, timeout)
            .await;
        if result.is_ok() {
            let cancelled = match c.store.flow_run_get(&run_id).await {
                Ok(run) => run.is_none_or(|run| run.status == FlowRunStatus::Cancelled),
                Err(_) => false,
            };
            if cancelled {
                cancel(&c, &node, &check_id);
            }
        }
        // `bundle_missing` 说的就是它那边已经没有了
        if let (Err(e), Some(blob)) = (&result, &bundle) {
            if e.reason() != Some("bundle_missing") {
                discard(&c, &node, blob);
            }
        }
        result.map(|_| ())
    })
    .await
    .unwrap_or(Err(RequestError::Offline))
}

/// 让 C 停下一条检查。不等应答：C 不在就算了，它那边的检查跑完之后结果没人取。
pub(super) fn cancel(c: &Ctx, node: &str, check_id: &str) {
    let params = MirrorCheckIdParams { check_id: check_id.to_string() };
    c.mirror_links.request_detached(c, node, methods::MIRROR_CHECK_CANCEL, params, CANCEL_TIMEOUT);
}

/// 打好的 bundle；丢掉时连同临时目录删掉。
struct Bundle {
    _dir: tempfile::TempDir,
    path: PathBuf,
}

/// 打 `base_sha..input_sha` 的 bundle。在单独的任务里做：任务被丢掉时临时引用照样删。
async fn build_bundle(c: &Ctx, job: &Job) -> Result<Bundle, &'static str> {
    const FAILED: &str = "bundle_failed";
    let project = c.workspace.project_path(&job.local_project).map_err(|_| FAILED)?;
    let git = c.worktrees.git().clone();
    let (check_id, base, input) = (job.check_id.clone(), job.base_sha.clone(), job.input_sha.clone());
    tokio::spawn(async move {
        let dir = tempfile::tempdir().map_err(|_| FAILED)?;
        let path = dir.path().join("check.bundle");
        if let Err(e) = super::git::check_bundle(&git, &project, &check_id, &base, &input, &path).await {
            tracing::warn!(%check_id, kind = ?e.kind, "cannot bundle the commits for a remote check");
            return Err(FAILED);
        }
        let size = tokio::fs::metadata(&path).await.map_err(|_| FAILED)?.len();
        if size > MAX_BUNDLE_BYTES {
            return Err("bundle_too_large");
        }
        Ok(Bundle { _dir: dir, path })
    })
    .await
    .map_err(|_| FAILED)?
}

/// 上传没成功。
enum UploadError {
    /// 节点上已经没有这次上传。
    Gone,
    End(End),
}

/// 上传阶段的错误。开关和范围的拒绝要人处理；别的（大小、校验、占满了）过一会儿再试。
fn upload_error(e: &RequestError) -> UploadError {
    let blocked = match e {
        RequestError::Rejected { code: ErrorCode::NotFound, .. } => return UploadError::Gone,
        RequestError::Offline => Blocked::Offline,
        _ if matches!(e.reason(), Some("checks_off" | "out_of_scope")) => classify(e),
        RequestError::Rejected { .. } => Blocked::Refused { cancelled: false },
    };
    UploadError::End(End::Blocked(blocked))
}

/// 传给 C、还没交给 `mirror.check_start` 的 bundle。丢掉时让 C 删掉它：上传出错，或者运行在上传途中、传完之后被
/// 取消或暂停。不删的话它在回收之前一直占着这台设备的名额。
struct Unsent {
    c: Arc<Ctx>,
    node: String,
    /// `None` = 已经交出去了。
    blob: Option<String>,
}

impl Unsent {
    fn blob(&self) -> String {
        self.blob.clone().unwrap_or_default()
    }

    /// 交给 `mirror.check_start`：之后丢不丢掉由 [`start`] 按应答决定。
    fn hand_over(mut self) -> String {
        self.blob.take().unwrap_or_default()
    }
}

impl Drop for Unsent {
    fn drop(&mut self) {
        if let Some(blob) = self.blob.take() {
            discard(&self.c, &self.node, &blob);
        }
    }
}

/// 经 blob 通道把 bundle 传给 C。
async fn upload(c: &Arc<Ctx>, job: &Job, bundle: &Bundle) -> Result<Unsent, UploadError> {
    let data = tokio::fs::read(&bundle.path).await.map_err(|_| UploadError::End(End::Failed("bundle_failed")))?;
    let params = BlobPutBeginParams {
        name: "check.bundle".into(),
        mime: "application/x-git-bundle".into(),
        size: data.len() as u64,
        sha256: hex::encode(Sha256::digest(&data)),
        purpose: Some(BlobPurpose::GitBundle),
    };
    // `put_begin` 放在单独的任务里：应答之前这个 future 被丢掉时，C 可能已经建好了这次上传；没人接收的结果
    // 丢掉时一样删。
    let (c2, node) = (c.clone(), job.node.clone());
    let (unsent, chunk) = tokio::spawn(async move {
        let begin: BlobPutBeginResult =
            c2.mirror_links.request(&c2, &node, methods::BLOB_PUT_BEGIN, params, UPLOAD_TIMEOUT).await?;
        Ok::<_, RequestError>((Unsent { c: c2, node, blob: Some(begin.blob_id) }, begin.chunk_size))
    })
    .await
    .unwrap_or(Err(RequestError::Offline))
    .map_err(|e| upload_error(&e))?;
    let blob = unsent.blob();
    let sent = async {
        if chunk == 0 || chunk > MAX_CHUNK_BYTES {
            return Err(RequestError::Rejected { code: ErrorCode::Internal, reason: Some("bad_reply".into()) });
        }
        let parts: Vec<(u32, &[u8])> = (0..).zip(data.chunks(chunk as usize)).collect();
        for batch in parts.chunks(CHUNKS_IN_FLIGHT) {
            let sends = batch.iter().map(|(index, part)| {
                let params = BlobPutChunkParams { blob_id: blob.clone(), index: *index, data: STANDARD.encode(part) };
                request::<Value>(c, job, methods::BLOB_PUT_CHUNK, params)
            });
            futures::future::try_join_all(sends).await?;
        }
        let params = BlobIdParams { blob_id: blob.clone() };
        request::<AttachmentRef>(c, job, methods::BLOB_PUT_END, params).await?;
        Ok(())
    }
    .await;
    sent.map(|()| unsent).map_err(|e: RequestError| upload_error(&e))
}

async fn request<T: serde::de::DeserializeOwned>(
    c: &Ctx,
    job: &Job,
    method: &'static str,
    params: impl serde::Serialize,
) -> Result<T, RequestError> {
    c.mirror_links.request(c, &job.node, method, params, UPLOAD_TIMEOUT).await
}

/// 尽力丢掉没用上的 bundle：C 上每台设备只能存两个。
fn discard(c: &Ctx, node: &str, blob: &str) {
    let params = BlobIdParams { blob_id: blob.to_string() };
    c.mirror_links.request_detached(c, node, methods::BLOB_DISCARD, params, CANCEL_TIMEOUT);
}

fn completion(job: &Job, end: End) -> Completion {
    let mut audit = json!({ "name": job.name, "remote_node": job.node });
    let mut blocked = None;
    let outputs = match end {
        End::Failed(code) => Err(code),
        End::Blocked(reason) => {
            blocked = Some(reason);
            Err("blocked")
        }
        End::Check(check) => match (check.status, check.result) {
            (MirrorCheckStatus::Done, Some(verdict @ (MirrorCheckVerdict::Pass | MirrorCheckVerdict::Fail))) => {
                let result = if verdict == MirrorCheckVerdict::Pass { "pass" } else { "fail" };
                let exit = check.exit.unwrap_or_default();
                audit["result"] = json!(result);
                audit["timed_out"] = json!(exit.timed_out);
                if let Some(code) = exit.code {
                    audit["exit_code"] = json!(code);
                }
                let output = tail(check.output.unwrap_or_default(), MAX_OUTPUT_BYTES);
                Ok([("result".into(), json!(result)), ("output".into(), json!(output))].into())
            }
            (MirrorCheckStatus::Failed, _) => Err(match check.error.as_ref().map(|e| e.code.as_str()) {
                Some("spawn") => "spawn",
                Some("git") => "remote_git",
                Some("interrupted") => "interrupted",
                _ => "remote_failed",
            }),
            (MirrorCheckStatus::Cancelled, _) => {
                blocked = Some(Blocked::Refused { cancelled: true });
                Err("blocked")
            }
            _ => Err("remote_failed"),
        },
    };
    Completion { outputs, audit, blocked }
}

/// 末尾至多 `max` 字节，按字符边界。
fn tail(mut text: String, max: usize) -> String {
    if text.len() > max {
        let mut start = text.len() - max;
        while !text.is_char_boundary(start) {
            start += 1;
        }
        text.drain(..start);
    }
    text
}

/// 启动时清掉上次留下的临时引用（打包途中 daemon 停了）。失败只记日志：留着的引用只占地方。
pub(super) async fn startup_cleanup(c: &Ctx) {
    let Ok(projects) = c.store.flow_remote_check_projects().await else {
        tracing::warn!("cannot list the projects with remote checks");
        return;
    };
    for project in projects {
        let Ok(dir) = c.workspace.project_path(&project) else { continue };
        if let Err(e) = super::git::delete_check_refs(c.worktrees.git(), &dir).await {
            tracing::warn!(kind = ?e.kind, "cannot delete leftover remote check refs");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rejected(code: ErrorCode, reason: &str) -> RequestError {
        RequestError::Rejected { code, reason: Some(reason.into()) }
    }

    #[test]
    fn rejections_map_to_the_three_kinds_of_pause() {
        let refused = Blocked::Refused { cancelled: false };
        for reason in ["budget", "no_capacity", "paused", "closing"] {
            assert_eq!(classify(&rejected(ErrorCode::Busy, reason)), refused, "{reason}");
        }
        for (code, reason) in [
            (ErrorCode::Forbidden, "checks_off"),
            (ErrorCode::Forbidden, "out_of_scope"),
            (ErrorCode::Invalid, "no_project"),
            (ErrorCode::Invalid, "undefined"),
            (ErrorCode::Invalid, "base_missing"),
            (ErrorCode::Invalid, "bad_bundle"),
        ] {
            assert_eq!(classify(&rejected(code, reason)), Blocked::Check(reason.into()), "{reason}");
        }
        assert_eq!(classify(&RequestError::Offline), Blocked::Offline);
        for reason in ["source_off", "rate_limited"] {
            assert_eq!(classify(&rejected(ErrorCode::Invalid, reason)), refused, "{reason}");
        }
        assert_eq!(classify(&rejected(ErrorCode::Invalid, "x\n\x1b[1m")), Blocked::Check("x1m".into()));
        let bare = RequestError::Rejected { code: ErrorCode::Forbidden, reason: None };
        assert_eq!(classify(&bare), Blocked::Check("forbidden".into()));
    }

    #[test]
    fn upload_errors_are_temporary_unless_the_node_turned_checks_off() {
        let ends = |e: RequestError| match upload_error(&e) {
            UploadError::Gone => None,
            UploadError::End(End::Blocked(blocked)) => Some(blocked),
            UploadError::End(_) => unreachable!(),
        };
        let bare = |code| RequestError::Rejected { code, reason: None };
        let refused = Some(Blocked::Refused { cancelled: false });
        assert_eq!(ends(bare(ErrorCode::NotFound)), None);
        assert_eq!(ends(bare(ErrorCode::Invalid)), refused);
        // 节点上这台设备的 bundle 已经占满
        assert_eq!(ends(bare(ErrorCode::Busy)), refused);
        assert_eq!(ends(rejected(ErrorCode::Invalid, "hash_mismatch")), refused);
        assert_eq!(ends(rejected(ErrorCode::Forbidden, "checks_off")), Some(Blocked::Check("checks_off".into())));
        assert_eq!(ends(RequestError::Offline), Some(Blocked::Offline));
    }

    #[test]
    fn output_keeps_the_end_at_a_character_boundary() {
        assert_eq!(tail("abc".into(), 8), "abc");
        assert_eq!(tail("雪雪x".into(), 5), "雪x");
        assert_eq!(tail("雪雪".into(), 2), "");
    }
}
