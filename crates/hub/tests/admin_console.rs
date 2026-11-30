//! 管理控制台（ADR-68，docs/spec/hub.md § 2.1、§ 2.4、§ 11）的集成测试：分区的状态、账号列表的过滤 / 排序 / 计数 / 游标、
//! 跳转、审计过滤和操作者、趋势（采样和合桶）、`/metrics` 的认证和格式。

mod common;
mod multi_support;

use std::time::Duration;

use anycon_hub::store::Sample;
use anycon_hub::util::now_ms;
use anycon_protocol::{DeviceKind, Kind};
use common::*;
use multi_support::*;
use reqwest::Method;
use serde_json::{json, Value};

const BOSS: &str = "boss@example.com";
const METRICS_TOKEN: &str = "metrics-token-for-the-tests-0123";

async fn multi_with_boss() -> (TestHub, String, String) {
    let hub = multi_hub_with(limits(10, 3, 10, 50), |c| c.admin_emails = vec![BOSS.into()]).await;
    let (boss, boss_cookie) = account(&hub, "Boss", Some(BOSS)).await;
    (hub, boss, boss_cookie)
}

async fn ok_json(res: reqwest::Response) -> Value {
    let status = res.status();
    let body = res.text().await.unwrap();
    assert_eq!(status, 200, "{body}");
    serde_json::from_str(&body).unwrap()
}

fn ids(rows: &Value) -> Vec<String> {
    rows.as_array().unwrap().iter().map(|r| r["id"].as_str().unwrap().to_string()).collect()
}

/// 等到 `check` 成立（最多 5 秒）。
async fn eventually<F, Fut>(what: &str, mut check: F)
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while !check().await {
        assert!(std::time::Instant::now() < deadline, "{what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

// ---------------------------------------------------------------------------
// 状态
// ---------------------------------------------------------------------------

#[tokio::test]
async fn the_status_is_split_into_sections_without_secrets_or_addresses() {
    let (hub, _boss, boss_cookie) = multi_with_boss().await;
    let (alice, _) = account(&hub, "alice", Some("alice@example.com")).await;
    hub.handle.store().suspend_account(&alice, "someone", None, now_ms()).await.unwrap();
    let node = hub.seed_device_in(&alice, DeviceKind::Daemon, "node").await;
    let web = hub.seed_device_in(&alice, DeviceKind::Web, "web").await;
    hub.seed_paired(&node, &web).await;

    let v = ok_json(hub.get("/api/admin/status", &boss_cookie).await).await;
    for section in
        ["instance", "online", "accounts", "storage", "dependencies", "counters", "client_versions", "config"]
    {
        assert!(!v[section].is_null(), "{section} missing in {v}");
    }
    assert_eq!(v["instance"]["mode"], "multi");
    assert!(v["instance"]["version"].as_str().is_some_and(|s| !s.is_empty()));
    assert!(v["instance"]["uptime_ms"].as_u64().is_some() && v["instance"]["started_at_ms"].as_u64().is_some());
    assert_eq!((v["accounts"]["total"].as_u64(), v["accounts"]["suspended"].as_u64()), (Some(2), Some(1)));
    assert_eq!((v["accounts"]["new_24h"].as_u64(), v["accounts"]["custom_quota"].as_u64()), (Some(2), Some(0)));
    assert_eq!(v["storage"]["devices"], 2);
    assert!(["sqlite", "postgres"].contains(&v["storage"]["backend"].as_str().unwrap()));
    assert_eq!(v["storage"]["queue_enabled"], false);
    assert!(v["storage"]["db_size_bytes"].as_u64().unwrap() > 0);

    // 依赖：固定的五项、固定的顺序；`ok` 只有 database
    let deps = v["dependencies"].as_array().unwrap();
    let names: Vec<&str> = deps.iter().map(|d| d["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["database", "smtp", "push", "github", "google"]);
    assert_eq!((&deps[0]["ok"], &deps[0]["configured"]), (&json!(true), &json!(true)));
    for d in &deps[1..] {
        assert!(d.get("ok").is_none(), "{d}");
    }
    assert_eq!(deps[1]["configured"], true, "the test hub has a mailer");
    assert_eq!((&deps[3]["configured"], &deps[4]["configured"]), (&json!(false), &json!(false)));

    // 计数器：十二个，都是数
    let counters = v["counters"].as_object().unwrap();
    assert_eq!(counters.len(), 12, "{counters:?}");
    assert!(counters.values().all(Value::is_u64));

    // 生效配置：multi 才有默认配额和管理员邮箱的个数（不是邮箱本身）
    let config = &v["config"];
    assert_eq!(config["admin_emails"], 1);
    assert_eq!(
        config["quota_defaults"],
        json!({ "devices": 10, "daemons": 3, "connections": 10, "daily_pairings": 50 })
    );
    assert_eq!((&config["audit_retention_days"], &config["sample_retention_days"]), (&json!(90), &json!(30)));
    assert_eq!((&config["metrics_enabled"], &config["preview_enabled"]), (&json!(false), &json!(false)));
    assert!(config["login_methods"].is_array());
    let text = v.to_string();
    assert!(!text.contains('@'), "no email addresses in the status: {text}");
    for id in [&alice, &node.id, &web.id] {
        assert!(!text.contains(id.as_str()), "no ids in the status: {text}");
    }

    // single：没有默认配额和管理员邮箱这两项
    let single = TestHub::start().await;
    let admin = single.login_admin().await;
    let v = ok_json(single.get("/api/admin/status", &admin).await).await;
    assert_eq!(v["instance"]["mode"], "single");
    assert!(v["config"].get("quota_defaults").is_none() && v["config"].get("admin_emails").is_none(), "{v}");
    assert!(v["counters"]["login_ok"].as_u64().unwrap() >= 1, "the admin's own sign-in is counted");
}

#[tokio::test]
async fn forwarded_and_undelivered_envelopes_and_client_versions_show_up_in_the_status() {
    let hub = TestHub::start().await;
    let cookie = hub.login_admin().await;
    let node = hub.seed_device(DeviceKind::Daemon, "node").await;
    let web = hub.seed_device(DeviceKind::Web, "web").await;
    let offline = hub.seed_device(DeviceKind::Daemon, "offline").await;
    hub.seed_paired(&node, &web).await;
    hub.seed_paired(&offline, &web).await;
    let mut n = FakeDevice::connect(&hub, Some(&node.token), DeviceKind::Daemon, "node").await;
    let mut w = FakeDevice::connect(&hub, Some(&web.token), DeviceKind::Web, "web").await;

    w.send_env(&node.id, Kind::Data, vec![1, 2, 3]).await;
    loop {
        if n.recv_env().await.kind == Kind::Data {
            break;
        }
    }
    // 对端不在线：退回给发送方，算一次未送达
    w.send_env(&offline.id, Kind::Data, vec![4]).await;

    let status = || async { ok_json(hub.get("/api/admin/status", &cookie).await).await };
    eventually("an undelivered envelope is counted", || async {
        status().await["counters"]["envelopes_undelivered"].as_u64().unwrap() >= 1
    })
    .await;
    let v = status().await;
    assert!(v["counters"]["envelopes_forwarded"].as_u64().unwrap() >= 1, "{v}");

    // 客户端版本：每种设备 + 版本一组，只有数量
    let items = v["client_versions"]["items"].as_array().unwrap();
    let total: u64 = items.iter().map(|i| i["count"].as_u64().unwrap()).sum();
    assert_eq!(total, 2, "{items:?}");
    let kinds: Vec<&str> = items.iter().map(|i| i["kind"].as_str().unwrap()).collect();
    assert!(kinds.contains(&"daemon") && kinds.contains(&"web"), "{kinds:?}");
    assert!(items.iter().all(|i| i["version"].as_str().unwrap().chars().count() <= 32));
    assert_eq!(v["client_versions"]["other"], 0);
}

// ---------------------------------------------------------------------------
// 账号列表
// ---------------------------------------------------------------------------

#[tokio::test]
async fn the_account_list_filters_sorts_counts_and_pages_with_a_cursor_tied_to_its_sort() {
    let (hub, boss, boss_cookie) = multi_with_boss().await;
    let (alice, _) = account(&hub, "alice", Some("alice@example.com")).await;
    let (bob, _) = account(&hub, "bob", Some("bob@example.com")).await;
    let (carol, _) = account(&hub, "carol", None).await;
    let store = hub.handle.store();
    let res = hub.send(Method::POST, &format!("/api/admin/accounts/{bob}/suspend"), &boss_cookie, json!({})).await;
    assert_eq!(res.status(), 200);
    let quota = anycon_hub::store::QuotaOverride { devices: Some(2), ..Default::default() };
    store.set_account_quota(&carol, quota, &boss, now_ms()).await.unwrap();
    store.set_account_admin(&carol, true).await.unwrap();
    let node = hub.seed_device_in(&alice, DeviceKind::Daemon, "node").await;
    let _n = FakeDevice::connect(&hub, Some(&node.token), DeviceKind::Daemon, "node").await;

    let list = |query: String| {
        let hub = &hub;
        let cookie = &boss_cookie;
        async move {
            let res = hub.get(&format!("/api/admin/accounts{query}"), cookie).await;
            assert_eq!(res.status(), 200, "{query}");
            let total: u64 = res.headers()["x-total-count"].to_str().unwrap().parse().unwrap();
            let next = res.headers().get("x-next-cursor").map(|v| v.to_str().unwrap().to_string());
            (res.json::<Value>().await.unwrap(), total, next)
        }
    };

    // 缺省：最新注册的在前，X-Total-Count 是全部
    let (rows, total, next) = list(String::new()).await;
    assert_eq!(ids(&rows), [carol.clone(), bob.clone(), alice.clone(), boss.clone()]);
    assert_eq!((total, next), (4, None));
    let (rows, _, _) = list("?sort=created&order=asc".into()).await;
    assert_eq!(ids(&rows), [boss.clone(), alice.clone(), bob.clone(), carol.clone()]);

    // 行的新字段：设备数、最近在线、在线
    let row = |rows: &Value, id: &str| rows.as_array().unwrap().iter().find(|r| r["id"] == id).unwrap().clone();
    eventually("the connected device's account is seen", || async {
        row(&list(String::new()).await.0, &alice).get("last_seen_ms").is_some_and(Value::is_u64)
    })
    .await;
    let (rows, _, _) = list(String::new()).await;
    let a = row(&rows, &alice);
    assert_eq!((&a["devices"], &a["online"]), (&json!(1), &json!(true)));
    let b = row(&rows, &bob);
    assert_eq!((&b["devices"], &b["online"]), (&json!(0), &json!(false)));
    assert!(b.get("last_seen_ms").is_none(), "never seen: no field");
    assert!(b["suspended_at_ms"].is_u64());

    // 过滤，各自的计数
    for (query, expected) in [
        ("?status=suspended", vec![bob.clone()]),
        ("?status=active&order=asc", vec![boss.clone(), alice.clone(), carol.clone()]),
        ("?role=admin&order=asc", vec![boss.clone(), carol.clone()]),
        ("?quota=custom", vec![carol.clone()]),
        ("?online=1", vec![alice.clone()]),
        ("?online=1&status=suspended", vec![]),
        ("?q=example.com&order=asc", vec![boss.clone(), alice.clone(), bob.clone()]),
        ("?sort=last_seen&order=desc&online=1", vec![alice.clone()]),
    ] {
        let (rows, total, _) = list(query.to_string()).await;
        assert_eq!(ids(&rows), expected, "{query}");
        assert_eq!(total, expected.len() as u64, "{query}");
    }
    // 按最近在线排：从没在线过的（0）在最后
    let (rows, _, _) = list("?sort=last_seen&order=desc".into()).await;
    assert_eq!(ids(&rows)[0], alice);

    // 不认识的值：400
    for query in [
        "?status=deleted",
        "?role=user",
        "?quota=default",
        "?online=0",
        "?online=true",
        "?sort=name",
        "?order=up",
        "?limit=abc",
        "?cursor=nonsense",
    ] {
        assert_failure(hub.get(&format!("/api/admin/accounts{query}"), &boss_cookie).await, 400, "bad_request").await;
    }

    // 分页：游标带着排序；换了排序再用是 400
    let mut seen = Vec::new();
    let mut cursor: Option<String> = None;
    loop {
        let query = match &cursor {
            None => "?limit=1&sort=last_seen&order=asc".to_string(),
            Some(c) => format!("?limit=1&sort=last_seen&order=asc&cursor={c}"),
        };
        let (rows, total, next) = list(query).await;
        assert_eq!(total, 4, "the count ignores paging");
        seen.extend(ids(&rows));
        match next {
            Some(c) => cursor = Some(c),
            None => break,
        }
    }
    let mut sorted = seen.clone();
    sorted.sort();
    let mut everyone = vec![boss.clone(), alice.clone(), bob.clone(), carol.clone()];
    everyone.sort();
    assert_eq!(sorted, everyone, "every account exactly once: {seen:?}");
    assert_eq!(seen.last(), Some(&alice), "the only account ever seen is last in ascending order");
    let (_, _, next) = list("?limit=1".into()).await;
    let c = next.unwrap();
    let res = hub.get(&format!("/api/admin/accounts?limit=1&sort=last_seen&cursor={c}"), &boss_cookie).await;
    assert_eq!(res.status(), 400);
    assert!(res.text().await.unwrap().contains("different sort order"));
    let res = hub.get(&format!("/api/admin/accounts?limit=1&order=asc&cursor={c}"), &boss_cookie).await;
    assert_eq!(res.status(), 400, "the direction is part of the sort");
    let (rows, _, _) = list(format!("?limit=1&cursor={c}")).await;
    assert_eq!(ids(&rows), std::slice::from_ref(&bob), "the same sort continues after the cursor");

    // 没登录 401
    assert_eq!(hub.http.get(hub.url("/api/admin/accounts")).send().await.unwrap().status(), 401);
}

// ---------------------------------------------------------------------------
// 跳转
// ---------------------------------------------------------------------------

#[tokio::test]
async fn lookup_finds_the_account_behind_an_id_a_device_or_an_email() {
    let (hub, _boss, boss_cookie) = multi_with_boss().await;
    let (alice, alice_cookie) = account(&hub, "alice", Some("alice@example.com")).await;
    let node = hub.seed_device_in(&alice, DeviceKind::Daemon, "node").await;
    hub.handle.store().revoke_device(&node.id, now_ms()).await.unwrap();

    let lookup = |q: String| {
        let (hub, cookie) = (&hub, &boss_cookie);
        async move { hub.get(&format!("/api/admin/lookup?q={}", percent_encode(&q)), cookie).await }
    };
    assert_eq!(ok_json(lookup(alice.clone()).await).await, json!({ "account_id": alice, "matched": "account" }));
    assert_eq!(
        ok_json(lookup(node.id.clone()).await).await,
        json!({ "account_id": alice, "matched": "device" }),
        "a revoked device still leads to its account"
    );
    assert_eq!(
        ok_json(lookup("  Alice@Example.COM ".into()).await).await,
        json!({ "account_id": alice, "matched": "email" })
    );
    assert_failure(lookup(alice[..10].to_string()).await, 404, "not_found").await;
    assert_failure(lookup("alice".into()).await, 404, "not_found").await;
    assert_failure(lookup("nobody@example.com".into()).await, 404, "not_found").await;
    assert_failure(lookup("   ".into()).await, 400, "bad_request").await;
    assert_failure(hub.get("/api/admin/lookup", &boss_cookie).await, 400, "bad_request").await;
    assert_failure(lookup("x".repeat(201)).await, 400, "bad_request").await;
    assert_failure(hub.get(&format!("/api/admin/lookup?q={alice}"), &alice_cookie).await, 403, "forbidden").await;
    assert_eq!(hub.http.get(hub.url("/api/admin/lookup?q=x")).send().await.unwrap().status(), 401);
}

fn percent_encode(s: &str) -> String {
    s.bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
                (b as char).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect()
}

// ---------------------------------------------------------------------------
// 审计
// ---------------------------------------------------------------------------

#[tokio::test]
async fn admin_actions_record_the_actor_and_the_audit_list_filters_by_it() {
    let (hub, boss, boss_cookie) = multi_with_boss().await;
    let (alice, _) = account(&hub, "alice", Some("alice@example.com")).await;
    let (victim, _) = account(&hub, "victim", None).await;
    let node = hub.seed_device_in(&alice, DeviceKind::Daemon, "node").await;
    let t0 = now_ms();
    let send = |method: Method, path: String, body: Value| {
        let (hub, cookie) = (&hub, &boss_cookie);
        async move {
            let res = hub.send(method, &path, cookie, body).await;
            assert!(res.status().is_success(), "{path}: {}", res.status());
        }
    };
    let base = format!("/api/admin/accounts/{alice}");
    send(Method::POST, format!("{base}/admin"), json!({})).await;
    send(Method::DELETE, format!("{base}/admin"), Value::Null).await;
    send(Method::POST, format!("{base}/suspend"), json!({})).await;
    send(Method::DELETE, format!("{base}/suspend"), Value::Null).await;
    send(Method::PUT, format!("{base}/quota"), json!({ "devices": 4 })).await;
    send(Method::DELETE, format!("{base}/sessions"), Value::Null).await;
    send(Method::DELETE, format!("{base}/devices/{}", node.id), Value::Null).await;
    send(Method::DELETE, format!("/api/admin/accounts/{victim}"), Value::Null).await;

    let audit = |query: String| {
        let (hub, cookie) = (&hub, &boss_cookie);
        async move { ok_json(hub.get(&format!("/api/admin/audit{query}"), cookie).await).await }
    };
    let events = |rows: &Value| -> Vec<String> {
        rows.as_array().unwrap().iter().map(|r| r["event"].as_str().unwrap().to_string()).collect()
    };
    let by_admin = audit("?by_admin=1".into()).await;
    let mut got = events(&by_admin);
    got.sort();
    let mut expected = vec![
        "account_deleted",
        "account_suspended",
        "account_unsuspended",
        "admin_granted",
        "admin_revoked",
        "device_revoked",
        "quota_changed",
        "sessions_revoked",
    ];
    expected.sort();
    assert_eq!(got, expected);
    for row in by_admin.as_array().unwrap() {
        assert_eq!(row["actor_id"], boss.as_str(), "{row}");
    }
    assert_eq!(events(&audit(format!("?actor={boss}")).await).len(), 8);
    assert!(audit(format!("?actor={alice}")).await.as_array().unwrap().is_empty());

    // 别的过滤
    assert_eq!(events(&audit("?event=admin_granted,admin_revoked".into()).await), ["admin_revoked", "admin_granted"]);
    assert_eq!(events(&audit(format!("?device={}", node.id)).await), ["device_revoked"]);
    let combined = audit(format!("?account={alice}&event=quota_changed&by_admin=1&from={t0}")).await;
    assert_eq!(events(&combined), ["quota_changed"]);
    assert!(audit(format!("?to={t0}&by_admin=1")).await.as_array().unwrap().is_empty(), "to is exclusive");
    let later = now_ms() + 60_000;
    assert!(audit(format!("?from={later}")).await.as_array().unwrap().is_empty());
    // 不是管理员发起的事件没有 actor_id 这个字段
    let deleted_admin_free = audit("?event=device_paired,login_ok".into()).await;
    for row in deleted_admin_free.as_array().unwrap() {
        assert!(row.get("actor_id").is_none(), "{row}");
    }

    let many: Vec<String> = (0..21).map(|i| format!("e{i}")).collect();
    for query in [
        "?from=yesterday".to_string(),
        "?to=-5".to_string(),
        "?by_admin=yes".to_string(),
        format!("?event={}", many.join(",")),
        "?cursor=abc".to_string(),
    ] {
        assert_failure(hub.get(&format!("/api/admin/audit{query}"), &boss_cookie).await, 400, "bad_request").await;
    }
    let twenty: Vec<String> = (0..20).map(|i| format!("e{i}")).collect();
    assert!(audit(format!("?event={}", twenty.join(","))).await.as_array().unwrap().is_empty());
}

// ---------------------------------------------------------------------------
// 趋势
// ---------------------------------------------------------------------------

#[tokio::test]
async fn the_series_returns_raw_points_for_a_day_and_buckets_for_longer_ranges() {
    // 采样间隔设得很长：测试期间 hub 自己不写采样
    let hub = TestHub::start_with(|c| c.timing.sample_interval = Duration::from_secs(400 * 24 * 3600)).await;
    let cookie = hub.login_admin().await;
    let store = hub.handle.store();
    const HOUR: u64 = 3_600_000;
    const FOUR_HOURS: u64 = 4 * HOUR;
    let base = now_ms() / FOUR_HOURS * FOUR_HOURS - 2 * FOUR_HOURS;
    let sample = |ts_ms: u64, online_devices: u64, login_ok: u64| {
        let mut s = Sample { ts_ms, online_devices, ..Default::default() };
        s.counters.login_ok = login_ok;
        s
    };
    for s in [
        sample(base, 3, 1),
        sample(base + 300_000, 5, 2),
        sample(base + HOUR, 1, 4),
        sample(base - 10 * 24 * HOUR, 7, 8),
        sample(base - 40 * 24 * HOUR, 9, 16),
    ] {
        store.insert_sample(&s).await.unwrap();
    }
    let series = |range: &str| {
        let (hub, cookie) = (&hub, &cookie);
        let path = format!("/api/admin/series{range}");
        async move { ok_json(hub.get(&path, cookie).await).await }
    };
    let points = |v: &Value| -> Vec<(u64, u64, u64)> {
        v["points"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| {
                (p["ts_ms"].as_u64().unwrap(), p["online_devices"].as_u64().unwrap(), p["login_ok"].as_u64().unwrap())
            })
            .collect()
    };

    let day = series("?range=24h").await;
    assert_eq!(day["step_ms"], 300_000);
    assert_eq!(points(&day), [(base, 3, 1), (base + 300_000, 5, 2), (base + HOUR, 1, 4)], "raw rows");
    assert_eq!(points(&series("").await), points(&day), "24h is the default");
    // 每个点都有全部字段
    let first = &day["points"][0];
    for key in ["online_accounts", "online_daemons", "online_clients", "connections", "previews", "accounts", "devices"]
    {
        assert!(first[key].is_u64(), "{key} in {first}");
    }
    assert!(first["envelopes_forwarded"].is_u64() && first["pushes_failed"].is_u64());

    let week = series("?range=7d").await;
    assert_eq!(week["step_ms"], HOUR);
    assert_eq!(points(&week), [(base, 5, 3), (base + HOUR, 1, 4)], "gauges take the max, counters are summed");

    let month = series("?range=30d").await;
    assert_eq!(month["step_ms"], FOUR_HOURS);
    assert_eq!(points(&month), [(base - 10 * 24 * HOUR, 7, 8), (base, 5, 7)], "empty buckets are left out");

    for range in ["?range=1h", "?range=24H", "?range=all"] {
        assert_failure(hub.get(&format!("/api/admin/series{range}"), &cookie).await, 400, "bad_request").await;
    }
    assert_eq!(hub.http.get(hub.url("/api/admin/series")).send().await.unwrap().status(), 401);
}

#[tokio::test]
async fn the_hub_samples_on_wall_clock_boundaries_and_records_counter_deltas() {
    let hub = TestHub::start_with(|c| c.timing.sample_interval = Duration::from_millis(100)).await;
    let _cookie = hub.login_admin().await;
    let store = hub.handle.store();
    eventually("the sign-in shows up in a sample", || async {
        store.list_samples(0).await.unwrap().iter().map(|s| s.counters.login_ok).sum::<u64>() == 1
    })
    .await;
    // 再等几轮：增量不重复计
    tokio::time::sleep(Duration::from_millis(350)).await;
    let samples = store.list_samples(0).await.unwrap();
    assert!(samples.len() >= 3, "{samples:?}");
    assert_eq!(samples.iter().map(|s| s.counters.login_ok).sum::<u64>(), 1, "each delta is counted once");
    assert!(samples.iter().all(|s| s.ts_ms % 100 == 0), "aligned to the interval: {samples:?}");
    assert!(samples.windows(2).all(|w| w[0].ts_ms < w[1].ts_ms));
    assert!(samples.iter().all(|s| s.accounts == 1), "{samples:?}");
}

// ---------------------------------------------------------------------------
// /metrics
// ---------------------------------------------------------------------------

#[tokio::test]
async fn metrics_is_off_without_a_token() {
    let hub = TestHub::start().await;
    let res = hub.http.get(hub.url("/metrics")).bearer_auth(METRICS_TOKEN).send().await.unwrap();
    assert_eq!(res.status(), 404);
    let cookie = hub.login_admin().await;
    let v = ok_json(hub.get("/api/admin/status", &cookie).await).await;
    assert_eq!(v["config"]["metrics_enabled"], false);
}

#[tokio::test]
async fn metrics_needs_the_bearer_token_and_serves_the_prometheus_format() {
    let hub = TestHub::start_with(|c| c.metrics_token = Some(METRICS_TOKEN.into())).await;
    let cookie = hub.login_admin().await;
    let get = || hub.http.get(hub.url("/metrics"));
    for req in [
        get(),
        get().bearer_auth("wrong-token-wrong-token-wrong-to"),
        get().bearer_auth(&METRICS_TOKEN[..METRICS_TOKEN.len() - 1]),
        get().basic_auth("metrics", Some(METRICS_TOKEN)),
        get().header("authorization", METRICS_TOKEN),
        // 管理员的 cookie 也不行：/metrics 只认 token
        get().header("cookie", &cookie),
    ] {
        let res = req.send().await.unwrap();
        assert_eq!(res.status(), 401);
        assert_eq!(res.headers()["www-authenticate"], "Bearer");
    }

    let res = get().bearer_auth(METRICS_TOKEN).send().await.unwrap();
    assert_eq!(res.status(), 200);
    assert!(res.headers()["content-type"].to_str().unwrap().starts_with("text/plain; version=0.0.4"));
    let text = res.text().await.unwrap();
    assert!(text.contains("# TYPE anycon_hub_login_ok_total counter\nanycon_hub_login_ok_total 1\n"), "{text}");
    for name in [
        "login_fail",
        "accounts_created",
        "ws_auth_fail",
        "rate_limited",
        "quota_rejected",
        "envelopes_forwarded",
        "envelopes_undelivered",
        "emails_sent",
        "emails_failed",
        "pushes_sent",
        "pushes_failed",
    ] {
        assert!(text.contains(&format!("\nanycon_hub_{name}_total ")), "{name} in {text}");
    }
    assert!(text.contains("# TYPE anycon_hub_online_devices gauge\nanycon_hub_online_devices 0\n"), "{text}");
    let version = env!("CARGO_PKG_VERSION");
    assert!(text.contains(&format!("anycon_hub_build_info{{version=\"{version}\",mode=\"single\"}} 1\n")), "{text}");
    assert!(!text.contains(&hub.admin_account_id()));

    let v = ok_json(hub.get("/api/admin/status", &cookie).await).await;
    assert_eq!(v["config"]["metrics_enabled"], true);
    assert!(!v.to_string().contains(METRICS_TOKEN), "the token is never echoed");
}

#[tokio::test]
async fn a_sent_email_is_counted_and_marks_smtp_as_working() {
    let (hub, _boss, boss_cookie) = multi_with_boss().await;
    let before = ok_json(hub.get("/api/admin/status", &boss_cookie).await).await;
    assert_eq!(before["counters"]["emails_sent"], 0);
    assert!(before["dependencies"][1].get("last_ok_ms").is_none(), "nothing sent yet");
    let res = hub
        .http
        .post(hub.url("/auth/email/send"))
        .header("x-anycon", "1")
        .json(&json!({ "email": "someone@example.com" }))
        .send()
        .await
        .unwrap();
    assert!(res.status().is_success(), "{}", res.status());
    let status = || async { ok_json(hub.get("/api/admin/status", &boss_cookie).await).await };
    eventually("the email is counted", || async { status().await["counters"]["emails_sent"] == 1 }).await;
    let smtp = &status().await["dependencies"][1];
    assert_eq!(smtp["name"], "smtp");
    assert!(smtp["last_ok_ms"].is_u64() && smtp.get("last_error_ms").is_none(), "{smtp}");
}

#[tokio::test]
async fn a_refused_websocket_sign_in_is_counted() {
    let (hub, _boss, boss_cookie) = multi_with_boss().await;
    assert!(try_connect(&hub, Some("not-a-device-token"), DeviceKind::Daemon, "x").await.is_err());
    let v = ok_json(hub.get("/api/admin/status", &boss_cookie).await).await;
    assert_eq!(v["counters"]["ws_auth_fail"], 1, "{}", v["counters"]);
}
