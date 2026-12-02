//! 分叉的历史边界、工作位置、持久化和拉起失败恢复（docs/spec/daemon.md § 7.8）。

mod common;

use std::sync::atomic::Ordering;

use anycon_agent_api::{AgentEvent, ResumeHandle};
use anycon_daemon::testutil::{AdapterErrorKind, TestDaemon};
use anycon_protocol::*;
use common::wt::{reason, uuid, Fx};
use serde_json::json;

async fn enable_fork(td: &TestDaemon) {
    td.fake.fork_supported.store(true, Ordering::SeqCst);
    let mut c = td.client("probe");
    let agents: AgentListResult = c.call(td, methods::AGENT_LIST, json!({"refresh": true})).await.unwrap();
    assert!(agents.agents.iter().any(|a| a.id == "fake" && a.capabilities.fork));
}

#[tokio::test]
async fn project_fork_persists_boundary_retries_spawn_and_can_outlive_the_source() {
    let mut f = Fx::new().await;
    enable_fork(&f.td).await;
    let source = f.create(Some("proj"), Some("unique ancestor marker"), None).await.unwrap();
    let source = f.wait_status(&source.id, SessionStatus::Idle).await;
    let old_agent_id = source.agent_session_id.as_deref().unwrap();
    let publish = |point: &str| AgentEvent::Started {
        resume: ResumeHandle { agent_session_id: old_agent_id.into(), launch_args: json!({"checkpoint": point}) },
    };
    let handle = f.td.fake.last_handle();
    handle.inject(publish("first")).await;
    // 同一有序通道的后一条事件落库，先前的原生边界就已生效。
    handle.inject(AgentEvent::Title("Source title".into())).await;
    let source = f.wait(&source.id, "the title event", |s| s.title == "Source title").await;
    let node: NodeInfo = f.call(methods::NODE_INFO, json!({})).await.unwrap();
    assert!(node.capabilities.session_fork);
    let child: SessionSummary =
        f.call(methods::SESSION_FORK, json!({"session_id": source.id, "settings": {"mode": "plan"}})).await.unwrap();
    assert_eq!(child.project, source.project);
    assert!(child.worktree.is_none());
    assert_eq!(child.title, source.title);
    assert_eq!(child.last_seq, 0);
    assert_eq!(child.usage, UsageTotals::default());
    assert_eq!(child.settings.model, source.settings.model);
    assert_eq!(child.settings.mode.as_deref(), Some("plan"));
    assert!(child.agent_session_id.is_none() && child.todo_id.is_none());
    assert_eq!(child.forked_from, Some(SessionForkSource { session_id: source.id.clone(), seq: source.last_seq }));
    assert!(f.events(&child.id).await.is_empty());

    f.td.fake.last_handle().inject(publish("later")).await;
    f.send(&source.id, "later source content").await.unwrap();
    let later = f.wait_status(&source.id, SessionStatus::Idle).await;
    assert!(later.last_seq > source.last_seq);

    let audit: NodeAuditResult = f.call(methods::NODE_AUDIT, json!({})).await.unwrap();
    assert!(audit.entries.iter().any(|e| e.action == "session.fork" && e.target.as_deref() == Some(&child.id)));
    let hits: SessionSearchResult = f.call(methods::SESSION_SEARCH, json!({"query": "ancestor"})).await.unwrap();
    assert!(!hits.hits.is_empty() && hits.hits.iter().all(|hit| hit.session_id == source.id));

    let _: Empty = f.call(methods::SESSION_DELETE, json!({"session_id": source.id})).await.unwrap();
    f.td.restart().await;
    f.c = f.td.client("after restart");
    assert_eq!(f.get(&child.id).await.forked_from, child.forked_from);

    *f.td.fake.fail_spawn.lock().unwrap() = Some(AdapterErrorKind::Other("source temporarily unavailable".into()));
    f.send(&child.id, "first attempt").await.unwrap();
    let failed = f.wait_status(&child.id, SessionStatus::Error).await;
    assert!(failed.agent_session_id.is_none());

    *f.td.fake.fail_spawn.lock().unwrap() = None;
    f.send(&child.id, "retry").await.unwrap();
    let child_after = f.wait_status(&child.id, SessionStatus::Idle).await;
    assert_eq!(child_after.forked_from, child.forked_from);
    assert_ne!(child_after.agent_session_id, source.agent_session_id);
    let spawn = f.td.fake.spawns.lock().unwrap().last().unwrap().clone();
    assert_eq!(spawn.cwd, f.repo);
    assert!(spawn.resume.is_none());
    let fork = spawn.fork_from.unwrap();
    assert_eq!(Some(fork.agent_session_id), source.agent_session_id);
    assert_eq!(fork.launch_args["checkpoint"], "first");

    let _: Empty = f.call(methods::SESSION_RESTART, json!({"session_id": child.id})).await.unwrap();
    f.send(&child.id, "continue the new conversation").await.unwrap();
    f.wait_status(&child.id, SessionStatus::Idle).await;
    let spawn = f.td.fake.spawns.lock().unwrap().last().unwrap().clone();
    assert!(spawn.fork_from.is_none());
    assert_eq!(spawn.resume.map(|r| r.agent_session_id), child_after.agent_session_id);
}

#[tokio::test]
async fn archived_worktree_forks_from_the_recorded_commit_and_excludes_dirty_files() {
    let mut f = Fx::new().await;
    enable_fork(&f.td).await;
    let source = f.ready("worktree source").await;
    let wt = source.worktree.unwrap();
    let dir = f.repo.join(&wt.path);
    std::fs::write(dir.join("committed.txt"), "at the fork point").unwrap();
    f.td.git(&dir, &["add", "committed.txt"]);
    f.td.git(&dir, &["commit", "-m", "commit at the fork point"]);
    let commit = f.td.git(&dir, &["rev-parse", "HEAD"]);
    std::fs::write(dir.join("dirty.txt"), "stay here").unwrap();
    let child: SessionSummary = f.call(methods::SESSION_FORK, json!({"session_id": source.id})).await.unwrap();
    let child_wt = child.worktree.unwrap();
    assert_ne!(child_wt.branch, wt.branch);
    assert_eq!(child_wt.base_sha, commit.trim());

    std::fs::remove_file(dir.join("dirty.txt")).unwrap();
    std::fs::write(dir.join("later.txt"), "after the fork").unwrap();
    f.td.git(&dir, &["add", "later.txt"]);
    f.td.git(&dir, &["commit", "-m", "advance source branch"]);
    let _: Empty = f.call(methods::SESSION_ARCHIVE, json!({"session_id": source.id})).await.unwrap();
    let archived = f.wait_wt_state(&source.id, WorktreeState::Removed).await;
    assert!(archived.archived && !dir.exists());

    let from_archived: SessionSummary = f.call(methods::SESSION_FORK, json!({"session_id": source.id})).await.unwrap();
    assert_ne!(from_archived.worktree.unwrap().base_sha, child_wt.base_sha);
    f.td.git(&f.repo, &["branch", "-D", &wt.branch]);
    let missing = f.call::<SessionSummary>(methods::SESSION_FORK, json!({"session_id": source.id})).await.unwrap_err();
    assert_eq!(reason(&missing), Some("source_branch_missing"));
    let override_local: SessionSummary = f
        .call(
            methods::SESSION_FORK,
            json!({
                "session_id": source.id, "workspace": {"mode":"local"}
            }),
        )
        .await
        .unwrap();
    assert!(override_local.worktree.is_none());

    f.send(&child.id, "first message in the new worktree").await.unwrap();
    f.wait_status(&child.id, SessionStatus::Idle).await;
    let dest = f.repo.join(child_wt.path);
    assert_eq!(std::fs::read_to_string(dest.join("committed.txt")).unwrap(), "at the fork point");
    assert!(!dest.join("dirty.txt").exists() && !dest.join("later.txt").exists());
}

#[tokio::test]
async fn scratch_copies_files_and_reports_a_size_limit() {
    let mut f = Fx::new().await;
    enable_fork(&f.td).await;
    let source = f.create(None, Some("scratch source"), None).await.unwrap();
    let source = f.wait_status(&source.id, SessionStatus::Idle).await;
    let scratch = f.td.workspace.join(".scratch");
    let from = scratch.join(&source.id);
    std::fs::create_dir(from.join("nested")).unwrap();
    std::fs::write(from.join("nested/example.txt"), "source contents").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink("nested/example.txt", from.join("example")).unwrap();

    let child: SessionSummary = f.call(methods::SESSION_FORK, json!({"session_id": source.id})).await.unwrap();
    let to = scratch.join(&child.id);
    assert!(child.project.is_none() && child.worktree.is_none());
    assert_eq!(std::fs::read_to_string(to.join("nested/example.txt")).unwrap(), "source contents");
    #[cfg(unix)]
    assert_eq!(std::fs::read_link(to.join("example")).unwrap(), std::path::Path::new("nested/example.txt"));
    std::fs::write(to.join("nested/example.txt"), "child contents").unwrap();
    assert_eq!(std::fs::read_to_string(from.join("nested/example.txt")).unwrap(), "source contents");

    std::fs::File::create(from.join("large")).unwrap().set_len(257 * 1024 * 1024).unwrap();
    let too_large =
        f.call::<SessionSummary>(methods::SESSION_FORK, json!({"session_id": source.id})).await.unwrap_err();
    assert_eq!(too_large.stable_code(), Some(ErrorCode::Invalid));
    assert_eq!(reason(&too_large), Some("scratch_copy_failed"));
    assert_eq!(std::fs::read_dir(&scratch).unwrap().count(), 2);

    #[cfg(unix)]
    {
        std::fs::remove_file(from.join("large")).unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("example.txt"), "outside the source").unwrap();
        let nested = anycon_daemon::sys::canonicalize(from.join("nested")).unwrap();
        let moved = nested.with_file_name("nested-renamed");
        let hook = anycon_daemon::fsopen::add_before_open_hook(Box::new({
            let (nested, moved, outside) = (nested.clone(), moved.clone(), outside.path().to_path_buf());
            move |path| {
                if path == nested.join("example.txt") {
                    std::fs::rename(&nested, &moved).unwrap();
                    std::os::unix::fs::symlink(&outside, &nested).unwrap();
                }
            }
        }));
        let swapped =
            f.call::<SessionSummary>(methods::SESSION_FORK, json!({"session_id": source.id})).await.unwrap_err();
        assert_eq!(reason(&swapped), Some("scratch_copy_failed"));
        drop(hook);
        std::fs::remove_file(&nested).unwrap();
        std::fs::rename(moved, nested).unwrap();
        assert_eq!(std::fs::read_dir(scratch).unwrap().count(), 2);
    }
}

#[tokio::test]
async fn checks_source_state_capability_device_and_first_message_idempotency() {
    let mut f = Fx::new().await;
    let unsupported = f.create(Some("proj"), Some("first"), None).await.unwrap();
    f.wait_status(&unsupported.id, SessionStatus::Idle).await;
    let e = f.call::<SessionSummary>(methods::SESSION_FORK, json!({"session_id": unsupported.id})).await.unwrap_err();
    assert_eq!(e.stable_code(), Some(ErrorCode::Unsupported));

    enable_fork(&f.td).await;
    let empty = f.create(Some("proj"), None, None).await.unwrap();
    let e = f.call::<SessionSummary>(methods::SESSION_FORK, json!({"session_id": empty.id})).await.unwrap_err();
    assert_eq!((e.stable_code(), reason(&e)), (Some(ErrorCode::Invalid), Some("no_agent_session")));

    let child_params = json!({"session_id": unsupported.id, "prompt": "forked prompt", "message_id": uuid()});
    let child: SessionSummary = f.call(methods::SESSION_FORK, child_params.clone()).await.unwrap();
    f.wait_status(&child.id, SessionStatus::Idle).await;
    let source_before = f.get(&unsupported.id).await;
    f.send(&unsupported.id, "hold").await.unwrap();
    f.wait_status(&unsupported.id, SessionStatus::Running).await;
    let e = f.call::<SessionSummary>(methods::SESSION_FORK, json!({"session_id": unsupported.id})).await.unwrap_err();
    assert_eq!((e.stable_code(), reason(&e)), (Some(ErrorCode::Invalid), Some("busy")));

    let same: SessionSummary = f.call(methods::SESSION_FORK, child_params).await.unwrap();
    assert_eq!(same.id, child.id);
    assert_eq!(same.forked_from.unwrap().seq, source_before.last_seq);

    let mut twin = f.td.twin_device_client("0123456789abcdef0123456789abcdef", "twin").await;
    let e =
        twin.call::<SessionSummary>(&f.td, methods::SESSION_FORK, json!({"session_id":"unknown"})).await.unwrap_err();
    assert_eq!(e.stable_code(), Some(ErrorCode::Forbidden));
}

#[tokio::test]
async fn inherited_settings_are_checked_against_current_node_policy() {
    let mut f = Fx::with(&[("permissions.allow_dangerous_modes", "true")]).await;
    enable_fork(&f.td).await;
    let source: SessionSummary = f
        .call(
            methods::SESSION_CREATE,
            json!({
                "agent": "fake", "project": "proj", "prompt": "original", "message_id": uuid(),
                "settings": { "mode": "yolo" }
            }),
        )
        .await
        .unwrap();
    f.wait_status(&source.id, SessionStatus::Idle).await;
    anycon_daemon::config::set_value(&f.td.paths, "permissions.allow_dangerous_modes", "false").unwrap();
    f.td.ctx.config.reload().unwrap();
    let rejected = f.call::<SessionSummary>(methods::SESSION_FORK, json!({"session_id":source.id})).await.unwrap_err();
    assert_eq!(rejected.stable_code(), Some(ErrorCode::Forbidden));

    let child: SessionSummary = f
        .call(
            methods::SESSION_FORK,
            json!({
                "session_id": source.id, "settings": {"mode": "plan"}
            }),
        )
        .await
        .unwrap();
    assert_eq!(child.settings.mode.as_deref(), Some("plan"));
}

#[tokio::test]
async fn zip_round_trip_keeps_the_origin_when_only_the_child_is_exported() {
    use anycon_daemon::{
        local_methods,
        transfer::{ExportResult, ImportResult},
    };

    let mut f = Fx::new().await;
    enable_fork(&f.td).await;
    let source = f.create(Some("proj"), Some("original"), None).await.unwrap();
    let source = f.wait_status(&source.id, SessionStatus::Idle).await;
    let child: SessionSummary = f.call(methods::SESSION_FORK, json!({"session_id":source.id})).await.unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let zip = tmp.path().join("child.zip");
    let exported: ExportResult =
        f.td.local_cli_client()
            .call(
                &f.td,
                local_methods::EXPORT,
                json!({
                    "out": zip, "sessions": [child.id]
                }),
            )
            .await
            .unwrap();
    assert_eq!(exported.sessions, 1);
    assert_eq!(exported.events, 0);

    let dest = TestDaemon::start().await;
    let mut c = dest.local_cli_client();
    let imported: ImportResult = c.call(&dest, local_methods::IMPORT, json!({"file": zip})).await.unwrap();
    assert_eq!(imported.imported, vec![child.id.clone()]);
    let imported_child: SessionSummary =
        c.call(&dest, methods::SESSION_GET, json!({"session_id": child.id})).await.unwrap();
    assert_eq!(imported_child.forked_from, child.forked_from);
    let missing =
        c.call::<SessionSummary>(&dest, methods::SESSION_GET, json!({"session_id": source.id})).await.unwrap_err();
    assert_eq!(missing.stable_code(), Some(ErrorCode::NotFound));
    assert!(dest.ctx.store.get_session(&child.id).await.unwrap().unwrap().pending_fork.is_none());
}
