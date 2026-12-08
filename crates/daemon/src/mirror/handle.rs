//! 一次镜像运行的驱动：串行处理源推送和会话命令，独立排空工具门与会话输出。

use std::collections::HashSet;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};

use anycon_agent_api::{
    AdapterError, AgentEvent, AgentHandle, PermissionDecision, Result, ResumeHandle, SettingsApply, UserInput,
};
use anycon_protocol::{Event, PermissionKind, PermissionOptionKind, SessionSettings, ToolCategory};
use tokio::sync::{mpsc, oneshot};

use super::{
    adapter::mode,
    ids::{ToolEventIds, LIMIT, WORKSPACE_EVENT_PREFIX},
    source::*,
    CallResult, GateOutput, MirrorAudit, ToolGate,
};
use crate::wstools::{policy::Mode, ToolOutput};

type Reply<T> = oneshot::Sender<SourceResult<T>>;

enum Command {
    Send(String, String, Reply<()>),
    Respond(String, PermissionDecision, Reply<()>),
    Settings(Mode, SourceSettings, Reply<SettingsApply>),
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

impl MirrorHandle {
    pub(super) fn start(
        source: StartedRun,
        (gate, outputs): (ToolGate, mpsc::Receiver<GateOutput>),
        launch_settings: SessionSettings,
        resume: ResumeHandle,
        session: String,
        audit: Arc<dyn MirrorAudit>,
    ) -> Self {
        let (commands, incoming) = mpsc::unbounded_channel();
        let (tx, events) = mpsc::channel(64);
        // daemon 等控制响应时不读事件。单独转发，永远不让该通道的背压挡住控制响应或工具收尾。
        let (out, mut queue) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            while let Some(event) = queue.recv().await {
                if tx.send(event).await.is_err() {
                    break;
                }
            }
        });
        let _ = out.send(AgentEvent::Started { resume: resume.clone() });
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
            failure: None,
            session,
            audit,
        };
        tokio::spawn(driver.drive(source.events, incoming));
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
        let applied =
            self.request(|reply| Command::Settings(mode, settings.into(), reply), Err(SourceError::Offline)).await?;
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
    out: mpsc::UnboundedSender<AgentEvent>,
    settings: SourceSettings,
    busy: Arc<AtomicBool>,
    cancelling: bool,
    user_turn: UserTurnId,
    active: Option<TurnId>,
    ids: ToolEventIds,
    source_questions: HashSet<String>,
    failure: Option<SourceError>,
    session: String,
    audit: Arc<dyn MirrorAudit>,
}

impl Driver {
    fn emit(&self, event: AgentEvent) {
        let _ = self.out.send(event);
    }

    async fn deliver(&mut self, output: GateOutput) {
        match output {
            GateOutput::Event(ev) => self.emit(*ev),
            GateOutput::Audit(record) => self.audit.record_tool(&self.session, record).await,
            GateOutput::Result(result) => {
                if self.failure.is_none() {
                    // 结果无法交付时不能让源继续等待。关闭运行后由会话续接。
                    self.failure = self.run.result(result).await.err();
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
        if matches!(result, Err(SourceError::Offline)) {
            self.failure = Some(SourceError::Offline);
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
                let r = self.run.send(self.user_turn, &id, &text).await;
                // 掉线由终态事件收尾；另报 send 失败会让会话先进入 error。
                if matches!(r, Err(SourceError::Offline)) {
                    self.failure = Some(SourceError::Offline);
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
            Command::Settings(mode, settings, reply) => {
                let r = if settings == self.settings {
                    Ok(SettingsApply { applied_now: true, restart_required: false })
                } else {
                    self.run.set_settings(settings.clone()).await
                };
                if r.is_ok() {
                    self.gate.set_mode(mode);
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
                self.boundary(true).await;
                let r = self.run.shutdown().await;
                self.reply(reply, r);
                return true;
            }
        }
        false
    }

    async fn source_event(&mut self, event: SourceEvent) -> Option<AgentEvent> {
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
                if self.active.is_some() && !self.cancelling {
                    self.gate.submit(call);
                } else {
                    let result = CallResult {
                        call_id: call.call_id,
                        is_error: true,
                        content: ToolOutput::error("No active turn.").content,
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
                    AgentEvent::Disconnected { .. } => Some("Disconnected"),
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
            Event::TurnDone { .. } => Some("TurnDone"),
            Event::Unknown => Some("Unknown"),
        }
    }

    async fn drive(
        mut self,
        mut events: mpsc::UnboundedReceiver<SourceEvent>,
        mut commands: mpsc::UnboundedReceiver<Command>,
    ) {
        let mut exit = None;
        'drive: while self.failure.is_none() {
            tokio::select! {
                Some(out) = self.outputs.recv() => self.deliver(out).await,
                cmd = commands.recv() => {
                    let Some(cmd) = cmd else {
                        self.boundary(true).await;
                        let _ = self.run.shutdown().await;
                        break;
                    };
                    // 开轮前已入队的调用属于之前的状态，不能借新消息取得执行资格。
                    if matches!(cmd, Command::Send(..)) {
                        for _ in 0..events.len() {
                            if let Ok(ev) = events.try_recv() {
                                exit = self.source_event(ev).await;
                                if exit.is_some() || self.failure.is_some() { break 'drive; }
                            }
                        }
                    }
                    if self.command(cmd).await { break; }
                },
                event = events.recv() => {
                    let Some(event) = event else { self.failure = Some(SourceError::Offline); break; };
                    exit = self.source_event(event).await;
                    if exit.is_some() { break; }
                }
            }
        }
        self.boundary(true).await;
        self.busy.store(false, Ordering::Release);
        if matches!(self.failure, Some(SourceError::Offline)) {
            self.emit(AgentEvent::Disconnected { message: "Mirror source disconnected.".into() });
        } else {
            self.emit(
                exit.unwrap_or(AgentEvent::Exited { code: None, error: self.failure.as_ref().map(|e| e.to_string()) }),
            );
        }
    }
}
