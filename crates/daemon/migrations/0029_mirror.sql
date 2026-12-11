CREATE TABLE mirror_scopes (
    requester TEXT PRIMARY KEY,
    paused INTEGER NOT NULL,
    agents TEXT NOT NULL,
    models TEXT NOT NULL,
    max_runs INTEGER NOT NULL,
    daily_turns INTEGER NOT NULL,
    updated_ms INTEGER NOT NULL
);

CREATE TABLE mirror_runs (
    run_id TEXT PRIMARY KEY,
    requester TEXT NOT NULL,
    agent TEXT NOT NULL,
    resume TEXT,
    created_ms INTEGER NOT NULL,
    last_used_ms INTEGER NOT NULL
);

CREATE INDEX mirror_runs_requester ON mirror_runs(requester);

CREATE TABLE mirror_turns (
    requester TEXT NOT NULL,
    day_ms INTEGER NOT NULL,
    turns INTEGER NOT NULL,
    PRIMARY KEY(requester, day_ms)
);
