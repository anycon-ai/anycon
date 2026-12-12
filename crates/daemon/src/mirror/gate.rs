//! 镜像会话在项目所在节点预览和审批工作区调用。每一轮按源节点的调用 id 去重，
//! 工具结果、权限卡片和审计按调用内的先后顺序交给句柄。

use std::collections::{HashMap, HashSet, VecDeque};
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};

use anycon_agent_api::{AgentEvent, PermissionDecision};
use futures::{future::BoxFuture, stream::FuturesUnordered, FutureExt, StreamExt};
use tokio::sync::{mpsc, oneshot};
use uuid::Uuid;

use crate::wstools::{
    self,
    policy::{self, Decision, Mode, SessionRules},
    Preview, ToolOutput, Workspace,
};
use serde_json::Value;

use super::{ids::WORKSPACE_EVENT_PREFIX, AllowedBy, AuditRecord, CallResult, GateOutput, Reviewer, Target, ToolCall};

enum Command {
    Submit(ToolCall),
    Respond(String, PermissionDecision),
    SetMode(Mode),
    SetRunReview(bool),
    SetNoPush(bool),
    EndTurn(oneshot::Sender<usize>),
}

/// 同一个句柄的所有克隆共用会话规则、未完成的调用和本轮的结果。
#[derive(Clone)]
pub struct ToolGate {
    pub(super) target: Option<Target>,
    commands: mpsc::UnboundedSender<Command>,
    // 已撤回或已答复的本地请求也在这里，迟到的答复仍归本门处理。
    issued: Arc<Mutex<HashSet<String>>>,
}

impl ToolGate {
    /// 创建会话工具门及其有序输出通道。必须在 Tokio 运行时中调用。
    pub fn new(workspace: Workspace, mode: Mode) -> (Self, mpsc::Receiver<GateOutput>) {
        Self::with_rules(workspace, mode, Arc::default(), None, None)
    }

    /// 同一会话的续接句柄沿用本节点记住的放行规则。
    pub(super) fn with_rules(
        workspace: Workspace,
        mode: Mode,
        rules: Arc<Mutex<SessionRules>>,
        target: Option<Target>,
        reviewer: Option<Reviewer>,
    ) -> (Self, mpsc::Receiver<GateOutput>) {
        let (commands, rx) = mpsc::unbounded_channel();
        let (tx, output) = mpsc::channel(64);
        let issued = Arc::default();
        let state = State::new(workspace, mode, Arc::clone(&issued), rules, target.clone(), reviewer);
        tokio::spawn(state.run(rx, tx));
        (Self { target, commands, issued }, output)
    }

    /// 提交调用后立即返回，事件和结果从输出通道取得。
    pub fn submit(&self, call: ToolCall) {
        let _ = self.commands.send(Command::Submit(call));
    }

    pub(super) fn owns_permission(&self, id: &str) -> bool {
        self.issued.lock().unwrap().contains(id)
    }

    /// 答复权限请求。属于本门的请求（包括迟到的答复）返回真。
    pub fn respond(&self, request_id: &str, decision: PermissionDecision) -> bool {
        if !self.owns_permission(request_id) {
            return false;
        }
        let _ = self.commands.send(Command::Respond(request_id.into(), decision));
        true
    }

    /// 更改之后提交的调用使用的权限模式。
    pub fn set_mode(&self, mode: Mode) {
        let _ = self.commands.send(Command::SetMode(mode));
    }

    /// B 自己记着的：正在跑的这个运行是不是按审查拉起的（拉起时的 `review`，或 A 不重启就接受了的新值）。
    /// 不是的话，A 报什么 `reviewed` 都不算数。新建的门缺省为假。
    pub(super) fn set_run_review(&self, review: bool) {
        let _ = self.commands.send(Command::SetRunReview(review));
    }

    /// 会话的 `no_push` 选项（§ 29.15）。更改之后到达预览的命令工具调用按新值判断；纯 B 端的开关，不传给源节点。
    pub(super) fn set_no_push(&self, on: bool) {
        let _ = self.commands.send(Command::SetNoPush(on));
    }

    /// 取消本轮调用，等已开始的写入做完、收尾输出全部入通道后返回。
    /// 调用方必须在另一任务同时读取输出通道，同一任务等待会在通道满时死锁。
    /// 已开始的写入必须做完；文件系统卡住时会一直等待。
    pub async fn cancel_all(&self) {
        self.end_turn().await;
    }

    /// 结束本轮并清空重发表。收尾输出入通道后返回，真表示收尾时仍有未完成的调用。
    /// 调用方必须在另一任务同时读取输出通道，同一任务等待会在通道满时死锁。
    /// 已开始的写入必须做完；文件系统卡住时会一直等待。
    pub async fn end_turn(&self) -> bool {
        self.end_turn_count().await != 0
    }

    pub(super) async fn end_turn_count(&self) -> usize {
        let (done, received) = oneshot::channel();
        let _ = self.commands.send(Command::EndTurn(done));
        received.await.unwrap_or_default()
    }
}

enum Phase {
    Previewing,
    Waiting { request_id: String, preview: Box<Preview> },
    Executing,
}

struct GateCall {
    request: ToolCall,
    event_id: String,
}

type PreviewTask = BoxFuture<'static, (Arc<GateCall>, Mode, Result<Preview, String>)>;

struct Execution {
    call: Arc<GateCall>,
    by: AllowedBy,
    started: Arc<AtomicBool>,
    task: BoxFuture<'static, Result<ToolOutput, String>>,
}

impl Future for Execution {
    type Output = (Arc<GateCall>, ToolOutput, Option<AllowedBy>);

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let output = std::task::ready!(self.task.as_mut().poll(cx));
        let by = (output.is_ok() && self.started.load(Ordering::Relaxed)).then(|| self.by.clone());
        Poll::Ready((self.call.clone(), output.unwrap_or_else(ToolOutput::error), by))
    }
}

const RESULT_BYTES_LIMIT: usize = 32 * 1024 * 1024;

#[derive(Default)]
struct ResultCache {
    // 空值是已逐出的调用标识，本轮仍须去重。
    entries: HashMap<String, Option<CallResult>>,
    order: VecDeque<String>,
    bytes: usize,
}

impl ResultCache {
    fn remember(&mut self, result: &CallResult) {
        self.bytes += result.content_bytes();
        self.order.push_back(result.call_id.clone());
        self.entries.insert(result.call_id.clone(), Some(result.clone()));
        while self.bytes > RESULT_BYTES_LIMIT {
            let oldest = self.order.pop_front().unwrap();
            let result = self.entries.get_mut(&oldest).unwrap().take().unwrap();
            self.bytes -= result.content_bytes();
        }
    }

    fn replay(&self, id: &str) -> Option<CallResult> {
        self.entries.get(id).map(|entry| {
            entry.clone().unwrap_or_else(|| CallResult {
                call_id: id.into(),
                content: ToolOutput::error("The result for this call is no longer available.").content,
                is_error: true,
            })
        })
    }
}

enum Delivery {
    Output(GateOutput),
    EndTurn(oneshot::Sender<usize>, usize),
}

pub(super) const TARGET_OFF: &str = "Mirror target is disabled.";

/// 命中「不 push、不开 PR」时给模型的错误文本。
pub(super) const NO_PUSH_REFUSED: &str =
    "Pushing and opening or merging pull requests are turned off for this session.";

const REVIEW_LAPSED: &str = "The command was not run because the reviewer's approval no longer applies.";

struct State {
    target: Option<Target>,
    reviewer: Option<Reviewer>,
    workspace: Workspace,
    mode: Mode,
    /// 正在跑的运行是按审查拉起的（B 自己的记录，不来自 A）。
    run_reviewed: bool,
    /// 会话打开了 `no_push`：命中的命令不问人、不执行（§ 29.15）。
    no_push: bool,
    /// `mode == Auto && run_reviewed` 的副本，给已经排队的执行在开始时复核用。
    auto_live: Arc<AtomicBool>,
    issued: Arc<Mutex<HashSet<String>>>,
    rules: Arc<Mutex<SessionRules>>,
    active: HashMap<String, (Arc<GateCall>, Phase)>,
    results: ResultCache,
    previews: FuturesUnordered<PreviewTask>,
    executions: FuturesUnordered<Execution>,
    outgoing: VecDeque<Delivery>,
}

impl State {
    fn new(
        workspace: Workspace,
        mode: Mode,
        issued: Arc<Mutex<HashSet<String>>>,
        rules: Arc<Mutex<SessionRules>>,
        target: Option<Target>,
        reviewer: Option<Reviewer>,
    ) -> Self {
        Self {
            target,
            reviewer,
            workspace,
            mode,
            run_reviewed: false,
            no_push: false,
            auto_live: Arc::new(AtomicBool::new(false)),
            issued,
            rules,
            active: HashMap::new(),
            results: ResultCache::default(),
            previews: FuturesUnordered::new(),
            executions: FuturesUnordered::new(),
            outgoing: VecDeque::new(),
        }
    }

    async fn run(mut self, mut commands: mpsc::UnboundedReceiver<Command>, tx: mpsc::Sender<GateOutput>) {
        // 输出端暂时读不动时仍能取消进程、撤回请求；同一轮的状态只在这里修改。
        loop {
            while matches!(self.outgoing.front(), Some(Delivery::EndTurn(..))) {
                let Some(Delivery::EndTurn(done, pending)) = self.outgoing.pop_front() else { unreachable!() };
                let _ = done.send(pending);
            }
            tokio::select! {
                biased;
                _ = tx.closed() => break,
                command = commands.recv() => match command {
                    Some(Command::Submit(call)) => self.submit(call),
                    Some(Command::Respond(id, decision)) => self.respond(&id, decision),
                    Some(Command::SetMode(mode)) => {
                        self.mode = mode;
                        self.sync_auto_live();
                    }
                    Some(Command::SetRunReview(review)) => {
                        self.run_reviewed = review;
                        self.sync_auto_live();
                    }
                    Some(Command::SetNoPush(on)) => self.no_push = on,
                    Some(Command::EndTurn(done)) => {
                        let pending = self.end_turn().await;
                        self.outgoing.push_back(Delivery::EndTurn(done, pending));
                    }
                    None => break,
                },
                Some((call, mode, preview)) = self.previews.next(), if !self.previews.is_empty() => {
                    self.previewed(call, mode, preview);
                },
                Some((call, output, by)) = self.executions.next(), if !self.executions.is_empty() => {
                    self.finish_execution(&call, output, by);
                },
                permit = tx.reserve(), if !self.outgoing.is_empty() => {
                    let Ok(permit) = permit else { break };
                    let Some(Delivery::Output(output)) = self.outgoing.pop_front() else { unreachable!() };
                    permit.send(output);
                },
            }
        }
        self.end_turn().await;
        // 最后一个句柄已释放或接收端已关闭。能交付的继续交付，不等待无人消费的通道。
        for item in self.outgoing {
            match item {
                Delivery::Output(out) => {
                    if tx.try_send(out).is_err() {
                        break;
                    }
                }
                Delivery::EndTurn(done, pending) => {
                    let _ = done.send(pending);
                }
            }
        }
    }

    fn emit(&mut self, output: GateOutput) {
        self.outgoing.push_back(Delivery::Output(output));
    }

    fn sync_auto_live(&self) {
        self.auto_live.store(self.mode == Mode::Auto && self.run_reviewed, Ordering::Release);
    }

    fn target_off(&self) -> bool {
        self.target.as_ref().is_some_and(|target| !target.enabled())
    }

    fn submit(&mut self, call: ToolCall) {
        if self.target_off() {
            self.emit(GateOutput::Result(CallResult {
                call_id: call.call_id,
                is_error: true,
                content: ToolOutput::error(TARGET_OFF).content,
            }));
            return;
        }
        if let Some(result) = self.results.replay(&call.call_id) {
            self.emit(GateOutput::Result(result));
            return;
        }
        if self.active.contains_key(&call.call_id) {
            return;
        }
        let call = GateCall { request: call, event_id: format!("{WORKSPACE_EVENT_PREFIX}{}", Uuid::new_v4()) };
        if wstools::category(&call.request.tool).is_none() {
            self.emit(call.request.event(&call.event_id, None));
            self.finish(&call, ToolOutput::error(format!("Unknown tool: {}", call.request.tool)), None);
            return;
        }
        let call = Arc::new(call);
        self.active.insert(call.request.call_id.clone(), (call.clone(), Phase::Previewing));
        let workspace = self.workspace.clone();
        let mode = self.mode;
        self.previews.push(
            async move {
                let preview = workspace.preview(&call.request.tool, &call.request.input).await;
                (call, mode, preview)
            }
            .boxed(),
        );
    }

    fn previewed(&mut self, call: Arc<GateCall>, mode: Mode, preview: Result<Preview, String>) {
        self.emit(call.request.event(&call.event_id, preview.as_ref().ok().map(|p| p.detail.clone())));
        if self.target_off() {
            self.active.remove(&call.request.call_id);
            self.finish(&call, ToolOutput::error(TARGET_OFF), None);
            return;
        }
        let preview = match preview {
            Ok(p) => p,
            Err(msg) => {
                self.active.remove(&call.request.call_id);
                self.finish(&call, ToolOutput::error(msg), None);
                return;
            }
        };
        // 在放行判断之前：任何模式、会话规则和审查器都绕不过去；审计不含命令
        if self.no_push && call.request.tool == "Shell" && self.pushes(&call.request.input) {
            self.active.remove(&call.request.call_id);
            let audit =
                AuditRecord { action: "mirror.tool_blocked", rule: Some("no_push"), ..call.request.audit(None) };
            self.finish(&call, ToolOutput::error(NO_PUSH_REFUSED), Some(audit));
            return;
        }
        let reviewed = self.counts_as_reviewed(mode, &call.request);
        let decision = policy::decide(mode, &call.request.tool, &self.rules.lock().unwrap(), reviewed);
        match decision {
            Some(Decision::Run) => {
                // 只有去掉会话规则后会问的调用，才由这条规则放行。
                let by = if self.rules.lock().unwrap().allows(&call.request.tool)
                    && policy::decide(mode, &call.request.tool, &SessionRules::default(), reviewed)
                        == Some(Decision::Ask)
                {
                    AllowedBy::SessionRule
                } else if reviewed && policy::reviews(mode, &call.request.tool) {
                    AllowedBy::Reviewer
                } else {
                    AllowedBy::Mode
                };
                self.execute(call, by, None);
            }
            Some(Decision::Ask) => {
                let id = Uuid::new_v4().to_string();
                self.issued.lock().unwrap().insert(id.clone());
                let permission = call.request.permission(&preview, &self.workspace, id.clone());
                self.active.get_mut(&call.request.call_id).unwrap().1 =
                    Phase::Waiting { request_id: id, preview: Box::new(preview) };
                self.emit(GateOutput::from(AgentEvent::Permission(permission)));
            }
            None => unreachable!("only workspace tools have a preview"),
        }
    }

    fn pushes(&self, input: &Value) -> bool {
        input.get("command").and_then(Value::as_str).is_some_and(wstools::nopush::blocks)
    }

    /// 这次调用此刻算不算「审查器放行过」：会话的模式是 `auto`，B 记着这个运行是按审查拉起的，
    /// 连接的信任开关和 agent 的 `reviewer` 此刻都开着，源也报了这次调用 `reviewed`。
    /// 判断在放行时做，不是调用到达时：一轮当中关掉信任，之后的命令都问。
    fn counts_as_reviewed(&self, mode: Mode, call: &ToolCall) -> bool {
        mode == Mode::Auto
            && self.mode == Mode::Auto
            && self.run_reviewed
            && call.reviewed
            && policy::reviews(mode, &call.tool)
            && self.reviewer.as_ref().is_some_and(Reviewer::live)
    }

    fn respond(&mut self, id: &str, decision: PermissionDecision) {
        let Some((call, phase)) = self
            .active
            .values_mut()
            .find(|(_, phase)| matches!(phase, Phase::Waiting { request_id, .. } if request_id == id))
        else {
            return;
        };
        let Phase::Waiting { preview, .. } = std::mem::replace(phase, Phase::Executing) else { unreachable!() };
        let call = call.clone();
        if self.target_off() {
            self.active.remove(&call.request.call_id);
            self.emit(GateOutput::from(AgentEvent::PermissionWithdrawn { request_id: id.into() }));
            self.finish(&call, ToolOutput::error(TARGET_OFF), None);
            return;
        }
        match (decision.by_device, decision.option_id.as_deref()) {
            (Some(device), Some("allow" | "allow_session")) => {
                if decision.option_id.as_deref() == Some("allow_session") {
                    self.rules.lock().unwrap().allow_tool(&call.request.tool);
                }
                self.execute(call, AllowedBy::User(device), Some(preview));
            }
            (device, _) => {
                self.active.remove(&call.request.call_id);
                let msg = decision
                    .message
                    .map_or_else(|| "Permission denied.".into(), |why| format!("Permission denied: {why}"));
                let audit = device.map(|id| AuditRecord { denied_by: Some(id), ..call.request.audit(None) });
                self.finish(&call, ToolOutput::error(msg), audit);
            }
        }
    }

    fn execute(&mut self, call: Arc<GateCall>, by: AllowedBy, approved: Option<Box<Preview>>) {
        self.active.get_mut(&call.request.call_id).unwrap().1 = Phase::Executing;
        let started = Arc::new(AtomicBool::new(false));
        let observer = started.clone();
        let workspace = self.workspace.clone();
        let task_call = call.clone();
        let target = self.target.clone();
        // 由审查器放行的调用可能排在前一个会改东西的调用后面；开始执行时前提不在了就不执行
        let reviewer = (by == AllowedBy::Reviewer).then(|| (self.auto_live.clone(), self.reviewer.clone()));
        let task = async move {
            workspace
                .call_with_gate(&task_call.request.tool, &task_call.request.input, approved.as_deref(), || {
                    if target.as_ref().is_some_and(|target| !target.enabled()) {
                        return Err(TARGET_OFF.into());
                    }
                    if let Some((auto_live, reviewer)) = &reviewer {
                        if !auto_live.load(Ordering::Acquire) || !reviewer.as_ref().is_some_and(Reviewer::live) {
                            return Err(REVIEW_LAPSED.into());
                        }
                    }
                    observer.store(true, Ordering::Relaxed);
                    Ok(())
                })
                .await
        }
        .boxed();
        self.executions.push(Execution { call, by, started, task });
    }

    fn finish_execution(&mut self, call: &GateCall, output: ToolOutput, by: Option<AllowedBy>) {
        self.active.remove(&call.request.call_id);
        self.finish(call, output, by.map(|by| call.request.audit(Some(by))));
    }

    fn finish(&mut self, call: &GateCall, output: ToolOutput, audit: Option<AuditRecord>) {
        let (event, changed, result) = call.request.complete(&call.event_id, output);
        self.emit(GateOutput::from(event));
        if let Some(event) = changed {
            self.emit(GateOutput::from(event));
        }
        if let Some(record) = audit {
            self.emit(GateOutput::Audit(record));
        }
        self.results.remember(&result);
        self.emit(GateOutput::Result(result));
    }

    async fn end_turn(&mut self) -> usize {
        self.previews.clear();
        let mut withdrawn = HashSet::new();
        let mut pending = 0;
        for (_, (call, phase)) in std::mem::take(&mut self.active) {
            match phase {
                Phase::Previewing => self.emit(call.request.event(&call.event_id, None)),
                Phase::Waiting { request_id, .. } => {
                    withdrawn.insert(request_id.clone());
                    self.emit(GateOutput::from(AgentEvent::PermissionWithdrawn { request_id }));
                }
                Phase::Executing => continue,
            }
            pending += 1;
            self.finish(&call, ToolOutput::error("Tool call cancelled."), None);
        }
        for mut execution in std::mem::take(&mut self.executions) {
            let started = execution.started.load(Ordering::Relaxed);
            if started {
                if let Some((call, output, by)) = (&mut execution).now_or_never() {
                    self.finish_execution(&call, output, by);
                    continue;
                }
            }
            pending += 1;
            if started && matches!(execution.call.request.tool.as_str(), "Write" | "Edit") {
                let (call, output, by) = execution.await;
                self.finish_execution(&call, output, by);
            } else {
                let by = started.then_some(execution.by);
                self.finish_execution(&execution.call, ToolOutput::error("Tool call cancelled."), by);
            }
        }
        *self.issued.lock().unwrap() = withdrawn;
        self.results = ResultCache::default();
        pending
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wstools::ToolContent;
    use anycon_agent_api::PendingPermission;
    use anycon_protocol::{Event, FileChangeKind, PermissionKind, PermissionOptionKind, ToolCategory};
    use serde_json::{json, Value};
    use std::{fs, time::Duration};
    use tokio::time::timeout;

    struct Fixture {
        dir: tempfile::TempDir,
        gate: ToolGate,
        rx: mpsc::Receiver<GateOutput>,
    }

    impl Fixture {
        fn new(mode: Mode) -> Self {
            let dir = tempfile::tempdir().unwrap();
            let env = wstools::test_git_env();
            #[cfg(unix)]
            let shell = wstools::ShellInfo { kind: wstools::ShellKind::Sh, program: "/bin/sh".into() };
            #[cfg(windows)]
            let shell = wstools::detect_shell(&env).unwrap();
            let workspace = Workspace::new(dir.path(), env, Some(shell), 32 * 1024 * 1024).unwrap();
            let (gate, rx) = ToolGate::new(workspace, mode);
            Self { dir, gate, rx }
        }

        async fn next(&mut self) -> GateOutput {
            timeout(Duration::from_secs(10), self.rx.recv()).await.expect("timed out waiting for gate output").unwrap()
        }

        async fn event(&mut self) -> Event {
            match self.next().await {
                GateOutput::Event(event) => match *event {
                    AgentEvent::Event(event) => event,
                    _ => panic!("expected session event"),
                },
                other => panic!("expected session event, got {other:?}"),
            }
        }

        async fn permission(&mut self) -> PendingPermission {
            match self.next().await {
                GateOutput::Event(event) => match *event {
                    AgentEvent::Permission(request) => request,
                    _ => panic!("expected permission"),
                },
                other => panic!("expected permission, got {other:?}"),
            }
        }

        async fn result(&mut self) -> CallResult {
            match self.next().await {
                GateOutput::Result(result) => result,
                other => panic!("expected result, got {other:?}"),
            }
        }

        async fn audit(&mut self, tool: &str, allowed_by: Option<AllowedBy>) -> AuditRecord {
            let GateOutput::Audit(record) = self.next().await else { panic!("expected audit") };
            assert_eq!(record.action, if allowed_by.is_some() { "mirror.tool" } else { "mirror.tool_denied" });
            assert_eq!(record.tool, tool);
            assert_eq!(record.category, wstools::category(tool).unwrap());
            assert_eq!(record.allowed_by, allowed_by);
            record
        }

        async fn submit(&mut self, call: &ToolCall) {
            self.gate.submit(call.clone());
            let Event::ToolCall { id, parent_id, input, category, name, .. } = self.event().await else {
                panic!("expected tool call")
            };
            assert!(id.starts_with(WORKSPACE_EVENT_PREFIX));
            assert_eq!(parent_id, call.parent_tool_use_id);
            assert_eq!(name, call.tool);
            assert_eq!(input, call.input);
            assert_eq!(category, wstools::category(&name).unwrap_or(ToolCategory::Other));
        }

        async fn completed(&mut self, call: &ToolCall, change: Option<FileChangeKind>, by: AllowedBy) -> CallResult {
            let Event::ToolResult { id, is_error: false, detail, .. } = self.event().await else {
                panic!("expected successful tool result")
            };
            assert!(id.starts_with(WORKSPACE_EVENT_PREFIX));
            if let Some(expected) = change {
                let diff = detail.unwrap().unified_diff.unwrap();
                if let Some(old) = call.input["old_string"].as_str() {
                    assert!(diff.contains(&format!("-{old}")));
                }
                let new = call.input["new_string"].as_str().or(call.input["content"].as_str()).unwrap();
                assert!(diff.contains(&format!("+{new}")));
                let Event::FileChanged { path, kind } = self.event().await else { panic!("expected file change") };
                assert_eq!(kind, expected);
                assert!(std::path::Path::new(&path).ends_with(call.input["file_path"].as_str().unwrap()));
            }
            let record = self.audit(&call.tool, Some(by)).await;
            let debug = format!("{record:?}");
            assert!(!debug.contains("private") && !debug.contains(&self.dir.path().display().to_string()), "{debug}");
            let result = self.result().await;
            assert_eq!(result.call_id, call.call_id);
            assert!(!result.is_error);
            result
        }
    }

    fn call(id: &str, tool: &str, input: Value) -> ToolCall {
        ToolCall {
            call_id: id.into(),
            tool: tool.into(),
            input,
            tool_use_id: None,
            parent_tool_use_id: None,
            reviewed: false,
        }
    }

    fn write(id: &str, path: &str, content: &str) -> ToolCall {
        call(id, "Write", json!({"file_path": path, "content": content}))
    }

    fn decision(id: &str) -> PermissionDecision {
        PermissionDecision { by_device: Some("device".into()), option_id: Some(id.into()), ..Default::default() }
    }

    #[tokio::test]
    async fn approval_preserves_preview_ids_order_and_result_replays() {
        let mut f = Fixture::new(Mode::Default);
        let mut w = write("wire", "private-path", "private-content\n");
        w.tool_use_id = Some("agent".into());
        w.parent_tool_use_id = Some("parent".into());
        f.gate.submit(w.clone());
        let Event::ToolCall { id, parent_id, title, name, detail: Some(detail), .. } = f.event().await else {
            panic!()
        };
        assert_eq!(
            (parent_id.as_deref(), title.as_str(), name.as_str()),
            (Some("parent"), "Write private-path", "Write")
        );
        Uuid::parse_str(id.strip_prefix(WORKSPACE_EVENT_PREFIX).unwrap()).unwrap();
        let request = f.permission().await;
        Uuid::parse_str(&request.request_id).unwrap();
        assert_eq!((request.kind, request.expires_in), (PermissionKind::Tool, None));
        let tool = request.detail.tool.unwrap();
        let shown = tool.detail.unwrap();
        assert_eq!(shown.path, detail.path);
        assert_eq!(tool.input, w.input);
        assert_eq!(shown.description, None);
        use PermissionOptionKind::{AllowAlways, AllowOnce, RejectOnce};
        assert_eq!(
            request
                .options
                .iter()
                .map(|o| (o.id.as_str(), o.label.as_str(), o.kind, o.needs_message))
                .collect::<Vec<_>>(),
            [
                ("allow", "Allow", AllowOnce, false),
                ("allow_session", "Allow Write for this session", AllowAlways, false),
                ("deny", "Deny", RejectOnce, true)
            ]
        );
        assert!(!f.dir.path().join("private-path").exists());
        f.gate.submit(w.clone());
        assert!(!f.gate.respond("source-request", decision("deny")));
        assert!(timeout(Duration::from_millis(40), f.rx.recv()).await.is_err());
        assert!(f.gate.respond(&request.request_id, decision("allow")));
        let result = f.completed(&w, Some(FileChangeKind::Created), AllowedBy::User("device".into())).await;
        assert_eq!(fs::read_to_string(f.dir.path().join("private-path")).unwrap(), "private-content\n");
        f.gate.submit(write("wire", "other", "ignored"));
        assert_eq!(f.result().await, result);
        assert!(!f.gate.end_turn().await);
        f.submit(&w).await;
        assert_ne!(f.permission().await.request_id, request.request_id);
    }

    #[tokio::test]
    async fn pending_approvals_are_independent_of_reads_rules_and_mode_changes() {
        let mut f = Fixture::new(Mode::Default);
        let w = write("w", "a", "old");
        f.submit(&w).await;
        let first = f.permission().await;
        let second = write("pending", "b", "pending");
        f.submit(&second).await;
        let other = f.permission().await;
        fs::write(f.dir.path().join("read"), "hello").unwrap();
        let r = call("r", "Read", json!({"file_path": "read"}));
        f.submit(&r).await;
        let read = f.completed(&r, None, AllowedBy::Mode).await;
        assert_eq!(read.content, [ToolContent::Text("     1\thello\n".into())]);
        assert!(f.gate.respond(&first.request_id, decision("allow_session")));
        f.completed(&w, Some(FileChangeKind::Created), AllowedBy::User("device".into())).await;
        let unchanged = write("unchanged", "a", "old");
        f.submit(&unchanged).await;
        f.completed(&unchanged, None, AllowedBy::SessionRule).await;
        let edit = call("edit", "Edit", json!({"file_path":"a","old_string":"old","new_string":"new"}));
        f.submit(&edit).await;
        let edit_request = f.permission().await;
        let tool = edit_request.detail.tool.unwrap();
        assert_eq!(tool.input, edit.input);
        assert_eq!(tool.detail.unwrap().description, None);
        f.gate.set_mode(Mode::AcceptEdits);
        assert!(f.gate.respond(&edit_request.request_id, decision("allow")));
        f.completed(&edit, Some(FileChangeKind::Modified), AllowedBy::User("device".into())).await;
        assert!(f.gate.respond(&other.request_id, decision("deny")));
        assert!(matches!(f.event().await, Event::ToolResult { is_error: true, .. }));
        f.audit("Write", None).await;
        assert!(f.result().await.is_error);
        assert!(!f.dir.path().join("b").exists());
        assert!(!f.gate.end_turn().await);
        f.gate.set_mode(Mode::Default);
        assert_eq!(fs::read_to_string(f.dir.path().join("a")).unwrap(), "new");
        f.submit(&w).await;
        f.completed(&w, Some(FileChangeKind::Modified), AllowedBy::SessionRule).await;
        assert_eq!(fs::read_to_string(f.dir.path().join("a")).unwrap(), "old");
    }

    #[tokio::test]
    async fn mode_at_submission_and_command_previews() {
        let mut f = Fixture::new(Mode::AcceptEdits);
        let w = write("a", "a", "a");
        f.gate.submit(w.clone());
        f.gate.set_mode(Mode::Default);
        assert!(matches!(f.event().await, Event::ToolCall { .. }));
        f.completed(&w, Some(FileChangeKind::Created), AllowedBy::Mode).await;
        f.gate.set_mode(Mode::AcceptEdits);
        let command =
            call("sh", "Shell", json!({"command":"echo private-command\necho second", "description":"two lines"}));
        f.gate.submit(command.clone());
        let Event::ToolCall { title, name, detail: Some(detail), .. } = f.event().await else { panic!() };
        assert_eq!((name.as_str(), title.as_str()), ("Shell", "echo private-command"));
        let p = f.permission().await;
        let tool = p.detail.tool.unwrap();
        assert_eq!(p.title, "Run command");
        assert_eq!(tool.detail, Some(detail.clone()));
        assert_eq!(detail.command.as_deref(), command.input["command"].as_str());
        assert_eq!(detail.description.as_deref(), Some("two lines"));
        assert_eq!(detail.cwd.as_ref(), tool.cwd.as_ref());
        assert!(std::path::Path::new(&detail.cwd.unwrap()).is_dir());
        f.gate.set_mode(Mode::Bypass);
        let mut bypass = command.clone();
        bypass.call_id = "bypass".into();
        f.submit(&bypass).await;
        f.completed(&bypass, None, AllowedBy::Mode).await;
        assert!(f.gate.respond(&p.request_id, decision("allow")));
        f.completed(&command, None, AllowedBy::User("device".into())).await;
        let write = write("b", "b", "b");
        f.submit(&write).await;
        f.completed(&write, Some(FileChangeKind::Created), AllowedBy::Mode).await;
    }

    #[tokio::test]
    async fn diff_runs_in_default_mode_without_asking() {
        let mut f = Fixture::new(Mode::Default);
        let git = |args: &[&str]| {
            wstools::test_git(f.dir.path(), args);
        };
        git(&["init", "-q"]);
        git(&["config", "user.name", "Test"]);
        git(&["config", "user.email", "test@example.com"]);
        fs::write(f.dir.path().join("tracked"), "old\n").unwrap();
        git(&["add", "."]);
        git(&["commit", "-q", "-m", "first"]);
        fs::write(f.dir.path().join("tracked"), "new\n").unwrap();
        let d = call("diff", "Diff", json!({"stat": true}));
        f.gate.submit(d.clone());
        let Event::ToolCall { category, name, detail: Some(detail), .. } = f.event().await else { panic!() };
        assert_eq!((name.as_str(), category), ("Diff", ToolCategory::Search));
        assert_eq!(detail.description.as_deref(), Some("Uncommitted changes"));
        let Event::ToolResult { is_error: false, .. } = f.event().await else {
            panic!("expected a result, not a permission")
        };
        f.audit("Diff", Some(AllowedBy::Mode)).await;
        let result = f.result().await;
        assert!(!result.is_error);
        let ToolContent::Text(text) = &result.content[0] else { panic!() };
        assert!(text.contains("+1 -1  tracked"), "{text}");
    }

    #[tokio::test]
    async fn bypass_runs_and_audits_all_seven_workspace_tools() {
        let mut f = Fixture::new(Mode::Bypass);
        for args in [&["init", "-q"][..], &["config", "user.name", "Test"], &["config", "user.email", "t@example.com"]]
        {
            wstools::test_git(f.dir.path(), args);
        }
        fs::write(f.dir.path().join("seed"), "seed\n").unwrap();
        wstools::test_git(f.dir.path(), &["add", "."]);
        wstools::test_git(f.dir.path(), &["commit", "-q", "-m", "seed"]);
        for (call, change) in [
            (write("w", "private.txt", "old"), Some(FileChangeKind::Created)),
            (
                call("e", "Edit", json!({"file_path":"private.txt","old_string":"old","new_string":"new"})),
                Some(FileChangeKind::Modified),
            ),
            (call("r", "Read", json!({"file_path":"private.txt"})), None),
            (call("glob", "Glob", json!({"pattern":"private.*"})), None),
            (call("grep", "Grep", json!({"pattern":"new","path":"private.txt"})), None),
            (call("shell", "Shell", json!({"command":"echo private-command"})), None),
            (call("diff", "Diff", json!({"stat":true})), None),
        ] {
            f.submit(&call).await;
            f.completed(&call, change, AllowedBy::Mode).await;
        }
    }

    #[tokio::test]
    async fn deny_and_invalid_answers_include_the_reason_without_writing() {
        let mut f = Fixture::new(Mode::Default);
        for (id, option) in [("a", Some("deny")), ("b", None), ("c", Some("unknown"))] {
            f.submit(&write(id, "private-file", "text")).await;
            let p = f.permission().await;
            assert!(f.gate.respond(
                &p.request_id,
                PermissionDecision {
                    by_device: Some("device".into()),
                    option_id: option.map(str::to_string),
                    message: Some("keep the original".into()),
                    ..Default::default()
                }
            ));
            let Event::ToolResult { output, is_error: true, .. } = f.event().await else { panic!() };
            assert!(output.as_str().unwrap().contains("keep the original"));
            f.audit("Write", None).await;
            assert_eq!(f.result().await.content, [ToolContent::Text(output.as_str().unwrap().into())]);
            assert!(!f.dir.path().join("private-file").exists());
        }
    }

    #[tokio::test]
    async fn a_reply_without_a_device_cannot_grant_permission() {
        let mut f = Fixture::new(Mode::Default);
        for id in ["first", "second"] {
            f.submit(&write(id, "file", "content")).await;
            let p = f.permission().await;
            let answer = PermissionDecision { option_id: Some("allow_session".into()), ..Default::default() };
            assert!(f.gate.respond(&p.request_id, answer));
            assert!(matches!(f.event().await, Event::ToolResult { is_error: true, .. }));
            assert!(f.result().await.is_error);
            assert!(!f.dir.path().join("file").exists());
        }
    }

    #[tokio::test]
    async fn validation_errors_precede_approval_and_audit() {
        let mut f = Fixture::new(Mode::Default);
        for invalid in [
            call("args", "Write", json!({})),
            call("null", "Read", json!({"file_path":"file","offset":null})),
            call("min", "Shell", json!({"command":"echo hi","timeout_ms":0})),
            call("enum", "Grep", json!({"pattern":"x","output_mode":"wrong"})),
            call("glob", "Glob", json!({"pattern":"*","path":"../outside"})),
            call("grep", "Grep", json!({"pattern":"x","path":"../outside"})),
            write("outside", "../outside", "x"),
            write("git", ".git/config", "x"),
            call("unknown", "Bash", json!({"command":"echo hi"})),
            call("edit", "Edit", json!({"file_path":"missing","old_string":"absent","new_string":"new"})),
        ] {
            f.submit(&invalid).await;
            assert!(matches!(f.event().await, Event::ToolResult { is_error: true, .. }));
            assert!(f.result().await.is_error);
        }
        // 执行阶段才发现的错误也记一次执行审计。
        let failed = call("failed", "Shell", json!({"command":"exit 7"}));
        f.gate.set_mode(Mode::Bypass);
        f.submit(&failed).await;
        assert!(
            matches!(f.event().await, Event::ToolResult {is_error:true,detail:Some(d),..} if d.exit_code == Some(7))
        );
        f.audit("Shell", Some(AllowedBy::Mode)).await;
        assert!(f.result().await.is_error);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn read_and_search_reject_links_outside_before_audit() {
        let mut f = Fixture::new(Mode::Bypass);
        let outside = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(outside.path(), f.dir.path().join("link")).unwrap();
        for invalid in [
            call("read", "Read", json!({"file_path":"link"})),
            call("glob", "Glob", json!({"pattern":"*","path":"link"})),
            call("grep", "Grep", json!({"pattern":"x","path":"link"})),
        ] {
            f.submit(&invalid).await;
            assert!(matches!(f.event().await, Event::ToolResult {is_error:true,output,..}
                if output.as_str().unwrap().contains("outside the working directory")));
            assert!(f.result().await.is_error);
        }
    }

    #[tokio::test]
    async fn both_turn_boundaries_withdraw_approvals_and_forget_results() {
        let mut f = Fixture::new(Mode::Default);
        let w = write("w", "file", "text");
        for normal in [true, false] {
            f.submit(&w).await;
            let p = f.permission().await;
            if normal {
                assert!(f.gate.end_turn().await);
            } else {
                f.gate.cancel_all().await;
            }
            assert_eq!(
                f.next().await,
                GateOutput::from(AgentEvent::PermissionWithdrawn { request_id: p.request_id.clone() })
            );
            assert!(matches!(f.event().await, Event::ToolResult { is_error: true, .. }));
            let result = f.result().await;
            assert!(result.is_error);
            assert_eq!(result.call_id, "w");
            assert!(f.gate.respond(&p.request_id, decision("allow_session")));
            assert!(!f.dir.path().join("file").exists());
        }
    }

    #[tokio::test]
    async fn cancel_releases_the_shell_and_discards_queued_mutations() {
        let mut f = Fixture::new(Mode::Bypass);
        let slow = if cfg!(windows) {
            "Set-Content started yes; while (!(Test-Path release)) { Start-Sleep -Milliseconds 20 }; Set-Content finished yes"
        } else {
            "echo yes > started; while [ ! -f release ]; do sleep 0.02; done; echo yes > finished"
        };
        let command = call("slow", "Shell", json!({"command":slow}));
        f.submit(&command).await;
        timeout(Duration::from_secs(10), async {
            while !f.dir.path().join("started").exists() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        f.submit(&write("queued", "never", "x")).await;
        f.gate.cancel_all().await;
        let mut cancelled = HashSet::new();
        let mut audits = Vec::new();
        while cancelled.len() < 2 {
            match f.next().await {
                GateOutput::Event(event) => {
                    assert!(matches!(*event, AgentEvent::Event(Event::ToolResult { is_error: true, .. })))
                }
                GateOutput::Audit(record) => audits.push(record),
                GateOutput::Result(result) => {
                    assert!(result.is_error);
                    assert!(cancelled.insert(result.call_id));
                }
            }
        }
        assert_eq!(
            audits,
            [AuditRecord {
                action: "mirror.tool",
                tool: "Shell".into(),
                category: ToolCategory::Shell,
                denied_by: None,
                rule: None,
                allowed_by: Some(AllowedBy::Mode)
            }]
        );
        fs::write(f.dir.path().join("release"), "").unwrap();
        tokio::time::sleep(Duration::from_millis(250)).await;
        assert!(!f.dir.path().join("finished").exists());
        assert!(cancelled.contains("queued") && cancelled.contains("slow"));
        let fast = call("slow", "Shell", json!({"command":"echo private-after-cancel"}));
        f.submit(&fast).await;
        f.completed(&fast, None, AllowedBy::Mode).await;
        assert!(!f.dir.path().join("never").exists());
    }

    #[tokio::test]
    async fn image_bytes_are_only_sent_to_the_model() {
        let mut f = Fixture::new(Mode::Default);
        let png = b"\x89PNG\r\n\x1a\nprivate-image";
        fs::write(f.dir.path().join("pic.png"), png).unwrap();
        let r = call("pic", "Read", json!({"file_path":"pic.png"}));
        f.submit(&r).await;
        let Event::ToolResult { output, is_error: false, .. } = f.event().await else { panic!() };
        assert_eq!(
            output,
            json!([{"type":"image", "source":{"type":"base64","media_type":"image/png","data":"[omitted: 28 bytes of base64]"}}])
        );
        f.audit("Read", Some(AllowedBy::Mode)).await;
        assert_eq!(f.result().await.content, [ToolContent::Image { mime: "image/png", data: png.to_vec() }]);
    }

    #[tokio::test]
    async fn approval_checks_the_actual_diff_and_preview_errors() {
        let mut f = Fixture::new(Mode::Default);
        let path = f.dir.path().join("file");
        fs::write(&path, "old").unwrap();
        for change in [
            write("write", "file", "replacement"),
            call("edit", "Edit", json!({"file_path":"file","old_string":"old","new_string":"new"})),
        ] {
            fs::write(&path, "old").unwrap();
            f.submit(&change).await;
            let permission = f.permission().await;
            fs::write(&path, "changed").unwrap();
            assert!(f.gate.respond(&permission.request_id, decision("allow")));
            let Event::ToolResult { output, is_error: true, .. } = f.event().await else { panic!() };
            assert!(output.as_str().unwrap().contains("Read the file again"));
            assert!(f.result().await.is_error);
            assert_eq!(fs::read_to_string(&path).unwrap(), "changed");
        }
    }

    #[tokio::test]
    async fn changed_binary_write_is_refused() {
        check_changed_without_diff(write("w", "file", "replacement"), vec![0, 1, 2]).await;
    }

    #[tokio::test]
    async fn changed_large_edit_is_refused() {
        let mut original = vec![b'x'; anycon_adapters::acp::diff::MAX_BYTES + 1];
        original.push(b'z');
        check_changed_without_diff(
            call("e", "Edit", json!({"file_path":"file","old_string":"z","new_string":"Z"})),
            original,
        )
        .await;
    }

    async fn check_changed_without_diff(call: ToolCall, mut bytes: Vec<u8>) {
        let mut f = Fixture::new(Mode::Default);
        let path = f.dir.path().join("file");
        fs::write(&path, &bytes).unwrap();
        f.submit(&call).await;
        let p = f.permission().await;
        bytes.push(b'y');
        fs::write(&path, &bytes).unwrap();
        assert!(f.gate.respond(&p.request_id, decision("allow")));
        assert!(matches!(f.event().await, Event::ToolResult { is_error: true, .. }));
        assert!(f.result().await.is_error);
        assert!(fs::read(path).unwrap() == bytes);
    }

    #[tokio::test]
    async fn permission_ids_expire_at_turn_boundaries() {
        let mut f = Fixture::new(Mode::Default);
        f.submit(&write("answered", "file", "text")).await;
        let answered = f.permission().await.request_id;
        assert!(f.gate.respond(&answered, decision("deny")));
        f.event().await;
        f.audit("Write", None).await;
        f.result().await;
        f.submit(&write("withdrawn", "file", "text")).await;
        let withdrawn = f.permission().await.request_id;
        assert!(f.gate.end_turn().await);
        assert!(!f.gate.respond(&answered, decision("allow")));
        assert!(f.gate.respond(&withdrawn, decision("allow")));
        assert!(!f.gate.end_turn().await);
        assert!(!f.gate.respond(&withdrawn, decision("allow")));
    }

    #[tokio::test]
    async fn event_ids_pair_calls_and_results_and_null_options_are_accepted() {
        let mut f = Fixture::new(Mode::Bypass);
        f.gate.submit(call("wire-id", "Shell", json!({"command":"echo hi","description":null})));
        let Event::ToolCall { id: call_id, .. } = f.event().await else { panic!() };
        assert!(call_id.starts_with(WORKSPACE_EVENT_PREFIX));
        assert!(matches!(f.event().await, Event::ToolResult { id, is_error:false, .. } if id == call_id));
        f.audit("Shell", Some(AllowedBy::Mode)).await;
        assert!(!f.result().await.is_error);
    }

    #[tokio::test]
    async fn debug_only_contains_metadata() {
        let w = write("wire", "secret-path", "secret-content");
        let shell = call("sh", "Shell", json!({"command":"secret-command"}));
        let result = CallResult {
            call_id: "r".into(),
            content: vec![
                ToolContent::Text("secret-output".into()),
                ToolContent::Image { mime: "image/png", data: vec![137, 80, 78, 71] },
            ],
            is_error: false,
        };
        let mut f = Fixture::new(Mode::Default);
        f.submit(&w).await;
        let permission = f.permission().await;
        let (event, change, _) = w.complete(
            "event",
            ToolOutput {
                changed: Some(("secret-path".into(), FileChangeKind::Created)),
                ..ToolOutput::text("secret-output")
            },
        );
        for debug in [
            format!(
                "{:?}",
                GateOutput::from(AgentEvent::PermissionWithdrawn { request_id: permission.request_id.clone() })
            ),
            format!("{:?}", GateOutput::from(AgentEvent::Permission(permission))),
            format!("{:?}", GateOutput::from(event)),
            format!("{:?}", GateOutput::from(change.unwrap())),
            format!("{:?}", GateOutput::Audit(w.audit(Some(AllowedBy::User("device".into()))))),
            format!("{w:?}"),
            format!("{shell:?}"),
            format!("{:?}", w.event("event", None)),
            format!("{:?}", shell.event("event", None)),
            format!("{result:?}"),
            format!("{:?}", GateOutput::Result(result)),
        ] {
            assert!(!debug.contains("secret-") && !debug.contains("137, 80"), "{debug}");
        }
    }

    #[tokio::test]
    async fn mirror_tool_gate_refuses_unstarted_calls_from_before_target_was_reopened() {
        let dir = tempfile::tempdir().unwrap();
        let paths = crate::config::Paths::new(dir.path());
        let config = crate::config::ConfigStore::load(&paths).unwrap();
        let target = Target { config: config.clone(), epoch: config.mirror_target_epoch().unwrap() };
        let workspace = Workspace::new(dir.path(), Default::default(), None, 0).unwrap();
        let (gate, rx) = ToolGate::with_rules(workspace, Mode::Default, Arc::default(), Some(target), None);
        let mut f = Fixture { dir, gate, rx };
        let pending = write("pending", "pending.txt", "blocked");
        f.submit(&pending).await;
        let permission = f.permission().await;
        for value in ["false", "true"] {
            crate::config::set_value(&paths, "mirror.target", value).unwrap();
            config.reload().unwrap();
        }
        f.gate.submit(write("new", "new.txt", "blocked"));
        assert!(f.gate.respond(&permission.request_id, decision("allow_session")));
        assert_eq!(f.result().await.call_id, "new", "new calls on the old run are refused immediately");
        assert!(matches!(
            f.next().await,
            GateOutput::Event(event) if matches!(event.as_ref(), AgentEvent::PermissionWithdrawn { request_id } if request_id == &permission.request_id)
        ));
        assert!(matches!(f.event().await, Event::ToolResult { is_error: true, .. }));
        let result = f.result().await;
        assert_eq!((result.call_id.as_str(), result.is_error), ("pending", true));
        assert!(f.rx.try_recv().is_err(), "neither call requested a decision or emitted an audit after disable");
        assert!(!f.dir.path().join("pending.txt").exists() && !f.dir.path().join("new.txt").exists());
    }

    #[tokio::test]
    async fn duplicate_running_command_appends_only_once() {
        let mut f = Fixture::new(Mode::Bypass);
        let script = if cfg!(windows) {
            "Set-Content started yes; while (!(Test-Path release)) { Start-Sleep -Milliseconds 20 }; Add-Content trace once"
        } else {
            "echo yes > started; while [ ! -f release ]; do sleep 0.02; done; echo once >> trace"
        };
        let shell = call("append", "Shell", json!({"command":script}));
        f.submit(&shell).await;
        timeout(Duration::from_secs(10), async {
            while !f.dir.path().join("started").exists() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        f.gate.submit(shell.clone());
        assert!(timeout(Duration::from_millis(40), f.rx.recv()).await.is_err());
        fs::write(f.dir.path().join("release"), "").unwrap();
        f.completed(&shell, None, AllowedBy::Mode).await;
        assert!(!f.gate.end_turn().await);
        assert!(f.rx.try_recv().is_err());
        assert_eq!(fs::read_to_string(f.dir.path().join("trace")).unwrap().lines().count(), 1);
    }

    #[tokio::test]
    async fn simultaneous_approvals_compare_again_after_the_mutation_lock() {
        let mut f = Fixture::new(Mode::Default);
        let path = f.dir.path().join("file");
        fs::write(&path, "old").unwrap();
        let first = call("first", "Edit", json!({"file_path":"file","old_string":"old","new_string":"new"}));
        let second = call("second", "Edit", json!({"file_path":"file","old_string":"old","new_string":"other"}));
        f.submit(&first).await;
        let one = f.permission().await;
        f.submit(&second).await;
        let two = f.permission().await;
        assert!(f.gate.respond(&one.request_id, decision("allow")));
        assert!(f.gate.respond(&two.request_id, decision("allow_session")));
        let mut successes = 0;
        let mut failures = 0;
        let mut changes = 0;
        let mut audits = 0;
        let mut results = Vec::new();
        while results.len() < 2 {
            match f.next().await {
                GateOutput::Event(event) => match *event {
                    AgentEvent::Event(Event::ToolResult { is_error: false, .. }) => successes += 1,
                    AgentEvent::Event(Event::ToolResult { is_error: true, output, .. }) => {
                        assert!(output.as_str().unwrap().contains("while waiting for approval"));
                        failures += 1;
                    }
                    AgentEvent::Event(Event::FileChanged { .. }) => changes += 1,
                    _ => panic!("unexpected event"),
                },
                GateOutput::Audit(record) => {
                    assert_eq!(record, first.audit(Some(AllowedBy::User("device".into()))));
                    audits += 1;
                }
                GateOutput::Result(result) => results.push(result),
            }
        }
        assert_eq!((successes, failures, changes, audits), (1, 1, 1, 1));
        let winner = results.iter().find(|r| !r.is_error).unwrap();
        assert_eq!(fs::read_to_string(path).unwrap(), if winner.call_id == "first" { "new" } else { "other" });
    }

    #[tokio::test]
    async fn both_boundaries_wait_until_the_last_output_is_in_the_channel() {
        for normal in [true, false] {
            let mut f = Fixture::new(Mode::Default);
            f.submit(&write("pending", "file", "x")).await;
            let request = f.permission().await;
            // 22 个未知工具各产出三项，超过通道容量 64。
            for i in 0..22 {
                f.gate.submit(call(&i.to_string(), "invalid", json!({})));
            }
            let gate = f.gate.clone();
            let mut boundary = tokio::spawn(async move {
                if normal {
                    assert!(gate.end_turn().await);
                } else {
                    gate.cancel_all().await;
                }
            });
            assert!(timeout(Duration::from_millis(40), &mut boundary).await.is_err());
            for _ in 0..66 {
                f.next().await;
            }
            timeout(Duration::from_secs(2), boundary).await.unwrap().unwrap();
            assert_eq!(
                f.rx.try_recv().unwrap(),
                GateOutput::from(AgentEvent::PermissionWithdrawn { request_id: request.request_id })
            );
            assert!(
                matches!(f.rx.try_recv().unwrap(), GateOutput::Event(e) if matches!(*e,AgentEvent::Event(Event::ToolResult {is_error:true,..})))
            );
            assert!(matches!(f.rx.try_recv().unwrap(), GateOutput::Result(r) if r.is_error && r.call_id == "pending"));
            assert!(!f.gate.end_turn().await);
        }
    }

    #[tokio::test]
    async fn dropping_all_handles_closes_a_full_unread_channel() {
        let f = Fixture::new(Mode::Bypass);
        let clone = f.gate.clone();
        for i in 0..32 {
            clone.submit(call(&i.to_string(), "invalid", json!({})));
        }
        timeout(Duration::from_secs(2), async {
            while f.rx.len() < 64 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        drop(f.gate);
        assert!(!f.rx.is_closed());
        drop(clone);
        timeout(Duration::from_secs(2), async {
            while !f.rx.is_closed() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn replay_budget_counts_image_and_text_bytes_and_remembers_evicted_ids() {
        let mut f = Fixture::new(Mode::Bypass);
        let mut png = vec![0; 16 * 1024 * 1024];
        png[..8].copy_from_slice(b"\x89PNG\r\n\x1a\n");
        fs::write(f.dir.path().join("img"), &png).unwrap();
        drop(png);
        for id in ["first", "second"] {
            let read = call(id, "Read", json!({"file_path":"img"}));
            f.submit(&read).await;
            assert_eq!(f.completed(&read, None, AllowedBy::Mode).await.content_bytes(), 16 * 1024 * 1024);
        }
        // 正好 32 MiB 仍能重发。重发不会改变先后顺序。
        let retry = write("first", "never", "x");
        f.gate.submit(retry.clone());
        assert_eq!(f.result().await.content_bytes(), 16 * 1024 * 1024);
        let small = write("text", "file", "small");
        f.submit(&small).await;
        f.completed(&small, Some(FileChangeKind::Created), AllowedBy::Mode).await;
        f.gate.submit(retry);
        let lost = f.result().await;
        assert!(lost.is_error);
        assert!(matches!(&lost.content[..], [ToolContent::Text(t)] if t.contains("no longer available")));
        f.gate.submit(write("second", "never", "x"));
        assert_eq!(f.result().await.content_bytes(), 16 * 1024 * 1024);
        assert!(!f.dir.path().join("never").exists());
    }

    #[test]
    fn invalid_shell_title_uses_the_adapter_and_event_payload_is_boxed() {
        let shell = call("id", "Shell", json!({}));
        let GateOutput::Event(event) = shell.event("event", None) else { panic!() };
        assert!(matches!(*event, AgentEvent::Event(Event::ToolCall { title, .. }) if title == "Bash"));
        assert!(std::mem::size_of::<GateOutput>() < std::mem::size_of::<AgentEvent>());
    }

    #[tokio::test]
    async fn boundaries_wait_for_real_started_writes_and_edits() {
        for edit in [false, true] {
            let mut f = Fixture::new(Mode::Bypass);
            let path = f.dir.path().join("file");
            fs::write(&path, "old").unwrap();
            let target = crate::sys::canonicalize(&path).unwrap();
            let mutation = if edit {
                call("edit", "Edit", json!({"file_path":"file","old_string":"old","new_string":"new"}))
            } else {
                write("write", "file", "new")
            };
            // 第一次打开文件是预览，第二次是已取得写锁的执行线程。
            let opened = Arc::new(tokio::sync::Notify::new());
            let signal = opened.clone();
            let opens = std::sync::atomic::AtomicUsize::new(0);
            let (release, wait) = std::sync::mpsc::channel();
            let wait = Mutex::new(wait);
            let hook = crate::fsopen::add_after_open_hook(Box::new(move |p| {
                if p == target && opens.fetch_add(1, Ordering::Relaxed) == 1 {
                    signal.notify_one();
                    wait.lock().unwrap().recv_timeout(Duration::from_secs(10)).unwrap();
                }
            }));
            f.submit(&mutation).await;
            timeout(Duration::from_secs(5), opened.notified()).await.unwrap();
            let gate = f.gate.clone();
            let mut closing = tokio::spawn(async move {
                if edit {
                    assert!(gate.end_turn().await);
                } else {
                    gate.cancel_all().await;
                }
            });
            let early = timeout(Duration::from_millis(40), &mut closing).await;
            release.send(()).unwrap();
            assert!(early.is_err(), "turn ended while the file operation was still pending");
            timeout(Duration::from_secs(5), closing).await.unwrap().unwrap();
            drop(hook);
            f.completed(&mutation, Some(FileChangeKind::Modified), AllowedBy::Mode).await;
            assert_eq!(fs::read_to_string(path).unwrap(), "new");
        }
    }

    /// 判断在调用开始处理时做，不是提交时：提交时信任还开着，预览还没完成就被关掉，之后问人；没关则直接执行。
    #[tokio::test]
    async fn trust_switched_off_while_a_call_waits_for_its_preview_makes_it_ask() {
        for switched_off in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let env = wstools::test_git_env();
            #[cfg(unix)]
            let shell = wstools::ShellInfo { kind: wstools::ShellKind::Sh, program: "/bin/sh".into() };
            #[cfg(windows)]
            let shell = wstools::detect_shell(&env).unwrap();
            let workspace = Workspace::new(dir.path(), env, Some(shell), 1024).unwrap();
            let trust = Arc::new(AtomicBool::new(true));
            let live = trust.clone();
            let reviewer = Reviewer::new(move || live.load(Ordering::Acquire));
            let mut state = State::new(workspace, Mode::Auto, Arc::default(), Arc::default(), None, Some(reviewer));
            state.run_reviewed = true;
            state.sync_auto_live();
            let mut shell_call = call("sh", "Shell", json!({"command":"echo ok"}));
            shell_call.reviewed = true;
            state.submit(shell_call);
            if switched_off {
                trust.store(false, Ordering::Release);
            }
            let (call, mode, preview) = state.previews.next().await.unwrap();
            state.previewed(call, mode, preview);
            let asked = state.outgoing.iter().any(
                |d| matches!(d, Delivery::Output(GateOutput::Event(ev)) if matches!(**ev, AgentEvent::Permission(_))),
            );
            assert_eq!(asked, switched_off);
            assert_eq!(state.executions.is_empty(), switched_off);
        }
    }

    /// 提交一个命令调用并走完预览，返回门的状态，供检查它发出了什么、有没有开始执行。
    async fn previewed_command(
        dir: &tempfile::TempDir,
        mode: Mode,
        no_push: bool,
        rules: Arc<Mutex<SessionRules>>,
        reviewed: bool,
        command: &str,
    ) -> State {
        let env = wstools::test_git_env();
        #[cfg(unix)]
        let shell = wstools::ShellInfo { kind: wstools::ShellKind::Sh, program: "/bin/sh".into() };
        #[cfg(windows)]
        let shell = wstools::detect_shell(&env).unwrap();
        let workspace = Workspace::new(dir.path(), env, Some(shell), 1024).unwrap();
        let reviewer = Reviewer::new(|| true);
        let mut state = State::new(workspace, mode, Arc::default(), rules, None, Some(reviewer));
        state.run_reviewed = mode == Mode::Auto;
        state.no_push = no_push;
        state.sync_auto_live();
        let mut shell_call = call("sh", "Shell", json!({ "command": command }));
        shell_call.reviewed = reviewed;
        state.submit(shell_call);
        let (call, mode, preview) = state.previews.next().await.unwrap();
        state.previewed(call, mode, preview);
        state
    }

    fn outputs(state: &State) -> Vec<&GateOutput> {
        state
            .outgoing
            .iter()
            .map(|d| match d {
                Delivery::Output(out) => out,
                Delivery::EndTurn(..) => panic!("unexpected boundary"),
            })
            .collect()
    }

    fn asked(state: &State) -> bool {
        outputs(state).iter().any(|o| matches!(o, GateOutput::Event(ev) if matches!(**ev, AgentEvent::Permission(_))))
    }

    fn assert_refused_as_no_push(state: &State, dir: &tempfile::TempDir) {
        assert!(!asked(state));
        assert!(state.executions.is_empty());
        assert!(state.active.is_empty());
        assert!(!dir.path().join("marker").exists());
        let out = outputs(state);
        assert!(matches!(out[0], GateOutput::Event(ev) if matches!(**ev, AgentEvent::Event(Event::ToolCall { .. }))));
        assert!(matches!(out[1], GateOutput::Event(ev)
            if matches!(**ev, AgentEvent::Event(Event::ToolResult { is_error: true, .. }))));
        let GateOutput::Audit(record) = out[2] else { panic!("expected audit") };
        assert_eq!(
            (record.action, record.tool.as_str(), record.allowed_by.clone()),
            ("mirror.tool_blocked", "Shell", None)
        );
        assert_eq!(record.denied_by, None);
        assert_eq!(record.rule, Some("no_push"));
        assert!(!format!("{record:?}").contains("git push"));
        let GateOutput::Result(result) = out[3] else { panic!("expected result") };
        assert!(result.is_error);
        assert!(matches!(&result.content[..], [ToolContent::Text(t)] if t == NO_PUSH_REFUSED));
        assert_eq!(out.len(), 4);
    }

    #[tokio::test]
    async fn no_push_refuses_a_pushing_command_in_every_mode_without_asking() {
        for mode in [Mode::Default, Mode::AcceptEdits, Mode::Bypass, Mode::Auto] {
            for reviewed in [false, true] {
                let dir = tempfile::tempdir().unwrap();
                let state = previewed_command(
                    &dir,
                    mode,
                    true,
                    Arc::default(),
                    reviewed,
                    "touch marker && git push origin main",
                )
                .await;
                assert_refused_as_no_push(&state, &dir);
            }
        }
    }

    #[tokio::test]
    async fn no_push_is_not_bypassed_by_a_session_rule() {
        let dir = tempfile::tempdir().unwrap();
        let rules: Arc<Mutex<SessionRules>> = Arc::default();
        rules.lock().unwrap().allow_tool("Shell");
        let state = previewed_command(&dir, Mode::Default, true, rules.clone(), false, "touch marker; git push").await;
        assert_refused_as_no_push(&state, &dir);
        // 同一条规则对不命中的命令照常放行
        let state = previewed_command(&dir, Mode::Default, true, rules, false, "git status").await;
        assert!(!asked(&state));
        assert_eq!(state.executions.len(), 1);
    }

    #[tokio::test]
    async fn no_push_leaves_other_commands_on_the_normal_table() {
        for (mode, runs) in [(Mode::Default, false), (Mode::AcceptEdits, false), (Mode::Bypass, true)] {
            let dir = tempfile::tempdir().unwrap();
            let state = previewed_command(&dir, mode, true, Arc::default(), false, "git status").await;
            assert_eq!((asked(&state), state.executions.len()), (!runs, usize::from(runs)), "{mode:?}");
        }
        // 审查器放行过的命令在 auto 下照常放行
        let dir = tempfile::tempdir().unwrap();
        let state = previewed_command(&dir, Mode::Auto, true, Arc::default(), true, "git status").await;
        assert!(!asked(&state));
        assert_eq!(state.executions.len(), 1);
    }

    #[tokio::test]
    async fn without_no_push_a_pushing_command_follows_the_normal_table() {
        for (mode, runs) in [(Mode::Default, false), (Mode::Bypass, true)] {
            let dir = tempfile::tempdir().unwrap();
            let state = previewed_command(&dir, mode, false, Arc::default(), false, "git push").await;
            assert_eq!((asked(&state), state.executions.len()), (!runs, usize::from(runs)), "{mode:?}");
        }
        let dir = tempfile::tempdir().unwrap();
        let state = previewed_command(&dir, Mode::Auto, false, Arc::default(), true, "git push").await;
        assert!(!asked(&state));
        assert_eq!(state.executions.len(), 1);
    }

    #[tokio::test]
    async fn no_push_set_through_the_gate_takes_effect_for_the_next_call_and_can_be_cleared() {
        let mut f = Fixture::new(Mode::Bypass);
        f.gate.set_no_push(true);
        let push = call("p1", "Shell", json!({"command":"echo git push"}));
        // `echo git push` 不是推送：照常执行
        f.submit(&push).await;
        f.completed(&push, None, AllowedBy::Mode).await;
        let blocked = call("p2", "Shell", json!({"command":"git push"}));
        f.submit(&blocked).await;
        let Event::ToolResult { is_error: true, .. } = f.event().await else { panic!("expected an error result") };
        let GateOutput::Audit(record) = f.next().await else { panic!("expected audit") };
        assert_eq!(record.action, "mirror.tool_blocked");
        let result = f.result().await;
        assert!(result.is_error);
        f.gate.set_no_push(false);
        let allowed = call("p3", "Shell", json!({"command":"git push --help >/dev/null 2>&1; true"}));
        f.submit(&allowed).await;
        f.completed(&allowed, None, AllowedBy::Mode).await;
    }

    #[tokio::test]
    async fn a_refused_call_sent_again_gets_the_same_refusal_without_being_evaluated_again() {
        let mut f = Fixture::new(Mode::Bypass);
        f.gate.set_no_push(true);
        let push = call("again", "Shell", json!({"command":"touch marker; git push"}));
        f.submit(&push).await;
        let Event::ToolResult { is_error: true, .. } = f.event().await else { panic!("expected an error result") };
        let GateOutput::Audit(record) = f.next().await else { panic!("expected audit") };
        assert_eq!(record.rule, Some("no_push"));
        let first = f.result().await;
        // 选项关掉之后重发同一个 call_id：回放原来的拒绝，不再判断、不执行、不再审计
        f.gate.set_no_push(false);
        f.gate.submit(push.clone());
        let second = f.result().await;
        assert!(second == first);
        assert!(second.is_error);
        assert!(matches!(&second.content[..], [ToolContent::Text(t)] if t == NO_PUSH_REFUSED));
        assert!(timeout(Duration::from_millis(100), f.rx.recv()).await.is_err());
        assert!(!f.dir.path().join("marker").exists());
    }

    #[test]
    fn boundary_reports_already_completed_read_without_cancelling_it() {
        tokio::runtime::Builder::new_current_thread().enable_all().max_blocking_threads(1).build().unwrap().block_on(
            async {
                let dir = tempfile::tempdir().unwrap();
                fs::write(dir.path().join("file"), "done").unwrap();
                let ws = Workspace::new(dir.path(), Default::default(), None, 1024).unwrap();
                let mut state = State::new(ws, Mode::Bypass, Arc::default(), Arc::default(), None, None);
                state.submit(call("ready", "Read", json!({"file_path":"file"})));
                let (call, mode, preview) = state.previews.next().await.unwrap();
                state.previewed(call.clone(), mode, preview);
                // 只发起读。等同一阻塞线程随后排入的任务结束，结果已就绪，门还没处理。
                let mut execution = std::mem::take(&mut state.executions).into_iter().next().unwrap();
                let (release, wait) = std::sync::mpsc::channel();
                let blocked = tokio::task::spawn_blocking(move || wait.recv_timeout(Duration::from_secs(5)).unwrap());
                assert!(futures::poll!(&mut execution).is_pending());
                release.send(()).unwrap();
                blocked.await.unwrap();
                tokio::task::spawn_blocking(|| {}).await.unwrap();
                state.executions.push(execution);
                let (commands, incoming) = mpsc::unbounded_channel();
                let (outputs, rx) = mpsc::channel(8);
                let gate = ToolGate { target: None, commands, issued: state.issued.clone() };
                let mut f = Fixture { dir, gate, rx };
                let handle = f.gate.clone();
                let closing = handle.end_turn();
                tokio::pin!(closing);
                assert!(futures::poll!(&mut closing).is_pending());
                tokio::spawn(state.run(incoming, outputs));
                assert!(!closing.await);
                assert!(matches!(f.event().await, Event::ToolCall { id, .. } if id == call.event_id));
                let result = f.completed(&call.request, None, AllowedBy::Mode).await;
                assert_eq!(result.content, [ToolContent::Text("     1\tdone\n".into())]);
            },
        );
    }
}
