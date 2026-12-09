-- 流程运行的执行（docs/spec/daemon.md § 28）：会话属于运行的哪一步，运行有自己的 worktree。
-- 会话上的三列只在插入时写，之后不改；导出不带，导入留空。三列都是标识，不含内容。
ALTER TABLE sessions ADD COLUMN flow_run_id TEXT;
ALTER TABLE sessions ADD COLUMN flow_seq INTEGER;
ALTER TABLE sessions ADD COLUMN flow_node TEXT;
-- 运行自己的 worktree：没有会话归属（`session_id` 为空），`run_id` 指向 `flow_runs.id`。
ALTER TABLE worktrees ADD COLUMN run_id TEXT;

CREATE INDEX sessions_flow_run ON sessions (flow_run_id) WHERE flow_run_id IS NOT NULL;
-- 一次运行最多一个 worktree：数据库层面的规则。
CREATE UNIQUE INDEX worktrees_run ON worktrees (run_id) WHERE run_id IS NOT NULL;
