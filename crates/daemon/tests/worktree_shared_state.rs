//! 指向同一个 worktree 行的几个会话共享这个 worktree 的状态（行和忙标记）：普通会话各有各的 worktree，
//! 这条路径在日常使用里不会出现，所以这里直接往库里插第二个会话行指向同一个 worktree，再重启让两个会话都加载。

mod common;

use std::sync::atomic::Ordering;
use std::time::Duration;

use anycon_protocol::*;
use common::wt::*;
use serde_json::json;

/// 建一个 worktree 会话 A，再往库里插一个指向同一个 worktree 的会话 B，重启 daemon 让两个会话都加载。
/// 周期复核先关掉。返回 (A, B 的会话 id)。
async fn two_sessions_on_one_worktree(f: &mut Fx) -> (SessionSummary, String) {
    let a = f.ready("shared worktree").await;
    let mut row = f.td.ctx.store.get_session(&a.id).await.unwrap().unwrap();
    let b_id = format!("{}-twin", a.id);
    row.id = b_id.clone();
    row.title = "twin".into();
    row.last_seq = 0;
    f.td.ctx.store.upsert_session(&row).await.unwrap();
    f.td.restart().await;
    f.c = f.td.client("after-restart");
    f.td.ctx.sessions.set_recheck_every(1_000_000);
    let a = f.get(&a.id).await;
    let b = f.get(&b_id).await;
    assert_eq!(a.worktree.as_ref().map(|w| &w.id), b.worktree.as_ref().map(|w| &w.id), "both rows name one worktree");
    (a, b_id)
}

/// 等到 `sync_base` 占上了忙标记（重启之后没有进程，项目只会因为这个标记而忙）。
async fn wait_until_claimed(f: &Fx) {
    let t = std::time::Instant::now();
    while !f.td.ctx.sessions.project_busy("proj").await {
        assert!(t.elapsed() < T, "the slow sync never claimed the worktree");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

async fn slow_sync(f: &mut Fx, sid: &str) -> tokio::task::JoinHandle<RpcMessage> {
    f.td.commit_file(&f.repo, "x.txt", "x", "base moved");
    f.td.ctx.worktrees.hooks.sync_delay_ms.store(800, Ordering::SeqCst);
    let (rpc_td, sid) = (f.td.rpc(), sid.to_string());
    let other = f.td.client("syncer");
    let handle = other.handle.clone();
    tokio::spawn(async move {
        let _keep = other;
        let req = RpcRequest {
            jsonrpc: "2.0".into(),
            id: RpcId::Num(79),
            method: methods::SESSION_SYNC_BASE.into(),
            params: json!({ "session_id": sid }),
        };
        rpc_td.handle_request(&handle, req).await
    })
}

async fn missing_events(f: &mut Fx, sid: &str) -> usize {
    f.git_actions(sid).await.into_iter().filter(|a| *a == GitAction::WorktreeMissing).count()
}

#[tokio::test]
async fn a_worktree_found_missing_is_missing_for_every_session_that_shares_it() {
    let mut f = Fx::new().await;
    let (a, b) = two_sessions_on_one_worktree(&mut f).await;
    let dir = f.dir_of(&a);
    assert_eq!(f.get(&a.id).await.worktree.unwrap().state, WorktreeState::Active);
    assert_eq!(f.get(&b).await.worktree.unwrap().state, WorktreeState::Active);

    f.td.git(&f.repo, &["worktree", "remove", "--force", dir.to_str().unwrap()]);
    assert!(!dir.exists());
    // 周期复核：两个会话都被查到，但共享的状态只翻转一次
    f.td.ctx.sessions.set_recheck_every(1);
    f.wait_wt_state(&a.id, WorktreeState::Missing).await;
    f.wait_wt_state(&b, WorktreeState::Missing).await;
    f.td.ctx.sessions.set_recheck_every(1_000_000);
    let events = missing_events(&mut f, &a.id).await + missing_events(&mut f, &b).await;
    assert_eq!(events, 1, "the shared worktree went missing once, not once per session");
    f.td.shutdown().await;
}

#[tokio::test]
async fn a_git_operation_on_one_session_blocks_the_sessions_sharing_its_worktree() {
    let mut f = Fx::new().await;
    let (a, b) = two_sessions_on_one_worktree(&mut f).await;
    let slow = slow_sync(&mut f, &a.id).await;
    wait_until_claimed(&f).await;
    let e = f.send(&a.id, "on the syncing session").await.unwrap_err();
    assert_eq!(code(&e), ErrorCode::Busy);
    let e = f.send(&b, "on the other session").await.unwrap_err();
    assert_eq!(code(&e), ErrorCode::Busy, "the other session sees the same busy flag");
    let resp = slow.await.unwrap();
    assert!(matches!(&resp, RpcMessage::Response(r) if r.error.is_none()), "{resp:?}");
    f.send(&b, "after syncing").await.unwrap();
    f.td.shutdown().await;
}

#[tokio::test]
async fn the_busy_flag_a_sync_holds_on_a_shared_worktree_is_seen_by_an_archive_through_the_other_session() {
    let mut f = Fx::new().await;
    let (a, b) = two_sessions_on_one_worktree(&mut f).await;
    let slow = slow_sync(&mut f, &a.id).await;
    wait_until_claimed(&f).await;
    let e = f.call::<Empty>(methods::SESSION_ARCHIVE, json!({ "session_id": b })).await.unwrap_err();
    assert_eq!(code(&e), ErrorCode::Busy, "{e:?}");
    // 没占到的归档没有清掉同步的标记：同步还在占着
    assert!(f.td.ctx.sessions.project_busy("proj").await);
    let resp = slow.await.unwrap();
    assert!(matches!(&resp, RpcMessage::Response(r) if r.error.is_none()), "{resp:?}");
    assert!(!f.td.ctx.sessions.project_busy("proj").await, "the sync released its own flag");
    f.call::<Empty>(methods::SESSION_ARCHIVE, json!({ "session_id": b })).await.unwrap();
    f.td.shutdown().await;
}

#[tokio::test]
async fn renaming_a_project_whose_worktree_is_shared_updates_and_releases_both_sessions() {
    let mut f = Fx::new().await;
    let (a, b) = two_sessions_on_one_worktree(&mut f).await;
    let _: RenamedProject =
        f.call(methods::WORKSPACE_RENAME, json!({ "from": "proj", "to": "proj-renamed" })).await.unwrap();
    for sid in [&a.id, &b] {
        assert_eq!(f.get(sid).await.project.as_deref(), Some("proj-renamed"));
    }
    assert!(!f.td.ctx.sessions.project_busy("proj-renamed").await, "the rename released its mark");
    f.send(&a.id, "after the rename").await.unwrap();
    f.wait_status(&a.id, SessionStatus::Idle).await;
    f.send(&b, "after the rename, other session").await.unwrap();
    f.wait_status(&b, SessionStatus::Idle).await;
    assert_eq!(f.get(&b).await.worktree.unwrap().state, WorktreeState::Active);
    // 共享的行也换成了新项目名：归档并删除 worktree 要在新名字下找到项目（旧名字会停在 `kept`，说项目不可用）
    f.call::<Empty>(methods::SESSION_ARCHIVE, json!({ "session_id": b, "worktree": "remove" })).await.unwrap();
    assert_eq!(f.get(&b).await.worktree.unwrap().state, WorktreeState::Removed);
    assert_eq!(f.get(&a.id).await.worktree.unwrap().state, WorktreeState::Removed, "the row is shared");
    f.td.shutdown().await;
}

#[tokio::test]
async fn a_rename_that_fails_after_marking_releases_the_marks() {
    let mut f = Fx::with(&[("sessions.idle_timeout", "\"1s\"")]).await;
    f.td.new_repo("other");
    let s = f.ready("rename fails").await;
    let t = std::time::Instant::now();
    while f.td.ctx.sessions.project_busy("proj").await {
        assert!(t.elapsed() < T, "the idle agent process never exited");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let e = f
        .call::<RenamedProject>(methods::WORKSPACE_RENAME, json!({ "from": "proj", "to": "other" }))
        .await
        .unwrap_err();
    // 是改名本身的「已存在」，不是 `begin` 的 `busy`：改名走到了标记之后，所以失败要靠 abort 放开标记
    assert_eq!(code(&e), ErrorCode::Exists, "{e:?}");
    assert!(!f.td.ctx.sessions.project_busy("proj").await, "the failed rename left the worktree marked");
    f.send(&s.id, "after the failed rename").await.unwrap();
    f.wait_status(&s.id, SessionStatus::Idle).await;
    f.td.shutdown().await;
}
