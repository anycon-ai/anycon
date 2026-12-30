//! 清单（`todo.*`，docs/spec/daemon.md § 21）：每个节点一份个人待办，存在 daemon 的 SQLite 里。
//!
//! 所有写操作（新建、修改、删除、保留期清理）在 [`Store::todo_lock`](crate::store::Store::todo_lock) 里串行：
//! 「id 已存在就原样返回」「未关闭的项 ≤ 1000」「未收下的项 ≤ 100」都是读了再写，并发的两次不能各自通过检查。
//! 新建 / 修改 / 删除之后向所有在线客户端发 `todo.changed`，并写审计（§ 21.5）。
//!
//! `title` / `body` 是用户内容：不进日志，不进审计（审计只记长度和字段名）。

use std::sync::Arc;

use anycon_protocol::{
    methods, ClearableTodoField, ErrorCode, RpcError, Todo, TodoAddParams, TodoChanged, TodoDeleteParams,
    TodoEventData, TodoHandler, TodoIdParams, TodoListParams, TodoListResult, TodoRepeat, TodoRepeatDays,
    TodoRepeatKind, TodoSource, TodoSourceKind, TodoState, TodoUpdateParams,
};
use futures::StreamExt;
use serde_json::json;
use sqlx::Row;

use crate::clients::{Caller, Clients};
use crate::daemon::Ctx;
use crate::store::{Store, StoreError};
use crate::util::now_ms;

/// 标题的字符数上限（去掉首尾空白之后）。
pub const MAX_TITLE_CHARS: usize = 200;
/// 正文的字节上限。
pub const MAX_BODY_BYTES: usize = 16 * 1024;
/// 项目名的字符数上限（不校验项目存在，只防止塞进超长的东西）。
pub const MAX_PROJECT_CHARS: usize = 200;
/// 间隔规则两次之间的分钟数范围。
pub const MIN_EVERY_MIN: u32 = 15;
pub const MAX_EVERY_MIN: u32 = 720;
/// 没关闭的项最多这么多。
pub const MAX_OPEN: i64 = 1000;
/// 没被收下（`unreviewed`）的项最多这么多：agent 占不满清单。
pub const MAX_UNREVIEWED: i64 = 100;
/// 一台 Twin 设备（另一个节点的 Twin）最多有这么多没关闭的项：它占不满清单（docs/spec/daemon.md § 27.3）。
pub const MAX_TWIN_DEVICE_OPEN: i64 = 100;
/// `todo.list` 的 `limit` 缺省值和上限。
pub const DEFAULT_LIMIT: u32 = 200;
pub const MAX_LIMIT: u32 = 1000;
/// 一页各项序列化后的字节预算：经 hub 的一条响应有上限（重组后的密文 ≤ 16 MiB），1000 项各带 16 KiB 正文会超过它。
pub const PAGE_BYTE_BUDGET: usize = 1024 * 1024;

type RpcResult<T> = Result<T, RpcError>;

fn internal(e: StoreError) -> RpcError {
    // 只带数据库错误本身，不带任何清单内容
    tracing::warn!(error = %e, "todo storage error");
    RpcError::new(ErrorCode::Internal, "todo storage error")
}

/// `invalid`，带 `data.field`（出问题的参数）和可选的 `data.reason`。
fn invalid(field: &str, reason: Option<&str>, message: String) -> RpcError {
    let mut e = RpcError::new(ErrorCode::Invalid, message);
    if let Some(d) = e.data.as_mut() {
        d.field = Some(field.to_string());
        d.reason = reason.map(str::to_string);
    }
    e
}

fn not_found(id: &str) -> RpcError {
    RpcError::new(ErrorCode::NotFound, format!("todo {id} not found"))
}

// ---------------- 校验 ----------------

/// `id` 必须是小写带连字符的 UUID（客户端生成，`todo.add` 按它幂等）。不做规范化：客户端自己留着一份 id，
/// 悄悄改写会让它对不上；`todo.add` / `todo.update` / `todo.delete` 对不规范的 id 一律 `invalid`（`data.field = "id"`）。
pub(crate) fn check_id(id: &str) -> RpcResult<()> {
    let canonical = uuid::Uuid::parse_str(id).is_ok_and(|u| u.hyphenated().to_string() == id);
    if canonical {
        Ok(())
    } else {
        Err(invalid("id", None, "id must be a lowercase hyphenated UUID".into()))
    }
}

/// 标题：去掉首尾空白之后 1–200 个 Unicode 码点，单行（不含控制字符，也不含 U+2028 / U+2029 这两个行分隔符）。返回去掉空白后的标题。
pub(crate) fn check_title(title: &str) -> RpcResult<String> {
    let t = title.trim();
    if t.is_empty() {
        return Err(invalid("title", None, "title must not be empty".into()));
    }
    if t.chars().count() > MAX_TITLE_CHARS {
        return Err(invalid("title", None, format!("title must be at most {MAX_TITLE_CHARS} characters")));
    }
    if t.chars().any(crate::config::is_line_break_or_control) {
        return Err(invalid("title", None, "title must be a single line".into()));
    }
    Ok(t.to_string())
}

pub(crate) fn check_body(body: &str) -> RpcResult<()> {
    if body.len() > MAX_BODY_BYTES {
        return Err(invalid("body", None, format!("body must be at most {} KiB", MAX_BODY_BYTES / 1024)));
    }
    Ok(())
}

pub(crate) fn check_project(project: &str) -> RpcResult<String> {
    let p = project.trim();
    if p.is_empty() || p.chars().count() > MAX_PROJECT_CHARS || p.chars().any(crate::config::is_line_break_or_control) {
        return Err(invalid(
            "project",
            None,
            format!("project must be 1-{MAX_PROJECT_CHARS} characters without control characters"),
        ));
    }
    Ok(p.to_string())
}

/// 交给 Twin 必须是人的明确决定，未收下的项不能借处理人变更自动收下。
fn check_handler(caller: &Caller, agent: bool, handler: Option<TodoHandler>, unreviewed: bool) -> RpcResult<()> {
    match handler {
        Some(TodoHandler::Unknown) => Err(invalid("handler", None, "unknown handler".into())),
        Some(TodoHandler::Twin) if caller.is_mcp() || agent => {
            Err(RpcError::new(ErrorCode::Forbidden, "agents cannot assign todos to the twin"))
        }
        Some(TodoHandler::Twin) if unreviewed => {
            Err(invalid("handler", Some("unreviewed"), "review the todo before assigning it to the twin".into()))
        }
        _ => Ok(()),
    }
}

/// 周期规则的字段（`data.reason` 是出问题的字段名）：
/// - `at` 是 `HH:MM`（00:00–23:59）；
/// - `weekday`：`weekly`、或 `interval` 且 `days = weekly` 时必须是 1–7，别的情况不能带；
/// - `interval` 必须带 `days`（不认识的值 → `kind`）、`every_min`（15–720）、`until`（`HH:MM`，同一天内严格晚于 `at`），别的种类不能带这三项。
fn check_repeat(r: &TodoRepeat) -> RpcResult<()> {
    if r.kind == TodoRepeatKind::Unknown {
        return Err(invalid("repeat", Some("kind"), "unknown repeat kind".into()));
    }
    let Some(at) = crate::todo_repeat::parse_at(&r.at) else {
        return Err(invalid("repeat", Some("at"), "repeat.at must be HH:MM between 00:00 and 23:59".into()));
    };
    let weekday_needed = match r.kind {
        TodoRepeatKind::Weekly => true,
        TodoRepeatKind::Interval => {
            let Some(days) = r.days else {
                return Err(invalid("repeat", Some("days"), "an interval repeat needs days".into()));
            };
            if days == TodoRepeatDays::Unknown {
                return Err(invalid("repeat", Some("kind"), "unknown repeat days".into()));
            }
            let every = r.every_min.filter(|e| (MIN_EVERY_MIN..=MAX_EVERY_MIN).contains(e));
            if every.is_none() {
                return Err(invalid(
                    "repeat",
                    Some("every_min"),
                    format!("repeat.every_min must be between {MIN_EVERY_MIN} and {MAX_EVERY_MIN} minutes"),
                ));
            }
            let until = r.until.as_deref().and_then(crate::todo_repeat::parse_at);
            if until.is_none_or(|u| u.0 * 60 + u.1 <= at.0 * 60 + at.1) {
                return Err(invalid(
                    "repeat",
                    Some("until"),
                    "repeat.until must be HH:MM later than repeat.at on the same day".into(),
                ));
            }
            days == TodoRepeatDays::Weekly
        }
        _ => false,
    };
    if r.kind != TodoRepeatKind::Interval {
        if r.days.is_some() {
            return Err(invalid("repeat", Some("days"), "only an interval repeat takes days".into()));
        }
        if r.every_min.is_some() {
            return Err(invalid("repeat", Some("every_min"), "only an interval repeat takes every_min".into()));
        }
        if r.until.is_some() {
            return Err(invalid("repeat", Some("until"), "only an interval repeat takes until".into()));
        }
    }
    match (weekday_needed, r.weekday) {
        (true, Some(1..=7)) | (false, None) => Ok(()),
        (true, _) => {
            Err(invalid("repeat", Some("weekday"), "a weekly repeat needs weekday 1 (Monday) to 7 (Sunday)".into()))
        }
        (false, Some(_)) => Err(invalid("repeat", Some("weekday"), "only a weekly repeat takes a weekday".into())),
    }?;
    // 「不带用法说明」只对开着跨次状态的模板有意义（§ 26.11）
    if r.state_hint_off && !r.keep_state {
        return Err(invalid("repeat", Some("state_hint_off"), "repeat.state_hint_off needs repeat.keep_state".into()));
    }
    Ok(())
}

/// 两条规则的时间安排是否相同（`auto_close`、`keep_state`、`state_hint_off` 不算：改它们不改变下一次什么时候复制）。
fn same_schedule(a: &Option<TodoRepeat>, b: &Option<TodoRepeat>) -> bool {
    let schedule =
        |r: &TodoRepeat| TodoRepeat { auto_close: false, keep_state: false, state_hint_off: false, ..r.clone() };
    match (a, b) {
        (Some(a), Some(b)) => schedule(a) == schedule(b),
        (None, None) => true,
        _ => false,
    }
}

/// 周期规则只由人设置：自报 `mcp` 的连接或 `agent: true` 的写入不能设置、也不能清掉它。
fn check_repeat_actor(caller: &Caller, agent: bool) -> RpcResult<()> {
    if caller.is_mcp() || agent {
        return Err(RpcError::new(ErrorCode::Forbidden, "agents cannot set or clear a todo's repeat rule"));
    }
    Ok(())
}

fn check_due(due_ms: u64) -> RpcResult<u64> {
    if due_ms > i64::MAX as u64 {
        return Err(invalid("due_ms", None, "due_ms is out of range".into()));
    }
    Ok(due_ms)
}

// ---------------- 存储 ----------------

pub(crate) fn row_to_todo(r: &sqlx::sqlite::SqliteRow) -> Todo {
    // 库里不认识的 `source_kind` 字符串（比如降级到旧版本之后读到更新版本写的种类）按 `local` 读：这是一个已知的降级行为，
    // 旧版本不知道那个种类，更新的版本会把它读回原样。这里不改它。
    let kind = match r.get::<String, _>("source_kind").as_str() {
        "device" => TodoSourceKind::Device,
        "agent" => TodoSourceKind::Agent,
        "twin" => TodoSourceKind::Twin,
        "repeat" => TodoSourceKind::Repeat,
        _ => TodoSourceKind::Local,
    };
    let state = match r.get::<String, _>("state").as_str() {
        "working" => TodoState::Working,
        "waiting" => TodoState::Waiting,
        "review" => TodoState::Review,
        "done" => TodoState::Done,
        "dropped" => TodoState::Dropped,
        _ => TodoState::Open,
    };
    Todo {
        id: r.get("id"),
        title: r.get("title"),
        body: r.get("body"),
        project: r.get("project"),
        state,
        handler: match r.get::<String, _>("handler").as_str() {
            "twin" => TodoHandler::Twin,
            "me" => TodoHandler::Me,
            _ => TodoHandler::Unknown,
        },
        due_ms: r.get::<Option<i64>, _>("due_ms").map(|v| v as u64),
        source: TodoSource {
            kind,
            device_id: r.get("source_device"),
            session_id: r.get("source_session"),
            todo_id: r.get("source_todo"),
        },
        unreviewed: r.get::<i64, _>("unreviewed") != 0,
        created_ms: r.get::<i64, _>("created_ms") as u64,
        updated_ms: r.get::<i64, _>("updated_ms") as u64,
        closed_ms: r.get::<Option<i64>, _>("closed_ms").map(|v| v as u64),
        // 关联的会话不在 `todos` 表里，读出来之后由 `todo_get` / `todo_page` 补上；`activity` 是算出来的，不存
        sessions: Vec::new(),
        runs: Vec::new(),
        activity: None,
        repeat: repeat_of_row(r),
        remote: Vec::new(),
    }
}

/// 库里的周期规则；种类字符串不认识（更新版本写的）读成 `Unknown`，调度器不处理它。
fn repeat_of_row(r: &sqlx::sqlite::SqliteRow) -> Option<TodoRepeat> {
    let kind = r.get::<Option<String>, _>("repeat_kind")?;
    Some(TodoRepeat {
        kind: match kind.as_str() {
            "daily" => TodoRepeatKind::Daily,
            "weekdays" => TodoRepeatKind::Weekdays,
            "weekly" => TodoRepeatKind::Weekly,
            "interval" => TodoRepeatKind::Interval,
            _ => TodoRepeatKind::Unknown,
        },
        at: r.get::<Option<String>, _>("repeat_at").unwrap_or_default(),
        weekday: r.get::<Option<i64>, _>("repeat_weekday").map(|v| v as u8),
        days: r.get::<Option<String>, _>("repeat_days").map(|d| match d.as_str() {
            "daily" => TodoRepeatDays::Daily,
            "weekdays" => TodoRepeatDays::Weekdays,
            "weekly" => TodoRepeatDays::Weekly,
            _ => TodoRepeatDays::Unknown,
        }),
        every_min: r.get::<Option<i64>, _>("repeat_every_min").map(|v| v as u32),
        until: r.get("repeat_until"),
        auto_close: r.get::<i64, _>("repeat_auto_close") != 0,
        keep_state: r.get::<i64, _>("repeat_keep_state") != 0,
        state_hint_off: r.get::<i64, _>("repeat_state_hint_off") != 0,
        next_ms: None,
    })
}

pub(crate) fn source_kind_str(k: TodoSourceKind) -> &'static str {
    match k {
        TodoSourceKind::Device => "device",
        TodoSourceKind::Local => "local",
        TodoSourceKind::Agent => "agent",
        TodoSourceKind::Twin => "twin",
        TodoSourceKind::Repeat => "repeat",
        // daemon 自己不产生 `Unknown`（它只在客户端解析更新版本的数据时出现），`todo_insert` 也拒绝写它；
        // 这里只是让匹配保持完整，并且绝不能落到人的来源上
        TodoSourceKind::Unknown => "unknown",
    }
}

/// [`Store::todo_save`]，可以在事务里用（派发把这一项的修改、关联和「经过」放在同一个事务里）。
pub(crate) async fn save_todo_on<'e, E>(db: E, t: &Todo) -> Result<(), StoreError>
where
    E: sqlx::Executor<'e, Database = sqlx::Sqlite>,
{
    sqlx::query(
        "UPDATE todos SET title = ?, body = ?, project = ?, state = ?, due_ms = ?, unreviewed = ?, \
         updated_ms = ?, closed_ms = ?, handler = ?, repeat_kind = ?, repeat_at = ?, repeat_weekday = ?, \
         repeat_days = ?, repeat_every_min = ?, repeat_until = ?, repeat_auto_close = ?, repeat_keep_state = ?, \
         repeat_state_hint_off = ? WHERE id = ?",
    )
    .bind(&t.title)
    .bind(&t.body)
    .bind(&t.project)
    .bind(t.state.as_str())
    .bind(t.due_ms.map(|v| v as i64))
    .bind(t.unreviewed as i64)
    .bind(t.updated_ms as i64)
    .bind(t.closed_ms.map(|v| v as i64))
    .bind(t.handler.as_str())
    .bind(t.repeat.as_ref().map(|r| r.kind.as_str()))
    .bind(t.repeat.as_ref().map(|r| r.at.clone()))
    .bind(t.repeat.as_ref().and_then(|r| r.weekday).map(i64::from))
    .bind(t.repeat.as_ref().and_then(|r| r.days).map(|d| d.as_str()))
    .bind(t.repeat.as_ref().and_then(|r| r.every_min).map(i64::from))
    .bind(t.repeat.as_ref().and_then(|r| r.until.clone()))
    .bind(t.repeat.as_ref().is_some_and(|r| r.auto_close) as i64)
    .bind(t.repeat.as_ref().is_some_and(|r| r.keep_state) as i64)
    .bind(t.repeat.as_ref().is_some_and(|r| r.state_hint_off) as i64)
    .bind(&t.id)
    .execute(db)
    .await?;
    Ok(())
}

/// 新建清单项，可与处理人「经过」放在同一个事务里。
pub(crate) async fn insert_todo_on<'e, E>(db: E, t: &Todo) -> Result<(), StoreError>
where
    E: sqlx::Executor<'e, Database = sqlx::Sqlite>,
{
    // `Unknown` 只存在于客户端的解析里：daemon 不能把它写进库（读回去会变成别的种类）
    if t.source.kind == TodoSourceKind::Unknown {
        return Err(StoreError::Io(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "a todo cannot have an unknown source kind",
        )));
    }
    sqlx::query(
        "INSERT INTO todos (id, title, body, project, state, due_ms, source_kind, source_device, source_session, \
         unreviewed, created_ms, updated_ms, closed_ms, handler, repeat_kind, repeat_at, repeat_weekday, source_todo, \
         repeat_days, repeat_every_min, repeat_until, repeat_auto_close, repeat_keep_state, repeat_state_hint_off) \
         VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)",
    )
    .bind(&t.id)
    .bind(&t.title)
    .bind(&t.body)
    .bind(&t.project)
    .bind(t.state.as_str())
    .bind(t.due_ms.map(|v| v as i64))
    .bind(source_kind_str(t.source.kind))
    .bind(&t.source.device_id)
    .bind(&t.source.session_id)
    .bind(t.unreviewed as i64)
    .bind(t.created_ms as i64)
    .bind(t.updated_ms as i64)
    .bind(t.closed_ms.map(|v| v as i64))
    .bind(t.handler.as_str())
    .bind(t.repeat.as_ref().map(|r| r.kind.as_str()))
    .bind(t.repeat.as_ref().map(|r| r.at.clone()))
    .bind(t.repeat.as_ref().and_then(|r| r.weekday).map(i64::from))
    .bind(&t.source.todo_id)
    .bind(t.repeat.as_ref().and_then(|r| r.days).map(|d| d.as_str()))
    .bind(t.repeat.as_ref().and_then(|r| r.every_min).map(i64::from))
    .bind(t.repeat.as_ref().and_then(|r| r.until.clone()))
    .bind(t.repeat.as_ref().is_some_and(|r| r.auto_close) as i64)
    .bind(t.repeat.as_ref().is_some_and(|r| r.keep_state) as i64)
    .bind(t.repeat.as_ref().is_some_and(|r| r.state_hint_off) as i64)
    .execute(db)
    .await?;
    Ok(())
}

/// 每次真正的修改把 `updated_ms` 设成 `max(现在, 旧值 + 1)`：同一毫秒里的两次写、或者时钟往回拨，都不会让内容变了而 `updated_ms` 不变。
/// 客户端靠 `updated_ms` 判断「这一项自从我读到之后有没有被改过」（`todo.delete` 的 `if_updated_ms`），所以它对同一项必须严格递增。
pub(crate) fn next_updated_ms(now: u64, old: u64) -> u64 {
    now.max(old.saturating_add(1))
}

impl Store {
    pub async fn todo_get(&self, id: &str) -> Result<Option<Todo>, StoreError> {
        let r = sqlx::query("SELECT * FROM todos WHERE id = ?").bind(id).fetch_optional(self.pool()).await?;
        let Some(mut t) = r.as_ref().map(row_to_todo) else { return Ok(None) };
        t.sessions = self.todo_links(id).await?;
        t.runs = self.flow_run_ids(id).await?;
        t.remote = Box::pin(self.todo_remotes(id)).await?;
        Ok(Some(t))
    }

    /// 没关闭的项数。
    pub async fn todo_count_open(&self) -> Result<i64, StoreError> {
        Ok(sqlx::query("SELECT COUNT(*) FROM todos WHERE state NOT IN ('done','dropped')")
            .fetch_one(self.pool())
            .await?
            .get(0))
    }

    /// 没被收下的项数。
    pub async fn todo_count_unreviewed(&self) -> Result<i64, StoreError> {
        Ok(sqlx::query("SELECT COUNT(*) FROM todos WHERE unreviewed = 1").fetch_one(self.pool()).await?.get(0))
    }

    /// 一台 Twin 设备建的、没关闭的项数。
    pub async fn todo_count_open_of_twin_device(&self, device: &str) -> Result<i64, StoreError> {
        Ok(sqlx::query(
            "SELECT COUNT(*) FROM todos WHERE source_kind = 'twin' AND source_device = ? \
             AND state NOT IN ('done','dropped')",
        )
        .bind(device)
        .fetch_one(self.pool())
        .await?
        .get(0))
    }

    pub async fn todo_insert(&self, t: &Todo) -> Result<(), StoreError> {
        insert_todo_on(self.pool(), t).await
    }

    /// 写回可以变的字段（来源和创建时间不变）。
    pub async fn todo_save(&self, t: &Todo) -> Result<(), StoreError> {
        save_todo_on(self.pool(), t).await
    }

    /// 物理删除。返回有没有这一项。
    pub async fn todo_delete(&self, id: &str) -> Result<bool, StoreError> {
        // 项和它的关联、「经过」在同一个事务里删（§ 22.3）
        let mut tx = self.pool().begin().await?;
        let deleted =
            sqlx::query("DELETE FROM todos WHERE id = ?").bind(id).execute(&mut *tx).await?.rows_affected() > 0;
        if deleted {
            sqlx::query("DELETE FROM todo_sessions WHERE todo_id = ?").bind(id).execute(&mut *tx).await?;
            sqlx::query("DELETE FROM todo_remotes WHERE todo_id = ?").bind(id).execute(&mut *tx).await?;
            sqlx::query("DELETE FROM todo_events WHERE todo_id = ?").bind(id).execute(&mut *tx).await?;
            // 运行和它的执行记录跟着这一项（§ 30.11）；会话不动
            crate::flows::run_store::flow_runs_delete_for_todo_on(&mut tx, id).await?;
            // 周期项的跨次状态属于模板（§ 26.11）：模板删了一起删；不是模板的项这里删不到任何行
            sqlx::query("DELETE FROM todo_state WHERE template_id = ?").bind(id).execute(&mut *tx).await?;
        }
        tx.commit().await?;
        Ok(deleted)
    }

    /// 关闭时间早于 `before_ms` 的项 id（`history_retention`）。
    pub async fn todos_closed_before(&self, before_ms: u64) -> Result<Vec<String>, StoreError> {
        let rows = sqlx::query(
            "SELECT id FROM todos WHERE state IN ('done','dropped') AND closed_ms IS NOT NULL AND closed_ms < ?",
        )
        .bind(before_ms as i64)
        .fetch_all(self.pool())
        .await?;
        Ok(rows.into_iter().map(|r| r.get::<String, _>(0)).collect())
    }

    /// 一页：`(updated_ms, id)` 从新到旧。按字节预算和条数截断，`has_more` 表示后面还有没给出的项。
    /// `owner` 给了就只列这台 Twin 设备建的项（`source` 是它）。
    pub async fn todo_page(
        &self,
        p: &TodoListParams,
        limit: usize,
        owner: Option<&str>,
    ) -> Result<TodoListResult, StoreError> {
        // 固定的 SQL，可选的过滤条件用 `? IS NULL OR …` 表达（不拼接字符串）
        let (before_ms, before_id) = match &p.before {
            Some(b) => (Some(b.updated_ms.min(i64::MAX as u64) as i64), Some(b.id.clone())),
            None => (None, None),
        };
        let q = sqlx::query(
            "SELECT * FROM todos \
             WHERE (? = 1 OR state NOT IN ('done','dropped')) \
               AND (? IS NULL OR project = ?) \
               AND (? IS NULL OR (source_kind = 'twin' AND source_device = ?)) \
               AND (? IS NULL OR updated_ms < ? OR (updated_ms = ? AND id < ?)) \
             ORDER BY updated_ms DESC, id DESC",
        )
        .bind(p.include_closed.unwrap_or(false) as i64)
        .bind(&p.project)
        .bind(&p.project)
        .bind(owner)
        .bind(owner)
        .bind(before_ms)
        .bind(before_ms)
        .bind(before_ms)
        .bind(before_id);
        let mut rows = q.fetch(self.pool());
        let (mut todos, mut bytes, mut has_more) = (Vec::new(), 0usize, false);
        while let Some(row) = rows.next().await {
            let t = row_to_todo(&row?);
            let size = serde_json::to_vec(&t).map(|v| v.len()).unwrap_or(0);
            // 至少给一项；之后再放一项会超过预算就停
            if todos.len() >= limit || (!todos.is_empty() && bytes + size > PAGE_BYTE_BUDGET) {
                has_more = true;
                break;
            }
            bytes += size;
            todos.push(t);
        }
        drop(rows);
        let links = self.todo_links_of(&todos.iter().map(|t| t.id.clone()).collect::<Vec<_>>()).await?;
        let ids: Vec<String> = todos.iter().map(|t| t.id.clone()).collect();
        let mut runs = self.flow_run_ids_of(&ids).await?;
        let mut remotes = Box::pin(self.todo_remotes_of(&ids)).await?;
        for t in &mut todos {
            t.sessions = links.get(&t.id).cloned().unwrap_or_default();
            t.remote = remotes.remove(&t.id).unwrap_or_default();
            t.runs = runs.remove(&t.id).unwrap_or_default();
        }
        Ok(TodoListResult { todos, has_more })
    }
}

// ---------------- RPC ----------------

pub(crate) fn notify_changed(clients: &Clients, change: TodoChanged) {
    clients.broadcast(methods::TODO_CHANGED, change);
}

/// 一页的各项序列化之后合计超过 `budget` 字节就少给几项（至少一项），并且 `has_more = true`。
fn trim_to_budget(page: &mut TodoListResult, budget: usize) {
    let (mut bytes, mut keep) = (0usize, 0usize);
    for t in &page.todos {
        let size = serde_json::to_vec(t).map(|v| v.len()).unwrap_or(0);
        if keep > 0 && bytes + size > budget {
            break;
        }
        bytes += size;
        keep += 1;
    }
    if keep < page.todos.len() {
        page.todos.truncate(keep);
        page.has_more = true;
    }
}

/// `todo.list`。
pub async fn list(c: &Ctx, caller: &Caller, mut p: TodoListParams) -> RpcResult<TodoListResult> {
    // 项目名存的是去掉首尾空白之后的，过滤条件同样处理
    p.project = p.project.map(|s| s.trim().to_string());
    let limit = p.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT) as usize;
    // Twin 设备只看得到它自己建的项（docs/spec/daemon.md § 27.3）
    let owner = crate::twin_device::is_twin_device(caller).then_some(caller.device_id.as_str());
    let mut page = c.store.todo_page(&p, limit, owner).await.map_err(internal)?;
    crate::todo_dispatch::fill_activity(&c.sessions, &mut page.todos).await;
    page.todos.iter_mut().for_each(|t| crate::todo_repeat::fill_next(c, t));
    // 字节预算按实际发出去的样子量（带着 `sessions` 和 `activity`）
    trim_to_budget(&mut page, PAGE_BYTE_BUDGET);
    Ok(page)
}

/// 这一项是谁记的（§ 21.2）。`agent` 是调用方自报的；自报了 `mcp` 的本机连接总是算 agent。
async fn source_of(c: &Ctx, caller: &Caller, agent: bool, origin_session: Option<&str>) -> RpcResult<TodoSource> {
    // Twin 设备（另一个节点的 Twin）建的：不看自报的 `agent`，来源就是那台设备（docs/spec/daemon.md § 27.3）
    if crate::twin_device::is_twin_device(caller) {
        return Ok(TodoSource {
            kind: TodoSourceKind::Twin,
            device_id: Some(caller.device_id.clone()),
            session_id: None,
            todo_id: None,
        });
    }
    if agent || caller.is_mcp() {
        // `origin_session` 只在这一项记成 agent 加的、并且这个会话存在时才记，否则丢掉这个字段
        let session_id = match origin_session {
            Some(s) if c.store.session_exists(s).await.map_err(internal)? => Some(s.to_string()),
            _ => None,
        };
        let device_id = (!caller.local).then(|| caller.device_id.clone());
        return Ok(TodoSource { kind: TodoSourceKind::Agent, device_id, session_id, todo_id: None });
    }
    if caller.local {
        Ok(TodoSource { kind: TodoSourceKind::Local, device_id: None, session_id: None, todo_id: None })
    } else {
        Ok(TodoSource {
            kind: TodoSourceKind::Device,
            device_id: Some(caller.device_id.clone()),
            session_id: None,
            todo_id: None,
        })
    }
}

pub(crate) async fn check_open_capacity(store: &Store) -> RpcResult<()> {
    if store.todo_count_open().await.map_err(internal)? >= MAX_OPEN {
        return Err(invalid("todos", Some("too_many"), format!("at most {MAX_OPEN} open todos")));
    }
    Ok(())
}

/// `todo.add`：按 `id` 幂等，`id` 已经存在就原样返回已有的那一项（不改它、不审计、不通知）。
pub async fn add(c: &Ctx, caller: &Caller, p: TodoAddParams) -> RpcResult<Todo> {
    check_id(&p.id)?;
    let _w = c.store.todo_lock().lock().await;
    let from_twin_device = crate::twin_device::is_twin_device(caller);
    if let Some(mut existing) = c.store.todo_get(&p.id).await.map_err(internal)? {
        // 按 `id` 幂等不能让 Twin 设备读到别人的项
        if from_twin_device && !crate::twin_device::owns(&existing, &caller.device_id) {
            return Err(crate::twin_device::twin_device_forbidden());
        }
        existing.activity = crate::todo_dispatch::compute_activity(&c.sessions, &existing).await;
        crate::todo_repeat::fill_next(c, &mut existing);
        return Ok(existing);
    }
    // Twin 设备记的项：不能带周期规则、不能交给本机 Twin；项目必须在这条连接开放的范围里
    if from_twin_device && (p.repeat.is_some() || p.handler == Some(TodoHandler::Twin)) {
        return Err(crate::twin_device::twin_device_forbidden());
    }
    let device_project = if from_twin_device {
        Some(crate::twin_device::check_project_in_scope(c, &caller.device_id, p.project.as_deref()).await?)
    } else {
        None
    };
    let title = check_title(&p.title)?;
    let body = p.body.unwrap_or_default();
    check_body(&body)?;
    // 空白的项目名按没给处理（`--project ""`）
    let project = match p.project.as_deref() {
        _ if device_project.is_some() => device_project,
        Some(s) if !s.trim().is_empty() => Some(check_project(s)?),
        _ => None,
    };
    let due_ms = p.due_ms.map(check_due).transpose()?;
    let source = source_of(c, caller, p.agent.unwrap_or(false), p.origin_session.as_deref()).await?;
    let unreviewed = source.kind == TodoSourceKind::Agent;
    check_handler(caller, p.agent.unwrap_or(false), p.handler, unreviewed)?;
    if let Some(r) = &p.repeat {
        check_repeat_actor(caller, p.agent.unwrap_or(false))?;
        check_repeat(r)?;
    }

    check_open_capacity(&c.store).await?;
    if unreviewed && c.store.todo_count_unreviewed().await.map_err(internal)? >= MAX_UNREVIEWED {
        return Err(invalid(
            "todos",
            Some("too_many_unreviewed"),
            format!("at most {MAX_UNREVIEWED} agent-added todos can wait for review; review or delete some first"),
        ));
    }

    if from_twin_device
        && c.store.todo_count_open_of_twin_device(&caller.device_id).await.map_err(internal)? >= MAX_TWIN_DEVICE_OPEN
    {
        return Err(invalid(
            "todos",
            Some("too_many_twin"),
            format!("a twin device can have at most {MAX_TWIN_DEVICE_OPEN} open todos; close or delete some first"),
        ));
    }

    let now = now_ms();
    let mut todo = Todo {
        id: p.id,
        title,
        body,
        project,
        state: TodoState::Open,
        handler: p.handler.unwrap_or_default(),
        due_ms,
        source,
        unreviewed,
        created_ms: now,
        updated_ms: now,
        closed_ms: None,
        sessions: Vec::new(),
        runs: Vec::new(),
        activity: None,
        repeat: p.repeat.as_ref().map(crate::todo_repeat::normalized),
        remote: Vec::new(),
    };
    let mut tx = c.store.pool().begin().await.map_err(StoreError::from).map_err(internal)?;
    insert_todo_on(&mut *tx, &todo).await.map_err(internal)?;
    if todo.repeat.is_some() {
        crate::todo_repeat::set_last_on(&mut tx, &todo.id, Some(c.judge.clock().now())).await.map_err(internal)?;
    }
    let handler_event = if todo.handler != TodoHandler::Me {
        Some(
            crate::todo_dispatch::event_append_on(
                &mut tx,
                &todo.id,
                now,
                TodoEventData::Handler {
                    from: TodoHandler::Me,
                    to: todo.handler,
                    by: crate::todo_dispatch::actor_of(caller),
                },
            )
            .await
            .map_err(internal)?,
        )
    } else {
        None
    };
    tx.commit().await.map_err(StoreError::from).map_err(internal)?;
    // 推送过滤要在第一条 `todo.changed` 发出之前就认得这一项是谁的
    if from_twin_device {
        c.clients.owners().add_todo(&caller.device_id, &todo.id);
    }
    if let Some(ev) = handler_event {
        crate::todo_dispatch::broadcast_event(&c.clients, &todo.id, ev);
    }
    // 只记长度（标题按字符、正文按字节）和项目名，不记内容
    let mut detail = json!({
        "title_len": todo.title.chars().count(),
        "body_len": todo.body.len(),
        "source_kind": source_kind_str(todo.source.kind),
        "handler": todo.handler,
    });
    if let Some(project) = &todo.project {
        detail["project"] = json!(project);
    }
    if todo.repeat.is_some() {
        detail["repeat"] = json!(true);
    }
    c.audit.record(caller, "todo.add", Some(&todo.id), detail).await;
    c.sessions.todo_signal().note_sent(&todo.id, todo.activity);
    crate::todo_repeat::fill_next(c, &mut todo);
    notify_changed(&c.clients, TodoChanged { id: todo.id.clone(), todo: Some(todo.clone()), deleted: false });
    if todo.handler == TodoHandler::Twin {
        c.twin.trigger(c, anycon_protocol::TwinTrigger::Todo).await?;
    }
    Ok(todo)
}

/// `todo.update`：缺省的字段保持不变，`clear` 在合并之后生效；没有任何字段真的变了就是空操作。
pub async fn update(c: &Ctx, caller: &Caller, p: TodoUpdateParams) -> RpcResult<Todo> {
    check_id(&p.id)?;
    let _w = c.store.todo_lock().lock().await;
    let old = c.store.todo_get(&p.id).await.map_err(internal)?.ok_or_else(|| not_found(&p.id))?;
    check_handler(caller, p.agent.unwrap_or(false), p.handler, old.unreviewed && p.reviewed != Some(true))?;
    // 来源是 Twin 设备的项，B 自己的 Twin 不碰（§ 27.3）：交给它只会得到一项没人处理的「处理人 = Twin」
    if p.handler == Some(TodoHandler::Twin) && old.source.kind == TodoSourceKind::Twin {
        return Err(invalid(
            "handler",
            Some("twin_source"),
            "a todo added by another node's twin cannot be handed to this node's twin".into(),
        ));
    }
    // 有没结束的流程运行的项不能交给 Twin：它不碰这样的项，运行结束之前也不该有人以为它在处理（docs/spec/daemon.md § 30.11）
    if p.handler == Some(TodoHandler::Twin) {
        if let Some(active) = c.store.flow_run_active_for(&old.id).await.map_err(internal)? {
            let mut e = invalid(
                "handler",
                Some("run_active"),
                "a todo with an unfinished flow run cannot be handed to the twin".into(),
            );
            if let Some(d) = e.data.as_mut() {
                d.run_id = Some(active.id);
            }
            return Err(e);
        }
    }
    let wants_repeat = p.repeat.is_some() || p.clear.contains(&ClearableTodoField::Repeat);
    if wants_repeat {
        check_repeat_actor(caller, p.agent.unwrap_or(false))?;
    }
    if let Some(r) = &p.repeat {
        check_repeat(r)?;
    }
    let mut new = old.clone();
    if let Some(handler) = p.handler {
        new.handler = handler;
    }
    if let Some(r) = &p.repeat {
        new.repeat = Some(crate::todo_repeat::normalized(r));
    }
    if let Some(t) = &p.title {
        new.title = check_title(t)?;
    }
    if let Some(b) = &p.body {
        check_body(b)?;
        new.body = b.clone();
    }
    if let Some(pr) = &p.project {
        new.project = Some(check_project(pr)?);
    }
    if let Some(d) = p.due_ms {
        new.due_ms = Some(check_due(d)?);
    }
    if let Some(s) = p.state {
        new.state = s;
    }
    for f in &p.clear {
        match f {
            ClearableTodoField::Project => new.project = None,
            ClearableTodoField::DueMs => new.due_ms = None,
            ClearableTodoField::Repeat => new.repeat = None,
        }
    }

    let mut fields: Vec<&str> = Vec::new();
    if new.title != old.title {
        fields.push("title");
    }
    if new.body != old.body {
        fields.push("body");
    }
    if new.project != old.project {
        fields.push("project");
    }
    if new.due_ms != old.due_ms {
        fields.push("due_ms");
    }
    if new.state != old.state {
        fields.push("state");
    }
    if new.handler != old.handler {
        fields.push("handler");
    }
    if new.repeat != old.repeat {
        fields.push("repeat");
    }
    // `unreviewed` 从 true 变 false：人收下它（`reviewed: true`），或者对它做了任何别的修改。
    // 自报了 `mcp` 的本机连接两条都不算：`reviewed` 被忽略，它做的修改也不算「人改过」。
    if old.unreviewed && !caller.is_mcp() && p.agent != Some(true) && (p.reviewed == Some(true) || !fields.is_empty()) {
        new.unreviewed = false;
        fields.push("unreviewed");
    }
    if fields.is_empty() {
        let mut old = old;
        old.activity = crate::todo_dispatch::compute_activity(&c.sessions, &old).await;
        crate::todo_repeat::fill_next(c, &mut old);
        return Ok(old);
    }
    // 把关闭的项重新打开，和新建一样占一个「没关闭」的名额
    if old.state.is_closed() && !new.state.is_closed() && c.store.todo_count_open().await.map_err(internal)? >= MAX_OPEN
    {
        return Err(invalid("todos", Some("too_many"), format!("at most {MAX_OPEN} open todos")));
    }
    // 进入 done / dropped 记 closed_ms；重新打开清掉；在两个关闭状态之间换（done → dropped）保持原来的关闭时间
    let now = now_ms();
    match (old.state.is_closed(), new.state.is_closed()) {
        (false, true) => new.closed_ms = Some(now),
        (true, false) => new.closed_ms = None,
        _ => {}
    }
    new.updated_ms = next_updated_ms(now, old.updated_ms);
    // 关闭一项时它还有没结束的流程运行：先取消，再关闭（docs/spec/daemon.md § 30.11）
    // 条件只看这一种改动：别的改动不取消运行。关闭的回执丢了、同一条改动重发时，这一项已经关闭，空操作照常成功。
    if !old.state.is_closed() && new.state.is_closed() {
        crate::flows::runs::check_active_locked(c, &old.id, p.if_active_run.as_ref()).await?;
        crate::flows::runs::cancel_active_locked(c, caller, &old.id).await?;
    }
    let mut tx = c.store.pool().begin().await.map_err(StoreError::from).map_err(internal)?;
    save_todo_on(&mut *tx, &new).await.map_err(internal)?;
    if !same_schedule(&new.repeat, &old.repeat)
        || (new.repeat.is_some() && old.state.is_closed() && !new.state.is_closed())
    {
        // 规则变了、或关闭的模板重新打开：从现在起重新算下一次，不补设置（重开）之前的时间点
        let last = new.repeat.is_some().then(|| c.judge.clock().now());
        crate::todo_repeat::set_last_on(&mut tx, &new.id, last).await.map_err(internal)?;
    }
    if new.handler == TodoHandler::Twin && old.handler != TodoHandler::Twin {
        // 人重新交给 Twin 时允许重试；保留会话结局水位，避免把旧的失败再计一次。
        sqlx::query("UPDATE twin_items SET failures=0 WHERE todo_id=?")
            .bind(&new.id)
            .execute(&mut *tx)
            .await
            .map_err(StoreError::from)
            .map_err(internal)?;
    }
    let handler_event = if new.handler != old.handler {
        Some(
            crate::todo_dispatch::event_append_on(
                &mut tx,
                &new.id,
                now,
                TodoEventData::Handler {
                    from: old.handler,
                    to: new.handler,
                    by: crate::todo_dispatch::actor_of(caller),
                },
            )
            .await
            .map_err(internal)?,
        )
    } else {
        None
    };
    tx.commit().await.map_err(StoreError::from).map_err(internal)?;
    if let Some(ev) = handler_event {
        crate::todo_dispatch::broadcast_event(&c.clients, &new.id, ev);
    }
    let mut detail = json!({ "fields": fields });
    if new.state != old.state {
        detail["state"] = json!({ "from": old.state, "to": new.state });
    }
    if new.handler != old.handler {
        detail["handler"] = json!({ "from": old.handler, "to": new.handler });
    }
    c.audit.record(caller, "todo.update", Some(&new.id), detail).await;
    // 派发过的项：状态是人改的，「经过」里记一条（§ 22.4）
    crate::todo_dispatch::record_manual_state(c, caller, &new, old.state).await;
    new.activity = crate::todo_dispatch::compute_activity(&c.sessions, &new).await;
    crate::todo_repeat::fill_next(c, &mut new);
    c.sessions.todo_signal().note_sent(&new.id, new.activity);
    notify_changed(&c.clients, TodoChanged { id: new.id.clone(), todo: Some(new.clone()), deleted: false });
    if new.handler != TodoHandler::Twin || new.state.is_closed() {
        crate::twin::void_questions(c, &new.id).await?;
    }
    if new.handler == TodoHandler::Twin {
        c.twin.trigger(c, anycon_protocol::TwinTrigger::Todo).await?;
    }
    Ok(new)
}

/// `todo.get`：读一项。只读：不审计、不通知。
pub async fn get(c: &Ctx, p: TodoIdParams) -> RpcResult<Todo> {
    check_id(&p.id)?;
    let mut t = c.store.todo_get(&p.id).await.map_err(internal)?.ok_or_else(|| not_found(&p.id))?;
    t.activity = crate::todo_dispatch::compute_activity(&c.sessions, &t).await;
    crate::todo_repeat::fill_next(c, &mut t);
    Ok(t)
}

/// `todo.delete`：物理删除。给了 `if_updated_ms`，而这一项现在的 `updated_ms` 不是它：什么都不删，`invalid`（`reason = "changed"`，
/// `data.updated_ms` 是现在的值），不审计、不通知。`if_active_run` 不满足同样什么都不做。检查和删除在同一把锁里，中间没有别的写入。
pub async fn delete(c: &Ctx, caller: &Caller, p: TodoDeleteParams) -> RpcResult<()> {
    let id = p.id.as_str();
    check_id(id)?;
    let _w = c.store.todo_lock().lock().await;
    if let Some(expected) = p.if_updated_ms {
        let cur = c.store.todo_get(id).await.map_err(internal)?.ok_or_else(|| not_found(id))?;
        if cur.updated_ms != expected {
            let mut e = invalid("if_updated_ms", Some("changed"), "the todo changed since it was read".into());
            if let Some(d) = e.data.as_mut() {
                d.updated_ms = Some(cur.updated_ms);
            }
            return Err(e);
        }
    }
    // 没结束的流程运行先取消（审计、通知都有），再连同执行记录一起删（docs/spec/daemon.md § 30.11）
    if c.store.todo_get(id).await.map_err(internal)?.is_none() {
        return Err(not_found(id));
    }
    crate::flows::runs::check_active_locked(c, id, p.if_active_run.as_ref()).await?;
    let run_sessions = crate::flows::runs::running_sessions_of_todo(c, id).await;
    crate::flows::runs::cancel_active_locked(c, caller, id).await?;
    let pins = c.store.flow_rework_pins(id).await.map_err(internal)?;
    if !c.store.todo_delete(id).await.map_err(internal)? {
        return Err(not_found(id));
    }
    // 没建过根 worktree 的返工运行：起点引用可能没有别的地方会删了
    crate::flows::runs::unpin_detached(c, pins);
    // 运行随这一项删掉了，没有执行器会收它在跑的那一步的进程
    crate::flows::runs::retire_detached(c, run_sessions);
    crate::twin::void_questions(c, id).await?;
    c.audit.record(caller, "todo.delete", Some(id), json!({})).await;
    c.sessions.todo_signal().forget(id);
    notify_changed(&c.clients, TodoChanged { id: id.to_string(), todo: None, deleted: true });
    c.clients.owners().forget_todo(id);
    Ok(())
}

/// 保留期清理（和会话的 `history_retention` 在同一轮里）：关闭时间早于 `cutoff_ms` 的项删掉并通知客户端；没关闭的不动。
pub async fn purge_closed(
    store: &Store,
    clients: &Arc<Clients>,
    signal: &crate::todo_dispatch::TodoSignal,
    cutoff_ms: u64,
) {
    let _w = store.todo_lock().lock().await;
    let ids = match store.todos_closed_before(cutoff_ms).await {
        Ok(ids) => ids,
        Err(e) => {
            tracing::warn!(error = %e, "cannot list todos past the retention period");
            return;
        }
    };
    for id in ids {
        match store.todo_delete(&id).await {
            Ok(true) => {
                signal.forget(&id);
                notify_changed(clients, TodoChanged { id: id.clone(), todo: None, deleted: true });
                clients.owners().forget_todo(&id);
            }
            Ok(false) => {}
            Err(e) => tracing::warn!(error = %e, "cannot delete an expired todo"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::trim_to_budget;
    use anycon_protocol::{Todo, TodoListResult};

    #[test]
    fn the_page_budget_counts_what_is_sent_including_sessions_and_activity() {
        use anycon_protocol::{TodoActivity, TodoSource, TodoSourceKind, TodoState};
        let item = |n: usize| Todo {
            id: format!("id-{n}"),
            title: "t".into(),
            body: String::new(),
            project: None,
            state: TodoState::Open,
            handler: Default::default(),
            due_ms: None,
            source: TodoSource { kind: TodoSourceKind::Local, device_id: None, session_id: None, todo_id: None },
            unreviewed: false,
            created_ms: 1,
            updated_ms: 1,
            closed_ms: None,
            sessions: (0..20).map(|i| format!("sess_{n}_{i:020}")).collect(),
            activity: Some(TodoActivity::Working),
            repeat: None,
            remote: vec![],
            runs: vec![],
        };
        let one = serde_json::to_vec(&item(0)).unwrap().len();
        let mut page = TodoListResult { todos: (0..10).map(item).collect(), has_more: false };
        // 预算只够三项半：留三项
        trim_to_budget(&mut page, one * 3 + one / 2);
        assert_eq!((page.todos.len(), page.has_more), (3, true));
        // 一项都放不下也至少给一项
        let mut page = TodoListResult { todos: (0..4).map(item).collect(), has_more: false };
        trim_to_budget(&mut page, 1);
        assert_eq!((page.todos.len(), page.has_more), (1, true));
        // 放得下就不动
        let mut page = TodoListResult { todos: (0..4).map(item).collect(), has_more: false };
        trim_to_budget(&mut page, one * 10);
        assert_eq!((page.todos.len(), page.has_more), (4, false));
    }

    use super::next_updated_ms;

    #[test]
    fn updated_ms_is_the_clock_unless_that_would_not_move_it_forward() {
        assert_eq!(next_updated_ms(200, 100), 200, "the clock is ahead: use it");
        assert_eq!(next_updated_ms(100, 100), 101, "the same millisecond: one more");
        assert_eq!(next_updated_ms(50, 100), 101, "the clock stepped back: one more than the stored value");
        assert_eq!(next_updated_ms(0, u64::MAX), u64::MAX, "no overflow");
    }
}
