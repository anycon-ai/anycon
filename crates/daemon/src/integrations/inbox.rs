//! 由人收下、忽略或回复外部来信，供清单系统复用事务。

use anycon_protocol::*;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::FromRow;

use super::{decode, encode, new_id, Error, Integrations, Result, MAX_RULES};
use crate::clients::Caller;
use crate::daemon::Ctx;
use crate::util::now_ms;

const INVALID_INBOX_CURSOR: &str = "invalid integration inbox cursor";

#[derive(FromRow)]
pub(super) struct InboxRow {
    pub id: String,
    pub connection_id: String,
    pub revision: String,
    event: String,
    text: Option<String>,
    sender: Option<String>,
    source: String,
    pub reply_ref: Option<String>,
    received_at_ms: i64,
    pub todo_id: Option<String>,
}

#[derive(FromRow)]
struct InboxListRow {
    #[sqlx(flatten)]
    item: InboxRow,
    connection_label: String,
    connection_revision: String,
    connection_capabilities: String,
    reply_enabled: bool,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct InboxCursor {
    version: u8,
    accepted: bool,
    received_at_ms: i64,
    id: String,
}

impl InboxCursor {
    fn parse(value: &str) -> Result<Self> {
        if value.is_empty() || value.len() > 256 {
            return Err(Error::Invalid(INVALID_INBOX_CURSOR));
        }
        let bytes = URL_SAFE_NO_PAD.decode(value).map_err(|_| Error::Invalid(INVALID_INBOX_CURSOR))?;
        let cursor: Self = serde_json::from_slice(&bytes).map_err(|_| Error::Invalid(INVALID_INBOX_CURSOR))?;
        if cursor.version != 1 || cursor.received_at_ms < 0 || !anycon_protocol::webhook::valid_id(&cursor.id) {
            return Err(Error::Invalid(INVALID_INBOX_CURSOR));
        }
        Ok(cursor)
    }

    fn for_row(row: &InboxRow) -> Result<String> {
        let cursor = Self {
            version: 1,
            accepted: row.todo_id.is_some(),
            received_at_ms: row.received_at_ms,
            id: row.id.clone(),
        };
        Ok(URL_SAFE_NO_PAD.encode(serde_json::to_vec(&cursor)?))
    }
}

impl Integrations {
    pub(super) async fn inbox(&self, p: IntegrationInboxParams) -> Result<IntegrationInbox> {
        let cursor = p.cursor.as_deref().map(InboxCursor::parse).transpose()?;
        let limit = p.limit.unwrap_or(40).clamp(1, 100);
        let mut rows: Vec<InboxListRow> = sqlx::query_as(
            "SELECT i.*,c.label AS connection_label,c.revision AS connection_revision, \
             c.capabilities AS connection_capabilities,(c.enabled AND NOT c.outbound_paused) AS reply_enabled \
             FROM integration_inbox i JOIN integration_connections c ON c.id=i.connection_id \
             WHERE (?1 IS NULL OR i.id=?1) AND (?2 IS NULL OR i.todo_id=?2) \
             AND (NOT ?3 OR i.todo_id IS NULL) \
             AND (i.todo_id IS NULL OR EXISTS (SELECT 1 FROM todos WHERE id=i.todo_id)) \
             AND (?4 IS NULL OR (i.todo_id IS NOT NULL)>?4 \
                  OR ((i.todo_id IS NOT NULL)=?4 AND (i.received_at_ms,i.id)<(?5,?6))) \
             ORDER BY (i.todo_id IS NOT NULL), i.received_at_ms DESC, i.id DESC LIMIT ?7",
        )
        .bind(&p.id)
        .bind(&p.todo_id)
        .bind(p.pending_only.unwrap_or(false))
        .bind(cursor.as_ref().map(|c| c.accepted))
        .bind(cursor.as_ref().map(|c| c.received_at_ms))
        .bind(cursor.as_ref().map(|c| c.id.as_str()))
        .bind(limit + 1)
        .fetch_all(self.store.pool())
        .await?;
        let next_cursor = if rows.len() > limit as usize {
            rows.truncate(limit as usize);
            rows.last().map(|row| InboxCursor::for_row(&row.item)).transpose()?
        } else {
            None
        };
        let mut items = Vec::with_capacity(rows.len());
        for listed in rows {
            let row = listed.item;
            items.push(IntegrationInboxItem {
                id: row.id,
                connection_id: row.connection_id,
                event: row.event,
                sender: row.sender,
                connection_label: listed.connection_label,
                source: decode(&row.source)?,
                text: row.text,
                received_at_ms: row.received_at_ms as u64,
                todo_id: row.todo_id,
                can_reply: row.reply_ref.is_some()
                    && row.revision == listed.connection_revision
                    && listed.reply_enabled
                    && decode::<Vec<IntegrationCapability>>(&listed.connection_capabilities)
                        .is_ok_and(|capabilities| capabilities.contains(&IntegrationCapability::ReplyText)),
            });
        }
        Ok(IntegrationInbox { items, next_cursor })
    }

    pub(super) async fn item(&self, id: &str) -> Result<InboxRow> {
        sqlx::query_as("SELECT * FROM integration_inbox WHERE id=?")
            .bind(id)
            .fetch_optional(self.store.pool())
            .await?
            .ok_or(Error::NotFound)
    }

    pub(super) async fn ignore(&self, id: &str) -> Result<()> {
        let _writes = self.writes.lock().await;
        let removed = sqlx::query("DELETE FROM integration_inbox WHERE id=? AND todo_id IS NULL")
            .bind(id)
            .execute(self.store.pool())
            .await?
            .rows_affected();
        if removed == 0 {
            return Err(Error::NotFound);
        }
        Ok(())
    }

    pub(super) async fn rules_for(&self, id: Option<&str>) -> Result<Vec<IntegrationRule>> {
        let entries: Vec<String> =
            sqlx::query_scalar("SELECT rule FROM integration_rules WHERE source_id IS ? ORDER BY id")
                .bind(id)
                .fetch_all(self.store.pool())
                .await?;
        entries.iter().map(|value| decode(value)).collect()
    }

    pub(super) async fn put_rule(&self, p: IntegrationRulePutParams) -> Result<IntegrationRule> {
        let _management = self.management.lock().await;
        if !super::key(&p.event)
            || !super::valid_fields(&p.filters, 512)
            || p.source_label.as_ref().is_some_and(|label| !super::opaque(label, 160))
        {
            return Err(Error::Invalid("invalid integration rule"));
        }
        match &p.source_connection_id {
            Some(id) => {
                let conn = self.connection(id).await?;
                let (manifest, _) = self.manifest(&conn.plugin_id).await?;
                let event = manifest
                    .events
                    .iter()
                    .find(|event| event.name == p.event)
                    .ok_or(Error::Invalid("plugin has not declared that event"))?;
                if p.filters.keys().any(|field| !event.filters.contains(field)) {
                    return Err(Error::Invalid("plugin has not declared that filter"));
                }
            }
            None if super::outbox::notice_text(&p.event).is_some()
                && p.action == IntegrationAction::Send
                && p.filters.is_empty() => {}
            None => return Err(Error::Invalid("invalid node notification rule")),
        }
        match p.action {
            IntegrationAction::Inbox if p.target_connection_id.is_none() && p.target.is_none() => {}
            IntegrationAction::Send => {
                let id = p.target_connection_id.as_deref().ok_or(Error::Invalid("a target connection is required"))?;
                let conn = self.connection(id).await?;
                if !conn.has(IntegrationCapability::SendText)
                    || p.target.as_ref().is_none_or(|v| !super::valid_fields(v, 2048))
                {
                    return Err(Error::Invalid("invalid target or target connection"));
                }
            }
            _ => return Err(Error::Invalid("inbox rules do not accept a target")),
        }
        let _writes = self.writes.lock().await;
        let mut tx = self.store.pool().begin().await?;
        let prior = if let Some(id) = &p.id {
            let prior: Option<String> = sqlx::query_scalar("SELECT source_id FROM integration_rules WHERE id=?")
                .bind(id)
                .fetch_optional(&mut *tx)
                .await?
                .ok_or(Error::NotFound)?;
            if prior != p.source_connection_id {
                Self::bump_authorization(&mut tx, prior.as_deref()).await?;
            }
            prior
        } else {
            let count: i64 = sqlx::query_scalar("SELECT count(*) FROM integration_rules").fetch_one(&mut *tx).await?;
            if count >= MAX_RULES {
                return Err(Error::Busy);
            }
            None
        };
        let rule = IntegrationRule {
            id: p.id.unwrap_or_else(new_id),
            source_connection_id: p.source_connection_id,
            event: p.event,
            filters: p.filters,
            action: p.action,
            target_connection_id: p.target_connection_id,
            target: p.target,
            source_label: p.source_label,
        };
        sqlx::query("INSERT INTO integration_rules(id,source_id,target_id,rule) VALUES(?,?,?,?) \
                     ON CONFLICT(id) DO UPDATE SET source_id=excluded.source_id,target_id=excluded.target_id,rule=excluded.rule")
            .bind(&rule.id).bind(&rule.source_connection_id).bind(&rule.target_connection_id).bind(encode(&rule)?)
            .execute(&mut *tx).await?;
        Self::bump_authorization(&mut tx, rule.source_connection_id.as_deref()).await?;
        tx.commit().await?;
        drop(_writes);
        drop(_management);
        self.sync_hosted_authorizations(prior.into_iter().chain(rule.source_connection_id.clone())).await;
        Ok(rule)
    }

    pub(super) async fn delete_rule(&self, id: &str) -> Result<()> {
        let _management = self.management.lock().await;
        let _writes = self.writes.lock().await;
        let mut tx = self.store.pool().begin().await?;
        let source: Option<String> = sqlx::query_scalar("DELETE FROM integration_rules WHERE id=? RETURNING source_id")
            .bind(id)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or(Error::NotFound)?;
        Self::bump_authorization(&mut tx, source.as_deref()).await?;
        tx.commit().await?;
        drop(_writes);
        drop(_management);
        self.sync_hosted_authorizations(source).await;
        Ok(())
    }
}

pub(super) async fn accept(
    c: &Ctx,
    caller: &Caller,
    p: IntegrationAcceptParams,
) -> std::result::Result<Todo, RpcError> {
    let i = &c.integrations;
    let _todo = c.store.todo_lock().lock().await;
    let _writes = i.writes.lock().await;
    let row = i.item(&p.id).await?;
    if let Some(todo_id) = &row.todo_id {
        return c.store.todo_get(todo_id).await.map_err(Error::from)?.ok_or_else(|| Error::NotFound.into());
    }
    let title = crate::todos::check_title(&p.title)?;
    // 没给描述时用来信原文：收下的同一事务会清掉原文，用空串代替就丢了请求内容。显式的空串保持为空。
    let body = p.description.or_else(|| row.text.clone()).unwrap_or_default();
    crate::todos::check_body(&body)?;
    let project = p.project.as_deref().filter(|s| !s.trim().is_empty()).map(crate::todos::check_project).transpose()?;
    crate::todos::check_open_capacity(&c.store).await?;
    let now = now_ms();
    let todo = Todo {
        id: uuid::Uuid::new_v4().to_string(),
        title,
        body,
        project,
        state: TodoState::Open,
        handler: TodoHandler::Me,
        due_ms: None,
        source: TodoSource {
            kind: if caller.local { TodoSourceKind::Local } else { TodoSourceKind::Device },
            device_id: (!caller.local).then(|| caller.device_id.clone()),
            session_id: None,
            todo_id: None,
        },
        unreviewed: false,
        created_ms: now,
        updated_ms: now,
        closed_ms: None,
        sessions: Vec::new(),
        runs: Vec::new(),
        activity: None,
        repeat: None,
        remote: Vec::new(),
    };
    let mut tx = c.store.pool().begin().await.map_err(Error::from)?;
    crate::todos::insert_todo_on(&mut *tx, &todo).await.map_err(Error::from)?;
    sqlx::query("UPDATE integration_inbox SET todo_id=?,text=NULL WHERE id=? AND todo_id IS NULL")
        .bind(&todo.id)
        .bind(&p.id)
        .execute(&mut *tx)
        .await
        .map_err(Error::from)?;
    tx.commit().await.map_err(Error::from)?;
    drop(_writes);
    c.audit.record(caller, "integration.accept", Some(&p.id), json!({ "todo_id": todo.id })).await;
    c.sessions.todo_signal().note_sent(&todo.id, todo.activity);
    crate::todos::notify_changed(
        &c.clients,
        TodoChanged { id: todo.id.clone(), todo: Some(todo.clone()), deleted: false },
    );
    Ok(todo)
}
