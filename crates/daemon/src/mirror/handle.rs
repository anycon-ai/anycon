//! 一次镜像运行的驱动：串行处理源推送和会话命令，独立排空工具门与会话输出。

use std::collections::HashSet;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};

use anycon_agent_api::{
    AdapterError, AgentEvent, AgentHandle, DisconnectReason, PermissionDecision, Result, ResumeHandle, SettingsApply,
    UserInput,
};
use anycon_protocol::{AgentInputKind, Event, PermissionKind, PermissionOptionKind, SessionSettings, ToolCategory};
use tokio::sync::{mpsc, oneshot, watch, Notify};
use tokio::time::{timeout, timeout_at, Instant};

use super::{
    adapter::mode,
    encoded_size,
    ids::{ToolEventIds, LIMIT, WORKSPACE_EVENT_PREFIX},
    source::*,
    CallResult, GateOutput, MirrorAudit, ToolGate,
};
use crate::wstools::{policy::Mode, ToolOutput};
use anycon_adapters::claude_code::probe::OPTION_NO_PUSH;

/// 会话的 `no_push` 选项（缺省关）。
fn no_push(settings: &SessionSettings) -> bool {
    settings.options.get(OPTION_NO_PUSH).and_then(|v| v.as_bool()).unwrap_or(false)
}

type Reply<T> = oneshot::Sender<SourceResult<T>>;

/// 工具门排空、答复关停之后，通知源最多等多久。
const SOURCE_SHUTDOWN_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(3);
const SOURCE_SHUTDOWN_SLACK: std::time::Duration = std::time::Duration::from_secs(1);
const OUT_EVENTS: usize = 256;
const OUT_BYTES: usize = 4 * 1024 * 1024;

#[derive(Default)]
struct OutputLoad {
    events: usize,
    bytes: usize,
}

impl OutputLoad {
    fn full(&self) -> bool {
        self.events >= OUT_EVENTS || self.bytes >= OUT_BYTES
    }
}

#[derive(Default)]
struct OutputBacklog {
    load: Mutex<OutputLoad>,
    ready: Notify,
}

struct Output {
    tx: mpsc::UnboundedSender<(AgentEvent, usize)>,
    backlog: Arc<OutputBacklog>,
}

impl Output {
    fn emit(&self, event: AgentEvent) {
        let bytes = event_bytes(&event);
        let mut load = self.backlog.load.lock().unwrap();
        if self.tx.send((event, bytes)).is_ok() {
            load.events += 1;
            load.bytes += bytes;
        }
    }

    fn full(&self) -> bool {
        self.backlog.load.lock().unwrap().full()
    }
}

fn event_bytes(event: &AgentEvent) -> usize {
    let payload = match event {
        AgentEvent::Event(event) => encoded_size(event),
        AgentEvent::Started { resume }
        | AgentEvent::ResumeUpdated { resume }
        | AgentEvent::RewindApplied { resume } => encoded_size(resume),
        AgentEvent::RewindPoint { message_id, agent_session_id, position } => {
            encoded_size(&(message_id, agent_session_id, position))
        }
        AgentEvent::Permission(p) => encoded_size(&(&p.request_id, &p.title, &p.detail, &p.options)),
        AgentEvent::PermissionWithdrawn { request_id } => encoded_size(request_id),
        AgentEvent::Title(title) => encoded_size(title),
        AgentEvent::Disconnected { message, .. } => encoded_size(message),
        AgentEvent::OpeningPromptRejected { message_id } | AgentEvent::InterjectionRead { message_id } => {
            encoded_size(message_id)
        }
        AgentEvent::ForkSourceReused { source_id } => encoded_size(source_id),
        AgentEvent::Exited { error, .. } => encoded_size(error),
        AgentEvent::TurnStarted | AgentEvent::Background { .. } => Ok(0),
    };
    std::mem::size_of::<AgentEvent>() + payload.unwrap_or(OUT_BYTES)
}

#[derive(Default)]
struct EarlierEvents {
    through: u64,
    source_turn: Option<u64>,
}

impl EarlierEvents {
    fn call_allowed(&mut self, events: &SourceEvents, event: &SourceEvent) -> bool {
        if self.through == 0 || events.positions().0 > self.through {
            self.through = 0;
            return true;
        }
        match event {
            SourceEvent::TurnStarted(id) => self.source_turn = Some(*id),
            SourceEvent::TurnDone { turn: TurnId::Source(id), .. } if self.source_turn == Some(*id) => {
                self.source_turn = None;
            }
            _ => {}
        }
        self.source_turn.is_some()
    }
}

enum Command {
    Send(String, String, Reply<()>),
    Respond(String, PermissionDecision, Reply<()>),
    Settings(Mode, bool, SourceSettings, Reply<SettingsApply>),
    Cancel(Reply<()>),
    Shutdown(Reply<()>),
}

pub(super) struct MirrorHandle {
    commands: mpsc::UnboundedSender<Command>,
    events: mpsc::Receiver<AgentEvent>,
    busy: Arc<AtomicBool>,
    resume: ResumeHandle,
    launch_settings: SessionSettings,
}

/// 句柄起来时先交给会话的东西，排在「已启动」后面。
#[derive(Default)]
pub(super) struct Startup {
    /// 上一个对话续接不上，这一次是新对话：发一条可恢复的 `agent_context_reset`。
    pub(super) context_reset: bool,
    /// 这一代运行交给 agent 的工作区工具说明的原文（`agent_input` 的 `mirror_tools`）；空串不记。
    pub(super) tools_text: String,
}

impl MirrorHandle {
    pub(super) fn start(
        source: StartedRun,
        (gate, outputs): (ToolGate, mpsc::Receiver<GateOutput>),
        launch_settings: SessionSettings,
        resume: ResumeHandle,
        startup: Startup,
        session: String,
        audit: Arc<dyn MirrorAudit>,
    ) -> Self {
        let Startup { context_reset, tools_text } = startup;
        let (commands, incoming) = mpsc::unbounded_channel();
        let (tx, events) = mpsc::channel(64);
        // 先把启动事件放进会话通道，确保第一次 send 即使失败，会话也已经收到新句柄。
        tx.try_send(AgentEvent::Started { resume: resume.clone() }).expect("mirror startup event fits in the queue");
        if context_reset {
            tx.try_send(AgentEvent::Event(Event::Error {
                code: "agent_context_reset".into(),
                message: "The previous conversation started under an earlier connection to the agent's node and could not be resumed, so this is a new conversation: the agent can no longer see what was said before.".into(),
                recoverable: true,
                resets_at_ms: None,
                limit_scope: None,
            }))
            .expect("mirror context reset fits in the queue");
        }
        // 这一代运行给 agent 的工作区工具定义是本机写的：把原文交给会话，记进历史（和上次一样的由会话去重）
        if !tools_text.is_empty() {
            tx.try_send(AgentEvent::Event(Event::AgentInput {
                kind: AgentInputKind::MirrorTools,
                text: tools_text,
                message_ids: Vec::new(),
                request_id: None,
                truncated: false,
            }))
            .expect("mirror tool descriptions fit in the queue");
        }
        // daemon 等控制响应时不读事件。单独转发，永远不让该通道的背压挡住控制响应或工具收尾。
        let (tx_out, mut queue) = mpsc::unbounded_channel();
        let backlog = Arc::new(OutputBacklog::default());
        let out = Output { tx: tx_out, backlog: backlog.clone() };
        tokio::spawn(async move {
            while let Some((event, bytes)) = queue.recv().await {
                if tx.send(event).await.is_err() {
                    break;
                }
                let mut load = backlog.load.lock().unwrap();
                let full = load.full();
                load.events -= 1;
                load.bytes -= bytes;
                if full && !load.full() {
                    backlog.ready.notify_one();
                }
            }
        });
        // 这个运行是不是按审查拉起的由 B 自己记：工具门不靠 A 报的 `reviewed` 判断这一点
        gate.set_run_review(matches!(mode(&launch_settings), Ok(Mode::Auto)));
        gate.set_no_push(no_push(&launch_settings));
        let busy = Arc::new(AtomicBool::new(false));
        let driver = Driver {
            run: source.run,
            gate,
            outputs,
            out,
            settings: (&launch_settings).into(),
            busy: busy.clone(),
            cancelling: false,
            user_turn: UserTurnId { generation: uuid::Uuid::new_v4(), sequence: 0 },
            active: None,
            ids: ToolEventIds::default(),
            source_questions: HashSet::new(),
            pending_calls: HashSet::new(),
            failure: None,
            target_stop_deadline: None,
            session,
            audit,
            sealed: false,
        };
        tokio::spawn(driver.drive(source.events, incoming, source.disconnected));
        Self { commands, events, busy, resume, launch_settings }
    }

    async fn request<T>(&self, cmd: impl FnOnce(Reply<T>) -> Command, after_exit: SourceResult<T>) -> Result<T> {
        let (tx, rx) = oneshot::channel();
        // 驱动已经退出或处理前退出时，答复、取消和关停均已失去目标。
        let _ = self.commands.send(cmd(tx));
        Ok(rx.await.unwrap_or(after_exit)?)
    }
}

#[async_trait::async_trait]
impl AgentHandle for MirrorHandle {
    fn events(&mut self) -> &mut mpsc::Receiver<AgentEvent> {
        &mut self.events
    }
    fn resume_handle(&self) -> Option<ResumeHandle> {
        Some(self.resume.clone())
    }
    fn is_busy(&self) -> bool {
        self.busy.load(Ordering::Acquire)
    }

    async fn send(&mut self, input: UserInput) -> Result<()> {
        if input.interject {
            return Err(AdapterError::Unsupported("mirror interjection".into()));
        }
        if self.events.is_closed() && self.events.is_empty() {
            return Err(SourceError::Offline.into());
        }
        // 终态与 send 撞在一起时，由已经入队的终态事件收尾。
        self.request(|reply| Command::Send(input.message_id, input.content, reply), Ok(())).await
    }
    async fn respond_permission(&mut self, id: &str, decision: PermissionDecision) -> Result<()> {
        self.request(|reply| Command::Respond(id.into(), decision, reply), Ok(())).await
    }
    async fn set_settings(&mut self, settings: &SessionSettings) -> Result<SettingsApply> {
        let mode = mode(settings)?;
        let applied = self
            .request(
                |reply| Command::Settings(mode, no_push(settings), settings.into(), reply),
                Err(SourceError::Offline),
            )
            .await?;
        if self.launch_settings.env != settings.env
            || self.launch_settings.system_prompt_append != settings.system_prompt_append
        {
            return Ok(SettingsApply { applied_now: false, restart_required: true });
        }
        Ok(applied)
    }
    async fn cancel(&mut self) -> Result<()> {
        self.request(Command::Cancel, Ok(())).await
    }
    async fn shutdown(&mut self) -> Result<()> {
        self.request(Command::Shutdown, Ok(())).await
    }
}

struct Driver {
    run: Arc<dyn SourceRun>,
    gate: ToolGate,
    outputs: mpsc::Receiver<GateOutput>,
    out: Output,
    settings: SourceSettings,
    busy: Arc<AtomicBool>,
    cancelling: bool,
    user_turn: UserTurnId,
    active: Option<TurnId>,
    ids: ToolEventIds,
    source_questions: HashSet<String>,
    pending_calls: HashSet<String>,
    failure: Option<SourceError>,
    target_stop_deadline: Option<Instant>,
    session: String,
    audit: Arc<dyn MirrorAudit>,
    /// 工具门已排空并答复过关停：之后不再接纳调用，也不再向源转发结果。
    sealed: bool,
}

impl Driver {
    fn emit(&self, event: AgentEvent) {
        self.out.emit(event);
    }

    async fn deliver(&mut self, output: GateOutput) {
        match output {
            GateOutput::Event(ev) => self.emit(*ev),
            GateOutput::Audit(record) => self.audit.record_tool(&self.session, record).await,
            GateOutput::Result(result) => {
                self.pending_calls.remove(&result.call_id);
                if self.failure.is_none() && !self.sealed {
                    // 结果无法交付时不能让源继续等待。关闭运行后由会话续接。
                    let send = self.run.result(result);
                    self.failure = if let Some(deadline) = self.target_stop_deadline {
                        timeout_at(deadline, send).await.ok().and_then(std::result::Result::err)
                    } else if let Some(target) = &self.gate.target {
                        tokio::select! {
                            result = send => result.err(),
                            _ = target.disabled() => None,
                        }
                    } else {
                        send.await.err()
                    };
                }
            }
        }
    }

    async fn boundary(&mut self, cancelled: bool) {
        if self.cancelling {
            return;
        }
        let gate = self.gate.clone();
        let mut closing = tokio::spawn(async move {
            if cancelled {
                gate.cancel_all().await;
                0
            } else {
                gate.end_turn_count().await
            }
        });
        let pending = loop {
            tokio::select! {
                n = &mut closing => break n.expect("tool gate boundary"),
                Some(out) = self.outputs.recv() => self.deliver(out).await,
            }
        };
        // 确认只保证已入工具门通道。取完最后一批并完成转发，才能把 TurnDone 放入会话队列。
        while let Ok(out) = self.outputs.try_recv() {
            self.deliver(out).await;
        }
        if pending != 0 {
            tracing::warn!(session_id = %self.session, pending, "mirror turn ended with unfinished tool calls");
        }
        self.cancelling = cancelled;
    }

    fn reply<T>(&mut self, tx: Reply<T>, result: SourceResult<T>) {
        if matches!(result, Err(SourceError::Offline | SourceError::Refused | SourceError::Revoked)) {
            self.failure = Some(self.run.disconnect_reason());
        }
        let _ = tx.send(result);
    }

    async fn command(&mut self, command: Command) -> bool {
        match command {
            Command::Send(id, text, reply) => {
                // 会话派发和源自发开轮可能交错。让会话保留这条尚未送达的输入。
                if self.busy.swap(true, Ordering::AcqRel) {
                    self.emit(AgentEvent::OpeningPromptRejected { message_id: id });
                    self.reply(reply, Ok(()));
                    return false;
                }
                self.user_turn.sequence += 1;
                self.active = Some(TurnId::User(self.user_turn));
                let send = self.run.send(self.user_turn, &id, &text);
                let r = if let Some(target) = &self.gate.target {
                    tokio::select! {
                        result = send => result,
                        _ = target.disabled() => Ok(()),
                    }
                } else {
                    send.await
                };
                // 掉线由终态事件收尾；另报 send 失败会让会话先进入 error。
                if matches!(r, Err(SourceError::Offline | SourceError::Refused | SourceError::Revoked)) {
                    self.failure = Some(self.run.disconnect_reason());
                    self.reply(reply, Ok(()));
                    return false;
                }
                if r.is_err() {
                    self.active = None;
                    self.busy.store(false, Ordering::Release);
                }
                self.reply(reply, r);
            }
            Command::Respond(id, decision, reply) => {
                let r = if self.gate.respond(&id, decision.clone()) {
                    Ok(())
                } else {
                    self.source_questions.remove(&id);
                    self.run.respond(&id, decision).await
                };
                self.reply(reply, r);
            }
            Command::Settings(mode, no_push, settings, reply) => {
                // 模式是 B 自己的决定，A 不知道它：先让工具门按新模式判断，不等 A 的应答，A 拒绝或离线也一样
                self.gate.set_mode(mode);
                // `no_push` 同样只在 B 上起作用，立即生效，A 看不到它（`SourceSettings` 里没有它）
                self.gate.set_no_push(no_push);
                let r = if settings == self.settings {
                    Ok(SettingsApply { applied_now: true, restart_required: false })
                } else {
                    self.run.set_settings(settings.clone()).await
                };
                // A 没让重启，新的 `review` 已经在运行的进程上生效；要重启的，进程还是原来的样子，到重新拉起才变
                if let Ok(applied) = &r {
                    if !applied.restart_required {
                        self.gate.set_run_review(settings.review);
                    }
                    self.settings = settings;
                }
                self.reply(reply, r);
            }
            Command::Cancel(reply) => {
                let r = if let Some(turn) = self.active {
                    let run = self.run.clone();
                    let (r, ()) = tokio::join!(run.cancel(turn), self.boundary(true));
                    r
                } else {
                    Ok(())
                };
                self.reply(reply, r);
            }
            Command::Shutdown(reply) => {
                // 关停以工具门排空为准：排队的调用撤掉，正在跑的命令已被杀掉（SIGKILL 发给整个进程组，回收不在保证之内），已经开始的写做完。排空之后
                // 源上的进程碰不到 B 的文件，所以这里先答复成功，再去通知源。源离线、不应答或报错都
                // 不影响这个结果（以前是把源的错误原样返回）；排空本身超时才是没关完，由会话层按超时处理。
                // 排空期间不给源转发结果：源马上就被通知收掉这个运行，结果没有用，
                // 而源在线不应答时每次转发都要等满请求期限。这些调用的工具事件照常发到句柄自己的事件通道上；会话层不记录已经关停的句柄发出的事件。
                self.sealed = true;
                self.boundary(true).await;
                self.seal_and_stop_source(Some(reply)).await;
                return true;
            }
        }
        false
    }

    /// 答复关停（有的话），然后通知源收掉进程，最多等 [`SOURCE_SHUTDOWN_TIMEOUT`]，结果不看。
    /// 答复之后驱动不再读源推送和工具门输出，`sealed` 再拦住收尾阶段的转发，没有调用能进工具门。
    async fn seal_and_stop_source(&mut self, reply: Option<Reply<()>>) {
        self.sealed = true;
        if let Some(reply) = reply {
            let _ = reply.send(Ok(()));
        }
        // 期限在 `shutdown_within` 里：到期时它记下没确认的 id。外面这层只防实现不守期限
        let _ =
            timeout(SOURCE_SHUTDOWN_TIMEOUT + SOURCE_SHUTDOWN_SLACK, self.run.shutdown_within(SOURCE_SHUTDOWN_TIMEOUT))
                .await;
    }

    async fn source_event(&mut self, event: SourceEvent, call_in_turn: bool) -> Option<AgentEvent> {
        match event {
            SourceEvent::TurnStarted(id) => {
                if self.active.is_none() {
                    self.active = Some(TurnId::Source(id));
                    self.busy.store(true, Ordering::Release);
                    self.emit(AgentEvent::TurnStarted);
                }
            }
            SourceEvent::TurnDone { turn, reason, usage } => {
                if self.active == Some(turn) {
                    self.boundary(false).await;
                    if self.failure.is_none() {
                        self.active = None;
                        self.busy.store(false, Ordering::Release);
                        self.cancelling = false;
                        self.ids.end_turn();
                        self.source_questions.clear();
                        // 会话层按自己的 turn 表编号。
                        let turn_id = match turn {
                            TurnId::User(id) => id.sequence,
                            TurnId::Source(id) => id,
                        };
                        self.emit(AgentEvent::Event(Event::TurnDone { turn_id, reason, usage }));
                    }
                }
            }
            SourceEvent::Call(call) => {
                if self.pending_calls.contains(&call.call_id) {
                    return None;
                }
                let in_turn = call_in_turn && self.active.is_some() && !self.cancelling;
                if in_turn && self.pending_calls.len() < OUT_EVENTS {
                    // 满水位时只有已经接纳的调用还能产生工具事件。
                    self.pending_calls.insert(call.call_id.clone());
                    self.gate.submit(call);
                } else {
                    let reason = if in_turn { "Too many pending workspace calls." } else { "No active turn." };
                    let result = CallResult {
                        call_id: call.call_id,
                        is_error: true,
                        content: ToolOutput::error(reason).content,
                    };
                    self.failure = self.run.result(result).await.err();
                }
            }
            // 单条调用的撤回随整轮取消统一处理。
            SourceEvent::CallCancel(_) => {}
            SourceEvent::Agent(ev) => {
                let dropped = match ev.as_ref() {
                    AgentEvent::TurnStarted => Some("TurnStarted"),
                    AgentEvent::Exited { .. } => return Some(*ev),
                    AgentEvent::Disconnected { .. } => {
                        // 断开的运行不再接收工具结果，终态沿用事件给出的原因。
                        self.failure = Some(SourceError::Offline);
                        return Some(*ev);
                    }
                    AgentEvent::Event(e) => self.filter_event(e),
                    AgentEvent::Permission(p) => {
                        let reason = if p.kind != PermissionKind::Question || self.gate.owns_permission(&p.request_id) {
                            Some("This permission request is not supported in a mirror session.")
                        } else if self.source_questions.len() == LIMIT && !self.source_questions.contains(&p.request_id)
                        {
                            Some("Too many pending mirror questions.")
                        } else {
                            None
                        };
                        if let Some(reason) = reason {
                            let reject =
                                p.options.iter().find(|o| o.kind == PermissionOptionKind::RejectOnce).or_else(|| {
                                    p.options.iter().find(|o| o.kind == PermissionOptionKind::RejectAlways)
                                });
                            self.failure = self
                                .run
                                .respond(
                                    &p.request_id,
                                    PermissionDecision {
                                        option_id: reject.map(|o| o.id.clone()),
                                        message: Some(reason.into()),
                                        ..Default::default()
                                    },
                                )
                                .await
                                .err();
                            Some("Permission")
                        } else {
                            self.source_questions.insert(p.request_id.clone());
                            None
                        }
                    }
                    AgentEvent::PermissionWithdrawn { request_id } => {
                        (!self.source_questions.remove(request_id)).then_some("PermissionWithdrawn")
                    }
                    AgentEvent::Background { .. } | AgentEvent::Title(_) => None,
                    AgentEvent::Started { .. } => Some("Started"),
                    AgentEvent::ResumeUpdated { .. } => Some("ResumeUpdated"),
                    AgentEvent::RewindPoint { .. } => Some("RewindPoint"),
                    AgentEvent::RewindApplied { .. } => Some("RewindApplied"),
                    AgentEvent::ForkSourceReused { .. } => Some("ForkSourceReused"),
                    AgentEvent::InterjectionRead { .. } => Some("InterjectionRead"),
                    AgentEvent::OpeningPromptRejected { .. } => Some("OpeningPromptRejected"),
                };
                if let Some(kind) = dropped {
                    tracing::debug!(kind, "dropped mirror source event");
                } else {
                    self.emit(*ev);
                }
            }
        }
        None
    }

    fn filter_event(&mut self, event: &Event) -> Option<&'static str> {
        match event {
            Event::ToolCall { id, .. } | Event::ToolResult { id, .. } | Event::ToolOutputDelta { id, .. }
                if id.starts_with(WORKSPACE_EVENT_PREFIX) =>
            {
                Some("reserved workspace tool event")
            }
            Event::ToolCall { id, category, .. } => {
                let allowed = matches!(
                    category,
                    ToolCategory::Web | ToolCategory::Subagent | ToolCategory::Mcp | ToolCategory::Other
                );
                if self.active.is_some() && allowed {
                    self.ids.admit_source(id);
                    None
                } else {
                    self.ids.close_source(id);
                    Some("ToolCall")
                }
            }
            Event::ToolResult { id, .. } => {
                let allowed = self.ids.accepts_output(id);
                self.ids.close_source(id);
                (!allowed).then_some("ToolResult")
            }
            Event::ToolOutputDelta { id, .. } => (!self.ids.accepts_output(id)).then_some("ToolOutputDelta"),
            Event::TextDelta { .. }
            | Event::TextDone {}
            | Event::ThinkingDelta { .. }
            | Event::ThinkingDone { .. }
            | Event::Plan { .. }
            | Event::Error { .. }
            | Event::Task { .. }
            | Event::Notice { .. }
            | Event::Activity { .. } => None,
            Event::FileChanged { .. } => Some("FileChanged"),
            Event::UserMessage { .. } => Some("UserMessage"),
            Event::TurnStart { .. } => Some("TurnStart"),
            Event::Status { .. } => Some("Status"),
            Event::Permission { .. } => Some("Permission"),
            Event::PermissionResolved { .. } => Some("PermissionResolved"),
            Event::SettingsChanged { .. } => Some("SettingsChanged"),
            Event::TitleChanged { .. } => Some("TitleChanged"),
            Event::Rewind { .. } => Some("Rewind"),
            Event::Git { .. } => Some("Git"),
            Event::MessageDelivery { .. } => Some("MessageDelivery"),
            // 源节点上的 adapter 报告它交给 agent 的文字；合并的消息和附件清单由本机 daemon 自己记
            Event::AgentInput {
                kind:
                    AgentInputKind::PermissionReply
                    | AgentInputKind::InstructionsChanged
                    | AgentInputKind::MirrorInstructions
                    | AgentInputKind::MirrorReviewer,
                ..
            } => None,
            Event::AgentInput { .. } => Some("AgentInput"),
            Event::TurnDone { .. } => Some("TurnDone"),
            Event::Unknown => Some("Unknown"),
        }
    }

    async fn drive(
        mut self,
        mut events: SourceEvents,
        mut commands: mpsc::UnboundedReceiver<Command>,
        mut disconnected: Option<watch::Receiver<bool>>,
    ) {
        let target = self.gate.target.clone();
        let disabled = async {
            if let Some(target) = &target {
                target.disabled().await;
            }
        };
        tokio::pin!(disabled);
        let mut exit = None;
        let mut earlier = EarlierEvents::default();
        'drive: while self.failure.is_none() {
            if target.as_ref().is_some_and(|target| !target.enabled()) {
                break;
            }
            if disconnected.as_ref().is_some_and(|rx| *rx.borrow()) {
                self.failure = Some(self.run.disconnect_reason());
                break;
            }
            tokio::select! {
                _ = &mut disabled, if target.is_some() => break,
                _ = async { let _ = disconnected.as_mut().unwrap().wait_for(|closed| *closed).await; },
                    if disconnected.is_some() => {
                    self.failure = Some(self.run.disconnect_reason());
                    break;
                },
                _ = self.out.backlog.ready.notified(), if self.out.full() => {},
                Some(out) = self.outputs.recv() => self.deliver(out).await,
                cmd = commands.recv() => {
                    let Some(cmd) = cmd else {
                        self.sealed = true;
                        self.boundary(true).await;
                        self.seal_and_stop_source(None).await;
                        break;
                    };
                    // 开轮前已入队的调用属于之前的状态，不能借新消息取得执行资格。
                    if matches!(cmd, Command::Send(..)) {
                        for _ in 0..events.len() {
                            if disconnected.as_ref().is_some_and(|rx| *rx.borrow()) {
                                self.failure = Some(self.run.disconnect_reason());
                                break 'drive;
                            }
                            if self.out.full() { break; }
                            let Ok(ev) = events.try_recv() else { break };
                            let call_allowed = earlier.call_allowed(&events, &ev);
                            exit = self.source_event(ev, call_allowed).await;
                            if exit.is_some() || self.failure.is_some() { break 'drive; }
                        }
                        if self.active.is_none() {
                            // 会话正在等 send 的应答，不能等它排空事件。把尚未读取的旧调用
                            // 与新一轮隔开，同时让积压中的源自发轮次仍能执行自己的调用。
                            earlier = EarlierEvents { through: events.positions().1, source_turn: None };
                        }
                    }
                    if self.command(cmd).await { break; }
                },
                event = events.recv(), if !self.out.full() => {
                    let Some(event) = event else { self.failure = Some(self.run.disconnect_reason()); break; };
                    let call_allowed = earlier.call_allowed(&events, &event);
                    exit = self.source_event(event, call_allowed).await;
                    if exit.is_some() { break; }
                }
            }
        }
        const TARGET_CLEANUP_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(3);
        if target.as_ref().is_some_and(|target| !target.enabled()) {
            self.target_stop_deadline = Some(Instant::now() + TARGET_CLEANUP_TIMEOUT);
        }
        self.boundary(true).await;
        self.busy.store(false, Ordering::Release);
        if let Some(deadline) = self.target_stop_deadline {
            let _ = timeout_at(deadline, async {
                // 已经答复过关停的运行不再向源转发任何结果
                for _ in 0..if self.sealed { 0 } else { events.len() } {
                    if let Ok(SourceEvent::Call(call)) = events.try_recv() {
                        let _ = self
                            .run
                            .result(CallResult {
                                call_id: call.call_id,
                                is_error: true,
                                content: ToolOutput::error(super::gate::TARGET_OFF).content,
                            })
                            .await;
                    }
                }
            })
            .await;
            if !self.sealed {
                let _ = timeout(
                    TARGET_CLEANUP_TIMEOUT + SOURCE_SHUTDOWN_SLACK,
                    self.run.shutdown_within(TARGET_CLEANUP_TIMEOUT),
                )
                .await;
            }
            self.emit(AgentEvent::Disconnected {
                reason: DisconnectReason::Unavailable,
                message: super::gate::TARGET_OFF.into(),
            });
            return;
        }
        let terminal = match (exit, self.failure.as_ref()) {
            (Some(event @ AgentEvent::Disconnected { .. }), _) => event,
            (_, Some(SourceError::Offline)) => AgentEvent::Disconnected {
                reason: DisconnectReason::Offline,
                message: "Mirror source disconnected.".into(),
            },
            (_, Some(error @ (SourceError::Refused | SourceError::Revoked))) => {
                AgentEvent::Disconnected { reason: DisconnectReason::Unavailable, message: error.to_string() }
            }
            (Some(event), _) => event,
            (None, failure) => AgentEvent::Exited { code: None, error: failure.map(|e| e.to_string()) },
        };
        self.emit(terminal);
    }
}
