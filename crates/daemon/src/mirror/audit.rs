//! 将工作区工具的审计元数据写入 daemon 的会话审计。

use super::{AllowedBy, AuditRecord};
use crate::{audit::Audit, clients::Caller};

/// 记录一次工具执行或拒绝。会话 id 是审计目标。
#[async_trait::async_trait]
pub trait MirrorAudit: Send + Sync {
    /// 等待记录入库，再允许该轮结束。
    async fn record_tool(&self, session_id: &str, record: AuditRecord);
}

#[async_trait::async_trait]
impl MirrorAudit for Audit {
    async fn record_tool(&self, session_id: &str, record: AuditRecord) {
        let (allowed_by, device) = match record.allowed_by {
            Some(AllowedBy::Mode) => (Some("mode"), None),
            Some(AllowedBy::SessionRule) => (Some("session_rule"), None),
            Some(AllowedBy::Reviewer) => (Some("reviewer"), None),
            Some(AllowedBy::User(device)) => (Some("user"), Some(device)),
            None => (None, None),
        };
        let mut detail = serde_json::json!({
            "tool": record.tool, "category": record.category, "allowed_by": allowed_by
        });
        // 按规则拒绝的记录只记规则名，不记命令
        if let Some(rule) = record.rule {
            detail["rule"] = rule.into();
        }
        if let Some(id) = record.denied_by.or(device) {
            detail["by_device"] = id.into();
        }
        self.record(&Caller::daemon(), record.action, Some(session_id), detail).await;
    }
}
