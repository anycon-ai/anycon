//! 更新检查（ADR-57）接到 daemon 上：`node.info.update_available`、doctor 的 `update` 一项、状态文件和重启。
//! 只连本机回环地址上的假服务器；夹具缺省把检查关掉，这里显式打开。

use std::time::Duration;

use anycon_daemon::testutil::TestDaemon;
use anycon_daemon::update::{Endpoint, UpdateCheckOptions, STATE_FILE};
use anycon_protocol::*;
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

/// 每个连接回同一份 `releases.json`，数一共收到几个请求。
async fn fake_site(body: &'static str) -> (String, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/releases.json", l.local_addr().unwrap());
    let hits = std::sync::Arc::new(AtomicUsize::new(0));
    let h = hits.clone();
    tokio::spawn(async move {
        while let Ok((mut s, _)) = l.accept().await {
            h.fetch_add(1, Ordering::SeqCst);
            let mut buf = Vec::new();
            let mut chunk = [0u8; 1024];
            while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                match s.read(&mut chunk).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => buf.extend_from_slice(&chunk[..n]),
                }
            }
            // 回应慢一点，让并发的请求有机会重叠
            tokio::time::sleep(Duration::from_millis(150)).await;
            let resp = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{body}",
                body.len()
            );
            let _ = s.write_all(resp.as_bytes()).await;
            let _ = s.shutdown().await;
        }
    });
    (url, hits)
}

fn opts(url: String) -> UpdateCheckOptions {
    UpdateCheckOptions {
        endpoint: Endpoint::Custom(url),
        first_delay: Some(Duration::ZERO),
        timeout: Duration::from_secs(5),
    }
}

#[tokio::test]
async fn node_info_and_doctor_report_a_newer_release_and_restart_does_not_recheck() {
    // `url` 指向别处、带控制字符：daemon 不用它，链接由版本号拼出来
    let (url, hits) = fake_site(
        r#"{"latest":"99.1.0","url":"https://evil.example/\u001b]8;;x","published_at":"2026-11-20T10:00:00Z","new_field":[1]}"#,
    )
    .await;
    let mut td = TestDaemon::start_with_update_check(opts(url)).await;
    let mut c = td.client("web");
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    let info = loop {
        let info: NodeInfo = c.call(&td, "node.info", json!({})).await.unwrap();
        if info.update_available.is_some() {
            break info;
        }
        assert!(std::time::Instant::now() < deadline, "node.info never carried the update");
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    let u = info.update_available.unwrap();
    assert_eq!(u.latest, "99.1.0");
    assert_eq!(u.url, "https://github.com/anycon-ai/anycon/releases/tag/v99.1.0");
    assert!(td.paths.home.join(STATE_FILE).exists());

    let doctor: NodeDoctorResult = c.call(&td, "node.doctor", json!({})).await.unwrap();
    let check = doctor.checks.iter().find(|c| c.id == "update").expect("an update check");
    assert!(check.ok);
    assert!(check.detail.contains("anycon 99.1.0 is available"), "{}", check.detail);
    assert!(!check.detail.contains("evil"), "{}", check.detail);

    // 重启：结果从状态文件读回，不再发请求（下一次在 24 小时之后）
    let before = hits.load(std::sync::atomic::Ordering::SeqCst);
    assert_eq!(before, 1);
    td.restart().await;
    let mut c = td.client("web");
    let info: NodeInfo = c.call(&td, "node.info", json!({})).await.unwrap();
    assert_eq!(info.update_available.as_ref().map(|u| u.latest.as_str()), Some("99.1.0"));
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), before, "restart must not trigger a new request");

    // 关掉（热加载）：node.info 不再带它，doctor 说明是关着的
    anycon_daemon::config::set_value(&td.paths, "update.check", "false").unwrap();
    td.ctx.config.reload().unwrap();
    let info: NodeInfo = c.call(&td, "node.info", json!({})).await.unwrap();
    assert!(info.update_available.is_none());
    let doctor: NodeDoctorResult = c.call(&td, "node.doctor", json!({})).await.unwrap();
    let check = doctor.checks.iter().find(|c| c.id == "update").unwrap();
    assert!(check.detail.contains("check = false"), "{}", check.detail);
    td.shutdown().await;
}

#[tokio::test]
async fn an_older_or_equal_release_is_not_reported() {
    let (url, _hits) = fake_site(r#"{"latest":"0.0.1"}"#).await;
    let td = TestDaemon::start_with_update_check(opts(url)).await;
    let state = td.paths.home.join(STATE_FILE);
    let t = std::time::Instant::now();
    while !state.exists() {
        assert!(t.elapsed() < Duration::from_secs(10), "no check happened");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let mut c = td.client("web");
    let info: NodeInfo = c.call(&td, "node.info", json!({})).await.unwrap();
    assert!(info.update_available.is_none());
    // 序列化里也没有这个字段（旧客户端看到的和以前一样）
    let raw: serde_json::Value = c.call(&td, "node.info", json!({})).await.unwrap();
    assert!(raw.get("update_available").is_none(), "{raw}");
    td.shutdown().await;
}

#[tokio::test]
async fn fixtures_have_the_check_off() {
    let td = TestDaemon::start().await;
    assert_eq!(td.ctx.updates.off_reason(), Some(anycon_daemon::update::Off::Embedder));
    td.shutdown().await;
}

#[tokio::test]
async fn local_check_bypasses_the_switch_without_enabling_remote_install() {
    use anycon_daemon::local_methods;
    use std::sync::atomic::Ordering;

    let (url, hits) = fake_site(r#"{"latest":"99.2.0"}"#).await;
    let td = TestDaemon::start_with_update_check(UpdateCheckOptions {
        first_delay: Some(Duration::from_secs(600)),
        ..opts(url)
    })
    .await;
    anycon_daemon::config::set_value(&td.paths, "update.check", "false").unwrap();
    anycon_daemon::config::set_value(&td.paths, "update.remote", "false").unwrap();
    td.ctx.config.reload().unwrap();
    let mut remote = td.client_as(anycon_daemon::clients::Caller {
        device_id: "paired-web".into(),
        device_name: "Web".into(),
        kind: DeviceKind::Web,
        local: false,
    });
    let err = remote.call::<NodeUpdateStatus>(&td, methods::NODE_UPDATE, json!({})).await.unwrap_err();
    assert_eq!(err.data.unwrap().reason.as_deref(), Some("remote_disabled"));
    let err = remote.call::<Option<String>>(&td, local_methods::UPDATE_CHECK, json!({})).await.unwrap_err();
    assert_eq!(err.stable_code(), Some(ErrorCode::Forbidden));
    assert_eq!(hits.load(Ordering::SeqCst), 0);

    let mut local = td.client_as(anycon_daemon::clients::Caller::local_cli());
    let latest: Option<String> = local.call(&td, local_methods::UPDATE_CHECK, json!({})).await.unwrap();
    assert_eq!(latest.as_deref(), Some("99.2.0"));
    let info: NodeInfo = remote.call(&td, methods::NODE_INFO, json!({})).await.unwrap();
    assert!(info.update_available.is_none());
    assert_eq!(info.update.unwrap().phase, UpdatePhase::Idle);
    anycon_daemon::config::set_value(&td.paths, "update.remote", "true").unwrap();
    td.ctx.config.reload().unwrap();
    let err = remote.call::<NodeUpdateStatus>(&td, methods::NODE_UPDATE, json!({})).await.unwrap_err();
    assert_eq!(err.stable_code(), Some(ErrorCode::Unsupported));
    assert_eq!(err.data.unwrap().reason.as_deref(), Some("unsupported_installation"));
    assert_eq!(hits.load(Ordering::SeqCst), 1);
    td.shutdown().await;
}

fn remote_web() -> anycon_daemon::clients::Caller {
    anycon_daemon::clients::Caller {
        device_id: "paired-web".into(),
        device_name: "Web".into(),
        kind: DeviceKind::Web,
        local: false,
    }
}

#[tokio::test]
async fn a_remote_check_fetches_once_and_reports_the_result() {
    use std::sync::atomic::Ordering;

    let (url, hits) = fake_site(r#"{"latest":"99.3.0"}"#).await;
    // 定期检查推迟到测试之后，这里只数手动触发的请求
    let td = TestDaemon::start_with_update_check(UpdateCheckOptions {
        first_delay: Some(Duration::from_secs(600)),
        ..opts(url)
    })
    .await;
    let mut c = td.client_as(remote_web());
    let info: NodeInfo = c.call(&td, methods::NODE_INFO, json!({})).await.unwrap();
    assert!(info.capabilities.update_check);
    let update = info.update.unwrap();
    assert!(update.last_check_ms.is_none() && !update.check_disabled);

    let r: NodeUpdateChanged = c.call(&td, methods::NODE_UPDATE_CHECK, json!({})).await.unwrap();
    assert_eq!(r.update_available.as_ref().map(|u| u.latest.as_str()), Some("99.3.0"));
    assert!(r.update.last_check_ms.is_some());
    assert!(!r.update.check_disabled);
    assert_eq!(hits.load(Ordering::SeqCst), 1);

    // 60 秒内再点：不再请求，状态照旧
    let again: NodeUpdateChanged = c.call(&td, methods::NODE_UPDATE_CHECK, json!({})).await.unwrap();
    assert_eq!(again, r);
    assert_eq!(hits.load(Ordering::SeqCst), 1);

    // node.info 里也是同一份
    let info: NodeInfo = c.call(&td, methods::NODE_INFO, json!({})).await.unwrap();
    assert_eq!(info.update, Some(r.update));
    assert_eq!(info.update_available.map(|u| u.latest), Some("99.3.0".to_string()));

    let err = c.call::<NodeUpdateChanged>(&td, methods::NODE_UPDATE_CHECK, json!({"x": 1})).await.unwrap_err();
    assert_eq!(err.stable_code(), Some(ErrorCode::Invalid));
    td.shutdown().await;
}

#[tokio::test]
async fn a_remote_check_respects_the_owners_switch() {
    use std::sync::atomic::Ordering;

    let (url, hits) = fake_site(r#"{"latest":"99.3.0"}"#).await;
    let td = TestDaemon::start_with_update_check(UpdateCheckOptions {
        first_delay: Some(Duration::from_secs(600)),
        ..opts(url)
    })
    .await;
    anycon_daemon::config::set_value(&td.paths, "update.check", "false").unwrap();
    td.ctx.config.reload().unwrap();
    let mut c = td.client_as(remote_web());
    let err = c.call::<NodeUpdateChanged>(&td, methods::NODE_UPDATE_CHECK, json!({})).await.unwrap_err();
    assert_eq!(err.stable_code(), Some(ErrorCode::Forbidden));
    assert_eq!(err.data.unwrap().reason.as_deref(), Some("check_disabled"));
    assert_eq!(hits.load(Ordering::SeqCst), 0);
    let info: NodeInfo = c.call(&td, methods::NODE_INFO, json!({})).await.unwrap();
    assert!(info.update.unwrap().check_disabled);
    td.shutdown().await;
}

#[tokio::test]
async fn a_failed_remote_check_is_an_error_and_still_throttles() {
    use std::sync::atomic::Ordering;

    let (url, hits) = fake_site("not json").await;
    let td = TestDaemon::start_with_update_check(UpdateCheckOptions {
        first_delay: Some(Duration::from_secs(600)),
        ..opts(url)
    })
    .await;
    let mut c = td.client_as(remote_web());
    let err = c.call::<NodeUpdateChanged>(&td, methods::NODE_UPDATE_CHECK, json!({})).await.unwrap_err();
    assert_eq!(err.data.unwrap().reason.as_deref(), Some("check_failed"));
    assert_eq!(hits.load(Ordering::SeqCst), 1);
    // 失败的尝试也算：60 秒内不再请求，回当前状态（没有成功过 → 没有 last_check_ms）
    let r: NodeUpdateChanged = c.call(&td, methods::NODE_UPDATE_CHECK, json!({})).await.unwrap();
    assert!(r.update.last_check_ms.is_none() && r.update_available.is_none());
    assert_eq!(hits.load(Ordering::SeqCst), 1);
    td.shutdown().await;
}

#[tokio::test]
async fn concurrent_remote_checks_fetch_once() {
    use std::sync::atomic::Ordering;

    let (url, hits) = fake_site(r#"{"latest":"99.3.0"}"#).await;
    let td = TestDaemon::start_with_update_check(UpdateCheckOptions {
        first_delay: Some(Duration::from_secs(600)),
        ..opts(url)
    })
    .await;
    let mut a = td.client_as(remote_web());
    let mut b = td.client_as(remote_web());
    let (ra, rb) = tokio::join!(
        a.call::<NodeUpdateChanged>(&td, methods::NODE_UPDATE_CHECK, json!({})),
        b.call::<NodeUpdateChanged>(&td, methods::NODE_UPDATE_CHECK, json!({})),
    );
    let (ra, rb) = (ra.unwrap(), rb.unwrap());
    assert_eq!(ra.update_available.map(|u| u.latest), Some("99.3.0".to_string()));
    assert_eq!(rb.update_available.map(|u| u.latest), Some("99.3.0".to_string()));
    assert_eq!(hits.load(Ordering::SeqCst), 1);
    td.shutdown().await;
}
