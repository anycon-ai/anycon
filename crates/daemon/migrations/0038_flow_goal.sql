-- 运行开始时清单项的标题和正文（docs/spec/daemon.md § 30.6、§ 30.13）：JSON，`title`、`body`。运行里读清单项文字的
-- 地方都用它，运行期间改了清单项，后面的步骤拿到的目标不变。用户内容，不进日志和审计。升级前开始的运行是 NULL，
-- 读当前的清单项。
ALTER TABLE flow_runs ADD COLUMN goal TEXT;
