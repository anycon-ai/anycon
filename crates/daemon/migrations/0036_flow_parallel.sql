-- 并行车道（docs/spec/daemon.md § 30.21）。原执行行原样保留，新字段为空。
ALTER TABLE flow_execs RENAME TO flow_execs_parallel_old;

CREATE TABLE flow_execs (
    run_id           TEXT NOT NULL,
    seq              INTEGER NOT NULL,
    node             TEXT NOT NULL,
    kind             TEXT NOT NULL CHECK (kind IN ('agent', 'gate', 'check', 'judge', 'choice', 'merge')),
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
    branch           INTEGER,
    lane             INTEGER,
    "merge"          TEXT,
    PRIMARY KEY (run_id, seq)
);

-- 新列在末尾，原有记录没有车道和合并信息。
INSERT INTO flow_execs SELECT *, NULL, NULL FROM flow_execs_parallel_old;
DROP TABLE flow_execs_parallel_old;

-- 今天的派发次数：agent 和开过会话的 merge。
CREATE INDEX flow_execs_started ON flow_execs (kind, started_ms);
-- 在跑的会话数：只有没结束的执行进索引。
CREATE INDEX flow_execs_active ON flow_execs (status) WHERE status IN ('running','waiting');


CREATE TABLE flow_lanes (
    run_id TEXT NOT NULL,
    no INTEGER NOT NULL,
    node TEXT NOT NULL,
    at TEXT NOT NULL,
    idx INTEGER NOT NULL,
    parent INTEGER,
    status TEXT NOT NULL CHECK(status IN ('running','done','merging','conflict','merged','dropped')),
    fork_sha TEXT NOT NULL,
    worktree_id TEXT,
    merge_seq INTEGER,
    created_ms INTEGER NOT NULL,
    finished_ms INTEGER,
    PRIMARY KEY(run_id, no)
);
ALTER TABLE worktrees ADD COLUMN flow_lane INTEGER;

-- 根 worktree 仍然只有一个，每条车道各有一个；同一运行不再只有一条 worktree 记录。
DROP INDEX worktrees_run;
CREATE UNIQUE INDEX worktrees_run ON worktrees(run_id) WHERE run_id IS NOT NULL AND flow_lane IS NULL;
CREATE UNIQUE INDEX worktrees_run_lane ON worktrees(run_id, flow_lane) WHERE run_id IS NOT NULL AND flow_lane IS NOT NULL;

-- 读取运行时只列尚未合并的车道，避免扫描终态历史。
CREATE INDEX flow_lanes_pending ON flow_lanes(run_id,no) WHERE status NOT IN ('merged','dropped');
