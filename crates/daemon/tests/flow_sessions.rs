//! 流程运行自己的 worktree 和挂在它上面的会话（docs/spec/daemon.md § 30.7）：名字、落库、幂等、重启、失败清理、
//! 被换掉的目录、已经结束的运行，以及 `create_for_flow` 建出来的会话共用同一个 worktree。真实 `git`，不联网。

mod common;

use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

use anycon_daemon::clients::Caller;
use anycon_daemon::flows::worktree::{ensure_run_worktree, WtProblemKind};
use anycon_daemon::sessions::{FlowLink, WtCell};
use anycon_protocol::*;
use common::wt::*;
use serde_json::{json, Value};

const BUILTIN: &str = "builtin:plan-build-review";

fn roles_ok() -> Value {
    json!({ "planner": { "no_push": false }, "coder": { "no_push": false }, "reviewer": { "no_push": false } })
}

/// 开始一次运行（`flow.start`）。`run_id` 不给就用随机的。
async fn start_run(f: &Fx, run_id: Option<&str>) -> (String, String) {
    let mut c = f.td.local_cli_client();
    let todo: Todo = c
        .call(
            &f.td,
            methods::TODO_ADD,
            json!({ "id": uuid::Uuid::new_v4().to_string(), "title": "item", "project": "proj" }),
        )
        .await
        .unwrap();
    let mut p = json!({ "todo_id": todo.id, "flow_id": BUILTIN, "roles": roles_ok() });
    if let Some(r) = run_id {
        p["run_id"] = json!(r);
    }
    let r: FlowStartResult = c.call(&f.td, methods::FLOW_START, p).await.unwrap();
    (r.run.id, todo.id)
}

async fn worktree_rows(f: &Fx) -> Vec<anycon_daemon::store::WorktreeRow> {
    f.td.ctx.store.list_worktrees().await.unwrap()
}

fn branch_exists(f: &Fx, branch: &str) -> bool {
    f.branches().iter().any(|b| b == branch)
}

fn link(todo: &str, run: &str, seq: u64, node: &str, cell: &Arc<WtCell>) -> FlowLink {
    FlowLink {
        todo_id: todo.into(),
        run_id: run.into(),
        seq,
        node: node.into(),
        title: format!("{node} step"),
        worktree: cell.clone(),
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

async fn flow_session(f: &Fx, run: &str, todo: &str, seq: u64, node: &str, cell: &Arc<WtCell>) -> SessionSummary {
    f.td.ctx
        .sessions
        .create_for_flow(&Caller::flow(run), create_params(), link(todo, run, seq, node, cell), None)
        .await
        .unwrap()
}

#[tokio::test]
async fn the_run_worktree_has_a_flow_branch_a_run_row_no_session_and_is_listed() {
    let mut f = Fx::quiet().await;
    let (run, _todo) = start_run(&f, None).await;
    let cell = ensure_run_worktree(&f.td.ctx, &run).await.unwrap();
    let row = cell.row();
    let prefix = f.td.ctx.config.get().worktree.branch_prefix.clone();
    assert_eq!(row.branch, format!("{prefix}/flow-{}", &run[..8]));
    assert_eq!(
        (row.run_id.as_deref(), row.session_id.as_deref(), row.state),
        (Some(run.as_str()), None, WorktreeState::Active)
    );
    assert!(f.repo.join(&row.rel_path).join("README.md").is_file(), "the directory was created");
    assert!(branch_exists(&f, &row.branch));
    // 落库的行和内存里的一样，运行指向它
    assert_eq!(f.td.ctx.store.get_worktree(&row.id).await.unwrap().unwrap(), row);
    let mut c = f.td.local_cli_client();
    let got: FlowRunGetResult = c.call(&f.td, methods::FLOW_RUN_GET, json!({ "id": run })).await.unwrap();
    let wt = got.run.worktree.expect("run.worktree is filled once the worktree exists");
    assert_eq!(
        (wt.id.as_str(), wt.branch.as_str(), wt.state),
        (row.id.as_str(), row.branch.as_str(), WorktreeState::Active)
    );
    // workspace.worktrees
    let list: WorkspaceWorktreesResult = f.call(methods::WORKSPACE_WORKTREES, json!({})).await.unwrap();
    let info = list.worktrees.iter().find(|w| w.id == row.id).expect("listed");
    assert_eq!((info.run_id.as_deref(), info.session_id.as_deref()), (Some(run.as_str()), None));
    // 审计：操作者是这次运行
    let audit: Vec<_> =
        f.td.ctx.audit.query(None, None, 100).await.into_iter().filter(|e| e.action == "worktree.create").collect();
    assert_eq!(audit.len(), 1);
    assert_eq!((audit[0].device_id.as_str(), audit[0].device_name.as_str()), (run.as_str(), "flow"));
    assert_eq!(audit[0].detail["actor"], json!({ "kind": "flow", "id": run }));
    f.td.shutdown().await;
}

#[tokio::test]
async fn a_second_run_whose_id_starts_the_same_gets_a_suffixed_branch() {
    let f = Fx::quiet().await;
    let a = "abcdef01-0000-4000-8000-000000000001";
    let b = "abcdef01-0000-4000-8000-000000000002";
    let (a, _) = start_run(&f, Some(a)).await;
    let (b, _) = start_run(&f, Some(b)).await;
    let first = ensure_run_worktree(&f.td.ctx, &a).await.unwrap().row();
    let second = ensure_run_worktree(&f.td.ctx, &b).await.unwrap().row();
    let prefix = f.td.ctx.config.get().worktree.branch_prefix.clone();
    assert_eq!(first.branch, format!("{prefix}/flow-abcdef01"));
    assert_eq!(second.branch, format!("{prefix}/flow-abcdef01-2"));
    assert_ne!(first.rel_path, second.rel_path);
    f.td.shutdown().await;
}

#[tokio::test]
async fn ensuring_twice_gives_the_same_object_one_row_and_one_directory() {
    let f = Fx::quiet().await;
    let (run, _) = start_run(&f, None).await;
    let a = ensure_run_worktree(&f.td.ctx, &run).await.unwrap();
    let b = ensure_run_worktree(&f.td.ctx, &run).await.unwrap();
    assert!(Arc::ptr_eq(&a, &b));
    assert_eq!(worktree_rows(&f).await.len(), 1);
    let dirs = std::fs::read_dir(f.repo.join(".anycon/worktrees")).unwrap().count();
    assert_eq!(dirs, 1);
    assert_eq!(f.registered_worktrees().len(), 2, "the repository itself and the run worktree");
    f.td.shutdown().await;
}

#[tokio::test]
async fn a_creation_cut_short_by_a_restart_is_redone_by_the_next_ensure() {
    let mut f = Fx::quiet().await;
    let (run, _) = start_run(&f, None).await;
    f.td.ctx.worktrees.hooks.delay_after_add_ms.store(5000, Ordering::SeqCst);
    let ctx = f.td.ctx.clone();
    let run2 = run.clone();
    let task = tokio::spawn(async move { ensure_run_worktree(&ctx, &run2).await.map(|_| ()) });
    // git 在登记目录的管理目录里放一个 `locked`（理由 initializing），检出完才拿掉；hook 的停顿在它拿掉之后。
    // 等到管理目录在、`locked` 不在，才模拟崩溃：此时 `git worktree add` 已经完整结束
    let admin = f.repo.join(".git/worktrees");
    let t = std::time::Instant::now();
    loop {
        let finished = std::fs::read_dir(&admin).is_ok_and(|d| {
            let dirs: Vec<_> = d.flatten().map(|e| e.path()).collect();
            !dirs.is_empty() && dirs.iter().all(|p| p.join("gitdir").exists() && !p.join("locked").exists())
        });
        if finished {
            break;
        }
        assert!(t.elapsed() < T, "git worktree add never finished");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    task.abort();
    let _ = task.await;
    let before = worktree_rows(&f).await;
    assert_eq!((before.len(), before[0].state), (1, WorktreeState::Creating), "the record never got past creating");
    f.td.restart().await;
    let cell = ensure_run_worktree(&f.td.ctx, &run).await.unwrap();
    let row = cell.row();
    assert_eq!((row.id.as_str(), row.state), (before[0].id.as_str(), WorktreeState::Active));
    assert!(f.repo.join(&row.rel_path).join("README.md").is_file());
    assert_eq!(worktree_rows(&f).await.len(), 1);
    f.td.shutdown().await;
}

#[tokio::test]
async fn a_failed_creation_is_cleaned_up_and_the_next_ensure_retries_the_same_row() {
    let f = Fx::quiet().await;
    let (run, _) = start_run(&f, None).await;
    f.td.ctx.worktrees.hooks.fail_after_add.store(true, Ordering::SeqCst);
    let problem = ensure_run_worktree(&f.td.ctx, &run).await.map(|_| ()).unwrap_err();
    assert!(!problem.detail.contains('/'), "no paths in the detail: {problem:?}");
    let rows = worktree_rows(&f).await;
    assert_eq!((rows.len(), rows[0].state), (1, WorktreeState::Failed));
    assert!(!f.repo.join(&rows[0].rel_path).exists(), "the directory was removed");
    assert!(!branch_exists(&f, &rows[0].branch), "the branch was removed");
    assert_eq!(f.registered_worktrees().len(), 1);
    // 重试：同一行建好
    f.td.ctx.worktrees.hooks.fail_after_add.store(false, Ordering::SeqCst);
    let cell = ensure_run_worktree(&f.td.ctx, &run).await.unwrap();
    assert_eq!((cell.row().id.as_str(), cell.row().state), (rows[0].id.as_str(), WorktreeState::Active));
    assert_eq!(worktree_rows(&f).await.len(), 1);
    f.td.shutdown().await;
}

#[cfg(unix)]
#[tokio::test]
async fn a_replaced_directory_is_a_problem_and_nothing_outside_is_touched() {
    let f = Fx::quiet().await;
    let (run, _) = start_run(&f, None).await;
    let cell = ensure_run_worktree(&f.td.ctx, &run).await.unwrap();
    let dir = f.repo.join(cell.row().rel_path);
    let outside = f.td.dir.path().join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("marker"), "m").unwrap();
    std::fs::rename(&dir, dir.with_file_name("moved")).unwrap();
    std::os::unix::fs::symlink(&outside, &dir).unwrap();
    let problem = ensure_run_worktree(&f.td.ctx, &run).await.map(|_| ()).unwrap_err();
    assert!(problem.detail.contains("replaced") && problem.kind == WtProblemKind::Broken, "{problem:?}");
    let names: Vec<_> = std::fs::read_dir(&outside).unwrap().map(|e| e.unwrap().file_name()).collect();
    assert_eq!(names, vec![std::ffi::OsString::from("marker")]);
    assert_eq!(cell.row().state, WorktreeState::Active, "the record is left as it was");
    f.td.shutdown().await;
}

#[tokio::test]
async fn a_directory_that_is_gone_is_rebuilt_with_its_commits_and_not_when_the_branch_is_gone_too() {
    let f = Fx::quiet().await;
    let (run, _) = start_run(&f, None).await;
    let cell = ensure_run_worktree(&f.td.ctx, &run).await.unwrap();
    let row = cell.row();
    let dir = f.repo.join(&row.rel_path);
    f.td.commit_file(&dir, "work.txt", "step one\n", "work done in the run");
    f.td.git(&f.repo, &["worktree", "remove", "--force", dir.to_str().unwrap()]);
    let again = ensure_run_worktree(&f.td.ctx, &run).await.unwrap();
    assert!(Arc::ptr_eq(&cell, &again));
    assert_eq!(std::fs::read_to_string(dir.join("work.txt")).unwrap(), "step one\n", "the commit survived");
    assert_eq!(again.row().state, WorktreeState::Active);
    // 目录和分支都没了：不从 base 重来
    f.td.git(&f.repo, &["worktree", "remove", "--force", dir.to_str().unwrap()]);
    f.td.git(&f.repo, &["branch", "-D", &row.branch]);
    let branches = f.branches();
    let problem = ensure_run_worktree(&f.td.ctx, &run).await.map(|_| ()).unwrap_err();
    assert_eq!((problem.kind, problem.detail.as_str()), (WtProblemKind::Broken, "the run's branch is gone"));
    assert!(!dir.exists());
    assert_eq!(f.branches(), branches, "no new branch");
    f.td.shutdown().await;
}

#[tokio::test]
async fn a_turn_never_rebuilds_a_missing_run_worktree() {
    let mut f = Fx::quiet().await;
    let (run, todo) = start_run(&f, None).await;
    let cell = ensure_run_worktree(&f.td.ctx, &run).await.unwrap();
    let s = flow_session(&f, &run, &todo, 1, "plan", &cell).await;
    let mut row = cell.row();
    row.state = WorktreeState::Missing;
    f.td.ctx.store.upsert_worktree(&row).await.unwrap();
    let dir = f.repo.join(&row.rel_path);
    f.td.git(&f.repo, &["worktree", "remove", "--force", dir.to_str().unwrap()]);
    drop(cell);
    f.td.restart().await;
    f.c = f.td.client("after-restart");
    f.fsend(&s.id, "go").await.unwrap();
    f.wait_status(&s.id, SessionStatus::Error).await;
    assert!(!dir.exists(), "the turn did not rebuild it");
    // 失败原因是 worktree_missing，消息告诉用户怎么继续：分叉
    let err = f.events(&s.id).await.into_iter().rev().find_map(|e| match e.event {
        Event::Error { code, message, .. } => Some((code, message)),
        _ => None,
    });
    let (code, message) = err.expect("an error event");
    assert_eq!(code, "not_found");
    assert!(message.contains("fork this session"), "{message}");
    // 运行结束之后同样：不重建
    let mut c = f.td.local_cli_client();
    let _: FlowRun = c.call(&f.td, methods::FLOW_RUN_CANCEL, json!({ "id": run })).await.unwrap();
    assert_eq!(ensure_run_worktree(&f.td.ctx, &run).await.map(|_| ()).unwrap_err().kind, WtProblemKind::Finished);
    assert!(!dir.exists());
    f.td.shutdown().await;
}

#[tokio::test]
async fn a_flow_sessions_first_turn_starts_in_the_run_worktree_and_creates_nothing() {
    let mut f = Fx::quiet().await;
    let (run, todo) = start_run(&f, None).await;
    let cell = ensure_run_worktree(&f.td.ctx, &run).await.unwrap();
    let dir = f.repo.join(cell.row().rel_path);
    let s = flow_session(&f, &run, &todo, 1, "plan", &cell).await;
    f.fsend(&s.id, "work in the run worktree").await.unwrap();
    f.wait_status(&s.id, SessionStatus::Idle).await;
    let spawns = f.td.fake.spawns.lock().unwrap().clone();
    assert_eq!(
        anycon_daemon::sys::canonicalize(&spawns.last().unwrap().cwd).unwrap(),
        anycon_daemon::sys::canonicalize(&dir).unwrap()
    );
    assert_eq!(worktree_rows(&f).await.len(), 1);
    assert_eq!(std::fs::read_dir(f.repo.join(".anycon/worktrees")).unwrap().count(), 1);
    f.td.shutdown().await;
}

#[tokio::test]
async fn the_link_of_create_for_flow_is_validated() {
    let f = Fx::quiet().await;
    f.td.new_repo("other");
    let (run, todo) = start_run(&f, None).await;
    let (run2, todo2) = start_run(&f, None).await;
    let cell = ensure_run_worktree(&f.td.ctx, &run).await.unwrap();
    let sessions = &f.td.ctx.sessions;
    let try_create = |p: SessionCreateParams, l: FlowLink| {
        let run = run.clone();
        async move { sessions.create_for_flow(&Caller::flow(&run), p, l, None).await.unwrap_err() }
    };
    // 别的项目
    let mut p = create_params();
    p.project = Some("other".into());
    let e = try_create(p, link(&todo, &run, 1, "plan", &cell)).await;
    assert_eq!(e.stable_code(), Some(ErrorCode::Invalid), "{e:?}");
    // 没有项目
    let mut p = create_params();
    p.project = None;
    let e = try_create(p, link(&todo, &run, 1, "plan", &cell)).await;
    assert_eq!(e.stable_code(), Some(ErrorCode::Invalid));
    // worktree 不是这次运行的
    let e = try_create(create_params(), link(&todo2, &run2, 1, "plan", &cell)).await;
    assert_eq!(e.stable_code(), Some(ErrorCode::Invalid));
    // 非空的 workspace
    let mut p = create_params();
    p.workspace = Some(SessionWorkspace::Local);
    let e = try_create(p, link(&todo, &run, 1, "plan", &cell)).await;
    assert_eq!(e.stable_code(), Some(ErrorCode::Invalid));
    // 运行已经结束：不再接入（它的 worktree 删掉之后，记录会随最后一个会话一起删）
    let mut c = f.td.local_cli_client();
    let _: serde_json::Value = c.call(&f.td, methods::FLOW_RUN_CANCEL, json!({ "id": run })).await.unwrap();
    let e = try_create(create_params(), link(&todo, &run, 1, "plan", &cell)).await;
    assert_eq!(e.stable_code(), Some(ErrorCode::Invalid), "{e:?}");
    assert!(e.message.contains("finished"), "{}", e.message);
    assert!(f.td.ctx.store.load_sessions().await.unwrap().is_empty(), "nothing was created");
    f.td.shutdown().await;
}

#[cfg(unix)]
#[tokio::test]
async fn a_project_replaced_by_another_directory_is_a_problem_and_the_other_repo_is_untouched() {
    let f = Fx::quiet().await;
    let (run, _) = start_run(&f, None).await;
    let first = ensure_run_worktree(&f.td.ctx, &run).await.unwrap();
    assert_eq!(first.row().state, WorktreeState::Active);
    // 项目目录换成另一个克隆
    let other = f.td.new_repo("elsewhere");
    let moved = f.td.workspace.join("proj-moved");
    std::fs::rename(&f.repo, &moved).unwrap();
    std::fs::rename(&other, &f.repo).unwrap();
    let problem = ensure_run_worktree(&f.td.ctx, &run).await.map(|_| ()).unwrap_err();
    assert_eq!(problem.kind, WtProblemKind::Broken);
    assert!(problem.detail.contains("different directory"), "{problem:?}");
    assert!(!f.repo.join(".anycon").exists(), "nothing was created in the other repository");
    assert_eq!(f.branches(), vec!["main".to_string()]);
    f.td.shutdown().await;
}

#[tokio::test]
async fn a_rename_reaches_a_run_worktree_no_session_holds() {
    let mut f = Fx::quiet().await;
    let (run, _) = start_run(&f, None).await;
    let cell = ensure_run_worktree(&f.td.ctx, &run).await.unwrap();
    // 运行没结束时项目不能改名（§ 30.11），结束之后才能
    let _: FlowRun = f.call(methods::FLOW_RUN_CANCEL, json!({ "id": run })).await.unwrap();
    let _: RenamedProject = f.call(methods::WORKSPACE_RENAME, json!({ "from": "proj", "to": "proj2" })).await.unwrap();
    let row = cell.row();
    assert_eq!(row.project, "proj2");
    assert!(row.project_loc.as_deref().is_some_and(|l| l.starts_with("folder:proj2")), "{:?}", row.project_loc);
    assert_eq!(row.state, WorktreeState::Active);
    assert_eq!(f.td.ctx.store.get_worktree(&row.id).await.unwrap().unwrap().project, "proj2");
    f.td.shutdown().await;
}

#[tokio::test]
async fn remove_worktree_waits_for_the_run_and_marks_a_referenced_row_removed() {
    let mut f = Fx::quiet_with(&[("sessions.idle_timeout", "\"1s\"")]).await;
    let (run, todo) = start_run(&f, None).await;
    let cell = ensure_run_worktree(&f.td.ctx, &run).await.unwrap();
    let row = cell.row();
    let dir = f.repo.join(&row.rel_path);
    let s = flow_session(&f, &run, &todo, 1, "plan", &cell).await;
    // 运行没结束
    let e =
        f.call::<Empty>(methods::WORKSPACE_REMOVE_WORKTREE, json!({ "id": row.id, "force": true })).await.unwrap_err();
    assert_eq!((code(&e), reason(&e)), (ErrorCode::Busy, Some("flow_run")));
    assert!(dir.exists());
    // 运行结束，但会话有 turn 在跑
    let mut c = f.td.local_cli_client();
    let _: FlowRun = c.call(&f.td, methods::FLOW_RUN_CANCEL, json!({ "id": run })).await.unwrap();
    f.fsend(&s.id, "hold on please").await.unwrap();
    f.wait_status(&s.id, SessionStatus::Running).await;
    let e =
        f.call::<Empty>(methods::WORKSPACE_REMOVE_WORKTREE, json!({ "id": row.id, "force": true })).await.unwrap_err();
    assert_eq!(code(&e), ErrorCode::Busy);
    assert!(dir.exists());
    f.td.fake.last_handle().release();
    f.wait_status(&s.id, SessionStatus::Idle).await;
    // 空闲的 agent 进程也算在工作：等它按 idle_timeout 退出
    let t = std::time::Instant::now();
    while f.td.ctx.sessions.project_busy("proj").await {
        assert!(t.elapsed() < T, "the idle agent process never exited");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    // 之后：删掉目录，行留着置 removed（会话还指着它），会话的摘要也是 removed
    f.call::<Empty>(methods::WORKSPACE_REMOVE_WORKTREE, json!({ "id": row.id, "force": true })).await.unwrap();
    assert!(!dir.exists());
    assert_eq!(cell.row().state, WorktreeState::Removed);
    let stored =
        f.td.ctx.store.get_worktree(&row.id).await.unwrap().expect("the row stays while a session points at it");
    assert_eq!(stored.state, WorktreeState::Removed);
    assert_eq!(f.get(&s.id).await.worktree.unwrap().state, WorktreeState::Removed);
    // 会话也删了之后，再没有谁指向它
    f.call::<Empty>(methods::SESSION_DELETE, json!({ "session_id": s.id })).await.unwrap();
    f.td.shutdown().await;
}

#[tokio::test]
async fn remove_worktree_deletes_the_row_of_a_finished_run_no_session_points_at() {
    let mut f = Fx::quiet().await;
    let (run, _) = start_run(&f, None).await;
    let cell = ensure_run_worktree(&f.td.ctx, &run).await.unwrap();
    let row = cell.row();
    let mut c = f.td.local_cli_client();
    let _: FlowRun = c.call(&f.td, methods::FLOW_RUN_CANCEL, json!({ "id": run })).await.unwrap();
    f.call::<Empty>(methods::WORKSPACE_REMOVE_WORKTREE, json!({ "id": row.id, "force": true })).await.unwrap();
    assert!(f.td.ctx.store.get_worktree(&row.id).await.unwrap().is_none());
    assert!(!f.repo.join(&row.rel_path).exists());
    f.td.shutdown().await;
}

#[tokio::test]
async fn a_finished_run_gets_no_worktree_and_a_rolled_back_attach_writes_nothing() {
    let f = Fx::quiet().await;
    let (run, _) = start_run(&f, None).await;
    let mut c = f.td.local_cli_client();
    let _: FlowRun = c.call(&f.td, methods::FLOW_RUN_CANCEL, json!({ "id": run })).await.unwrap();
    let problem = ensure_run_worktree(&f.td.ctx, &run).await.map(|_| ()).unwrap_err();
    assert_eq!(problem.kind, WtProblemKind::Finished, "{problem:?}");
    assert!(worktree_rows(&f).await.is_empty());
    assert!(
        !f.repo.join(".anycon/worktrees").exists()
            || std::fs::read_dir(f.repo.join(".anycon/worktrees")).unwrap().count() == 0
    );
    // 运行在「规划名字」和「落库」之间结束：规划出来的行没有写进库，名字也没有被占住
    let (run2, _) = start_run(&f, None).await;
    let head = f.td.git(&f.repo, &["rev-parse", "HEAD"]).trim().to_string();
    let plan = || async {
        f.td.ctx
            .worktrees
            .plan(anycon_daemon::worktree::PlanInput {
                owner: anycon_daemon::worktree::WtOwner::Run(&run2),
                project: "proj",
                project_loc: None,
                project_dir: &f.repo,
                base: None,
                inherited: Some(anycon_daemon::worktree::InheritedWorktreeBase {
                    base: "refs/heads/main".into(),
                    base_display: "main".into(),
                    base_sha: head.clone(),
                    start_sha: head.clone(),
                }),
                branch: None,
                prompt: None,
                slug: Some("flow-rolled".into()),
            })
            .await
            .unwrap()
    };
    let (planned, guard) = plan().await;
    let _: FlowRun = c.call(&f.td, methods::FLOW_RUN_CANCEL, json!({ "id": run2 })).await.unwrap();
    assert!(!f.td.ctx.store.flow_run_attach_worktree(&run2, &planned).await.unwrap());
    drop(guard);
    assert!(worktree_rows(&f).await.is_empty(), "the rolled-back attach left no row");
    let got = f.td.ctx.store.flow_run_get(&run2).await.unwrap().unwrap();
    assert!(got.worktree.is_none());
    let (again, _guard) = plan().await;
    assert_eq!(again.branch, planned.branch, "the name was not taken by the rolled-back attach");
    f.td.shutdown().await;
}

#[tokio::test]
async fn a_queued_session_holding_the_run_worktree_keeps_it_from_being_removed() {
    let mut f = Fx::quiet_with(&[("sessions.max_concurrent", "1")]).await;
    let (run, todo) = start_run(&f, None).await;
    let cell = ensure_run_worktree(&f.td.ctx, &run).await.unwrap();
    let row = cell.row();
    let s = flow_session(&f, &run, &todo, 1, "plan", &cell).await;
    let mut c = f.td.local_cli_client();
    let _: FlowRun = c.call(&f.td, methods::FLOW_RUN_CANCEL, json!({ "id": run })).await.unwrap();
    // 另一个会话占着唯一的名额；流程会话的消息排队，还没有 turn、没有进程
    let hog = f.create(Some("proj"), Some("hold on please"), None).await.unwrap();
    f.wait_status(&hog.id, SessionStatus::Running).await;
    f.fsend(&s.id, "wait for a slot").await.unwrap();
    let queued = f.get(&s.id).await;
    assert_eq!(queued.status, SessionStatus::Queued);
    let e =
        f.call::<Empty>(methods::WORKSPACE_REMOVE_WORKTREE, json!({ "id": row.id, "force": true })).await.unwrap_err();
    assert_eq!(code(&e), ErrorCode::Busy, "{e:?}");
    assert!(f.repo.join(&row.rel_path).exists());
    assert_eq!(cell.row().state, WorktreeState::Active);
    // 占的标记还回去了：再试仍是因为会话在排队，而不是 worktree 被占着
    let again =
        f.call::<Empty>(methods::WORKSPACE_REMOVE_WORKTREE, json!({ "id": row.id, "force": true })).await.unwrap_err();
    assert!(again.message.contains("turn or an agent process"), "{again:?}");
    f.td.shutdown().await;
}

#[tokio::test]
async fn deleting_the_last_session_of_a_removed_run_worktree_deletes_its_row() {
    let mut f = Fx::quiet().await;
    let (run, todo) = start_run(&f, None).await;
    let cell = ensure_run_worktree(&f.td.ctx, &run).await.unwrap();
    let row = cell.row();
    let a = flow_session(&f, &run, &todo, 1, "plan", &cell).await;
    let b = flow_session(&f, &run, &todo, 2, "build", &cell).await;
    let mut c = f.td.local_cli_client();
    let _: FlowRun = c.call(&f.td, methods::FLOW_RUN_CANCEL, json!({ "id": run })).await.unwrap();
    f.call::<Empty>(methods::WORKSPACE_REMOVE_WORKTREE, json!({ "id": row.id, "force": true })).await.unwrap();
    let stored = f.td.ctx.store.get_worktree(&row.id).await.unwrap().expect("sessions still point at it");
    assert_eq!(stored.state, WorktreeState::Removed);
    f.call::<Empty>(methods::SESSION_DELETE, json!({ "session_id": a.id })).await.unwrap();
    assert!(f.td.ctx.store.get_worktree(&row.id).await.unwrap().is_some(), "another session still points at it");
    f.call::<Empty>(methods::SESSION_DELETE, json!({ "session_id": b.id })).await.unwrap();
    assert!(f.td.ctx.store.get_worktree(&row.id).await.unwrap().is_none(), "the last reference is gone, so is the row");
    f.td.shutdown().await;
}

#[tokio::test]
async fn a_run_that_finished_after_its_worktree_was_made_is_not_rebuilt() {
    let f = Fx::quiet().await;
    let (run, _) = start_run(&f, None).await;
    let cell = ensure_run_worktree(&f.td.ctx, &run).await.unwrap();
    let dir = f.repo.join(cell.row().rel_path);
    let mut c = f.td.local_cli_client();
    let _: FlowRun = c.call(&f.td, methods::FLOW_RUN_CANCEL, json!({ "id": run })).await.unwrap();
    f.td.git(&f.repo, &["worktree", "remove", "--force", dir.to_str().unwrap()]);
    let problem = ensure_run_worktree(&f.td.ctx, &run).await.map(|_| ()).unwrap_err();
    assert_eq!(problem.kind, WtProblemKind::Finished);
    assert!(!dir.exists(), "nothing was rebuilt");
    f.td.shutdown().await;
}

#[tokio::test]
async fn two_concurrent_ensures_make_one_row_and_one_directory() {
    let f = Fx::quiet().await;
    let (run, _) = start_run(&f, None).await;
    // 和执行器一样：`Busy` 只是别的调用占着，稍后再试；别的错误才算失败
    async fn ensure_retrying(f: &Fx, run: &str) -> Arc<WtCell> {
        for _ in 0..200 {
            match ensure_run_worktree(&f.td.ctx, run).await {
                Ok(cell) => return cell,
                Err(p) if p.kind == WtProblemKind::Busy => tokio::time::sleep(Duration::from_millis(50)).await,
                Err(p) => panic!("{p:?}"),
            }
        }
        panic!("still busy");
    }
    let (a, b) = tokio::join!(ensure_retrying(&f, &run), ensure_retrying(&f, &run));
    assert!(Arc::ptr_eq(&a, &b));
    assert_eq!(worktree_rows(&f).await.len(), 1);
    assert_eq!(std::fs::read_dir(f.repo.join(".anycon/worktrees")).unwrap().count(), 1);
    assert_eq!(a.row().state, WorktreeState::Active);
    f.td.shutdown().await;
}

#[tokio::test]
async fn flow_sessions_share_the_run_worktree_and_carry_the_run_after_a_restart() {
    let mut f = Fx::quiet().await;
    let (run, todo) = start_run(&f, None).await;
    let cell = ensure_run_worktree(&f.td.ctx, &run).await.unwrap();
    let a = flow_session(&f, &run, &todo, 1, "plan", &cell).await;
    let b = flow_session(&f, &run, &todo, 2, "build", &cell).await;
    let wid = cell.row().id;
    for (s, seq, node) in [(&a, 1, "plan"), (&b, 2, "build")] {
        assert_eq!(s.worktree.as_ref().map(|w| w.id.as_str()), Some(wid.as_str()));
        assert_eq!(s.flow_run, Some(SessionFlowRun { run_id: run.clone(), seq, node: node.into() }));
        assert_eq!(s.todo_id.as_deref(), Some(todo.as_str()));
        assert_eq!(s.title, format!("{node} step"));
    }
    assert_eq!(worktree_rows(&f).await.len(), 1, "no second worktree was planned");
    // 会话行带着运行（不可变列）
    let row = f.td.ctx.store.get_session(&a.id).await.unwrap().unwrap();
    assert_eq!(row.flow_run, a.flow_run);
    assert!(row.title_locked);
    // 重启：两个会话加载之后指向同一个共享对象——目录没了，一次复核两个都是 missing，事件只发一次
    f.td.restart().await;
    f.c = f.td.client("after-restart");
    f.td.ctx.sessions.set_recheck_every(1_000_000);
    for sid in [&a.id, &b.id] {
        let s = f.get(sid).await;
        assert_eq!(s.flow_run.map(|r| r.run_id), Some(run.clone()));
        assert_eq!(s.worktree.map(|w| w.id), Some(wid.clone()));
    }
    f.td.git(&f.repo, &["worktree", "remove", "--force", f.repo.join(&row_path(&f, &wid).await).to_str().unwrap()]);
    f.td.ctx.sessions.set_recheck_every(1);
    f.wait_wt_state(&a.id, WorktreeState::Missing).await;
    f.wait_wt_state(&b.id, WorktreeState::Missing).await;
    let mut events = 0;
    for sid in [&a.id, &b.id] {
        events += f.git_actions(sid).await.into_iter().filter(|x| *x == GitAction::WorktreeMissing).count();
    }
    assert_eq!(events, 1, "one shared object, one transition");
    f.td.shutdown().await;
}

async fn row_path(f: &Fx, wid: &str) -> String {
    f.td.ctx.store.get_worktree(wid).await.unwrap().unwrap().rel_path
}

#[tokio::test]
async fn attaching_a_session_only_checks_the_row_exists_and_never_reverts_the_state() {
    let f = Fx::quiet().await;
    let (run, todo) = start_run(&f, None).await;
    let cell = ensure_run_worktree(&f.td.ctx, &run).await.unwrap();
    // 库里的行比内存旧（状态还没写进去）：挂上会话不会把库里的行拷进共享对象
    let mut stale = f.td.ctx.store.get_worktree(&cell.row().id).await.unwrap().unwrap();
    stale.project_loc = Some("linked:/somewhere/else".into());
    stale.state = WorktreeState::Missing;
    stale.base_display = "db-says-so".into();
    f.td.ctx.store.upsert_worktree(&stale).await.unwrap();
    let s = flow_session(&f, &run, &todo, 1, "plan", &cell).await;
    let now = cell.row();
    assert_ne!(now.project_loc.as_deref(), Some("linked:/somewhere/else"), "nothing was copied from the database");
    assert_eq!(now.state, WorktreeState::Active, "the state was not reverted");
    assert_ne!(now.base_display, "db-says-so");
    assert_eq!(s.worktree.unwrap().state, WorktreeState::Active);
    // 库里的行没了：不挂
    f.td.ctx.store.delete_worktree(&now.id).await.unwrap();
    let e =
        f.td.ctx
            .sessions
            .create_for_flow(&Caller::flow(&run), create_params(), link(&todo, &run, 2, "build", &cell), None)
            .await
            .unwrap_err();
    assert_eq!(e.stable_code(), Some(ErrorCode::NotFound));
    f.td.shutdown().await;
}

#[tokio::test]
async fn archiving_or_deleting_a_run_session_never_touches_the_run_worktree() {
    let mut f = Fx::quiet().await;
    let (run, todo) = start_run(&f, None).await;
    let cell = ensure_run_worktree(&f.td.ctx, &run).await.unwrap();
    let row = cell.row();
    let dir = f.repo.join(&row.rel_path);
    let a = flow_session(&f, &run, &todo, 1, "plan", &cell).await;
    let b = flow_session(&f, &run, &todo, 2, "build", &cell).await;
    f.call::<Empty>(methods::SESSION_ARCHIVE, json!({ "session_id": a.id, "worktree": "remove" })).await.unwrap();
    assert!(dir.join("README.md").is_file(), "archive with worktree=remove left the run worktree alone");
    assert_eq!(cell.row().state, WorktreeState::Active);
    f.call::<Empty>(methods::SESSION_UNARCHIVE, json!({ "session_id": a.id })).await.unwrap();
    f.call::<Empty>(
        methods::SESSION_DELETE,
        json!({ "session_id": b.id, "worktree": "remove", "delete_branch": true }),
    )
    .await
    .unwrap();
    f.call::<Empty>(
        methods::SESSION_DELETE,
        json!({ "session_id": a.id, "worktree": "remove", "delete_branch": true }),
    )
    .await
    .unwrap();
    assert!(dir.join("README.md").is_file(), "deleting the sessions left the run worktree alone");
    assert!(branch_exists(&f, &row.branch));
    let kept = f.td.ctx.store.get_worktree(&row.id).await.unwrap().expect("the row is still there");
    assert_eq!((kept.state, kept.run_id.as_deref()), (WorktreeState::Active, Some(run.as_str())));
    f.td.shutdown().await;
}

#[tokio::test]
async fn a_turn_on_a_run_worktree_that_was_never_built_fails_instead_of_building_it() {
    let mut f = Fx::quiet().await;
    let (run, todo) = start_run(&f, None).await;
    let cell = ensure_run_worktree(&f.td.ctx, &run).await.unwrap();
    let s = flow_session(&f, &run, &todo, 1, "plan", &cell).await;
    // 库里改回 `failed`、目录删掉，重启后再发消息：turn 以 worktree_failed 结束，不会替运行建。
    // 目录等 daemon 停了再删：还在跑的话，每 2 秒的周期检查可能看到目录没了，把记录写成 `missing`
    let mut row = cell.row();
    row.state = WorktreeState::Failed;
    f.td.ctx.store.upsert_worktree(&row).await.unwrap();
    drop(cell);
    f.td.stop().await;
    f.td.git(&f.repo, &["worktree", "remove", "--force", f.repo.join(&row.rel_path).to_str().unwrap()]);
    f.td.start_again().await;
    f.c = f.td.client("after-restart");
    let cell = f.td.ctx.sessions.wt_cell(row.clone());
    f.fsend(&s.id, "go").await.unwrap();
    f.wait_status(&s.id, SessionStatus::Error).await;
    assert_eq!(cell.row().state, WorktreeState::Failed);
    assert!(!f.repo.join(&row.rel_path).exists(), "nothing was created");
    f.td.shutdown().await;
}

#[tokio::test]
async fn an_ordinary_worktree_session_has_no_flow_run_and_its_worktree_no_run_id() {
    let mut f = Fx::quiet().await;
    let s = f.ready("ordinary").await;
    assert!(s.flow_run.is_none());
    let list: WorkspaceWorktreesResult = f.call(methods::WORKSPACE_WORKTREES, json!({})).await.unwrap();
    assert_eq!(list.worktrees.len(), 1);
    assert_eq!(
        (list.worktrees[0].run_id.as_deref(), list.worktrees[0].session_id.as_deref()),
        (None, Some(s.id.as_str()))
    );
    let row = f.td.ctx.store.get_worktree(&s.worktree.unwrap().id).await.unwrap().unwrap();
    assert!(row.run_id.is_none());
    f.td.shutdown().await;
}
