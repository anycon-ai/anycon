-- Webhook 公网入口登记。HTTP 路径和平台验证凭据仅在节点与独立接收服务之间传递。
CREATE TABLE webhook_routes (
    id            TEXT PRIMARY KEY,
    account_id    TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    node_id       TEXT NOT NULL REFERENCES devices(id) ON DELETE CASCADE,
    mode          TEXT NOT NULL CHECK (mode IN ('hosted', 'passthrough')),
    hostname      TEXT,
    bearer_hash   TEXT NOT NULL,
    ticket_hash   TEXT,
    ticket_until_ms INTEGER,
    created_at_ms INTEGER NOT NULL,
    revoked_at_ms INTEGER,
    CHECK ((mode = 'passthrough') = (hostname IS NOT NULL))
);
CREATE INDEX idx_webhook_routes_account ON webhook_routes (account_id);
CREATE INDEX idx_webhook_routes_node ON webhook_routes (node_id, created_at_ms);
CREATE UNIQUE INDEX idx_webhook_routes_live_hostname ON webhook_routes (hostname) WHERE revoked_at_ms IS NULL;
-- 同一节点可重新登记原域名。摘要不保留明文归属，账号删除后仍拒绝转给其他节点。
CREATE TABLE webhook_hostname_tombstones (hostname_hash TEXT PRIMARY KEY, owner_hash TEXT NOT NULL);
