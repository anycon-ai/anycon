//! 合并重试的状态校验、收尾与接手的互斥、取消恢复和缺失车道目录。

use super::conflicts::{conflict, merge_resume, resolver};
use super::*;
use anycon_daemon::flows::sched::AnnounceGate;
use std::time::Duration;

fn gate(f: &Fx, name: &str) -> Arc<AnnounceGate> {
    let gate = Arc::new(AnnounceGate::default());
    f.td.ctx.flows.hooks.gates.lock().unwrap().insert(name.into(), gate.clone());
    gate
}

async fn entered(gate: &AnnounceGate) {
    tokio::time::timeout(T, gate.entered.notified()).await.unwrap();
}

async fn cancel(f: &Fx, run: &str) {
    let _: FlowRun = f.td.local_cli_client().call(&f.td, methods::FLOW_RUN_CANCEL, json!({"id":run})).await.unwrap();
}

async fn human(f: &Fx, sid: &str) {
    let _: SessionSendResult =
        f.td.local_cli_client()
            .call(
                &f.td,
                methods::SESSION_SEND,
                json!({"session_id":sid,"message_id":"human-after-cancel","content":"human hold"}),
            )
            .await
            .unwrap();
}

async fn human_turn(f: &Fx, sid: &str, ended: bool) {
    assert!(
        eventually(T, || async {
            f.td.ctx
                .store
                .session_turns_desc(sid, 1)
                .await
                .unwrap()
                .first()
                .is_some_and(|t| t.message_id == "human-after-cancel" && t.ended_ms.is_some() == ended)
        })
        .await
    );
    if !ended {
        // turn 行在新进程拉起之前就落库。等消息送到最近的进程，之后的 `handle` 才不会取到上一个进程。
        let delivered = || async {
            let spawn = f.td.fake.spawns.lock().unwrap().iter().rposition(|s| s.session_id == sid);
            spawn.is_some_and(|i| f.td.fake.handle(i).input_texts().iter().any(|c| c.contains("human hold")))
        };
        assert!(eventually(T, delivered).await);
    }
}

#[tokio::test]
async fn cancellation_never_resets_beneath_a_human_turn_and_is_not_repeated_after_restart() {
    let mut f = Fx::new().await;
    let (run, dir) = conflict(&f, true, 0).await;
    let e = resolver(&f, &run).await;
    let sid = e.session_id.as_ref().unwrap();
    let gate = gate(&f, "before_cancel_restore");
    cancel(&f, &run).await;
    entered(&gate).await;
    human(&f, sid).await;
    human_turn(&f, sid, false).await;
    std::fs::write(dir.join("README.md"), "a person's unfinished change\n").unwrap();
    let head = f.td.git(&dir, &["rev-parse", "HEAD"]);
    gate.release.notify_one();
    f.td.ctx.flows.wait_idle().await;
    assert_eq!(f.td.git(&dir, &["rev-parse", "HEAD"]), head);
    assert_eq!(std::fs::read_to_string(dir.join("README.md")).unwrap(), "a person's unfinished change\n");
    assert!(f.td.ctx.store.flow_run_overrides(&run).await.unwrap().unwrap().cancel_handled.contains(&e.seq));
    assert_eq!(f.td.ctx.flows.maintenance_count(), 0);
    handle(&f, sid).release();
    human_turn(&f, sid, true).await;
    f.td.restart().await;
    f.td.ctx.flows.wait_idle().await;
    assert_eq!(std::fs::read_to_string(dir.join("README.md")).unwrap(), "a person's unfinished change\n");
    assert_eq!(f.td.ctx.flows.maintenance_count(), 0);
    f.td.shutdown().await;
}

#[tokio::test]
async fn releasing_cancel_git_ownership_starts_the_queued_human_turn() {
    let f = Fx::new().await;
    let (run, dir) = conflict(&f, true, 0).await;
    let e = resolver(&f, &run).await;
    let sid = e.session_id.as_ref().unwrap();
    let gate = gate(&f, "after_cancel_restore_git");
    cancel(&f, &run).await;
    entered(&gate).await;
    assert_eq!(f.td.git(&dir, &["rev-parse", "HEAD"]), e.input_sha.as_ref().unwrap().as_str());
    human(&f, sid).await;
    assert_eq!(f.td.ctx.sessions.get_summary(sid).await.unwrap().status, SessionStatus::Queued);
    gate.release.notify_one();
    human_turn(&f, sid, false).await;
    handle(&f, sid).release();
    human_turn(&f, sid, true).await;
    f.td.ctx.flows.wait_idle().await;
    assert_eq!(f.td.ctx.flows.maintenance_count(), 0);
    f.td.shutdown().await;
}

#[tokio::test]
async fn merge_terminal_transaction_holds_the_session_lock_against_send() {
    let f = Fx::new().await;
    let (run, dir) = conflict(&f, true, 0).await;
    let e = resolver(&f, &run).await;
    let sid = e.session_id.as_ref().unwrap();
    std::fs::write(dir.join("README.md"), "resolved\n").unwrap();
    f.td.git(&dir, &["add", "README.md"]);
    let gate = gate(&f, "merge_finish_locked");
    handle(&f, sid).release();
    entered(&gate).await;
    {
        let mut client = f.td.local_cli_client();
        let send = client.call::<SessionSendResult>(
            &f.td,
            methods::SESSION_SEND,
            json!({"session_id":sid,"message_id":"during-commit","content":"plain"}),
        );
        tokio::pin!(send);
        tokio::select! {
            result=&mut send=>panic!("send passed a locked merge transaction: {result:?}"),
            _=tokio::time::sleep(Duration::from_millis(25))=>{}
        }
        gate.release.notify_one();
        let _ = send.await;
    }
    wait(&f, &run, |r, _| r.status == FlowRunStatus::Done).await;
    let finished = f.td.ctx.store.flow_exec_get(&run, e.seq).await.unwrap().unwrap();
    assert_eq!(finished.status, FlowExecStatus::Ok);
    assert_eq!(finished.merge.unwrap().how, Some(FlowMergeHow::Agent));
    f.td.shutdown().await;
}

#[tokio::test]
async fn a_send_before_merge_terminal_check_keeps_the_execution_open_for_takeover() {
    let f = Fx::new().await;
    let (run, dir) = conflict(&f, true, 0).await;
    let e = resolver(&f, &run).await;
    let sid = e.session_id.as_ref().unwrap();
    std::fs::write(dir.join("README.md"), "resolved first\n").unwrap();
    f.td.git(&dir, &["add", "README.md"]);
    let gate = gate(&f, "before_merge_finish");
    handle(&f, sid).release();
    entered(&gate).await;
    human(&f, sid).await;
    gate.release.notify_one();
    wait(&f, &run, |r, _| r.pause.as_ref().is_some_and(|p| p.reason == FlowPauseReason::TakenOver)).await;
    human_turn(&f, sid, false).await;
    assert_eq!(f.td.ctx.store.flow_exec_get(&run, e.seq).await.unwrap().unwrap().status, FlowExecStatus::Running);
    std::fs::write(dir.join("README.md"), "resolved with the person\n").unwrap();
    f.td.git(&dir, &["add", "README.md"]);
    f.td.git(&dir, &["commit", "-qm", "human followup"]);
    handle(&f, sid).release();
    human_turn(&f, sid, true).await;
    let _: FlowRun = f.td.local_cli_client().call(&f.td, methods::FLOW_RUN_RESUME, json!({"id":run})).await.unwrap();
    wait(&f, &run, |r, _| r.status == FlowRunStatus::Done).await;
    let finished = f.td.ctx.store.flow_exec_get(&run, e.seq).await.unwrap().unwrap();
    assert_eq!(finished.merge.unwrap().how, Some(FlowMergeHow::Agent));
    assert_eq!(finished.output_sha.unwrap(), f.td.git(&dir, &["rev-parse", "HEAD"]));
    f.td.shutdown().await;
}

#[tokio::test]
async fn retry_on_another_branch_preserves_that_branch_and_the_partial_resolution() {
    let f = Fx::new().await;
    let (run, dir) = conflict(&f, false, 0).await;
    f.td.git(&dir, &["merge", "--abort"]);
    f.td.git(&dir, &["checkout", "-qb", "tmp"]);
    std::fs::write(dir.join("tmp.txt"), "commit on tmp\n").unwrap();
    f.td.git(&dir, &["add", "tmp.txt"]);
    f.td.git(&dir, &["commit", "-qm", "tmp progress"]);
    let sha = f.td.git(&dir, &["rev-parse", "HEAD"]);
    std::fs::write(dir.join("README.md"), "partial human resolution\n").unwrap();
    merge_resume(&f, &run, json!({"action":"agent","role":"w"})).await.unwrap();
    wait(&f, &run, |r, _| r.pause.as_ref().is_some_and(|p| p.reason == FlowPauseReason::GitState)).await;
    assert_eq!(f.td.git(&dir, &["branch", "--show-current"]), "tmp");
    assert_eq!(f.td.git(&dir, &["rev-parse", "HEAD"]), sha);
    assert_eq!(std::fs::read_to_string(dir.join("README.md")).unwrap(), "partial human resolution\n");
    f.td.shutdown().await;
}

async fn resume_without_lane_directory(action: &str, remove_branch: bool) {
    let f = Fx::new().await;
    // 次数用完后引擎给出的暂停，也必须支持人工解决和放弃。
    let (run, dir) = conflict(&f, true, 0).await;
    let e = resolver(&f, &run).await;
    handle(&f, e.session_id.as_ref().unwrap()).release();
    wait(&f, &run, |r, _| r.pause.as_ref().is_some_and(|p| p.reason == FlowPauseReason::MergeConflict)).await;
    let lane = f.td.ctx.store.flow_lanes(&run).await.unwrap().into_iter().find(|l| l.lane.no == 2).unwrap();
    let wt = f.td.ctx.store.get_worktree(lane.worktree_id.as_ref().unwrap()).await.unwrap().unwrap();
    std::fs::remove_dir_all(f.repo.join(&wt.rel_path)).unwrap();
    if remove_branch {
        f.td.git(&f.repo, &["update-ref", "-d", &format!("refs/heads/{}", wt.branch)]);
    }
    if action == "resolved" {
        std::fs::write(dir.join("README.md"), "human resolution\n").unwrap();
        f.td.git(&dir, &["add", "README.md"]);
    }
    merge_resume(&f, &run, json!({"action":action})).await.unwrap();
    wait(&f, &run, |r, _| r.status == FlowRunStatus::Done).await;
    assert_eq!(f.td.ctx.store.get_worktree(&wt.id).await.unwrap().unwrap().state, WorktreeState::Removed);
    assert!(!f.branches().contains(&wt.branch));
    let how = if action == "drop" { FlowMergeHow::Dropped } else { FlowMergeHow::Human };
    assert_eq!(execs(&f, &run).await.last().unwrap().exec.merge.as_ref().unwrap().how, Some(how));
    let audit = f.td.ctx.audit.query(None, None, 1000).await;
    assert!(audit.iter().any(|a| a.action == "flow.merge" && a.detail["how"] == json!(how)));
    if action == "drop" {
        assert!(!f
            .td
            .git(&f.repo, &["for-each-ref", "--format=%(refname)", &format!("refs/anycon/flows/{run}/lane-2")])
            .is_empty());
    }
    f.td.shutdown().await;
}

#[tokio::test]
async fn resolved_works_after_the_lane_directory_disappears() {
    resume_without_lane_directory("resolved", false).await;
}

#[tokio::test]
async fn drop_uses_the_last_saved_lane_commit_when_directory_and_branch_are_gone() {
    resume_without_lane_directory("drop", true).await;
}

#[tokio::test]
async fn retry_saves_partial_resolution_then_recreates_the_original_conflict() {
    let f = Fx::new().await;
    let (run, dir) = conflict(&f, true, 1).await;
    let first = resolver(&f, &run).await;
    std::fs::write(dir.join("partial.txt"), "save this attempt\n").unwrap();
    handle(&f, first.session_id.as_ref().unwrap()).release();
    wait(&f, &run, |_, es| {
        es.iter().any(|e| e.kind == FlowExecKind::Merge && e.exec.attempt == 2 && e.exec.session_id.is_some())
    })
    .await;
    assert!(!dir.join("partial.txt").exists());
    assert_eq!(
        f.td.git(&dir, &["show", &format!("refs/anycon/flows/{run}/{}:partial.txt", first.seq)]),
        "save this attempt"
    );
    assert!(std::fs::read_to_string(dir.join("README.md")).unwrap().contains("<<<<<<< "));
    let next = resolver(&f, &run).await;
    handle(&f, next.session_id.as_ref().unwrap()).release();
    wait(&f, &run, |r, _| r.pause.as_ref().is_some_and(|p| p.reason == FlowPauseReason::MergeConflict)).await;
    merge_resume(&f, &run, json!({"action":"drop"})).await.unwrap();
    wait(&f, &run, |r, _| r.status == FlowRunStatus::Done).await;
    f.td.shutdown().await;
}

#[tokio::test]
async fn a_failed_resolver_creation_counts_once_and_agent_resume_retries_the_merge_position() {
    let f = Fx::new().await;
    let mut body = branches(vec![agent("a")], vec![agent("b")]);
    body[0]["resolve"] = json!({"role":"w","prompt":"RESOLVE hold"});
    let run = start(&f, body, 3).await;
    running(&f, &run, 1).await;
    running(&f, &run, 2).await;
    let mut roles = f.td.ctx.store.flow_run_get(&run).await.unwrap().unwrap().roles;
    let original = roles.clone();
    roles.get_mut("w").unwrap().agent = "not-installed".into();
    sqlx::query("UPDATE flow_runs SET roles=? WHERE id=?")
        .bind(serde_json::to_string(&roles).unwrap())
        .bind(&run)
        .execute(f.td.ctx.store.pool())
        .await
        .unwrap();
    finish(&f, &run, 1, Some(("README.md", "left\n"))).await;
    finish(&f, &run, 2, Some(("README.md", "right\n"))).await;
    let paused =
        wait(&f, &run, |r, _| r.pause.as_ref().is_some_and(|p| p.reason == FlowPauseReason::MergeConflict)).await;
    assert_eq!(paused.dispatches, 3);
    let failed = execs(&f, &run).await.pop().unwrap().exec;
    assert!(failed.session_id.is_none());
    assert_eq!(failed.status, FlowExecStatus::Failed);
    assert_eq!(f.td.ctx.store.flow_dispatches_since(0).await.unwrap(), 3);
    let audit = f.td.ctx.audit.query(None, None, 1000).await;
    assert_eq!(audit.iter().filter(|a| a.action == "flow.dispatch" && a.detail["merge"] == true).count(), 1);
    sqlx::query("UPDATE flow_runs SET roles=? WHERE id=?")
        .bind(serde_json::to_string(&original).unwrap())
        .bind(&run)
        .execute(f.td.ctx.store.pool())
        .await
        .unwrap();
    merge_resume(&f, &run, json!({"action":"agent","role":"w"})).await.unwrap();
    let e = resolver(&f, &run).await;
    assert_eq!(e.attempt, 2);
    let dir = run_dir(&f, &run).await;
    std::fs::write(dir.join("README.md"), "resolved\n").unwrap();
    f.td.git(&dir, &["add", "README.md"]);
    handle(&f, e.session_id.as_ref().unwrap()).release();
    assert_eq!(wait(&f, &run, |r, _| r.status == FlowRunStatus::Done).await.dispatches, 4);
    f.td.shutdown().await;
}

async fn pending_resolver(f: &Fx) -> (String, FlowExec, PathBuf) {
    let mut body = branches(vec![agent("a")], vec![agent("b")]);
    body[0]["resolve"] = json!({"role":"w","prompt":"RESOLVE hold"});
    let run = start(f, body, 3).await;
    running(f, &run, 1).await;
    running(f, &run, 2).await;
    sqlx::query("UPDATE flow_runs SET limits=json_set(limits,'$.max_dispatches',2) WHERE id=?")
        .bind(&run)
        .execute(f.td.ctx.store.pool())
        .await
        .unwrap();
    finish(f, &run, 1, Some(("README.md", "left\n"))).await;
    finish(f, &run, 2, Some(("README.md", "right\n"))).await;
    wait(f, &run, |r, _| r.pause.as_ref().is_some_and(|p| p.reason == FlowPauseReason::Limit)).await;
    let e = execs(f, &run).await.pop().unwrap().exec;
    assert!(e.session_id.is_none() && !e.merge.as_ref().unwrap().conflicts.is_empty());
    let dir = run_dir(f, &run).await;
    (run, e, dir)
}

#[tokio::test]
async fn restarting_a_pending_resolver_after_abort_marks_merging_and_retries_from_input() {
    let mut f = Fx::new().await;
    let (run, first, dir) = pending_resolver(&f).await;
    f.td.git(&dir, &["merge", "--abort"]);
    f.td.restart().await;
    f.td.ctx.flows.hooks.retry_ms.store(10, Ordering::SeqCst);
    wait(&f, &run, |_, es| {
        es.iter().any(|e| e.exec.seq == first.seq && e.exec.error.as_ref().is_some_and(|e| e.code == "interrupted"))
    })
    .await;
    assert_eq!(f.td.ctx.store.flow_lanes(&run).await.unwrap()[1].lane.status, FlowLaneStatus::Merging);
    let _: FlowRun =
        f.td.local_cli_client()
            .call(&f.td, methods::FLOW_RUN_RESUME, json!({"id":run,"limits":{"max_dispatches":3}}))
            .await
            .unwrap();
    let next = resolver(&f, &run).await;
    assert_eq!(next.attempt, 2);
    assert_eq!(next.input_sha, first.input_sha);
    std::fs::write(dir.join("README.md"), "resolved\n").unwrap();
    f.td.git(&dir, &["add", "README.md"]);
    handle(&f, next.session_id.as_ref().unwrap()).release();
    wait(&f, &run, |r, _| r.status == FlowRunStatus::Done).await;
    f.td.shutdown().await;
}

#[tokio::test]
async fn a_pending_resolver_with_no_parent_record_pauses_worktree() {
    let f = Fx::new().await;
    let (run, _, _) = pending_resolver(&f).await;
    let base = f.td.ctx.store.flow_run_base(&run).await.unwrap().unwrap();
    sqlx::query("DELETE FROM worktrees WHERE id=?")
        .bind(base.worktree_id.unwrap())
        .execute(f.td.ctx.store.pool())
        .await
        .unwrap();
    let _: FlowRun =
        f.td.local_cli_client()
            .call(&f.td, methods::FLOW_RUN_RESUME, json!({"id":run,"limits":{"max_dispatches":3}}))
            .await
            .unwrap();
    wait(&f, &run, |r, _| r.pause.as_ref().is_some_and(|p| p.reason == FlowPauseReason::Worktree)).await;
    f.td.ctx.flows.wait_idle().await;
    f.td.shutdown().await;
}

#[tokio::test]
async fn startup_restores_a_cancelled_conflict_whose_maintenance_never_started() {
    let mut f = Fx::new().await;
    let (run, dir) = conflict(&f, false, 0).await;
    let e = execs(&f, &run).await.pop().unwrap().exec;
    f.td.ctx.flows.hooks.no_passes.store(true, Ordering::SeqCst);
    f.td.ctx.flows.wait_idle().await;
    let mut tx = f.td.ctx.store.pool().begin().await.unwrap();
    anycon_daemon::flows::run_store::flow_run_cancel_on(&mut tx, &run, f.td.ctx.judge.clock().now()).await.unwrap();
    tx.commit().await.unwrap();
    f.td.restart().await;
    assert!(
        eventually(T, || async {
            f.td.ctx.store.flow_run_overrides(&run).await.unwrap().unwrap().cancel_handled.contains(&e.seq)
        })
        .await
    );
    assert_eq!(f.td.git(&dir, &["rev-parse", "HEAD"]), e.input_sha.unwrap());
    assert!(f
        .td
        .git(&f.repo, &["for-each-ref", "--format=%(refname)", &format!("refs/anycon/flows/{run}/{}", e.seq)])
        .contains(&format!("/{run}/")));
    f.td.ctx.flows.wait_idle().await;
    assert_eq!(f.td.ctx.flows.maintenance_count(), 0);
    f.td.shutdown().await;
}

#[tokio::test]
async fn cancellation_restores_a_merge_before_its_resolver_can_open() {
    let f = Fx::new().await;
    let (run, e, dir) = pending_resolver(&f).await;
    cancel(&f, &run).await;
    f.td.ctx.flows.wait_idle().await;
    assert_eq!(f.td.git(&dir, &["rev-parse", "HEAD"]), e.input_sha.unwrap());
    assert_eq!(f.td.git(&dir, &["status", "--porcelain"]), "");
    assert!(f.td.ctx.store.flow_run_overrides(&run).await.unwrap().unwrap().cancel_handled.contains(&e.seq));
    f.td.shutdown().await;
}

#[tokio::test]
async fn a_self_commit_without_the_lane_commit_is_unresolved() {
    let f = Fx::new().await;
    let (run, dir) = conflict(&f, true, 0).await;
    let e = resolver(&f, &run).await;
    f.td.git(&dir, &["merge", "--abort"]);
    std::fs::write(dir.join("README.md"), "a replacement without the lane history\n").unwrap();
    f.td.git(&dir, &["add", "README.md"]);
    f.td.git(&dir, &["commit", "-qm", "replacement"]);
    handle(&f, e.session_id.as_ref().unwrap()).release();
    let paused =
        wait(&f, &run, |r, _| r.pause.as_ref().is_some_and(|p| p.reason == FlowPauseReason::MergeConflict)).await;
    assert_eq!(paused.pause.unwrap().detail.as_deref(), Some("unresolved"));
    f.td.shutdown().await;
}

#[tokio::test]
async fn a_nested_resolver_uses_the_outer_lane_worktree_and_merges_back_to_the_root() {
    let f = Fx::new().await;
    let inner = json!({"kind":"parallel","id":"inner","resolve":{"role":"w","prompt":"RESOLVE hold"},"branches":[{"body":[agent("a")]},{"body":[agent("b")]}]});
    let run = start(&f, branches(vec![inner], vec![agent("c")]), 4).await;
    wait(&f, &run, |_, es| es.iter().filter(|e| e.exec.session_id.is_some()).count() == 3).await;
    let lanes = f.td.ctx.store.flow_lanes(&run).await.unwrap();
    let a = lanes.iter().find(|l| l.lane.node == "inner" && l.lane.index == 1).unwrap().lane.no;
    let b = lanes.iter().find(|l| l.lane.node == "inner" && l.lane.index == 2).unwrap().lane.no;
    finish(&f, &run, a, Some(("README.md", "inner left\n"))).await;
    finish(&f, &run, b, Some(("README.md", "inner right\n"))).await;
    let e = resolver(&f, &run).await;
    assert_eq!(e.node, "inner");
    assert_eq!(e.lane, Some(1));
    let parent = f.td.ctx.store.flow_lanes(&run).await.unwrap().into_iter().find(|l| l.lane.no == 1).unwrap();
    let row = f.td.ctx.store.get_worktree(parent.worktree_id.as_ref().unwrap()).await.unwrap().unwrap();
    let dir = f.repo.join(row.rel_path);
    let sid = e.session_id.as_ref().unwrap();
    assert_eq!(f.td.fake.spawns.lock().unwrap().iter().find(|s| s.session_id == *sid).unwrap().cwd, dir);
    std::fs::write(dir.join("README.md"), "nested resolution\n").unwrap();
    f.td.git(&dir, &["add", "README.md"]);
    handle(&f, sid).release();
    finish(&f, &run, 2, Some(("c.txt", "outer right\n"))).await;
    wait(&f, &run, |r, _| r.status == FlowRunStatus::Done).await;
    assert_eq!(std::fs::read_to_string(run_dir(&f, &run).await.join("README.md")).unwrap(), "nested resolution\n");
    f.td.shutdown().await;
}

#[tokio::test]
async fn a_counted_resolver_reopens_at_the_run_and_daily_limits_after_restart() {
    let mut f = Fx::new().await;
    let mut body = branches(vec![agent("a")], vec![agent("b")]);
    body[0]["resolve"] = json!({"role":"w","prompt":"RESOLVE hold"});
    let run = start(&f, body, 3).await;
    running(&f, &run, 1).await;
    running(&f, &run, 2).await;
    let _: FlowConfigGetResult =
        f.td.local_cli_client().call(&f.td, methods::FLOW_CONFIG_SET, json!({"daily_dispatches":3})).await.unwrap();
    sqlx::query("UPDATE flow_runs SET limits=json_set(limits,'$.max_dispatches',3) WHERE id=?")
        .bind(&run)
        .execute(f.td.ctx.store.pool())
        .await
        .unwrap();
    f.td.ctx.flows.hooks.stop_after_merge_dispatch.store(true, Ordering::SeqCst);
    finish(&f, &run, 1, Some(("README.md", "left\n"))).await;
    finish(&f, &run, 2, Some(("README.md", "right\n"))).await;
    let pending = wait(&f, &run, |r, es| {
        r.dispatches == 3
            && es.iter().any(|e| {
                e.kind == FlowExecKind::Merge
                    && !e.exec.merge.as_ref().unwrap().conflicts.is_empty()
                    && e.exec.session_id.is_none()
            })
    })
    .await;
    assert_eq!(pending.status, FlowRunStatus::Running);
    let first = execs(&f, &run).await.pop().unwrap().exec;
    assert!(f.td.ctx.store.flow_run_overrides(&run).await.unwrap().unwrap().merge_dispatches.contains(&first.seq));
    f.td.restart().await;
    f.td.ctx.flows.hooks.retry_ms.store(10, Ordering::SeqCst);
    let e = resolver(&f, &run).await;
    assert_eq!(e.seq, first.seq);
    let current = f.td.ctx.store.flow_run_get(&run).await.unwrap().unwrap();
    assert_eq!(current.status, FlowRunStatus::Running);
    assert_eq!(current.dispatches, 3);
    assert_eq!(f.td.ctx.store.flow_dispatches_since(0).await.unwrap(), 3);
    let dir = run_dir(&f, &run).await;
    std::fs::write(dir.join("README.md"), "resolved\n").unwrap();
    f.td.git(&dir, &["add", "README.md"]);
    handle(&f, e.session_id.as_ref().unwrap()).release();
    wait(&f, &run, |r, _| r.status == FlowRunStatus::Done).await;
    f.td.shutdown().await;
}

#[tokio::test]
async fn resolver_error_can_switch_role_without_overriding_the_next_merge_position() {
    let f = Fx::new().await;
    let first = Arc::new(std::sync::atomic::AtomicBool::new(true));
    f.td.fake.set_responder(Some(Arc::new(move |r: &FakeRequest| {
        (r.content.contains("Merging part 2") && first.swap(false, Ordering::SeqCst)).then(|| FakeReply {
            error: Some(("turn_limit".into(), None)),
            end: TurnDoneReason::Error,
            ..Default::default()
        })
    })));
    let mut body = branches(vec![agent("a")], vec![agent("b")]);
    body[0]["branches"].as_array_mut().unwrap().push(json!({"body":[agent("c")]}));
    body[0]["resolve"] = json!({"role":"w","prompt":"RESOLVE hold"});
    let run = start_with_roles(&f, body, 4, &["w", "backup"]).await;
    running(&f, &run, 3).await;
    finish(&f, &run, 1, Some(("README.md", "one\n"))).await;
    finish(&f, &run, 2, Some(("README.md", "two\n"))).await;
    let paused =
        wait(&f, &run, |r, _| r.pause.as_ref().is_some_and(|p| p.reason == FlowPauseReason::MergeConflict)).await;
    assert_eq!(paused.pause.unwrap().detail.as_deref(), Some("turn_limit"));
    assert_eq!(paused.lanes.iter().find(|l| l.no == 2).unwrap().status, FlowLaneStatus::Conflict);
    merge_resume(&f, &run, json!({"action":"agent","role":"backup"})).await.unwrap();
    let second = resolver(&f, &run).await;
    assert_eq!(second.merge.as_ref().unwrap().index, 2);
    let dir = run_dir(&f, &run).await;
    std::fs::write(dir.join("README.md"), "one and two\n").unwrap();
    f.td.git(&dir, &["add", "README.md"]);
    handle(&f, second.session_id.as_ref().unwrap()).release();
    wait(&f, &run, |_, es| es.iter().any(|e| e.exec.seq == second.seq && e.exec.status == FlowExecStatus::Ok)).await;
    finish(&f, &run, 3, Some(("README.md", "three\n"))).await;
    let third = resolver(&f, &run).await;
    assert_eq!(third.merge.as_ref().unwrap().index, 3);
    f.td.ctx.flows.wait_idle().await;
    let audit = f.td.ctx.audit.query(None, None, 1000).await;
    assert!(audit
        .iter()
        .any(|e| e.action == "flow.dispatch" && e.detail["seq"] == second.seq && e.detail["role"] == "backup"));
    assert!(audit
        .iter()
        .any(|e| e.action == "flow.dispatch" && e.detail["seq"] == third.seq && e.detail["role"] == "w"));
    std::fs::write(dir.join("README.md"), "all three\n").unwrap();
    f.td.git(&dir, &["add", "README.md"]);
    handle(&f, third.session_id.as_ref().unwrap()).release();
    wait(&f, &run, |r, _| r.status == FlowRunStatus::Done).await;
    f.td.shutdown().await;
}

#[tokio::test]
async fn interrupting_the_same_clean_merge_twice_pauses_error_and_plain_resume_retries_it() {
    use anycon_daemon::flows::sched::FlowBoot;
    let mut f = Fx::new().await;
    let run = start(&f, branches(vec![agent("a")], vec![agent("b")]), 3).await;
    running(&f, &run, 2).await;
    f.td.ctx.flows.hooks.stop_after_merge_git.store(true, Ordering::SeqCst);
    finish(&f, &run, 1, Some(("a.txt", "a\n"))).await;
    wait(&f, &run, |_, es| es.iter().any(|e| e.kind == FlowExecKind::Merge)).await;
    f.td.ctx.flows.wait_idle().await;
    f.td.set_flow_boot(FlowBoot { no_passes: true, pass: None });
    f.td.restart().await;
    f.td.ctx.flows.hooks.retry_ms.store(10, Ordering::SeqCst);
    let stop = gate(&f, "after_merge_git");
    f.td.ctx.flows.hooks.no_passes.store(false, Ordering::SeqCst);
    entered(&stop).await;
    f.td.ctx.flows.hooks.stop_after_merge_git.store(true, Ordering::SeqCst);
    stop.release.notify_one();
    f.td.ctx.flows.wait_idle().await;
    f.td.restart().await;
    f.td.ctx.flows.hooks.retry_ms.store(10, Ordering::SeqCst);
    f.td.ctx.flows.hooks.no_passes.store(false, Ordering::SeqCst);
    let paused = wait(&f, &run, |r, _| r.pause.as_ref().is_some_and(|p| p.reason == FlowPauseReason::Error)).await;
    assert_eq!(paused.pause.unwrap().detail.as_deref(), Some("interrupted"));
    assert_eq!(f.td.ctx.store.flow_lanes(&run).await.unwrap()[0].lane.status, FlowLaneStatus::Merging);
    assert_eq!(
        execs(&f, &run)
            .await
            .iter()
            .filter(|e| e.kind == FlowExecKind::Merge && e.exec.error.as_ref().is_some_and(|e| e.code == "interrupted"))
            .count(),
        2
    );
    let _: FlowRun = f.td.local_cli_client().call(&f.td, methods::FLOW_RUN_RESUME, json!({"id":run})).await.unwrap();
    finish(&f, &run, 2, Some(("b.txt", "b\n"))).await;
    wait(&f, &run, |r, _| r.status == FlowRunStatus::Done).await;
    f.td.shutdown().await;
}

#[cfg(unix)]
#[tokio::test]
async fn waking_terminal_runs_after_maintenance_is_pruned_does_not_recheck_git_refs() {
    let f = Fx::new().await;
    {
        let mut a = agent("a");
        a["changes"] = json!("discard");
        let mut b = agent("b");
        b["changes"] = json!("discard");
        let body = branches(vec![a], vec![b]);
        let run = start(&f, body, 3).await;
        finish(&f, &run, 1, None).await;
        finish(&f, &run, 2, None).await;
        wait(&f, &run, |r, _| r.status == FlowRunStatus::Done).await;
        f.td.ctx.flows.wait_idle().await;
        let ov = f.td.ctx.store.flow_run_overrides(&run).await.unwrap().unwrap();
        assert!(ov.refs_cleaned);
        assert_eq!(f.td.ctx.flows.maintenance_count(), 0);
        f.td.fail_git(&["*for-each-ref*"]);
        let before = f.td.git_hits();
        for _ in 0..3 {
            let passes = f.td.ctx.flows.hooks.passes.load(Ordering::SeqCst);
            f.td.ctx.sessions.flow_signal().wake(&run);
            assert!(eventually(T, || async { f.td.ctx.flows.hooks.passes.load(Ordering::SeqCst) > passes }).await);
            f.td.ctx.flows.wait_idle().await;
        }
        assert_eq!(f.td.git_hits(), before);
        assert_eq!(f.td.ctx.flows.maintenance_count(), 0);
        f.td.fail_git(&[]);
    }
    f.td.shutdown().await;
}

#[tokio::test]
async fn a_cancelled_conflict_is_not_captured_or_queued_again_after_maintenance_is_pruned() {
    let f = Fx::new().await;
    let (run, dir) = conflict(&f, false, 0).await;
    let e = execs(&f, &run).await.pop().unwrap().exec;
    assert!(!e.merge.as_ref().unwrap().conflicts.is_empty());
    assert!(f.td.git(&dir, &["rev-parse", "--verify", "MERGE_HEAD"]).len() > 10);
    cancel(&f, &run).await;
    f.td.ctx.flows.wait_idle().await;
    let ov = f.td.ctx.store.flow_run_overrides(&run).await.unwrap().unwrap();
    assert!(ov.cancel_complete && ov.cancel_handled.contains(&e.seq));
    assert_eq!(f.td.ctx.flows.maintenance_count(), 0);
    let captures = f.td.ctx.flows.hooks.cancel_captures.load(Ordering::SeqCst);
    let tasks = f.td.ctx.flows.hooks.cancel_tasks.load(Ordering::SeqCst);
    // RPC 和调度器可同时读初始现场，但只有一方安排恢复；完成后的唤醒不能再捕获。
    assert!(captures >= 1);
    assert_eq!(tasks, 1);
    std::fs::write(dir.join("README.md"), "new human work after cancellation\n").unwrap();
    for _ in 0..3 {
        let passes = f.td.ctx.flows.hooks.passes.load(Ordering::SeqCst);
        f.td.ctx.sessions.flow_signal().wake(&run);
        assert!(eventually(T, || async { f.td.ctx.flows.hooks.passes.load(Ordering::SeqCst) > passes }).await);
        f.td.ctx.flows.wait_idle().await;
    }
    assert_eq!(f.td.ctx.flows.hooks.cancel_captures.load(Ordering::SeqCst), captures);
    assert_eq!(f.td.ctx.flows.hooks.cancel_tasks.load(Ordering::SeqCst), tasks);
    assert_eq!(std::fs::read_to_string(dir.join("README.md")).unwrap(), "new human work after cancellation\n");
    assert_eq!(f.td.ctx.flows.maintenance_count(), 0);
    f.td.shutdown().await;
}

#[tokio::test]
async fn interrupting_resolver_sessions_twice_pauses_merge_conflict_and_can_switch_role() {
    let mut f = Fx::new().await;
    let mut body = branches(vec![agent("a")], vec![agent("b")]);
    body[0]["resolve"] = json!({"role":"w","prompt":"RESOLVE hold","retries":0});
    let run = start_with_roles(&f, body, 3, &["w", "backup"]).await;
    running(&f, &run, 2).await;
    finish(&f, &run, 1, Some(("README.md", "left\n"))).await;
    finish(&f, &run, 2, Some(("README.md", "right\n"))).await;
    let first = resolver(&f, &run).await;
    f.td.restart().await;
    f.td.ctx.flows.hooks.retry_ms.store(10, Ordering::SeqCst);
    wait(&f, &run, |_, es| {
        es.iter().any(|e| e.kind == FlowExecKind::Merge && e.exec.attempt == 2 && e.exec.session_id.is_some())
    })
    .await;
    let second = resolver(&f, &run).await;
    assert_ne!(second.seq, first.seq);
    f.td.restart().await;
    f.td.ctx.flows.hooks.retry_ms.store(10, Ordering::SeqCst);
    let paused =
        wait(&f, &run, |r, _| r.pause.as_ref().is_some_and(|p| p.reason == FlowPauseReason::MergeConflict)).await;
    assert_eq!(paused.pause.unwrap().detail.as_deref(), Some("interrupted"));
    assert_eq!(paused.lanes.iter().find(|l| l.no == 2).unwrap().status, FlowLaneStatus::Conflict);
    assert_eq!(
        execs(&f, &run)
            .await
            .iter()
            .filter(|e| e.kind == FlowExecKind::Merge
                && e.exec.session_id.is_some()
                && e.exec.error.as_ref().is_some_and(|e| e.code == "interrupted"))
            .count(),
        2
    );
    merge_resume(&f, &run, json!({"action":"agent","role":"backup"})).await.unwrap();
    let third = resolver(&f, &run).await;
    assert_eq!(third.attempt, 3);
    f.td.ctx.flows.wait_idle().await;
    let audit = f.td.ctx.audit.query(None, None, 1000).await;
    assert!(audit
        .iter()
        .any(|a| a.action == "flow.dispatch" && a.detail["seq"] == third.seq && a.detail["role"] == "backup"));
    let dir = run_dir(&f, &run).await;
    std::fs::write(dir.join("README.md"), "resolved after interruptions\n").unwrap();
    f.td.git(&dir, &["add", "README.md"]);
    handle(&f, third.session_id.as_ref().unwrap()).release();
    wait(&f, &run, |r, _| r.status == FlowRunStatus::Done).await;
    f.td.shutdown().await;
}

#[tokio::test]
async fn cancellation_reading_invalid_overrides_does_not_start_or_mark_maintenance() {
    let f = Fx::new().await;
    let (run, dir) = conflict(&f, false, 0).await;
    f.td.ctx.flows.hooks.no_passes.store(true, Ordering::SeqCst);
    f.td.ctx.flows.wait_idle().await;
    sqlx::query("UPDATE flow_runs SET overrides='not-json' WHERE id=?")
        .bind(&run)
        .execute(f.td.ctx.store.pool())
        .await
        .unwrap();
    cancel(&f, &run).await;
    assert_eq!(f.td.ctx.flows.hooks.cancel_captures.load(Ordering::SeqCst), 0);
    assert_eq!(f.td.ctx.flows.hooks.cancel_tasks.load(Ordering::SeqCst), 0);
    let raw: String = sqlx::query_scalar("SELECT overrides FROM flow_runs WHERE id=?")
        .bind(&run)
        .fetch_one(f.td.ctx.store.pool())
        .await
        .unwrap();
    assert_eq!(raw, "not-json");
    assert!(f.td.git(&dir, &["rev-parse", "--verify", "MERGE_HEAD"]).len() > 10);
    sqlx::query("UPDATE flow_runs SET overrides='{}' WHERE id=?")
        .bind(&run)
        .execute(f.td.ctx.store.pool())
        .await
        .unwrap();
    f.td.ctx.flows.hooks.no_passes.store(false, Ordering::SeqCst);
    f.td.ctx.sessions.flow_signal().wake(&run);
    assert!(
        eventually(T, || async { f.td.ctx.store.flow_run_overrides(&run).await.unwrap().unwrap().cancel_complete })
            .await
    );
    f.td.ctx.flows.wait_idle().await;
    assert_eq!(f.td.ctx.flows.hooks.cancel_tasks.load(Ordering::SeqCst), 1);
    f.td.shutdown().await;
}

#[tokio::test]
async fn a_cancel_worktree_read_error_is_retried_without_marking_the_merge_handled() {
    let f = Fx::new().await;
    let (run, dir) = conflict(&f, false, 0).await;
    f.td.ctx.flows.hooks.no_passes.store(true, Ordering::SeqCst);
    f.td.ctx.flows.wait_idle().await;
    let base = f.td.ctx.store.flow_run_base(&run).await.unwrap().unwrap();
    let row = f.td.ctx.store.get_worktree(base.worktree_id.as_ref().unwrap()).await.unwrap().unwrap();
    let stop = gate(&f, "before_cancel_capture_worktree");
    {
        let mut client = f.td.local_cli_client();
        let pending = client.call::<FlowRun>(&f.td, methods::FLOW_RUN_CANCEL, json!({"id":run}));
        tokio::pin!(pending);
        tokio::select! {
            result=&mut pending=>panic!("cancel did not reach capture gate: {result:?}"),
            _=entered(&stop)=>{}
        }
        sqlx::query("UPDATE worktrees SET dev='temporary-read-error' WHERE id=?")
            .bind(&row.id)
            .execute(f.td.ctx.store.pool())
            .await
            .unwrap();
        stop.release.notify_one();
        pending.await.unwrap();
    }
    assert_eq!(f.td.ctx.flows.hooks.cancel_tasks.load(Ordering::SeqCst), 0);
    let ov = f.td.ctx.store.flow_run_overrides(&run).await.unwrap().unwrap();
    assert!(ov.cancel_handled.is_empty() && !ov.cancel_complete);
    assert!(f.td.git(&dir, &["rev-parse", "--verify", "MERGE_HEAD"]).len() > 10);
    sqlx::query("UPDATE worktrees SET dev=? WHERE id=?")
        .bind(row.identity.map(|(dev, _)| dev as i64))
        .bind(&row.id)
        .execute(f.td.ctx.store.pool())
        .await
        .unwrap();
    f.td.ctx.flows.hooks.no_passes.store(false, Ordering::SeqCst);
    f.td.ctx.sessions.flow_signal().wake(&run);
    assert!(
        eventually(T, || async { f.td.ctx.store.flow_run_overrides(&run).await.unwrap().unwrap().cancel_complete })
            .await
    );
    f.td.ctx.flows.wait_idle().await;
    assert_eq!(f.td.ctx.flows.hooks.cancel_tasks.load(Ordering::SeqCst), 1);
    f.td.shutdown().await;
}
