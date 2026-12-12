-- 镜像连接的信任开关（docs/spec/daemon.md § 29.14）：B 的主人是否信任这条连接上 A 的 agent 自带的审查器。
-- 缺省关。`mirror.unlink` 删掉整行，所以重新建立的连接回到关。
ALTER TABLE mirror_links ADD COLUMN trust_reviewer INTEGER NOT NULL DEFAULT 0;
