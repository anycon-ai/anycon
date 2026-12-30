//! 独立接收服务只向 hub 查询入口状态，从不发送回调路径、正文或平台密钥。

use std::sync::Arc;
use std::time::Duration;

use anycon_protocol::webhook::{valid_hex, RouteAccess, RouteAccessResult, RouteMode, RouteOwner};
use axum::body::Bytes;
use axum::http::{header, HeaderValue, Request, StatusCode};
use http_body_util::{BodyExt, Full, Limited};
use hyper_rustls::{HttpsConnector, HttpsConnectorBuilder};
use hyper_util::client::legacy::{connect::HttpConnector, Client};
use hyper_util::rt::{TokioExecutor, TokioTimer};
use url::Url;

use crate::ApiError;

pub(crate) struct Hub {
    origin: String,
    service_token: String,
    client: Client<HttpsConnector<HttpConnector>, Full<Bytes>>,
}

impl Hub {
    pub fn new(origin: Url, service_token: String) -> anyhow::Result<Self> {
        anyhow::ensure!(
            valid_hex(&service_token, 64),
            "ANYCON_WEBHOOK_SERVICE_TOKEN must be 64 lowercase hex characters"
        );
        #[allow(deprecated)]
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let connector = HttpsConnectorBuilder::new()
            .with_provider_and_webpki_roots(provider)?
            .https_or_http()
            .enable_http1()
            .build();
        // 不跟随重定向，也不把认证查询交给系统代理。
        let client = Client::builder(TokioExecutor::new())
            .pool_timer(TokioTimer::new())
            .pool_idle_timeout(Duration::from_secs(30))
            .pool_max_idle_per_host(8)
            .retry_canceled_requests(false)
            .build(connector);
        Ok(Self { origin: origin.as_str().trim_end_matches('/').to_owned(), service_token, client })
    }

    /// `None` 表示入口已撤销或不存在。hub 故障则报错，既不收件也不清除存量。
    pub async fn access(&self, id: &str, bearer: Option<&str>) -> Result<Option<RouteOwner>, ApiError> {
        let request = RouteAccess { bearer: bearer.map(str::to_owned) };
        let body = serde_json::to_vec(&request).map_err(ApiError::internal)?;
        let mut authorization =
            HeaderValue::from_str(&format!("Bearer {}", self.service_token)).map_err(ApiError::internal)?;
        authorization.set_sensitive(true);
        let request = Request::post(format!("{}/api/webhook/routes/{id}/access", self.origin))
            .header(header::AUTHORIZATION, authorization)
            .header(header::CONTENT_TYPE, "application/json")
            .header("x-anycon", "1")
            .body(Full::new(Bytes::from(body)))
            .map_err(ApiError::internal)?;
        let exchange = async {
            let response = self.client.request(request).await.map_err(ApiError::internal)?;
            if response.status() != StatusCode::OK {
                return Err(ApiError::Unavailable);
            }
            Ok(Limited::new(response.into_body(), 4096).collect().await.map_err(ApiError::internal)?.to_bytes())
        };
        let body = tokio::time::timeout(Duration::from_secs(3), exchange).await.map_err(ApiError::internal)??;
        match serde_json::from_slice(&body).map_err(ApiError::internal)? {
            RouteAccessResult::Active { owner } => Ok(Some(owner)),
            RouteAccessResult::Gone { route_id } if route_id == id => Ok(None),
            RouteAccessResult::Gone { .. } => Err(ApiError::Unavailable),
        }
    }

    pub async fn require(&self, id: &str, mode: RouteMode, bearer: Option<&str>) -> Result<RouteOwner, ApiError> {
        let owner = self.access(id, bearer).await?.filter(|owner| owner.mode == mode).ok_or(ApiError::NotFound)?;
        if owner.suspended {
            return Err(ApiError::Unavailable);
        }
        Ok(owner)
    }
}
