-- 管理员的账号处置（docs/spec/hub.md § 2.7、§ 7.1，ADR-67），Postgres 版，和 ../sqlite/0006_account_admin.sql 一一对应。
-- 全部是元数据。

-- 停用：三列都可空，`suspended_at_ms` 非空 = 被停用。账号的其余数据（设备、配对、身份、审计）不动。
--   - suspended_by：操作者的账号 id。不设外键：操作者的账号以后被删了，这一行照样留着；
--   - suspend_note：管理员写给管理员看的备注（≤ 500 个字符，应用层限制），不给被停用的用户看，不进日志和审计。
ALTER TABLE accounts ADD COLUMN suspended_at_ms BIGINT;
ALTER TABLE accounts ADD COLUMN suspended_by TEXT;
ALTER TABLE accounts ADD COLUMN suspend_note TEXT;

-- 单独配额：每一项空 = 用全局默认（`ANYCON_QUOTA_*`）。四项全空时应用层删掉这一行，所以有行就至少有一项。
-- 随账号级联删除。`updated_by` 是操作者的账号 id，同样不设外键。
CREATE TABLE account_quotas (
    account_id     TEXT PRIMARY KEY REFERENCES accounts(id) ON DELETE CASCADE,
    devices        INTEGER,
    daemons        INTEGER,
    connections    INTEGER,
    daily_pairings INTEGER,
    updated_at_ms  BIGINT NOT NULL,
    updated_by     TEXT NOT NULL
);
