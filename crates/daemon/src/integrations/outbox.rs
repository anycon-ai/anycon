//! 外发队列和最小披露的节点通知。发送结果不确定时保留状态，交给人判断。

#[cfg(all(test, unix))]
mod tests;

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use anycon_protocol::*;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::FromRow;
use tokio::task::{JoinHandle, JoinSet};

use super::{
    decode, encode, new_id, opaque, valid_fields, Connection, Error, Integrations, Result, Tx, DAY_MS, MAX_ITEMS,
};
use crate::util::now_ms;

/// 检查提醒是否仍有效所需的信息，只保存在节点。
#[derive(Deserialize, Serialize)]
pub(crate) struct Notice {
    pub body: NotifyBody,
    pub permission_id: Option<String>,
}

pub(super) struct RoutedText<'a> {
    pub key: &'a str,
    pub authorization: &'a str,
    pub authorization_scope: Option<&'a str>,
    pub label: &'a str,
    pub notice: Option<&'a Notice>,
}

/// 一个事件按规则排队的结果。
#[derive(Default)]
pub(super) struct Routed {
    /// 本次排上或此前已经排过的目标数。
    pub accepted: u64,
    /// 因队列已满跳过的目标数。
    pub full: u64,
}

#[derive(FromRow)]
struct Delivery {
    id: String,
    connection_id: String,
    revision: String,
    authorization: Option<String>,
    authorization_scope: Option<String>,
    inbox_id: Option<String>,
    notice: Option<String>,
    text: Option<String>,
    target: Option<String>,
    reply_ref: Option<String>,
    state: String,
    attempts: u32,
    created_at_ms: i64,
}

impl Delivery {
    fn public(&self) -> IntegrationDelivery {
        IntegrationDelivery {
            id: self.id.clone(),
            connection_id: self.connection_id.clone(),
            state: match self.state.as_str() {
                "queued" => IntegrationDeliveryState::Queued,
                "sending" => IntegrationDeliveryState::Sending,
                "sent" => IntegrationDeliveryState::Sent,
                "failed" => IntegrationDeliveryState::Failed,
                "uncertain" => IntegrationDeliveryState::Uncertain,
                _ => IntegrationDeliveryState::Canceled,
            },
            attempts: self.attempts,
            created_at_ms: self.created_at_ms as u64,
        }
    }
}

struct Send<'a> {
    key: String,
    conn: &'a Connection,
    authorization: Option<&'a str>,
    authorization_scope: Option<&'a str>,
    inbox_id: Option<&'a str>,
    notice: Option<String>,
    text: String,
    target: Option<String>,
    reply_ref: Option<&'a str>,
}

fn digest_key(parts: impl Serialize) -> Result<String> {
    Ok(hex::encode(Sha256::digest(serde_json::to_vec(&parts)?)))
}

async fn enqueue(tx: &mut Tx<'_>, send: Send<'_>) -> Result<IntegrationDelivery> {
    if let Some(existing) = sqlx::query_as::<_, Delivery>("SELECT * FROM integration_deliveries WHERE event_key=?")
        .bind(&send.key)
        .fetch_optional(&mut **tx)
        .await?
    {
        return Ok(existing.public());
    }
    let live: i64 =
        sqlx::query_scalar("SELECT count(*) FROM integration_deliveries WHERE state IN ('queued','sending')")
            .fetch_one(&mut **tx)
            .await?;
    let local: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM integration_deliveries WHERE connection_id=? AND state IN ('queued','sending')",
    )
    .bind(&send.conn.id)
    .fetch_one(&mut **tx)
    .await?;
    let total: i64 = sqlx::query_scalar("SELECT count(*) FROM integration_deliveries").fetch_one(&mut **tx).await?;
    if live >= MAX_ITEMS || local >= 250 || total >= 25_000 {
        return Err(Error::Busy);
    }
    let id = new_id();
    let now = now_ms();
    sqlx::query(
        "INSERT INTO integration_deliveries(id,event_key,connection_id,revision,authorization,authorization_scope,inbox_id,notice,text,\
         target,reply_ref,state,created_at_ms,next_at_ms) VALUES(?,?,?,?,?,?,?,?,?,?,?,'queued',?,?)"
    ).bind(&id).bind(&send.key).bind(&send.conn.id).bind(&send.conn.revision).bind(send.authorization)
        .bind(send.authorization_scope).bind(send.inbox_id).bind(send.notice).bind(send.text).bind(send.target).bind(send.reply_ref)
        .bind(now as i64).bind(now as i64).execute(&mut **tx).await?;
    Ok(IntegrationDelivery {
        id,
        connection_id: send.conn.id.clone(),
        attempts: 0,
        created_at_ms: now,
        state: IntegrationDeliveryState::Queued,
    })
}

impl Integrations {
    pub(super) async fn deliveries(&self) -> Result<Vec<IntegrationDelivery>> {
        let rows: Vec<Delivery> = sqlx::query_as("SELECT * FROM integration_deliveries ORDER BY rowid DESC LIMIT 50")
            .fetch_all(self.store.pool())
            .await?;
        Ok(rows.iter().map(Delivery::public).collect())
    }

    pub(super) async fn route_text(
        &self,
        tx: &mut Tx<'_>,
        rules: &[&IntegrationRule],
        input: RoutedText<'_>,
    ) -> Result<Routed> {
        let RoutedText { key, authorization, authorization_scope, label, notice } = input;
        let mut targets: BTreeMap<(&str, &IntegrationFields), Option<&str>> = BTreeMap::new();
        for rule in rules.iter().filter(|rule| rule.action == IntegrationAction::Send) {
            if let (Some(id), Some(target)) = (rule.target_connection_id.as_deref(), &rule.target) {
                let alias = rule.source_label.as_deref();
                targets
                    .entry((id, target))
                    .and_modify(|old| {
                        if *old != alias {
                            *old = None;
                        }
                    })
                    .or_insert(alias);
            }
        }
        let notice = notice.map(encode).transpose()?;
        let mut routed = Routed::default();
        for ((id, target), alias) in targets {
            let target = encode(target)?;
            let conn: Option<Connection> = sqlx::query_as("SELECT * FROM integration_connections WHERE id=?")
                .bind(id)
                .fetch_optional(&mut **tx)
                .await?;
            let Some(conn) = conn.filter(|conn| conn.can_deliver(IntegrationCapability::SendText)) else { continue };
            let queued = enqueue(
                tx,
                Send {
                    key: digest_key(("automatic", key, id, &target))?,
                    conn: &conn,
                    authorization: Some(authorization),
                    authorization_scope,
                    inbox_id: None,
                    notice: notice.clone(),
                    text: alias.map_or_else(|| label.to_owned(), |alias| format!("{alias} · {label}")),
                    target: Some(target),
                    reply_ref: None,
                },
            )
            .await;
            match queued {
                Ok(_) => routed.accepted += 1,
                Err(Error::Busy) => routed.full += 1,
                Err(err) => return Err(err),
            }
        }
        Ok(routed)
    }

    pub(super) async fn reply(&self, p: IntegrationReplyParams) -> Result<IntegrationDelivery> {
        check_manual(&p.request_id, &p.text)?;
        let _writes = self.writes.lock().await;
        let row = self.item(&p.id).await?;
        if let Some(todo) = &row.todo_id {
            if self.store.todo_get(todo).await?.is_none() {
                return Err(Error::NotFound);
            }
        }
        let conn = self.connection(&row.connection_id).await?;
        if conn.revision != row.revision || !conn.can_deliver(IntegrationCapability::ReplyText) {
            return Err(Error::Forbidden);
        }
        let reference = row.reply_ref.as_deref().ok_or(Error::Forbidden)?;
        let mut tx = self.store.pool().begin().await?;
        let delivery = enqueue(
            &mut tx,
            Send {
                key: digest_key(("reply", &p.id, &p.request_id))?,
                conn: &conn,
                authorization: None,
                authorization_scope: None,
                inbox_id: Some(&p.id),
                notice: None,
                text: p.text,
                target: None,
                reply_ref: Some(reference),
            },
        )
        .await?;
        tx.commit().await?;
        Ok(delivery)
    }

    pub(super) async fn send(&self, p: IntegrationSendParams) -> Result<IntegrationDelivery> {
        check_manual(&p.request_id, &p.text)?;
        if !valid_fields(&p.target, 2048) {
            return Err(Error::Invalid("invalid delivery target"));
        }
        let _writes = self.writes.lock().await;
        let conn = self.connection(&p.id).await?;
        if !conn.can_deliver(IntegrationCapability::SendText) {
            return Err(Error::Forbidden);
        }
        let mut tx = self.store.pool().begin().await?;
        let delivery = enqueue(
            &mut tx,
            Send {
                key: digest_key(("manual", &p.id, &p.request_id))?,
                conn: &conn,
                authorization: None,
                authorization_scope: None,
                inbox_id: None,
                notice: None,
                text: p.text,
                target: Some(encode(&p.target)?),
                reply_ref: None,
            },
        )
        .await?;
        tx.commit().await?;
        Ok(delivery)
    }

    async fn check_send(&self, job: &Delivery, conn: &Connection) -> Result<bool> {
        let capability =
            if job.reply_ref.is_some() { IntegrationCapability::ReplyText } else { IntegrationCapability::SendText };
        if conn.revision != job.revision
            || !conn.can_deliver(capability)
            || now_ms().saturating_sub(job.created_at_ms as u64) >= DAY_MS
            || job.authorization.as_ref().is_some_and(|_| job.inbox_id.is_some())
        {
            return Ok(false);
        }
        if let Some(expected) = &job.authorization {
            if *expected != self.authorization(job.authorization_scope.as_deref()).await? {
                return Ok(false);
            }
        }
        if let Some(id) = &job.inbox_id {
            let row = match self.item(id).await {
                Ok(row) => row,
                Err(Error::NotFound) => return Ok(false),
                Err(err) => return Err(err),
            };
            if row.revision != conn.revision || row.reply_ref != job.reply_ref {
                return Ok(false);
            }
            if let Some(todo) = row.todo_id {
                if self.store.todo_get(&todo).await?.is_none() {
                    return Ok(false);
                }
            }
        }
        if let Some(notice) = job.notice.as_deref().map(decode).transpose()? {
            return self.notice_live(&notice).await;
        }
        Ok(true)
    }

    async fn notice_live(&self, notice: &Notice) -> Result<bool> {
        let Some(id) = notice.body.session_id.as_deref() else { return Ok(false) };
        match notice.body.category {
            NotifyCategory::PermissionRequested => {
                let Some(expected) = &notice.permission_id else { return Ok(false) };
                Ok(self.store.unresolved_permissions(id).await?.contains(expected))
            }
            NotifyCategory::FlowWaiting => {
                let id = id.strip_prefix("todo_").ok_or(Error::Plugin)?;
                Ok(self
                    .store
                    .flow_deciding_run(id)
                    .await?
                    .is_some_and(|(_, status)| matches!(status, FlowRunStatus::Waiting | FlowRunStatus::Paused)))
            }
            _ if id.starts_with("todo_") => Ok(self.store.todo_get(&id[5..]).await?.is_some()),
            _ => self.store.session_exists(id).await.map_err(Into::into),
        }
    }

    async fn run_delivery(&self, job: Delivery) -> Result<()> {
        let slot = self.slot(&job.connection_id);
        let Ok(mut slot) = slot.try_lock() else { return Ok(()) };
        let conn = match self.connection(&job.connection_id).await {
            Ok(conn) => conn,
            Err(Error::NotFound) => return self.finish(&job, "canceled").await,
            Err(err) => return Err(err),
        };
        if !self.check_send(&job, &conn).await? {
            return self.finish(&job, "canceled").await;
        }
        let mut process = match self.prepare(&conn, &mut slot).await {
            Ok(proc) => proc,
            Err(_) => {
                self.set_condition(&conn, "failed").await;
                return self.retry(&job, 1_000, false).await;
            }
        };
        // 不收取的连接没有接收循环，发送路径要自己清掉此前的启动失败。有接收循环的连接由它维护状态，这里改了会来回跳。
        if !conn.has(IntegrationCapability::ReceivePoll) && !conn.has(IntegrationCapability::ReceiveStream) {
            self.set_condition(&conn, "ready").await;
        }
        let p = IntegrationPluginSend {
            delivery_id: job.id.clone(),
            text: job.text.clone().ok_or(Error::Plugin)?,
            target: job.target.as_deref().map(decode).transpose()?,
            reply_ref: job.reply_ref.clone(),
        };
        {
            let _writes = self.writes.lock().await;
            if !self.check_send(&job, &conn).await? {
                return self.finish(&job, "canceled").await;
            }
            let claimed = sqlx::query(
                "UPDATE integration_deliveries SET state='sending',attempts=attempts+1,next_at_ms=? \
                 WHERE id=? AND state='queued'",
            )
            .bind(now_ms().saturating_add(30_000) as i64)
            .bind(&job.id)
            .execute(self.store.pool())
            .await?
            .rows_affected();
            if claimed == 0 {
                return Ok(());
            }
        }
        let result = process.call("delivery.send", &p, Duration::from_secs(10)).await;
        if result.is_ok() {
            *slot = Some((conn.revision.clone(), process));
        }
        match result {
            Ok(IntegrationPluginSendResult::Sent { .. }) => self.finish(&job, "sent").await,
            Ok(IntegrationPluginSendResult::Failed) => self.finish(&job, "failed").await,
            Ok(IntegrationPluginSendResult::Unauthorized) => {
                *slot = None;
                self.pause_outbound(&conn, &job.id).await
            }
            Ok(IntegrationPluginSendResult::Retry { retry_after_ms }) => {
                self.retry(&job, retry_after_ms.unwrap_or(0), true).await
            }
            Err(Error::NotSent) => self.retry(&job, 0, true).await,
            Ok(IntegrationPluginSendResult::Uncertain) | Err(_) => self.finish(&job, "uncertain").await,
        }
    }

    async fn pause_outbound(&self, conn: &Connection, failed_delivery_id: &str) -> Result<()> {
        let _writes = self.writes.lock().await;
        let mut tx = self.store.pool().begin().await?;
        sqlx::query("UPDATE integration_connections SET outbound_paused=1 WHERE id=? AND revision=?")
            .bind(&conn.id)
            .bind(&conn.revision)
            .execute(&mut *tx)
            .await?;
        sqlx::query(
            "UPDATE integration_deliveries SET state=CASE WHEN id=? THEN 'failed' ELSE 'canceled' END, \
             text=NULL,target=NULL,reply_ref=NULL,notice=NULL WHERE connection_id=? \
             AND (state='queued' OR (id=? AND state='sending'))",
        )
        .bind(failed_delivery_id)
        .bind(&conn.id)
        .bind(failed_delivery_id)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    async fn finish(&self, job: &Delivery, state: &str) -> Result<()> {
        sqlx::query(
            "UPDATE integration_deliveries SET state=?,text=NULL,target=NULL,reply_ref=NULL,notice=NULL \
                     WHERE id=? AND state IN ('queued','sending')",
        )
        .bind(state)
        .bind(&job.id)
        .execute(self.store.pool())
        .await?;
        Ok(())
    }

    async fn retry(&self, job: &Delivery, requested: u64, claimed: bool) -> Result<()> {
        let attempt = job.attempts + 1;
        let backoff = (1000 * 2u64.pow(attempt.min(8))).saturating_add(u64::from(rand::random::<u16>() % 1000));
        let next = now_ms().saturating_add(requested.max(backoff));
        if attempt >= 5 || next.saturating_sub(job.created_at_ms as u64) >= DAY_MS {
            return self.finish(job, "failed").await;
        }
        sqlx::query("UPDATE integration_deliveries SET state='queued',next_at_ms=?,attempts=? WHERE id=? AND state=?")
            .bind(next as i64)
            .bind(attempt)
            .bind(&job.id)
            .bind(if claimed { "sending" } else { "queued" })
            .execute(self.store.pool())
            .await?;
        Ok(())
    }

    async fn queue_notice(&self, notice: Notice) -> Result<()> {
        let category = encode(&notice.body.category)?;
        let name = format!("notice.{}", category.trim_matches('"'));
        let Some(label) = notice_text(&name) else { return Ok(()) };
        let _writes = self.writes.lock().await;
        let rules = self.rules_for(None).await?;
        let matched: Vec<_> = rules.iter().filter(|rule| rule.event == name).collect();
        if !matched.is_empty() {
            let auth = self.authorization(None).await?;
            let mut tx = self.store.pool().begin().await?;
            let routed = self
                .route_text(
                    &mut tx,
                    &matched,
                    RoutedText {
                        key: &new_id(),
                        authorization: &auth,
                        authorization_scope: None,
                        label,
                        notice: Some(&notice),
                    },
                )
                .await?;
            tx.commit().await?;
            // 提醒没有可重投的来源：满了的目标各记一份丢弃，其余照常提交。
            self.notice_dropped.fetch_add(routed.full, std::sync::atomic::Ordering::Relaxed);
        }
        Ok(())
    }
}

fn check_manual(request_id: &str, text: &str) -> Result<()> {
    if !opaque(request_id, 128) || text.trim().is_empty() || text.len() > 8192 || text.contains('\0') {
        return Err(Error::Invalid("invalid request ID or message text"));
    }
    Ok(())
}

pub(super) fn notice_text(event: &str) -> Option<&'static str> {
    Some(match event {
        "notice.permission_requested" => "Approval requested",
        "notice.turn_finished" => "Work finished",
        "notice.error" => "Work encountered an error",
        "notice.session_idle" => "Work is waiting",
        "notice.follow_up" => "Follow-up requested",
        "notice.twin_question" => "A question needs your attention",
        "notice.flow_waiting" => "A flow needs your attention",
        _ => return None,
    })
}

pub(super) fn spawn(i: Arc<Integrations>) -> JoinHandle<()> {
    let mut notices = i.notice_rx.lock().unwrap().take().expect("integration outbox already started");
    tokio::spawn(async move {
        if sqlx::query(
            "UPDATE integration_deliveries SET state='uncertain',text=NULL,target=NULL,reply_ref=NULL,notice=NULL WHERE state='sending'"
        ).execute(i.store.pool()).await.is_err() {
            tracing::warn!("integration outbox recovery failed");
            return;
        }
        let active_setting = i.active.subscribe();
        let mut workers = JoinSet::new();
        let mut active = HashSet::new();
        let mut ticker = tokio::time::interval(Duration::from_millis(400));
        let mut cleanup = tokio::time::interval(Duration::from_secs(60));
        loop {
            tokio::select! {
                Some(Ok(id)) = workers.join_next(), if !workers.is_empty() => { active.remove(&id); }
                Some(notice) = notices.recv() => {
                    if i.queue_notice(notice).await.is_err() {
                        i.notice_dropped.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    }
                }
                _ = cleanup.tick() => { let _ = i.cleanup().await; }
                _ = ticker.tick() => {
                    if !*active_setting.borrow() { continue; }
                    let rows = sqlx::query_as::<_, Delivery>(
                        "SELECT d.* FROM integration_deliveries d WHERE d.state='queued' AND d.next_at_ms<=? \
                         AND NOT EXISTS(SELECT 1 FROM integration_deliveries e WHERE e.connection_id=d.connection_id \
                         AND e.state IN ('queued','sending') AND e.rowid<d.rowid) ORDER BY d.rowid LIMIT 32"
                    ).bind(now_ms() as i64).fetch_all(i.store.pool()).await;
                    for job in rows.unwrap_or_default() {
                        if active.insert(job.connection_id.clone()) {
                            let i = i.clone();
                            workers.spawn(async move {
                                let id = job.connection_id.clone();
                                if i.run_delivery(job).await.is_err() {
                                    tracing::warn!(connection_id = %id, "integration delivery state unavailable");
                                }
                                id
                            });
                        }
                    }
                }
            }
        }
    })
}
