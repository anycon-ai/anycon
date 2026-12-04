-- 每一轮结束时的分叉点：这一轮结束时的续接句柄和 turn_done 的 seq（docs/spec/daemon.md § 7.8，`session.fork` 的 `at_turn`）。
CREATE TABLE session_fork_points (
  session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
  turn_id INTEGER NOT NULL,
  seq INTEGER NOT NULL,
  agent_session_id TEXT NOT NULL,
  launch_args TEXT NOT NULL,
  PRIMARY KEY (session_id, turn_id)
) WITHOUT ROWID;
