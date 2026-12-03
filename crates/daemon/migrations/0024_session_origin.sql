-- 创建这个会话的会话 id（session.create 的 origin_session）；那个会话删除后原样留着。旧会话没有数据，不回填。
ALTER TABLE sessions ADD COLUMN origin_session TEXT;
