ALTER TABLE sessions ADD COLUMN imported_from TEXT;
CREATE INDEX sessions_agent_session_idx ON sessions(agent, agent_session_id) WHERE agent_session_id IS NOT NULL;
