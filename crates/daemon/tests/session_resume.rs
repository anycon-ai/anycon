//! 会话恢复：模式选择、共享历史页边界、观察名额、访问限制和实时事件连续性。

use std::collections::BTreeSet;
use std::time::Duration;

use anycon_daemon::clients::{Caller, MAX_WATCHES};
use anycon_daemon::testutil::{TestClient, TestDaemon};
use anycon_protocol::*;
use serde_json::{json, Value};

async fn seed(td: &TestDaemon, c: &mut TestClient, id: &str, count: u64, bytes: usize) -> String {
    let template: SessionSummary = c.call(td, methods::SESSION_CREATE, json!({"agent":"fake"})).await.unwrap();
    let mut row = td.ctx.store.get_session(&template.id).await.unwrap().unwrap();
    row.id = id.into();
    row.last_seq = count;
    td.ctx.store.upsert_session(&row).await.unwrap();
    for seq in 1..=count {
        td.ctx
            .store
            .append_event(&SessionEvent {
                session_id: id.into(),
                seq,
                ts_ms: seq,
                turn_id: None,
                event: Event::TextDelta { text: "x".repeat(bytes) },
            })
            .await
            .unwrap();
    }
    td.ctx.sessions.adopt_imported(id).await.unwrap();
    id.into()
}

async fn resume(td: &TestDaemon, c: &mut TestClient, sid: &str, after: u64) -> SessionResumeItem {
    let r: SessionResumeResult = c
        .call(
            td,
            methods::SESSION_RESUME,
            json!({
                "open": [{"session_id":sid,"after_seq":after,"rewind_events":true}]
            }),
        )
        .await
        .unwrap();
    assert_eq!(r.open.len(), 1);
    r.open.into_iter().next().unwrap()
}

fn seqs(events: &[SessionEvent]) -> Vec<u64> {
    events.iter().map(|e| e.seq).collect()
}

#[tokio::test]
async fn cache_modes_and_incremental_continuation_match_history() {
    let mut td = TestDaemon::start().await;
    let mut c = td.client("resume");
    let sid = seed(&td, &mut c, "sess_resume_modes", 2305, 1).await;
    for after in [0, 1, 2306] {
        let item = resume(&td, &mut c, &sid, after).await;
        assert_eq!(item.status, SessionResumeStatus::Ok);
        assert_eq!(item.mode, SessionResumeMode::Replace);
        assert_eq!(seqs(&item.events), (2106..=2305).collect::<Vec<_>>());
        assert!(item.has_more);
        let history: SessionHistoryResult = c
            .call(
                &td,
                methods::SESSION_HISTORY,
                json!({"session_id":sid,"before_seq":i64::MAX,"limit":200,"rewind_events":true}),
            )
            .await
            .unwrap();
        assert_eq!(item.events, history.events);
        assert_eq!(item.has_more, history.has_more);
    }
    let boundary = resume(&td, &mut c, &sid, 305).await;
    assert_eq!(boundary.mode, SessionResumeMode::Incremental);
    assert_eq!(seqs(&boundary.events), (306..=805).collect::<Vec<_>>());
    assert!(boundary.has_more);
    let beyond = resume(&td, &mut c, &sid, 304).await;
    assert_eq!(beyond.mode, SessionResumeMode::Replace);
    assert_eq!(seqs(&beyond.events), (2106..=2305).collect::<Vec<_>>());
    assert!(beyond.has_more);
    let empty = seed(&td, &mut c, "sess_resume_empty", 0, 0).await;
    let item = resume(&td, &mut c, &empty, 0).await;
    assert_eq!(item.status, SessionResumeStatus::Ok);
    assert_eq!(item.mode, SessionResumeMode::Replace);
    assert!(item.events.is_empty() && !item.has_more);
    let item = resume(&td, &mut c, &sid, 2302).await;
    assert_eq!(item.mode, SessionResumeMode::Incremental);
    assert_eq!(seqs(&item.events), vec![2303, 2304, 2305]);
    assert!(!item.has_more);
    let item = resume(&td, &mut c, &sid, 2305).await;
    assert_eq!(item.mode, SessionResumeMode::Incremental);
    assert!(item.events.is_empty());
    assert!(!item.has_more);
    let item = resume(&td, &mut c, &sid, 1700).await;
    assert_eq!(item.mode, SessionResumeMode::Incremental);
    assert_eq!(seqs(&item.events), (1701..=2200).collect::<Vec<_>>());
    assert!(item.has_more);
    let rest: SessionHistoryResult =
        c.call(&td, methods::SESSION_HISTORY, json!({"session_id":sid,"after_seq":2200,"limit":500})).await.unwrap();
    assert_eq!(seqs(&rest.events), (2201..=2305).collect::<Vec<_>>());
    assert!(!rest.has_more);
    td.stop().await;
}

#[tokio::test]
async fn both_modes_share_the_byte_cap_and_replace_keeps_the_newest_contiguous_run() {
    let mut td = TestDaemon::start().await;
    let mut c = td.client("resume");
    let sid = seed(&td, &mut c, "sess_resume_bytes", 12, 60_000).await;
    for (after, expected) in [(0, vec![10, 11, 12]), (1, vec![2, 3, 4])] {
        let item = resume(&td, &mut c, &sid, after).await;
        assert_eq!(seqs(&item.events), expected);
        assert!(item.has_more);
        let bytes: usize = item.events.iter().map(|e| serde_json::to_vec(e).unwrap().len()).sum();
        assert!(bytes <= 192 * 1024);
        let params = if after == 0 {
            json!({"session_id":sid,"before_seq":i64::MAX,"limit":200})
        } else {
            json!({"session_id":sid,"after_seq":after,"limit":500})
        };
        let history: SessionHistoryResult = c.call(&td, methods::SESSION_HISTORY, params).await.unwrap();
        assert_eq!(item.events, history.events);
        assert_eq!(item.has_more, history.has_more);
    }
    td.stop().await;
}

#[tokio::test]
async fn statuses_request_validation_order_and_list_filters() {
    let mut td = TestDaemon::start().await;
    let mut c = td.client("resume");
    let sid = seed(&td, &mut c, "sess_resume_status", 3, 1).await;
    for i in 0..MAX_WATCHES {
        c.handle.watch(&format!("occupied{i}"), false).unwrap();
    }
    let r: SessionResumeResult = c
        .call(
            &td,
            methods::SESSION_RESUME,
            json!({"open":[
                {"session_id":"absent","after_seq":0}, {"session_id":sid,"after_seq":1}
            ]}),
        )
        .await
        .unwrap();
    assert_eq!(r.open.iter().map(|o| o.session_id.as_str()).collect::<Vec<_>>(), vec!["absent", &sid]);
    assert_eq!(r.open[0].status, SessionResumeStatus::NotFound);
    assert!(r.open[0].events.is_empty() && !r.open[0].has_more);
    assert!(!c.handle.is_watching("absent"));
    assert_eq!(r.open[1].status, SessionResumeStatus::WatchFailed);
    assert_eq!(seqs(&r.open[1].events), vec![2, 3]);
    assert!(!c.handle.is_watching(&sid));
    let mut validator = td.client("validate");
    for entries in [
        vec![json!({"session_id":sid,"after_seq":0}); 2],
        (0..=MAX_WATCHES).map(|i| json!({"session_id":format!("s{i}"),"after_seq":0})).collect(),
    ] {
        let e = validator.call::<Value>(&td, methods::SESSION_RESUME, json!({"open":entries})).await.unwrap_err();
        assert_eq!(e.stable_code(), Some(ErrorCode::Invalid));
        assert!(validator.handle.watched().is_empty());
    }
    c.handle.unwatch("occupied0");
    assert_eq!(resume(&td, &mut c, &sid, 0).await.status, SessionResumeStatus::Ok);
    assert!(c.handle.is_watching(&sid));
    // 已在观察集合内的会话不占新名额。
    assert_eq!(resume(&td, &mut c, &sid, 0).await.status, SessionResumeStatus::Ok);
    td.ctx.sessions.set_archived(&sid, true).await.unwrap();
    for filter in [
        json!({}),
        json!({"include_archived":true}),
        json!({"limit":1}),
        json!({"project":"missing","include_archived":true}),
    ] {
        let list: SessionListResult = c.call(&td, methods::SESSION_LIST, filter.clone()).await.unwrap();
        let mut params = filter;
        params["open"] = json!([]);
        let r: SessionResumeResult = c.call(&td, methods::SESSION_RESUME, params).await.unwrap();
        assert_eq!(r.sessions, list.sessions);
    }
    let info: NodeInfo = c.call(&td, methods::NODE_INFO, json!({})).await.unwrap();
    assert!(info.capabilities.session_resume);
    let mut twin = td.client_as(Caller {
        device_id: "twin-device".into(),
        device_name: "Twin".into(),
        kind: DeviceKind::Twin,
        local: false,
    });
    let e = twin.call::<Value>(&td, methods::SESSION_RESUME, json!({"open":[]})).await.unwrap_err();
    assert_eq!(e.stable_code(), Some(ErrorCode::Forbidden));
    assert_eq!(e.data.unwrap().reason.as_deref(), Some("twin_device"));
    td.stop().await;
}

#[tokio::test]
async fn appending_during_resume_has_no_gap_between_page_and_live_notifications() {
    let mut td = TestDaemon::start().await;
    let mut c = td.client("resume");
    let sid = seed(&td, &mut c, "sess_resume_race", 4, 1).await;
    c.drain_now();
    let producer = async {
        for i in 0..40 {
            td.ctx.sessions.rename(&sid, format!("title{i}")).await.unwrap();
            tokio::task::yield_now().await;
        }
    };
    let (item, ()) =
        tokio::time::timeout(Duration::from_secs(10), async { tokio::join!(resume(&td, &mut c, &sid, 1), producer) })
            .await
            .unwrap();
    assert_eq!(item.status, SessionResumeStatus::Ok);
    let mut union: BTreeSet<_> = item.events.iter().map(|e| e.seq).collect();
    for n in c.drain_now() {
        if n.method == methods::SESSION_EVENT {
            let event: SessionEvent = serde_json::from_value(n.params).unwrap();
            union.insert(event.seq);
        }
    }
    assert_eq!(union, (2..=44).collect());
    td.stop().await;
}

#[tokio::test]
async fn rewind_compatibility_applies_to_the_page_and_the_registered_live_watch() {
    let mut td = TestDaemon::start().await;
    let mut c = td.client("resume");
    let sid = seed(&td, &mut c, "sess_resume_rewind", 1, 1).await;
    let rewind = SessionEvent {
        session_id: sid.clone(),
        seq: 2,
        ts_ms: 2,
        turn_id: None,
        event: Event::Rewind {
            message_id: "m".into(),
            to_seq: 1,
            turn_seq: None,
            scope: RewindScope::Conversation,
            message_count: 1,
        },
    };
    td.ctx.store.append_event(&rewind).await.unwrap();
    // 页中保留事件类型与 watch 的能力标记使用同一个请求字段。
    for accepts in [false, true] {
        let result: SessionResumeResult = c
            .call(
                &td,
                methods::SESSION_RESUME,
                json!({
                    "open": [{"session_id": sid, "after_seq": 0, "rewind_events": accepts}]
                }),
            )
            .await
            .unwrap();
        let last = &result.open[0].events.last().unwrap().event;
        assert_eq!(matches!(last, Event::Rewind { .. }), accepts);
        assert_eq!(matches!(last, Event::Notice { .. }), !accepts);
        c.drain_now();
        td.ctx.clients.rewind_to_watchers(&rewind);
        let n = c.wait_notification(Duration::from_secs(1), |n| n.method == methods::SESSION_EVENT).await.unwrap();
        let event: SessionEvent = serde_json::from_value(n.params).unwrap();
        assert_eq!(event.event, *last);
    }
    td.stop().await;
}

#[tokio::test]
async fn earlier_entries_use_up_the_remaining_watch_slots() {
    let mut td = TestDaemon::start().await;
    let mut c = td.client("resume-slots");
    let first = seed(&td, &mut c, "sess_resume_first", 2, 1).await;
    let second = seed(&td, &mut c, "sess_resume_second", 3, 1).await;
    for i in 0..MAX_WATCHES - 1 {
        c.handle.watch(&format!("occupied{i}"), false).unwrap();
    }
    let result: SessionResumeResult = c
        .call(
            &td,
            methods::SESSION_RESUME,
            json!({"open": [
                {"session_id": first, "after_seq": 1}, {"session_id": second, "after_seq": 1}
            ]}),
        )
        .await
        .unwrap();
    assert_eq!(result.open[0].status, SessionResumeStatus::Ok);
    assert!(c.handle.is_watching(&first));
    assert_eq!(result.open[1].status, SessionResumeStatus::WatchFailed);
    assert!(!c.handle.is_watching(&second));
    assert_eq!(seqs(&result.open[1].events), vec![2, 3]);
    td.stop().await;
}

#[tokio::test]
async fn event_published_after_page_read_is_received_live_without_holding_the_session_lock() {
    let mut td = TestDaemon::start().await;
    let mut c = td.client("resume-page-boundary");
    let sid = seed(&td, &mut c, "sess_resume_boundary", 4, 1).await;
    c.drain_now();
    let (read, release) = td.ctx.store.pause_history_page(&sid);
    let producer = async {
        read.await.unwrap();
        // 读页已结束而响应尚未返回；发布不应等待数据库读页持有的会话锁。
        td.ctx.sessions.rename(&sid, "after page".into()).await.unwrap();
        release.send(()).unwrap();
    };
    let (item, ()) =
        tokio::time::timeout(Duration::from_secs(10), async { tokio::join!(resume(&td, &mut c, &sid, 1), producer) })
            .await
            .unwrap();
    assert_eq!(seqs(&item.events), vec![2, 3, 4]);
    let mut union: BTreeSet<_> = seqs(&item.events).into_iter().collect();
    for n in c.drain_now() {
        if n.method == methods::SESSION_EVENT {
            let event: SessionEvent = serde_json::from_value(n.params).unwrap();
            union.insert(event.seq);
        }
    }
    assert_eq!(union, (2..=5).collect());
    td.stop().await;
}

#[tokio::test]
async fn deletion_between_watch_and_history_only_marks_that_entry_not_found() {
    let mut td = TestDaemon::start().await;
    let mut c = td.client("resume-deleted-page");
    let mut other = td.client("delete-during-resume");
    let first = seed(&td, &mut c, "sess_resume_before_delete", 2, 1).await;
    let deleted = seed(&td, &mut c, "sess_resume_deleted", 3, 1).await;
    let last = seed(&td, &mut c, "sess_resume_after_delete", 4, 1).await;
    let list: SessionListResult = c.call(&td, methods::SESSION_LIST, json!({})).await.unwrap();
    let (registered, release) = td.ctx.sessions.pause_resume_before_history(&deleted);
    let handle = c.handle.clone();
    let deletion = async {
        registered.await.unwrap();
        assert!(handle.is_watching(&deleted));
        let _: Value = other.call(&td, methods::SESSION_DELETE, json!({"session_id": deleted})).await.unwrap();
        assert!(td.ctx.store.get_session(&deleted).await.unwrap().is_none());
        release.send(()).unwrap();
    };
    let request = c.call::<SessionResumeResult>(
        &td,
        methods::SESSION_RESUME,
        json!({"open": [
            {"session_id": first, "after_seq": 0},
            {"session_id": deleted, "after_seq": 1},
            {"session_id": last, "after_seq": 0}
        ]}),
    );
    let (result, ()) =
        tokio::time::timeout(Duration::from_secs(10), async { tokio::join!(request, deletion) }).await.unwrap();
    let result = result.unwrap();
    assert_eq!(result.sessions, list.sessions);
    assert_eq!(
        result.open.iter().map(|item| item.session_id.as_str()).collect::<Vec<_>>(),
        vec![&first, &deleted, &last]
    );
    assert_eq!(result.open[0].status, SessionResumeStatus::Ok);
    assert_eq!(seqs(&result.open[0].events), vec![1, 2]);
    assert_eq!(result.open[1].status, SessionResumeStatus::NotFound);
    assert_eq!(result.open[1].mode, SessionResumeMode::Replace);
    assert!(result.open[1].events.is_empty());
    assert!(!result.open[1].has_more);
    assert!(!c.handle.is_watching(&deleted));
    assert_eq!(result.open[2].status, SessionResumeStatus::Ok);
    assert_eq!(seqs(&result.open[2].events), vec![1, 2, 3, 4]);
    assert!(c.handle.is_watching(&first) && c.handle.is_watching(&last));
    td.stop().await;
}
