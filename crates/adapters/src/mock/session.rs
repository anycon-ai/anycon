//! mock 的会话：一个由 `AgentHandle` 方法驱动的小状态机。每个 turn 跑在自己的 tokio 任务里，
//! 按 prompt 关键词走固定脚本（见 README.md），取消 / 关闭通过 `CancellationToken` 立刻生效。
//!
//! 除 `write` 关键词写 cwd 里的 `anycon-mock.txt` 之外，mock 只读 daemon 交给它的附件文件（见 [`attachments_chunk`]），
//! 别的文件系统一概不碰（见 [`write_mock_file`]）。

use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anycon_agent_api::{
    AdapterError, AgentEvent, AgentHandle, PendingPermission, PermissionDecision, Result, ResumeHandle, SettingsApply,
    SpawnRequest, UserInput, WorkspaceBinding, WorkspaceCall, WorkspaceContent,
};
use anycon_protocol::{
    ActivityState, AttachmentRef, EditKind, Event, FileChangeKind, ModelInfo, NoticeLevel, PermissionDetail,
    PermissionKind, PermissionOption, PermissionOptionKind, PlanEntry, PlanStatus, Question, QuestionChoice,
    SessionSettings, TaskAgent, TaskAgentState, TaskKind, TaskPhase, TaskStatus, TaskUsage, ToolCallDetail,
    ToolCategory, ToolPermissionDetail, ToolResultDetail, TurnDoneReason, Usage,
};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use super::{models_with, MODEL_LARGE, MODEL_SMALL, MODE_ASK, MODE_PLAN, MODE_YOLO};

/// `slow` 关键词下每个事件之间的停顿。
const SLOW_STEP: Duration = Duration::from_millis(200);
/// `slow tasks` 下 workflow 的快照之间在 [`SLOW_STEP`] 之外多停的时间。daemon 对同一个任务的快照至多每秒发一条
/// （docs/spec/daemon.md § 8.3），两条快照相隔超过 1 秒才都会被客户端看到：200 ms + 1100 ms = 1.3 s。
const TASK_SLOW_EXTRA: Duration = Duration::from_millis(1100);
/// `TurnDone.usage.duration_ms` 固定值（确定性）。
const FIXED_DURATION_MS: u64 = 100;
const ECHO_PROMPT_MAX_CHARS: usize = 200;
/// `TurnDone.usage.context_window` 固定值（所有模型一样）。
const CONTEXT_WINDOW: u64 = 200_000;
/// `TurnDone.usage.context_tokens` = 这个底数（模拟系统提示等固定开销）+ `input_tokens` + `output_tokens`。
const CONTEXT_BASE_TOKENS: u64 = 12_000;
/// `link` 关键词的权限请求里给的链接（固定，和会话无关）。
pub const LINK_URL: &str = "https://example.com/mock-auth";

/// `prompt_append=` 回显最多留多少字符。
const ECHO_APPEND_MAX_CHARS: usize = 32;

/// `write` 关键词写的文件名：cwd 里的这一个文件，别的路径一概不碰。
pub const WRITE_FILE_NAME: &str = "anycon-mock.txt";
/// 追加时，已有的文件超过这个大小就拒绝（保证 diff 里的上下文行和事件都很小）。
const WRITE_APPEND_MAX_BASE_BYTES: u64 = 64 * 1024;
/// `unified_diff` 里追加行之前带的上下文行数（和 `git diff` 的默认值一样）。
const DIFF_CONTEXT_LINES: usize = 3;

/// 当前生效的设置。
#[derive(Debug, Clone, PartialEq)]
struct Effective {
    model: String,
    thinking: Option<String>,
    mode: String,
    verbose: bool,
    /// 「不 push、不开 PR」：mock 不会 push，只记下来并在回显里写出来，让测试断言它真的带上了。
    no_push: bool,
    system_prompt_append: Option<String>,
    max_turns: Option<u32>,
    max_budget_usd: Option<f64>,
}

fn invalid(field: &str, reason: impl Into<String>) -> AdapterError {
    AdapterError::InvalidSettings { field: field.to_string(), reason: reason.into() }
}

/// 把 `SessionSettings` 解析成完整的生效设置。**`settings` 就是完整的目标设置**（daemon 传来的是合并好的整份），
/// 没给的字段 = 清除，回到默认（模型 → 默认模型，思考 → 该模型的默认，模式 → `ask`，`verbose` → 关，
/// `system_prompt_append` / `max_turns` / `max_budget_usd` → 没有），不读当前值——和 claude-code adapter 一致，
/// 这样 `clear` 真的生效、e2e 可以从回显里断言。`models` 是内置模型加上 `config.additional_models`。
fn resolve(settings: &SessionSettings, models: &[ModelInfo]) -> Result<Effective> {
    let model_id = settings
        .model
        .clone()
        .or_else(|| models.iter().find(|m| m.default).map(|m| m.id.clone()))
        .unwrap_or_else(|| MODEL_LARGE.to_string());
    let model = models
        .iter()
        .find(|m| m.id == model_id)
        .ok_or_else(|| invalid("model", format!("unknown model {model_id}")))?;
    let thinking = match &model.thinking {
        None => {
            if let Some(t) = &settings.thinking {
                return Err(invalid("thinking", format!("{model_id} has no thinking options (got {t})")));
            }
            None
        }
        Some(t) => {
            let valid = |id: &str| t.options.iter().any(|o| o.id == id);
            match &settings.thinking {
                Some(th) if valid(th) => Some(th.clone()),
                Some(th) => return Err(invalid("thinking", format!("{th} not supported by {model_id}"))),
                None => t.default.clone(),
            }
        }
    };
    let mode = settings.mode.clone().unwrap_or_else(|| MODE_ASK.to_string());
    if ![MODE_ASK, MODE_PLAN, MODE_YOLO].contains(&mode.as_str()) {
        return Err(invalid("mode", format!("unknown mode {mode}")));
    }
    for k in settings.options.keys() {
        if k != "verbose" && k != "no_push" {
            return Err(invalid(&format!("options.{k}"), "unknown option"));
        }
    }
    let verbose = match settings.options.get("verbose") {
        Some(Value::Bool(b)) => *b,
        Some(_) => return Err(invalid("options.verbose", "expected a boolean")),
        None => false,
    };
    let no_push = match settings.options.get("no_push") {
        Some(Value::Bool(b)) => *b,
        Some(_) => return Err(invalid("options.no_push", "expected a boolean")),
        None => false,
    };
    Ok(Effective {
        model: model_id,
        thinking,
        mode,
        verbose,
        no_push,
        system_prompt_append: settings.system_prompt_append.clone(),
        max_turns: settings.max_turns,
        max_budget_usd: settings.max_budget_usd,
    })
}

impl Effective {
    /// `ResumeHandle.launch_args`：这次有效的设置（只作记录，续接时不读）。
    fn launch_args(&self) -> Value {
        json!({
            "model": self.model,
            "thinking": self.thinking,
            "mode": self.mode,
            "verbose": self.verbose,
            "no_push": self.no_push,
            "system_prompt_append": self.system_prompt_append,
            "max_turns": self.max_turns,
            "max_budget_usd": self.max_budget_usd,
        })
    }

    /// 回显里 `[model=… thinking=… mode=…]` 和 ` verbose=on` 之后追加的部分：
    /// ` prompt_append=<前 32 字符> max_turns=<n> budget=<x>`，没设的项不显示；一项都没有时返回 `None`。
    fn echo_extras(&self) -> Option<String> {
        let mut parts = Vec::new();
        if let Some(a) = &self.system_prompt_append {
            // 回显保持单行：换行 / 制表符换成空格
            let head: String = a
                .chars()
                .take(ECHO_APPEND_MAX_CHARS)
                .map(|c| if matches!(c, '\n' | '\r' | '\t') { ' ' } else { c })
                .collect();
            parts.push(format!("prompt_append={head}"));
        }
        if let Some(n) = self.max_turns {
            parts.push(format!("max_turns={n}"));
        }
        if let Some(x) = self.max_budget_usd {
            parts.push(format!("budget={x}"));
        }
        (!parts.is_empty()).then(|| format!(" {}", parts.join(" ")))
    }
}

struct Shared {
    session_id: String,
    cwd: PathBuf,
    workspace: Option<WorkspaceBinding>,
    /// 测试开关（[`super::REVIEWER_ENV`]）：关着时 `review-*` 脚本行什么也不做。
    reviewer: bool,
    effective: Mutex<Effective>,
    busy: AtomicBool,
    closed: AtomicBool,
    /// 用户选过 `allow_session` 之后，同一会话里后续的工具权限请求自动放行。
    allow_session: AtomicBool,
    pending: Mutex<HashMap<String, oneshot::Sender<PermissionDecision>>>,
    perm_seq: AtomicU64,
    tool_seq: AtomicU64,
    task_seq: AtomicU64,
    turn_seq: AtomicU64,
}

pub(crate) struct MockHandle {
    shared: Arc<Shared>,
    /// 内置模型 + `config.additional_models`（`set_settings` 解析用）。
    models: Vec<ModelInfo>,
    rx: mpsc::Receiver<AgentEvent>,
    tx: Option<mpsc::Sender<AgentEvent>>,
    token: CancellationToken,
    turn: Option<JoinHandle<()>>,
    resume: ResumeHandle,
    rewinding: bool,
}

impl MockHandle {
    pub(crate) fn start(req: SpawnRequest) -> Result<Self> {
        let models = models_with(&req.config);
        let effective = resolve(&req.settings, &models)?;
        let agent_session_id = req
            .resume
            .as_ref()
            .map(|r| r.agent_session_id.clone())
            .unwrap_or_else(|| format!("mock-{}", req.session_id));
        let resume = ResumeHandle { agent_session_id, launch_args: effective.launch_args() };
        let rewinding = req.resume.as_ref().is_some_and(|r| !r.launch_args["mock_rewind"].is_null());
        let (tx, rx) = mpsc::channel(256);
        // 通道刚建好，一定放得下。
        let _ = tx.try_send(AgentEvent::Started { resume: resume.clone() });
        let shared = Arc::new(Shared {
            session_id: req.session_id,
            cwd: req.cwd,
            workspace: req.workspace,
            reviewer: super::reviewer_enabled(&req.config),
            effective: Mutex::new(effective),
            busy: AtomicBool::new(false),
            closed: AtomicBool::new(false),
            allow_session: AtomicBool::new(false),
            pending: Mutex::new(HashMap::new()),
            perm_seq: AtomicU64::new(0),
            tool_seq: AtomicU64::new(0),
            task_seq: AtomicU64::new(0),
            turn_seq: AtomicU64::new(0),
        });
        Ok(Self { shared, models, rx, tx: Some(tx), token: CancellationToken::new(), turn: None, resume, rewinding })
    }
}

#[async_trait::async_trait]
impl AgentHandle for MockHandle {
    fn events(&mut self) -> &mut mpsc::Receiver<AgentEvent> {
        &mut self.rx
    }

    async fn send(&mut self, input: UserInput) -> Result<()> {
        if self.shared.closed.load(Ordering::SeqCst) {
            return Err(AdapterError::Exited("mock agent was shut down".into()));
        }
        let Some(tx) = self.tx.clone() else {
            return Err(AdapterError::Exited("mock agent was shut down".into()));
        };
        if input.attachments.len() != input.attachment_paths.len() {
            return Err(AdapterError::Protocol("attachments and attachment_paths differ in length".into()));
        }
        if self.shared.workspace.is_some() && !input.attachments.is_empty() {
            return Err(AdapterError::Unsupported("mirrored input does not support attachments".into()));
        }
        if input.interject || self.shared.busy.swap(true, Ordering::SeqCst) {
            return Err(AdapterError::Unsupported("the mock agent does not accept input during a turn".into()));
        }
        let token = CancellationToken::new();
        self.token = token.clone();
        let turn_id = self.shared.turn_seq.fetch_add(1, Ordering::SeqCst) + 1;
        let shared = self.shared.clone();
        if std::mem::take(&mut self.rewinding) {
            let _ = tx.try_send(AgentEvent::RewindApplied { resume: self.resume.clone() });
        }
        let agent_session_id = self.resume.agent_session_id.clone();
        let files: Vec<(AttachmentRef, PathBuf)> =
            input.attachments.iter().cloned().zip(input.attachment_paths.iter().cloned()).collect();
        self.turn = Some(tokio::spawn(run_turn(shared, tx, token, turn_id, input, files, agent_session_id)));
        Ok(())
    }

    async fn respond_permission(&mut self, request_id: &str, decision: PermissionDecision) -> Result<()> {
        let sender = self.shared.pending.lock().expect("pending lock").remove(request_id);
        match sender {
            Some(s) => {
                let _ = s.send(decision);
            }
            // 取消 / 重复答复的竞态：幂等，不报错。
            None => tracing::debug!(request_id, "mock: no pending permission with this id"),
        }
        Ok(())
    }

    async fn set_settings(&mut self, settings: &SessionSettings) -> Result<SettingsApply> {
        // `settings` 是完整的目标设置：缺省字段 = 清除。解析失败时不改变现有设置。
        let next = resolve(settings, &self.models)?;
        self.resume.launch_args = next.launch_args();
        *self.shared.effective.lock().expect("effective lock") = next;
        Ok(SettingsApply { applied_now: true, restart_required: false })
    }

    async fn cancel(&mut self) -> Result<()> {
        if self.shared.busy.load(Ordering::SeqCst) {
            self.token.cancel();
        }
        Ok(())
    }

    async fn shutdown(&mut self) -> Result<()> {
        if self.shared.closed.swap(true, Ordering::SeqCst) {
            return Ok(());
        }
        self.token.cancel();
        if let Some(mut h) = self.turn.take() {
            // turn 任务可能正卡在往满了的事件通道里发（daemon 在等 shutdown 返回时不读事件）：等一会儿，不行就放弃它
            if tokio::time::timeout(Duration::from_secs(2), &mut h).await.is_err() {
                h.abort();
            }
        }
        self.shared.pending.lock().expect("pending lock").clear();
        if let Some(tx) = self.tx.take() {
            // 同样不能在这里等通道腾出位置：交给一个任务去送，shutdown 立刻返回
            tokio::spawn(async move {
                let _ = tx.send(AgentEvent::Exited { code: Some(0), error: None }).await;
            });
        }
        Ok(())
    }

    fn resume_handle(&self) -> Option<ResumeHandle> {
        Some(self.resume.clone())
    }

    fn is_busy(&self) -> bool {
        self.shared.busy.load(Ordering::SeqCst)
    }
}

impl Drop for MockHandle {
    fn drop(&mut self) {
        if self.shared.workspace.is_some() {
            self.token.cancel();
            if let Some(turn) = self.turn.take() {
                turn.abort();
            }
        }
    }
}

// ---------- turn 脚本 ----------

enum Stop {
    Cancelled,
}

struct Turn {
    shared: Arc<Shared>,
    tx: mpsc::Sender<AgentEvent>,
    token: CancellationToken,
    turn_id: u64,
    slow: bool,
    out_chars: u64,
}

impl Turn {
    /// 测试开关打开时的工作区绑定；关着时 `review-*` 脚本行不碰审查状态。
    fn reviewer(&self) -> Option<&WorkspaceBinding> {
        self.shared.reviewer.then_some(self.shared.workspace.as_ref()).flatten()
    }

    /// 每个事件之前的停顿 / 取消检查。
    async fn pause(&self) -> std::result::Result<(), Stop> {
        if self.token.is_cancelled() {
            return Err(Stop::Cancelled);
        }
        if self.slow {
            tokio::select! {
                _ = tokio::time::sleep(SLOW_STEP) => {}
                _ = self.token.cancelled() => return Err(Stop::Cancelled),
            }
        }
        Ok(())
    }

    async fn emit(&mut self, ev: Event) -> std::result::Result<(), Stop> {
        self.pause().await?;
        if let Event::TextDelta { text } = &ev {
            self.out_chars += text.chars().count() as u64;
        }
        self.tx.send(AgentEvent::Event(ev)).await.map_err(|_| Stop::Cancelled)
    }

    /// 一段文字：若干 delta + `TextDone`。
    async fn text(&mut self, chunks: Vec<String>) -> std::result::Result<(), Stop> {
        for c in chunks {
            self.emit(Event::TextDelta { text: c }).await?;
        }
        self.emit(Event::TextDone {}).await
    }

    async fn workspace_call(&mut self, tool: &str, input: Value) -> std::result::Result<(), Stop> {
        let id = uuid::Uuid::new_v4();
        self.workspace_call_with(tool, input, Some(format!("mock_tu_{id}")), None).await
    }

    /// 指定 `tool_use_id`（或不带）发一次工作区调用。
    async fn workspace_call_with(
        &mut self,
        tool: &str,
        input: Value,
        tool_use_id: Option<String>,
        parent_tool_use_id: Option<String>,
    ) -> std::result::Result<(), Stop> {
        self.pause().await?;
        let workspace = self.shared.workspace.as_ref().expect("mirrored turn");
        let call = WorkspaceCall { tool: tool.into(), input, tool_use_id, parent_tool_use_id };
        let result = tokio::select! {
            biased;
            _ = self.token.cancelled() => return Err(Stop::Cancelled),
            result = workspace.caller.call(call) => result,
        };
        let prefix = if result.is_error { "error:" } else { "ok:" };
        let text = result
            .content
            .into_iter()
            .filter_map(|item| match item {
                WorkspaceContent::Text { text } => Some(text),
                WorkspaceContent::Image { .. } => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        self.text(vec![format!("{prefix} {text}")]).await
    }

    /// 发权限请求并等答复；取消时返回 `Stop`。
    async fn ask(&mut self, p: PendingPermission) -> std::result::Result<PermissionDecision, Stop> {
        self.pause().await?;
        let (otx, orx) = oneshot::channel();
        let rid = p.request_id.clone();
        self.shared.pending.lock().expect("pending lock").insert(rid.clone(), otx);
        if self.tx.send(AgentEvent::Permission(p)).await.is_err() {
            self.shared.pending.lock().expect("pending lock").remove(&rid);
            return Err(Stop::Cancelled);
        }
        tokio::select! {
            d = orx => d.map_err(|_| Stop::Cancelled),
            _ = self.token.cancelled() => {
                self.shared.pending.lock().expect("pending lock").remove(&rid);
                Err(Stop::Cancelled)
            }
        }
    }

    /// `slow` 下额外停一会儿（可取消）；不是 `slow` 时什么都不做。
    async fn extra_pause(&self, d: Duration) -> std::result::Result<(), Stop> {
        if self.slow {
            tokio::select! {
                _ = tokio::time::sleep(d) => {}
                _ = self.token.cancelled() => return Err(Stop::Cancelled),
            }
        }
        Ok(())
    }

    fn next_request_id(&self) -> String {
        let n = self.shared.perm_seq.fetch_add(1, Ordering::SeqCst) + 1;
        format!("{}-perm-{n}", self.shared.session_id)
    }
}

fn option(id: &str, label: &str, kind: PermissionOptionKind, needs_message: bool) -> PermissionOption {
    PermissionOption { id: id.to_string(), label: label.to_string(), kind, needs_message }
}

fn clip(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(max_chars).collect();
        out.push('…');
        out
    }
}

async fn run_turn(
    shared: Arc<Shared>,
    tx: mpsc::Sender<AgentEvent>,
    token: CancellationToken,
    turn_id: u64,
    input: UserInput,
    files: Vec<(AttachmentRef, PathBuf)>,
    agent_session_id: String,
) {
    let prompt = input.content;
    let eff = shared.effective.lock().expect("effective lock").clone();
    let file = shared.workspace.is_none().then(|| file_checkpoint(&shared.cwd).ok()).flatten();
    let mut turn = Turn { shared: shared.clone(), tx: tx.clone(), token, turn_id, slow: false, out_chars: 0 };
    let result = if shared.workspace.is_some() {
        workspace_script(&mut turn, &eff, &prompt).await
    } else {
        script(&mut turn, &eff, &prompt, &prompt.to_lowercase(), &files).await
    };
    let reason = match result {
        Ok(r) => r,
        Err(Stop::Cancelled) => TurnDoneReason::Cancelled,
    };
    let in_chars = prompt.chars().count().max(1) as u64;
    let usage = Usage {
        input_tokens: Some(in_chars),
        output_tokens: Some(turn.out_chars),
        cache_read_tokens: Some(0),
        cache_write_tokens: Some(0),
        cost_usd: Some((in_chars + turn.out_chars) as f64 * 1e-6),
        duration_ms: FIXED_DURATION_MS,
        model: Some(eff.model.clone()),
        context_window: Some(CONTEXT_WINDOW),
        context_tokens: Some(CONTEXT_BASE_TOKENS + in_chars + turn.out_chars),
        limits: Vec::new(),
    };
    if reason != TurnDoneReason::Error {
        let _ = tx
            .send(AgentEvent::RewindPoint {
                message_id: input.message_id,
                agent_session_id,
                position: match file {
                    Some(file) => json!({"turn": turn_id, "file": file}),
                    None => json!({"turn": turn_id}),
                },
            })
            .await;
    }
    // 先清 busy 再发 TurnDone：消费者收到 TurnDone 后可以立刻 send 下一条。
    shared.busy.store(false, Ordering::SeqCst);
    let _ = tx.send(AgentEvent::Event(Event::TurnDone { turn_id, reason, usage: Some(usage) })).await;
}

/// 脚本里的一行显式指令。
enum WsLine<'a> {
    /// 工作区调用，`tool_use_id` 按指令随机、指定或不带。
    Call(&'a str, Value, ToolUseId),
    /// `review-confirm`：像 adapter 确认进程在审查模式那样调 `WorkspaceReview::confirm`。
    Confirm,
    /// `review-asked <id>`：像 adapter 报告这次调用被转交权限宿主那样调 `asked`。
    Asked(&'a str),
}

enum ToolUseId {
    Random,
    Fixed(String),
    Missing,
    /// 子 agent 发的调用：`(父工具调用 id, tool_use_id)`。
    Sub(String, String),
}

/// 解析一行。`ws <工具> <JSON>` 带随机 `tool_use_id`，`ws-id <id> <工具> <JSON>` 指定 `tool_use_id`，`ws-noid <工具> <JSON>` 不带，`ws-sub <父 id> <id> <工具> <JSON>` 是子 agent 发的（带 `parent_tool_use_id`）。
fn ws_line(line: &str) -> Option<WsLine<'_>> {
    let line = line.trim();
    if line == "review-confirm" {
        return Some(WsLine::Confirm);
    }
    if let Some(id) = line.strip_prefix("review-asked ") {
        return Some(WsLine::Asked(id.trim()));
    }
    let (kind, rest) = line.split_once(' ')?;
    let (id, rest) = match kind {
        "ws" => (ToolUseId::Random, rest),
        "ws-noid" => (ToolUseId::Missing, rest),
        "ws-sub" => {
            let (parent, rest) = rest.split_once(' ')?;
            let (id, rest) = rest.split_once(' ')?;
            (ToolUseId::Sub(parent.to_string(), id.to_string()), rest)
        }
        "ws-id" => {
            let (id, rest) = rest.split_once(' ')?;
            (ToolUseId::Fixed(id.to_string()), rest)
        }
        _ => return None,
    };
    let (tool, input) = rest.split_once(' ')?;
    Some(WsLine::Call(tool, serde_json::from_str(input).ok()?, id))
}

/// 按消息里的顺序交替运行普通脚本和显式工作区调用。JSON 参数不参与普通关键词匹配。
async fn workspace_script(t: &mut Turn, eff: &Effective, prompt: &str) -> std::result::Result<TurnDoneReason, Stop> {
    let mut plain = String::new();
    let mut reason = TurnDoneReason::Completed;
    for line in prompt.split_inclusive('\n') {
        if let Some(directive) = ws_line(line) {
            if !plain.is_empty() {
                if script(t, eff, &plain, &plain.to_lowercase(), &[]).await? == TurnDoneReason::Error {
                    reason = TurnDoneReason::Error;
                }
                plain.clear();
            }
            match directive {
                WsLine::Call(tool, input, ToolUseId::Random) => t.workspace_call(tool, input).await?,
                WsLine::Call(tool, input, ToolUseId::Fixed(id)) => {
                    t.workspace_call_with(tool, input, Some(id), None).await?
                }
                WsLine::Call(tool, input, ToolUseId::Sub(parent, id)) => {
                    t.workspace_call_with(tool, input, Some(id), Some(parent)).await?
                }
                WsLine::Call(tool, input, ToolUseId::Missing) => t.workspace_call_with(tool, input, None, None).await?,
                WsLine::Confirm => {
                    if let Some(review) = t.reviewer().and_then(|w| w.review.as_ref()) {
                        review.confirm();
                    }
                }
                WsLine::Asked(id) => {
                    if let Some(review) = t.reviewer().and_then(|w| w.review.as_ref()) {
                        review.asked(id);
                    }
                }
            }
        } else {
            plain.push_str(line);
        }
    }
    if (!plain.is_empty() || prompt.is_empty())
        && script(t, eff, &plain, &plain.to_lowercase(), &[]).await? == TurnDoneReason::Error
    {
        reason = TurnDoneReason::Error;
    }
    Ok(reason)
}

async fn script(
    t: &mut Turn,
    eff: &Effective,
    prompt: &str,
    lower: &str,
    files: &[(AttachmentRef, PathBuf)],
) -> std::result::Result<TurnDoneReason, Stop> {
    t.slow = lower.contains("slow");
    if eff.thinking.is_some() {
        t.emit(Event::ThinkingDelta { text: "Considering the request. ".into() }).await?;
        t.emit(Event::ThinkingDelta { text: "Planning the answer. ".into() }).await?;
        t.emit(Event::ThinkingDone { duration_ms: 20 }).await?;
    }

    let mut chunks = vec![
        "Mock reply: ".to_string(),
        format!("[model={} thinking={} mode={}]", eff.model, eff.thinking.as_deref().unwrap_or("none"), eff.mode),
    ];
    if eff.verbose {
        chunks.push(" verbose=on".to_string());
    }
    if eff.no_push {
        chunks.push(" no_push=on".to_string());
    }
    if let Some(extras) = eff.echo_extras() {
        chunks.push(extras);
    }
    chunks.push(format!(" You said: {}", clip(prompt, ECHO_PROMPT_MAX_CHARS)));
    if !files.is_empty() {
        chunks.push(attachments_chunk(files).await);
    }
    t.text(chunks).await?;

    if lower.contains("plan") {
        plan_branch(t).await?;
    }
    if lower.contains("question") {
        question_branch(t).await?;
    }
    if lower.contains("link") {
        link_branch(t).await?;
    }

    let wants_permission = lower.contains("permission") || (eff.mode == MODE_ASK && lower.contains("run"));
    if t.shared.workspace.is_some() {
        if wants_permission || (eff.mode == MODE_YOLO && lower.contains("run")) {
            t.workspace_call("Shell", json!({"command": "echo hi"})).await?;
        }
    } else if wants_permission {
        tool_branch(t).await?;
    } else if eff.mode == MODE_YOLO && lower.contains("run") {
        run_tool(t).await?;
    }

    if lower.contains("big") {
        if t.shared.workspace.is_some() {
            t.workspace_call("Shell", json!({"command": "cat big.log"})).await?;
        } else {
            big_output(t).await?;
        }
    }

    // 不受 mode 影响、自己不发权限请求（要先走审批就同时带 `permission`，那条请求只管 Bash，答复不影响这里）
    if lower.contains("write") {
        if t.shared.workspace.is_some() {
            let content = format!("{}\n", write_line(t.turn_id));
            t.workspace_call("Write", json!({"file_path": WRITE_FILE_NAME, "content": content})).await?;
        } else {
            write_file(t).await?;
        }
    }

    if lower.contains("tasks") {
        tasks_branch(t).await?;
    }

    if lower.contains("error") {
        t.emit(Event::Error {
            code: "mock_error".into(),
            message: "Mock error requested by the prompt".into(),
            recoverable: true,
            resets_at_ms: None,
            limit_scope: None,
        })
        .await?;
        return Ok(TurnDoneReason::Error);
    }
    Ok(TurnDoneReason::Completed)
}

/// 带附件时回显串末尾多出的那一个 `text_delta`：` Attachments: <name> (<mime>, <bytes> bytes, sha256 <前 12 位>)`，
/// 多个用 `; ` 连接。`bytes` 和 sha256 是**读 daemon 给的文件**得出的（证明路径是对的，不是照抄 `AttachmentRef`
/// 里的 `bytes`）；读不了写 `<name> (unreadable)`。这是 mock 除 `write` 之外碰文件系统的唯一地方，而且只读。
async fn attachments_chunk(files: &[(AttachmentRef, PathBuf)]) -> String {
    let mut parts = Vec::with_capacity(files.len());
    for (a, path) in files {
        parts.push(match tokio::fs::read(path).await {
            Ok(bytes) => {
                let digest = Sha256::digest(&bytes);
                let short: String = digest.iter().take(6).map(|b| format!("{b:02x}")).collect();
                format!("{} ({}, {} bytes, sha256 {short})", a.name, a.mime, bytes.len())
            }
            Err(_) => format!("{} (unreadable)", a.name),
        });
    }
    format!(" Attachments: {}", parts.join("; "))
}

async fn plan_branch(t: &mut Turn) -> std::result::Result<(), Stop> {
    let entries = [
        ("Inspect the project", PlanStatus::Completed),
        ("Implement the change", PlanStatus::InProgress),
        ("Run the tests", PlanStatus::Pending),
    ];
    t.emit(Event::Plan {
        entries: entries.iter().map(|(c, s)| PlanEntry { content: (*c).to_string(), status: *s }).collect(),
    })
    .await?;
    let req = PendingPermission {
        request_id: t.next_request_id(),
        kind: PermissionKind::Plan,
        title: "Plan ready".into(),
        detail: PermissionDetail {
            text: Some("## Plan\n\n1. Inspect the project\n2. Implement the change\n3. Run the tests".into()),
            ..Default::default()
        },
        options: vec![
            option("allow", "Start implementing", PermissionOptionKind::AllowOnce, false),
            option("deny", "Keep planning", PermissionOptionKind::RejectOnce, true),
        ],
        expires_in: None,
    };
    let d = t.ask(req).await?;
    let text = match d.option_id.as_deref() {
        Some("allow") => "Plan approved.".to_string(),
        _ => match d.message {
            Some(m) if !m.is_empty() => format!("Plan rejected: {m}"),
            _ => "Plan rejected.".to_string(),
        },
    };
    t.text(vec![text]).await
}

async fn question_branch(t: &mut Turn) -> std::result::Result<(), Stop> {
    let req = PendingPermission {
        request_id: t.next_request_id(),
        kind: PermissionKind::Question,
        title: "Agent has a question".into(),
        detail: PermissionDetail {
            questions: vec![Question {
                id: "q1".into(),
                text: "Which option do you prefer?".into(),
                choices: vec![
                    QuestionChoice { id: "a".into(), label: "Option A".into() },
                    QuestionChoice { id: "b".into(), label: "Option B".into() },
                ],
                multi: false,
                free_text: true,
                optional: false,
            }],
            ..Default::default()
        },
        options: vec![
            option("answer", "Submit answers", PermissionOptionKind::AllowOnce, false),
            option("deny", "Skip", PermissionOptionKind::RejectOnce, true),
        ],
        expires_in: None,
    };
    let d = t.ask(req).await?;
    let text = match d.answers {
        Some(answers) if !answers.is_empty() => {
            let mut keys: Vec<&String> = answers.keys().collect();
            keys.sort();
            let parts: Vec<String> = keys
                .into_iter()
                .map(|k| {
                    let v = match &answers[k] {
                        Value::String(s) => s.clone(),
                        Value::Array(a) => a
                            .iter()
                            .map(|x| x.as_str().map(str::to_string).unwrap_or_else(|| x.to_string()))
                            .collect::<Vec<_>>()
                            .join(", "),
                        other => other.to_string(),
                    };
                    format!("{k}={v}")
                })
                .collect();
            format!("You answered: {}", parts.join("; "))
        }
        _ => "Question skipped.".to_string(),
    };
    t.text(vec![text]).await
}

/// `link` 关键词：`kind = other` 的权限请求，`detail.url` 是要用户在浏览器里打开的链接（MCP URL 模式 elicitation 的样子）。
/// `accept` → `"Link confirmed."`，其它 → `"Link declined."`，然后 `text_done`。
async fn link_branch(t: &mut Turn) -> std::result::Result<(), Stop> {
    let req = PendingPermission {
        request_id: t.next_request_id(),
        kind: PermissionKind::Other,
        title: "Open a link to continue".into(),
        detail: PermissionDetail {
            text: Some("The mock-auth server needs you to sign in. Open the link, then confirm here.".into()),
            url: Some(LINK_URL.into()),
            ..Default::default()
        },
        options: vec![
            option("accept", "I've completed it", PermissionOptionKind::AllowOnce, false),
            option("decline", "Decline", PermissionOptionKind::RejectOnce, false),
        ],
        expires_in: None,
    };
    let d = t.ask(req).await?;
    let text = if d.option_id.as_deref() == Some("accept") { "Link confirmed." } else { "Link declined." };
    t.text(vec![text.to_string()]).await
}

async fn tool_branch(t: &mut Turn) -> std::result::Result<(), Stop> {
    if !t.shared.allow_session.load(Ordering::SeqCst) {
        let cwd = t.shared.cwd.to_string_lossy().into_owned();
        let req = PendingPermission {
            request_id: t.next_request_id(),
            kind: PermissionKind::Tool,
            title: "Run command".into(),
            detail: PermissionDetail {
                tool: Some(ToolPermissionDetail {
                    tool: "Bash".into(),
                    category: ToolCategory::Shell,
                    input: json!({ "command": "echo hi" }),
                    cwd: Some(cwd.clone()),
                    detail: Some(ToolCallDetail {
                        command: Some("echo hi".into()),
                        cwd: Some(cwd),
                        ..Default::default()
                    }),
                }),
                ..Default::default()
            },
            options: vec![
                option("allow", "Allow", PermissionOptionKind::AllowOnce, false),
                option("allow_session", "Allow for this session", PermissionOptionKind::AllowAlways, false),
                option("deny", "Deny", PermissionOptionKind::RejectOnce, true),
            ],
            expires_in: None,
        };
        let d = t.ask(req).await?;
        match d.option_id.as_deref() {
            Some("allow") => {}
            Some("allow_session") => t.shared.allow_session.store(true, Ordering::SeqCst),
            _ => return t.text(vec!["skipped".to_string()]).await,
        }
    }
    run_tool(t).await
}

/// `big` 关键词用的大输出：开头 `BIGSTART\n`，之后 6000 行定长（50 字节）的 `line NNNNN …`，结尾 `BIGEND`，约 300 000 字节、全 ASCII。
/// e2e 用它覆盖分片和 daemon 的 64 KiB 输出上限（保留前 48 KiB + 后 16 KiB）。
pub fn big_output_text() -> String {
    const LINES: usize = 6000;
    let mut s = String::with_capacity(LINES * 50 + 16);
    s.push_str("BIGSTART\n");
    for i in 0..LINES {
        s.push_str(&format!("line {i:05} abcdefghijklmnopqrstuvwxyz0123456789ab\n"));
    }
    s.push_str("BIGEND");
    s
}

/// `tool_call`（`Bash` / `cat big.log`，不要权限请求）→ 一条很大的 `tool_result`。不发 `tool_output_delta`。
async fn big_output(t: &mut Turn) -> std::result::Result<(), Stop> {
    let n = t.shared.tool_seq.fetch_add(1, Ordering::SeqCst) + 1;
    let id = format!("{}-tool-{n}", t.shared.session_id);
    let cwd = t.shared.cwd.to_string_lossy().into_owned();
    t.emit(Event::ToolCall {
        id: id.clone(),
        name: "Bash".into(),
        category: ToolCategory::Shell,
        title: "cat big.log".into(),
        input: json!({ "command": "cat big.log" }),
        detail: Some(ToolCallDetail { command: Some("cat big.log".into()), cwd: Some(cwd), ..Default::default() }),
        parent_id: None,
    })
    .await?;
    t.emit(Event::ToolResult {
        id,
        output: json!(big_output_text()),
        is_error: false,
        detail: Some(ToolResultDetail { exit_code: Some(0), ..Default::default() }),
    })
    .await
}

async fn run_tool(t: &mut Turn) -> std::result::Result<(), Stop> {
    let n = t.shared.tool_seq.fetch_add(1, Ordering::SeqCst) + 1;
    let id = format!("{}-tool-{n}", t.shared.session_id);
    let cwd = t.shared.cwd.to_string_lossy().into_owned();
    t.emit(Event::ToolCall {
        id: id.clone(),
        name: "Bash".into(),
        category: ToolCategory::Shell,
        title: "echo hi".into(),
        input: json!({ "command": "echo hi" }),
        detail: Some(ToolCallDetail { command: Some("echo hi".into()), cwd: Some(cwd), ..Default::default() }),
        parent_id: None,
    })
    .await?;
    t.emit(Event::ToolOutputDelta { id: id.clone(), text: "hi\n".into() }).await?;
    t.emit(Event::ToolResult {
        id,
        output: json!("hi\n"),
        is_error: false,
        detail: Some(ToolResultDetail { exit_code: Some(0), ..Default::default() }),
    })
    .await
}

// ---------- tasks：activity / notice / workflow 任务快照 ----------

/// workflow 里的一个 agent（只填 `tasks` 序列用到的字段，其余缺省）。
fn wf_agent(index: u32, label: &str, phase_index: u32, state: TaskAgentState) -> TaskAgent {
    TaskAgent {
        index,
        label: label.into(),
        state,
        phase_index: Some(phase_index),
        model: Some(MODEL_SMALL.into()),
        tokens: None,
        tool_calls: None,
        duration_ms: None,
        last_tool: None,
        error: None,
        attempt: None,
        cached: None,
    }
}

/// `tasks` 关键词：一串固定的「agent 在 turn 中间做的非输出的事」。
/// `activity(retrying)` → `activity(none)` → `notice(model_fallback)` → `tool_call(Workflow)` → `tool_result(background)`
/// → 三条 workflow `task` 快照（running、running、completed）→ 最终 `tool_result`。
/// 快照里的数字都是写死的；任务 id 是 `<session_id>-task-<n>`（n 从 1 递增）。`slow` 下快照之间多停 1.1 秒（见 [`TASK_SLOW_EXTRA`]）。
async fn tasks_branch(t: &mut Turn) -> std::result::Result<(), Stop> {
    t.emit(Event::Activity {
        state: ActivityState::Retrying,
        attempt: Some(2),
        max_attempts: Some(10),
        delay_ms: Some(5000),
        reason: Some("529 overloaded_error".into()),
    })
    .await?;
    t.emit(Event::Activity {
        state: ActivityState::None,
        attempt: None,
        max_attempts: None,
        delay_ms: None,
        reason: None,
    })
    .await?;
    t.emit(Event::Notice {
        code: "model_fallback".into(),
        level: NoticeLevel::Warning,
        message: format!("Model {MODEL_LARGE} is overloaded; switched to {MODEL_SMALL}."),
        model_from: Some(MODEL_LARGE.into()),
        model_to: Some(MODEL_SMALL.into()),
        resets_at_ms: None,
    })
    .await?;

    let n = t.shared.tool_seq.fetch_add(1, Ordering::SeqCst) + 1;
    let tool_id = format!("{}-tool-{n}", t.shared.session_id);
    let task_n = t.shared.task_seq.fetch_add(1, Ordering::SeqCst) + 1;
    let task_id = format!("{}-task-{task_n}", t.shared.session_id);
    t.emit(Event::ToolCall {
        id: tool_id.clone(),
        name: "Workflow".into(),
        category: ToolCategory::Subagent,
        title: "Workflow: review".into(),
        input: json!({ "workflow": "review" }),
        detail: Some(ToolCallDetail { description: Some("Review the change".into()), ..Default::default() }),
        parent_id: None,
    })
    .await?;
    // 后台任务：调用立刻返回，工作还在跑；结束时同一个 id 再来一条 tool_result 取代它
    t.emit(Event::ToolResult {
        id: tool_id.clone(),
        output: json!("Workflow review started in the background"),
        is_error: false,
        detail: Some(ToolResultDetail { background: Some(true), ..Default::default() }),
    })
    .await?;

    let phases = vec![TaskPhase { index: 0, title: "Scan".into() }, TaskPhase { index: 1, title: "Review".into() }];
    let snapshot =
        |status: TaskStatus, usage: TaskUsage, last_tool: &str, summary: &str, agents: Vec<TaskAgent>| Event::Task {
            id: task_id.clone(),
            kind: TaskKind::Workflow,
            tool_id: Some(tool_id.clone()),
            title: "review".into(),
            status,
            usage: Some(usage),
            last_tool: Some(last_tool.into()),
            summary: Some(summary.into()),
            phases: phases.clone(),
            agents,
        };
    let usage = |total_tokens, tool_calls, duration_ms| TaskUsage {
        total_tokens: Some(total_tokens),
        tool_calls: Some(tool_calls),
        duration_ms: Some(duration_ms),
    };

    // 1：阶段 0 的 scanner 在跑，阶段 1 的两个 reviewer 排队
    t.emit(snapshot(
        TaskStatus::Running,
        usage(120, 1, 1000),
        "Read",
        "Scanning the changed files",
        vec![
            TaskAgent {
                tokens: Some(120),
                tool_calls: Some(1),
                duration_ms: Some(1000),
                last_tool: Some("Read".into()),
                ..wf_agent(0, "scanner", 0, TaskAgentState::Running)
            },
            wf_agent(1, "reviewer-a", 1, TaskAgentState::Queued),
            wf_agent(2, "reviewer-b", 1, TaskAgentState::Queued),
        ],
    ))
    .await?;
    // 2：scanner 做完，两个 reviewer 在跑（reviewer-b 是第 2 次尝试）
    t.extra_pause(TASK_SLOW_EXTRA).await?;
    t.emit(snapshot(
        TaskStatus::Running,
        usage(900, 7, 4000),
        "Grep",
        "Reviewing the findings",
        vec![
            TaskAgent {
                tokens: Some(480),
                tool_calls: Some(4),
                duration_ms: Some(3000),
                last_tool: Some("Read".into()),
                ..wf_agent(0, "scanner", 0, TaskAgentState::Done)
            },
            TaskAgent {
                tokens: Some(300),
                tool_calls: Some(2),
                duration_ms: Some(1000),
                last_tool: Some("Grep".into()),
                ..wf_agent(1, "reviewer-a", 1, TaskAgentState::Running)
            },
            TaskAgent {
                tokens: Some(120),
                tool_calls: Some(1),
                duration_ms: Some(1000),
                last_tool: Some("Read".into()),
                attempt: Some(2),
                ..wf_agent(2, "reviewer-b", 1, TaskAgentState::Running)
            },
        ],
    ))
    .await?;
    // 3：全部做完，任务 completed（终态）
    t.extra_pause(TASK_SLOW_EXTRA).await?;
    t.emit(snapshot(
        TaskStatus::Completed,
        usage(1500, 12, 7000),
        "Grep",
        "Review finished: no issues found",
        vec![
            TaskAgent {
                tokens: Some(480),
                tool_calls: Some(4),
                duration_ms: Some(3000),
                last_tool: Some("Read".into()),
                ..wf_agent(0, "scanner", 0, TaskAgentState::Done)
            },
            TaskAgent {
                tokens: Some(560),
                tool_calls: Some(5),
                duration_ms: Some(3500),
                last_tool: Some("Grep".into()),
                ..wf_agent(1, "reviewer-a", 1, TaskAgentState::Done)
            },
            TaskAgent {
                tokens: Some(460),
                tool_calls: Some(3),
                duration_ms: Some(3000),
                last_tool: Some("Read".into()),
                attempt: Some(2),
                ..wf_agent(2, "reviewer-b", 1, TaskAgentState::Done)
            },
        ],
    ))
    .await?;

    t.emit(Event::ToolResult {
        id: tool_id,
        output: json!("Workflow review completed: no issues found"),
        is_error: false,
        detail: Some(ToolResultDetail { total_tokens: Some(1500), ..Default::default() }),
    })
    .await
}

// ---------- write：mock 唯一会写文件的地方 ----------

/// 每个 turn 写进文件的那一行（不含换行）。
pub fn write_line(turn_id: u64) -> String {
    format!("mock write turn {turn_id}")
}

/// `write` 的结果：文件是新建还是追加，以及这次改动的 unified diff。
#[derive(Debug)]
struct Written {
    kind: FileChangeKind,
    diff: String,
}

#[derive(Debug, thiserror::Error)]
enum WriteError {
    /// 目标不符合"只写 cwd 里的一个普通文件"：不写，也不去碰它。
    #[error("refusing to write {WRITE_FILE_NAME}: {0}")]
    Refused(&'static str),
    #[error("{WRITE_FILE_NAME}: {0}")]
    Io(#[from] std::io::Error),
}

/// mock 只为自己写入的固定文件名保留检查点。
fn file_checkpoint(cwd: &Path) -> std::io::Result<Option<String>> {
    let path = cwd.join(WRITE_FILE_NAME);
    match std::fs::symlink_metadata(&path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Ok(meta) if meta.is_file() => {}
        Ok(_) => return Err(std::io::Error::other("the mock checkpoint path is not a regular file")),
        Err(e) => return Err(e),
    }
    let mut opts = std::fs::OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK);
    }
    let file = opts.open(path)?;
    if !file.metadata()?.is_file() {
        return Err(std::io::Error::other("the mock checkpoint path is not a regular file"));
    }
    let mut contents = String::new();
    file.take(WRITE_APPEND_MAX_BASE_BYTES + 256).read_to_string(&mut contents)?;
    if contents.len() as u64 == WRITE_APPEND_MAX_BASE_BYTES + 256 {
        return Err(std::io::Error::other("the mock checkpoint is too large"));
    }
    Ok(Some(contents))
}

pub(super) fn restore_file(cwd: &Path, checkpoint: Option<&str>) -> std::io::Result<()> {
    let path = cwd.join(WRITE_FILE_NAME);
    let existing = file_checkpoint(cwd)?;
    if existing.as_deref() == checkpoint {
        return Ok(());
    }
    let Some(contents) = checkpoint else { return std::fs::remove_file(path) };
    let temporary = cwd.join(format!(".anycon-mock-{}", uuid::Uuid::new_v4()));
    let mut file = std::fs::OpenOptions::new().write(true).create_new(true).open(&temporary)?;
    let result = file.write_all(contents.as_bytes());
    drop(file);
    let result = result.and_then(|()| std::fs::rename(&temporary, path));
    if result.is_err() {
        let _ = std::fs::remove_file(temporary);
    }
    result
}

/// 在 `cwd` 里写 `anycon-mock.txt`：不存在就创建（一行），存在就追加一行，内容是 [`write_line`]。
///
/// 这是 mock 唯一会写的文件，而且只写 cwd 这一层这一个名字：
/// - **不跟随符号链接**：目标是符号链接（含悬空链接）就拒绝；创建用 `O_EXCL`，追加用 `O_NOFOLLOW`，
///   检查之后被换成链接也写不进去；
/// - 目标不是普通文件、已有内容超过 64 KiB 或不是 UTF-8 文本，同样拒绝；
/// - cwd 不存在 / 不可写等 I/O 错误原样报出。
fn write_mock_file(cwd: &Path, turn_id: u64) -> std::result::Result<Written, WriteError> {
    use std::fs::OpenOptions;
    let path = cwd.join(WRITE_FILE_NAME);
    let line = write_line(turn_id);
    match std::fs::symlink_metadata(&path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            // create_new = O_CREAT | O_EXCL：已经有任何东西（包括符号链接）就失败，不会写到别处
            let mut f = OpenOptions::new().write(true).create_new(true).open(&path)?;
            f.write_all(format!("{line}\n").as_bytes())?;
            Ok(Written { kind: FileChangeKind::Created, diff: created_diff(&line) })
        }
        Err(e) => Err(e.into()),
        Ok(m) if m.file_type().is_symlink() => Err(WriteError::Refused("it is a symbolic link")),
        Ok(m) if !m.is_file() => Err(WriteError::Refused("it is not a regular file")),
        Ok(_) => {
            let mut opts = OpenOptions::new();
            opts.read(true).append(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                // O_NOFOLLOW：lstat 之后被换成符号链接也不跟；O_NONBLOCK：换成 FIFO 之类不会卡住
                opts.custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK);
            }
            let mut f = opts.open(&path)?;
            let meta = f.metadata()?;
            if !meta.is_file() {
                return Err(WriteError::Refused("it is not a regular file"));
            }
            if meta.len() > WRITE_APPEND_MAX_BASE_BYTES {
                return Err(WriteError::Refused("it is larger than 64 KiB"));
            }
            let mut old = Vec::with_capacity(meta.len() as usize);
            f.read_to_end(&mut old)?;
            let old = String::from_utf8(old).map_err(|_| WriteError::Refused("it is not UTF-8 text"))?;
            // 原来没有结尾换行就先补一个，保证新内容独占一行
            let sep = if old.is_empty() || old.ends_with('\n') { "" } else { "\n" };
            // O_APPEND：不管读到哪，写入都落在末尾
            f.write_all(format!("{sep}{line}\n").as_bytes())?;
            Ok(Written { kind: FileChangeKind::Modified, diff: append_diff(&old, &line) })
        }
    }
}

/// 新建文件的 diff（和 claude-code adapter 的 `created_diff` 同一种写法）。
fn created_diff(line: &str) -> String {
    format!("--- /dev/null\n+++ b/{WRITE_FILE_NAME}\n@@ -0,0 +1,1 @@\n+{line}\n")
}

/// 往已有内容 `old` 后面追加一行 `line` 的 diff：最多 3 行上下文，hunk 头的行数是准确的
/// （web 的 `normalizeDiff` 靠它判断 hunk 在哪结束）。`old` 没有结尾换行时，最后一行按 git 的写法
/// 变成"删一行 + `\ No newline at end of file` + 加两行"。
fn append_diff(old: &str, line: &str) -> String {
    let mut s = format!("--- a/{WRITE_FILE_NAME}\n+++ b/{WRITE_FILE_NAME}\n");
    if old.is_empty() {
        s.push_str(&format!("@@ -0,0 +1,1 @@\n+{line}\n"));
        return s;
    }
    let (body, has_eol) = match old.strip_suffix('\n') {
        Some(b) => (b, true),
        None => (old, false),
    };
    let lines: Vec<&str> = body.split('\n').collect();
    // 没有结尾换行时，最后一行本身也在改动里，上下文只从它前面取
    let (ctx_pool, last) =
        if has_eol { (&lines[..], None) } else { (&lines[..lines.len() - 1], lines.last().copied()) };
    let ctx = ctx_pool.len().min(DIFF_CONTEXT_LINES);
    let start = ctx_pool.len() - ctx + 1;
    let (old_len, new_len) = if last.is_some() { (ctx + 1, ctx + 2) } else { (ctx, ctx + 1) };
    s.push_str(&format!("@@ -{start},{old_len} +{start},{new_len} @@\n"));
    for l in &ctx_pool[ctx_pool.len() - ctx..] {
        s.push_str(&format!(" {l}\n"));
    }
    if let Some(l) = last {
        s.push_str(&format!("-{l}\n\\ No newline at end of file\n+{l}\n"));
    }
    s.push_str(&format!("+{line}\n"));
    s
}

/// `write` 关键词：`tool_call(Write, file_edit)` → `tool_result(unified_diff)` → `file_changed`。
/// 写失败（符号链接、cwd 不可写等）：`tool_result { is_error: true }`，没有 `file_changed`，turn 照常结束。
async fn write_file(t: &mut Turn) -> std::result::Result<(), Stop> {
    let n = t.shared.tool_seq.fetch_add(1, Ordering::SeqCst) + 1;
    let id = format!("{}-tool-{n}", t.shared.session_id);
    let line = write_line(t.turn_id);
    t.emit(Event::ToolCall {
        id: id.clone(),
        name: "Write".into(),
        category: ToolCategory::FileEdit,
        title: format!("Write {WRITE_FILE_NAME}"),
        input: json!({ "path": WRITE_FILE_NAME, "content": format!("{line}\n") }),
        detail: Some(ToolCallDetail {
            path: Some(WRITE_FILE_NAME.into()),
            edit_kind: Some(EditKind::Write),
            ..Default::default()
        }),
        parent_id: None,
    })
    .await?;
    let cwd = t.shared.cwd.clone();
    let turn_id = t.turn_id;
    let outcome = match tokio::task::spawn_blocking(move || write_mock_file(&cwd, turn_id)).await {
        Ok(r) => r.map_err(|e| e.to_string()),
        Err(e) => Err(format!("{WRITE_FILE_NAME}: write task failed: {e}")),
    };
    match outcome {
        Ok(w) => {
            let verb = if w.kind == FileChangeKind::Created { "Created" } else { "Modified" };
            t.emit(Event::ToolResult {
                id,
                output: json!(format!("{verb} {WRITE_FILE_NAME}")),
                is_error: false,
                detail: Some(ToolResultDetail { unified_diff: Some(w.diff), ..Default::default() }),
            })
            .await?;
            t.emit(Event::FileChanged { path: WRITE_FILE_NAME.into(), kind: w.kind }).await
        }
        Err(message) => t.emit(Event::ToolResult { id, output: json!(message), is_error: true, detail: None }).await,
    }
}

#[cfg(test)]
mod rewind_tests {
    use super::*;

    #[test]
    fn rewind_restores_the_mock_edit_fixture() {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path();
        let empty = file_checkpoint(cwd).unwrap();
        write_mock_file(cwd, 1).unwrap();
        let first = file_checkpoint(cwd).unwrap();
        write_mock_file(cwd, 2).unwrap();

        restore_file(cwd, first.as_deref()).unwrap();
        assert_eq!(file_checkpoint(cwd).unwrap(), first);
        restore_file(cwd, empty.as_deref()).unwrap();
        assert!(!cwd.join(WRITE_FILE_NAME).exists());
    }
}
