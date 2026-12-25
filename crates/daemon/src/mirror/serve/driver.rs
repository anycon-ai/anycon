//! 每个活运行的 adapter 句柄、轮次和待答问题，由一个任务独占。

use std::collections::HashMap;
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use anycon_agent_api::{AgentEvent, AgentHandle, PermissionDecision, Result as AdapterResult, ResumeHandle, UserInput};
use anycon_protocol::{
    AgentInfo, MirrorCancelParams, MirrorEvent, MirrorRespondParams, MirrorSendParams, MirrorSetSettingsResult,
    MirrorSettings, MirrorTurnId, RpcError, SessionSettings, TurnDoneReason, Usage,
};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::Instant;

use super::calls::Calls;
use super::failures::{DriverWarnings, Stage};
use super::wire::{error_kind, Events, Output};
use super::{internal, invalid, scope, storage_error};
use crate::agents::Agents;
use crate::store::Store;
use crate::util::now_ms;

const OP_TIMEOUT: Duration = Duration::from_secs(3);
pub(super) const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(8);
type Exit = (Option<i32>, Option<&'static str>);
type CancelReply = oneshot::Sender<Result<(), RpcError>>;

pub(super) enum Command {
    Send(MirrorSendParams, oneshot::Sender<Result<(), RpcError>>),
    Cancel(MirrorCancelParams, oneshot::Sender<Result<(), RpcError>>),
    Respond(MirrorRespondParams, oneshot::Sender<Result<(), RpcError>>),
    Settings(MirrorSettings, oneshot::Sender<Result<MirrorSetSettingsResult, RpcError>>),
    Pause(oneshot::Sender<Result<(), RpcError>>),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Stop {
    Running,
    Shutdown,
    Replace,
    Revoke,
}

impl Stop {
    fn silent(self) -> bool {
        matches!(self, Self::Replace | Self::Revoke)
    }
}

pub(super) struct Live {
    pub(super) calls: Arc<Calls>,
    pub(super) commands: mpsc::Sender<Command>,
    stop: watch::Sender<Stop>,
    finished: watch::Receiver<()>,
}

impl Live {
    pub(super) fn is_finished(&self) -> bool {
        self.finished.has_changed().is_err()
    }

    pub(super) fn is_running(&self) -> bool {
        *self.stop.borrow() == Stop::Running && !self.commands.is_closed()
    }

    pub(super) async fn stop(&self, how: Stop) {
        if !self.is_finished() {
            self.calls.close(how.silent());
            self.stop.send_replace(how);
            let _ = self.finished.clone().changed().await;
        }
    }
}

pub(super) struct Driver {
    run_id: String,
    requester: String,
    calls: Arc<Calls>,
    store: Store,
    agents: Arc<Agents>,
    info: Arc<AgentInfo>,
    warnings: DriverWarnings,
    wire: Events,
    active: Option<MirrorTurnId>,
    queued: Option<(MirrorSendParams, i64)>,
    idle_since: Instant,
    cancel_deadline: Option<Instant>,
    pause_pending: bool,
    cancel_grace: Duration,
    disconnected_turn: Duration,
    disconnected_idle: Duration,
    questions: HashMap<String, Vec<String>>,
    finished: bool,
}

pub(super) fn not_running() -> RpcError {
    invalid("not_running")
}

async fn operate<T>(op: impl Future<Output = AdapterResult<T>>) -> Result<T, RpcError> {
    operate_with_timeout(OP_TIMEOUT, op).await
}

async fn operate_with_timeout<T>(timeout: Duration, op: impl Future<Output = AdapterResult<T>>) -> Result<T, RpcError> {
    match tokio::time::timeout(timeout, op).await {
        Ok(Ok(result)) => Ok(result),
        Ok(Err(e)) => Err(anycon_protocol::RpcError::new(
            anycon_protocol::ErrorCode::Internal,
            format!("mirror agent operation failed ({})", error_kind(&e)),
        )),
        Err(_) => Err(internal("mirror agent operation timed out")),
    }
}

pub(super) async fn shutdown_handle(handle: &mut dyn AgentHandle) {
    if let Ok(Ok(())) = tokio::time::timeout(SHUTDOWN_TIMEOUT, handle.shutdown()).await {
        return;
    }
    tracing::warn!("mirror agent did not shut down normally");
}

impl Driver {
    pub(super) fn start(
        c: &crate::daemon::Ctx,
        run_id: String,
        requester: String,
        calls: Arc<Calls>,
        info: Arc<AgentInfo>,
        wire: Events,
        handle: Box<dyn AgentHandle>,
    ) -> (Live, oneshot::Sender<()>) {
        let driver = Self {
            run_id,
            requester,
            calls: calls.clone(),
            store: c.store.clone(),
            agents: c.agents.clone(),
            info,
            warnings: DriverWarnings::default(),
            wire,
            active: None,
            queued: None,
            idle_since: Instant::now(),
            cancel_deadline: None,
            pause_pending: false,
            cancel_grace: c.mirror_limits().cancel_grace,
            disconnected_turn: c.mirror_limits().disconnected_turn,
            disconnected_idle: c.mirror_limits().disconnected_idle,
            questions: HashMap::new(),
            finished: false,
        };
        let (commands, rx) = mpsc::channel(32);
        let (stop, stop_rx) = watch::channel(Stop::Running);
        let (done, finished) = watch::channel(());
        let (ready, ready_rx) = oneshot::channel();
        tokio::spawn(async move {
            driver.run(handle, rx, stop_rx, ready_rx).await;
            drop(done);
        });
        (Live { calls, commands, stop, finished }, ready)
    }

    async fn run(
        mut self,
        mut handle: Box<dyn AgentHandle>,
        mut commands: mpsc::Receiver<Command>,
        mut stop: watch::Receiver<Stop>,
        ready: oneshot::Receiver<()>,
    ) {
        // 包括并发 shutdown 生成的退出通知，也必须排在 spawn 应答之后。
        let _ = ready.await;
        let (_, mut events) = mpsc::channel(1);
        std::mem::swap(handle.events(), &mut events);
        let mut timed_out = false;
        let exit = loop {
            if *stop.borrow() != Stop::Running {
                break (None, None);
            }
            if std::mem::take(&mut self.pause_pending) {
                if let Some(exit) = self.drain_events(&mut events).await {
                    break exit;
                }
                if self.cancel_active() {
                    if let Some(exit) =
                        self.request_cancel(handle.as_mut(), &mut events, &mut commands, &mut stop, None).await
                    {
                        break exit;
                    }
                }
                continue;
            }
            let active = self.active.is_some();
            let grace = self.cancel_deadline;
            let calls = self.calls.clone();
            let idle = (!active).then_some(self.idle_since);
            let offline_limit = if active { self.disconnected_turn } else { self.disconnected_idle };
            tokio::select! {
                biased;
                _ = stop.changed() => break (None, None),
                _ = wait_deadline(grace), if grace.is_some() => {
                    if let Some(exit) = self.drain_events(&mut events).await {
                        break exit;
                    }
                    if self.cancel_deadline.is_some() {
                        timed_out = true;
                        break (None, None);
                    }
                }
                _ = wait_offline(&calls, idle, offline_limit), if grace.is_none() => {
                    if active {
                        self.cancel_active();
                        if let Some(exit) = self.request_cancel(handle.as_mut(), &mut events, &mut commands, &mut stop, None).await {
                            break exit;
                        }
                    } else {
                        break (None, None);
                    }
                }
                event = events.recv() => {
                    if let Some(exit) = self.on_event(event).await {
                        break exit;
                    }
                }
                // 如果调用比驱动先被唤醒，发布前仍先取完 adapter 已经送出的事件。
                _ = self.calls.ready.notified() => {
                    if let Some(exit) = self.publish_call(&mut events, &stop).await { break exit }
                }
                _ = std::future::ready(()), if !active && self.queued.is_some() => {
                    let Some((p, day)) = self.queued.take() else { continue };
                    if !self.send(handle.as_mut(), p, day).await {
                        break (None, Some("Mirror agent could not accept a message"));
                    }
                }
                command = commands.recv() => {
                    let Some(command) = command else { break (None, None) };
                    match self.command(Some(handle.as_mut()), command).await {
                        Ok(Some(reply)) => {
                            if let Some(exit) = self.request_cancel(handle.as_mut(), &mut events, &mut commands, &mut stop, Some(reply)).await {
                                break exit;
                            }
                        }
                        Ok(None) => {}
                        Err(exit) => break exit,
                    }
                }
            }
        };
        *handle.events() = events;
        // 关请求入口后，任何正在等待的工具调用都先撤回，再等待进程收尾。
        commands.close();
        drop(commands);
        self.calls.close(stop.borrow().silent());
        if timed_out {
            self.end_active(TurnDoneReason::Cancelled, None);
            self.cancel_queued();
        }
        if let Some(resume) = handle.resume_handle() {
            self.save_resume(&resume).await;
        }
        shutdown_handle(handle.as_mut()).await;
        // 这里是驱动主动关停后的收尾，只保存续接信息。运行中收到的退出由 on_event 记录。
        let mut latest = None;
        for _ in 0..handle.events().len() {
            if let Ok(AgentEvent::Started { resume } | AgentEvent::ResumeUpdated { resume }) =
                handle.events().try_recv()
            {
                latest = Some(resume);
            }
        }
        if let Some(resume) = latest {
            self.save_resume(&resume).await;
        }
        self.finish(exit.0, exit.1);
        self.calls.retire();
    }

    async fn drain_events(&mut self, events: &mut mpsc::Receiver<AgentEvent>) -> Option<Exit> {
        // 只读进入本分支时已到的事件，持续的输出不能推迟取消期限。
        for _ in 0..events.len() {
            let Ok(event) = events.try_recv() else { break };
            if let Some(exit) = self.on_event(Some(event)).await {
                return Some(exit);
            }
        }
        None
    }

    async fn publish_call(
        &mut self,
        events: &mut mpsc::Receiver<AgentEvent>,
        stop: &watch::Receiver<Stop>,
    ) -> Option<Exit> {
        let exit = self.drain_events(events).await;
        if exit.is_none() && *stop.borrow() == Stop::Running {
            self.calls.publish();
        }
        exit
    }

    async fn request_cancel(
        &mut self,
        handle: &mut dyn AgentHandle,
        events: &mut mpsc::Receiver<AgentEvent>,
        commands: &mut mpsc::Receiver<Command>,
        stop: &mut watch::Receiver<Stop>,
        mut reply: Option<CancelReply>,
    ) -> Option<Exit> {
        // cancel 借用句柄。事件接收端由驱动单独持有，其余不需要句柄的命令仍照常处理。
        let deadline = Instant::now() + self.cancel_grace;
        let mut cancellation = handle.cancel();
        let cancel = std::future::poll_fn(|cx| {
            let result = cancellation.as_mut().poll(cx);
            if let Some(reply) = reply.take() {
                let _ = reply.send(Ok(()));
            }
            result
        });
        tokio::pin!(cancel);
        loop {
            tokio::select! {
                biased;
                _ = stop.changed() => return Some((None, None)),
                result = &mut cancel => {
                    if result.is_err() {
                        tracing::warn!(run_id = %self.run_id, "mirror agent cancel did not complete normally");
                    }
                    break;
                }
                _ = tokio::time::sleep_until(deadline) => break,
                event = events.recv() => {
                    if let Some(exit) = self.on_event(event).await {
                        return Some(exit);
                    }
                }
                _ = self.calls.ready.notified() => {
                    if let Some(exit) = self.publish_call(events, stop).await { return Some(exit) }
                }
                command = commands.recv() => {
                    let Some(command) = command else { return Some((None, None)) };
                    let result = self.command(None, command).await;
                    debug_assert!(matches!(result, Ok(None)));
                }
            }
        }
        None
    }

    async fn command(
        &mut self,
        handle: Option<&mut dyn AgentHandle>,
        command: Command,
    ) -> Result<Option<CancelReply>, Exit> {
        match command {
            Command::Send(p, reply) => match self.accept_send().await {
                Ok(day) => {
                    let _ = reply.send(Ok(()));
                    if let Some(handle) = handle.filter(|_| self.active.is_none()) {
                        if !self.send(handle, p, day).await {
                            return Err((None, Some("Mirror agent could not accept a message")));
                        }
                    } else {
                        self.queued = Some((p, day));
                    }
                }
                Err(error) => {
                    let _ = reply.send(Err(error));
                }
            },
            Command::Cancel(p, reply) => {
                if handle.is_none() {
                    let _ = reply.send(Ok(()));
                    return Ok(None);
                }
                if self.active.as_ref() == Some(&p.turn) {
                    if self.cancel_active() {
                        return Ok(Some(reply));
                    }
                } else if self.queued.as_ref().is_some_and(|(queued, _)| queued.turn == p.turn) {
                    self.cancel_queued();
                }
                let _ = reply.send(Ok(()));
            }
            Command::Pause(reply) => {
                self.cancel_queued();
                if handle.is_none() {
                    self.pause_pending = true;
                } else if self.cancel_active() {
                    return Ok(Some(reply));
                }
                let _ = reply.send(Ok(()));
            }
            Command::Respond(p, reply) => {
                let _ = reply.send(self.respond(handle, p).await);
            }
            Command::Settings(settings, reply) => {
                let _ = reply.send(self.settings(handle, settings).await);
            }
        }
        Ok(None)
    }

    fn cancel_active(&mut self) -> bool {
        if self.active.is_none() || self.cancel_deadline.is_some() {
            return false;
        }
        self.cancel_deadline = Some(Instant::now() + self.cancel_grace);
        true
    }

    async fn accept_send(&self) -> Result<i64, RpcError> {
        if self.queued.is_some() || matches!(self.active, Some(MirrorTurnId::User { .. })) {
            if scope::read(&self.store, &self.requester).await?.paused {
                return Err(invalid("paused"));
            }
            return Err(invalid("busy"));
        }
        scope::accept_turn(&self.store, &self.requester).await
    }

    async fn send(&mut self, handle: &mut dyn AgentHandle, p: MirrorSendParams, day: i64) -> bool {
        self.active = Some(p.turn);
        let message = UserInput {
            message_id: p.message_id,
            content: p.text,
            attachments: Vec::new(),
            attachment_paths: Vec::new(),
            interject: false,
        };
        // 发送超时也可能已经在进程里开轮。句柄失败时收尾，防止把迟到的事件算到下一轮。
        let kind = match tokio::time::timeout(OP_TIMEOUT, handle.send(message)).await {
            Ok(Ok(())) => None,
            Ok(Err(error)) => Some(error_kind(&error)),
            Err(_) => Some("timeout"),
        };
        if let Some(kind) = kind {
            self.warnings.warn(&self.run_id, &self.info.id, Stage::Send, kind, None);
        } else {
            // 使用时间供休眠运行的逐出顺序使用。
            if sqlx::query("UPDATE mirror_runs SET last_used_ms = MAX(last_used_ms, ?) WHERE run_id = ?")
                .bind(now_ms() as i64)
                .bind(&self.run_id)
                .execute(self.store.pool())
                .await
                .is_err()
            {
                tracing::warn!(run_id = %self.run_id, "could not update mirror run usage");
            }
            return true;
        }
        if scope::refund_turn(&self.store, &self.requester, day).await.is_err() {
            tracing::warn!(run_id = %self.run_id, "could not refund mirror turn");
        }
        false
    }

    async fn respond(&mut self, handle: Option<&mut dyn AgentHandle>, p: MirrorRespondParams) -> Result<(), RpcError> {
        let handle = handle.ok_or_else(|| invalid("busy"))?;
        let Some(options) = self.questions.get(&p.request_id) else { return Ok(()) };
        if p.decision.option_id.as_ref().is_some_and(|id| !options.contains(id)) {
            return Err(super::invalid_field("decision.option_id"));
        }
        operate(handle.respond_permission(&p.request_id, permission_decision(&self.requester, p.decision))).await?;
        self.questions.remove(&p.request_id);
        Ok(())
    }

    async fn settings(
        &self,
        handle: Option<&mut dyn AgentHandle>,
        settings: MirrorSettings,
    ) -> Result<MirrorSetSettingsResult, RpcError> {
        let scope = scope::read(&self.store, &self.requester).await?;
        if !scope::model_allowed(&scope, settings.model.as_deref()) {
            return Err(invalid("out_of_scope"));
        }
        // 读 agent 当前的能力：拉起之后审查器可能已经没了（升级、降级、账号变化）。
        // 查不到这个 agent 时按没有审查器处理（失败即关闭），不退回拉起时的快照。
        let reviewer = self.agents.info(&self.info.id).is_some_and(|info| info.capabilities.mirror_reviewer);
        if settings.review && !reviewer {
            return Err(invalid("no_reviewer"));
        }
        // 审查与否是拉起参数，改它只能重启进程；现在这个进程原样保留。这个应答不碰 A 上
        // 的任何东西，所以排在「忙」之前：agent 自己正有一轮在跑时 B 也要得到它。
        if settings.review != self.calls.is_reviewed() {
            return Ok(MirrorSetSettingsResult { restart_required: true });
        }
        // 句柄不在（正在取消、收尾）和有一轮在跑一样是「忙」。
        let handle = handle.ok_or_else(|| invalid("busy"))?;
        if self.active.is_some() || self.queued.is_some() {
            return Err(invalid("busy"));
        }
        let settings = self.agents.apply_defaults(
            &self.info.id,
            &self.info,
            SessionSettings { model: settings.model, thinking: settings.thinking, ..Default::default() },
        );
        let preflight = anycon_adapters::acp::registry_entry(&self.info.id)
            .and_then(|entry| entry.mirror)
            .filter(|_| settings.model.is_some())
            .map_or(Duration::ZERO, anycon_adapters::acp::Mirror::model_preflight_timeout);
        let applied = operate_with_timeout(OP_TIMEOUT + preflight, handle.set_settings(&settings)).await?;
        Ok(MirrorSetSettingsResult { restart_required: applied.restart_required })
    }

    async fn on_event(&mut self, event: Option<AgentEvent>) -> Option<Exit> {
        let Some(event) = event else {
            self.warnings.warn(&self.run_id, &self.info.id, Stage::Exit, "event_channel_closed", None);
            return Some((None, Some("Mirror agent event channel closed")));
        };
        self.warn_exit(&event);
        match self.wire.translate(event) {
            Output::Notice(notice) => {
                match notice.as_ref() {
                    MirrorEvent::Permission { request_id, options, .. } => {
                        self.questions.insert(request_id.clone(), options.iter().map(|o| o.id.clone()).collect());
                    }
                    MirrorEvent::PermissionWithdrawn { request_id } => {
                        self.questions.remove(request_id);
                    }
                    _ => {}
                }
                self.calls.event(*notice);
            }
            Output::Resume(resume) => self.save_resume(&resume).await,
            Output::Start if self.active.is_none() => match self.next_marker().await {
                Ok(marker) => {
                    self.active = Some(MirrorTurnId::Source { marker });
                    self.calls.event(MirrorEvent::TurnStarted { marker });
                }
                Err(_) => return Some((None, Some("Could not record the mirror turn"))),
            },
            Output::Done(reason, usage) => self.end_active(reason, usage),
            Output::Exit { code, error } => return Some((code, error)),
            Output::Start | Output::Ignore => {}
        }
        None
    }

    fn warn_exit(&mut self, event: &AgentEvent) {
        match event {
            AgentEvent::Exited { code, error: Some(_) } => {
                // 退出详情有时拼入 stderr；只记错误的存在和独立的退出码。
                self.warnings.warn(&self.run_id, &self.info.id, Stage::Exit, "exited", *code);
            }
            AgentEvent::Disconnected { .. } => {
                self.warnings.warn(&self.run_id, &self.info.id, Stage::Exit, "disconnected", None);
            }
            _ => {}
        }
    }

    async fn next_marker(&self) -> Result<u64, RpcError> {
        // 最近使用时间也是自发轮次的持久高水位，重启或时钟回拨也不会重用标记。
        let marker: i64 = sqlx::query_scalar(
            "UPDATE mirror_runs SET last_used_ms = MAX(last_used_ms + 1, ?) WHERE run_id = ? RETURNING last_used_ms",
        )
        .bind(now_ms() as i64)
        .bind(&self.run_id)
        .fetch_one(self.store.pool())
        .await
        .map_err(storage_error)?;
        Ok(marker as u64)
    }

    async fn save_resume(&self, resume: &ResumeHandle) {
        let result = async {
            let serialized = serde_json::to_string(resume).map_err(storage_error)?;
            sqlx::query("UPDATE mirror_runs SET resume = ? WHERE run_id = ?")
                .bind(serialized)
                .bind(&self.run_id)
                .execute(self.store.pool())
                .await
                .map_err(storage_error)?;
            Ok::<_, RpcError>(())
        }
        .await;
        if result.is_err() {
            tracing::warn!(run_id = %self.run_id, "could not store mirror resume handle");
        }
    }

    fn end_active(&mut self, reason: TurnDoneReason, usage: Option<Usage>) {
        self.questions.clear();
        if let Some(turn) = self.active.take() {
            self.calls.end_turn();
            self.cancel_deadline = None;
            self.idle_since = Instant::now();
            self.calls.event(MirrorEvent::TurnDone { turn, reason, usage });
        }
    }

    fn cancel_queued(&mut self) {
        if let Some((p, _)) = self.queued.take() {
            self.calls.event(MirrorEvent::TurnDone { turn: p.turn, reason: TurnDoneReason::Cancelled, usage: None });
        }
    }

    fn finish(&mut self, code: Option<i32>, error: Option<&str>) {
        self.end_active(TurnDoneReason::Error, None);
        if let Some((p, _)) = self.queued.take() {
            self.calls.event(MirrorEvent::TurnDone { turn: p.turn, reason: TurnDoneReason::Error, usage: None });
        }
        self.calls.event(MirrorEvent::Exited { code, error: error.map(str::to_owned) });
        self.finished = true;
    }
}

impl Drop for Driver {
    fn drop(&mut self) {
        if !self.finished {
            self.calls.close(false);
            self.finish(None, Some("Mirror run ended unexpectedly"));
            self.calls.retire();
        }
    }
}

async fn wait_deadline(deadline: Option<Instant>) {
    if let Some(deadline) = deadline.filter(|deadline| *deadline > Instant::now()) {
        tokio::time::sleep_until(deadline).await;
    }
}

async fn wait_offline(calls: &Calls, idle_since: Option<Instant>, limit: Duration) {
    loop {
        let connection = calls.connection();
        let wait = async {
            match connection {
                Ok(client) => client.disconnected().await,
                Err(at) => tokio::time::sleep_until(idle_since.map_or(at, |idle| idle.max(at)) + limit).await,
            }
        };
        tokio::select! {
            biased;
            _ = calls.binding_changed.notified() => {}
            _ = wait => {
                if calls.claim_offline_timeout(idle_since, limit) {
                    return;
                }
            }
        }
    }
}

/// 线上的答复 → 交给 adapter 的答复。目标节点自动答复的（`automatic`）不算人的答复，没有答复设备：adapter 据此把它带的
/// 原因当作 anycon 写的文字，交给 agent 之后报告回去（docs/spec/daemon.md § 31）。
fn permission_decision(requester: &str, decision: anycon_protocol::MirrorDecision) -> PermissionDecision {
    PermissionDecision {
        by_device: (!decision.automatic).then(|| requester.to_string()),
        option_id: decision.option_id,
        message: decision.message,
        answers: decision.answers,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clients::{testing::ChanSink, Caller, Clients};
    use crate::testutil::{TestClient, TestDaemon};
    use anycon_agent_api::SettingsApply;
    use anycon_protocol::{methods, Event, MirrorEventNotice};

    #[test]
    fn an_automatic_answer_from_the_target_has_no_answering_device() {
        let wire = |automatic| anycon_protocol::MirrorDecision {
            option_id: Some("deny".into()),
            message: Some("timeout".into()),
            answers: None,
            automatic,
        };
        let by_person = permission_decision("device-b", wire(false));
        assert_eq!(by_person.by_device.as_deref(), Some("device-b"));
        let automatic = permission_decision("device-b", wire(true));
        assert_eq!(automatic.by_device, None);
        for decision in [by_person, automatic] {
            assert_eq!((decision.option_id.as_deref(), decision.message.as_deref()), (Some("deny"), Some("timeout")));
        }
    }

    struct Handle {
        events: mpsc::Receiver<AgentEvent>,
        inputs: mpsc::UnboundedSender<UserInput>,
        cancel_done: Option<(mpsc::Sender<AgentEvent>, Option<oneshot::Receiver<()>>)>,
        next_cancel: Option<oneshot::Sender<()>>,
    }

    #[async_trait::async_trait]
    impl AgentHandle for Handle {
        fn events(&mut self) -> &mut mpsc::Receiver<AgentEvent> {
            &mut self.events
        }

        async fn send(&mut self, input: UserInput) -> AdapterResult<()> {
            self.inputs.send(input).unwrap();
            Ok(())
        }

        async fn respond_permission(&mut self, _: &str, _: PermissionDecision) -> AdapterResult<()> {
            Ok(())
        }

        async fn set_settings(&mut self, _: &SessionSettings) -> AdapterResult<SettingsApply> {
            Ok(SettingsApply { applied_now: true, restart_required: false })
        }

        async fn cancel(&mut self) -> AdapterResult<()> {
            if let Some((events, release)) = self.cancel_done.take() {
                events
                    .try_send(AgentEvent::Event(Event::TurnDone {
                        turn_id: 99,
                        reason: TurnDoneReason::Cancelled,
                        usage: None,
                    }))
                    .unwrap();
                match release {
                    Some(release) => release.await.unwrap(),
                    None => std::future::pending::<()>().await,
                }
            } else if let Some(next) = self.next_cancel.take() {
                let _ = next.send(());
            }
            Ok(())
        }

        async fn shutdown(&mut self) -> AdapterResult<()> {
            Ok(())
        }

        fn resume_handle(&self) -> Option<ResumeHandle> {
            None
        }

        fn is_busy(&self) -> bool {
            false
        }
    }

    async fn event(b: &mut TestClient) -> MirrorEvent {
        let note = b
            .wait_notification(Duration::from_secs(5), |n| n.method == methods::MIRROR_EVENT)
            .await
            .expect("mirror event");
        serde_json::from_value::<MirrorEventNotice>(note.params).unwrap().event
    }

    fn turn(sequence: u64) -> MirrorTurnId {
        MirrorTurnId::User { generation: uuid::Uuid::nil().to_string(), sequence }
    }

    async fn submit(live: &Live, id: &str, sequence: u64) -> Result<(), RpcError> {
        let (reply, wait) = oneshot::channel();
        live.commands
            .send(Command::Send(
                MirrorSendParams {
                    run_id: id.into(),
                    turn: turn(sequence),
                    message_id: sequence.to_string(),
                    text: "message".into(),
                },
                reply,
            ))
            .await
            .unwrap();
        wait.await.unwrap()
    }

    fn completed() -> AgentEvent {
        AgentEvent::Event(Event::TurnDone { turn_id: 99, reason: TurnDoneReason::Completed, usage: None })
    }

    #[tokio::test(start_paused = true)]
    async fn mirror_reattaching_clears_the_previous_disconnect_deadline() {
        let clients = Clients::new();
        let (tx, _rx) = mpsc::unbounded_channel();
        let old = clients.register(Caller::local_cli(), Box::new(ChanSink(tx.clone())));
        let calls = Calls::new(uuid::Uuid::new_v4().to_string(), old.clone(), 1024);
        let limit = Duration::from_secs(2);
        let wait = wait_offline(&calls, None, limit);
        tokio::pin!(wait);

        clients.unregister(old.conn_id);
        assert!(futures::poll!(&mut wait).is_pending());
        tokio::time::advance(limit / 2).await;
        let new = clients.register(Caller::local_cli(), Box::new(ChanSink(tx)));
        assert!(calls.attach(&new, 0));
        tokio::time::advance(limit / 2).await;
        assert!(futures::poll!(&mut wait).is_pending());

        clients.unregister(new.conn_id);
        assert!(futures::poll!(&mut wait).is_pending());
        tokio::time::advance(limit).await;
        assert!(futures::poll!(&mut wait).is_ready());
    }

    #[tokio::test]
    async fn mirror_source_turn_queues_one_user_turn_and_exit_finishes_both() {
        let td = TestDaemon::start().await;
        let id = uuid::Uuid::new_v4().to_string();
        let mut b = td.mirror_device_client("b", "B").await;
        let previous = now_ms() + 60_000;
        sqlx::query("INSERT INTO mirror_runs VALUES (?, 'b', 'fake', NULL, ?, ?)")
            .bind(&id)
            .bind(previous as i64)
            .bind(previous as i64)
            .execute(td.ctx.store.pool())
            .await
            .unwrap();

        td.ctx.clients.mirror_owners().insert(id.clone(), "b".into());
        let client = b.handle.clone();
        let start = || {
            let (events, rx) = mpsc::channel(16);
            let (inputs, received) = mpsc::unbounded_channel();
            let calls = Calls::new(id.clone(), client.clone(), td.ctx.mirror_limits().outbox_bytes);
            let (live, ready) = Driver::start(
                &td.ctx,
                id.clone(),
                "b".into(),
                calls,
                td.ctx.agents.info("fake").unwrap(),
                Events::default(),
                Box::new(Handle { events: rx, inputs, cancel_done: None, next_cancel: None }),
            );
            let _ = ready.send(());
            (live, events, received)
        };
        let (live, events, mut inputs) = start();
        events.send(AgentEvent::TurnStarted).await.unwrap();
        let MirrorEvent::TurnStarted { marker } = event(&mut b).await else { panic!("source turn must start") };
        assert!(marker > previous);
        submit(&live, &id, 1).await.unwrap();
        let err = submit(&live, &id, 2).await.unwrap_err();
        assert_eq!(err.data.unwrap().reason.as_deref(), Some("busy"));
        assert!(inputs.try_recv().is_err());
        events.send(completed()).await.unwrap();
        assert!(matches!(event(&mut b).await, MirrorEvent::TurnDone {
            turn: MirrorTurnId::Source { marker: m }, reason: TurnDoneReason::Completed, ..
        } if m == marker));
        let input = tokio::time::timeout(Duration::from_secs(5), inputs.recv()).await.unwrap().unwrap();
        assert_eq!(input.message_id, "1");
        events.send(completed()).await.unwrap();
        assert!(matches!(event(&mut b).await, MirrorEvent::TurnDone {
            turn: t, reason: TurnDoneReason::Completed, ..
        } if t == turn(1)));
        live.stop(Stop::Shutdown).await;
        assert!(matches!(event(&mut b).await, MirrorEvent::Exited { .. }));

        let (live, events, mut inputs) = start();
        events.send(AgentEvent::TurnStarted).await.unwrap();
        let MirrorEvent::TurnStarted { marker: next } = event(&mut b).await else { panic!("source turn must start") };
        assert_eq!(next, marker + 1);
        submit(&live, &id, 3).await.unwrap();
        events.send(AgentEvent::Exited { code: Some(2), error: Some("private error".into()) }).await.unwrap();
        for turn in [MirrorTurnId::Source { marker: next }, turn(3)] {
            assert!(matches!(event(&mut b).await, MirrorEvent::TurnDone {
                turn: t, reason: TurnDoneReason::Error, ..
            } if t == turn));
        }
        assert!(matches!(event(&mut b).await, MirrorEvent::Exited { code: Some(2), error: Some(error) }
            if error == "Mirror agent exited with an error"));
        let _ = live.finished.clone().changed().await;
        assert!(inputs.try_recv().is_err());
        td.shutdown().await;
    }

    #[tokio::test]
    async fn mirror_turn_finishes_before_cancel_returns_and_next_send_waits_for_cancel() {
        let td = TestDaemon::start().await;
        let id = uuid::Uuid::new_v4().to_string();
        let mut b = td.mirror_device_client("b", "B").await;
        td.ctx.clients.mirror_owners().insert(id.clone(), "b".into());
        let (events, rx) = mpsc::channel(16);
        let (inputs, mut received) = mpsc::unbounded_channel();
        let (release, cancellation) = oneshot::channel();
        let (live, ready) = Driver::start(
            &td.ctx,
            id.clone(),
            "b".into(),
            Calls::new(id.clone(), b.handle.clone(), td.ctx.mirror_limits().outbox_bytes),
            td.ctx.agents.info("fake").unwrap(),
            Events::default(),
            Box::new(Handle {
                events: rx,
                inputs,
                cancel_done: Some((events.clone(), Some(cancellation))),
                next_cancel: None,
            }),
        );
        ready.send(()).unwrap();
        submit(&live, &id, 1).await.unwrap();
        assert_eq!(received.recv().await.unwrap().message_id, "1");
        let (reply, wait) = oneshot::channel();
        live.commands
            .send(Command::Cancel(MirrorCancelParams { run_id: id.clone(), turn: turn(1) }, reply))
            .await
            .unwrap();
        wait.await.unwrap().unwrap();
        assert!(matches!(event(&mut b).await, MirrorEvent::TurnDone { turn: t, .. } if t == turn(1)));
        submit(&live, &id, 2).await.unwrap();
        assert!(received.try_recv().is_err());
        release.send(()).expect("cancellation is still pending");
        assert_eq!(received.recv().await.unwrap().message_id, "2");
        events.send(completed()).await.unwrap();
        assert!(matches!(event(&mut b).await, MirrorEvent::TurnDone { turn: t, .. } if t == turn(2)));
        live.stop(Stop::Shutdown).await;
        assert!(matches!(event(&mut b).await, MirrorEvent::Exited { .. }));
        td.shutdown().await;
    }

    #[tokio::test]
    async fn mirror_pause_cancels_the_new_source_turn_after_the_previous_cancel_returns() {
        let td = TestDaemon::start().await;
        let id = uuid::Uuid::new_v4().to_string();
        let mut b = td.mirror_device_client("b", "B").await;
        let created = now_ms() as i64;
        sqlx::query("INSERT INTO mirror_runs VALUES (?, 'b', 'fake', NULL, ?, ?)")
            .bind(&id)
            .bind(created)
            .bind(created)
            .execute(td.ctx.store.pool())
            .await
            .unwrap();
        td.ctx.clients.mirror_owners().insert(id.clone(), "b".into());
        let (events, rx) = mpsc::channel(16);
        let (inputs, mut received) = mpsc::unbounded_channel();
        let (release, cancellation) = oneshot::channel();
        let (next_cancel, mut cancelled) = oneshot::channel();
        let (live, ready) = Driver::start(
            &td.ctx,
            id.clone(),
            "b".into(),
            Calls::new(id.clone(), b.handle.clone(), td.ctx.mirror_limits().outbox_bytes),
            td.ctx.agents.info("fake").unwrap(),
            Events::default(),
            Box::new(Handle {
                events: rx,
                inputs,
                cancel_done: Some((events.clone(), Some(cancellation))),
                next_cancel: Some(next_cancel),
            }),
        );
        ready.send(()).unwrap();
        submit(&live, &id, 1).await.unwrap();
        assert_eq!(received.recv().await.unwrap().message_id, "1");
        let (reply, wait) = oneshot::channel();
        live.commands
            .send(Command::Cancel(MirrorCancelParams { run_id: id.clone(), turn: turn(1) }, reply))
            .await
            .unwrap();
        wait.await.unwrap().unwrap();
        assert!(matches!(event(&mut b).await, MirrorEvent::TurnDone { turn: t, .. } if t == turn(1)));
        events.send(AgentEvent::TurnStarted).await.unwrap();
        let MirrorEvent::TurnStarted { marker } = event(&mut b).await else { panic!("source turn did not start") };
        submit(&live, &id, 2).await.unwrap();
        let (reply, wait) = oneshot::channel();
        live.commands.send(Command::Pause(reply)).await.unwrap();
        wait.await.unwrap().unwrap();
        assert!(
            matches!(event(&mut b).await, MirrorEvent::TurnDone { turn: t, reason: TurnDoneReason::Cancelled, .. } if t == turn(2))
        );
        assert!(cancelled.try_recv().is_err());
        release.send(()).unwrap();
        tokio::time::timeout(Duration::from_secs(5), cancelled).await.expect("source turn got another cancel").unwrap();
        events.send(completed()).await.unwrap();
        assert!(
            matches!(event(&mut b).await, MirrorEvent::TurnDone { turn: MirrorTurnId::Source { marker: m }, .. } if m == marker)
        );
        assert!(received.try_recv().is_err());
        live.stop(Stop::Shutdown).await;
        td.shutdown().await;
    }

    #[tokio::test]
    async fn mirror_turn_done_already_queued_at_cancel_deadline_keeps_the_run_alive() {
        let td = TestDaemon::start().await;
        td.set_mirror_limits(crate::testutil::MirrorLimits { cancel_grace: Duration::ZERO, ..Default::default() });
        let id = uuid::Uuid::new_v4().to_string();
        let mut b = td.mirror_device_client("b", "B").await;
        td.ctx.clients.mirror_owners().insert(id.clone(), "b".into());
        let (events, rx) = mpsc::channel(16);
        let (inputs, mut received) = mpsc::unbounded_channel();
        let (live, ready) = Driver::start(
            &td.ctx,
            id.clone(),
            "b".into(),
            Calls::new(id.clone(), b.handle.clone(), td.ctx.mirror_limits().outbox_bytes),
            td.ctx.agents.info("fake").unwrap(),
            Events::default(),
            Box::new(Handle { events: rx, inputs, cancel_done: Some((events.clone(), None)), next_cancel: None }),
        );
        ready.send(()).unwrap();
        submit(&live, &id, 1).await.unwrap();
        assert_eq!(received.recv().await.unwrap().message_id, "1");
        let (reply, wait) = oneshot::channel();
        live.commands
            .send(Command::Cancel(MirrorCancelParams { run_id: id.clone(), turn: turn(1) }, reply))
            .await
            .unwrap();
        wait.await.unwrap().unwrap();
        assert!(matches!(event(&mut b).await, MirrorEvent::TurnDone {
            turn: t, reason: TurnDoneReason::Cancelled, ..
        } if t == turn(1)));
        submit(&live, &id, 2).await.unwrap();
        assert_eq!(received.recv().await.unwrap().message_id, "2");
        events.send(completed()).await.unwrap();
        assert!(matches!(event(&mut b).await, MirrorEvent::TurnDone {
            turn: t, reason: TurnDoneReason::Completed, ..
        } if t == turn(2)));
        live.stop(Stop::Shutdown).await;
        assert!(matches!(event(&mut b).await, MirrorEvent::Exited { .. }));
        td.shutdown().await;
    }
}
