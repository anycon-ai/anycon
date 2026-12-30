//! 节点通过出站 WebSocket 获得原始 TLS 流。TLS 终止后只处理集成回调。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use anycon_protocol::webhook::{valid_id, RouteMode, MAX_BODY_BYTES, MAX_HEADER_BYTES, MAX_TUNNEL_FRAME, PATH_PREFIX};
use bytes::Bytes;
use futures::{SinkExt, StreamExt};
use http::{header, HeaderValue, Method, Response, StatusCode};
use http_body_util::{BodyExt, Full, Limited};
use hyper::body::Incoming;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper_util::rt::{TokioIo, TokioTimer};
use rustls::pki_types::{pem::PemObject, CertificateDer, PrivateKeyDer};
use rustls::server::ResolvesServerCertUsingSni;
use rustls::sign::CertifiedKey;
use rustls::ServerConfig;
use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream};
use tokio::time::Instant;
use tokio_rustls::TlsAcceptor;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::Connector;

use super::{origin, Gateway, GatewayError, GatewayRoute, HookError, Integrations, PassthroughConfig, Result};
use crate::hub::WsStream;
use crate::util::now_ms;

pub(super) async fn tls(config: &PassthroughConfig, hostname: &str) -> Result<TlsAcceptor> {
    let certs = tokio::fs::read(&config.cert).await.map_err(|_| GatewayError::Certificate)?;
    let key = tokio::fs::read(&config.key).await.map_err(|_| GatewayError::Certificate)?;
    let certs = CertificateDer::pem_slice_iter(&certs)
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(|_| GatewayError::Certificate)?;
    let key = PrivateKeyDer::from_pem_slice(&key).map_err(|_| GatewayError::Certificate)?;
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let certified = CertifiedKey::from_der(certs, key, &provider).map_err(|_| GatewayError::Certificate)?;
    let mut resolver = ResolvesServerCertUsingSni::new();
    resolver.add(hostname, certified).map_err(|_| GatewayError::Certificate)?;
    let mut tls = ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|_| GatewayError::Certificate)?
        .with_no_client_auth()
        .with_cert_resolver(Arc::new(resolver));
    tls.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(TlsAcceptor::from(Arc::new(tls)))
}

pub(super) async fn uplink(gateway: Arc<Gateway>, integrations: Arc<Integrations>) {
    let Some(config) = &gateway.passthrough else { return };
    loop {
        if let Some(route) = integrations.passthrough_route().await {
            if connect(&gateway, config, route, Arc::clone(&integrations)).await.is_ok() {
                continue;
            }
        }
        let jitter = rand::random::<u64>() % 500;
        tokio::time::sleep(Duration::from_millis(1_000 + jitter)).await;
    }
}

async fn connect(
    gateway: &Gateway,
    config: &PassthroughConfig,
    route: GatewayRoute,
    integration: Arc<Integrations>,
) -> Result<()> {
    let offer = gateway.passthrough_offer().await?;
    gateway.check_route(&route, &offer.operator)?;
    let (_, target) = origin(&offer.origin)?;
    let owner = gateway.owner(&route, RouteMode::Passthrough).await?;
    if owner.hostname.as_deref() != Some(&target.host) {
        return Err(GatewayError::AuthorizationChanged);
    }
    let tls = tls(config, &target.host).await?;
    let url = gateway.receiver_url.replacen("http", "ws", 1);
    let mut request =
        format!("{url}/v1/passthrough/{}", route.id).into_client_request().map_err(|_| GatewayError::Configuration)?;
    let ticket = gateway.ticket(&route).await?;
    let mut header = HeaderValue::from_str(&format!("Bearer {ticket}")).map_err(|_| GatewayError::Configuration)?;
    header.set_sensitive(true);
    request.headers_mut().insert(header::AUTHORIZATION, header);
    let config = WebSocketConfig::default()
        .max_frame_size(Some(MAX_TUNNEL_FRAME))
        .max_message_size(Some(MAX_TUNNEL_FRAME))
        .write_buffer_size(0)
        .max_write_buffer_size(4 * MAX_TUNNEL_FRAME);
    let work = tokio_tungstenite::connect_async_tls_with_config(
        request,
        Some(config),
        true,
        Some(Connector::Rustls(crate::hub::tls_config())),
    );
    let (mut ws, _) = tokio::time::timeout(Duration::from_secs(5), work)
        .await
        .map_err(|_| GatewayError::Unavailable)?
        .map_err(|_| GatewayError::Unavailable)?;
    // 入口仅在需要时交付第一批 ClientHello 字节。空闲 WebSocket 不承载 HTTP。
    let opened = Instant::now();
    let first = tokio::time::timeout(Duration::from_secs(30), first_bytes(&mut ws))
        .await
        .map_err(|_| GatewayError::Unavailable)?;
    let Some(first) = first else {
        // 到了空闲轮换时间就立即补位，刚连上便被关掉要退避。
        return if opened.elapsed() >= Duration::from_secs(15) { Ok(()) } else { Err(GatewayError::Unavailable) };
    };
    let (network, application) = tokio::io::duplex(2 * MAX_TUNNEL_FRAME);
    let exchange = relay(ws, network, first);
    let serve = serve_tls(tls, application, target.authority, integration);
    let (_, served) = tokio::time::timeout(Duration::from_secs(15), async { tokio::join!(exchange, serve) })
        .await
        .map_err(|_| GatewayError::Unavailable)?;
    served
}

async fn first_bytes(ws: &mut WsStream) -> Option<Bytes> {
    loop {
        match ws.next().await?.ok()? {
            Message::Binary(bytes) if !bytes.is_empty() => return Some(bytes),
            Message::Ping(_) | Message::Pong(_) => {}
            _ => return None,
        }
    }
}

async fn relay(mut ws: WsStream, mut io: DuplexStream, initial: Bytes) -> Option<()> {
    io.write_all(&initial).await.ok()?;
    let mut buffer = [0u8; MAX_TUNNEL_FRAME];
    let mut bytes = initial.len();
    loop {
        tokio::select! {
            read = io.read(&mut buffer) => {
                let count = read.ok()?;
                bytes += count;
                if count == 0 {
                    let _ = ws.close(None).await;
                    return Some(());
                }
                if bytes > 3 * MAX_BODY_BYTES { return None; }
                ws.send(Message::Binary(buffer[..count].to_vec().into())).await.ok()?;
            }
            item = ws.next() => match item?.ok()? {
                Message::Binary(data) => {
                    bytes += data.len();
                    if bytes > 3 * MAX_BODY_BYTES { return None; }
                    io.write_all(&data).await.ok()?;
                }
                Message::Ping(_) | Message::Pong(_) => {}
                _ => return None,
            }
        }
    }
}

async fn serve_tls(
    tls: TlsAcceptor,
    io: DuplexStream,
    authority: String,
    integrations: Arc<Integrations>,
) -> Result<()> {
    let tls = tokio::time::timeout(Duration::from_secs(5), tls.accept(io))
        .await
        .map_err(|_| GatewayError::Unavailable)?
        .map_err(|_| GatewayError::Unavailable)?;
    let handled = AtomicBool::new(false);
    let service = service_fn(|req| {
        let (authority, integrations, handled) = (&authority, &integrations, &handled);
        async move {
            let response = webhook(req, authority, integrations).await;
            handled.store(true, Ordering::Relaxed);
            response
        }
    });
    let _ = http1::Builder::new()
        .keep_alive(false)
        .max_buf_size(MAX_HEADER_BYTES)
        .timer(TokioTimer::new())
        .header_read_timeout(Duration::from_secs(4))
        .serve_connection(TokioIo::new(tls), service)
        .await;
    // 对方收到 HTTP 响应后可能直接关闭 TCP，省略 TLS close_notify。这种正常交换也要立即补位。
    if handled.load(Ordering::Relaxed) {
        Ok(())
    } else {
        Err(GatewayError::Unavailable)
    }
}

async fn webhook(
    req: http::Request<Incoming>,
    authority: &str,
    integrations: &Integrations,
) -> std::result::Result<Response<Full<Bytes>>, std::convert::Infallible> {
    let response = match webhook_inner(req, authority, integrations).await {
        Ok(Some(challenge)) => {
            let json = serde_json::json!({ "challenge": challenge }).to_string();
            Response::builder()
                .header(header::CONTENT_TYPE, "application/json")
                .body(Full::new(Bytes::from(json)))
                .expect("fixed response headers")
        }
        Ok(None) => empty(StatusCode::OK),
        Err(status) => empty(status),
    };
    Ok(response)
}

fn empty(status: StatusCode) -> Response<Full<Bytes>> {
    Response::builder().status(status).body(Full::new(Bytes::new())).expect("fixed response status")
}

async fn webhook_inner(
    req: http::Request<Incoming>,
    authority: &str,
    integrations: &Integrations,
) -> std::result::Result<Option<String>, StatusCode> {
    let (parts, body) = req.into_parts();
    let path = parts.uri.path().strip_prefix(PATH_PREFIX).filter(|path| valid_id(path)).ok_or(StatusCode::NOT_FOUND)?;
    let host = parts.headers.get(header::HOST).and_then(|host| host.to_str().ok());
    if parts.uri.scheme().is_some()
        || parts.uri.authority().is_some()
        || parts.uri.query().is_some()
        || !host.is_some_and(|host| {
            host.eq_ignore_ascii_case(authority)
                || host.strip_suffix(":443").is_some_and(|host| host.eq_ignore_ascii_case(authority))
        })
    {
        return Err(StatusCode::NOT_FOUND);
    }
    if parts.method != Method::POST {
        return Err(StatusCode::METHOD_NOT_ALLOWED);
    }
    let body =
        Limited::new(body, MAX_BODY_BYTES).collect().await.map_err(|_| StatusCode::PAYLOAD_TOO_LARGE)?.to_bytes();
    let received =
        integrations.receive_passthrough(path, &parts.headers, &body, now_ms()).await.map_err(|err| match err {
            HookError::Authentication => StatusCode::UNAUTHORIZED,
            HookError::NotFound => StatusCode::NOT_FOUND,
            HookError::TooLarge => StatusCode::PAYLOAD_TOO_LARGE,
            HookError::Unsupported => StatusCode::UNSUPPORTED_MEDIA_TYPE,
            HookError::Unavailable => StatusCode::SERVICE_UNAVAILABLE,
        })?;
    Ok(received.challenge)
}
