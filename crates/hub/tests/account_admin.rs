//! 管理员对单个账号的查看和处置（docs/spec/hub.md § 2.4、§ 2.7，ADR-67）的集成测试：账号详情、停用 / 恢复、
//! 单独配额、踢掉浏览器会话、吊销设备、审计过滤，以及 `/api/config.support_email`。

mod common;
mod multi_support;

use std::time::Duration;

use anycon_hub::store::QuotaOverride;
use anycon_hub::util::now_ms;
use anycon_protocol::{AuthFailReason, DeviceKind};
use common::*;
use multi_support::*;
use reqwest::Method;
use serde_json::{json, Value};

const BOSS: &str = "boss@example.com";

async fn multi_with_boss(q: MultiLimits) -> (TestHub, String, String) {
    let hub = multi_hub_with(q, |c| c.admin_emails = vec![BOSS.into()]).await;
    let (boss, boss_cookie) = account(&hub, "Boss", Some(BOSS)).await;
    (hub, boss, boss_cookie)
}

async fn post(hub: &TestHub, path: &str, cookie: &str, body: Value) -> reqwest::Response {
    hub.send(Method::POST, path, cookie, body).await
}

async fn delete(hub: &TestHub, path: &str, cookie: &str) -> reqwest::Response {
    hub.send(Method::DELETE, path, cookie, Value::Null).await
}

async fn put(hub: &TestHub, path: &str, cookie: &str, body: Value) -> reqwest::Response {
    hub.send(Method::PUT, path, cookie, body).await
}

async fn ok_json(res: reqwest::Response) -> Value {
    let status = res.status();
    let body = res.text().await.unwrap();
    assert_eq!(status, 200, "{body}");
    serde_json::from_str(&body).unwrap()
}

fn events_of<'a>(rows: &'a [anycon_hub::store::AuditEntry], event: &str) -> Vec<&'a anycon_hub::store::AuditEntry> {
    rows.iter().filter(|e| e.event == event).collect()
}

// ---------------------------------------------------------------------------
// 停用 / 恢复
// ---------------------------------------------------------------------------

#[tokio::test]
async fn suspending_closes_every_connection_with_4006_and_keeps_the_account_out_until_it_is_lifted() {
    let (hub, boss, boss_cookie) = multi_with_boss(limits(10, 3, 10, 50)).await;
    let (alice, alice_cookie) = account(&hub, "alice", Some("alice@example.com")).await;
    let second_browser = session_created_at(&hub, &alice, now_ms()).await;
    let (bob, _bob_cookie) = account(&hub, "bob", Some("bob@example.com")).await;

    let node = hub.seed_device_in(&alice, DeviceKind::Daemon, "node").await;
    let web = hub.seed_device_in(&alice, DeviceKind::Web, "web").await;
    hub.seed_paired(&node, &web).await;
    let (mut n, _) = connect_with_quota(&hub, Some(&node.token), DeviceKind::Daemon, "node").await;
    let (mut w, _) = connect_with_quota(&hub, Some(&web.token), DeviceKind::Web, "web").await;
    let mut temp = temp_with_cookie(&hub, &alice_cookie, DeviceKind::Web, "pairing browser").await;
    let theirs = hub.seed_device_in(&bob, DeviceKind::Web, "theirs").await;
    let (mut b, _) = connect_with_quota(&hub, Some(&theirs.token), DeviceKind::Web, "theirs").await;

    let res =
        post(&hub, &format!("/api/admin/accounts/{alice}/suspend"), &boss_cookie, json!({ "note": "  spam  " })).await;
    let row = ok_json(res).await;
    assert_eq!(row["id"], alice.as_str());
    assert!(row["suspended_at_ms"].as_u64().is_some(), "{row}");
    assert_eq!(row["suspended_by"], boss.as_str());
    assert_eq!(row["suspend_note"], "spam", "trimmed");

    // 她的每一条连接都以 4006 关闭；别人的不动
    assert_eq!(closed_with(&mut n).await, Some(4006));
    assert_eq!(closed_with(&mut w).await, Some(4006));
    assert_eq!(closed_with(&mut temp).await, Some(4006));
    b.expect_silence(SHORT).await;
    assert_eq!(hub.handle.state.registry.permanent_count_of(&alice), 0);

    // 设备没吊销，但认证被拒：auth_fail { suspended }，再 4006
    match try_connect(&hub, Some(&node.token), DeviceKind::Daemon, "node").await {
        Err((AuthFailReason::Suspended, Some(4006))) => {}
        Err(other) => panic!("expected auth_fail suspended + 4006, got {other:?}"),
        Ok(_) => panic!("expected auth_fail suspended, but the connection was accepted"),
    }
    assert!(hub.handle.store().get_device(&node.id).await.unwrap().unwrap().revoked_at_ms.is_none());
    // 浏览器会话都没了；设备 token 调接口是 403 account_suspended
    for cookie in [&alice_cookie, &second_browser] {
        assert_eq!(hub.get("/api/me", cookie).await.status(), 401);
    }
    let res = hub.http.get(hub.url("/api/devices")).bearer_auth(&node.token).send().await.unwrap();
    assert_failure(res, 403, "account_suspended").await;
    // 带过期 cookie 的临时连接只是没有账号的临时连接
    let anon = temp_with_cookie(&hub, &alice_cookie, DeviceKind::Web, "again").await;
    assert!(hub.handle.state.registry.conns_of_account(&alice).iter().all(|c| c.device_id() != anon.id));

    // 列表里有停用时间；不能被授予管理员
    let list = ok_json(hub.get(&format!("/api/admin/accounts?q={alice}"), &boss_cookie).await).await;
    assert_eq!(list[0]["suspended_at_ms"], row["suspended_at_ms"]);
    assert!(list[0].get("suspend_note").is_none(), "the note is only in the detail: {list}");
    assert_failure(
        post(&hub, &format!("/api/admin/accounts/{alice}/admin"), &boss_cookie, json!({})).await,
        409,
        "account_suspended",
    )
    .await;

    // 再停用一次：只换备注，不重复写审计
    let again =
        ok_json(post(&hub, &format!("/api/admin/accounts/{alice}/suspend"), &boss_cookie, json!({})).await).await;
    assert_eq!(again["suspended_at_ms"], row["suspended_at_ms"]);
    assert!(again.get("suspend_note").is_none());
    let rows = audit_rows(&hub).await;
    let suspended = events_of(&rows, "account_suspended");
    assert_eq!(suspended.len(), 1, "{rows:?}");
    assert_eq!(suspended[0].account_id.as_deref(), Some(alice.as_str()));
    assert_eq!(suspended[0].detail, Some(json!({ "by": boss })));

    // 恢复：设备凭原来的 token 连得上，账号行里没有停用字段了
    let lifted = ok_json(delete(&hub, &format!("/api/admin/accounts/{alice}/suspend"), &boss_cookie).await).await;
    assert!(lifted.get("suspended_at_ms").is_none(), "{lifted}");
    let (_n, quota) = connect_with_quota(&hub, Some(&node.token), DeviceKind::Daemon, "node").await;
    assert!(quota.is_some());
    // 幂等，只写一次审计
    ok_json(delete(&hub, &format!("/api/admin/accounts/{alice}/suspend"), &boss_cookie).await).await;
    assert_eq!(events_of(&audit_rows(&hub).await, "account_unsuspended").len(), 1);
}

#[tokio::test]
async fn a_suspended_account_cannot_sign_in_but_wrong_credentials_still_look_wrong() {
    let (hub, mailer) = TestHub::start_multi_with(|c| {
        c.admin_emails = vec![BOSS.into()];
        c.limits.email_resend_interval = Duration::from_millis(1);
    })
    .await;
    let (_boss, boss_cookie) = account(&hub, "Boss", Some(BOSS)).await;
    let (alice, _) = account(&hub, "alice", Some("alice@example.com")).await;
    ok_json(post(&hub, &format!("/api/admin/accounts/{alice}/suspend"), &boss_cookie, json!({})).await).await;

    let post_auth = |path: &'static str, body: Value| {
        let (http, url) = (hub.http.clone(), hub.url(path));
        async move { http.post(url).header("x-anycon", "1").json(&body).send().await.unwrap() }
    };
    let res = post_auth("/auth/email/send", json!({ "email": "alice@example.com" })).await;
    assert_eq!(res.status(), 200, "sending a code looks the same for a suspended account");
    hub.settle().await;
    let code = code_in(mailer.sent().last().unwrap());
    // 码不对还是 401：凭据不对的人看不到账号状态
    let res = post_auth("/auth/email/verify", json!({ "email": "alice@example.com", "code": "000000" })).await;
    assert_failure(res, 401, "invalid_code").await;
    let res = post_auth("/auth/email/verify", json!({ "email": "alice@example.com", "code": code })).await;
    assert!(res.headers().get("set-cookie").is_none());
    assert_failure(res, 403, "account_suspended").await;
}

#[tokio::test]
async fn suspension_has_guard_rails_and_admins_only() {
    let (hub, boss, boss_cookie) = multi_with_boss(limits(10, 3, 10, 50)).await;
    let (alice, alice_cookie) = account(&hub, "alice", Some("alice@example.com")).await;
    let (carol, _) = account(&hub, "carol", Some("carol@example.com")).await;
    hub.handle.store().set_account_admin(&carol, true).await.unwrap();

    let path = |id: &str| format!("/api/admin/accounts/{id}/suspend");
    assert_failure(post(&hub, &path(&boss), &boss_cookie, json!({})).await, 400, "cannot_modify_self").await;
    assert_failure(post(&hub, &path(&carol), &boss_cookie, json!({})).await, 409, "target_is_admin").await;
    assert_failure(post(&hub, &path("nobody"), &boss_cookie, json!({})).await, 404, "not_found").await;
    assert_failure(delete(&hub, &path("nobody"), &boss_cookie).await, 404, "not_found").await;
    let long = "x".repeat(501);
    assert_failure(post(&hub, &path(&alice), &boss_cookie, json!({ "note": long })).await, 400, "bad_request").await;
    ok_json(post(&hub, &path(&alice), &boss_cookie, json!({ "note": "y".repeat(500) })).await).await;
    // 不是管理员
    let (dave, dave_cookie) = account(&hub, "dave", Some("dave@example.com")).await;
    assert_failure(post(&hub, &path(&carol), &dave_cookie, json!({})).await, 403, "forbidden").await;
    assert_failure(hub.get(&format!("/api/admin/accounts/{dave}"), &dave_cookie).await, 403, "forbidden").await;
    drop(alice_cookie);
}

#[tokio::test]
async fn suspensions_and_quota_overrides_are_loaded_from_the_store_at_startup() {
    let hub = multi_hub(limits(2, 1, 1, 5)).await;
    let (alice, _) = account(&hub, "alice", None).await;
    let store = hub.handle.store();
    // 别的 hub 进程（或重启之前）写下的：库里有，内存里还没有
    store.suspend_account(&alice, "admin", None, 1234).await.unwrap();
    let own = QuotaOverride { connections: Some(7), ..Default::default() };
    store.set_account_quota(&alice, own, "admin", now_ms()).await.unwrap();
    assert!(!hub.handle.state.registry.is_suspended(&alice));
    hub.handle.state.load_account_policy().await.unwrap();
    assert_eq!(hub.handle.state.registry.suspended_at(&alice), Some(1234));
    assert_eq!(hub.handle.state.quota_overrides.get(&alice), own);
    assert_eq!(anycon_hub::quota::limits_for(&hub.handle.state, &alice).unwrap().connections, 7);
}

// ---------------------------------------------------------------------------
// 单独配额
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_quota_override_raises_the_accounts_limits_and_is_pushed_to_its_connections() {
    let q = limits(3, 1, 1, 2);
    let (hub, boss, boss_cookie) = multi_with_boss(q).await;
    let (alice, alice_cookie) = account(&hub, "alice", Some("alice@example.com")).await;
    let node = hub.seed_device_in(&alice, DeviceKind::Daemon, "node").await;
    let web = hub.seed_device_in(&alice, DeviceKind::Web, "web").await;
    let (mut n, first) = connect_with_quota(&hub, Some(&node.token), DeviceKind::Daemon, "node").await;
    assert_eq!(first, Some(quota(2, 1, 1, &q)));
    // 默认 1 条连接：第二台连不上
    connect_refused_by_quota(&hub, &web.token, DeviceKind::Web, "web").await;

    let path = format!("/api/admin/accounts/{alice}/quota");
    let body = json!({ "devices": 20, "connections": 4, "daily_pairings": 9 });
    let view = ok_json(put(&hub, &path, &boss_cookie, body).await).await;
    assert_eq!(view["devices_max"], 20);
    assert_eq!(view["daemons_max"], 1, "unset items follow the default");
    assert_eq!(view["connections_max"], 4);
    assert_eq!(view["daily_pairings_max"], 9);
    assert_eq!(view["override"], json!({ "devices": 20, "daemons": null, "connections": 4, "daily_pairings": 9 }));
    // 在线的连接收到新的上限
    let pushed = expect_quota_update(&mut n).await;
    assert_eq!((pushed.devices_max, pushed.connections_max), (Some(20), Some(4)));

    // 第二台能连了，auth_ok 里也是生效的上限；用户自己看到的配额也是
    let (_w, second) = connect_with_quota(&hub, Some(&web.token), DeviceKind::Web, "web").await;
    assert_eq!(second.unwrap().connections_max, Some(4));
    assert_eq!(expect_quota_update(&mut n).await.connections, 2, "the node hears about the second connection");
    let mine = ok_json(hub.get("/api/quota", &alice_cookie).await).await;
    assert_eq!((mine["devices_max"].clone(), mine["daily_pairings_max"].clone()), (json!(20), json!(9)));
    // 每日配对按单独设的上限记
    let state = &hub.handle.state;
    for _ in 0..9 {
        assert!(anycon_hub::quota::record_pairing_attempt(state, &alice));
    }
    assert!(!anycon_hub::quota::record_pairing_attempt(state, &alice));
    assert!(!anycon_hub::quota::pairing_quota_left(state, &alice));

    // 审计：谁改的、改成了什么
    let rows = audit_rows(&hub).await;
    let changed = events_of(&rows, "quota_changed");
    assert_eq!(changed.len(), 1);
    assert_eq!(
        changed[0].detail,
        Some(
            json!({ "by": boss, "limits": { "devices": 20, "daemons": null, "connections": 4, "daily_pairings": 9 } })
        )
    );

    // 恢复默认：不断开已有的连接，只拦新的
    let view = ok_json(delete(&hub, &path, &boss_cookie).await).await;
    assert_eq!(view["connections_max"], 1);
    assert_eq!(
        view["override"],
        json!({ "devices": null, "daemons": null, "connections": null, "daily_pairings": null })
    );
    assert_eq!(expect_quota_update(&mut n).await.connections_max, Some(1));
    assert_eq!(state.registry.permanent_count_of(&alice), 2, "lowering a limit does not disconnect anyone");
    assert!(state.quota_overrides.get(&alice).is_empty());
}

#[tokio::test]
async fn quota_values_are_validated_and_the_endpoint_exists_only_in_multi() {
    let (hub, boss, boss_cookie) = multi_with_boss(limits(3, 1, 1, 2)).await;
    let path = format!("/api/admin/accounts/{boss}/quota");
    for bad in [
        json!({ "devices": 0 }),
        json!({ "devices": 10_001 }),
        json!({ "daemons": -1 }),
        json!({ "connections": "5" }),
        json!({ "daily_pairings": 1.5 }),
    ] {
        assert_failure(put(&hub, &path, &boss_cookie, bad.clone()).await, 400, "bad_request").await;
    }
    // 管理员可以给自己设；10000 是上限本身
    let view = ok_json(put(&hub, &path, &boss_cookie, json!({ "devices": 10_000 })).await).await;
    assert_eq!(view["devices_max"], 10_000);
    assert_failure(put(&hub, "/api/admin/accounts/nobody/quota", &boss_cookie, json!({})).await, 404, "not_found")
        .await;

    let single = TestHub::start().await;
    let admin = single.login_admin().await;
    let me = single.admin_account_id();
    assert_failure(
        put(&single, &format!("/api/admin/accounts/{me}/quota"), &admin, json!({ "devices": 5 })).await,
        404,
        "not_found",
    )
    .await;
    let detail = ok_json(single.get(&format!("/api/admin/accounts/{me}"), &admin).await).await;
    assert!(detail.get("quota").is_none(), "single has no quota: {detail}");
}

// ---------------------------------------------------------------------------
// 详情、踢会话、吊销设备
// ---------------------------------------------------------------------------

#[tokio::test]
async fn the_account_detail_lists_metadata_only() {
    let q = limits(5, 2, 5, 9);
    let (hub, _boss, boss_cookie) = multi_with_boss(q).await;
    let (alice, _alice_cookie) = account(&hub, "alice", Some("alice@example.com")).await;
    session_created_at(&hub, &alice, now_ms()).await;
    let node = hub.seed_device_in(&alice, DeviceKind::Daemon, "node").await;
    let gone = hub.seed_device_in(&alice, DeviceKind::Cli, "gone").await;
    hub.handle.store().revoke_device(&gone.id, now_ms()).await.unwrap();
    let web = hub.seed_device_in(&alice, DeviceKind::Web, "web").await;
    let (_n, _) = connect_with_quota(&hub, Some(&node.token), DeviceKind::Daemon, "node").await;
    // 设备在线过一次，库里就有了最近一次的 IP 前缀：详情里不能出现
    hub.handle.store().touch_device_seen(&web.id, "203.0.113.0/24", now_ms()).await.unwrap();

    let res = hub.get(&format!("/api/admin/accounts/{alice}"), &boss_cookie).await;
    let raw = res.text().await.unwrap();
    assert!(!raw.contains("203.0.113") && !raw.contains("ip_prefix") && !raw.contains("test-agent"), "{raw}");
    let detail: Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(detail["account"]["id"], alice.as_str());
    assert_eq!(detail["login_methods"], json!(["email"]));
    assert_eq!(detail["browser_sessions"], 2);
    let devices = detail["devices"].as_array().unwrap();
    assert_eq!(devices.len(), 2, "revoked devices are left out: {detail}");
    let by_name = |name: &str| devices.iter().find(|d| d["name"] == name).unwrap().clone();
    let (n, w) = (by_name("node"), by_name("web"));
    assert_eq!(
        (n["online"].clone(), n["kind"].clone(), n["version"].clone()),
        (json!(true), json!("daemon"), json!("0.0.0"))
    );
    assert_eq!(w["online"], false);
    assert!(w.get("version").is_none(), "the version is only known while the device is online");
    assert!(w["last_seen_ms"].as_u64().is_some());
    let quota = &detail["quota"];
    assert_eq!(
        (quota["devices"].clone(), quota["devices_max"].clone(), quota["connections"].clone()),
        (json!(2), json!(5), json!(1))
    );
    assert_eq!(quota["override"]["devices"], Value::Null);
    assert_failure(hub.get("/api/admin/accounts/nobody", &boss_cookie).await, 404, "not_found").await;
}

#[tokio::test]
async fn signing_an_account_out_of_its_browsers_leaves_its_devices_connected() {
    let (hub, boss, boss_cookie) = multi_with_boss(limits(10, 3, 10, 50)).await;
    let (alice, alice_cookie) = account(&hub, "alice", Some("alice@example.com")).await;
    let second = session_created_at(&hub, &alice, now_ms()).await;
    let web = hub.seed_device_in(&alice, DeviceKind::Web, "web").await;
    let (mut w, _) = connect_with_quota(&hub, Some(&web.token), DeviceKind::Web, "web").await;
    let mut temp = temp_with_cookie(&hub, &alice_cookie, DeviceKind::Web, "pairing browser").await;

    let res = delete(&hub, &format!("/api/admin/accounts/{alice}/sessions"), &boss_cookie).await;
    assert_eq!(res.status(), 204);
    for cookie in [&alice_cookie, &second] {
        assert_eq!(hub.get("/api/me", cookie).await.status(), 401);
    }
    assert_eq!(closed_with(&mut temp).await, Some(4005));
    w.expect_silence(SHORT).await;
    assert!(hub.handle.state.registry.is_online(&web.id));
    let rows = audit_rows(&hub).await;
    let revoked = events_of(&rows, "sessions_revoked");
    assert_eq!(revoked.len(), 1);
    assert_eq!(revoked[0].detail, Some(json!({ "by": boss, "count": 2 })));

    assert_failure(
        delete(&hub, &format!("/api/admin/accounts/{boss}/sessions"), &boss_cookie).await,
        400,
        "cannot_modify_self",
    )
    .await;
    assert_failure(delete(&hub, "/api/admin/accounts/nobody/sessions", &boss_cookie).await, 404, "not_found").await;
}

#[tokio::test]
async fn an_admin_can_revoke_another_accounts_device() {
    let (hub, boss, boss_cookie) = multi_with_boss(limits(10, 3, 10, 50)).await;
    let (alice, _) = account(&hub, "alice", Some("alice@example.com")).await;
    let (bob, _) = account(&hub, "bob", Some("bob@example.com")).await;
    let node = hub.seed_device_in(&alice, DeviceKind::Daemon, "node").await;
    let bobs = hub.seed_device_in(&bob, DeviceKind::Daemon, "bobs").await;
    let mine = hub.seed_device_in(&boss, DeviceKind::Web, "mine").await;
    let (mut n, _) = connect_with_quota(&hub, Some(&node.token), DeviceKind::Daemon, "node").await;

    // 设备不属于这个账号：404，什么都不动
    let wrong = format!("/api/admin/accounts/{alice}/devices/{}", bobs.id);
    assert_failure(delete(&hub, &wrong, &boss_cookie).await, 404, "not_found").await;
    assert!(hub.handle.store().get_device(&bobs.id).await.unwrap().unwrap().revoked_at_ms.is_none());
    let own = format!("/api/admin/accounts/{boss}/devices/{}", mine.id);
    assert_failure(delete(&hub, &own, &boss_cookie).await, 400, "cannot_modify_self").await;

    let path = format!("/api/admin/accounts/{alice}/devices/{}", node.id);
    assert_eq!(delete(&hub, &path, &boss_cookie).await.status(), 204);
    assert_eq!(closed_with(&mut n).await, Some(4004));
    assert!(hub.handle.store().get_device(&node.id).await.unwrap().unwrap().revoked_at_ms.is_some());
    let rows = audit_rows(&hub).await;
    let revoked = events_of(&rows, "device_revoked");
    assert_eq!(revoked.len(), 1);
    assert_eq!(revoked[0].detail, Some(json!({ "by": boss })));
    // 已经吊销了：404
    assert_failure(delete(&hub, &path, &boss_cookie).await, 404, "not_found").await;
}

// ---------------------------------------------------------------------------
// 审计过滤、support_email
// ---------------------------------------------------------------------------

#[tokio::test]
async fn the_admin_audit_list_filters_by_account_and_event() {
    let (hub, _boss, boss_cookie) = multi_with_boss(limits(10, 3, 10, 50)).await;
    let (alice, _) = account(&hub, "alice", Some("alice@example.com")).await;
    let (bob, _) = account(&hub, "bob", Some("bob@example.com")).await;
    for id in [&alice, &bob] {
        ok_json(post(&hub, &format!("/api/admin/accounts/{id}/suspend"), &boss_cookie, json!({})).await).await;
        ok_json(delete(&hub, &format!("/api/admin/accounts/{id}/suspend"), &boss_cookie).await).await;
    }
    let rows = ok_json(hub.get(&format!("/api/admin/audit?account={alice}"), &boss_cookie).await).await;
    let events: Vec<&str> = rows.as_array().unwrap().iter().map(|r| r["event"].as_str().unwrap()).collect();
    assert_eq!(events, ["account_unsuspended", "account_suspended"]);
    let rows =
        ok_json(hub.get(&format!("/api/admin/audit?account={bob}&event=account_suspended"), &boss_cookie).await).await;
    assert_eq!(rows.as_array().unwrap().len(), 1);
    assert_eq!(rows[0]["account_id"], bob.as_str());
    let rows = ok_json(hub.get("/api/admin/audit?event=account_suspended&limit=1", &boss_cookie).await).await;
    assert_eq!(rows.as_array().unwrap().len(), 1);
    // 空白等于没给；太长 400
    let all = ok_json(hub.get("/api/admin/audit?account=%20&event=", &boss_cookie).await).await;
    assert!(all.as_array().unwrap().len() >= 4);
    let long = "a".repeat(201);
    assert_failure(hub.get(&format!("/api/admin/audit?event={long}"), &boss_cookie).await, 400, "bad_request").await;
}

#[tokio::test]
async fn the_support_email_is_published_in_the_config_only_when_set() {
    let config = |hub: &TestHub| {
        let (http, url) = (hub.http.clone(), hub.url("/api/config"));
        async move { http.get(url).send().await.unwrap().json::<Value>().await.unwrap() }
    };
    let plain = TestHub::start().await;
    assert!(config(&plain).await.get("support_email").is_none());
    let with = TestHub::start_with(|c| c.support_email = Some("contact@example.com".into())).await;
    assert_eq!(config(&with).await["support_email"], "contact@example.com");
}
