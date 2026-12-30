//! 通过本机合成插件检查投递状态、出站权限和正文清理。

use super::*;
use crate::integrations::tests::{fixture_connection, fixture_headers, fixture_host};

async fn job(i: &Integrations, id: &str) -> Delivery {
    sqlx::query_as("SELECT * FROM integration_deliveries WHERE id=?").bind(id).fetch_one(i.store.pool()).await.unwrap()
}

fn manual(connection: &str, text: &str) -> IntegrationSendParams {
    IntegrationSendParams {
        id: connection.into(),
        request_id: new_id(),
        text: text.into(),
        target: IntegrationFields::from([("chat".into(), "target".into())]),
    }
}

fn rule(source: Option<&str>, target: Option<&str>, event: &str) -> IntegrationRulePutParams {
    IntegrationRulePutParams {
        id: None,
        source_connection_id: source.map(str::to_owned),
        event: event.into(),
        filters: Default::default(),
        action: if target.is_some() { IntegrationAction::Send } else { IntegrationAction::Inbox },
        target_connection_id: target.map(str::to_owned),
        target: target.map(|_| Default::default()),
        source_label: None,
    }
}

#[tokio::test]
async fn throttling_reuses_the_queued_delivery_and_uncertainty_is_terminal() {
    let (_tmp, i) = fixture_host().await;
    let conn = i.put_connection(fixture_connection("room-X")).await.unwrap();
    let queued = i.send(manual(&conn.id, "rate limited")).await.unwrap();
    let before = now_ms();
    i.run_delivery(job(&i, &queued.id).await).await.unwrap();
    let retry = job(&i, &queued.id).await;
    let next_at_ms: i64 = sqlx::query_scalar("SELECT next_at_ms FROM integration_deliveries WHERE id=?")
        .bind(&retry.id)
        .fetch_one(i.store.pool())
        .await
        .unwrap();
    assert_eq!(retry.public().state, IntegrationDeliveryState::Queued);
    assert_eq!(retry.attempts, 1);
    assert!(next_at_ms as u64 >= before + 25_000);
    assert_eq!(retry.text.as_deref(), Some("rate limited"));

    let second = i.send(manual(&conn.id, "delivery uncertain")).await.unwrap();
    i.run_delivery(job(&i, &second.id).await).await.unwrap();
    let uncertain = job(&i, &second.id).await;
    assert_eq!(uncertain.public().state, IntegrationDeliveryState::Uncertain);
    assert_eq!(uncertain.attempts, 1);
    assert!(uncertain.text.is_none() && uncertain.target.is_none() && uncertain.reply_ref.is_none());
}

#[tokio::test]
async fn outbound_auth_failure_preserves_hosted_ingress_and_source_grants() {
    let (_tmp, i) = fixture_host().await;
    let conn = i.put_connection(fixture_connection("room-X")).await.unwrap();
    let other = i.put_connection(fixture_connection("room-Y")).await.unwrap();
    i.put_rule(rule(Some(&conn.id), None, "message.command")).await.unwrap();
    i.put_rule(rule(Some(&conn.id), Some(&other.id), "message.command")).await.unwrap();
    i.put_rule(rule(Some(&other.id), Some(&conn.id), "message.command")).await.unwrap();
    let auth = i.authorization(Some(&conn.id)).await.unwrap();
    let upstream_auth = i.authorization(Some(&other.id)).await.unwrap();

    let route = i.gateway().unwrap().new_route("fixture");
    i.write_secret(&route.id, &route).unwrap();
    sqlx::query("INSERT INTO integration_routes(connection_id,route_id) VALUES(?,?)")
        .bind(&conn.id)
        .bind(&route.id)
        .execute(i.store.pool())
        .await
        .unwrap();
    let terms = IntegrationHostedPreview {
        operator: "fixture".into(),
        origin: "http://127.0.0.1:9001".into(),
        notice_version: 1,
        retention_ms: DAY_MS,
        max_events: 1_000,
        max_bytes: 64 * 1024 * 1024,
        verifier: "fixture.test".into(),
        credentials: Vec::new(),
        confirmation: "confirmed".into(),
    };
    sqlx::query("UPDATE integration_connections SET mode='hosted',terms=? WHERE id=?")
        .bind(encode(&terms).unwrap())
        .bind(&conn.id)
        .execute(i.store.pool())
        .await
        .unwrap();

    let denied = i.send(manual(&conn.id, "sender rejected")).await.unwrap();
    let queued = i.send(manual(&conn.id, "another outgoing message")).await.unwrap();
    i.run_delivery(job(&i, &denied.id).await).await.unwrap();
    assert_eq!(job(&i, &denied.id).await.public().state, IntegrationDeliveryState::Failed);
    assert_eq!(job(&i, &queued.id).await.public().state, IntegrationDeliveryState::Canceled);
    let live = i.connection(&conn.id).await.unwrap();
    assert!(live.enabled && live.outbound_paused);
    assert_eq!(live.public(false).unwrap().condition, IntegrationCondition::Failed);
    assert_eq!(i.authorization(Some(&conn.id)).await.unwrap(), auth);
    assert_eq!(i.authorization(Some(&other.id)).await.unwrap(), upstream_auth);
    assert_eq!(i.hosted_route_path(&route.id).await.as_deref(), Some(live.path.as_str()));
    assert_eq!(i.gateway_routes().await.len(), 1);
    assert!(matches!(i.send(manual(&conn.id, "still blocked")).await, Err(Error::Forbidden)));

    sqlx::query("UPDATE integration_connections SET mode='hosted_draining',condition='ready' WHERE id=?")
        .bind(&conn.id)
        .execute(i.store.pool())
        .await
        .unwrap();
    i.receive(&live.path, &fixture_headers(), b"{}", now_ms(), Some(&auth)).await.unwrap();
    let p = || IntegrationInboxParams { id: None, todo_id: None, limit: None, cursor: None, pending_only: None };
    let inbox = i.inbox(p()).await.unwrap();
    assert_eq!(inbox.items.len(), 1);
    assert!(!inbox.items[0].can_reply);
    assert!(matches!(
        i.reply(IntegrationReplyParams {
            id: inbox.items[0].id.clone(),
            request_id: new_id(),
            text: "reply while paused".into(),
        })
        .await,
        Err(Error::Forbidden)
    ));
    assert!(i
        .deliveries()
        .await
        .unwrap()
        .iter()
        .any(|d| d.connection_id == other.id && d.state == IntegrationDeliveryState::Queued));
    assert_eq!(i.connection(&conn.id).await.unwrap().public(false).unwrap().condition, IntegrationCondition::Failed);
    let resumed = i.set_enabled(&conn.id, true).await.unwrap();
    assert!(!resumed.outbound_paused && resumed.enabled);
    assert!(i.inbox(p()).await.unwrap().items[0].can_reply);
}

#[tokio::test]
async fn stale_routing_cancels_old_output_and_expiry_clears_notice_references() {
    let (_tmp, i) = fixture_host().await;
    let conn = i.put_connection(fixture_connection("room-X")).await.unwrap();
    let mut p = rule(Some(&conn.id), Some(&conn.id), "message.command");
    let created = i.put_rule(p.clone()).await.unwrap();
    let path = i.connection(&conn.id).await.unwrap().path;
    i.receive(&path, &fixture_headers(), b"{}", now_ms(), None).await.unwrap();
    let queued = i.deliveries().await.unwrap().pop().unwrap();
    p.id = Some(created.id);
    p.target = Some(IntegrationFields::from([("chat".into(), "replacement".into())]));
    i.put_rule(p).await.unwrap();
    i.run_delivery(job(&i, &queued.id).await).await.unwrap();
    let canceled = job(&i, &queued.id).await;
    assert_eq!(canceled.public().state, IntegrationDeliveryState::Canceled);
    assert_eq!(canceled.attempts, 0);
    assert!(canceled.target.is_none() && canceled.text.is_none());

    i.put_rule(rule(None, Some(&conn.id), "notice.permission_requested")).await.unwrap();
    i.queue_notice(Notice {
        body: NotifyBody {
            category: NotifyCategory::PermissionRequested,
            session_id: Some("private-session".into()),
            detail: None,
        },
        permission_id: Some("private-request".into()),
    })
    .await
    .unwrap();
    let notice =
        i.deliveries().await.unwrap().into_iter().find(|d| d.state == IntegrationDeliveryState::Queued).unwrap();
    assert!(job(&i, &notice.id).await.notice.is_some());
    sqlx::query("UPDATE integration_deliveries SET created_at_ms=? WHERE id=?")
        .bind(now_ms().saturating_sub(DAY_MS + 1) as i64)
        .bind(&notice.id)
        .execute(i.store.pool())
        .await
        .unwrap();
    i.cleanup().await.unwrap();
    let expired = job(&i, &notice.id).await;
    assert_eq!(expired.public().state, IntegrationDeliveryState::Canceled);
    assert!(expired.notice.is_none() && expired.text.is_none() && expired.target.is_none());
}

#[tokio::test]
async fn flow_waiting_delivery_requires_the_deciding_run_to_still_need_attention() {
    let (_tmp, i) = fixture_host().await;
    let conn = i.put_connection(fixture_connection("room-X")).await.unwrap();
    i.put_rule(rule(None, Some(&conn.id), "notice.flow_waiting")).await.unwrap();
    // 取消返工后，这一项仍由上次已完结的交付决定，旧等待提醒应该撤下。
    sqlx::query(
        "INSERT INTO flow_runs (id,todo_id,flow_id,flow_name,project,base,base_display,base_sha,definition,roles, \
          status,limits,started_by,started_ms,finished_ms) VALUES \
          ('delivered','fixture-todo','flow','Fixture','proj','main','main','','{}','[]','done','{}','{}',1,2), \
          ('rework','fixture-todo','flow','Fixture','proj','main','main','','{}','[]','running','{}','{}',3,NULL)",
    )
    .execute(i.store.pool())
    .await
    .unwrap();

    for (status, sent) in [
        (Some("waiting"), true),
        (Some("paused"), true),
        (Some("running"), false),
        (Some("done"), false),
        (Some("cancelled"), false),
        (Some("unrecognized"), false),
        (None, false),
    ] {
        sqlx::query("UPDATE flow_runs SET status='waiting' WHERE id='rework'").execute(i.store.pool()).await.unwrap();
        i.queue_notice(Notice {
            body: NotifyBody {
                category: NotifyCategory::FlowWaiting,
                session_id: Some("todo_fixture-todo".into()),
                detail: None,
            },
            permission_id: None,
        })
        .await
        .unwrap();
        let queued =
            i.deliveries().await.unwrap().into_iter().find(|d| d.state == IntegrationDeliveryState::Queued).unwrap();
        if let Some(status) = status {
            sqlx::query("UPDATE flow_runs SET status=? WHERE id='rework'")
                .bind(status)
                .execute(i.store.pool())
                .await
                .unwrap();
        } else {
            sqlx::query("DELETE FROM flow_runs WHERE todo_id='fixture-todo'").execute(i.store.pool()).await.unwrap();
        }
        i.run_delivery(job(&i, &queued.id).await).await.unwrap();
        let delivery = job(&i, &queued.id).await.public();
        assert_eq!(
            delivery.state,
            if sent { IntegrationDeliveryState::Sent } else { IntegrationDeliveryState::Canceled },
            "{status:?}"
        );
        assert_eq!(delivery.attempts, u32::from(sent), "{status:?}");
    }
}

#[tokio::test]
async fn a_plugin_that_exited_while_idle_is_restarted_for_the_next_message() {
    let (_tmp, i) = fixture_host().await;
    let conn = i.put_connection(fixture_connection("room-X")).await.unwrap();
    let first = i.send(manual(&conn.id, "exit after sending")).await.unwrap();
    i.run_delivery(job(&i, &first.id).await).await.unwrap();
    assert_eq!(job(&i, &first.id).await.public().state, IntegrationDeliveryState::Sent);
    let slot = i.slot(&conn.id);
    tokio::time::timeout(Duration::from_secs(5), async {
        while !slot.lock().await.as_mut().unwrap().1.exited() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();

    let second = i.send(manual(&conn.id, "after restart")).await.unwrap();
    i.run_delivery(job(&i, &second.id).await).await.unwrap();
    let delivery = job(&i, &second.id).await.public();
    assert_eq!(delivery.state, IntegrationDeliveryState::Sent);
    assert_eq!(delivery.attempts, 1);
}

#[tokio::test]
async fn a_request_that_could_not_be_written_is_retried() {
    let (_tmp, i) = fixture_host().await;
    let conn = i.put_connection(fixture_connection("room-X")).await.unwrap();
    // 这个插件答完第一条就关掉标准输入但不退出，下一条请求写不进去。
    let first = i.send(manual(&conn.id, "close input after sending")).await.unwrap();
    i.run_delivery(job(&i, &first.id).await).await.unwrap();
    let second = i.send(manual(&conn.id, "still to be sent")).await.unwrap();
    i.run_delivery(job(&i, &second.id).await).await.unwrap();
    let queued = job(&i, &second.id).await;
    assert_eq!(queued.public().state, IntegrationDeliveryState::Queued);
    assert_eq!(queued.attempts, 1);
    assert_eq!(queued.text.as_deref(), Some("still to be sent"));

    i.run_delivery(queued).await.unwrap();
    let sent = job(&i, &second.id).await.public();
    assert_eq!(sent.state, IntegrationDeliveryState::Sent);
    assert_eq!(sent.attempts, 2);
}

/// 把一个目标连接的待发队列填到单连接上限。填充行的 `revision` 为空，和真实投递区分开。
async fn fill(i: &Integrations, connection: &str) {
    sqlx::query(
        "WITH RECURSIVE n(v) AS (SELECT 1 UNION ALL SELECT v+1 FROM n WHERE v<250) \
         INSERT INTO integration_deliveries(id,event_key,connection_id,revision,state,created_at_ms,next_at_ms) \
         SELECT ?1||'-'||v,?1||'-'||v,?1,'','queued',0,0 FROM n",
    )
    .bind(connection)
    .execute(i.store.pool())
    .await
    .unwrap();
}

async fn count(i: &Integrations, query: &'static str) -> i64 {
    sqlx::query_scalar(query).fetch_one(i.store.pool()).await.unwrap()
}

async fn routed(i: &Integrations, connection: &str) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM integration_deliveries WHERE connection_id=? AND revision!=''")
        .bind(connection)
        .fetch_one(i.store.pool())
        .await
        .unwrap()
}

fn dropped(i: &Integrations) -> u64 {
    i.notice_dropped.load(std::sync::atomic::Ordering::Relaxed)
}

#[tokio::test]
async fn a_full_target_drops_only_its_own_copy() {
    let (_tmp, i) = fixture_host().await;
    let conn = i.put_connection(fixture_connection("room-X")).await.unwrap();
    let full = i.put_connection(fixture_connection("room-Y")).await.unwrap();
    fill(&i, &full.id).await;
    assert!(matches!(i.send(manual(&full.id, "manual")).await, Err(Error::Busy)));
    let inbox = i.put_rule(rule(Some(&conn.id), None, "message.command")).await.unwrap();
    i.put_rule(rule(Some(&conn.id), Some(&full.id), "message.command")).await.unwrap();
    let path = i.connection(&conn.id).await.unwrap().path;
    let mut headers = fixture_headers();

    i.receive(&path, &headers, b"{}", now_ms(), None).await.unwrap();
    assert_eq!(count(&i, "SELECT count(*) FROM integration_inbox").await, 1);
    assert_eq!(routed(&i, &full.id).await, 0);
    assert_eq!(dropped(&i), 1);

    i.delete_rule(&inbox.id).await.unwrap();
    i.put_rule(rule(Some(&conn.id), Some(&conn.id), "message.command")).await.unwrap();
    headers.insert("x-test-token", http::HeaderValue::from_static("synthetic-secondary"));
    i.receive(&path, &headers, b"{}", now_ms(), None).await.unwrap();
    assert_eq!(routed(&i, &conn.id).await, 1);
    assert_eq!(routed(&i, &full.id).await, 0);
    assert_eq!(dropped(&i), 2);
}

#[tokio::test]
async fn an_event_that_nothing_accepted_stays_busy() {
    let (_tmp, i) = fixture_host().await;
    let conn = i.put_connection(fixture_connection("room-X")).await.unwrap();
    let full = i.put_connection(fixture_connection("room-Y")).await.unwrap();
    fill(&i, &full.id).await;
    i.put_rule(rule(Some(&conn.id), Some(&full.id), "message.command")).await.unwrap();
    let path = i.connection(&conn.id).await.unwrap().path;

    assert!(i.receive(&path, &fixture_headers(), b"{}", now_ms(), None).await.is_err());
    assert_eq!(count(&i, "SELECT count(*) FROM integration_seen").await, 0);
    assert_eq!(dropped(&i), 0);

    sqlx::query("DELETE FROM integration_deliveries").execute(i.store.pool()).await.unwrap();
    i.receive(&path, &fixture_headers(), b"{}", now_ms(), None).await.unwrap();
    assert_eq!(routed(&i, &full.id).await, 1);
    assert_eq!(dropped(&i), 0);
}

#[tokio::test]
async fn a_notice_reaches_the_other_targets_and_counts_each_skipped_copy() {
    let (_tmp, i) = fixture_host().await;
    let conn = i.put_connection(fixture_connection("room-X")).await.unwrap();
    let full = i.put_connection(fixture_connection("room-Y")).await.unwrap();
    i.put_rule(rule(None, Some(&conn.id), "notice.permission_requested")).await.unwrap();
    i.put_rule(rule(None, Some(&full.id), "notice.permission_requested")).await.unwrap();
    fill(&i, &full.id).await;
    let notice = || Notice {
        body: NotifyBody { category: NotifyCategory::PermissionRequested, session_id: None, detail: None },
        permission_id: None,
    };

    i.queue_notice(notice()).await.unwrap();
    assert_eq!(routed(&i, &conn.id).await, 1);
    assert_eq!(routed(&i, &full.id).await, 0);
    assert_eq!(dropped(&i), 1);

    fill(&i, &conn.id).await;
    // 全部目标都满时返回成功，调用方不会再记一次。
    i.queue_notice(notice()).await.unwrap();
    assert_eq!(dropped(&i), 3);
}

#[tokio::test]
async fn a_successful_start_on_the_send_path_clears_an_earlier_failure() {
    let (tmp, i) = fixture_host().await;
    let fail_once = tmp.path().join("integrations/plugins/fixture.test/plugin.fail-once");
    let mut send_only = fixture_connection("room-X");
    send_only.capabilities = vec![IntegrationCapability::SendText];
    send_only.secrets.clear();
    let conn = i.put_connection(send_only).await.unwrap();
    *i.slot(&conn.id).lock().await = None;
    std::fs::write(&fail_once, "").unwrap();

    let queued = i.send(manual(&conn.id, "after a failed start")).await.unwrap();
    i.run_delivery(job(&i, &queued.id).await).await.unwrap();
    assert_eq!(i.connection(&conn.id).await.unwrap().condition, "failed");
    i.run_delivery(job(&i, &queued.id).await).await.unwrap();
    assert_eq!(job(&i, &queued.id).await.public().state, IntegrationDeliveryState::Sent);
    assert_eq!(i.connection(&conn.id).await.unwrap().condition, "ready");
}

#[tokio::test]
async fn a_send_leaves_the_condition_of_a_polling_connection_to_its_receiver() {
    let (_tmp, i) = fixture_host().await;
    let mut polling = fixture_connection("room-X");
    polling.capabilities.push(IntegrationCapability::ReceivePoll);
    let conn = i.put_connection(polling).await.unwrap();
    i.set_condition(&i.connection(&conn.id).await.unwrap(), "failed").await;

    let queued = i.send(manual(&conn.id, "outgoing")).await.unwrap();
    i.run_delivery(job(&i, &queued.id).await).await.unwrap();
    assert_eq!(job(&i, &queued.id).await.public().state, IntegrationDeliveryState::Sent);
    assert_eq!(i.connection(&conn.id).await.unwrap().condition, "failed");
}
