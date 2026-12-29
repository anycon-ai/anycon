//! 运行结束之后在它的会话里接着做（docs/spec/daemon.md § 30.11）：记带 `run_id` 的 `result`，清单项的 `activity` 跟着走。

use super::*;

/// 只编排运行里的步骤；之后人发的消息按假 agent 的关键词走（`hold` / `error` / `permission`）。
fn script(r: &Rig) {
    install_opt(r.td(), |step, _, _| (step != "other").then(|| reply(&format!("did {step}"), vec![])));
}

/// 跑完一个两步的流程，返回运行、清单项和两步的会话。
async fn finished(r: &mut Rig) -> (String, String, String, String) {
    script(r);
    let flow = r.put(vec![agent("a", json!({})), agent("b", json!({}))]).await;
    let (run, todo) = r.start(&flow).await;
    r.wait_status(&run, FlowRunStatus::Done).await;
    r.td().ctx.flows.wait_idle().await;
    let execs = r.execs(&run).await;
    let sid = |i: usize| execs[i].exec.session_id.clone().unwrap();
    (run, todo, sid(0), sid(1))
}

pub(super) async fn item(r: &Rig, todo: &str) -> Todo {
    let mut c = r.td().local_cli_client();
    c.call(r.td(), methods::TODO_GET, json!({ "id": todo })).await.unwrap()
}

pub(super) async fn wait_activity(r: &Rig, todo: &str, want: Option<TodoActivity>) {
    let ok = eventually(T, || async { item(r, todo).await.activity == want }).await;
    assert!(ok, "activity never became {want:?}: {:?}", item(r, todo).await.activity);
}

/// 「经过」里的 `result`，从旧到新：`(会话, 文字, run_id)`。
async fn results(r: &Rig, todo: &str) -> Vec<(String, String, Option<String>)> {
    r.history(todo)
        .await
        .into_iter()
        .rev()
        .filter_map(|e| match e.data {
            TodoEventData::Result { session_id, text, run_id, .. } => Some((session_id, text, run_id)),
            _ => None,
        })
        .collect()
}

/// 结果经清单的 worker 记进「经过」，没有可等的信号：记的话几毫秒内就会出现，盯一小段时间。
async fn assert_no_events_appear(r: &Rig, todo: &str, count: impl Fn(&TodoEventData) -> bool) {
    let t = std::time::Instant::now();
    while t.elapsed() < Duration::from_millis(500) {
        let rows: Vec<String> = sqlx::query_scalar("SELECT data FROM todo_events WHERE todo_id = ?")
            .bind(todo)
            .fetch_all(r.td().ctx.store.pool())
            .await
            .unwrap();
        assert!(!rows.iter().any(|d| count(&serde_json::from_str(d).unwrap())), "{rows:?}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// 过了（测试里调短的）宽限扫一次：推迟着的结果交给清单。
async fn sweep_past_grace(r: &Rig) {
    tokio::time::sleep(Duration::from_millis(250)).await;
    r.td().ctx.sessions.sweep().await;
}

fn is_result(d: &TodoEventData) -> bool {
    matches!(d, TodoEventData::Result { .. })
}

/// 这个会话现在用的假进程。
pub(super) fn handle_of(r: &Rig, sid: &str) -> Arc<anycon_daemon::testutil::HandleLog> {
    let i = r.td().fake.spawns.lock().unwrap().iter().rposition(|s| s.session_id == sid).unwrap();
    r.td().fake.handle(i)
}

/// 到现在为止 `todo.changed` 里这一项的 `activity`。
pub(super) fn changes(r: &mut Rig, todo: &str) -> Vec<Option<TodoActivity>> {
    r.watcher
        .drain_now()
        .into_iter()
        .filter(|n| n.method == methods::TODO_CHANGED)
        .map(|n| serde_json::from_value::<TodoChanged>(n.params).unwrap())
        .filter(|c| c.id == todo)
        .filter_map(|c| c.todo)
        .map(|t| t.activity)
        .collect()
}

#[tokio::test]
async fn work_in_a_run_session_after_the_run_finished_is_recorded_on_the_item() {
    let mut r = Rig::new().await;
    let (run, todo, _, last) = finished(&mut r).await;
    // 运行自己开的轮不记 `result`
    wait_activity(&r, &todo, Some(TodoActivity::Review)).await;
    assert!(results(&r, &todo).await.is_empty());
    changes(&mut r, &todo);

    r.f.send(&last, "hold on").await.unwrap();
    r.f.wait_turn_delivered(&last).await;
    wait_activity(&r, &todo, Some(TodoActivity::Working)).await;
    // 通知由清单的 worker 现算现发：放行得早了，它算的时候这一轮可能已经结束，就永远不发 `working`
    let mut seen = Vec::new();
    let ok = eventually(T, || {
        seen.extend(changes(&mut r, &todo));
        let working = seen.contains(&Some(TodoActivity::Working));
        async move { working }
    })
    .await;
    assert!(ok, "no todo.changed to working: {seen:?}");
    handle_of(&r, &last).release();
    assert!(eventually(T, || async { !results(&r, &todo).await.is_empty() }).await);
    assert_eq!(results(&r, &todo).await, vec![(last.clone(), "holding".to_string(), Some(run.clone()))]);
    wait_activity(&r, &todo, Some(TodoActivity::Review)).await;
    let ok = eventually(T, || {
        seen.extend(changes(&mut r, &todo));
        let done = seen.last() == Some(&Some(TodoActivity::Review));
        async move { done }
    })
    .await;
    assert!(ok, "no todo.changed back to review: {seen:?}");
    r.finish().await;
}

/// 发一条消息，等它开的那一轮结束。
async fn turn(r: &mut Rig, sid: &str, text: &str) {
    let before = r.f.get(sid).await.usage.turns;
    r.f.send(sid, text).await.unwrap();
    r.f.wait(sid, "the follow-up turn", |s| s.usage.turns > before).await;
}

/// 开一轮停着不结束的，再取消它。
async fn cancelled_turn(r: &mut Rig, todo: &str, sid: &str) {
    let before = r.f.get(sid).await.usage.turns;
    r.f.send(sid, "hold on").await.unwrap();
    r.f.wait_turn_delivered(sid).await;
    wait_activity(r, todo, Some(TodoActivity::Working)).await;
    let _: Value = r.f.call(methods::SESSION_CANCEL, json!({ "session_id": sid })).await.unwrap();
    r.f.wait(sid, "the cancelled turn", |s| s.usage.turns > before).await;
}

#[tokio::test]
async fn a_failed_or_cancelled_follow_up_turn_records_nothing_and_leaves_the_item_waiting() {
    let mut r = Rig::new().await;
    let (run, todo, _, last) = finished(&mut r).await;
    let delivered = r.history(&todo).await;

    turn(&mut r, &last, "raise an error").await;
    wait_activity(&r, &todo, Some(TodoActivity::Waiting)).await;
    assert_no_events_appear(&r, &todo, is_result).await;
    // 「经过」还是运行交付时的样子
    assert_eq!(r.history(&todo).await, delivered);

    cancelled_turn(&mut r, &todo, &last).await;
    wait_activity(&r, &todo, Some(TodoActivity::Waiting)).await;
    assert_no_events_appear(&r, &todo, is_result).await;

    // 之后正常结束的一轮又回到可以验收
    turn(&mut r, &last, "once more").await;
    wait_activity(&r, &todo, Some(TodoActivity::Review)).await;
    let recorded = results(&r, &todo).await;
    assert_eq!(recorded.len(), 1, "{recorded:?}");
    assert_eq!(recorded[0].2.as_deref(), Some(run.as_str()));
    r.finish().await;
}

#[tokio::test]
async fn a_later_ordinary_dispatch_supersedes_a_cancelled_follow_up() {
    let mut r = Rig::new().await;
    let (_, todo, _, last) = finished(&mut r).await;
    cancelled_turn(&mut r, &todo, &last).await;
    wait_activity(&r, &todo, Some(TodoActivity::Waiting)).await;
    let mut c = r.td().local_cli_client();
    let _: TodoDispatchResult =
        c.call(r.td(), methods::TODO_DISPATCH, json!({ "id": todo, "agent": "fake", "no_push": false })).await.unwrap();
    assert!(eventually(T, || async { results(&r, &todo).await.len() == 1 }).await);
    wait_activity(&r, &todo, Some(TodoActivity::Review)).await;
    r.finish().await;
}

#[tokio::test]
async fn a_finished_follow_up_whose_result_is_missing_is_still_ready_for_review() {
    let mut r = Rig::new().await;
    let (_, todo, _, last) = finished(&mut r).await;
    turn(&mut r, &last, "plain").await;
    assert!(eventually(T, || async { !results(&r, &todo).await.is_empty() }).await);
    // 崩溃、写库失败、旧版本的 daemon：这一轮在，报告不在
    sqlx::query("DELETE FROM todo_events WHERE todo_id = ? AND kind = 'result'")
        .bind(&todo)
        .execute(r.td().ctx.store.pool())
        .await
        .unwrap();
    assert!(results(&r, &todo).await.is_empty());
    assert_eq!(item(&r, &todo).await.activity, Some(TodoActivity::Review));
    r.finish().await;
}

#[tokio::test]
async fn of_two_followed_up_sessions_the_more_recent_turn_decides() {
    let mut r = Rig::new().await;
    let (_, todo, first, last) = finished(&mut r).await;
    turn(&mut r, &first, "plain").await;
    wait_activity(&r, &todo, Some(TodoActivity::Review)).await;
    turn(&mut r, &last, "raise an error").await;
    wait_activity(&r, &todo, Some(TodoActivity::Waiting)).await;
    turn(&mut r, &first, "plain again").await;
    wait_activity(&r, &todo, Some(TodoActivity::Review)).await;
    r.finish().await;
}

#[tokio::test]
async fn deleting_the_session_that_followed_up_leaves_the_others_to_decide() {
    let mut r = Rig::new().await;
    let (_, todo, first, last) = finished(&mut r).await;
    turn(&mut r, &first, "raise an error").await;
    turn(&mut r, &last, "plain").await;
    wait_activity(&r, &todo, Some(TodoActivity::Review)).await;
    // 剩下的最近一轮是出错的那一个
    let _: Value = r.f.call(methods::SESSION_DELETE, json!({ "session_id": last })).await.unwrap();
    wait_activity(&r, &todo, Some(TodoActivity::Waiting)).await;
    // 一轮也不剩：运行原来的交付
    let _: Value = r.f.call(methods::SESSION_DELETE, json!({ "session_id": first })).await.unwrap();
    wait_activity(&r, &todo, Some(TodoActivity::Review)).await;
    r.finish().await;
}

#[tokio::test]
async fn a_message_to_a_parallel_lane_session_after_the_run_finished_changes_nothing() {
    let mut r = Rig::new().await;
    script(&r);
    let flow = r
        .put(vec![json!({ "kind": "parallel", "id": "p", "branches": [
            { "body": [agent("a", json!({ "changes": "discard" }))] },
            { "body": [agent("b", json!({ "changes": "discard" }))] },
        ] })])
        .await;
    let (run, todo) = r.start(&flow).await;
    r.wait_status(&run, FlowRunStatus::Done).await;
    r.td().ctx.flows.wait_idle().await;
    let lane = r.execs(&run).await.into_iter().find(|e| e.exec.lane.is_some()).unwrap();
    let sid = lane.exec.session_id.unwrap();
    wait_activity(&r, &todo, Some(TodoActivity::Review)).await;
    // 车道的 worktree 已经删掉：这一轮到不了 agent
    r.f.send(&sid, "plain").await.unwrap();
    r.f.wait_status(&sid, SessionStatus::Error).await;
    assert_no_events_appear(&r, &todo, is_result).await;
    assert_eq!(item(&r, &todo).await.activity, Some(TodoActivity::Review));
    r.finish().await;
}

#[tokio::test]
async fn a_restart_during_a_follow_up_leaves_the_item_waiting() {
    let mut r = Rig::new().await;
    let (_, todo, _, last) = finished(&mut r).await;
    r.f.send(&last, "hold on").await.unwrap();
    r.f.wait_turn_delivered(&last).await;
    r.f.td.restart().await;
    assert_eq!(item(&r, &todo).await.activity, Some(TodoActivity::Waiting));
    assert!(results(&r, &todo).await.is_empty());
    r.finish().await;
}

#[tokio::test]
async fn a_follow_up_still_queued_at_a_restart_leaves_the_item_waiting() {
    let mut r = Rig::with(&[("sessions.max_concurrent", "2")]).await;
    let (_, todo, _, last) = finished(&mut r).await;
    fill_slots(&mut r).await;
    r.f.send(&last, "plain").await.unwrap();
    r.f.wait_status(&last, SessionStatus::Queued).await;
    wait_activity(&r, &todo, Some(TodoActivity::Working)).await;
    r.f.td.restart().await;
    assert_eq!(item(&r, &todo).await.activity, Some(TodoActivity::Waiting));
    r.finish().await;
}

/// 别的会话占着全部名额（`sessions.max_concurrent = 2`），返回它们的 id。
async fn fill_slots(r: &mut Rig) -> Vec<String> {
    let mut ids = Vec::new();
    for _ in 0..2 {
        let s: SessionSummary = r
            .f
            .call(
                methods::SESSION_CREATE,
                json!({ "agent": "fake", "project": "proj", "prompt": "hold the slot", "message_id": uuid::Uuid::new_v4().to_string() }),
            )
            .await
            .unwrap();
        ids.push(s.id);
    }
    ids
}

#[tokio::test]
async fn a_follow_up_cancelled_while_queued_does_not_take_the_item_out_of_review() {
    let mut r = Rig::with(&[("sessions.max_concurrent", "2")]).await;
    let (_, todo, first, last) = finished(&mut r).await;
    for earlier_turn in [false, true] {
        if earlier_turn {
            turn(&mut r, &first, "plain").await;
            assert!(eventually(T, || async { !results(&r, &todo).await.is_empty() }).await);
        }
        let slots = fill_slots(&mut r).await;
        r.f.send(&last, "plain").await.unwrap();
        r.f.wait_status(&last, SessionStatus::Queued).await;
        wait_activity(&r, &todo, Some(TodoActivity::Working)).await;
        let _: Value = r.f.call(methods::SESSION_CANCEL, json!({ "session_id": last })).await.unwrap();
        r.f.wait_status(&last, SessionStatus::Idle).await;
        wait_activity(&r, &todo, Some(TodoActivity::Review)).await;
        for id in slots {
            let _: Value = r.f.call(methods::SESSION_DELETE, json!({ "session_id": id })).await.unwrap();
        }
    }
    r.finish().await;
}

#[tokio::test]
async fn a_newer_run_drops_a_deferred_follow_up_result_of_the_old_one() {
    let mut r = Rig::new().await;
    r.td().ctx.sessions.set_finish_notify_grace(Duration::from_millis(100));
    let (_, todo, _, last) = finished(&mut r).await;
    r.f.send(&last, "hold on").await.unwrap();
    r.f.wait_turn_delivered(&last).await;
    let h = handle_of(&r, &last);
    h.inject(anycon_agent_api::AgentEvent::Background { tasks: 1 }).await;
    h.release();
    r.f.wait_status(&last, SessionStatus::Idle).await;
    let flow = r.put(vec![agent("c", json!({}))]).await;
    let second = r.start_on(&flow, &todo, json!({})).await.unwrap();
    r.wait_status(&second, FlowRunStatus::Done).await;
    r.td().ctx.flows.wait_idle().await;
    h.inject(anycon_agent_api::AgentEvent::Background { tasks: 0 }).await;
    r.f.wait(&last, "no background task", |s| s.background_tasks == 0).await;
    // 过了宽限再扫一次，推迟的结果这时交给清单、被丢掉
    sweep_past_grace(&r).await;
    assert_no_events_appear(&r, &todo, is_result).await;
    assert_eq!(item(&r, &todo).await.activity, Some(TodoActivity::Review));
    r.finish().await;
}

#[tokio::test]
async fn state_use_of_the_runs_own_turns_is_not_counted_on_a_follow_up() {
    let mut r = Rig::new().await;
    install_opt(r.td(), |step, _, _| (step != "a").then(|| reply("done", vec![])));
    let mut c = r.td().local_cli_client();
    let template: Todo = c
        .call(
            r.td(),
            methods::TODO_ADD,
            json!({ "id": uuid::Uuid::new_v4().to_string(), "title": "Sweep", "project": "proj",
                    "repeat": { "kind": "daily", "at": "09:00", "keep_state": true } }),
        )
        .await
        .unwrap();
    let copy: Todo = c.call(r.td(), methods::TODO_REPEAT_NOW, json!({ "id": template.id })).await.unwrap();
    let flow = r.put(vec![agent("a", json!({ "prompt": "STEP:a hold" }))]).await;
    let run = r.start_on(&flow, &copy.id, json!({})).await.unwrap();
    r.wait_run(&run, "a session", |_, e| e.first().is_some_and(|e| e.exec.session_id.is_some())).await;
    let sid = r.execs(&run).await[0].exec.session_id.clone().unwrap();
    r.f.wait_turn_delivered(&sid).await;
    // 一次带着来源会话，一次不带
    for p in [
        json!({ "id": template.id, "key": "a", "agent": true, "origin_session": sid }),
        json!({ "id": copy.id, "key": "b", "agent": true }),
    ] {
        let _: RepeatStateSetResult = c.call(r.td(), methods::TODO_STATE_SET, p).await.unwrap();
    }
    handle_of(&r, &sid).release();
    r.wait_status(&run, FlowRunStatus::Done).await;
    r.td().ctx.flows.wait_idle().await;
    turn(&mut r, &sid, "plain").await;
    assert!(eventually(T, || async { !results(&r, &copy.id).await.is_empty() }).await);
    assert_no_events_appear(&r, &copy.id, |d| matches!(d, TodoEventData::StateUsage { .. })).await;
    r.finish().await;
}

#[tokio::test]
async fn a_permission_request_after_the_run_finished_makes_the_item_wait() {
    let mut r = Rig::new().await;
    let (_, todo, first, _) = finished(&mut r).await;
    r.f.send(&first, "permission please").await.unwrap();
    r.f.wait_status(&first, SessionStatus::WaitingPermission).await;
    wait_activity(&r, &todo, Some(TodoActivity::Waiting)).await;
    r.finish().await;
}

#[tokio::test]
async fn a_follow_up_result_waits_for_background_tasks() {
    let mut r = Rig::new().await;
    r.td().ctx.sessions.set_finish_notify_grace(Duration::from_millis(100));
    let (run, todo, _, last) = finished(&mut r).await;
    r.f.send(&last, "hold on").await.unwrap();
    r.f.wait_turn_delivered(&last).await;
    let h = handle_of(&r, &last);
    h.inject(anycon_agent_api::AgentEvent::Background { tasks: 1 }).await;
    h.release();
    r.f.wait_status(&last, SessionStatus::Idle).await;
    assert!(results(&r, &todo).await.is_empty());
    wait_activity(&r, &todo, Some(TodoActivity::Working)).await;
    h.inject(anycon_agent_api::AgentEvent::Background { tasks: 0 }).await;
    // 推迟的结果等宽限过后交出
    let ok = eventually(T, || async {
        r.td().ctx.sessions.sweep().await;
        !results(&r, &todo).await.is_empty()
    })
    .await;
    assert!(ok, "the deferred result was never recorded");
    assert_eq!(results(&r, &todo).await[0].2.as_deref(), Some(run.as_str()));
    wait_activity(&r, &todo, Some(TodoActivity::Review)).await;
    r.finish().await;
}

#[tokio::test]
async fn deleting_the_item_while_a_follow_up_result_is_pending_records_nothing() {
    let mut r = Rig::new().await;
    r.td().ctx.sessions.set_finish_notify_grace(Duration::from_millis(100));
    let (_, todo, _, last) = finished(&mut r).await;
    r.f.send(&last, "hold on").await.unwrap();
    r.f.wait_turn_delivered(&last).await;
    let h = handle_of(&r, &last);
    h.inject(anycon_agent_api::AgentEvent::Background { tasks: 1 }).await;
    h.release();
    r.f.wait_status(&last, SessionStatus::Idle).await;
    assert_eq!(item(&r, &todo).await.activity, Some(TodoActivity::Working));
    let _: Value = r.f.call(methods::TODO_DELETE, json!({ "id": todo })).await.unwrap();
    h.inject(anycon_agent_api::AgentEvent::Background { tasks: 0 }).await;
    r.f.wait(&last, "no background task", |s| s.background_tasks == 0).await;
    // 过了宽限再扫一次，推迟的结果这时交给清单、被丢掉
    sweep_past_grace(&r).await;
    assert_no_events_appear(&r, &todo, |_| true).await;
    r.finish().await;
}

#[tokio::test]
async fn an_earlier_step_left_in_error_does_not_change_the_review() {
    let mut r = Rig::new().await;
    // 第一次不编排：消息里的 `crash` 让假进程退出，那个会话停在 `error`
    install_opt(r.td(), |_, n, _| (n > 1).then(|| reply("fine", vec![])));
    let flow = r.put(vec![agent("a", json!({ "prompt": "STEP:a crash", "retries": 1 }))]).await;
    let (run, todo) = r.start(&flow).await;
    r.wait_status(&run, FlowRunStatus::Done).await;
    r.td().ctx.flows.wait_idle().await;
    let failed = r.execs(&run).await[0].exec.session_id.clone().unwrap();
    assert_eq!(r.f.get(&failed).await.status, SessionStatus::Error);
    wait_activity(&r, &todo, Some(TodoActivity::Review)).await;
    assert!(results(&r, &todo).await.is_empty());
    r.finish().await;
}

#[tokio::test]
async fn sessions_of_a_cancelled_or_an_older_run_record_nothing() {
    let mut r = Rig::new().await;
    let (_, todo, _, old) = finished(&mut r).await;
    // 同一项再跑一次：上一次运行的会话接着做，不记、不影响 `activity`
    let flow = r.put(vec![agent("c", json!({}))]).await;
    let second = r.start_on(&flow, &todo, json!({})).await.unwrap();
    r.wait_status(&second, FlowRunStatus::Done).await;
    r.td().ctx.flows.wait_idle().await;
    r.f.send(&old, "plain").await.unwrap();
    r.f.wait(&old, "the follow-up turn", |s| s.status == SessionStatus::Idle && s.usage.turns == 2).await;
    assert_no_events_appear(&r, &todo, is_result).await;
    assert_eq!(item(&r, &todo).await.activity, Some(TodoActivity::Review));

    // 取消的运行
    let flow = r.put(vec![agent("d", json!({ "prompt": "STEP:other hold" }))]).await;
    let (run, todo) = r.start(&flow).await;
    r.wait_run(&run, "a session", |_, e| e.first().is_some_and(|e| e.exec.session_id.is_some())).await;
    let sid = r.execs(&run).await[0].exec.session_id.clone().unwrap();
    r.f.wait_turn_delivered(&sid).await;
    let mut c = r.td().local_cli_client();
    let _: FlowRun = c.call(r.td(), methods::FLOW_RUN_CANCEL, json!({ "id": run })).await.unwrap();
    r.f.wait(&sid, "the cancelled turn", |s| s.status == SessionStatus::Idle).await;
    let before = item(&r, &todo).await.activity;
    r.f.send(&sid, "plain").await.unwrap();
    r.f.wait(&sid, "the follow-up turn", |s| s.status == SessionStatus::Idle && s.usage.turns == 2).await;
    assert_no_events_appear(&r, &todo, is_result).await;
    assert_eq!(item(&r, &todo).await.activity, before);
    r.finish().await;
}

/// 周期项复制出来的一项，跑完一步的流程；后续轮读写过模板的状态、正常结束但后台任务还在跑（结果推迟着），任务结束后
/// agent 自己开的下一轮以 `end` 结束。推迟的结果应当在那一刻记下，读写次数一起带上。
async fn deferred_result_survives_an_agent_turn_that_records_nothing(end: anycon_agent_api::AgentEvent) {
    use anycon_agent_api::AgentEvent;
    let mut r = Rig::new().await;
    // 宽限远大于测试的时限：只有下一轮结束能把结果交出来
    r.td().ctx.sessions.set_finish_notify_grace(Duration::from_secs(3600));
    script(&r);
    let mut c = r.td().local_cli_client();
    let template: Todo = c
        .call(
            r.td(),
            methods::TODO_ADD,
            json!({ "id": uuid::Uuid::new_v4().to_string(), "title": "Sweep", "project": "proj",
                    "repeat": { "kind": "daily", "at": "09:00", "keep_state": true } }),
        )
        .await
        .unwrap();
    let copy: Todo = c.call(r.td(), methods::TODO_REPEAT_NOW, json!({ "id": template.id })).await.unwrap();
    let flow = r.put(vec![agent("a", json!({}))]).await;
    let run = r.start_on(&flow, &copy.id, json!({})).await.unwrap();
    r.wait_status(&run, FlowRunStatus::Done).await;
    r.td().ctx.flows.wait_idle().await;
    let sid = r.execs(&run).await[0].exec.session_id.clone().unwrap();

    r.f.send(&sid, "hold on").await.unwrap();
    r.f.wait_turn_delivered(&sid).await;
    let _: RepeatStateSetResult = c
        .call(
            r.td(),
            methods::TODO_STATE_SET,
            json!({ "id": template.id, "key": "a", "agent": true, "origin_session": sid }),
        )
        .await
        .unwrap();
    let h = handle_of(&r, &sid);
    h.inject(AgentEvent::Background { tasks: 1 }).await;
    h.release();
    r.f.wait_status(&sid, SessionStatus::Idle).await;
    h.inject(AgentEvent::Background { tasks: 0 }).await;
    h.inject(AgentEvent::TurnStarted).await;
    r.f.wait_status(&sid, SessionStatus::Running).await;
    assert!(results(&r, &copy.id).await.is_empty());
    h.inject(end).await;

    let ok = eventually(T, || async {
        let events = r.history(&copy.id).await;
        events.iter().any(|e| matches!(e.data, TodoEventData::StateUsage { .. }))
    })
    .await;
    assert!(ok, "the deferred result and its state use were not recorded: {:?}", r.history(&copy.id).await);
    assert_eq!(results(&r, &copy.id).await.len(), 1);
    r.finish().await;
}

#[tokio::test]
async fn a_cancelled_agent_turn_releases_the_deferred_follow_up_result() {
    deferred_result_survives_an_agent_turn_that_records_nothing(anycon_agent_api::AgentEvent::Event(Event::TurnDone {
        turn_id: 0,
        reason: TurnDoneReason::Cancelled,
        usage: None,
    }))
    .await;
}

#[tokio::test]
async fn a_process_exit_during_an_agent_turn_keeps_the_state_use_of_the_deferred_result() {
    deferred_result_survives_an_agent_turn_that_records_nothing(anycon_agent_api::AgentEvent::Exited {
        code: Some(1),
        error: None,
    })
    .await;
}

/// 在这一项上开一次停在 agent 步骤里的运行，确认这一项是 `working`，再取消它。
async fn started_and_cancelled(r: &mut Rig, todo: &str, extra: Value) -> String {
    let flow = r.put(vec![agent("x", json!({ "prompt": "STEP:other hold" }))]).await;
    let mut p = json!({ "todo_id": todo, "flow_id": flow, "roles": { "w": { "no_push": false } } });
    for (k, v) in extra.as_object().cloned().unwrap_or_default() {
        p[k] = v;
    }
    let mut c = r.td().local_cli_client();
    let started: FlowStartResult = c.call(r.td(), methods::FLOW_START, p).await.unwrap();
    // 开始返回时运行已经决定这一项的 `activity`
    assert_eq!(started.todo.activity, Some(TodoActivity::Working));
    let run = started.run.id;
    r.wait_run(&run, "a session", |_, e| e.first().is_some_and(|e| e.exec.session_id.is_some())).await;
    let sid = r.execs(&run).await[0].exec.session_id.clone().unwrap();
    r.f.wait_turn_delivered(&sid).await;
    wait_activity(r, todo, Some(TodoActivity::Working)).await;
    let _: FlowRun = c.call(r.td(), methods::FLOW_RUN_CANCEL, json!({ "id": run })).await.unwrap();
    r.f.wait(&sid, "the cancelled turn", |s| s.status == SessionStatus::Idle).await;
    run
}

#[tokio::test]
async fn a_cancelled_run_leaves_the_earlier_delivery_waiting_for_review() {
    for rework in [false, true] {
        let mut r = Rig::new().await;
        let (run, todo, _, last) = finished(&mut r).await;
        wait_activity(&r, &todo, Some(TodoActivity::Review)).await;
        let extra = if rework {
            let (dir, _) = r.wt(&run).await;
            let sha = r.git(&dir, &["rev-parse", "HEAD"]);
            json!({ "rework": { "run_id": run, "sha": sha, "note": "change it" } })
        } else {
            json!({})
        };
        started_and_cancelled(&mut r, &todo, extra).await;
        wait_activity(&r, &todo, Some(TodoActivity::Review)).await;

        // 较早那次的会话又和开始第二次运行之前一样：记 `result`，决定 `activity`
        turn(&mut r, &last, "plain").await;
        assert!(eventually(T, || async { !results(&r, &todo).await.is_empty() }).await);
        let recorded = results(&r, &todo).await;
        assert_eq!(recorded.len(), 1, "{recorded:?}");
        assert_eq!((&recorded[0].0, recorded[0].2.as_deref()), (&last, Some(run.as_str())));
        wait_activity(&r, &todo, Some(TodoActivity::Review)).await;
        turn(&mut r, &last, "raise an error").await;
        wait_activity(&r, &todo, Some(TodoActivity::Waiting)).await;
        r.finish().await;
    }
}

#[tokio::test]
async fn an_item_whose_runs_were_all_cancelled_has_no_activity() {
    let mut r = Rig::new().await;
    script(&r);
    let todo = r.todo().await;
    started_and_cancelled(&mut r, &todo, json!({})).await;
    wait_activity(&r, &todo, None).await;
    started_and_cancelled(&mut r, &todo, json!({})).await;
    wait_activity(&r, &todo, None).await;
    r.finish().await;
}
