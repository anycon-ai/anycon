//! 自己会恢复的暂停里清单项的 `activity`（docs/spec/daemon.md § 30.11）。

use super::follow_up::{changes, handle_of, item, wait_activity};
use super::*;
use anycon_agent_api::{AgentEvent, PendingPermission};

/// 等到 `todo.changed` 发出过这个值（`seen` 累积收到过的）。
async fn wait_change(r: &mut Rig, todo: &str, seen: &mut Vec<Option<TodoActivity>>, want: TodoActivity) {
    let ok = eventually(T, || {
        seen.extend(changes(r, todo));
        let got = seen.last() == Some(&Some(want));
        async move { got }
    })
    .await;
    assert!(ok, "no todo.changed to {want:?}: {seen:?}");
}

async fn dispatch(r: &Rig, todo: &str) -> String {
    let mut c = r.td().local_cli_client();
    let d: TodoDispatchResult =
        c.call(r.td(), methods::TODO_DISPATCH, json!({ "id": todo, "agent": "fake", "no_push": false })).await.unwrap();
    d.session.id
}

/// 回答这个会话里等着的审批。
async fn allow(r: &mut Rig, sid: &str) {
    r.f.wait(sid, "a permission request", |s| s.status == SessionStatus::WaitingPermission).await;
    let mut c = r.td().local_cli_client();
    let list: PermissionListResult = c.call(r.td(), methods::PERMISSION_LIST, json!({})).await.unwrap();
    let request = list.requests.iter().find(|p| p.session_id == sid).expect("a pending request");
    let _: Empty = c
        .call(r.td(), methods::PERMISSION_RESPOND, json!({ "request_id": request.request_id, "option_id": "allow" }))
        .await
        .unwrap();
}

async fn set_pause(r: &Rig, run: &str, reason: &str) {
    sqlx::query("UPDATE flow_runs SET pause = json_set(pause, '$.reason', ?) WHERE id = ?")
        .bind(reason)
        .bind(run)
        .execute(r.td().ctx.store.pool())
        .await
        .unwrap();
}

/// 只有一步、第一轮撞限额、`reset_in_ms` 之后重置。
async fn limited(r: &mut Rig, reset_in_ms: u64) -> (String, String) {
    let reset = r.td().ctx.judge.clock().now() + reset_in_ms;
    install_opt(r.td(), move |step, n, _| match (step, n) {
        ("a", 1) => Some(limit_reply(reset)),
        ("continue", _) => Some(reply("finished", vec![])),
        _ => None,
    });
    let flow = r.put(vec![agent("a", json!({}))]).await;
    let (run, todo) = r.start(&flow).await;
    r.wait_pause(&run, FlowPauseReason::UsageLimit).await;
    r.td().ctx.flows.wait_idle().await;
    (run, todo)
}

#[tokio::test]
async fn a_pause_the_daemon_resumes_by_itself_keeps_the_item_working() {
    let mut r = Rig::new().await;
    let (run, todo) = limited(&mut r, 3_600_000).await;
    wait_activity(&r, &todo, Some(TodoActivity::Working)).await;
    let mut c = r.td().local_cli_client();
    let list: TodoListResult = c.call(r.td(), methods::TODO_LIST, json!({})).await.unwrap();
    assert_eq!(list.todos.iter().find(|t| t.id == todo).unwrap().activity, Some(TodoActivity::Working));

    // 另外两种带时刻的暂停同样算；别的原因即使带着时刻也不算
    let at = r.run(&run).await.pause.unwrap().resume_at_ms.unwrap();
    for (reason, want) in [
        ("agent_unavailable", TodoActivity::Working),
        ("node_unavailable", TodoActivity::Working),
        ("user", TodoActivity::Waiting),
        ("usage_limit", TodoActivity::Working),
    ] {
        set_pause(&r, &run, reason).await;
        assert_eq!(item(&r, &todo).await.activity, Some(want), "{reason}");
    }

    let mut seen = Vec::new();
    changes(&mut r, &todo);
    r.td().ctx.judge.clock().set(at);
    r.wait_status(&run, FlowRunStatus::Done).await;
    wait_change(&mut r, &todo, &mut seen, TodoActivity::Review).await;
    assert!(!seen.contains(&Some(TodoActivity::Waiting)), "{seen:?}");
    r.finish().await;
}

#[tokio::test]
async fn after_the_automatic_resume_the_running_step_is_working() {
    let mut r = Rig::new().await;
    let reset = r.td().ctx.judge.clock().now() + 3_600_000;
    install_opt(r.td(), move |step, n, _| match (step, n) {
        ("a", 1) => Some(limit_reply(reset)),
        ("continue", _) => Some(reply("finished", vec![])),
        _ => None,
    });
    let flow = r.put(vec![agent("a", json!({})), agent("b", json!({ "prompt": "STEP:b hold" }))]).await;
    let (run, todo) = r.start(&flow).await;
    let at = r.wait_pause(&run, FlowPauseReason::UsageLimit).await.pause.unwrap().resume_at_ms.unwrap();
    wait_activity(&r, &todo, Some(TodoActivity::Working)).await;
    r.td().ctx.judge.clock().set(at);
    r.wait_run(&run, "the second step", |run, execs| {
        run.status == FlowRunStatus::Running && execs.len() == 2 && execs[1].exec.session_id.is_some()
    })
    .await;
    let sid = r.execs(&run).await[1].exec.session_id.clone().unwrap();
    r.f.wait_turn_delivered(&sid).await;
    assert_eq!(item(&r, &todo).await.activity, Some(TodoActivity::Working));
    assert!(!changes(&mut r, &todo).contains(&Some(TodoActivity::Waiting)));
    handle_of(&r, &sid).release();
    r.wait_status(&run, FlowRunStatus::Done).await;
    wait_activity(&r, &todo, Some(TodoActivity::Review)).await;
    r.finish().await;
}

#[tokio::test]
async fn an_ordinary_session_waiting_for_a_person_wins_over_an_automatic_resume() {
    let mut r = Rig::new().await;
    let (run, todo) = limited(&mut r, 3_600_000).await;
    let sid = dispatch(&r, &todo).await;
    r.f.wait(&sid, "the dispatched turn", |s| s.usage.turns >= 1).await;
    let mut seen = Vec::new();
    wait_activity(&r, &todo, Some(TodoActivity::Working)).await;

    // 在跑
    r.f.send(&sid, "hold on").await.unwrap();
    r.f.wait_turn_delivered(&sid).await;
    wait_activity(&r, &todo, Some(TodoActivity::Working)).await;
    handle_of(&r, &sid).release();
    r.f.wait(&sid, "the held turn", |s| s.usage.turns >= 2).await;
    wait_activity(&r, &todo, Some(TodoActivity::Working)).await;
    changes(&mut r, &todo);

    r.f.send(&sid, "ask permission").await.unwrap();
    wait_change(&mut r, &todo, &mut seen, TodoActivity::Waiting).await;
    assert_eq!(item(&r, &todo).await.activity, Some(TodoActivity::Waiting));
    allow(&mut r, &sid).await;
    wait_change(&mut r, &todo, &mut seen, TodoActivity::Working).await;
    assert_eq!(r.run(&run).await.status, FlowRunStatus::Paused);
    r.finish().await;
}

#[tokio::test]
async fn a_pause_that_needs_a_person_stays_waiting() {
    // 限额重置时间超过一天：没有定时
    let mut r = Rig::new().await;
    let (run, todo) = limited(&mut r, 30 * 3_600_000).await;
    assert_eq!(r.run(&run).await.pause.unwrap().resume_at_ms, None);
    wait_activity(&r, &todo, Some(TodoActivity::Waiting)).await;
    r.finish().await;

    // 人暂停
    let mut r = Rig::new().await;
    install_opt(r.td(), |_, _, _| None);
    let flow = r.put(vec![agent("a", json!({ "prompt": "STEP:a hold" }))]).await;
    let (run, todo) = r.start(&flow).await;
    wait_activity(&r, &todo, Some(TodoActivity::Working)).await;
    let mut seen = Vec::new();
    let mut c = r.td().local_cli_client();
    let _: FlowRun = c.call(r.td(), methods::FLOW_RUN_PAUSE, json!({ "id": run })).await.unwrap();
    wait_change(&mut r, &todo, &mut seen, TodoActivity::Waiting).await;
    r.finish().await;
}

#[tokio::test]
async fn a_takeover_replacing_an_automatic_pause_makes_the_item_waiting() {
    let mut r = Rig::new().await;
    let (run, todo) = limited(&mut r, 3_600_000).await;
    wait_activity(&r, &todo, Some(TodoActivity::Working)).await;
    let sid = r.execs(&run).await[0].exec.session_id.clone().unwrap();
    changes(&mut r, &todo);
    let mut seen = Vec::new();
    r.f.send(&sid, "I will finish this").await.unwrap();
    r.wait_pause(&run, FlowPauseReason::TakenOver).await;
    wait_change(&mut r, &todo, &mut seen, TodoActivity::Waiting).await;
    r.finish().await;
}

#[tokio::test]
async fn a_permission_request_in_another_lane_of_the_paused_run_makes_the_item_waiting() {
    let mut r = Rig::new().await;
    let reset = r.td().ctx.judge.clock().now() + 3_600_000;
    install_opt(r.td(), move |step, _, _| (step == "a").then(|| limit_reply(reset)));
    let asks = agent("b", json!({ "prompt": "STEP:b ask permission" }));
    let flow = r
        .put(vec![json!({"kind":"parallel","id":"p","branches":[{"body":[asks]},{"body":[agent("a", json!({}))]}]})])
        .await;
    let (run, todo) = r.start(&flow).await;
    r.wait_pause(&run, FlowPauseReason::UsageLimit).await;
    let execs = r.execs(&run).await;
    let sid = exec_of(&execs, "b").exec.session_id.clone().expect("the other lane has a session");
    wait_activity(&r, &todo, Some(TodoActivity::Waiting)).await;
    changes(&mut r, &todo);
    let mut seen = Vec::new();
    allow(&mut r, &sid).await;
    wait_change(&mut r, &todo, &mut seen, TodoActivity::Working).await;
    assert_eq!(r.run(&run).await.status, FlowRunStatus::Paused);
    r.finish().await;
}

#[tokio::test]
async fn a_lane_that_starts_waiting_for_a_permission_during_the_pause_makes_the_item_waiting() {
    let mut r = Rig::new().await;
    let reset = r.td().ctx.judge.clock().now() + 3_600_000;
    install_opt(r.td(), move |step, _, _| (step == "a").then(|| limit_reply(reset)));
    let holds = agent("b", json!({ "prompt": "STEP:b hold" }));
    let flow = r
        .put(vec![json!({"kind":"parallel","id":"p","branches":[{"body":[holds]},{"body":[agent("a", json!({}))]}]})])
        .await;
    let (run, todo) = r.start(&flow).await;
    r.wait_pause(&run, FlowPauseReason::UsageLimit).await;
    let execs = r.execs(&run).await;
    let sid = exec_of(&execs, "b").exec.session_id.clone().expect("the other lane has a session");
    r.f.wait_turn_delivered(&sid).await;
    wait_activity(&r, &todo, Some(TodoActivity::Working)).await;
    changes(&mut r, &todo);
    let mut seen = Vec::new();
    handle_of(&r, &sid)
        .inject(AgentEvent::Permission(PendingPermission {
            request_id: "during-the-pause".into(),
            kind: PermissionKind::Tool,
            title: "Run command".into(),
            detail: PermissionDetail::default(),
            options: Vec::new(),
            expires_in: None,
        }))
        .await;
    wait_change(&mut r, &todo, &mut seen, TodoActivity::Waiting).await;
    assert_eq!(r.run(&run).await.status, FlowRunStatus::Paused);
    r.finish().await;
}

#[tokio::test]
async fn a_resume_that_never_happens_stops_counting_as_working() {
    let mut r = Rig::new().await;
    let (run, todo) = limited(&mut r, 3_600_000).await;
    wait_activity(&r, &todo, Some(TodoActivity::Working)).await;
    let at = r.run(&run).await.pause.unwrap().resume_at_ms.unwrap();
    // 快照解析不出来：调度器在看定时之前就停下了，这次暂停不会自己恢复
    sqlx::query("UPDATE flow_runs SET definition = 'broken' WHERE id = ?")
        .bind(&run)
        .execute(r.td().ctx.store.pool())
        .await
        .unwrap();
    r.td().ctx.judge.clock().set(at + 60_000);
    assert_eq!(item(&r, &todo).await.activity, Some(TodoActivity::Working));
    r.td().ctx.judge.clock().set(at + 3_600_000);
    assert_eq!(item(&r, &todo).await.activity, Some(TodoActivity::Waiting));
    assert_eq!(r.run(&run).await.status, FlowRunStatus::Paused);
    r.finish().await;
}
