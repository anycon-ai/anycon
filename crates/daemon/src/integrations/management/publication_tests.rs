//! 合成接收服务验证规则变更返回前更新授权，并且服务暂不可用时保留本机规则。

use std::convert::Infallible;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use anycon_protocol::webhook::{
    HostedAuthorization, RouteTicket, HOSTED_MAX_BYTES, HOSTED_MAX_EVENTS, HOSTED_RETENTION_MS,
};
use bytes::Bytes;
use http::{Request, Response, StatusCode};
use http_body_util::{BodyExt, Full};
use hyper::body::Incoming;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use tokio::net::TcpListener;

use super::*;
use crate::config::GatewayConfig;
use crate::integrations::tests::{fixture_connection, fixture_headers, fixture_host_with_gateway};
use crate::util::now_ms;

struct FixtureServer {
    offer: HostedOffer,
    reject: AtomicBool,
    published: Mutex<HashMap<String, HostedAuthorization>>,
}

impl FixtureServer {
    async fn handle(&self, req: Request<Incoming>) -> Result<Response<Full<Bytes>>> {
        let path = req.uri().path();
        let response = if path == "/v1/offer" {
            Response::new(Full::new(Bytes::from(serde_json::to_vec(&self.offer)?)))
        } else if path.starts_with("/api/webhook/routes/") && path.ends_with("/ticket") {
            let ticket = RouteTicket { bearer: "b".repeat(64), expires_at_ms: now_ms() + 60_000 };
            Response::new(Full::new(Bytes::from(serde_json::to_vec(&ticket)?)))
        } else if let Some(route_id) = path.strip_prefix("/v1/routes/").and_then(|p| p.strip_suffix("/authorization")) {
            if self.reject.load(Ordering::Relaxed) {
                return Ok(error_response(StatusCode::SERVICE_UNAVAILABLE));
            }
            let route_id = route_id.to_owned();
            let body = req.into_body().collect().await.map_err(|_| Error::Gateway)?.to_bytes();
            let grant: HostedAuthorization = serde_json::from_slice(&body)?;
            self.published.lock().unwrap().insert(route_id, grant);
            error_response(StatusCode::NO_CONTENT)
        } else {
            error_response(StatusCode::NOT_FOUND)
        };
        Ok(response)
    }
}

fn error_response(status: StatusCode) -> Response<Full<Bytes>> {
    Response::builder().status(status).body(Full::default()).unwrap()
}

fn serve(listener: TcpListener, service: Arc<FixtureServer>) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut clients = JoinSet::new();
        loop {
            tokio::select! {
                _ = clients.join_next(), if !clients.is_empty() => {}
                Ok((socket, _)) = listener.accept() => {
                    let service = service.clone();
                    clients.spawn(async move {
                        let service = service_fn(move |request| {
                            let service = service.clone();
                            async move {
                                Ok::<_, Infallible>(service.handle(request).await
                                    .unwrap_or_else(|_| error_response(StatusCode::INTERNAL_SERVER_ERROR)))
                            }
                        });
                        let _ = http1::Builder::new().keep_alive(false)
                            .serve_connection(TokioIo::new(socket), service).await;
                    });
                }
            }
        }
    })
}

async fn arm(i: &Integrations, id: &str, offer: &HostedOffer) -> (GatewayRoute, String) {
    let conn = i.connection(id).await.unwrap();
    let gateway = i.gateway().unwrap();
    let route = gateway.new_route(&offer.operator);
    let path = new_id();
    let terms = IntegrationHostedPreview {
        operator: offer.operator.clone(),
        origin: offer.origin.clone(),
        notice_version: offer.notice_version,
        retention_ms: offer.retention_ms,
        max_events: offer.max_events,
        max_bytes: offer.max_bytes,
        verifier: "fixture".into(),
        credentials: Vec::new(),
        confirmation: String::new(),
    };
    i.stage_route(&conn, &route, "hosted_pending", &encode(&terms).unwrap(), &path).await.unwrap();
    i.set_mode(id, "hosted").await.unwrap();
    (route, path)
}

fn inbox_rule(id: Option<String>, source: String) -> IntegrationRulePutParams {
    IntegrationRulePutParams {
        id,
        source_connection_id: Some(source),
        event: "message.command".into(),
        filters: Default::default(),
        action: IntegrationAction::Inbox,
        target_connection_id: None,
        target: None,
        source_label: None,
    }
}

#[tokio::test]
async fn hosted_rule_changes_publish_before_return_and_retry_without_losing_local_save() {
    let receiver = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let hub = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", receiver.local_addr().unwrap());
    let hub_url = format!("http://{}", hub.local_addr().unwrap());
    let offer = HostedOffer {
        operator: "fixture".into(),
        origin: origin.clone(),
        notice_version: 1,
        retention_ms: HOSTED_RETENTION_MS,
        max_events: HOSTED_MAX_EVENTS,
        max_bytes: HOSTED_MAX_BYTES,
        verifiers: Vec::new(),
    };
    let server =
        Arc::new(FixtureServer { offer, reject: AtomicBool::new(false), published: Mutex::new(HashMap::new()) });
    let hub_task = serve(hub, server.clone());
    let receiver_task = serve(receiver, server.clone());
    let (_tmp, i) = fixture_host_with_gateway(|root| {
        std::fs::write(root.join("device-id"), "a".repeat(32)).unwrap();
        std::fs::write(root.join("token"), "c".repeat(64)).unwrap();
        Gateway::new(GatewayConfig { receiver_url: origin, passthrough: None }, &hub_url, root.join("token")).unwrap()
    })
    .await;
    let first = i.put_connection(fixture_connection("room-X")).await.unwrap();
    let second = i.put_connection(fixture_connection("room-Y")).await.unwrap();
    let (first_route, first_path) = arm(&i, &first.id, &server.offer).await;
    let (second_route, _) = arm(&i, &second.id, &server.offer).await;

    let saved = i.put_rule(inbox_rule(None, first.id.clone())).await.unwrap();
    let (authorization, generation) = i.authorization_snapshot(Some(&first.id)).await.unwrap();
    {
        let published = server.published.lock().unwrap();
        assert_eq!(published[&first_route.id].authorization, authorization);
        assert_eq!(published[&first_route.id].generation, generation);
    }
    i.receive(&first_path, &fixture_headers(), b"{}", now_ms(), Some(&authorization)).await.unwrap();
    let p = IntegrationInboxParams { id: None, todo_id: None, limit: None, cursor: None, pending_only: None };
    assert_eq!(i.inbox(p).await.unwrap().items.len(), 1);

    i.put_rule(inbox_rule(Some(saved.id.clone()), second.id.clone())).await.unwrap();
    for (id, route) in [(&first.id, &first_route), (&second.id, &second_route)] {
        let (authorization, generation) = i.authorization_snapshot(Some(id)).await.unwrap();
        let published = server.published.lock().unwrap();
        assert_eq!(published[&route.id].authorization, authorization);
        assert_eq!(published[&route.id].generation, generation);
    }

    server.reject.store(true, Ordering::Relaxed);
    i.delete_rule(&saved.id).await.unwrap();
    assert!(i.rules_for(Some(&second.id)).await.unwrap().is_empty());
    let status = i.status(false).await.unwrap();
    assert!(!status.connections.iter().find(|c| c.id == first.id).unwrap().hosted_authorization_pending);
    assert!(status.connections.iter().find(|c| c.id == second.id).unwrap().hosted_authorization_pending);
    server.reject.store(false, Ordering::Relaxed);
    i.publish_hosted_authorization(&second.id, &second_route).await.unwrap();
    let status = i.status(false).await.unwrap();
    assert!(status.connections.iter().all(|c| !c.hosted_authorization_pending));
    hub_task.abort();
    receiver_task.abort();
}
