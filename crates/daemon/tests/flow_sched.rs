//! 流程调度器的外壳（docs/spec/daemon.md § 30.7、§ 30.8）：运行存储的有条件写、调度器的唤醒/合并/定时/`hold`/重启恢复/关停，
//! 取消时的 turn，以及假 adapter 的编排器。pass 换成会记录调用的假的（`Flows::set_pass`），所以这里不测 pass 自己做什么。

mod common;

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anycon_daemon::clients::Caller;
use anycon_daemon::flows::engine::{LoopOverride, Overrides};
use anycon_daemon::flows::exec::{Next, RunCache};
use anycon_daemon::flows::run_store::{
    flow_exec_bump_limit_hits_on, flow_exec_finish_on, flow_exec_set_reprompted_on, flow_exec_set_session_on,
    flow_run_bump_dispatches_on, flow_run_insert_on, flow_run_set_status_on, ExecFinish, FlowExecKind, NewRun,
};
use anycon_daemon::flows::sched::{AnnounceGate, FlowBoot, PassFn, PassFuture};
use anycon_daemon::testutil::{eventually, FakeReply, TestClient, TestDaemon};
use anycon_protocol::*;
use common::wt::*;
use serde_json::{json, Value};
use tokio::sync::Notify;

const BUILTIN: &str = "builtin:plan-build-review";

fn id() -> String {
    uuid::Uuid::new_v4().to_string()
}

fn roles_ok() -> Value {
    json!({ "planner": { "no_push": false }, "coder": { "no_push": false }, "reviewer": { "no_push": false } })
}

async fn add_todo(td: &TestDaemon, c: &mut TestClient) -> Todo {
    c.call(td, methods::TODO_ADD, json!({ "id": id(), "title": "item", "project": "proj" })).await.unwrap()
}

async fn start_flow(td: &TestDaemon, c: &mut TestClient, todo: &str) -> FlowStartResult {
    c.call(td, methods::FLOW_START, json!({ "todo_id": todo, "flow_id": BUILTIN, "roles": roles_ok() })).await.unwrap()
}

/// 直接写库的一次运行（和 `flow_runs.rs` 一样）。
async fn insert_run(td: &TestDaemon, todo: &str, run_id: &str, status: FlowRunStatus, started_ms: u64) {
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
        run,
        base: "refs/heads/main".into(),
        base_display: "main".into(),
        base_sha: "0".repeat(40),
        definition: anycon_daemon::flows::store::encode_definition(flow.format, &flow.roles, &flow.body).unwrap(),
        goal: None,
        rework_note: None,
    };
    let mut conn = td.ctx.store.pool().acquire().await.unwrap();
    flow_run_insert_on(&mut conn, &new).await.unwrap();
}

fn exec(seq: u64, status: FlowExecStatus) -> FlowExec {
    FlowExec {
        lane: None,
        merge: None,
        remote_node: None,
        branch: None,
        seq,
        node: "build".into(),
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
        started_ms: 5,
        finished_ms: None,
    }
}

async fn setup() -> (TestDaemon, TestClient) {
    let td = TestDaemon::start_git(&[]).await;
    td.new_repo("proj");
    let c = td.local_cli_client();
    (td, c)
}

// ---------------------------------------------------------------- 会记录调用的假 pass

/// 假 pass：记调用、可以挡住（`block`）、按运行脚本里的 `Next` 返回（脚本空了返回 `Idle { None, None }`）。
#[derive(Default)]
struct Probe {
    calls: Mutex<Vec<String>>,
    running: Mutex<HashMap<String, usize>>,
    max_running: AtomicUsize,
    max_total: AtomicUsize,
    block: AtomicBool,
    release: Notify,
    script: Mutex<HashMap<String, VecDeque<Next>>>,
    /// 每次调用看到的缓存起点。
    bases: Mutex<Vec<(String, u64)>>,
    panic_next: AtomicBool,
    /// 挡住的 pass 放开之后 panic（pass 跑着的时候又来了唤醒）。
    panic_late: AtomicBool,
}

impl Probe {
    fn new() -> Arc<Probe> {
        Arc::new(Probe::default())
    }

    fn script(&self, run: &str, nexts: Vec<Next>) {
        self.script.lock().unwrap().insert(run.into(), nexts.into());
    }

    fn calls(&self) -> usize {
        self.calls.lock().unwrap().len()
    }

    fn calls_of(&self, run: &str) -> usize {
        self.calls.lock().unwrap().iter().filter(|r| *r == run).count()
    }

    fn block(&self) {
        self.block.store(true, Ordering::SeqCst);
    }

    fn release(&self) {
        self.block.store(false, Ordering::SeqCst);
        self.release.notify_waiters();
    }

    fn pass_fn(self: &Arc<Self>) -> PassFn {
        let p = self.clone();
        Arc::new(move |_c, run: String, cache: RunCache| -> PassFuture {
            let p = p.clone();
            Box::pin(async move {
                p.calls.lock().unwrap().push(run.clone());
                p.bases.lock().unwrap().push((run.clone(), cache.stuck_base_ms));
                let total = {
                    let mut r = p.running.lock().unwrap();
                    *r.entry(run.clone()).or_default() += 1;
                    let mine = r[&run];
                    p.max_running.fetch_max(mine, Ordering::SeqCst);
                    r.values().sum::<usize>()
                };
                p.max_total.fetch_max(total, Ordering::SeqCst);
                if p.panic_next.swap(false, Ordering::SeqCst) {
                    panic!("scripted pass panic");
                }
                loop {
                    let n = p.release.notified();
                    if !p.block.load(Ordering::SeqCst) {
                        break;
                    }
                    n.await;
                }
                if p.panic_late.swap(false, Ordering::SeqCst) {
                    panic!("scripted late pass panic");
                }
                *p.running.lock().unwrap().get_mut(&run).unwrap() -= 1;
                let next = p
                    .script
                    .lock()
                    .unwrap()
                    .get_mut(&run)
                    .and_then(|q| q.pop_front())
                    .unwrap_or(Next::Idle { at_ms: None, hold: None });
                (next, cache)
            })
        })
    }
}

fn idle(at_ms: Option<u64>, hold: Option<FlowHold>) -> Next {
    Next::Idle { at_ms, hold }
}

const WAIT: Duration = Duration::from_secs(20);

async fn until_calls(p: &Probe, n: usize) {
    assert!(eventually(WAIT, || async { p.calls() >= n }).await, "expected {n} passes, got {}", p.calls());
}

async fn until_calls_of(p: &Probe, run: &str, n: usize) {
    assert!(eventually(WAIT, || async { p.calls_of(run) >= n }).await, "expected {n} passes of {run}");
}

async fn settle() {
    tokio::time::sleep(Duration::from_millis(150)).await;
}

// ---------------------------------------------------------------- 运行存储

#[tokio::test]
async fn the_conditional_writers_win_once_and_lose_when_their_condition_fails() {
    let (td, mut c) = setup().await;
    let todo = add_todo(&td, &mut c).await;
    let run = id();
    insert_run(&td, &todo.id, &run, FlowRunStatus::Running, 10).await;
    let store = &td.ctx.store;
    store.flow_exec_insert(&run, FlowExecKind::Agent, &exec(1, FlowExecStatus::Running)).await.unwrap();
    store.flow_exec_insert(&run, FlowExecKind::Gate, &exec(2, FlowExecStatus::Waiting)).await.unwrap();
    let mut conn = store.pool().acquire().await.unwrap();

    // 写会话 id：只写一次（同一个 id 也不行）、只对 running 的执行
    assert!(flow_exec_set_session_on(&mut conn, &run, 1, "s1").await.unwrap());
    assert!(!flow_exec_set_session_on(&mut conn, &run, 1, "s1").await.unwrap());
    assert!(!flow_exec_set_session_on(&mut conn, &run, 2, "s2").await.unwrap());

    // 补要输出、限额：running 的执行
    assert!(flow_exec_set_reprompted_on(&mut conn, &run, 1).await.unwrap());
    assert!(!flow_exec_set_reprompted_on(&mut conn, &run, 1).await.unwrap());
    assert!(flow_exec_bump_limit_hits_on(&mut conn, &run, 1).await.unwrap());
    assert!(flow_exec_bump_limit_hits_on(&mut conn, &run, 1).await.unwrap());
    assert!(!flow_exec_bump_limit_hits_on(&mut conn, &run, 2).await.unwrap());

    // 派发计数：`last_seq` 对得上才成功
    assert!(!flow_run_bump_dispatches_on(&mut conn, &run, 1).await.unwrap(), "last_seq is 2");
    assert!(flow_run_bump_dispatches_on(&mut conn, &run, 2).await.unwrap());

    // 结束一条执行：`status` 只能是 ok / failed；条件是执行还在 running
    let fin = |status, code: Option<&str>| ExecFinish {
        status,
        output_sha: Some("sha".into()),
        outputs: [("k".to_string(), json!(1))].into(),
        report: Some(FlowReport { text: "done".into(), truncated: true }),
        error_code: code.map(Into::into),
        finished_ms: 99,
    };
    assert!(!flow_exec_finish_on(&mut conn, &run, 1, &fin(FlowExecStatus::Running, None)).await.unwrap());
    assert!(!flow_exec_finish_on(&mut conn, &run, 2, &fin(FlowExecStatus::Ok, None)).await.unwrap(), "waiting");
    assert!(flow_exec_finish_on(&mut conn, &run, 1, &fin(FlowExecStatus::Ok, None)).await.unwrap());
    assert!(!flow_exec_finish_on(&mut conn, &run, 1, &fin(FlowExecStatus::Failed, Some("x"))).await.unwrap());
    // 结束之后的执行：补要、限额、会话 id 都不再写
    assert!(!flow_exec_bump_limit_hits_on(&mut conn, &run, 1).await.unwrap());
    assert!(!flow_exec_set_reprompted_on(&mut conn, &run, 1).await.unwrap());
    drop(conn);
    let rows = store.flow_execs_all(&run).await.unwrap();
    let first = &rows[0];
    assert_eq!(first.exec.status, FlowExecStatus::Ok);
    assert_eq!(first.exec.session_id.as_deref(), Some("s1"));
    assert_eq!(first.exec.output_sha.as_deref(), Some("sha"));
    assert_eq!(first.exec.outputs["k"], json!(1));
    assert_eq!(first.exec.report, Some(FlowReport { text: "done".into(), truncated: true }));
    assert_eq!(first.exec.finished_ms, Some(99));
    assert!(first.exec.error.is_none());
    assert_eq!((first.kind, first.reprompted, first.limit_hits), (FlowExecKind::Agent, true, 2));
    assert_eq!((rows[1].kind, rows[1].reprompted, rows[1].limit_hits), (FlowExecKind::Gate, false, 0));

    // 失败的执行带错误码
    store.flow_exec_insert(&run, FlowExecKind::Agent, &exec(3, FlowExecStatus::Running)).await.unwrap();
    let mut conn = store.pool().acquire().await.unwrap();
    assert!(flow_exec_finish_on(&mut conn, &run, 3, &fin(FlowExecStatus::Failed, Some("agent_exited"))).await.unwrap());
    drop(conn);
    let third = store.flow_exec_get(&run, 3).await.unwrap().unwrap();
    assert_eq!(third.status, FlowExecStatus::Failed);
    assert_eq!(third.error, Some(FlowExecError { code: "agent_exited".into() }));
    assert!(store.flow_exec_get(&run, 9).await.unwrap().is_none());
    let mut conn = store.pool().acquire().await.unwrap();

    // 运行状态：`from` 对得上才写；`from == to` 不写；暂停带 pause，走完带 finished_ms
    let pause = FlowPause {
        reason: FlowPauseReason::Limit,
        node: Some("build".into()),
        seq: Some(1),
        resume_at_ms: Some(7),
        detail: None,
    };
    assert!(!flow_run_set_status_on(&mut conn, &run, FlowRunStatus::Paused, FlowRunStatus::Running, None, None)
        .await
        .unwrap());
    assert!(!flow_run_set_status_on(&mut conn, &run, FlowRunStatus::Running, FlowRunStatus::Running, None, None)
        .await
        .unwrap());
    assert!(flow_run_set_status_on(&mut conn, &run, FlowRunStatus::Running, FlowRunStatus::Paused, Some(&pause), None)
        .await
        .unwrap());
    drop(conn);
    let got = store.flow_run_get(&run).await.unwrap().unwrap();
    let mut conn = store.pool().acquire().await.unwrap();
    assert_eq!((got.status, got.pause.clone(), got.dispatches), (FlowRunStatus::Paused, Some(pause), 1));
    // 暂停着的运行不再派发
    assert!(!flow_run_bump_dispatches_on(&mut conn, &run, 3).await.unwrap());
    assert!(flow_run_set_status_on(&mut conn, &run, FlowRunStatus::Paused, FlowRunStatus::Running, None, None)
        .await
        .unwrap());
    assert!(flow_run_set_status_on(&mut conn, &run, FlowRunStatus::Running, FlowRunStatus::Done, None, Some(123))
        .await
        .unwrap());
    drop(conn);
    let got = store.flow_run_get(&run).await.unwrap().unwrap();
    assert_eq!((got.status, got.pause, got.finished_ms), (FlowRunStatus::Done, None, Some(123)));
    td.shutdown().await;
}

#[tokio::test]
async fn overrides_unfinished_runs_and_stored_bytes_are_read_back() {
    let (td, mut c) = setup().await;
    let store = &td.ctx.store;
    let (t1, t2, t3, t4) = (
        add_todo(&td, &mut c).await,
        add_todo(&td, &mut c).await,
        add_todo(&td, &mut c).await,
        add_todo(&td, &mut c).await,
    );
    let (a, b, d, e) = (id(), id(), id(), id());
    insert_run(&td, &t1.id, &a, FlowRunStatus::Paused, 30).await;
    insert_run(&td, &t2.id, &b, FlowRunStatus::Running, 10).await;
    insert_run(&td, &t3.id, &d, FlowRunStatus::Done, 20).await;
    insert_run(&td, &t4.id, &e, FlowRunStatus::Cancelled, 40).await;
    assert_eq!(store.flow_runs_unfinished().await.unwrap(), vec![b.clone(), a.clone()], "by started_ms");

    // 缺省是空；存进去的原样读出来；不存在的运行是 `None`
    assert_eq!(store.flow_run_overrides(&a).await.unwrap(), Some(Overrides::default()));
    let o = Overrides {
        extra_attempts: [("0.1".to_string(), 2)].into(),
        loops: [("0".to_string(), LoopOverride::default())].into(),
        ..Default::default()
    };
    sqlx::query("UPDATE flow_runs SET overrides = ? WHERE id = ?")
        .bind(serde_json::to_string(&o).unwrap())
        .bind(&a)
        .execute(store.pool())
        .await
        .unwrap();
    assert_eq!(store.flow_run_overrides(&a).await.unwrap(), Some(o));
    assert_eq!(store.flow_run_overrides("nope").await.unwrap(), None);
    sqlx::query("UPDATE flow_runs SET overrides = 'not json' WHERE id = ?")
        .bind(&b)
        .execute(store.pool())
        .await
        .unwrap();
    assert!(store.flow_run_overrides(&b).await.is_err());

    // 存下的字节：outputs 和 report 的长度合计
    assert_eq!(store.flow_run_stored_bytes(&a).await.unwrap(), 0);
    let mut e1 = exec(1, FlowExecStatus::Ok);
    e1.outputs = [("k".to_string(), json!("vvvv"))].into();
    e1.report = Some(FlowReport { text: "12345".into(), truncated: false });
    store.flow_exec_insert(&a, FlowExecKind::Agent, &e1).await.unwrap();
    let mut e2 = exec(2, FlowExecStatus::Ok);
    e2.report = Some(FlowReport { text: "abc".into(), truncated: false });
    store.flow_exec_insert(&a, FlowExecKind::Agent, &e2).await.unwrap();
    let json_len = serde_json::to_string(&e1.outputs).unwrap().len() as u64;
    assert_eq!(store.flow_run_stored_bytes(&a).await.unwrap(), json_len + 5 + 3);
    // 非 ASCII：按字节算，不是按字符
    let mut e3 = exec(3, FlowExecStatus::Ok);
    e3.outputs = [("k".to_string(), json!("é中"))].into();
    e3.report = Some(FlowReport { text: "日本語".into(), truncated: false });
    store.flow_exec_insert(&a, FlowExecKind::Agent, &e3).await.unwrap();
    let json3 = serde_json::to_string(&e3.outputs).unwrap();
    assert!(json3.len() > json3.chars().count());
    assert_eq!(
        store.flow_run_stored_bytes(&a).await.unwrap(),
        json_len + 5 + 3 + json3.len() as u64 + "日本語".len() as u64
    );
    assert_eq!(store.flow_run_stored_bytes(&b).await.unwrap(), 0);
    td.shutdown().await;
}

// ---------------------------------------------------------------- 调度器

#[tokio::test]
async fn starting_a_run_triggers_exactly_one_pass() {
    let (td, mut c) = setup().await;
    let probe = Probe::new();
    td.ctx.flows.set_pass(probe.pass_fn());
    let todo = add_todo(&td, &mut c).await;
    let run = start_flow(&td, &mut c, &todo.id).await.run.id;
    until_calls(&probe, 1).await;
    settle().await;
    assert_eq!(probe.calls_of(&run), 1);
    td.shutdown().await;
}

#[tokio::test]
async fn rapid_wakes_never_overlap_and_collapse_into_one_follow_up() {
    let (td, _c) = setup().await;
    let probe = Probe::new();
    probe.block();
    td.ctx.flows.set_pass(probe.pass_fn());
    let signal = td.ctx.sessions.flow_signal();
    signal.wake("r1");
    until_calls(&probe, 1).await;
    for _ in 0..10 {
        signal.wake("r1");
    }
    settle().await;
    assert_eq!(probe.calls(), 1, "the pass is still running");
    probe.release();
    until_calls(&probe, 2).await;
    settle().await;
    assert_eq!(probe.calls_of("r1"), 2, "ten wakes make one follow-up");
    assert_eq!(probe.max_running.load(Ordering::SeqCst), 1);
    td.shutdown().await;
}

#[tokio::test]
async fn two_runs_pass_concurrently() {
    let (td, _c) = setup().await;
    let probe = Probe::new();
    probe.block();
    td.ctx.flows.set_pass(probe.pass_fn());
    td.ctx.sessions.flow_signal().wake("r1");
    td.ctx.sessions.flow_signal().wake("r2");
    assert!(eventually(WAIT, || async { probe.max_total.load(Ordering::SeqCst) == 2 }).await);
    probe.release();
    td.shutdown().await;
}

#[tokio::test]
async fn an_idle_time_fires_on_the_judge_clock() {
    let (td, _c) = setup().await;
    let probe = Probe::new();
    td.ctx.judge.clock().set(1_000_000);
    probe.script("r1", vec![idle(Some(1_000_050), None)]);
    td.ctx.flows.set_pass(probe.pass_fn());
    td.ctx.sessions.flow_signal().wake("r1");
    until_calls(&probe, 1).await;
    // 真实时间过去了，judge 时钟没动：没到点
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(probe.calls(), 1);
    td.ctx.judge.clock().set(1_000_050);
    until_calls(&probe, 2).await;
    settle().await;
    assert_eq!(probe.calls(), 2, "a timer fires once");
    td.shutdown().await;
}

#[tokio::test]
async fn exit_drops_the_executor_and_its_cache() {
    let (td, _c) = setup().await;
    let probe = Probe::new();
    probe.script("r1", vec![idle(None, None), Next::Exit]);
    td.ctx.flows.set_pass(probe.pass_fn());
    let wake = || td.ctx.sessions.flow_signal().wake("r1");
    td.ctx.judge.clock().set(1000);
    wake();
    until_calls(&probe, 1).await;
    td.ctx.judge.clock().set(2000);
    wake();
    until_calls(&probe, 2).await;
    td.ctx.judge.clock().set(3000);
    wake();
    until_calls(&probe, 3).await;
    // 第二个 pass 返回了 Exit：第三次是新的执行器，缓存从当时的 judge 时钟起算
    let bases: Vec<u64> = probe.bases.lock().unwrap().iter().map(|(_, b)| *b).collect();
    assert_eq!(bases, vec![1000, 1000, 3000], "the cache survives an Idle but not an Exit");
    td.shutdown().await;
}

async fn held_fixture() -> (TestDaemon, TestClient, String) {
    let (td, mut c) = setup().await;
    let todo = add_todo(&td, &mut c).await;
    let run = id();
    insert_run(&td, &todo.id, &run, FlowRunStatus::Running, 10).await;
    (td, c, run)
}

async fn hold_in_run_get(td: &TestDaemon, c: &mut TestClient, run: &str) -> Option<FlowHold> {
    let got: FlowRunGetResult = c.call(td, methods::FLOW_RUN_GET, json!({ "id": run })).await.unwrap();
    got.run.hold
}

#[tokio::test]
async fn a_capacity_hold_is_published_counted_and_woken_by_the_capacity_flag() {
    let (td, mut c, run) = held_fixture().await;
    let mut watcher = td.client("phone");
    let probe = Probe::new();
    probe.script(
        &run,
        vec![idle(None, Some(FlowHold::Capacity)), idle(None, Some(FlowHold::Capacity)), idle(None, None)],
    );
    td.ctx.flows.set_pass(probe.pass_fn());
    let signal = td.ctx.sessions.flow_signal();
    signal.wake(&run);
    until_calls(&probe, 1).await;
    assert!(eventually(WAIT, || async { signal.held() == 1 }).await);
    let n = watcher
        .wait_notification(WAIT, |n| {
            n.method == methods::FLOW_RUN_CHANGED && n.params["run"]["hold"] == json!("capacity")
        })
        .await;
    assert!(n.is_some(), "a hold change is broadcast with the hold filled in");
    assert_eq!(hold_in_run_get(&td, &mut c, &run).await, Some(FlowHold::Capacity));
    let listed: FlowRunsResult = c.call(&td, methods::FLOW_RUNS, json!({})).await.unwrap();
    assert_eq!(listed.runs[0].hold, Some(FlowHold::Capacity));

    // 名额有变化：再看一次；还是 Capacity，不重复计数
    signal.capacity_changed();
    until_calls(&probe, 2).await;
    settle().await;
    assert_eq!(signal.held(), 1);
    // 再来一次：不再等了
    signal.capacity_changed();
    until_calls(&probe, 3).await;
    assert!(eventually(WAIT, || async { signal.held() == 0 }).await);
    assert!(watcher
        .wait_notification(WAIT, |n| n.method == methods::FLOW_RUN_CHANGED && n.params["run"]["hold"].is_null())
        .await
        .is_some());
    assert_eq!(hold_in_run_get(&td, &mut c, &run).await, None);
    // 没有 hold 之后，capacity_changed 不再叫醒
    signal.capacity_changed();
    settle().await;
    assert_eq!(probe.calls(), 3);
    td.shutdown().await;
}

#[tokio::test]
async fn held_runs_are_rechecked_by_the_backstop_and_others_are_not() {
    let (td, _c) = setup().await;
    td.ctx.flows.hooks.held_backstop_ms.store(50, Ordering::SeqCst);
    let probe = Probe::new();
    probe.script("held", vec![idle(None, Some(FlowHold::NodePaused)), idle(None, None)]);
    td.ctx.flows.set_pass(probe.pass_fn());
    td.ctx.sessions.flow_signal().wake("held");
    td.ctx.sessions.flow_signal().wake("plain");
    assert!(eventually(WAIT, || async { probe.calls_of("held") >= 2 }).await, "the backstop re-ran the held run");
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(probe.calls_of("held"), 2, "no hold, no more backstop");
    assert_eq!(probe.calls_of("plain"), 1);
    td.shutdown().await;
}

#[tokio::test]
async fn config_set_reruns_the_held_runs() {
    let (td, mut c, run) = held_fixture().await;
    let probe = Probe::new();
    probe.script(&run, vec![idle(None, Some(FlowHold::NodePaused)), idle(None, None)]);
    td.ctx.flows.set_pass(probe.pass_fn());
    td.ctx.sessions.flow_signal().wake(&run);
    until_calls(&probe, 1).await;
    assert!(eventually(WAIT, || async { td.ctx.flows.hold_of(&run).is_some() }).await);
    // 没改什么：不叫醒
    let _: FlowConfigGetResult = c.call(&td, methods::FLOW_CONFIG_SET, json!({ "paused": false })).await.unwrap();
    settle().await;
    assert_eq!(probe.calls(), 1);
    let _: FlowConfigGetResult = c.call(&td, methods::FLOW_CONFIG_SET, json!({ "paused": true })).await.unwrap();
    until_calls(&probe, 2).await;
    assert!(eventually(WAIT, || async { td.ctx.flows.hold_of(&run).is_none() }).await);
    td.shutdown().await;
}

#[tokio::test]
async fn a_restart_runs_one_pass_for_each_unfinished_run_and_none_for_finished_ones() {
    let (mut td, mut c) = setup().await;
    let probe = Probe::new();
    // 开关在调度器 `spawn` 之前就套上（重启恢复立刻开始），并且保留过重启
    td.set_flow_boot(FlowBoot { no_passes: false, pass: Some(probe.pass_fn()) });
    let mut ids = vec![];
    for status in [
        FlowRunStatus::Running,
        FlowRunStatus::Waiting,
        FlowRunStatus::Paused,
        FlowRunStatus::Done,
        FlowRunStatus::Cancelled,
    ] {
        let todo = add_todo(&td, &mut c).await;
        let run = id();
        insert_run(&td, &todo.id, &run, status, 10).await;
        ids.push(run);
    }
    td.restart().await;
    until_calls(&probe, 3).await;
    settle().await;
    let per_run: Vec<usize> = ids.iter().map(|r| probe.calls_of(r)).collect();
    assert_eq!(per_run, vec![1, 1, 1, 0, 0]);
    td.shutdown().await;
}

#[tokio::test]
async fn a_restart_with_passes_off_keeps_the_recovery_until_the_switch_is_released() {
    let (mut td, mut c) = setup().await;
    let probe = Probe::new();
    td.set_flow_boot(FlowBoot { no_passes: true, pass: Some(probe.pass_fn()) });
    let todo = add_todo(&td, &mut c).await;
    let run = id();
    insert_run(&td, &todo.id, &run, FlowRunStatus::Running, 10).await;
    td.restart().await;
    settle().await;
    assert_eq!(probe.calls(), 0);
    td.ctx.flows.hooks.no_passes.store(false, Ordering::SeqCst);
    until_calls(&probe, 1).await;
    assert_eq!(probe.calls_of(&run), 1);
    td.shutdown().await;
}

#[tokio::test]
async fn a_panicking_pass_is_survived_and_the_run_is_scheduled_again() {
    let (td, _c) = setup().await;
    let probe = Probe::new();
    probe.panic_next.store(true, Ordering::SeqCst);
    td.ctx.flows.set_pass(probe.pass_fn());
    let signal = td.ctx.sessions.flow_signal();
    signal.wake("r1");
    until_calls(&probe, 1).await;
    assert!(eventually(WAIT, || async { td.ctx.flows.hooks.passes.load(Ordering::SeqCst) == 1 }).await);
    signal.wake("r1");
    signal.wake("r2");
    until_calls(&probe, 3).await;
    assert_eq!((probe.calls_of("r1"), probe.calls_of("r2")), (2, 1));
    td.ctx.flows.wait_idle().await;
    td.shutdown().await;
}

#[tokio::test]
async fn the_no_passes_hook_keeps_the_scheduler_from_starting_passes() {
    let (td, _c) = setup().await;
    let probe = Probe::new();
    td.ctx.flows.set_pass(probe.pass_fn());
    td.ctx.flows.hooks.no_passes.store(true, Ordering::SeqCst);
    td.ctx.sessions.flow_signal().wake("r1");
    settle().await;
    assert_eq!((probe.calls(), td.ctx.flows.hooks.passes.load(Ordering::SeqCst)), (0, 0));
    // 放开之后，挡住期间来的信号不丢（不需要再来一个）
    td.ctx.flows.hooks.no_passes.store(false, Ordering::SeqCst);
    until_calls(&probe, 1).await;
    td.shutdown().await;
}

#[tokio::test]
async fn wait_idle_waits_for_a_blocked_pass_and_shutdown_returns_once_it_is_released() {
    let (td, _c) = setup().await;
    let probe = Probe::new();
    probe.block();
    td.ctx.flows.set_pass(probe.pass_fn());
    td.ctx.sessions.flow_signal().wake("r1");
    until_calls(&probe, 1).await;
    let ctx = td.ctx.clone();
    let waiter = tokio::spawn(async move { ctx.flows.wait_idle().await });
    settle().await;
    assert!(!waiter.is_finished());
    probe.release();
    tokio::time::timeout(WAIT, waiter).await.expect("wait_idle returns").unwrap();
    td.ctx.flows.wait_idle().await;

    // 关停：pass 还在跑时 `Daemon::shutdown` 等它
    probe.block();
    td.ctx.sessions.flow_signal().wake("r2");
    until_calls(&probe, 2).await;
    let shutdown = tokio::spawn(async move { td.shutdown().await });
    settle().await;
    assert!(!shutdown.is_finished(), "shutdown waits for the pass");
    probe.release();
    tokio::time::timeout(WAIT, shutdown).await.expect("shutdown returns").unwrap();
}

#[tokio::test]
async fn a_slot_freed_while_the_pass_is_in_flight_is_not_lost_when_it_returns_capacity() {
    let (td, _c) = setup().await;
    // 兜底很长：只能靠名额的次数补上这次漏掉的叫醒
    td.ctx.flows.hooks.held_backstop_ms.store(60_000, Ordering::SeqCst);
    let probe = Probe::new();
    probe.block();
    probe.script("r1", vec![idle(None, Some(FlowHold::Capacity)), idle(None, None)]);
    td.ctx.flows.set_pass(probe.pass_fn());
    let signal = td.ctx.sessions.flow_signal();
    signal.wake("r1");
    until_calls(&probe, 1).await;
    // 还没有运行在等名额（`held == 0`）：这次通知本来什么也不做
    signal.capacity_changed();
    probe.release();
    assert!(eventually(Duration::from_secs(5), || async { probe.calls() >= 2 }).await, "the run was not re-run");
    assert!(eventually(WAIT, || async { signal.held() == 0 }).await);
    td.shutdown().await;
}

#[tokio::test]
async fn a_config_change_while_the_pass_is_in_flight_reruns_it_after_it_returns_a_hold() {
    let (td, mut c) = setup().await;
    td.ctx.flows.hooks.held_backstop_ms.store(60_000, Ordering::SeqCst);
    let probe = Probe::new();
    probe.block();
    probe.script("r1", vec![idle(None, Some(FlowHold::NodePaused)), idle(None, None)]);
    td.ctx.flows.set_pass(probe.pass_fn());
    td.ctx.sessions.flow_signal().wake("r1");
    until_calls(&probe, 1).await;
    let _: FlowConfigGetResult = c.call(&td, methods::FLOW_CONFIG_SET, json!({ "paused": true })).await.unwrap();
    settle().await;
    probe.release();
    assert!(eventually(Duration::from_secs(5), || async { probe.calls() >= 2 }).await, "the run was not re-run");
    td.shutdown().await;
}

fn gate_next_announce(td: &TestDaemon) -> Arc<AnnounceGate> {
    let gate = Arc::new(AnnounceGate::default());
    *td.ctx.flows.hooks.announce_gate.lock().unwrap() = Some(gate.clone());
    gate
}

#[tokio::test]
async fn no_second_pass_starts_while_the_hold_is_being_announced() {
    let (td, mut c, run) = held_fixture().await;
    let mut watcher = td.client("phone");
    let probe = Probe::new();
    probe.script(&run, vec![idle(None, Some(FlowHold::Capacity)), idle(None, None)]);
    td.ctx.flows.set_pass(probe.pass_fn());
    let gate = gate_next_announce(&td);
    let signal = td.ctx.sessions.flow_signal();
    signal.wake(&run);
    tokio::time::timeout(WAIT, gate.entered.notified()).await.expect("the announce reached the gate");
    // 这时第一个 pass 已经返回，广播还没发：又来的唤醒不能让第二个 pass 跑起来（它的广播会比这条旧的先发）
    signal.wake(&run);
    tokio::time::sleep(Duration::from_millis(250)).await;
    assert_eq!(probe.calls_of(&run), 1, "the executor is still busy announcing");
    gate.release.notify_one();
    until_calls_of(&probe, &run, 2).await;
    assert!(eventually(WAIT, || async { td.ctx.flows.hold_of(&run).is_none() }).await);
    settle().await;
    let mut last = None;
    for n in watcher.drain_for(Duration::from_millis(300)).await {
        if n.method == methods::FLOW_RUN_CHANGED && n.params["run"]["id"] == json!(run) {
            last = Some(n.params["run"]["hold"].clone());
        }
    }
    assert!(last.expect("a broadcast").is_null(), "the last broadcast is the stale one");
    assert_eq!(hold_in_run_get(&td, &mut c, &run).await, None);
    td.shutdown().await;
}

#[tokio::test]
async fn a_hold_announcement_cannot_land_after_a_cancel_broadcast() {
    let (td, mut c, run) = held_fixture().await;
    let mut watcher = td.client("phone");
    let probe = Probe::new();
    probe.script(&run, vec![idle(None, Some(FlowHold::Capacity))]);
    td.ctx.flows.set_pass(probe.pass_fn());
    let gate = gate_next_announce(&td);
    td.ctx.sessions.flow_signal().wake(&run);
    tokio::time::timeout(WAIT, gate.entered.notified()).await.expect("the announce reached the gate");
    // 公告已经读到 `running`、握着清单锁：取消要等它发完
    let td = Arc::new(td);
    let cancel = {
        let td = td.clone();
        tokio::spawn(async move {
            let mut c = td.local_cli_client();
            let r: FlowRun = c.call(&td, methods::FLOW_RUN_CANCEL, json!({ "id": run_of(&td).await })).await.unwrap();
            r
        })
    };
    tokio::time::sleep(Duration::from_millis(250)).await;
    assert!(!cancel.is_finished(), "the cancel waits for the announcement");
    gate.release.notify_one();
    tokio::time::timeout(WAIT, cancel).await.expect("the cancel finishes").unwrap();
    let mut statuses = vec![];
    for n in watcher.drain_for(Duration::from_millis(300)).await {
        if n.method == methods::FLOW_RUN_CHANGED && n.params["run"]["id"] == json!(run) {
            statuses.push(n.params["run"]["status"].as_str().unwrap().to_string());
        }
    }
    assert_eq!(statuses.last().map(String::as_str), Some("cancelled"), "{statuses:?}");
    let _ = &mut c;
    Arc::try_unwrap(td).ok().expect("one owner").shutdown().await;
}

async fn run_of(td: &TestDaemon) -> String {
    sqlx::query_scalar("SELECT id FROM flow_runs").fetch_one(td.ctx.store.pool()).await.unwrap()
}

#[tokio::test]
async fn a_wake_that_arrives_during_a_panicking_pass_is_not_lost() {
    let (td, _c) = setup().await;
    td.ctx.flows.hooks.retry_ms.store(50, Ordering::SeqCst);
    let probe = Probe::new();
    probe.block();
    probe.panic_late.store(true, Ordering::SeqCst);
    td.ctx.flows.set_pass(probe.pass_fn());
    let signal = td.ctx.sessions.flow_signal();
    signal.wake("r1");
    until_calls(&probe, 1).await;
    signal.wake("r1");
    settle().await;
    probe.release();
    assert!(eventually(Duration::from_secs(5), || async { probe.calls() >= 2 }).await, "the wake was thrown away");
    td.shutdown().await;
}

#[tokio::test]
async fn repeated_panics_back_off_by_doubling() {
    let (td, _c) = setup().await;
    let clock = td.ctx.judge.clock();
    clock.set(1_000_000);
    td.ctx.flows.hooks.retry_ms.store(50, Ordering::SeqCst);
    let probe = Probe::new();
    probe.block();
    probe.panic_late.store(true, Ordering::SeqCst);
    td.ctx.flows.set_pass(probe.pass_fn());
    let signal = td.ctx.sessions.flow_signal();
    signal.wake("r1");
    until_calls(&probe, 1).await;
    signal.wake("r1");
    settle().await;
    probe.release();
    // 第一次崩溃：50 毫秒之后重试
    settle().await;
    assert_eq!(probe.calls(), 1);
    probe.block();
    probe.panic_late.store(true, Ordering::SeqCst);
    clock.set(1_000_050);
    until_calls(&probe, 2).await;
    signal.wake("r1");
    settle().await;
    probe.release();
    // 第二次崩溃：间隔加倍，100 毫秒
    settle().await;
    clock.set(1_000_100);
    settle().await;
    assert_eq!(probe.calls(), 2, "not yet: the delay doubled");
    clock.set(1_000_150);
    until_calls(&probe, 3).await;
    td.shutdown().await;
}

async fn common_handle(f: &Fx) -> Arc<anycon_daemon::testutil::HandleLog> {
    assert!(eventually(WAIT, || async { f.td.fake.handle_count() > 0 }).await);
    f.td.fake.handle(0)
}

// ---------------------------------------------------------------- 取消

#[tokio::test]
async fn cancelling_a_run_cancels_the_turn_of_its_running_exec_and_wakes_the_run() {
    let mut f = Fx::new().await;
    let probe = Probe::new();
    f.td.ctx.flows.set_pass(probe.pass_fn());
    let mut c = f.td.local_cli_client();
    let todo = add_todo(&f.td, &mut c).await;
    let run = start_flow(&f.td, &mut c, &todo.id).await.run.id;
    let cell = anycon_daemon::flows::worktree::ensure_run_worktree(&f.td.ctx, &run).await.unwrap();
    let link = anycon_daemon::sessions::FlowLink {
        todo_id: todo.id.clone(),
        run_id: run.clone(),
        seq: 1,
        node: "build".into(),
        title: "step 1".into(),
        worktree: cell,
    };
    let params = SessionCreateParams {
        project: Some("proj".into()),
        agent: "fake".into(),
        prompt: None,
        message_id: None,
        settings: Default::default(),
        attachments: vec![],
        workspace: None,
        origin_session: None,
    };
    let sid = f.td.ctx.sessions.create_for_flow(&Caller::flow(&run), params, link, None).await.unwrap().id;
    let mut e = exec(1, FlowExecStatus::Running);
    e.session_id = Some(sid.clone());
    f.td.ctx.store.flow_exec_insert(&run, FlowExecKind::Agent, &e).await.unwrap();
    f.fsend(&sid, "hold on").await.unwrap();
    f.wait_status(&sid, SessionStatus::Running).await;
    until_calls(&probe, 1).await;
    settle().await;
    let before = probe.calls();

    let cancelled: FlowRun = c.call(&f.td, methods::FLOW_RUN_CANCEL, json!({ "id": run })).await.unwrap();
    assert_eq!(cancelled.status, FlowRunStatus::Cancelled);
    f.wait_status(&sid, SessionStatus::Idle).await;
    until_calls(&probe, before + 1).await;
    f.td.shutdown().await;
}

#[tokio::test]
async fn cancelling_a_run_wakes_it_even_when_its_session_does_not_exist() {
    // 会话 id 指向不存在的会话：会话那边没有任何状态变化信号，只剩 `cancel_locked` 自己的唤醒
    let (td, mut c) = setup().await;
    let probe = Probe::new();
    td.ctx.flows.set_pass(probe.pass_fn());
    let todo = add_todo(&td, &mut c).await;
    let run = id();
    insert_run(&td, &todo.id, &run, FlowRunStatus::Running, 10).await;
    let mut e = exec(1, FlowExecStatus::Running);
    e.session_id = Some("ghost".into());
    td.ctx.store.flow_exec_insert(&run, FlowExecKind::Agent, &e).await.unwrap();
    settle().await;
    assert_eq!(probe.calls(), 0);
    let cancelled: FlowRun = c.call(&td, methods::FLOW_RUN_CANCEL, json!({ "id": run })).await.unwrap();
    assert_eq!(cancelled.status, FlowRunStatus::Cancelled);
    until_calls(&probe, 1).await;
    assert_eq!(probe.calls_of(&run), 1);
    td.shutdown().await;
}

// ---------------------------------------------------------------- 假 adapter 的编排器

#[tokio::test]
async fn the_fake_responder_writes_files_speaks_fails_and_ends_as_scripted() {
    let mut f = Fx::new().await;
    let seen = Arc::new(Mutex::new(Vec::new()));
    let seen2 = seen.clone();
    f.td.fake.set_responder(Some(Arc::new(move |req| {
        seen2.lock().unwrap().push((req.nth, req.cwd.clone(), req.content.clone()));
        match req.content.as_str() {
            "scripted" => Some(FakeReply {
                text: "hello".into(),
                files: vec![("out/a.txt".into(), b"AAA".to_vec())],
                end: TurnDoneReason::Error,
                error: Some(("usage_limit".into(), Some(777))),
                background_tasks: 2,
                ..Default::default()
            }),
            "plain" => Some(FakeReply::text("just text")),
            _ => None,
        }
    })));
    let s = f.create(Some("proj"), None, None).await.unwrap();
    f.send(&s.id, "scripted").await.unwrap();
    let done =
        f.wait(&s.id, "the scripted turn ends", |s| s.status == SessionStatus::Idle || s.background_tasks > 0).await;
    assert_eq!(done.background_tasks, 2);
    let events = f.events(&s.id).await;
    assert!(events.iter().any(|e| matches!(&e.event, Event::TextDelta { text } if text == "hello")));
    assert!(events.iter().any(|e| matches!(
        &e.event,
        Event::Error { code, resets_at_ms: Some(777), .. } if code == "usage_limit"
    )));
    assert!(events.iter().any(|e| matches!(&e.event, Event::TurnDone { reason: TurnDoneReason::Error, .. })));
    assert_eq!(std::fs::read(f.repo.join("out/a.txt")).unwrap(), b"AAA");

    // 编排器给 `None` 的消息走关键词路径；看得到第几条消息
    let s2 = f.create(Some("proj"), None, None).await.unwrap();
    f.send(&s2.id, "plain").await.unwrap();
    f.wait_status(&s2.id, SessionStatus::Idle).await;
    f.send(&s2.id, "echo me").await.unwrap();
    f.wait(&s2.id, "the keyword reply", |_| true).await;
    let mut ok = false;
    for _ in 0..200 {
        let events = f.events(&s2.id).await;
        ok = events.iter().any(|e| matches!(&e.event, Event::TextDelta { text } if text == "echo: echo me"));
        if ok {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(ok);
    let nths: Vec<usize> = seen.lock().unwrap().iter().filter(|(_, cwd, _)| *cwd == f.repo).map(|(n, ..)| *n).collect();
    assert!(nths.contains(&1) && nths.contains(&2), "{nths:?}");
    f.td.shutdown().await;
}

#[tokio::test]
async fn a_scripted_delay_can_be_cancelled_and_writes_nothing() {
    let mut f = Fx::new().await;
    f.td.fake.set_responder(Some(Arc::new(|_| {
        Some(FakeReply {
            files: vec![("late.txt".into(), b"x".to_vec())],
            delay: Duration::from_secs(60),
            ..Default::default()
        })
    })));
    let s = f.create(Some("proj"), None, None).await.unwrap();
    f.send(&s.id, "go").await.unwrap();
    // 回复在等 `delay`，还没有事件：会话停在 starting，等进程收到了消息再取消
    let log = common_handle(&f).await;
    assert!(eventually(WAIT, || async { !log.input_texts().is_empty() }).await);
    let _: Value = f.call(methods::SESSION_CANCEL, json!({ "session_id": s.id })).await.unwrap();
    f.wait_status(&s.id, SessionStatus::Idle).await;
    assert!(!f.repo.join("late.txt").exists());
    f.td.shutdown().await;
}
