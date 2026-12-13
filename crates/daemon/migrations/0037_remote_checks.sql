-- 远程检查（docs/spec/daemon.md § 30.22）。
-- C 上：每条镜像连接的检查范围和两个上限；原有的范围什么检查都不开放。
ALTER TABLE mirror_scopes ADD COLUMN checks TEXT NOT NULL DEFAULT '[]';
ALTER TABLE mirror_scopes ADD COLUMN daily_checks INTEGER NOT NULL DEFAULT 20;
ALTER TABLE mirror_scopes ADD COLUMN max_checks INTEGER NOT NULL DEFAULT 1;

-- C 上接受过的检查：结束 24 小时后删掉，每台设备至多留 200 行。`output` 是内容，不进日志和审计。
CREATE TABLE mirror_checks (
    check_id    TEXT PRIMARY KEY,
    requester   TEXT NOT NULL,
    project     TEXT NOT NULL,
    name        TEXT NOT NULL,
    base_sha    TEXT NOT NULL,
    input_sha   TEXT NOT NULL,
    status      TEXT NOT NULL,
    result      TEXT,
    output      TEXT,
    exit        TEXT,
    error       TEXT,
    started_ms  INTEGER NOT NULL,
    finished_ms INTEGER
);
CREATE INDEX mirror_checks_requester ON mirror_checks(requester, finished_ms);

-- 每日次数单独计：上面的行会被清掉，不能拿来数。
CREATE TABLE mirror_check_days (
    requester TEXT NOT NULL,
    day_ms    INTEGER NOT NULL,
    checks    INTEGER NOT NULL,
    PRIMARY KEY (requester, day_ms)
);

-- B 上：运行里放到别的节点上的 `check` 步骤（JSON），和在别的节点上执行的那次执行记下的节点。
ALTER TABLE flow_runs ADD COLUMN checks TEXT;
ALTER TABLE flow_execs ADD COLUMN remote_node TEXT;
