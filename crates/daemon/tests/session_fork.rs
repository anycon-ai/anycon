//! 分叉的历史边界、工作位置、持久化和拉起失败恢复（docs/spec/daemon.md § 7.8）。

mod common;

use std::sync::atomic::Ordering;
use std::time::Duration;

use anycon_agent_api::{AgentEvent, ResumeHandle};
use anycon_daemon::testutil::{AdapterErrorKind, TestDaemon};
use anycon_protocol::*;
use common::wt::{code, reason, uuid, Fx};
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
    let parent = f.create(None, None, None).await.unwrap();
    let source: SessionSummary = f
        .call(
            methods::SESSION_CREATE,
            json!({"agent": "fake", "project": "proj", "prompt": "unique ancestor marker", "message_id": uuid(),
                   "origin_session": parent.id}),
        )
        .await
        .unwrap();
    assert_eq!(source.origin_session.as_deref(), Some(parent.id.as_str()));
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
    assert_eq!(child.origin_session, None, "a fork does not inherit the source's origin");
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
async fn reusing_the_source_agent_session_stops_retries_even_after_daemon_restart() {
    let mut f = Fx::new().await;
    enable_fork(&f.td).await;
    let source = f.create(Some("proj"), Some("original conversation"), None).await.unwrap();
    f.wait_status(&source.id, SessionStatus::Idle).await;
    f.td.fake.fork_returns_source.store(true, Ordering::SeqCst);
    let child: SessionSummary = f
        .call(
            methods::SESSION_FORK,
            json!({"session_id": source.id, "prompt": "first fork message", "message_id": uuid()}),
        )
        .await
        .unwrap();
    let failed = f.wait_status(&child.id, SessionStatus::Error).await;
    assert!(failed.agent_session_id.is_none());
    assert!(f.events(&child.id).await.iter().any(|e| matches!(
        &e.event, Event::Error { code, recoverable: false, .. } if code == "fork_source_reused"
    )));
    let row = f.td.ctx.store.get_session(&child.id).await.unwrap().unwrap();
    assert!(row.pending_fork.is_none());
    assert_eq!(reason(&f.send(&child.id, "try again").await.unwrap_err()), Some("fork_source_reused"));

    f.td.restart().await;
    f.c = f.td.client("after restart");
    let spawns = f.td.fake.spawns.lock().unwrap().len();
    assert_eq!(reason(&f.send(&child.id, "retry").await.unwrap_err()), Some("fork_source_reused"));
    let restart = f.call::<Empty>(methods::SESSION_RESTART, json!({"session_id": child.id})).await.unwrap_err();
    assert_eq!(reason(&restart), Some("fork_source_reused"));
    assert_eq!(f.get(&child.id).await.status, SessionStatus::Error);
    assert_eq!(f.td.fake.spawns.lock().unwrap().len(), spawns);

    f.td.fake.fork_returns_source.store(false, Ordering::SeqCst);
    let new_child: SessionSummary = f
        .call(methods::SESSION_FORK, json!({"session_id": source.id, "prompt": "new attempt", "message_id": uuid()}))
        .await
        .unwrap();
    assert!(f.wait_status(&new_child.id, SessionStatus::Idle).await.agent_session_id.is_some());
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
    assert_eq!((&child_wt.base, &child_wt.base_sha), (&wt.base, &wt.base_sha));
    let mut inherited = vec![(child.id, child_wt)];
    for workspace in [
        json!({"mode":"worktree"}),
        json!({"mode":"worktree", "branch":"named-fork"}),
        json!({"mode":"worktree", "base":"", "branch":"empty-base-fork"}),
    ] {
        let fork: SessionSummary =
            f.call(methods::SESSION_FORK, json!({"session_id": source.id, "workspace": workspace})).await.unwrap();
        let fork_wt = fork.worktree.unwrap();
        assert_eq!((&fork_wt.base, &fork_wt.base_sha), (&wt.base, &wt.base_sha));
        if let Some(branch) = workspace["branch"].as_str() {
            assert_eq!(fork_wt.branch, branch);
        }
        let record = f.td.ctx.store.get_worktree(&fork_wt.id).await.unwrap().unwrap();
        assert_eq!((record.base.as_str(), record.start_sha.as_deref()), ("refs/heads/main", Some(commit.trim())));
        inherited.push((fork.id, fork_wt));
    }

    std::fs::remove_file(dir.join("dirty.txt")).unwrap();
    std::fs::write(dir.join("later.txt"), "after the fork").unwrap();
    f.td.git(&dir, &["add", "later.txt"]);
    f.td.git(&dir, &["commit", "-m", "advance source branch"]);
    let _: Empty = f.call(methods::SESSION_ARCHIVE, json!({"session_id": source.id})).await.unwrap();
    let archived = f.wait_wt_state(&source.id, WorktreeState::Removed).await;
    assert!(archived.archived && !dir.exists());

    let from_archived: SessionSummary = f.call(methods::SESSION_FORK, json!({"session_id": source.id})).await.unwrap();
    let archived_fork_wt = from_archived.worktree.unwrap();
    assert_eq!(archived_fork_wt.base_sha, wt.base_sha);
    let record = f.td.ctx.store.get_worktree(&archived_fork_wt.id).await.unwrap().unwrap();
    assert_ne!(record.start_sha.as_deref(), Some(commit.trim()));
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

    f.td.commit_file(&f.repo, "new-main.txt", "main moved", "advance the comparison base");
    let main_tip = f.td.git(&f.repo, &["rev-parse", "HEAD"]);
    let explicit: SessionSummary = f
        .call(
            methods::SESSION_FORK,
            json!({
                "session_id": source.id, "workspace": {"mode":"worktree", "base":"main"}
            }),
        )
        .await
        .unwrap();
    let explicit_wt = explicit.worktree.unwrap();
    assert_eq!(explicit_wt.base_sha, main_tip.trim());
    let local = f.create(Some("proj"), Some("local source"), None).await.unwrap();
    f.wait_status(&local.id, SessionStatus::Idle).await;
    let from_local: SessionSummary = f
        .call(
            methods::SESSION_FORK,
            json!({
                "session_id": local.id, "workspace": {"mode":"worktree"}
            }),
        )
        .await
        .unwrap();
    assert_eq!(from_local.worktree.unwrap().base_sha, main_tip.trim());

    // 起点和基线都要跨 daemon 重启保存。
    f.td.restart().await;
    f.c = f.td.client("after restart");
    for (id, fork_wt) in &inherited {
        f.send(id, "first message in the new worktree").await.unwrap();
        f.wait_status(id, SessionStatus::Idle).await;
        let dest = f.repo.join(&fork_wt.path);
        assert_eq!(f.td.git(&dest, &["rev-parse", "HEAD"]).trim(), commit.trim());
        assert!(!dest.join("dirty.txt").exists() && !dest.join("later.txt").exists());
    }
    f.send(&explicit.id, "start at explicit base").await.unwrap();
    f.wait_status(&explicit.id, SessionStatus::Idle).await;
    assert_eq!(f.td.git(&f.repo.join(explicit_wt.path), &["rev-parse", "HEAD"]).trim(), main_tip.trim());

    let (child_id, child_wt) = &inherited[0];
    let status: SessionGitStatus = f.call(methods::SESSION_GIT_STATUS, json!({"session_id": child_id})).await.unwrap();
    assert_eq!((status.base.as_deref(), status.ahead, status.behind), (Some("main"), Some(1), Some(1)));
    let diff: SessionDiffResult =
        f.call(methods::SESSION_DIFF, json!({"session_id": child_id, "against":"base"})).await.unwrap();
    assert_eq!(diff.from_sha, wt.base_sha);
    assert_eq!(diff.files.iter().map(|f| f.path.as_str()).collect::<Vec<_>>(), ["committed.txt"]);
    let synced: SessionSyncBaseResult =
        f.call(methods::SESSION_SYNC_BASE, json!({"session_id": child_id})).await.unwrap();
    assert_eq!((synced.outcome, synced.commits), (SyncOutcome::Merged, 1));
    assert!(f.repo.join(&child_wt.path).join("new-main.txt").is_file());
}

#[tokio::test]
async fn worktree_auto_archive_counts_only_commits_after_the_fork_point() {
    let mut f = Fx::new().await;
    enable_fork(&f.td).await;
    let source = f.ready("source worktree").await;
    let source_dir = f.dir_of(&source);
    f.td.commit_file(&source_dir, "source.txt", "inherited", "inherited commit");
    let source_tip = f.td.git(&source_dir, &["rev-parse", "HEAD"]);
    let source_branch = source.worktree.unwrap().branch;

    for (branch, own_commit) in [("no-own-commits", false), ("has-own-commits", true)] {
        let child: SessionSummary = f
            .call(
                methods::SESSION_FORK,
                json!({
                    "session_id": source.id, "workspace": {"mode":"worktree", "branch":branch},
                    "prompt": "open child worktree", "message_id": uuid()
                }),
            )
            .await
            .unwrap();
        let child = f.wait_status(&child.id, SessionStatus::Idle).await;
        let worktrees: WorkspaceWorktreesResult = f.call(methods::WORKSPACE_WORKTREES, json!({})).await.unwrap();
        assert_eq!(worktrees.worktrees.iter().find(|wt| wt.branch == branch).unwrap().ahead, 1);
        if own_commit {
            f.td.commit_file(&f.dir_of(&child), "child.txt", "own", "child commit");
        }
        let _: Empty = f.call(methods::SESSION_ARCHIVE, json!({"session_id": child.id})).await.unwrap();
        f.wait_wt_state(&child.id, WorktreeState::Removed).await;
        assert_eq!(!f.td.git(&f.repo, &["branch", "--list", branch]).trim().is_empty(), own_commit, "{branch}");
        assert_eq!(f.td.git(&f.repo, &["rev-parse", &format!("refs/heads/{source_branch}")]), source_tip);
    }
}

#[tokio::test]
async fn worktree_auto_archive_keeps_inherited_commits_after_the_source_branch_moves_or_disappears() {
    for (delete_source, reset_child) in [(true, false), (false, false), (false, true)] {
        let mut f = Fx::new().await;
        enable_fork(&f.td).await;
        let source = f.ready("source history").await;
        let source_dir = f.dir_of(&source);
        let base = f.td.git(&source_dir, &["rev-parse", "HEAD"]);
        f.td.commit_file(&source_dir, "first.txt", "first", "first source commit");
        let first = f.td.git(&source_dir, &["rev-parse", "HEAD"]);
        f.td.commit_file(&source_dir, "second.txt", "second", "second source commit");
        let start = f.td.git(&source_dir, &["rev-parse", "HEAD"]);
        let child: SessionSummary = f
            .call(methods::SESSION_FORK, json!({"session_id":source.id, "prompt":"start child", "message_id":uuid()}))
            .await
            .unwrap();
        let child = f.wait_status(&child.id, SessionStatus::Idle).await;
        let child_dir = f.dir_of(&child);
        let child_ref = format!("refs/heads/{}", child.worktree.unwrap().branch);
        assert_eq!(f.td.git(&child_dir, &["rev-parse", "HEAD"]), start);
        if delete_source {
            let _: Empty =
                f.call(methods::SESSION_DELETE, json!({"session_id":source.id, "delete_branch":true})).await.unwrap();
            assert!(!f.branches().contains(&source.worktree.unwrap().branch));
        } else {
            f.td.git(&source_dir, &["reset", "--hard", &base]);
        }
        let expected_tip = if reset_child {
            f.td.git(&child_dir, &["reset", "--hard", &first]);
            first
        } else {
            start
        };
        assert_eq!(
            f.td.git(&f.repo, &["for-each-ref", "--format=%(refname)", "--contains", &expected_tip, "refs/heads/"]),
            child_ref
        );
        if delete_source {
            // 指向子分支的别名也会随子分支失去对提交的引用。
            f.td.git(&f.repo, &["symbolic-ref", "refs/heads/alias", &child_ref]);
        }

        let _: Empty = f.call(methods::SESSION_ARCHIVE, json!({"session_id":child.id})).await.unwrap();
        f.wait_wt_state(&child.id, WorktreeState::Removed).await;
        assert!(!child_dir.exists());
        assert_eq!(f.td.git(&f.repo, &["rev-parse", "--verify", &child_ref]), expected_tip);
    }
}

#[tokio::test]
async fn worktree_auto_archive_keeps_a_fork_that_is_the_last_ref_to_its_base() {
    let mut f = Fx::new().await;
    enable_fork(&f.td).await;
    let initial = f.td.git(&f.repo, &["rev-parse", "HEAD"]);
    f.td.commit_file(&f.repo, "base.txt", "base", "advance base");
    let base = f.td.git(&f.repo, &["rev-parse", "HEAD"]);
    let source = f.ready("source above base").await;
    let source_dir = f.dir_of(&source);
    f.td.commit_file(&source_dir, "source.txt", "source", "source commit");
    let child: SessionSummary = f
        .call(methods::SESSION_FORK, json!({"session_id":source.id, "prompt":"child above base", "message_id":uuid()}))
        .await
        .unwrap();
    let child = f.wait_status(&child.id, SessionStatus::Idle).await;
    let child_dir = f.dir_of(&child);
    let child_ref = format!("refs/heads/{}", child.worktree.unwrap().branch);
    f.td.git(&f.repo, &["reset", "--hard", &initial]);
    f.td.git(&source_dir, &["reset", "--hard", &initial]);
    f.td.git(&child_dir, &["reset", "--hard", &base]);
    let _: Empty = f.call(methods::SESSION_ARCHIVE, json!({"session_id":child.id})).await.unwrap();
    f.wait_wt_state(&child.id, WorktreeState::Removed).await;
    assert_eq!(f.td.git(&f.repo, &["rev-parse", "--verify", &child_ref]), base);
}

#[tokio::test]
async fn concurrent_fork_archives_keep_a_branch_for_their_inherited_commits() {
    let mut f = Fx::new().await;
    enable_fork(&f.td).await;
    let source = f.ready("shared history").await;
    let source_dir = f.dir_of(&source);
    let base = f.td.git(&source_dir, &["rev-parse", "HEAD"]);
    f.td.commit_file(&source_dir, "inherited.txt", "shared", "source commit");
    let start = f.td.git(&source_dir, &["rev-parse", "HEAD"]);
    let mut children = Vec::new();
    for name in ["fork-a", "fork-b"] {
        let child: SessionSummary = f
            .call(
                methods::SESSION_FORK,
                json!({
                    "session_id":source.id, "workspace":{"mode":"worktree", "branch":name},
                    "prompt":"start child", "message_id":uuid()
                }),
            )
            .await
            .unwrap();
        f.wait_status(&child.id, SessionStatus::Idle).await;
        children.push(child.id);
    }
    f.td.git(&source_dir, &["reset", "--hard", &base]);
    let mut other = f.td.client("concurrent archive");
    let (a, b) = tokio::join!(
        f.c.call::<Empty>(&f.td, methods::SESSION_ARCHIVE, json!({"session_id":children[0]})),
        other.call::<Empty>(&f.td, methods::SESSION_ARCHIVE, json!({"session_id":children[1]})),
    );
    a.unwrap();
    b.unwrap();
    let refs = f.td.git(&f.repo, &["for-each-ref", "--format=%(refname)", "--contains", &start, "refs/heads/"]);
    assert!(matches!(refs.as_str(), "refs/heads/fork-a" | "refs/heads/fork-b"), "{refs}");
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
async fn scratch_fork_blocks_source_mutations_without_blocking_reads_or_other_creates() {
    let mut f = Fx::new().await;
    enable_fork(&f.td).await;
    let source = f.create(None, Some("scratch source"), None).await.unwrap();
    f.wait_status(&source.id, SessionStatus::Idle).await;
    let other = f.create(Some("proj"), Some("project source"), None).await.unwrap();
    f.wait_status(&other.id, SessionStatus::Idle).await;
    let mut fork_client = f.td.client("fork client");
    let mut c = f.td.client("concurrent client");
    let (reached, resume) = f.td.ctx.sessions.pause_next_scratch_copy();
    let fork = fork_client.call::<SessionSummary>(
        &f.td,
        methods::SESSION_FORK,
        json!({
            "session_id": source.id, "prompt": "fork first message", "message_id": uuid()
        }),
    );
    tokio::pin!(fork);
    let limit = Duration::from_secs(15);
    tokio::select! {
        reached = tokio::time::timeout(limit, reached) => reached.unwrap().unwrap(),
        done = &mut fork => panic!("fork returned before the copy: {done:?}"),
    }
    tokio::time::timeout(limit, async {
        let sessions: SessionListResult = c.call(&f.td, methods::SESSION_LIST, json!({})).await.unwrap();
        assert!(sessions.sessions.iter().any(|s| s.id == source.id));
        let _: PermissionListResult = c.call(&f.td, methods::PERMISSION_LIST, json!({})).await.unwrap();
        let _: SessionSummary = c
            .call(
                &f.td,
                methods::SESSION_CREATE,
                json!({
                    "agent":"fake", "prompt": "another create", "message_id": uuid()
                }),
            )
            .await
            .unwrap();
        let _: SessionSummary = c
            .call(
                &f.td,
                methods::SESSION_FORK,
                json!({
                    "session_id": other.id, "prompt": "another fork", "message_id": uuid()
                }),
            )
            .await
            .unwrap();
        let send = c
            .call::<SessionSendResult>(
                &f.td,
                methods::SESSION_SEND,
                json!({
                    "session_id": source.id, "content":"hold", "message_id":uuid()
                }),
            )
            .await
            .unwrap_err();
        assert_eq!(send.stable_code(), Some(ErrorCode::Busy));
        let second_fork =
            c.call::<SessionSummary>(&f.td, methods::SESSION_FORK, json!({"session_id": source.id})).await.unwrap_err();
        assert_eq!((second_fork.stable_code(), reason(&second_fork)), (Some(ErrorCode::Invalid), Some("busy")));
        let delete =
            c.call::<Empty>(&f.td, methods::SESSION_DELETE, json!({"session_id": source.id})).await.unwrap_err();
        assert_eq!(delete.stable_code(), Some(ErrorCode::Busy));
        // 变更设置会推进事件水位，复制结束时应拒绝这个过期的快照。
        let _: SessionSetSettingsResult = c
            .call(
                &f.td,
                methods::SESSION_SET_SETTINGS,
                json!({
                    "session_id": source.id, "settings": {"mode":"plan"}
                }),
            )
            .await
            .unwrap();
    })
    .await
    .expect("other sessions must remain available while the copy is paused");
    resume.send(()).unwrap();
    let outdated = tokio::time::timeout(limit, &mut fork).await.unwrap().unwrap_err();
    assert_eq!((outdated.stable_code(), reason(&outdated)), (Some(ErrorCode::Invalid), Some("busy")));
    let after: SessionSummary = c.call(&f.td, methods::SESSION_FORK, json!({"session_id": source.id})).await.unwrap();
    assert_eq!(after.settings.mode.as_deref(), Some("plan"));
}

#[tokio::test]
async fn missing_scratch_forks_to_an_empty_directory_and_startup_cleans_only_temporary_copies() {
    let mut f = Fx::new().await;
    enable_fork(&f.td).await;
    let source = f.create(None, Some("scratch source"), None).await.unwrap();
    f.wait_status(&source.id, SessionStatus::Idle).await;
    let scratch = f.td.workspace.join(".scratch");
    std::fs::remove_dir_all(scratch.join(&source.id)).unwrap();
    let child: SessionSummary = f.call(methods::SESSION_FORK, json!({"session_id": source.id})).await.unwrap();
    assert_eq!(std::fs::read_dir(scratch.join(&child.id)).unwrap().count(), 0);
    let pending_child =
        f.call::<SessionSummary>(methods::SESSION_FORK, json!({"session_id": child.id})).await.unwrap_err();
    assert_eq!(reason(&pending_child), Some("no_agent_session"));
    let leftover = scratch.join(".fork-interrupted");
    std::fs::create_dir_all(leftover.join("subdirectory")).unwrap();
    std::fs::write(leftover.join("subdirectory/file"), "incomplete copy").unwrap();
    f.td.restart().await;
    assert!(!leftover.exists());
    assert!(scratch.join(&child.id).is_dir());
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
    let mut f = Fx::with(&[
        ("permissions.allow_dangerous_modes", "true"),
        ("permissions.allow_session_env", "true"),
        ("permissions.session_env_allow", "[\"FORK_VAR\"]"),
    ])
    .await;
    enable_fork(&f.td).await;
    let source: SessionSummary = f
        .call(
            methods::SESSION_CREATE,
            json!({
                "agent": "fake", "project": "proj", "prompt": "original", "message_id": uuid(),
                "settings": { "mode": "yolo", "env": {"FORK_VAR": "source value"}, "system_prompt_append": "source instructions" }
            }),
        )
        .await
        .unwrap();
    f.wait_status(&source.id, SessionStatus::Idle).await;
    anycon_daemon::config::set_value(&f.td.paths, "permissions.allow_dangerous_modes", "false").unwrap();
    anycon_daemon::config::set_value(&f.td.paths, "permissions.allow_session_env", "false").unwrap();
    f.td.ctx.config.reload().unwrap();
    let rejected = f.call::<SessionSummary>(methods::SESSION_FORK, json!({"session_id":source.id})).await.unwrap_err();
    assert_eq!(rejected.stable_code(), Some(ErrorCode::InvalidSettings));
    assert_eq!(rejected.data.unwrap().field.as_deref(), Some("env"));
    let rejected = f
        .call::<SessionSummary>(methods::SESSION_FORK, json!({"session_id":source.id, "clear":["env"]}))
        .await
        .unwrap_err();
    assert_eq!(rejected.stable_code(), Some(ErrorCode::Forbidden));
    assert_eq!(rejected.data.unwrap().field.as_deref(), Some("mode"));

    let child: SessionSummary = f
        .call(
            methods::SESSION_FORK,
            json!({
                "session_id": source.id, "settings": {"mode": "plan"}, "clear": ["env", "system_prompt_append"]
            }),
        )
        .await
        .unwrap();
    assert_eq!(child.settings.mode.as_deref(), Some("plan"));
    assert!(child.settings.env.is_empty() && child.settings.system_prompt_append.is_none());
    let cleared: SessionSummary =
        f.call(methods::SESSION_FORK, json!({"session_id":source.id, "clear":["mode","env"]})).await.unwrap();
    assert_ne!(cleared.settings.mode.as_deref(), Some("yolo"));
    let original = f.get(&source.id).await;
    assert_eq!(original.settings.mode.as_deref(), Some("yolo"));
    assert!(original.settings.env.contains_key("FORK_VAR"));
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

/// 每一轮结束时 `turn_done` 的 `(turn_id, seq)`。
async fn turn_ends(f: &mut Fx, sid: &str) -> Vec<(u64, u64)> {
    f.events(sid)
        .await
        .iter()
        .filter_map(|e| match e.event {
            Event::TurnDone { turn_id, .. } => Some((turn_id, e.seq)),
            _ => None,
        })
        .collect()
}

async fn send_as(f: &mut Fx, sid: &str, message_id: &str, text: &str) {
    let _: SessionSendResult = f
        .call(methods::SESSION_SEND, json!({ "session_id": sid, "message_id": message_id, "content": text }))
        .await
        .unwrap();
    f.wait_status(sid, SessionStatus::Idle).await;
}

async fn fork_check(f: &mut Fx, sid: &str, at_turn: u64) -> SessionForkCheckResult {
    f.call(methods::SESSION_FORK_CHECK, json!({ "session_id": sid, "at_turn": at_turn })).await.unwrap()
}

#[tokio::test]
async fn forking_at_an_earlier_turn_uses_the_boundary_and_history_recorded_when_that_turn_ended() {
    let mut f = Fx::new().await;
    enable_fork(&f.td).await;
    f.td.fake.fork_boundaries.store(true, Ordering::SeqCst);
    let source: SessionSummary = f
        .call(methods::SESSION_CREATE, json!({"agent": "fake", "project": "proj", "prompt": "one", "message_id": "m1"}))
        .await
        .unwrap();
    f.wait_status(&source.id, SessionStatus::Idle).await;
    send_as(&mut f, &source.id, "m2", "two").await;
    send_as(&mut f, &source.id, "m3", "three").await;
    let ends = turn_ends(&mut f, &source.id).await;
    assert_eq!(ends.iter().map(|(turn, _)| *turn).collect::<Vec<_>>(), [1, 2, 3]);
    let node: NodeInfo = f.call(methods::NODE_INFO, json!({})).await.unwrap();
    assert!(node.capabilities.session_fork_at_turn);

    let check = fork_check(&mut f, &source.id, 2).await;
    assert!(check.available && check.reason.is_none(), "{check:?}");
    let child: SessionSummary =
        f.call(methods::SESSION_FORK, json!({"session_id": source.id, "at_turn": 2})).await.unwrap();
    assert_eq!(child.forked_from, Some(SessionForkSource { session_id: source.id.clone(), seq: ends[1].1 }));
    f.send(&child.id, "continue from turn two").await.unwrap();
    f.wait_status(&child.id, SessionStatus::Idle).await;
    let spawn = f.td.fake.spawns.lock().unwrap().last().unwrap().clone();
    let fork = spawn.fork_from.expect("the child forks the native conversation");
    assert_eq!(fork.launch_args["fake_fork"], "m2", "the boundary recorded when turn 2 ended");

    let audit: NodeAuditResult = f.call(methods::NODE_AUDIT, json!({})).await.unwrap();
    let entry = audit.entries.iter().find(|e| e.action == "session.fork" && e.target.as_deref() == Some(&child.id));
    assert_eq!(entry.unwrap().detail["at_turn"], 2);

    // 没记过分叉点的轮次
    assert_eq!(fork_check(&mut f, &source.id, 9).await.reason.as_deref(), Some("no_fork_point"));
    let missing = f.call::<SessionSummary>(methods::SESSION_FORK, json!({"session_id": source.id, "at_turn": 9})).await;
    assert_eq!(reason(&missing.unwrap_err()), Some("no_fork_point"));
}

#[tokio::test]
async fn turns_that_did_not_move_the_boundary_or_were_rewound_cannot_be_forked_from() {
    let mut f = Fx::new().await;
    enable_fork(&f.td).await;
    f.td.fake.fork_boundaries.store(true, Ordering::SeqCst);
    let source: SessionSummary = f
        .call(methods::SESSION_CREATE, json!({"agent": "fake", "project": "proj", "prompt": "one", "message_id": "m1"}))
        .await
        .unwrap();
    f.wait_status(&source.id, SessionStatus::Idle).await;
    send_as(&mut f, &source.id, "m2", "two").await;
    // agent 报错的一轮没有新的边界：从它分叉拿到的对话里没有这一轮，所以不记
    let _: SessionSendResult = f
        .call(methods::SESSION_SEND, json!({ "session_id": source.id, "message_id": "m3", "content": "error please" }))
        .await
        .unwrap();
    f.wait(&source.id, "the failed turn", |s| {
        s.status != SessionStatus::Running && s.status != SessionStatus::Starting
    })
    .await;
    let ends = turn_ends(&mut f, &source.id).await;
    assert_eq!(ends.len(), 3);
    assert_eq!(fork_check(&mut f, &source.id, 3).await.reason.as_deref(), Some("no_fork_point"));
    assert!(fork_check(&mut f, &source.id, 2).await.available);

    // 回退到第二条消息之前：第二轮被折叠，第一轮还能分叉
    let _: SessionRewindResult = f
        .call(methods::SESSION_REWIND, json!({"session_id": source.id, "message_id": "m2", "scope": "conversation"}))
        .await
        .unwrap();
    assert_eq!(fork_check(&mut f, &source.id, 2).await.reason.as_deref(), Some("already_rewound"));
    let rewound = f.call::<SessionSummary>(methods::SESSION_FORK, json!({"session_id": source.id, "at_turn": 2})).await;
    assert_eq!(reason(&rewound.unwrap_err()), Some("already_rewound"));
    let child: SessionSummary =
        f.call(methods::SESSION_FORK, json!({"session_id": source.id, "at_turn": 1})).await.unwrap();
    assert_eq!(child.forked_from.unwrap().seq, ends[0].1);
}

#[tokio::test]
async fn adapters_without_a_fixed_boundary_record_no_fork_points() {
    let mut f = Fx::new().await;
    enable_fork(&f.td).await;
    let source = f.create(Some("proj"), Some("one"), None).await.unwrap();
    f.wait_status(&source.id, SessionStatus::Idle).await;
    assert_eq!(fork_check(&mut f, &source.id, 1).await.reason.as_deref(), Some("no_fork_point"));
    // 末尾分叉照旧可用
    let end: SessionForkCheckResult =
        f.call(methods::SESSION_FORK_CHECK, json!({ "session_id": source.id })).await.unwrap();
    assert!(end.available);
}

#[tokio::test]
async fn a_scratch_source_can_be_forked_at_an_earlier_turn_and_retries_must_name_the_same_turn() {
    let mut f = Fx::new().await;
    enable_fork(&f.td).await;
    f.td.fake.fork_boundaries.store(true, Ordering::SeqCst);
    let source: SessionSummary =
        f.call(methods::SESSION_CREATE, json!({"agent": "fake", "prompt": "one", "message_id": "m1"})).await.unwrap();
    f.wait_status(&source.id, SessionStatus::Idle).await;
    send_as(&mut f, &source.id, "m2", "two").await;
    let ends = turn_ends(&mut f, &source.id).await;
    // 分叉点的 seq 比源会话现在的末尾小：复制 scratch 时比的是快照时的末尾，不是分叉点
    let params = json!({"session_id": source.id, "at_turn": 1, "prompt": "from turn one", "message_id": "fork-1"});
    let child: SessionSummary = f.call(methods::SESSION_FORK, params.clone()).await.unwrap();
    assert!(child.project.is_none());
    assert_eq!(child.forked_from.as_ref().unwrap().seq, ends[0].1);
    let again: SessionSummary = f.call(methods::SESSION_FORK, params).await.unwrap();
    assert_eq!(again.id, child.id, "a retry returns the same child");
    let other_turn = f
        .call::<SessionSummary>(
            methods::SESSION_FORK,
            json!({"session_id": source.id, "at_turn": 2, "prompt": "from turn one", "message_id": "fork-1"}),
        )
        .await;
    assert_eq!(code(&other_turn.unwrap_err()), ErrorCode::Invalid);
}
