//! 并行车道、确定性合并、暂停和重启：真调度器、真 git、可控的假 agent。

mod common;

use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::Arc;

use anycon_daemon::flows::run_store::{ExecRow, FlowExecKind};
use anycon_daemon::testutil::{eventually, FakeReply, FakeRequest};
use anycon_protocol::*;
use common::wt::{Fx, T};
use serde_json::{json, Value};

fn agent(id: &str) -> Value {
    json!({"kind":"agent","id":id,"role":"w","prompt":format!("STEP:{id} hold")})
}

fn branches(left: Vec<Value>, right: Vec<Value>) -> Vec<Value> {
    vec![json!({"kind":"parallel","id":"p","branches":[{"body":left},{"body":right}]})]
}

async fn start(f: &Fx, body: Vec<Value>, slots: u32) -> String {
    start_with_roles(f, body, slots, &["w"]).await
}

async fn start_with_roles(f: &Fx, body: Vec<Value>, slots: u32, roles: &[&str]) -> String {
    // 一次 pass 达到轮数上限后的让出不需要等待生产环境的 5 秒退避。
    f.td.ctx.flows.hooks.retry_ms.store(10, Ordering::SeqCst);
    let mut c = f.td.local_cli_client();
    let _: FlowConfigGetResult = c.call(&f.td, methods::FLOW_CONFIG_SET, json!({"max_sessions":slots})).await.unwrap();
    let id = uuid::Uuid::new_v4().to_string();
    let _: Flow = c
        .call(
            &f.td,
            methods::FLOW_PUT,
            json!({"flow":{"id":id,"name":"Parallel","format":1,"roles":roles.iter().map(|r|(r.to_string(),json!({}))).collect::<serde_json::Map<_,_>>(),"body":body}}),
        )
        .await
        .unwrap();
    let todo: Todo = c
        .call(
            &f.td,
            methods::TODO_ADD,
            json!({"id":uuid::Uuid::new_v4().to_string(),"title":"Parallel","body":"Parallel body","project":"proj"}),
        )
        .await
        .unwrap();
    let result: FlowStartResult = c
        .call(
            &f.td,
            methods::FLOW_START,
            json!({"flow_id":id,"todo_id":todo.id,"roles":roles.iter().map(|r|(r.to_string(),json!({"no_push":false}))).collect::<serde_json::Map<_,_>>(),"limits":{"max_dispatches":20}}),
        )
        .await
        .unwrap();
    result.run.id
}

async fn execs(f: &Fx, run: &str) -> Vec<ExecRow> {
    f.td.ctx.store.flow_execs_all(run).await.unwrap()
}

async fn wait(f: &Fx, run: &str, pred: impl Fn(&FlowRun, &[ExecRow]) -> bool) -> FlowRun {
    assert!(
        eventually(T, || async {
            let r = f.td.ctx.store.flow_run_get(run).await.unwrap().unwrap();
            pred(&r, &execs(f, run).await)
        })
        .await,
        "run: {:?}; execs: {:?}",
        f.td.ctx.store.flow_run_get(run).await.unwrap(),
        execs(f, run).await
    );
    f.td.ctx.store.flow_run_get(run).await.unwrap().unwrap()
}

async fn running(f: &Fx, run: &str, lane: u32) -> FlowExec {
    wait(f, run, |_, es| {
        es.iter().any(|e| {
            e.exec.lane == Some(lane) && e.exec.status == FlowExecStatus::Running && e.exec.session_id.is_some()
        })
    })
    .await;
    let e = execs(f, run)
        .await
        .into_iter()
        .find(|e| e.exec.lane == Some(lane) && e.exec.status == FlowExecStatus::Running)
        .unwrap()
        .exec;
    f.wait_turn_delivered(e.session_id.as_ref().unwrap()).await;
    e
}

fn handle(f: &Fx, sid: &str) -> Arc<anycon_daemon::testutil::HandleLog> {
    let i = f.td.fake.spawns.lock().unwrap().iter().rposition(|s| s.session_id == sid).unwrap();
    f.td.fake.handle(i)
}

async fn finish(f: &Fx, run: &str, no: u32, file: Option<(&str, &str)>) {
    let e = running(f, run, no).await;
    if let Some((name, text)) = file {
        let lanes = f.td.ctx.store.flow_lanes(run).await.unwrap();
        let wt = lanes.iter().find(|l| l.lane.no == no).unwrap().worktree_id.as_ref().unwrap();
        let row = f.td.ctx.store.get_worktree(wt).await.unwrap().unwrap();
        std::fs::write(f.repo.join(row.rel_path).join(name), text).unwrap();
    }
    handle(f, e.session_id.as_ref().unwrap()).release();
}

/// 运行自己开的轮（车道、解决冲突的会话都算）不记清单项的 `result`。结果经清单的 worker 记，盯一小段时间。
async fn assert_no_results(f: &Fx, run: &str) {
    let todo = f.td.ctx.store.flow_run_get(run).await.unwrap().unwrap().todo_id;
    for _ in 0..6 {
        let page = f.td.ctx.store.todo_history_page(&todo, None, 200).await.unwrap();
        assert!(!page.events.iter().any(|e| matches!(e.data, TodoEventData::Result { .. })), "{:?}", page.events);
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
}

async fn run_dir(f: &Fx, run: &str) -> PathBuf {
    let base = f.td.ctx.store.flow_run_base(run).await.unwrap().unwrap();
    let row = f.td.ctx.store.get_worktree(&base.worktree_id.unwrap()).await.unwrap().unwrap();
    f.repo.join(row.rel_path)
}

#[tokio::test]
async fn two_worktrees_run_together_and_merge_in_definition_order_then_are_removed() {
    let f = Fx::new().await;
    let run = start(&f, branches(vec![agent("a")], vec![agent("b")]), 3).await;
    let a = running(&f, &run, 1).await;
    let b = running(&f, &run, 2).await;
    assert_ne!(a.session_id, b.session_id);
    assert_eq!(f.td.ctx.store.flow_active_sessions().await.unwrap(), 2);
    let lanes = f.td.ctx.store.flow_lanes(&run).await.unwrap();
    assert_eq!(lanes[0].lane.fork_sha, lanes[1].lane.fork_sha);
    assert_ne!(lanes[0].worktree_id, lanes[1].worktree_id);
    for l in &lanes {
        let row = f.td.ctx.store.get_worktree(l.worktree_id.as_ref().unwrap()).await.unwrap().unwrap();
        assert_eq!(row.flow_lane, Some(l.lane.no));
        assert_eq!(row.run_id.as_deref(), Some(run.as_str()));
        let msg =
            f.td.ctx
                .store
                .user_message_first(
                    if l.lane.no == 1 { a.session_id.as_ref().unwrap() } else { b.session_id.as_ref().unwrap() },
                    &anycon_daemon::flows::engine::exec_message_id(&run, if l.lane.no == 1 { a.seq } else { b.seq }),
                )
                .await
                .unwrap()
                .unwrap();
        assert!(msg.0.contains("This step runs at the same time"));
    }
    finish(&f, &run, 2, Some(("b.txt", "b\n"))).await;
    wait(&f, &run, |_, es| es.iter().any(|e| e.exec.lane == Some(2) && e.exec.status == FlowExecStatus::Ok)).await;
    assert!(execs(&f, &run).await.iter().all(|e| e.kind != FlowExecKind::Merge));
    finish(&f, &run, 1, Some(("a.txt", "a\n"))).await;
    let done = wait(&f, &run, |r, _| r.status == FlowRunStatus::Done).await;
    assert!(done.lanes.is_empty());
    let merges: Vec<_> = execs(&f, &run).await.into_iter().filter(|e| e.kind == FlowExecKind::Merge).collect();
    assert_eq!(merges.iter().map(|e| e.exec.merge.as_ref().unwrap().index).collect::<Vec<_>>(), vec![1, 2]);
    assert!(merges.iter().all(|e| e.exec.merge.as_ref().unwrap().how == Some(FlowMergeHow::Clean)));
    let dir = run_dir(&f, &run).await;
    assert_eq!(f.td.git(&dir, &["rev-list", "--count", "--merges", "HEAD"]), "2");
    assert!(dir.join("a.txt").exists() && dir.join("b.txt").exists());
    for l in lanes {
        let row = f.td.ctx.store.get_worktree(l.worktree_id.as_ref().unwrap()).await.unwrap().unwrap();
        assert_eq!(row.state, WorktreeState::Removed);
        assert!(!f.repo.join(&row.rel_path).exists());
        assert!(f.td.git(&f.repo, &["branch", "--list", &row.branch]).is_empty());
    }
    assert_no_results(&f, &run).await;
    let audit = f.td.ctx.audit.query(None, None, 1000).await;
    assert_eq!(audit.iter().filter(|a| a.action == "flow.merge" && a.detail["how"] == "clean").count(), 2);
    f.td.shutdown().await;
}

#[tokio::test]
async fn discard_branches_do_not_create_merge_executions() {
    let f = Fx::new().await;
    let mut a = agent("a");
    a["changes"] = json!("discard");
    let mut b = agent("b");
    b["changes"] = json!("discard");
    let run = start(&f, branches(vec![a], vec![b]), 3).await;
    running(&f, &run, 2).await;
    let _: FlowRun = f.td.local_cli_client().call(&f.td, methods::FLOW_RUN_PAUSE, json!({"id":run})).await.unwrap();
    finish(&f, &run, 1, Some(("ignored.txt", "a"))).await;
    finish(&f, &run, 2, None).await;
    wait(&f, &run, |r, _| {
        r.status == FlowRunStatus::Paused && r.lanes.iter().all(|l| l.status == FlowLaneStatus::Done)
    })
    .await;
    assert!(execs(&f, &run).await.iter().all(|e| e.kind != FlowExecKind::Merge));
    let _: FlowRun = f.td.local_cli_client().call(&f.td, methods::FLOW_RUN_RESUME, json!({"id":run})).await.unwrap();
    wait(&f, &run, |r, _| r.status == FlowRunStatus::Done).await;
    assert!(execs(&f, &run).await.iter().all(|e| e.kind != FlowExecKind::Merge));
    for lane in f.td.ctx.store.flow_lanes(&run).await.unwrap() {
        let row = f.td.ctx.store.get_worktree(lane.worktree_id.as_ref().unwrap()).await.unwrap().unwrap();
        assert_eq!(row.state, WorktreeState::Removed);
        assert!(!f.repo.join(row.rel_path).exists());
    }
    f.td.shutdown().await;
}

#[tokio::test]
async fn parallel_map_keeps_two_unmerged_items_and_forks_next_from_merged_head() {
    let f = Fx::new().await;
    f.td.fake.set_responder(Some(Arc::new(|req:&FakeRequest| {
        if req.content.contains("ITEMS") {Some(FakeReply::text("```anycon-output\n{\"items\":[{\"name\":\"one\"},{\"name\":\"two\"},{\"name\":\"three\"},{\"name\":\"four\"}]}\n```"))} else {None}
    })));
    let body = vec![
        json!({"kind":"agent","id":"items","role":"w","prompt":"ITEMS","outputs":{"items":{"type":"list","max_items":4,"fields":["name"]}}}),
        json!({"kind":"map","id":"m","max":4,"parallel":2,"over":{"step":"items","field":"items"},"body":[agent("work")]}),
    ];
    let run = start(&f, body, 3).await;
    running(&f, &run, 2).await;
    assert_eq!(f.td.ctx.store.flow_lanes(&run).await.unwrap().len(), 2);
    finish(&f, &run, 1, Some(("one.txt", "one"))).await;
    running(&f, &run, 3).await;
    let lanes = f.td.ctx.store.flow_lanes(&run).await.unwrap();
    let third = running(&f, &run, 3).await;
    let message =
        f.td.ctx
            .store
            .user_message_first(
                third.session_id.as_ref().unwrap(),
                &anycon_daemon::flows::engine::exec_message_id(&run, third.seq),
            )
            .await
            .unwrap()
            .unwrap()
            .0;
    assert!(message.contains(&format!("The current item started at commit {}", lanes[2].lane.fork_sha)));
    let first_merge =
        execs(&f, &run).await.into_iter().find(|e| e.exec.merge.as_ref().is_some_and(|m| m.index == 1)).unwrap();
    assert_eq!(Some(lanes[2].lane.fork_sha.as_str()), first_merge.exec.output_sha.as_deref());
    assert_eq!(lanes.iter().filter(|l| !l.finished).count(), 2);
    finish(&f, &run, 2, None).await;
    running(&f, &run, 4).await;
    finish(&f, &run, 3, None).await;
    finish(&f, &run, 4, None).await;
    wait(&f, &run, |r, _| r.status == FlowRunStatus::Done).await;
    f.td.shutdown().await;
}

#[tokio::test]
async fn capacity_one_holds_the_second_lane_and_then_runs_it() {
    let f = Fx::new().await;
    let run = start(&f, branches(vec![agent("a")], vec![agent("b")]), 1).await;
    running(&f, &run, 1).await;
    assert!(eventually(T, || async { f.td.ctx.flows.hold_of(&run) == Some(FlowHold::Capacity) }).await);
    let got: FlowRunGetResult =
        f.td.local_cli_client().call(&f.td, methods::FLOW_RUN_GET, json!({"id":run})).await.unwrap();
    assert_eq!(got.run.hold, Some(FlowHold::Capacity));
    assert_eq!(got.run.lanes[1].hold, Some(FlowHold::Capacity));
    assert_eq!(execs(&f, &run).await.len(), 1);
    finish(&f, &run, 1, None).await;
    finish(&f, &run, 2, None).await;
    wait(&f, &run, |r, _| r.status == FlowRunStatus::Done).await;
    f.td.shutdown().await;
}

#[tokio::test]
async fn takeover_of_either_current_session_only_suspends_that_lane_closeout() {
    let f = Fx::new().await;
    let run = start(&f, branches(vec![agent("a")], vec![agent("b"), agent("c")]), 3).await;
    let a = running(&f, &run, 1).await;
    running(&f, &run, 2).await;
    let _: SessionSendResult =
        f.td.local_cli_client()
            .call(
                &f.td,
                methods::SESSION_SEND,
                json!({"session_id":a.session_id,"message_id":"takeover","content":"hold human"}),
            )
            .await
            .unwrap();
    let paused = wait(&f, &run, |r, _| r.status == FlowRunStatus::Paused).await;
    assert_eq!(paused.pause.as_ref().unwrap().reason, FlowPauseReason::TakenOver);
    assert_eq!(paused.pause.as_ref().unwrap().seq, Some(a.seq));
    finish(&f, &run, 2, Some(("b.txt", "b"))).await;
    wait(&f, &run, |r, es| {
        r.status == FlowRunStatus::Paused
            && es.iter().any(|e| e.exec.lane == Some(2) && e.exec.status == FlowExecStatus::Ok)
    })
    .await;
    assert!(execs(&f, &run).await.iter().all(|e| e.exec.node != "c"));
    let _: FlowRun = f.td.local_cli_client().call(&f.td, methods::FLOW_RUN_CANCEL, json!({"id":run})).await.unwrap();
    f.td.shutdown().await;
}

#[tokio::test]
async fn retry_exhaustion_pauses_all_lanes_but_other_execution_settles_then_resumes() {
    let f = Fx::new().await;
    let run = start(&f, branches(vec![agent("a")], vec![agent("b"), agent("c")]), 3).await;
    let a = running(&f, &run, 1).await;
    running(&f, &run, 2).await;
    handle(&f, a.session_id.as_ref().unwrap())
        .inject(anycon_agent_api::AgentEvent::Event(Event::TurnDone {
            turn_id: 0,
            reason: TurnDoneReason::Error,
            usage: None,
        }))
        .await;
    wait(&f, &run, |r, _| r.pause.as_ref().is_some_and(|p| p.reason == FlowPauseReason::Error)).await;
    finish(&f, &run, 2, None).await;
    wait(&f, &run, |_, es| es.iter().any(|e| e.exec.node == "b" && e.exec.status == FlowExecStatus::Ok)).await;
    assert!(execs(&f, &run).await.iter().all(|e| e.exec.node != "c"));
    let _: FlowRun = f.td.local_cli_client().call(&f.td, methods::FLOW_RUN_RESUME, json!({"id":run})).await.unwrap();
    wait(&f, &run, |_, es| es.iter().any(|e| e.exec.node == "a" && e.exec.attempt == 2 && e.exec.session_id.is_some()))
        .await;
    finish(&f, &run, 1, None).await;
    finish(&f, &run, 2, None).await;
    wait(&f, &run, |r, _| r.status == FlowRunStatus::Done).await;
    f.td.shutdown().await;
}

#[tokio::test]
async fn conflicts_without_resolve_keep_the_index_and_record_paths() {
    let f = Fx::new().await;
    let body = branches(vec![agent("a")], vec![agent("b")]);
    let run = start(&f, body, 3).await;
    running(&f, &run, 2).await;
    finish(&f, &run, 1, Some(("README.md", "first\n"))).await;
    finish(&f, &run, 2, Some(("README.md", "second\n"))).await;
    let paused = wait(&f, &run, |r, _| r.status == FlowRunStatus::Paused).await;
    assert_eq!(paused.pause.as_ref().unwrap().reason, FlowPauseReason::MergeConflict);
    let records = execs(&f, &run).await;
    let merge = records.iter().find(|e| e.exec.merge.as_ref().is_some_and(|m| m.index == 2)).unwrap();
    assert_eq!(merge.exec.status, FlowExecStatus::Failed);
    assert_eq!(merge.exec.error.as_ref().unwrap().code, "conflict");
    assert_eq!(merge.exec.merge.as_ref().unwrap().conflicts, vec!["README.md"]);
    assert!(merge.exec.session_id.is_none());
    let audit =
        f.td.ctx
            .audit
            .query(None, None, 1000)
            .await
            .into_iter()
            .find(|e| e.action == "flow.merge" && e.detail["seq"] == merge.exec.seq)
            .unwrap();
    assert_eq!(audit.detail["conflicts"], 1);
    assert!(audit.detail.get("how").is_none());
    assert!(!audit.detail.to_string().contains("README.md"));
    let dir = run_dir(&f, &run).await;
    assert_eq!(f.td.git(&dir, &["diff", "--name-only", "--diff-filter=U"]), "README.md");
    let err =
        f.td.local_cli_client()
            .call::<FlowRun>(&f.td, methods::FLOW_RUN_RESUME, json!({"id":run,"merge":{"action":"resolved"}}))
            .await
            .unwrap_err();
    assert_eq!(err.data.as_ref().unwrap().field.as_deref(), Some("merge"));
    assert_eq!(err.data.as_ref().unwrap().reason.as_deref(), Some("unresolved"));
    f.td.shutdown().await;
}

#[tokio::test]
async fn restart_during_parallel_turns_keeps_lanes_and_retries_interrupted_executions() {
    let mut f = Fx::new().await;
    let run = start(&f, branches(vec![agent("a")], vec![agent("b")]), 3).await;
    running(&f, &run, 1).await;
    running(&f, &run, 2).await;
    let lanes = f.td.ctx.store.flow_lanes(&run).await.unwrap();
    f.td.restart().await;
    f.td.ctx.flows.hooks.retry_ms.store(10, Ordering::SeqCst);
    wait(&f, &run, |_, es| es.iter().filter(|e| e.exec.attempt == 2 && e.exec.session_id.is_some()).count() == 2).await;
    let after = f.td.ctx.store.flow_lanes(&run).await.unwrap();
    assert_eq!(
        lanes.iter().map(|l| &l.worktree_id).collect::<Vec<_>>(),
        after.iter().map(|l| &l.worktree_id).collect::<Vec<_>>()
    );
    finish(&f, &run, 1, Some(("a.txt", "a"))).await;
    finish(&f, &run, 2, Some(("b.txt", "b"))).await;
    wait(&f, &run, |r, _| r.status == FlowRunStatus::Done).await;
    assert_eq!(
        execs(&f, &run).await.iter().filter(|e| e.exec.error.as_ref().is_some_and(|e| e.code == "interrupted")).count(),
        2
    );
    f.td.shutdown().await;
}

#[tokio::test]
async fn restart_after_merge_before_database_result_restores_and_retries() {
    let mut f = Fx::new().await;
    f.td.ctx.flows.hooks.stop_after_merge_git.store(true, Ordering::SeqCst);
    let run = start(&f, branches(vec![agent("a")], vec![agent("b")]), 3).await;
    running(&f, &run, 2).await;
    finish(&f, &run, 1, Some(("a.txt", "a"))).await;
    wait(&f, &run, |_, es| {
        es.iter().any(|e| e.kind == FlowExecKind::Merge && e.exec.status == FlowExecStatus::Running)
    })
    .await;
    // git 的结果先于测试标记；等 pass 返回，确保断点已经经过 merge。
    f.td.ctx.flows.wait_idle().await;
    let dir = run_dir(&f, &run).await;
    assert_eq!(f.td.git(&dir, &["rev-list", "--count", "--merges", "HEAD"]), "1");
    f.td.restart().await;
    f.td.ctx.flows.hooks.retry_ms.store(10, Ordering::SeqCst);
    wait(&f, &run, |_, es| {
        es.iter().any(|e| e.kind == FlowExecKind::Merge && e.exec.attempt == 2 && e.exec.status == FlowExecStatus::Ok)
    })
    .await;
    finish(&f, &run, 2, Some(("b.txt", "b"))).await;
    wait(&f, &run, |r, _| r.status == FlowRunStatus::Done).await;
    assert_eq!(f.td.git(&dir, &["rev-list", "--count", "--merges", "HEAD"]), "2");
    assert!(execs(&f, &run)
        .await
        .iter()
        .any(|e| e.kind == FlowExecKind::Merge && e.exec.error.as_ref().is_some_and(|e| e.code == "interrupted")));
    f.td.shutdown().await;
}

#[tokio::test]
async fn cancellation_stops_all_turns_and_keeps_unmerged_worktrees() {
    let f = Fx::new().await;
    let run = start(&f, branches(vec![agent("a")], vec![agent("b")]), 3).await;
    let a = running(&f, &run, 1).await;
    let b = running(&f, &run, 2).await;
    let _: FlowRun = f.td.local_cli_client().call(&f.td, methods::FLOW_RUN_CANCEL, json!({"id":run})).await.unwrap();
    wait(&f, &run, |r, es| {
        r.status == FlowRunStatus::Cancelled
            && es.iter().all(|e| e.exec.error.as_ref().is_some_and(|e| e.code == "cancelled"))
    })
    .await;
    for e in [a, b] {
        let sid = e.session_id.unwrap();
        assert!(eventually(T, || async { handle(&f, &sid).cancels.load(Ordering::SeqCst) > 0 }).await);
    }
    for l in f.td.ctx.store.flow_lanes(&run).await.unwrap() {
        let row = f.td.ctx.store.get_worktree(l.worktree_id.as_ref().unwrap()).await.unwrap().unwrap();
        assert!(f.repo.join(row.rel_path).exists());
    }
    f.td.shutdown().await;
}

#[tokio::test]
async fn parallel_checks_keep_independent_background_results() {
    let f = Fx::new().await;
    let release = f.td.dir.path().join("release-checks");
    let _: FlowCheck =
        f.td.local_cli_client()
            .call(
                &f.td,
                anycon_daemon::local_methods::FLOW_CHECK_SET,
                json!({
                    "project":"proj", "name":"wait", "timeout_ms":10000,
                    "command":check_worker_command(&release)
                }),
            )
            .await
            .unwrap();
    let run = start(
        &f,
        branches(
            vec![json!({"kind":"check","id":"a","name":"wait"})],
            vec![json!({"kind":"check","id":"b","name":"wait"})],
        ),
        3,
    )
    .await;
    wait(&f, &run, |_, es| {
        es.iter().filter(|e| e.kind == FlowExecKind::Check && e.exec.status == FlowExecStatus::Running).count() == 2
    })
    .await;
    std::fs::write(&release, "go").unwrap();
    wait(&f, &run, |r, _| r.status == FlowRunStatus::Done).await;
    let checks = execs(&f, &run).await;
    assert_eq!(checks.len(), 2);
    assert!(checks.iter().all(|e| e.exec.outputs.get("result") == Some(&json!("pass"))));
    f.td.shutdown().await;
}

#[tokio::test]
async fn a_merge_conflict_during_user_pause_is_reported_on_resume() {
    let f = Fx::new().await;
    let run = start(&f, branches(vec![agent("a")], vec![agent("b")]), 3).await;
    running(&f, &run, 2).await;
    finish(&f, &run, 1, Some(("README.md", "first\n"))).await;
    wait(&f, &run, |_, es| {
        es.iter().any(|e| e.exec.merge.as_ref().is_some_and(|m| m.index == 1) && e.exec.status == FlowExecStatus::Ok)
    })
    .await;
    let gate = Arc::new(anycon_daemon::flows::sched::AnnounceGate::default());
    f.td.ctx.flows.hooks.gates.lock().unwrap().insert("after_merge_git".into(), gate.clone());
    finish(&f, &run, 2, Some(("README.md", "second\n"))).await;
    tokio::time::timeout(T, gate.entered.notified()).await.unwrap();
    let paused: FlowRun =
        f.td.local_cli_client().call(&f.td, methods::FLOW_RUN_PAUSE, json!({"id":run})).await.unwrap();
    assert_eq!(paused.pause.as_ref().unwrap().reason, FlowPauseReason::User);
    gate.release.notify_one();
    wait(&f, &run, |r, es| {
        r.pause.as_ref().is_some_and(|p| p.reason == FlowPauseReason::User)
            && es
                .iter()
                .any(|e| e.exec.merge.as_ref().is_some_and(|m| m.index == 2) && e.exec.status == FlowExecStatus::Failed)
    })
    .await;
    let _: FlowRun = f.td.local_cli_client().call(&f.td, methods::FLOW_RUN_RESUME, json!({"id":run})).await.unwrap();
    let paused =
        wait(&f, &run, |r, _| r.pause.as_ref().is_some_and(|p| p.reason == FlowPauseReason::MergeConflict)).await;
    let seq = paused.pause.unwrap().seq.unwrap();
    assert_eq!(f.td.ctx.store.flow_exec_get(&run, seq).await.unwrap().unwrap().merge.unwrap().index, 2);
    f.td.shutdown().await;
}

/// 沿用 libtest 的子进程过滤参数，辅助程序不依赖外部解释器。
fn check_worker_command(release: &std::path::Path) -> Vec<String> {
    vec![
        std::env::current_exe().unwrap().to_string_lossy().into_owned(),
        "--exact".into(),
        "parallel_check_worker".into(),
        "--nocapture".into(),
        "--skip".into(),
        format!("release={}", release.display()),
    ]
}

#[test]
fn parallel_check_worker() {
    let Some(path) = std::env::args().find_map(|a| a.strip_prefix("release=").map(PathBuf::from)) else { return };
    while !path.exists() {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

#[path = "flow_parallel/recovery.rs"]
mod recovery;

#[path = "flow_parallel/conflicts.rs"]
mod conflicts;

#[path = "flow_parallel/resolution.rs"]
mod resolution;
