//! 运行用的清单项文字是开始时记下的那一份（docs/spec/daemon.md § 30.6、§ 30.8）。

use super::*;

async fn edit(r: &Rig, todo: &str) {
    let mut c = r.td().local_cli_client();
    let _: Todo = c
        .call(r.td(), methods::TODO_UPDATE, json!({ "id": todo, "title": "Edited title", "body": "Edited body" }))
        .await
        .unwrap();
}

async fn run_get(r: &Rig, run: &str) -> FlowRunGetResult {
    let mut c = r.td().local_cli_client();
    c.call(r.td(), methods::FLOW_RUN_GET, json!({ "id": run })).await.unwrap()
}

async fn approve(r: &Rig, run: &str) {
    let gate = r.run(run).await.gate.expect("waiting at a gate");
    let mut answer = json!({ "run_id": run, "seq": gate.seq, "decision": "approve" });
    if gate.form == FlowGateForm::Review {
        answer["approved"] = json!([{ "title": "t1", "what": "w1", "done_when": "d1" }]);
    }
    let mut c = r.td().local_cli_client();
    let _: FlowRun = c.call(r.td(), methods::FLOW_GATE_ANSWER, answer).await.unwrap();
}

/// 记下每一步收到的消息。
fn record(r: &Rig) -> Arc<Mutex<Vec<(String, String)>>> {
    let seen: Arc<Mutex<Vec<(String, String)>>> = Arc::default();
    let out = seen.clone();
    install(r.td(), move |step, _, req| {
        seen.lock().unwrap().push((step.to_string(), req.content.clone()));
        match step {
            "plan" => reply(
                &with_block("planned", json!({ "steps": [{ "title": "t1", "what": "w1", "done_when": "d1" }] })),
                vec![],
            ),
            "build" => reply("built", vec![file("a.txt", "a")]),
            "review" => reply(&with_block("ok", json!({ "verdict": "pass", "notes": "" })), vec![]),
            "wrap" => reply(&with_block("done", json!({ "verdict": "achieved", "notes": "" })), vec![]),
            _ => reply("done", vec![]),
        }
    });
    out
}

fn has_old(msg: &str) {
    assert!(
        msg.contains("Overall goal (the user's to-do item; your step is one part of it):\nItem title\n\nItem body"),
        "{msg}"
    );
    assert!(!msg.contains("Edited"), "{msg}");
}

fn has_new(msg: &str) {
    assert!(msg.contains("Edited title\n\nEdited body"), "{msg}");
    assert!(!msg.contains("Item title") && !msg.contains("Item body"), "{msg}");
}

#[tokio::test]
async fn a_run_keeps_the_text_it_started_with_and_the_next_run_takes_the_edit() {
    let mut r = Rig::new().await;
    let seen = record(&r);
    let (run, todo) = r.start(BUILTIN).await;
    r.wait_status(&run, FlowRunStatus::Waiting).await;
    let started = Some(FlowGoal { title: "Item title".into(), body: "Item body".into() });
    assert_eq!(run_get(&r, &run).await.goal, started);
    edit(&r, &todo).await;
    assert_eq!(run_get(&r, &run).await.goal, started);
    approve(&r, &run).await;
    r.wait_status(&run, FlowRunStatus::Done).await;
    let first = std::mem::take(&mut *seen.lock().unwrap());
    assert_eq!(first.iter().map(|(s, _)| s.as_str()).collect::<Vec<_>>(), ["plan", "build", "review", "wrap"]);
    for (_, msg) in &first {
        has_old(msg);
    }

    let next = r.start_on(BUILTIN, &todo, json!({})).await.unwrap();
    r.wait_status(&next, FlowRunStatus::Waiting).await;
    assert_eq!(
        run_get(&r, &next).await.goal,
        Some(FlowGoal { title: "Edited title".into(), body: "Edited body".into() })
    );
    has_new(&seen.lock().unwrap()[0].1);
    r.finish().await;
}

#[tokio::test]
async fn a_run_without_a_recorded_text_reads_the_current_item() {
    let mut r = Rig::new().await;
    let seen = record(&r);
    let flow = r
        .put(vec![agent("a", json!({})), json!({"kind":"gate","id":"g","form":"confirm"}), agent("b", json!({}))])
        .await;
    let (run, todo) = r.start(&flow).await;
    r.wait_status(&run, FlowRunStatus::Waiting).await;
    // 升级前开始的运行：这一列是 NULL
    sqlx::query("UPDATE flow_runs SET goal = NULL WHERE id = ?")
        .bind(&run)
        .execute(r.td().ctx.store.pool())
        .await
        .unwrap();
    edit(&r, &todo).await;
    let detail = run_get(&r, &run).await;
    assert_eq!(detail.goal, None);
    assert!(serde_json::to_value(&detail).unwrap().get("goal").is_none());
    approve(&r, &run).await;
    r.wait_status(&run, FlowRunStatus::Done).await;
    let messages = seen.lock().unwrap().clone();
    assert!(messages[0].1.contains("Item title\n\nItem body"));
    has_new(&messages[1].1);
    r.finish().await;
}

#[tokio::test]
async fn a_retried_start_keeps_the_first_recorded_text() {
    let mut r = Rig::new().await;
    let seen = record(&r);
    let id = uuid::Uuid::new_v4().to_string();
    let (run, todo) = r.start_with(BUILTIN, json!({ "run_id": id })).await;
    r.wait_status(&run, FlowRunStatus::Waiting).await;
    edit(&r, &todo).await;
    // 回执丢了的重试：同一个 `run_id` 原样返回那次运行
    assert_eq!(r.start_on(BUILTIN, &todo, json!({ "run_id": id })).await.unwrap(), run);
    assert_eq!(run_get(&r, &run).await.goal, Some(FlowGoal { title: "Item title".into(), body: "Item body".into() }));
    approve(&r, &run).await;
    r.wait_status(&run, FlowRunStatus::Done).await;
    let messages = seen.lock().unwrap().clone();
    assert_eq!(messages[1].0, "build");
    has_old(&messages[1].1);
    r.finish().await;
}

/// 清单项没改过时，记下了开始时文字的运行和没记下的运行（读当前清单项）组装出的消息完全一样。
#[tokio::test]
async fn an_unedited_item_composes_the_same_message_with_and_without_a_recorded_text() {
    let mut r = Rig::new().await;
    let seen = record(&r);
    let flow = r
        .put(vec![agent("a", json!({})), json!({"kind":"gate","id":"g","form":"confirm"}), agent("b", json!({}))])
        .await;
    for body in ["  \n\n  indented body  \n\n  ", "line one\r\nline two\r\n\r\n", ""] {
        let todo = r.todo().await;
        let mut c = r.td().local_cli_client();
        let stored: Todo = c
            .call(r.td(), methods::TODO_UPDATE, json!({ "id": todo, "title": "  Spaced title  ", "body": body }))
            .await
            .unwrap();
        let mut messages = Vec::new();
        for recorded in [true, false] {
            let run = r.start_on(&flow, &todo, json!({})).await.unwrap();
            r.wait_status(&run, FlowRunStatus::Waiting).await;
            if recorded {
                assert_eq!(
                    run_get(&r, &run).await.goal,
                    Some(FlowGoal { title: stored.title.clone(), body: stored.body.clone() })
                );
            } else {
                sqlx::query("UPDATE flow_runs SET goal = NULL WHERE id = ?")
                    .bind(&run)
                    .execute(r.td().ctx.store.pool())
                    .await
                    .unwrap();
            }
            seen.lock().unwrap().clear();
            approve(&r, &run).await;
            r.wait_status(&run, FlowRunStatus::Done).await;
            let sent = std::mem::take(&mut *seen.lock().unwrap());
            assert_eq!(sent.iter().map(|(s, _)| s.as_str()).collect::<Vec<_>>(), ["b"]);
            messages.push(sent[0].1.clone());
        }
        assert!(messages[0].contains(stored.title.as_str()), "{}", messages[0]);
        assert_eq!(messages[0], messages[1], "body {body:?}");
    }
    r.finish().await;
}
