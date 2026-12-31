//! 回调限制、插件验签、事件去重和有界接收任务。

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anycon_protocol::*;
use base64::{engine::general_purpose::STANDARD, Engine};
use http::{header, HeaderMap, Method, StatusCode};
use http_body_util::{BodyExt, Full, Limited};
use hyper::body::{Bytes, Incoming};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper_util::rt::{TokioIo, TokioTimer};
use sha2::{Digest, Sha256};
use tokio::sync::Semaphore;
use tokio::task::{JoinHandle, JoinSet};

use super::{
    decode, encode, new_id, opaque, valid_fields, Connection, Error, Integrations, Result, Tx, DAY_MS, MAX_ITEMS,
    MAX_SEEN,
};
use crate::util::now_ms;

const RECEIVE_LIMIT: Duration = Duration::from_secs(9);
const POLL_LIMIT: Duration = Duration::from_secs(35);
/// 退避到期后过了这么久还在成功，才算恢复。
const RECOVERED_AFTER: Duration = Duration::from_secs(60);

/// 一个连接接收失败后的退避。插件可能把一轮事件分几批交付，前几批成功、某一批总被拒，所以一次成功不清掉
/// 失败次数，否则节点每隔几秒就让插件把整轮向平台重读一遍。
struct Backoff {
    attempts: u32,
    until: Instant,
}

impl Backoff {
    fn new(now: Instant) -> Self {
        Self { attempts: 0, until: now }
    }

    fn failed(&mut self, now: Instant) {
        self.attempts = (self.attempts + 1).min(6);
        self.until = now + Duration::from_secs(2u64.pow(self.attempts));
    }

    /// 返回 `true` 表示已经恢复，这条记录可以删掉。
    fn succeeded(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.until) >= RECOVERED_AFTER
    }
}

#[derive(Debug)]
pub(crate) struct HookResponse {
    pub challenge: Option<String>,
}

#[derive(Debug)]
pub(crate) enum HookError {
    Authentication,
    NotFound,
    TooLarge,
    Unsupported,
    Unavailable,
    /// 插件交回的事件没有通过校验，重试结果不变。
    InvalidEvent,
    /// `webhook.handle` 调用失败（崩溃、超时、回复格式错误），可能只是一时的。
    PluginFailed,
}

impl HookError {
    pub(super) fn status(&self) -> StatusCode {
        match self {
            Self::Authentication => StatusCode::UNAUTHORIZED,
            Self::NotFound => StatusCode::NOT_FOUND,
            Self::TooLarge => StatusCode::PAYLOAD_TOO_LARGE,
            Self::Unsupported => StatusCode::UNSUPPORTED_MEDIA_TYPE,
            Self::Unavailable | Self::PluginFailed => StatusCode::SERVICE_UNAVAILABLE,
            Self::InvalidEvent => StatusCode::UNPROCESSABLE_ENTITY,
        }
    }
}

impl Integrations {
    pub(crate) async fn receive(
        &self,
        path: &str,
        headers: &HeaderMap,
        body: &[u8],
        received_at_ms: u64,
        authorization: Option<&str>,
    ) -> std::result::Result<HookResponse, HookError> {
        let mode = if authorization.is_some() { IntegrationMode::Hosted } else { IntegrationMode::Local };
        self.receive_hook(path, headers, body, received_at_ms, authorization, mode).await
    }

    pub(crate) async fn receive_passthrough(
        &self,
        path: &str,
        headers: &HeaderMap,
        body: &[u8],
        received_at_ms: u64,
    ) -> std::result::Result<HookResponse, HookError> {
        self.receive_hook(path, headers, body, received_at_ms, None, IntegrationMode::Passthrough).await
    }

    async fn receive_hook(
        &self,
        path: &str,
        headers: &HeaderMap,
        body: &[u8],
        received_at_ms: u64,
        authorization: Option<&str>,
        mode: IntegrationMode,
    ) -> std::result::Result<HookResponse, HookError> {
        if !anycon_protocol::webhook::valid_id(path) {
            return Err(HookError::NotFound);
        }
        if body.len() > INTEGRATION_WEBHOOK_BODY_MAX
            || headers.len() > 64
            || headers.iter().map(|(key, value)| key.as_str().len() + value.len()).sum::<usize>()
                > anycon_protocol::webhook::MAX_HEADER_BYTES
        {
            return Err(HookError::TooLarge);
        }
        if headers.contains_key(header::CONTENT_ENCODING) {
            return Err(HookError::Unsupported);
        }
        // 总时限可能比插件自己的时限先到，这时仍算插件调用失败。
        let calling = AtomicBool::new(false);
        tokio::time::timeout(RECEIVE_LIMIT, async {
            let conn: Connection = sqlx::query_as("SELECT * FROM integration_connections WHERE path=?")
                .bind(path)
                .fetch_optional(self.store.pool())
                .await
                .map_err(|_| HookError::Unavailable)?
                .ok_or(HookError::NotFound)?;
            if conn.mode() != mode || conn.mode.ends_with("_pending") || !can_receive_http(&conn) {
                return Err(HookError::NotFound);
            }
            let (manifest, _) = self.manifest(&conn.plugin_id).await.map_err(|_| HookError::Unavailable)?;
            let settings = manifest.http.as_ref().ok_or(HookError::NotFound)?;
            let content_type = headers
                .get(header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.split(';').next())
                .map(str::trim)
                .ok_or(HookError::Unsupported)?;
            if headers.get_all(header::CONTENT_TYPE).iter().count() != 1
                || !settings.content_types.iter().any(|v| v.eq_ignore_ascii_case(content_type))
            {
                return Err(HookError::Unsupported);
            }
            let mut allowed = BTreeMap::new();
            for key in &settings.headers {
                let mut values = headers.get_all(key).iter();
                if let Some(value) = values.next() {
                    if values.next().is_some() || value.len() > 8192 {
                        return Err(HookError::Authentication);
                    }
                    allowed.insert(key.clone(), value.to_str().map_err(|_| HookError::Authentication)?.to_owned());
                }
            }
            let slot = self.slot(&conn.id);
            let mut slot = slot.lock().await;
            self.check_live_hook(&conn).await?;
            let mut process = self.prepare(&conn, &mut slot).await.map_err(|_| HookError::Unavailable)?;
            let p = IntegrationWebhookRequest { headers: allowed, body_base64: STANDARD.encode(body), received_at_ms };
            calling.store(true, Ordering::Relaxed);
            let outcome = process.call("webhook.handle", &p, Duration::from_millis(settings.timeout_ms)).await;
            calling.store(false, Ordering::Relaxed);
            let outcome: IntegrationWebhookResult = outcome.map_err(|_| HookError::PluginFailed)?;
            *slot = Some((conn.revision.clone(), process));
            self.check_live_hook(&conn).await?;
            let outcome = match outcome {
                IntegrationWebhookResult::Events { events } if events.is_empty() => IntegrationWebhookResult::Ignore,
                outcome => outcome,
            };
            let challenge = match outcome {
                IntegrationWebhookResult::Reject => return Err(HookError::Authentication),
                IntegrationWebhookResult::Ignore => {
                    if mode == IntegrationMode::Hosted {
                        self.commit_ignored(&conn, body, received_at_ms).await?;
                    }
                    None
                }
                IntegrationWebhookResult::Challenge { challenge } => {
                    if mode == IntegrationMode::Hosted || !opaque(&challenge, 1024) {
                        return Err(HookError::Authentication);
                    }
                    Some(challenge)
                }
                IntegrationWebhookResult::Events { events } => {
                    self.commit_events(&conn, &manifest, events, None, received_at_ms, authorization).await.map_err(
                        |error| match error {
                            Error::Plugin => HookError::InvalidEvent,
                            _ => HookError::Unavailable,
                        },
                    )?;
                    None
                }
            };
            Ok(HookResponse { challenge })
        })
        .await
        .map_err(|_| {
            if calling.load(Ordering::Relaxed) {
                HookError::PluginFailed
            } else {
                HookError::Unavailable
            }
        })?
    }

    async fn check_live_hook(&self, expected: &Connection) -> std::result::Result<(), HookError> {
        let current = self.connection(&expected.id).await.map_err(|error| match error {
            Error::NotFound => HookError::NotFound,
            _ => HookError::Unavailable,
        })?;
        if current.path != expected.path
            || current.revision != expected.revision
            || current.mode() != expected.mode()
            || current.mode.ends_with("_pending")
            || !can_receive_http(&current)
        {
            return Err(HookError::NotFound);
        }
        Ok(())
    }

    async fn commit_ignored(
        &self,
        conn: &Connection,
        body: &[u8],
        received_at_ms: u64,
    ) -> std::result::Result<(), HookError> {
        let _writes = self.writes.lock().await;
        self.check_live_hook(conn).await?;
        let commit = async {
            let mut tx = self.store.pool().begin().await?;
            let key = encode(&("hosted-ignored", hex::encode(Sha256::digest(body))))?;
            if seen(&mut tx, &conn.id, &key, received_at_ms).await? {
                let count: i64 =
                    sqlx::query_scalar("SELECT count(*) FROM integration_seen").fetch_one(&mut *tx).await?;
                if count > MAX_SEEN {
                    return Err(Error::Busy);
                }
            }
            tx.commit().await?;
            Ok(())
        }
        .await;
        commit.map_err(|_| HookError::Unavailable)
    }

    async fn commit_events(
        &self,
        conn: &Connection,
        manifest: &IntegrationPluginManifest,
        events: Vec<IntegrationEvent>,
        cursor: Option<&str>,
        received_at_ms: u64,
        authorization: Option<&str>,
    ) -> Result<()> {
        if events.len() > 128 || cursor.is_some_and(|value| !opaque(value, 4096)) {
            return Err(Error::Plugin);
        }
        let _writes = self.writes.lock().await;
        let current = self.connection(&conn.id).await?;
        if current.revision != conn.revision
            || current.path != conn.path
            || current.mode() != conn.mode()
            || current.mode.ends_with("_pending")
            || (!current.enabled && current.mode != "hosted_draining")
        {
            return Err(Error::Busy);
        }
        let auth = self.authorization(Some(&conn.id)).await?;
        let can_route = current.enabled && authorization.is_none_or(|old| old == auth);
        let rules = if can_route { self.rules_for(Some(&conn.id)).await? } else { Vec::new() };
        let config: IntegrationFields = decode(&conn.config)?;
        let mut tx = self.store.pool().begin().await?;
        let mut recent: i64 = sqlx::query_scalar("SELECT count(*) FROM integration_seen").fetch_one(&mut *tx).await?;
        let mut dropped = 0;
        for ev in events {
            let declared = manifest
                .events
                .iter()
                .find(|kind| kind.name == ev.name && kind.kind == ev.kind)
                .ok_or(Error::Plugin)?;
            if !opaque(&ev.id, 512)
                || ev.business_key.as_ref().is_some_and(|v| !opaque(v, 512))
                || ev.text.as_ref().is_some_and(|v| v.len() > 16 * 1024 || v.contains('\0'))
                || ev.sender.as_ref().is_some_and(|v| !opaque(v, 256))
                || ev.reply_ref.as_ref().is_some_and(|v| !opaque(v, 4096))
                || !valid_fields(&ev.fields, 512)
            {
                return Err(Error::Plugin);
            }
            let account = current.account_id.as_deref().unwrap_or_default();
            let delivery_key = encode(&(account, "id", &ev.id))?;
            let business_key =
                ev.business_key.as_ref().map(|v| encode(&(account, "business", &ev.name, v))).transpose()?;
            if !seen(&mut tx, &conn.id, &delivery_key, received_at_ms).await? {
                continue;
            }
            recent += 1;
            if let Some(key) = business_key {
                if !seen(&mut tx, &conn.id, &key, received_at_ms).await? {
                    if recent > MAX_SEEN {
                        return Err(Error::Busy);
                    }
                    continue;
                }
                recent += 1;
            }
            if recent > MAX_SEEN {
                return Err(Error::Busy);
            }
            if manifest.source_fields.iter().any(|(field, setting)| {
                config.get(setting).is_some_and(|v| !v.is_empty() && ev.fields.get(field) != Some(v))
            }) || (ev.kind == IntegrationEventKind::Message
                && manifest.sender_config.as_ref().is_some_and(|setting| {
                    !ev.sender.as_ref().is_some_and(|sender| {
                        config.get(setting).is_some_and(|list| list.split(',').any(|allowed| allowed.trim() == sender))
                    })
                }))
            {
                continue;
            }
            if !can_route {
                sqlx::query("UPDATE integration_connections SET stale_hosted_events=stale_hosted_events+1 WHERE id=?")
                    .bind(&conn.id)
                    .execute(&mut *tx)
                    .await?;
            }
            let matched: Vec<_> = rules
                .iter()
                .filter(|rule| {
                    rule.event == ev.name
                        && rule.filters.iter().all(|(field, value)| ev.fields.get(field) == Some(value))
                })
                .collect();
            let keep = matched.iter().any(|rule| rule.action == IntegrationAction::Inbox);
            if keep {
                let count: i64 = sqlx::query_scalar("SELECT count(*) FROM integration_inbox WHERE todo_id IS NULL")
                    .fetch_one(&mut *tx)
                    .await?;
                let local_count: i64 = sqlx::query_scalar(
                    "SELECT count(*) FROM integration_inbox WHERE todo_id IS NULL AND connection_id=?",
                )
                .bind(&conn.id)
                .fetch_one(&mut *tx)
                .await?;
                if count >= MAX_ITEMS || local_count >= 250 {
                    return Err(Error::Busy);
                }
                let reply = (declared.reply && conn.has(IntegrationCapability::ReplyText))
                    .then_some(ev.reply_ref.as_deref())
                    .flatten();
                let source: BTreeMap<&str, &str> = ev
                    .fields
                    .iter()
                    .filter(|(k, _)| declared.filters.contains(k) || manifest.source_fields.contains_key(*k))
                    .map(|(k, v)| (k.as_str(), v.as_str()))
                    .collect();
                sqlx::query(
                    "INSERT INTO integration_inbox(id,connection_id,revision,event,text,sender,source,reply_ref,received_at_ms) \
                     VALUES(?,?,?,?,?,?,?,?,?)"
                ).bind(new_id()).bind(&conn.id).bind(&conn.revision).bind(&ev.name).bind(&ev.text)
                    .bind(&ev.sender).bind(encode(&source)?).bind(reply).bind(received_at_ms as i64)
                    .execute(&mut *tx).await?;
            }
            let label = declared.label.get("en").map_or(ev.name.as_str(), String::as_str);
            let routed = self
                .route_text(
                    &mut tx,
                    &matched,
                    super::outbox::RoutedText {
                        key: &encode(&(&conn.id, delivery_key))?,
                        authorization: &auth,
                        authorization_scope: Some(&conn.id),
                        label,
                        notice: None,
                    },
                )
                .await?;
            // 满了的目标只丢它自己那一份。这个事件什么都没留下时才报忙，让平台或暂存队列稍后重投。
            if !keep && routed.accepted == 0 && routed.full > 0 {
                return Err(Error::Busy);
            }
            dropped += routed.full;
        }
        if let Some(cursor) = cursor {
            sqlx::query("UPDATE integration_connections SET cursor=? WHERE id=? AND revision=?")
                .bind(cursor)
                .bind(&conn.id)
                .bind(&conn.revision)
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
        self.notice_dropped.fetch_add(dropped, Ordering::Relaxed);
        Ok(())
    }

    async fn run_receiver(&self, scheduled: Connection) -> Option<bool> {
        let slot = self.slot(&scheduled.id);
        let mut slot = slot.try_lock().ok()?;
        let conn = match self.connection(&scheduled.id).await {
            Ok(conn) => conn,
            Err(Error::NotFound) => {
                self.slots.lock().unwrap().remove(&scheduled.id);
                return None;
            }
            Err(_) => return Some(false),
        };
        if conn.revision != scheduled.revision
            || conn.path != scheduled.path
            || conn.enabled != scheduled.enabled
            || conn.mode != scheduled.mode
        {
            return None;
        }
        let poll = conn.has(IntegrationCapability::ReceivePoll) || conn.has(IntegrationCapability::ReceiveStream);
        if conn.mode.ends_with("_pending") || !poll && !can_receive_http(&conn) {
            return None;
        }
        let result = async {
            // 不轮询的连接在槽里已有当前版本的进程时不调用 `prepare`，即使进程已经退出：插件可以在空闲时自行退出，
            // 这里跟着重启会每轮拉起一次，启动成功又不会退避。下一个回调或发送会换上新进程。
            if !poll && slot.as_ref().is_some_and(|(revision, _)| *revision == conn.revision) {
                return Ok(());
            }
            let mut process = self.prepare(&conn, &mut slot).await?;
            if !poll {
                *slot = Some((conn.revision.clone(), process));
                return Ok(());
            }
            let p = IntegrationPluginPoll { cursor: conn.cursor.clone() };
            let result: IntegrationPluginPollResult = process.call("receive.poll", &p, POLL_LIMIT).await?;
            let (manifest, _) = self.manifest(&conn.plugin_id).await?;
            self.commit_events(&conn, &manifest, result.events, result.cursor.as_deref(), now_ms(), None).await?;
            *slot = Some((conn.revision.clone(), process));
            Ok::<(), Error>(())
        }
        .await;
        self.set_condition(&conn, if result.is_ok() { "ready" } else { "failed" }).await;
        Some(result.is_ok())
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::integrations::tests::{fixture_connection, fixture_headers, fixture_host};

    #[test]
    fn backoff_keeps_growing_while_successes_and_failures_alternate() {
        let mut now = Instant::now();
        let mut backoff = Backoff::new(now);
        let mut waits = Vec::new();
        for _ in 0..8 {
            backoff.failed(now);
            waits.push((backoff.until - now).as_secs());
            now = backoff.until;
            assert!(!backoff.succeeded(now));
            now += Duration::from_secs(2);
        }
        assert_eq!(waits, [2, 4, 8, 16, 32, 64, 64, 64]);
    }

    #[test]
    fn backoff_is_forgotten_after_a_minute_of_success() {
        let start = Instant::now();
        let mut backoff = Backoff::new(start);
        backoff.failed(start);
        let until = backoff.until;
        assert!(!backoff.succeeded(until + RECOVERED_AFTER - Duration::from_secs(1)));
        assert!(backoff.succeeded(until + RECOVERED_AFTER));
        // 记录删掉之后，下一次失败从头算起。
        let later = until + RECOVERED_AFTER;
        let mut fresh = Backoff::new(later);
        fresh.failed(later);
        assert_eq!(fresh.until - later, Duration::from_secs(2));
    }

    #[tokio::test]
    async fn scheduled_receiver_uses_live_cursor_without_replacing_new_or_paused_processes() {
        let (_tmp, i) = fixture_host().await;
        let mut p = fixture_connection("room-X");
        p.capabilities.push(IntegrationCapability::ReceivePoll);
        let id = i.put_connection(p).await.unwrap().id;
        let scheduled = i.connection(&id).await.unwrap();
        assert!(scheduled.cursor.is_none());
        sqlx::query("UPDATE integration_connections SET cursor='fresh-cursor' WHERE id=?")
            .bind(&id)
            .execute(i.store.pool())
            .await
            .unwrap();
        assert_eq!(i.run_receiver(scheduled).await, Some(true));
        let scheduled = i.connection(&id).await.unwrap();
        assert_eq!(scheduled.cursor.as_deref(), Some("cursor-after-poll"));

        let mut p = fixture_connection("room-X");
        p.capabilities.push(IntegrationCapability::ReceivePoll);
        p.id = Some(id.clone());
        i.put_connection(p).await.unwrap();
        let replacement = i.connection(&id).await.unwrap();
        assert_ne!(replacement.revision, scheduled.revision);
        assert_eq!(i.run_receiver(scheduled).await, None);
        assert_eq!(
            i.slot(&id).lock().await.as_ref().map(|(revision, _)| revision.clone()),
            Some(replacement.revision.clone())
        );

        i.set_enabled(&id, false).await.unwrap();
        let scheduled = i.connection(&id).await.unwrap();
        assert_eq!(i.run_receiver(replacement).await, None);
        assert!(i.slot(&id).lock().await.is_none());
        i.revoke(&id).await.unwrap();
        assert_eq!(i.run_receiver(scheduled).await, None);
        assert!(!i.slots.lock().unwrap().contains_key(&id));
    }

    #[tokio::test]
    async fn an_idle_plugin_exit_is_not_restarted_until_the_next_request() {
        let (tmp, i) = fixture_host().await;
        let package = tmp.path().join("integrations/plugins/fixture.test");
        let starts = || std::fs::read_to_string(package.join("plugin.starts")).unwrap().lines().count();
        let id = i.put_connection(fixture_connection("room-X")).await.unwrap().id;
        let slot = i.slot(&id);
        *slot.lock().await = None;
        std::fs::write(package.join("plugin.exit-after-open"), "").unwrap();
        let before = starts();
        for _ in 0..3 {
            assert_eq!(i.run_receiver(i.connection(&id).await.unwrap()).await, Some(true));
            // 确认进程已经退出再进下一轮。
            tokio::time::timeout(Duration::from_secs(5), async {
                while !slot.lock().await.as_mut().unwrap().1.exited() {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .unwrap();
        }
        assert_eq!(starts(), before + 1);

        std::fs::remove_file(package.join("plugin.exit-after-open")).unwrap();
        let path = i.connection(&id).await.unwrap().path;
        i.receive(&path, &fixture_headers(), b"{}", now_ms(), None).await.unwrap();
        assert_eq!(starts(), before + 2);
    }
}

fn can_receive_http(conn: &Connection) -> bool {
    if conn.mode == "hosted_draining" {
        return decode::<Vec<IntegrationCapability>>(&conn.capabilities)
            .is_ok_and(|caps| caps.contains(&IntegrationCapability::ReceiveHttp));
    }
    conn.has(IntegrationCapability::ReceiveHttp)
}

async fn seen(tx: &mut Tx<'_>, connection: &str, key: &str, now: u64) -> Result<bool> {
    Ok(sqlx::query("INSERT OR IGNORE INTO integration_seen(connection_id,event_key,received_at_ms) VALUES(?,?,?)")
        .bind(connection)
        .bind(key)
        .bind(now as i64)
        .execute(&mut **tx)
        .await?
        .rows_affected()
        > 0)
}

pub(super) fn spawn_receivers(i: Arc<Integrations>) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut active_setting = i.active.subscribe();
        let mut tasks = JoinSet::new();
        let mut active = std::collections::HashSet::<String>::new();
        let mut failures = std::collections::HashMap::<String, Backoff>::new();
        let mut ticker = tokio::time::interval(Duration::from_secs(2));
        loop {
            if !*active_setting.borrow_and_update() && tasks.is_empty() {
                let _ = active_setting.changed().await;
                continue;
            }
            tokio::select! {
                Some(Ok((id, result))) = tasks.join_next(), if !tasks.is_empty() => {
                    active.remove(&id);
                    match result {
                        Some(true) => {
                            if failures.get(&id).is_some_and(|backoff| backoff.succeeded(Instant::now())) {
                                failures.remove(&id);
                            }
                        }
                        Some(false) => {
                            let now = Instant::now();
                            failures.entry(id).or_insert_with(|| Backoff::new(now)).failed(now);
                        }
                        None => {}
                    }
                }
                _ = ticker.tick() => {
                    let rows = sqlx::query_as::<_, Connection>("SELECT * FROM integration_connections WHERE enabled=1 OR mode='hosted_draining'")
                        .fetch_all(i.store.pool()).await;
                    let rows = rows.unwrap_or_default();
                    failures.retain(|id, _| rows.iter().any(|conn| &conn.id == id));
                    for conn in rows {
                        if failures.get(&conn.id).is_some_and(|backoff| Instant::now() < backoff.until) {
                            continue;
                        }
                        if active.insert(conn.id.clone()) {
                            let i = i.clone();
                            tasks.spawn(async move {
                                let id = conn.id.clone();
                                let result = i.run_receiver(conn).await;
                                (id, result)
                            });
                        }
                    }
                }
            }
        }
    })
}

pub(super) fn spawn_http(integration: Arc<Integrations>, addr: SocketAddr) -> JoinHandle<()> {
    tokio::spawn(async move {
        if !addr.ip().is_loopback() {
            tracing::warn!("integration webhook listener must be loopback");
            return;
        }
        let Ok(listener) = tokio::net::TcpListener::bind(addr).await else {
            tracing::warn!("integration webhook listener could not bind");
            return;
        };
        integration.listen_ready.store(true, std::sync::atomic::Ordering::Relaxed);
        let permits = Arc::new(Semaphore::new(32));
        let mut tasks = JoinSet::new();
        loop {
            tokio::select! {
                _ = tasks.join_next(), if !tasks.is_empty() => {}
                stream = listener.accept() => {
                    let Ok((stream, _)) = stream else {
                        tokio::time::sleep(Duration::from_millis(100)).await;
                        continue;
                    };
                    let Ok(permit) = permits.clone().try_acquire_owned() else { continue };
                    let integration = integration.clone();
                    tasks.spawn(async move {
                        let _permit = permit;
                        let service = service_fn(move |req| {
                            let integration = integration.clone();
                            async move { Ok::<_, std::convert::Infallible>(http_request(&integration, req).await) }
                        });
                        let mut builder = http1::Builder::new();
                        builder.keep_alive(false).max_buf_size(32 * 1024).header_read_timeout(Duration::from_secs(3))
                            .timer(TokioTimer::new());
                        let _ = tokio::time::timeout(
                            RECEIVE_LIMIT, builder.serve_connection(TokioIo::new(stream), service)
                        ).await;
                    });
                }
            }
        }
    })
}

async fn http_request(i: &Integrations, req: http::Request<Incoming>) -> http::Response<Full<Bytes>> {
    let (parts, incoming) = req.into_parts();
    let result = async {
        if parts.method != Method::POST {
            return Err(StatusCode::METHOD_NOT_ALLOWED);
        }
        let path = parts
            .uri
            .path()
            .strip_prefix(anycon_protocol::webhook::PATH_PREFIX)
            .filter(|path| parts.uri.query().is_none() && anycon_protocol::webhook::valid_id(path))
            .ok_or(StatusCode::NOT_FOUND)?;
        let body = Limited::new(incoming, INTEGRATION_WEBHOOK_BODY_MAX)
            .collect()
            .await
            .map_err(|_| StatusCode::PAYLOAD_TOO_LARGE)?
            .to_bytes();
        i.receive(path, &parts.headers, &body, now_ms(), None).await.map_err(|e| e.status())
    }
    .await;
    match result {
        Ok(HookResponse { challenge: Some(challenge) }) => {
            let bytes = serde_json::to_vec(&serde_json::json!({"challenge": challenge})).unwrap_or_default();
            http::Response::builder()
                .header(header::CONTENT_TYPE, "application/json")
                .body(Full::new(Bytes::from(bytes)))
                .expect("valid HTTP response")
        }
        Ok(_) => http::Response::new(Full::default()),
        Err(status) => http::Response::builder().status(status).body(Full::default()).expect("valid HTTP status"),
    }
}

impl Integrations {
    pub(super) async fn cleanup(&self) -> Result<()> {
        let now = now_ms();
        let week = now.saturating_sub(7 * DAY_MS) as i64;
        let _guard = self.writes.lock().await;
        let mut tx = self.store.pool().begin().await?;
        sqlx::query("DELETE FROM integration_seen WHERE received_at_ms < ?").bind(week).execute(&mut *tx).await?;
        sqlx::query(
            "DELETE FROM integration_inbox WHERE (todo_id IS NULL AND received_at_ms < ?) OR \
                     (todo_id IS NOT NULL AND NOT EXISTS (SELECT 1 FROM todos WHERE id=integration_inbox.todo_id))",
        )
        .bind(week)
        .execute(&mut *tx)
        .await?;
        sqlx::query("DELETE FROM integration_deliveries WHERE created_at_ms < ?").bind(week).execute(&mut *tx).await?;
        sqlx::query(
            "UPDATE integration_deliveries SET state='uncertain',text=NULL,target=NULL,reply_ref=NULL,notice=NULL \
                     WHERE state='sending' AND next_at_ms<=?",
        )
        .bind(now as i64)
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "UPDATE integration_deliveries SET state='canceled',text=NULL,target=NULL,reply_ref=NULL,notice=NULL \
                    WHERE state='queued' AND created_at_ms < ?",
        )
        .bind(now.saturating_sub(DAY_MS) as i64)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }
}
