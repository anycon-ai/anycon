//! 流程运行的存储（`flow_runs`、`flow_execs`、`flow_config` 表，docs/spec/daemon.md § 30.13）。
//!
//! 读出来的 [`FlowRun`]：`worktree` 按 `worktree_id` 从 `worktrees` 表读（运行还没有 worktree 时为 `None`），`hold` 恒为 `None`，`gate` 由最近一条 `waiting`
//! 的执行算出来。`definition`（快照）、执行记录的 `outputs` / `draft` / `report` 是用户内容或会话内容：不进日志，不进审计。
//!
//! 调度器用的有条件写（文件末尾「调度器的读和有条件写」一节）：都是 `*_on(conn, …)` 的形式，调用方在清单锁里开一个事务，
//! 把它们和「经过」事件、执行记录的插入放在同一个事务里；条件不成立时什么都不改、返回 `false`，调用方据此回滚或放弃，
//! 只有写成功的一方做之后的广播、审计和通知（docs/spec/daemon.md § 30.11「至多一次」）。

use std::collections::HashMap;

use anycon_protocol::{
    FlowAt, FlowConfig, FlowExec, FlowExecError, FlowExecStatus, FlowGateWait, FlowGoal, FlowLimits, FlowNode,
    FlowPause, FlowRemoteCheck, FlowReport, FlowRework, FlowRun, FlowRunRole, FlowRunStatus, TodoActor,
};
use serde::de::DeserializeOwned;
use serde::Serialize;
use sqlx::sqlite::SqliteRow;
use sqlx::{Row, SqliteConnection};
use std::collections::BTreeMap;

use super::store::decode_definition;
use crate::store::{Store, StoreError};

/// 读运行时的列（不含 `definition`：快照只在要用的时候单独读）。写成宏是因为 sqlx 只接受 `'static` 的 SQL 文字。
macro_rules! select_runs {
    ($($rest:literal),* $(,)?) => {
        concat!(
            "SELECT id, todo_id, flow_id, flow_name, project, status, pause, roles, checks, limits, dispatches, last_seq, \
             started_by, started_ms, finished_ms, worktree_id, rework FROM flow_runs ",
            $($rest),*
        )
    };
}

/// 执行的种类。派发数 agent 和开过会话的 merge；名额另外包括 check。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlowExecKind {
    Agent,
    Gate,
    Check,
    Judge,
    Choice,
    Merge,
}

impl FlowExecKind {
    fn as_str(self) -> &'static str {
        match self {
            FlowExecKind::Agent => "agent",
            FlowExecKind::Gate => "gate",
            Self::Check => "check",
            Self::Judge => "judge",
            Self::Choice => "choice",
            Self::Merge => "merge",
        }
    }
}

/// 一个清单项上最多这么多次运行。
pub const MAX_RUNS_PER_TODO: usize = 20;

/// 一次运行写进库的东西：运行本身，加上不在线路上的那几列。
#[derive(Debug, Clone)]
pub struct NewRun {
    pub run: FlowRun,
    pub base: String,
    pub base_display: String,
    pub base_sha: String,
    /// 开始时的快照，JSON：`format`、`roles`、`body`。
    pub definition: String,
    /// 开始时清单项的标题和正文。`flow.start` 总是给；`None` 只用来造升级前开始的运行。
    pub goal: Option<FlowGoal>,
    /// 返工运行里人写的要改什么；和 `run.rework` 一起给或一起不给。
    pub rework_note: Option<String>,
}

/// `flow_runs.rework` 列：线路上的 [`FlowRework`] 加上只在 `flow.run_get` 里给的原话。
#[derive(serde::Serialize)]
struct StoredRework<'a> {
    #[serde(flatten)]
    rework: &'a FlowRework,
    note: &'a str,
}

/// 运行加它的快照（`flow.run_get`）。
#[derive(Debug, Clone)]
pub struct RunDetail {
    pub run: FlowRun,
    pub definition: String,
}

/// 运行还没结束（`running` / `waiting` / `paused`）。
pub fn run_unfinished(s: FlowRunStatus) -> bool {
    matches!(s, FlowRunStatus::Running | FlowRunStatus::Waiting | FlowRunStatus::Paused)
}

pub fn status_str(s: FlowRunStatus) -> &'static str {
    match s {
        FlowRunStatus::Running => "running",
        FlowRunStatus::Waiting => "waiting",
        FlowRunStatus::Paused => "paused",
        FlowRunStatus::Done => "done",
        FlowRunStatus::Cancelled => "cancelled",
        FlowRunStatus::Unknown => "unknown",
    }
}

fn parse_status(s: &str) -> FlowRunStatus {
    match s {
        "running" => FlowRunStatus::Running,
        "waiting" => FlowRunStatus::Waiting,
        "paused" => FlowRunStatus::Paused,
        "done" => FlowRunStatus::Done,
        "cancelled" => FlowRunStatus::Cancelled,
        _ => FlowRunStatus::Unknown,
    }
}

fn exec_status_str(s: FlowExecStatus) -> &'static str {
    match s {
        FlowExecStatus::Running => "running",
        FlowExecStatus::Waiting => "waiting",
        FlowExecStatus::Ok => "ok",
        FlowExecStatus::Failed => "failed",
        FlowExecStatus::Unknown => "unknown",
    }
}

fn parse_exec_status(s: &str) -> FlowExecStatus {
    match s {
        "running" => FlowExecStatus::Running,
        "waiting" => FlowExecStatus::Waiting,
        "ok" => FlowExecStatus::Ok,
        "failed" => FlowExecStatus::Failed,
        _ => FlowExecStatus::Unknown,
    }
}

fn json_of<T: Serialize>(v: &T) -> Result<String, StoreError> {
    Ok(serde_json::to_string(v)?)
}

fn from_json<T: DeserializeOwned>(s: &str) -> Result<T, StoreError> {
    Ok(serde_json::from_str(s)?)
}

/// 会话在运行的主线上：开它的那次执行不在并行车道里（车道的 worktree 合并之后就删了，§ 30.21）。解决合并冲突的会话按它
/// 干活的地方算：合进运行自己的 worktree 的那一次没有车道号，算主线；嵌套的合并在上一层车道里干活，不算。`s` 是 `sessions`。
macro_rules! main_line {
    () => {
        "NOT EXISTS (SELECT 1 FROM flow_execs e \
         WHERE e.run_id = s.flow_run_id AND e.seq = s.flow_seq AND e.lane IS NOT NULL)"
    };
}

/// 运行结束之后在它主线的会话里做的一件事。
#[derive(Debug, Clone)]
pub struct FollowUp {
    pub session_id: String,
    /// 轮开始的时间，或者消息发进来的时间。
    pub at_ms: u64,
    /// `(turn, reason)`，还没结束的一轮记成 `interrupted`（同 [`Store::last_turn_end`]）；`None`：消息没有开成一轮。
    pub turn: Option<(u64, String)>,
}

/// [`Store::flow_follow_ups`] 的结果。
#[derive(Debug, Clone)]
pub struct FollowUps {
    /// 开始得最晚的那一轮。
    pub turn: Option<FollowUp>,
    /// 没有开成轮的消息，每个会话取最晚的一条。
    pub unrun: Vec<FollowUp>,
}

/// [`Store::flow_follow_ups`] 里找没有开成轮的消息的查询。`INDEXED BY`：不指定时 SQLite 按主键（`session_id=?`）走，
/// 要读完整个会话的事件；`events_user_message` 是只含用户消息的部分索引。送达标记的事件没有 `ref_id`、按种类也没有索引，
/// `d.seq > m.seq` 走主键，只看这条消息之后的事件。
const UNRUN_MESSAGES_SQL: &str = concat!(
    "SELECT m.session_id, MAX(m.ts_ms) FROM sessions s JOIN flow_runs r ON r.id = s.flow_run_id \
     JOIN events m INDEXED BY events_user_message ON m.session_id = s.id AND m.kind = 'user_message' \
     WHERE s.flow_run_id = ? AND m.ts_ms >= r.finished_ms AND ",
    main_line!(),
    " \
     AND NOT EXISTS (SELECT 1 FROM turns t WHERE t.session_id = m.session_id AND t.started_ms >= m.ts_ms) \
     AND (EXISTS (SELECT 1 FROM pending_message_deliveries p \
                  WHERE p.session_id = m.session_id AND p.message_id = m.ref_id) \
          OR EXISTS (SELECT 1 FROM events d WHERE d.session_id = m.session_id AND d.seq > m.seq \
                     AND d.kind = 'message_delivery' AND d.turn_id IS NULL \
                     AND json_extract(d.event, '$.message_id') = m.ref_id)) \
     GROUP BY m.session_id"
);

fn row_to_run(r: &SqliteRow) -> Result<FlowRun, StoreError> {
    let roles: BTreeMap<String, FlowRunRole> = from_json(&r.get::<String, _>("roles"))?;
    let limits: FlowLimits = from_json(&r.get::<String, _>("limits"))?;
    let started_by: TodoActor = from_json(&r.get::<String, _>("started_by"))?;
    let checks: BTreeMap<String, FlowRemoteCheck> = match r.get::<Option<String>, _>("checks") {
        Some(c) => from_json(&c)?,
        None => BTreeMap::new(),
    };
    let pause: Option<FlowPause> = match r.get::<Option<String>, _>("pause") {
        Some(p) => Some(from_json(&p)?),
        None => None,
    };
    // 列里还有 `note`，这里不读（见 [`Store::flow_run_rework_note`]）
    let rework: Option<FlowRework> = match r.get::<Option<String>, _>("rework") {
        Some(x) => Some(from_json(&x)?),
        None => None,
    };
    Ok(FlowRun {
        rework,
        lanes: vec![],
        id: r.get("id"),
        todo_id: r.get("todo_id"),
        flow_id: r.get("flow_id"),
        flow_name: r.get("flow_name"),
        project: r.get("project"),
        status: parse_status(&r.get::<String, _>("status")),
        pause,
        gate: None,
        hold: None,
        roles,
        checks,
        limits,
        dispatches: r.get::<i64, _>("dispatches") as u32,
        worktree: None,
        last_seq: r.get::<i64, _>("last_seq") as u64,
        started_by,
        started_ms: r.get::<i64, _>("started_ms") as u64,
        finished_ms: r.get::<Option<i64>, _>("finished_ms").map(|v| v as u64),
    })
}

fn row_to_exec(r: &SqliteRow) -> Result<FlowExec, StoreError> {
    let opt = |col: &str| r.get::<Option<String>, _>(col);
    Ok(FlowExec {
        lane: r.get("lane"),
        merge: opt("merge").map(|s| from_json(&s)).transpose()?,
        remote_node: opt("remote_node"),
        branch: r.get("branch"),
        seq: r.get::<i64, _>("seq") as u64,
        node: r.get("node"),
        at: from_json::<Vec<FlowAt>>(&r.get::<String, _>("at"))?,
        attempt: r.get::<i64, _>("attempt") as u32,
        status: parse_exec_status(&r.get::<String, _>("status")),
        session_id: opt("session_id"),
        input_sha: opt("input_sha"),
        output_sha: opt("output_sha"),
        outputs: match opt("outputs") {
            Some(s) => from_json(&s)?,
            None => BTreeMap::new(),
        },
        draft: match opt("draft") {
            Some(s) => Some(from_json(&s)?),
            None => None,
        },
        report: opt("report").map(|text| FlowReport { text, truncated: r.get::<i64, _>("report_truncated") != 0 }),
        error: match opt("error") {
            Some(s) => Some(from_json::<FlowExecError>(&s)?),
            None => None,
        },
        decided_by: match opt("decided_by") {
            Some(s) => Some(from_json(&s)?),
            None => None,
        },
        started_ms: r.get::<i64, _>("started_ms") as u64,
        finished_ms: r.get::<Option<i64>, _>("finished_ms").map(|v| v as u64),
    })
}

/// 快照里这个 `gate` 步骤的形式。
fn gate_form(definition: &str, node: &str) -> Option<anycon_protocol::FlowGateForm> {
    let (_, _, body) = decode_definition(definition)?;
    let FlowNode::Gate { form, .. } = super::engine::find_node(&body, node)? else { return None };
    Some(*form)
}

impl Store {
    /// 补上从执行记录算出来的 `gate`。`definition` 已经读过的话传进来，没有再读。
    async fn run_with_gate(&self, r: &SqliteRow, definition: Option<&str>) -> Result<FlowRun, StoreError> {
        let mut run = row_to_run(r)?;
        if let Some(wid) = r.get::<Option<String>, _>("worktree_id") {
            run.worktree = self.get_worktree(&wid).await?.as_ref().map(crate::worktree::session_worktree);
        }
        run.lanes = self.flow_lanes_pending(&run.id).await?.into_iter().map(|l| l.lane).collect();
        if run.status == FlowRunStatus::Waiting {
            let w = sqlx::query(
                "SELECT seq, node FROM flow_execs WHERE run_id = ? AND status = 'waiting' ORDER BY seq DESC LIMIT 1",
            )
            .bind(&run.id)
            .fetch_optional(self.pool())
            .await?;
            if let Some(w) = w {
                let node: String = w.get("node");
                let loaded;
                let definition = match definition {
                    Some(d) => d,
                    None => {
                        loaded = self.flow_run_definition(&run.id).await?.unwrap_or_default();
                        &loaded
                    }
                };
                if let Some(form) = gate_form(definition, &node) {
                    run.gate = Some(FlowGateWait { seq: w.get::<i64, _>("seq") as u64, node, form });
                }
            }
        }
        Ok(run)
    }

    /// 运行开始时的快照（JSON）。
    pub async fn flow_run_definition(&self, id: &str) -> Result<Option<String>, StoreError> {
        Ok(sqlx::query("SELECT definition FROM flow_runs WHERE id = ?")
            .bind(id)
            .fetch_optional(self.pool())
            .await?
            .map(|r| r.get(0)))
    }

    /// 运行开始时清单项的标题和正文。`None`：运行不存在，或者是记下它之前开始的。
    pub async fn flow_run_goal(&self, id: &str) -> Result<Option<FlowGoal>, StoreError> {
        let goal: Option<Option<String>> =
            sqlx::query_scalar("SELECT goal FROM flow_runs WHERE id = ?").bind(id).fetch_optional(self.pool()).await?;
        goal.flatten().map(|g| from_json(&g)).transpose()
    }

    /// 返工运行里人写的要改什么。`None`：运行不存在，或者不是返工。
    pub async fn flow_run_rework_note(&self, id: &str) -> Result<Option<String>, StoreError> {
        let note: Option<Option<String>> =
            sqlx::query_scalar("SELECT json_extract(rework, '$.note') FROM flow_runs WHERE id = ?")
                .bind(id)
                .fetch_optional(self.pool())
                .await?;
        Ok(note.flatten())
    }

    /// 这一项上还没有根 worktree 的返工运行（id, 项目）：它们的起点引用不会随根 worktree 的移除被删。
    /// 其中可能有车道 worktree 和存下的引用，所以调用方只能删起点引用。
    pub(crate) async fn flow_rework_pins(&self, todo_id: &str) -> Result<Vec<(String, String)>, StoreError> {
        Ok(sqlx::query_as(
            "SELECT id, project FROM flow_runs WHERE todo_id = ? AND rework IS NOT NULL AND worktree_id IS NULL",
        )
        .bind(todo_id)
        .fetch_all(self.pool())
        .await?)
    }

    pub async fn flow_run_get(&self, id: &str) -> Result<Option<FlowRun>, StoreError> {
        let r = sqlx::query(select_runs!("WHERE id = ?")).bind(id).fetch_optional(self.pool()).await?;
        match r {
            Some(r) => Ok(Some(self.run_with_gate(&r, None).await?)),
            None => Ok(None),
        }
    }

    pub async fn flow_run_detail(&self, id: &str) -> Result<Option<RunDetail>, StoreError> {
        let Some(definition) = self.flow_run_definition(id).await? else { return Ok(None) };
        let r = sqlx::query(select_runs!("WHERE id = ?")).bind(id).fetch_optional(self.pool()).await?;
        match r {
            Some(r) => Ok(Some(RunDetail { run: self.run_with_gate(&r, Some(&definition)).await?, definition })),
            None => Ok(None),
        }
    }

    /// 这一项上的运行 id，按 `started_ms`，同一毫秒的按 id。
    pub async fn flow_run_ids(&self, todo_id: &str) -> Result<Vec<String>, StoreError> {
        let rows = sqlx::query("SELECT id FROM flow_runs WHERE todo_id = ? ORDER BY started_ms, id")
            .bind(todo_id)
            .fetch_all(self.pool())
            .await?;
        Ok(rows.into_iter().map(|r| r.get::<String, _>(0)).collect())
    }

    /// 一页清单项的运行 id（一次查询）：`todo_id → [run_id]`。
    pub async fn flow_run_ids_of(&self, todo_ids: &[String]) -> Result<HashMap<String, Vec<String>>, StoreError> {
        if todo_ids.is_empty() {
            return Ok(HashMap::new());
        }
        let rows = sqlx::query(
            "SELECT todo_id, id FROM flow_runs WHERE todo_id IN (SELECT value FROM json_each(?)) \
             ORDER BY todo_id, started_ms, id",
        )
        .bind(serde_json::to_string(todo_ids)?)
        .fetch_all(self.pool())
        .await?;
        let mut out: HashMap<String, Vec<String>> = HashMap::new();
        for r in rows {
            out.entry(r.get::<String, _>(0)).or_default().push(r.get::<String, _>(1));
        }
        Ok(out)
    }

    /// 这一项上没结束的运行（`running` / `waiting` / `paused`）。
    pub async fn flow_run_active_for(&self, todo_id: &str) -> Result<Option<FlowRun>, StoreError> {
        let r = sqlx::query(select_runs!(
            "WHERE todo_id = ? AND status IN ('running','waiting','paused') ORDER BY started_ms DESC, id DESC LIMIT 1"
        ))
        .bind(todo_id)
        .fetch_optional(self.pool())
        .await?;
        match r {
            Some(r) => Ok(Some(self.run_with_gate(&r, None).await?)),
            None => Ok(None),
        }
    }

    /// 运行的状态和当前执行序号的集合（running 的 agent、有会话的 merge）；运行不存在返回 None。
    /// 会话上的运行护栏（docs/spec/daemon.md § 30.11）在会话锁里只做这一次读。
    pub async fn flow_session_state(&self, run_id: &str) -> Result<Option<(FlowRunStatus, Vec<u64>)>, StoreError> {
        let r = sqlx::query("SELECT status, (SELECT json_group_array(seq) FROM flow_execs WHERE run_id = flow_runs.id AND status = 'running' AND (kind = 'agent' OR (kind = 'merge' AND session_id IS NOT NULL))) AS current_execs FROM flow_runs WHERE id = ?")
            .bind(run_id).fetch_optional(self.pool()).await?;
        r.map(|r| Ok((parse_status(&r.get::<String, _>("status")), from_json(&r.get::<String, _>("current_execs"))?)))
            .transpose()
    }

    /// 运行的状态和结束时间（`finished_ms`，没结束是 `None`）；运行不存在返回 `None`。
    pub async fn flow_run_end(&self, run_id: &str) -> Result<Option<(FlowRunStatus, Option<u64>)>, StoreError> {
        let r = sqlx::query("SELECT status, finished_ms FROM flow_runs WHERE id = ?")
            .bind(run_id)
            .fetch_optional(self.pool())
            .await?;
        Ok(r.map(|r| (parse_status(&r.get::<String, _>(0)), r.get::<Option<i64>, _>(1).map(|v| v as u64))))
    }

    /// 决定这一项 `activity` 和后续 `result` 的那次运行（id, 状态）：最近一次没有取消的。取消的运行什么都没交付，
    /// 等人看的仍是更早那次的交付。全部取消时返回 `None`（docs/spec/daemon.md § 30.11）。
    pub async fn flow_deciding_run(&self, todo_id: &str) -> Result<Option<(String, FlowRunStatus)>, StoreError> {
        let r = sqlx::query(
            "SELECT id, status FROM flow_runs WHERE todo_id = ? AND status != 'cancelled' \
                         ORDER BY started_ms DESC, id DESC LIMIT 1",
        )
        .bind(todo_id)
        .fetch_optional(self.pool())
        .await?;
        Ok(r.map(|r| (r.get::<String, _>(0), parse_status(&r.get::<String, _>(1)))))
    }

    /// 这个会话里做完的一轮要不要记成这一项的 `result`（docs/spec/daemon.md § 30.11）：它属于运行的主线
    /// （`main_line!`），运行已经 `done`、而且是它那一项最近一次没有取消的运行（同 [`Store::flow_deciding_run`]）。
    pub async fn flow_takes_follow_ups(&self, run_id: &str, session_id: &str) -> Result<bool, StoreError> {
        let sql = concat!(
            "SELECT 1 FROM sessions s JOIN flow_runs r ON r.id = s.flow_run_id \
             WHERE s.id = ? AND r.id = ? AND r.status = 'done' AND r.id = \
             (SELECT l.id FROM flow_runs l WHERE l.todo_id = r.todo_id AND l.status != 'cancelled' \
             ORDER BY l.started_ms DESC, l.id DESC LIMIT 1) \
             AND ",
            main_line!()
        );
        Ok(sqlx::query(sql).bind(session_id).bind(run_id).fetch_optional(self.pool()).await?.is_some())
    }

    /// 这次运行主线上还在的会话。
    pub async fn flow_main_sessions(&self, run_id: &str) -> Result<Vec<String>, StoreError> {
        let sql = concat!("SELECT s.id FROM sessions s WHERE s.flow_run_id = ? AND ", main_line!());
        Ok(sqlx::query_scalar(sql).bind(run_id).fetch_all(self.pool()).await?)
    }

    /// 运行结束之后在它主线的会话里做过什么：开始得最晚的一轮，和各会话里发进去、却没有开成任何一轮的最晚一条消息（排队时
    /// daemon 重启、被取消）。运行没结束（没有 `finished_ms`）时两样都是空的。运行自己开的轮都在结束之前开始。
    ///
    /// 「没有开成」的消息：同一个会话里在它之后没有开始过轮，而且它还待确认，或者被标成送达不确定时不属于任何一轮
    /// （送进了某一轮的插话已经确认过，或者那条标记带着 turn 号）。
    pub async fn flow_follow_ups(&self, run_id: &str) -> Result<FollowUps, StoreError> {
        let turns = concat!(
            "SELECT t.session_id, t.turn_id, t.started_ms, t.ended_ms, t.reason FROM sessions s \
             JOIN flow_runs r ON r.id = s.flow_run_id JOIN turns t ON t.session_id = s.id \
             WHERE s.flow_run_id = ? AND t.started_ms >= r.finished_ms AND ",
            main_line!(),
            " \
             ORDER BY t.started_ms DESC, t.session_id DESC, t.turn_id DESC LIMIT 1"
        );
        let turn = sqlx::query(turns).bind(run_id).fetch_optional(self.pool()).await?.map(|r| {
            let reason = match r.get::<Option<i64>, _>(3) {
                Some(_) => r.get::<Option<String>, _>(4).unwrap_or_default(),
                None => "interrupted".to_string(),
            };
            FollowUp {
                session_id: r.get(0),
                at_ms: r.get::<i64, _>(2) as u64,
                turn: Some((r.get::<i64, _>(1) as u64, reason)),
            }
        });
        let unrun = sqlx::query(UNRUN_MESSAGES_SQL)
            .bind(run_id)
            .fetch_all(self.pool())
            .await?
            .iter()
            .map(|r| FollowUp { session_id: r.get(0), at_ms: r.get::<i64, _>(1) as u64, turn: None })
            .collect();
        Ok(FollowUps { turn, unrun })
    }

    /// 这一项最近一次普通派发的时间：还在的关联会话里最晚建的，和派到别的节点的远程项里最晚建的。没有派发过是 `None`。
    pub async fn todo_last_dispatch_ms(&self, todo_id: &str) -> Result<Option<u64>, StoreError> {
        let ms: Option<i64> = sqlx::query_scalar(
            "SELECT MAX(ms) FROM (SELECT s.created_ms AS ms FROM todo_sessions l JOIN sessions s ON s.id = l.session_id \
             WHERE l.todo_id = ? UNION ALL SELECT created_ms AS ms FROM todo_remotes WHERE todo_id = ?)",
        )
        .bind(todo_id)
        .bind(todo_id)
        .fetch_one(self.pool())
        .await?;
        Ok(ms.map(|v| v as u64))
    }

    /// 运行当前执行（`status = 'running'`）用的会话 id。
    pub async fn flow_current_session(&self, run_id: &str) -> Result<Option<String>, StoreError> {
        let r = sqlx::query("SELECT e.session_id FROM flow_execs e JOIN flow_runs r ON r.id=e.run_id WHERE r.id=? AND e.status='running' AND e.kind IN ('agent','merge') AND e.session_id IS NOT NULL AND (r.status!='paused' OR e.seq=json_extract(r.pause,'$.seq')) ORDER BY e.seq DESC LIMIT 1")
            .bind(run_id).fetch_optional(self.pool()).await?;
        Ok(r.and_then(|r| r.get::<Option<String>, _>(0)))
    }

    /// 所有当前 agent / merge 会话：用于自动恢复前检查接手，以及计算运行的审批等待状态。
    pub async fn flow_current_sessions(&self, run_id: &str) -> Result<Vec<String>, StoreError> {
        Ok(sqlx::query_scalar("SELECT session_id FROM flow_execs WHERE run_id=? AND status='running' AND session_id IS NOT NULL AND kind IN ('agent','merge') ORDER BY seq")
            .bind(run_id).fetch_all(self.pool()).await?)
    }

    /// 没结束的运行（`running` / `waiting` / `paused`）用着的项目名：这些项目不能改名、解除关联或移进回收站。
    pub async fn flow_active_projects(&self) -> Result<Vec<String>, StoreError> {
        let rows = sqlx::query("SELECT DISTINCT project FROM flow_runs WHERE status IN ('running','waiting','paused')")
            .fetch_all(self.pool())
            .await?;
        Ok(rows.iter().map(|r| r.get::<String, _>(0)).collect())
    }

    /// 所有运行里最大的 `started_ms`：新运行的开始时间要比它大，所有运行的开始时间因此严格递增。
    pub async fn flow_run_max_started(&self) -> Result<Option<u64>, StoreError> {
        let v: Option<i64> = sqlx::query("SELECT MAX(started_ms) FROM flow_runs").fetch_one(self.pool()).await?.get(0);
        Ok(v.map(|v| v as u64))
    }

    /// `flow.runs` 的一页：`started_ms` 从新到旧，同一毫秒的按 id 从大到小（和 `Todo.runs` 的顺序正好相反）。最多取 `limit + 1`
    /// 条，多出的那条用来判断 `has_more`。
    pub async fn flow_runs_page(
        &self,
        todo_id: Option<&str>,
        active_only: bool,
        before_ms: Option<u64>,
        limit: usize,
    ) -> Result<(Vec<FlowRun>, bool), StoreError> {
        let rows = sqlx::query(select_runs!(
            "WHERE (?1 IS NULL OR todo_id = ?1) \
             AND (?2 = 0 OR status IN ('running','waiting','paused')) \
             AND (?3 IS NULL OR started_ms < ?3) ORDER BY started_ms DESC, id DESC LIMIT ?4"
        ))
        .bind(todo_id)
        .bind(active_only as i64)
        .bind(before_ms.map(|v| v as i64))
        .bind(limit as i64 + 1)
        .fetch_all(self.pool())
        .await?;
        let has_more = rows.len() > limit;
        let mut runs = Vec::new();
        for r in rows.iter().take(limit) {
            runs.push(self.run_with_gate(r, None).await?);
        }
        Ok((runs, has_more))
    }

    /// `seq > after_seq` 的执行，升序；最多 `max_count` 条、序列化后合计最多 `max_bytes` 字节（至少给一条）。
    pub async fn flow_execs_page(
        &self,
        run_id: &str,
        after_seq: u64,
        max_count: usize,
        max_bytes: usize,
    ) -> Result<(Vec<FlowExec>, bool), StoreError> {
        let rows = sqlx::query("SELECT * FROM flow_execs WHERE run_id = ? AND seq > ? ORDER BY seq LIMIT ?")
            .bind(run_id)
            .bind(after_seq as i64)
            .bind(max_count as i64 + 1)
            .fetch_all(self.pool())
            .await?;
        let (mut execs, mut bytes, mut has_more) = (Vec::new(), 0usize, false);
        for r in &rows {
            let e = row_to_exec(r)?;
            let size = serde_json::to_vec(&e).map(|v| v.len()).unwrap_or(0);
            if execs.len() >= max_count || (!execs.is_empty() && bytes + size > max_bytes) {
                has_more = true;
                break;
            }
            bytes += size;
            execs.push(e);
        }
        Ok((execs, has_more))
    }

    pub async fn flow_config_get(&self) -> Result<FlowConfig, StoreError> {
        let r = sqlx::query("SELECT paused, daily_dispatches, max_sessions FROM flow_config WHERE id = 1")
            .fetch_optional(self.pool())
            .await?;
        Ok(match r {
            Some(r) => FlowConfig {
                paused: r.get::<i64, _>(0) != 0,
                daily_dispatches: r.get::<i64, _>(1) as u32,
                max_sessions: r.get::<i64, _>(2) as u32,
            },
            None => FlowConfig::default(),
        })
    }

    pub async fn flow_config_put(&self, c: &FlowConfig) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO flow_config (id, paused, daily_dispatches, max_sessions) VALUES (1, ?, ?, ?) \
             ON CONFLICT(id) DO UPDATE SET paused = excluded.paused, daily_dispatches = excluded.daily_dispatches, \
             max_sessions = excluded.max_sessions",
        )
        .bind(c.paused as i64)
        .bind(c.daily_dispatches as i64)
        .bind(c.max_sessions as i64)
        .execute(self.pool())
        .await?;
        Ok(())
    }

    /// 今天的派发次数：`since_ms` 以来的 agent 和开过会话的 merge。
    pub async fn flow_dispatches_since(&self, since_ms: u64) -> Result<u32, StoreError> {
        let n: i64 = sqlx::query("SELECT COUNT(*) FROM flow_execs e WHERE (kind = 'agent' OR (kind = 'merge' AND (session_id IS NOT NULL OR EXISTS(SELECT 1 FROM flow_runs r,json_each(CASE WHEN json_valid(r.overrides) THEN r.overrides ELSE '{}' END,'$.merge_dispatches') d WHERE r.id=e.run_id AND d.value=e.seq)))) AND started_ms >= ?")
            .bind(since_ms as i64)
            .fetch_one(self.pool())
            .await?
            .get(0);
        Ok(n as u32)
    }

    /// 现在在跑的 agent、check 和有会话的 merge 执行数（所有运行合计）：只数 `running` 状态的运行里 `running` 的执行，暂停或在等人的运行占着的会话不算（§ 30.7「容量」）。
    /// 放到别的节点上的 check 不占本节点的名额，不算（§ 30.22）。
    pub async fn flow_active_sessions(&self) -> Result<u32, StoreError> {
        // 条件里重复部分索引 `flow_execs_active` 的谓词：SQLite 只有在查询带着同一个谓词时才用部分索引，
        // 不然会按 `kind` 扫过所有做过的 agent 执行
        let n: i64 = sqlx::query(
            "SELECT COUNT(*) FROM flow_execs WHERE status IN ('running','waiting') AND status = 'running' AND (kind IN ('agent','check') OR (kind = 'merge' AND session_id IS NOT NULL)) \
             AND remote_node IS NULL AND run_id IN (SELECT id FROM flow_runs WHERE status = 'running')",
        )
            .fetch_one(self.pool())
            .await?
            .get(0);
        Ok(n as u32)
    }

    /// 正在进行中的运行里、放在节点 `node` 上跑着的检查（`(运行 id, seq)`），用来和 C 给的 `max_checks` 比（§ 30.22）。
    pub(super) async fn flow_remote_running(&self, node: &str) -> Result<Vec<(String, u64)>, StoreError> {
        // 同 [`Store::flow_active_sessions`]：重复部分索引的谓词，不扫全部历史执行
        let rows = sqlx::query(
            "SELECT run_id, seq FROM flow_execs WHERE status IN ('running','waiting') AND status = 'running' \
             AND remote_node = ? AND run_id IN (SELECT id FROM flow_runs WHERE status = 'running')",
        )
        .bind(node)
        .fetch_all(self.pool())
        .await?;
        Ok(rows.iter().map(|r| (r.get(0), r.get::<i64, _>(1) as u64)).collect())
    }

    /// 没结束、有检查放在别的节点上的运行的项目：启动时清理它们留下的临时引用。
    pub(super) async fn flow_remote_check_projects(&self) -> Result<Vec<String>, StoreError> {
        Ok(sqlx::query_scalar(
            "SELECT DISTINCT project FROM flow_runs \
             WHERE checks IS NOT NULL AND status IN ('running','waiting','paused')",
        )
        .fetch_all(self.pool())
        .await?)
    }

    /// 写一条执行记录，同一个事务里把 `flow_runs.last_seq` 设成它的 `seq`（测试和之后的调度用）。
    pub async fn flow_exec_insert(&self, run_id: &str, kind: FlowExecKind, e: &FlowExec) -> Result<(), StoreError> {
        let mut tx = self.pool().begin().await?;
        flow_exec_insert_on(&mut tx, run_id, kind, e).await?;
        tx.commit().await?;
        Ok(())
    }
}

/// 占用下一个执行序号，不计派发。调用方在同一个事务里插入分支、检查或判断执行。
pub(super) async fn advance_on(conn: &mut SqliteConnection, run: &FlowRun) -> Result<bool, StoreError> {
    let won = sqlx::query("UPDATE flow_runs SET last_seq=last_seq+1 WHERE id=? AND status='running' AND last_seq=?")
        .bind(&run.id)
        .bind(run.last_seq as i64)
        .execute(&mut *conn)
        .await?;
    Ok(won.rows_affected() == 1)
}

/// 只有运行仍在往下走、序号没变才能记录分支。不计派发，也不改运行状态（§ 30.17）。
pub(super) async fn flow_choice_on(
    conn: &mut SqliteConnection,
    run: &FlowRun,
    node: &str,
    at: &[FlowAt],
    branch: u32,
    now: u64,
    lane: Option<u32>,
) -> Result<bool, StoreError> {
    if !advance_on(conn, run).await? {
        return Ok(false);
    }
    sqlx::query(
        "INSERT INTO flow_execs (run_id, seq, node, kind, at, status, branch, started_ms, finished_ms, lane) \
         VALUES (?,?,?,'choice',?,'ok',?,?,?,?)",
    )
    .bind(&run.id)
    .bind((run.last_seq + 1) as i64)
    .bind(node)
    .bind(json_of(&at)?)
    .bind(branch)
    .bind(now as i64)
    .bind(now as i64)
    .bind(lane)
    .execute(conn)
    .await?;
    Ok(true)
}

/// 在事务里写一条执行记录，并维护 `flow_runs.last_seq`。
pub async fn flow_exec_insert_on(
    conn: &mut SqliteConnection,
    run_id: &str,
    kind: FlowExecKind,
    e: &FlowExec,
) -> Result<(), StoreError> {
    sqlx::query(
        "INSERT INTO flow_execs (run_id, seq, node, kind, at, attempt, status, session_id, input_sha, output_sha, outputs, \
         branch, draft, report, report_truncated, error, decided_by, started_ms, finished_ms, lane, \"merge\", remote_node) \
         VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)",
    )
    .bind(run_id)
    .bind(e.seq as i64)
    .bind(&e.node)
    .bind(kind.as_str())
    .bind(json_of(&e.at)?)
    .bind(e.attempt as i64)
    .bind(exec_status_str(e.status))
    .bind(&e.session_id)
    .bind(&e.input_sha)
    .bind(&e.output_sha)
    .bind(if e.outputs.is_empty() { None } else { Some(json_of(&e.outputs)?) })
    .bind(e.branch)
    .bind(e.draft.as_ref().map(json_of).transpose()?)
    .bind(e.report.as_ref().map(|r| r.text.clone()))
    .bind(e.report.as_ref().is_some_and(|r| r.truncated) as i64)
    .bind(e.error.as_ref().map(json_of).transpose()?)
    .bind(e.decided_by.as_ref().map(json_of).transpose()?)
    .bind(e.started_ms as i64)
    .bind(e.finished_ms.map(|v| v as i64))
    .bind(e.lane)
    .bind(e.merge.as_ref().map(json_of).transpose()?)
    .bind(&e.remote_node)
    .execute(&mut *conn)
    .await?;
    sqlx::query("UPDATE flow_runs SET last_seq = ? WHERE id = ?")
        .bind(e.seq as i64)
        .bind(run_id)
        .execute(&mut *conn)
        .await?;
    Ok(())
}

/// 建运行的 worktree 要的东西：运行的项目、开始时解析好的 base，以及它现在的状态和 worktree。
#[derive(Debug, Clone)]
pub struct RunBase {
    pub project: String,
    pub base: String,
    pub base_display: String,
    pub base_sha: String,
    pub status: FlowRunStatus,
    pub worktree_id: Option<String>,
}

impl Store {
    /// 调用方持清单锁；计数和幂等标记一起提交，之后才能尝试开合并会话。
    pub(crate) async fn flow_merge_dispatch(&self, run: &str, seq: u64) -> Result<(), StoreError> {
        let mut tx = self.pool().begin_with("BEGIN IMMEDIATE").await?;
        let value: String =
            sqlx::query_scalar("SELECT overrides FROM flow_runs WHERE id=?").bind(run).fetch_one(&mut *tx).await?;
        let mut ov: super::engine::Overrides = from_json(&value)?;
        if ov.merge_dispatches.insert(seq) {
            sqlx::query("UPDATE flow_runs SET dispatches=dispatches+1,overrides=? WHERE id=? AND status='running'")
                .bind(json_of(&ov)?)
                .bind(run)
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// 取消维护的进度保存在运行上；删除运行时自然随之删除。
    pub(crate) async fn flow_cancel_handled(&self, run: &str, seq: u64) -> Result<(), StoreError> {
        let mut tx = self.pool().begin_with("BEGIN IMMEDIATE").await?;
        let value: Option<String> =
            sqlx::query_scalar("SELECT overrides FROM flow_runs WHERE id=?").bind(run).fetch_optional(&mut *tx).await?;
        if let Some(value) = value {
            let mut ov: super::engine::Overrides = from_json(&value)?;
            if ov.cancel_handled.insert(seq) {
                sqlx::query("UPDATE flow_runs SET overrides=? WHERE id=? AND status='cancelled'")
                    .bind(json_of(&ov)?)
                    .bind(run)
                    .execute(&mut *tx)
                    .await?;
            }
        }
        tx.commit().await?;
        Ok(())
    }

    /// 调用方持清单锁；只改维护标记，无法读取的 overrides 留在原样，不挡住取消。
    pub(crate) async fn flow_cancel_complete(&self, run: &str) -> Result<(), StoreError> {
        sqlx::query("UPDATE flow_runs SET overrides=json_set(overrides,'$.cancel_complete',json('true')) WHERE id=? AND status='cancelled' AND json_valid(overrides)")
            .bind(run).execute(self.pool()).await?;
        Ok(())
    }

    /// 引用维护在清单锁外做 git，完成后单独写下结果；原来的其他覆盖仍保留。
    pub(crate) async fn flow_refs_cleaned(&self, run: &str) -> Result<(), StoreError> {
        let _lock = self.todo_lock().lock().await;
        sqlx::query("UPDATE flow_runs SET overrides=json_set(overrides,'$.refs_cleaned',json('true')) WHERE id=? AND status IN ('done','cancelled') AND json_valid(overrides)")
            .bind(run).execute(self.pool()).await?;
        Ok(())
    }

    /// 取消落库后、维护任务完成前重启，也要恢复仍存在的合并工作区。
    pub(crate) async fn flow_runs_cancel_cleanup(&self) -> Result<Vec<String>, StoreError> {
        Ok(sqlx::query_scalar("SELECT DISTINCT r.id FROM flow_runs r JOIN flow_lanes l ON l.run_id=r.id JOIN flow_execs e ON e.run_id=r.id AND e.seq=l.merge_seq JOIN worktrees w ON w.id=CASE WHEN l.parent IS NULL THEN r.worktree_id ELSE (SELECT worktree_id FROM flow_lanes p WHERE p.run_id=r.id AND p.no=l.parent) END WHERE r.status='cancelled' AND l.status IN ('merging','conflict') AND w.state!='removed' AND NOT EXISTS(SELECT 1 FROM json_each(CASE WHEN json_valid(r.overrides) THEN r.overrides ELSE '{}' END,'$.cancel_handled') h WHERE h.value=e.seq)")
            .fetch_all(self.pool()).await?)
    }

    /// 取消只取尚在合并或冲突上的最新执行，避免读取整次运行的输出历史。
    pub(crate) async fn flow_merges_for_cancel(&self, run: &str) -> Result<Vec<FlowExec>, StoreError> {
        let rows=sqlx::query("SELECT e.* FROM flow_execs e JOIN flow_lanes l ON l.run_id=e.run_id AND l.merge_seq=e.seq WHERE e.run_id=? AND e.kind='merge' AND l.status IN ('merging','conflict') ORDER BY e.seq")
            .bind(run).fetch_all(self.pool()).await?;
        rows.iter().map(row_to_exec).collect()
    }

    /// 启动时补查无根工作区的终态运行，git 引用检查在锁外完成。
    pub async fn flow_runs_ref_cleanup(&self) -> Result<Vec<(String, String)>, StoreError> {
        Ok(sqlx::query_as("SELECT id,project FROM flow_runs r WHERE status IN ('done','cancelled') AND worktree_id IS NULL AND COALESCE(json_extract(CASE WHEN json_valid(overrides) THEN overrides ELSE '{}' END,'$.refs_cleaned'),0)=0 AND NOT EXISTS(SELECT 1 FROM worktrees w WHERE w.run_id=r.id AND w.state!='removed')")
            .fetch_all(self.pool()).await?)
    }

    /// 运行已结束且从未建根工作区，所有留下的工作区都已移除时才能清掉保存引用。
    pub(crate) async fn flow_run_refs_removable(&self, run_id: &str) -> Result<bool, StoreError> {
        Ok(sqlx::query_scalar("SELECT NOT EXISTS(SELECT 1 FROM flow_runs WHERE id=? AND (worktree_id IS NOT NULL OR status NOT IN ('done','cancelled'))) AND NOT EXISTS(SELECT 1 FROM worktrees WHERE run_id=? AND state!='removed')")
            .bind(run_id).bind(run_id).fetch_one(self.pool()).await?)
    }

    pub async fn flow_run_base(&self, run_id: &str) -> Result<Option<RunBase>, StoreError> {
        let r = sqlx::query(
            "SELECT project, base, base_display, base_sha, status, worktree_id FROM flow_runs WHERE id = ?",
        )
        .bind(run_id)
        .fetch_optional(self.pool())
        .await?;
        Ok(r.map(|r| RunBase {
            project: r.get("project"),
            base: r.get("base"),
            base_display: r.get("base_display"),
            base_sha: r.get("base_sha"),
            status: parse_status(&r.get::<String, _>("status")),
            worktree_id: r.get("worktree_id"),
        }))
    }

    /// 一个事务里写下运行的 worktree 行（`creating`）并把它记到运行上。只在运行还没有 worktree、而且没结束时记：
    /// 条件不成立（运行已经结束，或者别的调用先记了）时回滚，什么都没写，返回 `false`。
    pub async fn flow_run_attach_worktree(
        &self,
        run_id: &str,
        wt: &crate::store::WorktreeRow,
    ) -> Result<bool, StoreError> {
        let mut tx = self.pool().begin().await?;
        let done = sqlx::query(
            "UPDATE flow_runs SET worktree_id = ? WHERE id = ? AND worktree_id IS NULL AND status IN ('running','waiting','paused')",
        )
        .bind(&wt.id)
        .bind(run_id)
        .execute(&mut *tx)
        .await?;
        if done.rows_affected() == 0 {
            tx.rollback().await?;
            return Ok(false);
        }
        self.insert_worktree_on(&mut tx, wt).await?;
        tx.commit().await?;
        Ok(true)
    }
}

/// 在事务里写一次新运行。
pub async fn flow_run_insert_on(conn: &mut SqliteConnection, n: &NewRun) -> Result<(), StoreError> {
    let r = &n.run;
    sqlx::query(
        "INSERT INTO flow_runs (id, todo_id, flow_id, flow_name, project, base, base_display, base_sha, definition, roles, \
         status, pause, limits, dispatches, overrides, worktree_id, last_seq, started_by, started_ms, finished_ms, checks, \
         goal, rework) VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?,?,'{}',NULL,?,?,?,?,?,?,?)",
    )
    .bind(&r.id)
    .bind(&r.todo_id)
    .bind(&r.flow_id)
    .bind(&r.flow_name)
    .bind(&r.project)
    .bind(&n.base)
    .bind(&n.base_display)
    .bind(&n.base_sha)
    .bind(&n.definition)
    .bind(json_of(&r.roles)?)
    .bind(status_str(r.status))
    .bind(r.pause.as_ref().map(json_of).transpose()?)
    .bind(json_of(&r.limits)?)
    .bind(r.dispatches as i64)
    .bind(r.last_seq as i64)
    .bind(json_of(&r.started_by)?)
    .bind(r.started_ms as i64)
    .bind(r.finished_ms.map(|v| v as i64))
    .bind(if r.checks.is_empty() { None } else { Some(json_of(&r.checks)?) })
    .bind(n.goal.as_ref().map(json_of).transpose()?)
    .bind(
        r.rework
            .as_ref()
            .map(|rework| json_of(&StoredRework { rework, note: n.rework_note.as_deref().unwrap_or_default() }))
            .transpose()?,
    )
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// 在事务里取消一次运行：还在 `running` / `waiting` 的执行记为 `failed`（`error.code = "cancelled"`），运行记为 `cancelled`，
/// 清掉 `pause`。运行已经结束（状态不是 `running` / `waiting` / `paused`）时什么也不改，返回 `None`；否则返回取消时的派发次数。
pub async fn flow_run_cancel_on(
    conn: &mut SqliteConnection,
    run_id: &str,
    now_ms: u64,
) -> Result<Option<u32>, StoreError> {
    let done = sqlx::query(
        "UPDATE flow_runs SET status = 'cancelled', pause = NULL, finished_ms = ? \
         WHERE id = ? AND status IN ('running','waiting','paused')",
    )
    .bind(now_ms as i64)
    .bind(run_id)
    .execute(&mut *conn)
    .await?;
    if done.rows_affected() == 0 {
        return Ok(None);
    }
    sqlx::query(
        "UPDATE flow_execs SET status = 'failed', error = ?, finished_ms = ? WHERE run_id = ? AND status IN ('running','waiting')",
    )
    .bind(json_of(&FlowExecError { code: "cancelled".into() })?)
    .bind(now_ms as i64)
    .bind(run_id)
    .execute(&mut *conn)
    .await?;
    clear_closeouts_on(conn, run_id, None).await?;
    let n: i64 =
        sqlx::query("SELECT dispatches FROM flow_runs WHERE id = ?").bind(run_id).fetch_one(&mut *conn).await?.get(0);
    Ok(Some(n as u32))
}

/// 在事务里删这一项的运行和它们的执行记录。
pub async fn flow_runs_delete_for_todo_on(conn: &mut SqliteConnection, todo_id: &str) -> Result<(), StoreError> {
    sqlx::query("DELETE FROM flow_execs WHERE run_id IN (SELECT id FROM flow_runs WHERE todo_id = ?)")
        .bind(todo_id)
        .execute(&mut *conn)
        .await?;
    sqlx::query("DELETE FROM flow_lanes WHERE run_id IN (SELECT id FROM flow_runs WHERE todo_id = ?)")
        .bind(todo_id)
        .execute(&mut *conn)
        .await?;
    sqlx::query("DELETE FROM flow_runs WHERE todo_id = ?").bind(todo_id).execute(&mut *conn).await?;
    Ok(())
}

// ---------------------------------------------------------------- 调度器的读和有条件写

/// 一条执行连同不在线路上的几列（§ 30.13：`kind`、`reprompted`、`limit_hits` 是调度要用的状态，不在线路上）。
#[derive(Debug, Clone, PartialEq)]
pub struct ExecRow {
    pub exec: FlowExec,
    pub kind: FlowExecKind,
    /// 这条执行补要过输出（§ 30.8「取输出」：每次执行只补要一次）。
    pub reprompted: bool,
    /// 这条执行遇到过几次限额（§ 30.8「限额」）。
    pub limit_hits: u32,
}

/// 一条执行结束时写的东西（[`flow_exec_finish_on`]）。`outputs` / `report` 是会话内容：不进日志。
#[derive(Debug, Clone, PartialEq)]
pub struct ExecFinish {
    /// `Ok` 或 `Failed`；别的取值是调用方的 bug，[`flow_exec_finish_on`] 什么都不写、返回 `false`。
    pub status: FlowExecStatus,
    pub output_sha: Option<String>,
    /// 空表写 `NULL`（同 [`flow_exec_insert_on`]）。
    pub outputs: BTreeMap<String, serde_json::Value>,
    pub report: Option<FlowReport>,
    /// `status = Failed` 时的 `error.code`。
    pub error_code: Option<String>,
    pub finished_ms: u64,
}

impl Store {
    /// 一次运行的全部执行，按 `seq` 升序，连同不在线路上的列。调度每次 pass 读一次（`engine::plan` 要全部执行）。
    pub async fn flow_execs_all(&self, run_id: &str) -> Result<Vec<ExecRow>, StoreError> {
        let rows = sqlx::query("SELECT * FROM flow_execs WHERE run_id = ? ORDER BY seq")
            .bind(run_id)
            .fetch_all(self.pool())
            .await?;
        rows.iter()
            .map(|r| {
                let kind = match r.get::<&str, _>("kind") {
                    "agent" => FlowExecKind::Agent,
                    "gate" => FlowExecKind::Gate,
                    "check" => FlowExecKind::Check,
                    "judge" => FlowExecKind::Judge,
                    "choice" => FlowExecKind::Choice,
                    "merge" => FlowExecKind::Merge,
                    _ => return Err(StoreError::Db(sqlx::Error::Protocol("unknown flow execution kind".into()))),
                };
                Ok(ExecRow {
                    exec: row_to_exec(r)?,
                    kind,
                    reprompted: r.get::<i64, _>("reprompted") != 0,
                    limit_hits: r.get::<i64, _>("limit_hits") as u32,
                })
            })
            .collect()
    }

    /// 一条执行（发 `flow.run_exec` 之前重读）；不存在为 `None`。
    pub async fn flow_exec_get(&self, run_id: &str, seq: u64) -> Result<Option<FlowExec>, StoreError> {
        let r = sqlx::query("SELECT * FROM flow_execs WHERE run_id = ? AND seq = ?")
            .bind(run_id)
            .bind(seq as i64)
            .fetch_optional(self.pool())
            .await?;
        r.as_ref().map(row_to_exec).transpose()
    }

    /// 运行上记着的、人在恢复时给的东西（`flow_runs.overrides`）；运行不存在为 `None`。存着的 JSON 解析不出来是 `StoreError::Json`。
    pub async fn flow_run_overrides(&self, run_id: &str) -> Result<Option<super::engine::Overrides>, StoreError> {
        let r = sqlx::query("SELECT overrides FROM flow_runs WHERE id = ?")
            .bind(run_id)
            .fetch_optional(self.pool())
            .await?;
        r.map(|r| from_json(&r.get::<String, _>(0))).transpose()
    }

    /// 没结束的运行（`running` / `waiting` / `paused`）的 id，按 `started_ms`：daemon 启动时每个做一次调度（§ 30.8「daemon 重启」）。
    pub async fn flow_runs_unfinished(&self) -> Result<Vec<String>, StoreError> {
        let rows = sqlx::query(
            "SELECT id FROM flow_runs WHERE status IN ('running','waiting','paused') ORDER BY started_ms, id",
        )
        .fetch_all(self.pool())
        .await?;
        Ok(rows.iter().map(|r| r.get(0)).collect())
    }

    /// 一次运行存下的输出和报告合计多少字节（`SUM(length(outputs)) + SUM(length(report))`）：给每次运行存下的输出设上限时用。
    pub async fn flow_run_stored_bytes(&self, run_id: &str) -> Result<u64, StoreError> {
        let n: i64 = sqlx::query(
            "SELECT COALESCE(SUM(length(CAST(outputs AS BLOB))), 0) + COALESCE(SUM(length(CAST(report AS BLOB))), 0) FROM flow_execs WHERE run_id = ?",
        )
        .bind(run_id)
        .fetch_one(self.pool())
        .await?
        .get(0);
        Ok(n as u64)
    }
}

/// 执行结束时清掉它的恢复记录；取消运行时清掉全部。与终态写处于同一个事务。
pub(super) async fn clear_closeouts_on(
    conn: &mut SqliteConnection,
    run: &str,
    seq: Option<u64>,
) -> Result<(), StoreError> {
    let value: Option<String> =
        sqlx::query_scalar("SELECT overrides FROM flow_runs WHERE id=?").bind(run).fetch_optional(&mut *conn).await?;
    if let Some(value) = value {
        let mut ov: super::engine::Overrides = match from_json(&value) {
            Ok(ov) => ov,
            // 取消必须能救出恢复记录已经损坏的运行；取消之后这些覆盖不再起作用。
            Err(_) if seq.is_none() => {
                tracing::warn!(run = %run, "cannot read flow closeout overrides while cancelling");
                return Ok(());
            }
            Err(e) => return Err(e),
        };
        let changed = match seq {
            Some(seq) => ov.closeouts.remove(&seq).is_some(),
            None => {
                let changed = !ov.closeouts.is_empty();
                ov.closeouts.clear();
                changed
            }
        };
        if changed {
            sqlx::query("UPDATE flow_runs SET overrides=? WHERE id=?")
                .bind(json_of(&ov)?)
                .bind(run)
                .execute(conn)
                .await?;
        }
    }
    Ok(())
}

/// 一条 `running` 的执行结束：`status`、`output_sha`、`outputs`、`report`、`report_truncated`、`error`、`finished_ms` 一起写，
/// 条件 `WHERE run_id = ? AND seq = ? AND status = 'running'`。条件不成立（已经结束了、运行被取消时被记成了 `failed`）→ `false`，什么都没改。
///
/// 调用方：持清单锁，在 `Sessions::flow_locked(会话)` 里（人的 `send` 和这次写排成先后，见 sessions.rs `flow_guard` 的说明），
/// 和运行状态的写、「经过」事件在同一个事务里。不看运行的状态：`paused` / `waiting` 的运行也照常把执行收尾（§ 30.7）。
pub async fn flow_exec_finish_on(
    conn: &mut SqliteConnection,
    run_id: &str,
    seq: u64,
    fin: &ExecFinish,
) -> Result<bool, StoreError> {
    let error = match (fin.status, &fin.error_code) {
        (FlowExecStatus::Ok, _) => None,
        (FlowExecStatus::Failed, code) => {
            Some(json_of(&FlowExecError { code: code.clone().unwrap_or_else(|| "error".into()) })?)
        }
        _ => return Ok(false),
    };
    let done = sqlx::query(
        "UPDATE flow_execs SET status = ?, output_sha = ?, outputs = ?, report = ?, report_truncated = ?, error = ?, \
         finished_ms = ? WHERE run_id = ? AND seq = ? AND status = 'running'",
    )
    .bind(exec_status_str(fin.status))
    .bind(&fin.output_sha)
    .bind(if fin.outputs.is_empty() { None } else { Some(json_of(&fin.outputs)?) })
    .bind(fin.report.as_ref().map(|r| r.text.clone()))
    .bind(fin.report.as_ref().is_some_and(|r| r.truncated) as i64)
    .bind(error)
    .bind(fin.finished_ms as i64)
    .bind(run_id)
    .bind(seq as i64)
    .execute(&mut *conn)
    .await?;
    if done.rows_affected() == 1 {
        if fin.status == FlowExecStatus::Failed {
            let git_interrupted = fin.error_code.as_deref() == Some("interrupted")
                && sqlx::query_scalar::<_, bool>(
                    "SELECT kind='merge' AND session_id IS NULL FROM flow_execs WHERE run_id=? AND seq=?",
                )
                .bind(run_id)
                .bind(seq as i64)
                .fetch_one(&mut *conn)
                .await?;
            let status = if git_interrupted { "merging" } else { "conflict" };
            sqlx::query("UPDATE flow_lanes SET status=? WHERE run_id=? AND no=(SELECT json_extract(\"merge\",'$.lane') FROM flow_execs WHERE run_id=? AND seq=? AND kind='merge')")
                .bind(status).bind(run_id).bind(run_id).bind(seq as i64).execute(&mut *conn).await?;
        }
        clear_closeouts_on(conn, run_id, Some(seq)).await?;
    }
    Ok(done.rows_affected() == 1)
}

/// 运行从 `from` 变成 `to`，同时写 `pause`（`None` 写 `NULL`）和 `finished_ms`（`None` 写 `NULL`），条件 `WHERE id = ? AND status = from`。
/// 条件不成立（别的写先到了：被取消、被人暂停）→ `false`，什么都没改。
///
/// 用法：暂停 `running → paused`（带 `pause`；`resume_at_ms` 只在真的会定时恢复时给）；进 `gate` `running → waiting`；
/// 走完 `running → done`（带 `finished_ms`）。调用方持清单锁，写成功之后在同一个事务里写「经过」
/// （`notice::waiting_event`、`flow_finished`），提交之后才广播和推送。`from == to` 是调用方的 bug，返回 `false`。
pub async fn flow_run_set_status_on(
    conn: &mut SqliteConnection,
    run_id: &str,
    from: FlowRunStatus,
    to: FlowRunStatus,
    pause: Option<&FlowPause>,
    finished_ms: Option<u64>,
) -> Result<bool, StoreError> {
    if from == to {
        return Ok(false);
    }
    let pause = pause.map(json_of).transpose()?;
    let done = sqlx::query("UPDATE flow_runs SET status = ?, pause = ?, finished_ms = ? WHERE id = ? AND status = ?")
        .bind(status_str(to))
        .bind(pause)
        .bind(finished_ms.map(|v| v as i64))
        .bind(run_id)
        .bind(status_str(from))
        .execute(&mut *conn)
        .await?;
    Ok(done.rows_affected() == 1)
}

/// 恢复暂停的运行，同时保存上限和收尾指令（§ 30.10）。调用方持清单锁。
pub async fn flow_run_resume_on(
    conn: &mut SqliteConnection,
    run_id: &str,
    limits: &FlowLimits,
    overrides: &super::engine::Overrides,
) -> Result<bool, StoreError> {
    let done = sqlx::query(
        "UPDATE flow_runs SET status = 'running', pause = NULL, limits = ?, overrides = ? WHERE id = ? AND status = 'paused'",
    )
    .bind(json_of(limits)?)
    .bind(json_of(overrides)?)
    .bind(run_id)
    .execute(conn)
    .await?;
    Ok(done.rows_affected() == 1)
}

/// 只改运行上记着的收尾指令等（`flow_runs.overrides`），运行必须仍是 `running`；调用方持清单锁。
pub async fn flow_run_set_overrides_on(
    conn: &mut SqliteConnection,
    run_id: &str,
    overrides: &super::engine::Overrides,
) -> Result<bool, StoreError> {
    let done = sqlx::query("UPDATE flow_runs SET overrides = ? WHERE id = ? AND status = 'running'")
        .bind(json_of(overrides)?)
        .bind(run_id)
        .execute(conn)
        .await?;
    Ok(done.rows_affected() == 1)
}

/// 回答正在等的 gate（§ 30.9），和运行状态、经过一起写。返回是否写成功。
pub async fn flow_gate_answer_on(
    conn: &mut SqliteConnection,
    run_id: &str,
    seq: u64,
    by: &TodoActor,
    outputs: Option<&serde_json::Value>,
    stop: bool,
    now: u64,
) -> Result<bool, StoreError> {
    let done = sqlx::query(
        "UPDATE flow_execs SET status = ?, outputs = ?, draft = NULL, error = ?, decided_by = ?, finished_ms = ? \
         WHERE run_id = ? AND seq = ? AND kind = 'gate' AND status = 'waiting'",
    )
    .bind(if stop { "failed" } else { "ok" })
    .bind(outputs.map(json_of).transpose()?)
    .bind(stop.then(|| json_of(&FlowExecError { code: "stopped".into() })).transpose()?)
    .bind(json_of(by)?)
    .bind(now as i64)
    .bind(run_id)
    .bind(seq as i64)
    .execute(conn)
    .await?;
    Ok(done.rows_affected() == 1)
}

/// 暂停着的运行换一个原因（`WHERE id = ? AND status = 'paused'`，新旧原因不同时才写）：人接手换掉限额暂停、进程退出没确认换掉别的暂停。
/// 条件不成立（不在 `paused`、本来就是这个值）→ `false`。调用方持清单锁，和「经过」事件在同一个事务里。
pub async fn flow_run_replace_pause_on(
    conn: &mut SqliteConnection,
    run_id: &str,
    pause: &FlowPause,
) -> Result<bool, StoreError> {
    let new = json_of(pause)?;
    let done = sqlx::query(
        "UPDATE flow_runs SET pause = ? WHERE id = ? AND status = 'paused' AND (pause IS NULL OR pause != ?)",
    )
    .bind(&new)
    .bind(run_id)
    .bind(&new)
    .execute(&mut *conn)
    .await?;
    Ok(done.rows_affected() == 1)
}

/// 暂停着的运行此刻的 `pause`（不在 `paused` 或没有为 `None`）。调用方持清单锁。
pub async fn flow_run_pause_on(conn: &mut SqliteConnection, run_id: &str) -> Result<Option<FlowPause>, StoreError> {
    let r = sqlx::query("SELECT pause FROM flow_runs WHERE id = ? AND status = 'paused'")
        .bind(run_id)
        .fetch_optional(&mut *conn)
        .await?;
    match r.and_then(|r| r.get::<Option<String>, _>(0)) {
        Some(j) => Ok(Some(from_json(&j)?)),
        None => Ok(None),
    }
}

/// 暂停着的运行只改 `pause.detail`、原因不动（`user`、`taken_over` 遇到进程退出没确认时）。已经是这个值或不在 `paused` → `false`。
pub async fn flow_run_set_pause_detail_on(
    conn: &mut SqliteConnection,
    run_id: &str,
    detail: &str,
) -> Result<bool, StoreError> {
    let Some(mut pause) = flow_run_pause_on(conn, run_id).await? else { return Ok(false) };
    if pause.detail.as_deref() == Some(detail) {
        return Ok(false);
    }
    pause.detail = Some(detail.to_string());
    let done = sqlx::query("UPDATE flow_runs SET pause = ? WHERE id = ? AND status = 'paused'")
        .bind(json_of(&pause)?)
        .bind(run_id)
        .execute(&mut *conn)
        .await?;
    Ok(done.rows_affected() == 1)
}

/// 给一条 `running` 的执行记上会话 id：`WHERE run_id = ? AND seq = ? AND status = 'running' AND session_id IS NULL`。
/// 已经记过（同一个 id 也算）或执行已经结束 → `false`。调用方持清单锁；`false` 而会话是刚建出来的，调用方用 `Caller::flow(run_id)` 把它删掉。
pub async fn flow_exec_set_session_on(
    conn: &mut SqliteConnection,
    run_id: &str,
    seq: u64,
    session_id: &str,
) -> Result<bool, StoreError> {
    let done = sqlx::query(
        "UPDATE flow_execs SET session_id = ? WHERE run_id = ? AND seq = ? AND status = 'running' AND session_id IS NULL",
    )
    .bind(session_id)
    .bind(run_id)
    .bind(seq as i64)
    .execute(&mut *conn)
    .await?;
    Ok(done.rows_affected() == 1)
}

/// 派发一次之前的有条件检查加计数：`UPDATE flow_runs SET dispatches = dispatches + 1 WHERE id = ? AND status = 'running' AND last_seq = ?`。
/// 条件不成立（运行不在 `running`，或者别的写插进了一条执行）→ `false`，调用方回滚、不插执行。
/// 成功之后在同一个事务里 [`flow_exec_insert_on`] 插新的执行（它把 `last_seq` 设成新的 `seq`）。
pub async fn flow_run_bump_dispatches_on(
    conn: &mut SqliteConnection,
    run_id: &str,
    expect_last_seq: u64,
) -> Result<bool, StoreError> {
    let done = sqlx::query(
        "UPDATE flow_runs SET dispatches = dispatches + 1 WHERE id = ? AND status = 'running' AND last_seq = ?",
    )
    .bind(run_id)
    .bind(expect_last_seq as i64)
    .execute(&mut *conn)
    .await?;
    Ok(done.rows_affected() == 1)
}

/// 记下这条执行补要过输出：`SET reprompted = 1 WHERE run_id = ? AND seq = ? AND status = 'running' AND reprompted = 0`。
/// 已经记过或执行已经结束 → `false`（调用方不再发补要的消息）。
pub async fn flow_exec_set_reprompted_on(
    conn: &mut SqliteConnection,
    run_id: &str,
    seq: u64,
) -> Result<bool, StoreError> {
    let done = sqlx::query(
        "UPDATE flow_execs SET reprompted = 1 WHERE run_id = ? AND seq = ? AND status = 'running' AND reprompted = 0",
    )
    .bind(run_id)
    .bind(seq as i64)
    .execute(&mut *conn)
    .await?;
    Ok(done.rows_affected() == 1)
}

/// 清掉这条执行「补要过输出」的记号（agent 不可用之后恢复：被打断的那一轮之后输出不合格，照常能再补要一次，§ 30.16）：
/// `SET reprompted = 0 WHERE run_id = ? AND seq = ? AND status = 'running'`。执行已经结束 → `false`；本来就没记过也是 `true`。
pub async fn flow_exec_clear_reprompted_on(
    conn: &mut SqliteConnection,
    run_id: &str,
    seq: u64,
) -> Result<bool, StoreError> {
    let done = sqlx::query("UPDATE flow_execs SET reprompted = 0 WHERE run_id = ? AND seq = ? AND status = 'running'")
        .bind(run_id)
        .bind(seq as i64)
        .execute(&mut *conn)
        .await?;
    Ok(done.rows_affected() == 1)
}

/// 这条执行又遇到一次限额：`SET limit_hits = limit_hits + 1 WHERE run_id = ? AND seq = ? AND status = 'running'`。执行已经结束 → `false`。
/// 只在同一个事务里 `running → paused (usage_limit)` 写成功之后调用，所以同一次限额不会被数两次（运行已经暂停着时状态写失败，
/// 整个事务回滚）。
pub async fn flow_exec_bump_limit_hits_on(
    conn: &mut SqliteConnection,
    run_id: &str,
    seq: u64,
) -> Result<bool, StoreError> {
    let done = sqlx::query(
        "UPDATE flow_execs SET limit_hits = limit_hits + 1 WHERE run_id = ? AND seq = ? AND status = 'running'",
    )
    .bind(run_id)
    .bind(seq as i64)
    .execute(&mut *conn)
    .await?;
    Ok(done.rows_affected() == 1)
}

/// 库中的车道，包括已经合并的历史；纯调度据此辨认已经走过的位置。
#[derive(Debug, Clone)]
pub struct LaneRow {
    pub lane: anycon_protocol::FlowLane,
    pub finished: bool,
    pub worktree_id: Option<String>,
}

impl Store {
    pub async fn flow_lanes(&self, run: &str) -> Result<Vec<LaneRow>, StoreError> {
        self.flow_lanes_selected(run, false).await
    }

    /// 线路只读尚未合并的车道；规划器另读历史。工作区在同一次查询中取出。
    pub async fn flow_lanes_pending(&self, run: &str) -> Result<Vec<LaneRow>, StoreError> {
        self.flow_lanes_selected(run, true).await
    }

    async fn flow_lanes_selected(&self, run: &str, pending: bool) -> Result<Vec<LaneRow>, StoreError> {
        let query = if pending {
            "SELECT l.no,l.node,l.at,l.idx,l.parent,l.status,l.fork_sha,l.worktree_id,w.* FROM flow_lanes l LEFT JOIN worktrees w ON w.id=l.worktree_id AND l.status NOT IN ('merged','dropped') WHERE l.run_id=? AND l.status NOT IN ('merged','dropped') ORDER BY l.no"
        } else {
            "SELECT l.no,l.node,l.at,l.idx,l.parent,l.status,l.fork_sha,l.worktree_id,w.* FROM flow_lanes l LEFT JOIN worktrees w ON w.id=l.worktree_id AND l.status NOT IN ('merged','dropped') WHERE l.run_id=? ORDER BY l.no"
        };
        let rows = sqlx::query(query).bind(run).fetch_all(self.pool()).await?;
        let mut lanes = Vec::new();
        for r in rows {
            let status: String = r.get("status");
            let worktree_id: Option<String> = r.get("worktree_id");
            let worktree = if r.get::<Option<String>, _>("id").is_some() {
                Some(crate::worktree::session_worktree(&Self::row_to_worktree(&r)?))
            } else {
                None
            };
            lanes.push(LaneRow {
                finished: matches!(status.as_str(), "merged" | "dropped"),
                worktree_id,
                lane: anycon_protocol::FlowLane {
                    no: r.get::<i64, _>("no") as u32,
                    node: r.get("node"),
                    at: from_json(&r.get::<String, _>("at"))?,
                    index: r.get::<i64, _>("idx") as u32,
                    parent: r.get("parent"),
                    status: serde_json::from_value(serde_json::Value::String(status))?,
                    fork_sha: r.get("fork_sha"),
                    worktree,
                    hold: None,
                },
            });
        }
        Ok(lanes)
    }

    pub async fn flow_lane_attach_worktree(
        &self,
        run: &str,
        no: u32,
        wt: &crate::store::WorktreeRow,
    ) -> Result<bool, StoreError> {
        let mut tx = self.pool().begin().await?;
        let n = sqlx::query("UPDATE flow_lanes SET worktree_id = ? WHERE run_id = ? AND no = ? AND worktree_id IS NULL AND status = 'running' AND EXISTS(SELECT 1 FROM flow_runs WHERE id = ? AND status IN ('running','waiting','paused'))")
            .bind(&wt.id).bind(run).bind(no).bind(run).execute(&mut *tx).await?.rows_affected();
        if n == 0 {
            return Ok(false);
        }
        self.insert_worktree_on(&mut tx, wt).await?;
        tx.commit().await?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sqlx::Connection;

    #[tokio::test]
    async fn finding_unrun_messages_uses_the_user_message_index() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("daemon.db")).await.unwrap();
        let sql = format!("EXPLAIN QUERY PLAN {UNRUN_MESSAGES_SQL}");
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql)).bind("r").fetch_all(store.pool()).await.unwrap();
        let plan: Vec<String> = rows.iter().map(|r| r.get::<String, _>("detail")).collect();
        assert!(plan.iter().any(|d| d.contains("events_user_message")), "{plan:?}");
    }

    #[tokio::test]
    async fn parallel_counts_and_current_sessions_include_only_session_merges() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("daemon.db")).await.unwrap();
        sqlx::raw_sql(r#"
            INSERT INTO flow_runs(id,todo_id,flow_id,flow_name,project,base,base_display,base_sha,definition,roles,status,limits,started_by,started_ms)
            VALUES ('r','todo','flow','Flow','proj','main','main','fork','{}','{}','running','{}','{}',100);
            INSERT INTO flow_execs(run_id,seq,node,kind,status,session_id,started_ms,lane) VALUES
            ('r',1,'a','agent','running','a',100,1),
            ('r',2,'b','agent','running','b',100,2),
            ('r',3,'c','check','running',NULL,100,3),
            ('r',4,'d','judge','running',NULL,100,4),
            ('r',5,'m','merge','running',NULL,100,NULL),
            ('r',6,'m','merge','running','resolve',100,NULL);
            INSERT INTO flow_lanes(run_id,no,node,at,idx,status,fork_sha,created_ms) VALUES('r',1,'p','[]',1,'running','fork',100);
        "#).execute(store.pool()).await.unwrap();
        assert_eq!(store.flow_active_sessions().await.unwrap(), 4);
        assert_eq!(store.flow_dispatches_since(100).await.unwrap(), 3);
        assert_eq!(store.flow_dispatches_since(101).await.unwrap(), 0);
        let (status, mut current) = store.flow_session_state("r").await.unwrap().unwrap();
        current.sort_unstable();
        assert_eq!(status, FlowRunStatus::Running);
        assert_eq!(current, vec![1, 2, 6]);
        assert_eq!(store.flow_current_sessions("r").await.unwrap(), vec!["a", "b", "resolve"]);
        sqlx::query("INSERT INTO flow_execs(run_id,seq,node,kind,status,started_ms) VALUES ('r',7,'late-check','check','running',100)").execute(store.pool()).await.unwrap();
        assert_eq!(store.flow_current_session("r").await.unwrap().as_deref(), Some("resolve"));
        assert_eq!(store.flow_exec_get("r", 2).await.unwrap().unwrap().lane, Some(2));
        sqlx::query("UPDATE flow_runs SET status='paused',pause='{\"seq\":1}' WHERE id='r'")
            .execute(store.pool())
            .await
            .unwrap();
        assert_eq!(store.flow_active_sessions().await.unwrap(), 0);
        assert_eq!(store.flow_current_session("r").await.unwrap().as_deref(), Some("a"));
        let mut tx = store.pool().begin().await.unwrap();
        flow_runs_delete_for_todo_on(&mut tx, "todo").await.unwrap();
        tx.commit().await.unwrap();
        assert!(store.flow_lanes("r").await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn routing_migration_preserves_all_existing_execution_columns() {
        let mut db = SqliteConnection::connect("sqlite::memory:").await.unwrap();
        sqlx::raw_sql(include_str!("../../migrations/0032_flow_runs.sql")).execute(&mut db).await.unwrap();
        sqlx::raw_sql(r#"INSERT INTO flow_execs VALUES
            ('r',1,'a','agent','[{"node":"l","index":1}]',2,'failed','s','in','out','{"n":1}',NULL,'report',1,'{"code":"bad_output"}',NULL,1,2,10,11),
            ('r',2,'g','gate','[]',1,'waiting',NULL,NULL,NULL,NULL,'[{}]',NULL,0,NULL,NULL,0,0,12,NULL);
            CREATE TEMP TABLE old AS SELECT *,NULL AS branch FROM flow_execs;"#).execute(&mut db).await.unwrap();
        sqlx::raw_sql(include_str!("../../migrations/0035_flow_routing.sql")).execute(&mut db).await.unwrap();
        for query in
            ["SELECT * FROM old EXCEPT SELECT * FROM flow_execs", "SELECT * FROM flow_execs EXCEPT SELECT * FROM old"]
        {
            assert!(sqlx::query(query).fetch_all(&mut db).await.unwrap().is_empty());
        }
        let count: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM sqlite_master WHERE type='index' AND tbl_name='flow_execs' \
             AND name IN ('flow_execs_started','flow_execs_active')",
        )
        .fetch_one(&mut db)
        .await
        .unwrap();
        assert_eq!(count, 2);
        sqlx::raw_sql("CREATE TABLE worktrees (id TEXT, run_id TEXT); CREATE UNIQUE INDEX worktrees_run ON worktrees(run_id) WHERE run_id IS NOT NULL; CREATE TEMP TABLE parallel_old AS SELECT *, NULL AS lane, NULL AS \"merge\" FROM flow_execs;").execute(&mut db).await.unwrap();
        sqlx::raw_sql(include_str!("../../migrations/0036_flow_parallel.sql")).execute(&mut db).await.unwrap();
        for query in [
            "SELECT * FROM parallel_old EXCEPT SELECT * FROM flow_execs",
            "SELECT * FROM flow_execs EXCEPT SELECT * FROM parallel_old",
        ] {
            assert!(sqlx::query(query).fetch_all(&mut db).await.unwrap().is_empty());
        }
        sqlx::raw_sql("CREATE TABLE mirror_scopes (requester TEXT)").execute(&mut db).await.unwrap();
        sqlx::raw_sql(include_str!("../../migrations/0037_remote_checks.sql")).execute(&mut db).await.unwrap();
        let row = sqlx::query("SELECT * FROM flow_execs WHERE seq=1").fetch_one(&mut db).await.unwrap();
        let exec = row_to_exec(&row).unwrap();
        assert_eq!(exec.remote_node, None);
        assert_eq!(exec.output_sha.as_deref(), Some("out"));
        assert_eq!(exec.branch, None);
    }

    #[tokio::test]
    async fn goal_migration_leaves_existing_runs_without_a_recorded_text() {
        let mut db = SqliteConnection::connect("sqlite::memory:").await.unwrap();
        sqlx::raw_sql(include_str!("../../migrations/0032_flow_runs.sql")).execute(&mut db).await.unwrap();
        sqlx::raw_sql(
            "INSERT INTO flow_runs (id, todo_id, flow_id, flow_name, project, base, base_display, base_sha, definition, \
             roles, status, limits, started_by, started_ms) \
             VALUES ('r','t','f','n','p','b','b','s','{}','{}','waiting','{}','{}',1)",
        )
        .execute(&mut db)
        .await
        .unwrap();
        sqlx::raw_sql(include_str!("../../migrations/0038_flow_goal.sql")).execute(&mut db).await.unwrap();
        let goal: Option<String> =
            sqlx::query_scalar("SELECT goal FROM flow_runs WHERE id='r'").fetch_one(&mut db).await.unwrap();
        assert_eq!(goal, None);
    }

    #[tokio::test]
    async fn rework_migration_leaves_existing_runs_without_a_rework() {
        let mut db = SqliteConnection::connect("sqlite::memory:").await.unwrap();
        sqlx::raw_sql(include_str!("../../migrations/0032_flow_runs.sql")).execute(&mut db).await.unwrap();
        sqlx::raw_sql(
            "INSERT INTO flow_runs (id, todo_id, flow_id, flow_name, project, base, base_display, base_sha, definition, \
             roles, status, limits, started_by, started_ms) \
             VALUES ('r','t','f','n','p','b','b','s','{}','{}','done','{}','{}',1)",
        )
        .execute(&mut db)
        .await
        .unwrap();
        sqlx::raw_sql(include_str!("../../migrations/0039_flow_rework.sql")).execute(&mut db).await.unwrap();
        let rework: Option<String> =
            sqlx::query_scalar("SELECT rework FROM flow_runs WHERE id='r'").fetch_one(&mut db).await.unwrap();
        assert_eq!(rework, None);
    }
}
