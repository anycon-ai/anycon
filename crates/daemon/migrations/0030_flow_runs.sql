-- 流程运行（docs/spec/daemon.md § 29.13）。`definition`、`flow_execs.outputs / draft / report` 是用户内容或会话内容，
-- 不进日志，不进审计。运行和它的执行记录跟着清单项：删这一项时一起删。
CREATE TABLE flow_runs (
    id            TEXT PRIMARY KEY,
    todo_id       TEXT NOT NULL,
    flow_id       TEXT NOT NULL,
    flow_name     TEXT NOT NULL,
    project       TEXT NOT NULL,
    -- 规范化之后的 base、给人看的写法、解析出的提交
    base          TEXT NOT NULL,
    base_display  TEXT NOT NULL,
    base_sha      TEXT NOT NULL,
    -- 开始时的快照：JSON，`format`、`roles`、`body`
    definition    TEXT NOT NULL,
    -- 开始时解析好的角色：JSON
    roles         TEXT NOT NULL,
    status        TEXT NOT NULL,
    pause         TEXT,
    limits        TEXT NOT NULL,
    dispatches    INTEGER NOT NULL DEFAULT 0,
    -- 人在恢复时给的东西：JSON，不在线路上
    overrides     TEXT NOT NULL DEFAULT '{}',
    worktree_id   TEXT,
    last_seq      INTEGER NOT NULL DEFAULT 0,
    started_by    TEXT NOT NULL,
    started_ms    INTEGER NOT NULL,
    finished_ms   INTEGER
);

CREATE INDEX flow_runs_todo ON flow_runs (todo_id, started_ms, id);
CREATE INDEX flow_runs_status ON flow_runs (status);
-- 一项上同一时刻最多一次没结束的运行：`flow.start` 在清单的锁里检查，这条索引是兜底。
CREATE UNIQUE INDEX flow_runs_one_active ON flow_runs (todo_id) WHERE status IN ('running','waiting','paused');
CREATE INDEX flow_runs_started ON flow_runs (started_ms DESC, id DESC);

CREATE TABLE flow_execs (
    run_id           TEXT NOT NULL,
    seq              INTEGER NOT NULL,
    node             TEXT NOT NULL,
    -- `agent` 或 `gate`：今天的派发次数和在跑的会话数只数 agent 的执行
    kind             TEXT NOT NULL CHECK (kind IN ('agent', 'gate')),
    at               TEXT NOT NULL DEFAULT '[]',
    attempt          INTEGER NOT NULL DEFAULT 1,
    status           TEXT NOT NULL,
    session_id       TEXT,
    input_sha        TEXT,
    output_sha       TEXT,
    outputs          TEXT,
    draft            TEXT,
    report           TEXT,
    report_truncated INTEGER NOT NULL DEFAULT 0,
    error            TEXT,
    decided_by       TEXT,
    reprompted       INTEGER NOT NULL DEFAULT 0,
    limit_hits       INTEGER NOT NULL DEFAULT 0,
    started_ms       INTEGER NOT NULL,
    finished_ms      INTEGER,
    PRIMARY KEY (run_id, seq)
);

-- 今天的派发次数：今天开始的 agent 执行数。
CREATE INDEX flow_execs_started ON flow_execs (kind, started_ms);
-- 在跑的会话数：只有没结束的执行进索引。
CREATE INDEX flow_execs_active ON flow_execs (status) WHERE status IN ('running','waiting');

-- 节点上流程的设置：最多一行，没有行就是缺省值。
CREATE TABLE flow_config (
    id               INTEGER PRIMARY KEY CHECK (id = 1),
    paused           INTEGER NOT NULL DEFAULT 0,
    daily_dispatches INTEGER NOT NULL DEFAULT 100,
    max_sessions     INTEGER NOT NULL DEFAULT 2
);
