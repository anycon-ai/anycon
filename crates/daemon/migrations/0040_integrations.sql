CREATE TABLE integration_plugins (
    id TEXT PRIMARY KEY,
    manifest TEXT NOT NULL,
    digest TEXT NOT NULL
);

CREATE TABLE integration_connections (
    id TEXT PRIMARY KEY,
    plugin_id TEXT NOT NULL,
    label TEXT NOT NULL,
    capabilities TEXT NOT NULL,
    config TEXT NOT NULL,
    revision TEXT NOT NULL,
    path TEXT NOT NULL UNIQUE,
    enabled INTEGER NOT NULL,
    cursor TEXT,
    account_id TEXT,
    mode TEXT NOT NULL DEFAULT 'local',
    terms TEXT,
    condition TEXT NOT NULL DEFAULT 'starting',
    stale_hosted_events INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE integration_routes (
    connection_id TEXT PRIMARY KEY,
    route_id TEXT NOT NULL UNIQUE
);

CREATE TABLE integration_rules (
    id TEXT PRIMARY KEY,
    source_id TEXT,
    target_id TEXT,
    rule TEXT NOT NULL
);

CREATE TABLE integration_seen (
    connection_id TEXT NOT NULL,
    event_key TEXT NOT NULL,
    received_at_ms INTEGER NOT NULL,
    PRIMARY KEY (connection_id, event_key)
);
CREATE INDEX integration_seen_age ON integration_seen(received_at_ms);

CREATE TABLE integration_inbox (
    id TEXT PRIMARY KEY,
    connection_id TEXT NOT NULL,
    revision TEXT NOT NULL,
    event TEXT NOT NULL,
    text TEXT,
    sender TEXT,
    source TEXT NOT NULL,
    reply_ref TEXT,
    received_at_ms INTEGER NOT NULL,
    todo_id TEXT
);
CREATE INDEX integration_inbox_age ON integration_inbox(received_at_ms);
CREATE UNIQUE INDEX integration_inbox_todo ON integration_inbox(todo_id) WHERE todo_id IS NOT NULL;

CREATE TABLE integration_deliveries (
    id TEXT PRIMARY KEY,
    event_key TEXT NOT NULL UNIQUE,
    connection_id TEXT NOT NULL,
    revision TEXT NOT NULL,
    authorization TEXT,
    authorization_scope TEXT,
    inbox_id TEXT,
    notice TEXT,
    text TEXT,
    target TEXT,
    reply_ref TEXT,
    state TEXT NOT NULL,
    attempts INTEGER NOT NULL DEFAULT 0,
    created_at_ms INTEGER NOT NULL,
    next_at_ms INTEGER NOT NULL
);
CREATE INDEX integration_delivery_ready ON integration_deliveries(state, next_at_ms);
CREATE INDEX integration_delivery_age ON integration_deliveries(created_at_ms);

CREATE TABLE integration_authorization (
    source_id TEXT PRIMARY KEY,
    revision TEXT NOT NULL
);
CREATE UNIQUE INDEX integration_account ON integration_connections(plugin_id, account_id) WHERE account_id IS NOT NULL;
CREATE INDEX integration_delivery_connection ON integration_deliveries(connection_id, state);
