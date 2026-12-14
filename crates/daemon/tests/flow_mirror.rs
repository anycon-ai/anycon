//! 流程的角色用镜像 agent（docs/spec/daemon.md § 30.16）：真调度器、真 `git`、进程内的镜像源（`FakeSource`，agent 是 `fake@source`）。
//! 覆盖角色的解析、四种「agent 不可用」（暂停、恢复、重发的消息）、10 次上限、人暂停时什么都不做、daemon 重启仍按 `interrupted` 失败，
//! 以及信任被关掉之后的失败。不联网。

mod common;

use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::Arc;

use anycon_agent_api::AgentEvent;
use anycon_daemon::flows::engine::{exec_message_id, reask_message_id_gen, resume_message_id};
use anycon_daemon::flows::run_store::ExecRow;
use anycon_daemon::flows::sched::FlowBoot;
use anycon_daemon::mirror::fake::{done, turn_done, FakeSource, Received};
use anycon_daemon::mirror::source::{SourceEvent, TurnId};
use anycon_daemon::notify::testing::Recorder;
use anycon_daemon::testutil::{eventually, TestDaemon};
use anycon_protocol::*;
use common::wt::T;
use serde_json::{json, Value};

const AGENT: &str = "fake@source";
const PREAMBLE: &str = "The connection to the agent was interrupted. If you have already started on the task below, \
                        continue from where you stopped; otherwise start it now.";

struct Rig {
    td: TestDaemon,
    repo: PathBuf,
    source: Arc<FakeSource>,
    rec: Arc<Recorder>,
}

impl Rig {
    /// `quiet`：调度器先不起 pass（测试要在运行开始之后、第一步启动之前改 agent 的状态）。
    async fn new(quiet: bool) -> Rig {
        let source = FakeSource::new("fake");
        let mut td = TestDaemon::start_mirror_git(source.clone()).await;
        let repo = td.new_repo("proj");
        if quiet {
            td.set_flow_boot(FlowBoot { no_passes: true, pass: None });
        }
        let rec = Arc::new(Recorder::default());
        td.ctx.notifier.set_out(rec.clone());
        Rig { td, repo, source, rec }
    }

    fn release(&self) {
        self.td.ctx.flows.hooks.no_passes.store(false, Ordering::SeqCst);
    }

    /// 让 `fake@source` 重新探测，并等到它的状态是 `want`。
    async fn probe_until(&self, what: &str, want: impl Fn(&AgentInfo) -> bool) {
        let ok = eventually(T, || async {
            self.td.ctx.agents.probe(AGENT, true).await;
            self.td.ctx.agents.info(AGENT).is_some_and(|i| want(&i))
        })
        .await;
        assert!(ok, "agent never became: {what}");
    }

    async fn away(&self) {
        self.source.set_offline(true, false);
        self.probe_until("not ready", |i| i.status != AgentStatus::Ready).await;
    }

    async fn back(&self) {
        self.source.set_offline(false, false);
        self.probe_until("ready", |i| i.status == AgentStatus::Ready).await;
    }

    /// 信任打开、A 上的 agent 带审查器：模式里有 `auto`。
    async fn trust_on(&self) {
        self.source.set_reviewer("fake", true);
        self.source.set_trust(true);
        self.probe_until("auto is listed", |i| i.modes.iter().any(|m| m.id == "auto")).await;
    }

    /// 存一份单步流程（角色 `w`），返回它的 id。
    async fn put(&self, retries: u32) -> String {
        let id = uuid::Uuid::new_v4().to_string();
        let body = json!([{ "kind": "agent", "id": "a", "role": "w", "prompt": "STEP:a do it", "retries": retries }]);
        let flow = json!({ "id": id, "name": "Mini", "format": 1, "roles": { "w": {} }, "body": body });
        let mut c = self.td.local_cli_client();
        let _: Flow = c.call(&self.td, methods::FLOW_PUT, json!({ "flow": flow })).await.unwrap();
        id
    }

    /// 存一份单步流程，声明了输出 `verdict`（`pass` / `changes`）。
    async fn put_with_output(&self) -> String {
        let id = uuid::Uuid::new_v4().to_string();
        let body = json!([{
            "kind": "agent", "id": "a", "role": "w", "prompt": "STEP:a do it", "retries": 0,
            "outputs": { "verdict": { "type": "enum", "values": ["pass", "changes"] } }
        }]);
        let flow = json!({ "id": id, "name": "Mini", "format": 1, "roles": { "w": {} }, "body": body });
        let mut c = self.td.local_cli_client();
        let _: Flow = c.call(&self.td, methods::FLOW_PUT, json!({ "flow": flow })).await.unwrap();
        id
    }

    async fn todo(&self) -> String {
        let mut c = self.td.local_cli_client();
        let t: Todo = c
            .call(
                &self.td,
                methods::TODO_ADD,
                json!({ "id": uuid::Uuid::new_v4().to_string(), "title": "Item title", "body": "Item body", "project": "proj" }),
            )
            .await
            .unwrap();
        t.id
    }

    async fn start_with(&self, flow: &str, role: Value) -> Result<(FlowRun, String), RpcError> {
        let todo = self.todo().await;
        let mut c = self.td.local_cli_client();
        let p = json!({ "todo_id": todo, "flow_id": flow, "roles": { "w": role }, "limits": { "max_dispatches": 30 } });
        let r: FlowStartResult = c.call(&self.td, methods::FLOW_START, p).await?;
        Ok((r.run, todo))
    }

    /// 角色用 `fake@source`。
    async fn start(&self, flow: &str) -> (String, String) {
        let (run, todo) = self.start_with(flow, json!({ "agent": AGENT })).await.unwrap();
        (run.id, todo)
    }

    async fn run(&self, id: &str) -> FlowRun {
        self.td.ctx.store.flow_run_get(id).await.unwrap().expect("the run exists")
    }

    async fn execs(&self, id: &str) -> Vec<ExecRow> {
        self.td.ctx.store.flow_execs_all(id).await.unwrap()
    }

    async fn wait_run(&self, id: &str, what: &str, pred: impl Fn(&FlowRun, &[ExecRow]) -> bool) -> FlowRun {
        let ok = eventually(T, || async { pred(&self.run(id).await, &self.execs(id).await) }).await;
        if !ok {
            let run = self.run(id).await;
            let execs: Vec<_> = self
                .execs(id)
                .await
                .iter()
                .map(|e| (e.exec.seq, e.exec.status, e.exec.error.clone(), e.exec.session_id.clone(), e.limit_hits))
                .collect();
            let mut events = String::new();
            for e in self.execs(id).await {
                let Some(sid) = e.exec.session_id else { continue };
                let rows: Vec<(i64, String, Option<i64>)> =
                    sqlx::query_as("SELECT seq, kind, turn_id FROM events WHERE session_id = ? ORDER BY seq")
                        .bind(&sid)
                        .fetch_all(self.td.ctx.store.pool())
                        .await
                        .unwrap();
                events.push_str(&format!("\n  {sid}: {rows:?}"));
            }
            panic!(
                "timed out waiting for: {what}\nrun: {:?} pause {:?}\nexecs: {execs:?}{events}",
                run.status, run.pause
            );
        }
        self.run(id).await
    }

    async fn wait_done(&self, id: &str) -> FlowRun {
        self.wait_run(id, "done", |r, _| r.status == FlowRunStatus::Done).await
    }

    /// 等到运行因为 agent 不可用暂停，`pause.detail` 是 `detail`。
    async fn wait_away(&self, id: &str, detail: &str) -> FlowRun {
        let run = self
            .wait_run(id, &format!("agent_unavailable / {detail}"), |r, _| {
                r.status == FlowRunStatus::Paused
                    && r.pause.as_ref().is_some_and(|p| {
                        p.reason == FlowPauseReason::AgentUnavailable && p.detail.as_deref() == Some(detail)
                    })
            })
            .await;
        // 暂停之后的审计、推送是提交之后才做的
        let ok = eventually(T, || async {
            self.td.ctx.audit.query(None, None, 1000).await.iter().any(|e| e.action == "flow.pause")
        })
        .await;
        assert!(ok, "no flow.pause audit row");
        run
    }

    /// 等到这一步的会话有一轮开着。
    async fn wait_turn_open(&self, run: &str) -> String {
        self.wait_run(run, "a session", |_, e| e.first().is_some_and(|e| e.exec.session_id.is_some())).await;
        let sid = self.execs(run).await[0].exec.session_id.clone().unwrap();
        let ok = eventually(T, || async {
            let turns = self.td.ctx.store.session_turns_desc(&sid, 1).await.unwrap();
            turns.first().is_some_and(|t| t.ended_ms.is_none())
        })
        .await;
        assert!(ok, "no open turn in {sid}");
        sid
    }

    async fn worktree(&self, run: &str) -> PathBuf {
        let base = self.td.ctx.store.flow_run_base(run).await.unwrap().unwrap();
        let row = self.td.ctx.store.get_worktree(&base.worktree_id.expect("a worktree")).await.unwrap().unwrap();
        self.repo.join(&row.rel_path)
    }

    async fn history(&self, todo: &str) -> Vec<TodoEvent> {
        let mut c = self.td.local_cli_client();
        let r: TodoHistoryResult = c.call(&self.td, methods::TODO_HISTORY, json!({ "id": todo })).await.unwrap();
        r.events
    }

    fn waiting_events(events: &[TodoEvent]) -> Vec<(String, Option<String>)> {
        events
            .iter()
            .filter_map(|e| match &e.data {
                TodoEventData::FlowWaiting { reason, node, .. } => Some((reason.clone(), node.clone())),
                _ => None,
            })
            .collect()
    }

    async fn audit(&self, action: &str) -> usize {
        self.td.ctx.audit.query(None, None, 1000).await.into_iter().filter(|e| e.action == action).count()
    }

    fn pushes(&self) -> usize {
        self.rec.0.lock().unwrap().iter().filter(|b| b.category == NotifyCategory::FlowWaiting).count()
    }

    async fn resume(&self, run: &str) -> Result<FlowRun, RpcError> {
        self.td.local_cli_client().call(&self.td, methods::FLOW_RUN_RESUME, json!({ "id": run })).await
    }

    /// 这一步的第一条消息（会话里存着的原文）。
    async fn first_message(&self, run: &str, sid: &str) -> String {
        let (content, _) =
            self.td.ctx.store.user_message_first(sid, &exec_message_id(run, 1)).await.unwrap().expect("first message");
        content
    }

    /// B 这边会话里存着的、运行发的那条「任务再发一遍」的消息。
    async fn resume_message(&self, run: &str, sid: &str, hit: u32) -> Option<String> {
        self.td
            .ctx
            .store
            .user_message_first(sid, &resume_message_id(run, 1, hit))
            .await
            .unwrap()
            .map(|(content, _)| content)
    }

    /// 等到源上有一次运行收到了第一条消息（会话里开了一轮不等于 A 已经收到）。
    async fn wait_sent(&self) {
        let ok = eventually(T, || async {
            let spawns = self.source.spawns.lock().unwrap().len();
            spawns > 0 && !Rig::sends(&self.source.last_run()).is_empty()
        })
        .await;
        assert!(ok, "A never received the first message");
    }

    /// 源上某次运行收到的 `send` 的文字，按顺序。
    fn sends(run: &anycon_daemon::mirror::fake::FakeRun) -> Vec<String> {
        run.received
            .lock()
            .unwrap()
            .iter()
            .filter_map(|r| match r {
                Received::Send(_, text, _) => Some(text.clone()),
                _ => None,
            })
            .collect()
    }

    async fn set_hits(&self, run: &str, hits: u32) {
        sqlx::query("UPDATE flow_execs SET limit_hits = ? WHERE run_id = ?")
            .bind(i64::from(hits))
            .bind(run)
            .execute(self.td.ctx.store.pool())
            .await
            .unwrap();
    }

    fn passes(&self) -> u64 {
        self.td.ctx.flows.hooks.passes.load(Ordering::SeqCst)
    }

    /// 叫醒运行，等到调度器至少又做完了一遍 pass（不靠固定的睡眠）。
    async fn wake_and_wait(&self, run: &str) {
        let before = self.passes();
        self.td.ctx.sessions.flow_signal().wake(run);
        let ran = eventually(T, || async { self.passes() > before }).await;
        assert!(ran, "the scheduler never ran a pass after the wake");
        self.td.ctx.flows.wait_idle().await;
    }

    /// 挡住调度并等在跑的 pass 做完：之后发生的事（轮次结束、掉线）不会被中途收尾。
    async fn hold_passes(&self) {
        self.td.ctx.flows.hooks.no_passes.store(true, Ordering::SeqCst);
        self.td.ctx.flows.wait_idle().await;
    }

    /// 等到会话是 `interrupted`（A 在它空闲或者在一轮当中掉了线）。
    async fn wait_interrupted(&self, sid: &str) {
        let ok = eventually(T, || async {
            self.td.ctx.sessions.flow_view(sid).await.is_some_and(|v| v.status == SessionStatus::Interrupted)
        })
        .await;
        assert!(ok, "the session was never interrupted");
    }

    /// 等到会话最近一轮已经结束。
    async fn wait_turn_ended(&self, sid: &str) {
        let ok = eventually(T, || async {
            let turns = self.td.ctx.store.session_turns_desc(sid, 1).await.unwrap();
            turns.first().is_some_and(|t| t.ended_ms.is_some())
        })
        .await;
        assert!(ok, "the turn never ended");
    }

    async fn count(&self, sid: &str, sql: &'static str) -> i64 {
        sqlx::query_scalar(sql).bind(sid).fetch_one(self.td.ctx.store.pool()).await.unwrap()
    }

    async fn user_messages(&self, sid: &str) -> i64 {
        self.count(sid, "SELECT COUNT(*) FROM events WHERE session_id = ? AND kind = 'user_message'").await
    }

    async fn turns(&self, sid: &str) -> i64 {
        self.count(sid, "SELECT COUNT(*) FROM turns WHERE session_id = ?").await
    }

    /// 等到源上最近一次运行收到了 `n` 条 `send`。
    async fn wait_sends(&self, n: usize) {
        let ok = eventually(T, || async { Rig::sends(&self.source.last_run()).len() >= n }).await;
        assert!(ok, "A never received {n} messages");
    }

    /// 等到会话有 `n` 轮。
    async fn wait_turns(&self, sid: &str, n: i64) {
        let ok = eventually(T, || async { self.turns(sid).await >= n }).await;
        assert!(ok, "the session never had {n} turns");
    }

    async fn finish(self) {
        self.td.shutdown().await;
    }
}

fn text(t: &str) -> SourceEvent {
    AgentEvent::Event(Event::TextDelta { text: t.into() }).into()
}

const GOOD: &str = "ok\n```anycon-output\n{\"verdict\":\"pass\"}\n```\n";

/// 一轮说了话、正常结束。
fn says(t: &str) -> Vec<SourceEvent> {
    vec![text(t), done(TurnDoneReason::Completed)]
}

/// 一轮以限额错误结束。
fn limit() -> Vec<SourceEvent> {
    vec![
        AgentEvent::Event(Event::Error {
            code: "usage_limit".into(),
            message: "limit".into(),
            recoverable: true,
            resets_at_ms: None,
            limit_scope: None,
        })
        .into(),
        done(TurnDoneReason::Error),
    ]
}

fn working() -> Vec<anycon_daemon::mirror::source::SourceEvent> {
    vec![AgentEvent::Event(Event::TextDelta { text: "working".into() }).into()]
}

// ---------------------------------------------------------------- 角色的解析

#[tokio::test]
async fn a_mirrored_agent_takes_a_role_with_no_push_on_and_its_default_mode() {
    let r = Rig::new(true).await;
    let flow = r.put(0).await;
    // 没指定 agent：本机一个都没有，取镜像的
    let (run, _) = r.start_with(&flow, json!({})).await.unwrap();
    let role = &run.roles["w"];
    assert_eq!(role.agent, AGENT);
    assert!(role.no_push, "a mirrored agent declares no_push, so it defaults to true");
    let info = r.td.ctx.agents.info(AGENT).unwrap();
    assert!(!info.modes.iter().any(|m| m.id == "auto"), "no trust, so no auto");
    assert_eq!(role.mode, "default", "no unattended mode is listed, so the agent's default mode");
    r.finish().await;
}

#[tokio::test]
async fn a_mirrored_agent_that_lists_auto_gets_auto_by_default() {
    let r = Rig::new(true).await;
    r.trust_on().await;
    let flow = r.put(0).await;
    let (run, _) = r.start_with(&flow, json!({})).await.unwrap();
    assert_eq!(run.roles["w"].agent, AGENT);
    assert_eq!(run.roles["w"].mode, "auto");
    assert!(run.roles["w"].no_push);
    r.finish().await;
}

#[tokio::test]
async fn a_mirrored_agent_that_is_not_ready_is_refused_like_a_local_one() {
    let r = Rig::new(true).await;
    let flow = r.put(0).await;
    r.away().await;
    for role in [json!({ "agent": AGENT }), json!({})] {
        let e = r.start_with(&flow, role).await.unwrap_err();
        assert_eq!(e.stable_code(), Some(ErrorCode::AgentUnavailable));
        assert_eq!(e.data.as_ref().and_then(|d| d.field.as_deref()), Some("roles.w.agent"));
    }
    r.finish().await;
}

// ---------------------------------------------------------------- 四种情况

/// 镜像源离线不挡本机检查和选分支；恢复时只派发选中的步骤，不重复检查。
#[tokio::test]
async fn a_check_routes_to_a_mirrored_role_and_waits_for_it_only_at_dispatch() {
    let r = Rig::new(true).await;
    let id = uuid::Uuid::new_v4().to_string();
    let mut c = r.td.local_cli_client();
    c.call::<FlowCheck>(
        &r.td,
        anycon_daemon::local_methods::FLOW_CHECK_SET,
        json!({"project":"proj","name":"version","command":["git","--version"]}),
    )
    .await
    .unwrap();
    let flow = json!({"id":id, "name":"Routed", "format":1, "roles":{"w":{}}, "body":[
        {"kind":"check","id":"probe","name":"version"},
        {"kind":"choice","id":"route","branches":[{
            "when":{"all":[{"ref":{"step":"probe","field":"result"},"op":"eq","value":"pass"}]},
            "body":[{"kind":"agent","id":"work","role":"w","prompt":"Read the version",
                     "inputs":[{"ref":{"step":"probe","field":"output"}}]}]
        }]}
    ]});
    c.call::<Flow>(&r.td, methods::FLOW_PUT, json!({"flow":flow})).await.unwrap();
    let (run, _) = r.start(&id).await;
    r.away().await;
    r.release();
    let paused = r.wait_away(&run, "not_ready").await;
    assert_eq!(paused.dispatches, 0);
    assert_eq!(paused.pause.unwrap().node.as_deref(), Some("work"));
    let before = r.execs(&run).await;
    assert_eq!(before.len(), 2);
    assert_eq!(before[0].exec.outputs["result"], "pass");
    assert_eq!(before[1].exec.branch, Some(1));
    r.source.script(says("done"));
    r.back().await;
    assert_eq!(r.wait_done(&run).await.dispatches, 1);
    let after = r.execs(&run).await;
    assert_eq!(after.len(), 3);
    assert_eq!(after[2].exec.node, "work");
    assert!(Rig::sends(&r.source.last_run())[0].contains("git version"));
    r.finish().await;
}

/// 还没有会话：开始这一步时 agent 不是 ready。
#[tokio::test]
async fn not_ready_before_the_step_pauses_without_an_execution_and_resumes_when_the_agent_is_back() {
    let r = Rig::new(true).await;
    let flow = r.put(0).await;
    let (run, todo) = r.start(&flow).await;
    r.away().await;
    r.release();
    let paused = r.wait_away(&run, "not_ready").await;
    let pause = paused.pause.unwrap();
    assert_eq!((pause.node.as_deref(), pause.seq, pause.resume_at_ms), (Some("a"), None, None));
    assert!(r.execs(&run).await.is_empty(), "no execution is created");
    assert_eq!(paused.dispatches, 0, "nothing was dispatched");
    // 没有恢复时间：记「经过」，推送一次
    assert_eq!(
        Rig::waiting_events(&r.history(&todo).await),
        vec![("agent_unavailable".to_string(), Some("a".to_string()))]
    );
    let ok = eventually(T, || async { r.pushes() == 1 }).await;
    assert!(ok, "one push");
    // agent 回来了：自己恢复，重新走启动前检查
    r.source.script(vec![done(TurnDoneReason::Completed)]);
    r.back().await;
    let done = r.wait_done(&run).await;
    assert_eq!(done.dispatches, 1);
    assert_eq!(r.execs(&run).await.len(), 1);
    // 自动恢复：不记 `flow_resumed`，记审计
    assert!(!r.history(&todo).await.iter().any(|e| matches!(e.data, TodoEventData::FlowResumed { .. })));
    assert_eq!(r.audit("flow.resume").await, 1);
    assert_eq!(r.pushes(), 1);
    r.finish().await;
}

/// 一轮当中 A 掉线：会话 `interrupted`，带 `agent_disconnected`。
#[tokio::test]
async fn offline_in_a_turn_pauses_keeps_the_execution_and_resends_the_task_when_the_agent_is_back() {
    let r = Rig::new(false).await;
    r.source.script(working());
    let flow = r.put(0).await;
    let (run, todo) = r.start(&flow).await;
    let sid = r.wait_turn_open(&run).await;
    r.wait_sent().await;
    let first = r.first_message(&run, &sid).await;
    let dir = r.worktree(&run).await;
    std::fs::write(dir.join("half.txt"), "half").unwrap();
    // agent 先变成不可用，再断开这一轮
    r.away().await;
    r.source.set_offline(true, true);
    let paused = r.wait_away(&run, "offline").await;
    let pause = paused.pause.unwrap();
    assert_eq!((pause.node.as_deref(), pause.seq, pause.resume_at_ms), (Some("a"), Some(1), None));
    let execs = r.execs(&run).await;
    assert_eq!(execs.len(), 1, "no new execution");
    assert_eq!(execs[0].exec.status, FlowExecStatus::Running);
    assert_eq!(execs[0].exec.session_id.as_deref(), Some(sid.as_str()), "no new session");
    assert_eq!((execs[0].exec.attempt, execs[0].limit_hits, paused.dispatches), (1, 1, 1));
    assert!(dir.join("half.txt").is_file(), "the worktree is not reset");
    assert_eq!(
        Rig::waiting_events(&r.history(&todo).await),
        vec![("agent_unavailable".to_string(), Some("a".to_string()))]
    );
    // 又来了几次叫醒，每次都等 pass 做完：不重复暂停、不重复计数
    for _ in 0..3 {
        r.wake_and_wait(&run).await;
    }
    assert_eq!(r.execs(&run).await[0].limit_hits, 1);
    assert_eq!(r.audit("flow.pause").await, 1, "paused once");

    r.source.set_offline(false, false);
    r.source.script(vec![done(TurnDoneReason::Completed)]);
    r.back().await;
    let done = r.wait_done(&run).await;
    assert_eq!(done.dispatches, 1);
    assert_eq!(r.execs(&run).await.len(), 1);
    // 发的是带任务的那条：两句固定的话、空行、原来的第一条消息；A 只收到一次
    assert_eq!(r.resume_message(&run, &sid, 1).await, Some(format!("{PREAMBLE}\n\n{first}")));
    let sends = Rig::sends(&r.source.last_run());
    assert_eq!(sends.len(), 1);
    assert!(sends[0].contains(PREAMBLE) && sends[0].contains("STEP:a do it"));
    let mid = resume_message_id(&run, 1, 1);
    assert_eq!(r.td.ctx.store.turn_of_message(&sid, &mid).await.unwrap(), Some(2));
    assert!(dir.join("half.txt").is_file());
    assert!(!r.history(&todo).await.iter().any(|e| matches!(e.data, TodoEventData::FlowResumed { .. })));
    r.finish().await;
}

/// 人恢复和 agent 回来同时发生：任务只发一次。
#[tokio::test]
async fn resume_triggered_by_a_person_and_by_the_agent_at_once_sends_the_task_once() {
    let r = Rig::new(false).await;
    r.source.script(working());
    let flow = r.put(0).await;
    let (run, _) = r.start(&flow).await;
    let sid = r.wait_turn_open(&run).await;
    r.wait_sent().await;
    r.away().await;
    r.source.set_offline(true, true);
    r.wait_away(&run, "offline").await;
    r.source.set_offline(false, false);
    r.source.script(vec![done(TurnDoneReason::Completed)]);
    let (by_person, ()) = tokio::join!(r.resume(&run), r.back());
    // 两个触发里只有一个能把运行从暂停放回去：另一个不是 `not_paused`，就是在放回去之后什么都没做
    if let Err(e) = by_person {
        assert_eq!(e.data.as_ref().and_then(|d| d.reason.as_deref()), Some("not_paused"));
    }
    r.wait_done(&run).await;
    r.td.ctx.sessions.flow_signal().wake(&run);
    r.td.ctx.agents.probe(AGENT, true).await;
    let user_messages: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM events WHERE session_id = ? AND kind = 'user_message'")
            .bind(&sid)
            .fetch_one(r.td.ctx.store.pool())
            .await
            .unwrap();
    assert_eq!(user_messages, 2, "the first message and one resume message");
    assert_eq!(Rig::sends(&r.source.last_run()).len(), 1);
    assert_eq!(r.execs(&run).await[0].limit_hits, 1);
    r.finish().await;
}

/// 掉线的时候 agent 其实已经回来了：不暂停，直接重发，计一次。
#[tokio::test]
async fn offline_found_while_the_agent_is_ready_again_resends_at_once_and_counts_one_hit() {
    let r = Rig::new(false).await;
    r.source.script(working());
    let flow = r.put(0).await;
    let (run, todo) = r.start(&flow).await;
    let sid = r.wait_turn_open(&run).await;
    r.wait_sent().await;
    let first = r.first_message(&run, &sid).await;
    r.source.script(vec![done(TurnDoneReason::Completed)]);
    r.source.set_offline(true, true);
    r.source.set_offline(false, false);
    let done = r.wait_done(&run).await;
    assert_eq!(done.dispatches, 1);
    let execs = r.execs(&run).await;
    assert_eq!((execs.len(), execs[0].limit_hits), (1, 1));
    assert_eq!(r.resume_message(&run, &sid, 1).await, Some(format!("{PREAMBLE}\n\n{first}")));
    assert_eq!(Rig::sends(&r.source.last_run()).len(), 1, "A received the task once");
    assert_eq!(r.td.ctx.store.turn_of_message(&sid, &resume_message_id(&run, 1, 1)).await.unwrap(), Some(2));
    assert!(Rig::waiting_events(&r.history(&todo).await).is_empty(), "it never paused");
    assert_eq!(r.audit("flow.pause").await, 0);
    r.finish().await;
}

/// A 拒绝了拉起：会话 `error` / `agent_request_rejected`，按限额的间隔自己再试。
#[tokio::test]
async fn refused_pauses_on_the_ladder_resumes_by_the_timer_and_runs_the_task() {
    let r = Rig::new(false).await;
    r.trust_on().await;
    r.source.refuse_review(true);
    let flow = r.put(0).await;
    let (run, todo) = r.start(&flow).await;
    let clock = r.td.ctx.judge.clock();
    let mut at = 0;
    for (hit, minutes) in [(1u32, 5u64), (2, 15), (3, 60)] {
        let before = clock.now();
        let paused = r.wait_away(&run, "refused").await;
        let pause = paused.pause.unwrap();
        at = pause.resume_at_ms.expect("a resume time");
        assert!(at >= before + minutes * 60_000 && at <= clock.now() + minutes * 60_000, "hit {hit}: {at}");
        let execs = r.execs(&run).await;
        assert_eq!((execs.len(), execs[0].exec.status, execs[0].limit_hits), (1, FlowExecStatus::Running, hit));
        assert_eq!(paused.dispatches, 1, "no dispatch is counted");
        clock.set(at);
        r.wait_run(&run, "the timer resumed it", |r, e| {
            r.pause.as_ref().is_none_or(|p| p.resume_at_ms != Some(at)) && e[0].limit_hits > hit
        })
        .await;
    }
    // 第 4 次：间隔用完，不再自己恢复；记「经过」并推送一次
    let paused = r.wait_away(&run, "refused").await;
    assert_eq!(paused.pause.as_ref().unwrap().resume_at_ms, None);
    assert_eq!(r.execs(&run).await[0].limit_hits, 4);
    assert_eq!(
        Rig::waiting_events(&r.history(&todo).await),
        vec![("agent_unavailable".to_string(), Some("a".to_string()))]
    );
    let ok = eventually(T, || async { r.pushes() == 1 }).await;
    assert!(ok, "pushed once, only when the ladder ran out");
    assert!(at > 0);
    // 人恢复：A 这回收下了
    r.source.refuse_review(false);
    r.source.script(vec![done(TurnDoneReason::Completed)]);
    r.resume(&run).await.unwrap();
    let done = r.wait_done(&run).await;
    assert_eq!(done.dispatches, 1);
    // A 一次都没收到过第一条消息：拿到的就是带任务的那一条
    let sid = r.execs(&run).await[0].exec.session_id.clone().unwrap();
    let first = r.first_message(&run, &sid).await;
    assert_eq!(r.resume_message(&run, &sid, 4).await, Some(format!("{PREAMBLE}\n\n{first}")));
    let sends = Rig::sends(&r.source.last_run());
    assert_eq!(sends.len(), 1, "A never saw the first message, only the task with the notice");
    assert!(sends[0].contains(PREAMBLE));
    assert!(r.history(&todo).await.iter().any(|e| matches!(e.data, TodoEventData::FlowResumed { .. })));
    r.finish().await;
}

/// 拒绝之后 daemon 重启：重启之后没有拒绝时记下的信息，登记等待用当时的信息，所以重启当中的变化不会让它马上恢复；之后再变才恢复。
#[tokio::test]
async fn a_change_of_the_agent_before_the_refused_wait_is_registered_does_not_resume_but_a_later_one_does() {
    let mut r = Rig::new(false).await;
    r.trust_on().await;
    r.source.refuse_review(true);
    let flow = r.put(0).await;
    let (run, _) = r.start(&flow).await;
    r.wait_away(&run, "refused").await;
    // 之后的 pass 都挡住：重启之后、登记等待之前 agent 的信息变了
    r.td.set_flow_boot(FlowBoot { no_passes: true, pass: None });
    r.td.restart().await;
    r.source.refuse_review(false);
    r.source.script(vec![done(TurnDoneReason::Completed)]);
    r.source.agents.lock().unwrap()[0].version = Some("2.0".into());
    r.probe_until("the version changed", |i| i.version.as_deref() == Some("2.0")).await;
    r.release();
    r.wake_and_wait(&run).await;
    let still = r.run(&run).await;
    assert_eq!(still.status, FlowRunStatus::Paused, "the change before registration is not a reason to resume");
    assert_eq!(r.execs(&run).await[0].limit_hits, 1);
    // 登记之后再变：恢复
    r.source.agents.lock().unwrap()[0].version = Some("3.0".into());
    r.probe_until("the version changed again", |i| i.version.as_deref() == Some("3.0")).await;
    r.wait_done(&run).await;
    r.td.shutdown().await;
}

#[tokio::test]
async fn refused_also_resumes_at_once_when_the_agent_changes() {
    let r = Rig::new(false).await;
    r.trust_on().await;
    r.source.refuse_review(true);
    let flow = r.put(0).await;
    let (run, todo) = r.start(&flow).await;
    let paused = r.wait_away(&run, "refused").await;
    assert!(paused.pause.unwrap().resume_at_ms.is_some());
    // 带恢复时间的：不记不推
    assert!(Rig::waiting_events(&r.history(&todo).await).is_empty());
    assert_eq!(r.pushes(), 0);
    // A 改了范围、解除了暂停：agent 的信息变了
    r.source.refuse_review(false);
    r.source.script(vec![done(TurnDoneReason::Completed)]);
    r.source.agents.lock().unwrap()[0].version = Some("2.0".into());
    r.probe_until("the version changed", |i| i.version.as_deref() == Some("2.0")).await;
    let done = r.wait_done(&run).await;
    assert_eq!(done.dispatches, 1);
    assert_eq!(r.audit("flow.resume").await, 1);
    r.finish().await;
}

/// 往已有的会话里发消息时 agent 不是 ready：人恢复得太早，再次暂停，仍是 `not_ready`。
#[tokio::test]
async fn resuming_while_the_agent_is_still_away_pauses_again_as_not_ready_and_then_recovers() {
    let r = Rig::new(false).await;
    r.trust_on().await;
    r.source.refuse_review(true);
    let flow = r.put(0).await;
    let (run, _) = r.start(&flow).await;
    r.wait_away(&run, "refused").await;
    let sid = r.execs(&run).await[0].exec.session_id.clone().unwrap();
    // agent 状态变化会自动恢复 `refused`，先挡住调度，让人的恢复先提交。
    r.hold_passes().await;
    r.away().await;
    r.resume(&run).await.unwrap();
    r.release();
    let paused = r.wait_away(&run, "not_ready").await;
    let pause = paused.pause.unwrap();
    assert_eq!((pause.seq, pause.resume_at_ms), (Some(1), None));
    let execs = r.execs(&run).await;
    assert_eq!((execs.len(), execs[0].exec.status), (1, FlowExecStatus::Running));
    assert_eq!(execs[0].exec.session_id.as_deref(), Some(sid.as_str()));
    assert_eq!(paused.dispatches, 1);
    // 回来之后自己恢复，会话还是同一个
    r.source.refuse_review(false);
    r.source.script(vec![done(TurnDoneReason::Completed)]);
    r.back().await;
    let done = r.wait_done(&run).await;
    assert_eq!(done.dispatches, 1);
    assert_eq!(r.execs(&run).await[0].exec.session_id.as_deref(), Some(sid.as_str()));
    r.finish().await;
}

// ---------------------------------------------------------------- 上限、人、重启

/// 暂停之后计数被直接设成上限：agent 回来、叫醒、再探测都不会让它自己恢复，人仍然可以。
#[tokio::test]
async fn after_ten_hits_nothing_resumes_by_itself_but_a_person_still_can() {
    let r = Rig::new(false).await;
    r.source.script(working());
    let flow = r.put(0).await;
    let (run, _) = r.start(&flow).await;
    r.wait_turn_open(&run).await;
    r.wait_sent().await;
    r.away().await;
    r.source.set_offline(true, true);
    r.wait_away(&run, "offline").await;
    r.set_hits(&run, 10).await;
    r.source.set_offline(false, false);
    r.source.script(vec![done(TurnDoneReason::Completed)]);
    r.back().await;
    // 几次 agent 变化、几次叫醒之后仍然停着
    for _ in 0..3 {
        r.td.ctx.agents.probe(AGENT, true).await;
        r.wake_and_wait(&run).await;
    }
    let run_now = r.run(&run).await;
    assert_eq!(run_now.status, FlowRunStatus::Paused);
    assert_eq!(run_now.pause.as_ref().map(|p| p.reason), Some(FlowPauseReason::AgentUnavailable));
    assert_eq!(r.execs(&run).await[0].limit_hits, 10);
    // 人可以随时恢复
    r.resume(&run).await.unwrap();
    let done = r.wait_done(&run).await;
    assert_eq!(done.dispatches, 1);
    r.finish().await;
}

/// 计数是靠直接恢复到的上限：发现掉线的时候 agent 已经回来了，可是已经计满，照常暂停而不是直接恢复。
#[tokio::test]
async fn the_cap_reached_through_direct_recovery_pauses_instead_of_recovering() {
    let r = Rig::new(false).await;
    r.source.script(working());
    let flow = r.put(0).await;
    let (run, _) = r.start(&flow).await;
    let sid = r.wait_turn_open(&run).await;
    r.wait_sent().await;
    r.set_hits(&run, 10).await;
    // 改次数之前读的那一遍 pass 要先做完：否则它拿着旧的次数看到掉线，按没到上限直接恢复
    r.td.ctx.flows.wait_idle().await;
    r.source.script(vec![done(TurnDoneReason::Completed)]);
    r.source.set_offline(true, true);
    r.source.set_offline(false, false);
    // agent 一直是 ready 的
    let paused = r.wait_away(&run, "offline").await;
    assert_eq!(paused.pause.as_ref().and_then(|p| p.resume_at_ms), None);
    assert_eq!(r.execs(&run).await[0].limit_hits, 11, "the pause counts once");
    assert!(r.resume_message(&run, &sid, 11).await.is_none() && r.resume_message(&run, &sid, 10).await.is_none());
    for _ in 0..3 {
        r.td.ctx.agents.probe(AGENT, true).await;
        r.wake_and_wait(&run).await;
    }
    assert_eq!(r.run(&run).await.status, FlowRunStatus::Paused);
    assert_eq!(r.execs(&run).await[0].limit_hits, 11);
    assert_eq!(r.user_messages(&sid).await, 1, "nothing was re-sent");
    r.resume(&run).await.unwrap();
    r.wait_done(&run).await;
    r.finish().await;
}

#[tokio::test]
async fn a_run_paused_by_a_person_does_nothing_about_an_absent_agent_until_resumed() {
    let r = Rig::new(false).await;
    r.source.script(working());
    let flow = r.put(0).await;
    let (run, _) = r.start(&flow).await;
    r.wait_turn_open(&run).await;
    r.wait_sent().await;
    let _: FlowRun = r.td.local_cli_client().call(&r.td, methods::FLOW_RUN_PAUSE, json!({ "id": run })).await.unwrap();
    r.away().await;
    r.source.set_offline(true, true);
    // 会话被打断了，但运行是人暂停的：什么都不发、不换原因、不计数
    let ok = eventually(T, || async {
        let sid = r.execs(&run).await[0].exec.session_id.clone().unwrap();
        r.td.ctx.sessions.flow_view(&sid).await.is_some_and(|v| v.status == SessionStatus::Interrupted)
    })
    .await;
    assert!(ok, "the session was interrupted");
    for _ in 0..3 {
        r.wake_and_wait(&run).await;
    }
    let paused = r.run(&run).await;
    assert_eq!(paused.pause.as_ref().map(|p| p.reason), Some(FlowPauseReason::User));
    assert_eq!(r.execs(&run).await[0].limit_hits, 0);
    assert_eq!(r.execs(&run).await[0].exec.status, FlowExecStatus::Running);
    assert_eq!(r.audit("flow.pause").await, 1, "only the person's pause");
    // 人恢复，agent 还没回来：这时才按 agent 不可用处理
    r.resume(&run).await.unwrap();
    let again = r.wait_away(&run, "offline").await;
    assert_eq!(again.pause.as_ref().and_then(|p| p.seq), Some(1));
    assert_eq!(r.execs(&run).await[0].limit_hits, 1);
    r.finish().await;
}

#[tokio::test]
async fn a_daemon_restart_during_a_mirrored_turn_is_still_a_failed_attempt_called_interrupted() {
    let mut r = Rig::new(false).await;
    r.source.script(working());
    let flow = r.put(0).await;
    let (run, _) = r.start(&flow).await;
    r.wait_turn_open(&run).await;
    r.wait_sent().await;
    r.source.script(vec![done(TurnDoneReason::Completed)]);
    r.td.restart().await;
    // 没有 A 不在的提示：按 `interrupted` 失败，每个位置上第一次不占次数，重来
    let done = r.wait_done(&run).await;
    let execs = r.execs(&run).await;
    assert_eq!(execs.len(), 2);
    assert_eq!(execs[0].exec.error.as_ref().map(|e| e.code.as_str()), Some("interrupted"));
    assert_eq!((execs[1].exec.status, execs[1].exec.attempt), (FlowExecStatus::Ok, 2));
    assert_eq!(done.dispatches, 2);
    assert_eq!(r.audit("flow.pause").await, 0, "it never paused for the agent");
    r.td.shutdown().await;
}

// ---------------------------------------------------------------- 空闲时掉线、补要的消息换一代

/// 一轮结束了、收尾还没做的时候 A 掉线：会话 `interrupted`，但这一步其实做完了，照常收尾，不重置、不开新会话。
#[tokio::test]
async fn a_disconnect_while_idle_after_a_completed_turn_still_closes_the_step_out() {
    let r = Rig::new(false).await;
    r.source.script(working());
    let flow = r.put(0).await;
    let (run, todo) = r.start(&flow).await;
    let sid = r.wait_turn_open(&run).await;
    r.wait_sent().await;
    let dir = r.worktree(&run).await;
    std::fs::write(dir.join("done.txt"), "work").unwrap();
    r.hold_passes().await;
    let turn = r.source.last_run().last_user_turn();
    r.source.last_run().push(turn_done(TurnId::User(turn), TurnDoneReason::Completed));
    r.wait_turn_ended(&sid).await;
    r.away().await;
    r.source.set_offline(true, true);
    r.wait_interrupted(&sid).await;
    r.release();
    r.td.ctx.sessions.flow_signal().wake(&run);
    let done = r.wait_done(&run).await;
    assert_eq!(done.dispatches, 1);
    let execs = r.execs(&run).await;
    assert_eq!((execs.len(), execs[0].exec.status), (1, FlowExecStatus::Ok));
    assert_eq!(execs[0].exec.session_id.as_deref(), Some(sid.as_str()), "the same session");
    let sha = execs[0].exec.output_sha.clone().expect("an output sha");
    assert_ne!(Some(&sha), execs[0].exec.input_sha.as_ref(), "a commit was made on top of the input");
    let tree = r.td.git(&dir, &["ls-tree", "--name-only", &sha]);
    assert!(tree.lines().any(|f| f == "done.txt"), "the file is in the committed tree: {tree}");
    assert!(dir.join("done.txt").is_file(), "the worktree was not reset");
    assert_eq!(r.audit("flow.pause").await, 0);
    assert_eq!(execs[0].limit_hits, 0);
    assert_eq!(r.user_messages(&sid).await, 1, "the task was not sent again");
    assert!(Rig::waiting_events(&r.history(&todo).await).is_empty());
    r.finish().await;
}

/// 限额暂停着的时候 A 在会话空闲时掉线：恢复时按「A 不在」处理，把任务再发一遍，不算一次失败。
#[tokio::test]
async fn a_usage_limit_pause_whose_idle_session_is_disconnected_resumes_as_away() {
    let r = Rig::new(false).await;
    r.source.script(limit());
    let flow = r.put(0).await;
    let (run, _) = r.start(&flow).await;
    let paused = r
        .wait_run(&run, "usage_limit", |r, _| r.pause.as_ref().is_some_and(|p| p.reason == FlowPauseReason::UsageLimit))
        .await;
    assert_eq!(paused.status, FlowRunStatus::Paused);
    let sid = r.execs(&run).await[0].exec.session_id.clone().unwrap();
    let first = r.first_message(&run, &sid).await;
    assert_eq!(r.execs(&run).await[0].limit_hits, 1);
    // A 在空闲时掉线，之后回来
    r.source.set_offline(true, true);
    r.wait_interrupted(&sid).await;
    r.source.set_offline(false, false);
    r.probe_until("ready", |i| i.status == AgentStatus::Ready).await;
    r.source.script(vec![done(TurnDoneReason::Completed)]);
    r.resume(&run).await.unwrap();
    let done = r.wait_done(&run).await;
    assert_eq!(done.dispatches, 1);
    let execs = r.execs(&run).await;
    assert_eq!((execs.len(), execs[0].exec.status), (1, FlowExecStatus::Ok), "not a failed attempt");
    assert_eq!(execs[0].exec.session_id.as_deref(), Some(sid.as_str()));
    // 发的是「任务再发一遍」，不是续做的消息
    assert_eq!(r.resume_message(&run, &sid, 1).await, Some(format!("{PREAMBLE}\n\n{first}")));
    assert_eq!(execs[0].limit_hits, 1, "the limit counted once and the person's resume does not count");
    r.finish().await;
}

/// 补要的消息在 A 掉线时被打断：恢复之后输出还是不合格，第二次补要真的发出去（新的消息、新的一轮），之后合格就完成。
#[tokio::test]
async fn a_re_ask_cut_off_by_a_disconnect_is_asked_again_with_a_new_message_after_the_resume() {
    let r = Rig::new(false).await;
    let (run, sid) = bad_output_then_cut_off_during_the_re_ask(&r).await;
    r.source.script(says("still no block"));
    r.source.script(says(GOOD));
    r.back().await;
    let done = r.wait_done(&run).await;
    assert_eq!(done.dispatches, 1);
    let execs = r.execs(&run).await;
    assert_eq!((execs.len(), execs[0].exec.status), (1, FlowExecStatus::Ok));
    assert_eq!(execs[0].exec.outputs.get("verdict"), Some(&json!("pass")));
    assert_eq!(execs[0].limit_hits, 1, "one pause, counted once");
    let second = reask_message_id_gen(&run, 1, 1);
    assert!(r.td.ctx.store.find_user_message(&sid, &second).await.unwrap().is_some(), "the second re-ask is stored");
    assert_eq!(r.td.ctx.store.turn_of_message(&sid, &second).await.unwrap(), Some(4), "and opened its own turn");
    assert_eq!(r.user_messages(&sid).await, 4, "first message, re-ask, resume message, second re-ask");
    assert_eq!(r.turns(&sid).await, 4);
    r.finish().await;
}

/// 第二次补要之后还是不合格：`bad_output`，不再补第三次。
#[tokio::test]
async fn after_the_second_re_ask_bad_output_still_fails_the_step() {
    let r = Rig::new(false).await;
    let (run, sid) = bad_output_then_cut_off_during_the_re_ask(&r).await;
    r.source.script(says("still no block"));
    r.source.script(says("again no block"));
    r.back().await;
    let paused = r
        .wait_run(&run, "bad_output", |r, _| r.pause.as_ref().is_some_and(|p| p.reason == FlowPauseReason::BadOutput))
        .await;
    assert_eq!(paused.status, FlowRunStatus::Paused);
    let execs = r.execs(&run).await;
    assert_eq!(execs[0].exec.status, FlowExecStatus::Failed);
    assert_eq!(execs[0].exec.error.as_ref().map(|e| e.code.as_str()), Some("bad_output"));
    assert_eq!(r.user_messages(&sid).await, 4, "no third re-ask");
    assert_eq!(r.turns(&sid).await, 4);
    r.finish().await;
}

/// 第一步答得不合格 → 补要 → A 在补要的那一轮里掉线，运行暂停 `offline`。返回运行 id 和会话 id；调用方排好之后的脚本再让 agent 回来。
async fn bad_output_then_cut_off_during_the_re_ask(r: &Rig) -> (String, String) {
    r.source.script(says("no block here"));
    r.source.script(working());
    let flow = r.put_with_output().await;
    let (run, _) = r.start(&flow).await;
    r.wait_run(&run, "a session", |_, e| e.first().is_some_and(|e| e.exec.session_id.is_some())).await;
    let sid = r.execs(&run).await[0].exec.session_id.clone().unwrap();
    // 补要的那一轮开着，A 收到了
    r.wait_turns(&sid, 2).await;
    r.wait_sends(2).await;
    r.away().await;
    r.source.set_offline(true, true);
    r.wait_away(&run, "offline").await;
    let execs = r.execs(&run).await;
    assert_eq!((execs[0].limit_hits, execs[0].reprompted), (1, true));
    (run, sid)
}

// ---------------------------------------------------------------- 开会话那一刻、重发、重启

/// 执行建好之后、开会话的那一刻 agent 变得不可用：执行留着（没有会话），运行暂停 `not_ready`；恢复时用原来那条消息的 id 开会话。
#[tokio::test]
async fn opening_the_session_failing_as_unavailable_leaves_the_execution_and_resumes_with_the_original_message() {
    let r = Rig::new(false).await;
    let gate = Arc::new(anycon_daemon::flows::sched::AnnounceGate::default());
    r.td.ctx.flows.hooks.gates.lock().unwrap().insert("before_dispatch_lock".into(), gate.clone());
    let flow = r.put(0).await;
    let (run, _) = r.start(&flow).await;
    tokio::time::timeout(T, gate.entered.notified()).await.expect("the pass reached the gate");
    // 启动前的检查都过了，这时 agent 不可用了
    r.away().await;
    gate.release.notify_one();
    let paused = r.wait_away(&run, "not_ready").await;
    let pause = paused.pause.unwrap();
    assert_eq!(pause.seq, Some(1));
    let execs = r.execs(&run).await;
    assert_eq!(
        (execs.len(), execs[0].exec.status, execs[0].exec.session_id.clone()),
        (1, FlowExecStatus::Running, None)
    );
    assert_eq!((paused.dispatches, execs[0].limit_hits), (1, 1), "the dispatch was already counted");
    r.source.script(vec![done(TurnDoneReason::Completed)]);
    r.back().await;
    let done = r.wait_done(&run).await;
    assert_eq!(done.dispatches, 1);
    let execs = r.execs(&run).await;
    assert_eq!(execs.len(), 1);
    let sid = execs[0].exec.session_id.clone().unwrap();
    let first = r.td.ctx.store.user_message_first(&sid, &exec_message_id(&run, 1)).await.unwrap();
    assert!(first.is_some_and(|(c, _)| c.contains("STEP:a do it")), "the session opened with the original message id");
    assert_eq!(r.user_messages(&sid).await, 1);
    r.finish().await;
}

/// 恢复的消息收下了、却没有哪一轮是它开的（积压在关停时不保留）：当成新的一次恢复，用下一个 id 再发，计一次。
#[tokio::test]
async fn a_resume_message_that_never_opened_a_turn_is_sent_again_under_the_next_id() {
    let mut r = Rig::new(false).await;
    r.source.script(working());
    let flow = r.put(0).await;
    let (run, _) = r.start(&flow).await;
    let sid = r.wait_turn_open(&run).await;
    r.wait_sent().await;
    let first = r.first_message(&run, &sid).await;
    r.away().await;
    r.source.set_offline(true, true);
    r.wait_away(&run, "offline").await;
    // worktree 被占着：恢复的消息收下了，可是排在积压里，没有开出轮次
    let row = r.td.ctx.store.get_worktree(&r.run(&run).await.worktree.unwrap().id).await.unwrap().unwrap();
    let cell = r.td.ctx.sessions.wt_cell(row);
    assert!(r.td.ctx.sessions.wt_begin_git(&cell, anycon_daemon::sessions::WtBusy::Committing));
    r.source.set_offline(false, false);
    r.back().await;
    let stored = eventually(T, || async { r.resume_message(&run, &sid, 1).await.is_some() }).await;
    assert!(stored, "the first resume message was accepted");
    assert!(r.td.ctx.store.turn_of_message(&sid, &resume_message_id(&run, 1, 1)).await.unwrap().is_none());
    r.td.ctx.flows.wait_idle().await;
    // 重启：积压里的消息没有保留
    r.source.script(vec![done(TurnDoneReason::Completed)]);
    r.td.restart().await;
    let done = r.wait_done(&run).await;
    assert_eq!(done.dispatches, 1);
    let execs = r.execs(&run).await;
    assert_eq!((execs.len(), execs[0].exec.status, execs[0].limit_hits), (1, FlowExecStatus::Ok, 2));
    assert_eq!(r.resume_message(&run, &sid, 2).await, Some(format!("{PREAMBLE}\n\n{first}")));
    assert!(r.td.ctx.store.turn_of_message(&sid, &resume_message_id(&run, 1, 2)).await.unwrap().is_some());
    r.td.shutdown().await;
}

/// 暂停着 `offline` 时 daemon 重启：运行仍停着，agent 回来之后自己恢复。
#[tokio::test]
async fn a_daemon_restart_while_paused_offline_keeps_the_pause_and_resumes_when_the_agent_is_back() {
    let mut r = Rig::new(false).await;
    r.source.script(working());
    let flow = r.put(0).await;
    let (run, _) = r.start(&flow).await;
    r.wait_turn_open(&run).await;
    r.wait_sent().await;
    r.away().await;
    r.source.set_offline(true, true);
    r.wait_away(&run, "offline").await;
    r.td.restart().await;
    // 恢复信号带来的 pass 做完之后仍然停着
    r.wake_and_wait(&run).await;
    let still = r.run(&run).await;
    assert_eq!(still.status, FlowRunStatus::Paused);
    assert_eq!(still.pause.as_ref().and_then(|p| p.detail.as_deref()), Some("offline"));
    assert_eq!(r.execs(&run).await[0].limit_hits, 1);
    r.source.script(vec![done(TurnDoneReason::Completed)]);
    r.back().await;
    let done = r.wait_done(&run).await;
    assert_eq!(done.dispatches, 1);
    assert_eq!(r.execs(&run).await.len(), 1);
    r.td.shutdown().await;
}

/// 暂停着 `not_ready`（还没有执行）时 daemon 重启：运行仍停着，agent 回来之后靠调度每一遍开头的那一眼接上。
#[tokio::test]
async fn a_daemon_restart_while_paused_not_ready_keeps_the_pause_and_resumes_when_the_agent_is_back() {
    let mut r = Rig::new(true).await;
    let flow = r.put(0).await;
    let (run, _) = r.start(&flow).await;
    r.away().await;
    r.release();
    r.wait_away(&run, "not_ready").await;
    r.td.restart().await;
    r.release();
    r.wake_and_wait(&run).await;
    let still = r.run(&run).await;
    assert_eq!(still.status, FlowRunStatus::Paused);
    assert_eq!(still.pause.as_ref().and_then(|p| p.detail.as_deref()), Some("not_ready"));
    assert!(r.execs(&run).await.is_empty());
    r.source.script(vec![done(TurnDoneReason::Completed)]);
    r.back().await;
    let done = r.wait_done(&run).await;
    assert_eq!(done.dispatches, 1);
    r.td.shutdown().await;
}

/// 补要的消息发不出去（会话没有进程可用、这时 agent 不是 ready）：不让这一步失败，暂停 `not_ready`；回来之后换一代 id 再补要。
#[tokio::test]
async fn a_re_ask_rejected_as_unavailable_pauses_not_ready_instead_of_failing_the_step() {
    let r = Rig::new(false).await;
    r.source.script(working());
    let flow = r.put_with_output().await;
    let (run, _) = r.start(&flow).await;
    let sid = r.wait_turn_open(&run).await;
    r.wait_sent().await;
    r.hold_passes().await;
    let turn = r.source.last_run().last_user_turn();
    r.source.last_run().push(turn_done(TurnId::User(turn), TurnDoneReason::Completed));
    r.wait_turn_ended(&sid).await;
    // 会话空闲时 A 掉线：这一步做完了，可是输出不合格，补要的消息要发进一个没有进程的会话
    r.away().await;
    r.source.set_offline(true, true);
    r.wait_interrupted(&sid).await;
    r.release();
    r.td.ctx.sessions.flow_signal().wake(&run);
    let paused = r.wait_away(&run, "not_ready").await;
    assert_eq!(paused.pause.as_ref().and_then(|p| p.seq), Some(1));
    let execs = r.execs(&run).await;
    assert_eq!((execs[0].exec.status, execs[0].limit_hits), (FlowExecStatus::Running, 1));
    assert_eq!(execs.len(), 1);
    r.source.script(says(GOOD));
    r.back().await;
    let done = r.wait_done(&run).await;
    assert_eq!(done.dispatches, 1);
    let execs = r.execs(&run).await;
    assert_eq!(execs[0].exec.outputs.get("verdict"), Some(&json!("pass")));
    assert_eq!(execs[0].exec.session_id.as_deref(), Some(sid.as_str()));
    r.finish().await;
}

/// 续做的消息发不出去（会话没有进程可用、这时 agent 不是 ready）：同上，暂停 `not_ready`，回来之后续做。
#[tokio::test]
async fn a_continue_message_rejected_as_unavailable_pauses_not_ready_instead_of_failing_the_step() {
    let mut r = Rig::new(false).await;
    r.source.script(limit());
    let flow = r.put(0).await;
    let (run, _) = r.start(&flow).await;
    r.wait_run(&run, "usage_limit", |r, _| r.pause.as_ref().is_some_and(|p| p.reason == FlowPauseReason::UsageLimit))
        .await;
    let sid = r.execs(&run).await[0].exec.session_id.clone().unwrap();
    // daemon 重启之后会话没有进程了，而 A 还不在
    r.away().await;
    r.td.restart().await;
    r.resume(&run).await.unwrap();
    let paused = r.wait_away(&run, "not_ready").await;
    assert_eq!(paused.pause.as_ref().and_then(|p| p.seq), Some(1));
    let execs = r.execs(&run).await;
    assert_eq!((execs[0].exec.status, execs[0].limit_hits), (FlowExecStatus::Running, 2));
    r.source.script(vec![done(TurnDoneReason::Completed)]);
    r.back().await;
    let done = r.wait_done(&run).await;
    assert_eq!(done.dispatches, 1);
    assert_eq!(r.execs(&run).await[0].exec.session_id.as_deref(), Some(sid.as_str()));
    r.finish().await;
}

// ---------------------------------------------------------------- 信任被关掉

#[tokio::test]
async fn trust_switched_off_mid_run_fails_the_next_step_with_invalid_settings() {
    let r = Rig::new(true).await;
    r.trust_on().await;
    let flow = r.put(0).await;
    let (run, _) = r.start(&flow).await;
    assert_eq!(r.run(&run).await.roles["w"].mode, "auto");
    // 运行开始之后、第一步启动之前，信任被关掉：`auto` 不在列表里了
    r.source.set_trust(false);
    r.probe_until("auto is gone", |i| !i.modes.iter().any(|m| m.id == "auto")).await;
    r.release();
    let paused = r.wait_run(&run, "paused on error", |r, _| r.status == FlowRunStatus::Paused).await;
    let pause = paused.pause.unwrap();
    assert_eq!(pause.reason, FlowPauseReason::Error);
    assert_eq!(pause.detail.as_deref(), Some("invalid_settings"));
    r.finish().await;
}
