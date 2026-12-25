//! 测试支撑：一个可编排的假 adapter（不依赖 `crates/adapters` 的 mock）。
//!
//! 只在 `cfg(test)` 或 `testing` feature 下编译。行为由 prompt 里的关键词控制：
//!
//! | 关键词 | 行为 |
//! |---|---|
//! | （无） | `TextDelta("echo: <内容>")` → `TextDone` → `TurnDone(completed)` |
//! | `permission` | 发一个 `kind = tool` 的权限请求并等答复；允许 → `ToolCall`/`ToolResult`，拒绝 → `TextDelta("skipped")` |
//! | `question` / `plan` / `modechange` | 发对应 kind 的权限请求 |
//! | `permission` + `evilcommand` | 工具权限请求的命令里带 `\r`、ESC[2K，并且把 `TAILMARK-DO-NOT-HIDE` 放在 2000 多个字符之后 |
//! | `slow` | 5 段文本，每段 200 ms，可被 `cancel` 打断（`TurnDone(cancelled)`） |
//! | `hold` | 发一段文本后一直等，直到 `cancel` 或测试调用 `HandleLog::release()` |
//! | `crash` | 发 `Exited { code: 1, error }`（turn 没结束） |
//! | `exit` | 正常 `TurnDone` 之后发 `Exited { error: None }` |
//! | `closechannel` | 和 `crash` / `exit` 连用：发完 `Exited` 立刻关闭事件通道（真实 claude adapter 就是这样），用来测 `Exited` 只处理一次 |
//! | `error` | 发 `Error` 事件然后 `TurnDone(error)` |
//! | `title` | 发 `AgentEvent::Title("Agent title")` |
//! | `maxturns` | 回显后以 `TurnDone(max_turns)` 结束 |
//! | `bigresult` | 一个 `Bash` 工具调用，`tool_result.output` 是 300 KB（`BIGSTART…BIGEND`），无需审批 |
//! | `bigdelta` | 一个 `Bash` 工具调用，先流式发 200 KB 的 `tool_output_delta`，再发一个很小的结果 |
//! | `bigtext` | 回显之外再发一个 150 KB 的 `text_delta` |
//! | `modechange yolo` | `modechange` 的目标模式是 `yolo`（默认是 `plan`） |
//!
//! 关键词之外，测试可以用 [`HandleLog::inject`] 直接往事件通道里塞事件（比如后台任务数、agent 自己开的 turn），
//! 或者用 [`FakeAdapter::set_responder`] 按消息内容编排一轮的回复（[`FakeReply`]：文字、写进工作目录的文件、结束原因、错误、后台任务数）；
//! 编排器返回 `None` 的消息仍按上面的关键词处理；它给了回复的消息不看关键词，也不发 `ThinkingDelta`。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anycon_agent_api::{
    Adapter, AdapterError, AgentEvent, AgentHandle, PendingPermission, PermissionDecision, ProbeContext, ResumeHandle,
    SettingsApply, SpawnRequest, TaskReply, UserInput,
};
use anycon_protocol::{
    AgentCapabilities, AgentInfo, AgentStatus, Choice, ConfigOption, ConfigOptionKind, Event, ModeInfo, ModeRisk,
    ModelInfo, PermissionDetail, PermissionKind, PermissionOption, PermissionOptionKind, Question, SessionSettings,
    SessionTaskOutputResult, ThinkingOptions, ToolCategory, ToolPermissionDetail, TurnDoneReason, Usage,
};
use tokio::sync::{mpsc, oneshot, Notify};

pub mod preview;

pub use crate::mirror::serve::runs::MirrorLimits;

/// 一次 spawn 的记录。
#[derive(Debug, Clone)]
pub struct SpawnRecord {
    pub session_id: String,
    pub cwd: PathBuf,
    pub settings: SessionSettings,
    pub resume: Option<ResumeHandle>,
    pub fork_from: Option<ResumeHandle>,
    pub allow_account_switch: bool,
    pub env: HashMap<String, String>,
}

/// 每个 handle 的可观察状态。
#[derive(Default)]
pub struct HandleLog {
    pub inputs: Mutex<Vec<UserInput>>,
    pub shutdowns: AtomicUsize,
    pub cancels: AtomicUsize,
    /// `stop_task` 收到的任务 id。
    pub stopped_tasks: Mutex<Vec<String>>,
    pub decisions: Mutex<Vec<(String, PermissionDecision)>>,
    pub settings: Mutex<Vec<SessionSettings>>,
    /// 收到 cancel 之后多久才真正结束 `hold` 的 turn（测「取消已发出、turn 还没收尾」的窗口）。
    pub cancel_delay: Mutex<Duration>,
    cancel_pause: Mutex<Option<(oneshot::Sender<()>, oneshot::Receiver<()>)>>,
    pub fail_send: AtomicBool,
    /// 在 `shutdown` 期间用此事件代替正常退出。
    pub shutdown_event: Mutex<Option<AgentEvent>>,
    closed: Notify,
    turn_finished: Notify,
    release: Notify,
    cancel_gen: AtomicUsize,
    cancel_notify: Notify,
    /// 弱引用：不能因为测试能注入就让通道关不掉（`closechannel` 依赖 handle 放掉发送端后通道关闭）。
    injector: Mutex<Option<mpsc::WeakSender<AgentEvent>>>,
}

impl HandleLog {
    pub fn pause_next_cancel(&self) -> (oneshot::Receiver<()>, oneshot::Sender<()>) {
        let (entered, wait_entered) = oneshot::channel();
        let (release, wait_release) = oneshot::channel();
        *self.cancel_pause.lock().unwrap() = Some((entered, wait_release));
        (wait_entered, release)
    }

    /// 让一个 `hold` 状态的 turn 正常结束。
    pub fn release(&self) {
        self.release.notify_one();
    }
    fn fire_cancel(&self) {
        self.cancel_gen.fetch_add(1, Ordering::SeqCst);
        self.cancel_notify.notify_waiters();
    }
    /// `start` 之后发生过 cancel 就返回。
    async fn wait_cancel(&self, start: usize) {
        loop {
            let n = self.cancel_notify.notified();
            tokio::pin!(n);
            n.as_mut().enable();
            if self.cancel_gen.load(Ordering::SeqCst) != start {
                return;
            }
            n.await;
        }
    }
    pub async fn closed(&self) {
        self.closed.notified().await;
    }

    pub async fn turn_finished(&self) {
        self.turn_finished.notified().await;
    }

    pub fn input_texts(&self) -> Vec<String> {
        self.inputs.lock().unwrap().iter().map(|i| i.content.clone()).collect()
    }
    /// 像 adapter 自己发出的一样，往这个 handle 的事件通道里塞一个事件（agent 不经 `send` 主动做的事：
    /// 后台任务数变化、agent 自己开的 turn 及其事件）。
    pub async fn inject(&self, ev: AgentEvent) {
        let tx = self.injector.lock().unwrap().as_ref().and_then(mpsc::WeakSender::upgrade);
        tx.expect("event channel is open").send(ev).await.expect("event channel is open");
    }
}

type NativeListPause = (tokio::sync::oneshot::Sender<()>, tokio::sync::oneshot::Receiver<()>);

pub struct FakeAdapter {
    id: &'static str,
    pub probe_calls: AtomicUsize,
    pub full_probes: AtomicUsize,
    pub max_concurrent_probes: AtomicUsize,
    cur_probes: AtomicUsize,
    version: Mutex<String>,
    probe_delay: Mutex<Duration>,
    pub spawn_delay: Mutex<Duration>,
    spawn_pause: Mutex<Option<NativeListPause>>,
    mirrorable: AtomicBool,
    mirror_reviewer: AtomicBool,
    pub fail_spawn: Mutex<Option<AdapterErrorKind>>,
    pub spawns: Mutex<Vec<SpawnRecord>>,
    pub handles: Mutex<Vec<Arc<HandleLog>>>,
    pub resume_supported: AtomicBool,
    pub fork_supported: AtomicBool,
    pub rewind_supported: AtomicBool,
    pub import_supported: AtomicBool,
    pub native_sessions: Mutex<Vec<(PathBuf, anycon_protocol::NativeSession)>>,
    pub fail_native_list: AtomicBool,
    native_list_pause: Mutex<Option<NativeListPause>>,
    /// 模拟分叉进程意外写入源会话。
    pub fork_returns_source: AtomicBool,
    /// 像真实 adapter 一样在每一轮（没出错、不是插话）结束前用 `ResumeUpdated` 报告新的分叉边界：
    /// `launch_args.fake_fork` 是开这一轮的消息 id。缺省关，免得改动别的测试看到的 `launch_args`。
    pub fork_boundaries: AtomicBool,
    pub interject: AtomicBool,
    /// `capabilities.task_control`（探测时读）。
    pub task_control: AtomicBool,
    /// `capabilities.system_prompt`（探测时读，默认 true；改了要 `agent.list { refresh: true }` 重新探测）。
    pub system_prompt: AtomicBool,
    /// 一次性调用能力开关（默认 false，修改后重新探测）。
    pub oneshot: AtomicBool,
    /// 一次性调用的预设返回值、延迟和收到的请求（Debug 不输出内容）。
    pub oneshot_result: Mutex<Result<anycon_agent_api::OneshotReply, anycon_agent_api::OneshotError>>,
    pub oneshot_delay: Mutex<Duration>,
    /// `account_usage` 的回答：`None` = 不支持，`Err` = 读不到。
    pub account_usage: Mutex<Option<std::result::Result<Vec<anycon_protocol::UsageWindow>, String>>>,
    pub usage_reads: AtomicUsize,
    pub oneshot_requests: Mutex<Vec<anycon_agent_api::OneshotRequest>>,
    /// `capabilities.attachments`（探测时读；默认四种图片，改了要 `agent.list { refresh: true }` 重新探测）。
    pub attachments: Mutex<Vec<String>>,
    /// 设了就让 `send` 像真实 adapter（Claude Code）一样在送出那一刻读 `attachment_paths`：读不了返回 `AdapterError::Io`。
    pub read_attachments: AtomicBool,
    /// `set_settings` 返回 `restart_required = true`
    pub restart_on_settings: AtomicBool,
    pub status: Mutex<AgentStatus>,
    counter: AtomicUsize,
    /// 设了就让之后所有插话按这种方式失败（`None` = 按真实 adapter 的约定：没有进行中的 turn 才 `TurnEnded`）。
    pub interject_failure: Arc<Mutex<Option<InterjectFailure>>>,
    /// 设了就让被接受的插话像真实 adapter 那样**并入当前 turn**：记下输入、返回 `Ok`，不另起一个会自己结束的任务
    /// 测试「adapter 接受了但没确认读到」时必须打开此选项。默认把每条输入当成独立的小 turn，并自动确认插话。
    /// 打开后由测试通过 `HandleLog::inject` 注入 `AgentEvent::InterjectionRead` 来确认。
    pub interject_folds_into_turn: Arc<AtomicBool>,
    /// `InterjectFailure::Hang` 等的门：`notify_one()` 放行一条挂住的（或下一条）插话。
    pub interject_gate: Arc<Notify>,
    /// 新 handle 的 `cancel_delay`。
    pub cancel_delay: Mutex<Duration>,
    /// 关闭一个 handle 要多久（测「resume 前先等旧进程关完」）。
    pub shutdown_delay: Arc<Mutex<Duration>>,
    /// `spawn:<n>` / `shutdown_done:<n>` 的发生顺序。
    pub order: Arc<Mutex<Vec<String>>>,
    /// 新 handle 的 `AgentHandle::pid()`（预览按它判断监听端口是不是会话起的）；默认 `None`。
    pub pid: Mutex<Option<u32>>,
    /// `Adapter::driver()` / `AgentInfo.driver`；默认 `mock`。
    pub driver: Mutex<&'static str>,
    /// 声明 `no_push` 选项（「不 push、不开 PR」，docs/spec/daemon.md § 22.5）；默认不声明（改了要 `agent.list { refresh: true }` 重新探测）。
    pub declare_no_push: AtomicBool,
    /// 是否声明无人值守模式；改变后重新探测。
    pub unattended: AtomicBool,
    /// `plan` 模式是否也声明无人值守（和 `unattended`（`ask` 模式）分开：让缺省模式和第一个无人值守的模式不是同一个）。
    pub plan_unattended: AtomicBool,
    /// 按消息编排回复（[`FakeAdapter::set_responder`]）；`None` = 只按关键词。拉起 handle 时取一份，之后改它只影响新拉起的 handle。
    responder: Mutex<Option<Responder>>,
}

/// 编排器看到的一条消息（[`FakeAdapter::set_responder`]）。
#[derive(Debug, Clone)]
pub struct FakeRequest {
    pub session_id: String,
    /// 会话的工作目录（`SpawnRequest.cwd`：运行的会话是运行的 worktree）。
    pub cwd: PathBuf,
    pub message_id: String,
    pub content: String,
    /// 这是这个 handle 收到的第几条消息（从 1 起，插话也算）。
    pub nth: usize,
}

/// 假 agent 对一条消息的一轮回复（流程的测试用：docs/spec/daemon.md § 30.8 收尾表里的每一行都能摆出来）。按字段的顺序发生：
/// 先等 `delay`，写 `files`，发 `text`，报告 `background_tasks`，发 `error`，最后 `TurnDone(end)`。
#[derive(Debug, Clone)]
pub struct FakeReply {
    /// 一个文字块（`TextDelta` + `TextDone`）；空串不发。
    pub text: String,
    /// 回复之前写进工作目录的文件：相对 `FakeRequest.cwd` 的路径（可以带子目录，自动建）→ 内容。
    pub files: Vec<(String, Vec<u8>)>,
    /// 这一轮怎么结束。
    pub end: TurnDoneReason,
    /// `TurnDone` 之前发的 `error` 事件：`(code, resets_at_ms)`，`recoverable = true`。
    pub error: Option<(String, Option<u64>)>,
    /// `TurnDone` 之前报告的后台任务数（`AgentEvent::Background`）；0 不报。之后由测试用 [`HandleLog::inject`] 降到 0、
    /// 或者注入 agent 自己开的一轮（`AgentEvent::TurnStarted` 加事件）。
    pub background_tasks: u32,
    /// 回复之前先等多久（可被 `cancel` 打断：打断时不写文件、不发文字，以 `TurnDone(cancelled)` 结束）。
    pub delay: Duration,
}

impl Default for FakeReply {
    fn default() -> Self {
        FakeReply {
            text: String::new(),
            files: Vec::new(),
            end: TurnDoneReason::Completed,
            error: None,
            background_tasks: 0,
            delay: Duration::ZERO,
        }
    }
}

impl FakeReply {
    /// 只回一段文字、正常结束。
    pub fn text(t: impl Into<String>) -> Self {
        FakeReply { text: t.into(), ..Default::default() }
    }
}

/// 编排器：看一条消息，返回这一轮怎么回复；`None` 按关键词处理（见模块说明的表）。
pub type Responder = Arc<dyn Fn(&FakeRequest) -> Option<FakeReply> + Send + Sync>;

/// 假 adapter 对**插话**（`UserInput.interject = true`）的失败方式。
#[derive(Debug, Clone)]
pub enum InterjectFailure {
    /// 返回 `AdapterError::TurnEnded`（turn 刚结束）。
    TurnEnded,
    /// 先把当前 turn 结束掉（`TurnDone` 进事件通道，但 daemon 还没读到），再返回 `TurnEnded`——真实的竞态。
    EndTurnThenTurnEnded,
    /// 返回别的错误（超时之类）；当前 turn 照常继续。
    Other(String),
    /// `send` 一直不返回，直到测试调用 `FakeAdapter::interject_gate.notify_one()`，然后像被接受一样返回（要配合
    /// `interject_folds_into_turn`）。用来摆出「插话在途时 daemon 自己结束了 turn」。
    Hang,
    /// 进入 `send` 时通知测试，放行后返回失败。
    HangThenReject(Arc<Notify>),
}

#[derive(Debug, Clone)]
pub enum AdapterErrorKind {
    NotInstalled,
    NotAuthenticated,
    /// `AdapterError::AgentConfig`（agent 自己的配置和会话对不上）
    AgentConfig(String),
    Other(String),
}

impl FakeAdapter {
    pub fn pause_next_native_list(&self) -> (tokio::sync::oneshot::Receiver<()>, tokio::sync::oneshot::Sender<()>) {
        let (entered, reached) = tokio::sync::oneshot::channel();
        let (release, wait) = tokio::sync::oneshot::channel();
        *self.native_list_pause.lock().unwrap() = Some((entered, wait));
        (reached, release)
    }

    pub fn new(id: &'static str) -> Arc<Self> {
        Arc::new(FakeAdapter {
            id,
            probe_calls: AtomicUsize::new(0),
            full_probes: AtomicUsize::new(0),
            max_concurrent_probes: AtomicUsize::new(0),
            cur_probes: AtomicUsize::new(0),
            version: Mutex::new("1.0.0".into()),
            probe_delay: Mutex::new(Duration::ZERO),
            spawn_delay: Mutex::new(Duration::ZERO),
            spawn_pause: Mutex::new(None),
            mirrorable: AtomicBool::new(false),
            mirror_reviewer: AtomicBool::new(false),
            fail_spawn: Mutex::new(None),
            spawns: Mutex::new(Vec::new()),
            handles: Mutex::new(Vec::new()),
            resume_supported: AtomicBool::new(true),
            fork_supported: AtomicBool::new(false),
            rewind_supported: AtomicBool::new(true),
            import_supported: AtomicBool::new(false),
            native_sessions: Mutex::new(Vec::new()),
            fail_native_list: AtomicBool::new(false),
            native_list_pause: Mutex::new(None),
            fork_returns_source: AtomicBool::new(false),
            fork_boundaries: AtomicBool::new(false),
            interject: AtomicBool::new(false),
            task_control: AtomicBool::new(false),
            system_prompt: AtomicBool::new(true),
            oneshot: AtomicBool::new(false),
            oneshot_result: Mutex::new(Ok(anycon_agent_api::OneshotReply {
                text: r#"{"rules":[]}"#.into(),
                ..Default::default()
            })),
            oneshot_delay: Mutex::new(Duration::ZERO),
            oneshot_requests: Mutex::new(Vec::new()),
            account_usage: Mutex::new(None),
            usage_reads: AtomicUsize::new(0),
            attachments: Mutex::new(
                ["image/png", "image/jpeg", "image/gif", "image/webp"].iter().map(|m| m.to_string()).collect(),
            ),
            read_attachments: AtomicBool::new(false),
            restart_on_settings: AtomicBool::new(false),
            status: Mutex::new(AgentStatus::Ready),
            counter: AtomicUsize::new(0),
            interject_failure: Arc::new(Mutex::new(None)),
            interject_folds_into_turn: Arc::new(AtomicBool::new(false)),
            interject_gate: Arc::new(Notify::new()),
            cancel_delay: Mutex::new(Duration::ZERO),
            shutdown_delay: Arc::new(Mutex::new(Duration::ZERO)),
            order: Arc::new(Mutex::new(Vec::new())),
            pid: Mutex::new(None),
            driver: Mutex::new("mock"),
            declare_no_push: AtomicBool::new(false),
            unattended: AtomicBool::new(true),
            plan_unattended: AtomicBool::new(false),
            responder: Mutex::new(None),
        })
    }

    /// 换上（`None` 去掉）消息编排器。之后拉起的 handle 用它：`send` 先问它，它给了 [`FakeReply`] 就照着回，给 `None` 按关键词。
    ///
    pub fn set_responder(&self, r: Option<Responder>) {
        *self.responder.lock().unwrap() = r;
    }

    /// 之后拉起的 handle 报告这个 pid（测试里常用 `std::process::id()`：测试进程自己开的监听 socket 就算「会话起的」）。
    pub fn set_pid(&self, pid: Option<u32>) {
        *self.pid.lock().unwrap() = pid;
    }

    pub fn set_version(&self, v: &str) {
        *self.version.lock().unwrap() = v.to_string();
    }
    pub fn set_probe_delay(&self, d: Duration) {
        *self.probe_delay.lock().unwrap() = d;
    }
    pub fn set_spawn_delay(&self, d: Duration) {
        *self.spawn_delay.lock().unwrap() = d;
    }
    pub fn pause_next_spawn(&self) -> (oneshot::Receiver<()>, oneshot::Sender<()>) {
        let (entered, wait_entered) = oneshot::channel();
        let (release, wait_release) = oneshot::channel();
        *self.spawn_pause.lock().unwrap() = Some((entered, wait_release));
        (wait_entered, release)
    }

    pub fn spawn_count(&self) -> usize {
        self.spawns.lock().unwrap().len()
    }
    pub fn handle(&self, idx: usize) -> Arc<HandleLog> {
        self.handles.lock().unwrap()[idx].clone()
    }
    /// 已经拉起了几个 handle（`session.create` 一返回，agent 进程还不一定拉起来了：要用 `last_handle` 先等它大于 0）。
    pub fn handle_count(&self) -> usize {
        self.handles.lock().unwrap().len()
    }
    pub fn last_handle(&self) -> Arc<HandleLog> {
        self.handles.lock().unwrap().last().cloned().expect("no handle spawned yet")
    }

    fn info(&self, cheap_prev: Option<&AgentInfo>) -> AgentInfo {
        let version = self.version.lock().unwrap().clone();
        let status = *self.status.lock().unwrap();
        let resume = self.resume_supported.load(Ordering::SeqCst);
        let mut info = AgentInfo {
            host: None,
            id: self.id.to_string(),
            label: "Fake Agent".into(),
            driver: self.driver.lock().unwrap().to_string(),
            enabled: true,
            status,
            version: Some(version),
            path: Some("/usr/local/bin/fake-agent".into()),
            issue: None,
            models: vec![],
            commands: Vec::new(),
            allow_custom_model: false,
            modes: vec![],
            options: vec![],
            capabilities: AgentCapabilities {
                resume,
                interrupt: true,
                interject: self.interject.load(Ordering::SeqCst),
                task_control: self.task_control.load(Ordering::SeqCst),
                attachments: self.attachments.lock().unwrap().clone(),
                thinking_stream: true,
                usage: true,
                structured_output: false,
                env: true,
                rewind: self.rewind_supported.load(Ordering::SeqCst),
                rewind_files: self.rewind_supported.load(Ordering::SeqCst),
                fork: self.fork_supported.load(Ordering::SeqCst),
                import: self.import_supported.load(Ordering::SeqCst),
                system_prompt: self.system_prompt.load(Ordering::SeqCst),
                mirrorable: self.mirrorable.load(Ordering::SeqCst),
                mirror_reviewer: self.mirror_reviewer.load(Ordering::SeqCst),
                oneshot: self.oneshot.load(Ordering::SeqCst),
            },
            probed_at_ms: crate::util::now_ms(),
        };
        if status != AgentStatus::Ready {
            info.issue = Some(anycon_protocol::AgentIssue {
                code: "not_ready".into(),
                message: format!("fake status {status:?}"),
                hint: Some("fix it".into()),
            });
        }
        match cheap_prev {
            Some(prev) if !prev.models.is_empty() => {
                info.models = prev.models.clone();
                info.modes = prev.modes.clone();
                info.options = prev.options.clone();
            }
            _ => {
                self.full_probes.fetch_add(1, Ordering::SeqCst);
                let choice = |id: &str| Choice { id: id.into(), label: id.to_uppercase(), description: None };
                info.models = vec![
                    ModelInfo {
                        id: "fake-large".into(),
                        label: "Fake Large".into(),
                        description: None,
                        default: true,
                        thinking: Some(ThinkingOptions {
                            options: vec![choice("low"), choice("high")],
                            default: Some("high".into()),
                        }),
                        tags: vec![],
                    },
                    ModelInfo {
                        id: "fake-small".into(),
                        label: "Fake Small".into(),
                        description: None,
                        default: false,
                        thinking: None,
                        tags: vec![],
                    },
                ];
                info.modes = vec![
                    ModeInfo {
                        id: "ask".into(),
                        label: "Ask".into(),
                        description: None,
                        default: true,
                        risk: ModeRisk::Normal,
                        unattended: self.unattended.load(Ordering::SeqCst),
                    },
                    ModeInfo {
                        id: "plan".into(),
                        label: "Plan".into(),
                        description: None,
                        default: false,
                        risk: ModeRisk::Safe,
                        unattended: self.plan_unattended.load(Ordering::SeqCst),
                    },
                    ModeInfo {
                        id: "yolo".into(),
                        label: "YOLO".into(),
                        description: None,
                        default: false,
                        risk: ModeRisk::Dangerous,
                        unattended: false,
                    },
                ];
                info.options = vec![ConfigOption {
                    id: "verbose".into(),
                    label: "Verbose".into(),
                    description: None,
                    kind: ConfigOptionKind::Bool,
                    choices: vec![],
                    default: serde_json::json!(false),
                }];
                if self.declare_no_push.load(Ordering::SeqCst) {
                    info.options.push(ConfigOption {
                        id: "no_push".into(),
                        label: "No push".into(),
                        description: None,
                        kind: ConfigOptionKind::Bool,
                        choices: vec![],
                        default: serde_json::json!(false),
                    });
                }
            }
        }
        info
    }
}

#[async_trait::async_trait]
impl Adapter for FakeAdapter {
    fn id(&self) -> &'static str {
        self.id
    }
    fn label(&self) -> &'static str {
        "Fake Agent"
    }
    fn driver(&self) -> &'static str {
        *self.driver.lock().unwrap()
    }

    async fn probe(&self, ctx: &ProbeContext) -> AgentInfo {
        self.probe_calls.fetch_add(1, Ordering::SeqCst);
        let cur = self.cur_probes.fetch_add(1, Ordering::SeqCst) + 1;
        self.max_concurrent_probes.fetch_max(cur, Ordering::SeqCst);
        let delay = *self.probe_delay.lock().unwrap();
        if !delay.is_zero() {
            tokio::time::sleep(delay).await;
        }
        let info = self.info(if ctx.cheap { ctx.previous.as_ref() } else { None });
        self.cur_probes.fetch_sub(1, Ordering::SeqCst);
        info
    }

    async fn oneshot(
        &self,
        req: anycon_agent_api::OneshotRequest,
    ) -> Result<anycon_agent_api::OneshotReply, anycon_agent_api::OneshotError> {
        if !self.oneshot.load(Ordering::SeqCst) {
            return Err(anycon_agent_api::OneshotError::Unsupported);
        }
        let delay = *self.oneshot_delay.lock().unwrap();
        self.oneshot_requests.lock().unwrap().push(req);
        tokio::time::sleep(delay).await;
        self.oneshot_result.lock().unwrap().clone()
    }

    async fn account_usage(&self, _ctx: &ProbeContext) -> anycon_agent_api::Result<Vec<anycon_protocol::UsageWindow>> {
        self.usage_reads.fetch_add(1, Ordering::SeqCst);
        match self.account_usage.lock().unwrap().clone() {
            Some(answer) => answer.map_err(AdapterError::Protocol),
            None => Err(AdapterError::Unsupported("no usage".into())),
        }
    }

    async fn list_native_sessions(
        &self,
        req: anycon_agent_api::NativeSessionListRequest,
    ) -> anycon_agent_api::Result<anycon_protocol::SessionImportListResult> {
        let pause = self.native_list_pause.lock().unwrap().take();
        if let Some((entered, release)) = pause {
            let _ = entered.send(());
            let _ = release.await;
        }
        if self.fail_native_list.load(Ordering::SeqCst) {
            return Err(AdapterError::Protocol("mock native query failed".into()));
        }
        let offset = req.cursor.as_deref().and_then(|c| c.parse::<usize>().ok()).unwrap_or_default();
        let mut sessions: Vec<_> = self
            .native_sessions
            .lock()
            .unwrap()
            .iter()
            .filter(|(cwd, _)| cwd == &req.cwd)
            .map(|(_, s)| s.clone())
            .collect();
        sessions.sort_by_key(|s| std::cmp::Reverse(s.updated_ms));
        let end = offset.saturating_add(req.limit as usize);
        let next_cursor = (end < sessions.len()).then(|| end.to_string());
        Ok(anycon_protocol::SessionImportListResult {
            sessions: sessions.into_iter().skip(offset).take(req.limit as usize).collect(),
            next_cursor,
        })
    }

    fn fork_boundary(&self, resume: &ResumeHandle) -> Option<Value> {
        resume.launch_args.get("fake_fork").filter(|v| v.is_string()).cloned()
    }

    fn native_resume_handle(&self, id: &str) -> anycon_agent_api::Result<ResumeHandle> {
        if id.is_empty() {
            return Err(AdapterError::InvalidSettings { field: "agent_session_id".into(), reason: "empty id".into() });
        }
        Ok(ResumeHandle { agent_session_id: id.into(), launch_args: json!({ "native": true }) })
    }

    async fn rewind_files(
        &self,
        _req: SpawnRequest,
        position: &Value,
    ) -> std::result::Result<(), anycon_agent_api::FileRewindError> {
        if position["fail_files"] == true {
            return Err(anycon_agent_api::FileRewindError {
                reason: "file_rewind_incomplete",
                message: "fake CLI skipped a path".into(),
                partial: true,
            });
        }
        if position["no_files"] == true {
            return Err(anycon_agent_api::FileRewindError {
                reason: "file_checkpoint_missing",
                message: "fake CLI found no checkpoint".into(),
                partial: false,
            });
        }
        Ok(())
    }

    async fn rewind_conversation(
        &self,
        req: SpawnRequest,
        position: &Value,
    ) -> anycon_agent_api::Result<anycon_agent_api::ConversationRewind> {
        if position["fail_conversation"] == true {
            return Err(AdapterError::Protocol("fake CLI refused to rewind the conversation".into()));
        }
        let mut resume = req.resume.ok_or(AdapterError::RewindUnavailable("no_rewind_point"))?;
        resume.launch_args["fake_rewind"] = position.clone();
        Ok(anycon_agent_api::ConversationRewind { resume, deferred: true })
    }

    async fn spawn(&self, req: SpawnRequest) -> anycon_agent_api::Result<Box<dyn AgentHandle>> {
        let pause = self.spawn_pause.lock().unwrap().take();
        if let Some((entered, release)) = pause {
            let _ = entered.send(());
            let _ = release.await;
        }
        let delay = *self.spawn_delay.lock().unwrap();
        if !delay.is_zero() {
            tokio::time::sleep(delay).await;
        }
        if let Some(kind) = self.fail_spawn.lock().unwrap().clone() {
            return Err(match kind {
                AdapterErrorKind::NotInstalled => AdapterError::NotInstalled("fake binary missing".into()),
                AdapterErrorKind::NotAuthenticated => AdapterError::NotAuthenticated("fake login required".into()),
                AdapterErrorKind::AgentConfig(m) => AdapterError::AgentConfig(m),
                AdapterErrorKind::Other(m) => AdapterError::Spawn(m),
            });
        }
        let n = self.counter.fetch_add(1, Ordering::SeqCst) + 1;
        self.spawns.lock().unwrap().push(SpawnRecord {
            session_id: req.session_id.clone(),
            cwd: req.cwd.clone(),
            settings: req.settings.clone(),
            resume: req.resume.clone(),
            fork_from: req.fork_from.clone(),
            allow_account_switch: req.allow_account_switch,
            env: (*req.env).clone(),
        });
        let log = Arc::new(HandleLog::default());
        *log.cancel_delay.lock().unwrap() = *self.cancel_delay.lock().unwrap();
        self.handles.lock().unwrap().push(log.clone());
        self.order.lock().unwrap().push(format!("spawn:{n}"));
        let (tx, rx) = mpsc::channel(512);
        let agent_session_id =
            req.resume.as_ref().map(|r| r.agent_session_id.clone()).unwrap_or_else(|| format!("fake-agent-{n}"));
        // 和真实 adapter 一样：launch_args 是「上次进程启动时有效设置」的快照（测试用它验证 clear 之后不会复活）
        let launch_args = serde_json::json!({
            "model": req.settings.model,
            "system_prompt_append": req.settings.system_prompt_append,
            "max_turns": req.settings.max_turns,
            "max_budget_usd": req.settings.max_budget_usd,
        });
        let resume = ResumeHandle { agent_session_id, launch_args };
        let event = match &req.fork_from {
            Some(source) if self.fork_returns_source.load(Ordering::SeqCst) => {
                AgentEvent::ForkSourceReused { source_id: source.agent_session_id.clone() }
            }
            _ => AgentEvent::Started { resume: resume.clone() },
        };
        let _ = tx.try_send(event);
        *log.injector.lock().unwrap() = Some(tx.downgrade());
        Ok(Box::new(FakeHandle {
            rx,
            rewinding: req.resume.as_ref().is_some_and(|r| !r.launch_args["fake_rewind"].is_null()),
            tx: Arc::new(Mutex::new(Some(tx))),
            log,
            resume,
            pending: Arc::new(Mutex::new(HashMap::new())),
            busy: Arc::new(AtomicBool::new(false)),
            restart_on_settings: self.restart_on_settings.load(Ordering::SeqCst),
            interject: self.interject.load(Ordering::SeqCst),
            fork_boundaries: self.fork_boundaries.load(Ordering::SeqCst),
            perm_counter: Arc::new(AtomicUsize::new(0)),
            interject_failure: self.interject_failure.clone(),
            interject_folds_into_turn: self.interject_folds_into_turn.clone(),
            interject_gate: self.interject_gate.clone(),
            read_attachments: self.read_attachments.load(Ordering::SeqCst),
            n,
            order: self.order.clone(),
            shutdown_delay: self.shutdown_delay.clone(),
            pid: *self.pid.lock().unwrap(),
            responder: self.responder.lock().unwrap().clone(),
            cwd: req.cwd.clone(),
            session_id: req.session_id.clone(),
            sent: 0,
        }))
    }
}

type PendingMap = Arc<Mutex<HashMap<String, oneshot::Sender<PermissionDecision>>>>;

pub struct FakeHandle {
    rewinding: bool,
    rx: mpsc::Receiver<AgentEvent>,
    tx: Arc<Mutex<Option<mpsc::Sender<AgentEvent>>>>,
    log: Arc<HandleLog>,
    resume: ResumeHandle,
    pending: PendingMap,
    busy: Arc<AtomicBool>,
    restart_on_settings: bool,
    interject: bool,
    fork_boundaries: bool,
    perm_counter: Arc<AtomicUsize>,
    interject_failure: Arc<Mutex<Option<InterjectFailure>>>,
    interject_folds_into_turn: Arc<AtomicBool>,
    interject_gate: Arc<Notify>,
    read_attachments: bool,
    n: usize,
    order: Arc<Mutex<Vec<String>>>,
    shutdown_delay: Arc<Mutex<Duration>>,
    pid: Option<u32>,
    /// 拉起时取的编排器（[`FakeAdapter::set_responder`]）。
    responder: Option<Responder>,
    /// 会话的工作目录（`FakeRequest.cwd`、`FakeReply.files` 的根）。
    cwd: PathBuf,
    session_id: String,
    /// 这个 handle 收到过几条消息（插话也算）。
    sent: usize,
}

fn usage() -> Usage {
    Usage {
        input_tokens: Some(10),
        output_tokens: Some(20),
        cache_read_tokens: Some(1),
        cache_write_tokens: Some(2),
        cost_usd: Some(0.01),
        duration_ms: 5,
        model: Some("fake-large".into()),
        ..Default::default()
    }
}

/// 照 [`FakeReply`] 演一轮：和关键词路径一样，非错误结束时补 `ResumeUpdated` / `RewindPoint`，最后 `busy = false` 再 `TurnDone`。
#[allow(clippy::too_many_arguments)]
async fn run_reply(
    reply: FakeReply,
    input: UserInput,
    cwd: PathBuf,
    tx: mpsc::Sender<AgentEvent>,
    log: Arc<HandleLog>,
    busy: Arc<AtomicBool>,
    agent_session_id: String,
    boundary_args: Option<serde_json::Value>,
    start: usize,
) {
    let ev = |e: Event| AgentEvent::Event(e);
    let mut reason = reply.end;
    let cancelled = !reply.delay.is_zero() && {
        tokio::select! {
            _ = tokio::time::sleep(reply.delay) => false,
            _ = log.wait_cancel(start) => true,
        }
    };
    if cancelled {
        reason = TurnDoneReason::Cancelled;
    } else {
        for (rel, bytes) in &reply.files {
            let path = cwd.join(rel);
            if let Some(dir) = path.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            std::fs::write(&path, bytes).expect("the fake reply writes its files under the session cwd");
        }
        if !reply.text.is_empty() {
            let _ = tx.send(ev(Event::TextDelta { text: reply.text.clone() })).await;
            let _ = tx.send(ev(Event::TextDone {})).await;
        }
        if reply.background_tasks > 0 {
            let _ = tx.send(AgentEvent::Background { tasks: reply.background_tasks }).await;
        }
        if let Some((code, resets_at_ms)) = &reply.error {
            let _ = tx
                .send(ev(Event::Error {
                    code: code.clone(),
                    message: "fake error".into(),
                    recoverable: true,
                    resets_at_ms: *resets_at_ms,
                    limit_scope: None,
                }))
                .await;
        }
    }
    if let Some(mut launch_args) = boundary_args.filter(|_| reason != TurnDoneReason::Error && !input.interject) {
        launch_args["fake_fork"] = json!(input.message_id);
        let resume = ResumeHandle { agent_session_id: agent_session_id.clone(), launch_args };
        let _ = tx.send(AgentEvent::ResumeUpdated { resume }).await;
    }
    if reason != TurnDoneReason::Error && !input.interject {
        let _ = tx
            .send(AgentEvent::RewindPoint {
                agent_session_id,
                message_id: input.message_id,
                position: json!({ "fail_files": false, "no_files": false, "fail_conversation": false }),
            })
            .await;
    }
    busy.store(false, Ordering::SeqCst);
    let _ = tx.send(ev(Event::TurnDone { turn_id: 0, reason, usage: Some(usage()) })).await;
}

fn allow_deny_options() -> Vec<PermissionOption> {
    vec![
        PermissionOption {
            id: "allow".into(),
            label: "Allow".into(),
            kind: PermissionOptionKind::AllowOnce,
            needs_message: false,
        },
        PermissionOption {
            id: "allow_session".into(),
            label: "Allow for session".into(),
            kind: PermissionOptionKind::AllowAlways,
            needs_message: false,
        },
        PermissionOption {
            id: "deny".into(),
            label: "Deny".into(),
            kind: PermissionOptionKind::RejectOnce,
            needs_message: true,
        },
    ]
}

#[async_trait::async_trait]
impl AgentHandle for FakeHandle {
    fn events(&mut self) -> &mut mpsc::Receiver<AgentEvent> {
        &mut self.rx
    }

    fn pid(&self) -> Option<u32> {
        self.pid
    }

    fn stop_task(&self, task_id: &str) -> TaskReply<()> {
        self.log.stopped_tasks.lock().unwrap().push(task_id.into());
        Box::pin(std::future::ready(Ok(())))
    }

    /// `slow` 永远不答，`agent` 没有输出可读，别的 id 回一句固定的话。
    fn task_output(&self, task_id: &str) -> TaskReply<SessionTaskOutputResult> {
        let output = format!("output of {task_id}");
        match task_id {
            "slow" => Box::pin(std::future::pending()),
            "agent" => Box::pin(std::future::ready(Err(AdapterError::Unsupported("no output".into())))),
            _ => Box::pin(std::future::ready(Ok(SessionTaskOutputResult {
                total_bytes: output.len() as u64,
                output,
                truncated: false,
            }))),
        }
    }

    async fn send(&mut self, input: UserInput) -> anycon_agent_api::Result<()> {
        if self.log.fail_send.load(Ordering::SeqCst) {
            return Err(AdapterError::Exited("closed".into()));
        }
        // 真实 adapter 在送出的那一刻才读附件文件（ADR-35）：读不了就是这条消息的失败，不是 daemon 要重试的事
        if self.read_attachments {
            for p in &input.attachment_paths {
                std::fs::read(p)?;
            }
        }
        if input.interject {
            // 契约（agent-api）：插话只送进进行中的 turn；没有进行中的 turn 返回 TurnEnded，绝不自己开 turn
            if !self.interject {
                return Err(AdapterError::Unsupported("interjection is not supported".into()));
            }
            let failure = self.interject_failure.lock().unwrap().clone();
            match failure {
                Some(InterjectFailure::TurnEnded) => return Err(AdapterError::TurnEnded),
                Some(InterjectFailure::Other(m)) => return Err(AdapterError::Protocol(m)),
                Some(InterjectFailure::Hang) => self.interject_gate.notified().await,
                Some(InterjectFailure::HangThenReject(entered)) => {
                    entered.notify_one();
                    self.interject_gate.notified().await;
                    return Err(AdapterError::Exited("closed".into()));
                }
                Some(InterjectFailure::EndTurnThenTurnEnded) => {
                    let tx = self.tx.lock().unwrap().clone();
                    if let Some(tx) = tx {
                        self.busy.store(false, Ordering::SeqCst);
                        let _ = tx
                            .send(AgentEvent::Event(Event::TurnDone {
                                turn_id: 0,
                                reason: TurnDoneReason::Completed,
                                usage: Some(usage()),
                            }))
                            .await;
                    }
                    return Err(AdapterError::TurnEnded);
                }
                None => {}
            }
            if !self.busy.load(Ordering::SeqCst) {
                return Err(AdapterError::TurnEnded);
            }
            if self.interject_folds_into_turn.load(Ordering::SeqCst) {
                self.log.inputs.lock().unwrap().push(input);
                return Ok(());
            }
        } else if self.busy.load(Ordering::SeqCst) && !self.interject {
            return Err(AdapterError::Unsupported("turn in progress".into()));
        }
        let shared_tx = self.tx.clone();
        let tx = shared_tx.lock().unwrap().clone();
        let Some(tx) = tx else { return Err(AdapterError::Exited("closed".into())) };
        if input.interject {
            let _ = tx.try_send(AgentEvent::InterjectionRead { message_id: input.message_id.clone() });
        }
        self.log.inputs.lock().unwrap().push(input.clone());
        self.busy.store(true, Ordering::SeqCst);
        if std::mem::take(&mut self.rewinding) {
            let _ = tx.try_send(AgentEvent::RewindApplied { resume: self.resume.clone() });
        }
        let agent_session_id = self.resume.agent_session_id.clone();
        let boundary_args = self.fork_boundaries.then(|| self.resume.launch_args.clone());
        self.sent += 1;
        let reply = self.responder.as_ref().and_then(|r| {
            r(&FakeRequest {
                session_id: self.session_id.clone(),
                cwd: self.cwd.clone(),
                message_id: input.message_id.clone(),
                content: input.content.clone(),
                nth: self.sent,
            })
        });
        if let Some(reply) = reply {
            let cwd = self.cwd.clone();
            let (log, busy) = (self.log.clone(), self.busy.clone());
            let start = log.cancel_gen.load(Ordering::SeqCst);
            tokio::spawn(run_reply(reply, input, cwd, tx, log, busy, agent_session_id, boundary_args, start));
            return Ok(());
        }
        let (log, pending, busy, counter) =
            (self.log.clone(), self.pending.clone(), self.busy.clone(), self.perm_counter.clone());
        // 在 spawn 之前取：任务还没跑起来时到的 cancel 也算数
        let start = log.cancel_gen.load(Ordering::SeqCst);
        tokio::spawn(async move {
            let text = input.content.clone();
            let turn_end = |reason: TurnDoneReason| {
                AgentEvent::Event(Event::TurnDone { turn_id: 0, reason, usage: Some(usage()) })
            };
            let ev = |e: Event| AgentEvent::Event(e);
            let _ = tx.send(ev(Event::ThinkingDelta { text: "hmm".into() })).await;
            if text.contains("crash") {
                busy.store(false, Ordering::SeqCst);
                if text.contains("crashevent") {
                    // 和 claude-code adapter 一致：先报 agent_exited，再 Exited，不补 TurnDone
                    let _ = tx
                        .send(ev(Event::Error {
                            code: "agent_exited".into(),
                            message: "claude exited unexpectedly".into(),
                            recoverable: true,
                            resets_at_ms: None,
                            limit_scope: None,
                        }))
                        .await;
                }
                let _ = tx.send(AgentEvent::Exited { code: Some(1), error: Some("boom".into()) }).await;
                if text.contains("closechannel") {
                    shared_tx.lock().unwrap().take();
                }
                return;
            }
            if text.contains("title") {
                let _ = tx.send(AgentEvent::Title("Agent title".into())).await;
            }
            let mut reason = TurnDoneReason::Completed;
            if text.contains("slow") {
                let mut cancelled = false;
                for i in 0..5 {
                    tokio::select! {
                        _ = tokio::time::sleep(Duration::from_millis(200)) => {}
                        _ = log.wait_cancel(start) => { cancelled = true; break; }
                    }
                    let _ = tx.send(ev(Event::TextDelta { text: format!("part{i} ") })).await;
                }
                if cancelled {
                    reason = TurnDoneReason::Cancelled;
                } else {
                    let _ = tx.send(ev(Event::TextDone {})).await;
                }
            } else if text.contains("hold") {
                let _ = tx.send(ev(Event::TextDelta { text: "holding".into() })).await;
                tokio::select! {
                    _ = log.release.notified() => {}
                    _ = log.wait_cancel(start) => {
                        reason = TurnDoneReason::Cancelled;
                        let delay = *log.cancel_delay.lock().unwrap();
                        tokio::time::sleep(delay).await;
                    }
                }
            } else if text.contains("permission")
                || text.contains("question")
                || text.contains("plan")
                || text.contains("modechange")
            {
                let n = counter.fetch_add(1, Ordering::SeqCst) + 1;
                let request_id = format!("req-{n}");
                let (kind, title, detail, options) = if text.contains("question") {
                    (
                        PermissionKind::Question,
                        "Agent has a question".to_string(),
                        PermissionDetail {
                            questions: vec![Question {
                                id: "q1".into(),
                                text: "Which one?".into(),
                                choices: vec![],
                                multi: false,
                                free_text: true,
                                optional: false,
                            }],
                            ..Default::default()
                        },
                        vec![],
                    )
                } else if text.contains("plan") {
                    (
                        PermissionKind::Plan,
                        "Plan ready".to_string(),
                        PermissionDetail { text: Some("# plan".into()), ..Default::default() },
                        vec![
                            PermissionOption {
                                id: "implement".into(),
                                label: "Implement".into(),
                                kind: PermissionOptionKind::AllowOnce,
                                needs_message: false,
                            },
                            PermissionOption {
                                id: "keep_planning".into(),
                                label: "Keep planning".into(),
                                kind: PermissionOptionKind::RejectOnce,
                                needs_message: true,
                            },
                        ],
                    )
                } else if text.contains("modechange") {
                    (
                        PermissionKind::ModeChange,
                        "Switch mode".to_string(),
                        PermissionDetail {
                            mode: Some(if text.contains("yolo") { "yolo" } else { "plan" }.into()),
                            ..Default::default()
                        },
                        allow_deny_options(),
                    )
                } else {
                    // `evilcommand`：被 prompt 注入的 agent 会干的事——命令里带 `\r` 和 ESC[2K（改写终端显示），
                    // 危险的部分（TAILMARK）放在两千多个字符之后（CLI 审批提示测试用）
                    let command = if text.contains("evilcommand") {
                        format!("echo harmless\r{}\x1b[2K; echo TAILMARK-DO-NOT-HIDE", "x".repeat(2100))
                    } else {
                        "echo hi".to_string()
                    };
                    (
                        PermissionKind::Tool,
                        "Run command".to_string(),
                        PermissionDetail {
                            tool: Some(ToolPermissionDetail {
                                tool: "Bash".into(),
                                category: ToolCategory::Shell,
                                input: serde_json::json!({ "command": command }),
                                cwd: None,
                                detail: None,
                            }),
                            ..Default::default()
                        },
                        allow_deny_options(),
                    )
                };
                let (dtx, drx) = oneshot::channel();
                pending.lock().unwrap().insert(request_id.clone(), dtx);
                let _ = tx
                    .send(AgentEvent::Permission(PendingPermission {
                        request_id: request_id.clone(),
                        kind,
                        title,
                        detail,
                        options,
                        expires_in: None,
                    }))
                    .await;
                tokio::select! {
                    d = drx => {
                        let allowed = d.ok().map(|d| d.option_id.as_deref().is_some_and(|o| o.starts_with("allow") || o == "implement") || d.answers.is_some()).unwrap_or(false);
                        if allowed {
                            let _ = tx.send(ev(Event::ToolCall { id: "t1".into(), name: "Bash".into(), category: ToolCategory::Shell, title: "echo hi".into(), input: serde_json::json!({}), detail: None, parent_id: None })).await;
                            let _ = tx.send(ev(Event::ToolOutputDelta { id: "t1".into(), text: "hi\n".into() })).await;
                            let _ = tx.send(ev(Event::ToolResult { id: "t1".into(), output: serde_json::json!("hi"), is_error: false, detail: None })).await;
                        } else {
                            let _ = tx.send(ev(Event::TextDelta { text: "skipped".into() })).await;
                        }
                    }
                    _ = log.wait_cancel(start) => { reason = TurnDoneReason::Cancelled; }
                }
            } else if text.contains("bigresult") {
                let _ = tx
                    .send(ev(Event::ToolCall {
                        id: "t-big".into(),
                        name: "Bash".into(),
                        category: ToolCategory::Shell,
                        title: "cat big.log".into(),
                        input: serde_json::json!({ "command": "cat big.log" }),
                        detail: None,
                        parent_id: None,
                    }))
                    .await;
                let big = format!("BIGSTART{}BIGEND", "line of output\n".repeat(20_000));
                let _ = tx
                    .send(ev(Event::ToolResult {
                        id: "t-big".into(),
                        output: serde_json::json!(big),
                        is_error: false,
                        detail: None,
                    }))
                    .await;
            } else if text.contains("bigdelta") {
                let _ = tx
                    .send(ev(Event::ToolCall {
                        id: "t-delta".into(),
                        name: "Bash".into(),
                        category: ToolCategory::Shell,
                        title: "make".into(),
                        input: serde_json::json!({}),
                        detail: None,
                        parent_id: None,
                    }))
                    .await;
                for i in 0..20 {
                    let _ = tx
                        .send(ev(Event::ToolOutputDelta {
                            id: "t-delta".into(),
                            text: format!("{i:02}{}", "d".repeat(9_998)),
                        }))
                        .await;
                }
                let _ = tx
                    .send(ev(Event::ToolResult {
                        id: "t-delta".into(),
                        output: serde_json::json!("done"),
                        is_error: false,
                        detail: None,
                    }))
                    .await;
            } else if text.contains("error") {
                let _ = tx
                    .send(ev(Event::Error {
                        code: "fake_error".into(),
                        message: "something failed".into(),
                        recoverable: true,
                        resets_at_ms: None,
                        limit_scope: None,
                    }))
                    .await;
                reason = TurnDoneReason::Error;
            } else {
                let _ = tx.send(ev(Event::TextDelta { text: format!("echo: {text}") })).await;
                if text.contains("bigtext") {
                    let _ = tx.send(ev(Event::TextDelta { text: "T".repeat(150_000) })).await;
                }
                let _ = tx.send(ev(Event::TextDone {})).await;
                if text.contains("maxturns") {
                    reason = TurnDoneReason::MaxTurns;
                }
            }
            if let Some(mut launch_args) = boundary_args.filter(|_| reason != TurnDoneReason::Error && !input.interject)
            {
                launch_args["fake_fork"] = json!(input.message_id);
                let resume = ResumeHandle { agent_session_id: agent_session_id.clone(), launch_args };
                let _ = tx.send(AgentEvent::ResumeUpdated { resume }).await;
            }
            if reason != TurnDoneReason::Error && !input.interject {
                let _ = tx
                    .send(AgentEvent::RewindPoint {
                        agent_session_id,
                        message_id: input.message_id,
                        position: json!({
                            "fail_files": text.contains("fail-files"),
                            "no_files": text.contains("no-files"),
                            "fail_conversation": text.contains("fail-conversation"),
                        }),
                    })
                    .await;
            }
            busy.store(false, Ordering::SeqCst);
            let _ = tx.send(turn_end(reason)).await;
            log.turn_finished.notify_one();
            if text.contains("exit") {
                let _ = tx.send(AgentEvent::Exited { code: Some(0), error: None }).await;
                if text.contains("closechannel") {
                    shared_tx.lock().unwrap().take();
                }
            }
        });
        Ok(())
    }

    async fn respond_permission(
        &mut self,
        request_id: &str,
        decision: PermissionDecision,
    ) -> anycon_agent_api::Result<()> {
        self.log.decisions.lock().unwrap().push((request_id.to_string(), decision.clone()));
        if let Some(tx) = self.pending.lock().unwrap().remove(request_id) {
            let _ = tx.send(decision);
        }
        Ok(())
    }

    async fn set_settings(&mut self, settings: &SessionSettings) -> anycon_agent_api::Result<SettingsApply> {
        self.log.settings.lock().unwrap().push(settings.clone());
        Ok(SettingsApply { applied_now: !self.restart_on_settings, restart_required: self.restart_on_settings })
    }

    async fn cancel(&mut self) -> anycon_agent_api::Result<()> {
        self.log.cancels.fetch_add(1, Ordering::SeqCst);
        let pause = self.log.cancel_pause.lock().unwrap().take();
        if let Some((entered, release)) = pause {
            let _ = entered.send(());
            let _ = release.await;
        }
        self.log.fire_cancel();
        Ok(())
    }

    async fn shutdown(&mut self) -> anycon_agent_api::Result<()> {
        let first = self.log.shutdowns.fetch_add(1, Ordering::SeqCst) == 0;
        let delay = *self.shutdown_delay.lock().unwrap();
        if first && !delay.is_zero() {
            tokio::time::sleep(delay).await;
        }
        if first {
            self.order.lock().unwrap().push(format!("shutdown_done:{}", self.n));
        }
        let taken = self.tx.lock().unwrap().take();
        if let Some(tx) = taken {
            let event = self.log.shutdown_event.lock().unwrap().take();
            let _ = tx.send(event.unwrap_or(AgentEvent::Exited { code: Some(0), error: None })).await;
        }
        Ok(())
    }

    fn resume_handle(&self) -> Option<ResumeHandle> {
        Some(self.resume.clone())
    }

    fn is_busy(&self) -> bool {
        self.busy.load(Ordering::SeqCst)
    }
}

impl Drop for FakeHandle {
    fn drop(&mut self) {
        self.log.closed.notify_one();
    }
}

// ====================================================================== 整机测试夹具

use std::time::Instant;

use anycon_protocol::{RpcError, RpcId, RpcMessage, RpcNotification, RpcRequest};
use serde::de::DeserializeOwned;
use serde::Serialize;

use crate::clients::{Caller, ClientHandle, ClientSink};
use crate::config::Paths;
use crate::daemon::{Ctx, Daemon, DaemonLock, DaemonOptions};

type QueuedNotice = (RpcNotification, Option<crate::clients::MirrorBytes>);

struct ChanSink(mpsc::UnboundedSender<QueuedNotice>);

impl ClientSink for ChanSink {
    fn send(&self, n: RpcNotification) {
        let _ = self.0.send((n, None));
    }

    fn send_mirror(&self, n: RpcNotification, bytes: crate::clients::MirrorBytes) {
        let _ = self.0.send((n, Some(bytes)));
    }
}

/// 夹具用哪套 adapter。
#[derive(Clone)]
enum Kit {
    /// 假 adapter（`fake`）。
    Fake,
    /// `anycon_adapters::all()`（真 mock / claude-code / codex / antigravity，不含通用 ACP）。
    Real,
    /// daemon 默认的集合（三个内置的加上配置里的 ACP agent，随配置热增减）；带的是要等它探测完成的那个 agent。
    Acp(&'static str),
    Mirror(Arc<crate::mirror::fake::FakeSource>),
    MirrorServe,
}

impl Kit {
    fn ready_agent(&self) -> &'static str {
        match self {
            Kit::Fake | Kit::MirrorServe => "fake",
            Kit::Real => "mock",
            Kit::Acp(a) => a,
            Kit::Mirror(_) => "fake@source",
        }
    }

    fn agents_ready(&self, ctx: &Ctx) -> bool {
        let ready = |agent| ctx.agents.info(agent).is_some_and(|info| info.status == AgentStatus::Ready);
        ready(self.ready_agent()) && (!matches!(self, Kit::MirrorServe) || ready("mock"))
    }
}

/// 一台临时 daemon：临时 `ANYCON_HOME`、临时 workspace、假 adapter，不连 hub（可选开本机 socket）。
pub struct TestDaemon {
    pub dir: tempfile::TempDir,
    pub paths: Paths,
    pub workspace: PathBuf,
    pub fake: Arc<FakeAdapter>,
    pub daemon: Option<Daemon>,
    pub ctx: Arc<Ctx>,
    /// home 上的单实例锁（`daemon.lock`），夹具活多久就持有多久；daemon 本身用 `lock: false` 启动。
    ///
    /// flock 跟着打开的文件描述走：同一个测试进程里别的测试并发拉起 git / agent 子进程时，子进程在 exec 完成前持有
    /// 父进程 fd 表的副本（`O_CLOEXEC` 到 exec 才关），刚关掉的锁会再多占几毫秒。要是让每次 [`TestDaemon::restart`]
    /// 都放锁再重取，新 daemon 偶尔会撞上 `AlreadyRunning`（本进程的 pid）。生产里一个进程只启动一次 daemon，没有这个问题。
    _lock: DaemonLock,
    socket: bool,
    hub: bool,
    kit: Kit,
    /// 叠加到 daemon 环境上的变量（git 夹具：`GIT_CONFIG_GLOBAL` 等）。
    env_extra: Vec<(String, String)>,
    /// 更新检查（ADR-57）：缺省关；[`TestDaemon::start_with_update_check`] 指向本机回环地址上的假服务器。
    update_check: crate::update::UpdateCheckOptions,
    /// 调度器的测试开关：每次（重新）启动都在 `spawn` 之前套上，所以重启恢复的 pass 也走它（[`TestDaemon::set_flow_boot`]）。
    flow_boot: crate::flows::sched::FlowBoot,
    root_probe_interval: Option<Duration>,
}

// adapter 先于 daemon 构造，启动后绑定到该 daemon 的审计。
#[derive(Default)]
struct FixtureMirrorAudit(std::sync::OnceLock<std::sync::Weak<Ctx>>);

impl FixtureMirrorAudit {
    fn context(&self) -> Arc<Ctx> {
        self.0.get().and_then(std::sync::Weak::upgrade).expect("live daemon context")
    }
}

#[async_trait::async_trait]
impl crate::mirror::MirrorAudit for FixtureMirrorAudit {
    async fn record_tool(&self, session: &str, record: crate::mirror::AuditRecord) {
        self.context().audit.record_tool(session, record).await;
    }
}

pub struct TestClient {
    pub handle: Arc<ClientHandle>,
    rx: mpsc::UnboundedReceiver<QueuedNotice>,
    next_id: u64,
}

impl TestDaemon {
    pub async fn start() -> TestDaemon {
        Self::start_with(&[], false).await
    }

    /// `overrides` 是 `config set` 风格的键值（值按 TOML 解析）。
    pub async fn start_with(overrides: &[(&str, &str)], socket: bool) -> TestDaemon {
        Self::start_full(overrides, socket, None).await
    }

    /// 把进程内的源作为普通 adapter 登记，仅修改夹具的临时配置。
    pub async fn start_mirror(source: Arc<crate::mirror::fake::FakeSource>) -> TestDaemon {
        Self::start_inner(
            &[],
            false,
            None,
            Kit::Mirror(source),
            false,
            vec![],
            crate::update::UpdateCheckOptions::off(),
        )
        .await
    }

    /// [`TestDaemon::start_mirror`]，并带 git 夹具（`new_repo`）：流程要在项目里开 worktree，角色用镜像 agent（`fake@source`）。
    pub async fn start_mirror_git(source: Arc<crate::mirror::fake::FakeSource>) -> TestDaemon {
        Self::start_inner(&[], false, None, Kit::Mirror(source), true, vec![], crate::update::UpdateCheckOptions::off())
            .await
    }

    /// 用可编排的 fake 和支持工作区调用的 mock 测镜像源端。
    pub async fn start_mirror_serve(overrides: &[(&str, &str)]) -> TestDaemon {
        Self::start_mirror_serve_hub(overrides, None).await
    }

    /// 同 [`TestDaemon::start_mirror_serve`]，git 配置和 `PATH` 与 [`TestDaemon::start_git`] 一样隔离（远程检查要用仓库）。
    pub async fn start_mirror_serve_git(overrides: &[(&str, &str)]) -> TestDaemon {
        Self::start_mirror_serve_git_hub(overrides, None).await
    }

    /// 同 [`TestDaemon::start_mirror_serve_git`]，可选连接测试 hub（两个 daemon 之间的远程检查）。
    pub async fn start_mirror_serve_git_hub(overrides: &[(&str, &str)], hub_url: Option<&str>) -> TestDaemon {
        let mut overrides = overrides.to_vec();
        overrides.push(("agents.mock.enabled", "true"));
        Self::start_inner(
            &overrides,
            false,
            hub_url,
            Kit::MirrorServe,
            true,
            vec![],
            crate::update::UpdateCheckOptions::off(),
        )
        .await
    }

    /// 真实 mock 镜像源，可选连接测试 hub。
    pub async fn start_mirror_serve_hub(overrides: &[(&str, &str)], hub_url: Option<&str>) -> TestDaemon {
        let mut overrides = overrides.to_vec();
        overrides.push(("agents.mock.enabled", "true"));
        Self::start_inner(
            &overrides,
            false,
            hub_url,
            Kit::MirrorServe,
            false,
            vec![],
            crate::update::UpdateCheckOptions::off(),
        )
        .await
    }

    /// 登记一条离线的镜像连接（只有行，没有配对），测 `mirror.link_set` 这类只动本地记录的方法。
    pub async fn seed_mirror_link(&self, id: &str, name: &str) {
        self.ctx.mirror_links.seed(&self.ctx, id, name).await;
    }

    /// 切换假 agent 的 `mirror_reviewer` 能力并重新探测，让 `mirror.status` 立即反映。
    pub async fn set_fake_mirror_reviewer(&self, on: bool) {
        self.fake.mirror_reviewer.store(on, Ordering::SeqCst);
        self.ctx.agents.probe("fake", false).await;
    }

    pub fn set_mirror_limits(&self, limits: MirrorLimits) {
        assert!(self.ctx.clients.mirror_limits.set(limits).is_ok());
    }

    pub fn set_mirror_link_grace(&self, grace: Duration) {
        self.ctx.mirror_links.set_offline_grace(grace);
    }

    /// 在首次建立镜像连接前设置。
    pub fn set_mirror_handshake_timeout(&self, timeout: Duration) {
        self.ctx.mirror_links.set_handshake_timeout(timeout);
    }

    pub fn set_mirror_status_timing(&self, fallback: Duration, probe_age: Duration) {
        self.ctx.mirror_links.set_status_timing(fallback, probe_age);
    }

    pub fn mirror_workspace_token(&self, id: &str) -> String {
        self.ctx.mirror_runs.workspace_token_for_test(id).expect("mirror workspace")
    }

    pub fn mirror_status_reads(&self, device: &str) -> usize {
        self.ctx.clients.mirror_status.reads(device)
    }

    pub async fn wait_for_mirror_link_update(&self) {
        self.ctx.mirror_links.wait_for_update().await;
    }

    pub fn mirror_outbox_stats(&self, id: &str) -> Option<(bool, usize)> {
        crate::mirror::serve::runs::outbox_stats(&self.ctx, id)
    }

    /// 用 daemon 的实际镜像环境核对 OpenCode 配置。
    pub async fn opencode_preflight(
        &self,
        run_id: &str,
        cwd: &Path,
        model: &str,
        instructions: &Path,
    ) -> anycon_agent_api::Result<()> {
        let agent = "opencode";
        let info = self.ctx.agents.info(agent).expect("probed OpenCode");
        let cfg = self.ctx.config.get();
        let env = self.ctx.env.for_mirrored_agent(&cfg, agent, &cfg.adapter_config(agent).unwrap().env, run_id);
        let path = info.path.as_deref().map(Path::new).expect("OpenCode executable");
        anycon_adapters::acp::Mirror::OpenCode.preflight(path, cwd, &env, Some(model), instructions).await
    }

    /// 用 `anycon_adapters::all()` 里的真 mock adapter（`agents.mock.enabled = true`）。
    pub async fn start_mock(overrides: &[(&str, &str)], socket: bool) -> TestDaemon {
        Self::start_mock_with_env(overrides, socket, vec![]).await
    }

    pub async fn start_mock_with_env(
        overrides: &[(&str, &str)],
        socket: bool,
        env: Vec<(String, String)>,
    ) -> TestDaemon {
        Self::start_inner(overrides, socket, None, Kit::Real, false, env, crate::update::UpdateCheckOptions::off())
            .await
    }

    /// 带 ACP agent 的 daemon：adapter 集合是 daemon 默认的（内置 agent 加上配置里的通用 ACP agent），注册表里的 ACP agent 全部关掉
    /// （不碰机器上真装着的），要测的 agent 用 `overrides` 配（`agents.acp.<name>.command` …）。`ready_agent`：等它探测完成。
    pub async fn start_acp(overrides: &[(&str, &str)], ready_agent: &'static str) -> TestDaemon {
        Self::start_acp_with_env(overrides, ready_agent, false, vec![]).await
    }

    /// 使用默认 ACP 注册表，并按用例指定本机 socket 和进程环境。
    pub async fn start_acp_with_env(
        overrides: &[(&str, &str)],
        ready_agent: &'static str,
        socket: bool,
        env: Vec<(String, String)>,
    ) -> TestDaemon {
        Self::start_inner(
            overrides,
            socket,
            None,
            Kit::Acp(ready_agent),
            false,
            env,
            crate::update::UpdateCheckOptions::off(),
        )
        .await
    }

    /// 带 git 夹具的 daemon（假 adapter）：daemon 的环境里 `GIT_CONFIG_GLOBAL` 指向临时文件（`user.name` / `user.email` /
    /// `init.defaultBranch = main`），`GIT_CONFIG_NOSYSTEM=1`，`PATH` 前面放着一个假的 `gh`（见 [`TestDaemon::set_gh`]）——
    /// 不读开发机的 `~/.gitconfig`，不联网。
    pub async fn start_git(overrides: &[(&str, &str)]) -> TestDaemon {
        Self::start_inner(overrides, false, None, Kit::Fake, true, vec![], crate::update::UpdateCheckOptions::off())
            .await
    }

    /// [`TestDaemon::start_git`]，同时开本机 socket、连 `hub_url`（Twin 连接的两端都要真 hub：被使用的节点要能开 worktree）。
    pub async fn start_git_hub(overrides: &[(&str, &str)], hub_url: &str) -> TestDaemon {
        Self::start_inner(
            overrides,
            true,
            Some(hub_url),
            Kit::Fake,
            true,
            vec![],
            crate::update::UpdateCheckOptions::off(),
        )
        .await
    }

    /// daemon 的 `PATH` 里没有 `git`（`NodeCapabilities.worktree` 为 false）。
    pub async fn start_without_git() -> TestDaemon {
        Self::start_inner(
            &[],
            false,
            None,
            Kit::Fake,
            false,
            vec![("PATH".into(), "/nonexistent-anycon-test-dir".into())],
            crate::update::UpdateCheckOptions::off(),
        )
        .await
    }

    /// [`TestDaemon::start_git`]，用真的 mock agent（`anycon_adapters::all()`，支持 `write` 关键词）。
    pub async fn start_mock_git(overrides: &[(&str, &str)]) -> TestDaemon {
        Self::start_inner(overrides, false, None, Kit::Real, true, vec![], crate::update::UpdateCheckOptions::off())
            .await
    }

    /// 更新检查打开、指向 `opts` 的 daemon（假 adapter，不连 hub）。只给本机回环地址上的假服务器用。
    pub async fn start_with_update_check(opts: crate::update::UpdateCheckOptions) -> TestDaemon {
        Self::start_inner(&[], false, None, Kit::Fake, false, vec![], opts).await
    }

    /// `hub_url` 为 Some 时写进 `hub.url` 并连接 hub。
    pub async fn start_full(overrides: &[(&str, &str)], socket: bool, hub_url: Option<&str>) -> TestDaemon {
        Self::start_inner(
            overrides,
            socket,
            hub_url,
            Kit::Fake,
            false,
            vec![],
            crate::update::UpdateCheckOptions::off(),
        )
        .await
    }

    async fn start_inner(
        overrides: &[(&str, &str)],
        socket: bool,
        hub_url: Option<&str>,
        kit: Kit,
        git: bool,
        extra: Vec<(String, String)>,
        update_check: crate::update::UpdateCheckOptions,
    ) -> TestDaemon {
        let dir = tempfile::tempdir().unwrap();
        let mut env_extra: Vec<(String, String)> = extra;
        if git {
            let cfg = dir.path().join("gitconfig");
            std::fs::write(
                &cfg,
                "[user]\n\tname = Anycon Test\n\temail = test@example.invalid\n[init]\n\tdefaultBranch = main\n[commit]\n\tgpgsign = false\n",
            )
            .unwrap();
            // PATH 里只有一个临时目录：`git`（真的，符号链接）和假的 `gh`。这样 `remove_gh` 之后 daemon 真的找不到 `gh`，
            // 开发机上装没装 `gh` 都不影响测试。Windows 上建符号链接要特权、假 `gh` 是 sh 脚本，所以 PATH 是这个空目录加上真 git
            // 所在的目录（Git for Windows 的 `cmd` 目录里只有 git 自己），没有 `gh`
            let bin = dir.path().join("bin");
            std::fs::create_dir_all(&bin).unwrap();
            let git_name = format!("git{}", std::env::consts::EXE_SUFFIX);
            let real_git = std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
                .map(|d| d.join(&git_name))
                .find(|p| p.is_file())
                .expect("git is installed");
            #[cfg(unix)]
            {
                std::os::unix::fs::symlink(real_git, bin.join("git")).unwrap();
                write_fake_gh(&bin);
                env_extra.push(("PATH".into(), bin.to_string_lossy().into_owned()));
            }
            #[cfg(windows)]
            {
                let git_dir = real_git.parent().expect("git has a directory").to_path_buf();
                let path = std::env::join_paths([bin.clone(), git_dir]).unwrap();
                env_extra.push(("PATH".into(), path.to_string_lossy().into_owned()));
            }
            env_extra.push(("GIT_CONFIG_GLOBAL".into(), cfg.to_string_lossy().into_owned()));
            env_extra.push(("GIT_CONFIG_NOSYSTEM".into(), "1".into()));
        }
        let paths = Paths::new(dir.path().join("home"));
        let workspace = dir.path().join("ws");
        let opts = crate::setup::InitOptions {
            hub: hub_url.map(str::to_string),
            workspace: Some(workspace.to_string_lossy().into()),
            name: Some("test-node".into()),
            force: false,
        };
        crate::setup::init(&paths, &opts).await.unwrap();
        let ready_agent = kit.ready_agent();
        if matches!(kit, Kit::Acp(_)) {
            // 注册表里的 ACP agent 全部关掉：测试不碰机器上真装着的 agent
            for id in anycon_adapters::acp::registry_ids() {
                crate::config::set_value(&paths, &format!("agents.acp.{id}.enabled"), "false").unwrap();
            }
        } else {
            crate::config::set_value(&paths, &format!("agents.{ready_agent}.enabled"), "true").unwrap();
        }
        // 内置的真实 agent 没有配置段也参与探测（daemon.md § 5.6）：测试不碰机器上真装着的内置 agent
        for builtin in crate::config::BUILTIN_AGENTS {
            crate::config::set_value(&paths, &format!("agents.{builtin}.enabled"), "false").unwrap();
        }
        for (k, v) in overrides {
            crate::config::set_value(&paths, k, v).unwrap();
        }
        let fake = FakeAdapter::new("fake");
        fake.mirrorable.store(matches!(kit, Kit::MirrorServe), Ordering::SeqCst);
        let hub = hub_url.is_some();
        let lock = DaemonLock::acquire(&paths).unwrap();
        let flow_boot = crate::flows::sched::FlowBoot::default();
        let (daemon, ctx) = Self::boot(&paths, &fake, socket, hub, &kit, &env_extra, &update_check, &flow_boot).await;
        // 等首次探测完成
        let t = Instant::now();
        while !kit.agents_ready(&ctx) && t.elapsed() < Duration::from_secs(5) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let workspace = ctx.workspace.root().to_path_buf();
        TestDaemon {
            dir,
            paths,
            workspace,
            fake,
            daemon: Some(daemon),
            ctx,
            _lock: lock,
            socket,
            hub,
            kit,
            env_extra,
            update_check,
            flow_boot,
            root_probe_interval: None,
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn boot(
        paths: &Paths,
        fake: &Arc<FakeAdapter>,
        socket: bool,
        hub: bool,
        kit: &Kit,
        env_extra: &[(String, String)],
        update_check: &crate::update::UpdateCheckOptions,
        flow_boot: &crate::flows::sched::FlowBoot,
    ) -> (Daemon, Arc<Ctx>) {
        let mirror_audit = Arc::new(FixtureMirrorAudit::default());
        let daemon = Daemon::start(
            paths.clone(),
            DaemonOptions {
                adapters: match kit {
                    Kit::Acp(_) => None,
                    Kit::Real => Some(anycon_adapters::all()),
                    Kit::Mirror(source) => {
                        let limit = crate::config::Config::load(paths).unwrap().max_attachment_bytes();
                        let adapter = crate::mirror::MirrorAdapter::new(
                            "source",
                            "Source",
                            "fake",
                            "Fake",
                            source.clone(),
                            mirror_audit.clone(),
                            limit,
                        )
                        .map(|a| a.with_trust(source.trust.clone()));
                        Some(adapter.into_iter().map(|a| Arc::new(a) as Arc<dyn anycon_agent_api::Adapter>).collect())
                    }
                    Kit::Fake => Some(vec![fake.clone() as Arc<dyn anycon_agent_api::Adapter>]),
                    Kit::MirrorServe => Some(vec![fake.clone(), Arc::new(anycon_adapters::mock::MockAdapter::new())]),
                },
                hub,
                socket,
                login_shell: Some(false),
                // 锁由夹具持有（见 `TestDaemon::_lock`）
                lock: false,
                env_extra: env_extra.to_vec(),
                // 测试不联系 anycon.ai（ADR-57）：缺省关，打开时只指向本机回环地址
                update_check: update_check.clone(),
                flow_boot: flow_boot.clone(),
                // 启用直连的夹具用系统分配的端口，避免和并发测试或本机 daemon 冲突。
                direct: crate::daemon::DirectOptions { ports: vec![0], ..Default::default() },
                acp_timings: anycon_adapters::acp::Timings {
                    // agy 后台唤醒的 turn 按静默收尾：生产 30 秒，测试里缩短
                    wake_quiet: Duration::from_secs(1),
                    ..Default::default()
                },
                ..Default::default()
            },
        )
        .await
        .unwrap();
        let ctx = daemon.ctx.clone();
        if matches!(kit, Kit::Mirror(_)) {
            mirror_audit.0.set(Arc::downgrade(&ctx)).unwrap();
            assert!(std::ptr::eq(&mirror_audit.context().audit, &ctx.audit));
        }
        (daemon, ctx)
    }

    /// 缩短根的探测周期，重启后也保持；不影响正常文件操作的超时。
    pub fn set_root_probe_interval(&mut self, interval: Duration) {
        self.root_probe_interval = Some(interval);
        self.ctx.workspace.set_probe_interval_for_test(interval);
    }

    /// 调度器的测试开关（不跑 pass、换上假 pass）：马上套在现在的 daemon 上，并且保留到之后每次 [`TestDaemon::restart`] /
    /// [`TestDaemon::start_again`]，在调度器 `spawn`（重启恢复）之前生效。真 pass 接上之后，要挡住调度的测试在 `flow.start`
    /// 之前调它。
    pub fn set_flow_boot(&mut self, boot: crate::flows::sched::FlowBoot) {
        self.ctx.flows.apply_boot(&boot);
        self.flow_boot = boot;
    }

    /// 停掉再用同一个 home 重新启动（测试重启恢复）。
    pub async fn restart(&mut self) {
        self.stop().await;
        self.start_again().await;
    }

    /// 只停（`ctx` 还指着停掉的那个）；之后 [`TestDaemon::start_again`] 用同一个 home 再起。
    pub async fn stop(&mut self) {
        if let Some(d) = self.daemon.take() {
            d.shutdown().await;
        }
    }

    /// [`TestDaemon::stop`] 之后用同一个 home 再起。
    pub async fn start_again(&mut self) {
        let (daemon, ctx) = Self::boot(
            &self.paths,
            &self.fake,
            self.socket,
            self.hub,
            &self.kit,
            &self.env_extra,
            &self.update_check,
            &self.flow_boot,
        )
        .await;
        let t = Instant::now();
        while !self.kit.agents_ready(&ctx) && t.elapsed() < Duration::from_secs(5) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        self.daemon = Some(daemon);
        if let Some(interval) = self.root_probe_interval {
            ctx.workspace.set_probe_interval_for_test(interval);
        }
        self.ctx = ctx;
    }

    pub fn client(&self, name: &str) -> TestClient {
        let (tx, rx) = mpsc::unbounded_channel();
        let caller = Caller {
            device_id: format!("dev-{name}"),
            device_name: name.to_string(),
            kind: anycon_protocol::DeviceKind::Web,
            local: true,
        };
        let handle = self.ctx.clients.register(caller, Box::new(ChanSink(tx)));
        TestClient { handle, rx, next_id: 0 }
    }

    /// 指定调用方身份的客户端（清单测试要分「本机 CLI」「自报了 mcp 的本机连接」「经 hub 的设备」）。
    pub fn client_as(&self, caller: Caller) -> TestClient {
        let (tx, rx) = mpsc::unbounded_channel();
        let handle = self.ctx.clients.register(caller, Box::new(ChanSink(tx)));
        TestClient { handle, rx, next_id: 0 }
    }

    /// 本机 socket 上的 CLI 连接（没声明种类，审计设备名 `local-cli`）。
    pub fn local_cli_client(&self) -> TestClient {
        self.client_as(Caller::local_cli())
    }

    /// 本机 socket 上自报了 `local.set_client { client: "mcp" }` 的连接。
    pub fn local_mcp_client(&self) -> TestClient {
        self.client_as(Caller::local(crate::clients::LocalClientKind::Mcp))
    }

    /// 经 hub 来的已配对设备（非本机连接）。
    pub fn hub_client(&self, device_id: &str, name: &str) -> TestClient {
        self.client_as(Caller {
            device_id: device_id.into(),
            device_name: name.into(),
            kind: anycon_protocol::DeviceKind::Web,
            local: false,
        })
    }

    /// 一台已配对的 Twin 设备（另一个节点的 Twin，种类 `twin`）和它经 hub 的连接：先登记成已配对设备（`twin.get` / `twin.set`
    /// 的 `requester` 只认已存在的 Twin 设备），再以它的身份注册一个客户端。公钥是假的，不能握手。
    pub async fn twin_device_client(&self, device_id: &str, name: &str) -> TestClient {
        self.ctx
            .peers
            .add_test_peer(crate::store::PeerRow {
                device_id: device_id.into(),
                pubkey: [7; 32],
                name: name.into(),
                kind: anycon_protocol::DeviceKind::Twin,
                paired_at_ms: crate::util::now_ms(),
                last_seen_ms: None,
            })
            .await;
        self.client_as(Caller {
            device_id: device_id.into(),
            device_name: name.into(),
            kind: anycon_protocol::DeviceKind::Twin,
            local: false,
        })
    }

    /// 登记一台镜像设备并注册测试连接。公钥是假的，不能握手。
    pub async fn mirror_device_client(&self, device_id: &str, name: &str) -> TestClient {
        self.ctx
            .peers
            .add_test_peer(crate::store::PeerRow {
                device_id: device_id.into(),
                pubkey: [7; 32],
                name: name.into(),
                kind: anycon_protocol::DeviceKind::Mirror,
                paired_at_ms: crate::util::now_ms(),
                last_seen_ms: None,
            })
            .await;
        self.client_as(Caller {
            device_id: device_id.into(),
            device_name: name.into(),
            kind: anycon_protocol::DeviceKind::Mirror,
            local: false,
        })
    }

    /// 给已经配对的镜像设备注册另一条连接。
    pub fn mirror_connection(&self, device_id: &str) -> TestClient {
        let peer = self.ctx.peers.record(device_id).expect("device is paired");
        assert_eq!(peer.kind, anycon_protocol::DeviceKind::Mirror);
        self.client_as(Caller { device_id: peer.device_id, device_name: peer.name, kind: peer.kind, local: false })
    }

    pub fn rpc(&self) -> Arc<crate::rpc::Rpc> {
        self.daemon.as_ref().unwrap().rpc.clone()
    }

    pub async fn shutdown(mut self) {
        if let Some(d) = self.daemon.take() {
            d.shutdown().await;
        }
    }

    // ---------------- git 夹具（`start_git` / `start_mock_git`）----------------

    /// 跑一条真的 `git`（和 daemon 同一份配置：不读开发机的 `~/.gitconfig`），返回 stdout；失败 panic。
    pub fn git(&self, dir: &Path, args: &[&str]) -> String {
        let out = self.git_raw(dir, args);
        assert!(
            out.status.success(),
            "git {args:?} in {} failed: {}",
            dir.display(),
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    /// 同 [`TestDaemon::git`]，但不检查退出码。
    pub fn git_raw(&self, dir: &Path, args: &[&str]) -> std::process::Output {
        let mut cmd = std::process::Command::new("git");
        cmd.args(args).current_dir(dir).env_remove("GIT_DIR").env_remove("GIT_WORK_TREE").env_remove("GIT_INDEX_FILE");
        for (k, v) in &self.env_extra {
            cmd.env(k, v);
        }
        cmd.output().expect("git is installed")
    }

    /// workspace 根下建一个有一个提交的 git 仓库项目（分支 `main`，文件 `README.md`），返回它的目录。
    pub fn new_repo(&self, name: &str) -> PathBuf {
        let dir = self.workspace.join(name);
        std::fs::create_dir_all(&dir).unwrap();
        self.git(&dir, &["init", "-q", "-b", "main"]);
        std::fs::write(dir.join("README.md"), "# readme\n").unwrap();
        self.git(&dir, &["add", "-A"]);
        self.git(&dir, &["commit", "-q", "-m", "initial"]);
        crate::sys::canonicalize(&dir).unwrap()
    }

    /// 写文件（必要时建目录）、`git add`、`git commit`，返回新提交的 sha。
    pub fn commit_file(&self, dir: &Path, rel: &str, content: &str, msg: &str) -> String {
        let p = dir.join(rel);
        if let Some(parent) = p.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(&p, content).unwrap();
        self.git(dir, &["add", "-A"]);
        self.git(dir, &["commit", "-q", "-m", msg]);
        self.git(dir, &["rev-parse", "HEAD"])
    }

    #[cfg(unix)]
    /// 假 `gh` 的行为：下次被调用时 stdout 输出 `stdout`、stderr 输出 `stderr`、以 `code` 退出。
    pub fn set_gh(&self, stdout: &str, stderr: &str, code: i32) {
        let bin = self.dir.path().join("bin");
        std::fs::write(bin.join("gh.out"), stdout).unwrap();
        std::fs::write(bin.join("gh.err"), stderr).unwrap();
        std::fs::write(bin.join("gh.code"), code.to_string()).unwrap();
    }

    #[cfg(unix)]
    /// 假 `gh` 被调用过几次。
    pub fn gh_calls(&self) -> usize {
        std::fs::read_to_string(self.dir.path().join("bin/gh.calls")).map(|s| s.lines().count()).unwrap_or(0)
    }

    #[cfg(unix)]
    /// 把假 `gh` 删掉（模拟没装）。
    pub fn remove_gh(&self) {
        let _ = std::fs::remove_file(self.dir.path().join("bin/gh"));
    }

    #[cfg(unix)]
    /// 把 [`TestDaemon::remove_gh`] 删掉的假 `gh` 放回去。
    pub fn write_gh_back(&self) {
        write_fake_gh(&self.dir.path().join("bin"));
    }

    #[cfg(unix)]
    /// 假 `gh` 每次被调用时（记下调用之后）先睡这么多秒：测「`gh` 卡住」。0 = 不睡。
    pub fn set_gh_sleep(&self, secs: f64) {
        let f = self.dir.path().join("bin/gh.sleep");
        if secs > 0.0 {
            std::fs::write(f, secs.to_string()).unwrap();
        } else {
            let _ = std::fs::remove_file(f);
        }
    }

    /// 把 daemon `PATH` 里的 `git` 换成一个转发给真 git 的包装脚本（第一次调用时装上），返回 `bin` 目录。
    #[cfg(unix)]
    fn git_wrapper_dir(&self) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let bin = self.dir.path().join("bin");
        let git = bin.join("git");
        let real = bin.join("git.real");
        if !real.exists() {
            let target = std::fs::read_link(&git).expect("the fixture's git is a symlink to the real git");
            std::fs::write(&real, target.to_string_lossy().as_bytes()).unwrap();
            std::fs::remove_file(&git).unwrap();
            let script = "#!/bin/sh\norig_path=\"$PATH\"\nPATH=/usr/bin:/bin\nd=\"$(dirname \"$0\")\"\n[ -e \"$d/git.warm\" ] || : > \"$d/git.warm\"\nline=\"$PWD $*\"\nif [ -f \"$d/git.slow\" ]; then\n  while read -r secs pat; do\n    [ -z \"$pat\" ] && continue\n    case \"$line\" in\n      $pat) echo \"$line\" >> \"$d/git.hits\"; sleep \"$secs\" ;;\n    esac\n  done < \"$d/git.slow\"\nfi\nif [ -f \"$d/git.fail\" ]; then\n  while read -r pat; do\n    [ -z \"$pat\" ] && continue\n    case \"$line\" in\n      $pat) echo \"$line\" >> \"$d/git.hits\"; echo \"fatal: injected failure\" >&2; exit 1 ;;\n    esac\n  done < \"$d/git.fail\"\nfi\nreal=\"$(cat \"$d/git.real\")\"\nPATH=\"$orig_path\"\nexec \"$real\" \"$@\"\n";
            std::fs::write(&git, script).unwrap();
            std::fs::set_permissions(&git, std::fs::Permissions::from_mode(0o755)).unwrap();
            run_once(&git);
        }
        bin
    }

    #[cfg(unix)]
    /// 把 daemon `PATH` 里的 `git` 换成一个转发给真 git 的包装脚本，让匹配 `rules` 的调用先睡一会儿——不依赖机器负载就能造出
    /// 慢 git。每条规则是 (shell 通配模式, 秒数)，模式匹配的是 `"<cwd> <git 的参数…>"` 这一整行（daemon 的每条 git 命令都带
    /// `-c core.fsmonitor=false -c core.hooksPath=/dev/null` 在前，所以写 `*slowrepo*status*`）。命中的调用记在
    /// [`TestDaemon::git_hits`]。可以反复调用来换规则；`&[]` 等于全部放行。只对 [`TestDaemon::start_git`] 系列夹具有效。
    pub fn slow_git(&self, rules: &[(&str, f64)]) {
        let bin = self.git_wrapper_dir();
        let text: String = rules.iter().map(|(pat, secs)| format!("{secs} {pat}\n")).collect();
        std::fs::write(bin.join("git.slow"), text).unwrap();
    }

    #[cfg(unix)]
    /// 同 [`TestDaemon::slow_git`]，但命中的调用直接以失败退出（stderr `fatal: injected failure`，退出码 1）。`&[]` = 全部放行。
    pub fn fail_git(&self, patterns: &[&str]) {
        let bin = self.git_wrapper_dir();
        let text: String = patterns.iter().map(|pat| format!("{pat}\n")).collect();
        std::fs::write(bin.join("git.fail"), text).unwrap();
    }

    #[cfg(unix)]
    /// [`TestDaemon::slow_git`] 的规则命中过的调用（`"<cwd> <参数…>"` 一行一条）。
    pub fn git_hits(&self) -> Vec<String> {
        std::fs::read_to_string(self.dir.path().join("bin/git.hits"))
            .map(|s| s.lines().map(String::from).collect())
            .unwrap_or_default()
    }
}

/// 把刚写出来的包装脚本同步执行一次（`<bin>/git --version`）。macOS 上「第一次执行一个刚写出的脚本」偶尔要停顿约 3 秒
/// （系统对新可执行文件的首次检查，和代码无关）；把这一次放在建夹具的时候，后面的测试里 git 调用才不会带着这个停顿去赶
/// 3 秒的冷缓存预算。给 30 秒，超时就杀掉并 panic。
///
/// 测试并行跑，别的线程这时可能正好 fork，子进程会短暂继承刚写脚本时还没关的写 fd，exec 这个脚本就得到 ETXTBSY
/// （「Text file busy」）；那个 fd 在子进程 exec 时就关了，所以重试几次即可。
#[cfg(unix)]
fn run_once(exe: &Path) {
    let started = std::time::Instant::now();
    let mut child = loop {
        let spawned = std::process::Command::new(exe)
            .arg("--version")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn();
        match spawned {
            Ok(child) => break child,
            // ETXTBSY
            Err(e) if e.raw_os_error() == Some(26) && started.elapsed() < Duration::from_secs(5) => {
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(e) => panic!("cannot run {}: {e}", exe.display()),
        }
    };
    loop {
        match child.try_wait().unwrap() {
            Some(status) => {
                assert!(status.success(), "{} --version failed: {status}", exe.display());
                return;
            }
            None if started.elapsed() > Duration::from_secs(30) => {
                let _ = child.kill();
                let _ = child.wait();
                panic!("{} --version did not finish within 30 seconds", exe.display());
            }
            None => std::thread::sleep(Duration::from_millis(5)),
        }
    }
}

/// 断言 `p` 的权限位是 `mode`（如 0o600）。Windows 没有权限位，不检查（访问控制靠数据目录的 DACL，见 `sys::restrict_to_owner`）。
pub fn assert_mode(p: &Path, mode: u32) {
    if let Some(m) = crate::sys::mode_bits(&std::fs::metadata(p).unwrap()) {
        assert_eq!(m, mode, "mode of {}", p.display());
    }
}

/// 删掉一个符号链接（不碰它指向的东西）。Windows 上指向目录的链接要用 `remove_dir` 删，`remove_file` 会被拒绝。
pub fn remove_link(link: &Path) -> std::io::Result<()> {
    match std::fs::remove_file(link) {
        Err(_) if cfg!(windows) => std::fs::remove_dir(link),
        r => r,
    }
}

/// 建一个指向文件的符号链接（Windows 上同 [`symlink_dir`]，要特权）。
pub fn symlink_file(target: &Path, link: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, link)
    }
    #[cfg(windows)]
    {
        std::os::windows::fs::symlink_file(target, link)
    }
}

/// 建一个指向目录的符号链接。Windows 上是目录符号链接（要管理员权限或开发者模式；CI 的 runner 有）。
pub fn symlink_dir(target: &Path, link: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, link)
    }
    #[cfg(windows)]
    {
        std::os::windows::fs::symlink_dir(target, link)
    }
}

/// 假 `gh`：输出 `gh.out`、`gh.err`，按 `gh.code` 退出，每次调用往 `gh.calls` 记一行。
#[cfg(unix)]
fn write_fake_gh(bin: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let script = "#!/bin/sh\nPATH=/usr/bin:/bin\nd=\"$(dirname \"$0\")\"\necho \"$@\" >> \"$d/gh.calls\"\n[ -f \"$d/gh.sleep\" ] && sleep \"$(cat \"$d/gh.sleep\")\"\n[ -f \"$d/gh.err\" ] && cat \"$d/gh.err\" >&2\n[ -f \"$d/gh.out\" ] && cat \"$d/gh.out\"\ncode=0\n[ -f \"$d/gh.code\" ] && code=$(cat \"$d/gh.code\")\nexit \"$code\"\n";
    let p = bin.join("gh");
    std::fs::write(&p, script).unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
}

impl TestClient {
    pub fn disconnect(self, td: &TestDaemon) {
        td.ctx.clients.unregister(self.handle.conn_id);
    }

    /// 直接走 RPC 调度器。
    pub async fn call<T: DeserializeOwned>(
        &mut self,
        td: &TestDaemon,
        method: &str,
        params: impl Serialize,
    ) -> Result<T, RpcError> {
        self.next_id += 1;
        let req = RpcRequest {
            jsonrpc: "2.0".into(),
            id: RpcId::Num(self.next_id),
            method: method.into(),
            params: serde_json::to_value(params).unwrap(),
        };
        match td.rpc().handle_request(&self.handle, req).await {
            RpcMessage::Response(r) => match (r.result, r.error) {
                (_, Some(e)) => Err(e),
                (Some(v), None) => Ok(serde_json::from_value(v).expect("result shape")),
                (None, None) => Ok(serde_json::from_value(serde_json::Value::Null).expect("null result")),
            },
            other => panic!("unexpected {other:?}"),
        }
    }

    /// 等一条满足条件的通知（先消费之前的）。
    pub async fn wait_notification(
        &mut self,
        timeout: Duration,
        mut pred: impl FnMut(&RpcNotification) -> bool,
    ) -> Option<RpcNotification> {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            match tokio::time::timeout_at(deadline, self.rx.recv()).await {
                Ok(Some((n, _))) if pred(&n) => return Some(n),
                Ok(Some(_)) => continue,
                _ => return None,
            }
        }
    }

    /// 收集 `timeout` 内的全部通知。
    pub async fn drain_for(&mut self, timeout: Duration) -> Vec<RpcNotification> {
        let mut out = Vec::new();
        let deadline = tokio::time::Instant::now() + timeout;
        while let Ok(Some((n, _))) = tokio::time::timeout_at(deadline, self.rx.recv()).await {
            out.push(n);
        }
        out
    }

    /// 非阻塞取走已有通知。
    pub fn drain_now(&mut self) -> Vec<RpcNotification> {
        let mut out = Vec::new();
        while let Ok((n, _)) = self.rx.try_recv() {
            out.push(n);
        }
        out
    }
}

/// 文件头合法的 PNG 夹具（附件测试用）：IHDR 里是给定的宽高，后面补确定性的伪随机字节到 `total` 字节。
pub fn png_fixture(width: u32, height: u32, total: usize, seed: u8) -> Vec<u8> {
    let mut v = vec![0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 13];
    v.extend_from_slice(b"IHDR");
    v.extend_from_slice(&width.to_be_bytes());
    v.extend_from_slice(&height.to_be_bytes());
    v.extend_from_slice(&[8, 6, 0, 0, 0]);
    let mut x = u32::from(seed) + 1;
    while v.len() < total {
        x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        v.push((x >> 24) as u8);
    }
    v
}

/// 64 位小写 hex 的 SHA-256（`blob.put_begin` 的 `sha256`）。
pub fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    hex::encode(Sha256::digest(bytes))
}

/// 轮询直到 `f` 为真或超时。
pub async fn eventually<F, Fut>(timeout: Duration, mut f: F) -> bool
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    let t = Instant::now();
    loop {
        if f().await {
            return true;
        }
        if t.elapsed() > timeout {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

// ====================================================================== 假 hub 的目标缓冲（粘住规则）

/// 一次 `offer` 的结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Offer {
    Forwarded,
    Bounced,
}

/// 模拟 hub 对**一个目标连接**的转发（docs/protocol.md § 3.1 的粘住规则）：目标发送缓冲有字节上限；放不下就退回
/// （`backpressure`），并且一旦某个 seq 被退回，之后同一发送方的信封一律退回，直到那个 seq 的重发被转发——然后轮到下一个
/// 被退回的 seq。用来在真实 hub 的粘住规则落地之前（以及不依赖它的单元测试里）验证发送方是否守规则。
pub struct StickyTarget {
    cap: usize,
    buffered: usize,
    queue: VecDeque<(u64, Vec<u8>)>,
    pending: std::collections::BTreeSet<u64>,
    /// 被转发的 seq，按转发顺序（断言「不乱序、不重复」用）。
    pub forwarded: Vec<u64>,
    pub bounces: usize,
}

impl StickyTarget {
    pub fn new(cap: usize) -> StickyTarget {
        StickyTarget {
            cap,
            buffered: 0,
            queue: VecDeque::new(),
            pending: Default::default(),
            forwarded: Vec::new(),
            bounces: 0,
        }
    }

    /// 发送方发来一封（`seq`、整封信封的字节）：转发进目标缓冲，或退回。
    pub fn offer(&mut self, seq: u64, frame: Vec<u8>) -> Offer {
        let sticky_expects = self.pending.iter().next().copied();
        let fits = self.buffered + frame.len() <= self.cap || self.queue.is_empty();
        let accept = match sticky_expects {
            Some(want) => want == seq && fits,
            None => fits,
        };
        if !accept {
            self.pending.insert(seq);
            self.bounces += 1;
            return Offer::Bounced;
        }
        self.pending.remove(&seq);
        self.buffered += frame.len();
        self.forwarded.push(seq);
        self.queue.push_back((seq, frame));
        Offer::Forwarded
    }

    /// 目标连接读走至多 `max_bytes`（至少一封）。
    pub fn read(&mut self, max_bytes: usize) -> Vec<(u64, Vec<u8>)> {
        let mut out = Vec::new();
        let mut taken = 0;
        while let Some((_, f)) = self.queue.front() {
            if !out.is_empty() && taken + f.len() > max_bytes {
                break;
            }
            let (seq, f) = self.queue.pop_front().expect("front exists");
            self.buffered -= f.len();
            taken += f.len();
            out.push((seq, f));
        }
        out
    }
}

/// 假 hub：从 daemon 出站通道里取信封，对发给 `to` 的 `data` / `notify` 走 [`StickyTarget`]，被退回的立刻调用
/// `outbox.on_backpressure`（和真的 hub 发 `backpressure` 回执等价）；被转发的按 `read_per_tick` / `tick` 的速度被「目标连接」读走，
/// 通过 `delivered` 交给测试。其它信封（握手、控制）原样记在 `others`。
pub struct SimHub {
    pub target: Arc<Mutex<StickyTarget>>,
    /// 被目标读走的信封（顺序 = 目标看到的顺序）。
    pub delivered: mpsc::UnboundedReceiver<anycon_protocol::Envelope>,
}

impl SimHub {
    pub fn spawn(
        outbox: Arc<crate::hub::HubOutbox>,
        mut rx: mpsc::UnboundedReceiver<crate::hub::WireEnvelope>,
        to: &str,
        cap: usize,
        read_per_tick: usize,
        tick: Duration,
    ) -> SimHub {
        let target = Arc::new(Mutex::new(StickyTarget::new(cap)));
        let (dtx, delivered) = mpsc::unbounded_channel();
        let to = to.to_string();
        {
            let (target, to) = (target.clone(), to.clone());
            tokio::spawn(async move {
                while let Some(bytes) = rx.recv().await {
                    outbox.wire_done(bytes.len());
                    let Ok(env) = anycon_protocol::Envelope::decode(&bytes) else { continue };
                    if env.to != to || !matches!(env.kind, anycon_protocol::Kind::Data | anycon_protocol::Kind::Notify)
                    {
                        continue;
                    }
                    let seq = env.seq;
                    let offered = target.lock().unwrap().offer(seq, bytes.bytes);
                    if offered == Offer::Bounced {
                        outbox.on_backpressure(&to, seq);
                    }
                }
            });
        }
        {
            let target = target.clone();
            tokio::spawn(async move {
                loop {
                    tokio::time::sleep(tick).await;
                    let batch = target.lock().unwrap().read(read_per_tick);
                    for (_, f) in batch {
                        if let Ok(env) = anycon_protocol::Envelope::decode(&f) {
                            if dtx.send(env).is_err() {
                                return;
                            }
                        }
                    }
                }
            });
        }
        SimHub { target, delivered }
    }
}

// ====================================================================== 假 web 客户端（hub 联调测试用）

use std::collections::VecDeque;

use anycon_crypto::{derive_pair_secrets, fingerprint, Handshake, Keypair, Role, Transport};
use anycon_protocol::envelope::frame;
use anycon_protocol::{ClientInfo, Control, DeviceKind, Envelope, Kind, PairAck, PairRole, PROTOCOL_VERSION};
use futures::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

const T: Duration = Duration::from_secs(10);

pub type Ws = WebSocketStream<MaybeTlsStream<TcpStream>>;

pub struct FakeWeb {
    pub ws: Ws,
    pub seq: u64,
    pub device_id: String,
    pub token: Option<String>,
    pub kp: Keypair,
    pub name: String,
    /// 自报的设备种类（认证和配对第三条消息里的 `ClientInfo.kind`），缺省 `web`。
    pub kind: DeviceKind,
    pub node_id: Option<String>,
    pub node_pub: Option<[u8; 32]>,
    pub transport: Option<Transport>,
    pub next_rpc: u64,
    pub notes: VecDeque<RpcNotification>,
    pub controls: VecDeque<Control>,
    pub online: Vec<String>,
    /// 出站消息的 `msg_id`（每条 RPC 一个）。
    pub msg_id: u32,
    /// 入站分片重组。
    pub reasm: frame::Reassembler,
    /// 最近一次配对收到的 `pair.ack`。
    pub last_ack: Option<PairAck>,
    /// 收到过多少个分片信封（测大消息确实分片了）。
    pub fragments_seen: usize,
}

impl FakeWeb {
    /// `hub_url` 形如 `http://127.0.0.1:PORT`。
    pub async fn connect(
        hub_url: &str,
        token: Option<String>,
        cookie: Option<&str>,
        name: &str,
        kp: Keypair,
    ) -> FakeWeb {
        Self::connect_with(hub_url, token, cookie, name, kp, None).await
    }

    /// 同 [`FakeWeb::connect`]；`recv_buffer` 给定时把 socket 的接收缓冲（`SO_RCVBUF`）定死在这个大小。
    /// 定死之后内核不再自动调大它，客户端不读时内核里能积压多少字节就有了上限——模拟读得慢的客户端时，
    /// hub 的发送缓冲才一定会满（否则 macOS / Linux 会把它自动调到几 MiB，大块数据全被内核吞下）。
    pub async fn connect_with(
        hub_url: &str,
        token: Option<String>,
        cookie: Option<&str>,
        name: &str,
        kp: Keypair,
        recv_buffer: Option<u32>,
    ) -> FakeWeb {
        Self::connect_kind(hub_url, token, cookie, name, kp, recv_buffer, DeviceKind::Web).await
    }

    /// 同 [`FakeWeb::connect_with`]，自报的设备种类可选（Twin 设备测试用 `DeviceKind::Twin`）。
    pub async fn connect_kind(
        hub_url: &str,
        token: Option<String>,
        cookie: Option<&str>,
        name: &str,
        kp: Keypair,
        recv_buffer: Option<u32>,
        kind: DeviceKind,
    ) -> FakeWeb {
        let url = format!("{}/v1/ws", hub_url.replacen("http://", "ws://", 1));
        let mut req = url.into_client_request().unwrap();
        req.headers_mut().insert("Origin", hub_url.parse().unwrap());
        if let Some(c) = cookie {
            req.headers_mut().insert("Cookie", c.parse().unwrap());
        }
        let ws = match recv_buffer {
            None => tokio_tungstenite::connect_async(req).await.expect("ws connects").0,
            Some(n) => {
                let addr: std::net::SocketAddr = hub_url.trim_start_matches("http://").parse().expect("http://IP:PORT");
                let sock =
                    if addr.is_ipv4() { tokio::net::TcpSocket::new_v4() } else { tokio::net::TcpSocket::new_v6() };
                let sock = sock.expect("tcp socket");
                sock.set_recv_buffer_size(n).expect("SO_RCVBUF");
                let tcp = sock.connect(addr).await.expect("tcp connects");
                tokio_tungstenite::client_async(req, MaybeTlsStream::Plain(tcp)).await.expect("ws connects").0
            }
        };
        let mut w = FakeWeb {
            ws,
            seq: 0,
            device_id: String::new(),
            token: token.clone(),
            kp,
            name: name.to_string(),
            kind,
            node_id: None,
            node_pub: None,
            transport: None,
            next_rpc: 0,
            notes: VecDeque::new(),
            controls: VecDeque::new(),
            online: vec![],
            msg_id: 0,
            reasm: frame::Reassembler::new(),
            last_ack: None,
            fragments_seen: 0,
        };
        w.send_control(Control::Auth {
            device_token: token,
            protocol_version: PROTOCOL_VERSION,
            client: ClientInfo {
                name: name.into(),
                kind,
                platform: "browser".into(),
                version: "test".into(),
                origin: None,
            },
            preview_token: None,
        })
        .await;
        match w.recv_control().await {
            Control::AuthOk { device_id, peers_online, .. } => {
                w.device_id = device_id;
                w.online = peers_online;
            }
            other => panic!("expected auth_ok, got {other:?}"),
        }
        w
    }

    pub async fn send_env(&mut self, to: &str, kind: Kind, body: Vec<u8>) {
        self.seq += 1;
        let bytes = Envelope::new(self.device_id.clone(), to, kind, self.seq, body).encode().unwrap();
        self.ws.send(Message::Binary(bytes.into())).await.unwrap();
    }

    pub async fn send_control(&mut self, c: Control) {
        self.seq += 1;
        let bytes = Envelope::control("", self.seq, &c).unwrap().encode().unwrap();
        self.ws.send(Message::Binary(bytes.into())).await.unwrap();
    }

    pub async fn recv_env(&mut self, timeout: Duration) -> Option<Envelope> {
        loop {
            match tokio::time::timeout(timeout, self.ws.next()).await {
                Ok(Some(Ok(Message::Binary(b)))) => return Some(Envelope::decode(&b).unwrap()),
                Ok(Some(Ok(Message::Ping(_)))) | Ok(Some(Ok(Message::Pong(_)))) => continue,
                _ => return None,
            }
        }
    }

    pub async fn recv_control(&mut self) -> Control {
        if let Some(c) = self.controls.pop_front() {
            return c;
        }
        loop {
            let env = self.recv_env(T).await.expect("timed out waiting for a control message");
            if env.kind == Kind::Control {
                return env.control_body().unwrap();
            }
        }
    }

    /// 等一条满足条件的 control；其它的暂存。
    pub async fn wait_control(&mut self, pred: impl Fn(&Control) -> bool) -> Control {
        if let Some(i) = self.controls.iter().position(&pred) {
            return self.controls.remove(i).unwrap();
        }
        loop {
            let env = self.recv_env(T).await.expect("timed out waiting for control");
            if env.kind == Kind::Control {
                let c = env.control_body().unwrap();
                if pred(&c) {
                    return c;
                }
                self.controls.push_back(c);
            }
        }
    }

    /// joiner 配对：返回 (host 正式 id, host 静态公钥)。
    ///
    /// 和真正的 joiner 一样：算 `match_id` 发给 hub（短码本身不出本机）、XXpsk3 握手、`PairDone` 之后等 daemon 经配对传输发来的
    /// `pair.ack` 并校验（`peer_id` 是自己的正式 id、`node_id` 是 `PairDone.peer`、指纹是握手得到的公钥的指纹），通过才算配对成功。
    pub async fn pair(&mut self, code: &str) -> (String, [u8; 32]) {
        self.pair_named(code, "test-node").await
    }

    /// 与 `pair` 相同，校验测试指定的节点名。
    pub async fn pair_named(&mut self, code: &str, name: &str) -> (String, [u8; 32]) {
        let (host_temp, host_pub, mut pair_transport) = self.pair_handshake_named(code, name).await;
        self.pair_finish_named(host_temp, host_pub, &mut pair_transport, name).await
    }

    /// joiner 配对的前半段：`PairJoin`、XXpsk3 握手（含第 3 条里的 `ClientInfo`），**不发 `PairConfirm`**。
    /// 返回 (daemon 的临时 id, daemon 静态公钥, 配对用的传输)——测「确认阶段 hub 断线 / 看门狗」用。
    pub async fn pair_handshake(&mut self, code: &str) -> (String, [u8; 32], Transport) {
        self.pair_handshake_named(code, "test-node").await
    }

    async fn pair_handshake_named(&mut self, code: &str, name: &str) -> (String, [u8; 32], Transport) {
        // 一次 Argon2id 同时得到 match_id 和 PSK（和真正的 joiner 一样）
        let secrets = derive_pair_secrets(code).unwrap();
        self.send_control(Control::PairJoin { match_id: secrets.match_id.clone() }).await;
        let host_temp =
            match self.wait_control(|c| matches!(c, Control::PairMatched { .. } | Control::PairFailed { .. })).await {
                Control::PairMatched { peer, role } => {
                    assert_eq!(role, PairRole::Joiner);
                    peer
                }
                other => panic!("pairing failed: {other:?}"),
            };
        let mut hs = Handshake::pairing(Role::Initiator, &self.kp, &secrets.psk).unwrap();
        let m1 = hs.write(&[]).unwrap();
        self.send_env(&host_temp, Kind::Handshake, m1).await;
        let m2 = loop {
            let env = self.recv_env(T).await.expect("no handshake reply from the daemon");
            if env.kind == Kind::Handshake {
                break env.body;
            }
        };
        let node_info: Value =
            serde_json::from_slice(&hs.read(&m2).unwrap()).expect("message 2 carries the node info JSON");
        assert_eq!(node_info["name"], json!(name));
        assert_eq!(node_info["version"], json!(env!("CARGO_PKG_VERSION")));
        // 第三条的 payload 带上本设备信息（daemon 据此记名字和类型）
        let info = ClientInfo {
            name: self.name.clone(),
            kind: self.kind,
            platform: "browser".into(),
            version: "test".into(),
            origin: None,
        };
        let m3 = hs.write(&serde_json::to_vec(&info).unwrap()).unwrap();
        assert!(hs.is_finished());
        let host_pub = hs.remote_public().unwrap();
        let pair_transport = hs.into_transport().unwrap();
        self.send_env(&host_temp, Kind::Handshake, m3).await;
        (host_temp, host_pub, pair_transport)
    }

    /// joiner 配对的后半段：发 `PairConfirm`，等 `PairDone` 和 `pair.ack` 并校验。
    pub async fn pair_finish(
        &mut self,
        host_temp: String,
        host_pub: [u8; 32],
        pair_transport: &mut Transport,
    ) -> (String, [u8; 32]) {
        self.pair_finish_named(host_temp, host_pub, pair_transport, "test-node").await
    }

    async fn pair_finish_named(
        &mut self,
        host_temp: String,
        host_pub: [u8; 32],
        pair_transport: &mut Transport,
        name: &str,
    ) -> (String, [u8; 32]) {
        self.send_control(Control::PairConfirm { peer: host_temp.clone() }).await;
        let (peer, device_id, device_token) =
            match self.wait_control(|c| matches!(c, Control::PairDone { .. } | Control::PairFailed { .. })).await {
                Control::PairDone { peer, device_id, device_token } => (peer, device_id, device_token),
                other => panic!("pairing failed: {other:?}"),
            };
        if let Some(id) = device_id {
            self.device_id = id;
        }
        // daemon 经配对传输发来的 pair.ack：校验通过才落盘节点
        let ack = loop {
            let env = self.recv_env(T).await.expect("no pair.ack from the daemon after pair_done");
            match env.kind {
                Kind::Data => {
                    assert_eq!(env.from, peer, "pair.ack comes from the node's permanent id");
                    let mut r = frame::Reassembler::new();
                    let ct = match r.push(frame::decode(&env.body).unwrap()).unwrap() {
                        Some(ct) => ct,
                        None => continue,
                    };
                    let plain = pair_transport.open(&ct).expect("pair.ack decrypts under the pairing transport");
                    match RpcMessage::decode(&plain).unwrap() {
                        RpcMessage::Notification(n) if n.method == anycon_protocol::methods::PAIR_ACK => {
                            break serde_json::from_value::<PairAck>(n.params).expect("PairAck shape")
                        }
                        other => panic!("first data message must be pair.ack, got {other:?}"),
                    }
                }
                Kind::Control => self.controls.push_back(env.control_body().unwrap()),
                _ => {}
            }
        };
        assert_eq!(ack.peer_id, self.device_id, "ack names this joiner's permanent id");
        assert_eq!(ack.node_id, peer, "ack names the node's permanent id");
        assert_eq!(ack.fingerprint, fingerprint(&host_pub), "ack carries the fingerprint of the handshake key");
        assert_eq!(ack.name, name);
        assert_eq!(ack.version, env!("CARGO_PKG_VERSION"));
        if let Some(t) = device_token {
            self.token = Some(t);
        }
        self.node_id = Some(peer.clone());
        self.node_pub = Some(host_pub);
        self.last_ack = Some(ack);
        (peer, host_pub)
    }

    /// IK 握手，成功后建立 Transport。
    pub async fn ik(&mut self) -> Result<(), String> {
        let (node_id, node_pub) = (self.node_id.clone().unwrap(), self.node_pub.unwrap());
        let mut hs = Handshake::reconnect(Role::Initiator, &self.kp, Some(&node_pub)).map_err(|e| e.to_string())?;
        let m1 = hs.write(&[]).map_err(|e| e.to_string())?;
        self.send_env(&node_id, Kind::Handshake, m1).await;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        loop {
            let left = deadline.saturating_duration_since(tokio::time::Instant::now());
            let Some(env) = self.recv_env(left).await else { return Err("no reply to the IK handshake".into()) };
            match env.kind {
                Kind::Handshake => {
                    hs.read(&env.body).map_err(|e| e.to_string())?;
                    assert!(hs.is_finished());
                    self.transport = Some(hs.into_transport().map_err(|e| e.to_string())?);
                    self.reasm = frame::Reassembler::new();
                    return Ok(());
                }
                Kind::Control => self.controls.push_back(env.control_body().unwrap()),
                _ => {}
            }
        }
    }

    pub async fn send_rpc(&mut self, method: &str, params: Value) -> u64 {
        self.next_rpc += 1;
        let id = self.next_rpc;
        let msg = RpcMessage::request(id, method, params);
        let ct = self.transport.as_mut().unwrap().seal(&msg.encode(), None).unwrap();
        self.msg_id += 1;
        let node = self.node_id.clone().unwrap();
        // 和真正的客户端一样：超过一片就分片（`envelope::frame`）
        for body in frame::encode(&ct, self.msg_id) {
            self.send_env(&node, Kind::Data, body).await;
        }
        id
    }

    /// 读一个 Data 信封并解出内层消息。None = 超时。
    pub async fn recv_msg(&mut self, timeout: Duration) -> Option<RpcMessage> {
        loop {
            let env = self.recv_env(timeout).await?;
            match env.kind {
                Kind::Data => {
                    let ct = match frame::decode(&env.body).expect("data frame") {
                        frame::DataFrame::Reset => panic!("the daemon asked for a transport reset"),
                        f => {
                            if matches!(f, frame::DataFrame::Fragment { .. }) {
                                self.fragments_seen += 1;
                            }
                            match self.reasm.push(f).expect("fragments arrive in order") {
                                Some(ct) => ct,
                                None => continue,
                            }
                        }
                    };
                    let plain = self.transport.as_mut().unwrap().open(&ct).expect("decrypt");
                    return Some(RpcMessage::decode(&plain).unwrap());
                }
                Kind::Control => self.controls.push_back(env.control_body().unwrap()),
                _ => {}
            }
        }
    }

    pub async fn call_raw(&mut self, method: &str, params: Value) -> Result<Value, RpcError> {
        let id = self.send_rpc(method, params).await;
        loop {
            match self.recv_msg(T).await.expect("rpc response timed out") {
                RpcMessage::Response(r) if r.id == RpcId::Num(id) => {
                    return r.error.map(Err).unwrap_or_else(|| Ok(r.result.unwrap_or(Value::Null)))
                }
                RpcMessage::Notification(n) => self.notes.push_back(n),
                other => panic!("unexpected {other:?}"),
            }
        }
    }

    pub async fn call<R: DeserializeOwned>(&mut self, method: &str, params: Value) -> Result<R, RpcError> {
        self.call_raw(method, params).await.map(|v| serde_json::from_value(v).unwrap())
    }

    pub async fn next_note(&mut self, pred: impl Fn(&RpcNotification) -> bool) -> RpcNotification {
        if let Some(i) = self.notes.iter().position(&pred) {
            return self.notes.remove(i).unwrap();
        }
        loop {
            match self.recv_msg(T).await.expect("notification timed out") {
                RpcMessage::Notification(n) if pred(&n) => return n,
                RpcMessage::Notification(n) => self.notes.push_back(n),
                _ => {}
            }
        }
    }
}

// ====================================================================== 账号内接入：进程内的假 hub 一侧

use anycon_protocol::EnrollFrame;

/// daemon 出站通道里读出来的一封信封，按用途拆好。
#[derive(Debug, Clone)]
pub enum LinkOut {
    /// 发给新设备的接入握手帧。
    Frame { to: String, frame: EnrollFrame },
    /// daemon 发给 hub 的控制消息（`pair_confirm`、`enroll_cancel`…）。
    Control(Control),
    /// `data` 信封（接入完成后的 `pair.ack` 等）。
    Data { to: String, body: Vec<u8> },
    /// `notify` 信封。
    Notify { to: String },
    /// 其它握手（IK 回复等）。
    Handshake { to: String, body: Vec<u8> },
}

/// 假 hub 的 daemon 一侧：把 daemon 的出站通道接到一个 channel 上，测试直接喂 `enroll_request` / `EnrollFrame`，
/// 再从 channel 里读 daemon 发出的信封。不经 WebSocket、不需要真 hub。
///
/// 用法：`FakeHubLink::attach(&td)`（daemon 要用 `TestDaemon::start*` 启动，不连 hub）→ `request` → `send_frame` → `pump` / `take_*`。
pub struct FakeHubLink {
    /// daemon 的正式 device id（`enroll_channel_id` 绑定它）。
    pub node_id: String,
    rx: mpsc::UnboundedReceiver<crate::hub::WireEnvelope>,
    log: VecDeque<LinkOut>,
}

impl FakeHubLink {
    pub fn attach(td: &TestDaemon) -> FakeHubLink {
        let node_id = "node".to_string() + &"0".repeat(28);
        let (tx, rx) = mpsc::unbounded_channel();
        td.ctx.outbox.attach(&node_id, tx);
        td.ctx.identity.set_device(Some(&node_id), Some("test-device-token")).unwrap();
        FakeHubLink { node_id, rx, log: VecDeque::new() }
    }

    fn convert(bytes: &[u8]) -> LinkOut {
        let env = Envelope::decode(bytes).expect("daemon sends well-formed envelopes");
        match env.kind {
            Kind::Control => LinkOut::Control(env.control_body().expect("control body")),
            Kind::Handshake => match rmp_serde::from_slice::<EnrollFrame>(&env.body) {
                Ok(frame) => LinkOut::Frame { to: env.to, frame },
                Err(_) => LinkOut::Handshake { to: env.to, body: env.body },
            },
            Kind::Data => LinkOut::Data { to: env.to, body: env.body },
            Kind::Notify => LinkOut::Notify { to: env.to },
        }
    }

    /// 通道里已有的信封读进 `log`。
    pub fn pump(&mut self) {
        while let Ok(bytes) = self.rx.try_recv() {
            self.log.push_back(Self::convert(&bytes));
        }
    }

    /// 等 daemon 发出的下一封信封（先给 `log` 里还没被取走的）。假 hub 用它把 daemon 的出站一封封转给 WebSocket 另一端。
    pub async fn next(&mut self) -> Option<LinkOut> {
        if let Some(o) = self.log.pop_front() {
            return Some(o);
        }
        self.rx.recv().await.map(|b| Self::convert(&b))
    }

    /// hub 说：有设备请求接入这台 daemon。
    pub async fn request(&self, td: &TestDaemon, enroll_id: &str, peer: &str) {
        td.ctx.enroll.on_request(enroll_id.to_string(), peer.to_string()).await;
    }

    /// 新设备 `from` 发来一帧接入握手帧（hub 原样转发）。
    pub async fn send_frame(&self, td: &TestDaemon, from: &str, frame: &EnrollFrame) {
        let body = rmp_serde::to_vec_named(frame).unwrap();
        self.send_raw(td, from, &body).await;
    }

    pub async fn send_raw(&self, td: &TestDaemon, from: &str, body: &[u8]) {
        td.ctx.peers.on_handshake(from, body, &td.rpc()).await;
    }

    /// 取走所有发给 `to` 的接入握手帧（按顺序）。
    pub fn take_frames(&mut self, to: &str) -> Vec<EnrollFrame> {
        self.pump();
        let mut out = Vec::new();
        self.log.retain(|o| match o {
            LinkOut::Frame { to: t, frame } if t == to => {
                out.push(frame.clone());
                false
            }
            _ => true,
        });
        out
    }

    /// 取走所有控制消息。
    pub fn take_controls(&mut self) -> Vec<Control> {
        self.pump();
        let mut out = Vec::new();
        self.log.retain(|o| match o {
            LinkOut::Control(c) => {
                out.push(c.clone());
                false
            }
            _ => true,
        });
        out
    }

    /// 取走所有发给 `to` 的 `data` 信封体。
    pub fn take_data(&mut self, to: &str) -> Vec<Vec<u8>> {
        self.pump();
        let mut out = Vec::new();
        self.log.retain(|o| match o {
            LinkOut::Data { to: t, body } if t == to => {
                out.push(body.clone());
                false
            }
            _ => true,
        });
        out
    }

    /// 取走所有发给 `to` 的其它握手信封体（IK 回复）。
    pub fn take_handshakes(&mut self, to: &str) -> Vec<Vec<u8>> {
        self.pump();
        let mut out = Vec::new();
        self.log.retain(|o| match o {
            LinkOut::Handshake { to: t, body } if t == to => {
                out.push(body.clone());
                false
            }
            _ => true,
        });
        out
    }

    /// 取走并返回 `notify` 信封的个数。
    pub fn take_notifies(&mut self) -> usize {
        self.pump();
        let before = self.log.len();
        self.log.retain(|o| !matches!(o, LinkOut::Notify { .. }));
        before - self.log.len()
    }

    /// 还没被取走的东西（调试用）。
    pub fn pending(&mut self) -> Vec<LinkOut> {
        self.pump();
        self.log.iter().cloned().collect()
    }
}

/// 可编排的判断后端：记录收到的请求，按顺序回答；没有预设结果时返回 Internal。
/// 不实现 Debug，避免测试失败的诊断意外打印内容。
#[derive(Default)]
pub struct FakeJudgeBackend {
    replies: Mutex<std::collections::VecDeque<Result<crate::judge::JudgeReply, crate::judge::CallError>>>,
    pub requests: Mutex<Vec<crate::judge::JudgeRequest>>,
    pub delay: Mutex<Duration>,
}

impl FakeJudgeBackend {
    pub fn new(
        replies: impl IntoIterator<Item = Result<crate::judge::JudgeReply, crate::judge::CallError>>,
    ) -> Arc<Self> {
        Arc::new(Self { replies: Mutex::new(replies.into_iter().collect()), ..Default::default() })
    }

    pub fn push(&self, reply: Result<crate::judge::JudgeReply, crate::judge::CallError>) {
        self.replies.lock().unwrap().push_back(reply);
    }
}

#[async_trait::async_trait]
impl crate::judge::Backend for FakeJudgeBackend {
    async fn call(
        &self,
        req: &crate::judge::JudgeRequest,
    ) -> Result<crate::judge::JudgeReply, crate::judge::CallError> {
        self.requests.lock().unwrap().push(req.clone());
        let reply = self.replies.lock().unwrap().pop_front().unwrap_or(Err(crate::judge::CallError::Internal));
        let delay = *self.delay.lock().unwrap();
        tokio::time::sleep(delay).await;
        reply
    }
}
