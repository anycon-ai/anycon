-- 分叉历史的引用随会话保留，待分叉的 agent 句柄只保存到首次拉起成功。
ALTER TABLE sessions ADD COLUMN forked_from TEXT;
ALTER TABLE sessions ADD COLUMN pending_fork TEXT;
