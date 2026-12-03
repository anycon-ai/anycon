-- 节点口令兼作「主人确认」：放宽类的远程配置改动要带上口令（docs/spec/daemon.md § 3）。
-- `trusted`：口令是在节点本机设的（`anycon passwd`）。已有的行来历不明，按不可信处理（0）；远程设的口令也是 0。
-- `owner_failures` / `owner_next_allowed_at_ms`：主人确认连续输错的次数和退避结束时间，和接入用的 `failures` /
-- `next_allowed_at_ms` 分开计——后者可以被 `node.set_enroll_enabled { password: true }` 远程清零，这两个不行。
-- 只在确认成功或本机重设口令时清零；清除口令（删行）时一并没了。
ALTER TABLE enroll_password ADD COLUMN trusted INTEGER NOT NULL DEFAULT 0;
ALTER TABLE enroll_password ADD COLUMN owner_failures INTEGER NOT NULL DEFAULT 0;
ALTER TABLE enroll_password ADD COLUMN owner_next_allowed_at_ms INTEGER NOT NULL DEFAULT 0;
