-- 尚未确认送达的用户消息。重启时转成事件流里的送达不确定标记。
CREATE TABLE pending_message_deliveries (
  session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
  message_id TEXT NOT NULL,
  seq INTEGER NOT NULL,
  PRIMARY KEY (session_id, message_id)
) WITHOUT ROWID;
