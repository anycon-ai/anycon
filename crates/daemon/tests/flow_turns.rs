//! 运行 worktree 上的「一个 turn」队列、daemon 自己的 git 操作占用、调度器信号、`flow_view` 和 `retire_agent`
//! （docs/spec/daemon.md § 29.8、§ 29.11）。普通会话（没有 worktree、或 worktree 不属于运行）不受影响。真实 `git`，不联网。

mod common;

use std::sync::Arc;
use std::time::{Duration, Instant};

use anycon_agent_api::AgentEvent;
use anycon_daemon::clients::Caller;
use anycon_daemon::flows::worktree::ensure_run_worktree;
use anycon_daemon::sessions::{FlowLink, RetireOutcome, RetireSkip, WtBusy, WtCell};
use anycon_daemon::testutil::{AdapterErrorKind, HandleLog};
use anycon_protocol::*;
use common::wt::*;
use serde_json::{json, Value};

/// 把运行标成已结束：没结束的运行里，会话不能 `restart`（§ 29.11），这些测试要重启会话。
async fn finish_run(f: &Fx, run: &str) {
    sqlx::query("UPDATE flow_runs SET status = 'done' WHERE id = ?")
        .bind(run)
        .execute(f.td.ctx.store.pool())
        .await
        .unwrap();
}

const BUILTIN: &str = "builtin:plan-build-review";

/// 这里的测试自己读调度信号（`FlowSignal::drain`）：不让调度器取走它们，也不起 pass。
async fn fx() -> Fx {
    fx_with(&[]).await
}

async fn fx_with(overrides: &[(&str, &str)]) -> Fx {
    let f = Fx::with(overrides).await;
    f.td.ctx.flows.hooks.no_passes.store(true, std::sync::atomic::Ordering::SeqCst);
    f
}

fn roles_ok() -> Value {
    json!({ "planner": { "no_push": false }, "coder": { "no_push": false }, "reviewer": { "no_push": false } })
}

async fn start_run(f: &Fx) -> (String, String) {
    let mut c = f.td.local_cli_client();
    let todo: Todo = c
        .call(
            &f.td,
            methods::TODO_ADD,
            json!({ "id": uuid::Uuid::new_v4().to_string(), "title": "item", "project": "proj" }),
        )
        .await
        .unwrap();
    let p = json!({ "todo_id": todo.id, "flow_id": BUILTIN, "roles": roles_ok() });
    let r: FlowStartResult = c.call(&f.td, methods::FLOW_START, p).await.unwrap();
    (r.run.id, todo.id)
}

fn create_params() -> SessionCreateParams {
    SessionCreateParams {
        project: Some("proj".into()),
        agent: "fake".into(),
        prompt: None,
        message_id: None,
        settings: Default::default(),
        attachments: vec![],
        workspace: None,
        origin_session: None,
    }
}

async fn flow_session(f: &Fx, run: &str, todo: &str, seq: u64, cell: &Arc<WtCell>) -> SessionSummary {
    let link = FlowLink {
        todo_id: todo.into(),
        run_id: run.into(),
        seq,
        node: "build".into(),
        title: format!("step {seq}"),
        worktree: cell.clone(),
    };
    f.td.ctx.sessions.create_for_flow(&Caller::flow(run), create_params(), link, None).await.unwrap()
}

/// 一个运行、它的 worktree 和 `n` 个共用这个 worktree 的会话。
async fn setup(f: &Fx, n: u64) -> (String, Arc<WtCell>, Vec<SessionSummary>) {
    let (run, todo) = start_run(f).await;
    let cell = ensure_run_worktree(&f.td.ctx, &run).await.unwrap();
    let mut sessions = vec![];
    for seq in 1..=n {
        sessions.push(flow_session(f, &run, &todo, seq, &cell).await);
    }
    (run, cell, sessions)
}

/// 等第 `idx` 个 agent 进程拉起来。
async fn handle(f: &Fx, idx: usize) -> Arc<HandleLog> {
    let t = Instant::now();
    while f.td.fake.handle_count() <= idx {
        assert!(t.elapsed() < T, "agent process {idx} never started");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    f.td.fake.handle(idx)
}

async fn status(f: &mut Fx, sid: &str) -> SessionStatus {
    f.get(sid).await.status
}

#[tokio::test]
async fn a_second_session_on_the_run_worktree_queues_until_the_first_turn_ends() {
    let mut f = fx().await;
    let (_run, cell, s) = setup(&f, 2).await;
    let (a, b) = (&s[0].id, &s[1].id);
    f.fsend(a, "hold a").await.unwrap();
    f.wait_status(a, SessionStatus::Running).await;
    assert_eq!(cell.turn_owner().as_deref(), Some(a.as_str()));
    // B 的消息被收下，但排队：没有 turn、没有进程
    let r = f.fsend(b, "hold b").await.unwrap();
    assert!(r.queued && r.turn_id.is_none(), "{r:?}");
    f.wait_status(b, SessionStatus::Queued).await;
    assert_eq!(cell.turn_waiters(), [b.as_str()]);
    assert_eq!(f.td.fake.handle_count(), 1, "B has no process yet");
    // A 的 turn 结束，B 自动开始
    handle(&f, 0).await.release();
    f.wait_status(a, SessionStatus::Idle).await;
    f.wait_status(b, SessionStatus::Running).await;
    assert_eq!(cell.turn_owner().as_deref(), Some(b.as_str()));
    assert!(cell.turn_waiters().is_empty());
    assert_eq!(handle(&f, 1).await.input_texts(), ["hold b"]);
    handle(&f, 1).await.release();
    f.wait_status(b, SessionStatus::Idle).await;
    assert_eq!((cell.turn_owner(), cell.turn_waiters()), (None, vec![]));
    f.td.shutdown().await;
}

#[tokio::test]
async fn three_sessions_take_turns_in_arrival_order() {
    let mut f = fx().await;
    let (_run, cell, s) = setup(&f, 3).await;
    let (a, b, c) = (&s[0].id, &s[1].id, &s[2].id);
    f.fsend(a, "hold a").await.unwrap();
    f.wait_status(a, SessionStatus::Running).await;
    f.fsend(b, "hold b").await.unwrap();
    f.wait_status(b, SessionStatus::Queued).await;
    f.fsend(c, "hold c").await.unwrap();
    f.wait_status(c, SessionStatus::Queued).await;
    assert_eq!(cell.turn_waiters(), [b.as_str(), c.as_str()]);
    handle(&f, 0).await.release();
    f.wait_status(b, SessionStatus::Running).await;
    assert_eq!(status(&mut f, c).await, SessionStatus::Queued, "C waits for B");
    handle(&f, 1).await.release();
    f.wait_status(c, SessionStatus::Running).await;
    handle(&f, 2).await.release();
    f.wait_status(c, SessionStatus::Idle).await;
    assert_eq!((cell.turn_owner(), cell.turn_waiters()), (None, vec![]));
    f.td.shutdown().await;
}

/// 之后一条新消息立刻开始（没有谁还占着所有权）。
async fn assert_new_send_starts_at_once(f: &mut Fx, cell: &WtCell, sid: &str) {
    let r = f.fsend(sid, "quick").await.unwrap();
    assert!(r.turn_id.is_some(), "the turn started at once: {r:?}");
    f.wait_status(sid, SessionStatus::Idle).await;
    assert_eq!((cell.turn_owner(), cell.turn_waiters()), (None, vec![]));
}

#[tokio::test]
async fn cancelling_a_waiting_session_removes_it_from_the_queue() {
    let mut f = fx().await;
    let (_run, cell, s) = setup(&f, 3).await;
    let (a, b, c) = (&s[0].id, &s[1].id, &s[2].id);
    f.fsend(a, "hold a").await.unwrap();
    f.wait_status(a, SessionStatus::Running).await;
    f.fsend(b, "hold b").await.unwrap();
    f.wait_status(b, SessionStatus::Queued).await;
    f.fsend(c, "hold c").await.unwrap();
    f.wait_status(c, SessionStatus::Queued).await;
    f.call::<Empty>(methods::SESSION_CANCEL, json!({ "session_id": b })).await.unwrap();
    f.wait_status(b, SessionStatus::Idle).await;
    assert_eq!(cell.turn_waiters(), [c.as_str()]);
    handle(&f, 0).await.release();
    f.wait_status(c, SessionStatus::Running).await;
    assert_eq!(status(&mut f, b).await, SessionStatus::Idle, "the cancelled one never started");
    handle(&f, 1).await.release();
    f.wait_status(c, SessionStatus::Idle).await;
    assert_eq!(f.td.fake.handle_count(), 2, "B never got a process");
    assert_new_send_starts_at_once(&mut f, &cell, b).await;
    f.td.shutdown().await;
}

#[tokio::test]
async fn deleting_a_waiting_session_removes_it_from_the_queue() {
    let mut f = fx().await;
    let (_run, cell, s) = setup(&f, 3).await;
    let (a, b, c) = (&s[0].id, &s[1].id, &s[2].id);
    f.fsend(a, "hold a").await.unwrap();
    f.wait_status(a, SessionStatus::Running).await;
    f.fsend(b, "hold b").await.unwrap();
    f.wait_status(b, SessionStatus::Queued).await;
    f.fsend(c, "hold c").await.unwrap();
    f.wait_status(c, SessionStatus::Queued).await;
    f.call::<Empty>(methods::SESSION_DELETE, json!({ "session_id": b })).await.unwrap();
    assert_eq!(cell.turn_waiters(), [c.as_str()]);
    handle(&f, 0).await.release();
    f.wait_status(c, SessionStatus::Running).await;
    handle(&f, 1).await.release();
    f.wait_status(c, SessionStatus::Idle).await;
    assert_eq!(f.td.fake.handle_count(), 2);
    assert_new_send_starts_at_once(&mut f, &cell, a).await;
    f.td.shutdown().await;
}

#[tokio::test]
async fn deleting_the_owner_hands_the_worktree_to_the_waiter() {
    let mut f = fx().await;
    let (_run, cell, s) = setup(&f, 2).await;
    let (a, b) = (&s[0].id, &s[1].id);
    f.fsend(a, "hold a").await.unwrap();
    f.wait_status(a, SessionStatus::Running).await;
    f.fsend(b, "hold b").await.unwrap();
    f.wait_status(b, SessionStatus::Queued).await;
    f.call::<Empty>(methods::SESSION_DELETE, json!({ "session_id": a })).await.unwrap();
    f.wait_status(b, SessionStatus::Running).await;
    assert_eq!(cell.turn_owner().as_deref(), Some(b.as_str()));
    handle(&f, 1).await.release();
    f.wait_status(b, SessionStatus::Idle).await;
    assert_eq!((cell.turn_owner(), cell.turn_waiters()), (None, vec![]));
    f.td.shutdown().await;
}

#[tokio::test]
async fn cancelling_the_owner_hands_over_and_a_restarted_waiter_leaves_the_queue() {
    let mut f = fx().await;
    let (run, cell, s) = setup(&f, 3).await;
    finish_run(&f, &run).await;
    let (a, b, c) = (&s[0].id, &s[1].id, &s[2].id);
    f.fsend(a, "hold a").await.unwrap();
    f.wait_status(a, SessionStatus::Running).await;
    f.fsend(b, "hold b").await.unwrap();
    f.wait_status(b, SessionStatus::Queued).await;
    f.fsend(c, "hold c").await.unwrap();
    f.wait_status(c, SessionStatus::Queued).await;
    f.call::<Empty>(methods::SESSION_RESTART, json!({ "session_id": b })).await.unwrap();
    f.wait_status(b, SessionStatus::Idle).await;
    assert_eq!(cell.turn_waiters(), [c.as_str()]);
    f.call::<Empty>(methods::SESSION_CANCEL, json!({ "session_id": a })).await.unwrap();
    f.wait_status(c, SessionStatus::Running).await;
    handle(&f, 1).await.release();
    f.wait_status(c, SessionStatus::Idle).await;
    assert_eq!((cell.turn_owner(), cell.turn_waiters()), (None, vec![]));
    f.td.shutdown().await;
}

#[tokio::test]
async fn daemon_git_work_blocks_turns_and_hands_the_worktree_over_when_done() {
    let mut f = fx().await;
    let (_run, cell, s) = setup(&f, 2).await;
    let (a, b) = (&s[0].id, &s[1].id);
    let sessions = f.td.ctx.sessions.clone();
    // 有 turn 在跑：占不到
    f.fsend(a, "hold a").await.unwrap();
    f.wait_status(a, SessionStatus::Running).await;
    assert!(!sessions.wt_begin_git(&cell, WtBusy::Committing));
    assert_eq!(cell.busy(), None);
    handle(&f, 0).await.release();
    f.wait_status(a, SessionStatus::Idle).await;
    // 空闲：占得到，且只能一个
    assert!(sessions.wt_begin_git(&cell, WtBusy::Committing));
    assert!(!sessions.wt_begin_git(&cell, WtBusy::Committing));
    // 占着期间 send 被收下、排队
    let r = f.fsend(b, "hold b").await.unwrap();
    assert!(r.queued && r.turn_id.is_none(), "{r:?}");
    f.wait_status(b, SessionStatus::Queued).await;
    assert_eq!(cell.turn_waiters(), [b.as_str()]);
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(status(&mut f, b).await, SessionStatus::Queued, "still waiting for the git work");
    sessions.wt_end_git(&cell, WtBusy::Committing);
    f.wait_status(b, SessionStatus::Running).await;
    assert_eq!(cell.turn_owner().as_deref(), Some(b.as_str()));
    // 有会话拥有 turn 时又占不到了
    assert!(!sessions.wt_begin_git(&cell, WtBusy::Committing));
    handle(&f, 1).await.release();
    f.wait_status(b, SessionStatus::Idle).await;
    assert!(sessions.wt_begin_git(&cell, WtBusy::Committing));
    sessions.wt_end_git(&cell, WtBusy::Committing);
    f.td.shutdown().await;
}

#[tokio::test]
async fn a_status_change_of_a_run_session_wakes_its_run_and_leaving_a_slot_state_signals_capacity() {
    let mut f = fx().await;
    let (run, _cell, s) = setup(&f, 1).await;
    let a = &s[0].id;
    let sig = f.td.ctx.sessions.flow_signal().clone();
    sig.drain();
    // 没有运行在等名额：容量信号什么也不做
    f.fsend(a, "hold a").await.unwrap();
    f.wait_status(a, SessionStatus::Running).await;
    assert_eq!(sig.drain(), (vec![run.clone()], false));
    sig.raise_held();
    handle(&f, 0).await.release();
    f.wait_status(a, SessionStatus::Idle).await;
    assert_eq!(sig.drain(), (vec![run.clone()], true));
    // 归档、取消归档都叫醒这次运行
    f.td.ctx.sessions.set_archived(a, true).await.unwrap();
    assert_eq!(sig.drain(), (vec![run.clone()], false));
    f.td.ctx.sessions.set_archived(a, false).await.unwrap();
    assert_eq!(sig.drain().0, vec![run.clone()]);
    // 删除
    f.call::<Empty>(methods::SESSION_DELETE, json!({ "session_id": a })).await.unwrap();
    assert_eq!(sig.drain().0, vec![run.clone()]);
    sig.lower_held();
    f.td.shutdown().await;
}

#[tokio::test]
async fn an_ordinary_session_never_wakes_a_run() {
    let mut f = fx().await;
    let sig = f.td.ctx.sessions.flow_signal().clone();
    sig.raise_held();
    sig.drain();
    let s = f.create(Some("proj"), Some("hold a"), None).await.unwrap();
    f.wait_status(&s.id, SessionStatus::Running).await;
    handle(&f, 0).await.release();
    f.wait_status(&s.id, SessionStatus::Idle).await;
    let (runs, _capacity) = sig.drain();
    assert!(runs.is_empty(), "{runs:?}");
    f.td.shutdown().await;
}

fn usage() -> Usage {
    Usage {
        input_tokens: Some(1),
        output_tokens: Some(1),
        cache_read_tokens: None,
        cache_write_tokens: None,
        cost_usd: None,
        duration_ms: 1,
        model: None,
        ..Default::default()
    }
}

/// 模拟 CLI 自己开的一轮，到 `TurnDone` 之前（`finish` 为真时一并收尾）。
async fn agent_turn(h: &HandleLog, finish: bool) {
    h.inject(AgentEvent::TurnStarted).await;
    if finish {
        h.inject(AgentEvent::Event(Event::TurnDone {
            turn_id: 0,
            reason: TurnDoneReason::Completed,
            usage: Some(usage()),
        }))
        .await;
    }
}

#[tokio::test]
async fn flow_view_a_running_turn_and_a_queued_waiter_are_each_busy_on_their_own() {
    let mut f = fx().await;
    let (_run, _cell, s) = setup(&f, 2).await;
    let (a, b) = (&s[0].id, &s[1].id);
    let sessions = f.td.ctx.sessions.clone();
    assert!(sessions.flow_view("no-such-session").await.is_none());
    let v = sessions.flow_view(a).await.unwrap();
    assert_eq!((v.busy, v.turn_running, v.background_tasks, v.archived), (false, false, 0, false));
    f.fsend(a, "hold a").await.unwrap();
    f.wait_status(a, SessionStatus::Running).await;
    let v = sessions.flow_view(a).await.unwrap();
    assert_eq!((v.status, v.busy, v.turn_running), (SessionStatus::Running, true, true));
    // B 排在 worktree 后面：没有 turn、没有后台任务、没有插话，忙只是因为它在等所有权
    f.fsend(b, "quiet").await.unwrap();
    f.wait_status(b, SessionStatus::Queued).await;
    let vb = sessions.flow_view(b).await.unwrap();
    assert_eq!((vb.status, vb.busy, vb.turn_running, vb.background_tasks), (SessionStatus::Queued, true, false, 0));
    handle(&f, 0).await.release();
    f.wait_status(b, SessionStatus::Idle).await;
    for sid in [a, b] {
        assert!(!sessions.flow_view(sid).await.unwrap().busy, "nothing left to wait for");
    }
    f.call::<Empty>(methods::SESSION_DELETE, json!({ "session_id": a })).await.unwrap();
    assert!(sessions.flow_view(a).await.is_none());
    f.td.shutdown().await;
}

#[tokio::test]
async fn flow_view_a_session_queued_for_a_global_slot_is_busy() {
    let mut f = fx_with(&[("sessions.max_concurrent", "1")]).await;
    let (_run, cell, s) = setup(&f, 1).await;
    let a = &s[0].id;
    let hog = f.create(Some("proj"), Some("hold hog"), None).await.unwrap();
    f.wait_status(&hog.id, SessionStatus::Running).await;
    f.fsend(a, "quiet").await.unwrap();
    f.wait_status(a, SessionStatus::Queued).await;
    assert!(
        !(cell.turn_waiters().contains(a) || cell.turn_owner().as_deref() == Some(a.as_str())),
        "it waits for a slot, not for the worktree"
    );
    let v = f.td.ctx.sessions.flow_view(a).await.unwrap();
    assert_eq!((v.busy, v.turn_running), (true, false));
    handle(&f, 0).await.release();
    f.wait_status(a, SessionStatus::Idle).await;
    assert!(!f.td.ctx.sessions.flow_view(a).await.unwrap().busy);
    f.td.shutdown().await;
}

#[tokio::test]
async fn flow_view_background_tasks_and_the_finish_grace_each_keep_a_session_busy() {
    let mut f = fx().await;
    let grace = Duration::from_secs(2);
    f.td.ctx.sessions.set_finish_notify_grace(grace);
    let (_run, _cell, s) = setup(&f, 1).await;
    let a = &s[0].id;
    let sessions = f.td.ctx.sessions.clone();
    f.fsend(a, "hold a").await.unwrap();
    f.wait_status(a, SessionStatus::Running).await;
    // turn 结束时还有后台任务：turn 结束了，会话仍然忙（这一条只因为后台任务）
    let h = handle(&f, 0).await;
    h.inject(AgentEvent::Background { tasks: 1 }).await;
    h.release();
    f.wait_status(a, SessionStatus::Idle).await;
    f.wait(a, "background tasks", |s| s.background_tasks == 1).await;
    let v = sessions.flow_view(a).await.unwrap();
    assert_eq!((v.busy, v.turn_running, v.background_tasks), (true, false, 1));
    // 后台任务结束：一个视图里同时看到「任务数 0」和「忙」，就是宽限在起作用（视图是一次锁里读出来的，不会错位）
    h.inject(AgentEvent::Background { tasks: 0 }).await;
    let t = Instant::now();
    let first_view_without_tasks = loop {
        let v = sessions.flow_view(a).await.unwrap();
        if v.background_tasks == 0 {
            break v;
        }
        assert!(t.elapsed() < T, "the task count never dropped");
        tokio::time::sleep(Duration::from_millis(5)).await;
    };
    assert!(first_view_without_tasks.busy, "busy inside the grace: {first_view_without_tasks:?}");
    // 宽限过后才闲下来
    let t = Instant::now();
    while sessions.flow_view(a).await.unwrap().busy {
        assert!(t.elapsed() < T, "still busy long after the grace");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    f.td.shutdown().await;
}

#[tokio::test]
async fn flow_view_a_session_that_failed_to_start_is_not_busy_even_though_its_message_was_kept() {
    let mut f = fx().await;
    let (_run, cell, s) = setup(&f, 1).await;
    let a = &s[0].id;
    *f.td.fake.fail_spawn.lock().unwrap() = Some(AdapterErrorKind::Other("boom".into()));
    f.fsend(a, "never delivered").await.unwrap();
    f.wait_status(a, SessionStatus::Error).await;
    let v = f.td.ctx.sessions.flow_view(a).await.unwrap();
    assert_eq!((v.status, v.busy, v.turn_running), (SessionStatus::Error, false, false), "{v:?}");
    assert_eq!((cell.turn_owner(), cell.turn_waiters()), (None, vec![]));
    f.td.shutdown().await;
}

/// `flow_locked` 在会话锁里给出和 `flow_view` 一样的样子，`f` 做完之前别人拿不到这把锁（人的 `send` 也一样）；
/// 会话不存在或已删除时直接 `f(None)`。
#[tokio::test]
async fn flow_locked_hands_over_the_view_and_holds_the_session_lock_until_the_write_is_done() {
    let mut f = fx().await;
    let (_run, _cell, s) = setup(&f, 1).await;
    let a = s[0].id.clone();
    let sessions = f.td.ctx.sessions.clone();
    assert_eq!(sessions.flow_locked("no-such-session", |v| async move { v }).await, None);
    let (entered_tx, entered_rx) = tokio::sync::oneshot::channel();
    let (release_tx, release_rx) = tokio::sync::oneshot::channel::<()>();
    let held = {
        let (sessions, a) = (sessions.clone(), a.clone());
        tokio::spawn(async move {
            sessions
                .flow_locked(&a, |v| async move {
                    let _ = entered_tx.send(v);
                    let _ = release_rx.await;
                    7
                })
                .await
        })
    };
    let v = entered_rx.await.unwrap().expect("the session exists");
    assert_eq!((v.busy, v.turn_running, v.archived), (false, false, false));
    assert!(
        tokio::time::timeout(Duration::from_millis(200), sessions.flow_view(&a)).await.is_err(),
        "the session lock is held while the write runs"
    );
    release_tx.send(()).unwrap();
    assert_eq!(held.await.unwrap(), 7);
    // 有 turn 在跑：锁里看到的是忙
    f.fsend(&a, "hold a").await.unwrap();
    f.wait_status(&a, SessionStatus::Running).await;
    assert!(sessions.flow_locked(&a, |v| async move { v.unwrap().busy }).await);
    handle(&f, 0).await.release();
    f.wait_status(&a, SessionStatus::Idle).await;
    f.call::<Empty>(methods::SESSION_DELETE, json!({ "session_id": a })).await.unwrap();
    assert_eq!(sessions.flow_locked(&a, |v| async move { v }).await, None);
    f.td.shutdown().await;
}

#[tokio::test]
async fn retire_agent_shuts_the_process_down_and_the_next_send_resumes() {
    let mut f = fx().await;
    let (_run, _cell, s) = setup(&f, 1).await;
    let a = &s[0].id;
    f.fsend(a, "first").await.unwrap();
    f.wait(a, "first turn done", |s| s.status == SessionStatus::Idle && s.usage.turns == 1).await;
    let h = handle(&f, 0).await;
    assert_eq!(h.shutdowns.load(std::sync::atomic::Ordering::SeqCst), 0);
    assert_eq!(f.td.ctx.sessions.retire_agent(a, false).await, RetireOutcome::Retired);
    assert_eq!(h.shutdowns.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert_eq!(status(&mut f, a).await, SessionStatus::Idle, "retiring is not a state change");
    // 进程已经摘掉了：再问回答那次关闭的结果（确认退出了），不说「没有进程」
    assert_eq!(f.td.ctx.sessions.retire_agent(a, true).await, RetireOutcome::Retired);
    f.fsend(a, "second").await.unwrap();
    f.wait(a, "second turn done", |s| s.status == SessionStatus::Idle && s.usage.turns == 2).await;
    let spawns = f.td.fake.spawns.lock().unwrap().clone();
    assert_eq!(spawns.len(), 2);
    assert!(spawns[0].resume.is_none());
    assert_eq!(spawns[1].resume.as_ref().unwrap().agent_session_id, "fake-agent-1");
    // 没有进程的会话：什么也不做
    assert_eq!(
        f.td.ctx.sessions.retire_agent("no-such-session", true).await,
        RetireOutcome::Skipped(RetireSkip::NoSession)
    );
    f.td.shutdown().await;
}

#[tokio::test]
async fn retire_agent_leaves_background_tasks_alone_unless_forced() {
    let mut f = fx().await;
    let (_run, _cell, s) = setup(&f, 1).await;
    let a = &s[0].id;
    f.fsend(a, "first").await.unwrap();
    f.wait(a, "first turn done", |s| s.status == SessionStatus::Idle).await;
    let h = handle(&f, 0).await;
    h.inject(AgentEvent::Background { tasks: 2 }).await;
    f.wait(a, "background tasks", |s| s.background_tasks == 2).await;
    assert_eq!(f.td.ctx.sessions.retire_agent(a, false).await, RetireOutcome::Skipped(RetireSkip::BackgroundTasks));
    assert_eq!(h.shutdowns.load(std::sync::atomic::Ordering::SeqCst), 0, "background tasks keep the process");
    assert_eq!(f.get(a).await.background_tasks, 2);
    assert_eq!(f.td.ctx.sessions.retire_agent(a, true).await, RetireOutcome::Retired);
    assert_eq!(h.shutdowns.load(std::sync::atomic::Ordering::SeqCst), 1, "forced");
    assert_eq!(f.get(a).await.background_tasks, 0, "the tasks died with the process");
    f.fsend(a, "again").await.unwrap();
    f.wait(a, "next turn done", |s| s.status == SessionStatus::Idle && s.usage.turns == 2).await;
    assert!(f.td.fake.spawns.lock().unwrap()[1].resume.is_some());
    f.td.shutdown().await;
}

#[tokio::test]
async fn retire_agent_keeps_a_process_that_cannot_be_resumed() {
    let mut f = fx().await;
    f.td.fake.resume_supported.store(false, std::sync::atomic::Ordering::SeqCst);
    f.td.ctx.agents.refresh_all().await;
    let (_run, _cell, s) = setup(&f, 1).await;
    let a = &s[0].id;
    f.fsend(a, "first").await.unwrap();
    f.wait(a, "first turn done", |s| s.status == SessionStatus::Idle).await;
    assert_eq!(f.td.ctx.sessions.retire_agent(a, true).await, RetireOutcome::Skipped(RetireSkip::NoResume));
    assert_eq!(handle(&f, 0).await.shutdowns.load(std::sync::atomic::Ordering::SeqCst), 0);
    f.td.shutdown().await;
}

#[tokio::test]
async fn ordinary_sessions_in_worktrees_and_in_the_project_dir_all_run_at_once() {
    let mut f = fx().await;
    // 两个普通 worktree 会话各有自己的 worktree：同时 running
    let a = f.create_wt("hold a").await;
    let b = f.create_wt("hold b").await;
    f.wait_status(&a.id, SessionStatus::Running).await;
    f.wait_status(&b.id, SessionStatus::Running).await;
    assert_ne!(a.worktree.as_ref().unwrap().id, b.worktree.as_ref().unwrap().id);
    // 没有 worktree 的会话（项目目录里、scratch）同样不被这个机制排队
    let c = f.create(Some("proj"), Some("hold c"), None).await.unwrap();
    let d = f.create(Some("proj"), Some("hold d"), None).await.unwrap();
    let e = f.create(None, Some("hold e"), None).await.unwrap();
    for s in [&c, &d, &e] {
        f.wait_status(&s.id, SessionStatus::Running).await;
    }
    for i in 0..5 {
        handle(&f, i).await.release();
    }
    for s in [&a, &b, &c, &d, &e] {
        f.wait_status(&s.id, SessionStatus::Idle).await;
    }
    f.td.shutdown().await;
}

#[tokio::test]
async fn an_ordinary_worktree_cell_never_has_a_turn_owner() {
    // 普通 worktree 的共享对象不参与 turn 队列：turn 在跑时它也没有所有者
    let mut f = fx().await;
    let a = f.create_wt("hold a").await;
    f.wait_status(&a.id, SessionStatus::Running).await;
    let cell =
        f.td.ctx
            .sessions
            .wt_cell(f.td.ctx.store.get_worktree(&a.worktree.as_ref().unwrap().id).await.unwrap().unwrap());
    assert_eq!((cell.turn_owner(), cell.turn_waiters()), (None, vec![]));
    handle(&f, 0).await.release();
    f.wait_status(&a.id, SessionStatus::Idle).await;
    f.td.shutdown().await;
}

// ---------------------------------------------------------------- 交接的竞态

#[tokio::test]
async fn a_send_that_starts_the_new_owners_turn_before_the_handoff_runs_keeps_the_worktree_held() {
    let mut f = fx().await;
    let (_run, cell, s) = setup(&f, 3).await;
    let (a, b, c) = (&s[0].id, &s[1].id, &s[2].id);
    let sessions = f.td.ctx.sessions.clone();
    f.fsend(a, "hold a").await.unwrap();
    f.wait_status(a, SessionStatus::Running).await;
    f.fsend(b, "hold b").await.unwrap();
    f.wait_status(b, SessionStatus::Queued).await;
    sessions.set_handoff_delay(Duration::from_millis(2000));
    let released = Instant::now();
    handle(&f, 0).await.release();
    // B 已经是所有者，交接任务还在等；这时 B 又收到一条消息，turn 由 `send` 自己开起来
    let t = Instant::now();
    while cell.turn_owner().as_deref() != Some(b.as_str()) {
        assert!(t.elapsed() < T);
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    f.fsend(b, "more").await.unwrap();
    f.wait_status(b, SessionStatus::Running).await;
    f.fsend(c, "hold c").await.unwrap();
    f.wait_status(c, SessionStatus::Queued).await;
    // 交接任务醒来：B 已经有 turn，什么都不该改
    tokio::time::sleep_until((released + Duration::from_millis(2600)).into()).await;
    assert_eq!(cell.turn_owner().as_deref(), Some(b.as_str()), "the stale handoff did not release B's worktree");
    assert_eq!(cell.turn_waiters(), [c.as_str()]);
    assert_eq!(status(&mut f, c).await, SessionStatus::Queued, "C must not run next to B");
    assert!(!sessions.wt_begin_git(&cell, WtBusy::Committing));
    sessions.set_handoff_delay(Duration::ZERO);
    handle(&f, 1).await.release();
    f.wait_status(c, SessionStatus::Running).await;
    handle(&f, 2).await.release();
    f.wait_status(c, SessionStatus::Idle).await;
    assert_eq!((cell.turn_owner(), cell.turn_waiters()), (None, vec![]));
    f.td.shutdown().await;
}

#[tokio::test]
async fn a_stale_handoff_does_not_pull_a_session_out_of_the_queue_it_rejoined() {
    let mut f = fx().await;
    let (_run, cell, s) = setup(&f, 3).await;
    let (a, b, c) = (&s[0].id, &s[1].id, &s[2].id);
    let sessions = f.td.ctx.sessions.clone();
    f.fsend(a, "hold a").await.unwrap();
    f.wait_status(a, SessionStatus::Running).await;
    f.fsend(b, "hold b").await.unwrap();
    f.wait_status(b, SessionStatus::Queued).await;
    f.fsend(c, "hold c").await.unwrap();
    f.wait_status(c, SessionStatus::Queued).await;
    sessions.set_handoff_delay(Duration::from_millis(3000));
    handle(&f, 0).await.release();
    let t = Instant::now();
    while cell.turn_owner().as_deref() != Some(b.as_str()) {
        assert!(t.elapsed() < T);
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    // B 在交接任务醒来之前被取消（所有权给了 C），然后又发了新消息重新排队
    f.call::<Empty>(methods::SESSION_CANCEL, json!({ "session_id": b })).await.unwrap();
    assert_eq!(cell.turn_owner().as_deref(), Some(c.as_str()));
    f.fsend(b, "hold b again").await.unwrap();
    f.wait_status(b, SessionStatus::Queued).await;
    assert_eq!(cell.turn_waiters(), [b.as_str()]);
    // C 由取消时起的那个交接任务启动；它比 B 的那个（先发起的）晚醒，所以 C 开始时旧的交接任务已经跑过了
    f.wait_status(c, SessionStatus::Running).await;
    assert_eq!(cell.turn_waiters(), [b.as_str()], "the stale handoff left B in the queue");
    assert_eq!(status(&mut f, b).await, SessionStatus::Queued);
    sessions.set_handoff_delay(Duration::ZERO);
    handle(&f, 1).await.release();
    f.wait_status(b, SessionStatus::Running).await;
    handle(&f, 2).await.release();
    f.wait_status(b, SessionStatus::Idle).await;
    assert_eq!((cell.turn_owner(), cell.turn_waiters()), (None, vec![]));
    f.td.shutdown().await;
}

// ---------------------------------------------------------------- 旧进程关完之前不交接

fn shutdowns_done(f: &Fx) -> usize {
    f.td.fake.order.lock().unwrap().iter().filter(|e| e.starts_with("shutdown_done")).count()
}

/// A 拥有 worktree，B 在等；A 的进程关得很慢，`end_a` 把 A 收掉（重启 / 删除）。进程还在关的时候 B 又收到一条消息：
/// B 既不能开 turn，也不能拿到所有权，daemon 自己的 git 操作也占不到；进程关完之后 B 才拿到所有权、开始跑。
async fn the_next_owner_waits_for_the_old_process(
    end_a: fn(Arc<anycon_daemon::sessions::Sessions>, String) -> tokio::task::JoinHandle<()>,
) {
    let mut f = fx().await;
    let (run, cell, s) = setup(&f, 2).await;
    finish_run(&f, &run).await;
    let (a, b) = (&s[0].id, &s[1].id);
    let sessions = f.td.ctx.sessions.clone();
    f.fsend(a, "hold a").await.unwrap();
    f.wait_status(a, SessionStatus::Running).await;
    f.fsend(b, "hold b").await.unwrap();
    f.wait_status(b, SessionStatus::Queued).await;
    *f.td.fake.shutdown_delay.lock().unwrap() = Duration::from_millis(2000);
    let task = end_a(sessions.clone(), a.clone());
    let t = Instant::now();
    while cell.draining() == 0 {
        assert!(t.elapsed() < T, "the drain never started");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    // 旧进程还在关
    f.fsend(b, "and more").await.unwrap();
    f.wait_status(b, SessionStatus::Queued).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(shutdowns_done(&f), 0, "A's process is still closing");
    let v = sessions.flow_view(b).await.unwrap();
    assert!(!v.turn_running, "B has no turn while A's process is closing");
    assert_eq!(status(&mut f, b).await, SessionStatus::Queued);
    assert_eq!(cell.turn_owner(), None, "nobody owns the worktree during the drain");
    assert_eq!(cell.turn_waiters(), [b.as_str()]);
    assert!(!sessions.wt_begin_git(&cell, WtBusy::Committing), "git work waits for the old process too");
    assert_eq!(f.td.fake.handle_count(), 1, "B has no process yet");
    // 关完之后：B 拿到所有权，turn 开始
    f.wait_status(b, SessionStatus::Running).await;
    assert!(shutdowns_done(&f) >= 1, "B started only after the old process was gone");
    assert_eq!(cell.turn_owner().as_deref(), Some(b.as_str()));
    assert_eq!(cell.draining(), 0);
    task.await.unwrap();
    *f.td.fake.shutdown_delay.lock().unwrap() = Duration::ZERO;
    handle(&f, 1).await.release();
    f.wait_status(b, SessionStatus::Idle).await;
    assert_eq!((cell.turn_owner(), cell.turn_waiters()), (None, vec![]));
    f.td.shutdown().await;
}

#[tokio::test]
async fn restarting_the_owner_keeps_the_next_owner_out_until_the_old_process_is_gone() {
    the_next_owner_waits_for_the_old_process(|s, sid| {
        tokio::spawn(async move {
            s.restart(&sid).await.unwrap();
        })
    })
    .await;
}

#[tokio::test]
async fn deleting_the_owner_keeps_the_next_owner_out_until_the_old_process_is_gone() {
    the_next_owner_waits_for_the_old_process(|s, sid| {
        tokio::spawn(async move {
            s.delete(&sid).await.unwrap();
        })
    })
    .await;
}

#[tokio::test]
async fn a_dropped_delete_does_not_leave_the_dead_session_owning_the_worktree() {
    let mut f = fx().await;
    let (_run, cell, s) = setup(&f, 2).await;
    let (a, b) = (&s[0].id, &s[1].id);
    f.fsend(a, "hold a").await.unwrap();
    f.wait_status(a, SessionStatus::Running).await;
    f.fsend(b, "hold b").await.unwrap();
    f.wait_status(b, SessionStatus::Queued).await;
    *f.td.fake.shutdown_delay.lock().unwrap() = Duration::from_millis(800);
    let sessions = f.td.ctx.sessions.clone();
    let sid = a.clone();
    let task = tokio::spawn(async move { sessions.delete(&sid).await });
    let t = Instant::now();
    while cell.draining() == 0 {
        assert!(t.elapsed() < T);
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    task.abort();
    let _ = task.await;
    f.wait_status(b, SessionStatus::Running).await;
    assert_eq!(cell.turn_owner().as_deref(), Some(b.as_str()));
    *f.td.fake.shutdown_delay.lock().unwrap() = Duration::ZERO;
    handle(&f, 1).await.release();
    f.wait_status(b, SessionStatus::Idle).await;
    f.td.shutdown().await;
}

#[tokio::test]
async fn retiring_an_agent_keeps_daemon_git_work_out_until_the_process_is_gone() {
    let mut f = fx().await;
    let (run, cell, s) = setup(&f, 1).await;
    let a = &s[0].id;
    let sessions = f.td.ctx.sessions.clone();
    f.fsend(a, "first").await.unwrap();
    f.wait(a, "first turn", |s| s.status == SessionStatus::Idle && s.usage.turns == 1).await;
    let h = handle(&f, 0).await;
    h.inject(AgentEvent::Background { tasks: 1 }).await;
    f.wait(a, "a background task", |s| s.background_tasks == 1).await;
    *f.td.fake.shutdown_delay.lock().unwrap() = Duration::from_millis(1500);
    let sig = sessions.flow_signal().clone();
    sig.drain();
    let (s2, sid) = (sessions.clone(), a.clone());
    let task = tokio::spawn(async move { s2.retire_agent(&sid, true).await });
    let t = Instant::now();
    while cell.draining() == 0 {
        assert!(t.elapsed() < T, "the drain never started");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert!(!sessions.wt_begin_git(&cell, WtBusy::Committing), "the old process may still be writing");
    assert!(!task.is_finished());
    assert_eq!(task.await.unwrap(), RetireOutcome::Retired);
    assert!(sessions.wt_begin_git(&cell, WtBusy::Committing), "free as soon as retire_agent returns");
    assert!(sig.drain().0.contains(&run), "the run was woken");
    sessions.wt_end_git(&cell, WtBusy::Committing);
    *f.td.fake.shutdown_delay.lock().unwrap() = Duration::ZERO;
    f.td.shutdown().await;
}

#[tokio::test]
async fn retire_agent_skips_a_session_whose_turn_is_running() {
    let mut f = fx().await;
    let (_run, _cell, s) = setup(&f, 1).await;
    let a = &s[0].id;
    f.fsend(a, "hold a").await.unwrap();
    f.wait_status(a, SessionStatus::Running).await;
    assert_eq!(
        f.td.ctx.sessions.retire_agent(a, true).await,
        RetireOutcome::Skipped(RetireSkip::TurnRunning),
        "force only overrides background tasks"
    );
    assert_eq!(handle(&f, 0).await.shutdowns.load(std::sync::atomic::Ordering::SeqCst), 0);
    handle(&f, 0).await.release();
    f.wait_status(a, SessionStatus::Idle).await;
    f.td.shutdown().await;
}

// ---------------------------------------------------------------- 名额、积压、错误路径

#[tokio::test]
async fn an_owner_waiting_for_a_global_slot_keeps_the_worktree_and_starts_when_a_slot_frees() {
    let mut f = fx_with(&[("sessions.max_concurrent", "1")]).await;
    let (_run, cell, s) = setup(&f, 3).await;
    let (b, c) = (&s[1].id, &s[2].id);
    let sessions = f.td.ctx.sessions.clone();
    // B 在 git 操作期间发消息，排在 worktree 后面；然后别的会话占满唯一的名额
    assert!(sessions.wt_begin_git(&cell, WtBusy::Committing));
    f.fsend(b, "hold b").await.unwrap();
    f.wait_status(b, SessionStatus::Queued).await;
    assert_eq!(cell.turn_waiters(), [b.as_str()]);
    let hog = f.create(Some("proj"), Some("hold hog"), None).await.unwrap();
    f.wait_status(&hog.id, SessionStatus::Running).await;
    // git 操作结束：所有权交给 B，但没有名额，B 在并发队列里等，所有权不放
    sessions.wt_end_git(&cell, WtBusy::Committing);
    let t = Instant::now();
    while cell.turn_owner().as_deref() != Some(b.as_str()) {
        assert!(t.elapsed() < T);
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    f.fsend(c, "quiet").await.unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(cell.turn_owner().as_deref(), Some(b.as_str()));
    assert_eq!(status(&mut f, b).await, SessionStatus::Queued);
    assert_eq!(status(&mut f, c).await, SessionStatus::Queued);
    assert!(!sessions.wt_begin_git(&cell, WtBusy::Committing), "B owns the worktree while it waits for a slot");
    assert!(sessions.flow_view(b).await.unwrap().busy);
    // 名额空出来：B 先跑，C 等 B
    handle(&f, 0).await.release();
    f.wait_status(b, SessionStatus::Running).await;
    assert_eq!(status(&mut f, c).await, SessionStatus::Queued);
    handle(&f, 1).await.release();
    f.wait_status(c, SessionStatus::Idle).await;
    assert_eq!((cell.turn_owner(), cell.turn_waiters()), (None, vec![]));
    f.td.shutdown().await;
}

#[tokio::test]
async fn an_owner_whose_backlog_is_cleared_while_it_waits_for_a_slot_gives_the_worktree_back() {
    let mut f = fx_with(&[("sessions.max_concurrent", "1")]).await;
    f.td.fake.resume_supported.store(false, std::sync::atomic::Ordering::SeqCst);
    f.td.ctx.agents.refresh_all().await;
    let (_run, cell, s) = setup(&f, 1).await;
    let a = &s[0].id;
    let sessions = f.td.ctx.sessions.clone();
    f.fsend(a, "first").await.unwrap();
    f.wait(a, "first turn", |s| s.status == SessionStatus::Idle && s.usage.turns == 1).await;
    // A 在 git 操作期间又发了一条：排在 worktree 后面；名额被占满后拿到所有权，在并发队列里等
    assert!(sessions.wt_begin_git(&cell, WtBusy::Committing));
    f.fsend(a, "second").await.unwrap();
    f.wait_status(a, SessionStatus::Queued).await;
    let hog = f.create(Some("proj"), Some("hold hog"), None).await.unwrap();
    f.wait_status(&hog.id, SessionStatus::Running).await;
    sessions.wt_end_git(&cell, WtBusy::Committing);
    let t = Instant::now();
    while cell.turn_owner().as_deref() != Some(a.as_str()) {
        assert!(t.elapsed() < T);
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    // 进程正常退出而 agent 不能续接：积压的消息被清掉（a 变成 ended）
    handle(&f, 0).await.inject(AgentEvent::Exited { code: Some(0), error: None }).await;
    f.wait_status(a, SessionStatus::Ended).await;
    assert_eq!(cell.turn_owner().as_deref(), Some(a.as_str()), "still queued for a slot");
    // 名额空出来，`pump` 发现没有消息可发：会话变 idle，所有权不能留着
    handle(&f, 1).await.release();
    f.wait_status(a, SessionStatus::Idle).await;
    assert_eq!((cell.turn_owner(), cell.turn_waiters()), (None, vec![]));
    assert!(sessions.wt_begin_git(&cell, WtBusy::Committing));
    sessions.wt_end_git(&cell, WtBusy::Committing);
    f.td.shutdown().await;
}

#[tokio::test]
async fn an_owner_with_a_backlog_goes_behind_the_waiters() {
    let mut f = fx().await;
    let (_run, cell, s) = setup(&f, 2).await;
    let (a, b) = (&s[0].id, &s[1].id);
    f.fsend(a, "hold a").await.unwrap();
    f.wait_status(a, SessionStatus::Running).await;
    let r = f.fsend(a, "more from a").await.unwrap();
    assert!(r.queued || r.turn_id.is_some());
    f.fsend(b, "hold b").await.unwrap();
    f.wait_status(b, SessionStatus::Queued).await;
    handle(&f, 0).await.release();
    f.wait_status(b, SessionStatus::Running).await;
    // A 的积压消息排在 B 后面
    f.wait_status(a, SessionStatus::Queued).await;
    assert_eq!(cell.turn_owner().as_deref(), Some(b.as_str()));
    assert_eq!(cell.turn_waiters(), [a.as_str()]);
    handle(&f, 1).await.release();
    f.wait(a, "A's second turn", |s| s.status == SessionStatus::Idle && s.usage.turns == 2).await;
    assert!(handle(&f, 0).await.input_texts().iter().any(|t| t.contains("more from a")));
    assert_eq!((cell.turn_owner(), cell.turn_waiters()), (None, vec![]));
    f.td.shutdown().await;
}

#[tokio::test]
async fn an_owner_that_fails_to_spawn_hands_the_worktree_over() {
    let mut f = fx().await;
    let (_run, cell, s) = setup(&f, 2).await;
    let (a, b) = (&s[0].id, &s[1].id);
    f.td.fake.set_spawn_delay(Duration::from_millis(500));
    *f.td.fake.fail_spawn.lock().unwrap() = Some(AdapterErrorKind::Other("boom".into()));
    f.fsend(a, "never delivered").await.unwrap();
    f.fsend(b, "never delivered either").await.unwrap();
    f.wait_status(b, SessionStatus::Queued).await;
    f.wait_status(a, SessionStatus::Error).await;
    // B 拿到所有权、开了 turn，同样拉不起来
    f.wait_status(b, SessionStatus::Error).await;
    let started = f.events(b).await.iter().any(|e| matches!(e.event, Event::TurnStart { .. }));
    assert!(started, "B did get its turn");
    assert_eq!((cell.turn_owner(), cell.turn_waiters()), (None, vec![]));
    f.td.shutdown().await;
}

#[tokio::test]
async fn an_owner_whose_agent_exits_mid_turn_hands_the_worktree_over() {
    let mut f = fx().await;
    let (_run, cell, s) = setup(&f, 2).await;
    let (a, b) = (&s[0].id, &s[1].id);
    f.fsend(a, "hold a").await.unwrap();
    f.wait_status(a, SessionStatus::Running).await;
    f.fsend(b, "hold b").await.unwrap();
    f.wait_status(b, SessionStatus::Queued).await;
    handle(&f, 0).await.inject(AgentEvent::Exited { code: Some(1), error: Some("crashed".into()) }).await;
    f.wait_status(a, SessionStatus::Error).await;
    f.wait_status(b, SessionStatus::Running).await;
    assert_eq!(cell.turn_owner().as_deref(), Some(b.as_str()));
    handle(&f, 1).await.release();
    f.wait_status(b, SessionStatus::Idle).await;
    f.td.shutdown().await;
}

// ---------------------------------------------------------------- agent 自己开的 turn、关闭

#[tokio::test]
async fn an_agent_started_turn_takes_a_free_worktree_and_leaves_an_owned_one_alone() {
    let mut f = fx().await;
    let (_run, cell, s) = setup(&f, 2).await;
    let (a, b) = (&s[0].id, &s[1].id);
    f.fsend(a, "first").await.unwrap();
    f.wait(a, "first turn", |s| s.status == SessionStatus::Idle && s.usage.turns == 1).await;
    let ha = handle(&f, 0).await;
    // 空着：agent 自己的 turn 记在 A 名下
    agent_turn(&ha, false).await;
    f.wait_status(a, SessionStatus::Running).await;
    assert_eq!(cell.turn_owner().as_deref(), Some(a.as_str()));
    ha.inject(AgentEvent::Event(Event::TurnDone {
        turn_id: 0,
        reason: TurnDoneReason::Completed,
        usage: Some(usage()),
    }))
    .await;
    f.wait_status(a, SessionStatus::Idle).await;
    assert_eq!((cell.turn_owner(), cell.turn_waiters()), (None, vec![]));
    // B 占着：A 自己的 turn 照跑，但不抢所有权，B 的状态不受影响
    f.fsend(b, "hold b").await.unwrap();
    f.wait_status(b, SessionStatus::Running).await;
    agent_turn(&ha, false).await;
    f.wait_status(a, SessionStatus::Running).await;
    assert_eq!(cell.turn_owner().as_deref(), Some(b.as_str()));
    assert!(cell.turn_waiters().is_empty());
    ha.inject(AgentEvent::Event(Event::TurnDone {
        turn_id: 0,
        reason: TurnDoneReason::Completed,
        usage: Some(usage()),
    }))
    .await;
    f.wait_status(a, SessionStatus::Idle).await;
    assert_eq!(cell.turn_owner().as_deref(), Some(b.as_str()), "A's turn ending does not release B's worktree");
    assert_eq!(status(&mut f, b).await, SessionStatus::Running);
    handle(&f, 1).await.release();
    f.wait_status(b, SessionStatus::Idle).await;
    assert_eq!((cell.turn_owner(), cell.turn_waiters()), (None, vec![]));
    f.td.shutdown().await;
}

#[tokio::test]
async fn shutting_the_sessions_down_leaves_no_owner_and_no_waiters() {
    let mut f = fx().await;
    let (_run, cell, s) = setup(&f, 2).await;
    let (a, b) = (&s[0].id, &s[1].id);
    f.fsend(a, "hold a").await.unwrap();
    f.wait_status(a, SessionStatus::Running).await;
    f.fsend(b, "hold b").await.unwrap();
    f.wait_status(b, SessionStatus::Queued).await;
    f.td.ctx.sessions.shutdown_all().await;
    assert_eq!((cell.turn_owner(), cell.turn_waiters()), (None, vec![]));
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(f.td.fake.handle_count(), 1, "nothing was started on the way down");
    f.td.shutdown().await;
}

// ---------------------------------------------------------------- 信号

#[tokio::test]
async fn ending_daemon_git_work_wakes_the_run_without_any_status_change() {
    let f = fx().await;
    let (run, cell, s) = setup(&f, 1).await;
    let _ = &s;
    let sessions = f.td.ctx.sessions.clone();
    let sig = sessions.flow_signal().clone();
    assert!(sessions.wt_begin_git(&cell, WtBusy::Committing));
    sig.drain();
    sessions.wt_end_git(&cell, WtBusy::Committing);
    assert_eq!(sig.drain().0, vec![run.clone()]);
    assert!(sessions.wt_begin_git(&cell, WtBusy::Committing));
    sessions.wt_end_git(&cell, WtBusy::Committing);
    f.td.shutdown().await;
}

#[tokio::test]
async fn a_handoff_that_passes_the_worktree_on_to_nobody_wakes_the_run() {
    let mut f = fx().await;
    f.td.fake.resume_supported.store(false, std::sync::atomic::Ordering::SeqCst);
    f.td.ctx.agents.refresh_all().await;
    let (run, cell, s) = setup(&f, 2).await;
    let (a, b) = (&s[0].id, &s[1].id);
    let sessions = f.td.ctx.sessions.clone();
    let sig = sessions.flow_signal().clone();
    // B 先跑完一轮（进程留着），A 占着 worktree，B 再发一条：排队
    f.fsend(b, "first").await.unwrap();
    f.wait(b, "first turn", |s| s.status == SessionStatus::Idle && s.usage.turns == 1).await;
    f.fsend(a, "hold a").await.unwrap();
    f.wait_status(a, SessionStatus::Running).await;
    f.fsend(b, "second").await.unwrap();
    f.wait_status(b, SessionStatus::Queued).await;
    // A 结束，B 拿到所有权，但交接任务要等一会儿才去锁 B
    sessions.set_handoff_delay(Duration::from_millis(1500));
    let released = Instant::now();
    handle(&f, 1).await.release();
    f.wait_status(a, SessionStatus::Idle).await;
    let t = Instant::now();
    while cell.turn_owner().as_deref() != Some(b.as_str()) {
        assert!(t.elapsed() < T);
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    // B 的进程正常退出、agent 不能续接：消息被清掉，B 变 ended；所有权还在 B 名下
    handle(&f, 0).await.inject(AgentEvent::Exited { code: Some(0), error: None }).await;
    f.wait_status(b, SessionStatus::Ended).await;
    assert_eq!(cell.turn_owner().as_deref(), Some(b.as_str()));
    assert!(!sessions.wt_begin_git(&cell, WtBusy::Committing), "B still owns the worktree");
    // 之前的叫醒（A 收尾、B 变 ended）都已经发过：只有交接任务把所有权放给没有人时的那一次叫醒还没来
    sig.drain();
    assert!(released.elapsed() < Duration::from_millis(1400), "the handoff has not run yet");
    let t = Instant::now();
    loop {
        if sig.drain().0.contains(&run) {
            break;
        }
        assert!(t.elapsed() < T, "the handoff's wake never came");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!((cell.turn_owner(), cell.turn_waiters()), (None, vec![]));
    assert!(sessions.wt_begin_git(&cell, WtBusy::Committing));
    sessions.wt_end_git(&cell, WtBusy::Committing);
    sessions.set_handoff_delay(Duration::ZERO);
    f.td.shutdown().await;
}

#[tokio::test]
async fn background_task_changes_and_the_finish_grace_fallback_wake_the_run() {
    let mut f = fx().await;
    f.td.ctx.sessions.set_finish_notify_grace(Duration::from_millis(300));
    let (run, _cell, s) = setup(&f, 1).await;
    let a = &s[0].id;
    let sig = f.td.ctx.sessions.flow_signal().clone();
    f.fsend(a, "hold a").await.unwrap();
    f.wait_status(a, SessionStatus::Running).await;
    let h = handle(&f, 0).await;
    // 后台任务数变化：叫醒
    sig.drain();
    h.inject(AgentEvent::Background { tasks: 1 }).await;
    f.wait(a, "one task", |s| s.background_tasks == 1).await;
    assert_eq!(sig.drain().0, vec![run.clone()], "on_background wakes the run");
    h.release();
    f.wait_status(a, SessionStatus::Idle).await;
    h.inject(AgentEvent::Background { tasks: 0 }).await;
    f.wait(a, "tasks drained", |s| s.background_tasks == 0).await;
    // 之后只剩 `sweep` 里的宽限兜底（推迟的完成通知补发）能叫醒它
    sig.drain();
    let t = Instant::now();
    loop {
        if sig.drain().0.contains(&run) {
            break;
        }
        assert!(t.elapsed() < T, "the finish-grace fallback never woke the run");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    f.td.shutdown().await;
}

#[tokio::test]
async fn deleting_a_running_run_session_signals_capacity() {
    let mut f = fx().await;
    let (run, _cell, s) = setup(&f, 1).await;
    let a = &s[0].id;
    let sig = f.td.ctx.sessions.flow_signal().clone();
    f.fsend(a, "hold a").await.unwrap();
    f.wait_status(a, SessionStatus::Running).await;
    sig.raise_held();
    sig.drain();
    f.call::<Empty>(methods::SESSION_DELETE, json!({ "session_id": a })).await.unwrap();
    assert_eq!(sig.drain(), (vec![run], true));
    sig.lower_held();
    f.td.shutdown().await;
}
