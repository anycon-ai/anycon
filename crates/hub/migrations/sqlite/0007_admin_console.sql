-- 管理控制台（docs/spec/hub.md § 2.4、§ 8、§ 9，ADR-68）：账号最近在线的冗余列、审计的操作者列和索引、采样表。
-- 全部是元数据，没有任何会话内容；`hub_samples` 只有总量，没有账号、设备和 IP。

-- 账号最近一次被看到的时间：它名下任一设备的 `devices.last_seen_ms` 的最大值，0 = 从没被看到过。
-- 写 `devices.last_seen_ms` 的地方一起更新它（只增不减）。按它排序要翻页，翻页要索引，所以冗余存一列。
-- 回填用已有设备（包括已吊销的）的最大值。
ALTER TABLE accounts ADD COLUMN last_seen_ms INTEGER NOT NULL DEFAULT 0;
UPDATE accounts SET last_seen_ms = COALESCE(
    (SELECT MAX(d.last_seen_ms) FROM devices d WHERE d.account_id = accounts.id), 0);
CREATE INDEX idx_accounts_last_seen ON accounts(last_seen_ms, id);
-- 账号列表的缺省排序（创建时间）也是 keyset 分页。
CREATE INDEX idx_accounts_created ON accounts(created_at_ms, id);

-- 管理员对别的账号做的操作写入操作者的账号 id（`detail.by` 照旧保留）。不设外键，升级之前的行不回填（是空的）。
ALTER TABLE hub_audit ADD COLUMN actor_id TEXT;
CREATE INDEX idx_hub_audit_account ON hub_audit(account_id, id);
CREATE INDEX idx_hub_audit_event ON hub_audit(event, id);
CREATE INDEX idx_hub_audit_actor ON hub_audit(actor_id, id) WHERE actor_id IS NOT NULL;

-- 每 5 分钟一行（对齐到整 5 分钟，`ts_ms` 是那个整点），保留 30 天。
--   - online_* / connections / previews：采样那一刻 hub 内存里的在线计数；
--   - accounts / devices：库里的账号数、未吊销的设备数；
--   - 其余：hub 进程里各计数器在上一行之后的增量（hub 重启后从零算起）。
CREATE TABLE hub_samples (
    ts_ms                 INTEGER PRIMARY KEY,
    online_accounts       INTEGER NOT NULL,
    online_devices        INTEGER NOT NULL,
    online_daemons        INTEGER NOT NULL,
    online_clients        INTEGER NOT NULL,
    connections           INTEGER NOT NULL,
    previews              INTEGER NOT NULL,
    accounts              INTEGER NOT NULL,
    devices               INTEGER NOT NULL,
    login_ok              INTEGER NOT NULL,
    login_fail            INTEGER NOT NULL,
    accounts_created      INTEGER NOT NULL,
    ws_auth_fail          INTEGER NOT NULL,
    rate_limited          INTEGER NOT NULL,
    quota_rejected        INTEGER NOT NULL,
    envelopes_forwarded   INTEGER NOT NULL,
    envelopes_undelivered INTEGER NOT NULL,
    emails_sent           INTEGER NOT NULL,
    emails_failed         INTEGER NOT NULL,
    pushes_sent           INTEGER NOT NULL,
    pushes_failed         INTEGER NOT NULL
);
