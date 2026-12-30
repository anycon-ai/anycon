CREATE TABLE IF NOT EXISTS routes (
    id TEXT PRIMARY KEY,
    account_id TEXT NOT NULL,
    node_id TEXT NOT NULL,
    path_hash TEXT NOT NULL UNIQUE,
    config BLOB NOT NULL,
    draining INTEGER NOT NULL DEFAULT 0,
    last_ack_ms INTEGER,
    expired_events INTEGER NOT NULL DEFAULT 0,
    rejected_events INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS idx_routes_account ON routes (account_id);

CREATE TABLE IF NOT EXISTS deliveries (
    id TEXT PRIMARY KEY,
    route_id TEXT NOT NULL REFERENCES routes(id) ON DELETE CASCADE,
    received_at_ms INTEGER NOT NULL,
    expires_at_ms INTEGER NOT NULL,
    size_bytes INTEGER NOT NULL,
    ciphertext BLOB NOT NULL,
    lease TEXT,
    lease_holder TEXT,
    lease_until_ms INTEGER,
    quarantined INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS idx_deliveries_route ON deliveries (route_id, received_at_ms, id);
CREATE INDEX IF NOT EXISTS idx_deliveries_expiry ON deliveries (expires_at_ms);

CREATE TABLE IF NOT EXISTS seen (
    route_id TEXT NOT NULL REFERENCES routes(id) ON DELETE CASCADE,
    digest TEXT NOT NULL,
    expires_at_ms INTEGER NOT NULL,
    PRIMARY KEY (route_id, digest)
);
CREATE INDEX IF NOT EXISTS idx_seen_expiry ON seen (expires_at_ms);
