//! 流程收尾读会话（docs/spec/daemon.md § 30.8「收尾」「取输出」）：`observe` + `classify` 对真实会话的结论，`collect` 取输出和报告。
//! 真实 `git`，不联网。

mod common;

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anycon_agent_api::AgentEvent;
use anycon_daemon::clients::Caller;
use anycon_daemon::flows::collect::{classify, collect, observe, Outcome, Seen};
use anycon_daemon::flows::output::OutputProblem;
use anycon_daemon::flows::worktree::ensure_run_worktree;
use anycon_daemon::sessions::{FlowLink, WtCell};
use anycon_daemon::testutil::HandleLog;
use anycon_protocol::*;
use common::wt::*;
use serde_json::{json, Value};

const BUILTIN: &str = "builtin:plan-build-review";

fn roles_ok() -> Value {
    json!({ "planner": { "no_push": false }, "coder": { "no_push": false }, "reviewer": { "no_push": false } })
}

async fn start_run(f: &Fx) -> (String, String) {
    let mut c = f.td.local_cli_client();
    let todo: Todo = c
        .call(
            &f.td,
            methods::TODO_ADD,
            json!({ "id": uuid::Uuid::new_v4().to_string(), "title": "item", "project": "proj" }),
        )
        .await
        .unwrap();
    let p = json!({ "todo_id": todo.id, "flow_id": BUILTIN, "roles": roles_ok() });
    let r: FlowStartResult = c.call(&f.td, methods::FLOW_START, p).await.unwrap();
    (r.run.id, todo.id)
}

fn create_params() -> SessionCreateParams {
    SessionCreateParams {
        project: Some("proj".into()),
        agent: "fake".into(),
        prompt: None,
        message_id: None,
        settings: Default::default(),
        attachments: vec![],
        workspace: None,
        origin_session: None,
    }
}

async fn flow_session(f: &Fx, run: &str, todo: &str, seq: u64, cell: &Arc<WtCell>) -> SessionSummary {
    let link = FlowLink {
        todo_id: todo.into(),
        run_id: run.into(),
        seq,
        node: "build".into(),
        title: format!("step {seq}"),
        worktree: cell.clone(),
    };
    f.td.ctx.sessions.create_for_flow(&Caller::flow(run), create_params(), link, None).await.unwrap()
}

/// 一个运行、它的 worktree 和 `n` 个共用这个 worktree 的会话。
async fn setup(f: &Fx, n: u64) -> (String, Arc<WtCell>, Vec<SessionSummary>) {
    let (run, todo) = start_run(f).await;
    let cell = ensure_run_worktree(&f.td.ctx, &run).await.unwrap();
    let mut sessions = vec![];
    for seq in 1..=n {
        sessions.push(flow_session(f, &run, &todo, seq, &cell).await);
    }
    (run, cell, sessions)
}

/// 等第 `idx` 个 agent 进程拉起来。
async fn handle(f: &Fx, idx: usize) -> Arc<HandleLog> {
    let t = Instant::now();
    while f.td.fake.handle_count() <= idx {
        assert!(t.elapsed() < T, "agent process {idx} never started");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    f.td.fake.handle(idx)
}

fn usage() -> Usage {
    Usage {
        input_tokens: Some(1),
        output_tokens: Some(1),
        cache_read_tokens: None,
        cache_write_tokens: None,
        cost_usd: None,
        duration_ms: 1,
        model: None,
        ..Default::default()
    }
}

/// 在 `a` 的进程里模拟 CLI 自己开的一轮：文字 `text`（可为空），然后以 `reason` 结束。
async fn agent_turn(h: &HandleLog, text: &str, reason: TurnDoneReason) {
    h.inject(AgentEvent::TurnStarted).await;
    if !text.is_empty() {
        h.inject(AgentEvent::Event(Event::TextDelta { text: text.into() })).await;
        h.inject(AgentEvent::Event(Event::TextDone {})).await;
    }
    h.inject(AgentEvent::Event(Event::TurnDone { turn_id: 0, reason, usage: Some(usage()) })).await;
}

/// 直到 `classify` 不再说 `Wait`，给出结论。
async fn settled(f: &Fx, sid: &str) -> Outcome {
    let t = Instant::now();
    loop {
        let o = observe(&f.td.ctx.sessions, Some(sid), false).await.unwrap();
        let out = classify(&o.seen, o.last_turn.as_ref(), o.last_error.as_ref(), o.role_kind(false));
        if out != Outcome::Wait {
            return out;
        }
        assert!(t.elapsed() < T, "still waiting");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// 等会话的第 `n` 轮结束（库里 `ended_ms` 有值）。
async fn wait_turn_ended(f: &Fx, sid: &str, n: u64) {
    let t = Instant::now();
    loop {
        let turns = f.td.ctx.store.session_turns_desc(sid, 1).await.unwrap();
        if turns.first().is_some_and(|x| x.turn_id == n && x.ended_ms.is_some()) {
            return;
        }
        assert!(t.elapsed() < T, "turn {n} never ended");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

async fn now_outcome(f: &Fx, sid: &str) -> Outcome {
    let o = observe(&f.td.ctx.sessions, Some(sid), false).await.unwrap();
    classify(&o.seen, o.last_turn.as_ref(), o.last_error.as_ref(), o.role_kind(false))
}

fn decl() -> BTreeMap<String, FlowOutput> {
    BTreeMap::from([("verdict".to_string(), FlowOutput::Enum { values: vec!["pass".into(), "fail".into()] })])
}

fn block(verdict: &str) -> String {
    format!("```anycon-output\n{{\"verdict\": \"{verdict}\"}}\n```\n")
}

#[tokio::test]
async fn no_session_id_means_not_created() {
    let f = Fx::quiet().await;
    let o = observe(&f.td.ctx.sessions, None, false).await.unwrap();
    assert_eq!(o.seen, Seen::NotCreated);
    assert_eq!(
        classify(&o.seen, o.last_turn.as_ref(), o.last_error.as_ref(), o.role_kind(false)),
        Outcome::NeedSession
    );
    assert!(o.last_turn.is_none() && o.last_error.is_none() && o.last_event_ms.is_none());
    f.td.shutdown().await;
}

#[tokio::test]
async fn a_session_that_never_ran_is_cancelled() {
    let f = Fx::quiet().await;
    let (_run, _cell, s) = setup(&f, 1).await;
    assert_eq!(now_outcome(&f, &s[0].id).await, Outcome::Cancelled);
    f.td.shutdown().await;
}

#[tokio::test]
async fn a_completed_turn_is_completed() {
    let mut f = Fx::quiet().await;
    let (_run, _cell, s) = setup(&f, 1).await;
    let a = &s[0].id;
    f.fsend(a, "hello").await.unwrap();
    f.wait_status(a, SessionStatus::Idle).await;
    assert_eq!(settled(&f, a).await, Outcome::Completed);
    let o = observe(&f.td.ctx.sessions, Some(a), false).await.unwrap();
    assert!(matches!(o.seen, Seen::Live(v) if !v.busy));
    assert!(o.last_event_ms.is_some());
    f.td.shutdown().await;
}

#[tokio::test]
async fn turn_limit_and_agent_errors_fail_the_step() {
    let mut f = Fx::quiet().await;
    let (_run, _cell, s) = setup(&f, 2).await;
    let (a, b) = (&s[0].id, &s[1].id);
    f.fsend(a, "maxturns please").await.unwrap();
    f.wait_status(a, SessionStatus::Ended).await;
    assert_eq!(settled(&f, a).await, Outcome::Failed("turn_limit".into()));
    f.fsend(b, "error please").await.unwrap();
    wait_turn_ended(&f, b, 1).await;
    assert_eq!(settled(&f, b).await, Outcome::Failed("fake_error".into()));
    f.td.shutdown().await;
}

#[tokio::test]
async fn a_cancelled_turn_is_cancelled() {
    let mut f = Fx::quiet().await;
    let (_run, _cell, s) = setup(&f, 1).await;
    let a = &s[0].id;
    f.fsend(a, "hold a").await.unwrap();
    f.wait_status(a, SessionStatus::Running).await;
    f.call::<Empty>(methods::SESSION_CANCEL, json!({ "session_id": a })).await.unwrap();
    f.wait_status(a, SessionStatus::Idle).await;
    assert_eq!(settled(&f, a).await, Outcome::Cancelled);
    f.td.shutdown().await;
}

#[tokio::test]
async fn a_running_turn_waits() {
    let mut f = Fx::quiet().await;
    let (_run, _cell, s) = setup(&f, 1).await;
    let a = &s[0].id;
    f.fsend(a, "hold a").await.unwrap();
    f.wait_status(a, SessionStatus::Running).await;
    assert_eq!(now_outcome(&f, a).await, Outcome::Wait);
    handle(&f, 0).await.release();
    f.wait_status(a, SessionStatus::Idle).await;
    assert_eq!(settled(&f, a).await, Outcome::Completed);
    f.td.shutdown().await;
}

#[tokio::test]
async fn background_tasks_keep_the_step_waiting_until_the_grace_is_over() {
    let mut f = Fx::quiet().await;
    f.td.ctx.sessions.set_finish_notify_grace(Duration::from_secs(3));
    let (_run, _cell, s) = setup(&f, 1).await;
    let a = &s[0].id;
    f.fsend(a, "hold a").await.unwrap();
    f.wait_status(a, SessionStatus::Running).await;
    let h = handle(&f, 0).await;
    h.inject(AgentEvent::Background { tasks: 1 }).await;
    h.release();
    f.wait_status(a, SessionStatus::Idle).await;
    f.wait(a, "background tasks", |s| s.background_tasks == 1).await;
    assert_eq!(now_outcome(&f, a).await, Outcome::Wait);
    h.inject(AgentEvent::Background { tasks: 0 }).await;
    f.wait(a, "tasks drained", |s| s.background_tasks == 0).await;
    // 宽限（3 秒）里：任务数已经是 0，仍然在等。
    assert_eq!(now_outcome(&f, a).await, Outcome::Wait);
    assert_eq!(settled(&f, a).await, Outcome::Completed);
    f.td.shutdown().await;
}

#[tokio::test]
async fn a_deleted_session_is_gone() {
    let mut f = Fx::quiet().await;
    let (_run, _cell, s) = setup(&f, 1).await;
    let a = &s[0].id;
    f.fsend(a, "hello").await.unwrap();
    f.wait_status(a, SessionStatus::Idle).await;
    // 保留期清理那样的 daemon 自己的删除。
    f.td.ctx.sessions.delete(a).await.unwrap();
    let o = observe(&f.td.ctx.sessions, Some(a), false).await.unwrap();
    assert_eq!(o.seen, Seen::Gone);
    assert_eq!(
        classify(&o.seen, o.last_turn.as_ref(), o.last_error.as_ref(), o.role_kind(false)),
        Outcome::Failed("session_gone".into())
    );
    f.td.shutdown().await;
}

#[tokio::test]
async fn a_usage_limit_error_is_a_limit() {
    let mut f = Fx::quiet().await;
    let (_run, _cell, s) = setup(&f, 1).await;
    let a = &s[0].id;
    f.fsend(a, "hello").await.unwrap();
    f.wait_status(a, SessionStatus::Idle).await;
    let h = handle(&f, 0).await;
    h.inject(AgentEvent::TurnStarted).await;
    h.inject(AgentEvent::Event(Event::Error {
        code: "usage_limit".into(),
        message: "limit".into(),
        recoverable: true,
        resets_at_ms: Some(1_900_000_000_000),
        limit_scope: None,
    }))
    .await;
    h.inject(AgentEvent::Event(Event::TurnDone { turn_id: 0, reason: TurnDoneReason::Error, usage: Some(usage()) }))
        .await;
    wait_turn_ended(&f, a, 2).await;
    assert_eq!(
        settled(&f, a).await,
        Outcome::Limit { code: "usage_limit".into(), resets_at_ms: Some(1_900_000_000_000) }
    );
    f.td.shutdown().await;
}

#[tokio::test]
async fn collect_reads_the_output_block_of_the_last_turn() {
    let mut f = Fx::quiet().await;
    let (run, _cell, s) = setup(&f, 1).await;
    let a = &s[0].id;
    f.fsend(a, &format!("all good\n{}", block("pass"))).await.unwrap();
    f.wait_status(a, SessionStatus::Idle).await;
    let c = collect(&f.td.ctx.store, a, &run, &decl()).await.unwrap();
    assert_eq!(c.outputs, Ok(BTreeMap::from([("verdict".to_string(), json!("pass"))])));
    assert_eq!(c.report.text, "echo: all good");
    assert!(!c.report.truncated);
    // 不合格：值不在枚举里。
    f.fsend(a, &format!("again\n{}", block("maybe"))).await.unwrap();
    f.wait(a, "second turn", |s| s.usage.turns == 2 && s.status == SessionStatus::Idle).await;
    let c = collect(&f.td.ctx.store, a, &run, &decl()).await.unwrap();
    assert_eq!(c.outputs, Err(OutputProblem::Field("verdict".into())));
    assert_eq!(c.report.text, "echo: again", "falls back to the newest run-opened turn");
    f.td.shutdown().await;
}

#[tokio::test]
async fn collect_finds_the_block_in_an_older_turn_past_an_agent_started_one() {
    let mut f = Fx::quiet().await;
    let (run, _cell, s) = setup(&f, 1).await;
    let a = &s[0].id;
    f.fsend(a, &format!("summary line\n{}", block("fail"))).await.unwrap();
    f.wait_status(a, SessionStatus::Idle).await;
    agent_turn(&*handle(&f, 0).await, "background task finished", TurnDoneReason::Completed).await;
    f.wait(a, "agent turn", |s| s.status == SessionStatus::Idle && s.usage.turns == 2).await;
    assert_eq!(settled(&f, a).await, Outcome::Completed);
    let c = collect(&f.td.ctx.store, a, &run, &decl()).await.unwrap();
    assert_eq!(c.outputs, Ok(BTreeMap::from([("verdict".to_string(), json!("fail"))])));
    assert_eq!(c.report.text, "echo: summary line");
    // 没有声明输出：报告取运行开的那一轮，不取 agent 自己开的。
    let c = collect(&f.td.ctx.store, a, &run, &BTreeMap::new()).await.unwrap();
    assert_eq!(c.outputs, Ok(BTreeMap::new()));
    assert_eq!(c.report.text, "echo: summary line");
    f.td.shutdown().await;
}

#[tokio::test]
async fn collect_without_a_block_is_missing() {
    let mut f = Fx::quiet().await;
    let (run, _cell, s) = setup(&f, 1).await;
    let a = &s[0].id;
    f.fsend(a, "no block here").await.unwrap();
    f.wait_status(a, SessionStatus::Idle).await;
    let c = collect(&f.td.ctx.store, a, &run, &decl()).await.unwrap();
    assert_eq!(c.outputs, Err(OutputProblem::Missing));
    assert_eq!(c.report.text, "echo: no block here");
    f.td.shutdown().await;
}

#[tokio::test]
async fn collect_for_an_empty_session_is_empty() {
    let f = Fx::quiet().await;
    let (run, _cell, s) = setup(&f, 1).await;
    let c = collect(&f.td.ctx.store, &s[0].id, &run, &BTreeMap::new()).await.unwrap();
    assert_eq!((c.outputs, c.report.text.as_str()), (Ok(BTreeMap::new()), ""));
    let c = collect(&f.td.ctx.store, &s[0].id, &run, &decl()).await.unwrap();
    assert_eq!(c.outputs, Err(OutputProblem::Missing));
    f.td.shutdown().await;
}
