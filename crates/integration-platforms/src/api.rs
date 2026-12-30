//! 发送受限制的平台 HTTPS 请求，向宿主返回脱敏结果。

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anycon_protocol::integration::IntegrationPluginSendResult as Outcome;
use http::{header, HeaderMap, Method, Request, StatusCode};
use http_body_util::{BodyExt, Full, Limited};
use hyper::body::Bytes;
use hyper_rustls::{HttpsConnector, HttpsConnectorBuilder};
use hyper_util::{
    client::legacy::{connect::HttpConnector, Client},
    rt::TokioExecutor,
};
use serde_json::Value;

pub(crate) struct Api {
    client: Client<HttpsConnector<HttpConnector>, Full<Bytes>>,
    #[cfg(test)]
    fake: Option<FakeApi>,
}

pub(crate) struct Response {
    pub(crate) status: StatusCode,
    pub(crate) headers: HeaderMap,
    pub(crate) data: Value,
}

impl Api {
    pub(crate) fn new() -> Self {
        #[allow(deprecated)]
        let provider = std::sync::Arc::new(rustls::crypto::ring::default_provider());
        let connector = HttpsConnectorBuilder::new()
            .with_provider_and_webpki_roots(provider)
            .expect("the ring provider supports the enabled TLS versions")
            .https_only()
            .enable_http1()
            .build();
        // 不使用代理环境，也不自动重试 POST 或跟随重定向。
        Self {
            client: Client::builder(TokioExecutor::new()).retry_canceled_requests(false).build(connector),
            #[cfg(test)]
            fake: None,
        }
    }

    pub(crate) async fn request(
        &self,
        host: &'static str,
        path: &str,
        authorization: Option<&str>,
        data: Option<Value>,
        side_effect: bool,
    ) -> Result<Response, Outcome> {
        let method = if data.is_some() { Method::POST } else { Method::GET };
        let mut request = Request::builder()
            .method(method)
            .uri(format!("https://{host}{path}"))
            .header(header::USER_AGENT, "anycon-integration-platforms");
        if host == "api.github.com" {
            request = request
                .header(header::ACCEPT, "application/vnd.github+json")
                .header("x-github-api-version", "2022-11-28");
        } else {
            request = request.header(header::ACCEPT, "application/json");
        }
        if let Some(token) = authorization {
            request = request.header(header::AUTHORIZATION, format!("Bearer {token}"));
        }
        let bytes = match data {
            Some(data) => {
                request = request.header(header::CONTENT_TYPE, "application/json");
                serde_json::to_vec(&data).map_err(|_| Outcome::Failed)?
            }
            None => Vec::new(),
        };
        let request = request.body(Full::new(Bytes::from(bytes))).map_err(|_| Outcome::Failed)?;
        let network_failure = || {
            if side_effect {
                Outcome::Uncertain
            } else {
                Outcome::Retry { retry_after_ms: Some(5000) }
            }
        };
        // 即使一次投递先取平台令牌，两次调用也在宿主的总时限内完成。
        let response = tokio::time::timeout(Duration::from_secs(4), self.transport(request))
            .await
            .map_err(|_| network_failure())?
            .map_err(|_| network_failure())?;
        if response.status.is_success() {
            return Ok(response);
        }
        let retry_seconds = response
            .headers
            .get(header::RETRY_AFTER)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.parse::<u64>().ok())
            .or_else(|| response.data.pointer("/parameters/retry_after").and_then(Value::as_u64))
            .or_else(|| (host == "api.github.com").then(|| github_rate_limit(&response.headers)).flatten());
        match response.status {
            StatusCode::TOO_MANY_REQUESTS => Err(retry_after(retry_seconds)),
            StatusCode::FORBIDDEN if retry_seconds.is_some() => Err(retry_after(retry_seconds)),
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => Err(Outcome::Unauthorized),
            // 飞书在 HTTP 400 返回应用权限、目标范围以及限流等具体错误。
            StatusCode::BAD_REQUEST
                if host == "open.feishu.cn" && response.data["code"].as_i64().is_some_and(|code| code != 0) =>
            {
                Ok(response)
            }
            status if status.is_server_error() => Err(network_failure()),
            _ => Err(Outcome::Failed),
        }
    }

    async fn transport(&self, request: Request<Full<Bytes>>) -> Result<Response, ()> {
        #[cfg(test)]
        if let Some(fake) = &self.fake {
            return fake.respond(request).await;
        }
        let response = self.client.request(request).await.map_err(|_| ())?;
        let (parts, body) = response.into_parts();
        let bytes = Limited::new(body, 128 * 1024).collect().await.map_err(|_| ())?.to_bytes();
        let data = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        Ok(Response { status: parts.status, headers: parts.headers, data })
    }
}

fn github_rate_limit(headers: &HeaderMap) -> Option<u64> {
    if headers.get("x-ratelimit-remaining")? != "0" {
        return None;
    }
    let reset = headers.get("x-ratelimit-reset")?.to_str().ok()?.parse::<u64>().ok()?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
    Some(reset.saturating_sub(now))
}

pub(crate) fn retry_after(seconds: Option<u64>) -> Outcome {
    Outcome::Retry { retry_after_ms: Some(seconds.unwrap_or(5).max(1).saturating_mul(1000)) }
}

pub(crate) fn sent(id: impl Into<String>) -> Outcome {
    Outcome::Sent { external_id: Some(id.into()) }
}

#[cfg(test)]
pub(crate) use fake::{FakeResponse, RecordedRequests};

#[cfg(test)]
use fake::FakeApi;

#[cfg(test)]
mod fake {
    use std::{
        collections::VecDeque,
        sync::{Arc, Mutex},
    };

    use super::*;

    pub(crate) type RecordedRequests = Arc<Mutex<Vec<RecordedRequest>>>;

    pub(crate) struct RecordedRequest {
        pub(crate) method: Method,
        pub(crate) uri: http::Uri,
        pub(crate) headers: HeaderMap,
        pub(crate) data: Value,
    }

    pub(crate) enum FakeResponse {
        Reply(Response),
        Timeout,
    }

    impl FakeResponse {
        pub(crate) fn json(status: StatusCode, data: Value) -> Self {
            Self::Reply(Response { status, headers: HeaderMap::new(), data })
        }
    }

    pub(super) struct FakeApi {
        pub(super) requests: RecordedRequests,
        pub(super) responses: Mutex<VecDeque<FakeResponse>>,
    }

    impl FakeApi {
        pub(super) async fn respond(&self, request: Request<Full<Bytes>>) -> Result<Response, ()> {
            let (parts, body) = request.into_parts();
            let bytes = body.collect().await.unwrap().to_bytes();
            self.requests.lock().unwrap().push(RecordedRequest {
                method: parts.method,
                uri: parts.uri,
                headers: parts.headers,
                data: serde_json::from_slice(&bytes).unwrap_or(Value::Null),
            });
            let response = self.responses.lock().unwrap().pop_front().expect("unexpected platform request");
            match response {
                FakeResponse::Reply(response) => Ok(response),
                FakeResponse::Timeout => std::future::pending().await,
            }
        }
    }

    impl Api {
        pub(crate) fn with_fake(responses: impl IntoIterator<Item = FakeResponse>) -> (Self, RecordedRequests) {
            let requests = RecordedRequests::default();
            let mut api = Self::new();
            api.fake =
                Some(FakeApi { requests: requests.clone(), responses: Mutex::new(responses.into_iter().collect()) });
            (api, requests)
        }
    }
}
