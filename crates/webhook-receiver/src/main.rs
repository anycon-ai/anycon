//! Webhook 独立接收和透传进程。

use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use anycon_protocol::webhook::{HostedOffer, HostedVerifier, HOSTED_MAX_BYTES, HOSTED_MAX_EVENTS, HOSTED_RETENTION_MS};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use rand::rngs::OsRng;
use rand::RngCore;
use tokio::net::TcpListener;
use tokio::sync::Semaphore;
use url::Url;

mod hosted;
mod hub;
mod passthrough;
mod queue;
#[cfg(test)]
mod tests;

use hub::Hub;
use queue::Queue;

struct App {
    hub: Hub,
    hosted: Option<Hosted>,
    passthrough: Option<passthrough::Ingress>,
    operator: String,
    http: Semaphore,
    authority: String,
}

struct Hosted {
    queue: Queue,
    offer: HostedOffer,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ApiError {
    Denied,
    Format,
    NotFound,
    Conflict,
    Full,
    Unavailable,
}

impl ApiError {
    fn internal<T>(_: T) -> Self {
        Self::Unavailable
    }
}

impl From<sqlx::Error> for ApiError {
    fn from(error: sqlx::Error) -> Self {
        // 数据库错误可能带查询参数，只允许固定类别进日志。
        tracing::warn!(database = true, "webhook receiver storage error");
        Self::internal(error)
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let status = match self {
            Self::Denied => StatusCode::UNAUTHORIZED,
            Self::Format => StatusCode::BAD_REQUEST,
            Self::NotFound => StatusCode::NOT_FOUND,
            Self::Conflict => StatusCode::CONFLICT,
            Self::Full | Self::Unavailable => StatusCode::SERVICE_UNAVAILABLE,
        };
        status.into_response()
    }
}

fn env(name: &'static str) -> anyhow::Result<String> {
    std::env::var(name).map_err(|_| anyhow::anyhow!("{name} is required"))
}

fn optional_env(name: &'static str) -> anyhow::Result<Option<String>> {
    match std::env::var(name) {
        Ok(value) => Ok(Some(value)),
        Err(std::env::VarError::NotPresent) => Ok(None),
        Err(std::env::VarError::NotUnicode(_)) => anyhow::bail!("{name} must be valid UTF-8"),
    }
}

fn address(name: &'static str, value: &str) -> anyhow::Result<SocketAddr> {
    value.parse().map_err(|_| anyhow::anyhow!("{name} must be an IP address and port"))
}

/// 本地开发只允许显式回环的明文；远程端点必须检查 HTTPS 证书。
fn secure_url(raw: &str, allow_path: bool) -> anyhow::Result<Url> {
    let bad = || anyhow::anyhow!("invalid webhook service URL");
    let url = Url::parse(raw).map_err(|_| bad())?;
    let host = url.host_str().ok_or_else(bad)?;
    let loopback =
        host == "localhost" || host.trim_matches(['[', ']']).parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback());
    if !(url.scheme() == "https" || (url.scheme() == "http" && loopback))
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || (!allow_path && url.path() != "/")
    {
        return Err(bad());
    }
    Ok(url)
}

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as u64
}

fn random_id() -> String {
    let mut raw = [0u8; 16];
    OsRng.fill_bytes(&mut raw);
    hex::encode(raw)
}

fn offer(operator: String, origin: String) -> HostedOffer {
    let verifiers = [
        ("github.hmac.v1", &["webhook_secret"][..]),
        ("feishu.events.v1", &["encrypt_key", "verification_token"][..]),
        ("telegram.token.v1", &["secret_token"][..]),
    ];
    HostedOffer {
        operator,
        origin,
        notice_version: 1,
        retention_ms: HOSTED_RETENTION_MS,
        max_events: HOSTED_MAX_EVENTS,
        max_bytes: HOSTED_MAX_BYTES,
        verifiers: verifiers
            .into_iter()
            .map(|(id, keys)| HostedVerifier {
                id: id.to_owned(),
                secrets: keys.iter().map(|key| (*key).to_owned()).collect(),
            })
            .collect(),
    }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt().with_env_filter("anycon_webhook_receiver=info").init();
    let public = secure_url(&env("ANYCON_WEBHOOK_RECEIVER_ORIGIN")?, false)?;
    let operator = env("ANYCON_WEBHOOK_OPERATOR")?;
    anyhow::ensure!(
        !operator.trim().is_empty() && operator.len() <= 256 && !operator.chars().any(char::is_control),
        "ANYCON_WEBHOOK_OPERATOR must identify the operator"
    );
    let hub_url = secure_url(&env("ANYCON_WEBHOOK_HUB_URL")?, true)?;
    anyhow::ensure!(public.origin() != hub_url.origin(), "hub and webhook receiver must have separate origins");
    let hub = Hub::new(hub_url, env("ANYCON_WEBHOOK_SERVICE_TOKEN")?)?;
    let control = optional_env("ANYCON_WEBHOOK_RECEIVER_LISTEN")?.unwrap_or_else(|| "127.0.0.1:8960".into());
    let addr = address("ANYCON_WEBHOOK_RECEIVER_LISTEN", &control)?;
    anyhow::ensure!(addr.ip().is_loopback(), "ANYCON_WEBHOOK_RECEIVER_LISTEN must use a loopback address");
    let passthrough = optional_env("ANYCON_WEBHOOK_PASSTHROUGH_LISTEN")?
        .map(|s| address("ANYCON_WEBHOOK_PASSTHROUGH_LISTEN", &s))
        .transpose()?;
    let hosted = if let Some(key) = optional_env("ANYCON_WEBHOOK_STORAGE_KEY")? {
        anyhow::ensure!(
            anycon_protocol::webhook::valid_hex(&key, 64),
            "ANYCON_WEBHOOK_STORAGE_KEY must be 64 lowercase hex characters"
        );
        let mut raw = [0u8; 32];
        hex::decode_to_slice(key, &mut raw)?;
        let directory = PathBuf::from(env("ANYCON_WEBHOOK_DATA_DIR")?);
        if !directory.exists() {
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                std::fs::DirBuilder::new().recursive(true).mode(0o700).create(&directory)?;
            }
            #[cfg(not(unix))]
            tokio::fs::create_dir_all(&directory).await?;
        }
        let queue = Queue::open(&directory.join("hosted.sqlite"), &raw).await?;
        queue.expire(now_ms()).await.map_err(|_| anyhow::anyhow!("could not clean expired webhook deliveries"))?;
        Some(Hosted { queue, offer: offer(operator.clone(), public.origin().ascii_serialization()) })
    } else {
        None
    };
    anyhow::ensure!(hosted.is_some() || passthrough.is_some(), "enable hosted receipt or the TLS passthrough listener");
    let app = Arc::new(App {
        hub,
        hosted,
        passthrough: passthrough.map(|_| passthrough::Ingress::new()),
        operator,
        http: Semaphore::new(64),
        authority: public.origin().ascii_serialization().split_once("://").expect("HTTP origin").1.to_owned(),
    });
    let control = TcpListener::bind(addr).await?;
    if let Some(addr) = passthrough {
        let listener = TcpListener::bind(addr).await?;
        tokio::spawn(passthrough::serve(Arc::clone(&app), listener));
    }
    if app.hosted.is_some() {
        tokio::spawn(hosted::maintain(Arc::clone(&app)));
    }
    tracing::info!(hosted = app.hosted.is_some(), passthrough = app.passthrough.is_some(), "webhook receiver ready");
    axum::serve(control, hosted::router(app)).await?;
    Ok(())
}
