//! 清单（`todo.*`，docs/spec/daemon.md § 21）：节点上的个人待办。
//!
//! `Todo` 的 `source` 和 `unreviewed` 由 daemon 填，调用方不能指定；`todo.add` 的 `agent` 只是调用方自报「这是 agent 加的」。
//! 周期项（`Todo.repeat`）的规则见 docs/spec/daemon.md § 26.9。

use serde::{Deserialize, Serialize};

use crate::{DeviceId, SessionId, SessionSettings, SessionSummary, SessionWorkspace, TimestampMs};

/// 清单项的状态。这一步 daemon 不限制状态之间怎么转。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TodoState {
    /// 还没人处理（新建时的初值）。
    Open,
    /// 正在处理。
    Working,
    /// 等用户回答或决定。
    Waiting,
    /// 做完了，等用户验收。
    Review,
    /// 完成（关闭）。
    Done,
    /// 不做了（关闭）。
    Dropped,
}

impl TodoState {
    /// `done` / `dropped`：已关闭，有 `closed_ms`，按 `history_retention` 清理。
    pub fn is_closed(self) -> bool {
        matches!(self, TodoState::Done | TodoState::Dropped)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            TodoState::Open => "open",
            TodoState::Working => "working",
            TodoState::Waiting => "waiting",
            TodoState::Review => "review",
            TodoState::Done => "done",
            TodoState::Dropped => "dropped",
        }
    }
}

/// 清单项的处理人；旧节点没有这个字段时由人处理。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TodoHandler {
    #[default]
    Me,
    Twin,
    #[serde(other)]
    Unknown,
}

impl TodoHandler {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Me => "me",
            Self::Twin => "twin",
            Self::Unknown => "unknown",
        }
    }
}

/// 一项是谁记的。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TodoSourceKind {
    /// 经 hub 来的已配对设备。
    Device,
    /// 本机 socket 上的 CLI。
    Local,
    /// agent 加的（`todo.add` 带了 `agent: true`，或来自自报了 `mcp` 的本机连接）。
    Agent,
    /// Twin 做的动作。
    Twin,
    /// 周期项（`Todo.repeat`）到点复制出来的一项；`TodoSource.todo_id` 是模板的 id。
    Repeat,
    /// 这个版本不认识的来源（更新的 daemon 加了新的种类）。**daemon 自己从不产生它**，只是让旧客户端解析更新的 daemon 发来的数据时
    /// 不报错：客户端把它当作「不是某个人记的」（docs/spec/daemon.md § 21.2）。daemon 内部对已知来源逐个处理。
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct TodoSource {
    pub kind: TodoSourceKind,
    /// 经 hub 来的调用带上发起设备的 id；`kind = twin` 时是那台 Twin 设备（另一个节点的 Twin，docs/spec/daemon.md § 27.3）的设备 id。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_id: Option<DeviceId>,
    /// 这一项是从哪个会话里来的（只有 `kind = agent` 才可能有；会话之后被删，这个字段原样留着）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<SessionId>,
    /// `kind = repeat` 时是复制出这一项的周期项（模板）的 id；模板被删后原样留着。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub todo_id: Option<String>,
}

/// 周期项的重复方式（`TodoRepeat.kind`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TodoRepeatKind {
    /// 每天。
    Daily,
    /// 周一到周五。
    Weekdays,
    /// 每周的 `weekday`。
    Weekly,
    /// 在 `days` 指定的日子里，从 `at` 起每隔 `every_min` 分钟一次、直到 `until`（含）。单独成一种而不是给其它三种加字段：
    /// 旧客户端读到它显示「重复规则看不懂」，而不是把它当成一天一次的规则、显示一个错误的时间。
    Interval,
    /// 这个版本不认识的重复方式；daemon 自己不产生它，客户端按「重复规则看不懂」显示，不能因此解析失败。
    #[serde(other)]
    Unknown,
}

impl TodoRepeatKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Daily => "daily",
            Self::Weekdays => "weekdays",
            Self::Weekly => "weekly",
            Self::Interval => "interval",
            Self::Unknown => "unknown",
        }
    }
}

/// `kind = interval` 的规则在哪些日子里生效（`TodoRepeat.days`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TodoRepeatDays {
    /// 每天。
    Daily,
    /// 周一到周五。
    Weekdays,
    /// 每周的 `weekday`。
    Weekly,
    /// 这个版本不认识的日子；daemon 自己不产生它，请求里带了会被拒绝。
    #[serde(other)]
    Unknown,
}

impl TodoRepeatDays {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Daily => "daily",
            Self::Weekdays => "weekdays",
            Self::Weekly => "weekly",
            Self::Unknown => "unknown",
        }
    }
}

/// 周期项的规则：按节点的本地时区，每次到点复制出一项新的（docs/spec/daemon.md § 26.9）。
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, schemars::JsonSchema)]
pub struct TodoRepeat {
    pub kind: TodoRepeatKind,
    /// `HH:MM`，`00:00`–`23:59`，本地时间。
    pub at: String,
    /// 1–7，周一 = 1（ISO）；`kind = weekly`、或 `kind = interval` 且 `days = weekly` 时必填，别的情况不能带。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weekday: Option<u8>,
    /// `kind = interval` 时必填（别的种类不能带）：在哪些日子里生效。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub days: Option<TodoRepeatDays>,
    /// `kind = interval` 时必填（别的种类不能带）：两次之间隔多少分钟，15–720。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub every_min: Option<u32>,
    /// `kind = interval` 时必填（别的种类不能带）：当天最后一个时间点不晚于它，`HH:MM`，同一天内严格晚于 `at`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until: Option<String>,
    /// Twin 对这个模板复制出来的项执行 `done` 时，daemon 直接把那一项关闭，并归档它派出的本机会话（docs/spec/daemon.md § 26.9）；
    /// 缺省 false，false 时不出现。
    /// 任何一种规则都能带。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub auto_close: bool,
    /// 给这个模板一张跨次保留的「键 → 值」小表，由它复制出来的各次会话里的 agent 用 `anycon todo state` 读写
    /// （`todo.state_*`，docs/spec/daemon.md § 26.11）。缺省 false，false 时不出现；只由人设置。关掉不删已有的条目。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub keep_state: bool,
    /// `keep_state` 开着时，派发复制出来的项的第一条消息缺省带 daemon 的一段用法说明；这一项为 true 表示不带（用户自己在正文里写）。
    /// 缺省 false，false 时不出现：所以「带说明」是不出现这个字段的那一种，旧客户端没见过它也照常是带说明。只能和 `keep_state` 一起为
    /// true（否则 `invalid`，`data.reason = "state_hint_off"`）；只由人设置。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub state_hint_off: bool,
    /// 下一次复制的时间（节点此刻算出来的，不存；请求里带了也忽略）。模板已关闭时没有。算在 daemon 上，是因为规则按节点的时区。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_ms: Option<TimestampMs>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct Todo {
    /// 客户端生成的 UUID；`todo.add` 按它幂等。
    pub id: String,
    /// 单行，1–200 字符（去掉首尾空白之后）。
    pub title: String,
    /// Markdown，≤ 16 KiB，可以是空串。
    pub body: String,
    /// 项目名；不校验项目存在，项目改名 / 删除后原样保留。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    pub state: TodoState,
    #[serde(default)]
    pub handler: TodoHandler,
    /// 想在什么时候之前处理；只用于显示和排序。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub due_ms: Option<TimestampMs>,
    pub source: TodoSource,
    /// agent 记的、还没有人收下的项。
    pub unreviewed: bool,
    pub created_ms: TimestampMs,
    pub updated_ms: TimestampMs,
    /// 进入 `done` / `dropped` 的时间；重新打开时清掉。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub closed_ms: Option<TimestampMs>,
    /// 这一项派出的会话（`todo.dispatch`，docs/spec/daemon.md § 22.3），按派发的先后，最多 20 个。会话被删除后关联留着。
    #[serde(default)]
    pub sessions: Vec<SessionId>,
    /// 派出的会话现在的情况，daemon 每次返回这一项时按会话此刻的状态算出来（docs/spec/daemon.md § 22.3）：不存储、不动
    /// `updated_ms`、不进审计。已关闭（`done` / `dropped`）或者没有派发过的项没有这个字段。`state` 只由人设置。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activity: Option<TodoActivity>,
    /// 周期规则。带它的项是模板：不进分拣、不能派发，到点由 daemon 复制出新的一项（`source.kind = repeat`）；只由人设置。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repeat: Option<TodoRepeat>,
    /// 这一项派到别的节点的远程项（docs/spec/daemon.md § 27.4），只追加；没有时缺省为空。由 Twin 连接的 A 侧写。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub remote: Vec<TodoRemote>,
    /// 这一项上开始过的流程运行的 id（`flow.start`，docs/spec/daemon.md § 30.11），按先后，最多 20 个。旧 daemon 没有这个字段，按空读。
    /// 运行派出的会话不进 `sessions`。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub runs: Vec<String>,
}

/// 这一项在另一个节点上对应的项（`Todo.remote`）。
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, schemars::JsonSchema)]
pub struct TodoRemote {
    /// 那个节点的 id。
    pub node_id: DeviceId,
    /// 那个节点上的项 id。
    pub todo_id: String,
}

/// 清单项派出的会话现在的情况（算出来的，不存；`Todo.activity`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TodoActivity {
    /// 有会话在跑、排队、还有后台任务，或者刚结束的一轮的结果还没记下。
    Working,
    /// 在等审批、出错、被打断、被取消，或者会话都没有了：要人来决定。
    Waiting,
    /// 最近的会话最近一轮正常结束、结果也已经记下，等人验收。
    Review,
    /// 更新版本的 daemon 给了一个这里不认识的值：客户端按「没有 activity」处理，不能因此解析失败。daemon 自己不产生它。
    #[serde(other)]
    Unknown,
}

/// `todo.list` 的翻页游标：上一页最后一项的这两个值。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct TodoCursor {
    pub updated_ms: TimestampMs,
    pub id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, schemars::JsonSchema)]
pub struct TodoListParams {
    /// 缺省只给没关闭的；`true` 时也给 `done` / `dropped`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub include_closed: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    /// 缺省 200，上限 1000。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
    /// 返回排在这个游标后面的项（按 `(updated_ms, id)` 从新到旧）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<TodoCursor>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct TodoListResult {
    pub todos: Vec<Todo>,
    /// 后面还有没给出的项（一页另有 1 MiB 的字节预算，可能少于 `limit`）。
    pub has_more: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct TodoAddParams {
    /// UUID。已经存在时原样返回已有的那一项（幂等）。
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handler: Option<TodoHandler>,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub due_ms: Option<TimestampMs>,
    /// 调用方自报「这是 agent 加的」。只会让这一项更不被信任，所以不需要校验。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<bool>,
    /// 这一项从哪个会话里来；daemon 只在这一项记成 `kind = agent`、且这个会话存在时才记。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin_session: Option<SessionId>,
    /// 周期规则（只由人设置：自报 `mcp` 的连接或 `agent: true` → `forbidden`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repeat: Option<TodoRepeat>,
}

/// `todo.update` 的 `clear` 可以清空的可选字段。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ClearableTodoField {
    Project,
    DueMs,
    Repeat,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct TodoUpdateParams {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handler: Option<TodoHandler>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub due_ms: Option<TimestampMs>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<TodoState>,
    /// `true`：把 `unreviewed` 清掉（`false` 或对已经收下的项会被忽略）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reviewed: Option<bool>,
    /// 调用方自报是 agent；不能把处理人设成 Twin，也不算人收下了这一项。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<bool>,
    /// 设置或替换周期规则（规则变了就从现在起重新算下一次）；清掉用 `clear: ["repeat"]`。同 `todo.add`，只由人设置。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repeat: Option<TodoRepeat>,
    /// 要清空的可选字段，在合并之后生效。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub clear: Vec<ClearableTodoField>,
    /// 这次改动把一项从没关闭改成关闭时，对它没结束的流程运行的条件（见 [`TodoRunCondition`]）；别的改动忽略它。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub if_active_run: Option<TodoRunCondition>,
}

/// 关闭 / 删除一项会先取消它没结束的流程运行；这个条件说调用方同意取消哪一次。整个条件缺省：不看，有就取消。
/// 给了但没有 `run_id`（`{}`）：这一项不能有没结束的运行。给了 `run_id`：没结束的运行只能是它（没有没结束的运行也照常进行）。
/// 不满足：`invalid`（`data.field = "if_active_run"`，`data.reason = "run_active"`，`data.run_id` 是没结束的那次），什么都不改。
/// 节点支持时 `node.info.capabilities.todo_run_guard = true`；旧节点会忽略这个字段。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct TodoRunCondition {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct TodoIdParams {
    pub id: String,
}

/// `todo.delete`：`if_updated_ms` 给了、而这一项现在的 `updated_ms` 不是它，就拒绝（`invalid`，`data.reason = "changed"`，
/// `data.updated_ms` 是现在的值），什么都不删。`if_active_run` 见 [`TodoRunCondition`]；两个条件都给时先看 `if_updated_ms`。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct TodoDeleteParams {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub if_updated_ms: Option<TimestampMs>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub if_active_run: Option<TodoRunCondition>,
}

/// `todo.changed` 通知：新建、修改、删除后发给所有在线客户端（包括发起的那一台）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct TodoChanged {
    pub id: String,
    /// `deleted = true` 时没有。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub todo: Option<Todo>,
    #[serde(default)]
    pub deleted: bool,
}

// ---------------- 派发（docs/spec/daemon.md § 22） ----------------

/// `todo.dispatch`：从一项开一个会话，把会话和这一项关联。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct TodoDispatchParams {
    pub id: String,
    /// 同 `session.create`。
    pub agent: String,
    /// 缺省用这一项的 `project`；两者都没有 → `invalid`（`data.field = "project"`）。给了而且和这一项的不同，派发成功时写回这一项。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    /// 同 `session.create`。缺省：项目能开 worktree 就用新的 worktree，否则在项目目录里（不看 `worktree.default`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<SessionWorkspace>,
    /// 同 `session.create`。
    #[serde(default)]
    pub settings: SessionSettings,
    /// 「不 push、不开 PR」（agent 的 `no_push` 选项）。缺省 `true`；所选 agent 没有声明这个选项而它为 `true` → `unsupported`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub no_push: Option<bool>,
    /// 幂等：和 `session.create` 的 `message_id` 一样。同一个值重试（比如回执丢了）返回第一次的结果，不再开第二个会话、
    /// 不多记关联和「经过」；它同时是会话第一条消息的 id。缺省由 daemon 生成（那样就没有幂等）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_id: Option<String>,
    /// Twin 的说明（≤ 2048 字节），接在第一条消息后面，不改这一项的正文（docs/spec/daemon.md § 26.4、§ 27.4）。
    /// 只有 Twin 设备（另一个节点的 Twin）能带；别的调用方带了 → `invalid`（`data.field = "note"`，`data.reason = "not_allowed"`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// 这次派发是哪个会话里的 agent 替用户发起的（docs/spec/daemon.md § 22.9）。自报的：带了它，daemon 多做一层检查
    /// （那个会话当前这一轮是不是人发消息开的），不通过 → `forbidden`（`data.field = "origin_session"`）。
    /// anycon 拉起的 agent 里运行的 `anycon todo run` 总是带（读 `ANYCON_SESSION_ID`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin_session: Option<SessionId>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct TodoDispatchResult {
    pub todo: Todo,
    pub session: SessionSummary,
}

/// `todo.dispatch_preview`：这一项现在派发的话，第一条消息会是什么。不改这一项、不开会话；唯一的副作用是先把排着的结果记进「经过」（§ 22.2）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct TodoDispatchPreviewParams {
    pub id: String,
    /// 同 `todo.dispatch` 的 `no_push`，缺省 `true`（决定第一条消息里有没有「不 push、不开 PR」那一行）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub no_push: Option<bool>,
    /// 同 `todo.dispatch` 的 `project`：只影响 `rules_text`（派发会选另一个项目时，那个项目的规则）；缺省用这一项自己的项目。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
}

/// 第一条消息里的一段是从哪里来的（`PromptSegment.kind`）。`title` / `body` 是人写的（或照抄模板的），其余是 daemon 加的，
/// 只有 `earlier_reports` 和 `twin_note` 里是 agent / Twin 写的内容。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PromptSegmentKind {
    /// 这一项的标题。
    Title,
    /// 这一项的正文（为空时没有这一段）。
    Body,
    /// 之前各次派发的报告（「Earlier work」那一段，每行带 `> `；没有时没有这一段）。
    EarlierReports,
    /// 周期项跨次状态的用法说明（模板开着 `keep_state`、没有 `state_hint_off` 时，docs/spec/daemon.md § 26.11）。
    StateUsage,
    /// 要求以一段收尾报告结束（每次都有）。
    ClosingReport,
    /// 「不 push、不开 PR」那一行（`no_push` 时）。
    NoPush,
    /// Twin 派发时附的说明（预览里没有：它在派发那一刻才由 Twin 写出来）。
    TwinNote,
    /// 这个版本不认识的来源；daemon 自己不产生它，客户端按「daemon 加的」显示，不能因此解析失败。
    #[serde(other)]
    Unknown,
}

/// 第一条消息的一段。整条消息是各段的 `text` 按顺序用一个空行（`"\n\n"`）连起来。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct PromptSegment {
    pub kind: PromptSegmentKind,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct TodoDispatchPreviewResult {
    /// 此刻派发会发出的第一条消息，一字不差（同一个组装函数、同一套「之前的结果」的选法）。
    pub first_message: String,
    /// 同一条消息按来源分段（`first_message` = 各段用 `"\n\n"` 连起来）。旧 daemon 没有，读作空。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub segments: Vec<PromptSegment>,
    /// 此刻开一个这一项的项目的会话会注入的规则文字（docs/spec/daemon.md § 23.5，和 `rule.preview` 同一个函数）；这一项没有项目时
    /// 只有全节点规则；没有生效的规则时为空串。不看所选的 agent：它收不收得到由 `AgentInfo.capabilities.system_prompt` 说了算。
    #[serde(default)]
    pub rules_text: String,
}

/// 派发时生效的规则没有注入的原因（`TodoEventData::Dispatched.rules_skipped`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RulesSkipped {
    /// 所选 agent 收不到 `system_prompt_append`（`AgentInfo.capabilities.system_prompt = false`）。
    Unsupported,
    /// 这个版本不认识的原因；daemon 自己不产生它。
    #[serde(other)]
    Unknown,
}

/// `todo.history` 的参数。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct TodoHistoryParams {
    pub id: String,
    /// 只给 `seq` 小于它的事件（翻页用：上一页最后一条的 `seq`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before_seq: Option<u64>,
    /// 缺省 50，上限 200。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct TodoHistoryResult {
    /// 按 `seq` 从新到旧。
    pub events: Vec<TodoEvent>,
    pub has_more: bool,
}

/// 谁做了这件事（审计里的「发起者」，不含会话内容）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct TodoActor {
    pub kind: TodoSourceKind,
    /// Twin 动作的请求方（local 或设备 id）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_id: Option<DeviceId>,
    /// 这件事是这个会话里的 agent 替人做的（docs/spec/daemon.md § 22.9）：`kind` / `device_id` 是开那一轮的人，
    /// 不是 agent。旧 daemon 没有这个字段。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<SessionId>,
}

/// 「经过」里的一条的内容；`kind` 是线路上的标签。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TodoEventData {
    /// 派发了一次。
    Dispatched {
        session_id: SessionId,
        agent: String,
        workspace_mode: crate::SessionWorkspaceMode,
        no_push: bool,
        by: TodoActor,
        /// 注入这个会话的系统提示的规则（`rule.*`，docs/spec/daemon.md § 23.5），按在文字里的顺序。没有注入时缺省（旧 daemon 的记录也没有）。
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        rules: Vec<String>,
        /// 有生效的规则、但没有注入的原因。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        rules_skipped: Option<RulesSkipped>,
    },
    /// 关联会话的一轮结束了：agent 这一轮的最后一段话（≤ 4 KiB，在码点边界截断）。这一轮没有文字时 `text` 为空。
    /// `text` 是 agent 写的，按会话内容对待：不进日志、不进审计；客户端按不可信内容渲染。
    Result {
        session_id: SessionId,
        turn: u64,
        text: String,
        truncated: bool,
        /// 这一轮是流程运行结束之后在它的某个会话里做的（docs/spec/daemon.md § 30.11）：那次运行的 id。普通派发会话的结果没有，
        /// 旧 daemon 的记录也没有。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        run_id: Option<String>,
    },
    /// 人改了状态（这一项有过派发之后才记）。会话引起的变化不在这里：它是算出来的 `activity`，不存、不进「经过」。
    State {
        from: TodoState,
        to: TodoState,
        by: TodoActor,
    },
    /// Twin 把这一项交回给人。`done = true`：不是没做完，而是 Twin 判断已经做完了、请人确认（`reason` 以固定前缀开头）。
    /// 旧版本写的这类事件没有这个字段，按 `reason` 的前缀识别。
    HandedBack {
        reason: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        run_id: Option<String>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        done: bool,
    },
    /// 一个人在 Twin 派出的会话里发了消息，接手了这一项（docs/spec/daemon.md § 26.6、§ 27.4）。`node_id` 有值表示接手发生在那个
    /// 节点上（Twin 用的别的节点）：那个节点记的这一条没有它，Twin 所在节点取回之后记的有。
    TakenOver {
        by: TodoActor,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        node_id: Option<DeviceId>,
    },
    TwinDecision {
        run_id: String,
        action: crate::TwinAction,
        reason: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        skip_reason: Option<crate::TwinSkipReason>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        skip_detail: Option<String>,
    },
    TwinQuestion {
        question_id: String,
    },
    Handler {
        from: TodoHandler,
        to: TodoHandler,
        by: TodoActor,
    },
    /// 周期项（模板）到点复制出了一项；`at_ms` 是这一次规则上的时间。
    /// `manual = true`：人用 `todo.repeat_now` 手动执行的一次，`at_ms` 是执行的时刻。
    RepeatCreated {
        todo_id: String,
        at_ms: TimestampMs,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        manual: bool,
    },
    /// 周期项到点了，但上一次复制出来的还没关闭（或清单已满），这一次没复制。
    RepeatSkipped {
        at_ms: TimestampMs,
    },
    /// Twin 把这一项派到了另一个节点（docs/spec/daemon.md § 27.4）：`todo_id` 是那个节点上的项，`session_id` 是它在那里开的会话
    /// （那个节点上的 id，不是这个节点的会话）。
    RemoteDispatched {
        node_id: DeviceId,
        todo_id: String,
        session_id: SessionId,
    },
    /// 取回了另一个节点上一次派发的结果：`text` 同 `result`（≤ 4 KiB，在码点边界截断），是会话内容，按不可信内容渲染。
    RemoteResult {
        node_id: DeviceId,
        session_id: SessionId,
        text: String,
    },
    /// Twin 派出的会话的 PR 有了变化（docs/spec/daemon.md § 26.9）。字段不叫 `kind`：它是整个枚举的标签。
    /// 不含评审或评论的正文，只有变化的种类和 PR 地址。
    PrEvent {
        session_id: SessionId,
        event: PrEventKind,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        url: Option<String>,
    },
    /// 这一项（周期项复制出来的）在这一轮里读写过模板的跨次状态（docs/spec/daemon.md § 26.11）：紧跟在这一轮的 `result` 后面记，
    /// 只有次数，没有键和值。一轮里没读没写过就没有这一条。计数只在内存里，daemon 重启会丢。
    StateUsage {
        session_id: SessionId,
        turn: u64,
        /// `todo.state_get` / `state_list` / `state_unseen` 的次数。
        reads: u32,
        /// `todo.state_set` / `state_delete` 的次数。
        writes: u32,
    },
    /// 在这一项上开始了一次流程运行（docs/spec/daemon.md § 30.11）。`flow_name` 是用户内容，「经过」本来就按内容对待。
    FlowStarted {
        run_id: String,
        flow_id: String,
        flow_name: String,
        by: TodoActor,
        /// 返工运行：对哪一次运行的交付提出的修改（§ 30.6「返工」）。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        rework_of: Option<String>,
    },
    /// 运行停下来等人：停在 `gate` 上时 `reason = "gate"`，暂停时是暂停的原因。`user` 和带着 `resume_at_ms` 的 `usage_limit` 不记。
    FlowWaiting {
        run_id: String,
        reason: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        node: Option<String>,
    },
    /// 暂停的运行被恢复了。
    FlowResumed {
        run_id: String,
        by: TodoActor,
    },
    /// 运行结束了。
    FlowFinished {
        run_id: String,
        outcome: FlowRunOutcome,
        /// 这次运行一共派发了几次。
        dispatches: u32,
    },
    #[serde(other)]
    Unknown,
}

/// [`TodoEventData::FlowFinished`] 的结局。
/// 更新的 daemon 发来的、这个版本不认识的取值，在线路上是它原来的字符串（比如 `choice`），不是字面的 `unknown`：TypeScript 代码要放在 default 分支里处理，不能去匹配 `"unknown"`。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FlowRunOutcome {
    /// 定义走完了。
    Done,
    /// 被取消。
    Cancelled,
    #[serde(other)]
    Unknown,
}

/// [`TodoEventData::PrEvent`] 的种类。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PrEventKind {
    /// 检查从非失败变成失败。
    ChecksFailed,
    Merged,
    /// 关闭但没有合并。
    Closed,
    /// 评审意见的条数增加，或最新一条的时间变新。
    Reviewed,
    /// 这个版本不认识的种类；daemon 自己不产生它。
    #[serde(other)]
    Unknown,
}

/// 「经过」里的一条：只追加，没有修改、删除一条的方法；删除这一项时一起删。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct TodoEvent {
    /// 这一项内从 1 递增。
    pub seq: u64,
    pub ts_ms: TimestampMs,
    #[serde(flatten)]
    pub data: TodoEventData,
}

/// `todo.event` 通知：这一项的「经过」多了一条，发给所有在线客户端。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct TodoEventNotice {
    pub todo_id: String,
    pub event: TodoEvent,
}

// ---------------- 周期项的跨次状态（docs/spec/daemon.md § 26.11） ----------------
//
// 状态属于模板（`repeat.keep_state`）；参数里的 `id` 可以是模板，也可以是它复制出来的某一项（经 `source.todo_id` 找到模板），
// 两种写法读写的是同一份。键和值是不透明的字符串，daemon 不解释它们；它们是用户内容（不进日志、不进审计）。
// 读、写、删单个键、列出、筛未见过的，agent 标记的调用方（自报 `mcp` 的连接、`agent: true`）也能调；清空只由人调。

/// 状态里的一条。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct RepeatStateEntry {
    /// 非空，≤ 200 字节，不含控制字符和 U+2028 / U+2029。
    pub key: String,
    /// ≤ 1 KiB，可以是空串。
    pub value: String,
    /// 最近一次写这个键的时间。
    pub written_ms: TimestampMs,
}

/// `todo.state_get`。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct RepeatStateGetParams {
    /// 模板或它复制出来的某一项。
    pub id: String,
    pub key: String,
    /// 调用方自报「这是 agent」（同 `todo.add`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<bool>,
    /// 调用来自哪个会话（CLI 读 `ANYCON_SESSION_ID`）。这个会话存在时，daemon 核对它是从这个模板的某次复制派出的，不是 → `forbidden`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin_session: Option<SessionId>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct RepeatStateGetResult {
    /// 状态所属的模板。
    pub template_id: String,
    /// 没存着这个键时没有。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entry: Option<RepeatStateEntry>,
}

/// `todo.state_set`：写一个键（已有就覆盖）。满 2 000 条时淘汰最久没被写过的。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct RepeatStateSetParams {
    pub id: String,
    pub key: String,
    /// 缺省空串。
    #[serde(default)]
    pub value: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin_session: Option<SessionId>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct RepeatStateSetResult {
    pub template_id: String,
    /// 写完之后的条数。
    pub count: u32,
    /// 为了不超过上限淘汰了几条（最久没被写过的）。
    #[serde(default, skip_serializing_if = "is_zero")]
    pub evicted: u32,
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

/// `todo.state_delete`：删一个键；没存着也不是错。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct RepeatStateDeleteParams {
    pub id: String,
    pub key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin_session: Option<SessionId>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct RepeatStateDeleteResult {
    pub template_id: String,
    /// 这个键原来存着。
    pub deleted: bool,
    pub count: u32,
}

/// `todo.state_list`：按键（按字节）从小到大翻页。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct RepeatStateListParams {
    pub id: String,
    /// 只列以它开头的键。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prefix: Option<String>,
    /// 只列排在这个键后面的（翻页：上一页最后一条的 `key`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<String>,
    /// 缺省 200，上限 1000（0 按 1）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin_session: Option<SessionId>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct RepeatStateListResult {
    pub template_id: String,
    pub entries: Vec<RepeatStateEntry>,
    /// 这个模板的总条数（不看 `prefix`）。
    pub total: u32,
    /// 匹配 `prefix` 的条数（没给 `prefix` 时等于 `total`）。
    pub matched: u32,
    pub has_more: bool,
}

/// `todo.state_unseen`：给一组键，返回其中没存着的。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct RepeatStateUnseenParams {
    pub id: String,
    /// 最多 2 000 个；每个的校验同 `key`。
    pub keys: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin_session: Option<SessionId>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct RepeatStateUnseenResult {
    pub template_id: String,
    /// 按请求里的顺序，去重。
    pub unseen: Vec<String>,
}

/// `todo.state_clear`：清空这个模板的全部状态。只由人调用。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct RepeatStateClearParams {
    pub id: String,
    /// 带了 `true` → `forbidden`（同自报 `mcp` 的连接）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct RepeatStateClearResult {
    pub template_id: String,
    pub removed: u32,
}

/// `todo.state_changed` 通知：一个模板的状态被写、删或清空了。只有模板 id 和条数，不带键和值；客户端要看内容就 `todo.state_list`。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct RepeatStateChanged {
    /// 模板的 id。
    pub id: String,
    pub count: u32,
}

/// `todo.repeat_preview`：一个周期项（模板）复制出来的下一项交给 Twin 时会发出的第一条消息，分段标明来源。
/// 给了的字段代替存着的值（表单里还没保存的内容）。`id` 还不在库里时，给了 `title` 就按一个还没保存的模板处理
/// （条数为 0，用法说明里用这个 id：清单项的 id 由客户端生成）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct TodoRepeatPreviewParams {
    pub id: String,
    /// 表单里的标题；校验同 `todo.add`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// 表单里的正文；校验同 `todo.add`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
    /// 表单里的项目，只影响 `rules_text`；空白表示没有项目。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keep_state: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state_hint_off: Option<bool>,
    /// 缺省 `true`（Twin 派发总是带「不 push、不开 PR」；人手动派发也缺省带）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub no_push: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct TodoRepeatPreviewResult {
    /// 和真正派发同一个组装函数得到的全文；新复制出来的项还没有之前的报告，所以没有那一段。
    pub first_message: String,
    pub segments: Vec<PromptSegment>,
    /// 此刻开一个模板所在项目的会话会注入的规则文字（同 `todo.dispatch_preview`）。
    #[serde(default)]
    pub rules_text: String,
    /// 状态用法说明的「抄进正文」版本：命令里用模板的 id（对之后每一次复制都有效），不带条数那一行。
    pub state_usage_text: String,
    /// 这个模板现在存着的条数（开关关着时也照实给）。
    pub state_count: u32,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn todo_roundtrips_and_omits_empty_optionals() {
        let t = Todo {
            id: "a".into(),
            title: "t".into(),
            body: String::new(),
            project: None,
            state: TodoState::Waiting,
            handler: Default::default(),
            due_ms: None,
            source: TodoSource {
                kind: TodoSourceKind::Agent,
                device_id: None,
                session_id: Some("sess_1".into()),
                todo_id: None,
            },
            unreviewed: true,
            created_ms: 1,
            updated_ms: 2,
            closed_ms: None,
            sessions: vec![],
            activity: None,
            repeat: None,
            remote: vec![],
            runs: vec![],
        };
        let v = serde_json::to_value(&t).unwrap();
        assert_eq!(v["state"], "waiting");
        assert_eq!(v["source"]["kind"], "agent");
        assert!(v.get("project").is_none() && v.get("closed_ms").is_none() && v["source"].get("device_id").is_none());
        assert_eq!(serde_json::from_value::<Todo>(v).unwrap(), t);
    }

    #[test]
    fn update_params_accept_a_bare_id_and_snake_case_clear() {
        let p: TodoUpdateParams = serde_json::from_value(serde_json::json!({ "id": "x" })).unwrap();
        assert!(p.clear.is_empty() && p.state.is_none());
        let p: TodoUpdateParams =
            serde_json::from_value(serde_json::json!({ "id": "x", "clear": ["project", "due_ms"] })).unwrap();
        assert_eq!(p.clear, vec![ClearableTodoField::Project, ClearableTodoField::DueMs]);
    }

    #[test]
    fn an_unknown_source_kind_still_parses_and_is_not_human() {
        let v = serde_json::json!({
            "id": "a", "title": "t", "body": "", "state": "open", "unreviewed": false, "created_ms": 1, "updated_ms": 2,
            "source": { "kind": "future", "device_id": "d" }
        });
        let t: Todo = serde_json::from_value(v).unwrap();
        assert_eq!(t.source.kind, TodoSourceKind::Unknown);
        assert_eq!(t.source.device_id.as_deref(), Some("d"));
    }

    #[test]
    fn delete_params_accept_a_bare_id_and_an_optional_condition() {
        let p: TodoDeleteParams = serde_json::from_value(serde_json::json!({ "id": "x" })).unwrap();
        assert_eq!(p.if_updated_ms, None);
        let p: TodoDeleteParams = serde_json::from_value(serde_json::json!({ "id": "x", "if_updated_ms": 5 })).unwrap();
        assert_eq!(p.if_updated_ms, Some(5));
        assert!(serde_json::to_value(TodoDeleteParams { id: "x".into(), if_updated_ms: None, if_active_run: None })
            .unwrap()
            .get("if_updated_ms")
            .is_none());
    }

    #[test]
    fn the_run_condition_keeps_absent_apart_from_expecting_none() {
        let parse = |extra: serde_json::Value| {
            let mut v = serde_json::json!({ "id": "x" });
            v.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            let update: TodoUpdateParams = serde_json::from_value(v.clone()).unwrap();
            let delete: TodoDeleteParams = serde_json::from_value(v).unwrap();
            assert_eq!(update.if_active_run, delete.if_active_run);
            update.if_active_run
        };
        assert_eq!(parse(serde_json::json!({})), None);
        assert_eq!(parse(serde_json::json!({ "if_active_run": null })), None);
        assert_eq!(parse(serde_json::json!({ "if_active_run": {} })), Some(TodoRunCondition { run_id: None }));
        assert_eq!(
            parse(serde_json::json!({ "if_active_run": { "run_id": "x" } })),
            Some(TodoRunCondition { run_id: Some("x".into()) })
        );
        // 缺省不写出去；`{}` 原样写出去
        let mut delete = TodoDeleteParams { id: "x".into(), if_updated_ms: None, if_active_run: None };
        assert_eq!(serde_json::to_value(&delete).unwrap(), serde_json::json!({ "id": "x" }));
        let update: TodoUpdateParams = serde_json::from_value(serde_json::json!({ "id": "x" })).unwrap();
        assert!(serde_json::to_value(update).unwrap().get("if_active_run").is_none());
        delete.if_active_run = Some(TodoRunCondition::default());
        assert_eq!(serde_json::to_value(&delete).unwrap(), serde_json::json!({ "id": "x", "if_active_run": {} }));
    }

    #[test]
    fn only_done_and_dropped_are_closed() {
        let closed: Vec<_> = [
            TodoState::Open,
            TodoState::Working,
            TodoState::Waiting,
            TodoState::Review,
            TodoState::Done,
            TodoState::Dropped,
        ]
        .into_iter()
        .filter(|s| s.is_closed())
        .collect();
        assert_eq!(closed, vec![TodoState::Done, TodoState::Dropped]);
    }

    #[test]
    fn todo_event_wire_shape() {
        let ev = TodoEvent {
            seq: 3,
            ts_ms: 9,
            data: TodoEventData::State {
                from: TodoState::Open,
                to: TodoState::Waiting,
                by: TodoActor {
                    id: None,
                    kind: TodoSourceKind::Device,
                    device_id: Some("d1".into()),
                    session_id: None,
                },
            },
        };
        let v = serde_json::to_value(&ev).unwrap();
        assert_eq!(
            v,
            serde_json::json!({ "seq": 3, "ts_ms": 9, "kind": "state", "from": "open", "to": "waiting",
                "by": { "kind": "device", "device_id": "d1" } })
        );
        assert_eq!(serde_json::from_value::<TodoEvent>(v).unwrap(), ev);
        let r = TodoEvent {
            seq: 1,
            ts_ms: 1,
            data: TodoEventData::Result {
                session_id: "s".into(),
                turn: 2,
                text: String::new(),
                truncated: false,
                run_id: None,
            },
        };
        let v = serde_json::to_value(&r).unwrap();
        assert_eq!(v["kind"], "result");
        // 普通会话的结果不带 `run_id`，旧记录（没有这个字段）照常读出
        assert!(v.get("run_id").is_none());
        assert_eq!(serde_json::from_value::<TodoEvent>(v.clone()).unwrap(), r);
        let mut follow_up = v;
        follow_up["run_id"] = serde_json::json!("r1");
        let parsed: TodoEvent = serde_json::from_value(follow_up.clone()).unwrap();
        assert!(matches!(&parsed.data, TodoEventData::Result { run_id: Some(id), .. } if id == "r1"));
        assert_eq!(serde_json::to_value(&parsed).unwrap(), follow_up);
    }

    #[test]
    fn an_unknown_activity_from_a_newer_daemon_still_parses() {
        let t: Todo = serde_json::from_value(serde_json::json!({
            "id": "a", "title": "t", "body": "", "state": "open", "source": { "kind": "local" },
            "unreviewed": false, "created_ms": 1, "updated_ms": 1, "activity": "paused"
        }))
        .unwrap();
        assert_eq!(t.activity, Some(TodoActivity::Unknown));
    }

    #[test]
    fn activity_is_left_out_when_absent_and_snake_case_when_present() {
        let mut t: Todo = serde_json::from_value(serde_json::json!({
            "id": "a", "title": "t", "body": "", "state": "open", "source": { "kind": "local" },
            "unreviewed": false, "created_ms": 1, "updated_ms": 1
        }))
        .unwrap();
        assert!(t.activity.is_none() && serde_json::to_value(&t).unwrap().get("activity").is_none());
        t.activity = Some(TodoActivity::Review);
        assert_eq!(serde_json::to_value(&t).unwrap()["activity"], "review");
    }

    #[test]
    fn remote_items_are_left_out_when_empty_and_remote_events_roundtrip() {
        let mut t: Todo = serde_json::from_value(serde_json::json!({
            "id": "a", "title": "t", "body": "", "state": "open", "source": { "kind": "twin", "device_id": "d" },
            "unreviewed": false, "created_ms": 1, "updated_ms": 1
        }))
        .unwrap();
        assert!(t.remote.is_empty() && serde_json::to_value(&t).unwrap().get("remote").is_none());
        t.remote.push(TodoRemote { node_id: "n".into(), todo_id: "r".into() });
        let v = serde_json::to_value(&t).unwrap();
        assert_eq!(v["remote"], serde_json::json!([{ "node_id": "n", "todo_id": "r" }]));
        assert_eq!(serde_json::from_value::<Todo>(v).unwrap(), t);
        for (data, kind) in [
            (
                TodoEventData::RemoteDispatched { node_id: "n".into(), todo_id: "r".into(), session_id: "s".into() },
                "remote_dispatched",
            ),
            (
                TodoEventData::RemoteResult { node_id: "n".into(), session_id: "s".into(), text: "done".into() },
                "remote_result",
            ),
        ] {
            let ev = TodoEvent { seq: 1, ts_ms: 2, data };
            let v = serde_json::to_value(&ev).unwrap();
            assert_eq!(v["kind"], kind);
            assert_eq!(serde_json::from_value::<TodoEvent>(v).unwrap(), ev);
        }
    }

    #[test]
    fn todo_without_sessions_field_reads_as_empty() {
        let v = serde_json::json!({
            "id": "a", "title": "t", "body": "", "state": "open", "source": { "kind": "local" },
            "unreviewed": false, "created_ms": 1, "updated_ms": 1
        });
        assert!(serde_json::from_value::<Todo>(v).unwrap().sessions.is_empty());
    }
}

#[cfg(test)]
mod twin_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn legacy_todos_default_to_me_and_future_handlers_are_safe() {
        let value = json!({"id":"t", "title":"t", "body":"", "state":"open", "source":{"kind":"local"},
            "unreviewed":false, "created_ms":1, "updated_ms":1});
        let todo: Todo = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(todo.handler, TodoHandler::Me);
        let mut future = value;
        future["handler"] = json!("future");
        let todo: Todo = serde_json::from_value(future).unwrap();
        assert_eq!(todo.handler, TodoHandler::Unknown);
        assert_eq!(serde_json::from_value::<TodoSourceKind>(json!("twin")).unwrap(), TodoSourceKind::Twin);
    }

    #[test]
    fn history_accepts_future_kinds_and_roundtrips_twin_events() {
        let unknown: TodoEvent =
            serde_json::from_value(json!({"seq":1,"ts_ms":2,"kind":"future","extra":{"a":3}})).unwrap();
        assert_eq!(unknown.data, TodoEventData::Unknown);
        for value in [
            json!({"kind":"handed_back", "reason":"Review needed"}),
            json!({"kind":"handed_back", "reason":"Review needed", "run_id":"r"}),
            json!({"kind":"taken_over", "by":{"kind":"device", "device_id":"d"}}),
            json!({"kind":"taken_over", "by":{"kind":"device", "device_id":"d"}, "node_id":"n"}),
            json!({"kind":"twin_decision", "run_id":"r", "action":"wait", "reason":"Running"}),
            json!({"kind":"twin_question", "question_id":"q"}),
            json!({"kind":"handler", "from":"me", "to":"twin", "by":{"kind":"twin", "id":"local"}}),
            json!({"kind":"pr_event", "session_id":"s", "event":"checks_failed"}),
            json!({"kind":"pr_event", "session_id":"s", "event":"reviewed", "url":"https://github.com/o/r/pull/1"}),
        ] {
            let event: TodoEventData = serde_json::from_value(value.clone()).unwrap();
            assert_eq!(serde_json::to_value(event).unwrap(), value);
        }
    }

    #[test]
    fn unknown_pr_event_kinds_and_triggers_do_not_fail_parsing() {
        let e: TodoEventData =
            serde_json::from_value(json!({"kind":"pr_event", "session_id":"s", "event":"future"})).unwrap();
        assert_eq!(e, TodoEventData::PrEvent { session_id: "s".into(), event: PrEventKind::Unknown, url: None });
        assert_eq!(serde_json::from_value::<crate::TwinTrigger>(json!("pr")).unwrap(), crate::TwinTrigger::Pr);
        assert_eq!(serde_json::from_value::<crate::TwinTrigger>(json!("future")).unwrap(), crate::TwinTrigger::Unknown);
    }

    #[test]
    fn old_mode_and_judge_info_default_new_fields() {
        let m: crate::ModeInfo = serde_json::from_value(json!({"id":"ask", "label":"Ask", "risk":"normal"})).unwrap();
        assert!(!m.unattended);
        let j: crate::JudgeInfo = serde_json::from_value(json!({"backends":[],"daily_calls":20})).unwrap();
        assert!(j.advisor.is_none());
    }
}

#[cfg(test)]
mod repeat_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn repeat_roundtrips_and_future_kinds_and_events_are_safe() {
        let r = TodoRepeat {
            kind: TodoRepeatKind::Weekly,
            at: "09:30".into(),
            weekday: Some(1),
            days: None,
            every_min: None,
            until: None,
            auto_close: false,
            keep_state: false,
            state_hint_off: false,
            next_ms: None,
        };
        let v = serde_json::to_value(&r).unwrap();
        assert_eq!(v, json!({"kind":"weekly","at":"09:30","weekday":1}));
        assert_eq!(serde_json::from_value::<TodoRepeat>(v).unwrap(), r);
        let daily = serde_json::to_value(TodoRepeat {
            kind: TodoRepeatKind::Daily,
            at: "00:00".into(),
            weekday: None,
            days: None,
            every_min: None,
            until: None,
            auto_close: false,
            keep_state: false,
            state_hint_off: false,
            next_ms: None,
        });
        assert!(daily.unwrap().get("weekday").is_none());
        let future: TodoRepeat = serde_json::from_value(json!({"kind":"monthly","at":"09:00"})).unwrap();
        assert_eq!(future.kind, TodoRepeatKind::Unknown);
    }

    #[test]
    fn interval_rule_and_manual_event_keep_their_wire_shape() {
        let v =
            json!({"kind":"interval","at":"09:00","days":"weekdays","every_min":120,"until":"18:00","auto_close":true});
        let r: TodoRepeat = serde_json::from_value(v.clone()).unwrap();
        assert_eq!(
            (r.kind, r.days, r.every_min, r.until.as_deref(), r.auto_close),
            (TodoRepeatKind::Interval, Some(TodoRepeatDays::Weekdays), Some(120), Some("18:00"), true)
        );
        assert_eq!(serde_json::to_value(&r).unwrap(), v);
        let future: TodoRepeat =
            serde_json::from_value(json!({"kind":"interval","at":"09:00","days":"monthly"})).unwrap();
        assert_eq!(future.days, Some(TodoRepeatDays::Unknown));
        let created = json!({"kind":"repeat_created","todo_id":"n","at_ms":5,"manual":true});
        let ev: TodoEventData = serde_json::from_value(created.clone()).unwrap();
        assert_eq!(serde_json::to_value(ev).unwrap(), created);
    }

    #[test]
    fn repeat_source_and_events_keep_their_wire_shape() {
        let src: TodoSource = serde_json::from_value(json!({"kind":"repeat","todo_id":"t"})).unwrap();
        assert_eq!((src.kind, src.todo_id.as_deref()), (TodoSourceKind::Repeat, Some("t")));
        for value in
            [json!({"kind":"repeat_created","todo_id":"n","at_ms":5}), json!({"kind":"repeat_skipped","at_ms":5})]
        {
            let event: TodoEventData = serde_json::from_value(value.clone()).unwrap();
            assert_eq!(serde_json::to_value(event).unwrap(), value);
        }
        let p: TodoUpdateParams = serde_json::from_value(json!({"id":"x","clear":["repeat"]})).unwrap();
        assert_eq!(p.clear, vec![ClearableTodoField::Repeat]);
    }

    #[test]
    fn state_switches_are_left_out_when_off_and_old_rules_read_as_off() {
        let r: TodoRepeat = serde_json::from_value(json!({"kind":"daily","at":"09:00"})).unwrap();
        assert!(!r.keep_state && !r.state_hint_off);
        let on = TodoRepeat { keep_state: true, ..r.clone() };
        assert_eq!(serde_json::to_value(&on).unwrap(), json!({"kind":"daily","at":"09:00","keep_state":true}));
        let quiet = TodoRepeat { keep_state: true, state_hint_off: true, ..r };
        let v = serde_json::to_value(&quiet).unwrap();
        assert_eq!(v, json!({"kind":"daily","at":"09:00","keep_state":true,"state_hint_off":true}));
        assert_eq!(serde_json::from_value::<TodoRepeat>(v).unwrap(), quiet);
    }

    #[test]
    fn state_usage_events_segments_and_notices_keep_their_wire_shape() {
        let v = json!({"kind":"state_usage","session_id":"s","turn":2,"reads":3,"writes":1});
        let e: TodoEventData = serde_json::from_value(v.clone()).unwrap();
        assert_eq!(e, TodoEventData::StateUsage { session_id: "s".into(), turn: 2, reads: 3, writes: 1 });
        assert_eq!(serde_json::to_value(e).unwrap(), v);
        let seg: PromptSegment = serde_json::from_value(json!({"kind":"state_usage","text":"x"})).unwrap();
        assert_eq!(seg.kind, PromptSegmentKind::StateUsage);
        let future: PromptSegment = serde_json::from_value(json!({"kind":"future","text":"x"})).unwrap();
        assert_eq!(future.kind, PromptSegmentKind::Unknown);
        // 旧 daemon 的预览没有 segments
        let old: TodoDispatchPreviewResult = serde_json::from_value(json!({"first_message":"m"})).unwrap();
        assert!(old.segments.is_empty());
        let set = RepeatStateSetResult { template_id: "t".into(), count: 3, evicted: 0 };
        assert_eq!(serde_json::to_value(set).unwrap(), json!({"template_id":"t","count":3}));
        let p: RepeatStateSetParams = serde_json::from_value(json!({"id":"t","key":"k"})).unwrap();
        assert_eq!(p.value, "");
    }
}
