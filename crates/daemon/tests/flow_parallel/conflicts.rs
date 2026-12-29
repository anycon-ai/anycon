//! 合并冲突的 agent 收尾、人工恢复、取消与重启。

use super::*;
use std::time::Duration;

pub(super) async fn conflict(f: &Fx, resolve: bool, retries: u32) -> (String, PathBuf) {
    let mut body = branches(vec![agent("a")], vec![agent("b")]);
    if resolve {
        body[0]["resolve"] = json!({"role":"w","prompt":"RESOLVE hold","retries":retries});
    }
    let run = start(f, body, 3).await;
    running(f, &run, 2).await;
    finish(f, &run, 1, Some(("README.md", "left\n"))).await;
    finish(f, &run, 2, Some(("README.md", "right\n"))).await;
    wait(f, &run, |r, es| {
        if resolve {
            es.iter().any(|e| e.exec.merge.as_ref().is_some_and(|m| m.index == 2) && e.exec.session_id.is_some())
        } else {
            r.pause.as_ref().is_some_and(|p| p.reason == FlowPauseReason::MergeConflict)
        }
    })
    .await;
    let dir = run_dir(f, &run).await;
    (run, dir)
}

pub(super) async fn resolver(f: &Fx, run: &str) -> FlowExec {
    wait(f, run, |_, es| {
        es.iter().any(|e| {
            e.kind == FlowExecKind::Merge && e.exec.status == FlowExecStatus::Running && e.exec.session_id.is_some()
        })
    })
    .await;
    let exec = execs(f, run)
        .await
        .into_iter()
        .rev()
        .find(|e| {
            e.kind == FlowExecKind::Merge && e.exec.status == FlowExecStatus::Running && e.exec.session_id.is_some()
        })
        .unwrap()
        .exec;
    f.wait_turn_delivered(exec.session_id.as_ref().unwrap()).await;
    exec
}

pub(super) async fn merge_resume(f: &Fx, run: &str, merge: Value) -> Result<FlowRun, RpcError> {
    f.td.local_cli_client().call(&f.td, methods::FLOW_RUN_RESUME, json!({"id":run,"merge":merge})).await
}

#[tokio::test]
async fn resolver_stages_and_daemon_commits_with_audits_capacity_and_finish_notice() {
    let f = Fx::new().await;
    let notices = Arc::new(anycon_daemon::notify::testing::Recorder::default());
    f.td.ctx.notifier.set_out(notices.clone());
    let (run, dir) = conflict(&f, true, 0).await;
    let e = resolver(&f, &run).await;
    let sid = e.session_id.as_ref().unwrap();
    let spawn = f.td.fake.spawns.lock().unwrap().iter().find(|s| s.session_id == *sid).unwrap().clone();
    assert_eq!(spawn.cwd, dir);
    let summary = f.td.ctx.sessions.get_summary(sid).await.unwrap();
    assert!(summary.title.contains("merge #2"));
    assert_eq!(summary.flow_run.unwrap().node, "p");
    let (message, _) =
        f.td.ctx
            .store
            .user_message_first(sid, &anycon_daemon::flows::engine::exec_message_id(&run, e.seq))
            .await
            .unwrap()
            .unwrap();
    assert!(message.contains("\n> README.md\nEnd of files."));
    assert!(message.contains("Merging part 2"));
    assert!(!message.contains("Leave your changes in the working tree"));
    assert_eq!(f.td.ctx.store.flow_active_sessions().await.unwrap(), 1);
    assert_eq!(f.td.ctx.store.flow_dispatches_since(0).await.unwrap(), 3);
    std::fs::write(dir.join("README.md"), "both sides\n").unwrap();
    f.td.git(&dir, &["add", "README.md"]);
    handle(&f, sid).release();
    let done = wait(&f, &run, |r, _| r.status == FlowRunStatus::Done).await;
    assert_eq!(done.dispatches, 3);
    let merged = f.td.ctx.store.flow_exec_get(&run, e.seq).await.unwrap().unwrap();
    assert_eq!(merged.merge.unwrap().how, Some(FlowMergeHow::Agent));
    super::assert_no_results(&f, &run).await;
    assert!(
        eventually(T, || async {
            notices
                .0
                .lock()
                .unwrap()
                .iter()
                .any(|n| n.category == NotifyCategory::TurnFinished && n.session_id.as_deref() == Some(sid))
        })
        .await
    );
    let audit = f.td.ctx.audit.query(None, None, 1000).await;
    assert!(audit.iter().any(|a| a.action == "flow.dispatch" && a.detail["seq"] == e.seq && a.detail["merge"] == true));
    assert!(audit.iter().any(|a| a.action == "flow.merge" && a.detail["how"] == "agent" && a.detail["conflicts"] == 1));
    f.td.shutdown().await;
}

#[tokio::test]
async fn an_agent_committed_merge_is_accepted() {
    let f = Fx::new().await;
    let (run, dir) = conflict(&f, true, 0).await;
    let e = resolver(&f, &run).await;
    std::fs::write(dir.join("README.md"), "resolved\n").unwrap();
    f.td.git(&dir, &["add", "README.md"]);
    f.td.git(&dir, &["commit", "-m", "agent merge"]);
    let sha = f.td.git(&dir, &["rev-parse", "HEAD"]);
    handle(&f, e.session_id.as_ref().unwrap()).release();
    wait(&f, &run, |r, _| r.status == FlowRunStatus::Done).await;
    assert_eq!(f.td.ctx.store.flow_exec_get(&run, e.seq).await.unwrap().unwrap().output_sha, Some(sha));
    f.td.shutdown().await;
}

#[tokio::test]
async fn the_resolver_gets_the_text_the_run_started_with() {
    let f = Fx::new().await;
    let mut body = branches(vec![agent("a")], vec![agent("b")]);
    body[0]["resolve"] = json!({"role":"w","prompt":"RESOLVE hold","retries":0});
    let run = start(&f, body, 3).await;
    running(&f, &run, 2).await;
    // 当作返工运行：解决冲突的会话开出来之前写上这一列
    sqlx::query("UPDATE flow_runs SET rework = ? WHERE id = ?")
        .bind(json!({"run_id":uuid::Uuid::new_v4().to_string(),"sha":"0".repeat(40),"origin_sha":"0".repeat(40),"note":"Keep both sides  \n"}).to_string())
        .bind(&run)
        .execute(f.td.ctx.store.pool())
        .await
        .unwrap();
    let todo = f.td.ctx.store.flow_run_get(&run).await.unwrap().unwrap().todo_id;
    let _: Todo =
        f.td.local_cli_client()
            .call(&f.td, methods::TODO_UPDATE, json!({"id":todo,"title":"Edited title","body":"Edited body"}))
            .await
            .unwrap();
    finish(&f, &run, 1, Some(("README.md", "left\n"))).await;
    finish(&f, &run, 2, Some(("README.md", "right\n"))).await;
    let e = resolver(&f, &run).await;
    let sid = e.session_id.as_ref().unwrap();
    let (message, _) =
        f.td.ctx
            .store
            .user_message_first(sid, &anycon_daemon::flows::engine::exec_message_id(&run, e.seq))
            .await
            .unwrap()
            .unwrap();
    assert!(
        message.contains(
            "your step is one part of it):\nParallel\n\nParallel body\n\nRequested changes (written by the user after \
             reviewing the previous result; this run's branch starts from that result):\nKeep both sides\n\nThis run's \
             branch started at commit "
        ),
        "{message}"
    );
    assert!(!message.contains("Edited"), "{message}");
    handle(&f, sid).release();
}

#[tokio::test]
async fn unresolved_conflicts_retry_from_the_original_input_then_pause() {
    let f = Fx::new().await;
    let (run, dir) = conflict(&f, true, 1).await;
    let first = resolver(&f, &run).await;
    // 未暂存的冲突不能成功；重来之后 git 应重新制造相同的冲突。
    handle(&f, first.session_id.as_ref().unwrap()).release();
    wait(&f, &run, |_, es| {
        es.iter().any(|e| {
            e.exec.merge.as_ref().is_some_and(|m| m.index == 2) && e.exec.attempt == 2 && e.exec.session_id.is_some()
        })
    })
    .await;
    let second = resolver(&f, &run).await;
    assert_eq!(first.input_sha, second.input_sha);
    assert_eq!(f.td.git(&dir, &["diff", "--name-only", "--diff-filter=U"]), "README.md");
    std::fs::write(dir.join("README.md"), "<<<<<<< ours\nstill markers\n>>>>>>> theirs\n").unwrap();
    f.td.git(&dir, &["add", "README.md"]);
    handle(&f, second.session_id.as_ref().unwrap()).release();
    let paused =
        wait(&f, &run, |r, _| r.pause.as_ref().is_some_and(|p| p.reason == FlowPauseReason::MergeConflict)).await;
    assert_eq!(paused.pause.unwrap().detail.as_deref(), Some("unresolved"));
    assert_eq!(f.td.ctx.store.flow_exec_get(&run, first.seq).await.unwrap().unwrap().error.unwrap().code, "unresolved");
    f.td.shutdown().await;
}

#[tokio::test]
async fn aborting_the_merge_is_unresolved() {
    let f = Fx::new().await;
    let (run, dir) = conflict(&f, true, 0).await;
    let e = resolver(&f, &run).await;
    f.td.git(&dir, &["merge", "--abort"]);
    handle(&f, e.session_id.as_ref().unwrap()).release();
    let paused =
        wait(&f, &run, |r, _| r.pause.as_ref().is_some_and(|p| p.reason == FlowPauseReason::MergeConflict)).await;
    assert_eq!(paused.pause.unwrap().detail.as_deref(), Some("unresolved"));
    f.td.shutdown().await;
}

#[tokio::test]
async fn human_resolution_is_checked_recorded_and_resumed() {
    let f = Fx::new().await;
    let (run, dir) = conflict(&f, false, 0).await;
    let error = merge_resume(&f, &run, json!({"action":"resolved"})).await.unwrap_err();
    assert_eq!(error.data.unwrap().reason.as_deref(), Some("unresolved"));
    assert_eq!(f.td.ctx.store.flow_run_get(&run).await.unwrap().unwrap().status, FlowRunStatus::Paused);
    std::fs::write(dir.join("README.md"), "human resolution\n").unwrap();
    f.td.git(&dir, &["add", "README.md"]);
    merge_resume(&f, &run, json!({"action":"resolved"})).await.unwrap();
    wait(&f, &run, |r, _| r.status == FlowRunStatus::Done).await;
    let last = execs(&f, &run).await.pop().unwrap().exec;
    assert_eq!(last.merge.unwrap().how, Some(FlowMergeHow::Human));
    assert!(last.decided_by.is_some());
    f.td.shutdown().await;
}

#[tokio::test]
async fn cancelling_a_resolver_preserves_its_state_and_restores_the_input() {
    let f = Fx::new().await;
    let (run, dir) = conflict(&f, true, 0).await;
    let e = resolver(&f, &run).await;
    std::fs::write(dir.join("README.md"), "unfinished resolution\n").unwrap();
    let _: FlowRun = f.td.local_cli_client().call(&f.td, methods::FLOW_RUN_CANCEL, json!({"id":run})).await.unwrap();
    f.td.ctx.flows.wait_idle().await;
    assert_eq!(f.td.git(&dir, &["rev-parse", "HEAD"]), e.input_sha.unwrap());
    assert!(f.td.git(&dir, &["status", "--porcelain"]).is_empty());
    assert!(!f
        .td
        .git(&f.repo, &["for-each-ref", "--format=%(refname)", &format!("refs/anycon/flows/{run}/")])
        .is_empty());
    assert!(handle(&f, e.session_id.as_ref().unwrap()).shutdowns.load(Ordering::SeqCst) > 0);
    f.td.shutdown().await;
}

#[tokio::test]
async fn agent_resume_requires_a_valid_role_and_reuses_the_merge_position() {
    let f = Fx::new().await;
    let (run, dir) = conflict(&f, false, 0).await;
    let missing =
        f.td.local_cli_client().call::<FlowRun>(&f.td, methods::FLOW_RUN_RESUME, json!({"id":run})).await.unwrap_err();
    assert_eq!(missing.data.unwrap().field.as_deref(), Some("merge"));
    let e = merge_resume(&f, &run, json!({"action":"agent"})).await.unwrap_err();
    assert_eq!(e.data.unwrap().field.as_deref(), Some("merge.role"));
    let e = merge_resume(&f, &run, json!({"action":"agent","role":"absent"})).await.unwrap_err();
    assert_eq!(e.data.unwrap().field.as_deref(), Some("merge.role"));
    f.td.fake.set_responder(Some(Arc::new(|r: &FakeRequest| {
        r.content.contains("Merging part").then(|| FakeReply { delay: Duration::from_secs(60), ..Default::default() })
    })));
    merge_resume(&f, &run, json!({"action":"agent","role":"w"})).await.unwrap();
    let e = resolver(&f, &run).await;
    assert_eq!(e.attempt, 2);
    std::fs::write(dir.join("README.md"), "resolved\n").unwrap();
    f.td.git(&dir, &["add", "README.md"]);
    handle(&f, e.session_id.as_ref().unwrap())
        .inject(anycon_agent_api::AgentEvent::Event(Event::TurnDone {
            turn_id: 0,
            reason: TurnDoneReason::Completed,
            usage: None,
        }))
        .await;
    wait(&f, &run, |r, _| r.status == FlowRunStatus::Done).await;
    let ov = f.td.ctx.store.flow_run_overrides(&run).await.unwrap().unwrap();
    assert_eq!(ov.merges.values().next().unwrap().role.as_deref(), Some("w"));
    f.td.shutdown().await;
}

#[tokio::test]
async fn dropping_a_lane_keeps_its_saved_code_and_outputs_for_later_steps() {
    let f = Fx::new().await;
    let mut b = agent("b");
    b["outputs"] = json!({"answer":{"type":"text"}});
    let mut body = branches(vec![agent("a")], vec![b]);
    let mut after = agent("after");
    after["inputs"] = json!([{"ref":{"step":"b","field":"answer"}}]);
    body.push(after);
    let run = start(&f, body, 3).await;
    let b = running(&f, &run, 2).await;
    let sid = b.session_id.as_ref().unwrap();
    let turn = f.td.ctx.store.session_turns_desc(sid, 1).await.unwrap()[0].turn_id;
    // turn 行先于假 agent 的初始文本落库；先等 holding，避免它在注入的输出之后另开一个文字块。
    assert!(
        eventually(T, || async { f.td.ctx.store.turn_text_tail(sid, turn, 100).await.unwrap() == "holding" }).await
    );
    handle(&f, b.session_id.as_ref().unwrap())
        .inject(anycon_agent_api::AgentEvent::Event(Event::TextDelta {
            text: "\n```anycon-output\n{\"answer\":\"kept output\"}\n```\n".into(),
        }))
        .await;
    handle(&f, b.session_id.as_ref().unwrap()).inject(anycon_agent_api::AgentEvent::Event(Event::TextDone {})).await;
    finish(&f, &run, 1, Some(("README.md", "left\n"))).await;
    finish(&f, &run, 2, Some(("README.md", "right\n"))).await;
    wait(&f, &run, |r, _| r.pause.as_ref().is_some_and(|p| p.reason == FlowPauseReason::MergeConflict)).await;
    let dir = run_dir(&f, &run).await;
    merge_resume(&f, &run, json!({"action":"drop"})).await.unwrap();
    wait(&f, &run, |_, es| es.iter().any(|e| e.exec.node == "after" && e.exec.session_id.is_some())).await;
    let after = execs(&f, &run).await.into_iter().find(|e| e.exec.node == "after").unwrap().exec;
    assert!(
        eventually(T, || async {
            f.td.fake.spawns.lock().unwrap().iter().any(|s| Some(&s.session_id) == after.session_id.as_ref())
        })
        .await
    );
    let (message, _) =
        f.td.ctx
            .store
            .user_message_first(
                after.session_id.as_ref().unwrap(),
                &anycon_daemon::flows::engine::exec_message_id(&run, after.seq),
            )
            .await
            .unwrap()
            .unwrap();
    assert!(message.contains("> kept output"));
    assert_eq!(std::fs::read_to_string(dir.join("README.md")).unwrap(), "left\n");
    let saved = f.td.git(&f.repo, &["show", &format!("refs/anycon/flows/{run}/lane-2:README.md")]);
    assert_eq!(saved, "right");
    let es = execs(&f, &run).await;
    assert!(es.iter().any(|e| e.exec.merge.as_ref().is_some_and(|m| m.how == Some(FlowMergeHow::Dropped))));
    handle(&f, after.session_id.as_ref().unwrap()).release();
    wait(&f, &run, |r, _| r.status == FlowRunStatus::Done).await;
    assert!(f.td.git(&f.repo, &["rev-parse", "--verify", &format!("refs/anycon/flows/{run}/lane-2")]).len() > 10);
    f.td.shutdown().await;
}

#[tokio::test]
async fn a_resolver_limit_resumes_the_same_session_without_another_dispatch() {
    let f = Fx::new().await;
    let now = f.td.ctx.judge.clock().now();
    f.td.ctx.judge.clock().set(now);
    f.td.fake.set_responder(Some(Arc::new(move |r: &FakeRequest| {
        if r.content.contains("Merging part") {
            Some(FakeReply {
                error: Some(("usage_limit".into(), Some(now + 1_000))),
                end: TurnDoneReason::Error,
                ..Default::default()
            })
        } else if r.content == "Continue the task from where you stopped." {
            Some(FakeReply::text("continued"))
        } else {
            None
        }
    })));
    let (run, dir) = conflict(&f, true, 0).await;
    let paused = wait(&f, &run, |r, _| r.pause.as_ref().is_some_and(|p| p.reason == FlowPauseReason::UsageLimit)).await;
    let e = execs(&f, &run).await.pop().unwrap().exec;
    std::fs::write(dir.join("README.md"), "resolved\n").unwrap();
    f.td.git(&dir, &["add", "README.md"]);
    f.td.ctx.judge.clock().set(paused.pause.unwrap().resume_at_ms.unwrap());
    f.td.ctx.sessions.flow_signal().wake(&run);
    let done = wait(&f, &run, |r, _| r.status == FlowRunStatus::Done).await;
    assert_eq!(done.dispatches, 3);
    assert_eq!(f.td.ctx.store.flow_exec_get(&run, e.seq).await.unwrap().unwrap().session_id, e.session_id);
    f.td.shutdown().await;
}

#[tokio::test]
async fn a_human_message_takes_over_the_resolver_and_resume_finishes_it() {
    let f = Fx::new().await;
    let (run, dir) = conflict(&f, true, 0).await;
    let e = resolver(&f, &run).await;
    let sid = e.session_id.as_ref().unwrap();
    let _: SessionSendResult = f
        .td
        .local_cli_client()
        .call(&f.td, methods::SESSION_SEND, json!({"session_id":sid,"message_id":"human-merge","content":"hold human"}))
        .await
        .unwrap();
    let paused = wait(&f, &run, |r, _| r.pause.as_ref().is_some_and(|p| p.reason == FlowPauseReason::TakenOver)).await;
    assert_eq!(paused.pause.unwrap().seq, Some(e.seq));
    std::fs::write(dir.join("README.md"), "human and agent\n").unwrap();
    f.td.git(&dir, &["add", "README.md"]);
    // 人的消息排在仍在运行的旧轮后面；分别放行旧轮和人的新轮，不能把两次结束混在一起。
    handle(&f, sid).release();
    assert!(
        eventually(T, || async {
            f.td.ctx
                .store
                .session_turns_desc(sid, 1)
                .await
                .unwrap()
                .first()
                .is_some_and(|t| t.message_id == "human-merge" && t.ended_ms.is_none())
        })
        .await
    );
    handle(&f, sid).release();
    // 人的下一轮也结束之后再恢复，收尾接受实际解决好的合并。
    assert!(
        eventually(T, || async {
            f.td.ctx
                .store
                .session_turns_desc(sid, 1)
                .await
                .unwrap()
                .first()
                .is_some_and(|t| t.message_id == "human-merge" && t.ended_ms.is_some())
        })
        .await
    );
    let _: FlowRun = f.td.local_cli_client().call(&f.td, methods::FLOW_RUN_RESUME, json!({"id":run})).await.unwrap();
    handle(&f, sid).release();
    wait(&f, &run, |r, _| r.status == FlowRunStatus::Done).await;
    f.td.shutdown().await;
}

#[tokio::test]
async fn restarting_a_pending_resolver_preserves_the_merge_and_its_execution() {
    let mut f = Fx::new().await;
    let mut body = branches(vec![agent("a")], vec![agent("b")]);
    body[0]["branches"].as_array_mut().unwrap().push(json!({"body":[agent("c")]}));
    body[0]["resolve"] = json!({"role":"w","prompt":"RESOLVE hold"});
    let run = start(&f, body, 3).await;
    running(&f, &run, 3).await;
    let _: FlowConfigGetResult =
        f.td.local_cli_client().call(&f.td, methods::FLOW_CONFIG_SET, json!({"max_sessions":1})).await.unwrap();
    finish(&f, &run, 1, Some(("README.md", "left\n"))).await;
    finish(&f, &run, 2, Some(("README.md", "right\n"))).await;
    wait(&f, &run, |_, es| {
        es.iter().any(|e| {
            e.exec.merge.as_ref().is_some_and(|m| m.index == 2 && !m.conflicts.is_empty())
                && e.exec.session_id.is_none()
        })
    })
    .await;
    assert!(eventually(T, || async { f.td.ctx.flows.hold_of(&run) == Some(FlowHold::Capacity) }).await);
    let pending =
        execs(&f, &run).await.into_iter().find(|e| e.exec.merge.as_ref().is_some_and(|m| m.index == 2)).unwrap().exec;
    let dir = run_dir(&f, &run).await;
    f.td.restart().await;
    f.td.ctx.flows.hooks.retry_ms.store(10, Ordering::SeqCst);
    let resolving = resolver(&f, &run).await;
    assert_eq!(resolving.seq, pending.seq);
    assert_eq!(resolving.attempt, 1);
    assert_eq!(f.td.git(&dir, &["diff", "--name-only", "--diff-filter=U"]), "README.md");
    std::fs::write(dir.join("README.md"), "merged\n").unwrap();
    f.td.git(&dir, &["add", "README.md"]);
    handle(&f, resolving.session_id.as_ref().unwrap()).release();
    finish(&f, &run, 3, None).await;
    wait(&f, &run, |r, _| r.status == FlowRunStatus::Done).await;
    f.td.shutdown().await;
}

#[tokio::test]
async fn parallel_capability_is_published() {
    let f = Fx::new().await;
    let info: Value = f.td.local_cli_client().call(&f.td, methods::NODE_INFO, json!({})).await.unwrap();
    assert_eq!(info["capabilities"]["flow_parallel"], true);
    f.td.shutdown().await;
}

#[tokio::test]
async fn starting_a_merge_clears_the_node_pause_hold_before_broadcast() {
    let f = Fx::new().await;
    let run = start(&f, branches(vec![agent("a")], vec![agent("b")]), 3).await;
    running(&f, &run, 2).await;
    let _: FlowConfigGetResult =
        f.td.local_cli_client().call(&f.td, methods::FLOW_CONFIG_SET, json!({"paused":true})).await.unwrap();
    finish(&f, &run, 1, Some(("a.txt", "a"))).await;
    finish(&f, &run, 2, Some(("b.txt", "b"))).await;
    assert!(eventually(T, || async { f.td.ctx.flows.hold_of(&run) == Some(FlowHold::NodePaused) }).await);
    let gate = Arc::new(anycon_daemon::flows::sched::AnnounceGate::default());
    f.td.ctx.flows.hooks.gates.lock().unwrap().insert("after_merge_git".into(), gate.clone());
    let mut watcher = f.td.local_cli_client();
    let _: FlowConfigGetResult =
        f.td.local_cli_client().call(&f.td, methods::FLOW_CONFIG_SET, json!({"paused":false})).await.unwrap();
    tokio::time::timeout(T, gate.entered.notified()).await.unwrap();
    let notes: Vec<FlowRunChanged> = watcher
        .drain_now()
        .into_iter()
        .filter(|n| n.method == methods::FLOW_RUN_CHANGED)
        .filter_map(|n| serde_json::from_value(n.params).ok())
        .filter(|n: &FlowRunChanged| n.run.id == run)
        .collect();
    let merging = notes.iter().find(|n| n.run.lanes.iter().any(|l| l.status == FlowLaneStatus::Merging)).unwrap();
    assert_eq!(merging.run.hold, None);
    assert!(merging.run.lanes.iter().filter(|l| l.status == FlowLaneStatus::Merging).all(|l| l.hold.is_none()));
    gate.release.notify_one();
    wait(&f, &run, |r, _| r.status == FlowRunStatus::Done).await;
    f.td.shutdown().await;
}

#[tokio::test]
async fn startup_removes_refs_left_after_a_rootless_run_finished() {
    let mut f = Fx::new().await;
    let mut a = agent("a");
    a["changes"] = json!("discard");
    let mut b = agent("b");
    b["changes"] = json!("discard");
    let run = start(&f, branches(vec![a], vec![b]), 3).await;
    running(&f, &run, 2).await;
    finish(&f, &run, 1, None).await;
    finish(&f, &run, 2, None).await;
    wait(&f, &run, |r, _| r.status == FlowRunStatus::Done).await;
    f.td.ctx.flows.wait_idle().await;
    let base = f.td.ctx.store.flow_run_base(&run).await.unwrap().unwrap();
    assert!(base.worktree_id.is_none());
    let prefix = format!("refs/anycon/flows/{run}/");
    f.td.git(&f.repo, &["update-ref", &format!("{prefix}late"), &base.base_sha]);
    // 库里已经是 done，保存的引用仍在，引用清理的完成标记还没写下。
    sqlx::query("UPDATE flow_runs SET overrides=json_set(overrides,'$.refs_cleaned',json('false')) WHERE id=?")
        .bind(&run)
        .execute(f.td.ctx.store.pool())
        .await
        .unwrap();
    f.td.restart().await;
    f.td.ctx.flows.hooks.retry_ms.store(10, Ordering::SeqCst);
    assert!(
        eventually(T, || async { f.td.git(&f.repo, &["for-each-ref", "--format=%(refname)", &prefix]).is_empty() })
            .await
    );
    f.td.shutdown().await;
}

#[tokio::test]
async fn resume_validation_keeps_limit_errors_ahead_of_loop_and_merge_actions() {
    let f = Fx::quiet().await;
    let run = start(&f, vec![agent("a")], 1).await;
    let pause = FlowPause {
        reason: FlowPauseReason::Limit,
        node: Some("a".into()),
        seq: None,
        resume_at_ms: None,
        detail: None,
    };
    sqlx::query("UPDATE flow_runs SET status='paused',pause=? WHERE id=?")
        .bind(serde_json::to_string(&pause).unwrap())
        .bind(&run)
        .execute(f.td.ctx.store.pool())
        .await
        .unwrap();
    for extra in [json!({"loop":"again"}), json!({"merge":{"action":"agent","role":"w"}})] {
        let mut p = extra;
        p["id"] = json!(run);
        let error = f.td.local_cli_client().call::<FlowRun>(&f.td, methods::FLOW_RUN_RESUME, p).await.unwrap_err();
        assert_eq!(error.data.unwrap().field.as_deref(), Some("limits.max_dispatches"));
    }
    let error =
        f.td.local_cli_client()
            .call::<FlowRun>(
                &f.td,
                methods::FLOW_RUN_RESUME,
                json!({"id":run,"limits":{"max_dispatches":21},"merge":{"action":"drop"}}),
            )
            .await
            .unwrap_err();
    assert_eq!(error.data.unwrap().field.as_deref(), Some("merge"));
    f.td.shutdown().await;
}

#[tokio::test]
async fn rapid_pause_and_resume_publish_the_unchanged_capacity_snapshot() {
    let mut f = Fx::new().await;
    let blocking = start(&f, vec![agent("block")], 1).await;
    wait(&f, &blocking, |_, es| es.iter().any(|e| e.exec.session_id.is_some())).await;
    let run = start(&f, vec![agent("waiting")], 1).await;
    assert!(eventually(T, || async { f.td.ctx.flows.hold_of(&run) == Some(FlowHold::Capacity) }).await);
    f.td.set_flow_boot(anycon_daemon::flows::sched::FlowBoot { no_passes: true, pass: None });
    f.td.ctx.flows.wait_idle().await;
    let mut watcher = f.td.local_cli_client();
    let _: FlowRun = f.td.local_cli_client().call(&f.td, methods::FLOW_RUN_PAUSE, json!({"id":run})).await.unwrap();
    let _: FlowRun = f.td.local_cli_client().call(&f.td, methods::FLOW_RUN_RESUME, json!({"id":run})).await.unwrap();
    let last = watcher
        .drain_now()
        .into_iter()
        .filter(|n| n.method == methods::FLOW_RUN_CHANGED)
        .filter_map(|n| serde_json::from_value::<FlowRunChanged>(n.params).ok())
        .rfind(|n| n.run.id == run)
        .unwrap();
    assert_eq!(last.run.status, FlowRunStatus::Running);
    assert_eq!(last.run.hold, Some(FlowHold::Capacity));
    f.td.shutdown().await;
}

#[tokio::test]
async fn parallel_map_resolver_has_the_current_item_and_merges_its_lane() {
    let f = Fx::new().await;
    f.td.fake.set_responder(Some(Arc::new(|r: &FakeRequest| {
        r.content
            .contains("LIST ITEMS")
            .then(|| FakeReply::text("```anycon-output\n{\"items\":[{\"name\":\"one\"},{\"name\":\"two\"}]}\n```"))
    })));
    let body = vec![
        json!({"kind":"agent","id":"items","role":"w","prompt":"LIST ITEMS","outputs":{"items":{"type":"list","max_items":2,"fields":["name"]}}}),
        json!({"kind":"map","id":"m","max":2,"parallel":2,"over":{"step":"items","field":"items"},"body":[agent("work")],"resolve":{"role":"w","prompt":"MAP RESOLVE hold"}}),
    ];
    let run = start(&f, body, 3).await;
    running(&f, &run, 2).await;
    finish(&f, &run, 1, Some(("README.md", "one\n"))).await;
    finish(&f, &run, 2, Some(("README.md", "two\n"))).await;
    let e = resolver(&f, &run).await;
    assert_eq!(e.at, vec![FlowAt { node: "m".into(), index: 2 }]);
    let (message, _) = f
        .td
        .ctx
        .store
        .user_message_first(e.session_id.as_ref().unwrap(), &anycon_daemon::flows::engine::exec_message_id(&run, e.seq))
        .await
        .unwrap()
        .unwrap();
    assert!(message.contains("Current item (2 of 2)"));
    assert!(message.contains("> two"));
    assert!(message.contains("Merging item 2"));
    let dir = run_dir(&f, &run).await;
    std::fs::write(dir.join("README.md"), "one and two\n").unwrap();
    f.td.git(&dir, &["add", "README.md"]);
    handle(&f, e.session_id.as_ref().unwrap()).release();
    wait(&f, &run, |r, _| r.status == FlowRunStatus::Done).await;
    f.td.shutdown().await;
}

#[tokio::test]
async fn restarting_an_active_resolver_retries_once_without_spending_the_free_interruption() {
    let mut f = Fx::new().await;
    let (run, dir) = conflict(&f, true, 0).await;
    let first = resolver(&f, &run).await;
    std::fs::write(dir.join("README.md"), "partial before restart\n").unwrap();
    f.td.restart().await;
    f.td.ctx.flows.hooks.retry_ms.store(10, Ordering::SeqCst);
    wait(&f, &run, |_, es| {
        es.iter().any(|e| {
            e.exec.merge.as_ref().is_some_and(|m| m.index == 2) && e.exec.attempt == 2 && e.exec.session_id.is_some()
        })
    })
    .await;
    let second = resolver(&f, &run).await;
    assert_eq!(
        f.td.ctx.store.flow_exec_get(&run, first.seq).await.unwrap().unwrap().error.unwrap().code,
        "interrupted"
    );
    assert_eq!(first.input_sha, second.input_sha);
    std::fs::write(dir.join("README.md"), "resolved after restart\n").unwrap();
    f.td.git(&dir, &["add", "README.md"]);
    handle(&f, second.session_id.as_ref().unwrap()).release();
    wait(&f, &run, |r, _| r.status == FlowRunStatus::Done).await;
    let audit = f.td.ctx.audit.query(None, None, 1000).await;
    assert!(!audit.iter().any(|e| e.action == "flow.merge" && e.detail["seq"] == first.seq));
    f.td.shutdown().await;
}

#[tokio::test]
async fn starting_a_resolver_clears_its_capacity_hold_before_dispatch_is_broadcast() {
    let f = Fx::new().await;
    let mut body = branches(vec![agent("a")], vec![agent("b")]);
    body[0]["branches"].as_array_mut().unwrap().push(json!({"body":[agent("c")]}));
    body[0]["resolve"] = json!({"role":"w","prompt":"RESOLVE hold"});
    let run = start(&f, body, 3).await;
    running(&f, &run, 3).await;
    let _: FlowConfigGetResult =
        f.td.local_cli_client().call(&f.td, methods::FLOW_CONFIG_SET, json!({"max_sessions":1})).await.unwrap();
    finish(&f, &run, 1, Some(("README.md", "left\n"))).await;
    finish(&f, &run, 2, Some(("README.md", "right\n"))).await;
    assert!(eventually(T, || async { f.td.ctx.flows.hold_of(&run) == Some(FlowHold::Capacity) }).await);
    f.td.ctx.flows.wait_idle().await;
    let mut watcher = f.td.local_cli_client();
    finish(&f, &run, 3, None).await;
    let e = resolver(&f, &run).await;
    f.td.ctx.flows.wait_idle().await;
    let started = watcher
        .drain_now()
        .into_iter()
        .filter(|n| n.method == methods::FLOW_RUN_CHANGED)
        .filter_map(|n| serde_json::from_value::<FlowRunChanged>(n.params).ok())
        .find(|n| n.run.id == run && n.run.dispatches == 4)
        .unwrap();
    assert_eq!(started.run.hold, None);
    assert_eq!(started.run.lanes.iter().find(|l| l.index == 2).unwrap().hold, None);
    let dir = run_dir(&f, &run).await;
    std::fs::write(dir.join("README.md"), "both\n").unwrap();
    f.td.git(&dir, &["add", "README.md"]);
    handle(&f, e.session_id.as_ref().unwrap()).release();
    wait(&f, &run, |r, _| r.status == FlowRunStatus::Done).await;
    f.td.shutdown().await;
}

#[tokio::test]
async fn an_unavailable_mirror_resolver_keeps_the_pending_merge_until_resume() {
    let f = Fx::new().await;
    let mut body = branches(vec![agent("a")], vec![agent("b")]);
    body[0]["resolve"] = json!({"role":"w","prompt":"RESOLVE hold"});
    let run = start(&f, body, 3).await;
    running(&f, &run, 2).await;
    let _: FlowConfigGetResult =
        f.td.local_cli_client().call(&f.td, methods::FLOW_CONFIG_SET, json!({"paused":true})).await.unwrap();
    finish(&f, &run, 1, Some(("README.md", "left\n"))).await;
    finish(&f, &run, 2, Some(("README.md", "right\n"))).await;
    wait(&f, &run, |_, es| {
        es.iter().filter(|e| e.kind == FlowExecKind::Agent).all(|e| e.exec.status == FlowExecStatus::Ok)
    })
    .await;
    sqlx::query("UPDATE flow_runs SET roles=json_set(roles,'$.w.agent','fake@offline') WHERE id=?")
        .bind(&run)
        .execute(f.td.ctx.store.pool())
        .await
        .unwrap();
    let _: FlowConfigGetResult =
        f.td.local_cli_client().call(&f.td, methods::FLOW_CONFIG_SET, json!({"paused":false})).await.unwrap();
    let paused =
        wait(&f, &run, |r, _| r.pause.as_ref().is_some_and(|p| p.reason == FlowPauseReason::AgentUnavailable)).await;
    let seq = paused.pause.unwrap().seq.unwrap();
    let pending = f.td.ctx.store.flow_exec_get(&run, seq).await.unwrap().unwrap();
    assert_eq!(pending.status, FlowExecStatus::Running);
    assert!(pending.session_id.is_none());
    assert_eq!(pending.merge.unwrap().conflicts, vec!["README.md"]);
    sqlx::query("UPDATE flow_runs SET roles=json_set(roles,'$.w.agent','fake') WHERE id=?")
        .bind(&run)
        .execute(f.td.ctx.store.pool())
        .await
        .unwrap();
    let _: FlowRun = f.td.local_cli_client().call(&f.td, methods::FLOW_RUN_RESUME, json!({"id":run})).await.unwrap();
    let e = resolver(&f, &run).await;
    assert_eq!(e.seq, seq);
    let dir = run_dir(&f, &run).await;
    std::fs::write(dir.join("README.md"), "both\n").unwrap();
    f.td.git(&dir, &["add", "README.md"]);
    handle(&f, e.session_id.as_ref().unwrap()).release();
    wait(&f, &run, |r, _| r.status == FlowRunStatus::Done).await;
    f.td.shutdown().await;
}

#[tokio::test]
async fn merge_conflicts_record_the_waiting_event_and_push() {
    let f = Fx::new().await;
    let notes = Arc::new(anycon_daemon::notify::testing::Recorder::default());
    f.td.ctx.notifier.set_out(notes.clone());
    let (run, _) = conflict(&f, false, 0).await;
    let r = f.td.ctx.store.flow_run_get(&run).await.unwrap().unwrap();
    let history: TodoHistoryResult =
        f.td.local_cli_client().call(&f.td, methods::TODO_HISTORY, json!({"id":r.todo_id})).await.unwrap();
    assert!(history.events.iter().any(
        |e| matches!(&e.data,TodoEventData::FlowWaiting {run_id,reason,..} if run_id==&run&&reason=="merge_conflict")
    ));
    assert!(
        eventually(T, || async { notes.0.lock().unwrap().iter().any(|n| n.category == NotifyCategory::FlowWaiting) })
            .await
    );
    f.td.shutdown().await;
}
