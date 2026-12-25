//! stream-json（CLI 的 stdout，一行一个 JSON）→ [`AgentEvent`]。
//!
//! 纯同步状态机：`feed_line` 进、`Vec<Out>` 出，不碰进程和 IO，所以可以直接拿录制的 JSONL 回放测试。
//! 要点（部分来自对真实 CLI 2.1.x 的观察，见 README.md）：
//! - 非 `{` 开头的行忽略；不认识的 `type` / `subtype` 忽略（`commands_changed`、`thinking_tokens` …）
//! - `stream_event` 只取文本 / 思考的增量；**tool_call 在 `assistant` 消息里发**（那里有完整 input）
//! - 每个 content block 会各自带一条 `assistant` 消息；文本已经流式发过的，不再从 `assistant` 重发
//! - 思考内容在较新的 CLI 里是空串（只有 `estimated_tokens`）：每个思考块只发一条空的 `ThinkingDelta`
//! - `result.total_cost_usd` 是**进程内累计值**，`usage` / `duration_ms` 是**本 turn 的**；这里把费用换成增量
//! - `system/init` 每个 turn 都会再发一次；`session_id` 变化时、以及这个会话的第一条 `system/init`（`launch_args.conversation_started`
//!   从 false 翻成 true，让 daemon 记下对话已经建立）发 `Started`，其余不再发
//! - 没有 turn 在跑时出现的 `system/init` = CLI **自己**开始了一轮（后台任务结束后处理结果）：发 `TurnStarted`，
//!   这一轮照常以 `result` → `TurnDone` 结束。这一轮进行中到达的用户消息先暂存，`result` 之后以 [`Out::Write`] 交还
//! - 插话（turn 进行中写进 stdin 的用户消息）靠 `command_lifecycle` 帧跟踪：`started` = 这条消息进了模型的上下文，发
//!   `InterjectionRead`。`result` 到了还有没开始的插话（模型已经没有下一步，并不进去），CLI 会接着为它单独跑一轮：不发 `TurnDone`，
//!   两轮合成一个 turn，见 [`Translator::submit_interjection`]
//! - 后台任务（后台 subagent、后台命令）以 `system/background_tasks_changed` 为准，`task_started` / `task_notification` /
//!   `task_updated` 兜底；数目变化时发 `Background`
//! - `TodoWrite` → `Plan`；`ExitPlanMode` / `AskUserQuestion` 由权限请求表达，不再发 tool_call / tool_result
//! - advisor（`--advisor`）：`server_tool_use { name: advisor }` → `ToolCall`（name `advisor`、title `Advisor`、category `other`），
//!   `advisor_tool_result` → 同 id 的 `ToolResult`：明文建议（`advisor_result`）进 `output`，加密的（`advisor_redacted_result`）
//!   `output` 为空且 `encrypted_content` 不进任何事件，`advisor_tool_result_error` 以错误码作 `output` 并标 `is_error`
//! - 子 agent 内部的调用（`parent_tool_use_id` 非空）带 `parent_id`
//! - 转到后台的调用（子 agent 的 `tool_use_result.status = async_launched`、Bash 的 `tool_use_result.backgroundTaskId`，
//!   或者 `task_started { is_backgrounded }` 指向的调用）的结果标 `background`，等 `system/task_notification` 再给同一个 id
//!   补最终结果（后台命令从通知的 `summary` 里取退出码）
//! - 子 agent 用掉的 token：前台的取 `tool_use_result.totalTokens`，后台的取 `task_notification.usage.total_tokens`
//! - 后台任务的状态快照（`Event::Task`）：`system/task_started` / `task_progress` / `task_updated` / `task_notification` 是增量，
//!   这里按 `task_id` 合并成整条快照再发（workflow 的 `workflow_progress` 是全量数组，没带的帧沿用上一份）；
//!   只有后台任务才发（前台任务 `is_backgrounded: false` 转到后台之前只记状态）；终态之后的帧忽略
//! - `system/api_retry` / `system/status { compacting }` → `Activity`；`system/compact_boundary`、`rate_limit_event`、
//!   `notification` / `informational`、模型回退、权限拒绝、hook 失败、MCP server 启动失败 → `Notice`（code 见 docs/spec/daemon.md § 8.3）
//! - 本地斜杠命令（`/context`、`/cost` …）的输出：带 `local_command_source` 的 `assistant` 消息（`-p` 下实测）和
//!   `system/local_command_output` 都发 `Notice { code: command_output }`，不当作模型的文本
//! - `result.modelUsage.<模型>.contextWindow` → `Usage.context_window`；`context_tokens` 取本 turn 最近一条顶层 assistant 消息的
//!   `input_tokens + cache_read_input_tokens + cache_creation_input_tokens`
//! - `rate_limit_event` 里各个用量窗口的占用（`unifiedWindows`，没有时是顶层的 `utilization`）→ `Usage.limits`
//! - `control_request { subtype: elicitation }`（MCP server 向用户要输入）→ 权限请求，见 `permissions::from_elicitation`

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::time::Instant;

use anycon_agent_api::{AgentEvent, PendingPermission, ResumeHandle};
use anycon_protocol::{
    ActivityState, Event, FileChangeKind, LimitScope, NoticeLevel, PlanEntry, PlanStatus, TaskAgent, TaskAgentState,
    TaskKind, TaskPhase, TaskStatus, TaskUsage, ToolCategory, ToolResultDetail, TurnDoneReason, Usage, UsageWindow,
};
use serde_json::{json, Value};

use super::permissions::{self, NativePending};
use super::process::{self, MARKER_CONVERSATION_STARTED as MARKER};
use super::tools;

/// 单个工具输出（文本）保留的上限。历史是唯一副本，但一次 `cat` 大文件不该撑爆事件流。
pub const MAX_TOOL_OUTPUT_BYTES: usize = 256 * 1024;

#[derive(Debug, Clone, PartialEq)]
pub struct ControlAck {
    pub request_id: String,
    pub ok: bool,
    /// 成功时 CLI 回的 `response` 对象（可能为 `Null`）。
    pub response: Value,
    pub error: Option<String>,
    pub error_code: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Out {
    Event(AgentEvent),
    /// 权限请求：`native` 由 handle 记下，答复时用。
    Permission {
        pending: PendingPermission,
        native: NativePending,
    },
    /// CLI 对我们发出的 control_request 的答复。
    ControlAck(ControlAck),
    /// CLI 撤回了一个 control_request（如中断时未决的权限请求）。
    ControlCancel {
        request_id: String,
    },
    /// translator 自己拒绝的权限请求：`line` 写给 CLI；写进去之后把 `text`（拒绝时带给 agent 的那句话，anycon 写的）
    /// 作为 `agent_input` 报告出去（docs/spec/daemon.md § 31）。
    Denied {
        line: Value,
        request_id: String,
        text: &'static str,
    },
    /// 不认识的 control_request：handle 应回一个错误，免得 CLI 干等。
    Unsupported {
        request_id: String,
        subtype: String,
    },
    /// 要写进 stdin 的一行：agent 自己的一轮进行中暂存的用户消息，这一轮结束了，现在写进去（[`Translator::submit_user_message`]）。
    Write(Value),
    /// 要立刻写进 stdin 的一行（不碰未决权限表）：translator 自己能答复的控制请求，如不能交给用户的 elicitation；
    /// 等到 `init` 才能写的插话。
    Reply(Value),
}

/// [`Translator::submit_user_message`] 的结果。
#[derive(Debug, Clone, PartialEq)]
pub enum UserTurn {
    /// 已经开始新 turn：调用方现在把这条消息写进 stdin。
    Write(Value),
    /// CLI 自己开的一轮正在跑：消息暂存，这一轮的 `result` 之后由 `feed` 以 [`Out::Write`] 交还，
    /// 用户的 turn 接着这一轮算（这一轮的事件、用量都归它）。
    Deferred,
    /// 用户的 turn 正在跑，或者已经有一条暂存的消息。
    Busy,
}

/// [`Translator::submit_interjection`] 的结果。
#[derive(Debug, Clone, PartialEq)]
pub enum Interjection {
    /// 现在就写进 stdin。
    Write(Value),
    /// 这一轮的 `init` 还没到，到了由 `feed` 以 [`Out::Reply`] 交还。
    Held,
    /// 没有能并进去的 turn：daemon 把消息放回队列。
    TurnEnded,
}

/// 一条还没进模型上下文的插话。
struct PendingInterjection {
    uuid: String,
    message_id: String,
}

/// `init.capabilities` 里插话要用到的两项：每条用户消息的 `command_lifecycle` 帧，和 `interrupt` 的 `cancel_queued`。
const INTERJECT_CAPABILITIES: [&str; 2] = ["msg_lifecycle_v1", "interrupt_cancel_queued_v1"];

/// 镜像运行里 adapter 自己拒绝一次工具调用时带给 agent 的话（anycon 写的，登记在 docs/spec/daemon.md § 31.3）。
/// 工作区工具和提问之外的工具：
const MIRROR_DENY_TOOL: &str = "Tool is unavailable in a mirrored workspace";
/// 审查的运行里，一次工作区工具调用没有 `tool_use_id`，没法登记成「问过人」：
const MIRROR_DENY_UNMARKED: &str = "The call could not be marked as asked, so it was not run";

/// `task_updated.patch.status` 里表示任务还没结束的取值；其它取值都当作结束。
const TASK_LIVE_STATUSES: &[&str] = &["running", "pending"];

/// 已经结束的任务保留多少个状态：终态之后迟到的 `task_notification`（带最终用量和摘要）还要和它合并。
const MAX_FINISHED_TASKS: usize = 32;

/// `system/notification` 的 `priority`：`low` 是 REPL 里的闲置提示（小贴士之类），CLI 自己也只在没有别的通知时才显示，不转成 `Notice`。
const NOTIFICATION_LOW_PRIORITY: &str = "low";

/// 后台任务的状态：adapter 把 `task_*` 的增量合并成整条快照，每次变化发一条 `Event::Task`（后一条整条取代前一条）。
struct TaskState {
    /// `run_id`：任务被续跑（resume）时 `task_id` 不变、`run_id` 变；比当前小的帧是迟到的上一次运行的，忽略。
    run_id: Option<String>,
    kind: TaskKind,
    tool_id: Option<String>,
    title: String,
    status: TaskStatus,
    usage: Option<TaskUsage>,
    last_tool: Option<String>,
    summary: Option<String>,
    phases: Vec<TaskPhase>,
    agents: Vec<TaskAgent>,
    /// 后台任务才对外发快照。前台任务（`is_backgrounded: false`、`awaited`）只记状态，转到后台（`task_updated.patch.is_backgrounded`）时才开始发。
    announced: bool,
    /// 上一次发出去的快照：内容没变不重发。
    sent: Option<Event>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BlockKind {
    Text,
    Thinking,
    ToolUse,
    Other,
}

struct Block {
    kind: BlockKind,
    started: Instant,
    /// 已经给上层发过东西（才需要发对应的 Done）。
    emitted: bool,
    top_level: bool,
}

struct ToolMeta {
    name: String,
    path: Option<String>,
}

/// 进程退出时的收尾结果。
pub struct Finish {
    pub out: Vec<Out>,
    /// 退出时 turn 还在进行，且不是我们要求的取消——上层应补一个 `Error` 事件。
    pub died_mid_turn: bool,
    /// 退出前我们已经要求了取消（interrupt / shutdown），所以这次退出是预期内的。
    pub cancelled: bool,
}

pub struct Translator {
    cwd: String,
    workspace: Option<anycon_agent_api::WorkspaceParents>,
    /// 镜像运行按审查模式拉起时的共享审查状态。
    review: Option<anycon_agent_api::WorkspaceReview>,
    launch_args: Value,
    started_session_id: Option<String>,
    fork_message: Option<String>,
    rewind_boundary: Value,
    rewind_input: Option<(String, String)>,
    rewinding: bool,
    /// 这个进程在续接一段对话、还没有 `init`，并且没有带 [`process::ALLOW_ACCOUNT_SWITCH`]：这时的失败可能是 CLI 因为换了
    /// 登录账号拒绝续接。
    account_switch_ask: bool,
    file_checkpoints: bool,
    model: Option<String>,
    turn_counter: u64,
    busy: bool,
    /// 当前的 turn 是 CLI 自己开始的（没有 turn 时收到了 `system/init`），不是 `send` 触发的。
    agent_turn: bool,
    /// agent 自己的一轮进行中收到的用户消息，等这一轮的 `result` 之后写进 stdin。
    deferred: Option<Value>,
    /// 被并进用户 turn 的那一轮的用量，加到用户 turn 的 `TurnDone` 上。
    carry: Option<Usage>,
    /// 这个进程的 CLI 支持插话要用的能力（[`INTERJECT_CAPABILITIES`]）。`None` = 还没收到过 `init`。
    can_interject: Option<bool>,
    /// 这一轮的 `init` 到了没有。CLI 开始处理用户消息之后才能插话：更早写进去的消息会和它排在一起，各跑各的一轮。
    init_seen: bool,
    /// `init` 之前收到的插话。
    held_interjections: Vec<(Value, PendingInterjection)>,
    /// 已经写进 stdin、CLI 还没开始处理的插话。
    interjections: Vec<PendingInterjection>,
    /// `result` 到了但还有没开始的插话，正在等 CLI 为它开下一轮：这一轮的结束原因。用量在 `carry` 里。
    awaiting_interjection: Option<TurnDoneReason>,
    /// 还在跑的后台任务的 task_id。
    bg_tasks: HashSet<String>,
    /// 上次通过 `Background` 报告的数目。
    bg_reported: u32,
    cancel_requested: bool,
    prev_total_cost: f64,
    cur_msg_id: String,
    blocks: HashMap<u64, Block>,
    text_streamed: HashSet<String>,
    thinking_streamed: HashSet<String>,
    fallback_done: HashSet<(String, usize)>,
    seen_tool_use: HashSet<String>,
    tools: HashMap<String, ToolMeta>,
    suppressed: HashSet<String>,
    /// 结果已标 `background`、还在后台跑的调用（子 agent、后台命令）和它的类别：等 `task_notification` 补最终结果。
    backgrounded: HashMap<String, ToolCategory>,
    /// `task_started { is_backgrounded: true }` 报过、结果还没到的调用：结果到了标 `background`。
    bg_started: HashSet<String>,
    /// 任务快照的状态，按 `task_id`。
    tasks: HashMap<String, TaskState>,
    /// 已经到终态、状态还留着的任务（旧的在前），超过 [`MAX_FINISHED_TASKS`] 就丢最旧的。
    tasks_done: VecDeque<String>,
    /// 正在发 `Activity { compacting }`（`system/status` 回到 `null` 时才发 `none`）。
    compacting: bool,
    /// 正在发 `Activity { retrying }`（下一次响应开始流式输出时发 `none`）。
    retrying: bool,
    /// `rate_limit_event` 已经通知过的状态：按限额类型记（状态，恢复时间），同一状态同一恢复时间只发一次。
    /// 只管 `Notice` 的去重；`usage_limit` 错误看的是下面的 `limit_now`。
    rate_limit_seen: HashMap<String, (String, Option<u64>)>,
    /// 最近一条 `rate_limit_event` 顶层状态描述的、眼下起限制作用的窗口：`(限额类型, 恢复时间 Unix 秒)`。
    /// 上游的模型里同一时刻只有一个这样的窗口，所以只记最后一条：`rejected` 记下，`allowed` / `allowed_warning` 清掉
    /// （真实录制里 `allowed` 的类型一律是 `five_hour`，按类型记的话 `seven_day` 之类的拒绝永远清不掉）。
    limit_now: Option<(String, Option<u64>)>,
    /// `rate_limit_event` 报过的各个用量窗口：限额类型 → `(已用比例 0–1, 恢复时间 Unix 秒)`。只用来填
    /// `turn_done.usage.limits`。
    usage_windows: HashMap<String, (f64, Option<u64>)>,
    /// 本 turn 里带 `api_error = usage_limit_reached` 的 API 错误消息报告的限额：`(限额类型, 恢复时间 Unix 秒)`。
    api_usage_limit: Option<(Option<String>, Option<u64>)>,
    /// 现在的 Unix 毫秒；测试里换成固定时间。
    now_ms: fn() -> u64,
    /// 已经为它发过 `mcp_server_failed` 的 server（每个进程每个 server 一次）。
    mcp_failed: HashSet<String>,
    /// 本 turn 已经发过的 `notification`（key + 文本）。
    notified: HashSet<(String, String)>,
    /// 最近一次提示过的「fast mode 没有生效」（状态 + 原因）：情况没变就不再提示，恢复生效后清掉。
    fast_mode_noticed: Option<(String, Option<String>)>,
    /// 本 turn 最近一条顶层 assistant 消息的上下文占用（输入 + 缓存读写）。
    context_tokens: Option<u64>,
    /// 本 turn 最近一条顶层 assistant 消息的模型：从 `result.modelUsage` 里挑主模型的依据。
    last_model: Option<String>,
}

/// advisor 工具的名字（`server_tool_use.name`）。
const ADVISOR_TOOL: &str = "advisor";

fn clip_text(s: &str) -> String {
    if s.len() <= MAX_TOOL_OUTPUT_BYTES {
        return s.to_string();
    }
    let mut end = MAX_TOOL_OUTPUT_BYTES;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}\n…[truncated {} bytes]", &s[..end], s.len() - end)
}

fn u64_of(v: &Value, key: &str) -> Option<u64> {
    v.get(key).and_then(Value::as_u64)
}

/// 两轮的用量相加（并进用户 turn 的那一轮 + 用户 turn 本身）。模型取后一轮的。
fn merge_usage(a: Usage, b: Usage) -> Usage {
    fn add<T: std::ops::Add<Output = T>>(x: Option<T>, y: Option<T>) -> Option<T> {
        match (x, y) {
            (Some(x), Some(y)) => Some(x + y),
            (x, y) => x.or(y),
        }
    }
    Usage {
        input_tokens: add(a.input_tokens, b.input_tokens),
        output_tokens: add(a.output_tokens, b.output_tokens),
        cache_read_tokens: add(a.cache_read_tokens, b.cache_read_tokens),
        cache_write_tokens: add(a.cache_write_tokens, b.cache_write_tokens),
        cost_usd: add(a.cost_usd, b.cost_usd),
        duration_ms: a.duration_ms + b.duration_ms,
        model: b.model.or(a.model),
        context_window: b.context_window.or(a.context_window),
        context_tokens: b.context_tokens.or(a.context_tokens),
        limits: if b.limits.is_empty() { a.limits } else { b.limits },
    }
}

fn parse_exit_code(text: &str) -> Option<i32> {
    let rest = text.strip_prefix("Exit code ")?;
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit() || *c == '-').collect();
    digits.parse().ok()
}

/// 后台命令结束通知的 `summary`（`Background command "…" completed (exit code 1)`）里的退出码。
fn summary_exit_code(summary: &str) -> Option<i32> {
    const MARK: &str = "(exit code ";
    let rest = &summary[summary.find(MARK)? + MARK.len()..];
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit() || *c == '-').collect();
    digits.parse().ok()
}

fn plan_status(s: &str) -> PlanStatus {
    match s {
        "completed" => PlanStatus::Completed,
        "in_progress" => PlanStatus::InProgress,
        _ => PlanStatus::Pending,
    }
}

/// 非空字符串字段。
fn non_empty<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key).and_then(Value::as_str).filter(|s| !s.is_empty())
}

fn u32_field(v: &Value, key: &str) -> Option<u32> {
    v.get(key).and_then(Value::as_u64).and_then(|n| u32::try_from(n).ok())
}

/// 摘要类文字（任务摘要、错误信息）在 adapter 这一层保留的上限；daemon 还会按规格再截一次。
const MAX_SUMMARY_CHARS: usize = 8 * 1024;

/// 按字符数截断（落在字符边界上），超出的补 `…`。
fn clip_chars(s: &str, max: usize) -> String {
    match s.char_indices().nth(max) {
        Some((end, _)) => format!("{}…", &s[..end]),
        None => s.to_string(),
    }
}

/// `task_progress` / `task_notification` 的 `usage`。
fn task_usage(u: &Value) -> Option<TaskUsage> {
    if !u.is_object() {
        return None;
    }
    Some(TaskUsage {
        total_tokens: u64_of(u, "total_tokens"),
        tool_calls: u64_of(u, "tool_uses"),
        duration_ms: u64_of(u, "duration_ms"),
    })
}

/// `task_updated.patch.status` → 任务状态。`pending` / `running` / `paused` 都还没结束；不认识的取值按「被取消」处理
/// （后台任务计数同样把它们当作已结束）。
fn task_status_of_patch(s: &str) -> TaskStatus {
    match s {
        "pending" | "running" | "paused" => TaskStatus::Running,
        "completed" => TaskStatus::Completed,
        "failed" => TaskStatus::Failed,
        _ => TaskStatus::Cancelled,
    }
}

/// workflow 里一个 agent 的条目（`workflow_progress[]` 里 `type = workflow_agent`）。字段含义取自 CLI 2.1.308 二进制里的 schema 和它自己的进度统计：
/// `state`：`start` 带 `queuedAt` 而没有 `startedAt` = 还在排队（并发上限、等限额恢复），有 `startedAt` 才算在跑；`progress` = 在跑（带最新用量）；
/// `done`；`error`（`skipped` = 被用户跳过，其余是失败，`blocked` = 被安全分类器拦下）。schema 之外的 `state` 整条丢掉（CLI 自己的消费端也这样）。
fn parse_workflow_agent(e: &Value) -> Option<TaskAgent> {
    let index = u32_field(e, "index")?;
    let present = |k: &str| e.get(k).is_some_and(|v| !v.is_null());
    let state = match e["state"].as_str()? {
        "start" if present("queuedAt") && !present("startedAt") => TaskAgentState::Queued,
        "start" | "progress" => TaskAgentState::Running,
        "done" => TaskAgentState::Done,
        "error" if e["skipped"].as_bool() == Some(true) => TaskAgentState::Skipped,
        "error" => TaskAgentState::Failed,
        _ => return None,
    };
    Some(TaskAgent {
        index,
        label: non_empty(e, "label").map(str::to_string).unwrap_or_else(|| format!("agent {index}")),
        state,
        phase_index: u32_field(e, "phaseIndex"),
        model: non_empty(e, "model").map(str::to_string),
        tokens: u64_of(e, "tokens"),
        tool_calls: u64_of(e, "toolCalls"),
        duration_ms: u64_of(e, "durationMs"),
        last_tool: non_empty(e, "lastToolName").map(str::to_string),
        error: non_empty(e, "error").map(|m| clip_chars(m, MAX_SUMMARY_CHARS)),
        attempt: u32_field(e, "attempt"),
        cached: (e["cached"].as_bool() == Some(true)).then_some(true),
    })
}

/// `task_progress.workflow_progress`（全量数组）→ 阶段和 agent，各按 `index` 升序。
fn parse_workflow_progress(items: &[Value]) -> (Vec<TaskPhase>, Vec<TaskAgent>) {
    let mut phases: BTreeMap<u32, String> = BTreeMap::new();
    let mut agents: BTreeMap<u32, TaskAgent> = BTreeMap::new();
    for item in items {
        match item["type"].as_str() {
            Some("workflow_phase") => {
                if let (Some(index), Some(title)) = (u32_field(item, "index"), item["title"].as_str()) {
                    phases.insert(index, title.to_string());
                }
            }
            Some("workflow_agent") => {
                if let Some(a) = parse_workflow_agent(item) {
                    // agent 指向的阶段没有 `workflow_phase` 条目（脚本里的 `phase()` 没写进 `meta.phases`）：用它自带的阶段名补上
                    if let (Some(pi), Some(title)) = (a.phase_index, non_empty(item, "phaseTitle")) {
                        phases.entry(pi).or_insert_with(|| title.to_string());
                    }
                    agents.insert(a.index, a);
                }
            }
            _ => {}
        }
    }
    (phases.into_iter().map(|(index, title)| TaskPhase { index, title }).collect(), agents.into_values().collect())
}

/// 提示类事件的构造。
fn notice_event(code: &str, level: NoticeLevel, message: impl Into<String>) -> Event {
    Event::Notice {
        code: code.to_string(),
        level,
        message: message.into(),
        model_from: None,
        model_to: None,
        resets_at_ms: None,
    }
}

/// 「fast mode 开着但没有生效」的提示（code、级别、文字）。`reason` 是 `fast_mode_disabled_reason`，取值见 Agent SDK 的
/// `FastModeDisabledReason`。还没有结论的（`pending`）和这个进程没带 `fastMode` 启动的（`sdk_opt_in_required`：刚改了设置、
/// 等着重启）没有可说的，返回 `None`。
fn fast_mode_notice(state: &str, reason: Option<&str>) -> Option<(&'static str, NoticeLevel, String)> {
    let warning = NoticeLevel::Warning;
    let off = |why: &str| Some(("fast_mode_off", warning, format!("Fast mode is on but not in effect: {why}.")));
    match (state, reason) {
        ("cooldown", _) => Some((
            "fast_mode_cooldown",
            NoticeLevel::Info,
            "Fast mode is paused after reaching its rate limit. Claude runs at standard speed until it resumes.".into(),
        )),
        ("off", Some("pending" | "sdk_opt_in_required")) => None,
        ("off", Some("extra_usage_disabled")) => Some((
            "fast_mode_extra_usage",
            warning,
            "Fast mode is on but not in effect: usage credits (extra usage) are off for this Claude account.".into(),
        )),
        // 没有原因 = 账号这边没有障碍，剩下的是模型
        ("off", None) => Some((
            "fast_mode_unsupported",
            warning,
            "Fast mode is on but not in effect: the current model may not support it.".into(),
        )),
        ("off", Some(reason)) => match reason {
            "free" => off("it needs a paid Claude subscription"),
            "preference" => off("your organization has turned it off"),
            "network_error" => off("Claude Code could not check its availability because of a network error"),
            "not_first_party" => off("it is not available with this API provider"),
            "disabled_by_env" => off("an environment variable on the node turns it off"),
            "model_not_allowed" => off("your organization does not allow a model that supports it"),
            _ => off("Claude Code did not give a known reason"),
        },
        _ => None,
    }
}

/// 审查器理由写进提示时的字节上限。
const REVIEW_REASON_MAX: usize = 500;

/// 现在的 Unix 毫秒。
fn system_now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

/// `rateLimitType` → 限额范围。只有 CLI 明确区分的才报：`seven_day_opus` / `seven_day_sonnet` 是单个模型系列的周窗口，
/// `five_hour`、`seven_day`、`overage` 这些是账号级的；不认识的类型不猜。
fn limit_scope(kind: &str) -> Option<LimitScope> {
    match kind {
        "seven_day_opus" | "seven_day_sonnet" => Some(LimitScope::Model),
        "five_hour" | "seven_day" | "seven_day_overage_included" | "overage" => Some(LimitScope::Account),
        _ => None,
    }
}

/// 限额类型 → `(窗口长度分钟, 只对它计的模型系列)`。只认上游明确是时间窗口的类型；`overage` 这类不是窗口的、
/// 不认识的类型不报。
fn usage_window_kind(kind: &str) -> Option<(u64, Option<&'static str>)> {
    match kind {
        "five_hour" => Some((300, None)),
        "seven_day" => Some((10_080, None)),
        "seven_day_opus" => Some((10_080, Some("opus"))),
        "seven_day_sonnet" => Some((10_080, Some("sonnet"))),
        _ => None,
    }
}

/// 限额类型 → 给人看的窗口名。
fn rate_limit_window(kind: Option<&str>) -> &str {
    match kind {
        Some("five_hour") => "5-hour",
        Some("seven_day") => "weekly",
        Some("seven_day_opus") => "weekly Opus",
        Some("seven_day_sonnet") => "weekly Sonnet",
        Some("seven_day_overage_included") => "weekly",
        Some("overage") => "overage",
        Some(other) => other,
        None => "usage",
    }
}

/// 图片 block 里的 base64 不放进事件（一张图可能有几 MiB，事件要进库、进历史页、被所有设备拉）：
/// 保留 block 的结构和 `media_type`，`source.data` 换成一句说明。其它 block 原样。
fn redact_image(block: &Value) -> Value {
    let mut b = block.clone();
    if b["type"] == "image" {
        if let Some(len) = b["source"]["data"].as_str().map(str::len) {
            b["source"]["data"] = Value::String(format!("[omitted: {len} bytes of base64]"));
        }
    }
    b
}

/// 工具结果的 `content`：字符串，或 `[{type:"text",text}…]`（也可能夹图片，图片的 base64 会被去掉，见 [`redact_image`]）。
/// 返回 `(放进事件的 output, 纯文本)`；纯文本只含 text block。
fn tool_output(content: &Value) -> (Value, String) {
    match content {
        Value::String(s) => (Value::String(clip_text(s)), s.clone()),
        Value::Array(blocks) => {
            let texts: Vec<&str> =
                blocks.iter().filter_map(|b| if b["type"] == "text" { b["text"].as_str() } else { None }).collect();
            let joined = texts.join("\n");
            if blocks.iter().all(|b| b["type"] == "text") {
                (Value::String(clip_text(&joined)), joined)
            } else {
                (Value::Array(blocks.iter().map(redact_image).collect()), joined)
            }
        }
        Value::Null => (Value::String(String::new()), String::new()),
        other => (other.clone(), other.to_string()),
    }
}

fn unified_diff(cwd: &str, path: &str, hunks: &[Value]) -> String {
    let rel = path.strip_prefix(cwd).map(|r| r.trim_start_matches('/')).unwrap_or_else(|| path.trim_start_matches('/'));
    let mut s = format!("--- a/{rel}\n+++ b/{rel}\n");
    for h in hunks {
        s.push_str(&format!(
            "@@ -{},{} +{},{} @@\n",
            u64_of(h, "oldStart").unwrap_or(0),
            u64_of(h, "oldLines").unwrap_or(0),
            u64_of(h, "newStart").unwrap_or(0),
            u64_of(h, "newLines").unwrap_or(0),
        ));
        for l in h.get("lines").and_then(Value::as_array).into_iter().flatten() {
            if let Some(l) = l.as_str() {
                s.push_str(l);
                s.push('\n');
            }
        }
    }
    clip_text(&s)
}

fn created_diff(cwd: &str, path: &str, content: &str) -> String {
    let rel = path.strip_prefix(cwd).map(|r| r.trim_start_matches('/')).unwrap_or_else(|| path.trim_start_matches('/'));
    let n = content.lines().count();
    let mut s = format!("--- /dev/null\n+++ b/{rel}\n@@ -0,0 +1,{n} @@\n");
    for l in content.lines() {
        s.push('+');
        s.push_str(l);
        s.push('\n');
    }
    clip_text(&s)
}

impl Translator {
    /// `started_session_id`：spawn 时已经告诉上层的 agent 会话 id（`--session-id` / `--resume`），
    /// `system/init` 带同一个 id 就不重复发 `Started`（`launch_args.conversation_started` 为 false 时的第一条 init 例外，也会发）。
    pub fn new(cwd: impl Into<String>, launch_args: Value, started_session_id: Option<String>) -> Self {
        let rewind_boundary = launch_args[super::process::FORK_MESSAGE].clone();
        Self {
            cwd: cwd.into(),
            workspace: None,
            review: None,
            launch_args,
            started_session_id,
            fork_message: None,
            rewind_boundary,
            rewind_input: None,
            rewinding: false,
            account_switch_ask: false,
            file_checkpoints: true,
            model: None,
            turn_counter: 0,
            busy: false,
            agent_turn: false,
            deferred: None,
            carry: None,
            can_interject: None,
            init_seen: false,
            held_interjections: Vec::new(),
            interjections: Vec::new(),
            awaiting_interjection: None,
            bg_tasks: HashSet::new(),
            bg_reported: 0,
            cancel_requested: false,
            prev_total_cost: 0.0,
            cur_msg_id: String::new(),
            blocks: HashMap::new(),
            text_streamed: HashSet::new(),
            thinking_streamed: HashSet::new(),
            fallback_done: HashSet::new(),
            seen_tool_use: HashSet::new(),
            tools: HashMap::new(),
            suppressed: HashSet::new(),
            backgrounded: HashMap::new(),
            bg_started: HashSet::new(),
            tasks: HashMap::new(),
            tasks_done: VecDeque::new(),
            compacting: false,
            retrying: false,
            rate_limit_seen: HashMap::new(),
            limit_now: None,
            usage_windows: HashMap::new(),
            api_usage_limit: None,
            now_ms: system_now_ms,
            mcp_failed: HashSet::new(),
            notified: HashSet::new(),
            fast_mode_noticed: None,
            context_tokens: None,
            last_model: None,
        }
    }

    /// `set_settings` 改了启动参数之后更新：之后因 `system/init` 带出新会话 id 而发的 `Started` 要带最新的 `launch_args`，
    /// 当前的 `launch_args`（含翻译器自己维护的 `conversation_started`）：`Started` 和 `resume_handle()` 都以它为准。
    pub fn launch_args(&self) -> &Value {
        &self.launch_args
    }

    /// `set_settings` 改了启动参数之后更新：之后因 `system/init` 带出新会话 id 而发的 `Started` 要带最新的 `launch_args`，
    /// 否则 daemon 存下的快照里还是被清除之前的值（resume 路径不读它，但快照不该过期）。
    /// 私有标记 `conversation_started` 由翻译器自己维护（见 `on_init`），新的 `launch_args` 不会把它改回去。
    pub fn set_launch_args(&mut self, mut launch_args: Value) {
        if let Some(obj) = launch_args.as_object_mut() {
            for key in [MARKER, super::process::FORK_MESSAGE, super::process::CHECKPOINT_FROM_START] {
                if let Some(value) = self.launch_args.get(key) {
                    obj.insert(key.into(), value.clone());
                }
            }
        }
        self.launch_args = launch_args;
    }

    /// 换掉墙上时钟（过滤已过去的恢复时间用），测试注入固定时间。
    pub fn with_clock(mut self, now_ms: fn() -> u64) -> Self {
        self.now_ms = now_ms;
        self
    }

    pub(super) fn set_account_switch_ask(&mut self, ask: bool) {
        self.account_switch_ask = ask;
    }

    /// `text`（`result` 的错误文字或 stderr）是不是 CLI 因为换了登录账号拒绝续接。没有结构化的原因可认，只能看它有没有让人加
    /// 那个参数。只在 `init` 之前认：之后的文字可能是模型写的。
    pub(super) fn asks_account_switch(&self, text: &str) -> bool {
        self.account_switch_ask && text.contains(process::ALLOW_ACCOUNT_SWITCH)
    }

    pub(super) fn set_rewind_context(&mut self, empty: bool, rewinding: bool, file_checkpoints: bool) {
        if empty {
            self.rewind_boundary = Value::Bool(false);
        }
        self.rewinding = rewinding;
        self.file_checkpoints = file_checkpoints;
    }

    fn advance_rewind_boundary(&mut self) {
        if let Some(uuid) = &self.fork_message {
            self.rewind_boundary = Value::String(uuid.clone());
        } else if self.rewind_boundary == false {
            // 没有 assistant 的首轮可能已落盘，无法再当作已知的空前缀。
            self.rewind_boundary = Value::Null;
        }
    }

    pub(super) fn submit_user_message_with_rewind(&mut self, msg: Value, message_id: String, uuid: String) -> UserTurn {
        let turn = self.submit_user_message(msg);
        if !matches!(turn, UserTurn::Busy) {
            self.rewind_input = Some((message_id, uuid));
        }
        turn
    }

    fn confirm_rewind(&mut self, out: &mut Vec<Out>) {
        if let Some(sid) = self.started_session_id.as_ref().filter(|_| self.rewinding) {
            self.rewinding = false;
            out.push(Out::Event(AgentEvent::RewindApplied {
                resume: ResumeHandle { agent_session_id: sid.clone(), launch_args: self.launch_args.clone() },
            }));
        }
    }

    /// `send` 之前调用：开始新 turn。
    pub fn begin_turn(&mut self) {
        self.turn_counter += 1;
        self.busy = true;
        self.agent_turn = false;
        self.cancel_requested = false;
        self.init_seen = false;
        self.reset_turn_tables();
    }

    /// 现在能不能插话（读附件之前先问）。取消已经发出、有暂存的用户消息、CLI 不支持时都不能。
    pub fn accepts_interjection(&self) -> bool {
        self.busy && !self.cancel_requested && self.deferred.is_none() && self.can_interject != Some(false)
    }

    /// 插话：把消息登记下来，等 `command_lifecycle` 说它进了模型的上下文。CLI 在两次模型请求之间（工具结果之后）取走它；
    /// 模型已经没有下一步时取不走，CLI 会在 `result` 之后为它单独跑一轮，那一轮也归当前这个 turn（见 `on_result`）。
    pub fn submit_interjection(&mut self, msg: Value, message_id: String, uuid: String) -> Interjection {
        if !self.accepts_interjection() {
            return Interjection::TurnEnded;
        }
        let pending = PendingInterjection { uuid, message_id };
        if self.init_seen {
            self.interjections.push(pending);
            Interjection::Write(msg)
        } else {
            self.held_interjections.push((msg, pending));
            Interjection::Held
        }
    }

    /// 有没有已经写给 CLI、还没开始处理的插话：取消时要让 CLI 一起丢掉，否则它会接着为它们开新的一轮。
    pub fn has_queued_interjections(&self) -> bool {
        !self.interjections.is_empty()
    }

    /// 用户消息要开 turn（`send`）：没有 turn 在跑就开新 turn，返回 [`UserTurn::Write`]；CLI 自己开的一轮正在跑就暂存
    /// （[`UserTurn::Deferred`]）——这时写进 stdin 的话，CLI 会把它排到这一轮之后，先到的是这一轮的 `result`，会被当成
    /// 用户这个 turn 的结束；其它情况 [`UserTurn::Busy`]。
    pub fn submit_user_message(&mut self, msg: Value) -> UserTurn {
        if !self.busy {
            self.begin_turn();
            return UserTurn::Write(msg);
        }
        if self.agent_turn && self.deferred.is_none() {
            self.deferred = Some(msg);
            return UserTurn::Deferred;
        }
        UserTurn::Busy
    }

    /// [`Translator::submit_user_message`] 会不会返回 [`UserTurn::Busy`]（读附件之前先问，忙的时候不读文件）。
    pub fn would_refuse_user_message(&self) -> bool {
        self.busy && !(self.agent_turn && self.deferred.is_none())
    }

    /// 新 turn 开始时清掉按消息去重的表，长期保活的会话里不会无限增长。工具调用的表只在没有后台任务时清：
    /// 后台 subagent 的工具调用会跨 turn（调用在上一轮，结果在这一轮），清掉就丢了结果要用的工具名和路径。
    fn reset_turn_tables(&mut self) {
        self.fork_message = None;
        self.blocks.clear();
        self.text_streamed.clear();
        self.thinking_streamed.clear();
        self.fallback_done.clear();
        self.compacting = false;
        self.retrying = false;
        self.notified.clear();
        self.context_tokens = None;
        self.last_model = None;
        self.api_usage_limit = None;
        if self.bg_tasks.is_empty() {
            self.seen_tool_use.clear();
            self.tools.clear();
            self.suppressed.clear();
            self.bg_started.clear();
        }
    }

    /// 我们发出了 interrupt（或要关闭进程）：此后 `result` 按 cancelled 算。
    pub fn mark_cancel_requested(&mut self) {
        if self.busy {
            self.cancel_requested = true;
            // 还没写给 CLI 的插话不再写。daemon 在 turn 收尾时给它们标「送达不确定」
            self.held_interjections.clear();
        }
    }

    pub fn is_busy(&self) -> bool {
        self.busy
    }

    pub fn turn_id(&self) -> u64 {
        self.turn_counter
    }

    pub fn model(&self) -> Option<&str> {
        self.model.as_deref()
    }

    pub fn feed_line(&mut self, line: &str) -> Vec<Out> {
        let line = line.trim();
        if !line.starts_with('{') {
            return Vec::new();
        }
        match serde_json::from_str::<Value>(line) {
            Ok(v) => self.feed(&v),
            Err(e) => {
                tracing::debug!(error = %e, "claude: ignoring malformed JSON line");
                Vec::new()
            }
        }
    }

    pub fn feed(&mut self, v: &Value) -> Vec<Out> {
        let mut out = Vec::new();
        match v.get("type").and_then(Value::as_str) {
            Some("system") => self.on_system(v, &mut out),
            Some("stream_event") => self.on_stream_event(v, &mut out),
            Some("assistant") => self.on_assistant(v, &mut out),
            Some("user") => self.on_user(v, &mut out),
            Some("result") => self.on_result(v, &mut out),
            Some("control_request") => self.on_control_request(v, &mut out),
            Some("control_response") => self.on_control_response(v, &mut out),
            Some("control_cancel_request") => {
                if let Some(id) = v.get("request_id").and_then(Value::as_str) {
                    out.push(Out::ControlCancel { request_id: id.to_string() });
                }
            }
            Some("rate_limit_event") => self.on_rate_limit(v, &mut out),
            Some("command_lifecycle") => self.on_command_lifecycle(v, &mut out),
            _ => {}
        }
        out
    }

    /// stdout 关闭（进程退出）时调用。
    pub fn finish(&mut self) -> Finish {
        let mut out = Vec::new();
        let mut died = false;
        let cancelled = self.cancel_requested;
        // 暂存的用户消息不会再有机会写进去了；后台任务随进程一起没了（daemon 在进程退出时自己清零）
        self.deferred = None;
        self.carry = None;
        self.held_interjections.clear();
        self.interjections.clear();
        self.awaiting_interjection = None;
        self.agent_turn = false;
        self.bg_tasks.clear();
        // 任务随进程一起没了；daemon 在进程退出时给还没到终态的任务补 `cancelled` 快照
        self.tasks.clear();
        self.tasks_done.clear();
        if self.busy {
            if self.cancel_requested {
                self.busy = false;
                out.push(Out::Event(AgentEvent::Event(Event::TurnDone {
                    turn_id: self.turn_counter,
                    reason: TurnDoneReason::Cancelled,
                    usage: None,
                })));
            } else {
                died = true;
                self.busy = false;
            }
        }
        Finish { out, died_mid_turn: died, cancelled }
    }

    fn push(out: &mut Vec<Out>, e: Event) {
        out.push(Out::Event(AgentEvent::Event(e)));
    }

    // ---------- system ----------

    fn on_system(&mut self, v: &Value, out: &mut Vec<Out>) {
        match v.get("subtype").and_then(Value::as_str) {
            Some("init") => self.on_init(v, out),
            // 全量列表，以它为准
            Some("background_tasks_changed") => {
                self.bg_tasks = v["tasks"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|t| t["task_id"].as_str().map(str::to_string))
                    .collect();
                self.report_background(out);
            }
            Some("task_started") => {
                self.on_task_started(v, out);
                if v["is_backgrounded"].as_bool() == Some(true) {
                    if let Some(tool_id) = v["tool_use_id"].as_str() {
                        self.bg_started.insert(tool_id.to_string());
                    }
                    if let Some(id) = v["task_id"].as_str() {
                        self.bg_tasks.insert(id.to_string());
                        self.report_background(out);
                    }
                }
            }
            Some("task_progress") => self.on_task_progress(v, out),
            Some("task_notification") => {
                // 任务快照先到终态；后台调用的最终结果再补上，最后报任务数的变化
                self.on_task_finished(v, out);
                self.on_task_notification(v, out);
                if let Some(id) = v["task_id"].as_str() {
                    self.bg_tasks.remove(id);
                    self.report_background(out);
                }
            }
            Some("task_updated") => {
                self.on_task_updated(v, out);
                let ended = v["patch"]["status"].as_str().is_some_and(|s| !TASK_LIVE_STATUSES.contains(&s));
                if let (true, Some(id)) = (ended, v["task_id"].as_str()) {
                    self.bg_tasks.remove(id);
                    self.report_background(out);
                }
            }
            Some("api_retry") => self.on_api_retry(v, out),
            Some("status") => self.on_status(v, out),
            Some("compact_boundary") => self.on_compact_boundary(v, out),
            Some("notification") => self.on_notification(v, out),
            Some("informational") => self.on_informational(v, out),
            Some("local_command_output") => {
                if let Some(text) = v["content"].as_str() {
                    self.command_output(text, NoticeLevel::Info, out);
                }
            }
            Some(
                "model_fallback" | "model_refusal_fallback" | "model_refusal_no_fallback" | "model_consent_fallback",
            ) => self.on_model_fallback(v, out),
            Some("permission_denied") => self.on_permission_denied(v, out),
            Some("hook_response") => self.on_hook_response(v, out),
            _ => {}
        }
    }

    fn report_background(&mut self, out: &mut Vec<Out>) {
        let n = u32::try_from(self.bg_tasks.len()).unwrap_or(u32::MAX);
        if n != self.bg_reported {
            self.bg_reported = n;
            out.push(Out::Event(AgentEvent::Background { tasks: n }));
        }
    }

    fn on_init(&mut self, v: &Value, out: &mut Vec<Out>) {
        self.account_switch_ask = false;
        // `init` 只在 CLI 开始处理一轮时发（第一条用户消息之前不发）。没有 turn 在跑却来了 init：CLI 自己开始了一轮
        // （后台任务结束后处理结果），它同样以 `result` 结束
        if !self.busy {
            self.turn_counter += 1;
            self.busy = true;
            self.agent_turn = true;
            self.cancel_requested = false;
            self.reset_turn_tables();
            out.push(Out::Event(AgentEvent::TurnStarted));
        }
        self.init_seen = true;
        self.awaiting_interjection = None;
        let has = |cap: &str| v["capabilities"].as_array().is_some_and(|caps| caps.iter().any(|c| c == cap));
        let can_interject = INTERJECT_CAPABILITIES.into_iter().all(has);
        self.can_interject = Some(can_interject);
        for (msg, pending) in std::mem::take(&mut self.held_interjections) {
            if can_interject {
                self.interjections.push(pending);
                out.push(Out::Reply(msg));
            } else {
                // 探测之后 CLI 换成了更老的版本：写进去就没法知道它什么时候被处理。daemon 在 turn 收尾时标「送达不确定」
                tracing::warn!("claude: this CLI does not report message lifecycles, an interjection was dropped");
            }
        }
        if let Some(m) = v.get("model").and_then(Value::as_str) {
            self.model = Some(m.to_string());
        }
        // 账号或模型不支持 auto 时 CLI 退回手动模式，此时审查器不存在：撤销确认，调用都按未审查处理。
        if let Some(review) = &self.review {
            if v.get("permissionMode").and_then(Value::as_str) == Some("auto") {
                review.confirm();
            } else {
                review.revoke();
            }
        }
        // CLI 第一次为这个会话 id 发 `init`：对话从此存在，记下来让 daemon 落库（之后 `--resume` 才有东西可接）
        // 只在真的发出 `Started` 时才翻：没带 `session_id` 的 init 不发 `Started`，翻了 daemon 的库里就永远是 false
        let first_init = self.launch_args.get(MARKER) == Some(&Value::Bool(false));
        if let Some(sid) = v.get("session_id").and_then(Value::as_str) {
            let previous_point =
                self.launch_args.as_object_mut().and_then(|args| args.remove(super::process::FORK_MESSAGE));
            if first_init || self.started_session_id.as_deref() != Some(sid) {
                if first_init {
                    self.launch_args[MARKER] = Value::Bool(true);
                }
                self.started_session_id = Some(sid.to_string());
                out.push(Out::Event(AgentEvent::Started {
                    resume: ResumeHandle { agent_session_id: sid.to_string(), launch_args: self.launch_args.clone() },
                }));
            } else if previous_point.is_some() {
                out.push(Out::Event(AgentEvent::ResumeUpdated {
                    resume: ResumeHandle { agent_session_id: sid.to_string(), launch_args: self.launch_args.clone() },
                }));
            }
        }
        self.on_mcp_servers(v, out);
    }

    /// `command_lifecycle`：CLI 对每条带 `uuid` 的用户消息报 `queued` → `started` → `completed`，被丢掉的是 `cancelled`。
    /// 只看我们登记过的插话；开 turn 的那条消息也有这些帧，忽略。
    fn on_command_lifecycle(&mut self, v: &Value, out: &mut Vec<Out>) {
        let Some(uuid) = v["command_uuid"].as_str() else { return };
        let Some(at) = self.interjections.iter().position(|i| i.uuid == uuid) else { return };
        match v["state"].as_str() {
            None | Some("queued") => {}
            Some("started" | "completed") => {
                let read = self.interjections.remove(at);
                self.awaiting_interjection = None;
                out.push(Out::Event(AgentEvent::InterjectionRead { message_id: read.message_id }));
            }
            Some(_) => {
                self.interjections.remove(at);
                // 它是 CLI 接下来那一轮的唯一理由：没有它就不会再有 `result`，turn 在这里收尾
                if self.interjections.is_empty() {
                    if let Some(reason) = self.awaiting_interjection.take() {
                        let reason = if self.cancel_requested { TurnDoneReason::Cancelled } else { reason };
                        let usage = self.carry.take().unwrap_or_default();
                        self.end_turn(reason, usage, out);
                    }
                }
            }
        }
    }

    /// 后台任务结束（`completed` / `failed` / `stopped` / `killed`）。只认我们标过 `background` 的调用：
    /// 前台子 agent 也会发这个通知，它的结果已经发过了。`failed`、退出码非 0 算错误，被停掉的不算。
    fn on_task_notification(&mut self, v: &Value, out: &mut Vec<Out>) {
        let Some(id) = v.get("tool_use_id").and_then(Value::as_str) else { return };
        self.bg_started.remove(id);
        let Some(category) = self.backgrounded.remove(id) else { return };
        let summary = v["summary"].as_str().unwrap_or("");
        let mut detail = ToolResultDetail::default();
        match category {
            ToolCategory::Subagent => detail.total_tokens = u64_of(&v["usage"], "total_tokens"),
            ToolCategory::Shell => detail.exit_code = summary_exit_code(summary),
            _ => {}
        }
        let is_error = v["status"].as_str() == Some("failed") || detail.exit_code.is_some_and(|c| c != 0);
        Self::push(
            out,
            Event::ToolResult {
                id: id.to_string(),
                output: json!(clip_text(summary)),
                is_error,
                detail: if detail == ToolResultDetail::default() { None } else { Some(detail) },
            },
        );
    }

    // ---------- 后台任务快照（Event::Task） ----------

    /// `task_type` → 任务种类。没有 `task_type` 的老 CLI：带 `workflow_name` 的是 workflow，带 `subagent_type` 的是子 agent。
    fn task_kind(v: &Value) -> TaskKind {
        match v["task_type"].as_str() {
            Some("local_workflow") => TaskKind::Workflow,
            Some("local_agent") => TaskKind::Subagent,
            Some("local_bash") => TaskKind::Shell,
            Some(_) => TaskKind::Other,
            None if non_empty(v, "workflow_name").is_some() => TaskKind::Workflow,
            None if non_empty(v, "subagent_type").is_some() => TaskKind::Subagent,
            None => TaskKind::Other,
        }
    }

    /// 这一帧是不是上一次运行的迟到帧：任务续跑后 `task_id` 不变、`run_id` 变大（字符串比较，CLI 保证按开始顺序递增）。
    fn is_late_frame(&self, id: &str, v: &Value) -> bool {
        match (self.tasks.get(id).and_then(|t| t.run_id.as_deref()), v["run_id"].as_str()) {
            (Some(cur), Some(frame)) => frame < cur,
            _ => false,
        }
    }

    /// `task_started`：（重新）建立这个任务的状态。`skip_transcript` / `ambient` 的杂务不进界面；前台任务只记状态，不发快照。
    fn on_task_started(&mut self, v: &Value, out: &mut Vec<Out>) {
        let Some(id) = v["task_id"].as_str() else { return };
        if v["skip_transcript"].as_bool() == Some(true) || v["ambient"].as_bool() == Some(true) {
            return;
        }
        if self.is_late_frame(id, v) {
            return;
        }
        let kind = Self::task_kind(v);
        let description = non_empty(v, "description");
        let name = non_empty(v, "workflow_name");
        let title = match kind {
            TaskKind::Workflow => name.or(description),
            _ => description.or(name),
        }
        .unwrap_or("Background task");
        // workflow 的标题是脚本里起的名字，`description`（`meta.description`）是一句话说明，放进摘要
        let summary = description.filter(|d| *d != title).map(|d| clip_chars(d, MAX_SUMMARY_CHARS));
        let foreground = v["is_backgrounded"].as_bool() == Some(false) || v["awaited"].as_bool() == Some(true);
        self.tasks_done.retain(|x| x != id);
        self.tasks.insert(
            id.to_string(),
            TaskState {
                run_id: v["run_id"].as_str().map(str::to_string),
                kind,
                tool_id: non_empty(v, "tool_use_id").map(str::to_string),
                title: title.to_string(),
                status: TaskStatus::Running,
                usage: None,
                last_tool: None,
                summary,
                phases: Vec::new(),
                agents: Vec::new(),
                announced: !foreground,
                sent: None,
            },
        );
        self.emit_task(id, out);
    }

    /// `task_progress`：用量、最近的工具、进度摘要；workflow 另带 `workflow_progress`（全量数组，没带的帧沿用上一份）。
    fn on_task_progress(&mut self, v: &Value, out: &mut Vec<Out>) {
        let Some(id) = v["task_id"].as_str() else { return };
        if self.is_late_frame(id, v) {
            return;
        }
        let Some(st) = self.tasks.get_mut(id) else { return };
        if st.status.is_terminal() {
            return;
        }
        if let Some(u) = task_usage(&v["usage"]) {
            st.usage = Some(u);
        }
        let workflow = st.kind == TaskKind::Workflow;
        // workflow 的 `last_tool_name` 是最近有动静的那个 agent 的名字，不是工具：它的工具在各个 agent 条目里
        if let (false, Some(t)) = (workflow, non_empty(v, "last_tool_name")) {
            st.last_tool = Some(clip_chars(t, MAX_SUMMARY_CHARS));
        }
        // `summary` 是 agent 给的一句话进度；子 agent 没有它时 `description` 是当前在做的事（如 `Editing src/lib.rs`）
        let line = non_empty(v, "summary").or(if workflow { None } else { non_empty(v, "description") });
        if let Some(line) = line.filter(|l| *l != st.title) {
            st.summary = Some(clip_chars(line, MAX_SUMMARY_CHARS));
        }
        if let Some(items) = v["workflow_progress"].as_array() {
            let (phases, agents) = parse_workflow_progress(items);
            st.phases = phases;
            st.agents = agents;
        }
        self.emit_task(id, out);
    }

    /// `task_updated`：`patch.status` 进终态，`patch.is_backgrounded` 把前台任务转成后台任务。
    fn on_task_updated(&mut self, v: &Value, out: &mut Vec<Out>) {
        let Some(id) = v["task_id"].as_str() else { return };
        if self.is_late_frame(id, v) {
            return;
        }
        let patch = &v["patch"];
        let Some(st) = self.tasks.get_mut(id) else { return };
        if st.status.is_terminal() {
            return;
        }
        if patch["is_backgrounded"].as_bool() == Some(true) {
            st.announced = true;
        }
        if let Some(status) = patch["status"].as_str().map(task_status_of_patch) {
            st.status = status;
            if let (TaskStatus::Failed, Some(e)) = (status, non_empty(patch, "error")) {
                st.summary = Some(clip_chars(e, MAX_SUMMARY_CHARS));
            }
        }
        self.emit_task(id, out);
        self.retire_task(id);
    }

    /// `task_notification`：任务结束（`completed` / `failed` / `stopped`），带最终用量和摘要。`task_updated` 通常先到，
    /// 这里把用量和摘要并进去再发一次；两者的终态不一致时以先到的为准（和 CLI 自己的消费端一样）。
    fn on_task_finished(&mut self, v: &Value, out: &mut Vec<Out>) {
        let Some(id) = v["task_id"].as_str() else { return };
        if self.is_late_frame(id, v) {
            return;
        }
        let Some(st) = self.tasks.get_mut(id) else { return };
        let status = match v["status"].as_str() {
            Some("completed") => TaskStatus::Completed,
            Some("failed") => TaskStatus::Failed,
            _ => TaskStatus::Cancelled,
        };
        if st.status.is_terminal() && st.status != status {
            return;
        }
        st.status = status;
        if let Some(u) = task_usage(&v["usage"]) {
            st.usage = Some(u);
        }
        // 子 agent / 后台命令的通知摘要就是它的结果（`Background command "…" completed (exit code 0)`）；
        // workflow 正常结束时只有一句 `Dynamic workflow "…" completed`，不如开头那句 `meta.description` 有用，失败 / 被停时才换成通知的
        let informative = !(st.kind == TaskKind::Workflow && status == TaskStatus::Completed);
        if let (true, Some(sum)) = (informative, non_empty(v, "summary")) {
            st.summary = Some(clip_chars(sum, MAX_SUMMARY_CHARS));
        }
        self.emit_task(id, out);
        self.retire_task(id);
    }

    /// 发这个任务的快照（后台任务才发；和上一次发出去的一样就不发）。
    fn emit_task(&mut self, id: &str, out: &mut Vec<Out>) {
        let Some(st) = self.tasks.get_mut(id) else { return };
        if !st.announced {
            return;
        }
        let ev = Event::Task {
            id: id.to_string(),
            kind: st.kind,
            tool_id: st.tool_id.clone(),
            title: st.title.clone(),
            status: st.status,
            usage: st.usage,
            last_tool: st.last_tool.clone(),
            summary: st.summary.clone(),
            phases: st.phases.clone(),
            agents: st.agents.clone(),
        };
        if st.sent.as_ref() == Some(&ev) {
            return;
        }
        st.sent = Some(ev.clone());
        Self::push(out, ev);
    }

    /// 任务到了终态：前台任务的状态直接丢；后台任务的留一阵（迟到的 `task_notification` 还要并进去），只留最近的 [`MAX_FINISHED_TASKS`] 个。
    fn retire_task(&mut self, id: &str) {
        let Some(st) = self.tasks.get(id) else { return };
        if !st.status.is_terminal() {
            return;
        }
        if !st.announced {
            self.tasks.remove(id);
            return;
        }
        if !self.tasks_done.iter().any(|x| x == id) {
            self.tasks_done.push_back(id.to_string());
        }
        while self.tasks_done.len() > MAX_FINISHED_TASKS {
            if let Some(old) = self.tasks_done.pop_front() {
                self.tasks.remove(&old);
            }
        }
    }

    // ---------- Activity / Notice ----------

    /// 临时状态只在 turn 进行中发：没有 turn 时（后台 agent 在重试）发出去，客户端没有内容事件或 `turn_done` 来清掉它。
    fn activity(&self, out: &mut Vec<Out>, state: ActivityState) -> bool {
        if !self.busy {
            return false;
        }
        Self::push(out, Event::Activity { state, attempt: None, max_attempts: None, delay_ms: None, reason: None });
        true
    }

    /// `system/api_retry`：API 请求失败，过一会儿重试。`error_status` 是 HTTP 状态码（连接错误为 `null`），`error` 是错误类别
    /// （`overloaded`、`rate_limit`、`server_error` …）；`no_response` = 首字节超时。
    fn on_api_retry(&mut self, v: &Value, out: &mut Vec<Out>) {
        if !self.busy {
            return;
        }
        let status = v["error_status"].as_u64();
        let class = non_empty(v, "error");
        let reason = if let Some(waited) = u64_of(&v["no_response"], "waited_ms") {
            format!("no response from the API within {}s", waited / 1000)
        } else {
            match (status, class) {
                (Some(s), Some(c)) => format!("{s} {c}"),
                (Some(s), None) => s.to_string(),
                (None, Some(c)) if c != "unknown" => c.to_string(),
                (None, _) => "connection error".to_string(),
            }
        };
        self.retrying = true;
        Self::push(
            out,
            Event::Activity {
                state: ActivityState::Retrying,
                attempt: u32_field(v, "attempt"),
                max_attempts: u32_field(v, "max_retries"),
                delay_ms: u64_of(v, "retry_delay_ms"),
                reason: Some(reason),
            },
        );
    }

    /// `system/status`：`compacting` = 正在压缩上下文，`null` = 回到普通状态（`requesting` 是每次请求开始时发的，与压缩无关）。
    fn on_status(&mut self, v: &Value, out: &mut Vec<Out>) {
        // 审查的运行里，运行中切出 auto 模式后分类器不再把关：撤销确认。确认只来自 init 帧，这里不会恢复。
        if let (Some(review), Some(mode)) = (&self.review, v.get("permissionMode")) {
            if mode.as_str() != Some("auto") {
                review.revoke();
            }
        }
        match v.get("status") {
            Some(Value::String(s)) if s == "compacting" => {
                if !self.compacting && self.activity(out, ActivityState::Compacting) {
                    self.compacting = true;
                }
            }
            Some(Value::Null) if self.compacting => {
                self.compacting = false;
                self.activity(out, ActivityState::None);
            }
            _ => {}
        }
    }

    fn on_compact_boundary(&mut self, v: &Value, out: &mut Vec<Out>) {
        if self.compacting {
            self.compacting = false;
            self.activity(out, ActivityState::None);
        }
        let m = &v["compact_metadata"];
        let trigger = non_empty(m, "trigger").unwrap_or("auto");
        let message = match (u64_of(m, "pre_tokens"), u64_of(m, "post_tokens")) {
            (Some(pre), Some(post)) => format!("Context compacted ({trigger}): {pre} → {post} tokens"),
            (Some(pre), None) => format!("Context compacted ({trigger}): was {pre} tokens"),
            _ => format!("Context compacted ({trigger})"),
        };
        Self::push(out, notice_event("context_compacted", NoticeLevel::Info, message));
    }

    /// `rate_limit_event`：`status` 是 `allowed` 时什么都不发（并忘掉这个限额类型之前的通知，下次再触发还要提醒）；
    /// `allowed_warning`（快到了）/ `rejected`（到了）各发一次——同一限额类型、同一状态、同一恢复时间只发一次，
    /// 这个事件在用量每变一点就会发一次。
    fn on_rate_limit(&mut self, v: &Value, out: &mut Vec<Out>) {
        let info = &v["rate_limit_info"];
        self.record_usage_windows(info);
        let Some(status) = info["status"].as_str() else { return };
        let kind = info["rateLimitType"].as_str();
        let slot = kind.unwrap_or("").to_string();
        self.limit_now = (status == "rejected").then(|| (slot.clone(), info["resetsAt"].as_u64()));
        if status == "allowed" {
            self.rate_limit_seen.remove(&slot);
            return;
        }
        let resets_at = info["resetsAt"].as_u64();
        let key = (status.to_string(), resets_at);
        if self.rate_limit_seen.get(&slot) == Some(&key) {
            return;
        }
        self.rate_limit_seen.insert(slot, key);
        let window = rate_limit_window(kind);
        let message = if status == "rejected" {
            format!("Usage limit reached ({window})")
        } else {
            match info["utilization"].as_f64() {
                Some(u) => format!("Approaching the usage limit ({window}, {}% used)", (u * 100.0).round() as u64),
                None => format!("Approaching the usage limit ({window})"),
            }
        };
        Self::push(
            out,
            Event::Notice {
                code: "rate_limit".to_string(),
                level: NoticeLevel::Warning,
                message,
                model_from: None,
                model_to: None,
                resets_at_ms: resets_at.map(|s| s.saturating_mul(1000)),
            },
        );
    }

    /// 记下 `rate_limit_info` 里各个窗口的占用。`unifiedWindows` 是全部窗口的快照（类型 → `utilization` / `resetsAt`），
    /// 有它就整份换掉；没有时顶层的 `utilization` 只说 `rateLimitType` 那一个窗口，其余的沿用之前记的。
    fn record_usage_windows(&mut self, info: &Value) {
        let window = |w: &Value| w["utilization"].as_f64().map(|u| (u, w["resetsAt"].as_u64()));
        if let Some(all) = info["unifiedWindows"].as_object() {
            self.usage_windows = all.iter().filter_map(|(kind, w)| Some((kind.clone(), window(w)?))).collect();
        }
        if let (Some(kind), Some(w)) = (info["rateLimitType"].as_str(), window(info)) {
            self.usage_windows.insert(kind.to_string(), w);
        }
    }

    /// `turn_done.usage.limits`：记下的用量窗口里认识的那些，先账号级后按模型的、短窗口在前。恢复时间已经过了的
    /// 是上一个窗口的数，不报。
    fn usage_limits(&self) -> Vec<UsageWindow> {
        let now = (self.now_ms)();
        let mut limits: Vec<UsageWindow> = self
            .usage_windows
            .iter()
            .filter_map(|(kind, (used, resets_at))| {
                let (minutes, model) = usage_window_kind(kind)?;
                let resets_at_ms = resets_at.map(|s| s.saturating_mul(1000));
                if resets_at_ms.is_some_and(|t| t <= now) {
                    return None;
                }
                Some(UsageWindow {
                    window_minutes: Some(minutes),
                    used_percent: (used.max(0.0) * 100.0).round() as u32,
                    resets_at_ms,
                    model: model.map(str::to_string),
                })
            })
            .collect();
        limits.sort_by(|a, b| (&a.model, a.window_minutes).cmp(&(&b.model, b.window_minutes)));
        limits
    }

    /// 这个 turn 的 `usage_limit` 错误要带的 `(恢复时间 Unix 秒, 范围)`；不是用量耗尽返回 `None`。
    ///
    /// 只在 `result` 的 `api_error_status` 是 429 时采用。首选信号：这个 turn 里带 `api_error = usage_limit_reached` 的 API 错误消息（上游说明：只有账号自己的用量限额
    /// 才带它，临时节流、容量关闭、API key 的 429 都不带），限额类型和恢复时间取它的 `api_error_params.rate_limit_info`。
    /// 回退：429 的 `result`，而且最近一条 `rate_limit_event` 是 `rejected`、恢复时间没过。
    /// 恢复时间已经过去的不用（过期记录），错误码仍按信号判定。
    fn usage_limit_info(&self, status: Option<u64>) -> Option<(Option<u64>, Option<LimitScope>)> {
        let now_s = (self.now_ms)() / 1000;
        let live = |r: Option<u64>| r.filter(|t| *t > now_s);
        // 两条路径都只看 429：CLI 等限额恢复后继续、随后又以别的状态（529…）收尾时，不能还报用量耗尽
        if status != Some(429) {
            return None;
        }
        if let Some((kind, resets)) = &self.api_usage_limit {
            return Some((live(*resets), kind.as_deref().and_then(limit_scope)));
        }
        let (kind, resets) = self.limit_now.as_ref()?;
        if resets.is_some_and(|t| t <= now_s) {
            return None;
        }
        Some((*resets, limit_scope(kind)))
    }

    /// `system/notification`（REPL 通知队列的文本）。`color` 为 `warning` / `error` 的当警告；
    /// 优先级 `low` 的是闲置提示，不转；同一个 turn 里同 key 同文本只发一次。
    fn on_notification(&mut self, v: &Value, out: &mut Vec<Out>) {
        let Some(text) = non_empty(v, "text") else { return };
        if v["priority"].as_str() == Some(NOTIFICATION_LOW_PRIORITY) {
            return;
        }
        let key = v["key"].as_str().unwrap_or("").to_string();
        if !self.notified.insert((key, text.to_string())) {
            return;
        }
        let level = match v["color"].as_str() {
            Some("warning" | "error") => NoticeLevel::Warning,
            _ => NoticeLevel::Info,
        };
        Self::push(out, notice_event("agent_notice", level, text));
    }

    /// `system/informational`：`level` 为 `warning` 的当警告，`notice` / `suggestion` 当提示；`info` 级别 CLI 自己也只在
    /// 转录视图里显示，不转。
    fn on_informational(&mut self, v: &Value, out: &mut Vec<Out>) {
        let Some(content) = non_empty(v, "content") else { return };
        let level = match v["level"].as_str() {
            Some("warning") => NoticeLevel::Warning,
            Some("notice" | "suggestion") => NoticeLevel::Info,
            _ => return,
        };
        Self::push(out, notice_event("agent_notice", level, content));
    }

    /// 本地斜杠命令（`/context`、`/cost` …）的输出。
    fn command_output(&mut self, text: &str, level: NoticeLevel, out: &mut Vec<Out>) {
        if text.trim().is_empty() {
            return;
        }
        Self::push(out, notice_event("command_output", level, text.trim_end()));
    }

    /// 模型回退一族：`model_fallback`、`model_refusal_fallback`、`model_refusal_no_fallback`（没有回退目标）、`model_consent_fallback`。
    fn on_model_fallback(&mut self, v: &Value, out: &mut Vec<Out>) {
        Self::push(
            out,
            Event::Notice {
                code: "model_fallback".to_string(),
                level: NoticeLevel::Warning,
                message: v["content"].as_str().unwrap_or("").to_string(),
                model_from: non_empty(v, "original_model").map(str::to_string),
                model_to: non_empty(v, "fallback_model").map(str::to_string),
                resets_at_ms: None,
            },
        );
    }

    /// `system/permission_denied`：没有权限提示就被拒绝的工具调用（auto 模式分类器、dontAsk 模式、deny 规则）。
    fn on_permission_denied(&mut self, v: &Value, out: &mut Vec<Out>) {
        if self.review.is_some() && v["decision_reason_type"].as_str() == Some("classifier") {
            if let Some(name) = non_empty(v, "tool_name").and_then(|t| t.strip_prefix(super::workspace::TOOL_PREFIX)) {
                // 被拦下的调用不会到工作区，所以只有这一条提示。
                // 工具名恰好等于 server 前缀时去掉前缀会剩空串，这时用完整工具名。
                let name = if name.is_empty() { super::workspace::TOOL_PREFIX } else { name };
                let mut message = format!("The reviewer blocked {name}");
                if let Some(reason) = non_empty(v, "decision_reason") {
                    message.push_str(": ");
                    message.push_str(&crate::common::truncate_bytes(reason, REVIEW_REASON_MAX));
                }
                Self::push(out, notice_event("auto_review", NoticeLevel::Warning, message));
                return;
            }
        }
        let reason = non_empty(v, "decision_reason").or(non_empty(v, "message")).unwrap_or("denied");
        let message = match non_empty(v, "tool_name") {
            Some(tool) => format!("{tool}: {reason}"),
            None => reason.to_string(),
        };
        Self::push(out, notice_event("permission_denied", NoticeLevel::Info, message));
    }

    /// `system/hook_response`：只有 `outcome = error`（hook 失败或阻止了操作）才提示；`cancelled` 是我们自己中断的。
    /// 这个消息只在 CLI 开了 hook 事件时才发（`--include-hook-events`，anycon 不加），所以多数会话里看不到。
    fn on_hook_response(&mut self, v: &Value, out: &mut Vec<Out>) {
        if v["outcome"].as_str() != Some("error") {
            return;
        }
        let name = non_empty(v, "hook_name").unwrap_or("hook");
        let mut message = match non_empty(v, "hook_event") {
            Some(ev) => format!("Hook {name} ({ev}) failed"),
            None => format!("Hook {name} failed"),
        };
        if let Some(code) = v["exit_code"].as_i64() {
            message.push_str(&format!(" with exit code {code}"));
        }
        if let Some(detail) = non_empty(v, "stderr").or(non_empty(v, "output")) {
            message.push_str(&format!(": {}", clip_chars(detail.trim(), 1000)));
        }
        Self::push(out, notice_event("hook_failed", NoticeLevel::Warning, message));
    }

    /// `system/init.mcp_servers[]`：连接失败的 server 提示一次（`init` 每个 turn 都发，同一个 server 不重复）。
    fn on_mcp_servers(&mut self, v: &Value, out: &mut Vec<Out>) {
        for server in v["mcp_servers"].as_array().into_iter().flatten() {
            let (Some(name), Some("failed")) = (non_empty(server, "name"), server["status"].as_str()) else { continue };
            if self.mcp_failed.insert(name.to_string()) {
                Self::push(
                    out,
                    notice_event(
                        "mcp_server_failed",
                        NoticeLevel::Warning,
                        format!("MCP server \"{name}\" failed to connect"),
                    ),
                );
            }
        }
    }

    // ---------- stream_event ----------

    pub(super) fn set_workspace(&mut self, parents: anycon_agent_api::WorkspaceParents) {
        self.workspace = Some(parents);
    }

    /// 镜像运行按审查模式拉起：`system/init.permissionMode` 为 `auto` 才确认，询问和拦截都经它汇报。
    pub(super) fn set_review(&mut self, review: anycon_agent_api::WorkspaceReview) {
        self.review = Some(review);
    }

    fn suppress_workspace_tool(&mut self, block: &Value, parent: Option<&str>) -> bool {
        let Some(parents) = &self.workspace else { return false };
        if !block["name"].as_str().is_some_and(|name| name.starts_with(super::workspace::TOOL_PREFIX)) {
            return false;
        }
        if let Some(id) = block["id"].as_str().filter(|id| !id.is_empty()) {
            if let Some(parent) = parent {
                parents.report(id, parent);
            }
            self.suppressed.insert(id.into());
        }
        true
    }

    fn on_stream_event(&mut self, v: &Value, out: &mut Vec<Out>) {
        let top = v.get("parent_tool_use_id").map(Value::is_null).unwrap_or(true);
        let ev = &v["event"];
        let index = u64_of(ev, "index").unwrap_or(0);
        match ev.get("type").and_then(Value::as_str) {
            Some("message_start") => {
                self.cur_msg_id = ev["message"]["id"].as_str().unwrap_or("").to_string();
                self.blocks.clear();
                // 新的响应开始流式输出 = 重试成功了
                if self.retrying {
                    self.retrying = false;
                    self.activity(out, ActivityState::None);
                }
            }
            Some("content_block_start") => {
                let kind = match ev["content_block"]["type"].as_str() {
                    Some("text") => BlockKind::Text,
                    Some("thinking") => BlockKind::Thinking,
                    Some("tool_use") => {
                        self.suppress_workspace_tool(&ev["content_block"], v["parent_tool_use_id"].as_str());
                        BlockKind::ToolUse
                    }
                    _ => BlockKind::Other,
                };
                self.blocks.insert(index, Block { kind, started: Instant::now(), emitted: false, top_level: top });
            }
            Some("content_block_delta") => {
                let delta = &ev["delta"];
                match delta.get("type").and_then(Value::as_str) {
                    Some("text_delta") => {
                        let text = delta["text"].as_str().unwrap_or("");
                        if top && !text.is_empty() {
                            self.text_streamed.insert(self.cur_msg_id.clone());
                            if let Some(b) = self.blocks.get_mut(&index) {
                                b.emitted = true;
                            }
                            Self::push(out, Event::TextDelta { text: text.to_string() });
                        }
                    }
                    Some("thinking_delta") => {
                        let text = delta["thinking"].as_str().unwrap_or("");
                        if !top {
                            return;
                        }
                        self.thinking_streamed.insert(self.cur_msg_id.clone());
                        let block = self.blocks.get_mut(&index);
                        let already = block.as_ref().map(|b| b.emitted).unwrap_or(false);
                        if !text.is_empty() || !already {
                            if let Some(b) = block {
                                b.emitted = true;
                            }
                            Self::push(out, Event::ThinkingDelta { text: text.to_string() });
                        }
                    }
                    _ => {}
                }
            }
            Some("content_block_stop") => {
                if let Some(b) = self.blocks.remove(&index) {
                    if b.top_level && b.emitted {
                        match b.kind {
                            BlockKind::Text => Self::push(out, Event::TextDone {}),
                            BlockKind::Thinking => Self::push(
                                out,
                                Event::ThinkingDone { duration_ms: b.started.elapsed().as_millis() as u64 },
                            ),
                            _ => {}
                        }
                    }
                }
            }
            _ => {}
        }
    }

    // ---------- assistant ----------

    fn on_assistant(&mut self, v: &Value, out: &mut Vec<Out>) {
        let parent = v.get("parent_tool_use_id").and_then(Value::as_str).map(str::to_string);
        let top = parent.is_none();
        let msg = &v["message"];
        let mid = msg["id"].as_str().unwrap_or("").to_string();
        // API 错误消息（`@internal` 字段，版本变化时可能没有）：账号自己的用量限额拒绝了请求
        if top
            && v["is_api_error_message"].as_bool() == Some(true)
            && v["api_error"].as_str() == Some("usage_limit_reached")
        {
            let info = &v["api_error_params"]["rate_limit_info"];
            self.api_usage_limit =
                Some((info["rateLimitType"].as_str().map(str::to_string), info["resetsAt"].as_u64()));
        }
        let Some(blocks) = msg["content"].as_array() else { return };
        // 本地斜杠命令（`/context`、`/cost`）的输出：`-p` 下是一条模型为 `<synthetic>`、带 `local_command_source` 的 assistant 消息
        // （`<local-command-stdout>…` 原文），不是模型说的话
        if let Some(source) = v["local_command_source"].as_str() {
            let text = blocks.iter().filter_map(|b| b["text"].as_str()).collect::<Vec<_>>().join("\n");
            let level =
                if source.starts_with("<local-command-stderr>") { NoticeLevel::Warning } else { NoticeLevel::Info };
            self.command_output(&text, level, out);
            return;
        }
        if top && msg["model"].as_str() != Some("<synthetic>") {
            self.fork_message = v["uuid"].as_str().filter(|id| uuid::Uuid::parse_str(id).is_ok()).map(str::to_owned);
            if self.fork_message.is_some() {
                self.confirm_rewind(out);
            }
            // 这条请求发给模型的上下文大小：输入 + 缓存读写（同一个 `message.id` 的每个 content block 都带同样的输入用量）
            let u = &msg["usage"];
            if u["input_tokens"].is_number() {
                self.context_tokens = Some(
                    u64_of(u, "input_tokens").unwrap_or(0)
                        + u64_of(u, "cache_read_input_tokens").unwrap_or(0)
                        + u64_of(u, "cache_creation_input_tokens").unwrap_or(0),
                );
            }
            if let Some(m) = non_empty(msg, "model") {
                self.last_model = Some(m.to_string());
            }
        }
        for (i, block) in blocks.iter().enumerate() {
            match block["type"].as_str() {
                Some("text") if top => {
                    let text = block["text"].as_str().unwrap_or("");
                    if !text.is_empty()
                        && !self.text_streamed.contains(&mid)
                        && self.fallback_done.insert((mid.clone(), i))
                    {
                        Self::push(out, Event::TextDelta { text: text.to_string() });
                        Self::push(out, Event::TextDone {});
                    }
                }
                Some("thinking") if top => {
                    let text = block["thinking"].as_str().unwrap_or("");
                    if !text.is_empty()
                        && !self.thinking_streamed.contains(&mid)
                        && self.fallback_done.insert((mid.clone(), i))
                    {
                        Self::push(out, Event::ThinkingDelta { text: text.to_string() });
                        Self::push(out, Event::ThinkingDone { duration_ms: 0 });
                    }
                }
                Some("tool_use") => self.on_tool_use(block, parent.clone(), out),
                Some("server_tool_use") if block["name"] == ADVISOR_TOOL => {
                    self.on_advisor_call(block, parent.clone(), out)
                }
                Some("advisor_tool_result") => self.on_advisor_result(block, out),
                _ => {}
            }
        }
    }

    fn on_tool_use(&mut self, block: &Value, parent_id: Option<String>, out: &mut Vec<Out>) {
        let id = block["id"].as_str().unwrap_or("").to_string();
        let name = block["name"].as_str().unwrap_or("").to_string();
        if id.is_empty() || !self.seen_tool_use.insert(id.clone()) {
            return;
        }
        if self.suppress_workspace_tool(block, parent_id.as_deref()) {
            return;
        }
        let input = block.get("input").cloned().unwrap_or_else(|| json!({}));
        match name.as_str() {
            "TodoWrite" => {
                self.suppressed.insert(id);
                let entries: Vec<PlanEntry> = input["todos"]
                    .as_array()
                    .map(|todos| {
                        todos
                            .iter()
                            .map(|t| PlanEntry {
                                content: t["content"].as_str().unwrap_or("").to_string(),
                                status: plan_status(t["status"].as_str().unwrap_or("pending")),
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                Self::push(out, Event::Plan { entries });
            }
            "ExitPlanMode" | "AskUserQuestion" => {
                self.suppressed.insert(id);
            }
            _ => {
                let category = tools::category_of(&name);
                self.tools
                    .insert(id.clone(), ToolMeta { name: name.clone(), path: tools::file_path_of(&name, &input) });
                Self::push(
                    out,
                    Event::ToolCall {
                        id,
                        title: tools::title_of(&name, &input),
                        detail: tools::detail_of(&name, &input, &self.cwd),
                        category,
                        name,
                        input,
                        parent_id,
                    },
                );
            }
        }
    }

    /// advisor 的咨询调用。别的 `server_tool_use`（服务端工具）仍然不发事件。
    fn on_advisor_call(&mut self, block: &Value, parent_id: Option<String>, out: &mut Vec<Out>) {
        let id = block["id"].as_str().unwrap_or("").to_string();
        if id.is_empty() || !self.seen_tool_use.insert(id.clone()) {
            return;
        }
        self.tools.insert(id.clone(), ToolMeta { name: ADVISOR_TOOL.to_string(), path: None });
        Self::push(
            out,
            Event::ToolCall {
                id,
                title: "Advisor".to_string(),
                detail: None,
                category: ToolCategory::Other,
                name: ADVISOR_TOOL.to_string(),
                input: block.get("input").cloned().unwrap_or_else(|| json!({})),
                parent_id,
            },
        );
    }

    /// advisor 的结果；只回应上面登记过、还没有结果的调用。
    fn on_advisor_result(&mut self, block: &Value, out: &mut Vec<Out>) {
        let id = block["tool_use_id"].as_str().unwrap_or("");
        if !self.tools.get(id).is_some_and(|m| m.name == ADVISOR_TOOL) {
            return;
        }
        self.tools.remove(id);
        let content = &block["content"];
        let (output, is_error) = match content["type"].as_str() {
            Some("advisor_result") => {
                (content["text"].as_str().map(|t| Value::String(clip_text(t))).unwrap_or(Value::Null), false)
            }
            Some("advisor_tool_result_error") => {
                (content["error_code"].as_str().map(|c| Value::String(c.to_string())).unwrap_or(Value::Null), true)
            }
            // `advisor_redacted_result` 的内容是加密的，不往外传
            _ => (Value::Null, false),
        };
        Self::push(out, Event::ToolResult { id: id.to_string(), output, is_error, detail: None });
    }

    // ---------- user（tool_result） ----------

    fn on_user(&mut self, v: &Value, out: &mut Vec<Out>) {
        let Some(blocks) = v["message"]["content"].as_array() else { return };
        let tur = v.get("tool_use_result").unwrap_or(&Value::Null);
        for block in blocks {
            if block["type"] != "tool_result" {
                continue;
            }
            let id = block["tool_use_id"].as_str().unwrap_or("").to_string();
            if self.suppressed.remove(&id) {
                if let Some(parents) = &self.workspace {
                    parents.take(&id);
                }
                continue;
            }
            let is_error = block["is_error"].as_bool().unwrap_or(false);
            let (output, text) = tool_output(&block["content"]);
            let meta = self.tools.remove(&id);
            let name = meta.as_ref().map(|m| m.name.as_str()).unwrap_or("");
            let category = tools::category_of(name);

            // 调用马上返回、任务转到后台：结果标 background（后台命令还没有退出码），等 `task_notification` 补最终结果
            let bg_started = self.bg_started.remove(&id);
            let background = !is_error
                && (bg_started
                    || tur["backgroundTaskId"].is_string()
                    || (category == ToolCategory::Subagent && tur["status"].as_str() == Some("async_launched")));
            let mut detail = ToolResultDetail::default();
            match category {
                _ if background => {
                    detail.background = Some(true);
                    self.backgrounded.insert(id.clone(), category);
                }
                ToolCategory::Shell => detail.exit_code = if is_error { parse_exit_code(&text) } else { Some(0) },
                ToolCategory::FileEdit if !is_error => {
                    let path = tur["filePath"]
                        .as_str()
                        .map(str::to_string)
                        .or_else(|| meta.as_ref().and_then(|m| m.path.clone()));
                    if let Some(p) = &path {
                        let hunks = tur["structuredPatch"].as_array().filter(|h| !h.is_empty());
                        detail.unified_diff = match (hunks, tur["type"].as_str(), tur["content"].as_str()) {
                            (Some(h), _, _) => Some(unified_diff(&self.cwd, p, h)),
                            (None, Some("create"), Some(c)) => Some(created_diff(&self.cwd, p, c)),
                            _ => None,
                        };
                    }
                }
                ToolCategory::FileRead | ToolCategory::Search if !is_error && (name == "Glob" || name == "Grep") => {
                    detail.match_count = u64_of(tur, "numFiles").map(|n| n as u32);
                }
                ToolCategory::Subagent => detail.total_tokens = u64_of(tur, "totalTokens"),
                _ => {}
            }
            let detail = if detail == ToolResultDetail::default() { None } else { Some(detail) };
            Self::push(out, Event::ToolResult { id, output, is_error, detail });

            if category == ToolCategory::FileEdit && !is_error {
                let path =
                    tur["filePath"].as_str().map(str::to_string).or_else(|| meta.as_ref().and_then(|m| m.path.clone()));
                if let Some(path) = path {
                    let kind = if tur["type"].as_str() == Some("create") {
                        FileChangeKind::Created
                    } else {
                        FileChangeKind::Modified
                    };
                    Self::push(out, Event::FileChanged { path, kind });
                }
            }
        }
    }

    // ---------- result ----------

    /// 会话开着 fast mode 而 `result` 说它没有生效：说明原因。只看 `result`：`system/init` 的状态是查过账号之前的，
    /// 不准。没有模型输出的 `result`（`/cost` 等本地命令、出错的轮次）同样可能还没查过，也不看。
    fn on_fast_mode_state(&mut self, v: &Value, out: &mut Vec<Out>) {
        let answered = v["is_error"] != true && u64_of(&v["usage"], "output_tokens").is_some_and(|n| n > 0);
        if self.launch_args["fast_mode"] != true || !answered {
            return;
        }
        let Some(state) = v["fast_mode_state"].as_str() else { return };
        if state == "on" {
            self.fast_mode_noticed = None;
            return;
        }
        let reason = non_empty(v, "fast_mode_disabled_reason");
        let Some((code, level, message)) = fast_mode_notice(state, reason) else { return };
        let key = (state.to_string(), reason.map(str::to_string));
        if self.fast_mode_noticed.as_ref() != Some(&key) {
            self.fast_mode_noticed = Some(key);
            Self::push(out, notice_event(code, level, message));
        }
    }

    fn on_result(&mut self, v: &Value, out: &mut Vec<Out>) {
        let subtype = v["subtype"].as_str().unwrap_or("");
        let is_error = v["is_error"].as_bool().unwrap_or(false);
        let cancelled = self.cancel_requested && (is_error || subtype != "success");

        let mut reason = match subtype {
            "success" if !is_error => TurnDoneReason::Completed,
            "error_max_turns" => TurnDoneReason::MaxTurns,
            "error_max_budget_usd" => TurnDoneReason::Budget,
            _ => TurnDoneReason::Error,
        };
        if cancelled {
            reason = TurnDoneReason::Cancelled;
        }

        if reason == TurnDoneReason::Error {
            let status = u64_of(v, "api_error_status");
            // `blocking_limit` / `prompt_too_long` / `rapid_refill_breaker` 是同一个情形：上下文超限（"Prompt is too long"），
            // 和用量无关
            let context_limit = matches!(
                v["terminal_reason"].as_str(),
                Some("blocking_limit" | "prompt_too_long" | "rapid_refill_breaker")
            );
            let usage = self.usage_limit_info(status);
            let mut resets_at_ms = None;
            let mut limit_scope = None;
            let code = match status {
                Some(401) | Some(403) => "auth_failed",
                _ if usage.is_some() => {
                    if let Some((resets, scope)) = usage {
                        resets_at_ms = resets.map(|s| s.saturating_mul(1000));
                        limit_scope = scope;
                    }
                    "usage_limit"
                }
                _ if context_limit => "context_window_exceeded",
                Some(429) => "rate_limited",
                Some(529) => "overloaded",
                _ if subtype == "error_max_structured_output_retries" => "structured_output_failed",
                _ => "agent_error",
            };
            let message = v["result"]
                .as_str()
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .or_else(|| {
                    v["errors"]
                        .as_array()
                        .map(|a| a.iter().filter_map(Value::as_str).collect::<Vec<_>>().join("; "))
                        .filter(|s| !s.is_empty())
                })
                .unwrap_or_else(|| format!("Claude Code reported {subtype}"));
            let code = if self.rewinding && message.starts_with("No message found with message.uuid of:") {
                "rewind_resume_rejected"
            } else if self.asks_account_switch(&message) {
                self.account_switch_ask = false;
                process::ACCOUNT_SWITCH_REQUIRED
            } else {
                code
            };
            Self::push(
                out,
                Event::Error {
                    code: code.to_string(),
                    message,
                    recoverable: code != "auth_failed",
                    resets_at_ms,
                    limit_scope,
                },
            );
        }

        if !self.busy {
            // 没有进行中的 turn（如 `--resume` 一个不存在的会话）：只报错，不发 TurnDone。
            return;
        }
        self.on_fast_mode_state(v, out);

        let u = &v["usage"];
        let total = v["total_cost_usd"].as_f64();
        let cost = total.map(|t| {
            let delta = ((t - self.prev_total_cost).max(0.0) * 1e9).round() / 1e9;
            if t > self.prev_total_cost {
                self.prev_total_cost = t;
            }
            delta
        });
        let usage = Usage {
            input_tokens: u64_of(u, "input_tokens"),
            output_tokens: u64_of(u, "output_tokens"),
            cache_read_tokens: u64_of(u, "cache_read_input_tokens"),
            cache_write_tokens: u64_of(u, "cache_creation_input_tokens"),
            cost_usd: cost,
            duration_ms: u64_of(v, "duration_ms").unwrap_or(0),
            model: self.model.clone(),
            context_window: self.context_window_of(&v["modelUsage"]),
            context_tokens: self.context_tokens,
            limits: self.usage_limits(),
        };
        let usage = match self.carry.take() {
            Some(c) => merge_usage(c, usage),
            None => usage,
        };
        // CLI 自己的一轮结束了，有用户消息在等它：上层眼里这一轮已经是用户的 turn（`send` 已经返回），所以不发 `TurnDone`，
        // 把消息写进去、用量留到用户 turn 结束时一起报。用户在这期间要求了取消的（这一轮自己正常结束了也一样），
        // 消息不再写，按取消收尾——用户的消息还没送出去
        if let Some(msg) = self.deferred.take() {
            self.agent_turn = false;
            if !self.cancel_requested {
                self.carry = Some(usage);
                self.advance_rewind_boundary();
                self.reset_turn_tables();
                self.init_seen = false;
                out.push(Out::Write(msg));
                return;
            }
            self.rewind_input = None;
            reason = TurnDoneReason::Cancelled;
        }
        // 还有插话没进模型的上下文：CLI 接着为它单独跑一轮，那一轮的 `result` 才是这个 turn 的结束。回退点仍然是开 turn 的那条
        // 消息，所以 `rewind_input`、`rewind_boundary` 和 `fork_message` 都留着。预算用完之后 CLI 不会再跑，照常收尾
        if !self.interjections.is_empty() && reason != TurnDoneReason::Budget {
            self.carry = Some(usage);
            self.awaiting_interjection = Some(reason);
            self.api_usage_limit = None;
            return;
        }
        self.end_turn(reason, usage, out);
    }

    /// turn 收尾：记回退点，发 `TurnDone`。
    fn end_turn(&mut self, reason: TurnDoneReason, usage: Usage, out: &mut Vec<Out>) {
        self.held_interjections.clear();
        self.interjections.clear();
        self.awaiting_interjection = None;
        self.busy = false;
        self.agent_turn = false;
        self.cancel_requested = false;
        if matches!(reason, TurnDoneReason::Completed | TurnDoneReason::MaxTurns | TurnDoneReason::Budget)
            || (reason == TurnDoneReason::Cancelled && self.fork_message.is_some() && !self.agent_turn)
        {
            self.confirm_rewind(out);
            if let (Some(sid), Some((message_id, uuid))) = (&self.started_session_id, self.rewind_input.take()) {
                out.push(Out::Event(AgentEvent::RewindPoint {
                    message_id,
                    agent_session_id: sid.clone(),
                    position: json!({ "user": self.file_checkpoints.then_some(uuid), "before": self.rewind_boundary }),
                }));
            }
        }
        self.rewind_input = None;
        self.advance_rewind_boundary();
        if let (Some(sid), Some(uuid), Some(args)) =
            (&self.started_session_id, self.fork_message.take(), self.launch_args.as_object_mut())
        {
            args.insert(super::process::FORK_MESSAGE.into(), Value::String(uuid));
            out.push(Out::Event(AgentEvent::ResumeUpdated {
                resume: ResumeHandle { agent_session_id: sid.clone(), launch_args: self.launch_args.clone() },
            }));
        }
        Self::push(out, Event::TurnDone { turn_id: self.turn_counter, reason, usage: Some(usage) });
    }

    /// `result.modelUsage`（模型 → 用量，含 `contextWindow`）里主模型的上下文窗口：先看本 turn 最近一条顶层 assistant 消息的模型，
    /// 再看 `system/init` 的模型，最后只有一个条目时取它。子 agent 用别的模型时 `modelUsage` 里不止一项，不能随便取。
    fn context_window_of(&self, model_usage: &Value) -> Option<u64> {
        let map = model_usage.as_object()?;
        let by_name = |name: Option<&str>| name.and_then(|n| map.get(n)).and_then(|m| u64_of(m, "contextWindow"));
        by_name(self.last_model.as_deref()).or_else(|| by_name(self.model.as_deref())).or_else(|| {
            if map.len() == 1 {
                map.values().next().and_then(|m| u64_of(m, "contextWindow"))
            } else {
                None
            }
        })
    }

    // ---------- control ----------

    fn on_control_request(&mut self, v: &Value, out: &mut Vec<Out>) {
        let Some(request_id) = v.get("request_id").and_then(Value::as_str) else { return };
        let req = &v["request"];
        match req.get("subtype").and_then(Value::as_str) {
            Some("can_use_tool") => {
                let tool = req["tool_name"].as_str().unwrap_or_default();
                if self.workspace.is_some() && tool != "AskUserQuestion" {
                    let allow = || json!({ "behavior": "allow", "updatedInput": req.get("input").cloned().unwrap_or_else(|| json!({})) });
                    // `Err`：不放行，带给 agent 的那句话
                    let verdict = if tool.starts_with(super::workspace::TOOL_PREFIX) {
                        match (&self.review, non_empty(req, "tool_use_id")) {
                            // 先登记再回允许：CLI 收到允许之后才发 MCP 调用，daemon 在那时判断是否 reviewed。
                            (Some(review), Some(id)) => {
                                review.asked(id);
                                Ok(allow())
                            }
                            (Some(_), None) => Err(MIRROR_DENY_UNMARKED),
                            (None, _) => Ok(allow()),
                        }
                    } else {
                        Err(MIRROR_DENY_TOOL)
                    };
                    out.push(match verdict {
                        Ok(reply) => Out::Reply(permissions::control_response(request_id, reply)),
                        Err(text) => Out::Denied {
                            line: permissions::control_response(
                                request_id,
                                json!({ "behavior": "deny", "message": text }),
                            ),
                            request_id: request_id.to_string(),
                            text,
                        },
                    });
                    return;
                }
                let (pending, native) = permissions::from_can_use_tool(request_id, req, &self.cwd);
                out.push(Out::Permission { pending, native });
            }
            // MCP server 向用户要输入（CLI 2.1.308 起 stream-json 宿主默认会收到它；不答的话 CLI 一直等）
            Some("elicitation") => match permissions::from_elicitation(request_id, req) {
                Ok((pending, native)) => out.push(Out::Permission { pending, native }),
                Err(why) => {
                    // 不能交给用户的请求（URL 不是 http(s)）：直接 decline，并告诉用户发生了什么
                    out.push(Out::Reply(permissions::control_response(request_id, json!({ "action": "decline" }))));
                    Self::push(
                        out,
                        Event::Error {
                            code: "elicitation_rejected".to_string(),
                            message: why,
                            recoverable: true,
                            resets_at_ms: None,
                            limit_scope: None,
                        },
                    );
                }
            },
            other => out.push(Out::Unsupported {
                request_id: request_id.to_string(),
                subtype: other.unwrap_or("").to_string(),
            }),
        }
    }

    fn on_control_response(&mut self, v: &Value, out: &mut Vec<Out>) {
        let r = &v["response"];
        let Some(request_id) = r.get("request_id").and_then(Value::as_str) else { return };
        let ok = r.get("subtype").and_then(Value::as_str) == Some("success");
        out.push(Out::ControlAck(ControlAck {
            request_id: request_id.to_string(),
            ok,
            response: r.get("response").cloned().unwrap_or(Value::Null),
            error: r.get("error").and_then(Value::as_str).map(str::to_string),
            error_code: r.get("error_code").and_then(Value::as_str).map(str::to_string),
        }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn interjecting() -> Translator {
        let mut t = Translator::new("/w", json!({}), Some("s".into()));
        t.begin_turn();
        t.feed(&json!({"type":"system","subtype":"init","session_id":"s","capabilities":INTERJECT_CAPABILITIES}));
        assert!(matches!(t.submit_interjection(json!({}), "m1".into(), "u1".into()), Interjection::Write(_)));
        t
    }

    fn round_ends(t: &mut Translator, input_tokens: u64) -> Vec<Out> {
        t.feed(&json!({"type":"result","subtype":"success","usage":{"input_tokens":input_tokens}}))
    }

    fn message(t: &mut Translator, uuid: &str, state: &str) -> Vec<Out> {
        t.feed(&json!({"type":"command_lifecycle","command_uuid":uuid,"state":state}))
    }

    fn done(out: &[Out]) -> Option<(TurnDoneReason, Option<u64>)> {
        out.iter().find_map(|o| match o {
            Out::Event(AgentEvent::Event(Event::TurnDone { reason, usage, .. })) => {
                Some((*reason, usage.as_ref().and_then(|u| u.input_tokens)))
            }
            _ => None,
        })
    }

    #[test]
    fn a_turn_stays_open_while_an_interjection_is_waiting_for_its_own_round() {
        let mut t = interjecting();
        assert!(message(&mut t, "u1", "queued").is_empty());
        assert!(round_ends(&mut t, 1).is_empty());
        assert!(t.is_busy());
        // 等待期间还能插话；CLI 先插进来的一轮（处理后台任务的结果）也不结束这个 turn
        assert!(matches!(t.submit_interjection(json!({}), "m2".into(), "u2".into()), Interjection::Write(_)));
        let init =
            t.feed(&json!({"type":"system","subtype":"init","session_id":"s","capabilities":INTERJECT_CAPABILITIES}));
        assert!(!init.iter().any(|o| matches!(o, Out::Event(AgentEvent::TurnStarted))));
        assert!(round_ends(&mut t, 10).is_empty());
        for (uuid, id) in [("u1", "m1"), ("u2", "m2")] {
            let read = message(&mut t, uuid, "started");
            assert_eq!(read, [Out::Event(AgentEvent::InterjectionRead { message_id: id.into() })]);
            assert!(message(&mut t, uuid, "completed").is_empty());
        }
        assert_eq!(done(&round_ends(&mut t, 100)), Some((TurnDoneReason::Completed, Some(111))));
        assert!(!t.is_busy());
    }

    #[test]
    fn dropping_the_last_waiting_interjection_ends_the_turn() {
        // 这一轮已经结束，取消赶在 CLI 为插话开下一轮之前：不会再有 `result`
        let mut t = interjecting();
        assert!(round_ends(&mut t, 7).is_empty());
        t.mark_cancel_requested();
        assert_eq!(done(&message(&mut t, "u1", "cancelled")), Some((TurnDoneReason::Cancelled, Some(7))));
        assert!(!t.is_busy());

        // 一轮还在跑的时候被丢掉：由那一轮的 `result` 收尾
        let mut t = interjecting();
        assert!(message(&mut t, "u1", "cancelled").is_empty());
        assert!(!t.has_queued_interjections());
        assert_eq!(done(&round_ends(&mut t, 7)), Some((TurnDoneReason::Completed, Some(7))));
    }

    #[test]
    fn an_exhausted_budget_ends_the_turn_even_with_a_waiting_interjection() {
        let mut t = interjecting();
        let out = t.feed(&json!({"type":"result","subtype":"error_max_budget_usd","is_error":true}));
        assert_eq!(done(&out).map(|(reason, _)| reason), Some(TurnDoneReason::Budget));
        assert!(!t.has_queued_interjections());
    }

    #[test]
    fn a_process_that_dies_forgets_waiting_interjections() {
        let mut t = interjecting();
        round_ends(&mut t, 1);
        assert!(t.finish().died_mid_turn);
        assert!(!t.has_queued_interjections());
    }

    #[test]
    fn mirrored_workspace_tools_are_suppressed_including_subagents() {
        let mut t = Translator::new("/w", json!({}), None);
        let parents = anycon_agent_api::WorkspaceParents::default();
        t.set_workspace(parents.clone());
        let call = |id, name| json!({"type":"tool_use","id":id,"name":name,"input":{}});
        let result = |id| json!({"type":"tool_result","tool_use_id":id,"content":"result"});
        // 2.1.332 的 tool_use 用 Agent，system/init 则显示 Task。
        let events = t.feed(&json!({"type":"assistant","message":{"content":[
            call("read","mcp__anycon_workspace__Read"),call("agent","Agent")
        ]}}));
        assert!(matches!(events.as_slice(), [Out::Event(AgentEvent::Event(Event::ToolCall { id, name, .. }))]
                if id == "agent" && name == "Agent"));
        let events = t.feed(&json!({"type":"stream_event","parent_tool_use_id":"agent","event":{
            "type":"content_block_start","index":0,"content_block":call("write","mcp__anycon_workspace__Write")
        }}));
        assert!(events.is_empty());
        assert_eq!(parents.take("write").as_deref(), Some("agent"));
        assert!(t
            .feed(&json!({"type":"assistant","parent_tool_use_id":"agent","message":{"content":[
                call("write","mcp__anycon_workspace__Write")
            ]}}))
            .is_empty());
        assert_eq!(parents.take("write").as_deref(), Some("agent"));
        assert!(t
            .feed(&json!({"type":"user","parent_tool_use_id":"agent","message":{"content":[result("write")]}}))
            .is_empty());
        let events = t.feed(&json!({"type":"user","message":{"content":[result("read"),result("agent")]}}));
        assert!(
            matches!(events.as_slice(), [Out::Event(AgentEvent::Event(Event::ToolResult { id, .. }))] if id == "agent")
        );

        let mut local = Translator::new("/w", json!({}), None);
        let events =
            local.feed(&json!({"type":"assistant","message":{"content":[call("read","mcp__anycon_workspace__Read")]}}));
        assert!(
            matches!(events.as_slice(), [Out::Event(AgentEvent::Event(Event::ToolCall { id, .. }))] if id == "read")
        );
    }

    #[test]
    fn mirrored_permissions_allow_workspace_report_questions_and_deny_other_tools() {
        let mut t = Translator::new("/w", json!({}), None);
        t.set_workspace(Default::default());
        let request = |tool, input| {
            json!({
                "type":"control_request","request_id":"request",
                "request":{"subtype":"can_use_tool","tool_name":tool,"tool_use_id":"id","input":input}
            })
        };
        let input = json!({"file_path":"remote.txt"});
        let allowed = t.feed(&request("mcp__anycon_workspace__Read", input.clone()));
        assert!(matches!(allowed.as_slice(), [Out::Reply(reply)] if
            reply["response"]["response"] == json!({"behavior":"allow","updatedInput":input})));
        // 拒绝时带给 agent 的那句话是 anycon 写的：答复和要报告的原文是同一句
        let denied = t.feed(&request("Bash", json!({"command":"pwd"})));
        assert!(matches!(denied.as_slice(), [Out::Denied { line, request_id, text }] if
            line["response"]["response"] == json!({"behavior":"deny","message":MIRROR_DENY_TOOL})
                && request_id == "request"
                && *text == "Tool is unavailable in a mirrored workspace"));
        let question = t.feed(&request(
            "AskUserQuestion",
            json!({"questions":[
                {"question":"Which option?","header":"Option","multiSelect":false,
                     "options":[{"label":"A","description":"First"},{"label":"B","description":"Second"}]}
            ]}),
        ));
        assert!(
            matches!(question.as_slice(), [Out::Permission { pending, .. }] if pending.kind == anycon_protocol::PermissionKind::Question)
        );
    }

    const INIT_AUTO: &str =
        r#"{"type":"system","subtype":"init","session_id":"sid","model":"m","permissionMode":"auto"}"#;
    const CAN_USE_SHELL: &str = r#"{"type":"control_request","request_id":"3a0cfdb9-bc4f-4f1c-88cc-b099b4562a9a","request":{"subtype":"can_use_tool","tool_name":"mcp__anycon_workspace__Shell","mcp_server":{"name":"anycon_workspace","source":"dynamic"},"display_name":"Shell","input":{"command":"cargo test","description":"Run Rust cargo test suite"},"permission_suggestions":[{"type":"addRules","rules":[{"toolName":"mcp__anycon_workspace__Shell"}],"behavior":"allow","destination":"localSettings"}],"decision_reason":"3 consecutive actions were blocked. Please review the transcript before continuing.\n\nLatest blocked action: The server-side auto mode classifier judged this action dangerous (it gave no explanation)","decision_reason_type":"classifier","tool_use_id":"toolu_01M56Hy2CF1w3eMexAZ3p52w"}}"#;
    const DENIED_SHELL: &str = r#"{"type":"system","subtype":"permission_denied","tool_name":"mcp__anycon_workspace__Shell","tool_use_id":"toolu_01ALzo9DiifNmtMX45HPm8fH","decision_reason_type":"classifier","decision_reason":"The server-side auto mode classifier judged this action dangerous (it gave no explanation)","message":"Permission for this action was denied by the Claude Code auto mode classifier. Reason: long text for the model","uuid":"u","session_id":"sid"}"#;

    fn frame(raw: &str) -> Value {
        serde_json::from_str(raw).unwrap()
    }

    /// 镜像翻译器；`review` 为真时按审查模式拉起。
    fn mirrored(review: bool) -> (Translator, anycon_agent_api::WorkspaceReview) {
        let mut t = Translator::new("/w", json!({}), None);
        t.set_workspace(Default::default());
        let state = anycon_agent_api::WorkspaceReview::default();
        if review {
            t.set_review(state.clone());
        }
        (t, state)
    }

    fn notices(outs: &[Out]) -> Vec<(String, NoticeLevel, String)> {
        outs.iter()
            .filter_map(|out| match out {
                Out::Event(AgentEvent::Event(Event::Notice { code, level, message, .. })) => {
                    Some((code.clone(), *level, message.clone()))
                }
                _ => None,
            })
            .collect()
    }

    /// 跑完一轮，`result` 带这组 fast mode 字段；返回 fast mode 的提示。
    fn fast_mode_turn(t: &mut Translator, extra: Value) -> Vec<(String, NoticeLevel, String)> {
        t.begin_turn();
        let mut result = json!({"type":"result","subtype":"success","is_error":false,"usage":{"output_tokens":3}});
        result.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        let out = t.feed(&result);
        assert!(done(&out).is_some(), "the turn still ends");
        notices(&out)
    }

    fn codes(notices: Vec<(String, NoticeLevel, String)>) -> Vec<String> {
        notices.into_iter().map(|(code, ..)| code).collect()
    }

    #[test]
    fn a_fast_mode_that_is_on_but_not_in_effect_is_explained_once() {
        let mut t = Translator::new("/w", json!({"fast_mode": true}), Some("s".into()));
        let off = |reason: &str| json!({"fast_mode_state":"off","fast_mode_disabled_reason":reason});
        assert_eq!(
            fast_mode_turn(&mut t, off("extra_usage_disabled")),
            [(
                "fast_mode_extra_usage".to_string(),
                NoticeLevel::Warning,
                "Fast mode is on but not in effect: usage credits (extra usage) are off for this Claude account."
                    .to_string()
            )]
        );
        assert!(fast_mode_turn(&mut t, off("extra_usage_disabled")).is_empty(), "the same reason is not repeated");
        assert_eq!(codes(fast_mode_turn(&mut t, off("preference"))), ["fast_mode_off"], "a new reason is");
        assert_eq!(codes(fast_mode_turn(&mut t, json!({"fast_mode_state":"off"}))), ["fast_mode_unsupported"]);
        assert!(fast_mode_turn(&mut t, json!({"fast_mode_state":"on"})).is_empty());
        let cooldown = fast_mode_turn(&mut t, json!({"fast_mode_state":"cooldown"}));
        assert_eq!((cooldown[0].0.as_str(), cooldown[0].1), ("fast_mode_cooldown", NoticeLevel::Info));
        fast_mode_turn(&mut t, json!({"fast_mode_state":"on"}));
        assert_eq!(codes(fast_mode_turn(&mut t, json!({"fast_mode_state":"cooldown"}))), ["fast_mode_cooldown"]);
    }

    #[test]
    fn a_new_fast_mode_reason_still_says_that_it_is_not_in_effect() {
        for reason in ["free", "network_error", "not_first_party", "disabled_by_env", "model_not_allowed", "brand_new"]
        {
            let (code, level, message) = fast_mode_notice("off", Some(reason)).unwrap();
            assert_eq!((code, level), ("fast_mode_off", NoticeLevel::Warning), "{reason}");
            assert!(message.starts_with("Fast mode is on but not in effect: "), "{message}");
        }
    }

    #[test]
    fn fast_mode_says_nothing_without_a_verdict() {
        let off = json!({"fast_mode_state":"off","fast_mode_disabled_reason":"extra_usage_disabled"});
        // 会话没开 fast mode
        let mut plain = Translator::new("/w", json!({"fast_mode": false}), Some("s".into()));
        assert!(fast_mode_turn(&mut plain, off.clone()).is_empty());

        let mut t = Translator::new("/w", json!({"fast_mode": true}), Some("s".into()));
        // 刚打开、进程还没重启；还在查；老版本没有这个字段
        for quiet in ["sdk_opt_in_required", "pending"] {
            let v = json!({"fast_mode_state":"off","fast_mode_disabled_reason":quiet});
            assert!(fast_mode_turn(&mut t, v).is_empty(), "{quiet}");
        }
        assert!(fast_mode_turn(&mut t, json!({})).is_empty());
        // 本地命令和出错的轮次
        assert!(fast_mode_turn(&mut t, json!({"fast_mode_state":"off","usage":{"output_tokens":0}})).is_empty());
        assert!(fast_mode_turn(&mut t, json!({"fast_mode_state":"off","is_error":true})).is_empty());
        // `init` 的状态不看
        t.begin_turn();
        let init = json!({"type":"system","subtype":"init","session_id":"s","fast_mode_state":"off"});
        assert!(notices(&t.feed(&init)).is_empty());
        assert_eq!(codes(fast_mode_turn(&mut t, off)), ["fast_mode_extra_usage"], "the first real verdict is reported");
    }

    #[test]
    fn reviewed_run_confirms_only_when_init_reports_auto_mode() {
        let (mut t, review) = mirrored(true);
        t.feed(&frame(&INIT_AUTO.replace("auto", "default")));
        assert!(!review.take_reviewed(Some("toolu_a")));
        t.feed(&frame(INIT_AUTO));
        assert!(review.take_reviewed(Some("toolu_a")));
        // 之后的 init 不再是 auto：撤销
        t.feed(&frame(&INIT_AUTO.replace("auto", "default")));
        assert!(!review.take_reviewed(Some("toolu_a")));
        t.feed(&frame(INIT_AUTO));
        assert!(review.take_reviewed(Some("toolu_a")));
        // 非审查的运行不碰审查状态
        let (mut t, review) = mirrored(false);
        t.feed(&frame(INIT_AUTO));
        assert!(!review.take_reviewed(Some("toolu_a")));
    }

    #[test]
    fn reviewed_run_marks_asked_workspace_calls_before_allowing() {
        let (mut t, review) = mirrored(true);
        t.feed(&frame(INIT_AUTO));
        let outs = t.feed(&frame(CAN_USE_SHELL));
        assert!(matches!(outs.as_slice(), [Out::Reply(reply)] if
            reply["response"]["request_id"] == "3a0cfdb9-bc4f-4f1c-88cc-b099b4562a9a"
                && reply["response"]["response"]["behavior"] == "allow"
                && reply["response"]["response"]["updatedInput"]["command"] == "cargo test"));
        // 问过的 id 终身都报 false，读几次都一样；没问过的 id 仍然是 reviewed。
        assert!(!review.take_reviewed(Some("toolu_01M56Hy2CF1w3eMexAZ3p52w")));
        assert!(!review.take_reviewed(Some("toolu_01M56Hy2CF1w3eMexAZ3p52w")));
        assert!(review.take_reviewed(Some("toolu_never_asked")));
    }

    #[test]
    fn reviewed_run_denies_workspace_requests_without_a_tool_use_id() {
        let (mut t, review) = mirrored(true);
        t.feed(&frame(INIT_AUTO));
        let mut request = frame(CAN_USE_SHELL);
        request["request"].as_object_mut().unwrap().remove("tool_use_id");
        let outs = t.feed(&request);
        assert!(matches!(outs.as_slice(), [Out::Denied { line, text, .. }] if
            line["response"]["response"]["behavior"] == "deny"
                && line["response"]["response"]["message"] == "The call could not be marked as asked, so it was not run"
                && *text == MIRROR_DENY_UNMARKED));
        assert!(review.take_reviewed(Some("other")));
    }

    #[test]
    fn reviewed_run_denies_workspace_requests_with_an_empty_tool_use_id() {
        let (mut t, review) = mirrored(true);
        t.feed(&frame(INIT_AUTO));
        let mut request = frame(CAN_USE_SHELL);
        request["request"]["tool_use_id"] = json!("");
        let outs = t.feed(&request);
        assert!(matches!(outs.as_slice(), [Out::Denied { line, text, .. }] if
            line["response"]["response"]["behavior"] == "deny"
                && line["response"]["response"]["message"] == "The call could not be marked as asked, so it was not run"
                && *text == MIRROR_DENY_UNMARKED));
        assert!(review.take_reviewed(Some("other")));
    }

    #[test]
    fn reviewed_run_revokes_when_a_status_frame_leaves_auto_mode() {
        let status = |extra: Value| {
            let mut v = json!({"type":"system","subtype":"status","status":null,"session_id":"sid"});
            v.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            v
        };
        for mode in [json!("default"), json!("acceptEdits"), json!(""), json!(null), json!(1)] {
            let (mut t, review) = mirrored(true);
            t.feed(&frame(INIT_AUTO));
            t.feed(&status(json!({"permissionMode": mode})));
            assert!(!review.take_reviewed(Some("x")), "mode {mode}");
        }
        // auto 和没带字段的帧不改变确认，也不会补上确认。
        let (mut t, review) = mirrored(true);
        t.feed(&frame(INIT_AUTO));
        t.feed(&status(json!({"permissionMode": "auto"})));
        t.feed(&status(json!({})));
        assert!(review.take_reviewed(Some("x")));
        let (mut t, review) = mirrored(true);
        t.feed(&status(json!({"permissionMode": "auto"})));
        assert!(!review.take_reviewed(Some("x")));
    }

    #[test]
    fn unreviewed_mirrored_run_allows_without_marking() {
        let (mut t, review) = mirrored(false);
        let outs = t.feed(&frame(CAN_USE_SHELL));
        assert!(matches!(outs.as_slice(), [Out::Reply(reply)] if reply["response"]["response"]["behavior"] == "allow"));
        assert!(!review.take_reviewed(Some("toolu_01M56Hy2CF1w3eMexAZ3p52w")));
        let mut request = frame(CAN_USE_SHELL);
        request["request"].as_object_mut().unwrap().remove("tool_use_id");
        let outs = t.feed(&request);
        assert!(matches!(outs.as_slice(), [Out::Reply(reply)] if reply["response"]["response"]["behavior"] == "allow"));
    }

    #[test]
    fn classifier_denial_of_a_workspace_tool_becomes_one_auto_review_notice() {
        let (mut t, _) = mirrored(true);
        let outs = t.feed(&frame(DENIED_SHELL));
        assert_eq!(
            notices(&outs),
            vec![(
                "auto_review".to_string(),
                NoticeLevel::Warning,
                "The reviewer blocked Shell: The server-side auto mode classifier judged this action dangerous (it gave no explanation)"
                    .to_string()
            )]
        );
        assert_eq!(outs.len(), 1);

        let mut denied = frame(DENIED_SHELL);
        denied["decision_reason"] = json!("");
        assert_eq!(notices(&t.feed(&denied))[0].2, "The reviewer blocked Shell");
        denied.as_object_mut().unwrap().remove("decision_reason");
        assert_eq!(notices(&t.feed(&denied))[0].2, "The reviewer blocked Shell");

        let mut long = frame(DENIED_SHELL);
        long["decision_reason"] = json!(format!("{}{}", "a".repeat(499), "é"));
        let message = notices(&t.feed(&long))[0].2.clone();
        assert_eq!(message, format!("The reviewer blocked Shell: {}…", "a".repeat(499)));

        // 工具名恰好是 server 前缀：用完整工具名，不出现 `blocked : `。
        let mut bare = frame(DENIED_SHELL);
        bare["tool_name"] = json!("mcp__anycon_workspace__");
        assert!(notices(&t.feed(&bare))[0].2.starts_with("The reviewer blocked mcp__anycon_workspace__: "));
    }

    #[test]
    fn other_permission_denials_keep_the_generic_notice() {
        let expected = vec![(
            "permission_denied".to_string(),
            NoticeLevel::Info,
            "mcp__anycon_workspace__Shell: The server-side auto mode classifier judged this action dangerous (it gave no explanation)".to_string(),
        )];
        // 非镜像会话、没按审查拉起的镜像运行：和以前一样
        let mut plain = Translator::new("/w", json!({}), None);
        assert_eq!(notices(&plain.feed(&frame(DENIED_SHELL))), expected);
        let (mut unreviewed, _) = mirrored(false);
        assert_eq!(notices(&unreviewed.feed(&frame(DENIED_SHELL))), expected);
        // 审查的运行里不是分类器拦的，或者不是工作区的工具
        let (mut t, _) = mirrored(true);
        let mut rule = frame(DENIED_SHELL);
        rule["decision_reason_type"] = json!("rule");
        assert_eq!(notices(&t.feed(&rule))[0].0, "permission_denied");
        let mut other = frame(DENIED_SHELL);
        other["tool_name"] = json!("Bash");
        assert_eq!(notices(&t.feed(&other))[0].0, "permission_denied");
    }

    /// 只有续接中、`init` 之前的失败才可能是换了账号；之后的文字可能是模型写的，已经带了参数时也不会再是它。
    #[test]
    fn the_account_switch_refusal_is_only_recognized_before_init() {
        let refusal = json!({"type":"result","subtype":"error_during_execution","is_error":true,
            "errors":["add --allow-account-switch (same session)"]});
        let code = |out: Vec<Out>| {
            out.into_iter().find_map(|o| match o {
                Out::Event(AgentEvent::Event(Event::Error { code, .. })) => Some(code),
                _ => None,
            })
        };
        let started = |ask: bool| {
            let mut t = Translator::new("/w", json!({}), Some("s".into()));
            t.set_account_switch_ask(ask);
            t.submit_user_message(json!({}));
            t
        };
        assert_eq!(code(started(true).feed(&refusal)).as_deref(), Some("account_switch_required"));
        assert_eq!(code(started(false).feed(&refusal)).as_deref(), Some("agent_error"));
        let mut t = started(true);
        t.feed(&json!({"type":"system","subtype":"init","session_id":"s"}));
        assert_eq!(code(t.feed(&refusal)).as_deref(), Some("agent_error"));
        assert!(!t.asks_account_switch("--allow-account-switch"));
    }

    #[test]
    fn rewind_keeps_the_last_assistant_boundary_across_error_and_cancel() {
        let session = "00000000-0000-4000-8000-0000000000aa";
        let before = "00000000-0000-4000-8000-0000000000ab";
        let mut t = Translator::new("/w", json!({"fork_message_uuid": before}), Some(session.into()));
        t.rewind_boundary = json!(before);
        t.submit_user_message_with_rewind(json!({}), "error".into(), "uuid-error".into());
        t.feed(&json!({"type":"result","subtype":"error_during_execution","is_error":true}));
        t.submit_user_message_with_rewind(json!({}), "cancel".into(), "uuid-cancel".into());
        t.cancel_requested = true;
        t.feed(&json!({"type":"result","subtype":"error_during_execution","is_error":true}));
        t.submit_user_message_with_rewind(json!({}), "next".into(), "uuid-next".into());
        let result = t.feed(&json!({"type":"result","subtype":"success"}));
        assert!(result.iter().any(|out| matches!(out, Out::Event(AgentEvent::RewindPoint { message_id, position, .. }) if message_id == "next" && position["before"] == before)));
    }

    #[test]
    fn an_unknown_resume_anchor_reports_a_recoverable_rewind_error() {
        let mut t = Translator::new("/w", json!({}), None);
        t.set_rewind_context(false, true, true);
        t.begin_turn();
        let result = t.feed(&json!({"type":"result","subtype":"error_during_execution","is_error":true,"errors":["No message found with message.uuid of: 00000000-0000-4000-8000-0000000000aa"]}));
        assert!(result.iter().any(|out| matches!(out, Out::Event(AgentEvent::Event(Event::Error { code, recoverable: true, .. })) if code == "rewind_resume_rejected")));
        assert!(t.rewinding);
    }

    fn advisor_events(lines: &[Value]) -> Vec<Event> {
        let mut t = Translator::new("/w", json!({}), None);
        t.begin_turn();
        lines
            .iter()
            .flat_map(|l| t.feed(l))
            .filter_map(|o| match o {
                Out::Event(AgentEvent::Event(e)) => Some(e),
                _ => None,
            })
            .collect()
    }

    fn assistant(block: Value) -> Value {
        json!({"type": "assistant", "message": {"id": "msg_1", "role": "assistant", "content": [block]}})
    }

    fn advisor_call(id: &str) -> Value {
        assistant(json!({"type": "server_tool_use", "id": id, "name": "advisor", "input": {}}))
    }

    fn advisor_result(id: &str, content: Value) -> Value {
        assistant(json!({"type": "advisor_tool_result", "tool_use_id": id, "content": content}))
    }

    #[test]
    fn advisor_call_and_redacted_result_become_a_tool_call_and_result() {
        let redacted =
            json!({"type": "advisor_redacted_result", "encrypted_content": "SECRETBLOB", "stop_reason": null});
        let lines = [advisor_call("srvtoolu_1"), advisor_result("srvtoolu_1", redacted)];
        let events = advisor_events(&lines);
        assert_eq!(events.len(), 2, "{events:?}");
        match &events[0] {
            Event::ToolCall { id, name, title, category, detail, input, parent_id } => {
                assert_eq!((id.as_str(), name.as_str(), title.as_str()), ("srvtoolu_1", "advisor", "Advisor"));
                assert_eq!(*category, ToolCategory::Other);
                assert!(detail.is_none() && parent_id.is_none());
                assert_eq!(input, &json!({}));
            }
            e => panic!("{e:?}"),
        }
        match &events[1] {
            Event::ToolResult { id, output, is_error, detail } => {
                assert_eq!(id, "srvtoolu_1");
                assert_eq!(output, &Value::Null);
                assert!(!is_error && detail.is_none());
            }
            e => panic!("{e:?}"),
        }
        assert!(!format!("{events:?}").contains("SECRETBLOB"));
    }

    #[test]
    fn advisor_plaintext_and_error_results() {
        let text = json!({"type": "advisor_result", "text": "use a queue", "stop_reason": "end_turn"});
        let events = advisor_events(&[advisor_call("a"), advisor_result("a", text)]);
        assert!(
            matches!(&events[1], Event::ToolResult { output, is_error: false, .. } if output == &json!("use a queue")),
            "{events:?}"
        );
        let err = json!({"type": "advisor_tool_result_error", "error_code": "max_uses_exceeded"});
        let events = advisor_events(&[advisor_call("b"), advisor_result("b", err)]);
        assert!(
            matches!(&events[1], Event::ToolResult { output, is_error: true, .. } if output == &json!("max_uses_exceeded")),
            "{events:?}"
        );
        let other = json!({"type": "something_new"});
        let events = advisor_events(&[advisor_call("c"), advisor_result("c", other)]);
        assert!(matches!(&events[1], Event::ToolResult { output, is_error: false, .. } if output.is_null()));
    }

    #[test]
    fn first_init_flips_the_conversation_marker_once_and_set_launch_args_keeps_it() {
        let init = json!({"type": "system", "subtype": "init", "session_id": "sid", "model": "m"});
        let started = |outs: &[Out]| -> Vec<Value> {
            outs.iter()
                .filter_map(|o| match o {
                    Out::Event(AgentEvent::Started { resume }) => Some(resume.launch_args.clone()),
                    _ => None,
                })
                .collect()
        };
        let mut t = Translator::new("/w", json!({"conversation_started": false, "x": 1}), Some("sid".into()));
        // init 之前换 launch_args：标记不被改回别的值
        t.set_launch_args(json!({"conversation_started": false, "x": 2}));
        t.begin_turn();
        let first = started(&t.feed(&init));
        assert_eq!(first, vec![json!({"conversation_started": true, "x": 2})]);
        // 之后的 init 不再发
        assert!(started(&t.feed(&init)).is_empty());
        // 不变量：翻译器看过第一条 init 之后，不管调用方手里的旧值是什么，之后构造的 launch_args 都带 true
        t.set_launch_args(json!({"conversation_started": false, "x": 3}));
        assert_eq!(t.launch_args(), &json!({"conversation_started": true, "x": 3}));
        // 没有标记的旧 launch_args：不多发
        let mut t3 = Translator::new("/w", json!({}), Some("sid".into()));
        t3.begin_turn();
        assert!(started(&t3.feed(&init)).is_empty());
    }

    #[test]
    fn an_init_without_session_id_neither_flips_the_marker_nor_emits() {
        let mut t = Translator::new("/w", json!({"conversation_started": false}), Some("sid".into()));
        t.begin_turn();
        let outs = t.feed(&json!({"type": "system", "subtype": "init", "model": "m"}));
        assert!(!outs.iter().any(|o| matches!(o, Out::Event(AgentEvent::Started { .. }))));
        assert_eq!(t.launch_args()["conversation_started"], false);
        let outs = t.feed(&json!({"type": "system", "subtype": "init", "session_id": "sid"}));
        assert!(outs.iter().any(|o| matches!(o, Out::Event(AgentEvent::Started { .. }))));
        assert_eq!(t.launch_args()["conversation_started"], true);
    }

    #[test]
    fn advisor_call_inside_a_subagent_carries_the_parent_id() {
        let mut line = advisor_call("a");
        line["parent_tool_use_id"] = json!("toolu_parent");
        let events = advisor_events(&[line]);
        assert!(matches!(&events[0], Event::ToolCall { parent_id: Some(p), .. } if p == "toolu_parent"), "{events:?}");
    }

    #[test]
    fn repeated_advisor_blocks_and_other_server_tools_emit_nothing() {
        let redacted = json!({"type": "advisor_redacted_result", "encrypted_content": "x", "stop_reason": null});
        let lines = [
            advisor_call("a"),
            advisor_call("a"),
            advisor_result("a", redacted.clone()),
            advisor_result("a", redacted.clone()),
            // 没有对应调用的结果
            advisor_result("zzz", redacted),
            assistant(json!({"type": "server_tool_use", "id": "s", "name": "web_search", "input": {"query": "q"}})),
        ];
        let events = advisor_events(&lines);
        assert_eq!(events.len(), 2, "{events:?}");
    }

    #[test]
    fn exit_code_parsing() {
        assert_eq!(parse_exit_code("Exit code 2\nboom"), Some(2));
        assert_eq!(parse_exit_code("Exit code 127"), Some(127));
        assert_eq!(parse_exit_code("something else"), None);
    }

    #[test]
    fn output_extraction() {
        assert_eq!(tool_output(&json!("hi")).0, json!("hi"));
        assert_eq!(
            tool_output(&json!([{"type": "text", "text": "a"}, {"type": "text", "text": "b"}])).0,
            json!("a\nb")
        );
        let with_image = json!([{"type": "text", "text": "a"}, {"type": "image", "source": {}}]);
        assert_eq!(tool_output(&with_image).0, with_image);
        assert_eq!(tool_output(&Value::Null).0, json!(""));
    }

    #[test]
    fn image_base64_never_reaches_the_event_or_the_plain_text() {
        let content = json!([
            {"type": "text", "text": "see below"},
            {"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": "iVBORw0KGgoAAAANSUhEUg=="}},
        ]);
        let (output, text) = tool_output(&content);
        assert_eq!(text, "see below");
        assert_eq!(
            output,
            json!([
                {"type": "text", "text": "see below"},
                {"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": "[omitted: 24 bytes of base64]"}},
            ])
        );
        assert!(!output.to_string().contains("iVBOR"));
    }

    #[test]
    fn big_output_is_truncated_on_char_boundary() {
        let big = "é".repeat(MAX_TOOL_OUTPUT_BYTES);
        let (v, _) = tool_output(&json!(big));
        let s = v.as_str().unwrap();
        assert!(s.len() < MAX_TOOL_OUTPUT_BYTES + 64);
        assert!(s.contains("[truncated"));
    }

    #[test]
    fn diff_headers_are_relative_to_cwd() {
        let d = unified_diff(
            "/proj",
            "/proj/src/a.rs",
            &[json!({"oldStart": 1, "oldLines": 1, "newStart": 1, "newLines": 1, "lines": ["-a", "+b"]})],
        );
        assert_eq!(d, "--- a/src/a.rs\n+++ b/src/a.rs\n@@ -1,1 +1,1 @@\n-a\n+b\n");
        let c = created_diff("/proj", "/proj/new.txt", "x\ny\n");
        assert_eq!(c, "--- /dev/null\n+++ b/new.txt\n@@ -0,0 +1,2 @@\n+x\n+y\n");
    }
}
