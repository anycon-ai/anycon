//! 会话管理：状态机、并发与排队、turn 合并、权限、idle 超时与 resume（docs/spec/daemon.md § 6–9）。
//!
//! 并发模型：
//! - 每个会话一把 `tokio::sync::Mutex<St>`：seq 编号、落库、广播都在锁内完成，所以事件顺序 = seq 顺序 = 广播顺序；
//! - 每个活着的 agent 进程由一个 *driver 任务* 独占 `AgentHandle`：它 `select!` 在 `handle.events()` 和命令通道上，
//!   事件回调 `Sessions::on_agent_event`（拿会话锁），命令由持锁方 **fire-and-forget** 投递——持锁时绝不等 driver 的回复
//!   （`set_settings` 例外，带 3 秒超时）；
//! - 全局并发 / 排队在 `Sched`（std Mutex，不跨 await）；释放名额后用 `kick_pump` 在新任务里启动队首，避免两个会话锁互等；
//! - driver 有「代」（`driver_gen`）：被 detach 的旧 driver 的迟到事件按代号丢弃；`Exited` 是终态，driver 收到后就收尾，
//!   `on_exited` 也会推进代号，所以一次退出只会被处理一次；
//! - 旧进程的关闭是异步的（`St::closing`）：下一次拉起前先等它关完，同一个 agent 会话不会同时有两个进程；
//! - 后台任务的 `task` 快照按任务节流，后沿定时器在会话锁之外睡、醒来重新拿锁并核对 `driver_gen`（`on_task` / `flush_task`）；
//!   摘掉 driver 一律走 `detach_driver`，顺带给没收尾的任务补 `cancelled` 快照。
//!
//! **锁顺序**：`Workspace` 的命名空间锁（`ns_lock`，link / unlink / create / rename / promote_scratch…）在前，会话锁（`St`）在后。
//! 持有会话锁时**绝不**调用要取 `ns_lock` 的 `Workspace` 方法（`unlink` 持着 `ns_lock` 去逐个会话锁查「有没有运行中的会话」，
//! 反过来就是死锁）。`promote` 因此是三步：会话锁里检查并标 `promoting`、释放锁后改名（取 `ns_lock`）、再加锁写回。
//!
//! **worktree（ADR-34）沿用同一个三步写法**：`git` 操作（建 / 删 worktree、同步 base、查状态…）一律不在会话锁里跑——会话锁里只
//! 做检查、标 worktree 的忙标记（挡住并发的 `send` / 归档 / 同步）、读写 `St.wt` 里的共享状态，释放锁后再跑 git，最后重新加锁写回结果并发事件。
//! 因此不会持着会话锁去取 `ns_lock`（`git` 子进程不碰 `ns_lock`；项目解析 `project_path` / `project_loc` 不取 `ns_lock`）。
//! worktree 相关的实现在子模块 `wt`。

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, RwLock, Weak};
use std::time::{Duration, Instant};

use anycon_agent_api::{
    AdapterError, AgentEvent, AgentHandle, DisconnectReason, PermissionDecision, ResumeHandle, SettingsApply,
    SpawnRequest, UserInput,
};
use anycon_protocol::{
    methods, AgentInputKind, AgentStatus, AttachmentRef, ClearableSetting, ErrorCode, Event, MessageDeliveryState,
    ModeRisk, PermissionKind, PermissionListParams, PermissionListResult, PermissionOptionKind, PermissionRequest,
    PermissionResolved, PermissionRespondParams, RpcError, SearchHit, SessionChanged, SessionCounts,
    SessionCreateParams, SessionEvent, SessionForkCheckParams, SessionForkCheckResult, SessionForkParams,
    SessionForkSource, SessionHistoryParams, SessionHistoryResult, SessionListParams, SessionListResult,
    SessionPromoteParams, SessionSearchParams, SessionSendParams, SessionSendResult, SessionSetSettingsParams,
    SessionSetSettingsResult, SessionSettings, SessionStatus, SessionSummary, SessionTaskOutputResult,
    SessionTaskParams, SessionWorkspace, TaskStatus, TurnDoneReason, UsageTotals, WorktreeState,
};
use futures::future::{BoxFuture, FutureExt, Shared};
use tokio::sync::{mpsc, oneshot, Mutex as AsyncMutex};

use crate::agents::Agents;
use crate::audit::Audit;
use crate::blobs::{attachment_label, Attached, Blobs, MAX_ATTACHMENTS_PER_MESSAGE};
use crate::clients::{Caller, Clients};
use crate::config::ConfigStore;
use crate::env::DaemonEnv;
use crate::limits;
use crate::notify::Notifier;
use crate::store::{SessionRow, Store, WorktreeRow};
use crate::util::{fmt_utc, new_session_id, now_ms, preview_of, truncate_title, warn_err};
use crate::workfiles::{self, PlaceError, WorkFiles};
use crate::workspace::Workspace;
use crate::worktree::{session_worktree, WorktreeMgr};

mod fork;
mod native;
mod read_file;
mod rewind;
pub(crate) use rewind::rewind_notice;
mod wt;
mod wt_cell;
pub use wt_cell::WtCell;
pub(crate) use wt_cell::{claim as claim_wt, release as release_wt, WtClaim};

use wt::archived_error;
pub(crate) use wt::{COUNT_BYTES_MAX, COUNT_TIME_MAX};

/// 会话锁放开后，清单上的接手还没落库（docs/spec/daemon.md § 30.8）。
struct PendingFlowTakeover<'a> {
    pending: Arc<std::sync::atomic::AtomicUsize>,
    signal: &'a crate::flows::signal::FlowSignal,
    run_id: String,
}

impl Drop for PendingFlowTakeover<'_> {
    fn drop(&mut self) {
        self.pending.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
        self.signal.wake(&self.run_id);
    }
}

type RpcResult<T> = Result<T, RpcError>;

/// 盘暂时不可用不是目录违规；内部盘闸失败同样不能触发项目进程回收。
fn directory_unavailable(error: &RpcError) -> bool {
    error.stable_code() == Some(ErrorCode::Internal)
        || error
            .data
            .as_ref()
            .and_then(|data| data.reason.as_deref())
            .is_some_and(|reason| matches!(reason, "disk_not_responding" | "root_unavailable"))
}

fn err(code: ErrorCode, msg: impl Into<String>) -> RpcError {
    RpcError::new(code, msg)
}

const FORK_SOURCE_REUSED: &str = "fork_source_reused";
const FORK_SOURCE_REUSED_MESSAGE: &str =
    "The agent used the source conversation and may have added the first message to it. Create a new fork from the source to try again.";

fn check_fork_start(st: &St) -> RpcResult<()> {
    if st.row.fork_source_reused {
        return Err(fork::invalid(FORK_SOURCE_REUSED, FORK_SOURCE_REUSED_MESSAGE));
    }
    Ok(())
}

/// `cancel` 之后 adapter 这么久还没结束 turn → 强制收尾并重启进程。
pub(crate) const CANCEL_GRACE: Duration = Duration::from_secs(10);
/// `release_project` 最多等被取消的 turn 收尾多久。
const RELEASE_DEADLINE: Duration = Duration::from_secs(20);
/// 后台任务都结束后，等 agent 自己接着跑一轮等多久；没等到就补发推迟的 `turn_finished`（daemon.md § 14）。
/// Claude Code 实测在最后一个任务结束后几十毫秒内就开始那一轮。
const FINISH_NOTIFY_GRACE: Duration = Duration::from_secs(15);
const SWEEP_INTERVAL: Duration = Duration::from_millis(500);
/// 每扫描这么多次做一次「turn 进行中的关联项目复核」：500 ms × 4 = 2 秒。
const PROJECT_RECHECK_EVERY: u32 = 4;
/// 每扫描这么多次做一轮「PR 合并 / 关闭后自动归档」：500 ms × 1200 = 10 分钟。
const PR_ROUND_EVERY: u32 = 1200;
/// `permission.respond` 因为关联项目的目录变了而返回 `not_found` 时，`data.reason` 的值（协议文档 § 5.5）。
pub const PROJECT_DIR_CHANGED: &str = "project_dir_changed";
const CHANGED_MIN_INTERVAL: Duration = Duration::from_secs(1);
/// 同一个任务的 `task` 快照至多每秒发一条（状态变化除外，docs/spec/daemon.md § 8.3）。
const TASK_MIN_INTERVAL: Duration = Duration::from_secs(1);
/// 一个会话里记住多少个任务的最新快照；超出时先丢已经结束的。
const TASKS_TRACKED_MAX: usize = 1024;
const SET_SETTINGS_TIMEOUT: Duration = Duration::from_secs(3);
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(8);
pub(crate) const FTS_FLUSH_BYTES: usize = 32 * 1024;
const RESOLVED_MEMORY: usize = 2048;

// ---------------------------------------------------------------- 内部类型

enum AgentStart {
    Fresh,
    /// `allow_account_switch`：用户为这一次续接确认过，可以把对话交给 agent 现在登录的账号。
    Resume {
        from: ResumeHandle,
        allow_account_switch: bool,
    },
    Fork(ResumeHandle),
}

enum DriverCmd {
    /// `retry`：这条是**插话**（`input.interject = true`）时带上原消息；插话失败（任何错误）daemon 把它放回队列，
    /// 不算 turn 失败（daemon.md § 7.5）。开新 turn 的 `Send` 没有它，失败照旧让 turn 失败。
    ///
    /// `place`：这条消息里 agent 不原生收的附件（ADR-44）。driver 在送进 adapter 之前把它们复制进工作目录，把路径清单追加到
    /// `input.content` 末尾；复制失败时开新 turn 的消息让 turn 以 `attachment_failed` 失败，插话退回队列。
    ///
    /// `message_ids`：这次输入由哪几条用户消息组成（按顺序）。送进 adapter 之后，anycon 自己加的文字——几条消息合并后的全文、
    /// 附件的路径清单——按它记进历史（`agent_input`，daemon.md § 31）。
    Send {
        input: UserInput,
        retry: Option<Backlog>,
        place: Option<PlaceJob>,
        message_ids: Vec<String>,
    },
    Respond {
        request_id: String,
        decision: PermissionDecision,
    },
    Cancel,
    StopTask {
        task_id: String,
        reply: oneshot::Sender<anycon_agent_api::Result<()>>,
    },
    TaskOutput {
        task_id: String,
        reply: oneshot::Sender<anycon_agent_api::Result<SessionTaskOutputResult>>,
    },
    SetSettings {
        settings: SessionSettings,
        reply: oneshot::Sender<anycon_agent_api::Result<SettingsApply>>,
    },
    Shutdown {
        reply: oneshot::Sender<Option<ResumeHandle>>,
    },
}

struct Driver {
    tx: mpsc::UnboundedSender<DriverCmd>,
}

/// 一个旧进程关闭的结果。
#[derive(Debug, Clone)]
struct Closed {
    /// 关闭前报告的 resume 信息（没有、或没等到就是 `None`）。
    resume: Option<ResumeHandle>,
    /// 进程确认没了：driver 回复了关闭、或它的通道本来就已经关了，**并且**前面接着等的那个旧进程也确认没了。
    /// 关闭超时（`SHUTDOWN_TIMEOUT`）算没确认：进程可能还活着。
    exited: bool,
}

/// 一个正在关闭的旧进程；可以被多处等待，至多等 `SHUTDOWN_TIMEOUT`（接着前一个旧进程的话是两段）。
type ClosingFut = Shared<BoxFuture<'static, Closed>>;

/// 批准 `mode_change` / `plan` 之后切到的模式（审计用）。
#[derive(Debug, Clone)]
pub struct ModeSwitch {
    pub mode: String,
    /// 按当前配置和 AgentInfo 判断的风险。
    pub dangerous: bool,
}

#[derive(Debug, Clone)]
struct Backlog {
    message_id: String,
    content: String,
    ts_ms: u64,
    /// 会话内的到达顺序。插话失败退回队列时按它插回原来的位置（同一毫秒内的消息 `ts_ms` 分不出先后）。
    ord: u64,
    /// 这条消息的附件（已核对并绑定到会话，ADR-35）；合并成一个 turn 时按消息顺序拼接，插话失败退回队列时跟着消息走。
    attachments: Vec<Attached>,
}

/// 会话的工作目录，以及它所在的、agent 换不掉的边界目录（落附件时从边界起逐级用 `O_NOFOLLOW` 打开，ADR-44）。
#[derive(Debug, Clone)]
struct WorkDir {
    /// 项目目录（scratch 会话就是 `cwd` 自己）。
    boundary: PathBuf,
    /// agent 的 cwd：项目目录，worktree 会话是 `boundary` 下的 worktree 目录。
    cwd: PathBuf,
}

/// 要落到会话工作目录的附件（ADR-44）。
struct PlaceJob {
    session_id: String,
    /// 会话现在的工作目录；解析不了时是 `None`（落盘失败）。
    cwd: Option<WorkDir>,
    /// 项目会话（工作目录在用户的目录里，要确保 `info/exclude`）；scratch 会话不处理。
    project: bool,
    files: Vec<Attached>,
}

struct TurnRt {
    turn_id: u64,
    /// 输入已交给 driver。
    dispatched: bool,
    /// `starting` 超时的起点：新进程覆盖拉起耗时，复用进程从复核后的派发开始算。
    started_at: Instant,
    /// 已收到 dispatch 之后的第一个 agent 事件。
    first_event: bool,
    cancel_requested_at: Option<Instant>,
    /// 正在为这个 turn 建 / 重建 worktree（拉起 agent 之前）：`starting` 的 60 秒超时先不算，建好之后重新计时（daemon.md § 10.1）。
    preparing: bool,
    /// 复用进程前正在锁外复核目录；响应超时从实际派发开始算。
    rechecking: bool,
    /// agent 自己开始的 turn（adapter 的 `TurnStarted`，没有用户消息，daemon.md § 7.5）。
    by_agent: bool,
    /// 合并后交给 driver 开轮、尚未收到模型响应的消息。
    opening_messages: Vec<String>,
    /// adapter 明确拒收了这批开轮消息，保留到收尾时标记送达不确定。
    opening_rejected: bool,
    /// agent 自发轮与用户开轮重叠；其输出不确认尚未派发的用户消息。
    overlaps_agent_turn: bool,
    /// 已交给 driver、尚未确认读到的插话（按派发顺序）。即使 `Send` 还在命令通道里也算待确认。
    unread_interjections: Vec<String>,
    /// 这一轮开始时的分叉边界（`Adapter::fork_boundary`）：结束时变了才记分叉点（§ 7.8）。
    fork_boundary: Option<serde_json::Value>,
}

struct PendingPerm {
    req: PermissionRequest,
    expires_at: Option<Instant>,
}

struct St {
    row: SessionRow,
    driver: Option<Driver>,
    driver_gen: u64,
    holds_slot: bool,
    queued: bool,
    turn: Option<TurnRt>,
    backlog: Vec<Backlog>,
    /// 开轮失败后的积压等下一次用户发送，不被 agent 自发轮自动重试。
    backlog_paused: bool,
    /// 下一条消息的 `Backlog.ord`。
    next_ord: u64,
    /// 已经交给 driver、还没有结果的插话条数。大于 0 时后来的消息只入队、不开新 turn：
    /// 否则插话失败退回的消息会排在它后面，agent 看到的顺序和用户发的相反。
    interjecting: u32,
    /// 正常收尾时仍未返回投递结果的插话。当前 driver 拒收后仍可按顺序退回积压。
    interjection_after_turn: Option<String>,
    /// 进程拉起时项目目录的 canonical 路径（没有项目为 `None`）。复用活着的进程开新 turn 之前核对它没变。
    spawn_dir: Option<PathBuf>,
    /// 正在升格成项目（`promote` 的第二步，不持会话锁）：这段时间 `send` 返回 `busy`。
    promoting: bool,
    /// scratch 复制期间保留目录，锁守卫在成功、失败或请求取消时释放。
    scratch_copy: Arc<AsyncMutex<()>>,
    /// 保留期删除持有复制锁时为真，供并发操作给出准确的 busy 消息。
    scratch_cleaning: Arc<std::sync::atomic::AtomicBool>,
    perms: Vec<PendingPerm>,
    needs_restart: bool,
    idle_since: Option<Instant>,
    /// 进入 `ended` / `error` 的时间；保留下来的进程照常按 `idle_timeout` 回收。
    ended_since: Option<Instant>,
    idle_notified: bool,
    watched_during_idle: bool,
    /// agent 进程里还在跑的后台任务数（adapter 的 `Background`）。大于 0 时不按 `idle_timeout` 回收进程，
    /// 也不为改设置重启进程——那样会连同后台任务一起杀掉（daemon.md § 7.3）。进程摘掉时清零。
    background_tasks: u32,
    /// 后台任务数最近一次降到 0 的时刻（推迟的 `turn_finished` 通知按它兜底补发）。
    background_drained_at: Option<Instant>,
    /// turn 结束时后台任务还在跑：`turn_finished` 推迟到它们都结束之后的那个 turn 结束时再发（daemon.md § 14）。
    finish_notify_pending: bool,
    text_buf: String,
    text_buf_seq: u64,
    last_position: Option<u32>,
    deleted: bool,
    /// 进入 safe（plan）模式之前的模式，plan 批准后切回去用。
    pre_plan_mode: Option<String>,
    /// 本 turn 里 adapter 已经报告过 `agent_exited`（避免 `Exited` 处理时重复发 error）。
    saw_exit_error: bool,
    /// 用户确认了可以用 agent 现在登录的账号续接（`session.allow_account_switch`）。下一次拉起进程时用掉，不落库。
    allow_account_switch: bool,
    /// 正在关闭的旧进程；下一次拉起前要等它关完。
    closing: Option<ClosingFut>,
    /// 收尾因哪一次关闭被拦下；人恢复只确认这次关闭。
    flow_exit_unconfirmed: Option<ClosingFut>,
    pending_flow_takeover: Arc<std::sync::atomic::AtomicUsize>,
    /// 每个工具调用的 `tool_output_delta` 转发预算（64 KiB 累计）。
    delta_budgets: HashMap<String, limits::DeltaBudget>,
    /// 镜像会话最近记进历史的说明 / 工具说明（`agent_input`）的摘要，按种类；`None` = 还没记过。没有这一项 = 还没从库里读。
    /// 每次拉起 agent 都会重报一次，和记下的一样就不再记（见 [`Sessions::agent_input_repeated`]）。
    agent_input_seen: HashMap<AgentInputKind, Option<u64>>,
    /// 会话的 worktree 共享状态（`worktrees` 表那一行的内存副本和正在跑的 worktree 操作）；改行就要写透到库里。
    /// 经 [`St::wt_row`] / [`St::wt_busy`] / [`St::try_claim_wt`] / [`St::release_wt`] 访问。对象里的锁是叶子锁：
    /// 不跨 `.await` 持有，持有期间不取任何别的锁（会话锁里取它可以，反过来不行）。
    wt: Option<Arc<wt_cell::WtCell>>,
    /// 没有 worktree 的会话上正在跑的操作（`Rewinding`，也可能是 `Archiving`）。有 worktree 的会话，这个标记在 `wt` 里。
    own_busy: Option<WtBusy>,
    /// 请求创建 worktree 的设备（建好之后记审计 `worktree.create`）。
    wt_caller: Option<Caller>,
    /// 删除会话时拉起流程正在建 / 重建 worktree：建完之后按这个删除请求处置它（`run_create_worktree`）。
    deleted_with: Option<(Caller, anycon_protocol::SessionDeleteParams)>,
    /// 当前这个 agent 进程里各个后台任务的最新快照和节流状态，按 task id（docs/spec/daemon.md § 8.3）。
    /// 进程摘掉时清空：没收尾的任务补一条 `cancelled` 快照。
    tasks: HashMap<String, TaskTrack>,
    /// 下一个 [`TaskTrack::order`]。
    next_task_order: u64,
    /// 从清单派出的会话和流程运行的会话（`row.todo_id`）：这一轮 agent 的最后一段文字（docs/spec/daemon.md § 22.4）。别的会话不收集。
    last_text: crate::todo_dispatch::LastText,
    /// 已结束、但「turn 完成」被后台任务推迟了的轮次的结果：和推迟的 `turn_finished` 同一个时机交给清单（§ 22.4）。
    pending_results: Vec<crate::todo_dispatch::PendingResult>,
}

/// 一个后台任务的节流状态。
struct TaskTrack {
    /// 最近一次收到的快照（可能还没发出去）。进程退出时拿它补 `cancelled` 快照。
    snap: Event,
    /// 最近一次**发出去**的快照的状态。新快照的状态和它不同 = 状态变化，不受节流。
    emitted_status: TaskStatus,
    /// 最近一次发出的时刻。
    last_emit: Instant,
    /// `snap` 还没发出去，等后沿的定时器。
    pending: bool,
    /// 定时器的代号：状态变化 / 窗口已过而直接发出时 +1，让之前挂的定时器作废。
    timer_seq: u64,
    /// 已经挂了一个有效的后沿定时器（代号等于 `timer_seq`）。
    timer_armed: bool,
    /// 首次收到的先后，进程退出时按它补快照，输出顺序确定。
    order: u64,
}

/// 流程运行建的会话要带的东西（[`Sessions::create_for_flow`]）。
pub struct FlowLink {
    pub todo_id: String,
    pub run_id: String,
    pub seq: u64,
    pub node: String,
    /// 会话标题（锁住，不会被自动标题改掉）。
    pub title: String,
    /// 运行的 worktree 的共享对象。
    pub worktree: Arc<WtCell>,
}

/// 流程调度器看一个会话的快照（[`Sessions::flow_view`]）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FlowSessionView {
    pub status: SessionStatus,
    pub archived: bool,
    /// 会话还没有闲下来，调度器不能把它当作「这一步做完了」：见 [`Sessions::flow_view`] 里的条件。
    pub busy: bool,
    /// 除后台任务及其宽限之外，是否还有事情没做完（§ 30.10 卡住后恢复）。
    pub busy_without_background: bool,
    pub takeover_pending: bool,
    /// 有一个 turn（包括 agent 自己开的）还没结束。
    pub turn_running: bool,
    pub background_tasks: u32,
}

/// [`Sessions::retire_agent`] 的结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RetireOutcome {
    /// 进程确认没了（resume 信息有就已记下）。
    Retired,
    /// 进程已经从会话上摘掉，但等了 `SHUTDOWN_TIMEOUT` 也没确认它退出：它可能还在跑。下一次 `send` 用之前记下的 resume 信息续接。
    Unconfirmed,
    /// 什么都没做。
    Skipped(RetireSkip),
}

/// [`Sessions::retire_agent`] 没有收进程的原因。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RetireSkip {
    NoSession,
    NoProcess,
    TurnRunning,
    InterjectionInFlight,
    BackgroundTasks,
    NoResume,
    FlowChanged,
}

/// 运行里的会话上受限的操作（[`Sessions::flow_guard`]）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FlowSessionOp {
    Send,
    SetSettings,
    Restart,
    Archive,
    Delete,
    SyncBase,
    Rewind,
}

/// 会话上正在进行的 worktree 操作。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WtBusy {
    /// 拉起流程里在建 / 重建 worktree（turn 在跑，`send` 照常入队）。
    Creating,
    /// `session.sync_base`：`send` 返回 `busy`。
    Syncing,
    /// 归档 / 取消归档 / 删除时处置 worktree：`send` 返回 `busy`。
    Archiving,
    /// 项目改名期间（`workspace.rename`）：目录已经挪了、worktree 的 `.git` 指针还没 `git worktree repair`，不能让周期检查 / `send`
    /// 在这个窗口里看到半截状态：`send` 返回 `busy`，周期检查跳过。
    Renaming,
    Rewinding,
    /// daemon 自己在运行的 worktree 里做 git 操作（提交、重置）：这段时间没有 agent 的 turn 在跑，新的 turn 排队等它做完
    /// （[`Sessions::wt_begin_git`] / [`Sessions::wt_end_git`]）；`send` 照常收下。
    Committing,
}

impl St {
    /// worktree 行的拷贝（没有 worktree 的会话为 `None`）。
    fn wt_row(&self) -> Option<WorktreeRow> {
        self.wt.as_ref().map(|c| c.row())
    }

    /// 运行的 worktree 的共享对象（`run_id` 有值）；普通会话（没有 worktree，或 worktree 不属于运行）返回 `None`。
    /// 「一个 worktree 一个 turn」的队列只对它生效，所有新增的分支都用它来判断，普通会话的行为不变。
    fn run_cell(&self) -> Option<&Arc<wt_cell::WtCell>> {
        self.wt.as_ref().filter(|c| c.is_run())
    }

    /// 正在进行的 worktree 操作：有 worktree 的会话看共享对象，没有的看自己的标记。
    fn wt_busy(&self) -> Option<WtBusy> {
        match &self.wt {
            Some(c) => c.busy(),
            None => self.own_busy,
        }
    }

    /// 占用 worktree 操作标记：没人占着才成功，否则返回占着的那一个。有 worktree 的会话在共享对象上占（一次临界区）。
    fn try_claim_wt(&mut self, kind: WtBusy) -> Result<(), WtBusy> {
        match &self.wt {
            Some(c) => c.try_claim(kind),
            None => wt_cell::claim(&mut self.own_busy, kind),
        }
    }

    /// 释放自己占的标记；标记已经是别的操作（或别的会话占的）就不动。
    fn release_wt(&mut self, kind: WtBusy) -> bool {
        match &self.wt {
            Some(c) => c.release(kind),
            None => wt_cell::release(&mut self.own_busy, kind),
        }
    }

    fn new(row: SessionRow) -> St {
        St {
            row,
            driver: None,
            driver_gen: 0,
            holds_slot: false,
            queued: false,
            turn: None,
            backlog: vec![],
            backlog_paused: false,
            next_ord: 0,
            interjecting: 0,
            interjection_after_turn: None,
            spawn_dir: None,
            promoting: false,
            scratch_copy: Arc::new(AsyncMutex::new(())),
            scratch_cleaning: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            perms: vec![],
            needs_restart: false,
            idle_since: None,
            ended_since: None,
            idle_notified: false,
            watched_during_idle: false,
            background_tasks: 0,
            background_drained_at: None,
            finish_notify_pending: false,
            text_buf: String::new(),
            text_buf_seq: 0,
            last_position: None,
            deleted: false,
            pre_plan_mode: None,
            saw_exit_error: false,
            allow_account_switch: false,
            closing: None,
            flow_exit_unconfirmed: None,
            pending_flow_takeover: Default::default(),
            delta_budgets: HashMap::new(),
            agent_input_seen: HashMap::new(),
            wt: None,
            own_busy: None,
            wt_caller: None,
            deleted_with: None,
            tasks: HashMap::new(),
            next_task_order: 0,
            last_text: Default::default(),
            pending_results: Vec::new(),
        }
    }
}

pub struct Session {
    id: String,
    st: AsyncMutex<St>,
}

#[derive(Default)]
struct Sched {
    running: usize,
    queue: VecDeque<String>,
}

enum Acquire {
    Granted,
    Queued(u32),
}

impl Sched {
    fn acquire(&mut self, id: &str, max: usize) -> Acquire {
        if let Some(p) = self.queue.iter().position(|x| x == id) {
            return Acquire::Queued(p as u32 + 1);
        }
        if self.running < max && self.queue.is_empty() {
            self.running += 1;
            Acquire::Granted
        } else {
            self.queue.push_back(id.to_string());
            Acquire::Queued(self.queue.len() as u32)
        }
    }
    fn release(&mut self) {
        self.running = self.running.saturating_sub(1);
    }
    fn remove(&mut self, id: &str) -> bool {
        let before = self.queue.len();
        self.queue.retain(|x| x != id);
        before != self.queue.len()
    }
    fn position(&self, id: &str) -> Option<u32> {
        self.queue.iter().position(|x| x == id).map(|p| p as u32 + 1)
    }
}

#[derive(Default)]
struct Throttle {
    last: Option<Instant>,
    latest: Option<SessionChanged>,
    timer: bool,
}

#[derive(Default)]
struct ResolvedSet {
    order: VecDeque<String>,
    set: HashSet<String>,
}

impl ResolvedSet {
    fn insert(&mut self, id: &str) {
        if self.set.insert(id.to_string()) {
            self.order.push_back(id.to_string());
            if self.order.len() > RESOLVED_MEMORY {
                if let Some(old) = self.order.pop_front() {
                    self.set.remove(&old);
                }
            }
        }
    }
    fn contains(&self, id: &str) -> bool {
        self.set.contains(id)
    }
}

pub struct SessionDeps {
    pub store: Store,
    pub clients: Arc<Clients>,
    pub agents: Arc<Agents>,
    pub workspace: Arc<Workspace>,
    pub config: Arc<ConfigStore>,
    pub env: Arc<DaemonEnv>,
    pub notifier: Arc<Notifier>,
    pub worktrees: Arc<WorktreeMgr>,
    pub audit: Audit,
    pub blobs: Arc<Blobs>,
}

#[cfg(any(test, feature = "testing"))]
type ScratchCopyPause = (oneshot::Sender<()>, oneshot::Receiver<()>);

pub struct Sessions {
    d: SessionDeps,
    map: RwLock<HashMap<String, Arc<Session>>>,
    sched: Mutex<Sched>,
    perm_index: Mutex<HashMap<String, String>>,
    /// 正在收尾的项目（小写项目名 → 运行期间又收到的通知数）：`release_project_soon` 合并重复通知。
    releasing: Mutex<HashMap<String, u32>>,
    resolved: Mutex<ResolvedSet>,
    throttle: Mutex<HashMap<String, Throttle>>,
    /// 同一个首条消息 id 的创建串行化；不同 id 可并行。
    create_locks: Mutex<HashMap<String, Weak<AsyncMutex<()>>>>,
    native_queries: Arc<tokio::sync::Semaphore>,
    #[cfg(any(test, feature = "testing"))]
    scratch_copy_pause: Mutex<Option<ScratchCopyPause>>,
    /// 测试里让运行 worktree 的交接任务在锁会话之前多等一会儿（毫秒），好让并发的操作插进来。
    #[cfg(any(test, feature = "testing"))]
    handoff_delay_ms: std::sync::atomic::AtomicU64,
    /// 测试里覆盖 `starting` 超时（毫秒）；0 = 不覆盖，按 agent 的配置（`agents.<id>.start_timeout`）。
    start_timeout_override_ms: std::sync::atomic::AtomicU64,
    /// 推迟的 `turn_finished` 兜底补发前等多久（毫秒）；默认 [`FINISH_NOTIFY_GRACE`]，测试里可以缩短。
    finish_notify_grace_ms: std::sync::atomic::AtomicU64,
    /// 周期复核每隔多少次扫描做一次（默认 [`PROJECT_RECHECK_EVERY`]；测试里可以调大来「关掉」它）。
    recheck_every: std::sync::atomic::AtomicU32,
    /// 每个会话上次查 PR 的时刻（`worktree.auto_archive_on_pr_close` 每轮挑最久没查的 20 个）。
    pr_checked: Mutex<HashMap<String, Instant>>,
    /// 已经有一轮「PR 合并 / 关闭后自动归档」在后台跑（同一时刻只有一轮）。
    pr_round_running: Arc<std::sync::atomic::AtomicBool>,
    /// 已经有一轮每小时的 `cleanup` 在后台跑。
    cleanup_running: Arc<std::sync::atomic::AtomicBool>,
    /// 周期目录复核独立运行，不阻塞清扫循环；同一时刻最多一轮。
    recheck_running: Arc<std::sync::atomic::AtomicBool>,
    /// 每扫描这么多次起一轮 PR 自动归档（默认 [`PR_ROUND_EVERY`]；测试里可以调小）。
    pr_round_every: std::sync::atomic::AtomicU32,
    /// 每个会话当前 agent 进程的 `(driver 代号, pid)`（adapter 报告得出的才有；进程退出时清掉）。
    /// 预览按它判断监听端口是不是会话起的（docs/spec/daemon.md § 19.3），见 [`Sessions::preview_targets`]。
    agent_pids: Mutex<HashMap<String, (u64, u32)>>,
    /// 落到工作目录的附件（ADR-44）：复制、清单、删除。
    workfiles: WorkFiles,
    /// 从清单派出的会话的状态变化和每轮结果，交给清单的后台任务（`todo_dispatch.rs`）：会话锁里只入队，不碰清单的锁。
    todo_signal: Arc<crate::todo_dispatch::TodoSignal>,
    /// 流程运行的会话发给流程调度器的信号：状态变化、后台任务、归档、删除、名额空出来。会话锁里只往这里放，不等调度器。
    flow_signal: Arc<crate::flows::signal::FlowSignal>,
    /// 按 worktree id 索引的共享状态对象（弱引用）：指向同一个 worktree 行的会话拿到同一个对象。
    wt_cells: wt_cell::WtCells,
    twin_ctx: std::sync::RwLock<std::sync::Weak<crate::daemon::Ctx>>,
}

/// 已校验并绑定附件的输入，等待记录、排队或派发。
struct IncomingMessage {
    message_id: String,
    content: String,
    attached: Vec<Attached>,
}

/// 锁外复核的内存快照：拿回会话锁后，只有这些条件没变才应用结果。
#[derive(PartialEq, Eq)]
struct RunningSnapshot {
    project: Option<String>,
    recorded: Option<String>,
    spawn_dir: Option<PathBuf>,
    gen: u64,
    turn_id: Option<u64>,
    driver: bool,
    busy: bool,
    wt: Option<WorktreeRow>,
}

impl RunningSnapshot {
    fn of(st: &St) -> Self {
        Self {
            project: st.row.project.clone(),
            recorded: st.row.project_loc.clone(),
            spawn_dir: st.spawn_dir.clone(),
            gen: st.driver_gen,
            turn_id: st.turn.as_ref().map(|turn| turn.turn_id),
            driver: st.driver.is_some(),
            busy: st.deleted || st.wt_busy().is_some(),
            wt: st.wt_row(),
        }
    }
}

#[derive(Default)]
struct RunningCheck {
    /// 这次请求实际走过锁外复核；能力变化不能把未复核的排队消息变成插话。
    rechecked: bool,
    project_error: Option<RpcError>,
    worktree: Option<crate::worktree::WtCheck>,
}

/// 「同一时刻只有一个」的标记：拿到它的人跑，drop 时放回去（任务 panic 也会放）。
struct RunFlag(Arc<std::sync::atomic::AtomicBool>);

/// 清理完成或任务退出时一起释放忙标记和复制锁。
struct ScratchCleanup {
    copy: Option<tokio::sync::OwnedMutexGuard<()>>,
    cleaning: Arc<std::sync::atomic::AtomicBool>,
}

impl Drop for ScratchCleanup {
    fn drop(&mut self) {
        drop(self.copy.take());
        self.cleaning.store(false, std::sync::atomic::Ordering::SeqCst);
    }
}

impl RunFlag {
    fn try_take(flag: &Arc<std::sync::atomic::AtomicBool>) -> Option<RunFlag> {
        flag.compare_exchange(false, true, std::sync::atomic::Ordering::SeqCst, std::sync::atomic::Ordering::SeqCst)
            .ok()
            .map(|_| RunFlag(flag.clone()))
    }
}

impl Drop for RunFlag {
    fn drop(&mut self) {
        self.0.store(false, std::sync::atomic::Ordering::SeqCst);
    }
}

/// 把积压消息合并成一条用户输入（protocol.md § 7.3）：单条原样；多条按顺序拼接，带时间戳和分隔线。
pub fn merge_messages(msgs: &[(String, u64)]) -> String {
    if msgs.len() == 1 {
        return msgs[0].0.clone();
    }
    msgs.iter().map(|(c, ts)| format!("[{} UTC] {}", fmt_utc(*ts), c)).collect::<Vec<_>>().join("\n---\n")
}

fn reject_option_id(req: &PermissionRequest) -> Option<String> {
    req.options
        .iter()
        .find(|o| o.kind == PermissionOptionKind::RejectOnce)
        .or_else(|| req.options.iter().find(|o| o.kind == PermissionOptionKind::RejectAlways))
        .map(|o| o.id.clone())
}

impl Sessions {
    // ============================================================ 构造与恢复

    pub async fn new(d: SessionDeps) -> Arc<Self> {
        let this = Arc::new(Sessions {
            d,
            map: RwLock::new(HashMap::new()),
            sched: Mutex::new(Sched::default()),
            perm_index: Mutex::new(HashMap::new()),
            releasing: Mutex::new(HashMap::new()),
            resolved: Mutex::new(ResolvedSet::default()),
            throttle: Mutex::new(HashMap::new()),
            create_locks: Mutex::new(HashMap::new()),
            native_queries: Arc::new(tokio::sync::Semaphore::new(native::QUERY_CONCURRENCY)),
            #[cfg(any(test, feature = "testing"))]
            scratch_copy_pause: Mutex::new(None),
            #[cfg(any(test, feature = "testing"))]
            handoff_delay_ms: std::sync::atomic::AtomicU64::new(0),
            start_timeout_override_ms: std::sync::atomic::AtomicU64::new(0),
            finish_notify_grace_ms: std::sync::atomic::AtomicU64::new(FINISH_NOTIFY_GRACE.as_millis() as u64),
            recheck_every: std::sync::atomic::AtomicU32::new(PROJECT_RECHECK_EVERY),
            pr_checked: Mutex::new(HashMap::new()),
            pr_round_running: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            cleanup_running: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            recheck_running: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            pr_round_every: std::sync::atomic::AtomicU32::new(PR_ROUND_EVERY),
            agent_pids: Mutex::new(HashMap::new()),
            workfiles: WorkFiles::new(),
            twin_ctx: Default::default(),
            todo_signal: Default::default(),
            flow_signal: Default::default(),
            wt_cells: Default::default(),
        });
        this.load().await;
        this
    }

    async fn load(self: &Arc<Self>) {
        let rows = match self.d.store.load_sessions().await {
            Ok(r) => r,
            Err(e) => {
                tracing::error!(error = %e, "failed to load sessions");
                return;
            }
        };
        warn_err("close open turns", self.d.store.turns_close_open(now_ms()).await);
        for mut row in rows {
            let max_seq = match self.d.store.max_seq(&row.id).await {
                Ok(n) => n,
                Err(e) => {
                    tracing::warn!(session = %row.id, error = %e, "cannot read the last event seq");
                    0
                }
            };
            row.last_seq = row.last_seq.max(max_seq);
            // 以前（NFC 规范化）存下的项目名和盘上那一项的写法不同（NFD 的文件夹）：改成盘上的写法，
            // 这样客户端按 `workspace.list` 给的名字过滤会话能对上
            if let Some(p) = row.project.clone() {
                let on_disk = self.d.workspace.canonical_project_name(&p);
                if on_disk != p && self.d.workspace.same_project_name(&on_disk, &p) {
                    row.project = Some(on_disk);
                    warn_err("normalize the project name", self.d.store.upsert_session(&row).await);
                }
            }
            let was_active = matches!(
                row.status,
                SessionStatus::Queued
                    | SessionStatus::Starting
                    | SessionStatus::Running
                    | SessionStatus::WaitingPermission
            );
            let id = row.id.clone();
            let wt = match &row.worktree_id {
                Some(wid) => self.d.store.get_worktree(wid).await.unwrap_or_else(|e| {
                    tracing::warn!(session = %row.id, error = %e, "cannot load the worktree record of a session");
                    None
                }),
                None => None,
            };
            let mut wt = wt;
            // 旧记录（规范化 base 之前创建的短名字）：能规范的就规范；规范不了的读的时候按 `base_spec` 解释
            if let (Some(w), Some(project)) = (wt.as_mut(), row.project.as_deref()) {
                if w.state != WorktreeState::Failed && self.d.worktrees.available() {
                    if let Ok(dir) = self.d.workspace.project_path(project) {
                        if let Some(base) = self.d.worktrees.normalized_base_of(&dir, w).await {
                            w.base_display = crate::worktree::display_base(&base);
                            w.base = base;
                            warn_err("normalize the base of a worktree record", self.d.store.upsert_worktree(w).await);
                        }
                    }
                }
            }
            let mut st = St::new(row);
            st.wt = wt.map(|w| self.wt_cells.get_or_insert(w));
            if self.mark_pending_deliveries_uncertain(&mut st).await {
                self.persist(&st).await;
            }
            if was_active {
                // 孤儿会话：把没有答复的权限请求在历史里收尾，状态改为 interrupted
                for rid in self.d.store.unresolved_permissions(&id).await.unwrap_or_default() {
                    self.emit(
                        &mut st,
                        Event::PermissionResolved {
                            request_id: rid,
                            option_id: None,
                            by_device: "daemon".into(),
                            answers: None,
                            message: None,
                        },
                    )
                    .await;
                }
                self.set_status(&mut st, SessionStatus::Interrupted, None).await;
            }
            // 注意：重启后不给已经 idle 的会话设 `idle_since`——否则 `session_idle_after` 之后会对所有会话（含已归档）批量发通知
            self.map.write().unwrap().insert(id.clone(), Arc::new(Session { id, st: AsyncMutex::new(st) }));
        }
    }

    /// 已交给 driver、还没有结果的插话条数（测试用：等上一条插话的结果落地再发下一条，否则后一条会因为
    /// 「有插话没结果时只入队」进队列，而不是插话）。会话不存在返回 0。
    #[doc(hidden)]
    pub async fn in_flight_interjections(&self, id: &str) -> u32 {
        match self.get(id) {
            Ok(sess) => sess.st.lock().await.interjecting,
            Err(_) => 0,
        }
    }

    fn get(&self, id: &str) -> RpcResult<Arc<Session>> {
        self.map
            .read()
            .unwrap()
            .get(id)
            .cloned()
            .ok_or_else(|| err(ErrorCode::NotFound, format!("session {id} not found")))
    }

    pub(crate) fn store(&self) -> &Store {
        &self.d.store
    }

    pub(crate) fn clients(&self) -> &Arc<Clients> {
        &self.d.clients
    }

    /// 会话现在的状态；会话不存在（已删除）返回 `None`。算清单项的 `activity` 用（在清单锁里调，只取会话锁一小会儿）。
    pub(crate) async fn status_of(&self, id: &str) -> Option<(SessionStatus, u32)> {
        let sess = self.get(id).ok()?;
        let st = sess.st.lock().await;
        (!st.deleted).then_some((st.row.status, st.background_tasks))
    }

    /// 流程用的时钟（和调度器、`resume_at_ms` 同一个，测试能拨）。
    pub(crate) fn flow_now_ms(&self) -> u64 {
        let c = self.twin_ctx.read().unwrap().upgrade();
        c.map_or_else(crate::util::now_ms, |c| c.judge.clock().now())
    }

    pub(crate) fn bind_twin(&self, c: &Arc<crate::daemon::Ctx>) {
        *self.twin_ctx.write().unwrap() = Arc::downgrade(c);
        self.todo_signal.bind_twin(c);
    }

    pub(crate) fn todo_signal(&self) -> &Arc<crate::todo_dispatch::TodoSignal> {
        &self.todo_signal
    }

    pub fn flow_signal(&self) -> &Arc<crate::flows::signal::FlowSignal> {
        &self.flow_signal
    }

    /// 这个会话属于某次流程运行：通知调度器重新看一眼（不等、不取别的锁）。
    fn wake_run(&self, st: &St) {
        if let Some(f) = &st.row.flow_run {
            self.flow_signal.wake(&f.run_id);
        }
    }

    /// 会话从哪一项派出（删除会话时要通知那一项重新算）。
    async fn todo_of(&self, id: &str) -> Option<String> {
        let sess = self.get(id).ok()?;
        let st = sess.st.lock().await;
        st.row.todo_id.clone()
    }

    /// 后台任务：把从清单派出的会话的每轮结果记进「经过」、某一项的 `activity` 变了就发 `todo.changed`（docs/spec/daemon.md § 22）。
    pub fn spawn_todo_worker(self: &Arc<Self>) -> tokio::task::JoinHandle<()> {
        tokio::spawn(crate::todo_dispatch::run_worker(Arc::downgrade(self), self.todo_signal.clone()))
    }

    fn all(&self) -> Vec<Arc<Session>> {
        self.map.read().unwrap().values().cloned().collect()
    }

    // ============================================================ 事件与状态

    /// 分配 seq、落库、广播给 watcher。调用方持有会话锁。
    async fn emit(&self, st: &mut St, mut ev: Event) -> SessionEvent {
        // 工具的输入输出可能很大：存储和发送都限制在 64 KiB 内（前 48 KiB + 后 16 KiB）
        limits::limit_event(&mut ev);
        let turn_id = match &ev {
            Event::UserMessage { .. }
            | Event::Status { .. }
            | Event::SettingsChanged { .. }
            | Event::TitleChanged { .. } => None,
            _ => st.turn.as_ref().map(|t| t.turn_id),
        };
        let se = SessionEvent {
            session_id: st.row.id.clone(),
            seq: st.row.last_seq + 1,
            ts_ms: now_ms(),
            turn_id,
            event: ev,
        };
        if let Err(e) = self.d.store.append_event(&se).await {
            tracing::error!(session = %st.row.id, seq = se.seq, error = %e, "failed to persist event");
        }
        self.publish_event(st, &se);
        se
    }

    fn publish_event(&self, st: &mut St, se: &SessionEvent) {
        st.row.last_seq = se.seq;
        if counts_as_activity(&se.event) {
            st.row.updated_ms = se.ts_ms;
        }
        self.d.clients.to_watchers(&st.row.id, methods::SESSION_EVENT, se);
    }

    async fn mark_delivery_uncertain(&self, st: &mut St, message_id: String, turn_id: Option<u64>) -> bool {
        let se = SessionEvent {
            session_id: st.row.id.clone(),
            seq: st.row.last_seq + 1,
            ts_ms: now_ms(),
            turn_id,
            event: Event::MessageDelivery { message_id: message_id.clone(), state: MessageDeliveryState::Uncertain },
        };
        match self.d.store.record_uncertain_delivery(&se, &message_id).await {
            Ok(true) => {
                self.publish_event(st, &se);
                true
            }
            Ok(false) => false,
            Err(e) => {
                tracing::error!(session = %st.row.id, error = %e, "failed to record uncertain delivery");
                false
            }
        }
    }

    /// 关闭或恢复节点时，内存里的命令和队列不能接续。只收尾尚未确认的持久记录。
    async fn mark_pending_deliveries_uncertain(&self, st: &mut St) -> bool {
        let before = st.row.last_seq;
        match self.d.store.pending_message_deliveries(&st.row.id).await {
            Ok(pending) => {
                for id in pending {
                    self.mark_delivery_uncertain(st, id, None).await;
                }
            }
            Err(e) => tracing::error!(session = %st.row.id, error = %e, "failed to load pending message deliveries"),
        }
        st.row.last_seq != before
    }

    async fn discard_backlog(&self, st: &mut St) {
        for msg in std::mem::take(&mut st.backlog) {
            self.mark_delivery_uncertain(st, msg.message_id, None).await;
        }
    }

    async fn persist(&self, st: &St) {
        if let Err(e) = self.d.store.upsert_session(&st.row).await {
            tracing::error!(session = %st.row.id, error = %e, "failed to persist session row");
        }
    }

    fn changed_payload(&self, st: &St) -> SessionChanged {
        SessionChanged {
            session_id: st.row.id.clone(),
            title: st.row.title.clone(),
            status: st.row.status,
            archived: st.row.archived,
            follow_up: st.row.follow_up,
            follow_up_fired: false,
            read_seq: st.row.read_seq,
            pending_permissions: st.perms.len() as u32,
            background_tasks: st.background_tasks,
            updated_at_ms: st.row.updated_ms,
            last_seq: st.row.last_seq,
            deleted: false,
            worktree: st.wt.as_ref().map(|c| c.read(session_worktree)),
        }
    }

    /// `session.changed`：发给所有在线客户端，每会话至多 1 次 / 秒（前沿立即发，窗口内的变化合并成后沿一次）。
    fn push_changed(self: &Arc<Self>, c: SessionChanged, immediate: bool) {
        let send_now = {
            let mut t = self.throttle.lock().unwrap();
            let e = t.entry(c.session_id.clone()).or_default();
            let due = e.last.map(|l| CHANGED_MIN_INTERVAL.saturating_sub(l.elapsed())).unwrap_or(Duration::ZERO);
            if immediate || due.is_zero() {
                e.last = Some(Instant::now());
                e.latest = None;
                true
            } else {
                e.latest = Some(c.clone());
                if !e.timer {
                    e.timer = true;
                    let this = self.clone();
                    let sid = c.session_id.clone();
                    tokio::spawn(async move {
                        tokio::time::sleep(due).await;
                        let latest = {
                            let mut t = this.throttle.lock().unwrap();
                            t.get_mut(&sid).and_then(|e| {
                                e.timer = false;
                                e.last = Some(Instant::now());
                                e.latest.take()
                            })
                        };
                        if let Some(l) = latest {
                            this.d.clients.broadcast(methods::SESSION_CHANGED, l);
                        }
                    });
                }
                false
            }
        };
        if send_now {
            self.d.clients.broadcast(methods::SESSION_CHANGED, c);
        }
    }

    fn notify_changed(self: &Arc<Self>, st: &St) {
        self.push_changed(self.changed_payload(st), false);
    }

    async fn set_status(self: &Arc<Self>, st: &mut St, new: SessionStatus, position: Option<u32>) {
        if st.row.status == new && st.last_position == position {
            return;
        }
        let was_idle = st.row.status == SessionStatus::Idle;
        let status_changed = st.row.status != new;
        let old_status = st.row.status;
        st.row.status = new;
        st.last_position = position;
        // 只有 turn 已经交给 agent 之后积压的消息才算「待发送」；还没 dispatch 的会并入当前 turn
        let dispatched = st.turn.as_ref().is_some_and(|t| t.dispatched);
        let queued_messages = if dispatched && !st.backlog.is_empty() { Some(st.backlog.len() as u32) } else { None };
        self.emit(st, Event::Status { state: new, position, queued_messages }).await;
        if new == SessionStatus::Idle && !was_idle {
            st.idle_since = Some(Instant::now());
            st.idle_notified = false;
            // 一直在看这个会话的客户端也算「看过」（spec § 14）
            st.watched_during_idle = self.d.clients.has_watchers(&st.row.id);
        }
        if new != SessionStatus::Idle {
            st.idle_since = None;
        }
        if matches!(new, SessionStatus::Ended | SessionStatus::Error) {
            st.ended_since.get_or_insert_with(Instant::now);
        } else {
            st.ended_since = None;
        }
        self.persist(st).await;
        self.notify_changed(st);
        // 从清单派出的会话：状态变了，让清单重新算这一项该是什么状态（§ 22.3）
        // （只在状态真的变了时：排队位置变了不算）
        if let (true, Some(todo_id)) = (status_changed, &st.row.todo_id) {
            self.todo_signal.status_changed(todo_id, &st.row.id);
        }
        if status_changed {
            // 流程运行的会话：状态变了就让调度器重新看；任何会话离开占名额的状态，等名额的运行也要醒一下
            self.wake_run(st);
            if occupies_slot(old_status) && !occupies_slot(new) {
                self.flow_signal.capacity_changed();
            }
        }
    }

    /// 把推迟的各轮结果交给清单（和推迟的 `turn_finished` 同一个时机，§ 22.4）。
    fn release_pending_results(&self, st: &mut St) {
        if st.pending_results.is_empty() {
            return;
        }
        let Some(todo_id) = st.row.todo_id.clone() else {
            st.pending_results.clear();
            return;
        };
        for r in std::mem::take(&mut st.pending_results) {
            self.todo_signal.push_result(&todo_id, &st.row.id, r);
        }
    }

    async fn flush_text(&self, st: &mut St) {
        if st.text_buf.is_empty() {
            return;
        }
        let text = std::mem::take(&mut st.text_buf);
        warn_err(
            "index assistant text",
            self.d.store.index_text(&st.row.id, st.text_buf_seq, "assistant", now_ms(), &text).await,
        );
    }

    // ============================================================ 创建

    pub async fn create(self: &Arc<Self>, caller: &Caller, p: SessionCreateParams) -> RpcResult<SessionSummary> {
        let rules = self.manual_rules(&p).await?;
        self.create_for_todo(caller, p, None, rules).await
    }

    pub async fn fork_session(self: &Arc<Self>, caller: &Caller, p: SessionForkParams) -> RpcResult<SessionSummary> {
        let create = SessionCreateParams {
            project: None,
            agent: String::new(),
            prompt: p.prompt,
            message_id: p.message_id,
            settings: p.settings.unwrap_or_default(),
            attachments: p.attachments,
            workspace: p.workspace,
            // 分叉不继承源会话的来源：它是用户另开的一支，历史引用在 `forked_from`
            origin_session: None,
        };
        self.create_session(caller, create, None, None, Some((p.session_id, p.clear, p.at_turn)), None).await
    }

    #[cfg(any(test, feature = "testing"))]
    pub fn pause_next_scratch_copy(&self) -> (oneshot::Receiver<()>, oneshot::Sender<()>) {
        let (reached, waiting) = oneshot::channel();
        let (resume, pause) = oneshot::channel();
        *self.scratch_copy_pause.lock().unwrap() = Some((reached, pause));
        (waiting, resume)
    }

    /// 手动开的会话要不要注入规则（§ 23.5）：节点配置 `rules.inject_manual_sessions = true`、agent 收得到 `system_prompt_append`、
    /// 而且有生效的规则。agent 不存在这类错误留给 `create_for_todo` 报。
    async fn manual_rules(&self, p: &SessionCreateParams) -> RpcResult<Option<crate::rules::Injection>> {
        if !self.d.config.get().rules.inject_manual_sessions {
            return Ok(None);
        }
        if !self.d.agents.info(&p.agent).is_some_and(|i| i.capabilities.system_prompt) {
            return Ok(None);
        }
        let project =
            p.project.as_deref().filter(|n| !n.is_empty()).map(|n| self.d.workspace.canonical_project_name(n));
        crate::rules::injection_for(&self.d.store, &self.d.workspace, project.as_deref())
            .await
            .map_err(|e| err(ErrorCode::Internal, format!("cannot read the rules: {e}")))
    }

    /// [`Sessions::create`]；`todo_id` 是 `todo.dispatch` 要关联的清单项（只在创建时写进会话行，之后不变）。
    /// `rules` 是要注入的规则（§ 23.5）：放在 `settings.system_prompt_append` 的最前面，调用方自己给的接在后面空一行；
    /// agent 收不到 `system_prompt_append` 时忽略。会话真的建出来（不是按 `message_id` 返回已有的那个）之后记下规则的 `last_injected_ms`。
    pub(crate) async fn create_for_todo(
        self: &Arc<Self>,
        caller: &Caller,
        p: SessionCreateParams,
        todo_id: Option<String>,
        rules: Option<crate::rules::Injection>,
    ) -> RpcResult<SessionSummary> {
        self.create_session(caller, p, todo_id, rules, None, None).await
    }

    /// 流程运行建的会话（docs/spec/daemon.md § 30）：不新建 worktree，直接在运行的 worktree 里工作（`link.worktree`），
    /// 会话行记下它属于哪次运行的哪一步（只在创建时写，之后不变），清单项 id 照 `todo.dispatch` 一样记在 `todo_id` 上。
    /// 标题由流程给定并锁住，不会被自动标题改掉。`p.workspace` 必须为空（运行的 worktree 由 [`crate::flows::worktree`] 管，
    /// 这里不规划新的），`p.project` 必须是运行的项目。`rules` 的含义同 [`Sessions::create_for_todo`]。
    pub async fn create_for_flow(
        self: &Arc<Self>,
        caller: &Caller,
        p: SessionCreateParams,
        link: FlowLink,
        rules: Option<crate::rules::Injection>,
    ) -> RpcResult<SessionSummary> {
        if p.workspace.is_some() {
            return Err(err(ErrorCode::Invalid, "a flow session works in the run's worktree; workspace must be empty"));
        }
        // 会话必须在运行自己的 worktree 里、在它的项目里
        let (wt_project, wt_run) = link.worktree.read(|w| (w.project.clone(), w.run_id.clone()));
        if wt_run.as_deref() != Some(link.run_id.as_str()) {
            return Err(err(ErrorCode::Invalid, "the worktree does not belong to this run"));
        }
        let same_project = p
            .project
            .as_deref()
            .filter(|n| !n.is_empty())
            .is_some_and(|n| self.d.workspace.same_project_name(n, &wt_project));
        if !same_project {
            return Err(err(ErrorCode::Invalid, "a flow session must be in the project of the run's worktree"));
        }
        // 只接入还在进行的运行、没删掉的 worktree：运行结束、worktree 被删之后，最后一个会话被删时会连记录一起删掉
        // （`delete_with`），这时再接进来的会话会指着一条没了的记录
        if link.worktree.read(|w| w.state == WorktreeState::Removed) {
            return Err(err(ErrorCode::Invalid, "the run's worktree was removed"));
        }
        let unfinished = self
            .d
            .store
            .flow_run_base(&link.run_id)
            .await
            .map_err(|e| err(ErrorCode::Internal, e.to_string()))?
            .is_some_and(|r| crate::flows::run_store::run_unfinished(r.status));
        if !unfinished {
            return Err(err(ErrorCode::Invalid, "the run has finished"));
        }
        let todo_id = link.todo_id.clone();
        self.create_session(caller, p, Some(todo_id), rules, None, Some(link)).await
    }

    async fn create_session(
        self: &Arc<Self>,
        caller: &Caller,
        mut p: SessionCreateParams,
        todo_id: Option<String>,
        rules: Option<crate::rules::Injection>,
        fork_source: Option<(String, Vec<ClearableSetting>, Option<u64>)>,
        flow: Option<FlowLink>,
    ) -> RpcResult<SessionSummary> {
        let agents = &self.d.agents;
        let create_info = if fork_source.is_none() {
            let info = agents
                .info(&p.agent)
                .ok_or_else(|| err(ErrorCode::AgentUnavailable, format!("unknown agent {}", p.agent)))?;
            if info.status != AgentStatus::Ready {
                return Err(unavailable(&info.status, &p.agent));
            }
            Some(info)
        } else {
            None
        };
        p.prompt = p.prompt.filter(|x| !x.is_empty());
        // 第一条消息：有文字、或者只有附件（ADR-35）
        let has_message = p.prompt.is_some() || !p.attachments.is_empty();
        if has_message && p.message_id.as_deref().is_none_or(str::is_empty) {
            return Err(err(ErrorCode::Invalid, "message_id is required when prompt or attachments are given"));
        }
        if p.prompt.as_ref().is_some_and(|t| t.len() > limits::SEND_CONTENT_MAX) {
            return Err(err(ErrorCode::Invalid, "the prompt is too large (at most 1 MiB)"));
        }
        // 带第一条消息的创建按 message_id 幂等：客户端没收到响应重试时，返回第一次创建的会话，不再开第二个
        let _create_guard = if let (true, Some(mid)) = (has_message, p.message_id.as_deref()) {
            let gate = {
                let mut locks = self.create_locks.lock().unwrap();
                locks.retain(|_, lock| lock.strong_count() > 0);
                if let Some(gate) = locks.get(mid).and_then(Weak::upgrade) {
                    gate
                } else {
                    let gate = Arc::new(AsyncMutex::new(()));
                    locks.insert(mid.to_owned(), Arc::downgrade(&gate));
                    gate
                }
            };
            Some(gate.lock_owned().await)
        } else {
            None
        };
        if let (true, Some(mid)) = (has_message, p.message_id.as_deref()) {
            let found = self
                .d
                .store
                .find_session_by_message(mid)
                .await
                .map_err(|e| err(ErrorCode::Internal, format!("cannot check message_id: {e}")))?;
            if let Some(sid) = found {
                if let Ok(existing) = self.get(&sid) {
                    let st = existing.st.lock().await;
                    if !st.deleted {
                        // 同一个 message_id 配不同的内容不是重试，是客户端的 bug：别悄悄返回第一个会话
                        let same_project = st.row.project.as_deref()
                            == p.project
                                .as_deref()
                                .filter(|n| !n.is_empty())
                                .map(|n| self.d.workspace.canonical_project_name(n))
                                .as_deref();
                        let first = self
                            .d
                            .store
                            .user_message_first(&st.row.id, mid)
                            .await
                            .map_err(|e| err(ErrorCode::Internal, format!("cannot check message_id: {e}")))?;
                        let given_blobs: Vec<&str> = p.attachments.iter().map(|a| a.blob_id.as_str()).collect();
                        let same_message = first.as_ref().is_some_and(|(content, blob_ids)| {
                            content == p.prompt.as_deref().unwrap_or("")
                                && blob_ids.iter().map(String::as_str).eq(given_blobs.iter().copied())
                        });
                        let same_origin = match &st.row.forked_from {
                            Some(source) => match &fork_source {
                                // 从某一轮分叉的重试要指向同一个分叉点
                                Some((id, _, Some(turn))) if *id == source.session_id => self
                                    .d
                                    .store
                                    .fork_point(id, *turn)
                                    .await
                                    .map_err(|e| err(ErrorCode::Internal, format!("cannot check message_id: {e}")))?
                                    .is_some_and(|(seq, _)| seq == source.seq),
                                Some((id, _, None)) => *id == source.session_id,
                                _ => false,
                            },
                            None => {
                                fork_source.is_none()
                                    && st.row.imported_from.is_none()
                                    && st.row.agent == p.agent
                                    && same_project
                            }
                        };
                        if !same_origin || !same_message {
                            return Err(err(
                                ErrorCode::Invalid,
                                format!("message_id {mid} was already used for a different session creation"),
                            ));
                        }
                        return Ok(self.summary(&st));
                    }
                }
            }
        }
        // 运行的 worktree 的库里那一行还在（被删了就不挂）
        if let Some(link) = &flow {
            self.check_wt_row_exists(&link.worktree).await?;
        }
        let (mut fork, clear) = match fork_source {
            Some((id, clear, at_turn)) => {
                let fork = self.fork_snapshot(&id, p.workspace.as_ref(), at_turn).await?;
                p.agent.clone_from(&fork.agent);
                p.project.clone_from(&fork.project);
                if p.workspace.is_none() && fork.worktree.is_some() {
                    p.workspace = Some(SessionWorkspace::Worktree { base: None, branch: None });
                }
                (Some(fork), clear)
            }
            None => (None, Vec::new()),
        };
        let info = create_info
            .or_else(|| agents.info(&p.agent))
            .ok_or_else(|| err(ErrorCode::AgentUnavailable, format!("unknown agent {}", p.agent)))?;
        if fork.is_some() && !info.capabilities.fork {
            return Err(err(ErrorCode::Unsupported, format!("agent {} does not support session.fork", p.agent)));
        }
        if info.status != AgentStatus::Ready {
            return Err(unavailable(&info.status, &p.agent));
        }
        let mut settings = match &fork {
            Some(fork) => {
                let (mut settings, _) = Agents::merge_settings(&info, &fork.settings, &p.settings, &clear);
                agents.refill_cleared(&p.agent, &info, &mut settings, &clear);
                settings
            }
            None => agents.apply_defaults(&p.agent, &info, p.settings),
        };
        let rules = rules.filter(|_| info.capabilities.system_prompt);
        if let Some(inj) = &rules {
            settings.system_prompt_append =
                Some(crate::rules::prepend_to_append(&inj.text, settings.system_prompt_append.as_deref()));
        }
        // 合起来的长度同样受 16 KiB 的限制（超了 → `invalid_settings`）
        agents.validate_settings(&p.agent, &info, &settings)?;

        let id = new_session_id();
        // 先校验附件；只有所有 blob 仍可绑定时才提交会话和 worktree 预留。
        let blobs = self.d.blobs.resolve(&id, &p.attachments).await?;
        // 项目：解析（missing / 被换成符号链接 / 规则不允许 → not_found）并记下它现在指向哪里
        let (project, project_loc) = match &p.project {
            Some(name) if !name.is_empty() => {
                let (dir, loc) = self.d.workspace.resolve_project(name).await?;
                if let Some(fork) = &fork {
                    self.check_recorded_cwd(name, fork.project_loc.as_deref(), dir, loc.clone())?;
                }
                (Some(self.d.workspace.canonical_project_name(name)), Some(loc))
            }
            _ => {
                if matches!(p.workspace, Some(SessionWorkspace::Worktree { .. })) {
                    return Err(err(ErrorCode::Invalid, "scratch sessions cannot use a worktree"));
                }
                if let Some(fork) = &fork {
                    self.copy_fork_scratch(&fork.source.session_id, fork.watermark, &id).await?;
                } else {
                    self.d.workspace.new_scratch(&id).await?;
                }
                (None, None)
            }
        };
        // 每会话 worktree（ADR-34）：同步校验和名字分配在返回之前做；git worktree add 等在拉起流程里（finish_begin）
        let wt_plan = match &p.workspace {
            None | Some(SessionWorkspace::Local) => None,
            Some(SessionWorkspace::Worktree { base, branch }) => {
                let Some(name) = project.as_deref() else {
                    return Err(err(ErrorCode::Invalid, "scratch sessions cannot use a worktree"));
                };
                let project_dir = self.d.workspace.project_path(name)?;
                let plan = Box::pin(self.d.worktrees.plan(crate::worktree::PlanInput {
                    owner: crate::worktree::WtOwner::Session(&id),
                    project: name,
                    project_loc: project_loc.clone(),
                    project_dir: &project_dir,
                    base: base.as_deref(),
                    inherited: fork.as_mut().and_then(|source| source.worktree.take()),
                    branch: branch.as_deref(),
                    // 清单派发的会话：分支名不从第一条消息（标题和正文）里取，用清单项 id 的前 8 位，免得标题的字词进审计和日志
                    prompt: if todo_id.is_some() { None } else { p.prompt.as_deref() },
                    slug: todo_id.as_deref().map(|t| format!("todo-{}", t.chars().take(8).collect::<String>())),
                }))
                .await?;
                Some(plan)
            }
        };
        // 来源会话只在本节点有它时记下，否则丢掉这个字段、照常创建（和 `todo.add` 一样，§ 21.2）
        let origin_session = match p.origin_session.take() {
            Some(s)
                if self
                    .d
                    .store
                    .session_exists(&s)
                    .await
                    .map_err(|e| err(ErrorCode::Internal, format!("cannot check origin_session: {e}")))? =>
            {
                Some(s)
            }
            _ => None,
        };
        let now = now_ms();
        let row = SessionRow {
            id: id.clone(),
            project,
            project_loc,
            agent: p.agent.clone(),
            title: match (&flow, &fork) {
                (Some(link), _) => link.title.clone(),
                (None, Some(f)) => f.title.clone(),
                (None, None) => String::new(),
            },
            title_locked: fork.is_some() || flow.is_some(),
            status: SessionStatus::Idle,
            archived: false,
            follow_up: false,
            read_seq: 0,
            settings: settings.clone(),
            agent_session_id: None,
            launch_args: serde_json::Value::Null,
            created_ms: now,
            updated_ms: now,
            last_seq: 0,
            next_turn_id: 1,
            usage: UsageTotals::default(),
            preview: None,
            worktree_id: wt_plan
                .as_ref()
                .map(|(w, _)| w.id.clone())
                .or_else(|| flow.as_ref().map(|l| l.worktree.id().to_string())),
            todo_id,
            forked_from: fork.as_ref().map(|f| f.source.clone()),
            imported_from: None,
            origin_session,
            pending_fork: fork.map(|f| f.resume),
            pending_rewind: None,
            fork_source_reused: false,
            flow_run: flow.as_ref().map(|l| anycon_protocol::SessionFlowRun {
                run_id: l.run_id.clone(),
                seq: l.seq,
                node: l.node.clone(),
            }),
        };
        let mut st = St::new(row);
        st.idle_since = Some(Instant::now());
        // 会话行和 worktrees 行一起写库（state = creating）；分配锁到这里才放，并发的创建看得到这个名字
        let blob_ids: Vec<_> = blobs.iter().map(|row| row.id.clone()).collect();
        let recorded =
            self.d.store.insert_session_with_resources(&st.row, wt_plan.as_ref().map(|(wt, _)| wt), &blob_ids).await;
        let failure = match recorded {
            Ok(None) => None,
            Ok(Some(blob_id)) => Some(self.d.blobs.binding_conflict(&blob_id).await),
            Err(e) => Some(err(ErrorCode::Internal, format!("cannot record the session: {e}"))),
        };
        if let Some(error) = failure {
            if st.row.project.is_none() {
                self.d.workspace.remove_scratch(&id).await;
            }
            return Err(error);
        }
        if let Some((wt, _alloc_guard)) = wt_plan {
            st.wt = Some(self.wt_cells.get_or_insert(wt));
            st.wt_caller = Some(caller.clone());
        } else if let Some(link) = flow {
            st.wt = Some(link.worktree);
        }
        if st.row.forked_from.is_none() {
            self.emit(&mut st, Event::SettingsChanged { settings }).await;
        }
        let sess = Arc::new(Session { id: id.clone(), st: AsyncMutex::new(st) });
        // 先持锁插入 map，再释放：别的调用在 create 完成前看不到半成品
        let mut guard = sess.st.lock().await;
        self.map.write().unwrap().insert(id.clone(), sess.clone());
        self.push_changed(self.changed_payload(&guard), true);
        if let Some(inj) = &rules {
            crate::rules::mark_injected(&self.d.store, &inj.rule_ids).await;
        }
        if has_message {
            self.accept_message(
                &sess,
                &mut guard,
                caller,
                IncomingMessage {
                    message_id: p.message_id.unwrap_or_default(),
                    content: p.prompt.unwrap_or_default(),
                    attached: blobs.iter().map(|row| self.d.blobs.attached(row)).collect(),
                },
                None,
            )
            .await?;
        }
        Ok(self.summary(&guard))
    }

    fn summary(&self, st: &St) -> SessionSummary {
        SessionSummary {
            id: st.row.id.clone(),
            project: st.row.project.clone(),
            agent: st.row.agent.clone(),
            title: st.row.title.clone(),
            status: st.row.status,
            archived: st.row.archived,
            follow_up: st.row.follow_up,
            read_seq: st.row.read_seq,
            settings: st.row.settings.clone(),
            created_at_ms: st.row.created_ms,
            updated_at_ms: st.row.updated_ms,
            last_seq: st.row.last_seq,
            pending_permissions: st.perms.len() as u32,
            background_tasks: st.background_tasks,
            queue_position: if st.row.status == SessionStatus::Queued {
                self.sched.lock().unwrap().position(&st.row.id)
            } else {
                None
            },
            usage: st.row.usage.clone(),
            preview: st.row.preview.clone(),
            agent_session_id: st.row.agent_session_id.clone(),
            worktree: st.wt.as_ref().map(|c| c.read(session_worktree)),
            todo_id: st.row.todo_id.clone(),
            forked_from: st.row.forked_from.clone(),
            imported_from: st.row.imported_from.clone(),
            origin_session: st.row.origin_session.clone(),
            flow_run: st.row.flow_run.clone(),
        }
    }

    /// 这个 worktree 的共享对象（已经有活着的就用它，`row` 丢掉；没有就用 `row` 建）。
    pub fn wt_cell(&self, row: WorktreeRow) -> Arc<WtCell> {
        self.wt_cells.get_or_insert(row)
    }

    /// 挂上共享对象之前核对：库里还有这一行（没有就是它被删了）。不把库里的行拷进共享对象：
    /// 状态、身份、`.git` 指针和忙标记都是先写内存的，库里的可能更旧；项目名和位置由改名 / 重新关联时按行 id
    /// 对注册表里活着的对象改（[`Sessions::finish_project_rename`]、[`Sessions::adopt_orphans`]），共享对象始终是新的。
    async fn check_wt_row_exists(&self, cell: &wt_cell::WtCell) -> RpcResult<()> {
        self.d
            .store
            .get_worktree(cell.id())
            .await
            .map_err(|e| err(ErrorCode::Internal, format!("cannot read the worktree record: {e}")))?
            .ok_or_else(|| err(ErrorCode::NotFound, "the worktree record is gone"))?;
        Ok(())
    }

    /// 导入（`anycon import`，docs/spec/daemon.md § 20）写进库里的会话装进内存：之后 `session.list` / `history` / `search`
    /// 马上看得到，并通知在线客户端。会话在库里是完整的（事件、附件、worktree 记录都在同一个事务里提交过了），
    /// 没有 agent 进程、没有 turn，和重启之后加载的 idle / ended 会话是一回事。
    pub async fn adopt_imported(self: &Arc<Self>, id: &str) -> RpcResult<()> {
        let internal = |e: crate::store::StoreError| err(ErrorCode::Internal, format!("cannot load the session: {e}"));
        let row = self
            .d
            .store
            .get_session(id)
            .await
            .map_err(internal)?
            .ok_or_else(|| err(ErrorCode::NotFound, format!("session {id} not found")))?;
        let wt = match &row.worktree_id {
            Some(wid) => self.d.store.get_worktree(wid).await.map_err(internal)?,
            None => None,
        };
        let mut st = St::new(row);
        st.wt = wt.map(|w| self.wt_cells.get_or_insert(w));
        let payload = self.changed_payload(&st);
        {
            let mut map = self.map.write().unwrap();
            if map.contains_key(id) {
                return Ok(());
            }
            map.insert(id.to_string(), Arc::new(Session { id: id.to_string(), st: AsyncMutex::new(st) }));
        }
        self.push_changed(payload, true);
        Ok(())
    }

    pub async fn get_summary(&self, id: &str) -> RpcResult<SessionSummary> {
        let s = self.get(id)?;
        let st = s.st.lock().await;
        Ok(self.summary(&st))
    }

    pub async fn list(&self, p: SessionListParams) -> SessionListResult {
        let mut out = Vec::new();
        for s in self.all() {
            let st = s.st.lock().await;
            if st.deleted || (st.row.archived && !p.include_archived) {
                continue;
            }
            if let Some(proj) = &p.project {
                // 项目名按规范化的键比较（NFC / NFD、不区分大小写的卷上忽略大小写）
                if !st.row.project.as_deref().is_some_and(|x| self.d.workspace.same_project_name(x, proj)) {
                    continue;
                }
            }
            out.push(self.summary(&st));
        }
        out.sort_by(|a, b| b.updated_at_ms.cmp(&a.updated_at_ms).then(a.id.cmp(&b.id)));
        if let Some(limit) = p.limit {
            out.truncate(limit as usize);
        }
        SessionListResult { sessions: out }
    }

    // ============================================================ 发送与 turn

    pub async fn send(self: &Arc<Self>, caller: &Caller, p: SessionSendParams) -> RpcResult<SessionSendResult> {
        if p.message_id.is_empty() {
            return Err(err(ErrorCode::Invalid, "message_id is required"));
        }
        if p.content.len() > limits::SEND_CONTENT_MAX {
            return Err(err(ErrorCode::Invalid, "the message is too large (at most 1 MiB)"));
        }
        let sess = self.get(&p.session_id)?;
        let (mut st, check) = self.lock_rechecked(&sess, |st| self.can_interject(st)).await?;
        if st.deleted {
            return Err(err(ErrorCode::NotFound, "session was deleted"));
        }
        let sid = p.session_id.clone();
        let result = self.send_locked(&sess, &mut st, caller, p, check).await;
        let accepted = result.as_ref().is_ok_and(|r| !r.duplicate);
        let takeover = st
            .row
            .flow_run
            .as_ref()
            .filter(|_| accepted && !caller.is_flow() && !caller.is_twin() && !caller.is_twin_device())
            .map(|link| {
                st.pending_flow_takeover.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                PendingFlowTakeover {
                    pending: st.pending_flow_takeover.clone(),
                    signal: &self.flow_signal,
                    run_id: link.run_id.clone(),
                }
            });
        drop(st);
        if accepted {
            let c = self.twin_ctx.read().unwrap().upgrade();
            if let Some(c) = c {
                crate::flows::control::taken_over(&c, caller, &sid).await?;
                crate::twin::taken_over(&c, caller, &sid).await?;
            }
        }
        drop(takeover);
        result
    }

    async fn send_locked(
        self: &Arc<Self>,
        sess: &Arc<Session>,
        st: &mut St,
        caller: &Caller,
        p: SessionSendParams,
        check: RunningCheck,
    ) -> RpcResult<SessionSendResult> {
        let SessionSendParams { message_id, content, attachments, .. } = p;
        // 幂等：同一 message_id 之前收到过。查询本身出错时不能当成新消息（会重复执行），直接报错让客户端重试
        let seen = self
            .d
            .store
            .find_user_message(&st.row.id, &message_id)
            .await
            .map_err(|e| err(ErrorCode::Internal, format!("cannot check message_id: {e}")))?;
        if seen.is_some() {
            // 同一个 message_id 配不同的内容（或不同的附件，按顺序比 `blob_id`）不是重试（ADR-35）
            let first = self
                .d
                .store
                .user_message_first(&st.row.id, &message_id)
                .await
                .map_err(|e| err(ErrorCode::Internal, format!("cannot check message_id: {e}")))?;
            if first.is_some_and(|(first_content, first_blobs)| {
                first_content != content
                    || !first_blobs.iter().map(String::as_str).eq(attachments.iter().map(|a| a.blob_id.as_str()))
            }) {
                return Err(err(
                    ErrorCode::Invalid,
                    format!("message_id {message_id} was already used for a different message in this session"),
                ));
            }
            let turn_id = match self.d.store.turn_of_message(&st.row.id, &message_id).await {
                Ok(t) => t,
                Err(e) => {
                    tracing::warn!(session = %st.row.id, error = %e, "cannot look up the turn of a duplicate message");
                    None
                }
            };
            let queued = st.backlog.iter().any(|b| b.message_id == message_id);
            return Ok(SessionSendResult { turn_id, queued, duplicate: true });
        }
        if content.is_empty() && attachments.is_empty() {
            return Err(err(ErrorCode::Invalid, "content is empty"));
        }
        if caller.is_flow() && st.pending_flow_takeover.load(std::sync::atomic::Ordering::SeqCst) != 0 {
            return Err(err(ErrorCode::Busy, "a human message is taking over this flow session"));
        }
        // 运行替自己的会话发的消息（调度）不受限（`flow_guard` 认请求方）；人往运行里别的会话发 → busy（§ 30.11）
        self.flow_guard(st, FlowSessionOp::Send, Some(caller)).await?;
        check_fork_start(st)?;
        // 已归档的会话不能直接发消息（所有会话，ADR-34 修订）：归档时 worktree 可能已经删掉或保留着未提交的改动，
        // 归档状态下跑 turn 会绕开目录复核。先 `unarchive`
        if st.row.archived {
            return Err(archived_error());
        }
        if st.promoting {
            return Err(err(ErrorCode::Busy, "the session is being promoted to a project; try again in a moment"));
        }
        st.scratch_copy_idle()?;
        if matches!(st.wt_busy(), Some(WtBusy::Syncing | WtBusy::Archiving | WtBusy::Renaming)) {
            return Err(err(
                ErrorCode::Busy,
                "the session's worktree is being synchronized, archived, restored or its project renamed; try again in a moment",
            ));
        }
        let turn_active = st.turn.is_some();
        // 没有活着的进程时要拉起：先检查 agent 现在能不能用
        if !turn_active && st.driver.is_none() {
            let info =
                self.d.agents.info(&st.row.agent).ok_or_else(|| err(ErrorCode::AgentUnavailable, "agent not found"))?;
            if info.status != AgentStatus::Ready {
                return Err(unavailable(&info.status, &st.row.agent));
            }
            if matches!(st.row.status, SessionStatus::Ended | SessionStatus::Interrupted) && !info.capabilities.resume {
                if st.row.status == SessionStatus::Interrupted {
                    self.set_status(st, SessionStatus::Ended, None).await;
                }
                return Err(err(ErrorCode::Unsupported, "session has ended and the agent cannot resume it"));
            }
        }
        // 附件：逐个核对（存在、信息和记录一致、没被别的会话引用），然后在写事件之前一次性绑定到会话——
        // 校验或绑定失败时什么都还没发生（ADR-35）。agent 原生收的交给 adapter，其余在开 turn / 插话时落到工作目录（ADR-44）
        let attached: Vec<Attached> = if attachments.is_empty() {
            vec![]
        } else {
            let rows = self.d.blobs.resolve(&st.row.id, &attachments).await?;
            self.d.blobs.bind(&st.row.id, &rows).await?;
            rows.iter().map(|r| self.d.blobs.attached(r)).collect()
        };
        self.accept_message(sess, st, caller, IncomingMessage { message_id, content, attached }, Some(check)).await
    }

    /// 记录已校验、附件已绑定的消息，并投递或排队。
    async fn accept_message(
        self: &Arc<Self>,
        sess: &Arc<Session>,
        st: &mut St,
        caller: &Caller,
        input: IncomingMessage,
        check: Option<RunningCheck>,
    ) -> RpcResult<SessionSendResult> {
        let IncomingMessage { message_id, content, attached } = input;
        // 事件里写 daemon 的记录（含宽高），不是客户端给的
        let refs: Vec<AttachmentRef> = attached.iter().map(|a| a.reference.clone()).collect();
        // 用户事件和待确认项一起落库，之后才允许入队或交给 driver。
        let se = SessionEvent {
            session_id: st.row.id.clone(),
            seq: st.row.last_seq + 1,
            ts_ms: now_ms(),
            turn_id: None,
            event: Event::UserMessage {
                message_id: message_id.clone(),
                content: content.clone(),
                by_device: caller.device_id.clone(),
                attachments: refs.clone(),
            },
        };
        self.d.store.accept_user_message(&se, &message_id).await.map_err(|error| {
            tracing::error!(session = %st.row.id, %error, "failed to persist accepted message");
            err(ErrorCode::Internal, "cannot record the user message")
        })?;
        self.publish_event(st, &se);
        // 全文索引只收文字；没有文字（只有图片）不索引
        warn_err(
            "index user text",
            self.d.store.index_text(&st.row.id, st.row.last_seq, "user", now_ms(), &content).await,
        );
        // 没有文字时，摘要和标题用附件的标签（`[image] 文件名`）
        let shown = if content.trim().is_empty() { attachment_label(&refs) } else { content.clone() };
        st.row.preview = Some(preview_of(&shown, 120));
        if st.row.title.is_empty() && !st.row.title_locked {
            let title = truncate_title(&shown, 60);
            if !title.is_empty() {
                st.row.title = title.clone();
                self.emit(st, Event::TitleChanged { title }).await;
            }
        }
        // 新接受的用户消息也恢复上次开轮失败后留下的积压。
        st.backlog_paused = false;
        // 终态的会话再发消息 = 要重新跑起来
        st.idle_since = None;
        let ts = now_ms();

        // turn 进行中
        if let Some(turn) = &st.turn {
            let dispatched = turn.dispatched;
            // 取消已经发出、turn 还没收尾时不插话（插进一个正在被中断的 turn，消息可能丢）；
            // 有插话还没有结果或队列里已有消息时也只入队，避免后来的消息先送达。
            let steerable = check.as_ref().is_some_and(|check| check.rechecked) && self.can_interject(st);
            // 要落盘的附件需要知道工作目录；解析不了就不插话，排队等下一个 turn（那时目录会被重新解析和复核）
            let cwd = if steerable { self.session_cwd(st) } else { None };
            let native = self.native_mimes(&st.row.agent);
            let needs_dir = attached.iter().any(|a| workfiles::needs_placing(&a.reference.mime, &native));
            if steerable && (cwd.is_some() || !needs_dir) {
                let turn_id = turn.turn_id;
                // 插话之前复核项目目录（ADR-33 第 5 条）：目录变了就不送出，消息退回队列，turn 以 not_found 结束、进程收掉
                if st.driver.is_some() {
                    // 项目目录（关联项目）和 worktree 目录都要复核；worktree 出问题只收这个会话的进程
                    let problem = match check {
                        Some(check) => self.running_problem(st, check).await,
                        None => None,
                    };
                    if let Some((e, whole_project)) = problem {
                        let msg = self.new_backlog(st, message_id, content, ts, attached);
                        st.backlog.push(msg);
                        if whole_project {
                            self.abort_turn_for_project(st, &e).await;
                        } else {
                            self.fail_turn_with(st, &stable_code_str(&e), e.message.clone(), true).await;
                        }
                        self.persist(st).await;
                        return Ok(SessionSendResult { turn_id: None, queued: true, duplicate: false });
                    }
                }
                if st.driver.is_some() {
                    // 插话：交给 adapter 送进当前 turn。失败（turn 刚好结束、或任何别的错误）不让 turn 失败，
                    // driver 报告后消息退回队列，作为下一个 turn 发出（`on_interject_failed`）
                    let msg = self.new_backlog(st, message_id, content, ts, attached);
                    // 插话同样带附件（ADR-35 / ADR-44）；失败退回队列时附件跟着消息走（`retry` 里的 `Backlog`）
                    let (input, place) =
                        self.user_input(st, cwd, &msg.message_id, msg.content.clone(), msg.attachments.iter(), true);
                    let message_ids = vec![msg.message_id.clone()];
                    st.interjecting += 1;
                    if let Some(t) = st.turn.as_mut() {
                        t.unread_interjections.push(msg.message_id.clone());
                    }
                    if st.driver.as_ref().is_none_or(|d| {
                        d.tx.send(DriverCmd::Send { input, retry: Some(msg), place, message_ids }).is_err()
                    }) {
                        self.fail_turn_with(st, "agent_exited", "agent command channel closed".into(), true).await;
                    }
                    return Ok(SessionSendResult { turn_id: Some(turn_id), queued: false, duplicate: false });
                }
            }
            let msg = self.new_backlog(st, message_id, content, ts, attached);
            st.backlog.push(msg);
            if dispatched {
                let (state, n) = (st.row.status, st.backlog.len() as u32);
                self.emit(st, Event::Status { state, position: None, queued_messages: Some(n) }).await;
            }
            self.notify_changed(st);
            self.persist(st).await;
            return Ok(SessionSendResult { turn_id: None, queued: true, duplicate: false });
        }

        let msg = self.new_backlog(st, message_id, content, ts, attached);
        st.backlog.push(msg);
        self.persist(st).await;
        self.try_begin(sess, st).await;
        Ok(SessionSendResult {
            turn_id: st.turn.as_ref().map(|t| t.turn_id),
            queued: st.turn.is_none(),
            duplicate: false,
        })
    }

    fn new_backlog(
        &self,
        st: &mut St,
        message_id: String,
        content: String,
        ts_ms: u64,
        attachments: Vec<Attached>,
    ) -> Backlog {
        st.next_ord += 1;
        Backlog { message_id, content, ts_ms, ord: st.next_ord, attachments }
    }

    /// backlog 非空且没有 turn 在跑时尝试开始一个 turn：先拿并发名额，拿不到就排队。
    async fn try_begin(self: &Arc<Self>, sess: &Arc<Session>, st: &mut St) {
        // 已归档的会话不开新 turn：排队的消息不会在归档之后作为新 turn 发出（`send` 本来就拒绝，这里是兜底）
        if st.turn.is_some()
            || st.backlog.is_empty()
            || st.backlog_paused
            || st.deleted
            || st.interjecting > 0
            || st.row.archived
        {
            return;
        }
        if !st.holds_slot {
            let max = self.d.config.get().sessions.max_concurrent;
            let acq = self.sched.lock().unwrap().acquire(&st.row.id, max);
            match acq {
                Acquire::Granted => {
                    st.holds_slot = true;
                    st.queued = false;
                }
                Acquire::Queued(pos) => {
                    st.queued = true;
                    self.set_status(st, SessionStatus::Queued, Some(pos)).await;
                    return;
                }
            }
        }
        self.begin(sess, st).await;
    }

    /// 已持有名额：开 turn。复用进程也先在后台复核目录；需要新进程时拉起、复核后再投递。
    /// 投递 / 拉起之前先用**当前**配置把设置完整复核一遍（配置可以热改：危险模式、会话 env 开关、模型表都可能变了）。
    async fn begin(self: &Arc<Self>, sess: &Arc<Session>, st: &mut St) {
        // 运行的 worktree 里同一时刻只有一个 turn（§ 30.11）：拿不到所有权就还回并发名额、排进 worktree 的队，等
        // 前面的 turn 结束 / daemon 的 git 操作做完时由 `wt_handoff` 启动（普通会话没有这个队列，直接往下走）
        if let Some(cell) = st.run_cell().cloned() {
            if !cell.turn_claim(&st.row.id) {
                self.release_slot(st);
                st.queued = false;
                self.set_status(st, SessionStatus::Queued, None).await;
                return;
            }
        }
        let turn_id = st.row.next_turn_id;
        st.row.next_turn_id += 1;
        let first_msg = st.backlog.first().map(|b| b.message_id.clone()).unwrap_or_default();
        st.saw_exit_error = false;
        st.delta_budgets.clear();
        // 用户又发消息了：之前推迟的「turn 完成」通知不再补发，这个 turn 结束时按当时的后台任务重新判断
        st.finish_notify_pending = false;
        self.release_pending_results(st);
        st.last_text.reset();
        // worktree 还没建好 / 不见了的会话：拉起流程里先建（重建）它，期间 `starting` 的超时不算
        let wt_ready = st.wt.as_ref().is_none_or(|c| c.read(|w| w.state == WorktreeState::Active));
        let fork_boundary = self.fork_boundary(st);
        st.turn = Some(TurnRt {
            turn_id,
            dispatched: false,
            started_at: Instant::now(),
            first_event: false,
            cancel_requested_at: None,
            preparing: !wt_ready,
            rechecking: false,
            by_agent: false,
            opening_messages: Vec::new(),
            opening_rejected: false,
            overlaps_agent_turn: false,
            unread_interjections: Vec::new(),
            fork_boundary,
        });
        self.set_status(st, SessionStatus::Starting, None).await;
        self.emit(st, Event::TurnStart { turn_id, message_id: first_msg.clone() }).await;
        warn_err("record turn start", self.d.store.turn_start(&st.row.id, turn_id, &first_msg, now_ms()).await);
        if let Err(e) = self.recheck_settings(st) {
            self.discard_backlog(st).await;
            self.fail_turn_with(st, &stable_code_str(&e), e.message.clone(), true).await;
            return;
        }
        // 后台任务在跑时不为改设置重启进程（重启会连同后台任务一起杀掉）：沿用当前进程，需要重启才生效的设置
        // 推迟到后台任务都结束之后的 turn（`needs_restart` 留着）
        let restart = st.needs_restart && st.background_tasks == 0;
        if st.needs_restart && !restart {
            tracing::info!(session = %st.row.id, background_tasks = st.background_tasks, "deferring the agent restart for new settings until its background tasks finish");
        }
        if st.driver.is_some() && !restart && wt_ready {
            st.turn.as_mut().expect("opening turn exists").rechecking = true;
            let this = self.clone();
            let sess = sess.clone();
            tokio::spawn(async move { this.finish_reuse(sess, turn_id).await });
        } else {
            if let Some(d) = self.detach_driver(st).await {
                self.retire(st, d);
            }
            st.needs_restart = false;
            let this = self.clone();
            let sess = sess.clone();
            tokio::spawn(async move { this.finish_begin(sess, turn_id).await });
        }
    }

    /// 权限放行和插话在锁外复核，拿回锁后核对进程、turn 和目录快照。
    async fn lock_rechecked<'a>(
        &self,
        sess: &'a Session,
        when: impl Fn(&St) -> bool,
    ) -> RpcResult<(tokio::sync::MutexGuard<'a, St>, RunningCheck)> {
        for _ in 0..3 {
            let st = sess.st.lock().await;
            let snapshot = RunningSnapshot::of(&st);
            let wt = st.wt_row();
            if !when(&st) {
                return Ok((st, RunningCheck::default()));
            }
            drop(st);
            let mut check = self.recheck_action(&snapshot, wt).await;
            check.rechecked = true;
            let st = sess.st.lock().await;
            if RunningSnapshot::of(&st) == snapshot {
                return Ok((st, check));
            }
        }
        Err(err(ErrorCode::Busy, "the session changed while its directory was being checked; try again"))
    }

    /// 排队中的消息不碰盘；插话前后用同一个内存条件决定是否复核、是否派发。
    fn can_interject(&self, st: &St) -> bool {
        self.d.agents.info(&st.row.agent).is_some_and(|info| info.capabilities.interject)
            && st.turn.as_ref().is_some_and(|turn| turn.dispatched && turn.cancel_requested_at.is_none())
            && st.interjecting == 0
            && st.backlog.is_empty()
    }

    async fn recheck_action(&self, snapshot: &RunningSnapshot, wt: Option<WorktreeRow>) -> RunningCheck {
        let mut check = RunningCheck::default();
        if snapshot.busy || !snapshot.driver || snapshot.turn_id.is_none() {
            return check;
        }
        let Some(project) = &snapshot.project else { return check };
        if self.d.workspace.project_location(project).is_err() {
            return check;
        }
        let dir = if self.d.workspace.is_linked(project) {
            match self.resolve_session_cwd_gated(project, snapshot.recorded.as_deref()).await {
                Err(error) if directory_unavailable(&error) => return check,
                Err(error) => {
                    check.project_error = Some(error);
                    return check;
                }
                Ok((dir, _)) => {
                    if snapshot.spawn_dir.as_ref().is_some_and(|path| *path != dir) {
                        check.project_error = Some(err(
                            ErrorCode::NotFound,
                            format!("the directory of project {project} changed since the agent process was started"),
                        ));
                        return check;
                    }
                    dir
                }
            }
        } else {
            let Some(dir) = &snapshot.spawn_dir else { return check };
            dir.clone()
        };
        if let Some(wt) = wt.filter(|row| matches!(row.state, WorktreeState::Active | WorktreeState::Kept)) {
            check.worktree = self.verify_session_worktree(&dir, &wt).await.ok();
        }
        check
    }

    async fn running_problem(self: &Arc<Self>, st: &mut St, check: RunningCheck) -> Option<(RpcError, bool)> {
        if let Some(error) = check.project_error {
            return Some((error, true));
        }
        if let Some(why) = check.worktree.and_then(wt::MissingWhy::of) {
            return Some((self.mark_worktree_missing(st, why).await, false));
        }
        None
    }

    /// 在新任务里收掉一个项目所有会话的进程（不能在持有会话锁的地方直接做）。同一个项目已经有一轮在跑时只记一笔
    /// 「再来一轮」（`workspace.list` / `fs.*` 每次发现问题都会通知，不能每次都起一个新任务）。
    pub fn release_project_soon(self: &Arc<Self>, project: String) {
        let key = project.to_lowercase();
        {
            let mut running = self.releasing.lock().unwrap();
            if let Some(again) = running.get_mut(&key) {
                *again += 1;
                return;
            }
            running.insert(key.clone(), 0);
        }
        let this = self.clone();
        tokio::spawn(async move {
            loop {
                this.clone().release_project_boxed(project.clone()).await;
                let mut running = this.releasing.lock().unwrap();
                match running.get_mut(&key) {
                    Some(again) if *again > 0 => *again = 0,
                    _ => {
                        running.remove(&key);
                        break;
                    }
                }
            }
        });
    }

    /// 关联项目的会话在 turn **进行中**发现目录变了（放行权限请求之前、插话之前、每 2 秒一次的周期检查，ADR-33 第 5 条）：
    /// turn 以 `error { not_found }` + `turn_done` 结束，agent 进程收掉（待答复的权限请求按拒绝处理），同项目其它会话的进程一并收掉。
    /// 队列里的消息（包括被退回的插话）留着，下次 `send` 时项目还不能用就会再次 `not_found`。
    async fn abort_turn_for_project(self: &Arc<Self>, st: &mut St, e: &RpcError) {
        let project = st.row.project.clone();
        self.fail_turn_with(st, &stable_code_str(e), e.message.clone(), true).await;
        if let Some(p) = project {
            self.release_project_soon(p);
        }
    }

    /// 周期检查（每 [`PROJECT_RECHECK_EVERY`] 次清扫提交后台任务，约 2 秒；上一轮未完成就跳过）。
    ///
    /// - **关联项目**的会话，进程还活着的：有 turn 在跑的，也包括**没有 turn 但进程还在**（空闲 / 已结束）的。
    ///   目录变了就像放行前的复核一样收掉。
    /// - **有 worktree 的会话**（不只关联项目，ADR-34）：目录不见了 / 被换掉就标 `missing`、收这个会话的进程（有 turn 就以
    ///   `not_found` 结束）；`missing` 的目录自己回来了（复核通过）就恢复成 `active`。
    ///   根下项目有进程时只用 spawn_dir；没有进程时按快照 stat，不枚举根来找名字。
    ///
    /// agent 不经审批自己执行的命令（包括它记住的「本会话都允许」之后的工具调用）在目录被换掉之后，最多还能持续
    /// 「一个检查间隔 + 收进程的时间」（SIGINT 后最多 5 秒宽限再 SIGKILL）；复核通过之后、答复真正送到 agent 之前换目录同样拦不住。
    /// 这是纵深防御，不是隔离。
    async fn recheck_running_projects(self: &Arc<Self>) {
        let checks = self.all().into_iter().map(|sess| async move {
            let (project, recorded, wt, spawn_dir, gen, has_driver) = {
                let Ok(st) = tokio::time::timeout(Duration::from_millis(50), sess.st.lock()).await else { return };
                if st.deleted || st.wt_busy().is_some() {
                    return;
                }
                let Some(project) = st.row.project.clone() else { return };
                if st.wt.is_none() && st.driver.is_none() {
                    return;
                }
                if st.row.archived && st.driver.is_none() && st.turn.is_none() {
                    return;
                }
                (
                    project,
                    st.row.project_loc.clone(),
                    st.wt_row(),
                    st.spawn_dir.clone(),
                    st.driver_gen,
                    st.driver.is_some(),
                )
            };
            let linked = self.d.workspace.is_linked(&project);
            if !linked && wt.is_none() {
                return;
            }
            // 根下普通项目不做目录替换复核；worktree 只用项目目录核对自身。
            let resolved = if linked {
                self.resolve_session_cwd_gated(&project, recorded.as_deref()).await
            } else if has_driver {
                let Some(dir) = spawn_dir.clone() else { return };
                if self.d.workspace.check_location(&dir).is_err() {
                    return;
                }
                Ok((dir, None))
            } else {
                self.d.workspace.project_dir_stat(&project).await.map(|dir| (dir, None))
            };
            let checked = match (&resolved, &wt) {
                (Ok((dir, _)), Some(wt))
                    if matches!(wt.state, WorktreeState::Active | WorktreeState::Kept | WorktreeState::Missing) =>
                {
                    Some(self.verify_session_worktree(dir, wt).await)
                }
                _ => None,
            };
            if resolved.as_ref().is_err_and(directory_unavailable)
                || checked.as_ref().is_some_and(|result| result.as_ref().is_err_and(directory_unavailable))
            {
                return;
            }
            let Ok(mut st) = tokio::time::timeout(Duration::from_millis(50), sess.st.lock()).await else { return };
            if st.deleted
                || st.driver_gen != gen
                || st.driver.is_some() != has_driver
                || st.row.project.as_deref() != Some(&project)
                || st.row.project_loc != recorded
                || st.spawn_dir != spawn_dir
                || st.wt_busy().is_some()
                || st.wt_row() != wt
            {
                return;
            }
            let error = match resolved {
                Err(_) if !linked => return,
                Err(error) => Some(error),
                Ok((dir, _)) if linked && spawn_dir.is_some_and(|path| path != dir) => {
                    Some(err(ErrorCode::NotFound, "the project directory changed since the agent process was started"))
                }
                Ok(_) => None,
            };
            if let Some(error) = error {
                if st.driver.is_some() {
                    if st.turn.is_some() {
                        self.abort_turn_for_project(&mut st, &error).await;
                    } else {
                        self.release_project_soon(project);
                    }
                }
                return;
            }
            if let (Some(wt), Some(Ok(check))) = (wt, checked) {
                match check {
                    crate::worktree::WtCheck::Ok { identity, .. } if wt.state == WorktreeState::Missing => {
                        self.set_worktree_state(&mut st, WorktreeState::Active, Some(identity), None).await;
                        self.persist(&st).await;
                        self.push_changed(self.changed_payload(&st), true);
                    }
                    other if matches!(wt.state, WorktreeState::Active | WorktreeState::Kept) => {
                        if let Some(why) = wt::MissingWhy::of(other) {
                            let error = self.mark_worktree_missing(&mut st, why).await;
                            if st.turn.is_some() {
                                self.fail_turn_with(&mut st, &stable_code_str(&error), error.message.clone(), true)
                                    .await;
                            } else if let Some(driver) = self.detach_driver(&mut st).await {
                                self.retire(&mut st, driver);
                            }
                        }
                    }
                    _ => {}
                }
            }
        });
        futures::future::join_all(checks).await;
    }

    /// 显式装箱，切断 begin → release_project → cancel → end_turn → … 的 auto-trait 递归。
    fn release_project_boxed(self: Arc<Self>, project: String) -> BoxFuture<'static, ()> {
        Box::pin(async move { self.release_project(&project).await })
    }

    /// 用当前配置复核会话设置（危险模式门禁、会话 env 策略、选项值、模型表）。
    fn recheck_settings(&self, st: &St) -> RpcResult<()> {
        let info = self
            .d
            .agents
            .info(&st.row.agent)
            .ok_or_else(|| err(ErrorCode::AgentUnavailable, format!("agent {} is not available", st.row.agent)))?;
        self.d.agents.validate_settings(&st.row.agent, &info, &st.row.settings)
    }

    /// 摘掉当前 driver（代号 +1，旧 driver 的迟到事件会被丢弃）。
    fn detach(&self, st: &mut St) -> Option<Driver> {
        st.driver_gen += 1;
        st.interjecting = 0;
        st.spawn_dir = None;
        // 后台任务和进程同生死；摘掉进程之后也不会再有推迟的「turn 完成」可补（进程是被 daemon 收掉或出错了）
        let had_tasks = st.background_tasks > 0;
        st.background_tasks = 0;
        st.background_drained_at = None;
        st.finish_notify_pending = false;
        self.release_pending_results(st);
        // 任务数被清零（进程摘掉了）：算 `activity` 看的是任务数，通知一下
        if let (true, Some(todo_id)) = (had_tasks, &st.row.todo_id) {
            self.todo_signal.status_changed(todo_id, &st.row.id);
        }
        st.driver.take()
    }

    /// [`Sessions::detach`]，并给没收尾的后台任务补 `cancelled` 快照：任务和 agent 进程同生死，进程没了，
    /// 它们不会再有下文（否则界面永远显示「运行中」）。会话本身要被删除的路径用不带 `emit` 的 `detach`。
    async fn detach_driver(&self, st: &mut St) -> Option<Driver> {
        let d = self.detach(st);
        if let Some(id) = st.interjection_after_turn.take() {
            if self.mark_delivery_uncertain(st, id, None).await {
                self.persist(st).await;
            }
        }
        self.cancel_open_tasks(st).await;
        d
    }

    /// 在后台关闭一个被摘掉的 driver，并记在 `st.closing` 上：之后要拉起新进程（resume）的人先等它关完。
    /// 返回的 future 可以被多处等待，输出是旧进程关闭前报告的 resume 信息。
    fn retire_tracked(&self, st: &mut St, d: Driver) -> ClosingFut {
        let prev = st.closing.take();
        let fut: BoxFuture<'static, Closed> = Box::pin(async move {
            let earlier = match prev {
                Some(p) => p.await,
                None => Closed { resume: None, exited: true },
            };
            let this = shutdown_driver(d).await;
            Closed { resume: this.resume.or(earlier.resume), exited: this.exited && earlier.exited }
        });
        let shared = fut.shared();
        // 没人等也要推进到底
        tokio::spawn(shared.clone());
        st.closing = Some(shared.clone());
        shared
    }

    /// [`Sessions::retire_tracked`]，不关心关闭结果。
    fn retire(&self, st: &mut St, d: Driver) {
        drop(self.retire_tracked(st, d));
    }

    /// 推迟的 `turn_finished` 兜底补发前等多久：不晚于 idle 回收（回收会摘掉进程、清掉推迟的通知）。`sweep` 和 [`Sessions::flow_view`] 用同一个值。
    fn finish_grace(&self) -> Duration {
        let grace = Duration::from_millis(self.finish_notify_grace_ms.load(std::sync::atomic::Ordering::Relaxed));
        let idle_timeout = self.d.config.get().idle_timeout();
        if idle_timeout.is_zero() {
            grace
        } else {
            grace.min(idle_timeout)
        }
    }

    // ============================================================ 运行里的会话的护栏

    /// 运行没结束时这个会话是否被运行占着：`None` 是普通会话；`Some(false)` 是运行的会话、运行已经结束（或记录已不在）；
    /// `Some(true)` 是运行没结束。只做一次库读，会话锁里调用。
    async fn flow_unfinished(&self, st: &St) -> RpcResult<Option<bool>> {
        let Some(f) = &st.row.flow_run else { return Ok(None) };
        let state =
            self.d.store.flow_session_state(&f.run_id).await.map_err(|e| err(ErrorCode::Internal, e.to_string()))?;
        Ok(Some(state.is_some_and(|(status, _)| crate::flows::run_store::run_unfinished(status))))
    }

    /// 运行里的会话上的限制（docs/spec/daemon.md § 30.11）；只管有 `flow_run_id` 的会话，普通会话直接放行。
    /// 在会话锁里调用，只读一次库，不取别的锁。
    ///
    /// `caller` 是运行自己（`Caller::flow`，`device_id` 等于会话所属运行的 id）时，`Send` 和 `Delete` 不受限：调度器靠它给
    /// 步骤发消息、在回滚时删掉刚建出来的当前会话。别的运行的 `Caller::flow` 不算。没有请求方的入口（`set_archived`）传 `None`。
    ///
    /// 调度器要关上的竞态：`Send` 的判断读的是库里的「当前执行」，读和发消息都在会话 N 的锁里。人的 `send` 恰好在调度器把执行 N
    /// 写成 `ok` 之前拿到 N 的锁，仍会通过。所以调度器必须在**持有那个会话的锁**时写这条执行 `running` 到终态的变化
    /// （清单 → 会话的加锁顺序允许这样做）；或者写完之后再查一遍有没有用户消息，有就算 `taken_over`。
    async fn flow_guard(&self, st: &St, op: FlowSessionOp, caller: Option<&Caller>) -> RpcResult<()> {
        let Some(f) = &st.row.flow_run else { return Ok(()) };
        // worktree 的历史是运行按步骤记下的，不能从某一个会话里改写：不论运行结束没有
        if matches!(op, FlowSessionOp::SyncBase | FlowSessionOp::Rewind) {
            return Err(crate::worktree::err_reason(
                ErrorCode::Invalid,
                "the worktree belongs to a flow run; its history cannot be rewritten from one session",
                "flow_run",
            ));
        }
        if matches!(op, FlowSessionOp::Send | FlowSessionOp::Delete)
            && caller.is_some_and(|c| c.is_flow() && c.device_id == f.run_id)
        {
            return Ok(());
        }
        let state =
            self.d.store.flow_session_state(&f.run_id).await.map_err(|e| err(ErrorCode::Internal, e.to_string()))?;
        let Some((status, current)) = state else { return Ok(()) };
        if !crate::flows::run_store::run_unfinished(status) {
            return Ok(());
        }
        let is_current = current.contains(&f.seq);
        let blocked = match op {
            FlowSessionOp::Send => !is_current,
            FlowSessionOp::Archive | FlowSessionOp::Delete => is_current,
            FlowSessionOp::SetSettings | FlowSessionOp::Restart => true,
            FlowSessionOp::SyncBase | FlowSessionOp::Rewind => false,
        };
        if blocked {
            return Err(crate::worktree::err_reason(
                ErrorCode::Busy,
                "the session belongs to a flow run that has not finished",
                "flow_run",
            ));
        }
        Ok(())
    }

    /// 运行里的会话这一轮结束时要不要记这一项的 `result`：它在运行的主线上，运行已经 `done`、而且是这一项最近的一次
    /// （§ 30.11）。运行自己开的轮到不了这里：步骤要等那一轮结束才收尾，运行在所有步骤收尾之后才 `done`。和
    /// [`Sessions::flow_guard`] 一样，会话锁里只读一次库。读不出来就不记，记一条警告：`activity` 不看这条结果在不在，
    /// 这一项照样回到待验收，显示运行原来的交付。
    async fn flow_takes_follow_ups(&self, st: &St, run_id: &str) -> bool {
        match self.d.store.flow_takes_follow_ups(run_id, &st.row.id).await {
            Ok(v) => v,
            Err(e) => {
                tracing::warn!(session = %st.row.id, error = %e, "cannot read the state of a flow run; not recording this turn's result");
                false
            }
        }
    }

    /// 通知用：运行没结束的会话不发 `turn_finished`、`error`（§ 30.11）。读不出来按没结束算，记一条警告。
    async fn flow_silenced(&self, st: &St) -> bool {
        match self.flow_unfinished(st).await {
            Ok(u) => u == Some(true),
            Err(e) => {
                tracing::warn!(session = %st.row.id, error = %e.message, "cannot read the state of a flow run; keeping its notifications quiet");
                true
            }
        }
    }

    /// 这段 idle 要不要作废（不发 `session_idle`）：它在运行没结束时开始的，就永远不发——运行结束之后一口气补发每一步的
    /// 会话会淹没通知。只有运行结束之后才开始的 idle（通常是人往会话里发了消息）照常提醒。`idle_start_ms` 是这段 idle
    /// 开始的墙钟时间。每段 idle 只读一次库。读不出来按作废算，记一条警告。
    async fn flow_idle_void(&self, st: &St, idle_start_ms: u64) -> bool {
        let Some(f) = &st.row.flow_run else { return false };
        match self.d.store.flow_run_end(&f.run_id).await {
            Ok(Some((status, finished_ms))) => {
                crate::flows::run_store::run_unfinished(status) || finished_ms.is_none_or(|m| m > idle_start_ms)
            }
            Ok(None) => false,
            Err(e) => {
                tracing::warn!(session = %st.row.id, error = %e, "cannot read the end of a flow run; dropping its idle reminder");
                true
            }
        }
    }

    // ============================================================ 流程调度器用的接口

    /// 会话现在的情况；会话不存在或已删除返回 `None`。会话锁只持有一小会儿，不做 I/O。
    ///
    /// `busy` 为真，只要下面任何一条成立：
    /// - 有 turn（包括 agent 自己开的）；
    /// - 在排队：等并发名额（`queued`），或者等运行 worktree 的 turn 所有权（排在队里，或刚拿到所有权还没开始）；
    /// - 还在途的插话（`interjecting` / 收尾后待退回的插话）：它们的结果会接着开 turn 或退回消息；
    /// - 人的消息已收下，接手的状态还在等清单锁；
    /// - agent 进程里还有后台任务；
    /// - turn 结束时被后台任务推迟的完成通知还没发，而且后台任务降到 0 之后的宽限（[`Sessions::finish_grace`]）还没过：
    ///   CLI 可能还会自己接着跑一轮，宽限过了才算真的闲下来。
    ///
    /// 积压的消息本身**不算**：出错 / 结束的会话会有意留着没送出去的消息（daemon.md § 7.5），算上它调度器就永远等下去；
    /// 积压的消息真的会被发出时，上面的排队、插话几条已经覆盖了。
    pub async fn flow_view(&self, sid: &str) -> Option<FlowSessionView> {
        let sess = self.get(sid).ok()?;
        let st = sess.st.lock().await;
        if st.deleted {
            return None;
        }
        Some(self.flow_view_of(&st))
    }

    /// [`Sessions::flow_view`] 的计算部分：调用方已经拿着会话锁。
    fn flow_view_of(&self, st: &St) -> FlowSessionView {
        let turn_running = st.turn.is_some();
        let waits_for_worktree = st.run_cell().is_some_and(|c| c.turn_wanted_by(&st.row.id));
        let in_finish_grace = st.finish_notify_pending
            && st.background_tasks == 0
            && st.background_drained_at.is_some_and(|t| t.elapsed() < self.finish_grace());
        let takeover_pending = st.pending_flow_takeover.load(std::sync::atomic::Ordering::SeqCst) != 0;
        let busy_without_background = takeover_pending
            || turn_running
            || st.queued
            || waits_for_worktree
            || st.interjecting > 0
            || st.interjection_after_turn.is_some();
        FlowSessionView {
            status: st.row.status,
            archived: st.row.archived,
            busy: busy_without_background || st.background_tasks > 0 || in_finish_grace,
            busy_without_background,
            takeover_pending,
            turn_running,
            background_tasks: st.background_tasks,
        }
    }

    /// 拿着这个会话的锁做一件事（流程调度器把一条执行 `running → ok / failed` 的写放在这里，docs/spec/daemon.md § 30.8「收尾」）：
    /// 先在锁里算出会话此刻的样子（同 [`Sessions::flow_view`]；会话不存在或已删除为 `None`），交给 `f`，等 `f` 返回的 future 做完才放锁。
    ///
    /// 为什么要锁：[`Sessions::flow_guard`] 的 `Send` 在同一把锁里读库里的「当前执行」。调度器在锁里先看 `busy`（人的消息已经开了 turn
    /// 或在排队就不写），再写执行的结束，人的 `send` 就只能排在它前面（调度器看到 `busy`，这次不收尾）或者后面（护栏看到执行已经不是
    /// 当前的，返回 `busy`），不会有一条人的消息被算进下一步的提交里。
    ///
    /// 约定：调用方要么什么锁都不持，要么持着清单锁（清单锁 → 会话锁）；`f` 里不能再取这个会话的锁（会死锁）、不能等清单锁、
    /// 不能做 git 或文件系统的事、不能 await 会话那边的操作（`send`、`retire_agent` 等）——只做数据库事务。
    /// 会话不存在时不取锁，直接 `f(None)`。
    pub async fn flow_locked<T, F, Fut>(&self, sid: &str, f: F) -> T
    where
        F: FnOnce(Option<FlowSessionView>) -> Fut,
        Fut: std::future::Future<Output = T>,
    {
        let Ok(sess) = self.get(sid) else { return f(None).await };
        let st = sess.st.lock().await;
        let view = (!st.deleted).then(|| self.flow_view_of(&st));
        let out = f(view).await;
        drop(st);
        out
    }

    /// 删掉一个真正空的会话（流程认领崩溃留下的半成品会话用）：没有 turn、没有积压的消息、没有 agent 进程、库里没有任何用户消息
    /// 才删，返回 `true`；有内容返回 `false`，什么都不动。检查和标记删除在同一次会话锁里（[`Sessions::delete_checked`]），
    /// 人在这期间发的消息要么让检查看到内容，要么在删除之后被拒。它从没有过进程，所以删除不用等关闭。会话已经不在了也返回 `true`。
    pub async fn delete_if_empty(self: &Arc<Self>, caller: &Caller, session_id: &str) -> RpcResult<bool> {
        let p = anycon_protocol::SessionDeleteParams {
            session_id: session_id.to_string(),
            worktree: anycon_protocol::WorktreeDisposal::Auto,
            delete_branch: false,
        };
        match self.delete_checked(caller, p, true).await {
            Err(e) if e.stable_code() == Some(ErrorCode::NotFound) => Ok(true),
            r => r,
        }
    }

    /// 收掉会话的 agent 进程，做法和 `sweep` 里的 idle 回收一样：摘掉 driver、在后台关闭、把关闭前报告的 resume 信息记下来，
    /// 下一次 `send` 用它续接同一个 agent 会话。返回时进程已经关完（或关闭超时，见 [`RetireOutcome::Unconfirmed`]），结果见 [`RetireOutcome`]。
    ///
    /// 没有 driver 但有关闭记录（`closing`，不论还在关还是已经关完）：等它（有上限）并按它的 `exited` 回答 `Retired` / `Unconfirmed`，
    /// 不回 `Skipped(NoProcess)`。关闭超时的那一次说过「可能还活着」，之后再问不能变成「没有进程」。
    /// 流程收尾另记下拦住它的关闭句柄。人确认进程后恢复（docs/spec/daemon.md § 30.10），恢复的事务提交时清掉
    /// 同一个旧句柄，后续收尾可以继续。其间新启动的进程和后续的关闭照常复核。
    ///
    /// 跳过的情况（[`RetireSkip`]）：会话不存在 / 没有进程也没有关闭记录；有 turn 在跑（收进程等于打断它，要停 turn 用 `cancel`）；
    /// 有插话在途（摘掉 driver 会推进代号，等插话结果的积压消息就再也等不到了）；agent 不能续接（进程是这段对话唯一的一份，
    /// 收掉就丢了）；有后台任务在跑而 `force` 为假（收进程会连后台任务一起杀掉）。`force` 为真时后台任务照样被杀
    /// （调度器确定这一步已经做完时用）。共享进程的 agent（ACP 一类）和 idle 回收走同一条路：`shutdown_driver` 自己处理。
    ///
    /// 运行的 worktree 上，进程摘掉到确认没了（或超时）这段时间登记一次排空：`wt_begin_git` 拒绝，等着的会话不交接。
    /// 最坏要等多久：前一个还没关完的进程（最多 [`SHUTDOWN_TIMEOUT`]）加上这个进程的关闭（最多 [`SHUTDOWN_TIMEOUT`]）。
    /// 调用方不能在持有清单锁（`todo_lock`）或会话锁时 await 它。
    pub async fn retire_agent(self: &Arc<Self>, sid: &str, force: bool) -> RetireOutcome {
        self.retire_agent_inner(sid, force, None).await
    }

    /// 流程收尾用的回收，保留未确认退出的句柄，供人的恢复操作确认。
    pub(crate) async fn retire_agent_for_flow(
        self: &Arc<Self>,
        sid: &str,
        run_id: &str,
        turn: Option<u64>,
    ) -> RetireOutcome {
        self.retire_agent_inner(sid, true, Some((run_id, turn))).await
    }

    /// 清单锁 → 会话锁 → 恢复事务。提交后，在同一把会话锁里消除已经由人确认的旧关闭记录。
    pub(crate) async fn with_flow_exit_confirmation<T, E>(
        &self,
        sid: &str,
        resume: impl std::future::Future<Output = Result<Option<T>, E>>,
    ) -> Result<Option<T>, E> {
        let Ok(sess) = self.get(sid) else { return resume.await };
        let mut st = sess.st.lock().await;
        let result = resume.await;
        if matches!(result, Ok(Some(_))) {
            if let Some(old) = st.flow_exit_unconfirmed.take() {
                if st.closing.as_ref().is_some_and(|closing| closing.ptr_eq(&old)) {
                    st.closing = None;
                }
            }
        }
        result
    }

    async fn retire_agent_inner(
        self: &Arc<Self>,
        sid: &str,
        force: bool,
        flow_closeout: Option<(&str, Option<u64>)>,
    ) -> RetireOutcome {
        let Ok(sess) = self.get(sid) else { return RetireOutcome::Skipped(RetireSkip::NoSession) };
        let (closing, gen, drain) = {
            let mut st = sess.st.lock().await;
            if st.deleted {
                return RetireOutcome::Skipped(RetireSkip::NoSession);
            }
            if let Some((run_id, turn)) = flow_closeout {
                // 收尾观察之后，可能已经收下人的消息或结束了另一轮。和 send 用同一把锁复核（§ 30.8）。
                if self.flow_view_of(&st).busy_without_background {
                    return RetireOutcome::Skipped(RetireSkip::FlowChanged);
                }
                let current = self.d.store.flow_run_get(run_id).await;
                if !matches!(current, Ok(Some(r)) if crate::flows::run_store::run_unfinished(r.status)
                    && !r.pause.as_ref().is_some_and(|p| p.seq == st.row.flow_run.as_ref().map(|f| f.seq) && crate::flows::exec::closeout_suspended(p)))
                {
                    return RetireOutcome::Skipped(RetireSkip::FlowChanged);
                }
                let newest = self.d.store.session_turns_desc(sid, 1).await;
                if !matches!(newest, Ok(turns) if turns.first().map(|t| t.turn_id) == turn) {
                    return RetireOutcome::Skipped(RetireSkip::FlowChanged);
                }
            }
            if st.driver.is_none() {
                // 进程已经被别处摘掉（空闲回收、取消后的宽限、更早的一次 `retire_agent`），关闭还在做、或者做完了但没确认：
                // 照实回答，不能说「没有进程」让调用方当作可以放心动工作区
                let Some(closing) = st.closing.clone() else {
                    return RetireOutcome::Skipped(RetireSkip::NoProcess);
                };
                drop(st);
                if closing.clone().await.exited {
                    return RetireOutcome::Retired;
                }
                if flow_closeout.is_some() {
                    sess.st.lock().await.flow_exit_unconfirmed = Some(closing);
                }
                return RetireOutcome::Unconfirmed;
            }
            if st.turn.is_some() {
                return RetireOutcome::Skipped(RetireSkip::TurnRunning);
            }
            if st.interjecting > 0 || st.interjection_after_turn.is_some() {
                return RetireOutcome::Skipped(RetireSkip::InterjectionInFlight);
            }
            if st.background_tasks > 0 && !force {
                return RetireOutcome::Skipped(RetireSkip::BackgroundTasks);
            }
            if !self.d.agents.info(&st.row.agent).is_some_and(|i| i.capabilities.resume) {
                return RetireOutcome::Skipped(RetireSkip::NoResume);
            }
            let had_tasks = st.background_tasks > 0;
            let Some(d) = self.detach_driver(&mut st).await else {
                return RetireOutcome::Skipped(RetireSkip::NoProcess);
            };
            let closing = self.retire_tracked(&mut st, d);
            // 运行的 worktree：进程确认没了之前 daemon 不在里面做 git 操作（排空；任务是独立的，这个调用被丢掉也不会漏）
            let drain = st.run_cell().cloned().map(|cell| {
                cell.drain_begin();
                self.spawn_drain(cell, closing.clone())
            });
            if had_tasks {
                // 后台任务随进程没了：客户端看到的数量和调度器都要更新
                self.notify_changed(&st);
                self.wake_run(&st);
            }
            (closing, st.driver_gen, drain)
        };
        let closed = closing.clone().await;
        // 排空结束（计数已减、调度器已叫醒）之后才返回：调用方接着做 git 操作时不会撞上自己的排空
        if let Some(h) = drain {
            let _ = h.await;
        }
        // 旧进程关闭前报告的 resume 信息要存下来（下次 send 用它 resume）
        if let Some(r) = closed.resume {
            let mut st = sess.st.lock().await;
            if st.driver_gen == gen && adopt_closing_resume_if_same_session(&mut st, r) {
                self.persist(&st).await;
            }
        }
        if closed.exited {
            RetireOutcome::Retired
        } else {
            if flow_closeout.is_some() {
                sess.st.lock().await.flow_exit_unconfirmed = Some(closing);
            }
            RetireOutcome::Unconfirmed
        }
    }

    /// daemon 自己要在运行的 worktree 里做 git 工作（提交、重置）：只有什么都不忙、也没有会话拥有这个 worktree 的 turn 时才占上
    /// `kind`（一次临界区，返回 `true`）；否则返回 `false`，什么都没改。占着期间新的 turn 排队等（`send` 照常收下，状态是 `queued`）。
    /// 用完必须调 [`Sessions::wt_end_git`]（运行自己的 pass 用 `wt_end_flow_git`），确保把 worktree 交给排头的会话。
    /// 叶子锁，不跨 `.await`。
    pub fn wt_begin_git(&self, cell: &WtCell, kind: WtBusy) -> bool {
        cell.begin_git(kind)
    }

    /// 放开 [`Sessions::wt_begin_git`] 占的标记，叫醒这次运行，并把 worktree 交给排在最前面的会话（在后台任务里启动它的 turn）。
    pub fn wt_end_git(self: &Arc<Self>, cell: &Arc<WtCell>, kind: WtBusy) {
        self.wt_end_flow_git(cell, kind);
        self.wake_cell_run(cell);
    }

    /// 运行自己的串行 pass 放开标记并交接。由 pass 决定下次调度，避免 git 收尾失败时反复叫醒自己。
    pub(crate) fn wt_end_flow_git(self: &Arc<Self>, cell: &Arc<WtCell>, kind: WtBusy) {
        cell.release(kind);
        if let Some(next) = cell.turn_advance() {
            self.spawn_wt_handoff(cell.clone(), next);
        }
    }

    /// 叫醒这个 worktree 所属的运行（所有权变了或空出来了，调度器要重新看一眼；不等、不取别的锁）。
    fn wake_cell_run(&self, cell: &WtCell) {
        if let Some(run) = cell.read(|r| r.run_id.clone()) {
            self.flow_signal.wake(&run);
        }
    }

    /// 会话不再要运行 worktree 的 turn（turn 结束、取消、重启、删除）：离开队列、放开所有权，所有权交给下一个并启动它。
    /// 会话的旧 agent 进程还在关闭时（`closing`）改为登记排空：下一个要等旧进程关完才交接，期间也不让别人（包括下一个自己的
    /// `send`）开 turn，否则新的一步在改文件、旧进程还在写。普通会话没有这个队列，什么也不做。
    fn wt_release_turn(self: &Arc<Self>, st: &St) {
        let Some(cell) = st.run_cell() else { return };
        self.wt_release_cell(cell, &st.row.id, st.closing.clone());
    }

    /// [`Sessions::wt_release_turn`] 的只用共享对象的一半。登记排空和起排空任务之间没有 `.await`，所以调用方的 future 被丢掉也不会漏。
    fn wt_release_cell(self: &Arc<Self>, cell: &Arc<WtCell>, sid: &str, closing: Option<ClosingFut>) {
        // 已经关完的旧进程不用排空
        match closing.filter(|c| c.peek().is_none()) {
            Some(c) => {
                cell.turn_release_draining(sid);
                self.spawn_drain(cell.clone(), c);
            }
            None => {
                let next = cell.turn_release(sid);
                self.wake_cell_run(cell);
                if let Some(next) = next {
                    self.spawn_wt_handoff(cell.clone(), next);
                }
            }
        }
    }

    /// 起一个独立的任务等旧进程关完，然后结束一次排空：计数 -1、叫醒运行、把空着的所有权交给排头的会话。
    /// 调用方先登记排空（`turn_release_draining` / `drain_begin`）。等待至多 `SHUTDOWN_TIMEOUT`（前面还接着一个旧进程就是两段），
    /// 超时也结束排空（进程没确认退出，但 daemon 不能无限期挡着 worktree）。
    fn spawn_drain(self: &Arc<Self>, cell: Arc<WtCell>, closing: ClosingFut) -> tokio::task::JoinHandle<()> {
        tokio::spawn(self.clone().wt_drain_boxed(cell, closing))
    }

    fn wt_drain_boxed(
        self: Arc<Self>,
        cell: Arc<WtCell>,
        closing: ClosingFut,
    ) -> futures::future::BoxFuture<'static, ()> {
        Box::pin(async move {
            let _ = closing.await;
            let next = cell.drain_done();
            self.wake_cell_run(&cell);
            // 交接另起任务：`retire_agent` 等这个任务结束，不该连带等下一个会话的 turn 启动
            if let Some(next) = next {
                self.spawn_wt_handoff(cell, next);
            }
        })
    }

    fn spawn_wt_handoff(self: &Arc<Self>, cell: Arc<WtCell>, next: String) {
        tokio::spawn(self.clone().wt_handoff_boxed(cell, next));
    }

    /// 显式装箱，切断 begin → end_turn → wt_release_turn → wt_handoff → try_begin → begin 的 auto-trait 递归。
    fn wt_handoff_boxed(self: Arc<Self>, cell: Arc<WtCell>, next: String) -> futures::future::BoxFuture<'static, ()> {
        Box::pin(async move { self.wt_handoff(cell, next).await })
    }

    /// `first` 已经拿到了所有权：启动它的 turn。它不想跑了就把所有权交给下一个，直到有人接手为止。
    /// 结束时无条件叫醒一次运行：所有权可能刚被放开而没有下一个会话了（交到的会话不想跑），调度器之前因为这个会话拥有
    /// worktree 而没能做的 git 操作要重试（多叫醒一次无害）。
    async fn wt_handoff(self: &Arc<Self>, cell: Arc<WtCell>, first: String) {
        #[cfg(any(test, feature = "testing"))]
        {
            let ms = self.handoff_delay_ms.load(std::sync::atomic::Ordering::Relaxed);
            if ms > 0 {
                tokio::time::sleep(Duration::from_millis(ms)).await;
            }
        }
        let mut next = Some(first);
        while let Some(sid) = next.take() {
            next = self.wt_start_owner(&cell, &sid).await;
        }
        self.wake_cell_run(&cell);
    }

    /// 会话刚被交到运行 worktree 的所有权。判断和放开所有权都在它的会话锁里做，所以不会和并发的 `send` / 取消交错：
    /// - 它已经不是所有者（交接期间被取消、删除、重启，所有权已经给了别人），或者已经有 turn、已经在等并发名额
    ///   （并发的 `send` 抢先开了 turn）：什么都不做，既不放开所有权，也不碰等待队列；
    /// - 还想跑：走正常的开 turn 路径（先拿并发名额，再 `begin`）；开了 turn 或排进并发名额的队就算接手，所有权随它；
    /// - 否则（已删除、已归档、没有待发的消息、`try_begin` 没开成）：放开所有权，交给下一个并返回它。
    async fn wt_start_owner(self: &Arc<Self>, cell: &Arc<WtCell>, sid: &str) -> Option<String> {
        let Ok(sess) = self.get(sid) else { return cell.turn_pass_on(sid) };
        let mut st = sess.st.lock().await;
        if cell.turn_owner().as_deref() != Some(sid) || st.turn.is_some() || st.queued {
            return None;
        }
        if !st.deleted && !st.row.archived && !st.backlog.is_empty() {
            self.try_begin(&sess, &mut st).await;
            if st.turn.is_some() || st.queued {
                return None;
            }
        }
        cell.turn_pass_on(sid)
    }

    /// 把 backlog 合并后交给 driver。合并按消息顺序收：附件累计超过 20 个或 20 MiB（Claude 一次请求的体积有上限）
    /// 就停，剩下的留在队列里，本 turn 结束后自动作为下一个 turn 发出；第一条总是收（单条消息的附件在 `send` 时已经核对过上限）。
    /// `cwd` 是会话现在的工作目录（agent 不原生收的附件要落到那里，ADR-44）。
    async fn dispatch(self: &Arc<Self>, st: &mut St, cwd: Option<WorkDir>) {
        if st.backlog.is_empty() {
            return;
        }
        let max_bytes = self.d.blobs.message_bytes_limit();
        let (mut count, mut bytes, mut take) = (0usize, 0u64, 0usize);
        for (i, m) in st.backlog.iter().enumerate() {
            let (n, b) = (m.attachments.len(), m.attachments.iter().map(|a| a.reference.bytes).sum::<u64>());
            if i > 0 && (count + n > MAX_ATTACHMENTS_PER_MESSAGE || bytes + b > max_bytes) {
                break;
            }
            count += n;
            bytes += b;
            take = i + 1;
        }
        let msgs: Vec<Backlog> = st.backlog.drain(..take).collect();
        let pairs: Vec<(String, u64)> = msgs.iter().map(|m| (m.content.clone(), m.ts_ms)).collect();
        // 几条消息合并成一个 turn 时，附件按消息顺序拼接（ADR-35）：原生的进 `attachments` / `attachment_paths`（一一对应），
        // 其余的随后落到工作目录、清单追加在合并后的文字末尾（ADR-44）
        let (input, place) = self.user_input(
            st,
            cwd,
            &msgs[0].message_id,
            merge_messages(&pairs),
            msgs.iter().flat_map(|m| m.attachments.iter()),
            false,
        );
        let message_ids: Vec<String> = msgs.into_iter().map(|m| m.message_id).collect();
        if let Some(t) = st.turn.as_mut() {
            t.dispatched = true;
            if t.rechecking {
                t.started_at = Instant::now();
                t.rechecking = false;
            }
            t.opening_messages = message_ids.clone();
        }
        if st
            .driver
            .as_ref()
            .is_none_or(|d| d.tx.send(DriverCmd::Send { input, retry: None, place, message_ids }).is_err())
        {
            self.fail_turn_with(st, "agent_exited", "agent command channel closed".into(), true).await;
        } else {
            let left = st.backlog.len();
            self.announce_leftover(st, left).await;
        }
    }

    /// 该会话的 agent 原生收的附件 mime（`capabilities.attachments`，现在的探测结果）。
    fn native_mimes(&self, agent: &str) -> Vec<String> {
        self.d.agents.info(agent).map(|i| i.capabilities.attachments.clone()).unwrap_or_default()
    }

    /// 组装交给 adapter 的输入：agent 原生收的附件放进 `UserInput`，其余的包成 [`PlaceJob`]（没有就是 `None`）。
    fn user_input<'a>(
        &self,
        st: &St,
        cwd: Option<WorkDir>,
        message_id: &str,
        content: String,
        attached: impl Iterator<Item = &'a Attached>,
        interject: bool,
    ) -> (UserInput, Option<PlaceJob>) {
        let native = self.native_mimes(&st.row.agent);
        let (own, other): (Vec<&Attached>, Vec<&Attached>) =
            attached.partition(|a| !workfiles::needs_placing(&a.reference.mime, &native));
        let input = UserInput {
            message_id: message_id.to_string(),
            content,
            attachments: own.iter().map(|a| a.reference.clone()).collect(),
            attachment_paths: own.iter().map(|a| a.path.clone()).collect(),
            interject,
        };
        let place = (!other.is_empty()).then(|| PlaceJob {
            session_id: st.row.id.clone(),
            cwd,
            project: st.row.project.is_some(),
            files: other.into_iter().cloned().collect(),
        });
        (input, place)
    }

    /// 会话现在的工作目录（agent 的 cwd）：scratch 目录，或项目目录——有 worktree 的会话再加上 worktree 的相对路径。
    /// 只在调用方刚复核过目录的时刻用（开 turn、插话）。解析不了（项目不见了、worktree 不是 `active` / `kept`）返回 `None`。
    fn session_cwd(&self, st: &St) -> Option<WorkDir> {
        let Some(project) = st.row.project.as_deref() else {
            let dir = self.d.workspace.scratch_path(&st.row.id).ok()?;
            self.d.workspace.check_location(&dir).ok()?;
            return Some(WorkDir { boundary: dir.clone(), cwd: dir });
        };
        let dir = match st.spawn_dir.clone() {
            Some(d) => d,
            None => self.d.workspace.project_path(project).ok()?,
        };
        self.d.workspace.check_location(&dir).ok()?;
        match st.wt_row() {
            None => Some(WorkDir { boundary: dir.clone(), cwd: dir }),
            Some(w) if matches!(w.state, WorktreeState::Active | WorktreeState::Kept) => {
                Some(WorkDir { cwd: dir.join(&w.rel_path), boundary: dir })
            }
            Some(_) => None,
        }
    }

    /// 复用进程的磁盘复核在会话锁外完成；回来后只提交同一轮、同一进程的结果。
    async fn finish_reuse(self: &Arc<Self>, sess: Arc<Session>, turn_id: u64) {
        let (project, recorded, id, wt, spawn_dir, gen) = {
            let st = sess.st.lock().await;
            if st.deleted || st.turn.as_ref().map(|turn| turn.turn_id) != Some(turn_id) {
                return;
            }
            (
                st.row.project.clone(),
                st.row.project_loc.clone(),
                st.row.id.clone(),
                st.wt_row(),
                st.spawn_dir.clone(),
                st.driver_gen,
            )
        };
        let resolved = match &project {
            Some(name) => self.resolve_opening_cwd(name, recorded.as_deref()).await.map(|(dir, _)| dir),
            None => self.d.workspace.ensure_scratch(&id).await.map_err(Into::into),
        };
        let checked = match (&project, &resolved, &wt) {
            (Some(_), Ok(dir), Some(wt)) => Some(self.verify_session_worktree(dir, wt).await),
            _ => None,
        };
        let mut st = sess.st.lock().await;
        if st.deleted
            || st.driver_gen != gen
            || st.turn.as_ref().map(|turn| turn.turn_id) != Some(turn_id)
            || st.driver.is_none()
        {
            return;
        }
        let dir = match resolved {
            Ok(dir) => dir,
            Err(failure) => {
                self.fail_opening_turn(&mut st, &failure.error).await;
                if failure.linked_problem {
                    if let Some(project) = project {
                        self.release_project_soon(project);
                    }
                }
                return;
            }
        };
        if project.is_some() && spawn_dir.is_some_and(|path| path != dir) {
            let error = err(ErrorCode::NotFound, "the project directory changed since the agent process was started");
            self.abort_turn_for_project(&mut st, &error).await;
            return;
        }
        if let Some(result) = checked {
            let error = match result {
                Err(error) => Some(error),
                Ok(check) => match wt::MissingWhy::of(check) {
                    Some(why) => Some(self.mark_worktree_missing(&mut st, why).await),
                    None => None,
                },
            };
            if let Some(error) = error {
                self.fail_opening_turn(&mut st, &error).await;
                return;
            }
        }
        let cwd = self.session_cwd(&st);
        self.dispatch(&mut st, cwd).await;
    }

    /// driver 里、送进 adapter 之前：把 agent 不原生收的附件复制进工作目录，返回要追加到文字末尾的清单（没有文字时不带开头的空行）。
    async fn place_files(&self, job: PlaceJob, text_is_empty: bool) -> Result<String, PlaceError> {
        let Some(wd) = job.cwd else {
            return Err(PlaceError::Dir("the session's working directory cannot be resolved".into()));
        };
        self.d.workspace.check_location(&wd.cwd).map_err(|error| PlaceError::Dir(error.message))?;
        let git = job.project.then(|| self.d.worktrees.git());
        let placed = self.workfiles.place(git, &wd.boundary, &wd.cwd, &job.session_id, job.files).await?;
        Ok(workfiles::note(&placed, !text_is_empty))
    }

    /// `dispatch` 之后还有消息留在队列里（附件超过了一个 turn 的上限）：告诉客户端有几条在排队。
    async fn announce_leftover(self: &Arc<Self>, st: &mut St, left: usize) {
        if left > 0 {
            let state = st.row.status;
            self.emit(st, Event::Status { state, position: None, queued_messages: Some(left as u32) }).await;
            self.notify_changed(st);
        }
    }

    async fn finish_begin(self: Arc<Self>, sess: Arc<Session>, turn_id: u64) {
        // 旧进程（重启 / idle 超时 / 出错后摘掉的）可能还在关：等它关完再 resume，
        // 同一个 agent 会话不允许两个进程同时跑；顺便拿到它关闭前报告的 resume 信息
        let closing = sess.st.lock().await.closing.clone();
        let old_resume = match closing {
            Some(c) => c.await.resume,
            None => None,
        };
        // 取拉起参数（持锁很短），拉起过程中不持锁，期间到达的消息进 backlog，最终一起合并
        let (
            agent,
            cwd_project,
            recorded_loc,
            scratch_id,
            settings,
            resume,
            fork_from,
            gen,
            has_wt,
            allow_account_switch,
        ) = {
            let mut st = sess.st.lock().await;
            if st.deleted || st.turn.as_ref().map(|t| t.turn_id) != Some(turn_id) {
                return;
            }
            st.closing = None;
            st.driver_gen += 1;
            let allow_account_switch = std::mem::take(&mut st.allow_account_switch);
            if let Some(r) = old_resume {
                adopt_closing_resume(&mut st, r);
            }
            let resume = st
                .row
                .pending_rewind
                .clone()
                .or_else(|| st.row.resume_handle())
                .filter(|_| self.d.agents.info(&st.row.agent).is_some_and(|i| i.capabilities.resume));
            // 配置在等待期间可能又变了：拉起前再复核一次
            if let Err(e) = self.recheck_settings(&st) {
                self.discard_backlog(&mut st).await;
                self.fail_turn_with(&mut st, &stable_code_str(&e), e.message.clone(), true).await;
                return;
            }
            (
                st.row.agent.clone(),
                st.row.project.clone(),
                st.row.project_loc.clone(),
                st.row.id.clone(),
                st.row.settings.clone(),
                resume,
                st.row.pending_fork.clone(),
                st.driver_gen,
                st.wt.is_some(),
                allow_account_switch,
            )
        };
        let agent_start = match (fork_from, resume) {
            (Some(source), _) => AgentStart::Fork(source),
            (None, Some(from)) => AgentStart::Resume { from, allow_account_switch },
            (None, None) => AgentStart::Fresh,
        };
        // 工作目录：项目每次都重新解析（missing / 被换成符号链接 / 按当前规则不再允许 → not_found），并且要和会话创建时
        // 记下的位置一致：解除关联后这个名字指向了别的目录，旧会话不能在新目录里续接
        let cwd: Result<_, crate::workspace::SessionProjectError> = match &cwd_project {
            Some(name) => self.resolve_opening_cwd(name, recorded_loc.as_deref()).await,
            None => self.d.workspace.ensure_scratch(&scratch_id).await.map(|d| (d, None)).map_err(Into::into),
        };
        // worktree 会话：在项目目录里的 worktree 里工作。先建（重建）它——在 `spawn_driver` 之前，agent 的启动超时之后才开始算；
        // 失败时 `prepare_worktree` 已经收尾了这个 turn
        let wt_dir: Option<PathBuf> = match (&cwd, has_wt) {
            (Ok((project_dir, _)), true) => {
                match Box::pin(self.prepare_worktree(&sess, turn_id, gen, project_dir)).await {
                    Ok(dir) => Some(dir),
                    Err(()) => return,
                }
            }
            _ => None,
        };
        let release_on_resolve = cwd.as_ref().is_err_and(|failure| failure.linked_problem);
        let result: Result<(Driver, Option<String>, PathBuf), Result<AdapterError, RpcError>> = match cwd {
            Err(failure) => Err(Err(failure.error)),
            Ok((cwd, backfill)) => {
                let spawn_cwd = wt_dir.clone().unwrap_or_else(|| cwd.clone());
                match self.spawn_driver(&scratch_id, &agent, spawn_cwd, settings, agent_start, gen).await {
                    Ok(d) => Ok((d, backfill, cwd)),
                    Err(e) => Err(Ok(e)),
                }
            }
        };
        // 进程起来之后再复核一次项目目录：解析项目和进程真正启动之间目录被换掉了，就不让它收消息
        let mut release_on_swap = false;
        let swapped_during_spawn = match (&result, &cwd_project) {
            (Ok((_, backfill, cwd)), Some(name)) => {
                let loc = backfill.as_deref().or(recorded_loc.as_deref());
                match self.resolve_opening_cwd(name, loc).await {
                    Ok((dir, _)) if dir == *cwd => None,
                    Ok(_) => Some(err(
                        ErrorCode::NotFound,
                        format!("the directory of project {name} changed while the agent process was starting"),
                    )),
                    Err(failure) => {
                        release_on_swap = failure.linked_problem;
                        Some(failure.error)
                    }
                }
            }
            _ => None,
        };
        let wt_check = if swapped_during_spawn.is_none() {
            let wt = { sess.st.lock().await.wt_row() };
            match (&result, &cwd_project, wt) {
                (Ok((_, _, dir)), Some(_), Some(wt)) => {
                    let check = self.verify_session_worktree(dir, &wt).await;
                    Some(check)
                }
                _ => None,
            }
        } else {
            None
        };
        let mut st = sess.st.lock().await;
        let still_current = !st.deleted && st.turn.as_ref().map(|t| t.turn_id) == Some(turn_id) && st.driver_gen == gen;
        match result {
            Ok((driver, _, _)) if still_current && swapped_during_spawn.is_some() => {
                let e = swapped_during_spawn.expect("checked above");
                self.retire(&mut st, driver);
                self.fail_turn_with(&mut st, &stable_code_str(&e), e.message.clone(), true).await;
                if let Some(p) = cwd_project.clone().filter(|_| release_on_swap) {
                    self.release_project_soon(p);
                }
            }
            Ok((driver, _, _)) if still_current && matches!(wt_check, Some(Err(_))) => {
                let e = wt_check.expect("checked above").unwrap_err();
                self.retire(&mut st, driver);
                self.fail_turn_with(&mut st, &stable_code_str(&e), e.message.clone(), true).await;
            }
            Ok((driver, _, _))
                if still_current
                    && wt_check
                        .as_ref()
                        .and_then(|r| r.as_ref().ok())
                        .is_some_and(|check| !matches!(check, crate::worktree::WtCheck::Ok { .. })) =>
            {
                // 进程起来的这一刻 worktree 目录被换掉 / 删掉了：不让它收消息
                self.retire(&mut st, driver);
                let why = wt::MissingWhy::of(wt_check.expect("checked above").expect("successful verification"))
                    .unwrap_or(wt::MissingWhy::Gone);
                let e = self.mark_worktree_missing(&mut st, why).await;
                self.fail_turn_with(&mut st, &stable_code_str(&e), e.message.clone(), true).await;
            }
            Ok((driver, backfill, cwd)) if still_current => {
                if let Some(loc) = backfill {
                    // 旧会话（迁移之前创建的）第一次拉起、或整个 workspace 根搬了盘：记下它现在的位置
                    st.row.project_loc = Some(loc);
                    self.persist(&st).await;
                }
                let place_cwd = WorkDir { cwd: wt_dir.clone().unwrap_or_else(|| cwd.clone()), boundary: cwd.clone() };
                st.spawn_dir = cwd_project.is_some().then_some(cwd);
                st.driver = Some(driver);
                self.dispatch(&mut st, Some(place_cwd)).await;
            }
            Ok((driver, _, _)) => {
                // 拉起期间 turn 已经结束（取消 / 超时 / 删除）：新进程没人要了
                self.retire(&mut st, driver);
            }
            Err(Ok(AdapterError::Disconnected { reason, message })) if still_current => {
                self.notice_disconnected(&mut st, reason, &message).await;
                self.end_turn(&mut st, TurnDoneReason::Cancelled, None, Some(SessionStatus::Interrupted)).await;
            }
            Err(Ok(e)) if still_current => {
                self.fail_turn(&mut st, e).await;
            }
            Err(Err(e)) if still_current => {
                // 项目解析失败：不拉起，turn 以 `not_found` 之类的稳定错误码收尾，会话进入 error，修好以后可以再发；
                // 没送出去的消息留在队列里，下一个成功的 turn 把它们和新消息按顺序一起发出
                self.fail_turn_with(&mut st, &stable_code_str(&e), e.message.clone(), true).await;
                if let Some(project) = cwd_project.filter(|_| release_on_resolve) {
                    self.release_project_soon(project);
                }
            }
            Err(_) => {}
        }
    }

    /// 会话的工作目录：项目现在的目录，加上要（重新）记下的位置（旧会话还没记过、或整个 workspace 根搬了盘）。
    /// 记过位置而现在指向别处：`not_found`，消息带原来的目录 / 说明目录换了。
    fn resolve_session_cwd(
        &self,
        project: &str,
        recorded: Option<&str>,
    ) -> Result<(PathBuf, Option<String>), RpcError> {
        let ws = &self.d.workspace;
        ws.project_location(project)?;
        let dir = ws.project_path(project)?;
        let now = ws.project_loc(project)?;
        self.check_recorded_cwd(project, recorded, dir, now)
    }

    async fn resolve_session_cwd_gated(
        &self,
        project: &str,
        recorded: Option<&str>,
    ) -> RpcResult<(PathBuf, Option<String>)> {
        self.resolve_opening_cwd(project, recorded).await.map_err(|failure| failure.error)
    }

    /// 保留真实关联问题的类型；历史位置不匹配不能回收当前项目其它会话的进程。
    async fn resolve_opening_cwd(
        &self,
        project: &str,
        recorded: Option<&str>,
    ) -> Result<(PathBuf, Option<String>), crate::workspace::SessionProjectError> {
        self.d.workspace.project_location(project)?;
        let (dir, now) = self.d.workspace.resolve_project_for_session(project).await?;
        self.check_recorded_cwd(project, recorded, dir, now).map_err(Into::into)
    }

    fn check_recorded_cwd(
        &self,
        project: &str,
        recorded: Option<&str>,
        dir: PathBuf,
        now: String,
    ) -> RpcResult<(PathBuf, Option<String>)> {
        use crate::workspace::{LocCheck, Workspace};
        let ws = &self.d.workspace;
        let Some(rec) = recorded else { return Ok((dir, Some(now))) };
        match ws.check_loc(rec, &now) {
            LocCheck::Same => Ok((dir, None)),
            LocCheck::Refresh(loc) => Ok((dir, Some(loc))),
            LocCheck::Different if rec.starts_with("linked:") => Err(err(
                ErrorCode::NotFound,
                format!(
                    "project {project} no longer points to the directory this session was created in ({}); \
                     link that directory again (any name) to continue, or start a new session",
                    Workspace::describe_loc(rec)
                ),
            )),
            LocCheck::Different => Err(err(
                ErrorCode::NotFound,
                format!(
                    "project {project} is now a different directory from the one this session was created in ({} was replaced). \
                     If you replaced it on purpose (for example restored it from a backup or cloned it again), start a new session; \
                     this session's history can still be viewed. Otherwise restore the original folder to continue",
                    Workspace::describe_loc(rec)
                ),
            )),
        }
    }

    async fn spawn_driver(
        self: &Arc<Self>,
        session_id: &str,
        agent: &str,
        cwd: PathBuf,
        settings: SessionSettings,
        start: AgentStart,
        gen: u64,
    ) -> Result<Driver, AdapterError> {
        let adapter = self
            .d
            .agents
            .adapter(agent)
            .ok_or_else(|| AdapterError::NotInstalled(format!("agent {agent} is not registered")))?;
        let info = self
            .d
            .agents
            .info(agent)
            .ok_or_else(|| AdapterError::NotInstalled(format!("agent {agent} has no probe result")))?;
        let (resume, fork_from, allow_account_switch) = match start {
            AgentStart::Fresh => (None, None, false),
            AgentStart::Resume { from, allow_account_switch } => (Some(from), None, allow_account_switch),
            AgentStart::Fork(source) if info.capabilities.fork => (None, Some(source), false),
            AgentStart::Fork(_) => return Err(AdapterError::Unsupported("agent does not support session.fork".into())),
        };
        let forking = fork_from.is_some();
        let mut req = self.d.agents.spawn_request(adapter.as_ref(), info, session_id, cwd, settings);
        req.resume = resume;
        req.fork_from = fork_from;
        req.allow_account_switch = allow_account_switch;
        let handle = adapter.spawn(req).await?;
        if let Some(pid) = handle.pid() {
            self.agent_pids.lock().unwrap().insert(session_id.to_string(), (gen, pid));
        }
        let (tx, rx) = mpsc::unbounded_channel();
        let this = self.clone();
        let sid = session_id.to_string();
        tokio::spawn(async move { driver_loop(this, sid, gen, handle, rx, forking).await });
        Ok(Driver { tx })
    }

    async fn notice_disconnected(&self, st: &mut St, reason: DisconnectReason, message: &str) {
        let code = match reason {
            DisconnectReason::Offline => "agent_disconnected",
            DisconnectReason::Unavailable => "agent_unavailable",
        };
        self.emit(
            st,
            Event::Notice {
                code: code.into(),
                level: anycon_protocol::NoticeLevel::Warning,
                message: message.into(),
                model_from: None,
                model_to: None,
                resets_at_ms: None,
            },
        )
        .await;
    }

    /// turn 因为错误无法继续（拉起失败、send 失败）：收尾为 error。
    async fn fail_turn(self: &Arc<Self>, st: &mut St, e: AdapterError) {
        let code = match &e {
            AdapterError::NotInstalled(_) => "agent_not_found",
            AdapterError::NotAuthenticated(_) => "auth_failed",
            AdapterError::UnsupportedVersion(_) => "unsupported_version",
            AdapterError::InvalidSettings { .. } => "invalid_settings",
            AdapterError::RequestRejected(_) => "agent_request_rejected",
            AdapterError::Exited(_) => "agent_exited",
            AdapterError::AgentConfig(_) => "agent_config",
            _ => "agent_error",
        };
        if matches!(
            e,
            AdapterError::NotInstalled(_) | AdapterError::NotAuthenticated(_) | AdapterError::UnsupportedVersion(_)
        ) {
            self.d.agents.reprobe_soon(&st.row.agent);
        }
        self.fail_turn_with(st, code, e.to_string(), true).await;
    }

    /// 会话真正完成了：发通知。标着 `follow_up`（完成后提醒）的会话发 `follow_up` 并消费标记——清成 false、落库，
    /// 再发一条带 `follow_up_fired` 的 `session.changed`（客户端据此弹前台 toast）。通知被去重挡掉时标记照样清。
    async fn notify_turn_finished(self: &Arc<Self>, st: &mut St) {
        let follow_up = st.row.follow_up;
        // 运行没结束时，运行里的会话不发 `turn_finished`（每一步都发会淹没别的通知）；人明确标的 `follow_up` 照发（§ 30.11）
        if !follow_up && self.flow_silenced(st).await {
            return;
        }
        self.d.notifier.turn_finished(&st.row.id, follow_up);
        if follow_up {
            st.row.follow_up = false;
            self.persist(st).await;
            let mut c = self.changed_payload(st);
            c.follow_up_fired = true;
            self.push_changed(c, true);
        }
    }

    /// 会话出错：发 `error` 通知。这一轮已经结束，出错有自己的通知，所以顺带清掉 `follow_up`（不带 `follow_up_fired`）。
    async fn notify_error(self: &Arc<Self>, st: &mut St) {
        // 运行没结束时运行里的会话不发 `error`；人标了 `follow_up` 的会话照发，和普通会话一样顺带清掉标记
        if !st.row.follow_up && self.flow_silenced(st).await {
            return;
        }
        self.d.notifier.error(&st.row.id);
        if st.row.follow_up {
            st.row.follow_up = false;
            self.persist(st).await;
            self.push_changed(self.changed_payload(st), true);
        }
    }

    /// 未派发的复用 turn 遇到暂时不可用的位置，只结束这一轮，保留进程和后台任务。
    async fn fail_opening_turn(self: &Arc<Self>, st: &mut St, error: &RpcError) {
        if !directory_unavailable(error) {
            self.fail_turn_with(st, &stable_code_str(error), error.message.clone(), true).await;
            return;
        }
        let overlaps_agent_turn = st.turn.as_ref().is_some_and(|turn| turn.overlaps_agent_turn);
        st.backlog_paused = true;
        // 权限属于仍在运行的 agent 自发轮，用户开轮失败不能替它拒绝。
        let permissions = if overlaps_agent_turn { std::mem::take(&mut st.perms) } else { Vec::new() };
        self.emit(
            st,
            Event::Error {
                code: stable_code_str(error),
                message: error.message.clone(),
                recoverable: true,
                resets_at_ms: None,
                limit_scope: None,
            },
        )
        .await;
        self.end_turn(st, TurnDoneReason::Error, None, Some(SessionStatus::Error)).await;
        self.notify_error(st).await;
        if overlaps_agent_turn {
            st.perms = permissions;
            self.begin_agent_turn(st).await;
            if st.turn.is_none() {
                self.deny_all_inner(st, "turn ended", false).await;
            } else if !st.perms.is_empty() {
                self.set_status(st, SessionStatus::WaitingPermission, None).await;
            }
        }
    }

    /// 以一个 `error` 事件收尾当前 turn（会话进入 error 状态，可以修好设置后再 send）。
    async fn fail_turn_with(self: &Arc<Self>, st: &mut St, code: &str, message: String, recoverable: bool) {
        self.emit(st, Event::Error { code: code.into(), message, recoverable, resets_at_ms: None, limit_scope: None })
            .await;
        if let Some(d) = self.detach_driver(st).await {
            self.retire(st, d);
        }
        self.end_turn(st, TurnDoneReason::Error, None, Some(SessionStatus::Error)).await;
        self.notify_error(st).await;
    }

    /// 收尾当前 turn：发 `TurnDone`、记 turn 表和用量、释放名额，然后进入 idle / 下一个 turn / 指定状态。
    async fn end_turn(
        self: &Arc<Self>,
        st: &mut St,
        reason: TurnDoneReason,
        usage: Option<anycon_protocol::Usage>,
        force_status: Option<SessionStatus>,
    ) {
        let Some(turn) = st.turn.as_ref() else { return };
        let turn_id = turn.turn_id;
        let by_agent = turn.by_agent;
        let dispatched = turn.dispatched;
        let fork_boundary = turn.fork_boundary.clone();
        let completed = matches!(reason, TurnDoneReason::Completed | TurnDoneReason::MaxTurns | TurnDoneReason::Budget);
        // 进程直接退出不等于 adapter 已经报告这一轮完成，即使退出码为 0。
        let reported_completion = completed && force_status.is_none();
        if reported_completion {
            self.confirm_opening_messages(st).await;
        }
        let turn = st.turn.as_mut().expect("ending turn is still present");
        let mut unread = std::mem::take(&mut turn.unread_interjections);
        let opening = std::mem::take(&mut turn.opening_messages);
        // 正常结束时，若有一条插话仍在 driver 的命令通道，允许当前 driver 拒收后按原顺序退回。
        // 单个 driver 顺序处理事件与命令，尚未处理的这条总是最后派发的插话。
        if reported_completion && st.interjecting != 0 && !unread.is_empty() {
            st.interjection_after_turn = unread.pop();
        }
        self.deny_all_inner(st, "turn ended", false).await;
        self.flush_text(st).await;
        for id in opening.into_iter().chain(unread) {
            self.mark_delivery_uncertain(st, id, Some(turn_id)).await;
        }
        self.emit(st, Event::TurnDone { turn_id, reason, usage: usage.clone() }).await;
        self.record_fork_point(st, turn_id, fork_boundary).await;
        let reason_s = match reason {
            TurnDoneReason::Completed => "completed",
            TurnDoneReason::Cancelled if force_status == Some(SessionStatus::Interrupted) => "interrupted",
            TurnDoneReason::Cancelled => "cancelled",
            TurnDoneReason::Error => "error",
            TurnDoneReason::MaxTurns => "max_turns",
            TurnDoneReason::Budget => "budget",
        };
        let usage_json = usage.as_ref().and_then(|u| serde_json::to_value(u).ok());
        warn_err(
            "record turn end",
            self.d.store.turn_end(&st.row.id, turn_id, now_ms(), reason_s, usage_json.as_ref()).await,
        );
        self.add_turn_usage(st, usage.as_ref());
        // 从清单派出的会话：这一轮结束了，把 agent 的最后一段话交给清单（§ 22.4）。时机和 `turn_finished` 一样：
        // 正常结束的一轮在后台任务还在跑时推迟，到推迟的通知发出（或作废）时一起交；取消、出错的立即交
        // 运行里的会话：运行自己开的轮不记这一项的 `result`（每一步的结果在执行记录里）；运行结束之后在它主线的会话里正常
        // 结束的一轮才记（§ 30.11）——记下的结果会换掉给人验收的结论，取消、出错的轮没有东西可换
        if let Some(todo_id) = st.row.todo_id.clone() {
            // 记不记都取走：下一轮没有文字时不能带出这一轮的
            let (text, truncated) = st.last_text.take();
            let run_id = st.row.flow_run.as_ref().map(|f| f.run_id.clone());
            let records = match &run_id {
                None => true,
                Some(run) => completed && self.flow_takes_follow_ups(st, run).await,
            };
            if records {
                st.pending_results.push(crate::todo_dispatch::PendingResult { turn: turn_id, text, truncated, run_id });
                // 在结果记进「经过」之前，这一项的 `activity` 算 `working`（§ 22.3）
                self.todo_signal.hold(&st.row.id);
                if !(completed && st.background_tasks > 0) {
                    self.release_pending_results(st);
                }
            } else {
                // 之前那一轮的结果还没记下（推迟着，或者在队列里：进程退出时摘进程的一步已经交出去了）：这一轮不记，
                // 不能丢掉读写次数，那条结果记下时要带上。推迟着的也在这时交出，时机同记结果的一轮
                if !self.todo_signal.is_held(&st.row.id) {
                    self.todo_signal.drop_state_use(&todo_id, &st.row.id);
                }
                if !(completed && st.background_tasks > 0) {
                    self.release_pending_results(st);
                }
            }
        }
        st.turn = None;
        st.delta_budgets.clear();
        self.release_slot(st);
        // 运行的 worktree：这一轮结束，所有权交给排在最前面的会话（有积压的话自己重新排到队尾，见 `requeue_for_backlog`）
        self.wt_release_turn(st);
        // 回合数 / 预算用完 = 正常结束（spec § 7.1），不是 idle；但有积压消息时还是接着跑下一个 turn
        let force_status = force_status.or_else(|| {
            (matches!(reason, TurnDoneReason::MaxTurns | TurnDoneReason::Budget) && st.backlog.is_empty())
                .then_some(SessionStatus::Ended)
        });
        // 派发后掉线可以为积压消息续接一次。拉起就离线时保留队列，等下一次 send，避免立即重试。
        if let Some(s) =
            force_status.filter(|s| *s != SessionStatus::Interrupted || !dispatched || st.backlog.is_empty())
        {
            self.set_status(st, s, None).await;
        } else if !st.backlog.is_empty() && st.interjecting == 0 {
            // 积压的消息作为下一个 turn（排在其它排队会话之后）；还有插话没有结果时等它的结果（成功 / 失败的回调会接着开）
            // 这里没有 `sess` 句柄：通过 kick 让 pump 处理——把自己放进队列
            self.requeue_for_backlog(st).await;
        } else {
            self.set_status(st, SessionStatus::Idle, None).await;
        }
        if reason == TurnDoneReason::Completed || reason == TurnDoneReason::MaxTurns || reason == TurnDoneReason::Budget
        {
            // 后台任务还在跑：活还没干完，「完成」推迟到它们都结束之后的那个 turn（daemon.md § 14）。agent 自己开的 turn
            // 只在有推迟的通知时才发——没有的话这个 turn 是已经通知过的 turn 的后续，不再打扰一次；
            // 例外是标着 `follow_up` 的会话：用户明确要了提醒，而标记发完就清，不会重复
            if st.background_tasks > 0 {
                st.finish_notify_pending = true;
            } else if st.row.follow_up && !st.backlog.is_empty() {
                // 标着 `follow_up`、还有积压的消息要接着跑：会话没完成。提醒只有一次，留给跑完积压的那一轮
            } else if !by_agent || st.finish_notify_pending || st.row.follow_up {
                st.finish_notify_pending = false;
                self.notify_turn_finished(st).await;
            }
        }
        self.persist(st).await;
    }

    /// 合并已经完成的一轮的用量，自发轮和用户轮使用相同的累计方式。
    fn add_turn_usage(&self, st: &mut St, usage: Option<&anycon_protocol::Usage>) {
        if let Some(u) = usage {
            let t = &mut st.row.usage;
            t.input_tokens += u.input_tokens.unwrap_or(0);
            t.output_tokens += u.output_tokens.unwrap_or(0);
            t.cache_read_tokens += u.cache_read_tokens.unwrap_or(0);
            t.cache_write_tokens += u.cache_write_tokens.unwrap_or(0);
            if let Some(c) = u.cost_usd {
                t.cost_usd = Some(t.cost_usd.unwrap_or(0.0) + c);
            }
        }
        st.row.usage.turns += 1;
    }

    /// 积压消息要开下一个 turn：排到队尾（FIFO 公平），由 pump 在新任务里启动。
    /// 不在这里直接 `begin`：避免 begin → finish_begin → end_turn → begin 的异步递归。
    async fn requeue_for_backlog(self: &Arc<Self>, st: &mut St) {
        if st.backlog_paused {
            // 用户消息没有派发，流程不能把 agent 自发轮的完成当成这一步成功。
            self.set_status(st, SessionStatus::Error, None).await;
            return;
        }
        let max = self.d.config.get().sessions.max_concurrent;
        let (will_wait, pos) = {
            let mut sc = self.sched.lock().unwrap();
            if !sc.queue.iter().any(|x| x == &st.row.id) {
                sc.queue.push_back(st.row.id.clone());
            }
            (!(sc.running < max && sc.queue.len() == 1), sc.position(&st.row.id).unwrap_or(1))
        };
        st.queued = true;
        if will_wait {
            self.set_status(st, SessionStatus::Queued, Some(pos)).await;
        }
        self.kick_pump();
    }

    fn release_slot(self: &Arc<Self>, st: &mut St) {
        if st.holds_slot {
            st.holds_slot = false;
            self.sched.lock().unwrap().release();
            self.kick_pump();
        }
    }

    fn kick_pump(self: &Arc<Self>) {
        tokio::spawn(self.clone().pump_boxed());
    }

    /// 显式装箱，切断 pump → begin → finish_begin → end_turn → kick_pump → pump 的 auto-trait 递归。
    fn pump_boxed(self: Arc<Self>) -> futures::future::BoxFuture<'static, ()> {
        Box::pin(async move { self.pump().await })
    }

    /// 有空闲名额就启动队首会话；然后刷新其余排队会话的位置。
    async fn pump(self: &Arc<Self>) {
        loop {
            let next = {
                let max = self.d.config.get().sessions.max_concurrent;
                let mut s = self.sched.lock().unwrap();
                if s.running < max {
                    let id = s.queue.pop_front();
                    if id.is_some() {
                        s.running += 1;
                    }
                    id
                } else {
                    None
                }
            };
            let Some(id) = next else { break };
            let Ok(sess) = self.get(&id) else {
                self.sched.lock().unwrap().release();
                continue;
            };
            let mut st = sess.st.lock().await;
            if st.deleted || !st.queued || st.turn.is_some() {
                // 状态已经变了（取消 / 删除）：名额还回去
                drop(st);
                self.sched.lock().unwrap().release();
                continue;
            }
            st.queued = false;
            st.holds_slot = true;
            if st.backlog.is_empty() {
                st.holds_slot = false;
                self.sched.lock().unwrap().release();
                // 等并发名额时消息被清掉了：不再要运行 worktree 的 turn，所有权不能留着
                self.wt_release_turn(&st);
                self.set_status(&mut st, SessionStatus::Idle, None).await;
                continue;
            }
            self.begin(&sess, &mut st).await;
        }
        // 位置变了的排队会话补发 status
        let ids: Vec<(String, u32)> =
            self.sched.lock().unwrap().queue.iter().enumerate().map(|(i, id)| (id.clone(), i as u32 + 1)).collect();
        for (id, pos) in ids {
            if let Ok(sess) = self.get(&id) {
                let mut st = sess.st.lock().await;
                if st.queued && st.row.status == SessionStatus::Queued {
                    self.set_status(&mut st, SessionStatus::Queued, Some(pos)).await;
                }
            }
        }
    }

    // ============================================================ 来自 agent 的事件

    async fn on_agent_event(self: &Arc<Self>, sid: &str, gen: u64, ev: AgentEvent) {
        let Ok(sess) = self.get(sid) else { return };
        let mut st = sess.st.lock().await;
        // 旧进程仍可能在关闭时报告误用了源会话。只处理尚未完成的同一次分叉。
        if st.deleted || (st.driver_gen != gen && !matches!(ev, AgentEvent::ForkSourceReused { .. })) {
            return;
        }
        match ev {
            AgentEvent::RewindPoint { message_id, agent_session_id, position } => {
                warn_err(
                    "record rewind point",
                    self.d.store.set_rewind_point(sid, &message_id, &agent_session_id, &position).await,
                );
            }
            AgentEvent::RewindApplied { resume } => {
                if st.row.pending_rewind.take().is_some() {
                    apply_agent_resume(&mut st, resume);
                    self.persist(&st).await;
                }
            }
            AgentEvent::Started { resume } => {
                if apply_agent_resume(&mut st, resume) {
                    self.persist(&st).await;
                }
            }
            AgentEvent::ResumeUpdated { resume } => {
                if st.row.pending_rewind.is_none()
                    && st.row.agent_session_id.as_deref() == Some(resume.agent_session_id.as_str())
                {
                    st.row.launch_args = resume.launch_args;
                    self.persist(&st).await;
                }
            }
            AgentEvent::Title(t) => {
                self.mark_first_event(&mut st).await;
                if !st.row.title_locked && !t.trim().is_empty() && t != st.row.title {
                    st.row.title = t.clone();
                    self.emit(&mut st, Event::TitleChanged { title: t }).await;
                    self.persist(&st).await;
                    self.notify_changed(&st);
                }
            }
            AgentEvent::Permission(p) => {
                self.mark_first_event(&mut st).await;
                self.confirm_opening_response(&mut st).await;
                self.on_permission(&mut st, p).await;
            }
            AgentEvent::PermissionWithdrawn { request_id } => {
                // 已经答复过 / 不认识的 id：auto_deny_one 什么都不做
                self.auto_deny_one(&mut st, &request_id, "withdrawn by the agent").await;
            }
            AgentEvent::Event(e) => {
                // `agent_input` 记的是 anycon 交给 agent 的文字，不是 agent 的输出：不算这个 turn 的第一个事件
                if !matches!(e, Event::AgentInput { .. }) {
                    self.mark_first_event(&mut st).await;
                }
                self.on_event(&mut st, e).await;
            }
            AgentEvent::InterjectionRead { message_id } => {
                // 模型读到了：不再可疑。没有 turn / 不认识的 id（重复的通知、已经收尾的 turn）什么都不做
                if let Some(turn) = st.turn.as_mut() {
                    if turn.unread_interjections.contains(&message_id) {
                        match self.d.store.confirm_message_deliveries(sid, std::slice::from_ref(&message_id)).await {
                            Ok(()) => turn.unread_interjections.retain(|m| m != &message_id),
                            Err(e) => {
                                tracing::error!(session = %sid, error = %e, "failed to confirm interjection delivery")
                            }
                        }
                    }
                }
            }
            AgentEvent::OpeningPromptRejected { message_id } => {
                // 合并派发用这批消息第一条的 id。原 turn 可以继续，整批消息等到收尾时标记。
                if let Some(turn) = st.turn.as_mut().filter(|t| t.opening_messages.first() == Some(&message_id)) {
                    turn.opening_rejected = true;
                }
            }
            AgentEvent::TurnStarted => {
                if let Some(turn) = st.turn.as_mut() {
                    turn.overlaps_agent_turn = true;
                }
                self.begin_agent_turn(&mut st).await;
            }
            AgentEvent::Background { tasks } => {
                self.on_background(&mut st, tasks).await;
            }
            AgentEvent::ForkSourceReused { source_id } => {
                if st.row.pending_fork.as_ref().is_some_and(|r| r.agent_session_id == source_id) {
                    self.on_fork_source_reused(&mut st).await;
                }
            }
            AgentEvent::Disconnected { reason, message } => {
                self.detach_driver(&mut st).await;
                self.notice_disconnected(&mut st, reason, &message).await;
                self.deny_all_inner(&mut st, &message, false).await;
                if st.turn.is_some() {
                    self.end_turn(&mut st, TurnDoneReason::Cancelled, None, Some(SessionStatus::Interrupted)).await;
                } else if st.queued || !st.backlog.is_empty() {
                    self.persist(&st).await;
                } else {
                    self.set_status(&mut st, SessionStatus::Interrupted, None).await;
                }
            }
            AgentEvent::Exited { code, error } => {
                self.on_exited(&mut st, code, error).await;
            }
        }
    }

    /// agent 自己开始了一个 turn（Claude Code 的后台任务结束后 CLI 自己跑一轮处理结果，daemon.md § 7.5）：开一个没有
    /// 用户消息的 turn，`turn_start.message_id` 为空串，结束照常是 adapter 的 `TurnDone`。已有派发的用户 turn 时合并处理；
    /// 用户 turn 尚在复核目录时，由事件处理记录重叠，等开轮结果决定是否单独跟踪自发轮。
    /// 不占并发名额：进程已经在跑，daemon 拦不住它（和后台任务一样）。
    /// 已归档的会话不跑 turn（§ 7.1）：不开，这一轮的事件照旧记在 turn 之外。
    async fn begin_agent_turn(self: &Arc<Self>, st: &mut St) {
        if st.turn.is_some() || st.driver.is_none() || st.row.archived {
            return;
        }
        // agent 自己开的 turn：daemon 拦不住它（进程是它的），所以不排队、不阻塞——所有权空着就记在它名下，
        // 被别人占着就照跑。流程的调度器每一步结束后收掉 agent 进程，避免出现这种情况（daemon.md § 30.8）
        if let Some(c) = st.run_cell() {
            c.turn_take_if_free(&st.row.id);
        }
        let turn_id = st.row.next_turn_id;
        st.row.next_turn_id += 1;
        st.saw_exit_error = false;
        st.delta_budgets.clear();
        let fork_boundary = self.fork_boundary(st);
        st.turn = Some(TurnRt {
            turn_id,
            dispatched: true,
            started_at: Instant::now(),
            first_event: true,
            cancel_requested_at: None,
            preparing: false,
            rechecking: false,
            by_agent: true,
            opening_messages: Vec::new(),
            opening_rejected: false,
            overlaps_agent_turn: false,
            unread_interjections: Vec::new(),
            fork_boundary,
        });
        self.set_status(st, SessionStatus::Running, None).await;
        self.emit(st, Event::TurnStart { turn_id, message_id: String::new() }).await;
        warn_err("record turn start", self.d.store.turn_start(&st.row.id, turn_id, "", now_ms()).await);
        self.persist(st).await;
    }

    /// adapter 报告进程里还在跑的后台任务数（daemon.md § 7.3）。降到 0 时会话才算真正空闲：空闲的会话从这时起
    /// 重新计 `idle_timeout` 和 `session_idle`，保留进程的 `ended` / `error` 也重新计时。
    async fn on_background(self: &Arc<Self>, st: &mut St, tasks: u32) {
        if st.background_tasks == tasks {
            return;
        }
        let crossed_zero = (st.background_tasks == 0) != (tasks == 0);
        st.background_tasks = tasks;
        if tasks == 0 {
            let now = Instant::now();
            st.background_drained_at = Some(now);
            match st.row.status {
                SessionStatus::Idle => {
                    st.idle_since = Some(now);
                    st.idle_notified = false;
                    st.watched_during_idle = self.d.clients.has_watchers(&st.row.id);
                }
                SessionStatus::Ended | SessionStatus::Error => st.ended_since = Some(now),
                _ => {}
            }
        } else {
            st.background_drained_at = None;
        }
        self.notify_changed(st);
        self.wake_run(st);
        // 空闲的会话还有后台任务在跑，对清单项来说就还在 `working`（§ 22.3）：任务数在 0 和非 0 之间变化时重新算
        if let (true, Some(todo_id)) = (crossed_zero, &st.row.todo_id) {
            self.todo_signal.status_changed(todo_id, &st.row.id);
        }
    }

    /// 镜像会话每次拉起 agent 都会重报说明、工具说明和给审查器的说明（空闲回收、改设置、重启之后都要重新拉起）。和这个会话最近记下的
    /// 同一种文字一样就是重复的，不再往历史里加一条；文字变了（换了分支、改了项目说明或规则）才记。回退之后重新算。
    async fn agent_input_repeated(&self, st: &mut St, ev: &Event) -> bool {
        let Event::AgentInput { kind, text, .. } = ev else { return false };
        let name = match kind {
            AgentInputKind::MirrorInstructions => "mirror_instructions",
            AgentInputKind::MirrorTools => "mirror_tools",
            AgentInputKind::MirrorReviewer => "mirror_reviewer",
            _ => return false,
        };
        let digest = |text: &str| {
            use std::hash::{Hash, Hasher};
            let mut hasher = std::collections::hash_map::DefaultHasher::new();
            text.hash(&mut hasher);
            hasher.finish()
        };
        if !st.agent_input_seen.contains_key(kind) {
            let last = match self.d.store.last_agent_input(&st.row.id, name).await {
                Ok(last) => last,
                Err(error) => {
                    tracing::warn!(session = %st.row.id, %error, "could not read the last recorded agent input");
                    None
                }
            };
            st.agent_input_seen.insert(*kind, last.as_deref().map(digest));
        }
        let now = Some(digest(text));
        let seen = st.agent_input_seen.entry(*kind).or_default();
        if *seen == now {
            return true;
        }
        *seen = now;
        false
    }

    /// dispatch 之后的第一个 agent 事件：starting → running。
    async fn mark_first_event(self: &Arc<Self>, st: &mut St) {
        let Some(t) = st.turn.as_mut() else { return };
        if t.dispatched && !t.first_event {
            t.first_event = true;
            if st.row.status == SessionStatus::Starting {
                self.set_status(st, SessionStatus::Running, None).await;
            }
        }
    }

    async fn confirm_opening_messages(&self, st: &mut St) {
        let Some(turn) = st.turn.as_mut() else { return };
        if turn.opening_rejected || turn.opening_messages.is_empty() {
            return;
        }
        match self.d.store.confirm_message_deliveries(&st.row.id, &turn.opening_messages).await {
            Ok(()) => turn.opening_messages.clear(),
            Err(error) => tracing::error!(session = %st.row.id, %error, "failed to confirm turn input delivery"),
        }
    }

    async fn confirm_opening_response(&self, st: &mut St) {
        if st.turn.as_ref().is_some_and(|turn| !turn.overlaps_agent_turn) {
            self.confirm_opening_messages(st).await;
        }
    }

    async fn on_event(self: &Arc<Self>, st: &mut St, e: Event) {
        if matches!(
            e,
            Event::TextDelta { .. } | Event::ThinkingDelta { .. } | Event::ToolCall { .. } | Event::Plan { .. }
        ) {
            self.confirm_opening_response(st).await;
        }
        match e {
            // 这些由 daemon 生成，adapter 不该发
            Event::UserMessage { .. }
            | Event::TurnStart { .. }
            | Event::Status { .. }
            | Event::Permission { .. }
            | Event::PermissionResolved { .. }
            | Event::SettingsChanged { .. }
            | Event::TitleChanged { .. }
            | Event::MessageDelivery { .. }
            | Event::Rewind { .. }
            | Event::AgentInput {
                kind: AgentInputKind::Attachments | AgentInputKind::Merged | AgentInputKind::Unknown,
                ..
            } => {
                tracing::warn!(session = %st.row.id, "adapter emitted a daemon-owned event type; dropped");
            }
            mut ev @ Event::AgentInput {
                kind: AgentInputKind::MirrorInstructions | AgentInputKind::MirrorTools | AgentInputKind::MirrorReviewer,
                ..
            } => {
                // 先按事件的大小上限截断，再和上一次记下的比
                limits::limit_event(&mut ev);
                if !self.agent_input_repeated(st, &ev).await {
                    self.emit(st, ev).await;
                }
            }
            Event::TurnDone { reason, usage, .. } => {
                if let Some(u) = &usage {
                    self.d.agents.report_usage(&st.row.agent, &u.limits);
                }
                if st.turn.as_ref().is_some_and(|turn| !turn.dispatched && turn.overlaps_agent_turn) {
                    // 自发轮先完成：只收它的输出和权限，用户消息仍在等目录复核。
                    st.turn.as_mut().expect("opening turn exists").overlaps_agent_turn = false;
                    self.deny_all_inner(st, "turn ended", false).await;
                    self.flush_text(st).await;
                    st.last_text.reset();
                    st.delta_budgets.clear();
                    self.add_turn_usage(st, usage.as_ref());
                    self.set_status(st, SessionStatus::Starting, None).await;
                    self.persist(st).await;
                    return;
                }
                if st.turn.is_some() {
                    let deferred_failed = reason == TurnDoneReason::Error
                        && (st.row.pending_fork.is_some() || st.row.pending_rewind.is_some());
                    if deferred_failed {
                        if let Some(driver) = self.detach_driver(st).await {
                            self.retire(st, driver);
                        }
                    }
                    self.end_turn(st, reason, usage, deferred_failed.then_some(SessionStatus::Error)).await;
                    if deferred_failed {
                        self.notify_error(st).await;
                    }
                    self.notify_changed(st);
                }
            }
            Event::TextDelta { text } => {
                if st.text_buf.is_empty() {
                    st.text_buf_seq = st.row.last_seq + 1;
                }
                st.text_buf.push_str(&text);
                if st.row.todo_id.is_some() {
                    st.last_text.push(&text);
                }
                let flush = st.text_buf.len() >= FTS_FLUSH_BYTES;
                self.emit(st, Event::TextDelta { text }).await;
                if flush {
                    self.flush_text(st).await;
                }
            }
            Event::TextDone {} => {
                st.last_text.done();
                self.flush_text(st).await;
                self.emit(st, Event::TextDone {}).await;
            }
            // 每个工具调用累计转发不超过 64 KiB：超出的丢弃，只补一条截断提示；最终结果在 `ToolResult` 里保留头尾
            Event::ToolOutputDelta { id, text } => {
                let verdict = st.delta_budgets.entry(id.clone()).or_default().offer(&text);
                match verdict {
                    limits::DeltaVerdict::Forward(t) => {
                        self.emit(st, Event::ToolOutputDelta { id, text: t }).await;
                    }
                    limits::DeltaVerdict::ForwardLast(t) => {
                        if !t.is_empty() {
                            self.emit(st, Event::ToolOutputDelta { id: id.clone(), text: t }).await;
                        }
                        self.emit(st, Event::ToolOutputDelta { id, text: limits::DELTA_CUT_NOTICE.to_string() }).await;
                    }
                    limits::DeltaVerdict::Drop => {}
                }
            }
            Event::ToolResult { id, output, is_error, mut detail } => {
                // 这次调用的流式输出因为超限停止过转发：在最终结果里结构化地标出来（`output` 本身仍是头尾截断的完整输出）
                if st.delta_budgets.remove(&id).is_some_and(|b| b.is_cut()) {
                    detail.get_or_insert_with(Default::default).live_output_truncated = Some(true);
                }
                self.emit(st, Event::ToolResult { id, output, is_error, detail }).await;
            }
            task @ Event::Task { .. } => self.on_task(st, task).await,
            // Notice / Activity 照常透传，不触发推送通知（daemon.md § 14）；`notice.message` 的大小上限在 `emit` 里
            ev @ (Event::Notice { .. } | Event::Activity { .. }) => {
                self.emit(st, ev).await;
            }
            Event::Error { code, message, recoverable, resets_at_ms, limit_scope } => {
                // 这两种错误说的就是进程为什么退出，随后的退出不再报一次
                if code == "agent_exited" || code == "account_switch_required" {
                    st.saw_exit_error = true;
                }
                // 限额类的恢复时间和范围照原样透传；daemon 不因为限额自动重试或排队
                self.emit(st, Event::Error { code, message, recoverable, resets_at_ms, limit_scope }).await;
                if !recoverable {
                    self.notify_error(st).await;
                }
            }
            other => {
                self.emit(st, other).await;
            }
        }
    }

    /// 一条 `task` 快照（docs/spec/daemon.md § 8.3）：按（会话，task id）节流。
    /// - 这个任务的第一条：前沿，立刻发；
    /// - 状态和上一条**发出去的**不同（尤其进入终态）：不受节流，立刻发，并作废挂着的后沿；
    /// - 同状态：离上一次发出不到 1 秒就只记下来（后来的取代先到的），窗口结束时由后沿定时器发出最新的一条；
    ///   已经过了 1 秒就立刻发；
    /// - 和最近一次收到的完全一样：丢弃（adapter 常常重复报同一份进度）。
    async fn on_task(self: &Arc<Self>, st: &mut St, mut e: Event) {
        // 先限制大小再记：节流期间留在内存里的快照也是有界的（emit 里会再过一遍，是空操作）
        limits::limit_event(&mut e);
        let Event::Task { id, status, .. } = &e else { return };
        let (id, status) = (id.clone(), *status);
        let now = Instant::now();
        enum Act {
            Emit,
            Arm { due: Duration, seq: u64 },
            Skip,
        }
        let act = if let Some(t) = st.tasks.get_mut(&id) {
            if t.snap == e {
                Act::Skip
            } else {
                t.snap = e.clone();
                let since = now.saturating_duration_since(t.last_emit);
                if status != t.emitted_status || since >= TASK_MIN_INTERVAL {
                    t.emitted_status = status;
                    t.last_emit = now;
                    t.pending = false;
                    t.timer_seq += 1;
                    t.timer_armed = false;
                    Act::Emit
                } else {
                    t.pending = true;
                    if t.timer_armed {
                        Act::Skip
                    } else {
                        t.timer_armed = true;
                        Act::Arm { due: TASK_MIN_INTERVAL - since, seq: t.timer_seq }
                    }
                }
            }
        } else {
            if st.tasks.len() >= TASKS_TRACKED_MAX {
                st.tasks.retain(|_, t| !task_status_of(&t.snap).is_terminal());
            }
            let order = st.next_task_order;
            st.next_task_order += 1;
            st.tasks.insert(
                id.clone(),
                TaskTrack {
                    snap: e.clone(),
                    emitted_status: status,
                    last_emit: now,
                    pending: false,
                    timer_seq: 0,
                    timer_armed: false,
                    order,
                },
            );
            Act::Emit
        };
        match act {
            Act::Emit => {
                self.emit(st, e).await;
            }
            Act::Arm { due, seq } => {
                let this = self.clone();
                let sid = st.row.id.clone();
                let gen = st.driver_gen;
                tokio::spawn(async move {
                    tokio::time::sleep(due).await;
                    this.flush_task(&sid, gen, &id, seq).await;
                });
            }
            Act::Skip => {}
        }
    }

    /// `task` 快照的后沿：窗口结束，发出这段时间里最新的一条。定时器是在会话锁之外睡的，醒来要重新拿锁，
    /// 并确认它仍然有效：会话还在、没有换过 agent 进程（`driver_gen`）、没有被状态变化 / 更晚的发送作废（`seq`）。
    async fn flush_task(self: &Arc<Self>, sid: &str, gen: u64, id: &str, seq: u64) {
        let Ok(sess) = self.get(sid) else { return };
        let mut st = sess.st.lock().await;
        if st.deleted || st.driver_gen != gen {
            return;
        }
        let Some(t) = st.tasks.get_mut(id) else { return };
        if t.timer_seq != seq || !t.pending {
            return;
        }
        t.pending = false;
        t.timer_armed = false;
        t.timer_seq += 1;
        t.last_emit = Instant::now();
        let e = t.snap.clone();
        self.emit(&mut st, e).await;
    }

    /// agent 进程没了：还不是终态的任务各补一条 `status = cancelled` 的快照（其余字段取最近收到的那一条，
    /// 包括还没来得及发出去的），然后忘掉所有任务。已经挂着的后沿定时器因为 `driver_gen` 变了而作废。
    async fn cancel_open_tasks(&self, st: &mut St) {
        if st.tasks.is_empty() {
            return;
        }
        let mut open: Vec<(u64, Event)> = std::mem::take(&mut st.tasks)
            .into_values()
            .filter(|t| !task_status_of(&t.snap).is_terminal())
            .map(|t| (t.order, t.snap))
            .collect();
        open.sort_by_key(|(order, _)| *order);
        for (_, mut ev) in open {
            if let Event::Task { status, .. } = &mut ev {
                *status = TaskStatus::Cancelled;
            }
            self.emit(st, ev).await;
        }
    }

    async fn on_permission(self: &Arc<Self>, st: &mut St, p: anycon_agent_api::PendingPermission) {
        let cfg_timeout = self.d.config.get().request_timeout();
        let timeout = match (p.expires_in, cfg_timeout) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        let created = now_ms();
        let expires_at_ms = timeout.map(|d| created + d.as_millis() as u64);
        self.emit(
            st,
            Event::Permission {
                request_id: p.request_id.clone(),
                kind: p.kind,
                title: p.title.clone(),
                detail: p.detail.clone(),
                options: p.options.clone(),
                expires_at_ms,
            },
        )
        .await;
        let req = PermissionRequest {
            session_id: st.row.id.clone(),
            request_id: p.request_id.clone(),
            kind: p.kind,
            title: p.title,
            detail: p.detail,
            options: p.options,
            created_at_ms: created,
            expires_at_ms,
        };
        self.perm_index.lock().unwrap().insert(req.request_id.clone(), st.row.id.clone());
        self.d.clients.broadcast(methods::PERMISSION_REQUEST, &req);
        st.perms.push(PendingPerm { req, expires_at: timeout.map(|d| Instant::now() + d) });
        if matches!(st.row.status, SessionStatus::Running | SessionStatus::Starting) {
            self.set_status(st, SessionStatus::WaitingPermission, None).await;
        } else {
            self.notify_changed(st);
        }
        self.d.notifier.permission_requested_for(&st.row.id, &p.request_id);
    }

    async fn on_exited(self: &Arc<Self>, st: &mut St, code: Option<i32>, error: Option<String>) {
        // 推进代号：这个 driver 之后的任何事件（包括通道关闭时合成的 Exited）都会被丢弃，一次退出只处理一次
        self.detach_driver(st).await;
        let failed = error.is_some() || code.is_some_and(|c| c != 0);
        // 正常退出且不支持续接的会话不能再 send，积压消息已经没有派发机会。
        if !failed && !self.d.agents.info(&st.row.agent).is_some_and(|i| i.capabilities.resume) {
            self.discard_backlog(st).await;
        }
        if st.turn.is_some() {
            let msg = error.clone().unwrap_or_else(|| format!("agent exited (code {code:?})"));
            if failed {
                if !st.saw_exit_error {
                    self.emit(
                        st,
                        Event::Error {
                            code: "agent_exited".into(),
                            message: msg,
                            recoverable: true,
                            resets_at_ms: None,
                            limit_scope: None,
                        },
                    )
                    .await;
                }
                self.end_turn(st, TurnDoneReason::Error, None, Some(SessionStatus::Error)).await;
                self.notify_error(st).await;
            } else {
                self.end_turn(st, TurnDoneReason::Completed, None, Some(SessionStatus::Ended)).await;
            }
        } else {
            // 没有 turn 在跑时 agent 自己退出了
            self.deny_all(st, "agent exited").await;
            if failed {
                if !st.saw_exit_error {
                    self.emit(
                        st,
                        Event::Error {
                            code: "agent_exited".into(),
                            message: error.unwrap_or_else(|| format!("agent exited (code {code:?})")),
                            recoverable: true,
                            resets_at_ms: None,
                            limit_scope: None,
                        },
                    )
                    .await;
                }
                self.set_status(st, SessionStatus::Error, None).await;
                self.notify_error(st).await;
            } else {
                self.set_status(st, SessionStatus::Ended, None).await;
            }
        }
        self.persist(st).await;
    }

    async fn on_fork_source_reused(self: &Arc<Self>, st: &mut St) {
        st.row.pending_fork = None;
        st.row.fork_source_reused = true;
        self.discard_backlog(st).await;
        if st.queued {
            st.queued = false;
            self.sched.lock().unwrap().remove(&st.row.id);
            self.kick_pump();
        }
        self.detach_driver(st).await;
        self.emit(
            st,
            Event::Error {
                code: FORK_SOURCE_REUSED.into(),
                message: FORK_SOURCE_REUSED_MESSAGE.into(),
                recoverable: false,
                resets_at_ms: None,
                limit_scope: None,
            },
        )
        .await;
        if st.turn.is_some() {
            self.end_turn(st, TurnDoneReason::Error, None, Some(SessionStatus::Error)).await;
        } else {
            self.set_status(st, SessionStatus::Error, None).await;
        }
        self.persist(st).await;
        self.notify_error(st).await;
    }

    /// 事件优先于命令：driver 取到插话命令时，原 turn 可能已经结束。
    async fn can_send_interjection(&self, sid: &str, gen: u64, message_id: &str) -> bool {
        let Ok(sess) = self.get(sid) else { return false };
        let st = sess.st.lock().await;
        !st.deleted
            && st.driver_gen == gen
            && st.turn.as_ref().is_some_and(|t| t.unread_interjections.iter().any(|id| id == message_id))
    }

    /// driver 报告一次**插话**送进去了（`send` 返回 `Ok`）。如果这期间 turn 已经结束、积压里有消息在等它的结果
    /// （有插话没结果时后来的消息只入队），现在可以接着开下一个 turn 了。
    ///
    /// 这条插话在派发时已经记在 turn 的 `unread_interjections` 上，等 adapter 的 `InterjectionRead` 确认；这里只收「有一条插话有结果了」。
    /// `gen` 是派发时的 driver 代号：driver 已经被摘掉（`detach` 把 `interjecting` 清零了）时，迟到的结果不碰现在的计数和 turn。
    /// 输入已经交给 adapter：把 anycon 自己加进去的文字记进历史（daemon.md § 31）。`merged` 是几条消息合并之后的全文
    /// （不含附件清单），`files_note` 是接在文字末尾的附件路径清单。只在送出成功之后调用：没送进去的不记。
    async fn on_input_sent(
        self: &Arc<Self>,
        sid: &str,
        gen: u64,
        message_ids: Vec<String>,
        merged: Option<String>,
        files_note: Option<String>,
    ) {
        // 清单接在文字后面时前面空一行；历史里只记清单本身
        let files_note = files_note.map(|n| n.trim_start_matches('\n').to_string()).filter(|n| !n.is_empty());
        if merged.is_none() && files_note.is_none() {
            return;
        }
        let Ok(sess) = self.get(sid) else { return };
        let mut st = sess.st.lock().await;
        if st.deleted || st.driver_gen != gen {
            return;
        }
        let records = [(AgentInputKind::Merged, merged), (AgentInputKind::Attachments, files_note)];
        for (kind, text) in records {
            let Some(text) = text else { continue };
            let ev =
                Event::AgentInput { kind, text, message_ids: message_ids.clone(), request_id: None, truncated: false };
            self.emit(&mut st, ev).await;
        }
    }

    async fn on_interject_done(self: &Arc<Self>, sid: &str, gen: u64) {
        let Ok(sess) = self.get(sid) else { return };
        let mut st = sess.st.lock().await;
        if st.deleted || st.driver_gen != gen {
            return;
        }
        st.interjecting = st.interjecting.saturating_sub(1);
        if let Some(id) = st.interjection_after_turn.take() {
            self.mark_delivery_uncertain(&mut st, id, None).await;
            self.persist(&st).await;
        }
        if st.turn.is_none() && st.interjecting == 0 && !st.backlog.is_empty() {
            self.requeue_for_backlog(&mut st).await;
        }
    }

    /// driver 报告一次**插话**没送进去（adapter 返回 `TurnEnded`——turn 刚结束、`turn_done` 还没被读到，或者 turn 正在取消——
    /// 或任何其它错误）。这不是 turn 失败：消息按到达顺序放回队列（排在比它晚到的消息前面），发 `status { queued_messages }`，
    /// 不 retire 进程；turn 已经结束就排队开下一个 turn，没结束就等它结束，只发一次（daemon.md § 7.5）。
    async fn on_interject_failed(self: &Arc<Self>, sid: &str, gen: u64, msg: Backlog, e: AdapterError) {
        let Ok(sess) = self.get(sid) else { return };
        let mut st = sess.st.lock().await;
        if st.deleted {
            return;
        }
        // 摘掉 driver 后不能再把旧消息插到新 turn 后面。已确认或已标记时待确认记录已删除。
        if st.driver_gen != gen {
            if self.mark_delivery_uncertain(&mut st, msg.message_id, None).await {
                self.persist(&st).await;
            }
            return;
        }
        st.interjecting = st.interjecting.saturating_sub(1);
        st.interjection_after_turn = None;
        match self.d.store.message_delivery_pending(sid, &msg.message_id).await {
            Ok(true) => {}
            result => {
                if let Err(error) = result {
                    tracing::error!(session = %sid, %error, "failed to check pending interjection delivery");
                    let turn_id = st.turn.as_ref().map(|t| t.turn_id);
                    self.mark_delivery_uncertain(&mut st, msg.message_id, turn_id).await;
                    self.persist(&st).await;
                }
                if st.turn.is_none() && st.interjecting == 0 && !st.backlog.is_empty() {
                    self.requeue_for_backlog(&mut st).await;
                }
                return;
            }
        }
        // 被拒的插话没有被 agent 接受过，不会有「送达不确定」；它退回队列，作为下一个 turn 发出
        if let Some(turn) = st.turn.as_mut() {
            turn.unread_interjections.retain(|m| m != &msg.message_id);
        }
        tracing::debug!(session = %sid, error = %e, "interjection was not delivered; queueing the message");
        let at = st.backlog.partition_point(|b| b.ord < msg.ord);
        st.backlog.insert(at, msg);
        if st.turn.is_some() {
            let (state, n) = (st.row.status, st.backlog.len() as u32);
            self.emit(&mut st, Event::Status { state, position: None, queued_messages: Some(n) }).await;
            self.notify_changed(&st);
            self.persist(&st).await;
        } else {
            self.persist(&st).await;
            // turn 已经结束（`turn_done` 先于这次失败被处理）：没人会再来取积压，现在就排队开下一个 turn
            // （和 `end_turn` 遇到积压消息时一样走 pump，不在这里直接 begin：driver → begin → driver 的递归）；
            // 还有别的插话没结果就等它们
            if st.interjecting == 0 {
                self.requeue_for_backlog(&mut st).await;
            }
        }
    }

    /// driver 报告附件没能落到工作目录（磁盘满、`.anycon/attachments` 是符号链接…）：这个 turn 以 `attachment_failed` 失败
    /// （`recoverable`，会话进入 error，修好之后可以再发）。消息已经在事件流里，但没有交给 agent；这一轮合并的几条消息都一样，
    /// 用户按提示处理后重发。
    async fn on_place_failed(self: &Arc<Self>, sid: &str, gen: u64, e: PlaceError) {
        let Ok(sess) = self.get(sid) else { return };
        let mut st = sess.st.lock().await;
        if st.deleted || st.driver_gen != gen || st.turn.is_none() {
            return;
        }
        tracing::warn!(session = %sid, error = %e, "cannot save the attachments in the working directory");
        self.fail_turn_with(&mut st, "attachment_failed", e.to_string(), true).await;
    }

    /// driver 报告 `AgentHandle::send` 失败。
    async fn on_send_failed(self: &Arc<Self>, sid: &str, gen: u64, e: AdapterError) {
        let Ok(sess) = self.get(sid) else { return };
        let mut st = sess.st.lock().await;
        if st.deleted || st.driver_gen != gen || st.turn.is_none() {
            return;
        }
        self.fail_turn(&mut st, e).await;
    }

    // ============================================================ 权限

    /// 自动拒绝全部未决请求（取消、turn 结束、agent 退出、删除）。
    async fn deny_all(self: &Arc<Self>, st: &mut St, message: &str) {
        self.deny_all_inner(st, message, true).await
    }

    async fn deny_all_inner(self: &Arc<Self>, st: &mut St, message: &str, reset_status: bool) {
        let perms = std::mem::take(&mut st.perms);
        for p in perms {
            let opt = reject_option_id(&p.req);
            self.perm_index.lock().unwrap().remove(&p.req.request_id);
            self.resolved.lock().unwrap().insert(&p.req.request_id);
            self.emit(
                st,
                Event::PermissionResolved {
                    request_id: p.req.request_id.clone(),
                    option_id: opt.clone(),
                    by_device: "daemon".into(),
                    answers: None,
                    message: None,
                },
            )
            .await;
            self.d.clients.broadcast(
                methods::PERMISSION_RESOLVED,
                PermissionResolved {
                    session_id: st.row.id.clone(),
                    request_id: p.req.request_id.clone(),
                    option_id: opt.clone(),
                    by_device: "daemon".into(),
                },
            );
            if let Some(d) = &st.driver {
                let _ = d.tx.send(DriverCmd::Respond {
                    request_id: p.req.request_id,
                    decision: PermissionDecision {
                        option_id: opt,
                        message: Some(message.to_string()),
                        ..Default::default()
                    },
                });
            }
        }
        if reset_status && st.row.status == SessionStatus::WaitingPermission && st.turn.is_some() {
            self.set_status(st, SessionStatus::Running, None).await;
        }
    }

    pub async fn respond_permission(
        self: &Arc<Self>,
        caller: &Caller,
        p: PermissionRespondParams,
    ) -> RpcResult<(String, Option<String>, Option<ModeSwitch>)> {
        let sid = self.perm_index.lock().unwrap().get(&p.request_id).cloned();
        let Some(sid) = sid else {
            if self.resolved.lock().unwrap().contains(&p.request_id)
                || self.d.store.permission_resolved(&p.request_id).await.unwrap_or(false)
            {
                return Err(err(ErrorCode::AlreadyResolved, "permission request was already resolved"));
            }
            return Err(err(ErrorCode::NotFound, format!("permission request {} not found", p.request_id)));
        };
        let sess = self.get(&sid)?;
        let (mut st, check) = self
            .lock_rechecked(&sess, |st| {
                st.perms.iter().find(|pending| pending.req.request_id == p.request_id).is_some_and(|pending| {
                    pending.req.options.iter().any(|option| {
                        p.option_id.as_deref() == Some(&option.id)
                            && matches!(
                                option.kind,
                                PermissionOptionKind::AllowOnce | PermissionOptionKind::AllowAlways
                            )
                    })
                })
            })
            .await?;
        let Some(idx) = st.perms.iter().position(|x| x.req.request_id == p.request_id) else {
            return Err(err(ErrorCode::AlreadyResolved, "permission request was already resolved"));
        };
        let req = st.perms[idx].req.clone();
        // 校验答复
        match req.kind {
            PermissionKind::Question => {
                if p.option_id.is_none() && p.answers.is_none() && p.message.is_none() {
                    return Err(err(ErrorCode::Invalid, "answers are required for a question"));
                }
                if let Some(o) = &p.option_id {
                    if !req.options.iter().any(|x| &x.id == o) {
                        return Err(err(ErrorCode::Invalid, format!("unknown option {o}")));
                    }
                }
            }
            _ => {
                let Some(o) = &p.option_id else { return Err(err(ErrorCode::Invalid, "option_id is required")) };
                if !req.options.iter().any(|x| &x.id == o) {
                    return Err(err(ErrorCode::Invalid, format!("unknown option {o}")));
                }
            }
        }
        // 同意 mode_change / plan 之后要切模式：先在消耗请求之前算好并过门禁，被拒绝就不消耗请求
        let chosen_kind = p.option_id.as_ref().and_then(|o| req.options.iter().find(|x| &x.id == o)).map(|o| o.kind);
        let allow = matches!(chosen_kind, Some(PermissionOptionKind::AllowOnce | PermissionOptionKind::AllowAlways));
        // 放行之前复核项目目录（ADR-33 第 5 条）：目录变了，这个请求改按拒绝答复 adapter，turn 以 not_found 结束，
        // 进程收掉；客户端的 `permission.respond` 得到 `not_found` 错误（请求已经被消耗：事件 `permission_resolved` 带的是拒绝选项）
        if allow {
            let problem = self.running_problem(&mut st, check).await;
            if let Some((e, whole_project)) = problem {
                let deny = reject_option_id(&req);
                st.perms.remove(idx);
                self.perm_index.lock().unwrap().remove(&p.request_id);
                self.resolved.lock().unwrap().insert(&p.request_id);
                self.emit(
                    &mut st,
                    Event::PermissionResolved {
                        request_id: p.request_id.clone(),
                        option_id: deny.clone(),
                        by_device: "daemon".into(),
                        answers: None,
                        message: None,
                    },
                )
                .await;
                self.d.clients.broadcast(
                    methods::PERMISSION_RESOLVED,
                    PermissionResolved {
                        session_id: sid.clone(),
                        request_id: p.request_id.clone(),
                        option_id: deny.clone(),
                        by_device: "daemon".into(),
                    },
                );
                if let Some(d) = &st.driver {
                    let _ = d.tx.send(DriverCmd::Respond {
                        request_id: p.request_id.clone(),
                        decision: PermissionDecision {
                            option_id: deny,
                            message: Some(e.message.clone()),
                            ..Default::default()
                        },
                    });
                }
                let mut e = e;
                if whole_project {
                    self.abort_turn_for_project(&mut st, &e).await;
                    // 带上原因，客户端据此区分「项目目录变了」和别的 `not_found`（未知的请求、找不到会话）
                    if let Some(d) = e.data.as_mut() {
                        d.reason = Some(PROJECT_DIR_CHANGED.into());
                    }
                } else {
                    // worktree 不见了 / 被换掉：只收这个会话（`reason = worktree_missing` 已经在错误里）
                    self.fail_turn_with(&mut st, &stable_code_str(&e), e.message.clone(), true).await;
                }
                return Err(e);
            }
        }
        let mode_switch = if !allow {
            None
        } else {
            match req.kind {
                PermissionKind::ModeChange => req.detail.mode.clone(),
                PermissionKind::Plan => self.plan_target_mode(&st, &req),
                _ => None,
            }
        };
        let mut new_settings = None;
        if let Some(mode) = &mode_switch {
            if let Some(info) = self.d.agents.info(&st.row.agent) {
                self.d.agents.validate_settings(
                    &st.row.agent,
                    &info,
                    &SessionSettings { mode: Some(mode.clone()), ..Default::default() },
                )?;
                // 运行没结束时，运行的会话不能经由答复切到危险模式（绕过 `set_settings` 的限制和 § 30.6）；请求仍挂着，
                // 人可以选别的选项
                if self.d.agents.is_dangerous_mode(&st.row.agent, &info, mode)
                    && self.flow_unfinished(&st).await?.unwrap_or(false)
                {
                    return Err(crate::worktree::err_reason(
                        ErrorCode::Invalid,
                        "a flow run that has not finished cannot switch its session to a dangerous mode",
                        "flow_run",
                    ));
                }
                if st.row.settings.mode.as_deref() != Some(mode.as_str()) {
                    let mut s = st.row.settings.clone();
                    s.mode = Some(mode.clone());
                    new_settings = Some(s);
                }
            }
        }
        // 消耗请求：先到先得
        st.perms.remove(idx);
        self.perm_index.lock().unwrap().remove(&p.request_id);
        self.resolved.lock().unwrap().insert(&p.request_id);
        self.emit(
            &mut st,
            Event::PermissionResolved {
                request_id: p.request_id.clone(),
                option_id: p.option_id.clone(),
                by_device: caller.device_id.clone(),
                answers: p.answers.clone(),
                message: p.message.clone(),
            },
        )
        .await;
        self.d.clients.broadcast(
            methods::PERMISSION_RESOLVED,
            PermissionResolved {
                session_id: sid.clone(),
                request_id: p.request_id.clone(),
                option_id: p.option_id.clone(),
                by_device: caller.device_id.clone(),
            },
        );
        if let Some(d) = &st.driver {
            let _ = d.tx.send(DriverCmd::Respond {
                request_id: p.request_id.clone(),
                decision: PermissionDecision {
                    by_device: Some(caller.device_id.clone()),
                    option_id: p.option_id.clone(),
                    message: p.message.clone(),
                    answers: p.answers.clone(),
                },
            });
        }
        let mut switched_to = None;
        if let Some(s) = new_settings {
            let mode = s.mode.clone().unwrap_or_default();
            let dangerous = self
                .d
                .agents
                .info(&st.row.agent)
                .is_some_and(|info| self.d.agents.is_dangerous_mode(&st.row.agent, &info, &mode));
            switched_to = Some(ModeSwitch { mode, dangerous });
            st.row.settings = s.clone();
            self.emit(&mut st, Event::SettingsChanged { settings: s.clone() }).await;
            if let Some(d) = &st.driver {
                // 进程不能热改时 adapter 会回 `restart_required`：标记，下一个 turn 前重启
                let (tx, rx) = oneshot::channel();
                if d.tx.send(DriverCmd::SetSettings { settings: s, reply: tx }).is_ok() {
                    let (sess2, gen) = (sess.clone(), st.driver_gen);
                    tokio::spawn(async move {
                        let restart = match tokio::time::timeout(SET_SETTINGS_TIMEOUT, rx).await {
                            Ok(Ok(Ok(apply))) => apply.restart_required,
                            // 失败或超时：保守起见重启
                            _ => true,
                        };
                        if restart {
                            let mut st = sess2.st.lock().await;
                            if st.driver_gen == gen {
                                st.needs_restart = true;
                            }
                        }
                    });
                }
            }
            self.persist(&st).await;
        }
        if st.perms.is_empty() && st.row.status == SessionStatus::WaitingPermission {
            self.set_status(&mut st, SessionStatus::Running, None).await;
        } else {
            self.notify_changed(&st);
        }
        Ok((sid, p.option_id, switched_to))
    }

    /// plan 被批准后会话要切到哪个模式：adapter 在 `detail.mode` 里指明的 > 进入 plan 之前的模式（不是 dangerous 才回去）
    /// > 配置的 `default_mode` > AgentInfo 标 default 的模式。当前模式不是 safe（plan）时不动。
    fn plan_target_mode(&self, st: &St, req: &PermissionRequest) -> Option<String> {
        let info = self.d.agents.info(&st.row.agent)?;
        let risk = |m: &str| info.modes.iter().find(|x| x.id == m).map(|x| x.risk);
        if let Some(m) = &req.detail.mode {
            return Some(m.clone());
        }
        let cur = st.row.settings.mode.as_deref()?;
        if risk(cur) != Some(ModeRisk::Safe) {
            return None;
        }
        // 「危险」要把配置里的 `dangerous_modes` 也算上，不能只看 adapter 标的 risk
        let not_dangerous = |m: &String| {
            risk(m).is_some_and(|r| r != ModeRisk::Safe) && !self.d.agents.is_dangerous_mode(&st.row.agent, &info, m)
        };
        let cfg_default = self.d.config.get().adapter_config(&st.row.agent).and_then(|c| c.default_mode.clone());
        st.pre_plan_mode
            .clone()
            .filter(not_dangerous)
            .or(cfg_default.filter(not_dangerous))
            .or_else(|| info.modes.iter().find(|m| m.default).map(|m| m.id.clone()).filter(not_dangerous))
    }

    pub async fn list_permissions(&self, p: PermissionListParams) -> PermissionListResult {
        let mut requests = Vec::new();
        for s in self.all() {
            if p.session_id.as_deref().is_some_and(|x| x != s.id) {
                continue;
            }
            let st = s.st.lock().await;
            requests.extend(st.perms.iter().map(|x| x.req.clone()));
        }
        requests.sort_by_key(|r| r.created_at_ms);
        PermissionListResult { requests }
    }

    // ============================================================ 取消 / 设置 / 重启

    pub async fn cancel(self: &Arc<Self>, session_id: &str) -> RpcResult<()> {
        let sess = self.get(session_id)?;
        let mut st = sess.st.lock().await;
        match st.row.status {
            SessionStatus::Queued => {
                self.sched.lock().unwrap().remove(&st.row.id);
                st.queued = false;
                self.discard_backlog(&mut st).await;
                // 先放开运行 worktree 的所有权，`set_status` 叫醒调度器时它看到的就是已经空出来的 worktree
                self.wt_release_turn(&st);
                self.set_status(&mut st, SessionStatus::Idle, None).await;
            }
            SessionStatus::Starting | SessionStatus::Running | SessionStatus::WaitingPermission => {
                self.deny_all(&mut st, "cancelled").await;
                if st.driver.is_none() || st.turn.as_ref().is_some_and(|turn| !turn.dispatched) {
                    // 尚未派发（拉起或复用前的复核）：直接收尾，后台任务核对 turn 后不再派发
                    self.discard_backlog(&mut st).await;
                    let overlaps = st.turn.as_ref().is_some_and(|turn| turn.overlaps_agent_turn);
                    self.end_turn(&mut st, TurnDoneReason::Cancelled, None, None).await;
                    if overlaps {
                        self.begin_agent_turn(&mut st).await;
                        if let Some(turn) = st.turn.as_mut() {
                            turn.cancel_requested_at = Some(Instant::now());
                        }
                        if let Some(driver) = &st.driver {
                            let _ = driver.tx.send(DriverCmd::Cancel);
                        }
                    }
                } else {
                    if let Some(t) = st.turn.as_mut() {
                        t.cancel_requested_at = Some(Instant::now());
                    }
                    if let Some(d) = &st.driver {
                        let _ = d.tx.send(DriverCmd::Cancel);
                    }
                }
            }
            _ => {
                // 没有 turn 在跑：留在队列里等下一个 turn 的消息（比如目录没恢复时被挡下的）由取消清空
                if st.turn.is_none() && !st.backlog.is_empty() {
                    self.discard_backlog(&mut st).await;
                    self.persist(&st).await;
                    self.notify_changed(&st);
                }
            }
        }
        // 没有 turn 了（排着队、或刚拿到所有权还没开始的）：不再等运行 worktree 的 turn。有 turn 的由 `end_turn` 放
        if st.turn.is_none() {
            self.wt_release_turn(&st);
        }
        Ok(())
    }

    /// 用户确认：下一次续接可以把对话交给 agent 现在登录的账号（`error` 的 `account_switch_required`，daemon.md § 7.4）。
    /// 只用一次；进程还在时没有要续接的，拒绝，免得留着在以后某次拉起时悄悄用掉。
    pub async fn allow_account_switch(&self, session_id: &str) -> RpcResult<()> {
        let sess = self.get(session_id)?;
        let mut st = sess.st.lock().await;
        if st.driver.is_some() || st.turn.is_some() {
            return Err(crate::worktree::err_reason(
                ErrorCode::Invalid,
                "the agent is running, there is nothing to resume",
                "agent_running",
            ));
        }
        st.allow_account_switch = true;
        Ok(())
    }

    /// 停下一个后台任务；turn 和别的任务照常。
    pub async fn task_stop(&self, p: SessionTaskParams) -> RpcResult<()> {
        let driver = self.task_driver(&p, true).await?;
        let (reply, rx) = oneshot::channel();
        let _ = driver.send(DriverCmd::StopTask { task_id: p.task_id, reply });
        task_reply(rx).await
    }

    /// 读一个后台命令的输出（结尾一段）。刚结束的任务也能读，agent 进程退出之后不能。
    pub async fn task_output(&self, p: SessionTaskParams) -> RpcResult<SessionTaskOutputResult> {
        let driver = self.task_driver(&p, false).await?;
        let (reply, rx) = oneshot::channel();
        let _ = driver.send(DriverCmd::TaskOutput { task_id: p.task_id, reply });
        task_reply(rx).await
    }

    /// 后台任务所在的 agent 进程。任务表跟着进程走（[`St::tasks`]），进程没了就都是 `not_found`。
    async fn task_driver(&self, p: &SessionTaskParams, running: bool) -> RpcResult<mpsc::UnboundedSender<DriverCmd>> {
        let sess = self.get(&p.session_id)?;
        let st = sess.st.lock().await;
        if !self.d.agents.info(&st.row.agent).is_some_and(|info| info.capabilities.task_control) {
            return Err(err(ErrorCode::Unsupported, "this agent's background tasks cannot be controlled one by one"));
        }
        let task = st.tasks.get(&p.task_id).filter(|t| !running || !task_status_of(&t.snap).is_terminal());
        match (task, &st.driver) {
            (Some(_), Some(driver)) => Ok(driver.tx.clone()),
            _ => Err(crate::worktree::err_reason(
                ErrorCode::NotFound,
                "the background task is no longer running",
                "task",
            )),
        }
    }

    pub async fn set_settings(
        self: &Arc<Self>,
        p: SessionSetSettingsParams,
    ) -> RpcResult<(SessionSetSettingsResult, bool)> {
        let sess = self.get(&p.session_id)?;
        let mut st = sess.st.lock().await;
        self.flow_guard(&st, FlowSessionOp::SetSettings, None).await?;
        if st.wt_busy() == Some(WtBusy::Rewinding) {
            return Err(err(ErrorCode::Busy, "the session is rewinding"));
        }
        if st.turn.is_some() || st.row.status == SessionStatus::Queued {
            return Err(err(ErrorCode::Busy, "a turn is in progress; settings are locked"));
        }
        let info =
            self.d.agents.info(&st.row.agent).ok_or_else(|| err(ErrorCode::AgentUnavailable, "agent not found"))?;
        let (mut merged, _reconciled) = Agents::merge_settings(&info, &st.row.settings, &p.settings, &p.clear);
        // `clear` 掉的 model / thinking / mode 回到默认（和 create 不传这些字段时一致），然后按清除后的完整设置重新校验
        self.d.agents.refill_cleared(&st.row.agent, &info, &mut merged, &p.clear);
        self.d.agents.validate_settings(&st.row.agent, &info, &merged)?;
        self.d.agents.validate_settings_change(&st.row.agent, &st.row.settings, &merged)?;
        let dangerous =
            merged.mode.as_deref().is_some_and(|m| self.d.agents.is_dangerous_mode(&st.row.agent, &info, m))
                && merged.mode != st.row.settings.mode;
        {
            let risk =
                |m: &Option<String>| m.as_deref().and_then(|m| info.modes.iter().find(|x| x.id == m)).map(|x| x.risk);
            let (old_r, new_r) = (risk(&st.row.settings.mode), risk(&merged.mode));
            if new_r == Some(ModeRisk::Safe) && old_r != Some(ModeRisk::Safe) {
                st.pre_plan_mode = st.row.settings.mode.clone();
            } else if new_r != Some(ModeRisk::Safe) {
                st.pre_plan_mode = None;
            }
        }
        if merged == st.row.settings {
            return Ok((SessionSetSettingsResult { settings: merged }, dangerous));
        }
        st.row.settings = merged.clone();
        if st.driver.is_none() {
            // 没有存活进程（idle 关闭 / daemon 重启 / ended）：没有 adapter 会替我们更新 `launch_args`，它是上次进程启动时
            // 的快照，里面可能还有刚被清掉的值。同步改掉，adapter 回落到它也拿不到旧值
            sync_launch_args(&mut st.row.launch_args, &merged);
            if let Some(pending) = &mut st.row.pending_rewind {
                sync_launch_args(&mut pending.launch_args, &merged);
            }
        }
        self.persist(&st).await;
        self.emit(&mut st, Event::SettingsChanged { settings: merged.clone() }).await;
        if let Some(d) = &st.driver {
            let (tx, rx) = oneshot::channel();
            let _ = d.tx.send(DriverCmd::SetSettings { settings: merged.clone(), reply: tx });
            match tokio::time::timeout(SET_SETTINGS_TIMEOUT, rx).await {
                Ok(Ok(Ok(apply))) => {
                    if apply.restart_required {
                        st.needs_restart = true;
                    }
                }
                // 失败或超时：保守起见下个 turn 前重启进程
                _ => st.needs_restart = true,
            }
        }
        self.notify_changed(&st);
        Ok((SessionSetSettingsResult { settings: merged }, dangerous))
    }

    /// 重启会话的 agent 进程（懒重启：下次 send 才拉起）。
    pub async fn restart(self: &Arc<Self>, session_id: &str) -> RpcResult<()> {
        let sess = self.get(session_id)?;
        let closing = {
            let mut st = sess.st.lock().await;
            self.flow_guard(&st, FlowSessionOp::Restart, None).await?;
            check_fork_start(&st)?;
            st.scratch_copy_idle()?;
            self.deny_all(&mut st, "session restarted").await;
            let old = self.detach_driver(&mut st).await;
            // 关闭记在 `closing` 上：在它关完之前来的 send 会等着，不会同时 resume 出第二个进程。
            // 先于下面的收尾登记：`end_turn` 放开运行 worktree 的所有权时要拿到它，下一个所有者等旧进程关完才启动
            let closing = old.map(|d| self.retire_tracked(&mut st, d));
            if st.turn.is_some() {
                self.discard_backlog(&mut st).await;
                self.end_turn(&mut st, TurnDoneReason::Cancelled, None, None).await;
            } else {
                // 没有 turn（排着队、或刚拿到所有权还没开始的）：先放开运行 worktree 的所有权，再改状态
                self.wt_release_turn(&st);
                if st.row.status == SessionStatus::Queued {
                    self.sched.lock().unwrap().remove(&st.row.id);
                    st.queued = false;
                    self.set_status(&mut st, SessionStatus::Idle, None).await;
                } else if matches!(st.row.status, SessionStatus::Error | SessionStatus::Interrupted) {
                    self.set_status(&mut st, SessionStatus::Idle, None).await;
                }
            }
            st.needs_restart = false;
            closing.map(|c| (c, st.driver_gen))
        };
        if let Some((c, gen)) = closing {
            if let Some(r) = c.await.resume {
                let mut st = sess.st.lock().await;
                if st.driver_gen == gen && adopt_closing_resume_if_same_session(&mut st, r) {
                    self.persist(&st).await;
                }
            }
        }
        Ok(())
    }

    // ============================================================ 其它会话操作

    /// 历史分页。一页按**编码后字节数**封顶（192 KiB，`limits::HISTORY_PAGE_MAX`），截掉的部分留给下一页（`has_more`）；
    /// 单个事件超过上限时单独成页。旧数据库里存着的超大 `tool_result` 在读出时也一并截断。
    pub async fn history(&self, p: SessionHistoryParams) -> RpcResult<SessionHistoryResult> {
        self.get(&p.session_id)?;
        let limit = p.limit.unwrap_or(200).clamp(1, 1000);
        let (mut events, has_more) = self
            .d
            .store
            .history_page(&p.session_id, p.after_seq, p.before_seq, limit)
            .await
            .map_err(|e| err(ErrorCode::Internal, e.to_string()))?;
        if !p.rewind_events {
            for event in &mut events {
                if matches!(event.event, Event::Rewind { .. }) {
                    *event = rewind_notice(event);
                }
            }
        }
        Ok(SessionHistoryResult { events, has_more })
    }

    pub async fn rename(self: &Arc<Self>, session_id: &str, title: String) -> RpcResult<()> {
        let title = title.trim().to_string();
        if title.is_empty() || title.len() > 500 {
            return Err(err(ErrorCode::Invalid, "title must be 1-500 bytes"));
        }
        let sess = self.get(session_id)?;
        let mut st = sess.st.lock().await;
        st.row.title = title.clone();
        st.row.title_locked = true;
        self.emit(&mut st, Event::TitleChanged { title }).await;
        self.persist(&st).await;
        self.push_changed(self.changed_payload(&st), true);
        Ok(())
    }

    /// 局部更新用户标注（只改传了的字段）。不动 `updated_ms`：标注不是会话活动，不该改变「最近活跃」的排序。
    pub async fn set_marks(self: &Arc<Self>, p: anycon_protocol::SessionSetMarksParams) -> RpcResult<()> {
        let sess = self.get(&p.session_id)?;
        let mut st = sess.st.lock().await;
        if st.deleted {
            return Err(err(ErrorCode::NotFound, "session was deleted"));
        }
        let mut changed = false;
        if let Some(f) = p.follow_up {
            if st.row.follow_up != f {
                st.row.follow_up = f;
                changed = true;
            }
        }
        if changed {
            self.persist(&st).await;
            self.push_changed(self.changed_payload(&st), true);
        }
        Ok(())
    }

    /// 已读水位推到 `seq`（不超过 `last_seq`，只增不减）。重复、乱序的调用无害。不动 `updated_ms`。
    pub async fn mark_read(self: &Arc<Self>, session_id: &str, seq: u64) -> RpcResult<()> {
        let sess = self.get(session_id)?;
        let mut st = sess.st.lock().await;
        if st.deleted {
            return Err(err(ErrorCode::NotFound, "session was deleted"));
        }
        let to = seq.min(st.row.last_seq);
        if to > st.row.read_seq {
            st.row.read_seq = to;
            self.persist(&st).await;
            self.push_changed(self.changed_payload(&st), true);
        }
        Ok(())
    }

    pub async fn set_archived(self: &Arc<Self>, session_id: &str, archived: bool) -> RpcResult<()> {
        let sess = self.get(session_id)?;
        let mut st = sess.st.lock().await;
        if archived {
            self.flow_guard(&st, FlowSessionOp::Archive, None).await?;
        }
        st.scratch_copy_idle()?;
        // spec § 7.1：queued / starting / running / waiting_permission 时不能归档（先停止或答复）：归档状态下不跑 turn
        if archived
            && matches!(
                st.row.status,
                SessionStatus::Queued
                    | SessionStatus::Starting
                    | SessionStatus::Running
                    | SessionStatus::WaitingPermission
            )
        {
            return Err(err(
                ErrorCode::Busy,
                "a turn is in progress or waiting for an answer; stop it or answer first",
            ));
        }
        if st.row.archived != archived {
            st.row.archived = archived;
            // 归档不算活动（不推迟保留期清理）；取消归档算：很久以前的会话被人拿回来，下一次每小时清理不能在人用上之前就把它删掉
            if !archived {
                st.row.updated_ms = now_ms();
            }
            self.persist(&st).await;
            self.push_changed(self.changed_payload(&st), true);
            self.wake_run(&st);
        }
        Ok(())
    }

    /// 删除（保留期清理等 daemon 自己的操作）：worktree 按 `auto` 处置，不删分支。
    pub async fn delete(self: &Arc<Self>, session_id: &str) -> RpcResult<()> {
        let p = anycon_protocol::SessionDeleteParams {
            session_id: session_id.to_string(),
            worktree: anycon_protocol::WorktreeDisposal::Auto,
            delete_branch: false,
        };
        self.delete_with(&Caller::daemon(), p).await
    }

    /// 删除：事件、附件、scratch 目录一并删；agent 自己的会话文件不动。有 worktree 的会话先收进程，再按 `p.worktree` /
    /// `p.delete_branch` 处置它（git 不在会话锁里跑，daemon.md § 10.1「归档、删除、取消归档」）：被保留下来的 worktree
    /// 变成「没有会话的 worktree」（`worktrees` 行的 `session_id` 置空）。
    pub async fn delete_with(
        self: &Arc<Self>,
        caller: &Caller,
        p: anycon_protocol::SessionDeleteParams,
    ) -> RpcResult<()> {
        self.delete_checked(caller, p, false).await.map(|_| ())
    }

    /// [`Sessions::delete_with`] 的本体。`only_if_empty` 为真时，在同一次会话锁里先看会话是不是真正空的（没有 turn、没有积压的消息、
    /// 没有 agent 进程、库里没有任何用户消息），不空就什么都不动、返回 `false`：检查和标记删除在一个临界区里，人的 `send` 插不进来。
    async fn delete_checked(
        self: &Arc<Self>,
        caller: &Caller,
        p: anycon_protocol::SessionDeleteParams,
        only_if_empty: bool,
    ) -> RpcResult<bool> {
        let session_id = p.session_id.as_str();
        let sess = self.get(session_id)?;
        let todo_of_deleted = self.todo_of(session_id).await;
        let (old, closing, was_scratch, wt, attach_site, run_wt) = {
            let mut st = sess.st.lock().await;
            if st.deleted {
                return Err(err(ErrorCode::NotFound, "session was deleted"));
            }
            self.flow_guard(&st, FlowSessionOp::Delete, Some(caller)).await?;
            if only_if_empty {
                let messages: i64 =
                    sqlx::query_scalar("SELECT COUNT(*) FROM events WHERE session_id = ? AND kind = 'user_message'")
                        .bind(session_id)
                        .fetch_one(self.d.store.pool())
                        .await
                        .map_err(|e| err(ErrorCode::Internal, e.to_string()))?;
                if st.turn.is_some() || !st.backlog.is_empty() || st.driver.is_some() || messages > 0 {
                    return Ok(false);
                }
            }
            st.scratch_copy_idle()?;
            if matches!(st.wt_busy(), Some(WtBusy::Syncing | WtBusy::Archiving | WtBusy::Renaming)) {
                return Err(err(ErrorCode::Busy, "the session's worktree is busy; try again in a moment"));
            }
            // 拉起流程正在建 worktree：它建完发现会话没了会自己清理（`run_create_worktree`，按这个删除请求处置），这里不碰
            // 运行的 worktree 属于运行，删会话从不处置它（只在它已经被删掉、又没有别的会话指着的时候清掉那一行，见下面）
            let run_wt = st.wt.as_ref().filter(|c| c.read(|w| w.run_id.is_some())).map(|c| c.id().to_string());
            let wt = if st.wt.as_ref().is_some_and(|c| c.read(|w| w.run_id.is_some())) {
                None
            } else if st.wt_busy() == Some(WtBusy::Creating) {
                st.deleted_with = Some((caller.clone(), p.clone()));
                None
            } else {
                st.wt_row()
            };
            st.deleted = true;
            // 未决的权限请求要告诉所有客户端「已处理」，否则它们的审批卡片会一直挂着
            let perms = std::mem::take(&mut st.perms);
            for p in perms {
                self.perm_index.lock().unwrap().remove(&p.req.request_id);
                self.resolved.lock().unwrap().insert(&p.req.request_id);
                self.d.clients.broadcast(
                    methods::PERMISSION_RESOLVED,
                    PermissionResolved {
                        session_id: st.row.id.clone(),
                        request_id: p.req.request_id.clone(),
                        option_id: reject_option_id(&p.req),
                        by_device: "daemon".into(),
                    },
                );
            }
            self.sched.lock().unwrap().remove(&st.row.id);
            self.release_slot(&mut st);
            st.turn = None;
            st.backlog.clear();
            if occupies_slot(st.row.status) {
                self.flow_signal.capacity_changed();
            }
            self.wake_run(&st);
            // 落到工作目录的附件（ADR-44）在哪：项目会话的项目目录（worktree 会话是 worktree 的相对路径）；scratch 目录整个删，
            // worktree 还在创建（会话不可能收过消息）或不是 `active` / `kept` 的不处理
            let attach_site = st.row.project.clone().and_then(|p| match st.wt_row() {
                None => Some((p, None)),
                Some(w) if matches!(w.state, WorktreeState::Active | WorktreeState::Kept) => {
                    Some((p, Some(w.rel_path.clone())))
                }
                Some(_) => None,
            });
            // 运行的 worktree：进程用可等待的方式收（接着前面还没关完的），在会话锁里就把所有权按排空交出去——所有权要等进程
            // 确认没了才交给下一个，免得新的一步在改文件、旧进程还在写；排空任务是独立的，这个调用被丢掉也不会让已删除的会话
            // 一直占着所有权。下面等同一个关闭完成，才删附件、处置 worktree
            let run_cell = st.run_cell().cloned();
            let driver = self.detach(&mut st);
            let (old, closing) = match (&run_cell, driver) {
                (Some(_), Some(d)) => (None, Some(self.retire_tracked(&mut st, d))),
                (Some(_), None) => (None, st.closing.clone()),
                (None, d) => (d, None),
            };
            if let Some(cell) = &run_cell {
                self.wt_release_cell(cell, session_id, closing.clone());
            }
            (old, closing, st.row.project.is_none(), wt, attach_site, run_wt)
        };
        if let Some(d) = old {
            shutdown_driver(d).await;
        }
        if let Some(c) = closing {
            let _ = c.await;
        }
        if let Some((project, rel)) = attach_site {
            self.remove_placed_files(session_id, &project, rel.as_deref()).await;
        }
        if let Some(wt) = wt {
            self.dispose_worktree_of_deleted(caller, &wt, &p).await;
        }
        let blob_files =
            self.d.store.delete_session(session_id).await.map_err(|e| err(ErrorCode::Internal, e.to_string()))?;
        // 运行的 worktree 已经被删掉（`removed`），这是最后一个指着它的会话：行也删掉
        if let Some(wid) = run_wt {
            if let Ok(Some(row)) = self.d.store.get_worktree(&wid).await {
                if row.state == WorktreeState::Removed && !self.d.store.worktree_referenced(&wid).await.unwrap_or(true)
                {
                    warn_err(
                        "delete the worktree record of a removed run worktree",
                        self.d.store.delete_worktree(&wid).await,
                    );
                }
            }
        }
        // 会话的附件（`blobs/<blob_id>.<ext>`）随会话删除
        self.d.blobs.remove_files(&blob_files);
        self.workfiles.forget(&blob_files);
        if was_scratch {
            self.d.workspace.remove_scratch(session_id).await;
        }
        self.map.write().unwrap().remove(session_id);
        // 从清单派出的会话被删了：清单项重新算（§ 22.3）
        if let Some(todo_id) = &todo_of_deleted {
            self.todo_signal.status_changed(todo_id, session_id);
        }
        self.throttle.lock().unwrap().remove(session_id);
        self.d.notifier.forget(session_id);
        self.d.clients.forget_session(session_id);
        self.d.clients.broadcast(
            methods::SESSION_CHANGED,
            SessionChanged {
                session_id: session_id.to_string(),
                title: String::new(),
                status: SessionStatus::Ended,
                archived: false,
                follow_up: false,
                follow_up_fired: false,
                read_seq: 0,
                pending_permissions: 0,
                background_tasks: 0,
                updated_at_ms: now_ms(),
                last_seq: 0,
                deleted: true,
                worktree: None,
            },
        );
        Ok(true)
    }

    /// 删掉会话落到工作目录的附件：`<项目目录>[/<worktree>]/.anycon/attachments/<session_id>/`，只删这一个目录；从项目目录起逐级
    /// `openat(O_NOFOLLOW)`（[`workfiles::remove_session_dir`]，worktree 的目录那几段也一样），任何一级是符号链接就一个都不删。
    /// 出错只记 warn，不让删除会话失败。
    async fn remove_placed_files(&self, session_id: &str, project: &str, wt_rel: Option<&str>) {
        let Ok(project_dir) = self.d.workspace.project_path(project) else { return };
        let cwd = match wt_rel {
            None => project_dir.clone(),
            Some(rel) => match crate::worktree::inspect(&project_dir, rel) {
                crate::worktree::WtCheck::Ok { dir, .. } => dir,
                _ => return,
            },
        };
        let sid = session_id.to_string();
        let res = tokio::task::spawn_blocking(move || workfiles::remove_session_dir(&project_dir, &cwd, &sid)).await;
        match res {
            Ok(Ok(true)) => {
                tracing::debug!(session = %session_id, "removed the attachments saved in the working directory")
            }
            Ok(Ok(false)) => {}
            Ok(Err(e)) => {
                tracing::warn!(session = %session_id, error = %e, "cannot remove the attachments saved in the working directory")
            }
            Err(e) => tracing::warn!(session = %session_id, error = %e, "removing the saved attachments failed"),
        }
    }

    pub async fn search(&self, p: SessionSearchParams) -> RpcResult<Vec<SearchHit>> {
        if p.query.trim().is_empty() {
            return Err(err(ErrorCode::Invalid, "query is empty"));
        }
        // 项目过滤：库里同一个项目可能有几种写法，凡是和过滤条件是「同一个名字」的都算
        let projects = match &p.project {
            None => None,
            Some(filter) => {
                let known =
                    self.d.store.distinct_projects().await.map_err(|e| err(ErrorCode::Internal, e.to_string()))?;
                Some(
                    known
                        .into_iter()
                        .filter(|n| self.d.workspace.same_project_name(n, filter))
                        .collect::<Vec<String>>(),
                )
            }
        };
        self.d
            .store
            .search_in(&p.query, projects.as_deref(), p.limit.unwrap_or(20).clamp(1, 200))
            .await
            .map_err(|e| err(ErrorCode::Internal, e.to_string()))
    }

    /// scratch 会话转项目。
    pub async fn promote(self: &Arc<Self>, p: SessionPromoteParams) -> RpcResult<()> {
        let sess = self.get(&p.session_id)?;
        let name = self.d.workspace.canonical_project_name(&p.name);
        crate::workspace::validate_name(&name)?;
        // 三步，**不持会话锁去取 `Workspace` 的命名空间锁**（锁顺序见模块说明；`unlink` 持着命名空间锁逐个锁会话）：
        // ① 会话锁里检查并标 `promoting`（期间 `send` 返回 busy，不会有 turn 在 scratch 目录里开始），然后释放锁；
        let session_id = {
            let mut st = sess.st.lock().await;
            if st.deleted {
                return Err(err(ErrorCode::NotFound, "session was deleted"));
            }
            if st.row.project.is_some() {
                return Err(err(ErrorCode::Invalid, "only scratch sessions can be promoted"));
            }
            st.scratch_copy_idle()?;
            if st.promoting || st.turn.is_some() || st.row.status == SessionStatus::Queued {
                return Err(err(ErrorCode::Busy, "a turn is in progress"));
            }
            st.promoting = true;
            st.row.id.clone()
        };
        // ② 不持会话锁改名（取命名空间锁）；
        let moved = self.d.workspace.promote_scratch(&session_id, &name).await;
        // ③ 重新加锁写回。
        let old = {
            let mut st = sess.st.lock().await;
            st.promoting = false;
            moved?;
            if st.deleted {
                return Ok(());
            }
            st.row.project_loc = self.d.workspace.project_loc(&name).ok();
            st.row.project = Some(self.d.workspace.canonical_project_name(&name));
            st.row.updated_ms = now_ms();
            self.persist(&st).await;
            self.push_changed(self.changed_payload(&st), true);
            // 工作目录变了：旧进程不能继续用，下次 send 重新拉起
            self.detach_driver(&mut st).await.map(|d| self.retire_tracked(&mut st, d))
        };
        if let Some(c) = old {
            c.await;
        }
        Ok(())
    }

    // ============================================================ 统计与项目联动

    /// 每个项目的活跃会话数（非归档、非终态）。
    pub async fn active_counts(&self) -> HashMap<String, u32> {
        let mut m = HashMap::new();
        for s in self.all() {
            let st = s.st.lock().await;
            if st.row.archived || st.deleted {
                continue;
            }
            if matches!(st.row.status, SessionStatus::Ended | SessionStatus::Error | SessionStatus::Interrupted) {
                continue;
            }
            if let Some(p) = &st.row.project {
                *m.entry(p.clone()).or_insert(0) += 1;
            }
        }
        m
    }

    /// 清掉 driver 代号为 `gen` 的 agent 进程记下的 pid（更新的进程已经记了自己的就不动）。
    fn forget_agent_pid(&self, session_id: &str, gen: u64) {
        let mut m = self.agent_pids.lock().unwrap();
        if m.get(session_id).is_some_and(|(g, _)| *g == gen) {
            m.remove(session_id);
        }
    }

    /// 预览用的只读视图（docs/spec/daemon.md § 19.3）：每个会话当前的 agent 主进程 pid（进程不在了就是 `None`）和工作目录
    /// ——项目目录，worktree 会话是它的 worktree，scratch 会话是 scratch 目录。agent 进程因为空闲退出之后工作目录还在，
    /// 它起的 dev server 靠工作目录这条规则继续算在会话头上。目录尽量取 canonical 路径（和 `lsof` 报的 cwd 同一种写法）。
    pub async fn preview_targets(&self) -> Vec<crate::preview::ports::SessionTarget> {
        struct Row {
            id: String,
            project: Option<String>,
            rel_path: Option<String>,
        }
        let mut rows = Vec::new();
        for s in self.all() {
            let st = s.st.lock().await;
            if st.deleted {
                continue;
            }
            rows.push(Row {
                id: st.row.id.clone(),
                project: st.row.project.clone(),
                rel_path: st.wt.as_ref().map(|c| c.read(|w| w.rel_path.clone())),
            });
        }
        let pids = self.agent_pids.lock().unwrap().clone();
        let mut out: Vec<crate::preview::ports::SessionTarget> = rows
            .into_iter()
            .map(|r| {
                let dir = match &r.project {
                    Some(name) => self
                        .d
                        .workspace
                        .project_location(name)
                        .ok()
                        .and_then(|_| self.d.workspace.project_path(name).ok())
                        .map(|d| r.rel_path.as_deref().map_or(d.clone(), |rel| d.join(rel))),
                    None => self.d.workspace.scratch_path(&r.id).ok(),
                };
                let workdir = dir.map(|d| {
                    if self.d.workspace.check_location(&d).is_err() {
                        d
                    } else {
                        crate::sys::canonicalize(&d).unwrap_or(d)
                    }
                });
                crate::preview::ports::SessionTarget {
                    pid: pids.get(&r.id).map(|(_, p)| *p),
                    session_id: r.id,
                    workdir,
                }
            })
            .collect();
        out.sort_by(|a, b| a.session_id.cmp(&b.session_id));
        out
    }

    pub async fn counts(&self) -> (SessionCounts, u32) {
        let mut c = SessionCounts::default();
        let mut procs = 0;
        for s in self.all() {
            let st = s.st.lock().await;
            if st.driver.is_some() {
                procs += 1;
            }
            match st.row.status {
                SessionStatus::Queued => c.queued += 1,
                SessionStatus::Starting | SessionStatus::Running => c.running += 1,
                SessionStatus::WaitingPermission => c.waiting_permission += 1,
                SessionStatus::Idle => c.idle += 1,
                SessionStatus::Ended => c.ended += 1,
                SessionStatus::Error => c.error += 1,
                SessionStatus::Interrupted => {}
            }
        }
        (c, procs)
    }

    /// 项目被没结束的流程运行用着时 → `busy`（`data.reason = "flow_run"`）（§ 30.11）：运行的 worktree 和它的会话都在项目里。
    /// 改名、解除关联和移进回收站各在自己的 invalid 检查之后调一次；库读失败按用着算。
    pub async fn check_project_free_of_runs(&self, project: &str) -> RpcResult<()> {
        let used = match self.d.store.flow_active_projects().await {
            Ok(list) => list.iter().any(|p| self.d.workspace.same_project_name(p, project)),
            Err(e) => {
                tracing::warn!(error = %e, "cannot read the projects of unfinished flow runs");
                true
            }
        };
        if used {
            return Err(crate::worktree::err_reason(
                ErrorCode::Busy,
                "a flow run that has not finished uses the project",
                "flow_run",
            ));
        }
        Ok(())
    }

    /// 项目上是否有进行中 / 活着进程 / 正在跑 git 操作的会话（回收前的保护）。没结束的流程运行用着项目另由
    /// [`Sessions::check_project_free_of_runs`] 查。
    pub async fn project_busy(&self, project: &str) -> bool {
        for s in self.all() {
            let st = s.st.lock().await;
            // 会话的 git 忙标记也算忙：同步 base / 归档处置 / 删 worktree 进行中，项目目录不能被挪走
            if st.row.project.as_deref().is_some_and(|p| self.d.workspace.same_project_name(p, project))
                && (st.turn.is_some()
                    || st.driver.is_some()
                    || st.row.status == SessionStatus::Queued
                    || st.wt_busy().is_some())
            {
                return true;
            }
        }
        false
    }

    /// 有进行中会话（正在跑 turn，或 queued / starting / running / waiting_permission）的 agent id。
    /// 周期探测据此跳过这些 agent，不在会话进行时去探它们。
    pub async fn busy_agents(&self) -> HashSet<String> {
        let mut out = HashSet::new();
        for s in self.all() {
            let st = s.st.lock().await;
            if st.deleted {
                continue;
            }
            if st.turn.is_some()
                || st.background_tasks != 0
                || matches!(
                    st.row.status,
                    SessionStatus::Queued
                        | SessionStatus::Starting
                        | SessionStatus::Running
                        | SessionStatus::WaitingPermission
                )
            {
                out.insert(st.row.agent.clone());
            }
        }
        out
    }

    /// 项目上有没有进行中（queued / starting / running / waiting_permission）的会话（解除关联前的保护）。没结束的流程运行用着项目另由
    /// [`Sessions::check_project_free_of_runs`] 查。
    pub async fn project_running(&self, project: &str) -> bool {
        for s in self.all() {
            let st = s.st.lock().await;
            if st.row.project.as_deref().is_some_and(|p| self.d.workspace.same_project_name(p, project))
                && matches!(
                    st.row.status,
                    SessionStatus::Queued
                        | SessionStatus::Starting
                        | SessionStatus::Running
                        | SessionStatus::WaitingPermission
                )
            {
                return true;
            }
        }
        false
    }

    /// 收尾一个项目上的全部会话（`workspace.unlink` 之后，或者发现关联目录被换了 / 按当前规则不再允许）。
    /// 循环到收干净：
    /// - 还在跑 turn 的（检查之后、登记删掉之前才开始的）：**取消**，下一轮它收尾以后再关进程；
    /// - 空闲的会话：把 agent 进程关掉。活着的空闲进程会直接收下一条消息、绕过项目解析，所以必须收；
    /// - 每一轮之间的缝隙里新开始的 turn 也会在下一轮被看到；之后才开始的 turn 在 `begin` 里复核项目，起不来。
    pub async fn release_project(self: &Arc<Self>, project: &str) {
        let deadline = Instant::now() + RELEASE_DEADLINE;
        loop {
            let mut pending = false;
            for s in self.all() {
                let (cancel_id, closing) = {
                    let mut st = s.st.lock().await;
                    if !st.row.project.as_deref().is_some_and(|p| self.d.workspace.same_project_name(p, project)) {
                        continue;
                    }
                    if st.turn.is_some() || st.row.status == SessionStatus::Queued {
                        pending = true;
                        (Some(st.row.id.clone()), None)
                    } else if st.driver.is_some() {
                        (None, self.detach_driver(&mut st).await.map(|d| self.retire_tracked(&mut st, d)))
                    } else {
                        continue;
                    }
                };
                if let Some(id) = cancel_id {
                    if let Err(e) = self.cancel(&id).await {
                        tracing::warn!(session = %id, error = %e.message, "cannot cancel a turn in a released project");
                    }
                }
                if let Some(c) = closing {
                    c.await;
                }
            }
            if !pending {
                return;
            }
            if Instant::now() >= deadline {
                tracing::warn!(project = %project, "some turns in a released project did not stop in time");
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// 项目里有会话还在工作时 → `busy`（`data.reason = "sessions_running"`）（`workspace.trash` 前的保护）：turn、排队、插话、后台任务、
    /// 后台任务刚结束的宽限、worktree 的 git 操作。只是进程还活着的空闲会话不算，由 [`Sessions::release_idle_project`] 收掉。
    pub async fn check_project_idle(&self, project: &str) -> RpcResult<()> {
        for s in self.all() {
            let st = s.st.lock().await;
            if st.row.project.as_deref().is_some_and(|p| self.d.workspace.same_project_name(p, project))
                && self.is_working(&st)
            {
                return Err(project_sessions_running());
            }
        }
        Ok(())
    }

    /// 会话是不是还在工作（见 [`Sessions::check_project_idle`]）。调用方拿着会话锁。
    fn is_working(&self, st: &St) -> bool {
        self.flow_view_of(st).busy
            || matches!(
                st.row.status,
                SessionStatus::Queued
                    | SessionStatus::Starting
                    | SessionStatus::Running
                    | SessionStatus::WaitingPermission
            )
            || st.wt_busy().is_some()
    }

    /// 收掉项目里空闲的 agent 进程，等它们关完（`workspace.trash` 移走目录之前：进程的 cwd 在项目里，Windows 上还会让移动失败）。
    /// 和 `sweep` 的空闲回收一样记下 resume 信息，项目恢复之后会话可以接着用。不打断还在工作的会话：等关闭期间
    /// 又开始工作的 → `busy`，同 [`Sessions::check_project_idle`]。
    pub async fn release_idle_project(self: &Arc<Self>, project: &str) -> RpcResult<()> {
        let mut closings: Vec<(Arc<Session>, ClosingFut, u64)> = Vec::new();
        for s in self.all() {
            let mut st = s.st.lock().await;
            if !st.row.project.as_deref().is_some_and(|p| self.d.workspace.same_project_name(p, project))
                || self.is_working(&st)
            {
                continue;
            }
            if let Some(d) = self.detach_driver(&mut st).await {
                let closing = self.retire_tracked(&mut st, d);
                closings.push((s.clone(), closing, st.driver_gen));
            }
        }
        // 关闭各自在后台进行，这里依次等，总时长是最慢的那一个
        for (sess, closing, gen) in closings {
            if let Some(r) = closing.await.resume {
                let mut st = sess.st.lock().await;
                if st.driver_gen == gen && adopt_closing_resume_if_same_session(&mut st, r) {
                    self.persist(&st).await;
                }
            }
        }
        if self.project_busy(project).await {
            return Err(project_sessions_running());
        }
        Ok(())
    }

    /// 项目改名之前（`workspace.rename`）：项目没被没结束的流程运行用着（[`Sessions::check_project_free_of_runs`]），并且检查项目里没有 turn / 进程 / 排队 / git 操作在跑（和 [`Sessions::project_busy`]
    /// 一样，但检查和标记是一个整体，之后才开始的 turn 进不来），并给项目里有 worktree 的会话标 `WtBusy::Renaming`。
    /// 返回被标的 worktree id（同一个 worktree 只标一次）；之后必须调 [`Sessions::finish_project_rename`]（改名成功）或 [`Sessions::abort_project_rename`]（失败）。
    pub async fn begin_project_rename(&self, project: &str) -> RpcResult<Vec<String>> {
        self.check_project_free_of_runs(project).await?;
        // 检查要看每个会话自己的 turn / 进程 / 排队，且检查和标记必须在同一把会话锁里（之后才开始的 turn 进不来），
        // 所以这里仍然逐会话走；只是标记落在 worktree 的共享对象上（同一个对象只标一次，别的会话看到我们自己标的不算忙）
        let mut marked: Vec<Arc<wt_cell::WtCell>> = Vec::new();
        for s in self.all() {
            let st = s.st.lock().await;
            if !st.row.project.as_deref().is_some_and(|p| self.d.workspace.same_project_name(p, project)) {
                continue;
            }
            let ours = st.wt.as_ref().is_some_and(|c| marked.iter().any(|m| Arc::ptr_eq(m, c)));
            // 忙标记的检查和占用是共享对象上的一次操作；没有 worktree 的会话只看自己的标记
            let mut busy = st.turn.is_some() || st.driver.is_some() || st.row.status == SessionStatus::Queued;
            if !busy && !ours {
                match st.wt.clone() {
                    Some(cell) => match cell.try_claim(WtBusy::Renaming) {
                        Ok(()) => marked.push(cell),
                        Err(_) => busy = true,
                    },
                    None => busy = st.wt_busy().is_some(),
                }
            }
            if busy {
                drop(st);
                for m in marked {
                    m.release(WtBusy::Renaming);
                }
                return Err(err(ErrorCode::Busy, "the project has running sessions"));
            }
        }
        Ok(marked.iter().map(|c| c.id().to_string()).collect())
    }

    /// [`Sessions::begin_project_rename`] 之后改名没成功：放开标记。
    pub async fn abort_project_rename(&self, ids: &[String]) {
        for id in ids {
            if let Some(cell) = self.wt_cells.get(id) {
                cell.release(WtBusy::Renaming);
            }
        }
    }

    /// 项目改名成功之后：worktree 的登记行改名 → **先 `git worktree repair`**（worktree 的 `.git` 文件和主仓库里的记录都是绝对路径）→
    /// 才让会话看到新名字、放开 `Renaming` 标记（不留「已改名、还没 repair」的窗口）；repair 失败只记 warn，
    /// 会话的指针核对会提示用户运行 `git worktree repair`。更新会话的 project 和记着的位置（根目录下的项目 `folder:<新名字>`；
    /// 关联项目的位置不变，因为目录没动）。
    pub async fn finish_project_rename(self: &Arc<Self>, ids: &[String], from: &str, to: &str) {
        let to = self.d.workspace.canonical_project_name(to);
        // worktree 的登记行（含没有会话的）也跟着改名
        let loc = self.d.workspace.project_loc(&to).ok();
        let renamed_rows = self.d.worktrees.rename_project_rows(from, &to, loc.as_deref()).await;
        self.d.worktrees.repair_project(&to).await;
        // 内存里活着的每个 worktree 对象（会话持有的，和只有流程的执行器持有的）按行 id 改项目名和位置。只改这两项：它们是唯一
        // 先写库的字段；状态、目录身份、`.git` 指针都是先改内存再写库，用库里的整行覆盖可能把刚改的状态换回旧的
        for cell in self.wt_cells.live() {
            if let Some(row) = renamed_rows.iter().find(|r| r.id == cell.id()) {
                cell.set_location(&row.project, row.project_loc.clone());
            }
        }
        for s in self.all() {
            let mut st = s.st.lock().await;
            if st.row.project.as_deref().is_some_and(|p| self.d.workspace.same_project_name(p, from)) {
                st.row.project = Some(to.clone());
                if let Some(loc) = &loc {
                    st.row.project_loc = Some(loc.clone());
                }
                if let Some(cell) = &st.wt {
                    if ids.iter().any(|i| i == cell.id()) {
                        cell.release(WtBusy::Renaming);
                    }
                }
                self.persist(&st).await;
            }
        }
        // 没找到的（会话在改名期间被删了）：标记随会话一起没了，不用处理
    }

    /// 一个目录刚被（重新）关联为项目 `name`：之前在**同一个目录**里创建、而它们的项目名现在已经不指向那里的会话
    /// （解除关联之后换了个名字关联回来）跟着改成新名字，这样同一个目录用任何名字关联回来，旧会话都能继续。
    /// 项目名现在仍然指向同一个目录的会话不动。返回改了多少个。
    pub async fn adopt_orphans(self: &Arc<Self>, dir: &str, name: &str) -> usize {
        let loc = format!("linked:{dir}");
        let mut n = 0;
        // 这个目录里的 worktree 行（含没有会话的）也改成新名字；内存里活着的对象只改项目名和位置（理由同 `finish_project_rename`）
        let adopted_rows = self.d.worktrees.adopt_rows(&loc, name).await;
        for cell in self.wt_cells.live() {
            if let Some(row) = adopted_rows.iter().find(|r| r.id == cell.id()) {
                // 重新关联不改位置（目录没动），只改项目名
                cell.set_project(&row.project);
            }
        }
        for s in self.all() {
            let mut st = s.st.lock().await;
            if st.deleted || st.row.project_loc.as_deref() != Some(loc.as_str()) {
                continue;
            }
            let Some(old) = st.row.project.clone() else { continue };
            if self.d.workspace.same_project_name(&old, name) {
                continue;
            }
            // 旧名字现在还指向别处（或根本不存在）才改；仍然指向这个目录的不动
            let still_here = self.d.workspace.project_loc(&old).is_ok_and(|l| l == loc);
            if still_here {
                continue;
            }
            st.row.project = Some(name.to_string());
            self.persist(&st).await;
            n += 1;
        }
        n
    }

    // ============================================================ 后台维护

    pub fn spawn_sweeper(self: &Arc<Self>) -> tokio::task::JoinHandle<()> {
        let this = self.clone();
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(SWEEP_INTERVAL);
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            let mut maintenance = 0u32;
            let mut recheck = 0u32;
            let mut pr_round = 0u32;
            loop {
                tick.tick().await;
                this.sweep().await;
                recheck += 1;
                if recheck >= this.recheck_every.load(std::sync::atomic::Ordering::Relaxed) {
                    recheck = 0;
                    this.spawn_project_recheck();
                }
                // PR 轮次（每个会话一次 `gh pr view`，最坏几十秒）和每小时的 `cleanup`（保留期删除要跑 git）都不在这条
                // 共享循环里同步跑：否则它们跑的时候启动超时、权限超时、空闲回收和 2 秒一次的目录复核全部停摆
                pr_round += 1;
                if pr_round >= this.pr_round_every.load(std::sync::atomic::Ordering::Relaxed) {
                    pr_round = 0;
                    this.spawn_auto_archive_round();
                }
                maintenance += 1;
                if maintenance >= 7200 {
                    maintenance = 0;
                    this.spawn_cleanup();
                }
            }
        })
    }

    /// 在后台任务里跑一轮 PR 自动归档；上一轮还没跑完就跳过这一轮（原子标记）。
    pub fn spawn_auto_archive_round(self: &Arc<Self>) {
        let Some(flag) = RunFlag::try_take(&self.pr_round_running) else { return };
        let this = self.clone();
        tokio::spawn(async move {
            let _flag = flag;
            this.auto_archive_round().await;
        });
    }

    /// 周期复核不占用清扫循环；上一轮仍在等盘时不再提交新一轮。
    fn spawn_project_recheck(self: &Arc<Self>) {
        let Some(flag) = RunFlag::try_take(&self.recheck_running) else { return };
        let this = self.clone();
        tokio::spawn(async move {
            let _flag = flag;
            this.recheck_running_projects().await;
        });
    }

    /// 在后台任务里跑保留期清理；上一轮还没跑完就跳过。
    pub fn spawn_cleanup(self: &Arc<Self>) {
        let Some(flag) = RunFlag::try_take(&self.cleanup_running) else { return };
        let this = self.clone();
        tokio::spawn(async move {
            let _flag = flag;
            this.cleanup().await;
        });
    }

    /// 一次扫描：idle 超时、权限超时、启动超时、取消宽限、session_idle 通知、名额补位。
    pub async fn sweep(self: &Arc<Self>) {
        // 10 分钟没有新块的附件上传作废（内存里的小表，没有过期的就什么也不做）
        self.d.blobs.expire_uploads();
        let cfg = self.d.config.get();
        let idle_timeout = cfg.idle_timeout();
        let idle_after = cfg.session_idle_after();
        let start_timeout_override = match self.start_timeout_override_ms.load(std::sync::atomic::Ordering::Relaxed) {
            0 => None,
            ms => Some(Duration::from_millis(ms)),
        };
        // 不能晚于 idle 回收：回收会摘掉进程、清掉推迟的通知（同一次扫描里补发在回收之前）
        let finish_grace = self.finish_grace();
        let mut to_shutdown: Vec<(Arc<Session>, ClosingFut, u64)> = Vec::new();
        for sess in self.all() {
            let Ok(mut st) = sess.st.try_lock() else { continue };
            if st.deleted {
                continue;
            }
            // 权限请求超时 -> 自动 deny
            let now = Instant::now();
            let expired: Vec<String> = st
                .perms
                .iter()
                .filter(|p| p.expires_at.is_some_and(|e| e <= now))
                .map(|p| p.req.request_id.clone())
                .collect();
            for rid in expired {
                self.auto_deny_one(&mut st, &rid, "timeout").await;
            }
            // starting 超时覆盖拉起进程；复用进程的目录复核不计时，从派发重新算。
            if st.row.status == SessionStatus::Starting {
                let start_timeout = start_timeout_override.unwrap_or_else(|| cfg.agent_start_timeout(&st.row.agent));
                let timed_out = st.turn.as_ref().is_some_and(|t| {
                    !t.first_event && !t.preparing && !t.rechecking && t.started_at.elapsed() > start_timeout
                });
                if timed_out {
                    self.emit(
                        &mut st,
                        Event::Error {
                            code: "agent_start_timeout".into(),
                            message: format!("agent did not respond within {}", describe_wait(start_timeout)),
                            recoverable: true,
                            resets_at_ms: None,
                            limit_scope: None,
                        },
                    )
                    .await;
                    if let Some(d) = self.detach_driver(&mut st).await {
                        self.retire(&mut st, d);
                    }
                    self.end_turn(&mut st, TurnDoneReason::Error, None, Some(SessionStatus::Error)).await;
                    self.notify_error(&mut st).await;
                    continue;
                }
            }
            // 取消后 adapter 迟迟不结束 turn
            if let Some(at) = st.turn.as_ref().and_then(|t| t.cancel_requested_at) {
                if at.elapsed() > CANCEL_GRACE {
                    if let Some(d) = self.detach_driver(&mut st).await {
                        self.retire(&mut st, d);
                    }
                    self.discard_backlog(&mut st).await;
                    self.end_turn(&mut st, TurnDoneReason::Cancelled, None, None).await;
                    continue;
                }
            }
            // 推迟的「turn 完成」：后台任务都结束了，CLI 却没有接着自己跑一轮（那一轮结束时会发）——过一会儿兜底补发。
            // 标着 `follow_up` 又有积压的消息在排队时不补发：会话还没完成，跑完积压的那一轮会发
            if st.finish_notify_pending
                && st.turn.is_none()
                && st.background_tasks == 0
                && st.background_drained_at.is_some_and(|t| t.elapsed() >= finish_grace)
                && (st.backlog.is_empty() || !st.row.follow_up)
            {
                st.finish_notify_pending = false;
                self.release_pending_results(&mut st);
                self.notify_turn_finished(&mut st).await;
                // 流程的调度器看的是同一个宽限：到点之后这个会话才算真正闲下来
                self.wake_run(&st);
            }
            // ended / error 仍保留进程时，和 idle 一样按 `idle_timeout` 回收。
            if matches!(st.row.status, SessionStatus::Ended | SessionStatus::Error)
                && st.driver.is_some()
                && st.background_tasks == 0
                && !idle_timeout.is_zero()
                && st.ended_since.is_some_and(|t| t.elapsed() >= idle_timeout)
                && self.d.agents.info(&st.row.agent).is_some_and(|i| i.capabilities.resume)
            {
                if let Some(d) = self.detach_driver(&mut st).await {
                    let closing = self.retire_tracked(&mut st, d);
                    to_shutdown.push((sess.clone(), closing, st.driver_gen));
                }
            }
            // idle：超时关进程；通知 session_idle（已归档的会话不提醒）
            if st.row.status == SessionStatus::Idle {
                if let Some(since) = st.idle_since {
                    // 后台任务还在跑（后台 subagent、后台命令）：关进程会连同它们一起杀掉，不回收
                    if !idle_timeout.is_zero()
                        && st.driver.is_some()
                        && st.background_tasks == 0
                        && since.elapsed() >= idle_timeout
                    {
                        let can_resume = self.d.agents.info(&st.row.agent).is_some_and(|i| i.capabilities.resume);
                        if can_resume {
                            if let Some(d) = self.detach_driver(&mut st).await {
                                let closing = self.retire_tracked(&mut st, d);
                                to_shutdown.push((sess.clone(), closing, st.driver_gen));
                            }
                        }
                    }
                    // 一直开着这个会话的客户端也算「看过」
                    if !st.watched_during_idle && self.d.clients.has_watchers(&st.row.id) {
                        st.watched_during_idle = true;
                    }
                    if !st.row.archived
                        && st.background_tasks == 0
                        && !st.idle_notified
                        && !st.watched_during_idle
                        && !idle_after.is_zero()
                        && since.elapsed() >= idle_after
                    {
                        // 运行没结束时开始的 idle 永远不发（`flow_idle_void`）；两种情况这段 idle 都只处理一次
                        st.idle_notified = true;
                        let idle_start_ms = now_ms().saturating_sub(since.elapsed().as_millis() as u64);
                        if !self.flow_idle_void(&st, idle_start_ms).await {
                            self.d.notifier.session_idle(&st.row.id);
                        }
                    }
                }
            }
        }
        for (sess, closing, gen) in to_shutdown {
            let this = self.clone();
            tokio::spawn(async move {
                // 旧进程关闭前报告的 resume 信息要存下来（下次 send 用它 resume）
                if let Some(r) = closing.await.resume {
                    let mut st = sess.st.lock().await;
                    if st.driver_gen == gen && adopt_closing_resume_if_same_session(&mut st, r) {
                        this.persist(&st).await;
                    }
                }
            });
        }
        // max_concurrent 热加载后可能有空位
        let has_room = {
            let s = self.sched.lock().unwrap();
            !s.queue.is_empty() && s.running < cfg.sessions.max_concurrent
        };
        if has_room {
            self.kick_pump();
        }
    }

    async fn auto_deny_one(self: &Arc<Self>, st: &mut St, request_id: &str, message: &str) {
        let Some(idx) = st.perms.iter().position(|p| p.req.request_id == request_id) else { return };
        let p = st.perms.remove(idx);
        let opt = reject_option_id(&p.req);
        self.perm_index.lock().unwrap().remove(request_id);
        self.resolved.lock().unwrap().insert(request_id);
        self.emit(
            st,
            Event::PermissionResolved {
                request_id: request_id.to_string(),
                option_id: opt.clone(),
                by_device: "daemon".into(),
                answers: None,
                message: None,
            },
        )
        .await;
        self.d.clients.broadcast(
            methods::PERMISSION_RESOLVED,
            PermissionResolved {
                session_id: st.row.id.clone(),
                request_id: request_id.to_string(),
                option_id: opt.clone(),
                by_device: "daemon".into(),
            },
        );
        if let Some(d) = &st.driver {
            let _ = d.tx.send(DriverCmd::Respond {
                request_id: request_id.to_string(),
                decision: PermissionDecision {
                    option_id: opt,
                    message: Some(message.to_string()),
                    ..Default::default()
                },
            });
        }
        if st.perms.is_empty() && st.row.status == SessionStatus::WaitingPermission {
            self.set_status(st, SessionStatus::Running, None).await;
        } else {
            self.notify_changed(st);
        }
    }

    /// 保留期清理：`history_retention` 到期的会话整条删，已关闭的清单项（从关闭时间算）一并清，过期的 scratch 目录清掉，回收站超期条目清掉，
    /// 完成后 24 小时仍没被消息引用的附件（blob）删掉。
    pub async fn cleanup(self: &Arc<Self>) {
        let cfg = self.d.config.get();
        if let Some(ret) = cfg.history_retention() {
            let cutoff = now_ms().saturating_sub(ret.as_millis() as u64);
            let old = match self.d.store.sessions_older_than(cutoff).await {
                Ok(ids) => ids,
                Err(e) => {
                    tracing::warn!(error = %e, "cannot list sessions past the retention period");
                    vec![]
                }
            };
            for id in old {
                if let Err(e) = self.delete(&id).await {
                    tracing::warn!(session = %id, error = %e.message, "cannot delete an expired session");
                }
            }
            warn_err("prune audit log", self.d.store.prune_audit(cutoff).await);
            // 已关闭的清单项按同一个期限清理，从 `closed_ms` 起算（docs/spec/daemon.md § 21.4）
            crate::todos::purge_closed(&self.d.store, &self.d.clients, &self.todo_signal, cutoff).await;
        }
        let days = cfg.workspace.scratch_retention_days;
        if days > 0 {
            let cutoff = now_ms().saturating_sub(days as u64 * 86_400_000);
            for sess in self.all() {
                let st = sess.st.lock().await;
                if !st.deleted
                    && !st.promoting
                    && st.row.project.is_none()
                    && st.row.status == SessionStatus::Ended
                    && st.row.updated_ms < cutoff
                {
                    let id = st.row.id.clone();
                    let ws = self.d.workspace.clone();
                    if ws.scratch_path(&id).is_ok_and(|path| ws.check_location(&path).is_ok()) {
                        let Ok(copy) = st.scratch_copy.clone().try_lock_owned() else { continue };
                        // 前一轮可能刚放复制锁、尚未清标记，不能覆盖它仍持有的标记。
                        if st
                            .scratch_cleaning
                            .compare_exchange(
                                false,
                                true,
                                std::sync::atomic::Ordering::SeqCst,
                                std::sync::atomic::Ordering::SeqCst,
                            )
                            .is_err()
                        {
                            continue;
                        }
                        let cleanup = ScratchCleanup { copy: Some(copy), cleaning: st.scratch_cleaning.clone() };
                        tokio::spawn(async move {
                            let _cleanup = cleanup;
                            ws.retain_scratch(&id).await;
                        });
                    }
                }
            }
        }
        self.d.workspace.cleanup_trash().await;
        self.d.blobs.gc().await;
    }

    /// 某个 watcher 看过这个会话（抑制 session_idle 通知）。
    pub fn note_watched(self: &Arc<Self>, session_id: &str) {
        if let Ok(sess) = self.get(session_id) {
            tokio::spawn(async move {
                sess.st.lock().await.watched_during_idle = true;
            });
        }
    }

    /// daemon 退出：关掉所有 agent 进程（先礼后兵由 adapter 的 shutdown 负责），在跑的会话标 interrupted。
    pub async fn shutdown_all(self: &Arc<Self>) {
        let mut drivers = Vec::new();
        for sess in self.all() {
            let mut st = sess.st.lock().await;
            let active = matches!(
                st.row.status,
                SessionStatus::Queued
                    | SessionStatus::Starting
                    | SessionStatus::Running
                    | SessionStatus::WaitingPermission
            );
            if active {
                self.deny_all_inner(&mut st, "daemon shutting down", false).await;
            }
            if let Some(d) = self.detach_driver(&mut st).await {
                drivers.push(d);
            }
            let marked = self.mark_pending_deliveries_uncertain(&mut st).await;
            st.turn = None;
            st.backlog.clear();
            st.queued = false;
            self.sched.lock().unwrap().remove(&st.row.id);
            // 关闭时不能再有 turn 被启动：只抹掉所有权和排队，不交给下一个
            if let Some(c) = st.run_cell() {
                c.turn_forget(&st.row.id);
            }
            if active {
                self.set_status(&mut st, SessionStatus::Interrupted, None).await;
            } else if marked {
                self.persist(&st).await;
            }
        }
        let all = futures::future::join_all(drivers.into_iter().map(shutdown_driver));
        let _ = tokio::time::timeout(SHUTDOWN_TIMEOUT, all).await;
    }

    /// 测试用：周期复核每隔多少次扫描做一次（调得很大 = 测试期间「关掉」它，让 send / 放行权限时的复核可以单独验证）。
    #[cfg(any(test, feature = "testing"))]
    pub fn set_recheck_every(&self, n: u32) {
        self.recheck_every.store(n.max(1), std::sync::atomic::Ordering::Relaxed);
    }

    /// 测试用：PR 自动归档每隔多少次扫描起一轮（缺省 1200 次 = 10 分钟）。
    #[cfg(any(test, feature = "testing"))]
    pub fn set_pr_round_every(&self, n: u32) {
        self.pr_round_every.store(n.max(1), std::sync::atomic::Ordering::Relaxed);
    }

    /// 测试用：运行 worktree 的交接任务在锁会话之前先等这么久。
    #[cfg(any(test, feature = "testing"))]
    pub fn set_handoff_delay(&self, d: Duration) {
        self.handoff_delay_ms.store(d.as_millis() as u64, std::sync::atomic::Ordering::Relaxed);
    }

    /// 测试用：缩短 `starting` 超时（盖过 agent 的配置）。
    #[cfg(any(test, feature = "testing"))]
    pub fn set_start_timeout(&self, d: Duration) {
        self.start_timeout_override_ms.store((d.as_millis() as u64).max(1), std::sync::atomic::Ordering::Relaxed);
    }

    /// 测试用：缩短推迟的 `turn_finished` 兜底补发前的等待。
    #[cfg(any(test, feature = "testing"))]
    pub fn set_finish_notify_grace(&self, d: Duration) {
        self.finish_notify_grace_ms.store(d.as_millis() as u64, std::sync::atomic::Ordering::Relaxed);
    }
}

/// 这条事件算不算会话的活动，即要不要推进 `updated_ms`。`updated_ms` 是 `sessions.history_retention` 和「最近活动」排序的依据，
/// 所以只有人和 agent 的真实动作算；daemon 自己对 worktree 的归档处置（删掉 / 保留）和目录不见了不算——
/// 否则外接盘掉线或归档会让保留期的计时重新开始（docs/spec/daemon.md § 11）。其余事件都算活动。
fn counts_as_activity(event: &Event) -> bool {
    use anycon_protocol::GitAction;
    !matches!(
        event,
        Event::Git { action: GitAction::WorktreeMissing | GitAction::WorktreeRemoved | GitAction::WorktreeKept, .. }
    )
}

/// 占着（或排着要占）并发名额的状态：离开它们就可能空出名额。
fn occupies_slot(s: SessionStatus) -> bool {
    matches!(
        s,
        SessionStatus::Queued | SessionStatus::Starting | SessionStatus::Running | SessionStatus::WaitingPermission
    )
}

/// `Event::Task` 快照的状态；不是 task 事件当作 `running`（不会发生）。
fn task_status_of(e: &Event) -> TaskStatus {
    match e {
        Event::Task { status, .. } => *status,
        _ => TaskStatus::Running,
    }
}

/// RPC 错误的稳定码（snake_case），写进 `error` 事件的 `code`。
fn stable_code_str(e: &RpcError) -> String {
    e.stable_code()
        .and_then(|c| serde_json::to_value(c).ok())
        .and_then(|v| v.as_str().map(str::to_string))
        .unwrap_or_else(|| "error".into())
}

pub(crate) fn unavailable(status: &AgentStatus, agent: &str) -> RpcError {
    let mut e = err(ErrorCode::AgentUnavailable, format!("agent {agent} is not available ({status:?})"));
    if let Some(d) = e.data.as_mut() {
        d.reason = Some(format!("{status:?}").to_lowercase());
    }
    e
}

/// 关闭一个 driver：它在关闭前报告的 resume 信息，以及进程是否确认没了。通道已经关了（driver 任务不在了）或回复被丢掉
/// 也算没了；只有等了 `SHUTDOWN_TIMEOUT` 还没回复才算没确认。
async fn shutdown_driver(d: Driver) -> Closed {
    let (tx, rx) = oneshot::channel();
    if d.tx.send(DriverCmd::Shutdown { reply: tx }).is_err() {
        return Closed { resume: None, exited: true };
    }
    match tokio::time::timeout(SHUTDOWN_TIMEOUT, rx).await {
        Err(_) => Closed { resume: None, exited: false },
        Ok(Ok(resume)) => Closed { resume, exited: true },
        Ok(Err(_)) => Closed { resume: None, exited: true },
    }
}

/// driver 任务结束（正常收尾、被关闭、panic）时清掉会话记下的 agent pid。
struct AgentPidGuard {
    sessions: Arc<Sessions>,
    sid: String,
    gen: u64,
}

impl Drop for AgentPidGuard {
    fn drop(&mut self) {
        self.sessions.forget_agent_pid(&self.sid, self.gen);
    }
}

/// 独占 `AgentHandle` 的任务。
///
/// `Exited`、`Disconnected` 和 `ForkSourceReused` 是终态：交给状态机之后 driver 就收尾，不从关闭的通道再合成一次退出。
/// `biased`：事件优先于命令，先把 adapter 已经发出的事件（包括 `Exited`）处理完。
async fn driver_loop(
    sessions: Arc<Sessions>,
    sid: String,
    gen: u64,
    mut handle: Box<dyn AgentHandle>,
    mut cmds: mpsc::UnboundedReceiver<DriverCmd>,
    forking: bool,
) {
    let _pid = AgentPidGuard { sessions: sessions.clone(), sid: sid.clone(), gen };
    loop {
        tokio::select! {
            biased;
            ev = handle.events().recv() => {
                match ev {
                    Some(ev) => {
                        let exited = matches!(ev, AgentEvent::Exited { .. } | AgentEvent::Disconnected { .. } | AgentEvent::ForkSourceReused { .. });
                        sessions.on_agent_event(&sid, gen, ev).await;
                        if exited {
                            break;
                        }
                    }
                    None => {
                        // 通道关闭而没有 Exited：当作异常退出（只合成这一次）
                        sessions
                            .on_agent_event(&sid, gen, AgentEvent::Exited { code: None, error: Some("agent event channel closed".into()) })
                            .await;
                        break;
                    }
                }
            }
            cmd = cmds.recv() => {
                let Some(cmd) = cmd else {
                    // 所有发送端都没了（会话被丢弃）：关进程
                    warn_err("agent shutdown", handle.shutdown().await);
                    return;
                };
                match cmd {
                    DriverCmd::Send { mut input, retry, place, message_ids } => {
                        let retry = match retry {
                            Some(msg) if !sessions.can_send_interjection(&sid, gen, &msg.message_id).await => {
                                sessions.on_interject_failed(&sid, gen, msg, AdapterError::TurnEnded).await;
                                continue;
                            }
                            retry => retry,
                        };
                        // 几条消息合并成一条时，合并后的全文是 anycon 拼出来的：送出之后记进历史
                        let merged = (message_ids.len() > 1).then(|| input.content.clone());
                        let mut files_note = None;
                        // agent 不原生收的附件先落到工作目录（ADR-44）；落不了的不送进 adapter
                        if let Some(job) = place {
                            match sessions.place_files(job, input.content.is_empty()).await {
                                Ok(note) => {
                                    input.content.push_str(&note);
                                    files_note = Some(note);
                                }
                                Err(e) => {
                                    match retry {
                                        Some(msg) => {
                                            let e = AdapterError::Io(std::io::Error::other(e.to_string()));
                                            sessions.on_interject_failed(&sid, gen, msg, e).await
                                        }
                                        None => sessions.on_place_failed(&sid, gen, e).await,
                                    }
                                    continue;
                                }
                            }
                        }
                        let sent = handle.send(input).await;
                        if sent.is_ok() {
                            sessions.on_input_sent(&sid, gen, message_ids, merged, files_note).await;
                        }
                        match (sent, retry) {
                            (Ok(()), Some(_)) => sessions.on_interject_done(&sid, gen).await,
                            (Ok(()), None) => {}
                            (Err(e), Some(msg)) => sessions.on_interject_failed(&sid, gen, msg, e).await,
                            (Err(e), None) => sessions.on_send_failed(&sid, gen, e).await,
                        }
                    }
                    DriverCmd::Respond { request_id, decision } => {
                        if let Err(e) = handle.respond_permission(&request_id, decision).await {
                            tracing::warn!(session = %sid, error = %e, "respond_permission failed");
                        }
                    }
                    DriverCmd::Cancel => {
                        if let Err(e) = handle.cancel().await {
                            tracing::warn!(session = %sid, error = %e, "cancel failed");
                        }
                    }
                    // 回执在别的任务里等：agent 答得慢也不挡这个会话的事件和取消
                    DriverCmd::StopTask { task_id, reply } => {
                        let done = handle.stop_task(&task_id);
                        tokio::spawn(async move { reply.send(done.await) });
                    }
                    DriverCmd::TaskOutput { task_id, reply } => {
                        let output = handle.task_output(&task_id);
                        tokio::spawn(async move { reply.send(output.await) });
                    }
                    DriverCmd::SetSettings { settings, reply } => {
                        let _ = reply.send(handle.set_settings(&settings).await);
                    }
                    DriverCmd::Shutdown { reply } => {
                        let resume = handle.resume_handle();
                        if let Err(e) = handle.shutdown().await {
                            tracing::warn!(session = %sid, error = %e, "agent shutdown failed");
                        }
                        // 读空剩余事件，让 adapter 正常收尾。误用源会话的结果必须先落库，下一轮才能决定是否启动。
                        let drain = async {
                            while let Some(ev) = handle.events().recv().await {
                                if matches!(ev, AgentEvent::ForkSourceReused { .. }) {
                                    return Some(ev);
                                }
                            }
                            None
                        };
                        let delayed_reply = if forking && resume.is_none() {
                            Some(reply)
                        } else {
                            let _ = reply.send(resume);
                            None
                        };
                        if let Ok(Some(ev)) = tokio::time::timeout(Duration::from_secs(2), drain).await {
                            sessions.on_agent_event(&sid, gen, ev).await;
                        }
                        if let Some(reply) = delayed_reply {
                            let _ = reply.send(None);
                        }
                        return;
                    }
                }
            }
        }
    }
    // agent 已经退出：它的 pid 不再代表任何会话进程（预览据此判断端口归属，见 `Sessions::preview_targets`）
    sessions.forget_agent_pid(&sid, gen);
    // 回收残留（幂等；进程组里可能还有它派生的子进程）
    if let Err(e) = tokio::time::timeout(Duration::from_secs(5), handle.shutdown()).await.unwrap_or(Ok(())) {
        tracing::debug!(session = %sid, error = %e, "cleanup after the agent exited failed");
    }
}

/// 等 driver 转来的任务控制结果。
async fn task_reply<T>(rx: oneshot::Receiver<anycon_agent_api::Result<T>>) -> RpcResult<T> {
    match rx.await {
        Ok(Ok(v)) => Ok(v),
        Ok(Err(AdapterError::Unsupported(m))) => Err(err(ErrorCode::Unsupported, m)),
        Ok(Err(e)) => Err(err(ErrorCode::AgentUnavailable, e.to_string())),
        Err(_) => Err(err(ErrorCode::AgentUnavailable, "the agent exited")),
    }
}

/// 错误消息里的等待时长：`2 minutes`、`90 seconds`、`1 minute`；不足一秒（只有测试会这样设）写毫秒。
fn describe_wait(d: Duration) -> String {
    let plural = |n: u128, unit: &str| if n == 1 { format!("1 {unit}") } else { format!("{n} {unit}s") };
    let ms = d.as_millis();
    if ms >= 60_000 && ms.is_multiple_of(60_000) {
        plural(ms / 60_000, "minute")
    } else if ms >= 1000 && ms.is_multiple_of(1000) {
        plural(ms / 1000, "second")
    } else {
        format!("{ms} ms")
    }
}

/// 旧进程关闭前报告的 resume 信息：记下它的 agent 会话 id 和 launch_args。这份 `launch_args` 是关闭那一刻的快照，可能比
/// 现在的设置旧（关闭期间 / 关闭之后用户改过、清过设置），所以没有存活进程时再按**当前**设置同步一遍，
/// 否则 `set_settings` 刚清掉的值会被这个迟到的快照写回来。
///
/// 待分叉时只收下已建立的、不同于源会话的句柄。
fn apply_agent_resume(st: &mut St, r: ResumeHandle) -> bool {
    if st.row.fork_source_reused || st.row.pending_rewind.is_some() {
        return false;
    }
    if let Some(source) = &st.row.pending_fork {
        if r.agent_session_id.is_empty() || r.agent_session_id == source.agent_session_id || !r.conversation_started() {
            return false;
        }
        st.row.pending_fork = None;
    }
    st.row.agent_session_id = Some(r.agent_session_id);
    st.row.launch_args = r.launch_args;
    true
}

/// 收下最新的句柄。发消息拉起新进程的路径用它：旧句柄是先等它关完才 spawn 的，期间没有更新的进程写过库；id 和库里不同只可能是
/// 旧进程最后那个带新 id 的 `Started` 因为 `detach` 已经递增了 `driver_gen` 被丢了，这时关闭句柄的才是最新的。
fn adopt_closing_resume(st: &mut St, r: ResumeHandle) {
    if apply_agent_resume(st, r) && st.driver.is_none() {
        sync_launch_args(&mut st.row.launch_args, &st.row.settings);
    }
}

fn project_sessions_running() -> RpcError {
    crate::worktree::err_reason(
        ErrorCode::Busy,
        "the project has sessions that are still working; wait for them to finish or stop them first",
        "sessions_running",
    )
}

/// 同 [`adopt_closing_resume`]，但只收 agent 会话 id 和库里一致（或库里还没有）的，返回有没有收下。`restart()` 和空闲关闭用它：
/// 这两处旧句柄是后台等着关完的，期间新进程可能已经用 `Started` 报了新的 id（比如第一次启动没建立对话、这次换了新 id），
/// 旧句柄迟到的快照不能把它改回去。
fn adopt_closing_resume_if_same_session(st: &mut St, r: ResumeHandle) -> bool {
    if st.row.agent_session_id.as_deref().is_some_and(|id| id != r.agent_session_id) {
        return false;
    }
    adopt_closing_resume(st, r);
    true
}

/// `ResumeHandle.launch_args` 是 adapter 自己的 JSON（daemon 不解释它），但它按约定是「上次进程启动时有效设置」的快照，
/// 键名和 `SessionSettings` 的字段同名：`model` `thinking` `mode` `system_prompt_append` `max_turns` `max_budget_usd`
/// `env`，以及 `fast_mode`（= `options.fast_mode`）。daemon 在没有存活进程时改了设置，就把**已经出现在快照里**的这些键
/// 改成新值——新设置里没有（被 `clear` 或本来就没有）的直接删掉，这样即使 adapter 回落到快照，也拿不到旧值。
/// 快照里没有的键不加（那是 adapter 的事）。不是 JSON 对象的 `launch_args` 原样不动。
fn sync_launch_args(args: &mut serde_json::Value, new: &SessionSettings) {
    use serde_json::Value;
    let Some(obj) = args.as_object_mut() else { return };
    let mut put = |key: &str, value: Option<Value>| {
        if obj.contains_key(key) {
            match value {
                Some(v) => obj.insert(key.to_string(), v),
                None => obj.remove(key),
            };
        }
    };
    put("model", new.model.clone().map(Value::from));
    put("thinking", new.thinking.clone().map(Value::from));
    put("mode", new.mode.clone().map(Value::from));
    put("system_prompt_append", new.system_prompt_append.clone().map(Value::from));
    put("max_turns", new.max_turns.map(Value::from));
    put("max_budget_usd", new.max_budget_usd.map(Value::from));
    put("env", (!new.env.is_empty()).then(|| serde_json::to_value(&new.env).unwrap_or(Value::Null)));
    put("fast_mode", new.options.get("fast_mode").filter(|v| v.is_boolean()).cloned());
}

#[cfg(test)]
mod launch_args_tests {
    use super::*;
    use serde_json::json;

    fn session_row() -> SessionRow {
        SessionRow {
            flow_run: None,
            id: "s".into(),
            project: None,
            project_loc: None,
            agent: "fake".into(),
            title: String::new(),
            title_locked: false,
            status: SessionStatus::Idle,
            archived: false,
            follow_up: false,
            read_seq: 0,
            settings: SessionSettings::default(),
            agent_session_id: Some("B".into()),
            launch_args: json!({"conversation_started": false}),
            forked_from: None,
            imported_from: None,
            origin_session: None,
            pending_fork: None,
            pending_rewind: None,
            fork_source_reused: false,
            created_ms: 0,
            updated_ms: 0,
            last_seq: 0,
            next_turn_id: 1,
            usage: UsageTotals::default(),
            preview: None,
            worktree_id: None,
            todo_id: None,
        }
    }

    #[test]
    fn a_closing_handle_with_another_agent_session_id_is_not_adopted() {
        let mut st = St::new(session_row());
        let old = ResumeHandle { agent_session_id: "A".into(), launch_args: json!({"conversation_started": false}) };
        assert!(!adopt_closing_resume_if_same_session(&mut st, old.clone()));
        assert_eq!(st.row.agent_session_id.as_deref(), Some("B"));
        // 发消息的路径无条件收下（那里旧句柄才是最新的）
        adopt_closing_resume(&mut st, old);
        assert_eq!(st.row.agent_session_id.as_deref(), Some("A"));
        st.row.agent_session_id = Some("B".into());
        // 同一个 id（或库里还没有）照常收下
        let same = ResumeHandle { agent_session_id: "B".into(), launch_args: json!({"conversation_started": true}) };
        assert!(adopt_closing_resume_if_same_session(&mut st, same));
        assert_eq!(st.row.launch_args["conversation_started"], true);
        st.row.agent_session_id = None;
        let any = ResumeHandle { agent_session_id: "C".into(), launch_args: json!({}) };
        assert!(adopt_closing_resume_if_same_session(&mut st, any));
        assert_eq!(st.row.agent_session_id.as_deref(), Some("C"));
    }

    #[test]
    fn only_an_established_new_agent_session_consumes_the_pending_fork() {
        let mut st = St::new(session_row());
        st.row.agent_session_id = None;
        let source = ResumeHandle { agent_session_id: "source".into(), launch_args: json!({}) };
        st.row.pending_fork = Some(source.clone());
        assert!(!apply_agent_resume(&mut st, source.clone()));
        let child = |started| ResumeHandle {
            agent_session_id: "child".into(),
            launch_args: json!({"conversation_started": started}),
        };
        assert!(!apply_agent_resume(&mut st, child(false)));
        assert_eq!(st.row.pending_fork.as_ref(), Some(&source));
        assert!(st.row.agent_session_id.is_none());
        assert!(apply_agent_resume(&mut st, child(true)));
        assert!(st.row.pending_fork.is_none());
        assert_eq!(st.row.agent_session_id.as_deref(), Some("child"));
    }

    #[test]
    fn cleared_settings_disappear_from_the_launch_args_snapshot_and_changed_ones_follow() {
        let mut args = json!({
            "model": "opus", "thinking": "high", "mode": "plan",
            "system_prompt_append": "OLD SECRET", "max_turns": 7, "max_budget_usd": 1.5,
            "env": { "A": "1" }, "fast_mode": true,
            "resume_id": "kept", "unknown_adapter_key": 1
        });
        // 什么都没设置（全部被清掉）：同名的键全部删除，别的键原样
        sync_launch_args(&mut args, &SessionSettings::default());
        assert_eq!(args, json!({ "resume_id": "kept", "unknown_adapter_key": 1 }));

        // 设了值：快照里已有的键跟着改，没有的键不凭空加
        let mut args = json!({ "model": "opus", "system_prompt_append": "OLD", "max_turns": 7 });
        let mut s = SessionSettings {
            model: Some("sonnet".into()),
            system_prompt_append: Some("NEW".into()),
            max_budget_usd: Some(2.0),
            ..Default::default()
        };
        s.env.insert("K".into(), "v".into());
        sync_launch_args(&mut args, &s);
        assert_eq!(args, json!({ "model": "sonnet", "system_prompt_append": "NEW" }));

        // 非对象原样不动
        let mut null = serde_json::Value::Null;
        sync_launch_args(&mut null, &s);
        assert!(null.is_null());
    }
}

/// 插话与顺序的状态机用例：要把会话摆进「`turn_done` 已经处理、插话的结果还没回来」这个状态，
/// 这个状态在真实运行里只持续几个微秒，所以直接摆（用本模块的私有字段）再喂结果。
#[cfg(test)]
mod interject_order_tests {
    use super::*;
    use crate::testutil::TestDaemon;
    use serde_json::json;

    async fn send(
        td: &TestDaemon,
        c: &mut crate::testutil::TestClient,
        sid: &str,
        mid: &str,
        text: &str,
    ) -> SessionSendResult {
        c.call(td, methods::SESSION_SEND, json!({ "session_id": sid, "message_id": mid, "content": text }))
            .await
            .unwrap()
    }

    fn user_event(sid: &str, seq: u64, mid: &str) -> SessionEvent {
        SessionEvent {
            session_id: sid.into(),
            seq,
            ts_ms: now_ms(),
            turn_id: None,
            event: Event::UserMessage {
                message_id: mid.into(),
                content: if mid == "m2" { "second message".into() } else { mid.into() },
                by_device: "a".into(),
                attachments: vec![],
            },
        }
    }

    async fn history(td: &TestDaemon, c: &mut crate::testutil::TestClient, sid: &str) -> Vec<SessionEvent> {
        let history: anycon_protocol::SessionHistoryResult =
            c.call(td, methods::SESSION_HISTORY, json!({ "session_id": sid })).await.unwrap();
        history.events
    }

    fn assert_delivery(events: &[SessionEvent], mid: &str, expected: usize) {
        let count = events
            .iter()
            .filter(|ev| matches!(&ev.event, Event::MessageDelivery { message_id, state: MessageDeliveryState::Uncertain } if message_id == mid))
            .count();
        assert_eq!(count, expected, "unexpected number of delivery markers for {mid}: {events:?}");
    }

    async fn wait_for_status(td: &TestDaemon, c: &mut crate::testutil::TestClient, sid: &str, status: SessionStatus) {
        let t = Instant::now();
        loop {
            let s: SessionSummary = c.call(td, methods::SESSION_GET, json!({ "session_id": sid })).await.unwrap();
            if s.status == status {
                break;
            }
            assert!(t.elapsed() < Duration::from_secs(10), "expected {status:?}, got {:?}", s.status);
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    async fn start_running(td: &TestDaemon, c: &mut crate::testutil::TestClient) -> String {
        td.fake.interject.store(true, std::sync::atomic::Ordering::SeqCst);
        td.fake.interject_folds_into_turn.store(true, std::sync::atomic::Ordering::SeqCst);
        td.ctx.agents.refresh_all().await;
        let s: SessionSummary = c
            .call(td, methods::SESSION_CREATE, json!({ "agent": "fake", "prompt": "hold this", "message_id": "m1" }))
            .await
            .unwrap();
        wait_for_status(td, c, &s.id, SessionStatus::Running).await;
        s.id
    }

    #[tokio::test]
    async fn a_completed_wake_turn_keeps_a_rejected_opening_message_uncertain() {
        let td = TestDaemon::start().await;
        let mut c = td.client("a");
        let sessions = &td.ctx.sessions;
        for rejected in [false, true] {
            let s: SessionSummary = c.call(&td, methods::SESSION_CREATE, json!({ "agent": "fake" })).await.unwrap();
            let session = sessions.get(&s.id).unwrap();
            let (tx, mut commands) = mpsc::unbounded_channel();
            let gen = {
                let mut st = session.st.lock().await;
                st.driver = Some(Driver { tx });
                st.driver_gen
            };
            let result = send(&td, &mut c, &s.id, "opening", "my message").await;
            assert_eq!((result.turn_id, result.queued), (Some(1), false));
            // 复用进程时，命令由后台任务复核目录之后才发出，`send` 返回时可能还没到
            let command = tokio::time::timeout(Duration::from_secs(10), commands.recv()).await.unwrap().unwrap();
            assert!(matches!(command, DriverCmd::Send { input, retry: None, .. }
                if input.message_id == "opening" && !input.interject));

            sessions.on_agent_event(&s.id, gen, AgentEvent::TurnStarted).await;
            let rejected_id = if rejected { "opening" } else { "other" };
            sessions
                .on_agent_event(&s.id, gen, AgentEvent::OpeningPromptRejected { message_id: rejected_id.into() })
                .await;
            sessions
                .on_agent_event(&s.id, gen, AgentEvent::Event(Event::TextDelta { text: "wake result".into() }))
                .await;
            assert!(td.ctx.store.message_delivery_pending(&s.id, "opening").await.unwrap());
            sessions
                .on_agent_event(
                    &s.id,
                    gen,
                    AgentEvent::Event(Event::TurnDone { turn_id: 1, reason: TurnDoneReason::Completed, usage: None }),
                )
                .await;

            let events = history(&td, &mut c, &s.id).await;
            assert_delivery(&events, "opening", usize::from(rejected));
            assert!(matches!(
                events.iter().find(|e| matches!(e.event, Event::TurnDone { .. })).map(|e| &e.event),
                Some(Event::TurnDone { reason: TurnDoneReason::Completed, .. })
            ));
            assert!(!td.ctx.store.message_delivery_pending(&s.id, "opening").await.unwrap());
        }
        td.shutdown().await;
    }

    #[tokio::test]
    async fn error_and_restart_mark_in_flight_interjections_before_the_late_failure() {
        use crate::testutil::InterjectFailure;

        for cancel in [false, true] {
            let td = TestDaemon::start().await;
            let mut c = td.client("a");
            let sid = start_running(&td, &mut c).await;
            let entered = Arc::new(tokio::sync::Notify::new());
            *td.fake.interject_failure.lock().unwrap() = Some(InterjectFailure::HangThenReject(entered.clone()));
            let result = send(&td, &mut c, &sid, "m2", "the in-flight interjection").await;
            assert_eq!((result.turn_id, result.queued), (Some(1), false));
            tokio::time::timeout(Duration::from_secs(10), entered.notified()).await.unwrap();
            let queued = send(&td, &mut c, &sid, "m3", "the next message").await;
            assert!(queued.queued);

            let sessions = td.ctx.sessions.clone();
            let sess = sessions.get(&sid).unwrap();
            let restart = cancel.then(|| {
                let sessions = sessions.clone();
                let sid = sid.clone();
                tokio::spawn(async move { sessions.restart(&sid).await.unwrap() })
            });
            if !cancel {
                let mut st = sess.st.lock().await;
                sessions.fail_turn_with(&mut st, "not_found", "project directory changed".into(), true).await;
            }
            let status = if cancel { SessionStatus::Idle } else { SessionStatus::Error };
            wait_for_status(&td, &mut c, &sid, status).await;
            let before = history(&td, &mut c, &sid).await;
            assert_delivery(&before, "m2", 1);
            assert_delivery(&before, "m3", usize::from(cancel));
            let marker = before
                .iter()
                .find(|ev| matches!(&ev.event, Event::MessageDelivery { message_id, .. } if message_id == "m2"))
                .unwrap();
            let done = before.iter().find(|ev| matches!(&ev.event, Event::TurnDone { .. })).unwrap();
            assert!(marker.seq < done.seq);

            let closing = sess.st.lock().await.closing.clone().unwrap();
            td.fake.interject_gate.notify_one();
            tokio::time::timeout(Duration::from_secs(10), closing).await.unwrap();
            if let Some(restart) = restart {
                restart.await.unwrap();
            }
            assert_delivery(&history(&td, &mut c, &sid).await, "m2", 1);
            let st = sess.st.lock().await;
            let expected: &[&str] = if cancel { &[] } else { &["m3"] };
            assert!(st.backlog.iter().map(|m| m.message_id.as_str()).eq(expected.iter().copied()));
            drop(st);
            td.shutdown().await;
        }
    }

    #[tokio::test]
    async fn exit_marks_the_interjection_even_when_the_driver_never_dequeues_the_send() {
        for (code, status) in [(1, SessionStatus::Error), (0, SessionStatus::Ended)] {
            let td = TestDaemon::start().await;
            let mut c = td.client("a");
            let sid = start_running(&td, &mut c).await;
            let sessions = td.ctx.sessions.clone();
            let sess = sessions.get(&sid).unwrap();
            let handle = td.fake.last_handle();
            {
                let mut st = sess.st.lock().await;
                // 先把 Exited 放进优先处理的事件通道，再放 Send。两个操作都在同一把会话锁下完成。
                handle.inject(AgentEvent::Exited { code: Some(code), error: None }).await;
                let r = sessions
                    .accept_message(
                        &sess,
                        &mut st,
                        &Caller::daemon(),
                        IncomingMessage {
                            message_id: "m2".into(),
                            content: "queued on driver".into(),
                            attached: vec![],
                        },
                        Some(RunningCheck { rechecked: true, ..RunningCheck::default() }),
                    )
                    .await
                    .unwrap();
                assert_eq!((r.turn_id, r.queued), (Some(1), false));
            }
            wait_for_status(&td, &mut c, &sid, status).await;
            assert_delivery(&history(&td, &mut c, &sid).await, "m2", 1);
            assert!(handle.inputs.lock().unwrap().iter().all(|i| !i.interject));
            td.shutdown().await;
        }
    }

    #[tokio::test]
    async fn shutdown_marks_unconfirmed_interjections_and_the_marker_survives_restart() {
        let mut td = TestDaemon::start().await;
        let mut c = td.client("a");
        let sid = start_running(&td, &mut c).await;
        let r = send(&td, &mut c, &sid, "m2", "unconfirmed when the node shuts down").await;
        assert_eq!((r.turn_id, r.queued), (Some(1), false));
        td.stop().await;
        let store = Store::open(&td.paths.db()).await.unwrap();
        assert!(store.pending_message_deliveries(&sid).await.unwrap().is_empty());
        store.close().await;

        td.start_again().await;
        wait_for_status(&td, &mut c, &sid, SessionStatus::Interrupted).await;
        let events = history(&td, &mut c, &sid).await;
        assert_delivery(&events, "m1", 0);
        assert_delivery(&events, "m2", 1);
        td.shutdown().await;
    }

    #[tokio::test]
    async fn startup_marks_durable_pending_messages_once_and_leaves_confirmed_messages_alone() {
        let mut td = TestDaemon::start().await;
        let mut c = td.client("a");
        let s: SessionSummary = c
            .call(&td, methods::SESSION_CREATE, json!({ "agent": "fake", "prompt": "hi", "message_id": "m1" }))
            .await
            .unwrap();
        wait_for_status(&td, &mut c, &s.id, SessionStatus::Idle).await;
        td.stop().await;

        // 模拟 daemon 来不及收尾：消息提交到了 SQLite，内存里的 driver 和队列已经没有了。
        let store = Store::open(&td.paths.db()).await.unwrap();
        let seq = store.max_seq(&s.id).await.unwrap();
        let mut row = store.load_sessions().await.unwrap().into_iter().find(|row| row.id == s.id).unwrap();
        row.status = SessionStatus::Running;
        store.upsert_session(&row).await.unwrap();
        store.accept_user_message(&user_event(&s.id, seq + 1, "m2"), "m2").await.unwrap();
        store.accept_user_message(&user_event(&s.id, seq + 2, "m3"), "m3").await.unwrap();
        store.close().await;

        td.start_again().await;
        wait_for_status(&td, &mut c, &s.id, SessionStatus::Interrupted).await;
        for _ in 0..2 {
            let events = history(&td, &mut c, &s.id).await;
            assert_delivery(&events, "m1", 0);
            assert_delivery(&events, "m2", 1);
            assert_delivery(&events, "m3", 1);
            td.restart().await;
        }
        td.shutdown().await;
    }

    #[tokio::test]
    async fn a_message_that_arrives_while_an_interjection_has_no_result_waits_behind_it() {
        let td = TestDaemon::start().await;
        td.fake.interject.store(true, std::sync::atomic::Ordering::SeqCst);
        td.ctx.agents.refresh_all().await;
        let mut c = td.client("a");
        let s: SessionSummary = c
            .call(&td, methods::SESSION_CREATE, json!({ "agent": "fake", "prompt": "hi", "message_id": "m1" }))
            .await
            .unwrap();
        // 等第一个 turn 结束（进程还活着）
        let t = std::time::Instant::now();
        while c.call::<SessionSummary>(&td, methods::SESSION_GET, json!({ "session_id": s.id })).await.unwrap().status
            != SessionStatus::Idle
        {
            assert!(t.elapsed() < Duration::from_secs(10));
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let sessions = td.ctx.sessions.clone();
        let sess = sessions.get(&s.id).unwrap();
        // 摆出状态：turn 已经结束，但有一条插话（m2）的结果还没回来
        let gen = {
            let mut st = sess.st.lock().await;
            assert!(st.turn.is_none() && st.driver.is_some());
            st.interjecting = 1;
            let ev = user_event(&s.id, st.row.last_seq + 1, "m2");
            td.ctx.store.accept_user_message(&ev, "m2").await.unwrap();
            sessions.publish_event(&mut st, &ev);
            st.interjection_after_turn = Some("m2".into());
            st.driver_gen
        };
        let inputs_before = td.fake.last_handle().inputs.lock().unwrap().len();
        // m3 到达：只入队，不开新 turn（否则 m2 退回时会排在它后面）
        let r = send(&td, &mut c, &s.id, "m3", "third message").await;
        assert!(r.queued && r.turn_id.is_none(), "{r:?}");
        tokio::time::sleep(Duration::from_millis(100)).await;
        {
            let st = sess.st.lock().await;
            assert!(st.turn.is_none(), "no turn may start while an interjection has no result");
            assert_eq!(st.backlog.len(), 1);
        }
        assert_eq!(td.fake.last_handle().inputs.lock().unwrap().len(), inputs_before);
        // 插话的结果回来了：没送进去（TurnEnded）。m2 按到达顺序排在 m3 前面，两条一起作为下一个 turn
        let m2 = Backlog {
            message_id: "m2".into(),
            content: "second message".into(),
            ts_ms: now_ms(),
            ord: 0,
            attachments: vec![],
        };
        sessions.on_interject_failed(&s.id, gen, m2, AdapterError::TurnEnded).await;
        let t = std::time::Instant::now();
        loop {
            if td.fake.last_handle().inputs.lock().unwrap().len() > inputs_before {
                break;
            }
            assert!(t.elapsed() < Duration::from_secs(10), "the queued messages never started a turn");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let inputs = td.fake.last_handle().inputs.lock().unwrap().clone();
        let next = inputs.last().unwrap();
        assert!(!next.interject, "a new turn, not an interjection");
        let (a, b) = (next.content.find("second message").unwrap(), next.content.find("third message").unwrap());
        assert!(a < b, "the agent sees the messages in the order the user sent them: {}", next.content);
        assert_eq!(inputs.len(), inputs_before + 1, "exactly one new turn");
        // 对称的：插话「成功」的结果回来时，如果积压里有消息在等，接着开下一个 turn
        let t = std::time::Instant::now();
        while c.call::<SessionSummary>(&td, methods::SESSION_GET, json!({ "session_id": s.id })).await.unwrap().status
            != SessionStatus::Idle
        {
            assert!(t.elapsed() < Duration::from_secs(10));
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        {
            let mut st = sess.st.lock().await;
            st.interjecting = 1;
        }
        let n = td.fake.last_handle().inputs.lock().unwrap().len();
        send(&td, &mut c, &s.id, "m4", "fourth message").await;
        tokio::time::sleep(Duration::from_millis(60)).await;
        assert_eq!(td.fake.last_handle().inputs.lock().unwrap().len(), n, "still waiting for the interjection result");
        sessions.on_interject_done(&s.id, gen).await;
        let t = std::time::Instant::now();
        while td.fake.last_handle().inputs.lock().unwrap().len() == n {
            assert!(t.elapsed() < Duration::from_secs(10), "the queued message never started a turn");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        td.shutdown().await;
    }

    /// 旧 driver 被摘掉后（`detach` 把计数清零、代号 +1），它迟到的插话结果（成功或失败）不能再减现在这个 driver 的计数。
    #[tokio::test]
    async fn a_late_interjection_result_from_a_detached_driver_leaves_the_current_queue_alone() {
        let td = TestDaemon::start().await;
        td.fake.interject.store(true, std::sync::atomic::Ordering::SeqCst);
        td.ctx.agents.refresh_all().await;
        let mut c = td.client("a");
        let s: SessionSummary = c
            .call(&td, methods::SESSION_CREATE, json!({ "agent": "fake", "prompt": "hi", "message_id": "m1" }))
            .await
            .unwrap();
        let t = std::time::Instant::now();
        while c.call::<SessionSummary>(&td, methods::SESSION_GET, json!({ "session_id": s.id })).await.unwrap().status
            != SessionStatus::Idle
        {
            assert!(t.elapsed() < Duration::from_secs(10));
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let sessions = td.ctx.sessions.clone();
        let sess = sessions.get(&s.id).unwrap();
        let gen = {
            let mut st = sess.st.lock().await;
            st.interjecting = 1; // 现在这个 driver 自己有一条插话没有结果
            let ev = user_event(&s.id, st.row.last_seq + 1, "m2");
            td.ctx.store.accept_user_message(&ev, "m2").await.unwrap();
            sessions.publish_event(&mut st, &ev);
            st.driver_gen
        };
        let old = gen - 1;
        sessions.on_interject_done(&s.id, old).await;
        assert_eq!(sess.st.lock().await.interjecting, 1, "a stale success must not be counted");
        let m2 = Backlog { message_id: "m2".into(), content: "x".into(), ts_ms: now_ms(), ord: 0, attachments: vec![] };
        sessions.on_interject_failed(&s.id, old, m2, AdapterError::Io(std::io::Error::other("gone"))).await;
        {
            let st = sess.st.lock().await;
            assert_eq!(st.interjecting, 1, "a stale failure must not be counted either");
            assert!(st.backlog.is_empty(), "a stale failure must not queue a message behind a newer turn");
        }
        assert_delivery(&history(&td, &mut c, &s.id).await, "m2", 1);
        td.shutdown().await;
    }
}

/// 已归档的会话不开新 turn：`send` 本来就拒绝，`try_begin` 是兜底——排队的消息不会在归档之后作为新 turn 发出。
/// 要摆出「已归档、backlog 里有一条消息」这个状态（等审批时已经不能归档了），所以直接用本模块的私有字段。
#[cfg(test)]
mod archived_backlog_tests {
    use super::*;
    use crate::testutil::TestDaemon;
    use serde_json::json;

    #[tokio::test]
    async fn an_archived_session_never_starts_a_turn_from_its_backlog() {
        let td = TestDaemon::start().await;
        let mut c = td.client("a");
        let s: SessionSummary = c
            .call(&td, methods::SESSION_CREATE, json!({ "agent": "fake", "prompt": "hi", "message_id": "m1" }))
            .await
            .unwrap();
        let t = std::time::Instant::now();
        while c.call::<SessionSummary>(&td, methods::SESSION_GET, json!({ "session_id": s.id })).await.unwrap().status
            != SessionStatus::Idle
        {
            assert!(t.elapsed() < Duration::from_secs(10));
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let _: anycon_protocol::Empty =
            c.call(&td, methods::SESSION_ARCHIVE, json!({ "session_id": s.id })).await.unwrap();
        let sessions = td.ctx.sessions.clone();
        let sess = sessions.get(&s.id).unwrap();
        let inputs_before = td.fake.last_handle().inputs.lock().unwrap().len();
        {
            let mut st = sess.st.lock().await;
            st.backlog.push(Backlog {
                message_id: "m2".into(),
                content: "queued".into(),
                ts_ms: now_ms(),
                ord: 1,
                attachments: vec![],
            });
            sessions.try_begin(&sess, &mut st).await;
            assert!(st.turn.is_none(), "an archived session must not start a turn");
            assert_eq!(st.backlog.len(), 1, "the message waits");
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(td.fake.last_handle().inputs.lock().unwrap().len(), inputs_before, "nothing reached the agent");
        // 取消归档之后下一次开 turn 的机会（比如 `send`）会把它连同新消息一起发出
        let _: anycon_protocol::Empty =
            c.call(&td, methods::SESSION_UNARCHIVE, json!({ "session_id": s.id })).await.unwrap();
        {
            let mut st = sess.st.lock().await;
            sessions.try_begin(&sess, &mut st).await;
            assert!(st.turn.is_some(), "once unarchived the queued message starts a turn");
        }
        td.shutdown().await;
    }
}

#[cfg(test)]
mod start_timeout_tests {
    use super::*;

    #[test]
    fn the_start_timeout_message_names_the_wait_in_words() {
        assert_eq!(describe_wait(Duration::from_secs(120)), "2 minutes");
        assert_eq!(describe_wait(Duration::from_secs(60)), "1 minute");
        assert_eq!(describe_wait(Duration::from_secs(90)), "90 seconds");
        assert_eq!(describe_wait(Duration::from_secs(1)), "1 second");
        assert_eq!(describe_wait(Duration::from_millis(400)), "400 ms");
    }
}

#[cfg(all(test, unix))]
mod disk_tests {
    use super::*;
    use crate::testutil::{eventually, TestClient, TestDaemon};
    use serde_json::json;
    use std::sync::atomic::Ordering;

    const WAIT: Duration = Duration::from_secs(10);

    async fn wait_status(td: &TestDaemon, id: &str, status: SessionStatus) {
        assert!(
            eventually(WAIT, || async { td.ctx.sessions.get(id).unwrap().st.lock().await.row.status == status }).await
        );
    }

    async fn create(
        td: &TestDaemon,
        client: &mut TestClient,
        project: Option<&str>,
        prompt: Option<&str>,
    ) -> SessionSummary {
        client.call(td, methods::SESSION_CREATE, json!({
            "agent": "fake", "project": project, "prompt": prompt, "message_id": uuid::Uuid::new_v4().to_string()
        })).await.unwrap()
    }

    #[tokio::test]
    async fn unavailable_startup_root_uses_private_fallback_for_agent_files_preview_fork_and_cleanup() {
        let disk = tempfile::tempdir().unwrap();
        let blocker = disk.path().join("file");
        std::fs::write(&blocker, "not a directory").unwrap();
        let configured = serde_json::to_string(&blocker.join("ws")).unwrap();
        let td = TestDaemon::start_with(
            &[("workspace.root", &configured), ("workspace.scratch_retention_days", "1")],
            false,
        )
        .await;
        let mut client = td.local_cli_client();
        let session = create(&td, &mut client, None, Some("hello")).await;
        wait_status(&td, &session.id, SessionStatus::Idle).await;
        let base = td.ctx.workspace.fallback_scratch();
        let path = base.join(&session.id);
        assert_eq!(td.fake.spawns.lock().unwrap()[0].cwd, path);
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&base).unwrap().permissions().mode() & 0o777, 0o700);
        std::fs::write(path.join("report.html"), "fallback report").unwrap();
        let read: anycon_protocol::FsReadResult = client
            .call(&td, methods::FS_READ, json!({"path": format!(".scratch/{}/report.html", session.id)}))
            .await
            .unwrap();
        assert_eq!(read.text, "fallback report");
        let head = anycon_protocol::PreviewRequestHead {
            method: "GET".into(),
            path: format!("/{}/report.html", session.id),
            headers: Vec::new(),
            websocket: false,
        };
        let reply = crate::preview::dirserve::prepare(&td.ctx.workspace, ".scratch", &head);
        assert_eq!(reply.status(), 200);
        use crate::preview::upstream::{Credit, Emit, UpEvent};
        let events = Arc::new(Mutex::new(Vec::new()));
        let captured = events.clone();
        let emit: Emit = Arc::new(move |event| {
            captured.lock().unwrap().push(event);
            true
        });
        crate::preview::dirserve::run(crate::preview::dirserve::DirCtx {
            workspace: td.ctx.workspace.clone(),
            dir: ".scratch".into(),
            head,
            credit: Credit::new(65536),
            emit,
        })
        .await;
        {
            let events = events.lock().unwrap();
            assert!(matches!(&events[0], UpEvent::Head(head) if head.status == 200));
            let bytes = events
                .iter()
                .filter_map(|event| match event {
                    UpEvent::Data(bytes) => Some(bytes.as_slice()),
                    _ => None,
                })
                .flatten()
                .copied()
                .collect::<Vec<_>>();
            assert_eq!(bytes, b"fallback report");
            assert!(matches!(events.last(), Some(UpEvent::End)));
        }
        let opening: anycon_protocol::PreviewOpenResult =
            client.call(&td, methods::PREVIEW_OPEN, json!({"dir": ".scratch"})).await.unwrap();
        assert_eq!(opening.dir.as_deref(), Some(".scratch"));
        let error = client
            .call::<anycon_protocol::Empty>(
                &td,
                methods::SESSION_PROMOTE,
                json!({"session_id": session.id, "name": "promoted"}),
            )
            .await
            .unwrap_err();
        assert_eq!(error.stable_code(), Some(ErrorCode::Invalid));
        assert_eq!(error.data.unwrap().reason.as_deref(), Some("scratch_on_fallback"));
        let watermark = td.ctx.sessions.get(&session.id).unwrap().st.lock().await.row.last_seq;
        td.ctx.sessions.copy_fork_scratch(&session.id, watermark, "sess_fork").await.unwrap();
        assert_eq!(std::fs::read_to_string(base.join("sess_fork/report.html")).unwrap(), "fallback report");
        let old = create(&td, &mut client, None, None).await;
        {
            let sess = td.ctx.sessions.get(&old.id).unwrap();
            let mut st = sess.st.lock().await;
            st.row.status = SessionStatus::Ended;
            st.row.updated_ms = now_ms() - 2 * 86_400_000;
        }
        td.ctx.sessions.cleanup().await;
        assert!(
            eventually(WAIT, || async {
                base.join(&old.id).is_dir() && std::fs::read_dir(base.join(&old.id)).unwrap().next().is_none()
            })
            .await
        );
        let _: anycon_protocol::Empty =
            client.call(&td, methods::SESSION_DELETE, json!({"session_id": session.id})).await.unwrap();
        assert!(!path.exists());
        td.ctx.workspace.remove_scratch("sess_fork").await;
        td.shutdown().await;
    }

    #[tokio::test]
    async fn existing_primary_scratch_fails_a_turn_without_moving_to_fallback() {
        let td = TestDaemon::start().await;
        let mut client = td.local_cli_client();
        let session = create(&td, &mut client, None, None).await;
        let root = td.ctx.workspace.root().to_path_buf();
        std::fs::rename(&root, root.with_file_name("away")).unwrap();
        td.ctx.workspace.rescan_and_notify().await;
        let _: SessionSendResult = client
            .call(
                &td,
                methods::SESSION_SEND,
                json!({
                    "session_id": session.id, "message_id": "m1", "content": "hello"
                }),
            )
            .await
            .unwrap();
        wait_status(&td, &session.id, SessionStatus::Error).await;
        let history: anycon_protocol::SessionHistoryResult =
            client.call(&td, methods::SESSION_HISTORY, json!({"session_id": session.id})).await.unwrap();
        assert!(history.events.iter().any(|event| matches!(&event.event, Event::Error { code, message, .. }
            if code == "not_found" && message.contains("not available"))));
        assert_eq!(td.fake.spawn_count(), 0);
        assert!(!td.paths.fallback_scratch().join(session.id).exists());
        td.shutdown().await;
    }

    #[tokio::test]
    async fn periodic_hang_does_not_hold_session_locks_or_close_the_agent() {
        let td = TestDaemon::start().await;
        td.ctx.workspace.create("project", false, None).await.unwrap();
        let mut client = td.local_cli_client();
        let session = create(&td, &mut client, Some("project"), Some("hold")).await;
        assert!(
            eventually(WAIT, || async {
                td.fake.handle_count() > 0 && !td.fake.last_handle().inputs.lock().unwrap().is_empty()
            })
            .await
        );
        let handle = td.fake.last_handle();
        let root = td.ctx.workspace.root().to_path_buf();
        let location = root.join(".disk-check");
        td.ctx.workspace.disk_gate().set_timeout_for_test(Duration::from_millis(100));
        let hang = td.ctx.workspace.disk_gate().hang_for_test(&location);
        tokio::time::pause();
        let gate = td.ctx.workspace.disk_gate().clone();
        let detection = tokio::spawn(async move { gate.run(&location, || ()).await });
        let started = Instant::now();
        while hang.entered_for_test() == 0 {
            assert!(started.elapsed() < WAIT);
            tokio::task::yield_now().await;
        }
        tokio::time::advance(Duration::from_millis(101)).await;
        tokio::time::resume();
        assert!(detection.await.unwrap().is_err());
        let sessions = td.ctx.sessions.clone();
        let checking = tokio::spawn(async move { sessions.recheck_running_projects().await });
        let _: SessionSummary =
            tokio::time::timeout(WAIT, client.call(&td, methods::SESSION_GET, json!({"session_id": session.id})))
                .await
                .unwrap()
                .unwrap();
        checking.await.unwrap();
        assert!(td.ctx.workspace.disk_gate().affects(&root));
        let scratch = create(&td, &mut client, None, Some("hello")).await;
        wait_status(&td, &scratch.id, SessionStatus::Idle).await;
        {
            let sess = td.ctx.sessions.get(&session.id).unwrap();
            let st = sess.st.lock().await;
            assert!(st.turn.is_some() && st.driver.is_some());
            assert!(td.ctx.workspace.project_location("project").is_err());
        }
        assert_eq!(handle.shutdowns.load(Ordering::SeqCst), 0);
        drop(hang);
        assert!(
            eventually(WAIT, || async {
                !td.ctx.workspace.disk_gate().affects(&root)
                    && td.ctx.workspace.roots()[0].state() == crate::workspace::RootState::Available
            })
            .await
        );
        td.ctx.sessions.recheck_running_projects().await;
        assert_eq!(handle.shutdowns.load(Ordering::SeqCst), 0);
        handle.release();
        wait_status(&td, &session.id, SessionStatus::Idle).await;
        td.shutdown().await;
    }

    #[tokio::test]
    async fn post_spawn_disk_error_does_not_release_other_sessions_of_the_project() {
        let td = TestDaemon::start().await;
        td.ctx.workspace.create("project", false, None).await.unwrap();
        let mut client = td.local_cli_client();
        let first = create(&td, &mut client, Some("project"), Some("hold")).await;
        assert!(
            eventually(WAIT, || async {
                td.fake.handle_count() > 0 && !td.fake.last_handle().inputs.lock().unwrap().is_empty()
            })
            .await
        );
        let handle = td.fake.last_handle();
        let (entered, release) = td.fake.pause_next_spawn();
        let second = create(&td, &mut client, Some("project"), Some("hello")).await;
        entered.await.unwrap();
        let root = td.ctx.workspace.root().to_path_buf();
        td.ctx.workspace.disk_gate().set_timeout_for_test(Duration::from_millis(100));
        let hang = td.ctx.workspace.disk_gate().hang_for_test(&root);
        release.send(()).unwrap();
        wait_status(&td, &second.id, SessionStatus::Error).await;
        let history: anycon_protocol::SessionHistoryResult =
            client.call(&td, methods::SESSION_HISTORY, json!({"session_id": second.id})).await.unwrap();
        assert!(history.events.iter().any(|event| matches!(&event.event, Event::Error { code, .. } if code == "busy")));
        assert_eq!(handle.shutdowns.load(Ordering::SeqCst), 0);
        assert!(td.ctx.sessions.get(&first.id).unwrap().st.lock().await.turn.is_some());
        drop(hang);
        handle.release();
        td.shutdown().await;
    }

    #[tokio::test]
    async fn stalled_worktree_checks_preserve_active_and_missing_state_until_recovery() {
        let td = TestDaemon::start_git(&[]).await;
        let _repo = td.new_repo("p");
        td.ctx.workspace.rescan_and_notify().await;
        let mut client = td.local_cli_client();
        let session: SessionSummary = client
            .call(
                &td,
                methods::SESSION_CREATE,
                json!({
                    "agent":"fake", "project":"p", "workspace":{"mode":"worktree"},
                    "prompt":"hold", "message_id":"m1"
                }),
            )
            .await
            .unwrap();
        assert!(
            eventually(WAIT, || async {
                td.fake.handle_count() > 0 && !td.fake.last_handle().inputs.lock().unwrap().is_empty()
            })
            .await
        );
        let handle = td.fake.last_handle();
        let sess = td.ctx.sessions.get(&session.id).unwrap();
        let root = td.ctx.workspace.root().to_path_buf();
        td.ctx.workspace.disk_gate().set_timeout_for_test(Duration::from_millis(100));
        let hang = td.ctx.workspace.disk_gate().hang_for_test(&root);
        {
            let st = sess.st.lock().await;
            assert_eq!(st.wt_row().unwrap().state, WorktreeState::Active);
            let snapshot = RunningSnapshot::of(&st);
            let wt = st.wt_row();
            drop(st);
            let check = td.ctx.sessions.recheck_action(&snapshot, wt).await;
            assert!(check.project_error.is_none() && check.worktree.is_none());
            let st = sess.st.lock().await;
            assert_eq!(st.wt_row().unwrap().state, WorktreeState::Active);
        }
        td.ctx.sessions.recheck_running_projects().await;
        {
            let mut st = sess.st.lock().await;
            td.ctx.sessions.set_worktree_state(&mut st, WorktreeState::Missing, None, None).await;
        }
        td.ctx.sessions.recheck_running_projects().await;
        assert_eq!(sess.st.lock().await.wt_row().unwrap().state, WorktreeState::Missing);
        assert_eq!(handle.shutdowns.load(Ordering::SeqCst), 0);
        drop(hang);
        assert!(
            eventually(WAIT, || async {
                !td.ctx.workspace.disk_gate().is_down(&root)
                    && td.ctx.workspace.roots()[0].state() == crate::workspace::RootState::Available
            })
            .await
        );
        td.ctx.sessions.recheck_running_projects().await;
        assert_eq!(sess.st.lock().await.wt_row().unwrap().state, WorktreeState::Active);
        assert_eq!(handle.shutdowns.load(Ordering::SeqCst), 0);
        handle.release();
        wait_status(&td, &session.id, SessionStatus::Idle).await;
        td.shutdown().await;
    }

    async fn wait_hang(hang: &crate::diskgate::HangGuard) {
        assert!(eventually(WAIT, || async { hang.entered_for_test() > 0 }).await);
    }

    async fn linked_fixture() -> (tempfile::TempDir, TestDaemon, PathBuf) {
        let temp = tempfile::tempdir().unwrap();
        let base = crate::sys::canonicalize(temp.path()).unwrap();
        let path = base.join("linked");
        std::fs::create_dir(&path).unwrap();
        let roots = serde_json::to_string(&vec![base]).unwrap();
        let td = TestDaemon::start_with(&[("workspace.link_roots", &roots)], false).await;
        td.ctx.sessions.set_recheck_every(u32::MAX);
        td.ctx.workspace.link(path.to_str().unwrap(), Some("linked")).await.unwrap();
        (temp, td, path)
    }

    #[tokio::test]
    async fn cancel_during_reuse_verification_prevents_dispatch() {
        let td = TestDaemon::start().await;
        td.ctx.sessions.set_recheck_every(u32::MAX);
        let mut client = td.local_cli_client();
        let session = create(&td, &mut client, None, Some("hello")).await;
        wait_status(&td, &session.id, SessionStatus::Idle).await;
        let handle = td.fake.last_handle();
        let root = td.ctx.workspace.root().to_path_buf();
        td.ctx.workspace.disk_gate().set_timeout_for_test(Duration::from_secs(60));
        let hang = td.ctx.workspace.disk_gate().hang_for_test(&root);
        let _: SessionSendResult = client
            .call(
                &td,
                methods::SESSION_SEND,
                json!({
                    "session_id": session.id, "message_id": "cancelled-message", "content": "must never dispatch"
                }),
            )
            .await
            .unwrap();
        wait_hang(&hang).await;
        td.ctx.sessions.cancel(&session.id).await.unwrap();
        let sess = td.ctx.sessions.get(&session.id).unwrap();
        assert!(sess.st.lock().await.turn.is_none());
        assert_eq!(handle.inputs.lock().unwrap().len(), 1);
        drop(hang);
        let _: SessionSendResult = client
            .call(
                &td,
                methods::SESSION_SEND,
                json!({
                    "session_id": session.id, "message_id": "after-cancel", "content": "continue"
                }),
            )
            .await
            .unwrap();
        wait_status(&td, &session.id, SessionStatus::Idle).await;
        let texts = handle.input_texts();
        assert_eq!(texts.len(), 2);
        assert!(!texts.iter().any(|text| text.contains("must never dispatch")));
        let history: SessionHistoryResult = client
            .call(
                &td,
                methods::SESSION_HISTORY,
                json!({
                    "session_id": session.id
                }),
            )
            .await
            .unwrap();
        assert!(history
            .events
            .iter()
            .any(|event| matches!(event.event, Event::TurnDone { reason: TurnDoneReason::Cancelled, .. })));
        td.shutdown().await;
    }

    #[tokio::test]
    async fn periodic_swap_check_leaves_root_folder_projects_alone() {
        let td = TestDaemon::start().await;
        td.ctx.sessions.set_recheck_every(u32::MAX);
        td.ctx.workspace.create("project", false, None).await.unwrap();
        let mut client = td.local_cli_client();
        let session = create(&td, &mut client, Some("project"), Some("hold")).await;
        wait_status(&td, &session.id, SessionStatus::Running).await;
        let handle = td.fake.last_handle();
        let root = td.ctx.workspace.root().to_path_buf();
        std::fs::rename(root.join("project"), root.join("old-project")).unwrap();
        std::fs::create_dir(root.join("project")).unwrap();
        td.ctx.sessions.recheck_running_projects().await;
        assert_eq!(handle.shutdowns.load(Ordering::SeqCst), 0);
        assert!(td.ctx.sessions.get(&session.id).unwrap().st.lock().await.turn.is_some());
        handle.release();
        td.shutdown().await;
    }

    #[tokio::test]
    async fn a_hang_inside_periodic_resolution_keeps_the_session_lock_free() {
        let (_temp, td, path) = linked_fixture().await;
        let mut client = td.local_cli_client();
        let session = create(&td, &mut client, Some("linked"), Some("hold")).await;
        wait_status(&td, &session.id, SessionStatus::Running).await;
        let handle = td.fake.last_handle();
        td.ctx.workspace.disk_gate().set_timeout_for_test(Duration::from_secs(60));
        let hang = td.ctx.workspace.disk_gate().hang_for_test(&path);
        assert!(td.ctx.workspace.project_location("linked").is_ok());
        td.ctx.sessions.spawn_project_recheck();
        wait_hang(&hang).await;
        td.ctx.sessions.spawn_project_recheck();
        let _: SessionSummary =
            tokio::time::timeout(WAIT, client.call(&td, methods::SESSION_GET, json!({"session_id": session.id})))
                .await
                .unwrap()
                .unwrap();
        td.ctx.sessions.sweep().await;
        assert_eq!(handle.shutdowns.load(Ordering::SeqCst), 0);
        assert!(hang.entered_for_test() >= 1);
        drop(hang);
        assert!(eventually(WAIT, || async { !td.ctx.sessions.recheck_running.load(Ordering::SeqCst) }).await);
        assert_eq!(handle.shutdowns.load(Ordering::SeqCst), 0);
        handle.release();
        td.shutdown().await;
    }

    #[tokio::test]
    async fn fork_of_primary_scratch_fails_when_the_root_is_missing() {
        let td = TestDaemon::start().await;
        td.fake.fork_supported.store(true, Ordering::SeqCst);
        td.ctx.agents.refresh_all().await;
        let mut client = td.local_cli_client();
        let session = create(&td, &mut client, None, Some("hello")).await;
        wait_status(&td, &session.id, SessionStatus::Idle).await;
        let root = td.ctx.workspace.root().to_path_buf();
        std::fs::rename(&root, root.with_file_name("away")).unwrap();
        td.ctx.workspace.rescan_and_notify().await;
        let error = client
            .call::<SessionSummary>(&td, methods::SESSION_FORK, json!({"session_id": session.id}))
            .await
            .unwrap_err();
        assert_eq!(error.stable_code(), Some(ErrorCode::NotFound));
        assert_eq!(error.data.unwrap().reason.as_deref(), Some("root_unavailable"));
        assert!(!td.ctx.workspace.fallback_scratch().exists());
        let _: anycon_protocol::Empty =
            client.call(&td, methods::SESSION_DELETE, json!({"session_id": session.id})).await.unwrap();
        let away = root.with_file_name("away");
        assert!(away.join(".scratch").join(&session.id).is_dir());
        std::fs::rename(&away, &root).unwrap();
        td.ctx.workspace.rescan_and_notify().await;
        assert!(root.join(".scratch").join(&session.id).is_dir());
        td.shutdown().await;
    }

    #[tokio::test]
    async fn fallback_retention_holds_copy_lock_and_preserves_cwd_for_resume() {
        let disk = tempfile::tempdir().unwrap();
        let blocker = disk.path().join("file");
        std::fs::write(&blocker, "block").unwrap();
        let root = serde_json::to_string(&blocker.join("ws")).unwrap();
        let td = TestDaemon::start_with(&[("workspace.root", &root), ("workspace.scratch_retention_days", "1")], false)
            .await;
        let mut client = td.local_cli_client();
        let session = create(&td, &mut client, None, Some("hello")).await;
        wait_status(&td, &session.id, SessionStatus::Idle).await;
        td.ctx.sessions.restart(&session.id).await.unwrap();
        let base = td.ctx.workspace.fallback_scratch();
        let dir = base.join(&session.id);
        std::fs::write(dir.join("old.txt"), "old").unwrap();
        let sess = td.ctx.sessions.get(&session.id).unwrap();
        {
            let mut st = sess.st.lock().await;
            st.row.status = SessionStatus::Ended;
            st.row.updated_ms = now_ms() - 2 * 86_400_000;
        }
        let hang = td.ctx.workspace.disk_gate().hang_untracked_for_test(&base);
        td.ctx.sessions.cleanup().await;
        wait_hang(&hang).await;
        let error = client
            .call::<SessionSendResult>(
                &td,
                methods::SESSION_SEND,
                json!({
                    "session_id": session.id, "message_id": "during-retention", "content": "busy"
                }),
            )
            .await
            .unwrap_err();
        assert_eq!(error.stable_code(), Some(ErrorCode::Busy));
        assert!(error.message.contains("being cleaned up"));
        for (method, params) in [
            (methods::SESSION_RESTART, json!({"session_id":session.id})),
            (methods::SESSION_ARCHIVE, json!({"session_id":session.id})),
            (methods::SESSION_UNARCHIVE, json!({"session_id":session.id})),
            (methods::SESSION_DELETE, json!({"session_id":session.id})),
            (methods::SESSION_FORK, json!({"session_id":session.id})),
            (methods::SESSION_PROMOTE, json!({"session_id":session.id, "name":"later"})),
            (methods::SESSION_REWIND, json!({"session_id":session.id, "message_id":"first", "scope":"conversation"})),
        ] {
            let error = client.call::<serde_json::Value>(&td, method, params).await.unwrap_err();
            assert_eq!(error.stable_code(), Some(ErrorCode::Busy), "{method}: {error:?}");
            assert!(error.message.contains("being cleaned up"), "{method}: {error:?}");
        }
        drop(hang);
        assert!(
            eventually(WAIT, || async {
                let st = sess.st.lock().await;
                !dir.join("old.txt").exists() && st.scratch_copy_idle().is_ok()
            })
            .await
        );
        assert!(dir.is_dir());
        let _: SessionSendResult = client
            .call(
                &td,
                methods::SESSION_SEND,
                json!({
                    "session_id": session.id, "message_id": "after-retention", "content": "continue"
                }),
            )
            .await
            .unwrap();
        wait_status(&td, &session.id, SessionStatus::Idle).await;
        assert_eq!(td.fake.spawns.lock().unwrap().last().unwrap().cwd, dir);
        assert!(!td.ctx.workspace.root().join(".scratch").join(&session.id).exists());
        td.shutdown().await;
    }

    #[tokio::test]
    async fn interjection_and_permission_grant_skip_a_hung_linked_directory() {
        let (_temp, td, path) = linked_fixture().await;
        td.fake.interject.store(true, Ordering::SeqCst);
        td.fake.interject_folds_into_turn.store(true, Ordering::SeqCst);
        td.ctx.agents.refresh_all().await;
        let mut client = td.local_cli_client();
        let holding = create(&td, &mut client, Some("linked"), Some("hold")).await;
        wait_status(&td, &holding.id, SessionStatus::Running).await;
        let handle = td.fake.last_handle();
        td.ctx.workspace.disk_gate().set_timeout_for_test(Duration::from_secs(60));
        let hang = td.ctx.workspace.disk_gate().hang_for_test(&path);
        let sessions = td.ctx.sessions.clone();
        let sid = holding.id.clone();
        let sending = tokio::spawn(async move {
            sessions
                .send(
                    &Caller::daemon(),
                    SessionSendParams {
                        session_id: sid,
                        message_id: "interject".into(),
                        content: "more".into(),
                        attachments: vec![],
                    },
                )
                .await
        });
        wait_hang(&hang).await;
        let _: SessionSummary =
            tokio::time::timeout(WAIT, client.call(&td, methods::SESSION_GET, json!({"session_id": holding.id})))
                .await
                .unwrap()
                .unwrap();
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(61)).await;
        tokio::time::resume();
        sending.await.unwrap().unwrap();
        assert!(eventually(WAIT, || async { handle.inputs.lock().unwrap().len() == 2 }).await);
        assert!(handle.inputs.lock().unwrap()[1].interject);
        assert_eq!(handle.shutdowns.load(Ordering::SeqCst), 0);
        assert!(td.ctx.workspace.disk_gate().is_down(&path));
        drop(hang);
        assert!(eventually(WAIT, || async { !td.ctx.workspace.disk_gate().is_down(&path) }).await);
        let asking = create(&td, &mut client, Some("linked"), Some("permission")).await;
        wait_status(&td, &asking.id, SessionStatus::WaitingPermission).await;
        let ask_handle = td.fake.last_handle();
        let request_id = td.ctx.sessions.get(&asking.id).unwrap().st.lock().await.perms[0].req.request_id.clone();
        let hang = td.ctx.workspace.disk_gate().hang_for_test(&path);
        let sessions = td.ctx.sessions.clone();
        let granting = tokio::spawn(async move {
            let params: PermissionRespondParams = serde_json::from_value(json!({
                "request_id": request_id, "option_id": "allow"
            }))
            .unwrap();
            sessions.respond_permission(&Caller::daemon(), params).await
        });
        wait_hang(&hang).await;
        let _: SessionSummary =
            tokio::time::timeout(WAIT, client.call(&td, methods::SESSION_GET, json!({"session_id": asking.id})))
                .await
                .unwrap()
                .unwrap();
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(61)).await;
        tokio::time::resume();
        granting.await.unwrap().unwrap();
        wait_status(&td, &asking.id, SessionStatus::Idle).await;
        assert_eq!(ask_handle.decisions.lock().unwrap()[0].1.option_id.as_deref(), Some("allow"));
        assert_eq!(handle.shutdowns.load(Ordering::SeqCst), 0);
        assert_eq!(ask_handle.shutdowns.load(Ordering::SeqCst), 0);
        drop(hang);
        handle.release();
        td.shutdown().await;
    }

    #[tokio::test]
    async fn root_worktree_rechecks_use_spawn_dir_and_never_list_the_root() {
        let td = TestDaemon::start_git(&[]).await;
        td.ctx.sessions.set_recheck_every(u32::MAX);
        let repo = td.new_repo("p");
        td.ctx.workspace.rescan_and_notify().await;
        let mut client = td.local_cli_client();
        let session: SessionSummary = client
            .call(
                &td,
                methods::SESSION_CREATE,
                json!({
                    "agent": "fake", "project": "p", "workspace": {"mode":"worktree"},
                    "prompt":"hello", "message_id":"first"
                }),
            )
            .await
            .unwrap();
        wait_status(&td, &session.id, SessionStatus::Idle).await;
        td.ctx.sessions.restart(&session.id).await.unwrap();
        let before = td.ctx.workspace.name_list_count_for_test();
        td.ctx.sessions.recheck_running_projects().await;
        assert_eq!(td.ctx.workspace.name_list_count_for_test(), before);
        let _: SessionSendResult = client
            .call(
                &td,
                methods::SESSION_SEND,
                json!({
                    "session_id":session.id, "message_id":"hold", "content":"hold"
                }),
            )
            .await
            .unwrap();
        wait_status(&td, &session.id, SessionStatus::Running).await;
        let handle = td.fake.last_handle();
        std::fs::rename(&repo, repo.with_file_name("renamed")).unwrap();
        let before = td.ctx.workspace.name_list_count_for_test();
        td.ctx.sessions.recheck_running_projects().await;
        assert_eq!(td.ctx.workspace.name_list_count_for_test(), before);
        let sess = td.ctx.sessions.get(&session.id).unwrap();
        {
            let st = sess.st.lock().await;
            assert_eq!(st.wt_row().unwrap().state, WorktreeState::Missing);
            assert!(st.turn.is_none());
            assert_eq!(st.row.status, SessionStatus::Error);
        }
        assert!(eventually(WAIT, || async { handle.shutdowns.load(Ordering::SeqCst) == 1 }).await);
        td.shutdown().await;
    }

    #[tokio::test]
    async fn fresh_opening_releases_real_linked_swaps_but_not_recorded_location_mismatches() {
        let (_temp, td, path) = linked_fixture().await;
        let mut client = td.local_cli_client();
        let active = create(&td, &mut client, Some("linked"), Some("hold")).await;
        wait_status(&td, &active.id, SessionStatus::Running).await;
        let handle = td.fake.last_handle();
        let opening = create(&td, &mut client, Some("linked"), None).await;
        let sess = td.ctx.sessions.get(&opening.id).unwrap();
        let original = {
            let mut st = sess.st.lock().await;
            let original = st.row.project_loc.clone();
            st.row.project_loc = Some("linked:/some/previous/location".into());
            original
        };
        let _: SessionSendResult = client
            .call(
                &td,
                methods::SESSION_SEND,
                json!({
                    "session_id":opening.id, "message_id":"wrong-record", "content":"first"
                }),
            )
            .await
            .unwrap();
        wait_status(&td, &opening.id, SessionStatus::Error).await;
        assert!(td.ctx.sessions.releasing.lock().unwrap().is_empty());
        assert_eq!(handle.shutdowns.load(Ordering::SeqCst), 0);
        assert!(td.ctx.sessions.get(&active.id).unwrap().st.lock().await.driver.is_some());
        sess.st.lock().await.row.project_loc = original;
        let replacement = path.with_file_name("replacement");
        std::fs::create_dir(&replacement).unwrap();
        std::fs::rename(&path, path.with_file_name("original")).unwrap();
        std::os::unix::fs::symlink(&replacement, &path).unwrap();
        let _: SessionSendResult = client
            .call(
                &td,
                methods::SESSION_SEND,
                json!({
                    "session_id":opening.id, "message_id":"real-swap", "content":"second"
                }),
            )
            .await
            .unwrap();
        wait_status(&td, &opening.id, SessionStatus::Error).await;
        assert!(eventually(WAIT, || async { handle.shutdowns.load(Ordering::SeqCst) == 1 }).await);
        assert_eq!(td.fake.spawn_count(), 1, "the fresh opening must fail before spawning");
        td.shutdown().await;
    }

    #[tokio::test]
    async fn queued_only_sends_do_not_wait_for_a_hung_linked_disk() {
        let (_temp, td, path) = linked_fixture().await;
        let mut client = td.local_cli_client();
        let session = create(&td, &mut client, Some("linked"), Some("hold")).await;
        wait_status(&td, &session.id, SessionStatus::Running).await;
        let handle = td.fake.last_handle();
        td.ctx.workspace.disk_gate().set_timeout_for_test(Duration::from_secs(60));
        let hang = td.ctx.workspace.disk_gate().hang_for_test(&path);
        let queued: SessionSendResult = tokio::time::timeout(
            WAIT,
            client.call(
                &td,
                methods::SESSION_SEND,
                json!({"session_id":session.id, "message_id":"queued", "content":"later"}),
            ),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(queued.queued);
        assert_eq!(handle.inputs.lock().unwrap().len(), 1);
        let _: anycon_protocol::Empty =
            tokio::time::timeout(WAIT, client.call(&td, methods::SESSION_CANCEL, json!({"session_id":session.id})))
                .await
                .unwrap()
                .unwrap();
        drop(hang);
        td.shutdown().await;
    }

    #[tokio::test]
    async fn fallback_retention_ignores_the_other_side_even_if_the_primary_hangs() {
        let td = TestDaemon::start_with(&[("workspace.scratch_retention_days", "1")], false).await;
        let root = td.ctx.workspace.root().to_path_buf();
        let scratch = root.join(".scratch");
        let saved = root.join(".scratch-saved");
        std::fs::rename(&scratch, &saved).unwrap();
        std::fs::write(&scratch, "not a directory").unwrap();
        let mut client = td.local_cli_client();
        let session = create(&td, &mut client, None, None).await;
        std::fs::remove_file(&scratch).unwrap();
        std::fs::rename(saved, &scratch).unwrap();
        let dir = td.ctx.workspace.fallback_scratch().join(&session.id);
        assert!(dir.is_dir());
        std::fs::write(dir.join("old"), "old").unwrap();
        let other = scratch.join(&session.id);
        std::fs::create_dir(&other).unwrap();
        std::fs::write(other.join("keep"), "keep").unwrap();
        let sess = td.ctx.sessions.get(&session.id).unwrap();
        {
            let mut st = sess.st.lock().await;
            st.row.status = SessionStatus::Ended;
            st.row.updated_ms = now_ms() - 2 * 86_400_000;
            st.promoting = true;
        }
        td.ctx.sessions.cleanup().await;
        assert!(dir.join("old").exists(), "promotion excludes this session from retention");
        sess.st.lock().await.promoting = false;
        let hang = td.ctx.workspace.disk_gate().hang_untracked_for_test(&root);
        td.ctx.sessions.cleanup().await;
        assert!(
            eventually(WAIT, || async {
                let st = sess.st.lock().await;
                !dir.join("old").exists() && st.scratch_copy_idle().is_ok()
            })
            .await
        );
        assert!(dir.is_dir());
        assert!(other.join("keep").exists());
        drop(hang);
        td.shutdown().await;
    }

    #[tokio::test]
    async fn reused_process_and_background_tasks_survive_an_unresponsive_location() {
        let (_temp, td, path) = linked_fixture().await;
        let mut client = td.local_cli_client();
        let session = create(&td, &mut client, Some("linked"), Some("hello")).await;
        wait_status(&td, &session.id, SessionStatus::Idle).await;
        let handle = td.fake.last_handle();
        handle.inject(AgentEvent::Background { tasks: 1 }).await;
        let sess = td.ctx.sessions.get(&session.id).unwrap();
        assert!(eventually(WAIT, || async { sess.st.lock().await.background_tasks == 1 }).await);
        let gen = sess.st.lock().await.driver_gen;
        td.ctx.workspace.disk_gate().set_timeout_for_test(Duration::from_secs(60));
        let hang = td.ctx.workspace.disk_gate().hang_for_test(&path);
        let _: SessionSendResult = client
            .call(
                &td,
                methods::SESSION_SEND,
                json!({
                    "session_id":session.id, "message_id":"unavailable", "content":"continue"
                }),
            )
            .await
            .unwrap();
        wait_hang(&hang).await;
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(61)).await;
        tokio::time::resume();
        wait_status(&td, &session.id, SessionStatus::Error).await;
        {
            let st = sess.st.lock().await;
            assert!(st.driver.is_some() && st.turn.is_none());
            assert_eq!(st.driver_gen, gen);
            assert_eq!(st.background_tasks, 1);
        }
        assert_eq!(handle.shutdowns.load(Ordering::SeqCst), 0);
        assert_eq!(handle.inputs.lock().unwrap().len(), 1);
        drop(hang);
        assert!(eventually(WAIT, || async { !td.ctx.workspace.disk_gate().is_down(&path) }).await);
        let _: SessionSendResult = client
            .call(
                &td,
                methods::SESSION_SEND,
                json!({
                    "session_id":session.id, "message_id":"recovered", "content":"continue now"
                }),
            )
            .await
            .unwrap();
        wait_status(&td, &session.id, SessionStatus::Idle).await;
        assert_eq!(td.fake.spawn_count(), 1);
        assert_eq!(handle.inputs.lock().unwrap().len(), 2);
        td.shutdown().await;
    }

    #[tokio::test]
    async fn reused_primary_scratch_process_survives_a_missing_root() {
        let td = TestDaemon::start().await;
        td.ctx.sessions.set_recheck_every(u32::MAX);
        let mut client = td.local_cli_client();
        let session = create(&td, &mut client, None, Some("hello")).await;
        wait_status(&td, &session.id, SessionStatus::Idle).await;
        let handle = td.fake.last_handle();
        let root = td.ctx.workspace.root().to_path_buf();
        std::fs::rename(&root, root.with_file_name("away")).unwrap();
        td.ctx.workspace.rescan_and_notify().await;
        let _: SessionSendResult = client
            .call(
                &td,
                methods::SESSION_SEND,
                json!({
                    "session_id":session.id, "message_id":"missing", "content":"continue"
                }),
            )
            .await
            .unwrap();
        wait_status(&td, &session.id, SessionStatus::Error).await;
        assert!(td.ctx.sessions.get(&session.id).unwrap().st.lock().await.driver.is_some());
        assert_eq!(handle.shutdowns.load(Ordering::SeqCst), 0);
        assert_eq!(handle.inputs.lock().unwrap().len(), 1);
        assert!(!td.ctx.workspace.fallback_scratch().join(&session.id).exists());
        td.shutdown().await;
    }

    #[tokio::test]
    async fn repeated_snapshot_changes_return_busy_without_applying_a_stale_check() {
        let td = TestDaemon::start_git(&[]).await;
        let _repo = td.new_repo("p");
        td.ctx.workspace.rescan_and_notify().await;
        let mut client = td.local_cli_client();
        let session: SessionSummary = client
            .call(
                &td,
                methods::SESSION_CREATE,
                json!({
                    "agent":"fake", "project":"p", "workspace":{"mode":"worktree"}
                }),
            )
            .await
            .unwrap();
        let sess = td.ctx.sessions.get(&session.id).unwrap();
        let calls = std::sync::atomic::AtomicUsize::new(0);
        let checked = td
            .ctx
            .sessions
            .lock_rechecked(&sess, |st| {
                calls.fetch_add(1, Ordering::SeqCst);
                st.wt.as_ref().unwrap().with(|row, _| row.created_ms += 1);
                true
            })
            .await;
        let error = match checked {
            Err(error) => error,
            Ok(_) => panic!("a changing snapshot must not be applied"),
        };
        assert_eq!(error.stable_code(), Some(ErrorCode::Busy));
        assert_eq!(calls.load(Ordering::SeqCst), 3);
        td.shutdown().await;
    }

    #[tokio::test]
    async fn queued_messages_during_a_fresh_spawn_do_not_resolve_the_working_directory() {
        let (_temp, td, path) = linked_fixture().await;
        let mut client = td.local_cli_client();
        let session = create(&td, &mut client, Some("linked"), None).await;
        let (entered, release) = td.fake.pause_next_spawn();
        let _: SessionSendResult = client
            .call(
                &td,
                methods::SESSION_SEND,
                json!({
                    "session_id":session.id, "message_id":"opening", "content":"hello"
                }),
            )
            .await
            .unwrap();
        tokio::time::timeout(WAIT, entered).await.unwrap().unwrap();
        let sess = td.ctx.sessions.get(&session.id).unwrap();
        assert!(sess.st.lock().await.spawn_dir.is_none());
        td.ctx.workspace.disk_gate().set_timeout_for_test(Duration::from_secs(60));
        let hang = td.ctx.workspace.disk_gate().hang_for_test(&path);
        let _ = td.ctx.workspace.take_sync_link_roots_for_test();
        let queued: SessionSendResult = tokio::time::timeout(
            WAIT,
            client.call(
                &td,
                methods::SESSION_SEND,
                json!({"session_id":session.id, "message_id":"queued", "content":"later"}),
            ),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(queued.queued);
        let _: anycon_protocol::Empty =
            tokio::time::timeout(WAIT, client.call(&td, methods::SESSION_CANCEL, json!({"session_id":session.id})))
                .await
                .unwrap()
                .unwrap();
        assert!(td.ctx.workspace.take_sync_link_roots_for_test().is_empty());
        drop(hang);
        release.send(()).unwrap();
        td.shutdown().await;
    }

    #[tokio::test]
    async fn a_kept_error_process_is_reaped_after_background_drain_and_idle_timeout() {
        let td = TestDaemon::start_with(&[("sessions.idle_timeout", "\"1h\"")], false).await;
        td.ctx.sessions.set_recheck_every(u32::MAX);
        let mut client = td.local_cli_client();
        let session = create(&td, &mut client, None, Some("hello")).await;
        wait_status(&td, &session.id, SessionStatus::Idle).await;
        let handle = td.fake.last_handle();
        let sess = td.ctx.sessions.get(&session.id).unwrap();
        handle.inject(AgentEvent::Background { tasks: 1 }).await;
        assert!(eventually(WAIT, || async { sess.st.lock().await.background_tasks == 1 }).await);
        let root = td.ctx.workspace.root().to_path_buf();
        std::fs::rename(&root, root.with_file_name("away")).unwrap();
        td.ctx.workspace.rescan_and_notify().await;
        let _: SessionSendResult = client
            .call(
                &td,
                methods::SESSION_SEND,
                json!({
                    "session_id":session.id, "message_id":"missing", "content":"continue"
                }),
            )
            .await
            .unwrap();
        wait_status(&td, &session.id, SessionStatus::Error).await;
        {
            let mut st = sess.st.lock().await;
            assert!(st.driver.is_some() && st.ended_since.is_some());
            st.ended_since = Some(Instant::now().checked_sub(Duration::from_secs(7200)).unwrap_or_else(Instant::now));
        }
        td.ctx.sessions.sweep().await;
        assert!(sess.st.lock().await.driver.is_some(), "background work prevents idle reaping");
        let drained_after = Instant::now();
        handle.inject(AgentEvent::Background { tasks: 0 }).await;
        assert!(eventually(WAIT, || async { sess.st.lock().await.background_tasks == 0 }).await);
        {
            let st = sess.st.lock().await;
            assert_eq!(st.row.status, SessionStatus::Error);
            assert!(st.ended_since.unwrap() >= drained_after);
        }
        td.ctx.sessions.sweep().await;
        assert!(sess.st.lock().await.driver.is_some(), "drain starts a new idle interval");
        crate::config::set_value(&td.paths, "sessions.idle_timeout", "\"1ms\"").unwrap();
        td.ctx.config.reload().unwrap();
        assert!(
            eventually(WAIT, || async {
                td.ctx.sessions.sweep().await;
                sess.st.lock().await.driver.is_none() && handle.shutdowns.load(Ordering::SeqCst) == 1
            })
            .await
        );
        assert_eq!(sess.st.lock().await.row.status, SessionStatus::Error);
        td.shutdown().await;
    }

    async fn hang_reused_opening(td: &TestDaemon, id: &str, path: &std::path::Path) -> crate::diskgate::HangGuard {
        td.ctx.workspace.disk_gate().set_timeout_for_test(Duration::from_secs(60));
        let hang = td.ctx.workspace.disk_gate().hang_for_test(path);
        let mut client = td.local_cli_client();
        let _: SessionSendResult = client
            .call(td, methods::SESSION_SEND, json!({"session_id": id, "message_id": "opening", "content": "continue"}))
            .await
            .unwrap();
        wait_hang(&hang).await;
        hang
    }

    async fn wait_overlap(td: &TestDaemon, id: &str) {
        let sess = td.ctx.sessions.get(id).unwrap();
        assert!(
            eventually(WAIT, || async {
                sess.st.lock().await.turn.as_ref().is_some_and(|turn| !turn.dispatched && turn.overlaps_agent_turn)
            })
            .await
        );
    }

    #[tokio::test]
    async fn cancelling_an_overlapping_opening_cancels_the_tracked_agent_turn() {
        let (_temp, td, path) = linked_fixture().await;
        let mut client = td.local_cli_client();
        let session = create(&td, &mut client, Some("linked"), Some("hello")).await;
        wait_status(&td, &session.id, SessionStatus::Idle).await;
        let handle = td.fake.last_handle();
        let hang = hang_reused_opening(&td, &session.id, &path).await;
        let sess = td.ctx.sessions.get(&session.id).unwrap();
        let opening_id = sess.st.lock().await.turn.as_ref().unwrap().turn_id;
        handle.inject(AgentEvent::TurnStarted).await;
        wait_overlap(&td, &session.id).await;
        let (cancel_entered, cancel_release) = handle.pause_next_cancel();
        td.ctx.sessions.cancel(&session.id).await.unwrap();
        tokio::time::timeout(WAIT, cancel_entered).await.unwrap().unwrap();
        {
            let st = sess.st.lock().await;
            let turn = st.turn.as_ref().unwrap();
            assert!(turn.by_agent && turn.turn_id > opening_id);
            assert!(turn.cancel_requested_at.is_some());
            assert_eq!(st.row.status, SessionStatus::Running);
            assert!(st.backlog.is_empty());
        }
        assert_eq!(handle.inputs.lock().unwrap().len(), 1);
        cancel_release.send(()).unwrap();
        handle
            .inject(AgentEvent::Event(Event::TurnDone { turn_id: 0, reason: TurnDoneReason::Cancelled, usage: None }))
            .await;
        wait_status(&td, &session.id, SessionStatus::Idle).await;
        drop(hang);
        let history: SessionHistoryResult =
            client.call(&td, methods::SESSION_HISTORY, json!({"session_id":session.id})).await.unwrap();
        assert!(history.events.iter().any(|event| event.turn_id == Some(opening_id)
            && matches!(event.event, Event::TurnDone { reason: TurnDoneReason::Cancelled, .. })));
        assert_eq!(handle.cancels.load(Ordering::SeqCst), 1);
        assert_eq!(handle.inputs.lock().unwrap().len(), 1);
        td.shutdown().await;
    }

    #[tokio::test]
    async fn an_overlapping_agent_completion_leaves_the_opening_pending() {
        let (_temp, td, path) = linked_fixture().await;
        let mut client = td.local_cli_client();
        let session = create(&td, &mut client, Some("linked"), Some("hello")).await;
        wait_status(&td, &session.id, SessionStatus::Idle).await;
        let handle = td.fake.last_handle();
        let hang = hang_reused_opening(&td, &session.id, &path).await;
        let sess = td.ctx.sessions.get(&session.id).unwrap();
        let opening_id = sess.st.lock().await.turn.as_ref().unwrap().turn_id;
        handle.inject(AgentEvent::TurnStarted).await;
        wait_overlap(&td, &session.id).await;
        handle.inject(AgentEvent::Event(Event::TextDelta { text: "background result".into() })).await;
        handle
            .inject(AgentEvent::Event(Event::TurnDone { turn_id: 0, reason: TurnDoneReason::Completed, usage: None }))
            .await;
        assert!(
            eventually(WAIT, || async {
                let st = sess.st.lock().await;
                st.turn.as_ref().is_some_and(|turn| turn.turn_id == opening_id && !turn.overlaps_agent_turn)
            })
            .await
        );
        {
            let st = sess.st.lock().await;
            assert_eq!(st.row.status, SessionStatus::Starting);
            assert!(!st.turn.as_ref().unwrap().dispatched);
            assert_eq!(st.backlog.len(), 1);
            assert!(st.pending_results.is_empty());
            assert!(!st.finish_notify_pending);
        }
        let history: SessionHistoryResult =
            client.call(&td, methods::SESSION_HISTORY, json!({"session_id":session.id})).await.unwrap();
        assert!(!history
            .events
            .iter()
            .any(|event| event.turn_id == Some(opening_id) && matches!(event.event, Event::TurnDone { .. })));
        assert_eq!(handle.inputs.lock().unwrap().len(), 1);
        drop(hang);
        wait_status(&td, &session.id, SessionStatus::Idle).await;
        assert_eq!(handle.inputs.lock().unwrap().len(), 2);
        td.shutdown().await;
    }

    #[tokio::test]
    async fn overlapping_permissions_survive_an_unavailable_opening() {
        let (_temp, td, path) = linked_fixture().await;
        let mut client = td.local_cli_client();
        let session = create(&td, &mut client, Some("linked"), Some("hello")).await;
        wait_status(&td, &session.id, SessionStatus::Idle).await;
        let handle = td.fake.last_handle();
        let hang = hang_reused_opening(&td, &session.id, &path).await;
        handle.inject(AgentEvent::TurnStarted).await;
        wait_overlap(&td, &session.id).await;
        handle
            .inject(AgentEvent::Permission(anycon_agent_api::PendingPermission {
                request_id: "overlapping-permission".into(),
                kind: PermissionKind::Tool,
                title: "Background tool".into(),
                detail: Default::default(),
                options: vec![],
                expires_in: None,
            }))
            .await;
        let sess = td.ctx.sessions.get(&session.id).unwrap();
        assert!(eventually(WAIT, || async { sess.st.lock().await.perms.len() == 1 }).await);
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(61)).await;
        tokio::time::resume();
        assert!(
            eventually(WAIT, || async { sess.st.lock().await.turn.as_ref().is_some_and(|turn| turn.by_agent) }).await
        );
        {
            let st = sess.st.lock().await;
            assert_eq!(st.row.status, SessionStatus::WaitingPermission);
            assert_eq!(st.perms.len(), 1);
            assert_eq!(st.perms[0].req.request_id, "overlapping-permission");
        }
        assert_eq!(td.ctx.sessions.perm_index.lock().unwrap().get("overlapping-permission"), Some(&session.id));
        assert!(handle.decisions.lock().unwrap().is_empty());
        let history: SessionHistoryResult =
            client.call(&td, methods::SESSION_HISTORY, json!({"session_id":session.id})).await.unwrap();
        assert!(!history.events.iter().any(|event| matches!(
            &event.event, Event::PermissionResolved { request_id, .. } if request_id == "overlapping-permission"
        )));
        drop(hang);
        td.shutdown().await;
    }

    #[tokio::test]
    async fn reuse_recheck_does_not_consume_the_agent_start_timeout() {
        let (_temp, td, path) = linked_fixture().await;
        let mut client = td.local_cli_client();
        let session = create(&td, &mut client, Some("linked"), Some("hello")).await;
        wait_status(&td, &session.id, SessionStatus::Idle).await;
        let handle = td.fake.last_handle();
        let hang = hang_reused_opening(&td, &session.id, &path).await;
        let sess = td.ctx.sessions.get(&session.id).unwrap();
        td.ctx.sessions.set_start_timeout(Duration::from_secs(10));
        {
            let mut st = sess.st.lock().await;
            st.turn.as_mut().unwrap().started_at =
                Instant::now().checked_sub(Duration::from_secs(11)).unwrap_or_else(Instant::now);
            st.backlog[0].content = "hold".into();
        }
        td.ctx.sessions.sweep().await;
        {
            let st = sess.st.lock().await;
            assert_eq!(st.row.status, SessionStatus::Starting);
            assert!(st.driver.is_some());
            assert!(st.turn.as_ref().unwrap().rechecking);
        }
        assert_eq!(handle.shutdowns.load(Ordering::SeqCst), 0);
        let released_at = Instant::now();
        drop(hang);
        wait_status(&td, &session.id, SessionStatus::Running).await;
        {
            let st = sess.st.lock().await;
            let turn = st.turn.as_ref().unwrap();
            assert!(turn.started_at >= released_at);
            assert!(!turn.rechecking);
        }
        assert_eq!(handle.inputs.lock().unwrap().len(), 2);
        let history: SessionHistoryResult =
            client.call(&td, methods::SESSION_HISTORY, json!({"session_id":session.id})).await.unwrap();
        assert!(!history.events.iter().any(|event| matches!(
            &event.event, Event::Error { code, .. } if code == "agent_start_timeout"
        )));
        handle.release();
        wait_status(&td, &session.id, SessionStatus::Idle).await;
        td.shutdown().await;
    }

    #[tokio::test]
    async fn an_agent_turn_overlapping_an_unavailable_opening_remains_tracked() {
        let (_temp, td, path) = linked_fixture().await;
        let mut client = td.local_cli_client();
        let session = create(&td, &mut client, Some("linked"), Some("hello")).await;
        wait_status(&td, &session.id, SessionStatus::Idle).await;
        let handle = td.fake.last_handle();
        let sess = td.ctx.sessions.get(&session.id).unwrap();
        handle.inject(AgentEvent::Background { tasks: 1 }).await;
        assert!(eventually(WAIT, || async { sess.st.lock().await.background_tasks == 1 }).await);
        td.ctx.workspace.disk_gate().set_timeout_for_test(Duration::from_secs(60));
        let hang = td.ctx.workspace.disk_gate().hang_for_test(&path);
        let _: SessionSendResult = client
            .call(
                &td,
                methods::SESSION_SEND,
                json!({
                    "session_id":session.id, "message_id":"opening", "content":"continue"
                }),
            )
            .await
            .unwrap();
        wait_hang(&hang).await;
        let opening_id = sess.st.lock().await.turn.as_ref().unwrap().turn_id;
        handle.inject(AgentEvent::Background { tasks: 0 }).await;
        handle.inject(AgentEvent::TurnStarted).await;
        assert!(
            eventually(WAIT, || async {
                let st = sess.st.lock().await;
                st.turn.as_ref().is_some_and(|turn| turn.turn_id == opening_id && turn.overlaps_agent_turn)
            })
            .await
        );
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(61)).await;
        tokio::time::resume();
        assert!(
            eventually(WAIT, || async { sess.st.lock().await.turn.as_ref().is_some_and(|turn| turn.by_agent) }).await
        );
        let agent_turn_id = {
            let st = sess.st.lock().await;
            assert_eq!(st.row.status, SessionStatus::Running);
            assert!(st.driver.is_some());
            st.turn.as_ref().unwrap().turn_id
        };
        assert!(agent_turn_id > opening_id);
        assert_eq!(handle.inputs.lock().unwrap().len(), 1, "the failed opening was not dispatched");
        handle.inject(AgentEvent::Event(Event::TextDelta { text: "background result".into() })).await;
        drop(hang);
        assert!(eventually(WAIT, || async { !td.ctx.workspace.disk_gate().is_down(&path) }).await);
        handle
            .inject(AgentEvent::Event(Event::TurnDone { turn_id: 0, reason: TurnDoneReason::Completed, usage: None }))
            .await;
        wait_status(&td, &session.id, SessionStatus::Error).await;
        let history: SessionHistoryResult =
            client.call(&td, methods::SESSION_HISTORY, json!({"session_id":session.id})).await.unwrap();
        assert!(history.events.iter().any(|event| event.turn_id == Some(opening_id)
            && matches!(event.event, Event::TurnDone { reason: TurnDoneReason::Error, .. })));
        assert!(history.events.iter().any(|event| event.turn_id == Some(agent_turn_id)
            && matches!(&event.event, Event::TurnStart { message_id, .. } if message_id.is_empty())));
        assert!(history.events.iter().any(|event| event.turn_id == Some(agent_turn_id)
            && matches!(&event.event, Event::TextDelta { text } if text == "background result")));
        assert!(history.events.iter().any(|event| event.turn_id == Some(agent_turn_id)
            && matches!(event.event, Event::TurnDone { reason: TurnDoneReason::Completed, .. })));
        assert_eq!(handle.shutdowns.load(Ordering::SeqCst), 0);
        assert_eq!(handle.inputs.lock().unwrap().len(), 1);
        {
            let st = sess.st.lock().await;
            assert!(st.backlog_paused);
            assert_eq!(st.backlog.len(), 1);
            assert!(!st.queued);
        }
        let _: SessionSendResult = client
            .call(
                &td,
                methods::SESSION_SEND,
                json!({"session_id":session.id, "message_id":"next-send", "content":"now retry"}),
            )
            .await
            .unwrap();
        wait_status(&td, &session.id, SessionStatus::Idle).await;
        let texts = handle.input_texts();
        assert_eq!(texts.len(), 2);
        assert!(texts[1].contains("continue") && texts[1].contains("now retry"));
        td.shutdown().await;
    }

    #[tokio::test]
    async fn agent_turns_after_a_failed_opening_stay_errors_for_flow_collection() {
        use crate::flows::collect::{classify, observe, Outcome, RoleKind, Seen};

        let (_temp, td, path) = linked_fixture().await;
        let mut client = td.local_cli_client();
        let session = create(&td, &mut client, Some("linked"), Some("hello")).await;
        wait_status(&td, &session.id, SessionStatus::Idle).await;
        let handle = td.fake.last_handle();
        let hang = hang_reused_opening(&td, &session.id, &path).await;
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(61)).await;
        tokio::time::resume();
        wait_status(&td, &session.id, SessionStatus::Error).await;
        drop(hang);
        assert!(eventually(WAIT, || async { !td.ctx.workspace.disk_gate().is_down(&path) }).await);

        for _ in 0..2 {
            handle.inject(AgentEvent::TurnStarted).await;
            wait_status(&td, &session.id, SessionStatus::Running).await;
            handle
                .inject(AgentEvent::Event(Event::TurnDone {
                    turn_id: 0,
                    reason: TurnDoneReason::Completed,
                    usage: None,
                }))
                .await;
            wait_status(&td, &session.id, SessionStatus::Error).await;
            let observed = observe(&td.ctx.sessions, Some(&session.id), false).await.unwrap();
            assert!(matches!(observed.seen, Seen::Live(view) if view.status == SessionStatus::Error && !view.busy));
            assert_eq!(observed.last_turn.as_ref().unwrap().reason, Some(TurnDoneReason::Completed));
            assert!(matches!(
                classify(&observed.seen, observed.last_turn.as_ref(), observed.last_error.as_ref(), RoleKind::Local,),
                Outcome::Failed(_)
            ));
            let sess = td.ctx.sessions.get(&session.id).unwrap();
            let st = sess.st.lock().await;
            assert!(st.driver.is_some() && st.ended_since.is_some());
            assert!(st.backlog_paused);
            assert_eq!(st.backlog.len(), 1);
            assert_eq!(handle.inputs.lock().unwrap().len(), 1);
        }
        td.shutdown().await;
    }

    #[tokio::test]
    async fn an_agent_started_turn_with_pending_permissions_still_starts_running() {
        let td = TestDaemon::start().await;
        let mut client = td.local_cli_client();
        let session = create(&td, &mut client, None, Some("hello")).await;
        wait_status(&td, &session.id, SessionStatus::Idle).await;
        let handle = td.fake.last_handle();
        handle
            .inject(AgentEvent::Permission(anycon_agent_api::PendingPermission {
                request_id: "pending-before-agent-turn".into(),
                kind: PermissionKind::Tool,
                title: "Background tool".into(),
                detail: Default::default(),
                options: vec![],
                expires_in: None,
            }))
            .await;
        let sess = td.ctx.sessions.get(&session.id).unwrap();
        assert!(eventually(WAIT, || async { sess.st.lock().await.perms.len() == 1 }).await);
        handle.inject(AgentEvent::TurnStarted).await;
        wait_status(&td, &session.id, SessionStatus::Running).await;
        {
            let st = sess.st.lock().await;
            assert!(st.turn.as_ref().unwrap().by_agent);
            assert_eq!(st.perms.len(), 1);
        }
        assert!(handle.decisions.lock().unwrap().is_empty());
        td.shutdown().await;
    }

    #[tokio::test]
    async fn a_reused_spawn_directory_mismatch_releases_the_project() {
        let (_temp, td, path) = linked_fixture().await;
        let mut client = td.local_cli_client();
        let active = create(&td, &mut client, Some("linked"), Some("hold")).await;
        wait_status(&td, &active.id, SessionStatus::Running).await;
        let active_handle = td.fake.last_handle();
        let reused = create(&td, &mut client, Some("linked"), Some("hello")).await;
        wait_status(&td, &reused.id, SessionStatus::Idle).await;
        let reused_handle = td.fake.last_handle();
        td.ctx.sessions.get(&reused.id).unwrap().st.lock().await.spawn_dir = Some(path.with_file_name("previous"));
        let _: SessionSendResult = client
            .call(
                &td,
                methods::SESSION_SEND,
                json!({
                    "session_id":reused.id, "message_id":"mismatch", "content":"continue"
                }),
            )
            .await
            .unwrap();
        wait_status(&td, &reused.id, SessionStatus::Error).await;
        assert!(
            eventually(WAIT, || async {
                active_handle.shutdowns.load(Ordering::SeqCst) == 1
                    && reused_handle.shutdowns.load(Ordering::SeqCst) == 1
            })
            .await
        );
        assert_eq!(reused_handle.inputs.lock().unwrap().len(), 1);
        td.shutdown().await;
    }

    #[tokio::test]
    async fn enabling_interjection_after_a_skipped_recheck_keeps_the_message_queued() {
        let (_temp, td, _path) = linked_fixture().await;
        td.fake.interject.store(true, Ordering::SeqCst);
        td.fake.interject_folds_into_turn.store(true, Ordering::SeqCst);
        td.ctx.agents.refresh_all().await;
        let mut client = td.local_cli_client();
        let session = create(&td, &mut client, Some("linked"), Some("hold")).await;
        wait_status(&td, &session.id, SessionStatus::Running).await;
        let handle = td.fake.last_handle();
        let sess = td.ctx.sessions.get(&session.id).unwrap();
        td.fake.interject.store(false, Ordering::SeqCst);
        td.ctx.agents.refresh_all().await;
        assert!(!td.ctx.agents.info("fake").unwrap().capabilities.interject);
        let sessions = &td.ctx.sessions;
        let (st, check) = sessions.lock_rechecked(&sess, |st| sessions.can_interject(st)).await.unwrap();
        assert!(!check.rechecked);
        drop(st);
        td.fake.interject.store(true, Ordering::SeqCst);
        td.ctx.agents.refresh_all().await;
        assert!(td.ctx.agents.info("fake").unwrap().capabilities.interject);
        let mut st = sess.st.lock().await;
        let result = sessions
            .send_locked(
                &sess,
                &mut st,
                &Caller::daemon(),
                SessionSendParams {
                    session_id: session.id.clone(),
                    message_id: "queued".into(),
                    content: "do this later".into(),
                    attachments: vec![],
                },
                check,
            )
            .await
            .unwrap();
        assert!(result.queued);
        assert_eq!(st.interjecting, 0);
        drop(st);
        assert_eq!(handle.inputs.lock().unwrap().len(), 1);
        handle.release();
        wait_status(&td, &session.id, SessionStatus::Idle).await;
        td.shutdown().await;
    }
}
