//! 并行恢复、容量唤醒和工作区生命周期的回归测试。

use super::*;
use anycon_daemon::flows::exec;
use std::time::Duration;

async fn resume(f: &Fx, run: &str) {
    let _: FlowRun = f.td.local_cli_client().call(&f.td, methods::FLOW_RUN_RESUME, json!({"id":run})).await.unwrap();
}

#[tokio::test]
async fn closeout_instructions_survive_another_lanes_pause_and_clear_individually() {
    use anycon_daemon::sessions::{RetireOutcome, WtBusy};
    let mut f = Fx::new().await;
    let run = start(&f, branches(vec![agent("a")], vec![agent("b")]), 3).await;
    let a = running(&f, &run, 1).await;
    let b = running(&f, &run, 2).await;
    // 模拟旧 daemon 留下的单执行 JSON，并在真正的恢复路径上迁移。
    let old = json!({"closeout":{"seq":a.seq,"reask_gen":7}});
    sqlx::query("UPDATE flow_runs SET overrides=? WHERE id=?")
        .bind(old.to_string())
        .bind(&run)
        .execute(f.td.ctx.store.pool())
        .await
        .unwrap();
    let h = handle(&f, a.session_id.as_ref().unwrap());
    h.inject(anycon_agent_api::AgentEvent::Background { tasks: 1 }).await;
    h.inject(anycon_agent_api::AgentEvent::Event(Event::TurnDone {
        turn_id: 0,
        reason: TurnDoneReason::Completed,
        usage: None,
    }))
    .await;
    assert!(
        eventually(T, || async {
            f.td.ctx.store.session_turns_desc(a.session_id.as_ref().unwrap(), 1).await.unwrap()[0].ended_ms.is_some()
        })
        .await
    );
    let r = f.td.ctx.store.flow_run_get(&run).await.unwrap().unwrap();
    assert!(
        exec::pause_run(
            &f.td.ctx,
            &r,
            FlowPause {
                reason: FlowPauseReason::Stuck,
                node: Some("a".into()),
                seq: Some(a.seq),
                resume_at_ms: None,
                detail: None
            },
            None
        )
        .await
    );
    f.td.set_flow_boot(anycon_daemon::flows::sched::FlowBoot { no_passes: true, pass: None });
    f.td.ctx.flows.wait_idle().await;
    assert!(matches!(
        f.td.ctx.sessions.retire_agent(a.session_id.as_ref().unwrap(), true).await,
        RetireOutcome::Retired
    ));
    let lanes = f.td.ctx.store.flow_lanes(&run).await.unwrap();
    let row = f.td.ctx.store.get_worktree(lanes[0].worktree_id.as_ref().unwrap()).await.unwrap().unwrap();
    let cell = f.td.ctx.sessions.wt_cell(row);
    assert!(eventually(T, || async { f.td.ctx.sessions.wt_begin_git(&cell, WtBusy::Committing) }).await);
    resume(&f, &run).await;
    let at = f.td.ctx.judge.clock().now() + 1_000;
    let r = f.td.ctx.store.flow_run_get(&run).await.unwrap().unwrap();
    assert!(
        exec::pause_run(
            &f.td.ctx,
            &r,
            FlowPause {
                reason: FlowPauseReason::UsageLimit,
                node: Some("b".into()),
                seq: Some(b.seq),
                resume_at_ms: Some(at),
                detail: None
            },
            Some(b.seq)
        )
        .await
    );
    f.td.ctx.judge.clock().set(at);
    f.td.set_flow_boot(anycon_daemon::flows::sched::FlowBoot::default());
    f.td.ctx.sessions.flow_signal().wake(&run);
    wait(&f, &run, |r, _| r.status == FlowRunStatus::Running).await;
    let ov = f.td.ctx.store.flow_run_overrides(&run).await.unwrap().unwrap();
    assert_eq!(ov.closeouts[&a.seq].skip_background_at, Some(1));
    assert_eq!(ov.closeouts[&a.seq].reask_gen, 7);
    assert!(ov.closeouts.contains_key(&b.seq));
    f.td.ctx.sessions.wt_end_git(&cell, WtBusy::Committing);
    wait(&f, &run, |_, es| es.iter().any(|e| e.exec.seq == a.seq && e.exec.status == FlowExecStatus::Ok)).await;
    let ov = f.td.ctx.store.flow_run_overrides(&run).await.unwrap().unwrap();
    assert!(!ov.closeouts.contains_key(&a.seq));
    assert!(ov.closeouts.contains_key(&b.seq));
    finish(&f, &run, 2, None).await;
    wait(&f, &run, |r, _| r.status == FlowRunStatus::Done).await;
    assert!(f.td.ctx.store.flow_run_overrides(&run).await.unwrap().unwrap().closeouts.is_empty());
    f.td.shutdown().await;
}

fn judge(id: &str) -> Value {
    json!({"kind":"judge","id":id,"question":"Choose","values":["yes","no"]})
}

async fn judging() -> Fx {
    let f = Fx::with(&[
        (
            "judge.backends.local",
            "{kind='api',format='openai',model='fake',base_url='http://localhost:1',timeout='10s'}",
        ),
        ("judge.flow", "local"),
    ])
    .await;
    let backend = anycon_daemon::testutil::FakeJudgeBackend::new(
        (0..4)
            .map(|_| Ok(anycon_daemon::judge::JudgeReply { text: r#"{"value":"yes"}"#.into(), ..Default::default() })),
    );
    f.td.ctx.judge.set_backend_factory(Arc::new(move |_| backend.clone()));
    f
}

#[tokio::test]
async fn capacity_wakes_a_lane_behind_a_judge_hold_and_broadcast_keeps_the_first_hold() {
    use anycon_daemon::judge::service::Position;
    let f = judging().await;
    let now = f.td.ctx.judge.clock().now();
    f.td.ctx.judge.clock().set(now);
    f.td.ctx.flows.hooks.held_backstop_ms.store(60_000, Ordering::SeqCst);
    let permit = f.td.ctx.judge.begin(Position::Flow).await.unwrap();
    let blocking = start(&f, vec![agent("block")], 1).await;
    wait(&f, &blocking, |_, es| es.iter().any(|e| e.exec.session_id.is_some())).await;
    let run = start(&f, branches(vec![judge("j")], vec![agent("a")]), 1).await;
    assert!(
        eventually(T, || async {
            let got: FlowRunGetResult =
                f.td.local_cli_client().call(&f.td, methods::FLOW_RUN_GET, json!({"id":run})).await.unwrap();
            got.run.hold == Some(FlowHold::Judge)
                && got.run.lanes.iter().any(|l| l.no == 2 && l.hold == Some(FlowHold::Capacity))
                && f.td.ctx.sessions.flow_signal().held() > 0
        })
        .await
    );
    let mut watcher = f.td.local_cli_client();
    let _: FlowRun =
        f.td.local_cli_client().call(&f.td, methods::FLOW_RUN_CANCEL, json!({"id":blocking})).await.unwrap();
    running(&f, &run, 2).await;
    f.td.ctx.flows.wait_idle().await;
    let notes = watcher.drain_now();
    let last = notes
        .into_iter()
        .filter(|n| n.method == methods::FLOW_RUN_CHANGED)
        .filter_map(|n| serde_json::from_value::<FlowRunChanged>(n.params).ok())
        .rfind(|n| n.run.id == run)
        .unwrap();
    assert_eq!(last.run.hold, Some(FlowHold::Judge));
    assert_eq!(last.run.lanes.iter().find(|l| l.no == 1).unwrap().hold, Some(FlowHold::Judge));
    assert_eq!(last.run.lanes.iter().find(|l| l.no == 2).unwrap().hold, None);
    finish(&f, &run, 2, None).await;
    drop(permit);
    f.td.ctx.judge.clock().set(now + 15_000);
    wait(&f, &run, |r, _| r.status == FlowRunStatus::Done).await;
    assert!(f.td.ctx.store.flow_lanes(&run).await.unwrap()[0].worktree_id.is_none());
    f.td.shutdown().await;
}

#[tokio::test]
async fn missing_root_is_rebuilt_before_fork_and_the_root_session_gets_finish_notice() {
    let f = Fx::new().await;
    let recorder = Arc::new(anycon_daemon::notify::testing::Recorder::default());
    f.td.ctx.notifier.set_out(recorder.clone());
    let mut body = vec![agent("x")];
    body.extend(branches(vec![agent("a")], vec![agent("b")]));
    let run = start(&f, body, 3).await;
    wait(&f, &run, |_, es| es.iter().any(|e| e.exec.node == "x" && e.exec.session_id.is_some())).await;
    let x = execs(&f, &run).await[0].exec.clone();
    let _: FlowRun = f.td.local_cli_client().call(&f.td, methods::FLOW_RUN_PAUSE, json!({"id":run})).await.unwrap();
    handle(&f, x.session_id.as_ref().unwrap()).release();
    wait(&f, &run, |_, es| es[0].exec.status == FlowExecStatus::Ok).await;
    let dir = run_dir(&f, &run).await;
    std::fs::remove_dir_all(&dir).unwrap();
    resume(&f, &run).await;
    running(&f, &run, 1).await;
    running(&f, &run, 2).await;
    assert!(dir.exists());
    finish(&f, &run, 1, Some(("a.txt", "a"))).await;
    finish(&f, &run, 2, Some(("b.txt", "b"))).await;
    wait(&f, &run, |r, _| r.status == FlowRunStatus::Done).await;
    assert!(
        eventually(T, || async {
            recorder.0.lock().unwrap().iter().any(|n| n.category == NotifyCategory::TurnFinished)
        })
        .await
    );
    let notices: Vec<_> =
        recorder.0.lock().unwrap().iter().filter(|n| n.category == NotifyCategory::TurnFinished).cloned().collect();
    assert_eq!(notices.len(), 1);
    assert_eq!(notices[0].session_id, x.session_id);
    f.td.shutdown().await;
}

#[tokio::test]
async fn nested_parallel_rebuilds_its_parent_before_forking_and_merges_into_it() {
    let f = Fx::new().await;
    let inner = json!({"kind":"parallel","id":"q","branches":[{"body":[agent("a")]},{"body":[agent("b")]}]});
    let run = start(&f, branches(vec![agent("x"), inner], vec![agent("c")]), 4).await;
    let x = running(&f, &run, 1).await;
    running(&f, &run, 2).await;
    let _: FlowRun = f.td.local_cli_client().call(&f.td, methods::FLOW_RUN_PAUSE, json!({"id":run})).await.unwrap();
    handle(&f, x.session_id.as_ref().unwrap()).release();
    wait(&f, &run, |_, es| es.iter().any(|e| e.exec.seq == x.seq && e.exec.status == FlowExecStatus::Ok)).await;
    let lanes = f.td.ctx.store.flow_lanes(&run).await.unwrap();
    let row = f.td.ctx.store.get_worktree(lanes[0].worktree_id.as_ref().unwrap()).await.unwrap().unwrap();
    let dir = f.repo.join(row.rel_path);
    std::fs::remove_dir_all(&dir).unwrap();
    resume(&f, &run).await;
    running(&f, &run, 3).await;
    running(&f, &run, 4).await;
    assert!(dir.exists());
    finish(&f, &run, 3, Some(("a.txt", "a"))).await;
    finish(&f, &run, 4, Some(("b.txt", "b"))).await;
    finish(&f, &run, 2, Some(("c.txt", "c"))).await;
    wait(&f, &run, |r, _| r.status == FlowRunStatus::Done).await;
    let root = run_dir(&f, &run).await;
    for path in ["a.txt", "b.txt", "c.txt"] {
        assert!(root.join(path).exists());
    }
    let merges: Vec<_> = execs(&f, &run).await.into_iter().filter(|e| e.kind == FlowExecKind::Merge).collect();
    assert_eq!(merges.iter().filter(|e| e.exec.lane == Some(1)).count(), 2);
    assert_eq!(merges.iter().filter(|e| e.exec.lane.is_none()).count(), 2);
    f.td.shutdown().await;
}

#[tokio::test]
async fn judge_only_lanes_create_no_worktrees_or_merge_executions() {
    let f = judging().await;
    let run = start(&f, branches(vec![judge("a")], vec![judge("b")]), 3).await;
    let done = wait(&f, &run, |r, _| r.status == FlowRunStatus::Done).await;
    assert!(done.worktree.is_none());
    assert!(f.td.ctx.store.flow_lanes(&run).await.unwrap().iter().all(|l| l.worktree_id.is_none()));
    assert!(execs(&f, &run).await.iter().all(|e| e.kind == FlowExecKind::Judge));
    f.td.shutdown().await;
}

#[tokio::test]
async fn any_current_session_waiting_for_permission_makes_the_run_waiting() {
    let f = Fx::new().await;
    let mut a = agent("a");
    a["prompt"] = json!("permission please");
    let run = start(&f, branches(vec![a], vec![agent("b")]), 3).await;
    let a = running(&f, &run, 1).await;
    running(&f, &run, 2).await;
    assert!(
        eventually(T, || async {
            f.td.ctx.sessions.get_summary(a.session_id.as_ref().unwrap()).await.unwrap().status
                == SessionStatus::WaitingPermission
        })
        .await
    );
    let todo = f.td.ctx.store.flow_run_get(&run).await.unwrap().unwrap().todo_id;
    assert!(
        eventually(T, || async {
            let got: Todo = f.td.local_cli_client().call(&f.td, methods::TODO_GET, json!({"id":todo})).await.unwrap();
            got.activity == Some(TodoActivity::Waiting)
        })
        .await
    );
    let _: FlowRun = f.td.local_cli_client().call(&f.td, methods::FLOW_RUN_CANCEL, json!({"id":run})).await.unwrap();
    f.td.shutdown().await;
}

#[tokio::test]
async fn lane_removal_keeps_root_refs_and_unique_worktree_indexes_distinguish_lanes() {
    use anycon_daemon::flows::{git, worktree};
    let f = Fx::quiet().await;
    let run = start(&f, branches(vec![agent("a")], vec![agent("b")]), 3).await;
    let root = worktree::ensure_run_worktree(&f.td.ctx, &run).await.unwrap().row();
    let mut duplicate = root.clone();
    duplicate.id = "wt_duplicate_root".into();
    assert!(f.td.ctx.store.upsert_worktree(&duplicate).await.is_err());
    sqlx::query("INSERT INTO flow_lanes(run_id,no,node,at,idx,status,fork_sha,created_ms) VALUES (?,1,'p','[]',1,'running',?,0)")
        .bind(&run).bind(&root.base_sha).execute(f.td.ctx.store.pool()).await.unwrap();
    let lane = worktree::ensure_worktree(&f.td.ctx, &run, Some(1)).await.unwrap().row();
    let mut duplicate = lane.clone();
    duplicate.id = "wt_duplicate_lane".into();
    assert!(f.td.ctx.store.upsert_worktree(&duplicate).await.is_err());
    let root_ref = git::run_ref(&run, 99);
    let lane_ref = format!("refs/anycon/flows/{run}/lane-1");
    let other_ref = format!("refs/anycon/flows/{run}/lane-10");
    for name in [&root_ref, &lane_ref, &other_ref] {
        f.td.git(&f.repo, &["update-ref", name, &root.base_sha]);
    }
    sqlx::query("UPDATE flow_runs SET status='done' WHERE id=?")
        .bind(&run)
        .execute(f.td.ctx.store.pool())
        .await
        .unwrap();
    // 终态历史不应参与线路上的读取，也不应为历史车道读取工作区。
    sqlx::query("INSERT INTO flow_lanes(run_id,no,node,at,idx,status,fork_sha,created_ms) VALUES (?,2,'p','invalid history JSON',2,'merged',?,0)")
        .bind(&run).bind(&root.base_sha).execute(f.td.ctx.store.pool()).await.unwrap();
    assert_eq!(f.td.ctx.store.flow_run_get(&run).await.unwrap().unwrap().lanes.len(), 1);
    let _: Empty =
        f.td.local_cli_client()
            .call(&f.td, methods::WORKSPACE_REMOVE_WORKTREE, json!({"id":lane.id,"force":true}))
            .await
            .unwrap();
    let refs = f.td.git(&f.repo, &["for-each-ref", "--format=%(refname)", &format!("refs/anycon/flows/{run}/")]);
    assert!(refs.lines().any(|r| r == root_ref));
    assert!(refs.lines().any(|r| r == other_ref));
    assert!(refs.lines().any(|r| r == lane_ref));
    let _: Empty =
        f.td.local_cli_client()
            .call(&f.td, methods::WORKSPACE_REMOVE_WORKTREE, json!({"id":root.id,"force":true}))
            .await
            .unwrap();
    assert!(f
        .td
        .git(&f.repo, &["for-each-ref", "--format=%(refname)", &format!("refs/anycon/flows/{run}/")])
        .is_empty());
    f.td.shutdown().await;
}

#[tokio::test]
async fn non_conflict_merge_failure_is_audited_restored_and_retried_after_resume() {
    let f = Fx::new().await;
    let mut body = vec![agent("x")];
    body.extend(branches(vec![agent("a")], vec![agent("b")]));
    let run = start(&f, body, 3).await;
    wait(&f, &run, |_, es| es.iter().any(|e| e.exec.node == "x" && e.exec.session_id.is_some())).await;
    let x = execs(&f, &run).await[0].exec.clone();
    handle(&f, x.session_id.as_ref().unwrap()).release();
    running(&f, &run, 1).await;
    running(&f, &run, 2).await;
    let gate = Arc::new(anycon_daemon::flows::sched::AnnounceGate::default());
    f.td.ctx.flows.hooks.gates.lock().unwrap().insert("before_finish".into(), gate.clone());
    finish(&f, &run, 1, Some(("a.txt", "a"))).await;
    tokio::time::timeout(T, gate.entered.notified()).await.unwrap();
    let root = run_dir(&f, &run).await;
    f.td.git(&root, &["config", "user.name", ""]);
    gate.release.notify_one();
    let paused = wait(&f, &run, |r, _| r.pause.as_ref().is_some_and(|p| p.reason == FlowPauseReason::GitState)).await;
    let failed = f.td.ctx.store.flow_exec_get(&run, paused.pause.unwrap().seq.unwrap()).await.unwrap().unwrap();
    assert_eq!(failed.error.as_ref().unwrap().code, "git_state");
    assert!(!root.join("a.txt").exists());
    let audit =
        f.td.ctx
            .audit
            .query(None, None, 1000)
            .await
            .into_iter()
            .find(|e| e.action == "flow.merge" && e.detail["seq"] == failed.seq)
            .unwrap();
    assert!(audit.detail.get("how").is_none());
    f.td.git(&root, &["config", "user.name", "Anycon Test"]);
    resume(&f, &run).await;
    wait(&f, &run, |_, es| {
        es.iter().any(|e| e.exec.merge.as_ref().is_some_and(|m| m.index == 1) && e.exec.status == FlowExecStatus::Ok)
    })
    .await;
    finish(&f, &run, 2, Some(("b.txt", "b"))).await;
    wait(&f, &run, |r, _| r.status == FlowRunStatus::Done).await;
    assert!(root.join("a.txt").exists());
    f.td.shutdown().await;
}

#[tokio::test]
async fn dirty_parent_pauses_before_merge_and_cleaning_it_allows_resume() {
    let f = Fx::new().await;
    let mut body = vec![agent("x")];
    body.extend(branches(vec![agent("a")], vec![agent("b")]));
    let run = start(&f, body, 3).await;
    wait(&f, &run, |_, es| es.iter().any(|e| e.exec.node == "x" && e.exec.session_id.is_some())).await;
    let x = execs(&f, &run).await[0].exec.clone();
    handle(&f, x.session_id.as_ref().unwrap()).release();
    running(&f, &run, 2).await;
    let root = run_dir(&f, &run).await;
    std::fs::write(root.join("README.md"), "dirty parent").unwrap();
    finish(&f, &run, 1, Some(("a.txt", "a"))).await;
    let paused = wait(&f, &run, |r, _| r.pause.as_ref().is_some_and(|p| p.reason == FlowPauseReason::GitState)).await;
    assert_eq!(paused.pause.unwrap().node.as_deref(), Some("p"));
    assert!(execs(&f, &run).await.iter().all(|e| e.kind != FlowExecKind::Merge));
    f.td.git(&root, &["restore", "README.md"]);
    resume(&f, &run).await;
    finish(&f, &run, 2, None).await;
    wait(&f, &run, |r, _| r.status == FlowRunStatus::Done).await;
    assert!(root.join("a.txt").exists());
    f.td.shutdown().await;
}

#[tokio::test]
async fn node_pause_and_deadline_are_checked_before_a_merge() {
    let f = Fx::new().await;
    let clock = f.td.ctx.judge.clock();
    let now = clock.now();
    clock.set(now);
    let run = start(&f, branches(vec![agent("a")], vec![agent("b")]), 3).await;
    running(&f, &run, 2).await;
    let _: FlowConfigGetResult =
        f.td.local_cli_client().call(&f.td, methods::FLOW_CONFIG_SET, json!({"paused":true})).await.unwrap();
    finish(&f, &run, 1, Some(("a.txt", "a"))).await;
    finish(&f, &run, 2, None).await;
    assert!(eventually(T, || async { f.td.ctx.flows.hold_of(&run) == Some(FlowHold::NodePaused) }).await);
    assert!(execs(&f, &run).await.iter().all(|e| e.kind != FlowExecKind::Merge));
    // 限额通过暂停/恢复 RPC 修改，不能在 pass 还拿着旧快照时直接改库。
    let _: FlowRun = f.td.local_cli_client().call(&f.td, methods::FLOW_RUN_PAUSE, json!({"id":run})).await.unwrap();
    f.td.ctx.flows.wait_idle().await;
    let deadline = now + 60_000;
    let _: FlowRun =
        f.td.local_cli_client()
            .call(&f.td, methods::FLOW_RUN_RESUME, json!({"id":run,"limits":{"deadline_ms":deadline}}))
            .await
            .unwrap();
    assert!(eventually(T, || async { f.td.ctx.flows.hold_of(&run) == Some(FlowHold::NodePaused) }).await);
    f.td.ctx.flows.wait_idle().await;
    clock.set(deadline);
    let _: FlowConfigGetResult =
        f.td.local_cli_client().call(&f.td, methods::FLOW_CONFIG_SET, json!({"paused":false})).await.unwrap();
    wait(&f, &run, |r, _| r.pause.as_ref().is_some_and(|p| p.reason == FlowPauseReason::Deadline)).await;
    assert!(execs(&f, &run).await.iter().all(|e| e.kind != FlowExecKind::Merge));
    let _: FlowRun =
        f.td.local_cli_client()
            .call(&f.td, methods::FLOW_RUN_RESUME, json!({"id":run,"clear":["deadline_ms"]}))
            .await
            .unwrap();
    let done = wait(&f, &run, |r, _| r.status == FlowRunStatus::Done).await;
    assert!(done.limits.deadline_ms.is_none());
    assert_eq!(execs(&f, &run).await.iter().filter(|e| e.kind == FlowExecKind::Merge).count(), 1);
    f.td.shutdown().await;
}

#[tokio::test]
async fn another_lanes_unconfirmed_exit_does_not_install_a_retry_timer() {
    let mut f = Fx::new().await;
    *f.td.fake.shutdown_delay.lock().unwrap() = Duration::from_secs(60);
    let run = start(&f, branches(vec![agent("a")], vec![agent("b")]), 3).await;
    let a = running(&f, &run, 1).await;
    let b = running(&f, &run, 2).await;
    f.td.set_flow_boot(anycon_daemon::flows::sched::FlowBoot { no_passes: true, pass: None });
    f.td.ctx.flows.wait_idle().await;
    let _: FlowRun = f.td.local_cli_client().call(&f.td, methods::FLOW_RUN_PAUSE, json!({"id":run})).await.unwrap();
    // 将现有暂停明确关联到另一条执行。
    sqlx::query("UPDATE flow_runs SET pause=json_set(pause,'$.seq',?,'$.node','a') WHERE id=?")
        .bind(a.seq as i64)
        .bind(&run)
        .execute(f.td.ctx.store.pool())
        .await
        .unwrap();
    handle(&f, b.session_id.as_ref().unwrap()).release();
    assert!(
        eventually(T, || async {
            f.td.ctx.store.session_turns_desc(b.session_id.as_ref().unwrap(), 1).await.unwrap()[0].ended_ms.is_some()
        })
        .await
    );
    let mut cache = exec::RunCache::new(f.td.ctx.judge.clock().now());
    assert_eq!(exec::pass(&f.td.ctx, &run, &mut cache).await, exec::Next::Idle { at_ms: None, hold: None });
    let pause = f.td.ctx.store.flow_run_get(&run).await.unwrap().unwrap().pause.unwrap();
    assert_eq!(pause.seq, Some(a.seq));
    assert_eq!(pause.reason, FlowPauseReason::User);
    assert!(pause.detail.is_none());
    let _: FlowRun = f.td.local_cli_client().call(&f.td, methods::FLOW_RUN_CANCEL, json!({"id":run})).await.unwrap();
    exec::pass(&f.td.ctx, &run, &mut cache).await;
    assert!(cache.executions.is_empty());
    f.td.shutdown().await;
}

#[tokio::test]
async fn loop_resume_applies_to_the_visible_pause_after_other_lanes_settle() {
    let f = Fx::new().await;
    f.td.fake.set_responder(Some(Arc::new(|req: &FakeRequest| {
        req.content.contains("STEP:b").then(|| FakeReply::text("```anycon-output\n{\"value\":\"again\"}\n```\n"))
    })));
    for both_loops in [false, true] {
        let mut a = agent("a");
        a["outputs"] = json!({"value":{"type":"enum","values":["again","stop"]}});
        let mut b = agent("b");
        b["outputs"] = json!({"value":{"type":"enum","values":["again","stop"]}});
        let left = if both_loops {
            vec![
                json!({"kind":"loop","id":"la","max":1,"until":{"all":[{"ref":{"step":"a","field":"value"},"op":"eq","value":"stop"}]},"body":[a]}),
            ]
        } else {
            vec![a]
        };
        let right = vec![
            json!({"kind":"loop","id":"lb","max":if both_loops {1} else {4},"until":{"all":[{"ref":{"step":"b","field":"value"},"op":"eq","value":"stop"}]},"body":[b]}),
        ];
        let run = start(&f, branches(left, right), 3).await;
        let a = running(&f, &run, 1).await;
        let paused = wait(&f, &run, |r, _| r.pause.as_ref().is_some_and(|p| p.node.as_deref() == Some("lb"))).await;
        assert_eq!(
            paused.pause.as_ref().unwrap().reason,
            if both_loops { FlowPauseReason::LoopMax } else { FlowPauseReason::NoProgress }
        );
        let h = handle(&f, a.session_id.as_ref().unwrap());
        if both_loops {
            h.inject(anycon_agent_api::AgentEvent::Event(Event::TextDelta {
                text: "\n```anycon-output\n{\"value\":\"again\"}\n```\n".into(),
            }))
            .await;
            h.inject(anycon_agent_api::AgentEvent::Event(Event::TextDone {})).await;
            h.release();
        } else {
            h.inject(anycon_agent_api::AgentEvent::Event(Event::TurnDone {
                turn_id: 0,
                reason: TurnDoneReason::Error,
                usage: None,
            }))
            .await;
        }
        wait(&f, &run, |_, es| {
            es.iter().any(|e| {
                e.exec.seq == a.seq
                    && e.exec.status == if both_loops { FlowExecStatus::Ok } else { FlowExecStatus::Failed }
            })
        })
        .await;
        let missing =
            f.td.local_cli_client()
                .call::<FlowRun>(&f.td, methods::FLOW_RUN_RESUME, json!({"id":run}))
                .await
                .unwrap_err();
        assert_eq!(missing.data.unwrap().reason.as_deref(), Some("required"));
        let _: FlowRun =
            f.td.local_cli_client()
                .call(&f.td, methods::FLOW_RUN_RESUME, json!({"id":run,"loop":"proceed"}))
                .await
                .unwrap();
        let expected = if both_loops { "la" } else { "a" };
        wait(&f, &run, |r, _| r.pause.as_ref().is_some_and(|p| p.node.as_deref() == Some(expected))).await;
        let ov = f.td.ctx.store.flow_run_overrides(&run).await.unwrap().unwrap();
        assert_eq!(ov.loops["lb"].proceed_at_round, Some(if both_loops { 1 } else { 2 }));
        assert!(!ov.loops.contains_key("la"));
        let _: FlowRun =
            f.td.local_cli_client().call(&f.td, methods::FLOW_RUN_CANCEL, json!({"id":run})).await.unwrap();
    }
    f.td.shutdown().await;
}

#[tokio::test]
async fn capacity_rechecks_of_a_serial_run_do_not_publish_an_unchanged_hold() {
    let f = Fx::new().await;
    let blocking = start(&f, vec![agent("block")], 1).await;
    wait(&f, &blocking, |_, es| es.iter().any(|e| e.exec.session_id.is_some())).await;
    let run = start(&f, vec![agent("work")], 1).await;
    assert!(
        eventually(T, || async {
            f.td.ctx.flows.hold_of(&run) == Some(FlowHold::Capacity) && f.td.ctx.sessions.flow_signal().held() > 0
        })
        .await
    );
    f.td.ctx.flows.wait_idle().await;
    let mut watcher = f.td.local_cli_client();
    for _ in 0..3 {
        let before = f.td.ctx.flows.hooks.passes.load(Ordering::SeqCst);
        f.td.ctx.sessions.flow_signal().capacity_changed();
        assert!(eventually(T, || async { f.td.ctx.flows.hooks.passes.load(Ordering::SeqCst) > before }).await);
        f.td.ctx.flows.wait_idle().await;
        assert!(watcher
            .drain_now()
            .iter()
            .all(|n| n.method != methods::FLOW_RUN_CHANGED || n.params["run"]["id"] != run));
        assert_eq!(f.td.ctx.flows.hold_of(&run), Some(FlowHold::Capacity));
    }
    f.td.shutdown().await;
}

#[tokio::test]
async fn an_early_pass_return_preserves_the_complete_lane_hold_snapshot() {
    let f = Fx::new().await;
    let run = start(&f, branches(vec![agent("a")], vec![agent("b")]), 1).await;
    assert!(eventually(T, || async { f.td.ctx.flows.hold_of(&run) == Some(FlowHold::Capacity) }).await);
    f.td.ctx.flows.wait_idle().await;
    let before: FlowRunGetResult =
        f.td.local_cli_client().call(&f.td, methods::FLOW_RUN_GET, json!({"id":run})).await.unwrap();
    assert_eq!(before.run.lanes[1].hold, Some(FlowHold::Capacity));
    f.td.ctx.flows.set_pass(Arc::new(|_, _, cache| {
        Box::pin(async move { (exec::Next::Idle { at_ms: None, hold: None }, cache) })
    }));
    let passes = f.td.ctx.flows.hooks.passes.load(Ordering::SeqCst);
    let mut watcher = f.td.local_cli_client();
    f.td.ctx.sessions.flow_signal().wake(&run);
    assert!(eventually(T, || async { f.td.ctx.flows.hooks.passes.load(Ordering::SeqCst) > passes }).await);
    f.td.ctx.flows.wait_idle().await;
    let after: FlowRunGetResult =
        f.td.local_cli_client().call(&f.td, methods::FLOW_RUN_GET, json!({"id":run})).await.unwrap();
    assert_eq!(after.run.hold, before.run.hold);
    assert_eq!(after.run.lanes, before.run.lanes);
    assert!(watcher.drain_now().iter().all(|n| n.method != methods::FLOW_RUN_CHANGED || n.params["run"]["id"] != run));
    f.td.ctx.flows.set_pass(anycon_daemon::flows::sched::default_pass());
    finish(&f, &run, 1, None).await;
    finish(&f, &run, 2, None).await;
    wait(&f, &run, |r, _| r.status == FlowRunStatus::Done).await;
    f.td.shutdown().await;
}

#[tokio::test]
async fn removing_the_last_lane_without_a_root_worktree_cleans_all_run_refs() {
    use anycon_daemon::flows::git;
    let f = Fx::new().await;
    for delete_item in [false, true] {
        let run = start(&f, branches(vec![agent("a")], vec![agent("b")]), 3).await;
        running(&f, &run, 2).await;
        // 恢复记录损坏也必须能取消，并由调度器退役两个会话的进程。
        sqlx::query("UPDATE flow_runs SET overrides='unreadable' WHERE id=?")
            .bind(&run)
            .execute(f.td.ctx.store.pool())
            .await
            .unwrap();
        let _: FlowRun =
            f.td.local_cli_client().call(&f.td, methods::FLOW_RUN_CANCEL, json!({"id":run})).await.unwrap();
        // 取消会先标记执行结束，等调度器和会话把两个 turn 都收走再移除 cwd。
        assert!(
            eventually(T, || async {
                let current = execs(&f, &run).await;
                for e in current {
                    if let Some(sid) = e.exec.session_id {
                        if f.td.ctx.sessions.flow_view(&sid).await.is_some_and(|v| v.busy) {
                            return false;
                        }
                    }
                }
                true
            })
            .await
        );
        f.td.ctx.flows.wait_idle().await;
        assert!(f.td.ctx.store.flow_run_base(&run).await.unwrap().unwrap().worktree_id.is_none());
        let lanes = f.td.ctx.store.flow_lanes(&run).await.unwrap();
        if delete_item {
            let todo = f.td.ctx.store.flow_run_get(&run).await.unwrap().unwrap().todo_id;
            let _: Empty = f.td.local_cli_client().call(&f.td, methods::TODO_DELETE, json!({"id":todo})).await.unwrap();
            assert!(f.td.ctx.store.flow_run_base(&run).await.unwrap().is_none());
        }
        let checkpoint = git::run_ref(&run, 99);
        let one = format!("refs/anycon/flows/{run}/lane-1");
        let two = format!("refs/anycon/flows/{run}/lane-2");
        for name in [&checkpoint, &one, &two] {
            f.td.git(&f.repo, &["update-ref", name, &lanes[0].lane.fork_sha]);
        }
        for (i, lane) in lanes.iter().enumerate() {
            let _: Empty =
                f.td.local_cli_client()
                    .call(&f.td, methods::WORKSPACE_REMOVE_WORKTREE, json!({"id":lane.worktree_id,"force":true}))
                    .await
                    .unwrap();
            let refs =
                f.td.git(&f.repo, &["for-each-ref", "--format=%(refname)", &format!("refs/anycon/flows/{run}/")]);
            if i == 0 {
                assert!(refs.lines().any(|r| r == checkpoint));
                assert!(refs.lines().any(|r| r == two));
                assert!(refs.lines().any(|r| r == one));
            } else {
                assert!(refs.is_empty());
            }
        }
    }
    f.td.shutdown().await;
}

#[tokio::test]
async fn starting_from_capacity_publishes_fresh_holds_once() {
    let f = Fx::new().await;
    for parallel in [false, true] {
        let blocking = start(&f, vec![agent("block")], 1).await;
        wait(&f, &blocking, |_, es| es.iter().any(|e| e.exec.session_id.is_some())).await;
        let mut watcher = f.td.local_cli_client();
        let body = if parallel { branches(vec![agent("a")], vec![agent("b")]) } else { vec![agent("a")] };
        let run = start(&f, body, 1).await;
        assert!(
            eventually(T, || async {
                f.td.ctx.flows.hold_of(&run) == Some(FlowHold::Capacity) && f.td.ctx.sessions.flow_signal().held() > 0
            })
            .await
        );
        f.td.ctx.flows.wait_idle().await;
        let waiting: Vec<FlowRunChanged> = watcher
            .drain_now()
            .into_iter()
            .filter(|n| n.method == methods::FLOW_RUN_CHANGED)
            .filter_map(|n| serde_json::from_value(n.params).ok())
            .filter(|n: &FlowRunChanged| n.run.id == run && n.run.hold == Some(FlowHold::Capacity))
            .collect();
        assert_eq!(waiting.len(), 1, "a completed hold evaluation has exactly one publisher");
        if parallel {
            assert!(waiting[0].run.lanes.iter().all(|l| l.hold == Some(FlowHold::Capacity)));
        }
        let _: FlowRun =
            f.td.local_cli_client().call(&f.td, methods::FLOW_RUN_CANCEL, json!({"id":blocking})).await.unwrap();
        wait(&f, &run, |_, es| es.iter().any(|e| e.exec.session_id.is_some())).await;
        f.td.ctx.flows.wait_idle().await;
        let started: Vec<FlowRunChanged> = watcher
            .drain_now()
            .into_iter()
            .filter(|n| n.method == methods::FLOW_RUN_CHANGED)
            .filter_map(|n| serde_json::from_value(n.params).ok())
            .filter(|n: &FlowRunChanged| {
                n.run.id == run && n.run.status == FlowRunStatus::Running && n.run.dispatches == 1
            })
            .collect();
        assert_eq!(started.len(), 1, "dispatch and the cleared lane hold share one notification");
        let r = &started[0].run;
        if parallel {
            assert_eq!(r.hold, Some(FlowHold::Capacity));
            assert_eq!(r.lanes[0].hold, None);
            assert_eq!(r.lanes[1].hold, Some(FlowHold::Capacity));
            finish(&f, &run, 1, None).await;
            finish(&f, &run, 2, None).await;
        } else {
            assert_eq!(r.hold, None);
            let e = execs(&f, &run).await[0].exec.clone();
            handle(&f, e.session_id.as_ref().unwrap()).release();
        }
        wait(&f, &run, |r, _| r.status == FlowRunStatus::Done).await;
    }
    f.td.shutdown().await;
}

async fn readonly_retry_refs(ending: &str) {
    let f = Fx::new().await;
    let mut a = agent("a");
    a["changes"] = json!("discard");
    a["retries"] = json!(1);
    let mut b = agent("b");
    b["changes"] = json!("discard");
    let mut body = branches(vec![a], vec![b]);
    if matches!(ending, "gate_cancel" | "delete") {
        body.push(json!({"kind":"gate","id":"g","form":"confirm"}));
    }
    let run = start(&f, body, 3).await;
    let first = running(&f, &run, 1).await;
    running(&f, &run, 2).await;
    let lanes = f.td.ctx.store.flow_lanes(&run).await.unwrap();
    let row = f.td.ctx.store.get_worktree(lanes[0].worktree_id.as_ref().unwrap()).await.unwrap().unwrap();
    std::fs::write(f.repo.join(&row.rel_path).join("retry.txt"), "saved before retry").unwrap();
    handle(&f, first.session_id.as_ref().unwrap())
        .inject(anycon_agent_api::AgentEvent::Event(Event::TurnDone {
            turn_id: 0,
            reason: TurnDoneReason::Error,
            usage: None,
        }))
        .await;
    wait(&f, &run, |_, es| {
        es.iter().any(|e| e.exec.lane == Some(1) && e.exec.attempt == 2 && e.exec.session_id.is_some())
    })
    .await;
    let prefix = format!("refs/anycon/flows/{run}/");
    assert!(!f.td.git(&f.repo, &["for-each-ref", "--format=%(refname)", &prefix]).is_empty());
    finish(&f, &run, 1, None).await;
    assert!(
        eventually(T, || async {
            f.td.ctx.store.get_worktree(&row.id).await.unwrap().unwrap().state == WorktreeState::Removed
        })
        .await
    );
    // 第一条工作区落库为 removed 后，清理函数还可能在审计或 git 中；先等它返回，门才只会由第二条领取。
    f.td.ctx.flows.wait_idle().await;
    let gate = Arc::new(anycon_daemon::flows::sched::AnnounceGate::default());
    if ending == "cleanup_cancel" {
        f.td.ctx.flows.hooks.gates.lock().unwrap().insert("after_lane_cleanup".into(), gate.clone());
    }
    finish(&f, &run, 2, None).await;
    if ending == "cleanup_cancel" {
        tokio::time::timeout(T, gate.entered.notified()).await.unwrap();
        assert!(!f.td.git(&f.repo, &["for-each-ref", "--format=%(refname)", &prefix]).is_empty());
        let _: FlowRun =
            f.td.local_cli_client().call(&f.td, methods::FLOW_RUN_CANCEL, json!({"id":run})).await.unwrap();
        gate.release.notify_one();
    } else if matches!(ending, "gate_cancel" | "delete") {
        let waiting = wait(&f, &run, |r, _| r.status == FlowRunStatus::Waiting).await;
        assert!(waiting.worktree.is_none() && waiting.lanes.is_empty());
        assert!(!f.td.git(&f.repo, &["for-each-ref", "--format=%(refname)", &prefix]).is_empty());
        if ending == "delete" {
            let _: Empty =
                f.td.local_cli_client().call(&f.td, methods::TODO_DELETE, json!({"id":waiting.todo_id})).await.unwrap();
        } else {
            let _: FlowRun =
                f.td.local_cli_client().call(&f.td, methods::FLOW_RUN_CANCEL, json!({"id":run})).await.unwrap();
        }
    } else {
        wait(&f, &run, |r, _| r.status == FlowRunStatus::Done).await;
    }
    assert!(
        eventually(T, || async { f.td.git(&f.repo, &["for-each-ref", "--format=%(refname)", &prefix]).is_empty() })
            .await
    );
    let r = f.td.ctx.store.flow_run_get(&run).await.unwrap();
    if ending == "delete" {
        assert!(r.is_none());
    } else {
        assert!(r.unwrap().worktree.is_none());
    }
    assert!(execs(&f, &run).await.iter().all(|e| e.kind != FlowExecKind::Merge));
    f.td.shutdown().await;
}

#[tokio::test]
async fn readonly_retry_refs_done() {
    readonly_retry_refs("done").await;
}

#[tokio::test]
async fn readonly_retry_refs_gate_cancel() {
    readonly_retry_refs("gate_cancel").await;
}

#[tokio::test]
async fn readonly_retry_refs_cleanup_cancel() {
    readonly_retry_refs("cleanup_cancel").await;
}

#[tokio::test]
async fn readonly_retry_refs_delete() {
    readonly_retry_refs("delete").await;
}

#[tokio::test]
async fn deleting_the_item_of_a_rework_run_with_only_lanes_keeps_the_saved_work() {
    let f = Fx::new().await;
    let first = start(&f, vec![agent("x")], 3).await;
    wait(&f, &first, |_, es| es.iter().any(|e| e.exec.session_id.is_some())).await;
    let x = execs(&f, &first).await[0].exec.clone();
    f.wait_turn_delivered(x.session_id.as_ref().unwrap()).await;
    std::fs::write(run_dir(&f, &first).await.join("made.txt"), "delivery").unwrap();
    handle(&f, x.session_id.as_ref().unwrap()).release();
    wait(&f, &first, |r, _| r.status == FlowRunStatus::Done).await;
    f.td.ctx.flows.wait_idle().await;
    let sha = f.td.git(&run_dir(&f, &first).await, &["rev-parse", "HEAD"]);
    let todo = f.td.ctx.store.flow_run_get(&first).await.unwrap().unwrap().todo_id;

    let mut a = agent("a");
    a["changes"] = json!("discard");
    a["retries"] = json!(1);
    let flow = uuid::Uuid::new_v4().to_string();
    let mut c = f.td.local_cli_client();
    let _: Flow = c
        .call(
            &f.td,
            methods::FLOW_PUT,
            json!({"flow":{"id":flow,"name":"Lanes","format":1,"roles":{"w":{}},"body":branches(vec![a], vec![agent("b")])}}),
        )
        .await
        .unwrap();
    let started: FlowStartResult = c
        .call(
            &f.td,
            methods::FLOW_START,
            json!({"flow_id":flow,"todo_id":todo,"roles":{"w":{"no_push":false}},"limits":{"max_dispatches":20},
                   "rework":{"run_id":first,"sha":sha,"note":"again"}}),
        )
        .await
        .unwrap();
    let run = started.run.id;
    let lane = running(&f, &run, 1).await;
    running(&f, &run, 2).await;
    let lanes = f.td.ctx.store.flow_lanes(&run).await.unwrap();
    let row = f.td.ctx.store.get_worktree(lanes[0].worktree_id.as_ref().unwrap()).await.unwrap().unwrap();
    std::fs::write(f.repo.join(&row.rel_path).join("retry.txt"), "saved before retry").unwrap();
    handle(&f, lane.session_id.as_ref().unwrap())
        .inject(anycon_agent_api::AgentEvent::Event(Event::TurnDone {
            turn_id: 0,
            reason: TurnDoneReason::Error,
            usage: None,
        }))
        .await;
    wait(&f, &run, |_, es| {
        es.iter().any(|e| e.exec.lane == Some(1) && e.exec.attempt == 2 && e.exec.session_id.is_some())
    })
    .await;
    assert!(f.td.ctx.store.flow_run_base(&run).await.unwrap().unwrap().worktree_id.is_none());
    let prefix = format!("refs/anycon/flows/{run}/");
    let refs = || f.td.git(&f.repo, &["for-each-ref", "--format=%(refname)", &prefix]);
    let pin = format!("{prefix}start");
    let before = refs();
    let saved: Vec<&str> = before.lines().filter(|name| *name != pin).collect();
    assert!(before.lines().any(|name| name == pin) && !saved.is_empty(), "{before}");

    let _: Empty = c.call(&f.td, methods::TODO_DELETE, json!({"id":todo})).await.unwrap();
    assert!(eventually(T, || async { !refs().lines().any(|name| name == pin) }).await, "{}", refs());
    f.td.ctx.flows.wait_idle().await;
    assert_eq!(f.td.ctx.store.get_worktree(&row.id).await.unwrap().unwrap().state, WorktreeState::Active);
    assert_eq!(refs().lines().collect::<Vec<_>>(), saved);
    f.td.shutdown().await;
}
