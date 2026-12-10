-- 流程定义（docs/spec/daemon.md § 29.13）：只有人保存的；内置模板在代码里。
-- `name` 和 `definition` 是用户内容，不进日志，不进审计。`definition` 是 JSON：`format`、`roles`、`body`。
CREATE TABLE flows (
    id          TEXT PRIMARY KEY,
    name        TEXT NOT NULL,
    definition  TEXT NOT NULL,
    created_ms  INTEGER NOT NULL,
    updated_ms  INTEGER NOT NULL
);

-- `flow.list` 按 `updated_ms` 从新到旧。
CREATE INDEX flows_updated ON flows (updated_ms DESC, id);
