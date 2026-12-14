//! 运行里的会话的限制（docs/spec/daemon.md § 30.11）：没结束的运行占着它的会话、worktree 和项目；通知和清单项的结果不受
//! 运行里的每一步打扰。这一步没有调度：执行记录和运行的状态由测试直接写库。真实 `git`，不联网。

mod common;

use std::sync::Arc;
use std::time::{Duration, Instant};

use anycon_agent_api::AgentEvent;
use anycon_daemon::clients::Caller;
use anycon_daemon::flows::run_store::FlowExecKind;
use anycon_daemon::flows::worktree::ensure_run_worktree;
use anycon_daemon::notify::testing::Recorder;
use anycon_daemon::sessions::{FlowLink, WtCell};
use anycon_protocol::*;
use common::wt::*;
use serde_json::{json, Value};

const BUILTIN: &str = "builtin:plan-build-review";

fn roles_ok() -> Value {
    json!({ "planner": { "no_push": false }, "coder": { "no_push": false }, "reviewer": { "no_push": false } })
}

/// 一次运行、它的 worktree，和两个会话：`old`（seq 1，已经做完的步骤）和 `cur`（seq 2，当前执行）。
struct Rig {
    f: Fx,
    run: String,
    todo: String,
    cell: Arc<WtCell>,
    old: String,
    cur: String,
}

fn exec(seq: u64, status: FlowExecStatus, session: &str) -> FlowExec {
    FlowExec {
        lane: None,
        merge: None,
        remote_node: None,
        branch: None,
        seq,
        node: "build".into(),
        at: vec![],
        attempt: 1,
        status,
        session_id: Some(session.into()),
        input_sha: None,
        output_sha: None,
        outputs: Default::default(),
        draft: None,
        report: None,
        error: None,
        decided_by: None,
        started_ms: 5,
        finished_ms: None,
    }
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

impl Rig {
    async fn new() -> Rig {
        Rig::with(&[]).await
    }

    async fn with(overrides: &[(&str, &str)]) -> Rig {
        let f = Fx::quiet_with(overrides).await;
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
        let run = r.run.id;
        // 夹具自己写执行并建工作区；禁用后等已起的 pass 退出，再取得工作区。
        assert!(f.td.ctx.flows.hooks.no_passes.load(std::sync::atomic::Ordering::SeqCst));
        f.td.ctx.flows.wait_idle().await;
        let cell = ensure_run_worktree(&f.td.ctx, &run).await.unwrap_or_else(|error| {
            panic!(
                "guard fixture worktree: {error:?}; completed passes: {}",
                f.td.ctx.flows.hooks.passes.load(std::sync::atomic::Ordering::SeqCst)
            )
        });
        let mut ids = vec![];
        for seq in 1..=2u64 {
            let link = FlowLink {
                todo_id: todo.id.clone(),
                run_id: run.clone(),
                seq,
                node: "build".into(),
                title: format!("step {seq}"),
                worktree: cell.clone(),
            };
            let s = f.td.ctx.sessions.create_for_flow(&Caller::flow(&run), create_params(), link, None).await.unwrap();
            ids.push(s.id);
        }
        let (old, cur) = (ids[0].clone(), ids[1].clone());
        let store = &f.td.ctx.store;
        store.flow_exec_insert(&run, FlowExecKind::Agent, &exec(1, FlowExecStatus::Ok, &old)).await.unwrap();
        store.flow_exec_insert(&run, FlowExecKind::Agent, &exec(2, FlowExecStatus::Running, &cur)).await.unwrap();
        Rig { f, run, todo: todo.id, cell, old, cur }
    }

    async fn set_run(&self, status: &str) {
        let finished = matches!(status, "done" | "cancelled").then(|| anycon_daemon::util::now_ms() as i64);
        sqlx::query("UPDATE flow_runs SET status = ?, finished_ms = ? WHERE id = ?")
            .bind(status)
            .bind(finished)
            .bind(&self.run)
            .execute(self.f.td.ctx.store.pool())
            .await
            .unwrap();
    }

    async fn set_exec(&self, seq: u64, status: &str) {
        sqlx::query("UPDATE flow_execs SET status = ? WHERE run_id = ? AND seq = ?")
            .bind(status)
            .bind(&self.run)
            .bind(seq as i64)
            .execute(self.f.td.ctx.store.pool())
            .await
            .unwrap();
    }

    /// 以人的身份（本机 CLI）调用。
    async fn call<T: serde::de::DeserializeOwned>(&mut self, method: &str, params: Value) -> Result<T, RpcError> {
        self.f.call(method, params).await
    }

    async fn send(&mut self, sid: &str, text: &str) -> Result<SessionSendResult, RpcError> {
        self.f.send(sid, text).await
    }

    async fn settings(&mut self, sid: &str) -> Result<SessionSetSettingsResult, RpcError> {
        self.call(methods::SESSION_SET_SETTINGS, json!({ "session_id": sid, "settings": { "model": "fake-small" } }))
            .await
    }

    async fn restart(&mut self, sid: &str) -> Result<Empty, RpcError> {
        self.call(methods::SESSION_RESTART, json!({ "session_id": sid })).await
    }

    async fn archive(&mut self, sid: &str) -> Result<Empty, RpcError> {
        self.call(methods::SESSION_ARCHIVE, json!({ "session_id": sid, "worktree": "keep" })).await
    }

    async fn delete(&mut self, sid: &str) -> Result<Empty, RpcError> {
        self.call(methods::SESSION_DELETE, json!({ "session_id": sid, "worktree": "keep" })).await
    }

    async fn sync_base(&mut self, sid: &str) -> Result<SessionSyncBaseResult, RpcError> {
        self.call(methods::SESSION_SYNC_BASE, json!({ "session_id": sid })).await
    }

    async fn rewind(&mut self, sid: &str) -> Result<SessionRewindResult, RpcError> {
        self.call(methods::SESSION_REWIND, json!({ "session_id": sid, "message_id": "m", "scope": "conversation" }))
            .await
    }

    async fn rewind_check(&mut self, sid: &str) -> Result<SessionRewindCheckResult, RpcError> {
        self.call(methods::SESSION_REWIND_CHECK, json!({ "session_id": sid, "message_id": "m" })).await
    }
}

fn is_flow_run(e: &RpcError, want: ErrorCode) -> bool {
    code(e) == want && reason(e) == Some("flow_run")
}

#[tokio::test]
async fn an_unfinished_run_guards_its_sessions() {
    let mut r = Rig::new().await;
    let (old, cur) = (r.old.clone(), r.cur.clone());
    // 往不是当前执行的会话发 → busy
    let e = r.send(&old, "hello").await.unwrap_err();
    assert!(is_flow_run(&e, ErrorCode::Busy), "{e:?}");
    // 设置和重启：运行的任何会话（包括当前的）
    for sid in [&old, &cur] {
        let e = r.settings(sid).await.unwrap_err();
        assert!(is_flow_run(&e, ErrorCode::Busy), "set_settings {e:?}");
        let e = r.restart(sid).await.unwrap_err();
        assert!(is_flow_run(&e, ErrorCode::Busy), "restart {e:?}");
    }
    // 归档、删除当前执行的会话 → busy；`worktree` 处置参数不改变这一点
    for disposal in ["keep", "remove", "auto"] {
        let e = r
            .call::<Empty>(methods::SESSION_ARCHIVE, json!({ "session_id": cur, "worktree": disposal }))
            .await
            .unwrap_err();
        assert!(is_flow_run(&e, ErrorCode::Busy), "archive {disposal}: {e:?}");
    }
    let e = r.delete(&cur).await.unwrap_err();
    assert!(is_flow_run(&e, ErrorCode::Busy), "delete {e:?}");
    // 当前执行的会话仍在，worktree 没动
    assert!(!r.f.get(&cur).await.archived);
    assert!(r.f.repo.join(r.cell.row().rel_path).exists());
    // worktree 本身运行没结束也不能删
    let e = r
        .call::<Empty>(methods::WORKSPACE_REMOVE_WORKTREE, json!({ "id": r.cell.id(), "force": true }))
        .await
        .unwrap_err();
    assert!(is_flow_run(&e, ErrorCode::Busy), "remove_worktree {e:?}");
    // 不是当前执行的会话可以归档（worktree 归运行，处置参数不起作用）、取消归档
    r.archive(&old).await.unwrap();
    assert!(r.f.get(&old).await.archived);
    assert_eq!(r.cell.row().state, WorktreeState::Active);
    r.call::<Empty>(methods::SESSION_UNARCHIVE, json!({ "session_id": old })).await.unwrap();
    r.f.td.shutdown().await;
}

#[tokio::test]
async fn the_current_exec_session_takes_a_human_message_and_the_scheduler_bypasses_the_guard() {
    let mut r = Rig::new().await;
    let (old, cur) = (r.old.clone(), r.cur.clone());
    // 人接手当前执行的会话
    r.send(&cur, "plain").await.unwrap();
    r.f.wait(&cur, "first turn done", |s| s.status == SessionStatus::Idle && s.usage.turns == 1).await;
    // 运行自己往别的会话发（调度器的路径）不受限
    let p = SessionSendParams {
        session_id: old.clone(),
        message_id: uuid(),
        content: "from the run".into(),
        attachments: vec![],
    };
    r.f.td.ctx.sessions.send(&Caller::flow(&r.run), p).await.unwrap();
    r.f.wait(&old, "turn done", |s| s.status == SessionStatus::Idle && s.usage.turns == 1).await;
    // 没有当前执行（这一步已经结束、下一步还没开始）：人往哪个会话发都是 busy
    r.set_exec(2, "ok").await;
    let e = r.send(&cur, "again").await.unwrap_err();
    assert!(is_flow_run(&e, ErrorCode::Busy), "{e:?}");
    r.f.td.shutdown().await;
}

async fn pending(r: &mut Rig) -> Vec<PermissionRequest> {
    let l: PermissionListResult = r.call(methods::PERMISSION_LIST, json!({})).await.unwrap();
    l.requests
}

#[tokio::test]
async fn the_run_caller_bypass_is_tied_to_the_sessions_own_run() {
    let r = Rig::new().await;
    let (old, cur) = (r.old.clone(), r.cur.clone());
    let send_as = |run: String, sid: String| {
        let sessions = r.f.td.ctx.sessions.clone();
        async move {
            let p = SessionSendParams { session_id: sid, message_id: uuid(), content: "x".into(), attachments: vec![] };
            sessions.send(&Caller::flow(&run), p).await
        }
    };
    // 别的运行的身份不算
    let e = send_as("another-run".into(), old.clone()).await.unwrap_err();
    assert!(is_flow_run(&e, ErrorCode::Busy), "{e:?}");
    send_as(r.run.clone(), old.clone()).await.unwrap();
    // 删除当前执行的会话（调度器回滚刚建出来的会话）：自己的运行可以，别的运行和人不行
    let del = |run: Option<String>, sid: String| {
        let sessions = r.f.td.ctx.sessions.clone();
        async move {
            let p = SessionDeleteParams { session_id: sid, worktree: WorktreeDisposal::Auto, delete_branch: false };
            match run {
                Some(run) => sessions.delete_with(&Caller::flow(&run), p).await,
                None => sessions.delete_with(&Caller::daemon(), p).await,
            }
        }
    };
    let e = del(Some("another-run".into()), cur.clone()).await.unwrap_err();
    assert!(is_flow_run(&e, ErrorCode::Busy), "{e:?}");
    let e = del(None, cur.clone()).await.unwrap_err();
    assert!(is_flow_run(&e, ErrorCode::Busy), "{e:?}");
    del(Some(r.run.clone()), cur.clone()).await.unwrap();
    assert!(r.f.td.ctx.sessions.get_summary(&cur).await.is_err());
    assert_eq!(r.cell.row().state, WorktreeState::Active, "the worktree stays with the run");
    r.f.td.shutdown().await;
}

#[tokio::test]
async fn answering_a_permission_cannot_switch_a_run_session_to_a_dangerous_mode_until_the_run_ends() {
    let mut r = Rig::new().await;
    let cur = r.cur.clone();
    // 非危险模式的切换照常（plan）
    r.send(&cur, "modechange please").await.unwrap();
    r.f.wait_status(&cur, SessionStatus::WaitingPermission).await;
    let req = pending(&mut r).await.remove(0);
    let _: Empty = r
        .call(methods::PERMISSION_RESPOND, json!({ "request_id": req.request_id, "option_id": "allow" }))
        .await
        .unwrap();
    r.f.wait(&cur, "plan mode", |s| s.settings.mode.as_deref() == Some("plan") && s.status == SessionStatus::Idle)
        .await;
    // 切到 yolo：运行没结束时 invalid，请求仍挂着、模式没变，人可以选别的选项
    r.send(&cur, "modechange yolo").await.unwrap();
    r.f.wait_status(&cur, SessionStatus::WaitingPermission).await;
    let req = pending(&mut r).await.remove(0);
    let e = r
        .call::<Empty>(methods::PERMISSION_RESPOND, json!({ "request_id": req.request_id, "option_id": "allow" }))
        .await
        .unwrap_err();
    assert!(is_flow_run(&e, ErrorCode::Invalid), "{e:?}");
    assert_eq!(pending(&mut r).await.len(), 1, "the request stays pending");
    assert_eq!(r.f.get(&cur).await.settings.mode.as_deref(), Some("plan"));
    let _: Empty = r
        .call(methods::PERMISSION_RESPOND, json!({ "request_id": req.request_id, "option_id": "deny" }))
        .await
        .unwrap();
    r.f.wait_status(&cur, SessionStatus::Idle).await;
    // 运行结束之后和普通会话一样
    r.send(&cur, "modechange yolo").await.unwrap();
    r.f.wait_status(&cur, SessionStatus::WaitingPermission).await;
    let req = pending(&mut r).await.remove(0);
    r.set_run("done").await;
    let _: Empty = r
        .call(methods::PERMISSION_RESPOND, json!({ "request_id": req.request_id, "option_id": "allow" }))
        .await
        .unwrap();
    r.f.wait(&cur, "yolo mode", |s| s.settings.mode.as_deref() == Some("yolo")).await;
    r.f.td.shutdown().await;
}

async fn everything_is_allowed_again_once(status: &str) {
    let mut r = Rig::new().await;
    let (old, cur) = (r.old.clone(), r.cur.clone());
    r.set_run(status).await;
    r.send(&old, "plain").await.unwrap();
    r.f.wait(&old, "turn done", |s| s.status == SessionStatus::Idle && s.usage.turns == 1).await;
    r.settings(&old).await.unwrap();
    r.restart(&old).await.unwrap();
    r.archive(&cur).await.unwrap();
    assert!(r.f.get(&cur).await.archived);
    r.call::<Empty>(methods::SESSION_UNARCHIVE, json!({ "session_id": cur })).await.unwrap();
    // 会话的处置参数仍不起作用：worktree 归运行
    r.delete(&cur).await.unwrap();
    assert_eq!(r.cell.row().state, WorktreeState::Active);
    assert!(r.f.repo.join(r.cell.row().rel_path).exists());
    // 但同步 base 和回退一直不行
    let e = r.sync_base(&old).await.unwrap_err();
    assert!(is_flow_run(&e, ErrorCode::Invalid), "{e:?}");
    let e = r.rewind(&old).await.unwrap_err();
    assert!(is_flow_run(&e, ErrorCode::Invalid), "{e:?}");
    let e = r.rewind_check(&old).await.unwrap_err();
    assert!(is_flow_run(&e, ErrorCode::Invalid), "{e:?}");
    r.f.td.shutdown().await;
}

#[tokio::test]
async fn a_done_run_lets_its_sessions_behave_like_ordinary_ones() {
    everything_is_allowed_again_once("done").await;
}

#[tokio::test]
async fn a_cancelled_run_lets_its_sessions_behave_like_ordinary_ones() {
    everything_is_allowed_again_once("cancelled").await;
}

#[tokio::test]
async fn sync_base_and_rewind_are_invalid_while_the_run_is_unfinished_too() {
    let mut r = Rig::new().await;
    for sid in [r.old.clone(), r.cur.clone()] {
        let e = r.sync_base(&sid).await.unwrap_err();
        assert!(is_flow_run(&e, ErrorCode::Invalid), "{e:?}");
        let e = r.rewind(&sid).await.unwrap_err();
        assert!(is_flow_run(&e, ErrorCode::Invalid), "{e:?}");
        let e = r.rewind_check(&sid).await.unwrap_err();
        assert!(is_flow_run(&e, ErrorCode::Invalid), "{e:?}");
    }
    r.f.td.shutdown().await;
}

#[cfg(unix)]
#[tokio::test]
async fn the_pr_auto_archive_round_skips_run_sessions() {
    let r = Rig::with(&[("worktree.auto_archive_on_pr_close", "true")]).await;
    let td = &r.f.td;
    // 运行分支推上去、PR 已合并：普通会话这时会被归档
    let remote = td.dir.path().join("remote.git");
    td.git(td.dir.path(), &["init", "-q", "--bare", "-b", "main", remote.to_str().unwrap()]);
    td.git(&r.f.repo, &["remote", "add", "origin", remote.to_str().unwrap()]);
    td.git(&r.f.repo, &["push", "-q", "-u", "origin", "main"]);
    td.git(&r.f.repo.join(r.cell.row().rel_path), &["push", "-q", "-u", "origin", "HEAD"]);
    td.set_gh(
        &json!({ "number": 9, "url": "https://example.test/pr/9", "title": "t", "state": "MERGED", "isDraft": false, "baseRefName": "main", "statusCheckRollup": [] }).to_string(),
        "",
        0,
    );
    assert_eq!(td.ctx.sessions.auto_archive_round().await, 0);
    assert_eq!(td.gh_calls(), 0, "the run's sessions are not even looked up");
    assert!(!td.ctx.sessions.get_summary(&r.old).await.unwrap().archived);
    r.f.td.shutdown().await;
}

#[tokio::test]
async fn a_project_with_an_unfinished_run_cannot_be_renamed_unlinked_or_trashed() {
    let mut r = Rig::new().await;
    // 一个关联的项目也有这次运行在用（把运行指到它上面）
    let machine = anycon_daemon::sys::canonicalize(r.f.td.dir.path()).unwrap().join("machine");
    std::fs::create_dir_all(machine.join("lp")).unwrap();
    let roots = serde_json::to_string(&[machine.to_string_lossy()]).unwrap();
    anycon_daemon::config::set_value(&r.f.td.paths, "workspace.link_roots", &roots).unwrap();
    r.f.td.ctx.config.reload().unwrap();
    let _: Project = r.call(methods::WORKSPACE_LINK, json!({ "path": machine.join("lp") })).await.unwrap();
    // 改名、回收站：根目录下的项目 `proj`
    let e = r.call::<RenamedProject>(methods::WORKSPACE_RENAME, json!({ "from": "proj", "to": "proj2" })).await;
    assert!(is_flow_run(&e.unwrap_err(), ErrorCode::Busy));
    let e = r.call::<Value>(methods::WORKSPACE_TRASH, json!({ "name": "proj" })).await;
    assert!(is_flow_run(&e.unwrap_err(), ErrorCode::Busy));
    // 根目录下的项目不是关联项目：解除关联先是 invalid（§ 10），不被运行的占用盖住
    let e = r.call::<Empty>(methods::WORKSPACE_UNLINK, json!({ "name": "proj" })).await.unwrap_err();
    assert_eq!(code(&e), ErrorCode::Invalid);
    assert_ne!(reason(&e), Some("flow_run"));
    // 关联项目 `lp` 没被运行用着时可以解除；被用着时 busy
    sqlx::query("UPDATE flow_runs SET project = 'lp' WHERE id = ?")
        .bind(&r.run)
        .execute(r.f.td.ctx.store.pool())
        .await
        .unwrap();
    let e = r.call::<Empty>(methods::WORKSPACE_UNLINK, json!({ "name": "lp" })).await.unwrap_err();
    assert!(is_flow_run(&e, ErrorCode::Busy), "{e:?}");
    // 运行结束之后：关联项目解除、改名都可以
    assert_eq!(r.f.td.ctx.store.flow_active_projects().await.unwrap(), ["lp"]);
    r.set_run("cancelled").await;
    assert!(r.f.td.ctx.store.flow_active_projects().await.unwrap().is_empty());
    let _: Empty = r.call(methods::WORKSPACE_UNLINK, json!({ "name": "lp" })).await.unwrap();
    let _: RenamedProject = r.call(methods::WORKSPACE_RENAME, json!({ "from": "proj", "to": "proj2" })).await.unwrap();
    r.f.td.shutdown().await;
}

#[tokio::test]
async fn the_store_reports_the_state_of_a_run() {
    let r = Rig::new().await;
    let s = &r.f.td.ctx.store;
    assert_eq!(s.flow_session_state(&r.run).await.unwrap(), Some((FlowRunStatus::Running, vec![2])));
    r.set_exec(2, "ok").await;
    assert_eq!(s.flow_session_state(&r.run).await.unwrap(), Some((FlowRunStatus::Running, vec![])));
    r.set_run("paused").await;
    assert_eq!(s.flow_session_state(&r.run).await.unwrap(), Some((FlowRunStatus::Paused, vec![])));
    assert_eq!(s.flow_session_state("no-such-run").await.unwrap(), None);
    r.f.td.shutdown().await;
}

fn count(rec: &Recorder, sid: &str, c: NotifyCategory) -> usize {
    rec.0.lock().unwrap().iter().filter(|b| b.category == c && b.session_id.as_deref() == Some(sid)).count()
}

const NOTIFY: &[(&str, &str)] = &[("notify.turn_finished", "\"always\""), ("notify.session_idle_after", "\"1s\"")];

#[tokio::test]
async fn a_run_session_stays_quiet_until_the_run_finishes_but_follow_up_still_notifies() {
    let mut r = Rig::with(NOTIFY).await;
    let rec = Arc::new(Recorder::default());
    r.f.td.ctx.notifier.set_out(rec.clone());
    let (old, cur) = (r.old.clone(), r.cur.clone());
    // 一轮正常结束、一轮出错：都不通知
    r.send(&cur, "plain").await.unwrap();
    r.f.wait(&cur, "first turn", |s| s.status == SessionStatus::Idle && s.usage.turns == 1).await;
    r.send(&cur, "please crash").await.unwrap();
    r.f.wait(&cur, "failed turn", |s| s.status == SessionStatus::Error).await;
    r.send(&cur, "plain again").await.unwrap();
    r.f.wait(&cur, "third turn", |s| s.status == SessionStatus::Idle && s.usage.turns == 3).await;
    // idle 提醒也不发
    tokio::time::sleep(Duration::from_millis(1300)).await;
    sweep_for(&r, Duration::from_millis(500)).await;
    for c in [NotifyCategory::TurnFinished, NotifyCategory::Error, NotifyCategory::SessionIdle] {
        assert_eq!(count(&rec, &cur, c), 0, "{c:?} while the run is unfinished");
    }
    // 人标的 follow_up 照发，并消费标记
    let _: Empty = r.call(methods::SESSION_SET_MARKS, json!({ "session_id": cur, "follow_up": true })).await.unwrap();
    r.send(&cur, "plain four").await.unwrap();
    r.f.wait(&cur, "fourth turn", |s| s.usage.turns == 4 && s.status == SessionStatus::Idle && !s.follow_up).await;
    assert_eq!(count(&rec, &cur, NotifyCategory::FollowUp), 1);
    assert_eq!(count(&rec, &cur, NotifyCategory::TurnFinished), 0);
    // 这段 idle 在运行没结束时开始；运行结束之后它也永远不发 `session_idle`（不会一口气补发）
    tokio::time::sleep(Duration::from_millis(1300)).await;
    r.set_run("done").await;
    sweep_for(&r, Duration::from_millis(1500)).await;
    assert_eq!(count(&rec, &cur, NotifyCategory::SessionIdle), 0, "an idle period begun during the run never fires");
    // 运行结束之后和普通会话一样：turn_finished、error 都来
    r.send(&cur, "plain five").await.unwrap();
    r.f.wait(&cur, "fifth turn", |s| s.usage.turns == 5 && s.status == SessionStatus::Idle).await;
    assert_eq!(count(&rec, &cur, NotifyCategory::TurnFinished), 1);
    r.send(&old, "please crash").await.unwrap();
    r.f.wait(&old, "failed turn", |s| s.status == SessionStatus::Error).await;
    assert_eq!(count(&rec, &old, NotifyCategory::Error), 1);
    // 运行结束之后（人发了消息）开始的 idle 照常提醒一次
    tokio::time::sleep(Duration::from_millis(1300)).await;
    let t = Instant::now();
    while count(&rec, &cur, NotifyCategory::SessionIdle) == 0 {
        assert!(t.elapsed() < T, "the idle reminder of a new idle period never came");
        r.f.td.ctx.sessions.sweep().await;
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(count(&rec, &cur, NotifyCategory::SessionIdle), 1);
    r.f.td.shutdown().await;
}

/// 反复扫描一段时间：扫描碰到被锁住的会话会跳过它，一次扫描说明不了问题。
async fn sweep_for(r: &Rig, d: Duration) {
    let t = Instant::now();
    while t.elapsed() < d {
        r.f.td.ctx.sessions.sweep().await;
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

#[tokio::test]
async fn permission_requests_still_notify_in_a_run_session() {
    let mut r = Rig::with(NOTIFY).await;
    let rec = Arc::new(Recorder::default());
    r.f.td.ctx.notifier.set_out(rec.clone());
    let cur = r.cur.clone();
    r.send(&cur, "permission please").await.unwrap();
    r.f.wait_status(&cur, SessionStatus::WaitingPermission).await;
    assert_eq!(count(&rec, &cur, NotifyCategory::PermissionRequested), 1);
    r.f.td.shutdown().await;
}

#[tokio::test]
async fn suppressing_the_finish_notice_keeps_the_deferred_finish_that_flow_view_waits_for() {
    let mut r = Rig::with(NOTIFY).await;
    let rec = Arc::new(Recorder::default());
    r.f.td.ctx.notifier.set_out(rec.clone());
    let grace = Duration::from_secs(2);
    r.f.td.ctx.sessions.set_finish_notify_grace(grace);
    let sessions = r.f.td.ctx.sessions.clone();
    let cur = r.cur.clone();
    r.send(&cur, "hold").await.unwrap();
    r.f.wait_status(&cur, SessionStatus::Running).await;
    let t = Instant::now();
    while r.f.td.fake.handle_count() == 0 {
        assert!(t.elapsed() < T);
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let h = r.f.td.fake.handle(0);
    h.inject(AgentEvent::Background { tasks: 1 }).await;
    h.release();
    r.f.wait_status(&cur, SessionStatus::Idle).await;
    r.f.wait(&cur, "background tasks", |s| s.background_tasks == 1).await;
    // 任务结束之后，一个视图里同时是「任务数 0」和「忙」：推迟的完成还在，宽限在起作用
    h.inject(AgentEvent::Background { tasks: 0 }).await;
    let t = Instant::now();
    let view = loop {
        let v = sessions.flow_view(&cur).await.unwrap();
        if v.background_tasks == 0 {
            break v;
        }
        assert!(t.elapsed() < T, "the task count never dropped");
        tokio::time::sleep(Duration::from_millis(5)).await;
    };
    assert!(view.busy, "busy inside the finish grace: {view:?}");
    // 宽限过后闲下来；这期间一条 turn_finished 都没发
    let t = Instant::now();
    while sessions.flow_view(&cur).await.unwrap().busy {
        assert!(t.elapsed() < T, "still busy long after the grace");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    // 兜底补发由扫描做：宽限之后扫一次，推迟的完成通知在这里被压下
    tokio::time::sleep(Duration::from_millis(200)).await;
    sessions.sweep().await;
    assert_eq!(count(&rec, &cur, NotifyCategory::TurnFinished), 0);
    r.f.td.shutdown().await;
}

async fn history_results(r: &mut Rig) -> usize {
    let h: TodoHistoryResult = r.call(methods::TODO_HISTORY, json!({ "id": r.todo, "limit": 200 })).await.unwrap();
    h.events.iter().filter(|e| matches!(e.data, TodoEventData::Result { .. })).count()
}

#[tokio::test]
async fn a_run_session_records_no_result_on_the_item() {
    let mut r = Rig::new().await;
    let cur = r.cur.clone();
    // 运行的会话本来不在 `Todo.sessions` 里（结果记不进去）；这里硬挂上去，看 daemon 自己有没有去收集结果
    sqlx::query("INSERT INTO todo_sessions (todo_id, session_id, seq) VALUES (?, ?, 1)")
        .bind(&r.todo)
        .bind(&cur)
        .execute(r.f.td.ctx.store.pool())
        .await
        .unwrap();
    r.send(&cur, "plain").await.unwrap();
    r.f.wait(&cur, "turn done", |s| s.status == SessionStatus::Idle && s.usage.turns == 1).await;
    // 结果经清单的 worker 记进「经过」，没有可等的信号：有的话几毫秒内就会出现，盯一小段时间（修复去掉之后第一轮就会失败）
    let t = Instant::now();
    while t.elapsed() < Duration::from_millis(500) {
        assert_eq!(history_results(&mut r).await, 0);
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    r.f.td.shutdown().await;
}

async fn activity_of(r: &mut Rig) -> Option<TodoActivity> {
    let l: TodoListResult = r.call(methods::TODO_LIST, json!({ "include_closed": true })).await.unwrap();
    l.todos.into_iter().find(|t| t.id == r.todo).unwrap().activity
}

#[tokio::test]
async fn a_running_run_whose_current_session_waits_for_permission_is_waiting() {
    let mut r = Rig::new().await;
    let cur = r.cur.clone();
    assert_eq!(activity_of(&mut r).await, Some(TodoActivity::Working));
    // 以运行自己的身份发：人往当前执行的会话里发消息算接手，运行会暂停（§ 30.8），清单项就是 `waiting` 了，测不到这一条
    r.f.fsend(&cur, "permission please").await.unwrap();
    r.f.wait_status(&cur, SessionStatus::WaitingPermission).await;
    assert_eq!(activity_of(&mut r).await, Some(TodoActivity::Waiting));
    // 别的状态的当前会话：回到 working
    r.call::<Empty>(methods::SESSION_CANCEL, json!({ "session_id": cur })).await.unwrap();
    r.f.wait_status(&cur, SessionStatus::Idle).await;
    assert_eq!(activity_of(&mut r).await, Some(TodoActivity::Working));
    r.f.td.shutdown().await;
}
