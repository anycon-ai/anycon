-- 流程路由（docs/spec/daemon.md § 30.13）。重建表以放宽 kind 的约束。
ALTER TABLE flow_execs RENAME TO flow_execs_old;

CREATE TABLE flow_execs (
    run_id           TEXT NOT NULL,
    seq              INTEGER NOT NULL,
    node             TEXT NOT NULL,
    kind             TEXT NOT NULL CHECK (kind IN ('agent', 'gate', 'check', 'judge', 'choice')),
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
    PRIMARY KEY (run_id, seq)
);

-- 新列在末尾，原有记录没有分支序号。
INSERT INTO flow_execs SELECT *, NULL FROM flow_execs_old;
DROP TABLE flow_execs_old;

-- 今天的派发次数：今天开始的 agent 执行数。
CREATE INDEX flow_execs_started ON flow_execs (kind, started_ms);
-- 在跑的会话数：只有没结束的执行进索引。
CREATE INDEX flow_execs_active ON flow_execs (status) WHERE status IN ('running','waiting');

-- 命令行是 JSON 数组，按用户内容对待。
CREATE TABLE flow_checks (
    project    TEXT NOT NULL,
    name       TEXT NOT NULL,
    command    TEXT NOT NULL,
    timeout_ms INTEGER NOT NULL,
    updated_ms INTEGER NOT NULL,
    PRIMARY KEY (project, name)
);
