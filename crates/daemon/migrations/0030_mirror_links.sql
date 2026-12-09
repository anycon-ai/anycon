CREATE TABLE mirror_links (
    node_id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    fingerprint TEXT NOT NULL,
    paired_ms INTEGER NOT NULL,
    status TEXT,
    status_ms INTEGER
);
