//! 回环测试使用真实 hub、托管数据库、平台校验和 TLS 字节传输。

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use anycon_hub::store::NewDevice;
use anycon_hub::util::{hash_token, new_id, new_secret};
use anycon_protocol::webhook::{
    ByteString, ClaimedDelivery, DeliveryClaim, DeliveryReceipt, HostedAuthorization, HostedDelivery, HostedEnrollment,
    HostedRegistration, HostedStatus, RouteMode, RouteOwner, RouteRegistration, RouteRevocation, RouteTicket,
    RouteTicketRequest, SealedDelivery, HOSTED_RETENTION_MS,
};
use anycon_protocol::DeviceKind;
use crypto_box::SecretKey;
use futures::{SinkExt, StreamExt};
use rand::rngs::OsRng;
use reqwest::{Client, Method, StatusCode};
use rustls::pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer, ServerName};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Semaphore;
use tokio::task::JoinHandle;
use tokio_rustls::{TlsAcceptor, TlsConnector};
use tokio_tungstenite::tungstenite::{client::IntoClientRequest, Message};

use crate::hub::Hub;
use crate::queue::{digest, Queue};
use crate::{hosted, now_ms, offer, passthrough, ApiError, App, Hosted};

const OPERATOR: &str = "Test Operator";
const PRIVATE_EVENT: &str = "offline test event payload";
const SECRET: &str = "test_telegram_webhook_only";
const SERVICE: &str = "3b3b3b3b3b3b3b3b3b3b3b3b3b3b3b3b3b3b3b3b3b3b3b3b3b3b3b3b3b3b3b3b";
const STORAGE_KEY: [u8; 32] = [0x2c; 32];

struct Fixture {
    data: tempfile::TempDir,
    hub: anycon_hub::Handle,
    http: Client,
    node: String,
    node_token: String,
    neighbor_token: String,
    hostname: String,
    receiver: Receiver,
}

struct Receiver {
    app: Arc<App>,
    origin: String,
    raw: std::net::SocketAddr,
    tasks: [JoinHandle<()>; 2],
}

impl Drop for Receiver {
    fn drop(&mut self) {
        self.tasks.iter().for_each(JoinHandle::abort);
    }
}

impl Receiver {
    async fn setup(dir: &Path, hub: &str, bind: Option<std::net::SocketAddr>) -> Self {
        let http = TcpListener::bind(bind.unwrap_or_else(|| "127.0.0.1:0".parse().unwrap())).await.unwrap();
        let origin = format!("http://{}", http.local_addr().unwrap());
        let raw = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let raw_addr = raw.local_addr().unwrap();
        let url = reqwest::Url::parse(&origin).unwrap();
        let authority = origin.strip_prefix("http://").unwrap().to_owned();
        assert_eq!(url.origin().ascii_serialization(), origin);
        let app = Arc::new(App {
            hub: Hub::new(reqwest::Url::parse(hub).unwrap(), SERVICE.to_owned()).unwrap(),
            hosted: Some(Hosted {
                queue: Queue::open(&dir.join("hosted.db"), &STORAGE_KEY).await.unwrap(),
                offer: offer(OPERATOR.into(), origin.clone()),
            }),
            passthrough: Some(passthrough::Ingress::new()),
            operator: OPERATOR.into(),
            authority,
            http: Semaphore::new(64),
        });
        let router = hosted::router(Arc::clone(&app));
        let http_task = tokio::spawn(async move { axum::serve(http, router).await.unwrap() });
        let raw_task = tokio::spawn(passthrough::serve(Arc::clone(&app), raw));
        Self { app, origin, raw: raw_addr, tasks: [http_task, raw_task] }
    }
}

impl Fixture {
    async fn setup() -> Self {
        let data = tempfile::tempdir().unwrap();
        let node = new_id();
        let hostname = format!("{}.pass.example.test", new_id());
        let mut config = anycon_hub::Config::new("https://hub.example.test", data.path()).unwrap();
        config.listen = "127.0.0.1:0".parse().unwrap();
        config.webhook_service_token = Some(SERVICE.to_owned());
        config.webhook_passthrough_suffix = Some("pass.example.test".into());
        config.webhook_passthrough_nodes.insert(hostname.clone(), node.clone());
        let hub = anycon_hub::run(config).await.unwrap();
        let store = hub.store();
        let alpha = store.create_account("alpha", false, now_ms()).await.unwrap();
        let beta = store.create_account("beta", false, now_ms()).await.unwrap();
        let node_token = new_secret();
        let neighbor_token = new_secret();
        for (account, id, token) in [(&alpha.id, node.clone(), &node_token), (&beta.id, new_id(), &neighbor_token)] {
            store
                .create_device(
                    NewDevice {
                        id,
                        account_id: account.clone(),
                        kind: DeviceKind::Daemon,
                        name: "Test".into(),
                        platform: "test".into(),
                        origin: None,
                        token_hash: hash_token(token),
                    },
                    now_ms(),
                )
                .await
                .unwrap();
        }
        let receiver = Receiver::setup(data.path(), &hub.base_url(), None).await;
        let http =
            Client::builder().no_proxy().pool_max_idle_per_host(0).timeout(Duration::from_secs(5)).build().unwrap();
        Self { data, hub, http, node, node_token, neighbor_token, hostname, receiver }
    }

    async fn register(
        &self,
        id: &str,
        mode: RouteMode,
        hostname: Option<String>,
        bearer: &str,
        device: &str,
    ) -> StatusCode {
        self.http
            .post(format!("{}/api/webhook/routes", self.hub.base_url()))
            .bearer_auth(device)
            .header("x-anycon", "1")
            .json(&RouteRegistration { id: id.to_owned(), mode, hostname, bearer_hash: digest(bearer.as_bytes()) })
            .send()
            .await
            .unwrap()
            .status()
    }

    fn route(&self, method: Method, id: &str, suffix: &str, bearer: &str) -> reqwest::RequestBuilder {
        self.http.request(method, format!("{}/v1/routes/{id}{suffix}", self.receiver.origin)).bearer_auth(bearer)
    }

    async fn ingest(&self, path: &str, update: i64, secret: &str) -> StatusCode {
        self.http
            .post(format!("{}/hooks/v1/{path}", self.receiver.origin))
            .header("X-Telegram-Bot-Api-Secret-Token", secret)
            .header("Cookie", "private_transport_cookie=secret")
            .json(&serde_json::json!({ "update_id": update, "message": { "text": PRIVATE_EVENT } }))
            .send()
            .await
            .unwrap()
            .status()
    }

    async fn next(&self, id: &str, bearer: &str, claimant: &str) -> Option<ClaimedDelivery> {
        let response = self
            .route(Method::POST, id, "/next", bearer)
            .json(&DeliveryClaim { claimant: claimant.to_owned() })
            .send()
            .await
            .unwrap();
        if response.status() == StatusCode::NO_CONTENT {
            return None;
        }
        assert_eq!(response.status(), StatusCode::OK);
        Some(rmp_serde::from_slice(&response.bytes().await.unwrap()).unwrap())
    }

    async fn revoke(&self, route: &str, token: &str) -> bool {
        let response = self
            .http
            .delete(format!("{}/api/webhook/routes/{route}", self.hub.base_url()))
            .bearer_auth(token)
            .header("x-anycon", "1")
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let revoked: RouteRevocation = response.json().await.unwrap();
        assert_eq!(revoked.route_id, route);
        revoked.was_registered
    }

    async fn ticket(&self, id: &str, proof: &str, node_token: &str) -> Result<RouteTicket, StatusCode> {
        let response = self
            .http
            .post(format!("{}/api/webhook/routes/{id}/ticket", self.hub.base_url()))
            .bearer_auth(node_token)
            .header("x-anycon", "1")
            .json(&RouteTicketRequest { proof: proof.to_owned() })
            .send()
            .await
            .unwrap();
        if response.status() != StatusCode::OK {
            return Err(response.status());
        }
        Ok(response.json().await.unwrap())
    }
}

async fn enroll(
    fixture: &Fixture,
    route: &str,
    bearer: &str,
    path: &str,
    verifier: &str,
    secrets: BTreeMap<String, String>,
) -> (SecretKey, String) {
    assert_eq!(
        fixture.register(route, RouteMode::Hosted, None, bearer, &fixture.node_token).await,
        StatusCode::NO_CONTENT
    );
    let ticket = fixture.ticket(route, bearer, &fixture.node_token).await.ok().unwrap().bearer;
    let key = SecretKey::generate(&mut OsRng);
    let enrollment = HostedEnrollment {
        path: path.into(),
        authorization: new_id(),
        generation: 1,
        verifier: verifier.into(),
        secrets,
        offer: offer(OPERATOR.into(), fixture.receiver.origin.clone()),
    };
    let registration = HostedRegistration { encryption_key: *key.public_key().as_bytes(), enrollment };
    let response = fixture.route(Method::PUT, route, "", &ticket).json(&registration).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    (key, ticket)
}

#[tokio::test]
async fn offline_receipt_survives_restart_and_lost_ack_and_drains_without_new_events() {
    let mut fixture = Fixture::setup().await;
    let (route, bearer, path, claimant) = (new_id(), new_secret(), new_id(), new_id());
    let (key, ticket) = enroll(
        &fixture,
        &route,
        &bearer,
        &path,
        "telegram.token.v1",
        BTreeMap::from([("secret_token".into(), SECRET.into())]),
    )
    .await;
    assert_eq!(fixture.ingest(&path, 8, "bad").await, StatusCode::UNAUTHORIZED);
    assert_eq!(fixture.ingest(&path, 8, SECRET).await, StatusCode::OK);
    assert_eq!(fixture.ingest(&path, 8, SECRET).await, StatusCode::OK);

    let bind = fixture.receiver.origin.strip_prefix("http://").unwrap().parse().unwrap();
    fixture.receiver.tasks.iter().for_each(JoinHandle::abort);
    for task in &mut fixture.receiver.tasks {
        let _ = task.await;
    }
    fixture.receiver = Receiver::setup(fixture.data.path(), &fixture.hub.base_url(), Some(bind)).await;

    let first = fixture.next(&route, &ticket, &claimant).await.unwrap();
    assert!(fixture.next(&route, &ticket, &new_id()).await.is_none());
    let again = fixture.next(&route, &ticket, &claimant).await.unwrap();
    assert_eq!(first.delivery.id, again.delivery.id);
    assert_eq!(first.lease, again.lease);
    let content: HostedDelivery = rmp_serde::from_slice(&key.unseal(&first.delivery.ciphertext.0).unwrap()).unwrap();
    assert_eq!(content.route_id, route);
    assert_eq!(content.node_id, fixture.node);
    assert_eq!(content.expires_at_ms - content.received_at_ms, HOSTED_RETENTION_MS);
    assert!(String::from_utf8_lossy(&content.body.0).contains(PRIVATE_EVENT));
    assert!(!content.headers.iter().any(|(name, _)| name == "cookie"));
    assert!(SecretKey::generate(&mut OsRng).unseal(&first.delivery.ciphertext.0).is_err());
    for file in ["hosted.db", "hosted.db-wal"] {
        let raw = tokio::fs::read(fixture.data.path().join(file)).await.unwrap_or_default();
        assert!(!raw.windows(SECRET.len()).any(|value| value == SECRET.as_bytes()));
        assert!(!raw.windows(PRIVATE_EVENT.len()).any(|value| value == PRIVATE_EVENT.as_bytes()));
    }

    let suffix = format!("/deliveries/{}/ack", first.delivery.id);
    let receipt = DeliveryReceipt { lease: first.lease.clone() };
    let forged = DeliveryReceipt { lease: new_id() };
    assert_eq!(
        fixture.route(Method::POST, &route, &suffix, &ticket).json(&forged).send().await.unwrap().status(),
        StatusCode::CONFLICT
    );
    assert!(!fixture.revoke(&route, &fixture.neighbor_token).await);
    assert_eq!(fixture.ticket(&route, &bearer, &fixture.neighbor_token).await.err(), Some(StatusCode::NOT_FOUND));
    for invalid in [&bearer, &digest(ticket.as_bytes())] {
        assert_eq!(
            fixture.route(Method::POST, &route, &suffix, invalid).json(&receipt).send().await.unwrap().status(),
            StatusCode::NOT_FOUND
        );
    }
    assert_eq!(
        fixture.route(Method::POST, &route, "/drain", &ticket).send().await.unwrap().status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(fixture.ingest(&path, 9, SECRET).await, StatusCode::NOT_FOUND);
    assert!(fixture.next(&route, &ticket, &claimant).await.is_some());

    for _ in 0..2 {
        assert_eq!(
            fixture.route(Method::POST, &route, &suffix, &ticket).json(&receipt).send().await.unwrap().status(),
            StatusCode::NO_CONTENT
        );
    }
    assert!(fixture.next(&route, &ticket, &claimant).await.is_none());
    let status: HostedStatus =
        fixture.route(Method::GET, &route, "/status", &ticket).send().await.unwrap().json().await.unwrap();
    assert_eq!(status.queued_events, 0);
    assert!(status.last_ack_ms.is_some());
    assert!(fixture.revoke(&route, &fixture.node_token).await);
    assert_eq!(
        fixture.route(Method::GET, &route, "/status", &ticket).send().await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    let service = fixture.receiver.app.hosted.as_ref().unwrap();
    hosted::purge_revoked(&fixture.receiver.app, service).await;
    assert!(service.queue.routes().await.unwrap().is_empty());
    fixture.hub.shutdown().await;
}

#[tokio::test]
async fn authorization_updates_reject_reordering_and_keep_the_mark_on_already_accepted_events() {
    let fixture = Fixture::setup().await;
    let (id, proof, path) = (new_id(), new_secret(), new_id());
    let (key, ticket) = enroll(
        &fixture,
        &id,
        &proof,
        &path,
        "telegram.token.v1",
        BTreeMap::from([("secret_token".into(), SECRET.into())]),
    )
    .await;
    let old = new_id();
    let newer = new_id();
    let replace = |authorization: &str, generation| {
        fixture
            .route(Method::PUT, &id, "/authorization", &ticket)
            .json(&HostedAuthorization { authorization: authorization.to_owned(), generation })
    };
    assert_eq!(replace(&old, 2).send().await.unwrap().status(), StatusCode::NO_CONTENT);
    assert_eq!(fixture.ingest(&path, 80, SECRET).await, StatusCode::OK);
    assert_eq!(replace(&newer, 3).send().await.unwrap().status(), StatusCode::NO_CONTENT);
    assert_eq!(replace(&old, 2).send().await.unwrap().status(), StatusCode::CONFLICT);
    assert_eq!(replace(&old, 3).send().await.unwrap().status(), StatusCode::CONFLICT);
    assert_eq!(replace(&newer, 3).send().await.unwrap().status(), StatusCode::NO_CONTENT);
    assert_eq!(
        fixture
            .route(Method::PUT, &id, "/authorization", &ticket)
            .json(&serde_json::json!({ "authorization": old }))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(fixture.ingest(&path, 81, SECRET).await, StatusCode::OK);

    let reopened = Queue::open(&fixture.data.path().join("hosted.db"), &STORAGE_KEY).await.unwrap();
    let enrollment = reopened.by_path(&path).await.unwrap().registration.enrollment;
    assert_eq!(enrollment.generation, 3);
    assert_eq!(enrollment.authorization, newer);
    let claimant = new_id();
    for _ in 0..2 {
        let item = fixture.next(&id, &ticket, &claimant).await.unwrap();
        let content: HostedDelivery = rmp_serde::from_slice(&key.unseal(&item.delivery.ciphertext.0).unwrap()).unwrap();
        let payload: serde_json::Value = serde_json::from_slice(&content.body.0).unwrap();
        match payload["update_id"].as_u64() {
            Some(80) => assert_eq!(content.authorization, old),
            Some(81) => assert_eq!(content.authorization, newer),
            _ => panic!("unexpected synthetic update ID"),
        }
        assert_eq!(
            fixture
                .route(Method::POST, &id, &format!("/deliveries/{}/ack", item.delivery.id), &ticket)
                .json(&DeliveryReceipt { lease: item.lease })
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::NO_CONTENT
        );
    }
    assert!(fixture.next(&id, &ticket, &claimant).await.is_none());
    fixture.hub.shutdown().await;
}

#[test]
fn legacy_enrollment_decodes_with_generation_zero() {
    let mut legacy = serde_json::to_value(HostedRegistration {
        enrollment: HostedEnrollment {
            path: new_id(),
            authorization: new_id(),
            generation: 9,
            verifier: "telegram.token.v1".into(),
            secrets: BTreeMap::new(),
            offer: offer(OPERATOR.into(), "https://receiver.example.test".into()),
        },
        encryption_key: [12; 32],
    })
    .unwrap();
    legacy["enrollment"].as_object_mut().unwrap().remove("generation");
    let bytes = rmp_serde::to_vec_named(&legacy).unwrap();
    let registration: HostedRegistration = rmp_serde::from_slice(&bytes).unwrap();
    assert_eq!(registration.enrollment.generation, 0);
}

#[tokio::test]
async fn unavailable_hub_preserves_queue_but_explicit_revocation_clears_it() {
    let fixture = Fixture::setup().await;
    let (id, path, bearer) = (new_id(), new_id(), new_secret());
    let (_, ticket) = enroll(
        &fixture,
        &id,
        &bearer,
        &path,
        "telegram.token.v1",
        BTreeMap::from([("secret_token".into(), SECRET.into())]),
    )
    .await;
    assert_eq!(fixture.ingest(&path, 3, SECRET).await, StatusCode::OK);
    let fake = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let fake_hub =
        Hub::new(reqwest::Url::parse(&format!("http://{}", fake.local_addr().unwrap())).unwrap(), SERVICE.to_owned())
            .unwrap();
    let old_hub = tokio::spawn(async move { axum::serve(fake, axum::Router::new()).await.unwrap() });
    let unavailable = App {
        hub: fake_hub,
        hosted: None,
        passthrough: None,
        operator: OPERATOR.into(),
        http: Semaphore::new(1),
        authority: String::new(),
    };
    let service = fixture.receiver.app.hosted.as_ref().unwrap();
    hosted::purge_revoked(&unavailable, service).await;
    let route = service.queue.by_path(&path).await.unwrap();
    assert_eq!(service.queue.status(&route, now_ms()).await.unwrap().queued_events, 1);
    old_hub.abort();

    fixture.hub.state.store.revoke_device(&fixture.node, now_ms()).await.unwrap();
    assert_eq!(fixture.ingest(&path, 4, SECRET).await, StatusCode::NOT_FOUND);
    assert_eq!(
        fixture.route(Method::GET, &id, "/status", &ticket).send().await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    hosted::purge_revoked(&fixture.receiver.app, service).await;
    assert!(service.queue.routes().await.unwrap().is_empty());
    fixture.hub.shutdown().await;
}

#[tokio::test]
async fn confirmed_owner_change_purges_old_queue_without_authorizing_stale_claims() {
    let fixture = Fixture::setup().await;
    let (id, path, proof) = (new_id(), new_id(), new_secret());
    enroll(&fixture, &id, &proof, &path, "telegram.token.v1", BTreeMap::from([("secret_token".into(), SECRET.into())]))
        .await;
    assert_eq!(fixture.ingest(&path, 44, SECRET).await, StatusCode::OK);
    let service = fixture.receiver.app.hosted.as_ref().unwrap();
    let former = service.queue.by_path(&path).await.unwrap();
    let deleted = fixture
        .hub
        .store()
        .delete_account(
            &former.account_id,
            anycon_hub::store::NewAudit {
                event: "test_account_delete",
                account_id: None,
                device_id: None,
                actor_id: None,
                ip_prefix: None,
                user_agent: None,
                detail: None,
            },
            now_ms(),
        )
        .await
        .unwrap();
    assert!(deleted);

    let replacement_proof = new_secret();
    assert_eq!(
        fixture.register(&id, RouteMode::Hosted, None, &replacement_proof, &fixture.neighbor_token).await,
        StatusCode::NO_CONTENT
    );
    assert_eq!(fixture.ingest(&path, 45, SECRET).await, StatusCode::NOT_FOUND);
    hosted::purge_revoked(&fixture.receiver.app, service).await;
    assert!(service.queue.routes().await.unwrap().is_empty());

    let owner = fixture.receiver.app.hub.require(&id, RouteMode::Hosted, None).await.unwrap();
    let newcomer = HostedRegistration {
        enrollment: HostedEnrollment {
            path: new_id(),
            authorization: new_id(),
            generation: 1,
            verifier: "telegram.token.v1".into(),
            secrets: BTreeMap::new(),
            offer: service.offer.clone(),
        },
        encryption_key: *SecretKey::generate(&mut OsRng).public_key().as_bytes(),
    };
    service.queue.register(&id, &owner, &newcomer).await.unwrap();
    assert!(matches!(service.queue.next(&former, &new_id(), now_ms()).await, Err(ApiError::NotFound)));
    assert_eq!(service.queue.drain(&former).await, Err(ApiError::NotFound));
    service.queue.purge(&id, &former.account_id, &former.node_id).await.unwrap();
    assert!(service.queue.by_id(&id, &owner).await.is_ok());
    fixture.hub.shutdown().await;
}

#[tokio::test]
async fn queue_expires_at_48_hours_rejects_without_eviction_and_quarantines() {
    let temp = tempfile::tempdir().unwrap();
    let queue = Queue::open(&temp.path().join("queue.db"), &STORAGE_KEY).await.unwrap();
    let owner = RouteOwner {
        account_id: new_id(),
        node_id: new_id(),
        mode: RouteMode::Hosted,
        hostname: None,
        suspended: false,
    };
    let path = new_id();
    let route = new_id();
    let mut offer = offer(OPERATOR.into(), "https://receiver.example.test".into());
    offer.max_events = 2;
    let key = SecretKey::generate(&mut OsRng);
    let registration = HostedRegistration {
        encryption_key: *key.public_key().as_bytes(),
        enrollment: HostedEnrollment {
            path: path.clone(),
            authorization: new_id(),
            generation: 1,
            verifier: "telegram.token.v1".into(),
            secrets: BTreeMap::new(),
            offer,
        },
    };
    queue.register(&route, &owner, &registration).await.unwrap();
    let r = queue.by_path(&path).await.unwrap();
    let t0 = 2_000_000;
    let expires = t0 + HOSTED_RETENTION_MS;
    let delivery =
        |id: &str, expiry| SealedDelivery { id: id.into(), expires_at_ms: expiry, ciphertext: ByteString(vec![42]) };
    let (claimed, next) = ("first", "second");
    assert_ne!(queue.delivery_digest(&route, b"same event"), queue.delivery_digest(&new_id(), b"same event"));
    queue.enqueue(&r, delivery(claimed, expires), t0, "one").await.unwrap();
    queue.enqueue(&r, delivery(next, expires + 1), t0 + 1, "two").await.unwrap();
    assert_eq!(queue.enqueue(&r, delivery("third", expires + 2), t0 + 2, "three").await, Err(ApiError::Full));
    let item = queue.next(&r, "node", expires - 1).await.unwrap().unwrap();
    assert_eq!(item.delivery.id, claimed);
    queue.ack(&r, claimed, &item.lease, expires - 1, true).await.unwrap();
    queue.enqueue(&r, delivery("retry", 2 * expires), expires - 1, "one").await.unwrap();
    assert_eq!(queue.status(&r, expires - 1).await.unwrap().quarantined_events, 1);
    assert_eq!(queue.next(&r, "node", expires).await.unwrap().unwrap().delivery.id, next);
    assert!(queue.next(&r, "node", expires + 1).await.unwrap().is_none());
    let status = queue.status(&r, expires + 1).await.unwrap();
    assert_eq!(status.queued_events, 0);
    assert_eq!(status.expired_events, 2);
    assert_eq!(status.rejected_events, 1);
}

#[test]
fn hosted_consent_tracks_only_the_selected_verifier_and_effective_terms() {
    let before = offer(OPERATOR.into(), "https://receiver.example.test".into());
    let mut after = before.clone();
    let verifier = "feishu.events.v1";
    after.verifiers.reverse();
    after.verifiers.push(anycon_protocol::webhook::HostedVerifier {
        id: "new.test.v1".into(),
        secrets: vec!["signature_key".into()],
    });
    after.verifiers.iter_mut().find(|v| v.id == verifier).unwrap().secrets.reverse();
    assert!(after.agrees_with(&before, verifier));

    let mut changed = after.clone();
    changed.verifiers.iter_mut().find(|v| v.id == verifier).unwrap().secrets.push("unexpected_key".into());
    assert!(!changed.agrees_with(&before, verifier));
    changed.verifiers.retain(|v| v.id != verifier);
    assert!(!changed.agrees_with(&before, verifier));

    for changed in [
        anycon_protocol::webhook::HostedOffer { operator: "Another operator".into(), ..after.clone() },
        anycon_protocol::webhook::HostedOffer { origin: "https://other.example.test".into(), ..after.clone() },
        anycon_protocol::webhook::HostedOffer { retention_ms: before.retention_ms - 1, ..after.clone() },
        anycon_protocol::webhook::HostedOffer { notice_version: before.notice_version + 1, ..after.clone() },
        anycon_protocol::webhook::HostedOffer { max_events: before.max_events - 1, ..after.clone() },
        anycon_protocol::webhook::HostedOffer { max_bytes: before.max_bytes - 1, ..after.clone() },
    ] {
        assert!(!changed.agrees_with(&before, verifier));
    }
}

#[tokio::test]
async fn independently_verified_github_and_feishu_challenges() {
    let f = Fixture::setup().await;
    let (gh, gh_bearer, gh_path) = (new_id(), new_secret(), new_id());
    let (_, gh_ticket) = enroll(
        &f,
        &gh,
        &gh_bearer,
        &gh_path,
        "github.hmac.v1",
        BTreeMap::from([("webhook_secret".into(), SECRET.into())]),
    )
    .await;
    let url = format!("{}/hooks/v1/{gh_path}", f.receiver.origin);
    let key = ring::hmac::Key::new(ring::hmac::HMAC_SHA256, SECRET.as_bytes());
    let deliver = |event: &'static str, body: &'static str, signed: &'static str| {
        let signature = hex::encode(ring::hmac::sign(&key, signed.as_bytes()).as_ref());
        f.http
            .post(&url)
            .header("content-type", "application/json")
            .header("x-github-event", event)
            .header("x-github-delivery", "e3594234-27e2-4a21-965c-ea4133982b93")
            .header("x-hub-signature-256", format!("sha256={signature}"))
            .body(body)
    };
    let ping = r#"{"hook_id":9,"zen":"Synthetic fixture"}"#;
    assert_eq!(deliver("ping", ping, ping).send().await.unwrap().status(), StatusCode::OK);
    assert!(f.next(&gh, &gh_ticket, &new_id()).await.is_none());
    let payload = r#"{"action":"opened","repository":{"id":912}}"#;
    let tampered = r#"{"action":"opened","repository":{"id":913}}"#;
    assert_eq!(deliver("pull_request", tampered, payload).send().await.unwrap().status(), StatusCode::UNAUTHORIZED);
    assert_eq!(deliver("pull_request", payload, payload).send().await.unwrap().status(), StatusCode::OK);
    assert!(f.next(&gh, &gh_ticket, &new_id()).await.is_some());

    let (fs, fs_bearer, fs_path) = (new_id(), new_secret(), new_id());
    let (_, fs_ticket) = enroll(
        &f,
        &fs,
        &fs_bearer,
        &fs_path,
        "feishu.events.v1",
        BTreeMap::from([
            ("encrypt_key".into(), "synthetic Feishu encrypt key".into()),
            ("verification_token".into(), SECRET.into()),
        ]),
    )
    .await;
    let challenge = f
        .http
        .post(format!("{}/hooks/v1/{fs_path}", f.receiver.origin))
        .json(&serde_json::json!({ "type": "url_verification", "token": SECRET, "challenge": "test-nonce" }))
        .send()
        .await
        .unwrap();
    assert_eq!(challenge.status(), StatusCode::OK);
    assert_eq!(challenge.json::<serde_json::Value>().await.unwrap(), serde_json::json!({ "challenge": "test-nonce" }));
    assert!(f.next(&fs, &fs_ticket, &new_id()).await.is_none());
    f.hub.shutdown().await;
}

#[tokio::test]
async fn tls_bytes_reach_the_nodes_certificate_and_only_assigned_node_can_reuse_hostname() {
    let f = Fixture::setup().await;
    let (id, bearer) = (new_id(), new_secret());
    assert_eq!(
        f.register(&id, RouteMode::Passthrough, Some(f.hostname.clone()), &bearer, &f.neighbor_token).await,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        f.register(&id, RouteMode::Passthrough, Some(f.hostname.clone()), &bearer, &f.node_token).await,
        StatusCode::NO_CONTENT
    );
    let another = new_id();
    assert_eq!(
        f.register(&another, RouteMode::Passthrough, Some(f.hostname.clone()), &bearer, &f.node_token).await,
        StatusCode::CONFLICT
    );

    let ws_url = format!("{}/v1/passthrough/{id}", f.receiver.origin.replacen("http", "ws", 1));
    let ticket = f.ticket(&id, &bearer, &f.node_token).await.ok().unwrap().bearer;
    let open_websocket = || async {
        let mut req = ws_url.as_str().into_client_request().unwrap();
        req.headers_mut().insert("authorization", format!("Bearer {ticket}").parse().unwrap());
        tokio_tungstenite::connect_async(req).await.unwrap().0
    };
    let mut standby = Some(open_websocket().await);
    let ingress = f.receiver.app.passthrough.as_ref().unwrap();
    tokio::time::timeout(Duration::from_secs(2), async {
        while !ingress.ready(&f.hostname) {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();

    let rcgen::CertifiedKey { cert, signing_key } =
        rcgen::generate_simple_self_signed(vec![f.hostname.clone()]).unwrap();
    let cert = cert.der().clone();
    let private = PrivateKeyDer::from(PrivatePkcs8KeyDer::from(signing_key.serialize_der()));
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let server = rustls::ServerConfig::builder_with_provider(provider.clone())
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![cert.clone()], private)
        .unwrap();
    let mut roots = rustls::RootCertStore::empty();
    roots.add(cert).unwrap();
    let client = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();
    let connector = TlsConnector::from(Arc::new(client));
    let acceptor = TlsAcceptor::from(Arc::new(server));
    let wrong = ServerName::try_from("not-assigned.pass.example.test").unwrap();
    let unknown = connector.connect(wrong, TcpStream::connect(f.receiver.raw).await.unwrap());
    assert!(tokio::time::timeout(Duration::from_millis(500), unknown).await.unwrap().is_err());

    // 每次只给一个空闲槽。后续 TLS 连接先到，节点短暂延迟后再补位。
    for _ in 0..6 {
        let node = async {
            let ws = match standby.take() {
                Some(ws) => ws,
                None => {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    open_websocket().await
                }
            };
            run_test_tls_uplink(ws, &acceptor).await;
        };
        let client = async {
            let hostname = ServerName::try_from(f.hostname.clone()).unwrap();
            let mut tls = connector.connect(hostname, TcpStream::connect(f.receiver.raw).await.unwrap()).await.unwrap();
            let request = format!(
                "POST /hooks/v1/{} HTTP/1.1\r\nHost: {}\r\nContent-Length: {}\r\n\r\n{PRIVATE_EVENT}",
                new_id(),
                f.hostname,
                PRIVATE_EVENT.len(),
            );
            tls.write_all(request.as_bytes()).await.unwrap();
            let mut response = Vec::new();
            tls.read_to_end(&mut response).await.unwrap();
            assert!(response.starts_with(b"HTTP/1.1 200 OK"));
        };
        tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(node, client);
        })
        .await
        .unwrap();
    }
    let hostname = ServerName::try_from(f.hostname.clone()).unwrap();
    let no_replacement = connector.connect(hostname, TcpStream::connect(f.receiver.raw).await.unwrap());
    assert!(tokio::time::timeout(Duration::from_secs(2), no_replacement).await.unwrap().is_err());

    assert!(f.revoke(&id, &f.node_token).await);
    assert_eq!(
        f.register(&id, RouteMode::Passthrough, Some(f.hostname.clone()), &bearer, &f.node_token).await,
        StatusCode::CONFLICT
    );
    let hosted = new_id();
    assert_eq!(f.register(&hosted, RouteMode::Hosted, None, &bearer, &f.node_token).await, StatusCode::NO_CONTENT);
    assert!(f.revoke(&hosted, &f.node_token).await);
    assert_eq!(
        f.register(&another, RouteMode::Passthrough, Some(f.hostname.clone()), &bearer, &f.node_token).await,
        StatusCode::NO_CONTENT
    );
    f.hub.shutdown().await;
}

async fn run_test_tls_uplink(
    mut ws: tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<TcpStream>>,
    acceptor: &TlsAcceptor,
) {
    let (mut network, application) = tokio::io::duplex(64 * 1024);
    let node = async {
        let mut tls = acceptor.accept(application).await.unwrap();
        let mut request = Vec::new();
        while !request.ends_with(b"\r\n\r\n") {
            request.push(tls.read_u8().await.unwrap());
        }
        assert!(request.starts_with(b"POST /hooks/v1/"));
        let mut secret = [0; PRIVATE_EVENT.len()];
        tls.read_exact(&mut secret).await.unwrap();
        assert_eq!(&secret, PRIVATE_EVENT.as_bytes());
        tls.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await.unwrap();
        tls.shutdown().await.unwrap();
    };
    let pump = async {
        let mut buffer = [0u8; 4096];
        let mut incoming = true;
        loop {
            tokio::select! {
                read = network.read(&mut buffer) => {
                    let count = read.unwrap();
                    if count == 0 { let _ = ws.close(None).await; break; }
                    ws.send(Message::Binary(buffer[..count].to_vec().into())).await.unwrap();
                }
                frame = ws.next() => match frame {
                    Some(Ok(Message::Binary(data))) => {
                        if incoming { assert_eq!(data[0], 22, "TLS handshake record"); incoming = false; }
                        assert!(!data.windows(PRIVATE_EVENT.len()).any(|bytes| bytes == PRIVATE_EVENT.as_bytes()));
                        network.write_all(&data).await.unwrap();
                    }
                    Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
                    _ => break,
                }
            }
        }
    };
    tokio::join!(node, pump);
}

#[tokio::test]
async fn idle_loopback_connections_from_a_front_proxy_do_not_block_further_ones() {
    let f = Fixture::setup().await;
    let mut idle = Vec::new();
    for _ in 0..10 {
        idle.push(TcpStream::connect(f.receiver.raw).await.unwrap());
    }
    // 被拒绝的连接会立即关闭，读到结束。被接受的连接仍在等 ClientHello。只查第 8 个之后的连接，
    // 总等待时间要远小于 ClientHello 超时。
    for stream in idle.iter_mut().skip(8) {
        let mut byte = [0];
        assert!(tokio::time::timeout(Duration::from_millis(200), stream.read(&mut byte)).await.is_err());
    }
    f.hub.shutdown().await;
}
