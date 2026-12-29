//! 流程运行（docs/spec/daemon.md § 30.6、§ 30.10、§ 30.11、§ 30.12）：`flow.start` 的校验顺序和成功路径、`flow.runs`、
//! `flow.run_get`、运行的控制权限、`flow.config_*`，以及清单项上的 `runs`、`activity`、关闭和删除。测试关闭调度，直接写执行记录。

use anycon_daemon::flows::run_store::{flow_run_insert_on, FlowExecKind, NewRun};
use anycon_daemon::testutil::{TestClient, TestDaemon};
use anycon_protocol::*;
use serde_json::{json, Value};

const BUILTIN: &str = "builtin:plan-build-review";

fn id() -> String {
    uuid::Uuid::new_v4().to_string()
}

fn data(e: &RpcError) -> RpcErrorData {
    *e.data.clone().expect("error data")
}

/// （错误码, field, reason）
fn shape(e: &RpcError) -> (ErrorCode, Option<String>, Option<String>) {
    let d = data(e);
    (d.code, d.field, d.reason)
}

fn rejected(code: ErrorCode, field: &str, reason: &str) -> (ErrorCode, Option<String>, Option<String>) {
    (code, Some(field.into()), Some(reason.into()))
}

/// 测试用的 agent 没有声明 `no_push`：每个角色都要明确给 `false`。
fn roles_ok() -> Value {
    json!({ "planner": { "no_push": false }, "coder": { "no_push": false }, "reviewer": { "no_push": false } })
}

async fn add_todo(td: &TestDaemon, c: &mut TestClient, project: Option<&str>) -> Todo {
    let mut p = json!({ "id": id(), "title": "Zebra item" });
    if let Some(project) = project {
        p["project"] = json!(project);
    }
    c.call(td, methods::TODO_ADD, p).await.unwrap()
}

async fn start_raw(td: &TestDaemon, c: &mut TestClient, params: Value) -> Result<FlowStartResult, RpcError> {
    c.call(td, methods::FLOW_START, params).await
}

async fn start(td: &TestDaemon, c: &mut TestClient, todo: &str) -> FlowStartResult {
    start_raw(td, c, json!({ "todo_id": todo, "flow_id": BUILTIN, "roles": roles_ok() })).await.unwrap()
}

async fn get_todo(td: &TestDaemon, c: &mut TestClient, todo: &str) -> Todo {
    let r: TodoListResult = c.call(td, methods::TODO_LIST, json!({ "include_closed": true })).await.unwrap();
    r.todos.into_iter().find(|t| t.id == todo).expect("the todo exists")
}

async fn history(td: &TestDaemon, c: &mut TestClient, todo: &str) -> Vec<TodoEvent> {
    let r: TodoHistoryResult = c.call(td, methods::TODO_HISTORY, json!({ "id": todo })).await.unwrap();
    r.events
}

async fn audit(td: &TestDaemon, prefix: &str) -> Vec<AuditEntry> {
    let mut rows: Vec<AuditEntry> =
        td.ctx.audit.query(None, None, 1000).await.into_iter().filter(|e| e.action.starts_with(prefix)).collect();
    rows.reverse();
    rows
}

async fn run_count(td: &TestDaemon) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM flow_runs").fetch_one(td.ctx.store.pool()).await.unwrap()
}

/// 直接写库的一次运行（造大量数据和固定时间戳用）。
async fn insert_run(td: &TestDaemon, todo: &str, run_id: &str, status: FlowRunStatus, started_ms: u64) -> FlowRun {
    let run = FlowRun {
        lanes: vec![],
        id: run_id.into(),
        todo_id: todo.into(),
        flow_id: BUILTIN.into(),
        flow_name: "Plan, build, review".into(),
        project: "proj".into(),
        status,
        pause: None,
        gate: None,
        hold: None,
        roles: Default::default(),
        checks: Default::default(),
        limits: FlowLimits { max_dispatches: 74, deadline_ms: None },
        dispatches: 0,
        worktree: None,
        last_seq: 0,
        started_by: TodoActor { kind: TodoSourceKind::Local, id: None, device_id: None, session_id: None },
        started_ms,
        finished_ms: None,
        rework: None,
    };
    let flow = anycon_daemon::flows::builtin::plan_build_review();
    let new = NewRun {
        run: run.clone(),
        base: "refs/heads/main".into(),
        base_display: "main".into(),
        base_sha: "0".repeat(40),
        definition: anycon_daemon::flows::store::encode_definition(flow.format, &flow.roles, &flow.body).unwrap(),
        goal: None,
        rework_note: None,
    };
    let mut conn = td.ctx.store.pool().acquire().await.unwrap();
    flow_run_insert_on(&mut conn, &new).await.unwrap();
    run
}

fn exec(seq: u64, node: &str, status: FlowExecStatus, started_ms: u64) -> FlowExec {
    FlowExec {
        lane: None,
        merge: None,
        remote_node: None,
        branch: None,
        seq,
        node: node.into(),
        at: vec![],
        attempt: 1,
        status,
        session_id: None,
        input_sha: None,
        output_sha: None,
        outputs: Default::default(),
        draft: None,
        report: None,
        error: None,
        decided_by: None,
        started_ms,
        finished_ms: None,
    }
}

async fn setup() -> (TestDaemon, TestClient) {
    let mut td = TestDaemon::start_git(&[]).await;
    // 这里的测试自己写执行记录和会话：不让调度器的真 pass 接手
    td.set_flow_boot(anycon_daemon::flows::sched::FlowBoot { no_passes: true, pass: None });
    td.new_repo("proj");
    let c = td.local_cli_client();
    (td, c)
}

// ---------------------------------------------------------------- 开始

#[tokio::test]
async fn a_started_run_is_recorded_on_the_item_and_announced() {
    let (td, mut c) = setup().await;
    let mut watcher = td.client("phone");
    let item = add_todo(&td, &mut c, Some("proj")).await;
    // 交给 Twin 的项：开始运行就是接手
    let _: Todo = c.call(&td, methods::TODO_UPDATE, json!({ "id": item.id, "handler": "twin" })).await.unwrap();
    let _ = watcher.drain_now();

    let r = start(&td, &mut c, &item.id).await;
    let run = &r.run;
    assert_eq!(
        (run.todo_id.as_str(), run.flow_id.as_str(), run.flow_name.as_str()),
        (item.id.as_str(), BUILTIN, "Plan, build, review")
    );
    assert_eq!(
        (run.status, run.project.as_str(), run.dispatches, run.last_seq),
        (FlowRunStatus::Running, "proj", 0, 0)
    );
    assert_eq!(run.limits, FlowLimits { max_dispatches: 74, deadline_ms: None });
    assert!(run.pause.is_none() && run.gate.is_none() && run.hold.is_none() && run.worktree.is_none());
    assert_eq!(run.started_by.kind, TodoSourceKind::Local);
    assert_eq!(run.roles.keys().map(String::as_str).collect::<Vec<_>>(), vec!["coder", "planner", "reviewer"]);
    for role in run.roles.values() {
        assert_eq!((role.agent.as_str(), role.mode.as_str(), role.no_push), ("fake", "ask", false));
        assert!(role.model.is_some());
    }

    // 清单项：runs、处理人、activity
    assert_eq!(r.todo.runs, vec![run.id.clone()]);
    assert_eq!(r.todo.handler, TodoHandler::Me);
    assert_eq!(r.todo.activity, Some(TodoActivity::Working));
    assert!(r.todo.sessions.is_empty());
    let stored = get_todo(&td, &mut c, &item.id).await;
    assert_eq!(
        (stored.runs.clone(), stored.handler, stored.activity),
        (vec![run.id.clone()], TodoHandler::Me, Some(TodoActivity::Working))
    );
    assert!(stored.updated_ms > item.updated_ms);

    // 「经过」：先是处理人，再是 flow_started
    let events = history(&td, &mut c, &item.id).await;
    let kinds: Vec<&TodoEventData> = events.iter().map(|e| &e.data).collect();
    assert!(matches!(kinds[0], TodoEventData::FlowStarted { run_id, flow_id, flow_name, .. }
        if run_id == &run.id && flow_id == BUILTIN && flow_name == "Plan, build, review"));
    assert!(matches!(kinds[1], TodoEventData::Handler { from: TodoHandler::Twin, to: TodoHandler::Me, .. }));

    // 通知
    let seen: Vec<String> = watcher.drain_now().into_iter().map(|n| n.method).collect();
    for m in [methods::TODO_CHANGED, methods::TODO_EVENT, methods::FLOW_RUN_CHANGED] {
        assert!(seen.iter().any(|s| s == m), "missing {m}: {seen:?}");
    }

    // 审计：精确的内容，没有流程的名字和提示
    let rows = audit(&td, "flow.start").await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].target.as_deref(), Some(run.id.as_str()));
    let model = run.roles["coder"].model.clone();
    let role = json!({ "agent": "fake", "model": model, "mode": "ask", "no_push": false });
    assert_eq!(
        rows[0].detail,
        json!({
            "todo": item.id, "flow": BUILTIN, "project": "proj",
            "roles": { "coder": role, "planner": role, "reviewer": role },
            "limits": { "max_dispatches": 74 }
        })
    );
    let all = serde_json::to_string(&rows).unwrap();
    for word in ["Plan, build", "planner. Read", "Zebra"] {
        assert!(!all.contains(word), "audit leaked {word:?}");
    }
    td.shutdown().await;
}

#[tokio::test]
async fn a_retry_with_the_same_run_id_returns_the_same_run() {
    let (td, mut c) = setup().await;
    let item = add_todo(&td, &mut c, Some("proj")).await;
    let rid = id();
    let p = json!({ "todo_id": item.id, "flow_id": BUILTIN, "run_id": rid, "roles": roles_ok() });
    let first = start_raw(&td, &mut c, p.clone()).await.unwrap();
    assert_eq!(first.run.id, rid);
    let again = start_raw(&td, &mut c, p).await.unwrap();
    assert_eq!(again.run, first.run);
    assert_eq!(again.todo.runs, vec![rid.clone()]);
    assert_eq!(run_count(&td).await, 1);
    assert_eq!(audit(&td, "flow.start").await.len(), 1);
    // 同一个 run_id 用在另一项上，或者另一份流程上：不是重试
    let other = add_todo(&td, &mut c, Some("proj")).await;
    let e =
        start_raw(&td, &mut c, json!({ "todo_id": other.id, "flow_id": BUILTIN, "run_id": rid, "roles": roles_ok() }))
            .await
            .unwrap_err();
    assert_eq!(data(&e).field.as_deref(), Some("run_id"));
    let e = start_raw(&td, &mut c, json!({ "todo_id": item.id, "flow_id": id(), "run_id": rid })).await.unwrap_err();
    assert_eq!((data(&e).code, data(&e).field), (ErrorCode::Invalid, Some("run_id".into())));
    td.shutdown().await;
}

#[tokio::test]
async fn start_checks_in_the_documented_order_and_changes_nothing_when_it_refuses() {
    let (td, mut c) = setup().await;
    std::fs::create_dir_all(td.workspace.join("plain")).unwrap();
    let item = add_todo(&td, &mut c, Some("proj")).await;
    let twin_item = add_todo(&td, &mut c, Some("proj")).await;
    let twin_item: Todo =
        c.call(&td, methods::TODO_UPDATE, json!({ "id": twin_item.id, "handler": "twin" })).await.unwrap();
    let with = |extra: Value| {
        let mut p = json!({ "todo_id": item.id, "flow_id": BUILTIN, "roles": roles_ok() });
        for (k, v) in extra.as_object().unwrap() {
            p[k] = v.clone();
        }
        p
    };

    // 1. 参数的写法
    for (p, field) in [
        (with(json!({ "todo_id": "nope" })), "todo_id"),
        (with(json!({ "run_id": "nope" })), "run_id"),
        (with(json!({ "flow_id": "nope" })), "flow_id"),
    ] {
        let e = start_raw(&td, &mut c, p).await.unwrap_err();
        assert_eq!((data(&e).code, data(&e).field.as_deref()), (ErrorCode::Invalid, Some(field)));
    }
    // 3. 这一项不存在
    let e = start_raw(&td, &mut c, with(json!({ "todo_id": id() }))).await.unwrap_err();
    assert_eq!(data(&e).code, ErrorCode::NotFound);
    // 6. 流程不存在
    for flow in [id(), "builtin:nope".to_string()] {
        let e = start_raw(&td, &mut c, with(json!({ "flow_id": flow }))).await.unwrap_err();
        assert_eq!(data(&e).code, ErrorCode::NotFound);
    }
    // 6. 存档里的流程按当前版本重新校验：不认识的步骤 → unsupported；别的错误 → invalid
    let stored = |definition: Value| anycon_daemon::flows::store::FlowRow {
        id: id(),
        name: "newer".into(),
        definition: definition.to_string(),
        created_ms: 1,
        updated_ms: 1,
    };
    let newer = stored(json!({ "format": 1, "roles": { "dev": {} }, "body": [{ "kind": "teleport", "id": "x" }] }));
    td.ctx.store.flow_upsert(&newer).await.unwrap();
    let e = start_raw(&td, &mut c, with(json!({ "flow_id": newer.id }))).await.unwrap_err();
    assert_eq!(shape(&e), rejected(ErrorCode::Unsupported, "flow_id", "unsupported"));
    let broken = stored(
        json!({ "format": 2, "roles": { "dev": {} }, "body": [{ "kind": "gate", "id": "g", "form": "confirm" }] }),
    );
    td.ctx.store.flow_upsert(&broken).await.unwrap();
    let e = start_raw(&td, &mut c, with(json!({ "flow_id": broken.id }))).await.unwrap_err();
    assert_eq!(shape(&e), rejected(ErrorCode::Invalid, "flow_id", "format"));
    // 7. 项目
    let bare = add_todo(&td, &mut c, None).await;
    let e = start_raw(&td, &mut c, with(json!({ "todo_id": bare.id }))).await.unwrap_err();
    assert_eq!((data(&e).code, data(&e).field), (ErrorCode::Invalid, Some("project".into())));
    let e = start_raw(&td, &mut c, with(json!({ "project": "ghost" }))).await.unwrap_err();
    assert_eq!(data(&e).code, ErrorCode::NotFound);
    let e = start_raw(&td, &mut c, with(json!({ "project": "plain" }))).await.unwrap_err();
    assert_eq!((data(&e).code, data(&e).reason.as_deref()), (ErrorCode::Invalid, Some("not_worktree_ready")));
    let e = start_raw(&td, &mut c, with(json!({ "base": "no-such-ref" }))).await.unwrap_err();
    assert_eq!((data(&e).code, data(&e).reason.as_deref()), (ErrorCode::Invalid, Some("bad_base")));
    // 8. 角色
    let mut roles = roles_ok();
    roles["planner"]["agent"] = json!("ghost");
    let e = start_raw(&td, &mut c, with(json!({ "roles": roles }))).await.unwrap_err();
    assert_eq!(data(&e).code, ErrorCode::AgentUnavailable);
    assert_eq!(data(&e).field.as_deref(), Some("roles.planner.agent"));
    let mut roles = roles_ok();
    roles["coder"]["mode"] = json!("yolo");
    let e = start_raw(&td, &mut c, with(json!({ "roles": roles }))).await.unwrap_err();
    assert_eq!(shape(&e), rejected(ErrorCode::Invalid, "roles.coder.mode", "dangerous"));
    let mut roles = roles_ok();
    roles["coder"] = json!({});
    let e = start_raw(&td, &mut c, with(json!({ "roles": roles }))).await.unwrap_err();
    assert_eq!(shape(&e), rejected(ErrorCode::Unsupported, "roles.coder.no_push", "no_push"));
    let e = start_raw(&td, &mut c, with(json!({ "roles": { "ghost": {} } }))).await.unwrap_err();
    assert_eq!((data(&e).code, data(&e).field), (ErrorCode::Invalid, Some("roles.ghost".into())));
    let e = start_raw(&td, &mut c, with(json!({ "roles": { "x".repeat(5000): {} } }))).await.unwrap_err();
    assert_eq!(data(&e).field.as_deref(), Some("roles.?"));
    // 9. 上限
    for (limits, field) in [
        (json!({ "max_dispatches": 0 }), "limits.max_dispatches"),
        (json!({ "max_dispatches": 10001 }), "limits.max_dispatches"),
        (json!({ "deadline_ms": 1000 }), "limits.deadline_ms"),
    ] {
        let e = start_raw(&td, &mut c, with(json!({ "limits": limits }))).await.unwrap_err();
        assert_eq!((data(&e).code, data(&e).field.as_deref()), (ErrorCode::Invalid, Some(field)));
    }
    // 10. 节点
    let _: FlowConfigGetResult = c.call(&td, methods::FLOW_CONFIG_SET, json!({ "paused": true })).await.unwrap();
    let e = start_raw(&td, &mut c, with(json!({}))).await.unwrap_err();
    assert_eq!(shape(&e), rejected(ErrorCode::Invalid, "flow", "paused"));
    let _: FlowConfigGetResult =
        c.call(&td, methods::FLOW_CONFIG_SET, json!({ "paused": false, "daily_dispatches": 1 })).await.unwrap();
    let busy = insert_run(&td, &bare.id, &id(), FlowRunStatus::Done, 1).await;
    td.ctx
        .store
        .flow_exec_insert(
            &busy.id,
            FlowExecKind::Agent,
            &exec(1, "plan", FlowExecStatus::Ok, anycon_daemon::util::now_ms()),
        )
        .await
        .unwrap();
    let e = start_raw(&td, &mut c, with(json!({}))).await.unwrap_err();
    assert_eq!(shape(&e), rejected(ErrorCode::Invalid, "flow", "budget"));
    let _: FlowConfigGetResult =
        c.call(&td, methods::FLOW_CONFIG_SET, json!({ "daily_dispatches": 100 })).await.unwrap();

    // 交给 Twin 的项：一次开始失败了，处理人还是 Twin，也没有「经过」
    let e = start_raw(&td, &mut c, json!({ "todo_id": twin_item.id, "flow_id": BUILTIN, "roles": { "ghost": {} } }))
        .await
        .unwrap_err();
    assert_eq!(data(&e).field.as_deref(), Some("roles.ghost"));
    // 同时不满足两条时先报前面的：已关闭的项 + 不存在的流程 → closed
    let done_item = add_todo(&td, &mut c, Some("proj")).await;
    let _: Todo = c.call(&td, methods::TODO_UPDATE, json!({ "id": done_item.id, "state": "done" })).await.unwrap();
    let e = start_raw(&td, &mut c, json!({ "todo_id": done_item.id, "flow_id": id() })).await.unwrap_err();
    assert_eq!(shape(&e), rejected(ErrorCode::Invalid, "todo_id", "closed"));
    // 拒绝了的都没有留下任何东西
    assert_eq!(run_count(&td).await, 1, "only the run inserted by hand");
    assert!(get_todo(&td, &mut c, &item.id).await.runs.is_empty());
    assert!(audit(&td, "flow.start").await.is_empty());
    let same = get_todo(&td, &mut c, &twin_item.id).await;
    assert_eq!(
        (same.handler, same.runs.is_empty(), same.updated_ms == twin_item.updated_ms),
        (TodoHandler::Twin, true, true)
    );
    assert!(history(&td, &mut c, &twin_item.id)
        .await
        .iter()
        .all(|e| !matches!(e.data, TodoEventData::FlowStarted { .. })));
    assert!(history(&td, &mut c, &item.id).await.iter().all(|e| !matches!(e.data, TodoEventData::FlowStarted { .. })));

    // 5. 项的状态（用同一项一路试）
    let ok = start(&td, &mut c, &item.id).await;
    let e = start_raw(&td, &mut c, with(json!({}))).await.unwrap_err();
    assert_eq!(shape(&e), rejected(ErrorCode::Invalid, "todo_id", "run_active"));
    assert_eq!(data(&e).run_id.as_deref(), Some(ok.run.id.as_str()));
    let _: Todo = c.call(&td, methods::TODO_UPDATE, json!({ "id": item.id, "state": "done" })).await.unwrap();
    let e = start_raw(&td, &mut c, with(json!({}))).await.unwrap_err();
    assert_eq!(shape(&e), rejected(ErrorCode::Invalid, "todo_id", "closed"));
    let template: Todo = c
        .call(
            &td,
            methods::TODO_ADD,
            json!({ "id": id(), "title": "T", "project": "proj", "repeat": { "kind": "daily", "at": "09:00" } }),
        )
        .await
        .unwrap();
    let e = start_raw(&td, &mut c, with(json!({ "todo_id": template.id }))).await.unwrap_err();
    assert_eq!(shape(&e), rejected(ErrorCode::Invalid, "todo_id", "repeat_template"));
    td.shutdown().await;
}

#[tokio::test]
async fn an_item_takes_at_most_twenty_runs() {
    let (td, mut c) = setup().await;
    let item = add_todo(&td, &mut c, Some("proj")).await;
    for i in 0..20u64 {
        insert_run(&td, &item.id, &id(), FlowRunStatus::Done, 100 + i).await;
    }
    assert_eq!(get_todo(&td, &mut c, &item.id).await.runs.len(), 20);
    let e = start_raw(&td, &mut c, json!({ "todo_id": item.id, "flow_id": BUILTIN, "roles": roles_ok() }))
        .await
        .unwrap_err();
    assert_eq!(shape(&e), rejected(ErrorCode::Invalid, "todo_id", "too_many_runs"));
    td.shutdown().await;
}

#[tokio::test]
async fn an_agent_connection_cannot_start_cancel_or_configure_but_can_read() {
    let (td, mut c) = setup().await;
    let mut mcp = td.local_mcp_client();
    let item = add_todo(&td, &mut c, Some("proj")).await;
    let e = start_raw(&td, &mut mcp, json!({ "todo_id": item.id, "flow_id": BUILTIN, "roles": roles_ok() }))
        .await
        .unwrap_err();
    assert_eq!(data(&e).code, ErrorCode::Forbidden);
    let r = start(&td, &mut c, &item.id).await;
    for (method, params) in [
        (methods::FLOW_RUN_CANCEL, json!({ "id": r.run.id })),
        (methods::FLOW_RUN_PAUSE, json!({ "id": r.run.id })),
        (methods::FLOW_RUN_RESUME, json!({ "id": r.run.id })),
        (methods::FLOW_GATE_ANSWER, json!({ "run_id": r.run.id, "seq": 1, "decision": "stop" })),
    ] {
        let e = mcp.call::<FlowRun>(&td, method, params).await.unwrap_err();
        assert_eq!(data(&e).code, ErrorCode::Forbidden, "{method}");
    }
    let e =
        mcp.call::<FlowConfigGetResult>(&td, methods::FLOW_CONFIG_SET, json!({ "paused": true })).await.unwrap_err();
    assert_eq!(data(&e).code, ErrorCode::Forbidden);
    let runs: FlowRunsResult = mcp.call(&td, methods::FLOW_RUNS, json!({})).await.unwrap();
    assert_eq!(runs.runs.len(), 1);
    let got: FlowRunGetResult = mcp.call(&td, methods::FLOW_RUN_GET, json!({ "id": r.run.id })).await.unwrap();
    assert_eq!(got.run.id, r.run.id);
    let cfg: FlowConfigGetResult = mcp.call(&td, methods::FLOW_CONFIG_GET, json!({})).await.unwrap();
    assert!(!cfg.config.paused);
    td.shutdown().await;
}

// ---------------------------------------------------------------- 读

#[tokio::test]
async fn run_get_returns_the_snapshot_even_after_the_flow_changes() {
    let (td, mut c) = setup().await;
    let item = add_todo(&td, &mut c, Some("proj")).await;
    let fid = id();
    let def = |name: &str, prompt: &str| {
        json!({ "id": fid, "name": name, "format": 1, "roles": { "dev": {} },
                "body": [{ "kind": "agent", "id": "a", "role": "dev", "prompt": prompt }] })
    };
    let _: Flow =
        c.call(&td, methods::FLOW_PUT, json!({ "flow": def("Original", "do the first thing") })).await.unwrap();
    let r =
        start_raw(&td, &mut c, json!({ "todo_id": item.id, "flow_id": fid, "roles": { "dev": { "no_push": false } } }))
            .await
            .unwrap();
    assert_eq!((r.run.flow_name.as_str(), r.run.limits.max_dispatches), ("Original", 1));
    let _: Flow = c.call(&td, methods::FLOW_PUT, json!({ "flow": def("Changed", "do something else") })).await.unwrap();
    let _: Empty = c.call(&td, methods::FLOW_DELETE, json!({ "id": fid })).await.unwrap();
    td.ctx
        .store
        .flow_exec_insert(&r.run.id, FlowExecKind::Agent, &exec(1, "a", FlowExecStatus::Running, 5))
        .await
        .unwrap();
    td.ctx.store.flow_exec_insert(&r.run.id, FlowExecKind::Agent, &exec(2, "a", FlowExecStatus::Ok, 6)).await.unwrap();

    let got: FlowRunGetResult = c.call(&td, methods::FLOW_RUN_GET, json!({ "id": r.run.id })).await.unwrap();
    assert_eq!((got.flow.id.as_str(), got.flow.name.as_str(), got.flow.builtin), (fid.as_str(), "Original", false));
    assert_eq!((got.flow.created_ms, got.flow.updated_ms), (0, 0));
    assert_eq!(got.flow.bounds, FlowBounds { max_dispatches: 1, max_parallel: 1, max_judge_calls: 0 });
    assert!(matches!(&got.flow.body[0], FlowNode::Agent { prompt, .. } if prompt == "do the first thing"));
    assert_eq!(got.execs.iter().map(|e| e.seq).collect::<Vec<_>>(), vec![1, 2]);
    assert!(!got.has_more);
    let after: FlowRunGetResult =
        c.call(&td, methods::FLOW_RUN_GET, json!({ "id": r.run.id, "after_seq": 1 })).await.unwrap();
    assert_eq!(after.execs.iter().map(|e| e.seq).collect::<Vec<_>>(), vec![2]);

    // 内置模板的快照
    let item2 = add_todo(&td, &mut c, Some("proj")).await;
    let b = start(&td, &mut c, &item2.id).await;
    let got: FlowRunGetResult = c.call(&td, methods::FLOW_RUN_GET, json!({ "id": b.run.id })).await.unwrap();
    assert!(got.flow.builtin);
    assert_eq!(got.flow.bounds.max_dispatches, 74);

    // 错误
    let e = c.call::<FlowRunGetResult>(&td, methods::FLOW_RUN_GET, json!({ "id": "nope" })).await.unwrap_err();
    assert_eq!((data(&e).code, data(&e).field), (ErrorCode::Invalid, Some("id".into())));
    let e = c.call::<FlowRunGetResult>(&td, methods::FLOW_RUN_GET, json!({ "id": id() })).await.unwrap_err();
    assert_eq!(data(&e).code, ErrorCode::NotFound);
    assert!(e.message.len() < 100);
    td.shutdown().await;
}

#[tokio::test]
async fn run_get_pages_the_executions() {
    let (td, mut c) = setup().await;
    let item = add_todo(&td, &mut c, Some("proj")).await;
    let run = insert_run(&td, &item.id, &id(), FlowRunStatus::Running, 10).await;
    for seq in 1..=205u64 {
        td.ctx
            .store
            .flow_exec_insert(&run.id, FlowExecKind::Agent, &exec(seq, "plan", FlowExecStatus::Ok, seq))
            .await
            .unwrap();
    }
    let first: FlowRunGetResult = c.call(&td, methods::FLOW_RUN_GET, json!({ "id": run.id })).await.unwrap();
    assert_eq!((first.execs.len(), first.has_more, first.execs[0].seq), (200, true, 1));
    let rest: FlowRunGetResult =
        c.call(&td, methods::FLOW_RUN_GET, json!({ "id": run.id, "after_seq": 200 })).await.unwrap();
    assert_eq!((rest.execs.len(), rest.has_more), (5, false));
    td.shutdown().await;
}

#[tokio::test]
async fn runs_are_listed_newest_first_with_filters_and_paging() {
    let (td, mut c) = setup().await;
    let a = add_todo(&td, &mut c, Some("proj")).await;
    let b = add_todo(&td, &mut c, Some("proj")).await;
    let r1 = insert_run(&td, &a.id, &id(), FlowRunStatus::Done, 100).await;
    let r2 = insert_run(&td, &b.id, &id(), FlowRunStatus::Running, 200).await;
    let r3 = insert_run(&td, &a.id, &id(), FlowRunStatus::Paused, 300).await;
    let r4 = insert_run(&td, &b.id, &id(), FlowRunStatus::Cancelled, 400).await;
    let ids = |r: &FlowRunsResult| r.runs.iter().map(|x| x.id.clone()).collect::<Vec<_>>();
    let all: FlowRunsResult = c.call(&td, methods::FLOW_RUNS, json!({})).await.unwrap();
    assert_eq!((ids(&all), all.has_more), (vec![r4.id.clone(), r3.id.clone(), r2.id.clone(), r1.id.clone()], false));
    let of_a: FlowRunsResult = c.call(&td, methods::FLOW_RUNS, json!({ "todo_id": a.id })).await.unwrap();
    assert_eq!(ids(&of_a), vec![r3.id.clone(), r1.id.clone()]);
    let active: FlowRunsResult = c.call(&td, methods::FLOW_RUNS, json!({ "active_only": true })).await.unwrap();
    assert_eq!(ids(&active), vec![r3.id.clone(), r2.id.clone()]);
    let page1: FlowRunsResult = c.call(&td, methods::FLOW_RUNS, json!({ "limit": 2 })).await.unwrap();
    assert_eq!((ids(&page1), page1.has_more), (vec![r4.id.clone(), r3.id.clone()], true));
    let page2: FlowRunsResult = c.call(&td, methods::FLOW_RUNS, json!({ "limit": 2, "before_ms": 300 })).await.unwrap();
    assert_eq!((ids(&page2), page2.has_more), (vec![r2.id.clone(), r1.id.clone()], false));
    let e = c.call::<FlowRunsResult>(&td, methods::FLOW_RUNS, json!({ "todo_id": "nope" })).await.unwrap_err();
    assert_eq!((data(&e).code, data(&e).field), (ErrorCode::Invalid, Some("todo_id".into())));
    td.shutdown().await;
}

#[tokio::test]
async fn resume_validates_merge_reason_and_requires_an_existing_merge_execution() {
    let (td, mut c) = setup().await;
    let item = add_todo(&td, &mut c, Some("proj")).await;
    let run = start(&td, &mut c, &item.id).await.run;
    let _: FlowRun = c.call(&td, methods::FLOW_RUN_PAUSE, json!({"id":run.id})).await.unwrap();
    let error = c
        .call::<FlowRun>(&td, methods::FLOW_RUN_RESUME, json!({"id":run.id,"merge":{"action":"drop"}}))
        .await
        .unwrap_err();
    assert_eq!(shape(&error), rejected(ErrorCode::Invalid, "merge", "unexpected"));
    let pause = FlowPause {
        reason: FlowPauseReason::MergeConflict,
        node: Some("p".into()),
        seq: None,
        resume_at_ms: None,
        detail: None,
    };
    sqlx::query("UPDATE flow_runs SET pause = ? WHERE id = ?")
        .bind(serde_json::to_string(&pause).unwrap())
        .bind(&run.id)
        .execute(td.ctx.store.pool())
        .await
        .unwrap();
    for (param, why) in [(json!({}), "required"), (json!({"merge":{"action":"agent","role":"coder"}}), "changed")] {
        let mut request = param;
        request["id"] = json!(run.id);
        let error = c.call::<FlowRun>(&td, methods::FLOW_RUN_RESUME, request).await.unwrap_err();
        assert_eq!(shape(&error), rejected(ErrorCode::Invalid, "merge", why));
        let stored = td.ctx.store.flow_run_get(&run.id).await.unwrap().unwrap();
        assert_eq!(stored.status, FlowRunStatus::Paused);
        assert_eq!(stored.pause.as_ref(), Some(&pause));
    }
    td.shutdown().await;
}

// ---------------------------------------------------------------- 取消、关闭、删除

#[tokio::test]
async fn cancelling_a_run_fails_its_unfinished_executions_and_records_the_end() {
    let (td, mut c) = setup().await;
    let mut watcher = td.client("phone");
    let item = add_todo(&td, &mut c, Some("proj")).await;
    let r = start(&td, &mut c, &item.id).await;
    td.ctx
        .store
        .flow_exec_insert(&r.run.id, FlowExecKind::Agent, &exec(1, "plan", FlowExecStatus::Ok, 5))
        .await
        .unwrap();
    td.ctx
        .store
        .flow_exec_insert(&r.run.id, FlowExecKind::Agent, &exec(2, "build", FlowExecStatus::Running, 6))
        .await
        .unwrap();
    td.ctx
        .store
        .flow_exec_insert(&r.run.id, FlowExecKind::Gate, &exec(3, "approve", FlowExecStatus::Waiting, 7))
        .await
        .unwrap();
    let _ = watcher.drain_now();

    let cancelled: FlowRun = c.call(&td, methods::FLOW_RUN_CANCEL, json!({ "id": r.run.id })).await.unwrap();
    assert_eq!(cancelled.status, FlowRunStatus::Cancelled);
    assert!(cancelled.pause.is_none() && cancelled.gate.is_none());
    assert!(cancelled.finished_ms.is_some());
    let got: FlowRunGetResult = c.call(&td, methods::FLOW_RUN_GET, json!({ "id": r.run.id })).await.unwrap();
    assert_eq!(got.run, cancelled);
    let states: Vec<(FlowExecStatus, Option<String>, bool)> = got
        .execs
        .iter()
        .map(|e| (e.status, e.error.as_ref().map(|x| x.code.clone()), e.finished_ms.is_some()))
        .collect();
    assert_eq!(
        states,
        vec![
            (FlowExecStatus::Ok, None, false),
            (FlowExecStatus::Failed, Some("cancelled".into()), true),
            (FlowExecStatus::Failed, Some("cancelled".into()), true),
        ]
    );
    let events = history(&td, &mut c, &item.id).await;
    assert!(
        matches!(&events[0].data, TodoEventData::FlowFinished { run_id, outcome: FlowRunOutcome::Cancelled, dispatches: 0 } if run_id == &r.run.id)
    );
    let rows = audit(&td, "flow.cancel").await;
    assert_eq!(
        (rows.len(), rows[0].target.as_deref(), rows[0].detail.clone()),
        (1, Some(r.run.id.as_str()), json!({}))
    );
    assert_eq!(get_todo(&td, &mut c, &item.id).await.activity, None);
    let seen: Vec<String> = watcher.drain_now().into_iter().map(|n| n.method).collect();
    for m in [methods::FLOW_RUN_CHANGED, methods::TODO_EVENT, methods::TODO_CHANGED] {
        assert!(seen.iter().any(|s| s == m), "missing {m}: {seen:?}");
    }

    let e = c.call::<FlowRun>(&td, methods::FLOW_RUN_CANCEL, json!({ "id": r.run.id })).await.unwrap_err();
    assert_eq!((data(&e).code, data(&e).reason.as_deref()), (ErrorCode::Invalid, Some("finished")));
    let e = c.call::<FlowRun>(&td, methods::FLOW_RUN_CANCEL, json!({ "id": id() })).await.unwrap_err();
    assert_eq!(data(&e).code, ErrorCode::NotFound);
    // 取消之后可以在这一项上再开始一次
    let again = start(&td, &mut c, &item.id).await;
    assert_eq!(again.todo.runs.len(), 2);
    td.shutdown().await;
}

#[tokio::test]
async fn closing_an_item_cancels_its_run_first_and_deleting_it_removes_the_runs() {
    let (td, mut c) = setup().await;
    let item = add_todo(&td, &mut c, Some("proj")).await;
    let r = start(&td, &mut c, &item.id).await;
    td.ctx
        .store
        .flow_exec_insert(&r.run.id, FlowExecKind::Agent, &exec(1, "plan", FlowExecStatus::Running, 6))
        .await
        .unwrap();
    let closed: Todo = c.call(&td, methods::TODO_UPDATE, json!({ "id": item.id, "state": "done" })).await.unwrap();
    assert_eq!((closed.state, closed.activity), (TodoState::Done, None));
    let got: FlowRunGetResult = c.call(&td, methods::FLOW_RUN_GET, json!({ "id": r.run.id })).await.unwrap();
    assert_eq!(got.run.status, FlowRunStatus::Cancelled);
    assert_eq!(got.execs[0].error.as_ref().map(|e| e.code.as_str()), Some("cancelled"));
    let events = history(&td, &mut c, &item.id).await;
    assert!(events
        .iter()
        .any(|e| matches!(e.data, TodoEventData::FlowFinished { outcome: FlowRunOutcome::Cancelled, .. })));
    assert_eq!(audit(&td, "flow.cancel").await.len(), 1);

    // 删除：运行和执行记录一起删
    let _: Empty = c.call(&td, methods::TODO_DELETE, json!({ "id": item.id })).await.unwrap();
    let left: i64 = sqlx::query_scalar("SELECT (SELECT COUNT(*) FROM flow_runs) + (SELECT COUNT(*) FROM flow_execs)")
        .fetch_one(td.ctx.store.pool())
        .await
        .unwrap();
    assert_eq!(left, 0);
    let e = c.call::<FlowRunGetResult>(&td, methods::FLOW_RUN_GET, json!({ "id": r.run.id })).await.unwrap_err();
    assert_eq!(data(&e).code, ErrorCode::NotFound);
    td.shutdown().await;
}

#[tokio::test]
async fn the_activity_of_an_item_follows_its_latest_run() {
    let (td, mut c) = setup().await;
    let item = add_todo(&td, &mut c, Some("proj")).await;
    for (status, want) in [
        (FlowRunStatus::Running, TodoActivity::Working),
        (FlowRunStatus::Waiting, TodoActivity::Waiting),
        (FlowRunStatus::Paused, TodoActivity::Waiting),
        (FlowRunStatus::Done, TodoActivity::Review),
    ] {
        sqlx::query("DELETE FROM flow_runs").execute(td.ctx.store.pool()).await.unwrap();
        insert_run(&td, &item.id, &id(), status, 10).await;
        assert_eq!(get_todo(&td, &mut c, &item.id).await.activity, Some(want), "{status:?}");
    }
    // 最近的一次说了算
    insert_run(&td, &item.id, &id(), FlowRunStatus::Running, 20).await;
    assert_eq!(get_todo(&td, &mut c, &item.id).await.activity, Some(TodoActivity::Working));
    // 取消是人的决定：被取消的运行不算，只有它的项没有 activity
    sqlx::query("DELETE FROM flow_runs").execute(td.ctx.store.pool()).await.unwrap();
    insert_run(&td, &item.id, &id(), FlowRunStatus::Cancelled, 30).await;
    let cancelled = get_todo(&td, &mut c, &item.id).await;
    assert_eq!((cancelled.activity, cancelled.runs.len()), (None, 1));
    td.shutdown().await;
}

// ---------------------------------------------------------------- 节点设置

#[tokio::test]
async fn config_has_defaults_ranges_and_only_changed_keys_are_written() {
    let (td, mut c) = setup().await;
    let mut watcher = td.client("phone");
    let got: FlowConfigGetResult = c.call(&td, methods::FLOW_CONFIG_GET, json!({})).await.unwrap();
    assert_eq!(got.config, FlowConfig { paused: false, daily_dispatches: 100, max_sessions: 2 });
    assert_eq!((got.today.dispatches, got.active_sessions), (0, 0));

    // 取值范围：max_sessions 最多 sessions.max_concurrent - 1（缺省 6 个并发，所以 5）
    for (p, field) in [
        (json!({ "daily_dispatches": 0 }), "daily_dispatches"),
        (json!({ "daily_dispatches": 1001 }), "daily_dispatches"),
        (json!({ "max_sessions": 0 }), "max_sessions"),
        (json!({ "max_sessions": 6 }), "max_sessions"),
    ] {
        let e = c.call::<FlowConfigGetResult>(&td, methods::FLOW_CONFIG_SET, p).await.unwrap_err();
        assert_eq!((data(&e).code, data(&e).field.as_deref()), (ErrorCode::Invalid, Some(field)));
    }
    let _ = watcher.drain_now();
    let set: FlowConfigGetResult = c
        .call(&td, methods::FLOW_CONFIG_SET, json!({ "daily_dispatches": 7, "max_sessions": 5, "paused": false }))
        .await
        .unwrap();
    assert_eq!(set.config, FlowConfig { paused: false, daily_dispatches: 7, max_sessions: 5 });
    let rows = audit(&td, "flow.config").await;
    assert_eq!(rows.len(), 1);
    assert_eq!(
        rows[0].detail,
        json!({ "old": { "daily_dispatches": 100, "max_sessions": 2 }, "new": { "daily_dispatches": 7, "max_sessions": 5 } })
    );
    let n = watcher
        .wait_notification(std::time::Duration::from_secs(5), |n| n.method == methods::FLOW_CONFIG_CHANGED)
        .await
        .expect("flow.config_changed");
    let ch: FlowConfigChanged = serde_json::from_value(n.params).unwrap();
    assert_eq!(ch.config, set.config);
    // 没有变化：不审计、不通知
    let _ = watcher.drain_now();
    let same: FlowConfigGetResult =
        c.call(&td, methods::FLOW_CONFIG_SET, json!({ "daily_dispatches": 7 })).await.unwrap();
    assert_eq!(same.config, set.config);
    assert_eq!(audit(&td, "flow.config").await.len(), 1);
    assert!(watcher.drain_now().iter().all(|n| n.method != methods::FLOW_CONFIG_CHANGED));
    let after: FlowConfigGetResult = c.call(&td, methods::FLOW_CONFIG_GET, json!({})).await.unwrap();
    assert_eq!(after.config, set.config);
    td.shutdown().await;
}

#[tokio::test]
async fn today_and_active_counts_come_from_the_executions() {
    let (td, mut c) = setup().await;
    let item = add_todo(&td, &mut c, Some("proj")).await;
    let run = insert_run(&td, &item.id, &id(), FlowRunStatus::Running, 10).await;
    let now = anycon_daemon::util::now_ms();
    td.ctx
        .store
        .flow_exec_insert(&run.id, FlowExecKind::Agent, &exec(1, "plan", FlowExecStatus::Ok, now))
        .await
        .unwrap();
    td.ctx
        .store
        .flow_exec_insert(&run.id, FlowExecKind::Agent, &exec(2, "build", FlowExecStatus::Running, now))
        .await
        .unwrap();
    // gate 的执行不算派发，也不算在跑的会话
    td.ctx
        .store
        .flow_exec_insert(&run.id, FlowExecKind::Gate, &exec(3, "approve", FlowExecStatus::Waiting, now))
        .await
        .unwrap();
    // 很久以前的不算今天
    td.ctx
        .store
        .flow_exec_insert(&run.id, FlowExecKind::Agent, &exec(4, "wrap", FlowExecStatus::Ok, 1000))
        .await
        .unwrap();
    let got: FlowConfigGetResult = c.call(&td, methods::FLOW_CONFIG_GET, json!({})).await.unwrap();
    assert_eq!((got.today.dispatches, got.active_sessions), (2, 1));
    for (seq, kind) in [(5, FlowExecKind::Check), (6, FlowExecKind::Judge)] {
        td.ctx.store.flow_exec_insert(&run.id, kind, &exec(seq, "step", FlowExecStatus::Running, now)).await.unwrap();
    }
    let rows = td.ctx.store.flow_execs_all(&run.id).await.unwrap();
    assert_eq!((rows[4].kind, rows[5].kind), (FlowExecKind::Check, FlowExecKind::Judge));
    let got: FlowConfigGetResult = c.call(&td, methods::FLOW_CONFIG_GET, json!({})).await.unwrap();
    assert_eq!((got.today.dispatches, got.active_sessions), (2, 2));
    // 暂停着的运行里还没收尾的 running 执行不占名额（它的会话不在跑）
    let other = add_todo(&td, &mut c, Some("proj")).await;
    let paused = insert_run(&td, &other.id, &id(), FlowRunStatus::Paused, 11).await;
    td.ctx
        .store
        .flow_exec_insert(&paused.id, FlowExecKind::Agent, &exec(1, "build", FlowExecStatus::Running, now))
        .await
        .unwrap();
    let got: FlowConfigGetResult = c.call(&td, methods::FLOW_CONFIG_GET, json!({})).await.unwrap();
    assert_eq!((got.today.dispatches, got.active_sessions), (3, 2));
    td.shutdown().await;
}

// ---------------------------------------------------------------- 开始的细节

#[tokio::test]
async fn start_changes_the_item_only_when_it_has_to() {
    let (td, mut c) = setup().await;
    std::fs::create_dir_all(td.workspace.join("other")).unwrap();
    td.new_repo("other");
    // 收下了的、`me` 处理的项，项目相同：开始运行不动 `updated_ms`
    let calm = add_todo(&td, &mut c, Some("proj")).await;
    let r = start(&td, &mut c, &calm.id).await;
    assert_eq!(r.todo.updated_ms, calm.updated_ms);
    assert_eq!(get_todo(&td, &mut c, &calm.id).await.updated_ms, calm.updated_ms);
    // 请求给了另一个项目：写回，`updated_ms` 变
    let moving = add_todo(&td, &mut c, Some("proj")).await;
    let r = start_raw(
        &td,
        &mut c,
        json!({ "todo_id": moving.id, "flow_id": BUILTIN, "project": "other", "roles": roles_ok() }),
    )
    .await
    .unwrap();
    assert_eq!((r.todo.project.as_deref(), r.run.project.as_str()), (Some("other"), "other"));
    assert!(r.todo.updated_ms > moving.updated_ms);
    // 项目缺省的项：用请求给的
    let bare = add_todo(&td, &mut c, None).await;
    let r = start_raw(
        &td,
        &mut c,
        json!({ "todo_id": bare.id, "flow_id": BUILTIN, "project": "proj", "roles": roles_ok() }),
    )
    .await
    .unwrap();
    assert_eq!(r.todo.project.as_deref(), Some("proj"));
    // agent 记的、还没人收下的项：开始运行就是收下
    let drafted: Todo = c
        .call(&td, methods::TODO_ADD, json!({ "id": id(), "title": "Zebra", "project": "proj", "agent": true }))
        .await
        .unwrap();
    assert!(drafted.unreviewed);
    let r = start(&td, &mut c, &drafted.id).await;
    assert!(!r.todo.unreviewed);
    assert!(r.todo.updated_ms > drafted.updated_ms);
    td.shutdown().await;
}

#[tokio::test]
async fn starting_a_twin_handled_item_voids_the_twins_open_questions() {
    let (td, mut c) = setup().await;
    let item = add_todo(&td, &mut c, Some("proj")).await;
    let _: Todo = c.call(&td, methods::TODO_UPDATE, json!({ "id": item.id, "handler": "twin" })).await.unwrap();
    let question = TwinQuestion {
        id: id(),
        todo_id: item.id.clone(),
        question: "which one".into(),
        options: vec![],
        status: TwinQuestionStatus::Open,
        created_ms: 1,
        answered_ms: None,
        answer: None,
        answered_by: None,
    };
    td.ctx.store.save_twin_question("local", &question).await.unwrap();
    let before: TwinQuestionsResult =
        c.call(&td, methods::TWIN_QUESTIONS, json!({ "open_only": false })).await.unwrap();
    assert!(before.questions.iter().any(|q| q.id == question.id && q.status == TwinQuestionStatus::Open));
    start(&td, &mut c, &item.id).await;
    let after: TwinQuestionsResult = c.call(&td, methods::TWIN_QUESTIONS, json!({ "open_only": false })).await.unwrap();
    assert!(after.questions.iter().any(|q| q.id == question.id && q.status == TwinQuestionStatus::Void));
    td.shutdown().await;
}

#[tokio::test]
async fn an_item_added_by_another_nodes_twin_cannot_start_a_run() {
    let (td, mut c) = setup().await;
    let item = add_todo(&td, &mut c, Some("proj")).await;
    sqlx::query("UPDATE todos SET source_kind = 'twin', state = 'done', closed_ms = 1 WHERE id = ?")
        .bind(&item.id)
        .execute(td.ctx.store.pool())
        .await
        .unwrap();
    // 同时已经关闭：先报来源
    let e = start_raw(&td, &mut c, json!({ "todo_id": item.id, "flow_id": BUILTIN, "roles": roles_ok() }))
        .await
        .unwrap_err();
    assert_eq!(shape(&e), rejected(ErrorCode::Invalid, "todo_id", "twin_source"));
    td.shutdown().await;
}

#[tokio::test]
async fn two_concurrent_starts_on_one_item_let_exactly_one_win() {
    let (td, mut c) = setup().await;
    let mut other = td.local_cli_client();
    let item = add_todo(&td, &mut c, Some("proj")).await;
    let p = json!({ "todo_id": item.id, "flow_id": BUILTIN, "roles": roles_ok() });
    let (a, b) = tokio::join!(start_raw(&td, &mut c, p.clone()), start_raw(&td, &mut other, p));
    let (ok, err) = match (a, b) {
        (Ok(r), Err(e)) | (Err(e), Ok(r)) => (r, e),
        other => panic!("exactly one start must win: {other:?}"),
    };
    assert_eq!(shape(&err), rejected(ErrorCode::Invalid, "todo_id", "run_active"));
    assert_eq!(data(&err).run_id.as_deref(), Some(ok.run.id.as_str()));
    assert_eq!(run_count(&td).await, 1);
    td.shutdown().await;
}

#[tokio::test]
async fn a_retry_after_the_run_was_cancelled_returns_the_cancelled_run() {
    let (td, mut c) = setup().await;
    let item = add_todo(&td, &mut c, Some("proj")).await;
    let rid = id();
    let p = json!({ "todo_id": item.id, "flow_id": BUILTIN, "run_id": rid, "roles": roles_ok() });
    start_raw(&td, &mut c, p.clone()).await.unwrap();
    let _: FlowRun = c.call(&td, methods::FLOW_RUN_CANCEL, json!({ "id": rid })).await.unwrap();
    let again = start_raw(&td, &mut c, p).await.unwrap();
    assert_eq!((again.run.id.as_str(), again.run.status), (rid.as_str(), FlowRunStatus::Cancelled));
    assert_eq!(run_count(&td).await, 1);
    assert_eq!(again.todo.runs, vec![rid]);
    td.shutdown().await;
}

#[tokio::test]
async fn started_ms_is_strictly_increasing_and_paging_with_limit_one_loses_nothing() {
    let (td, mut c) = setup().await;
    let mut started = vec![];
    for _ in 0..3 {
        let item = add_todo(&td, &mut c, Some("proj")).await;
        started.push(start(&td, &mut c, &item.id).await.run);
    }
    assert!(started[0].started_ms < started[1].started_ms && started[1].started_ms < started[2].started_ms);
    let mut seen = vec![];
    let mut before: Option<u64> = None;
    loop {
        let mut p = json!({ "limit": 1 });
        if let Some(b) = before {
            p["before_ms"] = json!(b);
        }
        let page: FlowRunsResult = c.call(&td, methods::FLOW_RUNS, p).await.unwrap();
        assert_eq!(page.runs.len(), 1);
        seen.push(page.runs[0].id.clone());
        before = Some(page.runs[0].started_ms);
        if !page.has_more {
            break;
        }
    }
    assert_eq!(seen, vec![started[2].id.clone(), started[1].id.clone(), started[0].id.clone()]);
    // 同一项的 `Todo.runs` 和这个顺序相反：旧的在前
    let item = add_todo(&td, &mut c, Some("proj")).await;
    let first = start(&td, &mut c, &item.id).await.run;
    let _: FlowRun = c.call(&td, methods::FLOW_RUN_CANCEL, json!({ "id": first.id })).await.unwrap();
    let second = start(&td, &mut c, &item.id).await.run;
    assert_eq!(get_todo(&td, &mut c, &item.id).await.runs, vec![first.id, second.id]);
    td.shutdown().await;
}

#[tokio::test]
async fn inserting_executions_keeps_last_seq_in_step() {
    let (td, mut c) = setup().await;
    let item = add_todo(&td, &mut c, Some("proj")).await;
    let run = insert_run(&td, &item.id, &id(), FlowRunStatus::Running, 10).await;
    for seq in 1..=3u64 {
        td.ctx
            .store
            .flow_exec_insert(&run.id, FlowExecKind::Agent, &exec(seq, "plan", FlowExecStatus::Ok, seq))
            .await
            .unwrap();
        let cur: FlowRunGetResult = c.call(&td, methods::FLOW_RUN_GET, json!({ "id": run.id })).await.unwrap();
        assert_eq!(cur.run.last_seq, seq);
    }
    td.shutdown().await;
}

#[tokio::test]
async fn deleting_an_item_cancels_its_active_run_with_full_effects() {
    let (td, mut c) = setup().await;
    let mut watcher = td.client("phone");
    let item = add_todo(&td, &mut c, Some("proj")).await;
    let r = start(&td, &mut c, &item.id).await;
    td.ctx
        .store
        .flow_exec_insert(&r.run.id, FlowExecKind::Agent, &exec(1, "plan", FlowExecStatus::Running, 6))
        .await
        .unwrap();
    let _ = watcher.drain_now();
    let _: Empty = c.call(&td, methods::TODO_DELETE, json!({ "id": item.id })).await.unwrap();
    let rows = audit(&td, "flow.cancel").await;
    assert_eq!((rows.len(), rows[0].target.as_deref()), (1, Some(r.run.id.as_str())));
    let seen = watcher.drain_now();
    let changed = seen.iter().find(|n| n.method == methods::FLOW_RUN_CHANGED).expect("flow.run_changed");
    let ch: FlowRunChanged = serde_json::from_value(changed.params.clone()).unwrap();
    assert_eq!((ch.run.id.as_str(), ch.run.status), (r.run.id.as_str(), FlowRunStatus::Cancelled));
    assert_eq!(run_count(&td).await, 0);
    td.shutdown().await;
}

#[tokio::test]
async fn a_todo_with_an_active_run_cannot_go_back_to_the_twin_and_the_twin_ignores_it() {
    let (td, mut c) = setup().await;
    let item = add_todo(&td, &mut c, Some("proj")).await;
    let r = start(&td, &mut c, &item.id).await;
    let e = c.call::<Todo>(&td, methods::TODO_UPDATE, json!({ "id": item.id, "handler": "twin" })).await.unwrap_err();
    assert_eq!(shape(&e), rejected(ErrorCode::Invalid, "handler", "run_active"));
    assert_eq!(data(&e).run_id.as_deref(), Some(r.run.id.as_str()));
    assert_eq!(get_todo(&td, &mut c, &item.id).await.handler, TodoHandler::Me);
    // 运行结束之后可以交给 Twin
    let _: FlowRun = c.call(&td, methods::FLOW_RUN_CANCEL, json!({ "id": r.run.id })).await.unwrap();
    let back: Todo = c.call(&td, methods::TODO_UPDATE, json!({ "id": item.id, "handler": "twin" })).await.unwrap();
    assert_eq!(back.handler, TodoHandler::Twin);
    // 万一 handler 是 Twin 而运行还在（直接写库造出来）：Twin 的范围里没有它
    let other = add_todo(&td, &mut c, Some("proj")).await;
    let _: Todo = c.call(&td, methods::TODO_UPDATE, json!({ "id": other.id, "handler": "twin" })).await.unwrap();
    insert_run(&td, &other.id, &id(), FlowRunStatus::Running, 99).await;
    // （Twin 的范围检查本身在 `twin/tests.rs` 里测）
    assert_eq!(get_todo(&td, &mut c, &other.id).await.handler, TodoHandler::Twin);
    td.shutdown().await;
}

// ---------------------------------------------------------------- 角色

#[tokio::test]
async fn switching_a_roles_agent_ignores_the_flows_model_thinking_and_mode() {
    let (td, mut c) = setup().await;
    let item = add_todo(&td, &mut c, Some("proj")).await;
    let fid = id();
    let flow = json!({
        "id": fid, "name": "Mixed", "format": 1,
        "roles": { "dev": { "agent": "fake", "model": "fake-small", "mode": "plan" } },
        "body": [{ "kind": "agent", "id": "a", "role": "dev", "prompt": "p" }]
    });
    let _: Flow = c.call(&td, methods::FLOW_PUT, json!({ "flow": flow })).await.unwrap();
    // 请求没换 agent：流程里的 model 和 mode 照用
    let r =
        start_raw(&td, &mut c, json!({ "todo_id": item.id, "flow_id": fid, "roles": { "dev": { "no_push": false } } }))
            .await
            .unwrap();
    assert_eq!((r.run.roles["dev"].model.as_deref(), r.run.roles["dev"].mode.as_str()), (Some("fake-small"), "plan"));
    let _: FlowRun = c.call(&td, methods::FLOW_RUN_CANCEL, json!({ "id": r.run.id })).await.unwrap();
    // 请求给了 agent（和流程里的名字一样）：也没换
    let r = start_raw(
        &td,
        &mut c,
        json!({ "todo_id": item.id, "flow_id": fid, "roles": { "dev": { "agent": "fake", "no_push": false } } }),
    )
    .await
    .unwrap();
    assert_eq!(r.run.roles["dev"].model.as_deref(), Some("fake-small"));
    let _: FlowRun = c.call(&td, methods::FLOW_RUN_CANCEL, json!({ "id": r.run.id })).await.unwrap();
    // 流程里没写 agent、写了 model：请求给了 agent 就是换了，model 不带过去，用 agent 的缺省
    let fid2 = id();
    let flow2 = json!({
        "id": fid2, "name": "Mixed 2", "format": 1,
        "roles": { "dev": { "model": "fake-small", "mode": "plan" } },
        "body": [{ "kind": "agent", "id": "a", "role": "dev", "prompt": "p" }]
    });
    let _: Flow = c.call(&td, methods::FLOW_PUT, json!({ "flow": flow2 })).await.unwrap();
    let r = start_raw(
        &td,
        &mut c,
        json!({ "todo_id": item.id, "flow_id": fid2, "roles": { "dev": { "agent": "fake", "no_push": false } } }),
    )
    .await
    .unwrap();
    assert_eq!((r.run.roles["dev"].model.as_deref(), r.run.roles["dev"].mode.as_str()), (Some("fake-large"), "ask"));
    td.shutdown().await;
}

#[tokio::test]
async fn no_push_needs_the_start_requests_own_confirmation() {
    let (td, mut c) = setup().await;
    let item = add_todo(&td, &mut c, Some("proj")).await;
    let fid = id();
    // 存档里的 `no_push: false` 只是客户端预填的提示：这个 agent 没有声明选项，开始时不给就是 unsupported
    let flow = json!({
        "id": fid, "name": "Hint", "format": 1,
        "roles": { "dev": { "no_push": false } },
        "body": [{ "kind": "agent", "id": "a", "role": "dev", "prompt": "p" }]
    });
    let _: Flow = c.call(&td, methods::FLOW_PUT, json!({ "flow": flow })).await.unwrap();
    let e = start_raw(&td, &mut c, json!({ "todo_id": item.id, "flow_id": fid })).await.unwrap_err();
    assert_eq!(shape(&e), rejected(ErrorCode::Unsupported, "roles.dev.no_push", "no_push"));
    let ok =
        start_raw(&td, &mut c, json!({ "todo_id": item.id, "flow_id": fid, "roles": { "dev": { "no_push": false } } }))
            .await
            .unwrap();
    assert!(!ok.run.roles["dev"].no_push);
    let _: FlowRun = c.call(&td, methods::FLOW_RUN_CANCEL, json!({ "id": ok.run.id })).await.unwrap();

    // 声明了这个选项的 agent：请求的值，没给就是 true，存档里的 false 不算
    td.fake.declare_no_push.store(true, std::sync::atomic::Ordering::SeqCst);
    let _: AgentListResult = c.call(&td, methods::AGENT_LIST, json!({ "refresh": true })).await.unwrap();
    let r = start_raw(&td, &mut c, json!({ "todo_id": item.id, "flow_id": fid })).await.unwrap();
    assert!(r.run.roles["dev"].no_push);
    let _: FlowRun = c.call(&td, methods::FLOW_RUN_CANCEL, json!({ "id": r.run.id })).await.unwrap();
    let r =
        start_raw(&td, &mut c, json!({ "todo_id": item.id, "flow_id": fid, "roles": { "dev": { "no_push": false } } }))
            .await
            .unwrap();
    assert!(!r.run.roles["dev"].no_push);
    // 内置模板，一个角色都没给：全部是 true
    let _: FlowRun = c.call(&td, methods::FLOW_RUN_CANCEL, json!({ "id": r.run.id })).await.unwrap();
    let r = start_raw(&td, &mut c, json!({ "todo_id": item.id, "flow_id": BUILTIN })).await.unwrap();
    assert!(r.run.roles.values().all(|role| role.no_push));
    td.shutdown().await;
}

#[tokio::test]
async fn the_default_mode_is_the_first_unattended_one_not_the_agents_default() {
    let (td, mut c) = setup().await;
    // `ask` 是 agent 的缺省模式；让它不是无人值守的，`plan` 才是
    td.fake.unattended.store(false, std::sync::atomic::Ordering::SeqCst);
    td.fake.plan_unattended.store(true, std::sync::atomic::Ordering::SeqCst);
    let _: AgentListResult = c.call(&td, methods::AGENT_LIST, json!({ "refresh": true })).await.unwrap();
    let item = add_todo(&td, &mut c, Some("proj")).await;
    let r = start(&td, &mut c, &item.id).await;
    assert!(r.run.roles.values().all(|role| role.mode == "plan"), "{:?}", r.run.roles);
    let _: FlowRun = c.call(&td, methods::FLOW_RUN_CANCEL, json!({ "id": r.run.id })).await.unwrap();
    // 请求给了 mode 就用它
    let mut roles = roles_ok();
    roles["coder"]["mode"] = json!("ask");
    let r = start_raw(&td, &mut c, json!({ "todo_id": item.id, "flow_id": BUILTIN, "roles": roles })).await.unwrap();
    assert_eq!((r.run.roles["coder"].mode.as_str(), r.run.roles["planner"].mode.as_str()), ("ask", "plan"));
    let _: FlowRun = c.call(&td, methods::FLOW_RUN_CANCEL, json!({ "id": r.run.id })).await.unwrap();
    // 没有无人值守的模式：用 agent 的缺省
    td.fake.plan_unattended.store(false, std::sync::atomic::Ordering::SeqCst);
    let _: AgentListResult = c.call(&td, methods::AGENT_LIST, json!({ "refresh": true })).await.unwrap();
    let r = start(&td, &mut c, &item.id).await;
    assert!(r.run.roles.values().all(|role| role.mode == "ask"));
    td.shutdown().await;
}

// ---------------------------------------------------------------- 读

#[tokio::test]
async fn run_get_stops_a_page_at_one_mebibyte() {
    let (td, mut c) = setup().await;
    let item = add_todo(&td, &mut c, Some("proj")).await;
    let run = insert_run(&td, &item.id, &id(), FlowRunStatus::Running, 10).await;
    for seq in 1..=12u64 {
        let mut e = exec(seq, "plan", FlowExecStatus::Ok, seq);
        e.outputs.insert("notes".into(), json!("x".repeat(100 * 1024)));
        td.ctx.store.flow_exec_insert(&run.id, FlowExecKind::Agent, &e).await.unwrap();
    }
    let first: FlowRunGetResult = c.call(&td, methods::FLOW_RUN_GET, json!({ "id": run.id })).await.unwrap();
    assert!(first.has_more);
    assert!((1..12).contains(&first.execs.len()), "{}", first.execs.len());
    assert!(serde_json::to_vec(&first.execs).unwrap().len() <= 1024 * 1024);
    let last = first.execs.last().unwrap().seq;
    let rest: FlowRunGetResult =
        c.call(&td, methods::FLOW_RUN_GET, json!({ "id": run.id, "after_seq": last })).await.unwrap();
    assert_eq!(rest.execs.first().map(|e| e.seq), Some(last + 1));
    td.shutdown().await;
}

#[tokio::test]
async fn the_activity_of_an_item_merges_its_run_with_its_dispatched_sessions() {
    let (td, mut c) = setup().await;
    let item = add_todo(&td, &mut c, Some("proj")).await;
    let d: TodoDispatchResult =
        c.call(&td, methods::TODO_DISPATCH, json!({ "id": item.id, "agent": "fake", "no_push": false })).await.unwrap();
    let t0 = std::time::Instant::now();
    loop {
        let cur = get_todo(&td, &mut c, &item.id).await;
        if cur.activity == Some(TodoActivity::Review) {
            break;
        }
        assert!(
            t0.elapsed() < std::time::Duration::from_secs(20),
            "the session never finished: {:?} {}",
            cur.activity,
            d.session.id
        );
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    // 会话做完了（review）：运行 running 把它拉到 working，paused 拉到 waiting，done 还是 review，cancelled 不算
    for (status, want) in [
        (FlowRunStatus::Running, TodoActivity::Working),
        (FlowRunStatus::Paused, TodoActivity::Waiting),
        (FlowRunStatus::Done, TodoActivity::Review),
        (FlowRunStatus::Cancelled, TodoActivity::Review),
    ] {
        sqlx::query("DELETE FROM flow_runs").execute(td.ctx.store.pool()).await.unwrap();
        insert_run(&td, &item.id, &id(), status, 10).await;
        assert_eq!(get_todo(&td, &mut c, &item.id).await.activity, Some(want), "{status:?}");
    }
    td.shutdown().await;
}

#[tokio::test]
async fn unreadable_closeout_overrides_do_not_block_cancellation_closing_or_deletion() {
    let (td, mut c) = setup().await;
    for overrides in ["not JSON", r#"{"closeouts":{"broken":{}}}"#] {
        for action in ["cancel", "close", "delete"] {
            let item = add_todo(&td, &mut c, Some("proj")).await;
            let run = start(&td, &mut c, &item.id).await.run;
            td.ctx
                .store
                .flow_exec_insert(&run.id, FlowExecKind::Agent, &exec(1, "plan", FlowExecStatus::Running, 6))
                .await
                .unwrap();
            sqlx::query("UPDATE flow_runs SET overrides=? WHERE id=?")
                .bind(overrides)
                .bind(&run.id)
                .execute(td.ctx.store.pool())
                .await
                .unwrap();
            match action {
                "cancel" => {
                    let cancelled: FlowRun = c.call(&td, methods::FLOW_RUN_CANCEL, json!({"id":run.id})).await.unwrap();
                    assert_eq!(cancelled.status, FlowRunStatus::Cancelled);
                }
                "close" => {
                    let closed: Todo =
                        c.call(&td, methods::TODO_UPDATE, json!({"id":item.id,"state":"done"})).await.unwrap();
                    assert_eq!(closed.state, TodoState::Done);
                }
                "delete" => {
                    let _: Empty = c.call(&td, methods::TODO_DELETE, json!({"id":item.id})).await.unwrap();
                    assert!(td.ctx.store.flow_run_get(&run.id).await.unwrap().is_none());
                    continue;
                }
                _ => unreachable!(),
            }
            let cancelled = td.ctx.store.flow_run_get(&run.id).await.unwrap().unwrap();
            assert_eq!(cancelled.status, FlowRunStatus::Cancelled);
            let e = td.ctx.store.flow_exec_get(&run.id, 1).await.unwrap().unwrap();
            assert_eq!(e.error.unwrap().code, "cancelled");
        }
    }
    td.shutdown().await;
}
