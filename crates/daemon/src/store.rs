//! 存储：SQLite（WAL）。表见 `migrations/` 和 docs/spec/daemon.md § 11。
//!
//! 只用运行时查询（不用 `query!` 宏），编译不依赖数据库。所有时间是 Unix 毫秒。

mod flow_turns;
mod judge;
mod twin;
pub use flow_turns::{TurnError, TurnRow};
pub(crate) use twin::sum_usage;
pub(crate) use twin::DONE_HAND_BACK_PREFIX;
pub(crate) mod twin_link;
pub use judge::{ExtractAttempts, ExtractRunFinish, JudgeCallFinish, JudgeCallStart};
pub use twin_link::{LinkRow, RemoteRow};

use std::path::{Path, PathBuf};
use std::time::Duration;

use anycon_agent_api::ResumeHandle;
use anycon_protocol::{
    AgentInfo, AuditEntry, DeviceKind, Event, SearchHit, SessionEvent, SessionForkSource, SessionSettings,
    SessionStatus, UsageTotals, WorktreeState,
};
use futures::TryStreamExt;
use serde_json::Value;
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous};
use sqlx::{Row, SqlitePool};

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("database: {0}")]
    Db(#[from] sqlx::Error),
    #[error("migration: {0}")]
    Migrate(#[from] sqlx::migrate::MigrateError),
    /// 库里记着本版本不认识的迁移：数据是更新版本的 anycon 写的（降级）。
    #[error(
        "the data in {path} was written by a newer version of anycon (database migration {version} is unknown to \
         this version); use the newer version, or restore the backup taken before the upgrade"
    )]
    NewerData { path: String, version: i64 },
    #[error("json: {0}")]
    Json(#[from] serde_json::Error),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("could not make a database snapshot before migration")]
    UpdateSnapshot,
}

pub type Result<T> = std::result::Result<T, StoreError>;

#[derive(Clone)]
pub struct Store {
    pool: SqlitePool,
    path: PathBuf,
    /// 清单的写入（读-改-写、上限检查）串行化：同一个库里一次只有一个 `todo.*` 写操作（`todos.rs`）。
    todo_lock: std::sync::Arc<tokio::sync::Mutex<()>>,
    /// 规则的写入（读-改-写、字数和条数检查）串行化（`rules.rs`）。只有规则的写操作取它，不和别的锁嵌套。
    rule_lock: std::sync::Arc<tokio::sync::Mutex<()>>,
    /// 流程定义的写入（上限检查、`if_updated_ms`、整份替换是读了再写，`flows/rpc.rs`）串行化。不和别的锁嵌套。
    flow_lock: std::sync::Arc<tokio::sync::Mutex<()>>,
    /// 周期项跨次状态的写入（条数上限和淘汰是读了再写，`todo_state.rs`）串行化。不和清单的锁嵌套。
    state_lock: std::sync::Arc<tokio::sync::Mutex<()>>,
}

/// `sessions` 表的一行。
#[derive(Debug, Clone)]
pub struct SessionRow {
    pub id: String,
    pub project: Option<String>,
    /// 创建时项目指向哪里（`linked:<canonical 目录>` / `folder:<名字>`），旧会话为空（第一次拉起时补上）。
    pub project_loc: Option<String>,
    pub agent: String,
    pub title: String,
    pub title_locked: bool,
    pub status: SessionStatus,
    pub archived: bool,
    /// 用户标了「待处理」。
    pub follow_up: bool,
    /// 已读水位：用户已经看到的最大事件 seq（只增不减）。
    pub read_seq: u64,
    pub settings: SessionSettings,
    pub agent_session_id: Option<String>,
    pub launch_args: Value,
    pub created_ms: u64,
    pub updated_ms: u64,
    pub last_seq: u64,
    pub next_turn_id: u64,
    pub usage: UsageTotals,
    pub preview: Option<String>,
    /// 会话在 anycon 建的 worktree 里工作时，`worktrees` 表里那一行的 id（ADR-34）。
    pub worktree_id: Option<String>,
    /// 会话从哪一项派出（`todo.dispatch`，docs/spec/daemon.md § 22.3）。只在创建时写，之后不变；这一项被删除后原样留着。
    pub todo_id: Option<String>,
    pub forked_from: Option<SessionForkSource>,
    pub imported_from: Option<anycon_protocol::SessionImportSource>,
    /// 创建这个会话的会话。只在创建时写，之后不变；那个会话被删除后原样留着。
    pub origin_session: Option<String>,
    pub pending_fork: Option<ResumeHandle>,
    pub pending_rewind: Option<ResumeHandle>,
    pub fork_source_reused: bool,
    /// 会话属于哪次流程运行的哪一步（docs/spec/daemon.md § 30）。只在创建时写，之后不变；导出不带，导入留空。
    pub flow_run: Option<anycon_protocol::SessionFlowRun>,
}

impl SessionRow {
    pub fn resume_handle(&self) -> Option<ResumeHandle> {
        self.agent_session_id
            .as_ref()
            .map(|id| ResumeHandle { agent_session_id: id.clone(), launch_args: self.launch_args.clone() })
    }
}

#[derive(Debug, Clone)]
pub struct PeerRow {
    pub device_id: String,
    pub pubkey: [u8; 32],
    pub name: String,
    pub kind: DeviceKind,
    pub paired_at_ms: u64,
    pub last_seen_ms: Option<u64>,
}

/// `preview_tickets` 表的一行（预览票据，ADR-39）。`psk` 是票据密钥，不要写日志。
#[derive(Clone, PartialEq, Eq)]
pub struct PreviewTicketRow {
    /// 32 位小写 hex（16 字节）。
    pub ticket_id: String,
    pub label: String,
    /// 端口票据的端口；目录票据（`dir` 不为空）记 0。
    pub port: u16,
    /// 目录票据的目录（ADR-62）：项目名或 `.scratch`。端口票据为空。
    pub dir: Option<String>,
    /// 64 位小写 hex（32 字节）。
    pub psk: String,
    /// 签发它的设备。
    pub device_id: String,
    pub session_id: Option<String>,
    pub created_at_ms: u64,
    pub expires_at_ms: u64,
}

impl std::fmt::Debug for PreviewTicketRow {
    /// 不打印票据 id 和密钥，免得一不小心进了日志。
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PreviewTicketRow")
            .field("label", &self.label)
            .field("port", &self.port)
            .field("dir", &self.dir)
            .field("device_id", &self.device_id)
            .field("expires_at_ms", &self.expires_at_ms)
            .finish_non_exhaustive()
    }
}

/// `enroll_password` 表的那一行（节点口令，ADR-36）。口令本身不存，只有盐和 Argon2id 的输出。
#[derive(Clone, PartialEq, Eq)]
pub struct EnrollPasswordRow {
    pub salt: [u8; 16],
    pub prs: [u8; 32],
    pub set_at_ms: u64,
    /// 设置者：设备 id，本机 CLI 是 `"local"`。
    pub set_by: String,
    /// 连续失败次数（悲观计数，含正在进行的那次）。
    pub failures: u32,
    /// 退避结束的时间（毫秒）；0 = 不在退避中。
    pub next_allowed_at_ms: u64,
    pub locked: bool,
    /// 口令是在本机设的（`anycon passwd`），可以当主人确认；远程设的、迁移前就有的都是 false。
    pub trusted: bool,
    /// 主人确认连续输错的次数（悲观计数，含正在进行的那次）。和 `failures` 分开：接入那边的计数可以被远程清零，这个不行。
    pub owner_failures: u32,
    /// 主人确认的退避结束时间（毫秒）；0 = 不在退避中。
    pub owner_next_allowed_at_ms: u64,
}

impl Drop for EnrollPasswordRow {
    /// 派生值用完就清零。
    fn drop(&mut self) {
        use zeroize::Zeroize;
        self.prs.zeroize();
    }
}

impl std::fmt::Debug for EnrollPasswordRow {
    /// 不打印盐和派生值，免得一不小心进了日志。
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EnrollPasswordRow")
            .field("set_at_ms", &self.set_at_ms)
            .field("set_by", &self.set_by)
            .field("failures", &self.failures)
            .field("next_allowed_at_ms", &self.next_allowed_at_ms)
            .field("locked", &self.locked)
            .field("trusted", &self.trusted)
            .field("owner_failures", &self.owner_failures)
            .field("owner_next_allowed_at_ms", &self.owner_next_allowed_at_ms)
            .finish_non_exhaustive()
    }
}

/// `blobs` 表的一行（附件，ADR-35）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlobRow {
    /// 32 位小写 hex。
    pub id: String,
    /// 第一次被消息引用时绑定的会话；为空 = 上传完成但还没被引用。
    pub session_id: Option<String>,
    /// 展示用文件名（不进路径）。
    pub name: String,
    pub mime: String,
    pub size: u64,
    pub sha256: String,
    pub width: Option<u32>,
    pub height: Option<u32>,
    /// 正式文件名（`<id>.<ext>`），相对 `<数据目录>/blobs/`。
    pub path: String,
    pub created_ms: u64,
}

/// `linked_projects` 表的一行（关联的本机已有目录，ADR-33）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkedRow {
    pub name: String,
    /// canonicalize 之后的绝对路径。
    pub path: String,
    pub created_ms: u64,
}

/// `worktrees` 表的一行（anycon 建的 git worktree，ADR-34）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorktreeRow {
    pub id: String,
    /// 创建时项目指向哪里（写法同 `SessionRow.project_loc`）。
    pub project_loc: Option<String>,
    /// 项目名（展示用）。
    pub project: String,
    /// 相对项目目录的路径（`.anycon/worktrees/<name>`）。
    pub rel_path: String,
    pub branch: String,
    /// 规范化的 base：完整引用名（`refs/heads/main`、`refs/remotes/origin/main`、`refs/tags/v1.0`）或完整提交 SHA。
    pub base: String,
    /// 展示名（短引用名，或提交的前 12 位）：对外的 `SessionWorktree.base` / `WorktreeInfo.base`、合并提交信息都用它。
    pub base_display: String,
    /// 创建时解析的比较基准，也是 base 引用失效时的回退。
    pub base_sha: String,
    /// 分支创建提交。普通 worktree 和旧记录缺省等于 base_sha。
    pub start_sha: Option<String>,
    /// 所属会话；会话删除之后为空。
    pub session_id: Option<String>,
    pub state: WorktreeState,
    /// 创建完成时目录的 `(dev, ino)`；`creating` / `failed` 时为空。复核只看它是否为空（这条记录建成过没有），
    /// 不比较具体值：设备号跨重启不稳定（见 `worktree::verify`）。
    pub identity: Option<(u64, u64)>,
    /// 创建 / 重建完成时 worktree 根下 `.git` 指针文件的内容（项目目录的绝对路径换成了 `{project}`）；为空时不核对。
    pub git_pointer: Option<String>,
    pub created_ms: u64,
    /// 运行内的车道编号；根 worktree 或普通会话没有。只在创建时写。
    pub flow_lane: Option<u32>,
    /// 属于哪次流程运行（`flow_runs.id`）；这种行没有会话归属。只在创建时写，之后不变。
    pub run_id: Option<String>,
}

pub fn worktree_state_str(s: WorktreeState) -> &'static str {
    match s {
        WorktreeState::Creating => "creating",
        WorktreeState::Active => "active",
        WorktreeState::Kept => "kept",
        WorktreeState::Removed => "removed",
        WorktreeState::Missing => "missing",
        WorktreeState::Failed => "failed",
    }
}

pub fn parse_worktree_state(s: &str) -> WorktreeState {
    match s {
        "creating" => WorktreeState::Creating,
        "active" => WorktreeState::Active,
        "kept" => WorktreeState::Kept,
        "removed" => WorktreeState::Removed,
        "failed" => WorktreeState::Failed,
        _ => WorktreeState::Missing,
    }
}

#[derive(Debug, Clone)]
pub struct JobRow {
    pub id: String,
    pub kind: String,
    pub target: Option<String>,
    pub status: String,
    pub error: Option<String>,
    pub started_ms: u64,
    pub ended_ms: Option<u64>,
}

pub fn status_str(s: SessionStatus) -> &'static str {
    match s {
        SessionStatus::Queued => "queued",
        SessionStatus::Starting => "starting",
        SessionStatus::Running => "running",
        SessionStatus::WaitingPermission => "waiting_permission",
        SessionStatus::Idle => "idle",
        SessionStatus::Ended => "ended",
        SessionStatus::Error => "error",
        SessionStatus::Interrupted => "interrupted",
    }
}

pub fn parse_status(s: &str) -> SessionStatus {
    match s {
        "queued" => SessionStatus::Queued,
        "starting" => SessionStatus::Starting,
        "running" => SessionStatus::Running,
        "waiting_permission" => SessionStatus::WaitingPermission,
        "idle" => SessionStatus::Idle,
        "ended" => SessionStatus::Ended,
        "error" => SessionStatus::Error,
        _ => SessionStatus::Interrupted,
    }
}

pub fn kind_name(k: DeviceKind) -> &'static str {
    match k {
        DeviceKind::Daemon => "daemon",
        DeviceKind::Web => "web",
        DeviceKind::Cli => "cli",
        DeviceKind::Sdk => "sdk",
        DeviceKind::Twin => "twin",
        DeviceKind::Mirror => "mirror",
        // 配对时 `Unknown` 已经按 `web` 存（`parse_client_info`），不会走到这里；只让匹配完整
        DeviceKind::Unknown => "web",
    }
}

pub fn parse_kind(s: &str) -> DeviceKind {
    match s {
        "daemon" => DeviceKind::Daemon,
        "web" => DeviceKind::Web,
        "sdk" => DeviceKind::Sdk,
        "twin" => DeviceKind::Twin,
        "mirror" => DeviceKind::Mirror,
        _ => DeviceKind::Cli,
    }
}

/// 事件类型名 + 索引用的 ref_id。
pub fn event_index(ev: &Event) -> (String, Option<String>) {
    let kind = serde_json::to_value(ev)
        .ok()
        .and_then(|v| v.get("type").and_then(|t| t.as_str().map(str::to_string)))
        .unwrap_or_else(|| "unknown".into());
    let ref_id = match ev {
        Event::UserMessage { message_id, .. } => Some(message_id.clone()),
        Event::Permission { request_id, .. } | Event::PermissionResolved { request_id, .. } => Some(request_id.clone()),
        _ => None,
    };
    (kind, ref_id)
}

/// 库里已应用的最新迁移版本；还没有迁移记录（新库）时为 `None`。
async fn applied_version(pool: &SqlitePool) -> Option<i64> {
    sqlx::query_scalar::<_, Option<i64>>("SELECT MAX(version) FROM _sqlx_migrations")
        .fetch_one(pool)
        .await
        .ok()
        .flatten()
}

async fn snapshot_before_migration(pool: &SqlitePool, snapshot: &Path) -> Result<()> {
    #[cfg(all(any(target_os = "macos", target_os = "linux"), any(target_arch = "x86_64", target_arch = "aarch64")))]
    {
        let parent = snapshot.parent().ok_or(StoreError::UpdateSnapshot)?;
        let temp = tempfile::NamedTempFile::new_in(parent).map_err(|_| StoreError::UpdateSnapshot)?;
        let path = temp.path().to_str().ok_or(StoreError::UpdateSnapshot)?;
        sqlx::query("VACUUM INTO ?").bind(path).execute(pool).await.map_err(|_| StoreError::UpdateSnapshot)?;
        crate::update::trial::save_snapshot(temp, snapshot).map_err(|_| StoreError::UpdateSnapshot)
    }
    #[cfg(not(all(
        any(target_os = "macos", target_os = "linux"),
        any(target_arch = "x86_64", target_arch = "aarch64")
    )))]
    {
        let _ = (pool, snapshot);
        Err(StoreError::UpdateSnapshot)
    }
}

impl Store {
    /// 打开（必要时创建）数据库并跑迁移。
    pub async fn open(path: &Path) -> Result<Store> {
        Self::open_for_update(path, None).await
    }

    pub(crate) async fn open_for_update(path: &Path, snapshot: Option<&Path>) -> Result<Store> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let opts = SqliteConnectOptions::new()
            .filename(path)
            .create_if_missing(true)
            .journal_mode(SqliteJournalMode::Wal)
            .synchronous(SqliteSynchronous::Normal)
            .foreign_keys(false)
            .busy_timeout(Duration::from_secs(10));
        let pool = SqlitePoolOptions::new().max_connections(8).connect_with(opts).await?;
        let migrator = sqlx::migrate!("./migrations");
        let before = applied_version(&pool).await;
        if let Some(snapshot) = snapshot.filter(|_| migrator.iter().any(|m| m.version > before.unwrap_or(0))) {
            snapshot_before_migration(&pool, snapshot).await?;
        }
        match migrator.run(&pool).await {
            Ok(()) => {}
            Err(sqlx::migrate::MigrateError::VersionMissing(version)) => {
                return Err(StoreError::NewerData { path: path.display().to_string(), version });
            }
            Err(e) => return Err(e.into()),
        }
        let after = applied_version(&pool).await;
        if after != before {
            tracing::info!(from = before.unwrap_or(0), to = after.unwrap_or(0), "database migrated");
        }
        Ok(Store {
            pool,
            path: path.to_path_buf(),
            todo_lock: Default::default(),
            rule_lock: Default::default(),
            flow_lock: Default::default(),
            state_lock: Default::default(),
        })
    }

    pub fn pool(&self) -> &SqlitePool {
        &self.pool
    }

    #[cfg(all(any(target_os = "macos", target_os = "linux"), any(target_arch = "x86_64", target_arch = "aarch64")))]
    pub(crate) async fn update_jobs_idle(&self) -> Result<bool> {
        Ok(!sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT 1 FROM jobs WHERE status = 'running')")
            .fetch_one(&self.pool)
            .await?)
    }

    /// 清单写入的锁（见 `todos.rs`）。
    pub fn todo_lock(&self) -> &tokio::sync::Mutex<()> {
        &self.todo_lock
    }

    /// 周期项跨次状态写入的锁（见 `todo_state.rs`）。
    pub fn state_lock(&self) -> &tokio::sync::Mutex<()> {
        &self.state_lock
    }

    /// 规则写入的锁（见 `rules.rs`）。
    pub fn rule_lock(&self) -> &tokio::sync::Mutex<()> {
        &self.rule_lock
    }

    /// 流程定义写入的锁（见 `flows/rpc.rs`）。
    pub fn flow_lock(&self) -> &tokio::sync::Mutex<()> {
        &self.flow_lock
    }

    pub async fn close(&self) {
        let _ = sqlx::query("PRAGMA wal_checkpoint(TRUNCATE)").execute(&self.pool).await;
        self.pool.close().await;
    }

    /// 数据库文件（含 WAL）占用的字节数。
    pub fn db_bytes(&self) -> u64 {
        let mut total = 0;
        for suffix in ["", "-wal", "-shm"] {
            let mut p = self.path.clone().into_os_string();
            p.push(suffix);
            total += std::fs::metadata(PathBuf::from(p)).map(|m| m.len()).unwrap_or(0);
        }
        total
    }

    // ---------------- kv ----------------

    pub async fn kv_get(&self, key: &str) -> Result<Option<String>> {
        Ok(sqlx::query("SELECT v FROM kv WHERE k = ?")
            .bind(key)
            .fetch_optional(&self.pool)
            .await?
            .map(|r| r.get::<String, _>(0)))
    }

    pub async fn kv_set(&self, key: &str, value: &str) -> Result<()> {
        sqlx::query("INSERT INTO kv(k, v) VALUES (?, ?) ON CONFLICT(k) DO UPDATE SET v = excluded.v")
            .bind(key)
            .bind(value)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    // ---------------- sessions ----------------

    pub async fn upsert_session(&self, s: &SessionRow) -> Result<()> {
        Self::bind_session(s)?.execute(&self.pool).await?;
        Ok(())
    }

    /// 给列表里的原生会话标记当前占用者。归档也占用，按 agent 区分 id 命名空间。
    pub(crate) async fn native_session_owners(
        &self,
        agent: &str,
        sessions: &[anycon_protocol::NativeSession],
    ) -> Result<std::collections::HashMap<String, String>> {
        let ids = serde_json::to_string(&sessions.iter().map(|s| &s.agent_session_id).collect::<Vec<_>>())?;
        let rows: Vec<(String, String)> = sqlx::query_as(
            "SELECT agent_session_id, min(id) FROM sessions \
             WHERE agent = ? AND agent_session_id IN (SELECT value FROM json_each(?)) GROUP BY agent_session_id",
        )
        .bind(agent)
        .bind(ids)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows.into_iter().collect())
    }

    /// 接管的查重和写入共享一个写事务；两个客户端不能同时占用同一份原生会话。
    pub(crate) async fn insert_native_session(&self, row: &SessionRow) -> Result<Option<String>> {
        let Some(native_id) = &row.agent_session_id else {
            self.upsert_session(row).await?;
            return Ok(None);
        };
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let owner =
            sqlx::query_scalar("SELECT id FROM sessions WHERE agent = ? AND agent_session_id = ? ORDER BY id LIMIT 1")
                .bind(&row.agent)
                .bind(native_id)
                .fetch_optional(&mut *tx)
                .await?;
        if owner.is_none() {
            Self::bind_session(row)?.execute(&mut *tx).await?;
        }
        tx.commit().await?;
        Ok(owner)
    }

    fn bind_session(s: &SessionRow) -> Result<sqlx::query::Query<'_, sqlx::Sqlite, sqlx::sqlite::SqliteArguments>> {
        Ok(sqlx::query(
            "INSERT INTO sessions (id, project, agent, title, title_locked, status, archived, settings, agent_session_id, launch_args, \
             created_ms, updated_ms, last_seq, next_turn_id, usage, preview, project_loc, worktree_id, follow_up, read_seq, todo_id, forked_from, pending_fork, fork_source_reused, imported_from, origin_session, pending_rewind, flow_run_id, flow_seq, flow_node) VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?) \
             ON CONFLICT(id) DO UPDATE SET project=excluded.project, project_loc=excluded.project_loc, title=excluded.title, title_locked=excluded.title_locked, \
             status=excluded.status, archived=excluded.archived, settings=excluded.settings, agent_session_id=excluded.agent_session_id, \
             launch_args=excluded.launch_args, updated_ms=excluded.updated_ms, last_seq=excluded.last_seq, \
             next_turn_id=excluded.next_turn_id, usage=excluded.usage, preview=excluded.preview, worktree_id=excluded.worktree_id, \
             follow_up=excluded.follow_up, read_seq=excluded.read_seq, pending_fork=excluded.pending_fork, fork_source_reused=excluded.fork_source_reused, pending_rewind=excluded.pending_rewind",
        )
        .bind(&s.id)
        .bind(&s.project)
        .bind(&s.agent)
        .bind(&s.title)
        .bind(s.title_locked)
        .bind(status_str(s.status))
        .bind(s.archived)
        .bind(serde_json::to_string(&s.settings)?)
        .bind(&s.agent_session_id)
        .bind(serde_json::to_string(&s.launch_args)?)
        .bind(s.created_ms as i64)
        .bind(s.updated_ms as i64)
        .bind(s.last_seq as i64)
        .bind(s.next_turn_id as i64)
        .bind(serde_json::to_string(&s.usage)?)
        .bind(&s.preview)
        .bind(&s.project_loc)
        .bind(&s.worktree_id)
        .bind(s.follow_up)
        .bind(s.read_seq as i64)
        .bind(&s.todo_id)
        .bind(s.forked_from.as_ref().map(serde_json::to_string).transpose()?)
        .bind(s.pending_fork.as_ref().map(serde_json::to_string).transpose()?)
        .bind(s.fork_source_reused)
        .bind(s.imported_from.as_ref().map(serde_json::to_string).transpose()?)
        .bind(&s.origin_session)
        .bind(s.pending_rewind.as_ref().map(serde_json::to_string).transpose()?)
        .bind(s.flow_run.as_ref().map(|f| f.run_id.clone()))
        .bind(s.flow_run.as_ref().map(|f| f.seq as i64))
        .bind(s.flow_run.as_ref().map(|f| f.node.clone())))
    }

    fn row_to_session(r: &sqlx::sqlite::SqliteRow) -> Result<SessionRow> {
        let settings: String = r.try_get("settings")?;
        let launch: Option<String> = r.try_get("launch_args")?;
        let usage: String = r.try_get("usage")?;
        Ok(SessionRow {
            id: r.try_get("id")?,
            project: r.try_get("project")?,
            project_loc: r.try_get("project_loc")?,
            agent: r.try_get("agent")?,
            title: r.try_get("title")?,
            title_locked: r.try_get("title_locked")?,
            status: parse_status(&r.try_get::<String, _>("status")?),
            archived: r.try_get("archived")?,
            follow_up: r.try_get("follow_up")?,
            read_seq: r.try_get::<i64, _>("read_seq")? as u64,
            settings: serde_json::from_str(&settings).unwrap_or_default(),
            agent_session_id: r.try_get("agent_session_id")?,
            launch_args: launch.and_then(|l| serde_json::from_str(&l).ok()).unwrap_or(Value::Null),
            created_ms: r.try_get::<i64, _>("created_ms")? as u64,
            updated_ms: r.try_get::<i64, _>("updated_ms")? as u64,
            last_seq: r.try_get::<i64, _>("last_seq")? as u64,
            next_turn_id: r.try_get::<i64, _>("next_turn_id")? as u64,
            usage: serde_json::from_str(&usage).unwrap_or_default(),
            preview: r.try_get("preview")?,
            worktree_id: r.try_get("worktree_id")?,
            todo_id: r.try_get("todo_id")?,
            origin_session: r.try_get("origin_session")?,
            forked_from: r
                .try_get::<Option<String>, _>("forked_from")?
                .as_deref()
                .map(serde_json::from_str)
                .transpose()?,
            imported_from: r
                .try_get::<Option<String>, _>("imported_from")?
                .as_deref()
                .map(serde_json::from_str)
                .transpose()?,
            pending_fork: r
                .try_get::<Option<String>, _>("pending_fork")?
                .as_deref()
                .map(serde_json::from_str)
                .transpose()?,
            pending_rewind: r
                .try_get::<Option<String>, _>("pending_rewind")?
                .as_deref()
                .map(serde_json::from_str)
                .transpose()?,
            fork_source_reused: r.try_get("fork_source_reused")?,
            flow_run: match r.try_get::<Option<String>, _>("flow_run_id")? {
                Some(run_id) => Some(anycon_protocol::SessionFlowRun {
                    run_id,
                    seq: r.try_get::<Option<i64>, _>("flow_seq")?.unwrap_or(0) as u64,
                    node: r.try_get::<Option<String>, _>("flow_node")?.unwrap_or_default(),
                }),
                None => None,
            },
        })
    }

    pub async fn load_sessions(&self) -> Result<Vec<SessionRow>> {
        let rows = sqlx::query("SELECT * FROM sessions ORDER BY created_ms").fetch_all(&self.pool).await?;
        rows.iter().map(Self::row_to_session).collect()
    }

    /// 自动提炼先按会话更新时间缩小范围，再检查最后事件时间。
    pub(crate) async fn sessions_updated_since(&self, since_ms: u64) -> Result<Vec<SessionRow>> {
        let rows = sqlx::query("SELECT * FROM sessions WHERE updated_ms >= ?")
            .bind(since_ms as i64)
            .fetch_all(&self.pool)
            .await?;
        rows.iter().map(Self::row_to_session).collect()
    }

    pub async fn get_session(&self, id: &str) -> Result<Option<SessionRow>> {
        let row = sqlx::query("SELECT * FROM sessions WHERE id = ?").bind(id).fetch_optional(&self.pool).await?;
        row.as_ref().map(Self::row_to_session).transpose()
    }

    /// 删除会话的全部数据：事件、turn、FTS、blob 行。返回 blob 文件路径，由调用方删文件。
    pub async fn delete_session(&self, id: &str) -> Result<Vec<String>> {
        let blob_paths: Vec<String> = sqlx::query("SELECT path FROM blobs WHERE session_id = ?")
            .bind(id)
            .fetch_all(&self.pool)
            .await?
            .into_iter()
            .map(|r| r.get::<String, _>(0))
            .collect();
        let mut tx = self.pool.begin().await?;
        for sql in [
            "DELETE FROM events WHERE session_id = ?",
            "DELETE FROM turns WHERE session_id = ?",
            "DELETE FROM messages_fts WHERE session_id = ?",
            "DELETE FROM blobs WHERE session_id = ?",
            "DELETE FROM session_rewind_points WHERE session_id = ?",
            "DELETE FROM session_fork_points WHERE session_id = ?",
            "DELETE FROM sessions WHERE id = ?",
        ] {
            sqlx::query(sql).bind(id).execute(&mut *tx).await?;
        }
        tx.commit().await?;
        Ok(blob_paths)
    }

    /// 早于 `before_ms` 且不在跑的会话 id（`history_retention`）。
    pub async fn sessions_older_than(&self, before_ms: u64) -> Result<Vec<String>> {
        let rows = sqlx::query(
            "SELECT id FROM sessions WHERE updated_ms < ? AND status IN ('idle','ended','error','interrupted')",
        )
        .bind(before_ms as i64)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows.into_iter().map(|r| r.get::<String, _>(0)).collect())
    }

    // ---------------- events ----------------

    /// 导入（[`ImportTx`]）和正常写入共用的几条 SQL：行的写法只有一份（事件的批量插入列顺序和 `EVENT_INSERT` 一致）。
    const EVENT_INSERT: &'static str =
        "INSERT INTO events (session_id, seq, ts_ms, turn_id, kind, ref_id, event) VALUES (?,?,?,?,?,?,?)";
    const FTS_INSERT: &'static str = "INSERT INTO messages_fts (text, session_id, seq, role, ts_ms) VALUES (?,?,?,?,?)";
    const TURN_START: &'static str =
        "INSERT OR REPLACE INTO turns (session_id, turn_id, message_id, started_ms) VALUES (?,?,?,?)";
    const TURN_END: &'static str =
        "UPDATE turns SET ended_ms = ?, reason = ?, usage = ? WHERE session_id = ? AND turn_id = ?";

    pub async fn append_event(&self, ev: &SessionEvent) -> Result<()> {
        Self::insert_event(&self.pool, ev).await
    }

    async fn insert_event<'e>(db: impl sqlx::SqliteExecutor<'e>, ev: &SessionEvent) -> Result<()> {
        let (kind, ref_id) = event_index(&ev.event);
        sqlx::query(Self::EVENT_INSERT)
            .bind(&ev.session_id)
            .bind(ev.seq as i64)
            .bind(ev.ts_ms as i64)
            .bind(ev.turn_id.map(|t| t as i64))
            .bind(kind)
            .bind(ref_id)
            .bind(serde_json::to_string(&ev.event)?)
            .execute(db)
            .await?;
        Ok(())
    }

    pub async fn accept_user_message(&self, ev: &SessionEvent, message_id: &str) -> Result<()> {
        let mut tx = self.pool.begin().await?;
        Self::insert_event(&mut *tx, ev).await?;
        sqlx::query("INSERT INTO pending_message_deliveries (session_id,message_id,seq) VALUES (?,?,?)")
            .bind(&ev.session_id)
            .bind(message_id)
            .bind(ev.seq as i64)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn pending_message_deliveries(&self, session_id: &str) -> Result<Vec<String>> {
        Ok(sqlx::query_scalar("SELECT message_id FROM pending_message_deliveries WHERE session_id=? ORDER BY seq")
            .bind(session_id)
            .fetch_all(&self.pool)
            .await?)
    }

    pub async fn message_delivery_pending(&self, session_id: &str, message_id: &str) -> Result<bool> {
        Ok(sqlx::query_scalar::<_, i64>("SELECT 1 FROM pending_message_deliveries WHERE session_id=? AND message_id=?")
            .bind(session_id)
            .bind(message_id)
            .fetch_optional(&self.pool)
            .await?
            .is_some())
    }

    pub async fn confirm_message_deliveries(&self, session_id: &str, message_ids: &[String]) -> Result<()> {
        sqlx::query("DELETE FROM pending_message_deliveries WHERE session_id=? AND message_id IN (SELECT value FROM json_each(?))")
            .bind(session_id)
            .bind(serde_json::to_string(message_ids)?)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// 只有仍待确认的消息可以打标。删除待确认项和写事件一起提交，迟到的回调和重启都不会重复标记。
    pub async fn record_uncertain_delivery(&self, ev: &SessionEvent, message_id: &str) -> Result<bool> {
        let mut tx = self.pool.begin().await?;
        let removed = sqlx::query("DELETE FROM pending_message_deliveries WHERE session_id=? AND message_id=?")
            .bind(&ev.session_id)
            .bind(message_id)
            .execute(&mut *tx)
            .await?;
        let pending = removed.rows_affected() != 0;
        if pending {
            Self::insert_event(&mut *tx, ev).await?;
        }
        tx.commit().await?;
        Ok(pending)
    }

    pub async fn commit_rewind(&self, row: &SessionRow, ev: &SessionEvent) -> Result<()> {
        let mut tx = self.pool.begin().await?;
        Self::bind_session(row)?.execute(&mut *tx).await?;
        let (kind, ref_id) = event_index(&ev.event);
        sqlx::query(Self::EVENT_INSERT)
            .bind(&ev.session_id)
            .bind(ev.seq as i64)
            .bind(ev.ts_ms as i64)
            .bind(None::<i64>)
            .bind(kind)
            .bind(ref_id)
            .bind(serde_json::to_string(&ev.event)?)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn set_rewind_point(
        &self,
        session: &str,
        message: &str,
        agent_session: &str,
        position: &Value,
    ) -> Result<()> {
        sqlx::query(
            "INSERT OR IGNORE INTO session_rewind_points(session_id,message_id,agent_session_id,position)
             SELECT ?,?,?,? WHERE EXISTS (SELECT 1 FROM turns WHERE session_id=? AND message_id=?)",
        )
        .bind(session)
        .bind(message)
        .bind(agent_session)
        .bind(serde_json::to_string(position)?)
        .bind(session)
        .bind(message)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// 记下一轮结束时的分叉点：`seq` 是这一轮 `turn_done` 的 seq，`resume` 是这一轮结束时的续接句柄（§ 7.8）。
    pub async fn set_fork_point(&self, session: &str, turn: u64, seq: u64, resume: &ResumeHandle) -> Result<()> {
        sqlx::query(
            "INSERT OR REPLACE INTO session_fork_points(session_id,turn_id,seq,agent_session_id,launch_args)
             VALUES (?,?,?,?,?)",
        )
        .bind(session)
        .bind(turn as i64)
        .bind(seq as i64)
        .bind(&resume.agent_session_id)
        .bind(serde_json::to_string(&resume.launch_args)?)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// 这一轮的分叉点：`(turn_done 的 seq, 续接句柄)`。
    pub async fn fork_point(&self, session: &str, turn: u64) -> Result<Option<(u64, ResumeHandle)>> {
        let raw: Option<(i64, String, String)> = sqlx::query_as(
            "SELECT seq, agent_session_id, launch_args FROM session_fork_points WHERE session_id=? AND turn_id=?",
        )
        .bind(session)
        .bind(turn as i64)
        .fetch_optional(&self.pool)
        .await?;
        raw.map(|(seq, agent_session_id, launch_args)| {
            Ok((seq as u64, ResumeHandle { agent_session_id, launch_args: serde_json::from_str(&launch_args)? }))
        })
        .transpose()
    }

    pub async fn rewind_point(&self, session: &str, message: &str) -> Result<Option<(String, Value)>> {
        let raw: Option<(String, String)> = sqlx::query_as(
            "SELECT agent_session_id, position FROM session_rewind_points WHERE session_id=? AND message_id=?",
        )
        .bind(session)
        .bind(message)
        .fetch_optional(&self.pool)
        .await?;
        raw.map(|(id, position)| Ok((id, serde_json::from_str(&position)?))).transpose()
    }

    /// 会话里最近一条某种 `agent_input` 的原文；只看最近一次回退之后记下的（回退之前的可能已经不在用户看到的历史里）。
    /// 镜像会话每次拉起 agent 都会重报说明，daemon 据此只在文字变了的时候再记一条。
    pub async fn last_agent_input(&self, session: &str, kind: &str) -> Result<Option<String>> {
        Ok(sqlx::query_scalar::<_, String>(
            "SELECT json_extract(event,'$.text') FROM events
             WHERE session_id=?1 AND kind='agent_input' AND json_extract(event,'$.kind')=?2
               AND seq > COALESCE((SELECT MAX(seq) FROM events WHERE session_id=?1 AND kind='rewind'), 0)
             ORDER BY seq DESC LIMIT 1",
        )
        .bind(session)
        .bind(kind)
        .fetch_optional(&self.pool)
        .await?)
    }

    pub async fn rewind_turn_seq(&self, session: &str, message: &str) -> Result<Option<u64>> {
        Ok(sqlx::query_scalar::<_, i64>(
            "SELECT seq FROM events WHERE session_id=? AND kind='turn_start'
             AND json_extract(event,'$.message_id')=? ORDER BY seq LIMIT 1",
        )
        .bind(session)
        .bind(message)
        .fetch_optional(&self.pool)
        .await?
        .map(|seq| seq as u64))
    }

    pub async fn rewind_message_count(&self, session: &str, to_seq: u64) -> Result<u64> {
        let count: i64 =
            sqlx::query_scalar("SELECT count(*) FROM events WHERE session_id=? AND seq>=? AND kind='user_message'")
                .bind(session)
                .bind(to_seq as i64)
                .fetch_one(&self.pool)
                .await?;
        Ok(count as u64)
    }

    pub async fn is_rewound(&self, session: &str, seq: u64, is_user_message: bool) -> Result<bool> {
        Ok(sqlx::query_scalar::<_, i64>(
            "SELECT 1 FROM events WHERE session_id=?1 AND seq>?2 AND kind='rewind'
             AND json_extract(event,'$.scope') IN ('conversation','both')
             AND CASE WHEN ?3 THEN json_extract(event,'$.to_seq')
             ELSE coalesce(json_extract(event,'$.turn_seq'), json_extract(event,'$.to_seq')) END <= ?2 LIMIT 1",
        )
        .bind(session)
        .bind(seq as i64)
        .bind(is_user_message)
        .fetch_optional(&self.pool)
        .await?
        .is_some())
    }

    pub async fn latest_rewind_message(&self, session: &str) -> Result<Option<String>> {
        Ok(sqlx::query_scalar(
            "SELECT json_extract(event,'$.message_id') FROM events WHERE session_id=? AND kind='rewind'
             AND json_extract(event,'$.scope') IN ('conversation','both') ORDER BY seq DESC LIMIT 1",
        )
        .bind(session)
        .fetch_optional(&self.pool)
        .await?)
    }

    fn row_to_event(r: &sqlx::sqlite::SqliteRow) -> Result<SessionEvent> {
        let ev: String = r.try_get("event")?;
        Ok(SessionEvent {
            session_id: r.try_get("session_id")?,
            seq: r.try_get::<i64, _>("seq")? as u64,
            ts_ms: r.try_get::<i64, _>("ts_ms")? as u64,
            turn_id: r.try_get::<Option<i64>, _>("turn_id")?.map(|t| t as u64),
            event: serde_json::from_str(&ev)?,
        })
    }

    /// seq > after_seq 的事件，升序，最多 `limit` 条。
    pub async fn events_after(&self, session_id: &str, after_seq: u64, limit: u32) -> Result<Vec<SessionEvent>> {
        let rows = sqlx::query("SELECT * FROM events WHERE session_id = ? AND seq > ? ORDER BY seq ASC LIMIT ?")
            .bind(session_id)
            .bind(after_seq as i64)
            .bind(limit as i64)
            .fetch_all(&self.pool)
            .await?;
        rows.iter().map(Self::row_to_event).collect()
    }

    /// seq < before_seq 的最近 `limit` 条，按升序返回。
    pub async fn events_before(&self, session_id: &str, before_seq: u64, limit: u32) -> Result<Vec<SessionEvent>> {
        let rows = sqlx::query("SELECT * FROM events WHERE session_id = ? AND seq < ? ORDER BY seq DESC LIMIT ?")
            .bind(session_id)
            .bind(before_seq as i64)
            .bind(limit as i64)
            .fetch_all(&self.pool)
            .await?;
        let mut evs = rows.iter().map(Self::row_to_event).collect::<Result<Vec<_>>>()?;
        evs.reverse();
        Ok(evs)
    }

    /// 会话里 id 为 `tool_id` 的工具调用和它的结果（`tool_call` / `tool_result` 事件，各取 seq 最大的一条）。
    /// `events` 没有按工具调用 id 的索引：按主键前缀只扫这一个会话的事件。
    pub async fn tool_call_events(&self, session_id: &str, tool_id: &str) -> Result<(Option<Event>, Option<Event>)> {
        const SQL: &str =
            "SELECT event FROM events WHERE session_id = ? AND kind = ? AND json_extract(event, '$.id') = ? \
                           ORDER BY seq DESC LIMIT 1";
        let mut out = [None, None];
        for (slot, kind) in out.iter_mut().zip(["tool_call", "tool_result"]) {
            let row: Option<String> =
                sqlx::query_scalar(SQL).bind(session_id).bind(kind).bind(tool_id).fetch_optional(&self.pool).await?;
            *slot = row.map(|ev| serde_json::from_str::<Event>(&ev)).transpose()?;
        }
        let [call, result] = out;
        Ok((call, result))
    }

    /// 历史的一页：只解码直到字节边界的候选，不为之后的每一页重复读取整段大事件；最近一页按升序返回。
    pub async fn history_page(
        &self,
        session_id: &str,
        after_seq: u64,
        before_seq: Option<u64>,
        limit: u32,
    ) -> Result<(Vec<SessionEvent>, bool)> {
        let sql = if before_seq.is_some() {
            "SELECT * FROM events WHERE session_id = ? AND seq < ? ORDER BY seq DESC LIMIT ?"
        } else {
            "SELECT * FROM events WHERE session_id = ? AND seq > ? ORDER BY seq ASC LIMIT ?"
        };
        let mut rows = sqlx::query(sql)
            .bind(session_id)
            .bind(before_seq.unwrap_or(after_seq) as i64)
            .bind(i64::from(limit) + 1)
            .fetch(&self.pool);
        let mut events = Vec::new();
        let mut bytes = 0;
        let mut has_more = false;
        while let Some(row) = rows.try_next().await? {
            if events.len() == limit as usize {
                has_more = true;
                break;
            }
            let mut event = Self::row_to_event(&row)?;
            crate::limits::limit_event(&mut event.event);
            bytes += crate::limits::event_bytes(&event);
            events.push(event);
            if events.len() > 1 && bytes > crate::limits::HISTORY_PAGE_MAX {
                has_more = true;
                break;
            }
        }
        if before_seq.is_some() {
            events.reverse();
        }
        let (events, cut) = crate::limits::cap_page(events, crate::limits::HISTORY_PAGE_MAX, before_seq.is_some());
        Ok((events, has_more || cut))
    }

    pub async fn max_seq(&self, session_id: &str) -> Result<u64> {
        let r = sqlx::query("SELECT COALESCE(MAX(seq), 0) FROM events WHERE session_id = ?")
            .bind(session_id)
            .fetch_one(&self.pool)
            .await?;
        Ok(r.get::<i64, _>(0) as u64)
    }

    pub async fn min_seq(&self, session_id: &str) -> Result<u64> {
        let r = sqlx::query("SELECT COALESCE(MIN(seq), 0) FROM events WHERE session_id = ?")
            .bind(session_id)
            .fetch_one(&self.pool)
            .await?;
        Ok(r.get::<i64, _>(0) as u64)
    }

    /// 幂等：这条 message_id 对应的 UserMessage 事件 seq。
    pub async fn find_user_message(&self, session_id: &str, message_id: &str) -> Result<Option<u64>> {
        let r = sqlx::query("SELECT seq FROM events WHERE session_id = ? AND kind = 'user_message' AND ref_id = ?")
            .bind(session_id)
            .bind(message_id)
            .fetch_optional(&self.pool)
            .await?;
        Ok(r.map(|r| r.get::<i64, _>(0) as u64))
    }

    /// 这个 `message_id` 对应的用户消息的原文和附件的 `blob_id`（按顺序）——幂等重发时核对内容和附件是否一致（ADR-35）。
    pub async fn user_message_first(
        &self,
        session_id: &str,
        message_id: &str,
    ) -> Result<Option<(String, Vec<String>)>> {
        let r =
            sqlx::query("SELECT * FROM events WHERE session_id = ? AND kind = 'user_message' AND ref_id = ? LIMIT 1")
                .bind(session_id)
                .bind(message_id)
                .fetch_optional(&self.pool)
                .await?;
        Ok(match r.as_ref().map(Self::row_to_event).transpose()? {
            Some(SessionEvent { event: Event::UserMessage { content, attachments, .. }, .. }) => {
                Some((content, attachments.into_iter().map(|a| a.blob_id).collect()))
            }
            _ => None,
        })
    }

    /// 跨会话按 `message_id` 找第一条用户消息所在的会话（`session.create` 带 prompt 的幂等用）。
    pub async fn find_session_by_message(&self, message_id: &str) -> Result<Option<String>> {
        let r = sqlx::query("SELECT session_id FROM events WHERE ref_id = ? AND kind = 'user_message' LIMIT 1")
            .bind(message_id)
            .fetch_optional(&self.pool)
            .await?;
        Ok(r.map(|r| r.get::<String, _>(0)))
    }

    /// 这个 request_id 是否已有 `permission_resolved` 事件。
    pub async fn permission_resolved(&self, request_id: &str) -> Result<bool> {
        let r = sqlx::query("SELECT 1 FROM events WHERE ref_id = ? AND kind = 'permission_resolved' LIMIT 1")
            .bind(request_id)
            .fetch_optional(&self.pool)
            .await?;
        Ok(r.is_some())
    }

    /// 存在 `permission` 事件、但没有对应 `permission_resolved` 的 request_id（重启恢复用）。
    pub async fn unresolved_permissions(&self, session_id: &str) -> Result<Vec<String>> {
        let rows = sqlx::query(
            "SELECT e.ref_id FROM events e WHERE e.session_id = ? AND e.kind = 'permission' AND NOT EXISTS \
             (SELECT 1 FROM events r WHERE r.session_id = e.session_id AND r.kind = 'permission_resolved' AND r.ref_id = e.ref_id)",
        )
        .bind(session_id)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows.into_iter().filter_map(|r| r.try_get::<Option<String>, _>(0).ok().flatten()).collect())
    }

    // ---------------- turns ----------------

    pub async fn turn_start(&self, session_id: &str, turn_id: u64, message_id: &str, started_ms: u64) -> Result<()> {
        sqlx::query(Self::TURN_START)
            .bind(session_id)
            .bind(turn_id as i64)
            .bind(message_id)
            .bind(started_ms as i64)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn turn_end(
        &self,
        session_id: &str,
        turn_id: u64,
        ended_ms: u64,
        reason: &str,
        usage: Option<&Value>,
    ) -> Result<()> {
        sqlx::query(Self::TURN_END)
            .bind(ended_ms as i64)
            .bind(reason)
            .bind(usage.map(|u| u.to_string()))
            .bind(session_id)
            .bind(turn_id as i64)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// 未结束的 turn 全部标 error（重启恢复）。
    pub async fn turns_close_open(&self, ended_ms: u64) -> Result<()> {
        sqlx::query("UPDATE turns SET ended_ms = ?, reason = 'error' WHERE ended_ms IS NULL")
            .bind(ended_ms as i64)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// 某条消息所在的 turn：优先 `turns.message_id`，否则取 seq 在它之后的第一个 `turn_start`。
    pub async fn turn_of_message(&self, session_id: &str, message_id: &str) -> Result<Option<u64>> {
        if let Some(r) = sqlx::query("SELECT turn_id FROM turns WHERE session_id = ? AND message_id = ?")
            .bind(session_id)
            .bind(message_id)
            .fetch_optional(&self.pool)
            .await?
        {
            return Ok(Some(r.get::<i64, _>(0) as u64));
        }
        let Some(seq) = self.find_user_message(session_id, message_id).await? else { return Ok(None) };
        let r = sqlx::query(
            "SELECT turn_id FROM events WHERE session_id = ? AND kind = 'turn_start' AND seq > ? ORDER BY seq ASC LIMIT 1",
        )
        .bind(session_id)
        .bind(seq as i64)
        .fetch_optional(&self.pool)
        .await?;
        Ok(r.and_then(|r| r.try_get::<Option<i64>, _>(0).ok().flatten()).map(|t| t as u64))
    }

    // ---------------- FTS ----------------

    pub async fn index_text(&self, session_id: &str, seq: u64, role: &str, ts_ms: u64, text: &str) -> Result<()> {
        // \x01 / \x02 是 `snippet()` 的高亮标记（见 `marked_snippet`）：正文里自带的这两个字符不能留下，
        // 否则会话内容就能在片段里伪造出 `<mark>`
        let text = text.replace(['\u{1}', '\u{2}'], "");
        let text = text.as_str();
        if text.trim().is_empty() {
            return Ok(());
        }
        sqlx::query(Self::FTS_INSERT)
            .bind(text)
            .bind(session_id)
            .bind(seq as i64)
            .bind(role)
            .bind(ts_ms as i64)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// FTS5 搜索。先用 `MATCH`（词前缀），没有命中再退回 `LIKE`（CJK 等没有空格分词的文本）。
    pub async fn search(&self, query: &str, project: Option<&str>, limit: u32) -> Result<Vec<SearchHit>> {
        let projects: Option<Vec<String>> = project.map(|p| vec![p.to_string()]);
        self.search_in(query, projects.as_deref(), limit).await
    }

    /// 全文搜索，可以限制在若干个项目名里（同一个项目在库里可能有几种写法：NFC / NFD、大小写，调用方把它们都给出来）。
    pub async fn search_in(&self, query: &str, projects: Option<&[String]>, limit: u32) -> Result<Vec<SearchHit>> {
        // 空列表 = 没有这样的项目 = 没有命中
        if projects.is_some_and(|p| p.is_empty()) {
            return Ok(vec![]);
        }
        let in_clause = |n: usize| format!(" AND s.project IN ({})", vec!["?"; n].join(","));
        let terms: Vec<String> = query.split_whitespace().map(|t| format!("\"{}\"*", t.replace('"', "\"\""))).collect();
        if terms.is_empty() {
            return Ok(vec![]);
        }
        let fts_query = terms.join(" ");
        let mut sql = String::from(
            "SELECT messages_fts.session_id AS sid, messages_fts.seq AS seq, messages_fts.ts_ms AS ts, s.title AS title, \
             snippet(messages_fts, 0, char(1), char(2), '…', 14) AS snip \
             FROM messages_fts JOIN sessions s ON s.id = messages_fts.session_id WHERE messages_fts MATCH ?",
        );
        if let Some(p) = projects {
            sql.push_str(&in_clause(p.len()));
        }
        sql.push_str(" ORDER BY rank LIMIT ?");
        let mut q = sqlx::query(sqlx::AssertSqlSafe(sql)).bind(fts_query);
        for p in projects.unwrap_or_default() {
            q = q.bind(p.clone());
        }
        let rows = q.bind(limit as i64).fetch_all(&self.pool).await;
        let mut hits: Vec<SearchHit> = match rows {
            Ok(rows) => rows.iter().map(row_to_hit).collect(),
            // 非法 FTS 语法等：当作没有命中，走 LIKE（记一条 warn，别悄悄吞）
            Err(e) => {
                tracing::warn!(error = %e, "full-text search failed; falling back to LIKE");
                vec![]
            }
        };
        if hits.is_empty() {
            let like = format!("%{}%", query.trim().replace('%', "\\%").replace('_', "\\_"));
            let mut sql = String::from(
                "SELECT messages_fts.session_id AS sid, messages_fts.seq AS seq, messages_fts.ts_ms AS ts, s.title AS title, \
                 messages_fts.text AS snip FROM messages_fts JOIN sessions s ON s.id = messages_fts.session_id \
                 WHERE messages_fts.text LIKE ? ESCAPE '\\'",
            );
            if let Some(p) = projects {
                sql.push_str(&in_clause(p.len()));
            }
            sql.push_str(" LIMIT ?");
            let mut q = sqlx::query(sqlx::AssertSqlSafe(sql)).bind(like);
            for p in projects.unwrap_or_default() {
                q = q.bind(p.clone());
            }
            let rows = q.bind(limit as i64).fetch_all(&self.pool).await?;
            let needle = query.trim().to_lowercase();
            hits = rows
                .iter()
                .map(|r| {
                    let text: String = r.get("snip");
                    let mut h = row_to_hit(r);
                    h.snippet = like_snippet(&text, &needle);
                    h
                })
                .collect();
        }
        Ok(hits)
    }

    /// 会话表里出现过的全部项目名（去重）。
    pub async fn distinct_projects(&self) -> Result<Vec<String>> {
        let rows = sqlx::query("SELECT DISTINCT project FROM sessions WHERE project IS NOT NULL")
            .fetch_all(&self.pool)
            .await?;
        Ok(rows.into_iter().map(|r| r.get::<String, _>(0)).collect())
    }

    // ---------------- peers ----------------

    pub async fn list_peers(&self) -> Result<Vec<PeerRow>> {
        let rows = sqlx::query("SELECT * FROM peers ORDER BY paired_at_ms").fetch_all(&self.pool).await?;
        let mut out = Vec::new();
        for r in rows {
            let key_hex: String = r.try_get("pubkey")?;
            let Ok(bytes) = hex::decode(&key_hex) else { continue };
            let Ok(pubkey) = <[u8; 32]>::try_from(bytes.as_slice()) else { continue };
            out.push(PeerRow {
                device_id: r.try_get("device_id")?,
                pubkey,
                name: r.try_get("name")?,
                kind: parse_kind(&r.try_get::<String, _>("kind")?),
                paired_at_ms: r.try_get::<i64, _>("paired_at_ms")? as u64,
                last_seen_ms: r.try_get::<Option<i64>, _>("last_seen_ms")?.map(|v| v as u64),
            });
        }
        Ok(out)
    }

    pub async fn upsert_peer(&self, p: &PeerRow) -> Result<()> {
        sqlx::query(
            "INSERT INTO peers (device_id, pubkey, name, kind, paired_at_ms, last_seen_ms) VALUES (?,?,?,?,?,?) \
             ON CONFLICT(device_id) DO UPDATE SET pubkey=excluded.pubkey, name=excluded.name, kind=excluded.kind, \
             paired_at_ms=excluded.paired_at_ms, last_seen_ms=excluded.last_seen_ms",
        )
        .bind(&p.device_id)
        .bind(hex::encode(p.pubkey))
        .bind(&p.name)
        .bind(kind_name(p.kind))
        .bind(p.paired_at_ms as i64)
        .bind(p.last_seen_ms.map(|v| v as i64))
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn delete_peer(&self, device_id: &str) -> Result<()> {
        let mut tx = self.pool.begin().await?;
        let kind: Option<String> = sqlx::query_scalar("DELETE FROM peers WHERE device_id = ? RETURNING kind")
            .bind(device_id)
            .fetch_optional(&mut *tx)
            .await?;
        if kind.as_deref() == Some("mirror") {
            for query in [
                "DELETE FROM mirror_runs WHERE requester = ?",
                "DELETE FROM mirror_scopes WHERE requester = ?",
                "DELETE FROM mirror_turns WHERE requester = ?",
                "DELETE FROM mirror_checks WHERE requester = ?",
                "DELETE FROM mirror_check_days WHERE requester = ?",
            ] {
                sqlx::query(query).bind(device_id).execute(&mut *tx).await?;
            }
        }
        tx.commit().await?;
        Ok(())
    }

    pub async fn touch_peer(&self, device_id: &str, ts_ms: u64) -> Result<()> {
        sqlx::query("UPDATE peers SET last_seen_ms = ? WHERE device_id = ?")
            .bind(ts_ms as i64)
            .bind(device_id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    // ---------------- enroll_password（节点口令，ADR-36）----------------

    pub async fn enroll_password_get(&self) -> Result<Option<EnrollPasswordRow>> {
        let Some(r) = sqlx::query("SELECT * FROM enroll_password WHERE id = 1").fetch_optional(&self.pool).await?
        else {
            return Ok(None);
        };
        // 派生值读出来的 `Vec<u8>` 用完（Drop）清零：它是口令的函数，拿到就能离线比对猜测
        let salt: zeroize::Zeroizing<Vec<u8>> = zeroize::Zeroizing::new(r.try_get("salt")?);
        let prs: zeroize::Zeroizing<Vec<u8>> = zeroize::Zeroizing::new(r.try_get("prs")?);
        let (Ok(salt), Ok(prs)) = (<[u8; 16]>::try_from(salt.as_slice()), <[u8; 32]>::try_from(prs.as_slice())) else {
            // 行损坏（长度不对）：当作没设口令，免得拿一个残缺的值去握手
            tracing::error!("the enroll_password row is malformed; treating the node password as not set");
            return Ok(None);
        };
        Ok(Some(EnrollPasswordRow {
            salt,
            prs,
            set_at_ms: r.try_get::<i64, _>("set_at_ms")? as u64,
            set_by: r.try_get("set_by")?,
            failures: r.try_get::<i64, _>("failures")? as u32,
            next_allowed_at_ms: r.try_get::<i64, _>("next_allowed_at_ms")? as u64,
            locked: r.try_get::<i64, _>("locked")? != 0,
            trusted: r.try_get::<i64, _>("trusted")? != 0,
            owner_failures: r.try_get::<i64, _>("owner_failures")? as u32,
            owner_next_allowed_at_ms: r.try_get::<i64, _>("owner_next_allowed_at_ms")? as u64,
        }))
    }

    /// 设置 / 修改口令（整行替换，失败计数和锁定一并清零）。
    pub async fn enroll_password_set(&self, row: &EnrollPasswordRow) -> Result<()> {
        sqlx::query(
            "INSERT INTO enroll_password (id, salt, prs, set_at_ms, set_by, failures, next_allowed_at_ms, locked, \
             trusted, owner_failures, owner_next_allowed_at_ms) \
             VALUES (1,?,?,?,?,?,?,?,?,?,?) \
             ON CONFLICT(id) DO UPDATE SET salt=excluded.salt, prs=excluded.prs, set_at_ms=excluded.set_at_ms, \
             set_by=excluded.set_by, failures=excluded.failures, next_allowed_at_ms=excluded.next_allowed_at_ms, \
             locked=excluded.locked, trusted=excluded.trusted, owner_failures=excluded.owner_failures, \
             owner_next_allowed_at_ms=excluded.owner_next_allowed_at_ms",
        )
        .bind(row.salt.to_vec())
        .bind(row.prs.to_vec())
        .bind(row.set_at_ms as i64)
        .bind(&row.set_by)
        .bind(row.failures as i64)
        .bind(row.next_allowed_at_ms as i64)
        .bind(row.locked as i64)
        .bind(row.trusted as i64)
        .bind(row.owner_failures as i64)
        .bind(row.owner_next_allowed_at_ms as i64)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// 清除口令（删行，计数一并没了）。返回之前有没有。
    pub async fn enroll_password_clear(&self) -> Result<bool> {
        Ok(sqlx::query("DELETE FROM enroll_password WHERE id = 1").execute(&self.pool).await?.rows_affected() > 0)
    }

    /// 写主人确认的失败计数（连续输错次数、退避结束时间）；不碰接入用的计数。没有口令行时什么都不做，返回 false。
    pub async fn enroll_password_owner_record(
        &self,
        owner_failures: u32,
        owner_next_allowed_at_ms: u64,
    ) -> Result<bool> {
        Ok(sqlx::query("UPDATE enroll_password SET owner_failures = ?, owner_next_allowed_at_ms = ? WHERE id = 1")
            .bind(owner_failures as i64)
            .bind(owner_next_allowed_at_ms as i64)
            .execute(&self.pool)
            .await?
            .rows_affected()
            > 0)
    }

    /// 写失败计数（连续失败次数、退避结束时间、是否锁定）。没有口令行时什么都不做，返回 false。
    pub async fn enroll_password_record(&self, failures: u32, next_allowed_at_ms: u64, locked: bool) -> Result<bool> {
        Ok(sqlx::query("UPDATE enroll_password SET failures = ?, next_allowed_at_ms = ?, locked = ? WHERE id = 1")
            .bind(failures as i64)
            .bind(next_allowed_at_ms as i64)
            .bind(locked as i64)
            .execute(&self.pool)
            .await?
            .rows_affected()
            > 0)
    }

    // ---------------- 预览（ADR-39，docs/spec/daemon.md § 19.2）----------------

    /// 这个端口已有的预览 label。
    pub async fn preview_label_get(&self, port: u16) -> Result<Option<String>> {
        let r = sqlx::query("SELECT label FROM preview_labels WHERE port = ?")
            .bind(port as i64)
            .fetch_optional(&self.pool)
            .await?;
        r.map(|r| r.try_get::<String, _>(0)).transpose().map_err(Into::into)
    }

    /// 给端口登记 label。已有就保持原来的（两个客户端同时第一次打开同一个端口也只会有一个 label），返回生效的那个。
    pub async fn preview_label_ensure(&self, port: u16, label: &str, now_ms: u64) -> Result<String> {
        sqlx::query("INSERT OR IGNORE INTO preview_labels (port, label, created_at_ms) VALUES (?,?,?)")
            .bind(port as i64)
            .bind(label)
            .bind(now_ms as i64)
            .execute(&self.pool)
            .await?;
        // 端口没有登记上：`label` 撞了别的端口的（128 bit 随机数，实际不会发生）
        self.preview_label_get(port)
            .await?
            .ok_or_else(|| StoreError::Db(sqlx::Error::Protocol("preview label collision".into())))
    }

    /// 这个目录已有的预览 label（目录预览，ADR-62）。
    pub async fn preview_dir_label_get(&self, dir: &str) -> Result<Option<String>> {
        let r = sqlx::query("SELECT label FROM preview_dir_labels WHERE dir = ?")
            .bind(dir)
            .fetch_optional(&self.pool)
            .await?;
        r.map(|r| r.try_get::<String, _>(0)).transpose().map_err(Into::into)
    }

    /// 给目录登记 label，规则同 [`Self::preview_label_ensure`]。
    pub async fn preview_dir_label_ensure(&self, dir: &str, label: &str, now_ms: u64) -> Result<String> {
        sqlx::query("INSERT OR IGNORE INTO preview_dir_labels (dir, label, created_at_ms) VALUES (?,?,?)")
            .bind(dir)
            .bind(label)
            .bind(now_ms as i64)
            .execute(&self.pool)
            .await?;
        self.preview_dir_label_get(dir)
            .await?
            .ok_or_else(|| StoreError::Db(sqlx::Error::Protocol("preview label collision".into())))
    }

    pub async fn preview_ticket_insert(&self, t: &PreviewTicketRow) -> Result<()> {
        sqlx::query(
            "INSERT INTO preview_tickets (ticket_id, label, port, dir, psk, device_id, session_id, created_at_ms, expires_at_ms) \
             VALUES (?,?,?,?,?,?,?,?,?)",
        )
        .bind(&t.ticket_id)
        .bind(&t.label)
        .bind(t.port as i64)
        .bind(&t.dir)
        .bind(&t.psk)
        .bind(&t.device_id)
        .bind(&t.session_id)
        .bind(t.created_at_ms as i64)
        .bind(t.expires_at_ms as i64)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    fn ticket_row(r: &sqlx::sqlite::SqliteRow) -> Result<PreviewTicketRow> {
        Ok(PreviewTicketRow {
            ticket_id: r.try_get("ticket_id")?,
            label: r.try_get("label")?,
            port: r.try_get::<i64, _>("port")? as u16,
            dir: r.try_get("dir")?,
            psk: r.try_get("psk")?,
            device_id: r.try_get("device_id")?,
            session_id: r.try_get("session_id")?,
            created_at_ms: r.try_get::<i64, _>("created_at_ms")? as u64,
            expires_at_ms: r.try_get::<i64, _>("expires_at_ms")? as u64,
        })
    }

    pub async fn preview_ticket_get(&self, ticket_id: &str) -> Result<Option<PreviewTicketRow>> {
        let r = sqlx::query("SELECT * FROM preview_tickets WHERE ticket_id = ?")
            .bind(ticket_id)
            .fetch_optional(&self.pool)
            .await?;
        r.as_ref().map(Self::ticket_row).transpose()
    }

    /// 全部未过期的票据，最早签发的在前。
    pub async fn preview_tickets_live(&self, now_ms: u64) -> Result<Vec<PreviewTicketRow>> {
        let rows =
            sqlx::query("SELECT * FROM preview_tickets WHERE expires_at_ms > ? ORDER BY created_at_ms, ticket_id")
                .bind(now_ms as i64)
                .fetch_all(&self.pool)
                .await?;
        rows.iter().map(Self::ticket_row).collect()
    }

    /// 一个设备签发的未过期票据，最早签发的在前（超过上限时从最旧的删）。
    pub async fn preview_tickets_of_device(&self, device_id: &str, now_ms: u64) -> Result<Vec<PreviewTicketRow>> {
        let rows = sqlx::query(
            "SELECT * FROM preview_tickets WHERE device_id = ? AND expires_at_ms > ? ORDER BY created_at_ms, ticket_id",
        )
        .bind(device_id)
        .bind(now_ms as i64)
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(Self::ticket_row).collect()
    }

    /// 同一设备对同一端口最近签发的未过期票据。
    pub async fn preview_ticket_latest(
        &self,
        device_id: &str,
        port: u16,
        now_ms: u64,
    ) -> Result<Option<PreviewTicketRow>> {
        let r = sqlx::query(
            "SELECT * FROM preview_tickets WHERE device_id = ? AND port = ? AND dir IS NULL AND expires_at_ms > ? \
             ORDER BY expires_at_ms DESC LIMIT 1",
        )
        .bind(device_id)
        .bind(port as i64)
        .bind(now_ms as i64)
        .fetch_optional(&self.pool)
        .await?;
        r.as_ref().map(Self::ticket_row).transpose()
    }

    /// 同一设备对同一目录最近签发的未过期票据。
    pub async fn preview_ticket_latest_dir(
        &self,
        device_id: &str,
        dir: &str,
        now_ms: u64,
    ) -> Result<Option<PreviewTicketRow>> {
        let r = sqlx::query(
            "SELECT * FROM preview_tickets WHERE device_id = ? AND dir = ? AND expires_at_ms > ? \
             ORDER BY expires_at_ms DESC LIMIT 1",
        )
        .bind(device_id)
        .bind(dir)
        .bind(now_ms as i64)
        .fetch_optional(&self.pool)
        .await?;
        r.as_ref().map(Self::ticket_row).transpose()
    }

    pub async fn preview_ticket_delete(&self, ticket_id: &str) -> Result<bool> {
        Ok(sqlx::query("DELETE FROM preview_tickets WHERE ticket_id = ?")
            .bind(ticket_id)
            .execute(&self.pool)
            .await?
            .rows_affected()
            > 0)
    }

    /// 删掉这个 label 的全部票据，返回被删的票据 id。
    pub async fn preview_tickets_delete_label(&self, label: &str) -> Result<Vec<String>> {
        let ids: Vec<String> = sqlx::query("SELECT ticket_id FROM preview_tickets WHERE label = ?")
            .bind(label)
            .fetch_all(&self.pool)
            .await?
            .iter()
            .map(|r| r.try_get::<String, _>(0))
            .collect::<std::result::Result<_, _>>()?;
        sqlx::query("DELETE FROM preview_tickets WHERE label = ?").bind(label).execute(&self.pool).await?;
        Ok(ids)
    }

    /// 删掉一个设备签发的全部票据（吊销设备），返回被删的票据 id。
    pub async fn preview_tickets_delete_device(&self, device_id: &str) -> Result<Vec<String>> {
        let ids: Vec<String> = sqlx::query("SELECT ticket_id FROM preview_tickets WHERE device_id = ?")
            .bind(device_id)
            .fetch_all(&self.pool)
            .await?
            .iter()
            .map(|r| r.try_get::<String, _>(0))
            .collect::<std::result::Result<_, _>>()?;
        sqlx::query("DELETE FROM preview_tickets WHERE device_id = ?").bind(device_id).execute(&self.pool).await?;
        Ok(ids)
    }

    /// 删掉已过期的票据，返回删了几张。
    pub async fn preview_tickets_delete_expired(&self, now_ms: u64) -> Result<u64> {
        Ok(sqlx::query("DELETE FROM preview_tickets WHERE expires_at_ms <= ?")
            .bind(now_ms as i64)
            .execute(&self.pool)
            .await?
            .rows_affected())
    }

    // ---------------- agent cache ----------------

    pub async fn load_agent_cache(&self) -> Result<Vec<(AgentInfo, Option<String>)>> {
        let rows = sqlx::query("SELECT info, diagnose FROM agent_cache").fetch_all(&self.pool).await?;
        let mut out = Vec::new();
        for r in rows {
            let info: String = r.try_get(0)?;
            if let Ok(info) = serde_json::from_str::<AgentInfo>(&info) {
                out.push((info, r.try_get::<Option<String>, _>(1)?));
            }
        }
        Ok(out)
    }

    pub async fn save_agent_cache(&self, info: &AgentInfo, diagnose: Option<&str>) -> Result<()> {
        sqlx::query(
            "INSERT INTO agent_cache (agent_id, info, diagnose, probed_at_ms) VALUES (?,?,?,?) \
             ON CONFLICT(agent_id) DO UPDATE SET info=excluded.info, diagnose=excluded.diagnose, probed_at_ms=excluded.probed_at_ms",
        )
        .bind(&info.id)
        .bind(serde_json::to_string(info)?)
        .bind(diagnose)
        .bind(info.probed_at_ms as i64)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    // ---------------- audit ----------------

    pub async fn insert_audit(&self, e: &AuditEntry) -> Result<()> {
        sqlx::query("INSERT INTO audit (ts_ms, device_id, device_name, action, target, detail) VALUES (?,?,?,?,?,?)")
            .bind(e.ts_ms as i64)
            .bind(&e.device_id)
            .bind(&e.device_name)
            .bind(&e.action)
            .bind(&e.target)
            .bind(e.detail.to_string())
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// 新的在前。
    pub async fn query_audit(
        &self,
        since_ms: Option<u64>,
        device_id: Option<&str>,
        limit: u32,
    ) -> Result<Vec<AuditEntry>> {
        let mut sql =
            String::from("SELECT ts_ms, device_id, device_name, action, target, detail FROM audit WHERE ts_ms >= ?");
        if device_id.is_some() {
            sql.push_str(" AND device_id = ?");
        }
        sql.push_str(" ORDER BY ts_ms DESC, id DESC LIMIT ?");
        let mut q = sqlx::query(sqlx::AssertSqlSafe(sql)).bind(since_ms.unwrap_or(0) as i64);
        if let Some(d) = device_id {
            q = q.bind(d.to_string());
        }
        let rows = q.bind(limit as i64).fetch_all(&self.pool).await?;
        let mut out = Vec::new();
        for r in rows {
            let detail: String = r.try_get("detail")?;
            out.push(AuditEntry {
                ts_ms: r.try_get::<i64, _>("ts_ms")? as u64,
                device_id: r.try_get("device_id")?,
                device_name: r.try_get("device_name")?,
                action: r.try_get("action")?,
                target: r.try_get("target")?,
                detail: serde_json::from_str(&detail).unwrap_or(Value::Null),
            });
        }
        Ok(out)
    }

    pub async fn prune_audit(&self, before_ms: u64) -> Result<u64> {
        Ok(sqlx::query("DELETE FROM audit WHERE ts_ms < ?")
            .bind(before_ms as i64)
            .execute(&self.pool)
            .await?
            .rows_affected())
    }

    // ---------------- blobs ----------------

    fn row_to_blob(r: &sqlx::sqlite::SqliteRow) -> Result<BlobRow> {
        Ok(BlobRow {
            id: r.try_get("id")?,
            session_id: r.try_get("session_id")?,
            name: r.try_get("name")?,
            mime: r.try_get("mime")?,
            size: r.try_get::<i64, _>("size")? as u64,
            sha256: r.try_get("sha256")?,
            width: r.try_get::<Option<i64>, _>("width")?.map(|v| v as u32),
            height: r.try_get::<Option<i64>, _>("height")?.map(|v| v as u32),
            path: r.try_get("path")?,
            created_ms: r.try_get::<i64, _>("created_ms")? as u64,
        })
    }

    pub async fn blob_insert(&self, b: &BlobRow) -> Result<()> {
        sqlx::query(
            "INSERT INTO blobs (id, session_id, name, mime, size, sha256, width, height, path, created_ms) \
             VALUES (?,?,?,?,?,?,?,?,?,?)",
        )
        .bind(&b.id)
        .bind(&b.session_id)
        .bind(&b.name)
        .bind(&b.mime)
        .bind(b.size as i64)
        .bind(&b.sha256)
        .bind(b.width.map(i64::from))
        .bind(b.height.map(i64::from))
        .bind(&b.path)
        .bind(b.created_ms as i64)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn blob_get(&self, id: &str) -> Result<Option<BlobRow>> {
        let row = sqlx::query("SELECT * FROM blobs WHERE id = ?").bind(id).fetch_optional(&self.pool).await?;
        row.as_ref().map(Self::row_to_blob).transpose()
    }

    /// 把一批 blob 绑定到会话（一个事务）：每个必须还没绑定、或已经绑在这个会话上。
    /// 某一个绑不上（被别的会话抢先、或已经被删）时整个事务回滚，返回 `Ok(Err(那个 blob 的 id))`。
    pub async fn blobs_bind(&self, session_id: &str, ids: &[String]) -> Result<std::result::Result<(), String>> {
        let mut tx = self.pool.begin().await?;
        if let Some(id) = Self::bind_blob_rows(&mut tx, session_id, ids).await? {
            tx.rollback().await?;
            return Ok(Err(id));
        }
        tx.commit().await?;
        Ok(Ok(()))
    }

    async fn bind_blob_rows(
        tx: &mut sqlx::SqliteConnection,
        session_id: &str,
        ids: &[String],
    ) -> Result<Option<String>> {
        for id in ids {
            let n =
                sqlx::query("UPDATE blobs SET session_id = ? WHERE id = ? AND (session_id IS NULL OR session_id = ?)")
                    .bind(session_id)
                    .bind(id)
                    .bind(session_id)
                    .execute(&mut *tx)
                    .await?
                    .rows_affected();
            if n == 0 {
                return Ok(Some(id.clone()));
            }
        }
        Ok(None)
    }

    /// 删一个**还没被引用**的 blob 行；返回是否删掉了（已被引用或不存在 = false）。
    pub async fn blob_delete_unreferenced(&self, id: &str) -> Result<bool> {
        Ok(sqlx::query("DELETE FROM blobs WHERE id = ? AND session_id IS NULL")
            .bind(id)
            .execute(&self.pool)
            .await?
            .rows_affected()
            > 0)
    }

    /// `before_ms` 之前完成、至今没被引用的 blob（id, 文件名）。
    pub async fn blobs_unreferenced_before(&self, before_ms: u64) -> Result<Vec<(String, String)>> {
        let rows = sqlx::query("SELECT id, path FROM blobs WHERE session_id IS NULL AND created_ms < ?")
            .bind(before_ms as i64)
            .fetch_all(&self.pool)
            .await?;
        Ok(rows.into_iter().map(|r| (r.get::<String, _>(0), r.get::<String, _>(1))).collect())
    }

    /// 所有完成的 blob 的个数和总字节数（`anycon doctor` 的 blobs 一行）。
    pub async fn blobs_totals(&self) -> Result<(u64, u64)> {
        let r = sqlx::query("SELECT COUNT(*), COALESCE(SUM(size), 0) FROM blobs").fetch_one(&self.pool).await?;
        Ok((r.get::<i64, _>(0) as u64, r.get::<i64, _>(1) as u64))
    }

    /// 完成但还没被消息引用的 blob 的总字节数（`put_begin` 的全节点配额）。
    pub async fn blobs_unreferenced_bytes(&self) -> Result<u64> {
        let r = sqlx::query("SELECT COALESCE(SUM(size), 0) FROM blobs WHERE session_id IS NULL")
            .fetch_one(&self.pool)
            .await?;
        Ok(r.get::<i64, _>(0) as u64)
    }

    // ---------------- linked_projects ----------------

    pub async fn list_linked(&self) -> Result<Vec<LinkedRow>> {
        let rows = sqlx::query("SELECT name, path, created_ms FROM linked_projects ORDER BY name")
            .fetch_all(&self.pool)
            .await?;
        Ok(rows
            .into_iter()
            .map(|r| LinkedRow {
                name: r.get("name"),
                path: r.get("path"),
                created_ms: r.get::<i64, _>("created_ms") as u64,
            })
            .collect())
    }

    /// 名字或路径已经存在时返回数据库错误（调用方先在内存里查过重名，这里是最后一道约束）。
    pub async fn insert_linked(&self, row: &LinkedRow) -> Result<()> {
        sqlx::query("INSERT INTO linked_projects (name, path, created_ms) VALUES (?, ?, ?)")
            .bind(&row.name)
            .bind(&row.path)
            .bind(row.created_ms as i64)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// 返回是否真的删了一行。
    pub async fn delete_linked(&self, name: &str) -> Result<bool> {
        Ok(sqlx::query("DELETE FROM linked_projects WHERE name = ?")
            .bind(name)
            .execute(&self.pool)
            .await?
            .rows_affected()
            > 0)
    }

    pub async fn rename_linked(&self, from: &str, to: &str) -> Result<bool> {
        Ok(sqlx::query("UPDATE linked_projects SET name = ? WHERE name = ?")
            .bind(to)
            .bind(from)
            .execute(&self.pool)
            .await?
            .rows_affected()
            > 0)
    }

    // ---------------- worktrees ----------------

    pub(crate) fn row_to_worktree(r: &sqlx::sqlite::SqliteRow) -> Result<WorktreeRow> {
        let dev: Option<i64> = r.try_get("dev")?;
        let ino: Option<i64> = r.try_get("ino")?;
        Ok(WorktreeRow {
            id: r.try_get("id")?,
            project_loc: r.try_get("project_loc")?,
            project: r.try_get("project")?,
            rel_path: r.try_get("rel_path")?,
            branch: r.try_get("branch")?,
            base_sha: r.try_get("base_sha")?,
            start_sha: r.try_get("start_sha")?,
            base_display: {
                let base: String = r.try_get("base")?;
                let display: Option<String> = r.try_get("base_display")?;
                display.filter(|d| !d.is_empty()).unwrap_or_else(|| crate::worktree::display_base(&base))
            },
            base: r.try_get("base")?,
            session_id: r.try_get("session_id")?,
            state: parse_worktree_state(&r.try_get::<String, _>("state")?),
            identity: dev.zip(ino).map(|(d, i)| (d as u64, i as u64)),
            git_pointer: r.try_get("git_pointer")?,
            created_ms: r.try_get::<i64, _>("created_ms")? as u64,
            flow_lane: r.try_get("flow_lane")?,
            run_id: r.try_get("run_id")?,
        })
    }

    const WORKTREE_UPSERT: &'static str = "INSERT INTO worktrees (id, project_loc, project, rel_path, branch, base, base_display, base_sha, start_sha, session_id, state, dev, ino, git_pointer, created_ms, run_id, flow_lane) \
         VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?) \
         ON CONFLICT(id) DO UPDATE SET project_loc=excluded.project_loc, project=excluded.project, rel_path=excluded.rel_path, \
         branch=excluded.branch, base=excluded.base, base_display=excluded.base_display, base_sha=excluded.base_sha, start_sha=excluded.start_sha, session_id=excluded.session_id, \
         state=excluded.state, dev=excluded.dev, ino=excluded.ino, git_pointer=excluded.git_pointer";

    fn bind_worktree<'q>(
        q: sqlx::query::Query<'q, sqlx::Sqlite, sqlx::sqlite::SqliteArguments>,
        w: &'q WorktreeRow,
    ) -> sqlx::query::Query<'q, sqlx::Sqlite, sqlx::sqlite::SqliteArguments> {
        q.bind(&w.id)
            .bind(&w.project_loc)
            .bind(&w.project)
            .bind(&w.rel_path)
            .bind(&w.branch)
            .bind(&w.base)
            .bind(&w.base_display)
            .bind(&w.base_sha)
            .bind(&w.start_sha)
            .bind(&w.session_id)
            .bind(worktree_state_str(w.state))
            .bind(w.identity.map(|(d, _)| d as i64))
            .bind(w.identity.map(|(_, i)| i as i64))
            .bind(&w.git_pointer)
            .bind(w.created_ms as i64)
            .bind(&w.run_id)
            .bind(w.flow_lane)
    }

    /// 在调用方的事务里写一行 worktree。
    pub(crate) async fn insert_worktree_on(&self, conn: &mut sqlx::SqliteConnection, w: &WorktreeRow) -> Result<()> {
        Self::bind_worktree(sqlx::query(Self::WORKTREE_UPSERT), w).execute(conn).await?;
        Ok(())
    }

    pub async fn upsert_worktree(&self, w: &WorktreeRow) -> Result<()> {
        Self::bind_worktree(sqlx::query(Self::WORKTREE_UPSERT), w).execute(&self.pool).await?;
        Ok(())
    }

    /// 写入没有首条附件的会话和 worktree。
    pub async fn insert_session_with_worktree(&self, s: &SessionRow, w: &WorktreeRow) -> Result<()> {
        self.insert_session_with_resources(s, Some(w), &[]).await.map(|_| ())
    }

    /// 会话、worktree 预留和首条消息的附件绑定一起提交。绑定失败回滚全部，返回失败的 blob id。
    pub(crate) async fn insert_session_with_resources(
        &self,
        s: &SessionRow,
        worktree: Option<&WorktreeRow>,
        blob_ids: &[String],
    ) -> Result<Option<String>> {
        let mut tx = self.pool.begin().await?;
        Self::bind_session(s)?.execute(&mut *tx).await?;
        if let Some(w) = worktree {
            Self::bind_worktree(sqlx::query(Self::WORKTREE_UPSERT), w).execute(&mut *tx).await?;
        }
        if let Some(id) = Self::bind_blob_rows(&mut tx, &s.id, blob_ids).await? {
            tx.rollback().await?;
            return Ok(Some(id));
        }
        tx.commit().await?;
        Ok(None)
    }

    pub async fn get_worktree(&self, id: &str) -> Result<Option<WorktreeRow>> {
        let row = sqlx::query("SELECT * FROM worktrees WHERE id = ?").bind(id).fetch_optional(&self.pool).await?;
        row.as_ref().map(Self::row_to_worktree).transpose()
    }

    /// 有没有会话行指向这个 worktree。
    pub async fn worktree_referenced(&self, id: &str) -> Result<bool> {
        Ok(sqlx::query("SELECT 1 FROM sessions WHERE worktree_id = ? LIMIT 1")
            .bind(id)
            .fetch_optional(&self.pool)
            .await?
            .is_some())
    }

    pub async fn list_worktrees(&self) -> Result<Vec<WorktreeRow>> {
        let rows = sqlx::query("SELECT * FROM worktrees ORDER BY created_ms, id").fetch_all(&self.pool).await?;
        rows.iter().map(Self::row_to_worktree).collect()
    }

    pub async fn delete_worktree(&self, id: &str) -> Result<bool> {
        Ok(sqlx::query("DELETE FROM worktrees WHERE id = ?").bind(id).execute(&self.pool).await?.rows_affected() > 0)
    }

    // ---------------- jobs ----------------

    pub async fn upsert_job(&self, j: &JobRow) -> Result<()> {
        sqlx::query(
            "INSERT INTO jobs (id, kind, target, status, error, started_ms, ended_ms) VALUES (?,?,?,?,?,?,?) \
             ON CONFLICT(id) DO UPDATE SET status=excluded.status, error=excluded.error, ended_ms=excluded.ended_ms",
        )
        .bind(&j.id)
        .bind(&j.kind)
        .bind(&j.target)
        .bind(&j.status)
        .bind(&j.error)
        .bind(j.started_ms as i64)
        .bind(j.ended_ms.map(|v| v as i64))
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// 重启后：还在 running 的任务标 failed。
    pub async fn jobs_fail_running(&self, now_ms: u64) -> Result<u64> {
        Ok(sqlx::query(
            "UPDATE jobs SET status = 'failed', error = 'daemon restarted', ended_ms = ? WHERE status = 'running'",
        )
        .bind(now_ms as i64)
        .execute(&self.pool)
        .await?
        .rows_affected())
    }

    pub async fn get_job(&self, id: &str) -> Result<Option<JobRow>> {
        let r = sqlx::query("SELECT * FROM jobs WHERE id = ?").bind(id).fetch_optional(&self.pool).await?;
        Ok(r.map(|r| JobRow {
            id: r.get("id"),
            kind: r.get("kind"),
            target: r.get("target"),
            status: r.get("status"),
            error: r.get("error"),
            started_ms: r.get::<i64, _>("started_ms") as u64,
            ended_ms: r.get::<Option<i64>, _>("ended_ms").map(|v| v as u64),
        }))
    }
}

// ---------------- 导出 / 导入（docs/spec/daemon.md § 20）----------------

impl Store {
    /// 会话是否已经在库里。
    pub async fn session_exists(&self, id: &str) -> Result<bool> {
        Ok(sqlx::query("SELECT 1 FROM sessions WHERE id = ?").bind(id).fetch_optional(&self.pool).await?.is_some())
    }

    /// 会话最后一个事件的时间（没有事件为 `None`）。`sessions.updated_ms` 只在落库点才更新，会落后于事件流，
    /// 「最后活动时间」取两者的较大值。
    pub async fn last_event_ts(&self, session_id: &str) -> Result<Option<u64>> {
        let r = sqlx::query("SELECT ts_ms FROM events WHERE session_id = ? ORDER BY seq DESC LIMIT 1")
            .bind(session_id)
            .fetch_optional(&self.pool)
            .await?;
        Ok(r.map(|r| r.get::<i64, _>(0) as u64))
    }

    /// 导出读一个会话用的只读事务：行、worktree、附件记录和事件都取自同一个 WAL 快照，写入不被它挡住。
    /// 用完调 [`SnapshotTx::finish`]（不调直接丢掉也会回滚）。
    pub async fn begin_snapshot(&self) -> Result<SnapshotTx> {
        Ok(SnapshotTx { tx: self.pool.begin().await? })
    }

    /// 导入一个会话用的写事务：会话行、worktree 行、附件记录、事件、全文索引、turn 汇总在同一个事务里，
    /// 失败回滚时不留下半个会话。第一条语句必须是 [`ImportTx::insert_session`]（它先拿写锁，同时检测 id 冲突）。
    pub async fn begin_import(&self) -> Result<ImportTx> {
        Ok(ImportTx { tx: self.pool.begin().await? })
    }
}

/// [`Store::begin_snapshot`]。
pub struct SnapshotTx {
    tx: sqlx::Transaction<'static, sqlx::Sqlite>,
}

impl SnapshotTx {
    pub async fn session(&mut self, id: &str) -> Result<Option<SessionRow>> {
        let row = sqlx::query("SELECT * FROM sessions WHERE id = ?").bind(id).fetch_optional(&mut *self.tx).await?;
        row.as_ref().map(Store::row_to_session).transpose()
    }

    pub async fn worktree(&mut self, id: &str) -> Result<Option<WorktreeRow>> {
        let row = sqlx::query("SELECT * FROM worktrees WHERE id = ?").bind(id).fetch_optional(&mut *self.tx).await?;
        row.as_ref().map(Store::row_to_worktree).transpose()
    }

    /// 绑定在这个会话上的附件记录（没被消息引用的 blob 不属于任何会话）。
    pub async fn blobs_of(&mut self, session_id: &str) -> Result<Vec<BlobRow>> {
        let rows = sqlx::query("SELECT * FROM blobs WHERE session_id = ? ORDER BY created_ms, id")
            .bind(session_id)
            .fetch_all(&mut *self.tx)
            .await?;
        rows.iter().map(Store::row_to_blob).collect()
    }

    /// seq > `after_seq` 的事件，升序，最多 `limit` 条。
    pub async fn events_after(&mut self, session_id: &str, after_seq: u64, limit: u32) -> Result<Vec<SessionEvent>> {
        let rows = sqlx::query("SELECT * FROM events WHERE session_id = ? AND seq > ? ORDER BY seq ASC LIMIT ?")
            .bind(session_id)
            .bind(after_seq as i64)
            .bind(limit as i64)
            .fetch_all(&mut *self.tx)
            .await?;
        rows.iter().map(Store::row_to_event).collect()
    }

    /// 结束事务（只读，回滚即可）。
    pub async fn finish(self) -> Result<()> {
        Ok(self.tx.rollback().await?)
    }
}

/// [`Store::begin_import`]。
pub struct ImportTx {
    tx: sqlx::Transaction<'static, sqlx::Sqlite>,
}

impl ImportTx {
    /// 写会话行。id 已经在库里返回 `false`（什么都没写）。
    pub async fn insert_session(&mut self, s: &SessionRow) -> Result<bool> {
        let n = sqlx::query(
            "INSERT INTO sessions (id, project, agent, title, title_locked, status, archived, settings, agent_session_id, launch_args, \
             created_ms, updated_ms, last_seq, next_turn_id, usage, preview, project_loc, worktree_id, follow_up, read_seq, todo_id, forked_from, pending_fork, imported_from, origin_session) VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?) \
             ON CONFLICT(id) DO NOTHING",
        )
        .bind(&s.id)
        .bind(&s.project)
        .bind(&s.agent)
        .bind(&s.title)
        .bind(s.title_locked)
        .bind(status_str(s.status))
        .bind(s.archived)
        .bind(serde_json::to_string(&s.settings)?)
        .bind(&s.agent_session_id)
        .bind(serde_json::to_string(&s.launch_args)?)
        .bind(s.created_ms as i64)
        .bind(s.updated_ms as i64)
        .bind(s.last_seq as i64)
        .bind(s.next_turn_id as i64)
        .bind(serde_json::to_string(&s.usage)?)
        .bind(&s.preview)
        .bind(&s.project_loc)
        .bind(&s.worktree_id)
        .bind(s.follow_up)
        .bind(s.read_seq as i64)
        .bind(&s.todo_id)
        .bind(s.forked_from.as_ref().map(serde_json::to_string).transpose()?)
        .bind(s.pending_fork.as_ref().map(serde_json::to_string).transpose()?)
        .bind(s.imported_from.as_ref().map(serde_json::to_string).transpose()?)
        .bind(&s.origin_session)
        .execute(&mut *self.tx)
        .await?
        .rows_affected();
        Ok(n > 0)
    }

    pub async fn insert_worktree(&mut self, w: &WorktreeRow) -> Result<()> {
        Store::bind_worktree(sqlx::query(Store::WORKTREE_UPSERT), w).execute(&mut *self.tx).await?;
        Ok(())
    }

    /// 写附件记录。id 已经在库里（别的会话或未引用的 blob 占着）返回 `false`。
    pub async fn insert_blob(&mut self, b: &BlobRow) -> Result<bool> {
        let n = sqlx::query(
            "INSERT INTO blobs (id, session_id, name, mime, size, sha256, width, height, path, created_ms) \
             VALUES (?,?,?,?,?,?,?,?,?,?) ON CONFLICT(id) DO NOTHING",
        )
        .bind(&b.id)
        .bind(&b.session_id)
        .bind(&b.name)
        .bind(&b.mime)
        .bind(b.size as i64)
        .bind(&b.sha256)
        .bind(b.width.map(i64::from))
        .bind(b.height.map(i64::from))
        .bind(&b.path)
        .bind(b.created_ms as i64)
        .execute(&mut *self.tx)
        .await?
        .rows_affected();
        Ok(n > 0)
    }

    /// 一批事件一条多行 `INSERT`：导入一个会话时整个事务持着数据库写锁，逐条插入（每条一次往返）会让它拖得很长，
    /// 别的会话落库要等锁。列和 [`Store::EVENT_INSERT`] 一致。
    pub async fn insert_events(&mut self, evs: &[SessionEvent]) -> Result<()> {
        if evs.is_empty() {
            return Ok(());
        }
        let mut rows = Vec::with_capacity(evs.len());
        for ev in evs {
            let (kind, ref_id) = event_index(&ev.event);
            rows.push((ev, kind, ref_id, serde_json::to_string(&ev.event)?));
        }
        let mut q = sqlx::QueryBuilder::<sqlx::Sqlite>::new(
            "INSERT INTO events (session_id, seq, ts_ms, turn_id, kind, ref_id, event) ",
        );
        q.push_values(rows, |mut b, (ev, kind, ref_id, json)| {
            b.push_bind(&ev.session_id)
                .push_bind(ev.seq as i64)
                .push_bind(ev.ts_ms as i64)
                .push_bind(ev.turn_id.map(|t| t as i64))
                .push_bind(kind)
                .push_bind(ref_id)
                .push_bind(json);
        });
        q.build().execute(&mut *self.tx).await?;
        Ok(())
    }

    /// 全文索引一段文字（空白的不收，和 [`Store::index_text`] 一样）。
    pub async fn index_text(&mut self, session_id: &str, seq: u64, role: &str, ts_ms: u64, text: &str) -> Result<()> {
        if text.trim().is_empty() {
            return Ok(());
        }
        sqlx::query(Store::FTS_INSERT)
            .bind(text)
            .bind(session_id)
            .bind(seq as i64)
            .bind(role)
            .bind(ts_ms as i64)
            .execute(&mut *self.tx)
            .await?;
        Ok(())
    }

    pub async fn turn_start(
        &mut self,
        session_id: &str,
        turn_id: u64,
        message_id: &str,
        started_ms: u64,
    ) -> Result<()> {
        sqlx::query(Store::TURN_START)
            .bind(session_id)
            .bind(turn_id as i64)
            .bind(message_id)
            .bind(started_ms as i64)
            .execute(&mut *self.tx)
            .await?;
        Ok(())
    }

    pub async fn turn_end(
        &mut self,
        session_id: &str,
        turn_id: u64,
        ended_ms: u64,
        reason: &str,
        usage: Option<&Value>,
    ) -> Result<()> {
        sqlx::query(Store::TURN_END)
            .bind(ended_ms as i64)
            .bind(reason)
            .bind(usage.map(|u| u.to_string()))
            .bind(session_id)
            .bind(turn_id as i64)
            .execute(&mut *self.tx)
            .await?;
        Ok(())
    }

    /// 这个会话里还没结束的 turn 都标 `error`（和重启恢复一样：事件流里有 `turn_start` 没有 `turn_done`）。
    pub async fn close_open_turns(&mut self, session_id: &str, ended_ms: u64) -> Result<()> {
        sqlx::query("UPDATE turns SET ended_ms = ?, reason = 'error' WHERE session_id = ? AND ended_ms IS NULL")
            .bind(ended_ms as i64)
            .bind(session_id)
            .execute(&mut *self.tx)
            .await?;
        Ok(())
    }

    /// 事件流写完之后回填由事件流得出的列：最后一个 seq、下一个 turn id、最终状态。
    pub async fn finish_session(
        &mut self,
        id: &str,
        last_seq: u64,
        next_turn_id: u64,
        status: SessionStatus,
    ) -> Result<()> {
        // 导入的会话当作已读：别让一次导入点亮一片未读
        sqlx::query("UPDATE sessions SET last_seq = ?, read_seq = ?, next_turn_id = ?, status = ? WHERE id = ?")
            .bind(last_seq as i64)
            .bind(last_seq as i64)
            .bind(next_turn_id as i64)
            .bind(status_str(status))
            .bind(id)
            .execute(&mut *self.tx)
            .await?;
        Ok(())
    }

    pub async fn commit(self) -> Result<()> {
        Ok(self.tx.commit().await?)
    }

    pub async fn rollback(self) -> Result<()> {
        Ok(self.tx.rollback().await?)
    }
}

fn row_to_hit(r: &sqlx::sqlite::SqliteRow) -> SearchHit {
    let snip: String = r.get("snip");
    SearchHit {
        session_id: r.get("sid"),
        seq: r.get::<i64, _>("seq") as u64,
        title: r.get("title"),
        snippet: marked_snippet(&snip),
        ts_ms: r.get::<i64, _>("ts") as u64,
    }
}

/// snippet() 用 \x01 \x02 作高亮标记；先转义 HTML，再换成 `<mark>`。
/// 结果里只有这一对字面标签是 HTML，正文里原有的 `<` `>` `&` 都已转义成 `&lt;` `&gt;` `&amp;`
/// （约定见 docs/protocol.md § 5.4 的 `session.search`）。
fn marked_snippet(raw: &str) -> String {
    let esc = html_escape(raw);
    esc.replace('\u{1}', "<mark>").replace('\u{2}', "</mark>")
}

fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

fn like_snippet(text: &str, needle_lower: &str) -> String {
    let lower = text.to_lowercase();
    let chars: Vec<char> = text.chars().collect();
    let Some(byte_pos) = lower.find(needle_lower) else {
        return html_escape(&chars.iter().take(80).collect::<String>());
    };
    // lower 与 text 的字节偏移在 ASCII / 无大小写变形时一致；不一致时退化为开头摘要
    if lower.len() != text.len()
        || !text.is_char_boundary(byte_pos)
        || !text.is_char_boundary(byte_pos + needle_lower.len())
    {
        return html_escape(&chars.iter().take(80).collect::<String>());
    }
    let start_char = text[..byte_pos].chars().count();
    let n_chars = text[byte_pos..byte_pos + needle_lower.len()].chars().count();
    let from = start_char.saturating_sub(30);
    let to = (start_char + n_chars + 30).min(chars.len());
    let before: String = chars[from..start_char].iter().collect();
    let mid: String = chars[start_char..start_char + n_chars].iter().collect();
    let after: String = chars[start_char + n_chars..to].iter().collect();
    format!(
        "{}{}<mark>{}</mark>{}{}",
        if from > 0 { "…" } else { "" },
        html_escape(&before),
        html_escape(&mid),
        html_escape(&after),
        if to < chars.len() { "…" } else { "" }
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use anycon_protocol::{PermissionDetail, PermissionKind, PermissionOption, PermissionOptionKind};

    /// 库里有本版本不认识的迁移记录（更新版本写的数据）：打开失败，文字说明该怎么办。
    #[tokio::test]
    async fn open_rejects_data_from_a_newer_version() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("daemon.db");
        let s = Store::open(&path).await.unwrap();
        sqlx::query(
            "INSERT INTO _sqlx_migrations (version, description, success, checksum, execution_time) \
             VALUES (9999, 'future', 1, x'00', 0)",
        )
        .execute(s.pool())
        .await
        .unwrap();
        s.close().await;
        let err = Store::open(&path).await.err().expect("a newer database must be rejected");
        assert!(matches!(err, StoreError::NewerData { version: 9999, .. }), "{err}");
        let text = err.to_string();
        assert!(text.contains("written by a newer version of anycon"), "{text}");
        assert!(text.contains("migration 9999"), "{text}");
        assert!(text.contains(&path.display().to_string()), "{text}");
        assert!(text.contains("restore the backup"), "{text}");
    }

    async fn temp_store() -> (tempfile::TempDir, Store) {
        let d = tempfile::tempdir().unwrap();
        let s = Store::open(&d.path().join("daemon.db")).await.unwrap();
        (d, s)
    }

    fn row(id: &str, project: Option<&str>) -> SessionRow {
        SessionRow {
            id: id.into(),
            project: project.map(Into::into),
            project_loc: project.map(|p| format!("folder:{p}")),
            agent: "fake".into(),
            title: format!("title of {id}"),
            title_locked: false,
            status: SessionStatus::Idle,
            archived: false,
            follow_up: false,
            read_seq: 0,
            settings: SessionSettings { model: Some("m".into()), ..Default::default() },
            agent_session_id: Some("agent-1".into()),
            launch_args: serde_json::json!({"a": 1}),
            forked_from: None,
            imported_from: None,
            origin_session: None,
            pending_fork: None,
            pending_rewind: None,
            fork_source_reused: false,
            flow_run: None,
            created_ms: 1,
            updated_ms: 2,
            last_seq: 0,
            next_turn_id: 1,
            usage: UsageTotals::default(),
            preview: None,
            worktree_id: None,
            todo_id: None,
        }
    }

    fn ev(sid: &str, seq: u64, event: Event) -> SessionEvent {
        SessionEvent { session_id: sid.into(), seq, ts_ms: 100 + seq, turn_id: Some(1), event }
    }

    fn blob(id: &str, session: Option<&str>) -> BlobRow {
        BlobRow {
            id: id.into(),
            session_id: session.map(Into::into),
            name: format!("{id}.png"),
            mime: "image/png".into(),
            size: 10,
            sha256: "0".repeat(64),
            width: Some(3),
            height: None,
            path: format!("{id}.png"),
            created_ms: 5,
        }
    }

    #[tokio::test]
    async fn blobs_roundtrip_bind_in_one_transaction_and_collect_the_unreferenced() {
        let (_d, s) = temp_store().await;
        s.blob_insert(&blob("free1", None)).await.unwrap();
        s.blob_insert(&blob("free2", None)).await.unwrap();
        s.blob_insert(&blob("taken", Some("sess_a"))).await.unwrap();
        assert_eq!(s.blob_get("free1").await.unwrap(), Some(blob("free1", None)), "width/height/name survive");
        assert_eq!(s.blob_get("nope").await.unwrap(), None);
        // 绑定是一个事务：第二个绑不上（被别的会话占着），第一个也要回滚
        let r = s.blobs_bind("sess_b", &["free1".into(), "taken".into(), "free2".into()]).await.unwrap();
        assert_eq!(r, Err("taken".to_string()));
        assert_eq!(s.blob_get("free1").await.unwrap().unwrap().session_id, None, "rolled back");
        assert_eq!(s.blob_get("free2").await.unwrap().unwrap().session_id, None);
        // 已经绑在这个会话上的可以再绑；不存在的绑不上
        assert_eq!(s.blobs_bind("sess_a", &["taken".into(), "free1".into()]).await.unwrap(), Ok(()));
        assert_eq!(s.blob_get("free1").await.unwrap().unwrap().session_id.as_deref(), Some("sess_a"));
        assert_eq!(s.blobs_bind("sess_a", &["ghost".into()]).await.unwrap(), Err("ghost".to_string()));
        // 只回收没被引用的，而且只回收够老的
        assert_eq!(s.blobs_unreferenced_before(6).await.unwrap(), vec![("free2".to_string(), "free2.png".to_string())]);
        assert!(s.blobs_unreferenced_before(5).await.unwrap().is_empty(), "created_ms < before_ms is strict");
        assert!(!s.blob_delete_unreferenced("taken").await.unwrap(), "referenced blobs are never deleted this way");
        assert!(s.blob_delete_unreferenced("free2").await.unwrap());
        assert!(!s.blob_delete_unreferenced("free2").await.unwrap());
        // 删会话带走它的 blob 行，返回文件名
        let mut paths = s.delete_session("sess_a").await.unwrap();
        paths.sort();
        assert_eq!(paths, vec!["free1.png".to_string(), "taken.png".to_string()]);
        assert_eq!(s.blob_get("taken").await.unwrap(), None);
    }

    #[tokio::test]
    async fn blob_totals_count_everything_and_the_unreferenced_separately() {
        let (_d, s) = temp_store().await;
        assert_eq!(s.blobs_totals().await.unwrap(), (0, 0));
        assert_eq!(s.blobs_unreferenced_bytes().await.unwrap(), 0);
        s.blob_insert(&blob("free1", None)).await.unwrap();
        s.blob_insert(&blob("free2", None)).await.unwrap();
        s.blob_insert(&blob("taken", Some("sess_a"))).await.unwrap();
        // 每个 blob 10 字节
        assert_eq!(s.blobs_totals().await.unwrap(), (3, 30));
        assert_eq!(s.blobs_unreferenced_bytes().await.unwrap(), 20, "referenced blobs do not count against the quota");
        assert_eq!(s.blobs_bind("sess_b", &["free1".into()]).await.unwrap(), Ok(()));
        assert_eq!(s.blobs_unreferenced_bytes().await.unwrap(), 10);
    }

    #[tokio::test]
    async fn marks_roundtrip_and_existing_sessions_count_as_read_after_the_migration() {
        let (_d, s) = temp_store().await;
        let mut r = row("s1", Some("proj"));
        r.follow_up = true;
        r.read_seq = 3;
        r.last_seq = 9;
        s.upsert_session(&r).await.unwrap();
        let back = s.get_session("s1").await.unwrap().unwrap();
        assert_eq!((back.follow_up, back.read_seq), (true, 3));

        // 迁移：升级前就在库里的会话 read_seq 追平 last_seq，follow_up 为 0
        let pool = sqlx::sqlite::SqlitePoolOptions::new().connect("sqlite::memory:").await.unwrap();
        for sql in [include_str!("../migrations/0001_init.sql"), include_str!("../migrations/0002_preview.sql")] {
            sqlx::raw_sql(sql).execute(&pool).await.unwrap();
        }
        sqlx::query(
            "INSERT INTO sessions (id, agent, status, created_ms, updated_ms, last_seq) VALUES ('old', 'fake', 'idle', 1, 2, 42)",
        )
        .execute(&pool)
        .await
        .unwrap();
        sqlx::raw_sql(include_str!("../migrations/0003_session_marks.sql")).execute(&pool).await.unwrap();
        let (follow_up, read_seq): (i64, i64) =
            sqlx::query_as("SELECT follow_up, read_seq FROM sessions WHERE id = 'old'").fetch_one(&pool).await.unwrap();
        assert_eq!((follow_up, read_seq), (0, 42));

        // 迁移 0015：不在进行中的会话的 follow_up 清掉，进行中的保留
        for (id, status) in [
            ("a", "idle"),
            ("b", "ended"),
            ("c", "error"),
            ("d", "interrupted"),
            ("e", "running"),
            ("f", "starting"),
            ("g", "queued"),
            ("h", "waiting_permission"),
        ] {
            sqlx::query(
                "INSERT INTO sessions (id, agent, status, created_ms, updated_ms, last_seq, follow_up) VALUES (?, 'fake', ?, 1, 2, 0, 1)",
            )
            .bind(id)
            .bind(status)
            .execute(&pool)
            .await
            .unwrap();
        }
        sqlx::raw_sql(include_str!("../migrations/0015_follow_up_once.sql")).execute(&pool).await.unwrap();
        let rows: Vec<(String, i64)> =
            sqlx::query_as("SELECT id, follow_up FROM sessions WHERE id != 'old' ORDER BY id")
                .fetch_all(&pool)
                .await
                .unwrap();
        let want: Vec<(String, i64)> =
            "abcdefgh".chars().map(|c| (c.to_string(), i64::from("efgh".contains(c)))).collect();
        assert_eq!(rows, want);
    }

    #[tokio::test]
    async fn migrations_and_session_roundtrip() {
        let (_d, s) = temp_store().await;
        let mut r = row("s1", Some("proj"));
        s.upsert_session(&r).await.unwrap();
        r.title = "new".into();
        r.status = SessionStatus::Running;
        r.last_seq = 7;
        s.upsert_session(&r).await.unwrap();
        let back = s.get_session("s1").await.unwrap().unwrap();
        assert_eq!(back.title, "new");
        assert_eq!(back.status, SessionStatus::Running);
        assert_eq!(back.last_seq, 7);
        assert_eq!(back.settings.model.as_deref(), Some("m"));
        assert_eq!(back.project_loc.as_deref(), Some("folder:proj"));
        // 位置可以改（项目改名 / 升格 / 重新关联之后），清空也行
        r.project_loc = Some("linked:/x/y".into());
        s.upsert_session(&r).await.unwrap();
        assert_eq!(s.get_session("s1").await.unwrap().unwrap().project_loc.as_deref(), Some("linked:/x/y"));
        assert_eq!(back.resume_handle().unwrap().agent_session_id, "agent-1");
        assert_eq!(s.load_sessions().await.unwrap().len(), 1);
        assert!(s.get_session("nope").await.unwrap().is_none());
        // 重开：迁移幂等
        s.close().await;
        let s2 = Store::open(&_d.path().join("daemon.db")).await.unwrap();
        assert_eq!(s2.load_sessions().await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn history_does_not_decode_events_beyond_the_byte_budget() {
        let (_d, s) = temp_store().await;
        s.upsert_session(&row("s1", None)).await.unwrap();
        for seq in 1..=5 {
            s.append_event(&ev("s1", seq, Event::TextDelta { text: "x".repeat(150_000) })).await.unwrap();
        }
        // 第三个事件是解码哨兵：无论翻页方向，前两个候选已经确定了字节边界，不应解码它。
        sqlx::query("UPDATE events SET event = 'invalid json' WHERE seq = 3").execute(&s.pool).await.unwrap();
        for before in [None, Some(6)] {
            let (page, more) = s.history_page("s1", 0, before, 500).await.unwrap();
            assert!(more);
            assert_eq!(page.len(), 1);
            assert_eq!(page[0].seq, if before.is_some() { 5 } else { 1 });
        }
        // 真正翻到坏事件时才报告解码错误。
        assert!(s.history_page("s1", 2, None, 500).await.is_err());
    }

    #[tokio::test]
    async fn events_seq_paging_and_idempotency_index() {
        let (_d, s) = temp_store().await;
        s.upsert_session(&row("s1", None)).await.unwrap();
        for i in 1..=10u64 {
            let e = if i == 3 {
                Event::UserMessage {
                    message_id: "m1".into(),
                    content: "hi".into(),
                    by_device: "d".into(),
                    attachments: vec![],
                }
            } else {
                Event::TextDelta { text: format!("t{i}") }
            };
            s.append_event(&ev("s1", i, e)).await.unwrap();
        }
        assert_eq!(s.max_seq("s1").await.unwrap(), 10);
        assert_eq!(s.min_seq("s1").await.unwrap(), 1);
        let after = s.events_after("s1", 4, 100).await.unwrap();
        assert_eq!(after.iter().map(|e| e.seq).collect::<Vec<_>>(), vec![5, 6, 7, 8, 9, 10]);
        let limited = s.events_after("s1", 0, 3).await.unwrap();
        assert_eq!(limited.len(), 3);
        let before = s.events_before("s1", 6, 3).await.unwrap();
        assert_eq!(before.iter().map(|e| e.seq).collect::<Vec<_>>(), vec![3, 4, 5]);
        assert_eq!(s.find_user_message("s1", "m1").await.unwrap(), Some(3));
        assert_eq!(s.find_user_message("s1", "other").await.unwrap(), None);
        // 同一 message_id 的第二条 user_message 违反唯一索引
        let dup = Event::UserMessage {
            message_id: "m1".into(),
            content: "again".into(),
            by_device: "d".into(),
            attachments: vec![],
        };
        assert!(s.append_event(&ev("s1", 11, dup)).await.is_err());
        // (session, seq) 主键
        assert!(s.append_event(&ev("s1", 5, Event::TextDone {})).await.is_err());
    }

    #[tokio::test]
    async fn permission_tracking() {
        let (_d, s) = temp_store().await;
        s.upsert_session(&row("s1", None)).await.unwrap();
        let perm = |rid: &str| Event::Permission {
            request_id: rid.into(),
            kind: PermissionKind::Tool,
            title: "t".into(),
            detail: PermissionDetail::default(),
            options: vec![PermissionOption {
                id: "allow".into(),
                label: "Allow".into(),
                kind: PermissionOptionKind::AllowOnce,
                needs_message: false,
            }],
            expires_at_ms: None,
        };
        s.append_event(&ev("s1", 1, perm("r1"))).await.unwrap();
        s.append_event(&ev("s1", 2, perm("r2"))).await.unwrap();
        s.append_event(&ev(
            "s1",
            3,
            Event::PermissionResolved {
                request_id: "r1".into(),
                option_id: Some("allow".into()),
                by_device: "d".into(),
                answers: None,
                message: None,
            },
        ))
        .await
        .unwrap();
        assert!(s.permission_resolved("r1").await.unwrap());
        assert!(!s.permission_resolved("r2").await.unwrap());
        assert_eq!(s.unresolved_permissions("s1").await.unwrap(), vec!["r2".to_string()]);
    }

    #[tokio::test]
    async fn fts_search_prefix_cjk_and_delete() {
        let (_d, s) = temp_store().await;
        s.upsert_session(&row("s1", Some("proj"))).await.unwrap();
        s.upsert_session(&row("s2", None)).await.unwrap();
        s.index_text("s1", 1, "user", 10, "please refactor the <b>parser</b> module").await.unwrap();
        s.index_text("s1", 5, "assistant", 20, "Refactoring done, parser is cleaner now").await.unwrap();
        s.index_text("s2", 1, "user", 30, "完全不同的话题：数据库迁移").await.unwrap();
        let hits = s.search("refactor", None, 10).await.unwrap();
        assert_eq!(hits.len(), 2, "{hits:?}");
        assert!(hits.iter().all(|h| h.session_id == "s1"));
        assert!(hits[0].snippet.contains("<mark>"));
        assert!(!hits[0].snippet.contains("<b>"), "html must be escaped: {}", hits[0].snippet);
        assert_eq!(s.search("parser", Some("proj"), 10).await.unwrap().len(), 2);
        assert_eq!(s.search("parser", Some("other"), 10).await.unwrap().len(), 0);
        let cjk = s.search("数据库", None, 10).await.unwrap();
        assert_eq!(cjk.len(), 1);
        assert_eq!(cjk[0].session_id, "s2");
        assert!(cjk[0].snippet.contains("<mark>"));
        // 词中间的子串：FTS 没有命中，走 LIKE 兜底
        let mid = s.search("据库", None, 10).await.unwrap();
        assert_eq!(mid.len(), 1);
        assert!(mid[0].snippet.contains("<mark>据库</mark>"), "{}", mid[0].snippet);
        assert_eq!(s.search("\"", None, 10).await.unwrap().len(), 0);
        // 删除会话连带清 FTS 和事件
        s.append_event(&ev("s1", 1, Event::TextDone {})).await.unwrap();
        s.delete_session("s1").await.unwrap();
        assert!(s.search("parser", None, 10).await.unwrap().is_empty());
        assert!(s.events_after("s1", 0, 10).await.unwrap().is_empty());
        assert!(s.get_session("s1").await.unwrap().is_none());
    }

    /// 片段里去掉 `<mark>` / `</mark>` 之后不剩任何 HTML：没有 `<` `>`，每个 `&` 都是 `&amp;` `&lt;` `&gt;` 之一。
    fn assert_inert(snippet: &str) {
        let plain = snippet.replace("<mark>", "").replace("</mark>", "");
        assert!(!plain.contains('<') && !plain.contains('>'), "raw angle bracket: {snippet}");
        for (i, _) in plain.match_indices('&') {
            let rest = &plain[i..];
            assert!(
                rest.starts_with("&amp;") || rest.starts_with("&lt;") || rest.starts_with("&gt;"),
                "unescaped ampersand: {snippet}"
            );
        }
        assert_eq!(snippet.matches("<mark>").count(), snippet.matches("</mark>").count(), "{snippet}");
    }

    /// 片段只把命中词包进 `<mark>`；会话内容里的 HTML（含它自带的 `<mark>`）一律转义，既不能注入标签，也不能伪造高亮。
    #[tokio::test]
    async fn search_snippets_only_contain_the_mark_tags() {
        let (_d, s) = temp_store().await;
        s.upsert_session(&row("s1", None)).await.unwrap();
        s.index_text(
            "s1",
            1,
            "assistant",
            10,
            "run <script>alert(1)</script> & <img src=x onerror=alert(2)> for parser",
        )
        .await
        .unwrap();
        s.index_text("s1", 2, "assistant", 20, "the <mark>danger</mark> tag, A&B and &lt;b&gt; stay text")
            .await
            .unwrap();
        // 控制字符 \x01 / \x02 是 snippet() 的标记：正文里自带的不能变成 `<mark>`
        s.index_text("s1", 3, "user", 30, "ctrl\u{1}chars\u{2} then stuff").await.unwrap();
        s.index_text("s1", 4, "user", 40, "数据库<script>x</script>&迁移").await.unwrap();

        // MATCH 路径
        let hits = s.search("parser", None, 10).await.unwrap();
        assert_eq!(hits.len(), 1);
        assert_inert(&hits[0].snippet);
        assert!(hits[0].snippet.contains("&lt;script&gt;alert(1)&lt;/script&gt; &amp; &lt;img"), "{}", hits[0].snippet);
        assert!(hits[0].snippet.contains("<mark>parser</mark>"), "{}", hits[0].snippet);

        let hits = s.search("danger", None, 10).await.unwrap();
        assert_eq!(hits.len(), 1);
        assert_inert(&hits[0].snippet);
        // 正文自带的 <mark> 被转义，真正的高亮只有命中词那一对
        assert!(hits[0].snippet.contains("&lt;mark&gt;<mark>danger</mark>&lt;/mark&gt;"), "{}", hits[0].snippet);
        assert_eq!(hits[0].snippet.matches("<mark>").count(), 1);
        // 已经长得像实体的文字也被再转义一次，客户端解一层就还原
        let hits = s.search("stay", None, 10).await.unwrap();
        assert_inert(&hits[0].snippet);
        assert!(hits[0].snippet.contains("A&amp;B and &amp;lt;b&amp;gt;"), "{}", hits[0].snippet);

        let hits = s.search("stuff", None, 10).await.unwrap();
        assert_eq!(hits.len(), 1);
        assert_inert(&hits[0].snippet);
        assert!(hits[0].snippet.contains("ctrlchars then <mark>stuff</mark>"), "{}", hits[0].snippet);

        // LIKE 兜底路径（词中间的子串，FTS 没有命中）
        let hits = s.search("据库", None, 10).await.unwrap();
        assert_eq!(hits.len(), 1);
        assert_inert(&hits[0].snippet);
        assert!(
            hits[0].snippet.contains("<mark>据库</mark>&lt;script&gt;x&lt;/script&gt;&amp;迁移"),
            "{}",
            hits[0].snippet
        );
    }

    fn wt_row(id: &str, session: Option<&str>) -> WorktreeRow {
        WorktreeRow {
            flow_lane: None,
            run_id: None,
            id: id.into(),
            project_loc: Some("folder:proj#1:2".into()),
            project: "proj".into(),
            rel_path: format!(".anycon/worktrees/{id}"),
            branch: format!("anycon/{id}"),
            base: "refs/remotes/origin/main".into(),
            base_display: "origin/main".into(),
            base_sha: "abc123".into(),
            start_sha: None,
            session_id: session.map(String::from),
            state: WorktreeState::Creating,
            identity: None,
            git_pointer: None,
            created_ms: 7,
        }
    }

    #[tokio::test]
    async fn worktrees_are_stored_with_the_session_and_keep_their_identity() {
        let (_d, s) = temp_store().await;
        assert!(s.list_worktrees().await.unwrap().is_empty());
        let mut sess = row("s1", Some("proj"));
        let w = wt_row("wt_a", Some("s1"));
        sess.worktree_id = Some(w.id.clone());
        s.insert_session_with_worktree(&sess, &w).await.unwrap();
        assert_eq!(s.get_session("s1").await.unwrap().unwrap().worktree_id.as_deref(), Some("wt_a"));
        assert_eq!(s.get_worktree("wt_a").await.unwrap().unwrap(), w);
        // 建好之后记下 (dev, ino)，状态改了；大的 inode 号也原样回来
        let mut done = w.clone();
        done.state = WorktreeState::Active;
        done.identity = Some((16777230, u64::MAX - 5));
        done.git_pointer = Some("gitdir: {project}/.git/worktrees/wt_a".into());
        s.upsert_worktree(&done).await.unwrap();
        assert_eq!(s.get_worktree("wt_a").await.unwrap().unwrap(), done);
        // 会话删了之后行可以留着（session_id 置空）
        done.session_id = None;
        done.state = WorktreeState::Kept;
        s.upsert_worktree(&done).await.unwrap();
        s.upsert_worktree(&wt_row("wt_b", None)).await.unwrap();
        let all = s.list_worktrees().await.unwrap();
        assert_eq!(all.iter().map(|w| w.id.as_str()).collect::<Vec<_>>(), vec!["wt_a", "wt_b"]);
        assert_eq!(all[0].state, WorktreeState::Kept);
        assert!(s.delete_worktree("wt_a").await.unwrap());
        assert!(!s.delete_worktree("wt_a").await.unwrap());
        assert!(s.get_worktree("wt_a").await.unwrap().is_none());
        // 每个状态都能往返
        for st in [
            WorktreeState::Creating,
            WorktreeState::Active,
            WorktreeState::Kept,
            WorktreeState::Removed,
            WorktreeState::Missing,
            WorktreeState::Failed,
        ] {
            assert_eq!(parse_worktree_state(worktree_state_str(st)), st);
        }
    }

    #[tokio::test]
    async fn failed_blob_binding_rolls_back_the_session_and_worktree_reservation() {
        let (_d, s) = temp_store().await;
        let mut sess = row("s1", Some("proj"));
        let w = wt_row("wt_a", Some("s1"));
        sess.worktree_id = Some(w.id.clone());
        let missing = "expired-blob".to_owned();
        let failure = s.insert_session_with_resources(&sess, Some(&w), std::slice::from_ref(&missing)).await.unwrap();
        assert_eq!(failure, Some(missing));
        assert!(s.get_session(&sess.id).await.unwrap().is_none());
        assert!(s.list_worktrees().await.unwrap().is_empty());
        assert_eq!(s.insert_session_with_resources(&sess, Some(&w), &[]).await.unwrap(), None);
    }

    #[tokio::test]
    async fn linked_projects_table_enforces_unique_name_and_path() {
        let (_d, s) = temp_store().await;
        assert!(s.list_linked().await.unwrap().is_empty());
        let a = LinkedRow { name: "a".into(), path: "/x/a".into(), created_ms: 5 };
        s.insert_linked(&a).await.unwrap();
        s.insert_linked(&LinkedRow { name: "b".into(), path: "/x/b".into(), created_ms: 6 }).await.unwrap();
        assert!(s
            .insert_linked(&LinkedRow { name: "a".into(), path: "/x/other".into(), created_ms: 7 })
            .await
            .is_err());
        assert!(s.insert_linked(&LinkedRow { name: "c".into(), path: "/x/a".into(), created_ms: 7 }).await.is_err());
        assert_eq!(s.list_linked().await.unwrap().len(), 2);
        assert!(s.rename_linked("a", "z").await.unwrap());
        assert!(!s.rename_linked("a", "y").await.unwrap());
        let names: Vec<String> = s.list_linked().await.unwrap().into_iter().map(|r| r.name).collect();
        assert_eq!(names, vec!["b".to_string(), "z".to_string()]);
        assert!(s.delete_linked("z").await.unwrap());
        assert!(!s.delete_linked("z").await.unwrap());
        assert_eq!(
            s.list_linked().await.unwrap(),
            vec![LinkedRow { name: "b".into(), path: "/x/b".into(), created_ms: 6 }]
        );
    }

    #[tokio::test]
    async fn turns_peers_audit_jobs_kv() {
        let (_d, s) = temp_store().await;
        s.upsert_session(&row("s1", None)).await.unwrap();
        s.append_event(&ev(
            "s1",
            1,
            Event::UserMessage {
                message_id: "m1".into(),
                content: "x".into(),
                by_device: "d".into(),
                attachments: vec![],
            },
        ))
        .await
        .unwrap();
        s.turn_start("s1", 1, "m1", 100).await.unwrap();
        assert_eq!(s.turn_of_message("s1", "m1").await.unwrap(), Some(1));
        s.turn_end("s1", 1, 200, "completed", Some(&serde_json::json!({"x": 1}))).await.unwrap();

        let p = PeerRow {
            device_id: "d1".into(),
            pubkey: [7u8; 32],
            name: "phone".into(),
            kind: DeviceKind::Web,
            paired_at_ms: 5,
            last_seen_ms: None,
        };
        s.upsert_peer(&p).await.unwrap();
        s.touch_peer("d1", 99).await.unwrap();
        let peers = s.list_peers().await.unwrap();
        assert_eq!(peers.len(), 1);
        assert_eq!(peers[0].pubkey, [7u8; 32]);
        assert_eq!(peers[0].last_seen_ms, Some(99));
        s.delete_peer("d1").await.unwrap();
        assert!(s.list_peers().await.unwrap().is_empty());

        for i in 0..5u64 {
            s.insert_audit(&AuditEntry {
                ts_ms: 100 + i,
                device_id: if i % 2 == 0 { "a".into() } else { "b".into() },
                device_name: "n".into(),
                action: "session.create".into(),
                target: Some("t".into()),
                detail: serde_json::json!({"i": i}),
            })
            .await
            .unwrap();
        }
        let all = s.query_audit(None, None, 100).await.unwrap();
        assert_eq!(all.len(), 5);
        assert_eq!(all[0].ts_ms, 104);
        assert_eq!(s.query_audit(Some(102), Some("a"), 100).await.unwrap().len(), 2);
        assert_eq!(s.query_audit(None, None, 2).await.unwrap().len(), 2);
        assert_eq!(s.prune_audit(103).await.unwrap(), 3);

        let j = JobRow {
            id: "j1".into(),
            kind: "clone".into(),
            target: Some("x".into()),
            status: "running".into(),
            error: None,
            started_ms: 1,
            ended_ms: None,
        };
        s.upsert_job(&j).await.unwrap();
        assert_eq!(s.jobs_fail_running(50).await.unwrap(), 1);
        assert_eq!(s.get_job("j1").await.unwrap().unwrap().status, "failed");

        assert_eq!(s.kv_get("schema").await.unwrap(), None);
        s.kv_set("schema", "1").await.unwrap();
        s.kv_set("schema", "2").await.unwrap();
        assert_eq!(s.kv_get("schema").await.unwrap().as_deref(), Some("2"));
        assert!(s.db_bytes() > 0);
    }

    fn ticket(id: &str, label: &str, port: u16, device: &str, created: u64, expires: u64) -> PreviewTicketRow {
        PreviewTicketRow {
            ticket_id: id.into(),
            label: label.into(),
            port,
            dir: None,
            psk: "ab".repeat(32),
            device_id: device.into(),
            session_id: Some("sess_1".into()),
            created_at_ms: created,
            expires_at_ms: expires,
        }
    }

    #[tokio::test]
    async fn preview_labels_are_fixed_per_port_and_tickets_roundtrip() {
        let (_d, s) = temp_store().await;
        assert_eq!(s.preview_label_get(3000).await.unwrap(), None);
        assert_eq!(s.preview_label_ensure(3000, "aaaa", 1).await.unwrap(), "aaaa");
        // 第二次登记同一个端口：保持第一个 label
        assert_eq!(s.preview_label_ensure(3000, "bbbb", 2).await.unwrap(), "aaaa");
        assert_eq!(s.preview_label_get(3000).await.unwrap().as_deref(), Some("aaaa"));
        // label 撞了别的端口的：不会悄悄返回一个没存下来的 label
        assert!(s.preview_label_ensure(3001, "aaaa", 3).await.is_err());
        assert_eq!(s.preview_label_get(3001).await.unwrap(), None);

        s.preview_ticket_insert(&ticket("t1", "aaaa", 3000, "d1", 10, 1000)).await.unwrap();
        s.preview_ticket_insert(&ticket("t2", "aaaa", 3000, "d2", 20, 2000)).await.unwrap();
        s.preview_ticket_insert(&ticket("t3", "cccc", 4000, "d1", 30, 50)).await.unwrap();
        let t1 = s.preview_ticket_get("t1").await.unwrap().unwrap();
        assert_eq!((t1.label.as_str(), t1.port, t1.session_id.as_deref()), ("aaaa", 3000, Some("sess_1")));
        assert_eq!(s.preview_ticket_get("nope").await.unwrap(), None);
        // 未过期的，按签发时间
        let live: Vec<String> = s.preview_tickets_live(100).await.unwrap().into_iter().map(|t| t.ticket_id).collect();
        assert_eq!(live, ["t1", "t2"]);
        let d1: Vec<String> =
            s.preview_tickets_of_device("d1", 0).await.unwrap().into_iter().map(|t| t.ticket_id).collect();
        assert_eq!(d1, ["t1", "t3"]);
        assert_eq!(s.preview_ticket_latest("d1", 3000, 100).await.unwrap().unwrap().ticket_id, "t1");
        assert_eq!(s.preview_ticket_latest("d1", 4000, 100).await.unwrap(), None, "expired");
        // 过期的清掉
        assert_eq!(s.preview_tickets_delete_expired(100).await.unwrap(), 1);
        assert_eq!(s.preview_ticket_get("t3").await.unwrap(), None);
        // 按设备 / label 删
        assert_eq!(s.preview_tickets_delete_device("d2").await.unwrap(), ["t2"]);
        assert_eq!(s.preview_tickets_delete_label("aaaa").await.unwrap(), ["t1"]);
        assert!(s.preview_tickets_live(0).await.unwrap().is_empty());
        assert!(!s.preview_ticket_delete("t1").await.unwrap());
        // 票据没了，label 还在
        assert_eq!(s.preview_label_get(3000).await.unwrap().as_deref(), Some("aaaa"));
        // Debug 不带票据 id 和密钥
        let dbg = format!("{:?}", ticket("secret-id", "aaaa", 1, "d", 0, 0));
        assert!(!dbg.contains("secret-id") && !dbg.contains(&"ab".repeat(32)));
    }

    #[tokio::test]
    async fn preview_dir_labels_and_dir_tickets_are_kept_apart_from_ports() {
        let (_d, s) = temp_store().await;
        assert_eq!(s.preview_dir_label_get("web").await.unwrap(), None);
        assert_eq!(s.preview_dir_label_ensure("web", "dddd", 1).await.unwrap(), "dddd");
        assert_eq!(s.preview_dir_label_ensure("web", "eeee", 2).await.unwrap(), "dddd");
        assert!(s.preview_dir_label_ensure(".scratch", "dddd", 3).await.is_err(), "a label belongs to one dir");
        // 端口和目录各有各的 label 表
        assert_eq!(s.preview_label_get(0).await.unwrap(), None);

        let mut dir = ticket("t1", "dddd", 0, "d1", 10, 1000);
        dir.dir = Some("web".into());
        s.preview_ticket_insert(&dir).await.unwrap();
        s.preview_ticket_insert(&ticket("t2", "pppp", 3000, "d1", 20, 1000)).await.unwrap();
        let back = s.preview_ticket_get("t1").await.unwrap().unwrap();
        assert_eq!((back.port, back.dir.as_deref()), (0, Some("web")));
        assert_eq!(s.preview_ticket_get("t2").await.unwrap().unwrap().dir, None);
        assert_eq!(s.preview_ticket_latest_dir("d1", "web", 100).await.unwrap().unwrap().ticket_id, "t1");
        assert_eq!(s.preview_ticket_latest_dir("d1", "other", 100).await.unwrap(), None);
        assert_eq!(s.preview_ticket_latest_dir("d2", "web", 100).await.unwrap(), None);
        // 端口 0 的查询不会拿到目录票据
        assert_eq!(s.preview_ticket_latest("d1", 0, 100).await.unwrap(), None);
        assert_eq!(s.preview_ticket_latest_dir("d1", "web", 1000).await.unwrap(), None, "expired");
    }
}
