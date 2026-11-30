//! anycon-hub：账号、设备与路由、配对与账号内接入撮合、通知转发、静态文件。
//!
//! 一条判据（docs/spec/hub.md § 1）：这个功能需要看消息内容吗？需要，就不属于 hub。
//! 所以这里没有任何会话 / 项目 / 消息的概念，转发路径上只看信封头，不记录、不存储 `body`。
//! 唯一的例外是 `notify` 信封：目标设备离线时，后台任务（[`notify`]，不阻塞转发）会读 `body` 的**明文外层**——
//! 通知类别和不透明的会话 id，用来决定要不要推送 / 发邮件。外层之内的 `detail`（Noise 密文）一个字节都不碰，
//! 其余种类的信封根本不看 `body`。
//!
//! 入口：[`run`] 起一个完整的 hub（测试用它起真实服务），二进制 `anycon-hub` 只是对它的薄封装。

pub mod account_delete;
pub mod account_suspend;
pub mod accounts;
pub mod app;
pub mod bootstrap;
pub mod clientip;
pub mod config;
pub mod enroll;
pub mod error;
pub mod http;
pub mod mail;
pub mod metrics;
pub mod notify;
pub mod oauth;
pub mod pairing;
pub mod push;
pub mod quota;
pub mod ratelimit;
pub mod store;
pub mod util;
pub mod ws;

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use tokio::task::JoinHandle;
use tracing_subscriber::EnvFilter;

pub use app::AppState;
pub use config::Config;
pub use store::{PostgresStore, SqliteStore, Store};

use crate::util::now_ms;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Debug, thiserror::Error)]
pub enum RunError {
    #[error(transparent)]
    Bootstrap(#[from] bootstrap::BootstrapError),
    #[error(transparent)]
    Store(#[from] store::StoreError),
    #[error(transparent)]
    Config(#[from] config::ConfigError),
    #[error("cannot listen on {addr}: {source}")]
    Bind { addr: SocketAddr, source: std::io::Error },
    #[error(transparent)]
    Vapid(#[from] push::VapidError),
    #[error(transparent)]
    Push(#[from] push::PushSetupError),
    #[error("cannot set up email delivery (ANYCON_SMTP_URL): {0}")]
    Mail(#[from] mail::MailError),
}

/// 运行中的 hub。
pub struct Handle {
    /// 实际监听地址（配置端口为 0 时是系统分配的端口）。
    pub addr: SocketAddr,
    /// 共享状态，测试可以直接访问 `store` 等。
    pub state: Arc<AppState>,
    /// 首次启动自动生成的 admin token 明文（只有这一次拿得到；之后只在 `<data>/admin-token` 里）。
    /// `multi` 没有 bootstrap token，恒为 `None`。
    pub generated_admin_token: Option<String>,
    /// `<data>/admin-token`。`multi` 不读写这个文件，为 `None`。
    pub admin_token_file: Option<PathBuf>,
    server: JoinHandle<()>,
    background: JoinHandle<()>,
}

impl Handle {
    pub fn store(&self) -> Arc<dyn Store> {
        self.state.store.clone()
    }

    /// `http://127.0.0.1:<port>`，给本机客户端 / 测试用。
    pub fn base_url(&self) -> String {
        let ip = if self.addr.ip().is_unspecified() { "127.0.0.1".to_string() } else { self.addr.ip().to_string() };
        format!("http://{}:{}", ip, self.addr.port())
    }

    /// 优雅关停：停止接受新连接 → 向所有 WS 发 `4002 restarting` → 最多等 `shutdown_grace` → 返回。
    pub async fn shutdown(self) {
        let grace = self.state.config.timing.shutdown_grace;
        self.state.shutdown.cancel();
        self.state.close_all_connections(grace).await;
        self.background.abort();
        let mut server = self.server;
        if tokio::time::timeout(Duration::from_secs(1), &mut server).await.is_err() {
            server.abort();
        }
    }

    /// 等服务任务结束（正常只会在 shutdown 后发生）。
    pub async fn wait(&mut self) {
        let _ = (&mut self.server).await;
    }
}

/// 初始化 tracing。过滤表达式优先级：`ANYCON_LOG` > `RUST_LOG` > `info`。
pub fn init_tracing(filter: &str) {
    let filter = EnvFilter::try_new(filter).unwrap_or_else(|_| EnvFilter::new("info"));
    // 输出不是终端（Docker / systemd 日志）时不带 ANSI 转义。
    let ansi = std::io::IsTerminal::is_terminal(&std::io::stdout());
    let _ = tracing_subscriber::fmt().with_env_filter(filter).with_target(false).with_ansi(ansi).try_init();
}

/// 起一个完整的 hub：校验数据目录 → 占端口 → 打开库（SQLite 或 Postgres，按 `ANYCON_DATABASE_URL`）并迁移 → admin 账号 / token（只有 `single`）→ 开始服务。
pub async fn run(config: Config) -> Result<Handle, RunError> {
    config.validate()?;
    bootstrap::prepare_data_dir(&config.data_dir)?;
    // 先占端口再动状态：端口被占时启动失败，不应该已经消耗掉「首次启动」（生成 admin token）。
    let listener = tokio::net::TcpListener::bind(config.listen)
        .await
        .map_err(|source| RunError::Bind { addr: config.listen, source })?;
    let addr = listener.local_addr().map_err(|source| RunError::Bind { addr: config.listen, source })?;

    // Web Push 的 VAPID 密钥：首次生成，坏了报错（不重建，否则所有订阅失效）。放在动数据库和 admin token 之前：
    // 启动失败不该已经消耗掉「首次启动」。
    let vapid = push::VapidKeys::load_or_create(&config.data_dir)?;
    let push = push::PushService::new(
        vapid,
        config.vapid_subject(),
        config.push_allow_hosts.clone(),
        config.timing.push_timeout,
    )?;
    let mailer = build_mailer(&config)?;
    let store: Arc<dyn Store> = store::open(config.database_url.as_deref(), &config.data_dir).await?;
    // 升级前的 `single` 库：把 bootstrap 管理员的账号 id 钉住。两种模式都要，而且在任何东西能改管理员之前。
    bootstrap::pin_bootstrap_admin(store.as_ref()).await?;
    // `single`：bootstrap 管理员账号和 token。`multi` 开放注册，没有 bootstrap 账号，也不生成、不读写 `admin-token`
    // （管理员来自 `ANYCON_ADMIN_EMAILS` 和库里的标记）。
    let (admin, generated_admin_token, admin_token_file) = match config.mode {
        config::Mode::Single => {
            let boot =
                bootstrap::bootstrap_admin(store.as_ref(), &config.data_dir, config.admin_token.as_deref()).await?;
            (Some(boot.admin), boot.generated_token, Some(boot.token_file))
        }
        config::Mode::Multi => (None, None, None),
    };

    if config.public_url.scheme() == "http" {
        tracing::warn!(
            public_url = %config.public_url_str(),
            "ANYCON_PUBLIC_URL is plain http: logins and pairing links are not encrypted in transit. Fine for local development, put TLS in front for anything else"
        );
    }
    // 限速按真实 IP 计，cookie 的 Secure 也参考 X-Forwarded-Proto：只有落在受信代理网段的直连对端发来的
    // X-Forwarded-* 才会被采信。把现状打出来，部署出错时一眼能看到。
    let proxies = config.trusted_proxies.iter().map(ToString::to_string).collect::<Vec<_>>().join(",");
    tracing::info!(trusted_proxies = %proxies, "trusting X-Forwarded-For / X-Forwarded-Proto only from these networks (ANYCON_TRUSTED_PROXIES)");
    if config.public_url.scheme() == "https" && config.trusted_proxies.is_empty() {
        tracing::warn!(
            "ANYCON_PUBLIC_URL is https but ANYCON_TRUSTED_PROXIES is empty: behind a reverse proxy every client shares the proxy's IP and its rate-limit buckets"
        );
    }
    if config.max_envelope_bytes < config::MIN_ENVELOPE_BYTES {
        // 环境变量路径在 `Config::from_vars` 里已经拒绝；程序化构造的配置（测试）走到这里只警告。
        tracing::warn!(
            max_envelope_bytes = config.max_envelope_bytes,
            min = config::MIN_ENVELOPE_BYTES,
            "max_envelope_bytes is below one full fragment envelope: every full-size fragment will be dropped as too_large"
        );
    }
    for name in &config.unimplemented_vars {
        tracing::warn!(var = %name, "{name} is set but not implemented, ignored");
    }
    for warning in config.startup_warnings() {
        tracing::warn!("{warning}");
    }
    for name in &config.unknown_vars {
        tracing::debug!(var = %name, "unrecognised ANYCON_* variable ignored by the hub");
    }
    if config.mode == config::Mode::Single && config.admin_token.as_deref().is_some_and(|t| t.len() < 16) {
        tracing::warn!("ANYCON_ADMIN_TOKEN is shorter than 16 characters; use a long random value");
    }
    if config.mode == config::Mode::Multi {
        // 只记个数，不记地址。
        tracing::info!(admin_emails = config.admin_emails.len(), "multi mode: sign-up is open (ANYCON_MODE=multi)");
        if config.admin_emails.is_empty() {
            tracing::warn!(
                "ANYCON_ADMIN_EMAILS is empty: only accounts already flagged as admin in the database can administer this hub"
            );
        }
    }
    if let Some(quota) = &config.quota {
        tracing::info!(
            devices = quota.devices,
            daemons = quota.daemons,
            connections = quota.connections,
            daily_pairings = config.limits.daily_pairings_per_account,
            "per-account quotas (ANYCON_QUOTA_*)"
        );
    }
    for provider in config.oauth_providers() {
        tracing::info!(provider = provider.as_str(), "OAuth sign-in is enabled");
    }

    match &config.preview {
        Some(preview) => tracing::info!(
            origin_template = %preview.origin_template(),
            bytes_per_min = config.limits.preview_bytes_per_min,
            max_connections = config.limits.preview_max_connections,
            "dev server preview is enabled (ANYCON_PREVIEW_URL)"
        ),
        None => tracing::info!("preview disabled (ANYCON_PREVIEW_URL is not set)"),
    }

    match &config.smtp {
        Some(smtp) => tracing::info!(
            host = %smtp.host,
            port = smtp.port,
            security = ?smtp.security,
            "email is enabled: login codes and notification emails go through ANYCON_SMTP_URL"
        ),
        None if mailer.is_some() => tracing::info!("email is enabled (custom mailer)"),
        None => tracing::info!("ANYCON_SMTP_URL is not set: no email login, no email notifications"),
    }

    let state = AppState::new(config, store, admin, push, mailer);
    state.load_account_policy().await?;
    let app = http::router(state.clone());

    let shutdown = state.shutdown.clone();
    let server = tokio::spawn(async move {
        let serve = axum::serve(listener, app.into_make_service_with_connect_info::<SocketAddr>())
            .with_graceful_shutdown(async move { shutdown.cancelled().await });
        if let Err(e) = serve.await {
            tracing::error!(error = %e, "http server stopped with error");
        }
    });
    let background = tokio::spawn(background_tasks(state.clone()));

    Ok(Handle { addr, state, generated_admin_token, admin_token_file, server, background })
}

/// 发信实现：测试注入的优先，其次按 `ANYCON_SMTP_URL` 建 SMTP；都没有就没有邮件功能。
fn build_mailer(config: &Config) -> Result<Option<Arc<dyn mail::Mailer>>, mail::MailError> {
    if let Some(m) = &config.mailer_override {
        return Ok(Some(m.clone()));
    }
    let (Some(smtp), Some(from)) = (&config.smtp, &config.email_from) else { return Ok(None) };
    Ok(Some(Arc::new(mail::SmtpMailer::new(smtp, from.mailbox.clone())?)))
}

/// 一直连着的设备刷新一次 `last_seen_ms` / `last_ip_prefix`（docs/spec/hub.md § 3.1）：对路由表里此刻的永久连接拍个快照，
/// 一批写进库。连接上下线时各自写一次（`ws::conn`），这里只管「一直连着」的那些，所以连了几天的设备也不会显得很久没出现。
/// 临时连接和预览连接不是设备，不在快照里。日志只记个数。
async fn refresh_devices_seen(state: &AppState) {
    let seen: Vec<store::DeviceSeen> = state
        .registry
        .permanent_endpoints()
        .into_iter()
        .map(|(id, ip)| store::DeviceSeen { id, ip_prefix: util::ip_prefix(ip) })
        .collect();
    if seen.is_empty() {
        return;
    }
    match state.store.touch_devices_seen(&seen, now_ms()).await {
        Ok(()) => tracing::debug!(devices = seen.len(), "refreshed last_seen of connected devices"),
        Err(e) => tracing::warn!(error = %e, devices = seen.len(), "failed to refresh last_seen of connected devices"),
    }
}

/// 写一行采样（ADR-68 第 6 条）：`ts_ms` 是对齐的整点，`counters` 是上一行之后各计数器的增量（调用方已经算好），
/// 在线计数此刻现取，总数查一次库。日志只记失败。
async fn write_sample(state: &AppState, ts_ms: u64, counters: metrics::CounterValues) {
    let online = state.registry.online_stats(now_ms(), 0);
    let stats = match state.store.stats().await {
        Ok(stats) => stats,
        Err(e) => {
            tracing::warn!(error = %e, "failed to take a sample: cannot count accounts and devices");
            return;
        }
    };
    let sample = store::Sample {
        ts_ms,
        online_accounts: online.accounts as u64,
        online_devices: online.devices as u64,
        online_daemons: online.daemons as u64,
        online_clients: online.clients as u64,
        connections: online.connections as u64,
        previews: online.previews as u64,
        accounts: stats.accounts,
        devices: stats.devices,
        counters,
    };
    if let Err(e) = state.store.insert_sample(&sample).await {
        tracing::warn!(error = %e, "failed to write a sample");
    }
}

/// 下一个采样整点（墙上时间对齐到 `interval`，而且在 `after` 之后）对应的 tokio 时刻，和那个整点的毫秒时间戳。
/// 定时器比墙上时间早醒一点时，不会再算出刚写过的那个整点。
fn next_sample_at(interval: Duration, after: u64) -> (tokio::time::Instant, u64) {
    let interval_ms = (interval.as_millis() as u64).max(1);
    let now = now_ms();
    let at = metrics::samples::next_boundary(now.max(after), interval_ms);
    (tokio::time::Instant::now() + Duration::from_millis(at.saturating_sub(now)), at)
}

/// 定时清理：过期的配对登记 / 撮合和接入会话（每秒）、限速桶、过期会话、过期的邮箱验证码 / 预览令牌 / OAuth state（每分钟）、
/// 90 天前的审计和 30 天前的采样（每小时）。
/// 另外每 `timing.device_seen_refresh` 刷新一次在线设备的 `last_seen`（[`refresh_devices_seen`]），每到 `timing.sample_interval`
/// 的整点写一行采样（[`write_sample`]）。
async fn background_tasks(state: Arc<AppState>) {
    let skip = tokio::time::MissedTickBehavior::Skip;
    let mut every_sec = tokio::time::interval(Duration::from_secs(1));
    let mut every_min = tokio::time::interval(Duration::from_secs(60));
    let mut every_hour = tokio::time::interval(Duration::from_secs(3600));
    // 第一次在一个周期之后：刚启动时还没有连接，连上的设备在认证时已经写过一次。
    let refresh_period = state.config.timing.device_seen_refresh.max(Duration::from_millis(10));
    let mut seen_refresh = tokio::time::interval_at(tokio::time::Instant::now() + refresh_period, refresh_period);
    every_sec.set_missed_tick_behavior(skip);
    every_min.set_missed_tick_behavior(skip);
    every_hour.set_missed_tick_behavior(skip);
    seen_refresh.set_missed_tick_behavior(skip);
    // 刷新在自己的任务里写库，不挡住每秒的清理；上一轮还没写完（库很慢）就跳过这一轮。
    let mut refreshing: Option<JoinHandle<()>> = None;
    // 采样：每次都按墙上时间重新算下一个整点（不攒 tokio 时钟和墙上时间的漂移）。增量相对上一行的快照，第一行相对启动时的零。
    let sample_interval = state.config.timing.sample_interval.max(Duration::from_millis(10));
    let (at, mut sample_ts) = next_sample_at(sample_interval, 0);
    let sample_timer = tokio::time::sleep_until(at);
    tokio::pin!(sample_timer);
    let mut last_counters = metrics::CounterValues::default();
    loop {
        tokio::select! {
            _ = &mut sample_timer => {
                // 计数器的快照在这里同步取（便宜），写库放到后台，不挡住别的定时任务。
                let counters = state.metrics.snapshot();
                let delta = counters.since(&last_counters);
                last_counters = counters;
                let (st, ts) = (state.clone(), sample_ts);
                tokio::spawn(async move { write_sample(&st, ts, delta).await });
                let (at, ts) = next_sample_at(sample_interval, sample_ts);
                sample_ts = ts;
                sample_timer.as_mut().reset(at);
            }
            _ = seen_refresh.tick() => {
                if refreshing.as_ref().is_none_or(|h| h.is_finished()) {
                    let st = state.clone();
                    refreshing = Some(tokio::spawn(async move { refresh_devices_seen(&st).await }));
                } else {
                    tracing::debug!("previous last_seen refresh still running, skipping this round");
                }
            }
            _ = every_sec.tick() => {
                state.broker.sweep();
                state.enrolls.sweep();
            }
            _ = every_min.tick() => {
                state.limits.auth_token.sweep();
                state.limits.ws_upgrade.sweep();
                state.limits.pair_join.sweep();
                state.limits.invite.sweep();
                state.limits.enroll_begin.sweep();
                state.limits.email_send.sweep();
                state.limits.bind_send.sweep();
                state.limits.email_verify.sweep();
                state.limits.bind_verify.sweep();
                state.limits.preview_ws_upgrade.sweep();
                state.account_limits.enroll_begin.sweep();
                state.account_limits.push_api.sweep();
                state.account_limits.email_resend.sweep();
                state.account_limits.email_daily_codes.sweep();
                state.account_limits.email_daily_failures.sweep();
                state.account_limits.notify_device.sweep();
                state.account_limits.notify_email.sweep();
                state.account_limits.preview_tokens.sweep();
                state.preview_budget.sweep();
                state.oauth.sweep();
                if let Some(q) = &state.account_limits.daily_pairings {
                    q.sweep();
                }
                if let Err(e) = state.store.purge_expired_web_sessions(now_ms()).await {
                    tracing::warn!(error = %e, "failed to purge expired sessions");
                }
                if let Err(e) = state.store.purge_expired_email_codes(now_ms()).await {
                    tracing::warn!(error = %e, "failed to purge expired email codes");
                }
                if let Err(e) = state.store.purge_expired_preview_tokens(now_ms()).await {
                    tracing::warn!(error = %e, "failed to purge expired preview tokens");
                }
                if let Err(e) = state.store.purge_expired_oauth_states(now_ms()).await {
                    tracing::warn!(error = %e, "failed to purge expired OAuth states");
                }
            }
            _ = every_hour.tick() => {
                if let Err(e) = state.store.purge_audit_before(now_ms().saturating_sub(store::AUDIT_RETENTION_MS)).await {
                    tracing::warn!(error = %e, "failed to purge old audit entries");
                }
                let samples_before = now_ms().saturating_sub(metrics::samples::SAMPLE_RETENTION_MS);
                if let Err(e) = state.store.purge_samples_before(samples_before).await {
                    tracing::warn!(error = %e, "failed to purge old samples");
                }
            }
        }
    }
}
