-- 返工运行从哪里来、要改什么（docs/spec/daemon.md § 30.6「返工」、§ 30.13）：
-- JSON `{ run_id, sha, origin_sha, note }`。别的运行是 NULL。`note` 是人写的话，是用户内容：不进日志，不进审计。
ALTER TABLE flow_runs ADD COLUMN rework TEXT;
