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
    FlowAt, FlowConfig, FlowExec, FlowExecError, FlowExecStatus, FlowGateWait, FlowLimits, FlowNode, FlowPause,
    FlowReport, FlowRun, FlowRunRole, FlowRunStatus, TodoActor,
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
            "SELECT id, todo_id, flow_id, flow_name, project, status, pause, roles, limits, dispatches, last_seq, \
             started_by, started_ms, finished_ms, worktree_id FROM flow_runs ",
            $($rest),*
        )
    };
}

/// 执行的种类。派发只数 agent，名额数 agent 和 check。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlowExecKind {
    Agent,
    Gate,
    Check,
    Judge,
    Choice,
}

impl FlowExecKind {
    fn as_str(self) -> &'static str {
        match self {
            FlowExecKind::Agent => "agent",
            FlowExecKind::Gate => "gate",
            Self::Check => "check",
            Self::Judge => "judge",
            Self::Choice => "choice",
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

fn row_to_run(r: &SqliteRow) -> Result<FlowRun, StoreError> {
    let roles: BTreeMap<String, FlowRunRole> = from_json(&r.get::<String, _>("roles"))?;
    let limits: FlowLimits = from_json(&r.get::<String, _>("limits"))?;
    let started_by: TodoActor = from_json(&r.get::<String, _>("started_by"))?;
    let pause: Option<FlowPause> = match r.get::<Option<String>, _>("pause") {
        Some(p) => Some(from_json(&p)?),
        None => None,
    };
    Ok(FlowRun {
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

    /// 运行的状态和当前执行（`status = 'running'` 的那条，至多一条）的 `seq`；运行不存在返回 `None`。
    /// 会话上的运行护栏（docs/spec/daemon.md § 30.11）在会话锁里只做这一次读。
    pub async fn flow_session_state(&self, run_id: &str) -> Result<Option<(FlowRunStatus, Option<u64>)>, StoreError> {
        let r = sqlx::query(
            "SELECT status, (SELECT seq FROM flow_execs WHERE run_id = flow_runs.id AND status = 'running') \
             FROM flow_runs WHERE id = ?",
        )
        .bind(run_id)
        .fetch_optional(self.pool())
        .await?;
        Ok(r.map(|r| (parse_status(&r.get::<String, _>(0)), r.get::<Option<i64>, _>(1).map(|v| v as u64))))
    }

    /// 运行的状态和结束时间（`finished_ms`，没结束是 `None`）；运行不存在返回 `None`。
    pub async fn flow_run_end(&self, run_id: &str) -> Result<Option<(FlowRunStatus, Option<u64>)>, StoreError> {
        let r = sqlx::query("SELECT status, finished_ms FROM flow_runs WHERE id = ?")
            .bind(run_id)
            .fetch_optional(self.pool())
            .await?;
        Ok(r.map(|r| (parse_status(&r.get::<String, _>(0)), r.get::<Option<i64>, _>(1).map(|v| v as u64))))
    }

    /// 这一项最近一次运行的 id 和状态（`activity` 用）。
    pub async fn flow_latest_run(&self, todo_id: &str) -> Result<Option<(String, FlowRunStatus)>, StoreError> {
        let r =
            sqlx::query("SELECT id, status FROM flow_runs WHERE todo_id = ? ORDER BY started_ms DESC, id DESC LIMIT 1")
                .bind(todo_id)
                .fetch_optional(self.pool())
                .await?;
        Ok(r.map(|r| (r.get::<String, _>(0), parse_status(&r.get::<String, _>(1)))))
    }

    /// 运行当前执行（`status = 'running'`）用的会话 id。
    pub async fn flow_current_session(&self, run_id: &str) -> Result<Option<String>, StoreError> {
        let r = sqlx::query("SELECT session_id FROM flow_execs WHERE run_id = ? AND status = 'running'")
            .bind(run_id)
            .fetch_optional(self.pool())
            .await?;
        Ok(r.and_then(|r| r.get::<Option<String>, _>(0)))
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

    /// `since_ms` 以来开始的 `agent` 执行数（今天的派发次数）。
    pub async fn flow_dispatches_since(&self, since_ms: u64) -> Result<u32, StoreError> {
        let n: i64 = sqlx::query("SELECT COUNT(*) FROM flow_execs WHERE kind = 'agent' AND started_ms >= ?")
            .bind(since_ms as i64)
            .fetch_one(self.pool())
            .await?
            .get(0);
        Ok(n as u32)
    }

    /// 现在在跑的 `agent` 和 `check` 执行数（所有运行合计）：只数 `running` 状态的运行里 `running` 的执行，暂停或在等人的运行占着的会话不算（§ 30.7「容量」）。
    pub async fn flow_active_sessions(&self) -> Result<u32, StoreError> {
        // 条件里重复部分索引 `flow_execs_active` 的谓词：SQLite 只有在查询带着同一个谓词时才用部分索引，
        // 不然会按 `kind` 扫过所有做过的 agent 执行
        let n: i64 = sqlx::query(
            "SELECT COUNT(*) FROM flow_execs WHERE status IN ('running','waiting') AND status = 'running' AND kind IN ('agent','check') \
             AND run_id IN (SELECT id FROM flow_runs WHERE status = 'running')",
        )
            .fetch_one(self.pool())
            .await?
            .get(0);
        Ok(n as u32)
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
) -> Result<bool, StoreError> {
    if !advance_on(conn, run).await? {
        return Ok(false);
    }
    sqlx::query(
        "INSERT INTO flow_execs (run_id, seq, node, kind, at, status, branch, started_ms, finished_ms) \
         VALUES (?,?,?,'choice',?,'ok',?,?,?)",
    )
    .bind(&run.id)
    .bind((run.last_seq + 1) as i64)
    .bind(node)
    .bind(json_of(&at)?)
    .bind(branch)
    .bind(now as i64)
    .bind(now as i64)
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
         branch, draft, report, report_truncated, error, decided_by, started_ms, finished_ms) \
         VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)",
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
         status, pause, limits, dispatches, overrides, worktree_id, last_seq, started_by, started_ms, finished_ms) \
         VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?,?,'{}',NULL,?,?,?,?)",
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

#[cfg(test)]
mod tests {
    use super::*;
    use sqlx::Connection;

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
        let row = sqlx::query("SELECT * FROM flow_execs WHERE seq=1").fetch_one(&mut db).await.unwrap();
        let exec = row_to_exec(&row).unwrap();
        assert_eq!(exec.output_sha.as_deref(), Some("out"));
        assert_eq!(exec.branch, None);
    }
}
