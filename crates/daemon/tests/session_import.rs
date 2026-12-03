//! 原生会话导入：项目归属、同源查重、续接 / 分叉状态和 ZIP 迁移。

use std::path::Path;
use std::sync::atomic::Ordering;
use std::time::Duration;

use anycon_daemon::clients::Caller;
use anycon_daemon::local_methods;
use anycon_daemon::testutil::{TestClient, TestDaemon};
use anycon_daemon::transfer::{ExportResult, ImportResult};
use anycon_protocol::*;
use serde_json::{json, Value};

fn native(id: &str, updated_ms: u64) -> NativeSession {
    NativeSession {
        agent_session_id: id.into(),
        title: Some(format!("Title {id}")),
        preview: Some(format!("Preview {id}")),
        updated_ms,
        created_ms: None,
        imported_session_id: None,
    }
}

async fn enable(td: &TestDaemon, c: &mut TestClient, fork: bool) {
    td.fake.import_supported.store(true, Ordering::SeqCst);
    td.fake.fork_supported.store(fork, Ordering::SeqCst);
    let r: AgentListResult = c.call(td, methods::AGENT_LIST, json!({"refresh": true})).await.unwrap();
    let a = r.agents.iter().find(|a| a.id == "fake").unwrap();
    assert!(a.capabilities.import);
    assert_eq!(a.capabilities.fork, fork);
}

fn seed(td: &TestDaemon, project: &str, id: &str, updated_ms: u64) {
    let cwd = td.workspace.join(project);
    std::fs::create_dir_all(&cwd).unwrap();
    td.fake.native_sessions.lock().unwrap().push((dunce::canonicalize(cwd).unwrap(), native(id, updated_ms)));
}

fn import_params(id: &str) -> Value {
    json!({ "project": "proj", "agent": "fake", "agent_session_id": id })
}

fn list_params() -> Value {
    json!({ "project": "proj", "agent": "fake" })
}

async fn send_and_wait(td: &TestDaemon, c: &mut TestClient, id: &str) -> SessionSummary {
    let _: SessionSendResult = c
        .call(
            td,
            methods::SESSION_SEND,
            json!({
                "session_id": id, "message_id": uuid::Uuid::new_v4().to_string(), "content": "Continue in anycon",
            }),
        )
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let s: SessionSummary = c.call(td, methods::SESSION_GET, json!({ "session_id": id })).await.unwrap();
            if s.status == SessionStatus::Idle && s.last_seq > 0 {
                return s;
            }
            assert_ne!(s.status, SessionStatus::Error);
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn lists_and_imports_share_query_slots_across_clients() {
    let td = std::sync::Arc::new(TestDaemon::start().await);
    let mut observer = td.client("observer");
    enable(&td, &mut observer, false).await;
    seed(&td, "proj", "present", 1);
    let mut occupied = Vec::new();
    for method in [methods::SESSION_IMPORT_LIST, methods::SESSION_IMPORT, methods::SESSION_IMPORT_LIST] {
        let (entered, release) = td.fake.pause_next_native_list();
        let td = td.clone();
        let mut client = td.client(method);
        let task = tokio::spawn(async move { client.call::<Value>(&td, method, import_params("present")).await });
        tokio::time::timeout(Duration::from_secs(5), entered).await.unwrap().unwrap();
        occupied.push((release, task));
    }

    {
        tokio::time::pause();
        let query = observer.call::<SessionImportListResult>(&td, methods::SESSION_IMPORT_LIST, list_params());
        tokio::pin!(query);
        assert!(futures::poll!(query.as_mut()).is_pending());
        tokio::time::advance(Duration::from_secs(8)).await;
        assert_eq!(query.await.unwrap_err().stable_code(), Some(ErrorCode::Busy));

        // 即使原始列表 RPC 超时，查询没结束也要继续占着名额。
        let (release, timed_out) = occupied.remove(0);
        tokio::time::advance(Duration::from_secs(6)).await;
        assert_eq!(timed_out.await.unwrap().unwrap_err().stable_code(), Some(ErrorCode::AgentUnavailable));
        let mut next_client = td.client("next");
        let next = next_client.call::<SessionImportListResult>(&td, methods::SESSION_IMPORT_LIST, list_params());
        tokio::pin!(next);
        assert!(futures::poll!(next.as_mut()).is_pending());
        release.send(()).unwrap();
        tokio::time::resume();
        let next = next.await.unwrap();
        assert_eq!(next.sessions[0].agent_session_id, "present");
        for (release, task) in occupied {
            release.send(()).unwrap();
            let _ = task.await.unwrap();
        }
    }
    std::sync::Arc::try_unwrap(td).ok().unwrap().shutdown().await;
}

#[tokio::test]
async fn import_distinguishes_missing_sessions_from_discovery_failures() {
    let td = TestDaemon::start().await;
    let mut c = td.client("a");
    enable(&td, &mut c, false).await;
    seed(&td, "proj", "present", 1);
    let missing = c.call::<SessionSummary>(&td, methods::SESSION_IMPORT, import_params("absent")).await.unwrap_err();
    assert_eq!(missing.stable_code(), Some(ErrorCode::NotFound));
    td.fake.fail_native_list.store(true, Ordering::SeqCst);
    let error = c.call::<SessionSummary>(&td, methods::SESSION_IMPORT, import_params("present")).await.unwrap_err();
    assert_eq!(error.stable_code(), Some(ErrorCode::AgentUnavailable));
    td.shutdown().await;
}

#[tokio::test]
async fn native_discovery_and_takeover_verify_project_then_resume_after_restart() {
    let mut td = TestDaemon::start().await;
    let mut c = td.client("a");
    enable(&td, &mut c, true).await;
    seed(&td, "proj", "recent", 300);
    seed(&td, "proj", "older", 200);
    seed(&td, "elsewhere", "other", 500);
    seed(&td, "proj/.anycon/worktrees/wt-a", "worktree", 400);
    let info: NodeInfo = c.call(&td, methods::NODE_INFO, json!({})).await.unwrap();
    assert!(info.capabilities.session_import);
    let p: SessionImportListResult = c
        .call(
            &td,
            methods::SESSION_IMPORT_LIST,
            json!({
                "project": "proj", "agent": "fake", "limit": 1,
            }),
        )
        .await
        .unwrap();
    assert_eq!(p.sessions, vec![native("recent", 300)]);
    let p: SessionImportListResult = c
        .call(
            &td,
            methods::SESSION_IMPORT_LIST,
            json!({
                "project": "proj", "agent": "fake", "limit": 1, "cursor": p.next_cursor.unwrap(),
            }),
        )
        .await
        .unwrap();
    assert_eq!(p.sessions, vec![native("older", 200)]);
    assert!(p.next_cursor.is_none());
    for id in ["absent", "other", "worktree"] {
        let e = c.call::<SessionSummary>(&td, methods::SESSION_IMPORT, import_params(id)).await.unwrap_err();
        assert_eq!(e.stable_code(), Some(ErrorCode::NotFound));
    }
    let e = c.call::<SessionSummary>(&td, methods::SESSION_IMPORT, import_params("")).await.unwrap_err();
    assert_eq!(e.stable_code(), Some(ErrorCode::Invalid));

    let mut params = import_params("recent");
    params["settings"] = json!({"model": "fake-small", "mode": "plan"});
    let s: SessionSummary = c.call(&td, methods::SESSION_IMPORT, params).await.unwrap();
    assert_eq!(s.last_seq, 0);
    assert_eq!(s.project.as_deref(), Some("proj"));
    assert!(s.worktree.is_none() && s.forked_from.is_none() && s.preview.is_none());
    assert_eq!(s.agent_session_id.as_deref(), Some("recent"));
    assert_eq!(s.settings.model.as_deref(), Some("fake-small"));
    assert_eq!(s.settings.mode.as_deref(), Some("plan"));
    assert_eq!(s.imported_from.as_ref().unwrap().agent_session_id, "recent");
    assert!(!s.imported_from.as_ref().unwrap().copy);
    assert_eq!(td.fake.spawn_count(), 0);
    let history: SessionHistoryResult =
        c.call(&td, methods::SESSION_HISTORY, json!({"session_id": s.id})).await.unwrap();
    assert!(history.events.is_empty());
    let audit: NodeAuditResult = c.call(&td, methods::NODE_AUDIT, json!({})).await.unwrap();
    assert_eq!(
        audit.entries.iter().filter(|e| e.action == "session.import" && e.target.as_deref() == Some(&s.id)).count(),
        1
    );

    td.restart().await;
    let mut c = td.client("a");
    let resumed = send_and_wait(&td, &mut c, &s.id).await;
    assert_eq!(resumed.imported_from, s.imported_from);
    let spawn = td.fake.spawns.lock().unwrap().last().unwrap().clone();
    assert_eq!(spawn.cwd, dunce::canonicalize(td.workspace.join("proj")).unwrap());
    assert!(spawn.fork_from.is_none());
    let resume = spawn.resume.unwrap();
    assert_eq!(resume.agent_session_id, "recent");
    assert_eq!(resume.launch_args["native"], true);
}

#[tokio::test]
async fn takeover_is_atomic_and_copy_forks_even_with_the_source_occupied() {
    let td = TestDaemon::start().await;
    let mut c = td.client("a");
    let mut d = td.client("b");
    enable(&td, &mut c, true).await;
    seed(&td, "proj", "recent", 300);
    let (a, b) = tokio::join!(
        c.call::<SessionSummary>(&td, methods::SESSION_IMPORT, import_params("recent")),
        d.call::<SessionSummary>(&td, methods::SESSION_IMPORT, import_params("recent")),
    );
    let (s, e) = match (a, b) {
        (Ok(s), Err(e)) | (Err(e), Ok(s)) => (s, e),
        _ => panic!("exactly one takeover should succeed"),
    };
    assert_eq!(e.stable_code(), Some(ErrorCode::Invalid));
    let data = e.data.unwrap();
    assert_eq!(data.reason.as_deref(), Some("already_imported"));
    assert_eq!(data.session_id.as_deref(), Some(s.id.as_str()));

    let _: Empty = c.call(&td, methods::SESSION_ARCHIVE, json!({"session_id": s.id})).await.unwrap();
    let p: SessionImportListResult = c.call(&td, methods::SESSION_IMPORT_LIST, list_params()).await.unwrap();
    assert_eq!(p.sessions[0].imported_session_id, Some(s.id.clone()));
    let mut copy = import_params("recent");
    copy["copy"] = json!(true);
    let child: SessionSummary = c.call(&td, methods::SESSION_IMPORT, copy).await.unwrap();
    assert_eq!(child.last_seq, 0);
    assert_eq!(child.agent_session_id, None);
    assert!(child.imported_from.as_ref().unwrap().copy);
    let row = td.ctx.store.get_session(&child.id).await.unwrap().unwrap();
    assert_eq!(row.pending_fork.unwrap().agent_session_id, "recent");
    let after = send_and_wait(&td, &mut c, &child.id).await;
    assert_ne!(after.agent_session_id.as_deref(), Some("recent"));
    assert!(td.ctx.store.get_session(&child.id).await.unwrap().unwrap().pending_fork.is_none());
    let spawn = td.fake.spawns.lock().unwrap().last().unwrap().clone();
    assert!(spawn.resume.is_none());
    assert_eq!(spawn.fork_from.unwrap().agent_session_id, "recent");
}

#[tokio::test]
async fn agent_capabilities_and_twin_device_restrictions() {
    let td = TestDaemon::start().await;
    let mut c = td.client("a");
    seed(&td, "proj", "recent", 300);
    for (method, params) in
        [(methods::SESSION_IMPORT_LIST, list_params()), (methods::SESSION_IMPORT, import_params("recent"))]
    {
        let e = c.call::<Value>(&td, method, params.clone()).await.unwrap_err();
        assert_eq!(e.stable_code(), Some(ErrorCode::Unsupported));
        let mut twin = td.client_as(Caller {
            device_id: "twin-device".into(),
            device_name: "Twin".into(),
            kind: DeviceKind::Twin,
            local: false,
        });
        let e = twin.call::<Value>(&td, method, params).await.unwrap_err();
        assert_eq!(e.stable_code(), Some(ErrorCode::Forbidden));
        assert_eq!(e.data.unwrap().reason.as_deref(), Some("twin_device"));
    }
    enable(&td, &mut c, false).await;
    let mut copy = import_params("recent");
    copy["copy"] = json!(true);
    let e = c.call::<SessionSummary>(&td, methods::SESSION_IMPORT, copy).await.unwrap_err();
    assert_eq!(e.stable_code(), Some(ErrorCode::Unsupported));
}

#[tokio::test]
async fn zip_restores_provenance_without_taking_over_or_forking_native_history() {
    let a = TestDaemon::start().await;
    let mut ca = a.client("a");
    enable(&a, &mut ca, true).await;
    seed(&a, "proj", "recent", 300);
    let taken: SessionSummary = ca.call(&a, methods::SESSION_IMPORT, import_params("recent")).await.unwrap();
    let mut copy = import_params("recent");
    copy["copy"] = json!(true);
    let copied: SessionSummary = ca.call(&a, methods::SESSION_IMPORT, copy).await.unwrap();
    let zip = a.dir.path().join("native.zip");
    let export: ExportResult = ca.call(&a, local_methods::EXPORT, json!({"out": zip})).await.unwrap();
    assert_eq!(export.sessions, 2);
    let mut archive = zip::ZipArchive::new(std::fs::File::open(&zip).unwrap()).unwrap();
    let record: Value =
        serde_json::from_reader(archive.by_name(&format!("sessions/{}/session.json", taken.id)).unwrap()).unwrap();
    assert_eq!(record["agent_session_id"], "recent");
    assert_eq!(record["imported_from"]["agent_session_id"], "recent");
    drop(archive);

    let b = TestDaemon::start().await;
    let mut cb = b.client("b");
    std::fs::create_dir_all(b.workspace.join(Path::new("proj"))).unwrap();
    let result: ImportResult = cb.call(&b, local_methods::IMPORT, json!({"file": zip})).await.unwrap();
    assert_eq!(result.imported.len(), 2);
    for source in [taken, copied] {
        let row = b.ctx.store.get_session(&source.id).await.unwrap().unwrap();
        assert_eq!(row.imported_from, source.imported_from);
        assert_eq!(row.last_seq, 0);
        assert!(row.agent_session_id.is_none() && row.pending_fork.is_none());
        send_and_wait(&b, &mut cb, &source.id).await;
        let spawn = b.fake.spawns.lock().unwrap().last().unwrap().clone();
        assert!(spawn.resume.is_none() && spawn.fork_from.is_none());
    }
}

#[tokio::test]
async fn anycon_created_sessions_reserve_only_their_current_native_id() {
    let td = TestDaemon::start().await;
    let mut c = td.client("a");
    enable(&td, &mut c, true).await;
    std::fs::create_dir(td.workspace.join("proj")).unwrap();
    let s: SessionSummary =
        c.call(&td, methods::SESSION_CREATE, json!({"agent": "fake", "project": "proj"})).await.unwrap();
    let used = send_and_wait(&td, &mut c, &s.id).await.agent_session_id.unwrap();
    seed(&td, "proj", &used, 1);
    let page: SessionImportListResult = c.call(&td, methods::SESSION_IMPORT_LIST, list_params()).await.unwrap();
    assert_eq!(page.sessions[0].imported_session_id, Some(s.id.clone()));
    let e = c.call::<SessionSummary>(&td, methods::SESSION_IMPORT, import_params(&used)).await.unwrap_err();
    assert_eq!(e.data.unwrap().reason.as_deref(), Some("already_imported"));

    let resume = anycon_agent_api::ResumeHandle { agent_session_id: "context-reset".into(), launch_args: Value::Null };
    td.fake.last_handle().inject(anycon_agent_api::AgentEvent::Started { resume }).await;
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let now: SessionSummary = c.call(&td, methods::SESSION_GET, json!({"session_id": s.id})).await.unwrap();
            if now.agent_session_id.as_deref() == Some("context-reset") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();

    // 把源推到第二页，确认导入验证继续翻页。
    for i in 2..=102 {
        seed(&td, "proj", &format!("newer-{i}"), i);
    }
    let taken: SessionSummary = c.call(&td, methods::SESSION_IMPORT, import_params(&used)).await.unwrap();
    assert_eq!(taken.agent_session_id.as_deref(), Some(used.as_str()));
}
