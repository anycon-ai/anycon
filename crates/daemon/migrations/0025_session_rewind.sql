ALTER TABLE sessions ADD COLUMN pending_rewind TEXT;

CREATE TABLE session_rewind_points (
    session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    message_id TEXT NOT NULL,
    agent_session_id TEXT NOT NULL,
    position TEXT NOT NULL,
    PRIMARY KEY (session_id, message_id)
);
