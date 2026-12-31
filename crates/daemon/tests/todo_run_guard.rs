//! 关闭 / 删除一项时对它没结束的流程运行的条件（`todo.update` / `todo.delete` 的 `if_active_run`，docs/spec/daemon.md § 30.11）。
//! 测试关闭调度，运行直接写库。

use anycon_daemon::flows::run_store::{flow_run_insert_on, NewRun};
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

async fn get_todo(td: &TestDaemon, c: &mut TestClient, todo: &str) -> Todo {
    let r: TodoListResult = c.call(td, methods::TODO_LIST, json!({ "include_closed": true })).await.unwrap();
    r.todos.into_iter().find(|t| t.id == todo).expect("the todo exists")
}

async fn history(td: &TestDaemon, c: &mut TestClient, todo: &str) -> Vec<TodoEvent> {
    let r: TodoHistoryResult = c.call(td, methods::TODO_HISTORY, json!({ "id": todo })).await.unwrap();
    r.events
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

async fn setup() -> (TestDaemon, TestClient) {
    let mut td = TestDaemon::start_git(&[]).await;
    // 这里的测试自己写执行记录和会话：不让调度器的真 pass 接手
    td.set_flow_boot(anycon_daemon::flows::sched::FlowBoot { no_passes: true, pass: None });
    td.new_repo("proj");
    let c = td.local_cli_client();
    (td, c)
}

// ---------------------------------------------------------------- 各种运行状态下的三种写法

#[derive(Debug, Clone, Copy, PartialEq)]
enum Action {
    Close,
    Delete,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Condition {
    Absent,
    ExpectNone,
    ExpectSame,
    ExpectOther,
}

async fn act(
    td: &TestDaemon,
    c: &mut TestClient,
    action: Action,
    todo: &str,
    cond: Option<Value>,
) -> Result<(), RpcError> {
    let mut p = match action {
        Action::Close => json!({ "id": todo, "state": "done" }),
        Action::Delete => json!({ "id": todo }),
    };
    if let Some(cond) = cond {
        p["if_active_run"] = cond;
    }
    match action {
        Action::Close => c.call::<Todo>(td, methods::TODO_UPDATE, p).await.map(|_| ()),
        Action::Delete => c.call::<Value>(td, methods::TODO_DELETE, p).await.map(|_| ()),
    }
}

async fn audit_rows(td: &TestDaemon) -> usize {
    td.ctx.audit.query(None, None, 100_000).await.len()
}

/// 一项加它的一次运行（`None`：没有运行），按给定的条件关闭 / 删除，核对结果。
async fn case(
    td: &TestDaemon,
    c: &mut TestClient,
    watcher: &mut TestClient,
    action: Action,
    status: Option<FlowRunStatus>,
    cond: Condition,
) {
    let what = format!("{action:?} {status:?} {cond:?}");
    let todo = add_todo(td, c, Some("proj")).await;
    let run_id = id();
    if let Some(status) = status {
        insert_run(td, &todo.id, &run_id, status, 1_000).await;
    }
    let active = matches!(status, Some(FlowRunStatus::Running | FlowRunStatus::Waiting | FlowRunStatus::Paused));
    let value = match cond {
        Condition::Absent => None,
        Condition::ExpectNone => Some(json!({})),
        Condition::ExpectSame => Some(json!({ "run_id": run_id })),
        Condition::ExpectOther => Some(json!({ "run_id": id() })),
    };
    let refused = active && matches!(cond, Condition::ExpectNone | Condition::ExpectOther);
    let before = get_todo(td, c, &todo.id).await;
    let run_before = td.ctx.store.flow_run_get(&run_id).await.unwrap();
    let history_before = history(td, c, &todo.id).await;
    let audit_before = audit_rows(td).await;
    watcher.drain_now();

    let result = act(td, c, action, &todo.id, value).await;

    let run_after = td.ctx.store.flow_run_get(&run_id).await.unwrap();
    if refused {
        let e = result.expect_err(&what);
        assert_eq!(shape(&e), rejected(ErrorCode::Invalid, "if_active_run", "run_active"), "{what}");
        assert_eq!(data(&e).run_id.as_deref(), Some(run_id.as_str()), "{what}");
        let after = get_todo(td, c, &todo.id).await;
        assert_eq!((after.state, after.updated_ms), (before.state, before.updated_ms), "{what}");
        assert_eq!(run_after, run_before, "{what}");
        assert_eq!(history(td, c, &todo.id).await, history_before, "{what}");
        assert_eq!(audit_rows(td).await, audit_before, "{what}: a refusal is not audited");
        // `workspace.changed` 不算：它来自项目目录的后台扫描（`setup` 刚建了仓库），什么时候到和这次拒绝无关
        let notes: Vec<_> =
            watcher.drain_now().into_iter().map(|n| n.method).filter(|m| m != methods::WORKSPACE_CHANGED).collect();
        assert!(notes.is_empty(), "{what}: a refusal announces nothing, got {notes:?}");
        return;
    }
    result.unwrap_or_else(|e| panic!("{what}: {e:?}"));
    match action {
        Action::Close => {
            assert_eq!(get_todo(td, c, &todo.id).await.state, TodoState::Done, "{what}");
            let want = status.map(|s| if active { FlowRunStatus::Cancelled } else { s });
            assert_eq!(run_after.map(|r| r.status), want, "{what}");
        }
        Action::Delete => {
            assert!(td.ctx.store.todo_get(&todo.id).await.unwrap().is_none(), "{what}");
            assert!(run_after.is_none(), "{what}: run records go with the item");
        }
    }
}

#[tokio::test]
async fn the_condition_is_checked_for_close_and_delete_in_every_run_state() {
    let (td, mut c) = setup().await;
    // 另一台设备：收得到节点广播的通知
    let mut watcher = td.hub_client("dev-phone", "Phone");
    use FlowRunStatus::*;
    for action in [Action::Close, Action::Delete] {
        for status in [None, Some(Running), Some(Waiting), Some(Paused), Some(Done), Some(Cancelled)] {
            for cond in [Condition::Absent, Condition::ExpectNone, Condition::ExpectSame, Condition::ExpectOther] {
                case(&td, &mut c, &mut watcher, action, status, cond).await;
            }
        }
    }
}

#[tokio::test]
async fn an_update_that_does_not_close_the_item_ignores_the_condition() {
    let (td, mut c) = setup().await;
    let todo = add_todo(&td, &mut c, Some("proj")).await;
    let run_id = id();
    insert_run(&td, &todo.id, &run_id, FlowRunStatus::Running, 1_000).await;
    let t: Todo = c
        .call(
            &td,
            methods::TODO_UPDATE,
            json!({ "id": todo.id, "title": "Renamed", "state": "working", "if_active_run": {} }),
        )
        .await
        .unwrap();
    assert_eq!((t.title.as_str(), t.state), ("Renamed", TodoState::Working));
    let run = td.ctx.store.flow_run_get(&run_id).await.unwrap().unwrap();
    assert_eq!(run.status, FlowRunStatus::Running);
}

/// 关闭的回执丢了、同一条带条件的改动重发：这一项已经关闭，空操作照常成功。
#[tokio::test]
async fn resending_a_guarded_close_after_it_was_applied_succeeds() {
    let (td, mut c) = setup().await;
    let todo = add_todo(&td, &mut c, Some("proj")).await;
    for _ in 0..2 {
        act(&td, &mut c, Action::Close, &todo.id, Some(json!({}))).await.unwrap();
    }
    assert_eq!(get_todo(&td, &mut c, &todo.id).await.state, TodoState::Done);
}

#[tokio::test]
async fn a_changed_item_is_reported_before_the_run_condition() {
    let (td, mut c) = setup().await;
    let todo = add_todo(&td, &mut c, Some("proj")).await;
    insert_run(&td, &todo.id, &id(), FlowRunStatus::Running, 1_000).await;
    let e = c
        .call::<Value>(
            &td,
            methods::TODO_DELETE,
            json!({ "id": todo.id, "if_updated_ms": todo.updated_ms + 1, "if_active_run": {} }),
        )
        .await
        .unwrap_err();
    assert_eq!(shape(&e), rejected(ErrorCode::Invalid, "if_updated_ms", "changed"));
}

/// `flow.start` 和带条件的关闭 / 删除同时发出、错开不同的时间：每一轮只有一边成，不出现「开始了又被取消」。
/// 这是对先后顺序的抽样：两种先后都走到过、结果都对。它不能证明核对在清单锁里（核对挪到锁外时，窗口很窄，这里多半撞不上）。
#[tokio::test]
async fn a_start_racing_a_guarded_close_or_delete_cannot_slip_between_check_and_write() {
    let (td, mut c) = setup().await;
    let mut other = td.local_cli_client();
    let (mut start_won, mut act_won) = (0, 0);
    // 关闭 / 删除晚到的时间从 0 往上铺；后面几档只在开始还一次都没赢过时才走（机器慢时一次开始要更久）
    let delays = [0u64, 1, 3, 8, 20, 50, 120, 300];
    let longer = [600u64, 1_200, 3_000, 6_000];
    for (n, ms) in delays.iter().chain(&longer).flat_map(|ms| [ms, ms]).enumerate() {
        if n >= delays.len() * 2 && n % 2 == 0 && start_won > 0 {
            break;
        }
        let action = if n % 2 == 0 { Action::Close } else { Action::Delete };
        let todo = add_todo(&td, &mut c, Some("proj")).await;
        let params = json!({ "todo_id": todo.id, "flow_id": BUILTIN, "roles": roles_ok() });
        let delay = std::time::Duration::from_millis(*ms);
        let (started, acted) = tokio::join!(start_raw(&td, &mut c, params), async {
            tokio::time::sleep(delay).await;
            act(&td, &mut other, action, &todo.id, Some(json!({}))).await
        });
        match (started, acted) {
            (Ok(r), Err(e)) => {
                start_won += 1;
                assert_eq!(data(&e).run_id.as_deref(), Some(r.run.id.as_str()), "round {n}");
                let run = td.ctx.store.flow_run_get(&r.run.id).await.unwrap().unwrap();
                assert_ne!(run.status, FlowRunStatus::Cancelled, "round {n}");
            }
            (Err(_), Ok(())) => {
                act_won += 1;
                assert!(td.ctx.store.flow_run_active_for(&todo.id).await.unwrap().is_none());
            }
            (s, a) => panic!("round {n} {action:?}: {s:?} / {a:?}"),
        }
    }
    assert!(start_won > 0 && act_won > 0, "both orders happen: start {start_won}, close/delete {act_won}");
}

#[tokio::test]
async fn the_node_announces_the_capability() {
    let (td, mut c) = setup().await;
    let info: NodeInfo = c.call(&td, methods::NODE_INFO, json!({})).await.unwrap();
    assert!(info.capabilities.todo_run_guard);
}
