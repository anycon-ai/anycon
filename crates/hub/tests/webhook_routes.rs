//! 两个存储后端使用同一组 Webhook 元数据、签发和归属测试。

mod common;

use anycon_hub::store::NewWebhookTicket;
use anycon_hub::util::{new_id, new_secret, now_ms};
use anycon_protocol::webhook::{
    RouteAccess, RouteAccessResult, RouteEntry, RouteMode, RouteRegistration, RouteRevocation, RouteRevocationProof,
    RouteTicket, RouteTicketRequest,
};
use anycon_protocol::DeviceKind;
use reqwest::StatusCode;
use sha2::{Digest, Sha256};

fn digest(secret: &str) -> String {
    hex::encode(Sha256::digest(secret.as_bytes()))
}

#[tokio::test]
async fn webhook_tickets_are_short_lived_and_account_and_node_revocations_take_effect() {
    let service = new_secret();
    let hub = common::TestHub::start_with(|config| config.webhook_service_token = Some(service.clone())).await;
    let first = hub.handle.store().create_account("First", false, now_ms()).await.unwrap();
    let node = hub.seed_device_in(&first.id, DeviceKind::Daemon, "owner").await;
    let other_node = hub.seed_device_in(&first.id, DeviceKind::Daemon, "neighbor").await;
    let second = hub.seed_device(DeviceKind::Daemon, "other account").await;
    let client = hub.seed_device_in(&first.id, DeviceKind::Cli, "client").await;
    let proof = new_secret();
    let id = new_id();
    let registration =
        RouteRegistration { id: id.clone(), mode: RouteMode::Hosted, hostname: None, bearer_hash: digest(&proof) };
    let register = |token: &str| {
        hub.http.post(hub.url("/api/webhook/routes")).bearer_auth(token).header("x-anycon", "1").json(&registration)
    };
    assert_eq!(register(&client.token).send().await.unwrap().status(), StatusCode::FORBIDDEN);
    assert_eq!(register(&node.token).send().await.unwrap().status(), StatusCode::NO_CONTENT);
    assert_eq!(register(&node.token).send().await.unwrap().status(), StatusCode::NO_CONTENT);
    assert_eq!(register(&second.token).send().await.unwrap().status(), StatusCode::CONFLICT);

    let route = format!("/api/webhook/routes/{id}");
    let confirm = |id: &str, node_id: &str, proof: &str| {
        hub.http
            .post(hub.url(&format!("/api/webhook/routes/{id}/revocation")))
            .header("x-anycon", "1")
            .json(&RouteRevocationProof { node_id: node_id.into(), proof: proof.into() })
    };
    let issue = |token: &str, proof: &str| {
        hub.http
            .post(hub.url(&format!("{route}/ticket")))
            .bearer_auth(token)
            .header("x-anycon", "1")
            .json(&RouteTicketRequest { proof: proof.into() })
    };
    assert_eq!(issue(&other_node.token, &proof).send().await.unwrap().status(), StatusCode::NOT_FOUND);
    assert_eq!(issue(&node.token, &registration.bearer_hash).send().await.unwrap().status(), StatusCode::NOT_FOUND);
    let ticket: RouteTicket =
        issue(&node.token, &proof).send().await.unwrap().error_for_status().unwrap().json().await.unwrap();
    assert!(ticket.expires_at_ms.saturating_sub(now_ms()) <= 90_000);
    assert!(ticket.expires_at_ms > now_ms());

    let authorize = |service: &str, bearer: Option<&str>| {
        hub.http
            .post(hub.url(&format!("{route}/access")))
            .bearer_auth(service)
            .header("x-anycon", "1")
            .json(&RouteAccess { bearer: bearer.map(str::to_owned) })
    };
    for invalid in [node.token.as_str(), proof.as_str(), &digest(&ticket.bearer)] {
        let result: RouteAccessResult = authorize(&service, Some(invalid)).send().await.unwrap().json().await.unwrap();
        assert!(matches!(result, RouteAccessResult::Gone { route_id } if route_id == id));
    }
    assert_eq!(authorize(&node.token, Some(&ticket.bearer)).send().await.unwrap().status(), StatusCode::UNAUTHORIZED);
    let result: RouteAccessResult =
        authorize(&service, Some(&ticket.bearer)).send().await.unwrap().json().await.unwrap();
    assert!(matches!(result, RouteAccessResult::Active { owner } if owner.node_id == node.id && !owner.suspended));

    let store = hub.handle.store();
    store.suspend_account(&first.id, &hub.admin_account_id(), None, now_ms()).await.unwrap();
    let frozen: RouteAccessResult =
        authorize(&service, Some(&ticket.bearer)).send().await.unwrap().json().await.unwrap();
    assert!(matches!(frozen, RouteAccessResult::Active { owner } if owner.suspended));
    assert_eq!(issue(&node.token, &proof).send().await.unwrap().status(), StatusCode::NOT_FOUND);
    store.unsuspend_account(&first.id).await.unwrap();

    assert!(store
        .issue_webhook_ticket(NewWebhookTicket {
            account: &first.id,
            node: &node.id,
            route: &id,
            proof_hash: &registration.bearer_hash,
            ticket_hash: &digest(&ticket.bearer),
            expires_at_ms: now_ms() - 1,
        })
        .await
        .unwrap());
    let expired: RouteAccessResult =
        authorize(&service, Some(&ticket.bearer)).send().await.unwrap().json().await.unwrap();
    assert!(matches!(expired, RouteAccessResult::Gone { .. }));
    let offline: RouteAccessResult = authorize(&service, None).send().await.unwrap().json().await.unwrap();
    assert!(matches!(offline, RouteAccessResult::Active { owner } if !owner.suspended));

    let routes: Vec<RouteEntry> = hub
        .http
        .get(hub.url("/api/webhook/routes"))
        .bearer_auth(&node.token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(routes.iter().map(|route| route.id.as_str()).collect::<Vec<_>>(), vec![id.as_str()]);
    let neighbor: RouteRevocation = hub
        .http
        .delete(hub.url(&route))
        .header("x-anycon", "1")
        .bearer_auth(&other_node.token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(!neighbor.was_registered);
    let active: RouteAccessResult = authorize(&service, None).send().await.unwrap().json().await.unwrap();
    assert!(matches!(active, RouteAccessResult::Active { .. }));
    let live_error = confirm(&id, &node.id, &proof).send().await.unwrap();
    let unknown_error = confirm(&new_id(), &node.id, &proof).send().await.unwrap();
    assert_eq!(live_error.status(), StatusCode::NOT_FOUND);
    assert_eq!(live_error.status(), unknown_error.status());
    assert_eq!(live_error.text().await.unwrap(), unknown_error.text().await.unwrap());

    store.revoke_device(&node.id, now_ms()).await.unwrap();
    let gone: RouteAccessResult = authorize(&service, None).send().await.unwrap().json().await.unwrap();
    assert!(matches!(gone, RouteAccessResult::Gone { route_id } if route_id == id));
    for invalid in [confirm(&id, &node.id, &ticket.bearer), confirm(&id, &other_node.id, &proof)] {
        assert_eq!(invalid.send().await.unwrap().status(), StatusCode::NOT_FOUND);
    }
    let retired: RouteRevocation =
        confirm(&id, &node.id, &proof).send().await.unwrap().error_for_status().unwrap().json().await.unwrap();
    assert!(retired.was_registered);
    assert_eq!(retired.route_id, id);
    let admin = hub.login_admin().await;
    assert_eq!(
        hub.send(reqwest::Method::DELETE, &format!("{route}/account"), &admin, serde_json::Value::Null).await.status(),
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn a_revoked_passthrough_hostname_remains_reserved_to_its_original_node() {
    let setup = common::TestHub::start().await;
    let store = setup.handle.store();
    let first = setup.seed_device(DeviceKind::Daemon, "alpha").await;
    let second = setup.seed_device(DeviceKind::Daemon, "beta").await;
    let account = setup.admin_account_id();
    let hostname = format!("{}.pass.example.test", new_id());
    let mut registration = RouteRegistration {
        id: new_id(),
        mode: RouteMode::Passthrough,
        hostname: Some(hostname),
        bearer_hash: digest(&new_secret()),
    };
    assert!(store.register_webhook_route(&account, &first.id, &registration, now_ms()).await.unwrap());
    let original = std::mem::replace(&mut registration.id, new_id());
    assert!(!store.register_webhook_route(&account, &first.id, &registration, now_ms()).await.unwrap());
    assert!(!store.register_webhook_route(&account, &second.id, &registration, now_ms()).await.unwrap());
    assert!(store.revoke_webhook_route(&account, Some(&first.id), &original, now_ms()).await.unwrap());
    assert!(store.confirm_webhook_revocation(&original, &first.id, &registration.bearer_hash).await.unwrap());
    assert!(!store.confirm_webhook_revocation(&original, &second.id, &registration.bearer_hash).await.unwrap());
    assert!(!store.register_webhook_route(&account, &second.id, &registration, now_ms()).await.unwrap());
    assert!(store.register_webhook_route(&account, &first.id, &registration, now_ms()).await.unwrap());
    assert!(store.authorize_webhook_route(&original, None).await.unwrap().is_none());
    assert!(!store.confirm_webhook_revocation(&registration.id, &first.id, &registration.bearer_hash).await.unwrap());
}

#[tokio::test]
async fn registration_budget_recovers_after_a_day_with_retired_ids_still_reserved() {
    let hub = common::TestHub::start().await;
    let store = hub.handle.store();
    let node = hub.seed_device(DeviceKind::Daemon, "routing quota").await;
    let account = hub.admin_account_id();
    let start = now_ms();
    let day = 24 * 60 * 60 * 1000;
    let mut registration =
        RouteRegistration { id: new_id(), mode: RouteMode::Hosted, hostname: None, bearer_hash: digest(&new_secret()) };
    let original = registration.id.clone();
    for _ in 0..256 {
        assert!(store.register_webhook_route(&account, &node.id, &registration, start).await.unwrap());
        assert!(store.revoke_webhook_route(&account, Some(&node.id), &registration.id, start + 1).await.unwrap());
        registration.id = new_id();
    }
    assert!(!store.register_webhook_route(&account, &node.id, &registration, start + day - 1).await.unwrap());
    assert!(store.register_webhook_route(&account, &node.id, &registration, start + day).await.unwrap());
    registration.id = original;
    assert!(!store.register_webhook_route(&account, &node.id, &registration, start + day).await.unwrap());
    for _ in 1..16 {
        registration.id = new_id();
        assert!(store.register_webhook_route(&account, &node.id, &registration, start + day).await.unwrap());
    }
    registration.id = new_id();
    assert!(!store.register_webhook_route(&account, &node.id, &registration, start + day).await.unwrap());
}
