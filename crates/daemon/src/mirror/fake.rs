//! 进程内的镜像源夹具。脚本遇到调用或提问时等待匹配的答复，测试也可以直接推送事件或断开通道。

use std::{
    collections::VecDeque,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
};

use anycon_agent_api::{AgentEvent, PermissionDecision, SettingsApply};
use anycon_protocol::{AgentStatus, TurnDoneReason};
use tokio::sync::mpsc;

use super::{source::*, CallResult};

/// 脚本中一轮的结束事件。
pub fn done(reason: TurnDoneReason) -> SourceEvent {
    turn_done(TurnId::User(SCRIPT_TURN), reason)
}

const SCRIPT_TURN: UserTurnId = UserTurnId { generation: uuid::Uuid::nil(), sequence: 0 };

/// 带原始轮次号的推送，用于模拟迟到的结束事件。
pub fn turn_done(turn: TurnId, reason: TurnDoneReason) -> SourceEvent {
    SourceEvent::TurnDone { turn, reason, usage: None }
}

/// 源收到的请求。
#[derive(Clone)]
pub enum Received {
    /// 消息 id 和文字。
    Send(String, String, UserTurnId),
    /// 请求 id 和答复。
    Respond(String, PermissionDecision),
    /// 工作区工具结果。
    Result(CallResult),
    /// 整轮取消。
    Cancel(TurnId),
    /// 模型设置。
    Settings(SourceSettings),
    /// 关停运行。
    Shutdown,
}

/// 假运行怎么回应 `shutdown`。
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum ShutdownMode {
    /// 记下请求、关掉事件通道并成功返回（缺省）。
    #[default]
    Answer,
    /// 记下请求，之后永远不应答，事件通道也不关。
    Hang,
    /// 记下请求、关掉事件通道，然后返回错误。
    Fail,
}

/// 每次 send 消费一份脚本。各运行有独立的事件流、等待点和收到的请求。
#[derive(Default)]
pub struct FakeSource {
    /// 测试设置的 agent 列表。
    pub agents: Mutex<Vec<SourceAgent>>,
    /// 每次拉起时的完整请求。
    pub spawns: Mutex<Vec<SourceSpawn>>,
    runs: Mutex<Vec<Arc<FakeRun>>>,
    offline: Arc<AtomicBool>,
    refuse_review: Arc<AtomicBool>,
    refuse_status: AtomicBool,
    scripts: Arc<Mutex<VecDeque<Vec<SourceEvent>>>>,
    /// 这个源所在连接的信任开关；夹具里的 adapter 现读它。
    pub trust: Arc<AtomicBool>,
}

impl FakeSource {
    /// 提供一个已就绪的 agent。
    pub fn new(agent: &str) -> Arc<Self> {
        Arc::new(Self {
            agents: Mutex::new(vec![SourceAgent {
                id: agent.into(),
                label: agent.into(),
                version: None,
                status: AgentStatus::Ready,
                issue: None,
                models: Vec::new(),
                allow_custom_model: true,
                reviewer: false,
            }]),
            ..Self::default()
        })
    }
    /// 排入下一轮的脚本。没有脚本就等待测试主动推送。
    pub fn script(&self, events: Vec<SourceEvent>) {
        self.scripts.lock().unwrap().push_back(events);
    }
    /// 最近一次运行。
    pub fn last_run(&self) -> Arc<FakeRun> {
        self.runs.lock().unwrap().last().unwrap().clone()
    }
    /// 打开或关掉连接的信任开关。不重新探测：要列表马上变，另调 `agents.probe`。
    pub fn set_trust(&self, on: bool) {
        self.trust.store(on, Ordering::Release);
    }
    /// 改 agent 的 `reviewer`，相当于源在状态里换了声明。
    pub fn set_reviewer(&self, agent: &str, on: bool) {
        for a in self.agents.lock().unwrap().iter_mut().filter(|a| a.id == agent) {
            a.reviewer = on;
        }
    }
    /// 之后 `review = true` 的拉起和改设置都被拒绝，原因是 `no_reviewer`。
    pub fn refuse_review(&self, on: bool) {
        self.refuse_review.store(on, Ordering::Release);
    }
    /// 之后读状态被明确拒绝（对端不再接受这个设备），和离线不同。
    pub fn refuse_status(&self, on: bool) {
        self.refuse_status.store(on, Ordering::Release);
    }
    /// 每次拉起请求里的 `review`，按顺序。
    pub fn spawn_reviews(&self) -> Vec<bool> {
        self.spawns.lock().unwrap().iter().map(|s| s.settings.review).collect()
    }
    /// 所有 RPC 开始返回离线错误；可另选同时断开已有推送通道。
    pub fn set_offline(&self, offline: bool, close_channels: bool) {
        self.offline.store(offline, Ordering::Release);
        if offline && close_channels {
            for run in self.runs.lock().unwrap().iter() {
                run.state.lock().unwrap().tx.take();
            }
        }
    }
}

#[async_trait::async_trait]
impl MirrorSource for FakeSource {
    async fn status(&self, _refresh: bool) -> SourceResult<Vec<SourceAgent>> {
        if self.offline.load(Ordering::Acquire) {
            return Err(SourceError::Offline);
        }
        if self.refuse_status.load(Ordering::Acquire) {
            return Err(SourceError::Refused);
        }
        Ok(self.agents.lock().unwrap().clone())
    }
    fn reviewer(&self, agent: &str) -> bool {
        !self.offline.load(Ordering::Acquire) && self.agents.lock().unwrap().iter().any(|a| a.id == agent && a.reviewer)
    }
    async fn spawn(&self, req: SourceSpawn) -> SourceResult<StartedRun> {
        self.status(false).await?;
        if req.settings.review && self.refuse_review.load(Ordering::Acquire) {
            return Err(SourceError::Rejected(Refusal::NoReviewer));
        }
        let (tx, events) = mpsc::channel(1024);
        let run = Arc::new(FakeRun {
            offline: self.offline.clone(),
            refuse_review: self.refuse_review.clone(),
            settings_refusal: Mutex::new(None),
            scripts: self.scripts.clone(),
            state: Mutex::new(Script { tx: Some(tx), ..Default::default() }),
            received: Mutex::default(),
            delay_cancel: AtomicBool::new(false),
            hang_results: AtomicBool::new(false),
            shutdown_mode: Mutex::new(ShutdownMode::Answer),
            settings_apply: Mutex::new(SettingsApply { applied_now: true, restart_required: false }),
        });
        self.runs.lock().unwrap().push(run.clone());
        self.spawns.lock().unwrap().push(req);
        Ok(StartedRun { run, events: events.into(), disconnected: None })
    }
}

#[derive(PartialEq, Eq)]
enum Waiting {
    Call(String),
    Question(String),
}

#[derive(Default)]
struct Script {
    tx: Option<mpsc::Sender<SourceEvent>>,
    user_turn: Option<UserTurnId>,
    source_turn: Option<u64>,
    remaining: VecDeque<SourceEvent>,
    waiting: Option<Waiting>,
}

impl Script {
    fn advance(&mut self, answer: Option<Waiting>) -> SourceResult<()> {
        if self.waiting != answer {
            return Ok(());
        }
        self.waiting = None;
        if self.source_turn.is_some() {
            return Ok(());
        }
        while let Some(mut event) = self.remaining.pop_front() {
            if let SourceEvent::TurnDone { turn: TurnId::User(id), .. } = &mut event {
                if *id == SCRIPT_TURN {
                    *id = self.user_turn.take().expect("script runs after send");
                }
            }
            self.waiting = match &event {
                SourceEvent::Call(call) => Some(Waiting::Call(call.call_id.clone())),
                SourceEvent::Agent(ev) => match ev.as_ref() {
                    AgentEvent::Permission(p) => Some(Waiting::Question(p.request_id.clone())),
                    _ => None,
                },
                _ => None,
            };
            self.tx.as_ref().ok_or(SourceError::Offline)?.try_send(event).map_err(|_| SourceError::Offline)?;
            if self.waiting.is_some() {
                break;
            }
        }
        Ok(())
    }
}

/// 一次假的运行，以及测试观察端。
pub struct FakeRun {
    offline: Arc<AtomicBool>,
    refuse_review: Arc<AtomicBool>,
    scripts: Arc<Mutex<VecDeque<Vec<SourceEvent>>>>,
    state: Mutex<Script>,
    /// 推迟取消的确认，由测试显式推送结束。
    pub delay_cancel: AtomicBool,
    /// 设了就让工作区工具结果的转发永远不返回（请求仍记在 `received` 里）。
    pub hang_results: AtomicBool,
    /// 对 `shutdown` 的回应方式。
    pub shutdown_mode: Mutex<ShutdownMode>,
    /// 收到的所有控制请求。
    pub received: Mutex<Vec<Received>>,
    /// 改设置时指定的答复。
    pub settings_apply: Mutex<SettingsApply>,
    /// 设了就让改设置被这个原因拒绝（比如 `Busy`）；请求仍记在 `received` 里。
    pub settings_refusal: Mutex<Option<Refusal>>,
}

impl FakeRun {
    /// 最近收到的用户轮次标记。
    pub fn last_user_turn(&self) -> UserTurnId {
        self.received
            .lock()
            .unwrap()
            .iter()
            .rev()
            .find_map(|r| match r {
                Received::Send(_, _, id) => Some(*id),
                _ => None,
            })
            .expect("user turn")
    }

    /// 不经过脚本等待点，直接推送。
    pub fn push(&self, event: SourceEvent) {
        let mut state = self.state.lock().unwrap();
        let mut resume_script = false;
        match &event {
            SourceEvent::TurnStarted(id) => state.source_turn = Some(*id),
            SourceEvent::TurnDone { turn: TurnId::Source(id), .. } if state.source_turn == Some(*id) => {
                state.source_turn = None;
                resume_script = true;
            }
            SourceEvent::TurnDone { turn: TurnId::User(id), .. } if state.user_turn == Some(*id) => {
                state.user_turn = None;
            }
            _ => {}
        }
        let withdrawn = match &event {
            SourceEvent::Agent(ev) => match ev.as_ref() {
                AgentEvent::PermissionWithdrawn { request_id } => Some(Waiting::Question(request_id.clone())),
                _ => None,
            },
            _ => None,
        };
        assert!(state.tx.as_ref().unwrap().try_send(event).is_ok());
        if withdrawn.is_some() || resume_script {
            state.advance(withdrawn).unwrap();
        }
    }
    /// 之后的 `shutdown` 按 `mode` 回应。
    pub fn set_shutdown(&self, mode: ShutdownMode) {
        *self.shutdown_mode.lock().unwrap() = mode;
    }
    /// 收到过几次 `shutdown`。
    pub fn shutdowns(&self) -> usize {
        self.received.lock().unwrap().iter().filter(|r| matches!(r, Received::Shutdown)).count()
    }
    fn record(&self, req: Received) -> SourceResult<()> {
        self.received.lock().unwrap().push(req);
        if self.offline.load(Ordering::Acquire) {
            return Err(SourceError::Offline);
        }
        Ok(())
    }
}

#[async_trait::async_trait]
impl SourceRun for FakeRun {
    async fn send(&self, turn_id: UserTurnId, id: &str, text: &str) -> SourceResult<()> {
        self.record(Received::Send(id.into(), text.into(), turn_id))?;
        let mut state = self.state.lock().unwrap();
        state.user_turn = Some(turn_id);
        state.remaining = self.scripts.lock().unwrap().pop_front().unwrap_or_default().into();
        state.advance(None)
    }
    async fn respond(&self, id: &str, decision: PermissionDecision) -> SourceResult<()> {
        self.record(Received::Respond(id.into(), decision))?;
        self.state.lock().unwrap().advance(Some(Waiting::Question(id.into())))
    }
    async fn result(&self, result: CallResult) -> SourceResult<()> {
        let id = result.call_id.clone();
        self.record(Received::Result(result))?;
        if self.hang_results.load(Ordering::Relaxed) {
            return std::future::pending().await;
        }
        self.state.lock().unwrap().advance(Some(Waiting::Call(id)))
    }
    async fn cancel(&self, turn_id: TurnId) -> SourceResult<()> {
        self.record(Received::Cancel(turn_id))?;
        let mut state = self.state.lock().unwrap();
        match turn_id {
            TurnId::User(id) if state.user_turn == Some(id) => {
                state.remaining.clear();
                state.waiting = None;
            }
            TurnId::Source(id) if state.source_turn == Some(id) => {}
            _ => return Ok(()),
        }
        if self.delay_cancel.load(Ordering::Relaxed) {
            return Ok(());
        }
        match turn_id {
            TurnId::User(_) => state.user_turn = None,
            TurnId::Source(_) => state.source_turn = None,
        }
        state
            .tx
            .as_ref()
            .ok_or(SourceError::Offline)?
            .try_send(turn_done(turn_id, TurnDoneReason::Cancelled))
            .map_err(|_| SourceError::Offline)?;
        state.advance(None)
    }
    async fn set_settings(&self, settings: SourceSettings) -> SourceResult<SettingsApply> {
        let refused = settings.review && self.refuse_review.load(Ordering::Acquire);
        self.record(Received::Settings(settings))?;
        if refused {
            return Err(SourceError::Rejected(Refusal::NoReviewer));
        }
        if let Some(refusal) = self.settings_refusal.lock().unwrap().clone() {
            return Err(SourceError::Rejected(refusal));
        }
        Ok(*self.settings_apply.lock().unwrap())
    }
    async fn shutdown(&self) -> SourceResult<()> {
        let result = self.record(Received::Shutdown);
        let mode = *self.shutdown_mode.lock().unwrap();
        if mode == ShutdownMode::Hang {
            return std::future::pending().await;
        }
        self.state.lock().unwrap().tx.take();
        if mode == ShutdownMode::Fail {
            return Err(SourceError::Other);
        }
        result
    }
}
