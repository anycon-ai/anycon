//! 流程执行器（docs/spec/daemon.md § 30.7–§ 30.11）：真调度器、真 `git`、假 agent 的编排器（`FakeAdapter::set_responder`）。
//! 步骤用 `flow.put` 存的小流程，或者 `builtin:plan-build-review`；不联网。

mod common;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anycon_daemon::clients::Caller;
use anycon_daemon::flows::engine::{continue_message_id, exec_message_id, reask_message_id};
use anycon_daemon::flows::exec::{self, Next, RunCache};
use anycon_daemon::flows::run_store::{ExecRow, FlowExecKind};
use anycon_daemon::flows::sched::{FlowBoot, PassFn, PassFuture};
use anycon_daemon::notify::testing::Recorder;
use anycon_daemon::testutil::{eventually, FakeReply, FakeRequest, TestClient, TestDaemon};
use anycon_protocol::*;
use common::wt::*;
use serde_json::{json, Value};

const BUILTIN: &str = "builtin:plan-build-review";

fn roles_builtin() -> Value {
    json!({ "planner": { "no_push": false }, "coder": { "no_push": false }, "reviewer": { "no_push": false } })
}

/// 按步骤编排：`(步骤, 这个步骤第几次被问, 请求) → 回复`。步骤从消息里的 `STEP:<id>` 认；补要的消息是 `reask`；
/// 内置模板按角色的说明认（`plan` / `build` / `review` / `wrap`）。
fn step_of(content: &str) -> String {
    if let Some(i) = content.find("STEP:") {
        return content[i + 5..].split_whitespace().next().unwrap_or("").to_string();
    }
    if content.contains("did not end with a valid anycon-output block") {
        return "reask".into();
    }
    for (marker, name) in [
        ("You are the planner. Read", "plan"),
        ("You are the coder", "build"),
        ("You are the reviewer", "review"),
        ("doing the final check", "wrap"),
    ] {
        if content.contains(marker) {
            return name.into();
        }
    }
    if content.contains("Continue the task from where you stopped") {
        return "continue".into();
    }
    "other".into()
}

fn install(
    td: &TestDaemon,
    script: impl Fn(&str, usize, &FakeRequest) -> FakeReply + Send + Sync + 'static,
) -> Arc<Mutex<HashMap<String, usize>>> {
    install_opt(td, move |step, n, req| Some(script(step, n, req)))
}

/// 同 [`install`]，脚本可以不回复（`None` 按关键词：消息里有 `hold` 的 turn 一直等到 `HandleLog::release()`）。
fn install_opt(
    td: &TestDaemon,
    script: impl Fn(&str, usize, &FakeRequest) -> Option<FakeReply> + Send + Sync + 'static,
) -> Arc<Mutex<HashMap<String, usize>>> {
    let counts: Arc<Mutex<HashMap<String, usize>>> = Arc::default();
    let seen = counts.clone();
    td.fake.set_responder(Some(Arc::new(move |req: &FakeRequest| {
        let step = step_of(&req.content);
        let n = {
            let mut m = seen.lock().unwrap();
            let e = m.entry(step.clone()).or_default();
            *e += 1;
            *e
        };
        script(&step, n, req)
    })));
    counts
}

/// 一段带输出块的文字。
fn with_block(text: &str, body: Value) -> String {
    format!("{text}\n```anycon-output\n{body}\n```\n")
}

fn file(name: &str, content: &str) -> (String, Vec<u8>) {
    (name.to_string(), content.as_bytes().to_vec())
}

fn reply(text: &str, files: Vec<(String, Vec<u8>)>) -> FakeReply {
    FakeReply { text: text.into(), files, ..Default::default() }
}

fn agent(id: &str, extra: Value) -> Value {
    let mut n = json!({ "kind": "agent", "id": id, "role": "w", "prompt": format!("STEP:{id} do it") });
    for (k, v) in extra.as_object().cloned().unwrap_or_default() {
        n[k] = v;
    }
    n
}

fn verdict() -> Value {
    json!({ "verdict": { "type": "enum", "values": ["pass", "changes"] } })
}

struct Rig {
    f: Fx,
    rec: Arc<Recorder>,
    /// 收通知的客户端（开始运行之前就连着）。
    watcher: TestClient,
}

impl Rig {
    async fn new() -> Rig {
        Self::with(&[]).await
    }

    async fn with(overrides: &[(&str, &str)]) -> Rig {
        let f = Fx::with(overrides).await;
        let rec = Arc::new(Recorder::default());
        f.td.ctx.notifier.set_out(rec.clone());
        let watcher = f.td.local_cli_client();
        Rig { f, rec, watcher }
    }

    fn td(&self) -> &TestDaemon {
        &self.f.td
    }

    /// 存一份单角色（`w`）的流程，返回它的 id。
    async fn put(&mut self, body: Vec<Value>) -> String {
        let id = uuid::Uuid::new_v4().to_string();
        let flow = json!({ "id": id, "name": "Mini", "format": 1, "roles": { "w": {} }, "body": body });
        let mut c = self.td().local_cli_client();
        let _: Flow = c.call(self.td(), methods::FLOW_PUT, json!({ "flow": flow })).await.unwrap();
        id
    }

    async fn todo(&self) -> String {
        let mut c = self.td().local_cli_client();
        let t: Todo = c
            .call(
                self.td(),
                methods::TODO_ADD,
                json!({ "id": uuid::Uuid::new_v4().to_string(), "title": "Item title", "body": "Item body", "project": "proj" }),
            )
            .await
            .unwrap();
        t.id
    }

    /// 开始运行。`flow_id` 是 [`BUILTIN`] 时给内置模板的角色。
    async fn start(&mut self, flow_id: &str) -> (String, String) {
        self.start_with(flow_id, json!({})).await
    }

    async fn start_with(&mut self, flow_id: &str, extra: Value) -> (String, String) {
        let todo = self.todo().await;
        let run = self.start_on(flow_id, &todo, extra).await.unwrap();
        (run, todo)
    }

    async fn start_on(&mut self, flow_id: &str, todo: &str, extra: Value) -> Result<String, RpcError> {
        let roles = if flow_id == BUILTIN { roles_builtin() } else { json!({ "w": { "no_push": false } }) };
        let mut p = json!({ "todo_id": todo, "flow_id": flow_id, "roles": roles });
        for (k, v) in extra.as_object().cloned().unwrap_or_default() {
            p[k] = v;
        }
        let mut c = self.td().local_cli_client();
        let r: FlowStartResult = c.call(self.td(), methods::FLOW_START, p).await?;
        Ok(r.run.id)
    }

    async fn run(&self, id: &str) -> FlowRun {
        self.td().ctx.store.flow_run_get(id).await.unwrap().expect("the run exists")
    }

    async fn execs(&self, id: &str) -> Vec<ExecRow> {
        self.td().ctx.store.flow_execs_all(id).await.unwrap()
    }

    /// 等到运行满足条件，否则带着现场失败。
    async fn wait_run(&self, id: &str, what: &str, pred: impl Fn(&FlowRun, &[ExecRow]) -> bool) -> FlowRun {
        let ok = eventually(T, || async {
            let run = self.run(id).await;
            pred(&run, &self.execs(id).await)
        })
        .await;
        if !ok {
            let run = self.run(id).await;
            let execs: Vec<_> = self
                .execs(id)
                .await
                .iter()
                .map(|e| {
                    (e.exec.seq, e.exec.node.clone(), e.exec.status, e.exec.error.clone(), e.exec.session_id.clone())
                })
                .collect();
            panic!(
                "timed out waiting for: {what}\nrun: {:?} pause {:?} hold {:?}\nexecs: {execs:?}",
                run.status, run.pause, run.hold
            );
        }
        self.run(id).await
    }

    async fn wait_status(&self, id: &str, want: FlowRunStatus) -> FlowRun {
        self.wait_run(id, &format!("{want:?}"), |r, _| r.status == want).await
    }

    async fn wait_pause(&self, id: &str, want: FlowPauseReason) -> FlowRun {
        let run = self.wait_run(id, &format!("paused {want:?}"), |r, _| r.status == FlowRunStatus::Paused).await;
        assert_eq!(run.pause.as_ref().map(|p| p.reason), Some(want), "pause: {:?}", run.pause);
        run
    }

    /// 运行的 worktree 目录和分支。
    async fn wt(&self, run: &str) -> (PathBuf, String) {
        let base = self.td().ctx.store.flow_run_base(run).await.unwrap().unwrap();
        let row = self.td().ctx.store.get_worktree(&base.worktree_id.expect("a worktree")).await.unwrap().unwrap();
        (self.f.repo.join(&row.rel_path), row.branch)
    }

    /// 等到会话有一轮开着、还没结束（延迟的假回复不发事件，会话状态不会变成 `running`）。
    async fn wait_turn_open(&self, sid: &str) {
        let ok = eventually(T, || async {
            let turns = self.td().ctx.store.session_turns_desc(sid, 1).await.unwrap();
            turns.first().is_some_and(|t| t.ended_ms.is_none())
        })
        .await;
        assert!(ok, "no open turn in {sid}");
    }

    fn git(&self, dir: &std::path::Path, args: &[&str]) -> String {
        self.td().git(dir, args)
    }

    async fn history(&self, todo: &str) -> Vec<TodoEvent> {
        let mut c = self.td().local_cli_client();
        let r: TodoHistoryResult = c.call(self.td(), methods::TODO_HISTORY, json!({ "id": todo })).await.unwrap();
        r.events
    }

    async fn audit(&self, action: &str) -> Vec<AuditEntry> {
        let mut rows: Vec<AuditEntry> =
            self.td().ctx.audit.query(None, None, 1000).await.into_iter().filter(|e| e.action == action).collect();
        rows.reverse();
        rows
    }

    fn pushes(&self, cat: NotifyCategory) -> Vec<NotifyBody> {
        self.rec.0.lock().unwrap().iter().filter(|b| b.category == cat).cloned().collect()
    }

    /// 到目前为止收到的 `flow.run_exec`。
    fn exec_notes(&mut self) -> Vec<FlowRunExec> {
        self.watcher
            .drain_now()
            .into_iter()
            .filter(|n| n.method == methods::FLOW_RUN_EXEC)
            .map(|n| serde_json::from_value(n.params).expect("a FlowRunExec"))
            .collect()
    }

    /// 叫醒运行，等到调度器把它的 pass 都做完（不靠固定的睡眠）。
    async fn wake_and_wait(&self, run: &str) {
        let before = self.td().ctx.flows.hooks.passes.load(Ordering::SeqCst);
        self.td().ctx.sessions.flow_signal().wake(run);
        let ran = eventually(T, || async { self.td().ctx.flows.hooks.passes.load(Ordering::SeqCst) > before }).await;
        assert!(ran, "the scheduler never ran a pass after the wake");
        self.td().ctx.flows.wait_idle().await;
    }

    /// 等到这个动作的审计有 `n` 条：状态写之后的广播、审计、推送是提交之后才做的，不和 `wait_status` 同步。
    async fn wait_audit(&self, action: &str, n: usize) {
        let ok = eventually(T, || async { self.audit(action).await.len() >= n }).await;
        assert!(ok, "no {n} audit rows of {action}");
    }

    async fn wait_pushes(&self, cat: NotifyCategory, n: usize) {
        let ok = eventually(T, || async { self.pushes(cat).len() >= n }).await;
        assert!(ok, "fewer than {n} pushes of {cat:?}");
    }

    async fn resume(&self, run: &str, mut options: Value) -> Result<FlowRun, RpcError> {
        options["id"] = json!(run);
        self.td().local_cli_client().call(self.td(), methods::FLOW_RUN_RESUME, options).await
    }

    async fn timed_git(&self, dir: &std::path::Path, args: &[&str]) -> String {
        let out = self.td().ctx.worktrees.git().at(dir).args(args).secs(10).run().await.unwrap();
        assert!(out.success(), "git {args:?} failed: {}", out.err_tail(1000));
        out.text().trim().to_owned()
    }

    async fn finish(self) {
        self.f.td.shutdown().await;
    }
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

fn exec_of<'a>(execs: &'a [ExecRow], node: &str) -> &'a ExecRow {
    execs.iter().find(|e| e.exec.node == node).unwrap_or_else(|| panic!("no exec of {node}"))
}

// ---------------------------------------------------------------- 一路走完

#[tokio::test]
async fn three_steps_run_to_done_with_commits_refs_outputs_and_records() {
    let mut r = Rig::new().await;
    install(r.td(), |step, _, _| match step {
        "a" => reply("did a", vec![file("a.txt", "a")]),
        "b" => reply("looked", vec![file("junk.txt", "junk")]),
        "c" => {
            let mut r = reply(&with_block("c done", json!({ "verdict": "pass" })), vec![file("c.txt", "c")]);
            r.background_tasks = 0;
            r
        }
        other => panic!("unexpected step {other}"),
    });
    let flow = r
        .put(vec![
            agent("a", json!({})),
            agent("b", json!({ "changes": "discard" })),
            agent("c", json!({ "outputs": verdict() })),
        ])
        .await;
    let (run, todo) = r.start(&flow).await;
    let done = r.wait_status(&run, FlowRunStatus::Done).await;
    let execs = r.execs(&run).await;
    assert_eq!(execs.len(), 3);
    assert!(execs.iter().all(|e| e.exec.status == FlowExecStatus::Ok && e.kind == FlowExecKind::Agent));
    assert_eq!((done.dispatches, done.last_seq), (3, 3));

    // 提交：信息第一行 `anycon: <步骤> #<seq>`，正文 `Run: <运行 id>`；分支上有 a 和 c，没有 b 的垃圾
    let (dir, branch) = r.wt(&run).await;
    let log = r.git(&dir, &["log", "--format=%s|%b", "-3", &branch]);
    let lines: Vec<&str> = log.lines().filter(|l| !l.is_empty()).collect();
    assert_eq!(lines[0], format!("anycon: c #3|Run: {run}"));
    assert_eq!(lines[1], format!("anycon: a #1|Run: {run}"));
    assert_eq!(r.git(&dir, &["rev-parse", &branch]), execs[2].exec.output_sha.clone().unwrap());
    assert_eq!(r.git(&dir, &["rev-parse", &format!("{branch}~1")]), execs[0].exec.output_sha.clone().unwrap());
    assert!(dir.join("a.txt").is_file() && dir.join("c.txt").is_file());
    assert!(!dir.join("junk.txt").exists(), "a discarded step leaves nothing in the worktree");
    // `discard`：存成引用，output_sha 就是 input_sha
    let b = exec_of(&execs, "b");
    assert_eq!(b.exec.output_sha, b.exec.input_sha);
    assert_eq!(b.exec.input_sha, execs[0].exec.output_sha);
    let saved = r.git(&dir, &["show", &format!("refs/anycon/flows/{run}/2:junk.txt")]);
    assert_eq!(saved, "junk");
    // 输出和报告
    let c = exec_of(&execs, "c");
    assert_eq!(c.exec.outputs.get("verdict"), Some(&json!("pass")));
    assert_eq!(c.exec.report.as_ref().map(|x| x.text.as_str()), Some("c done"));
    assert_eq!(execs[0].exec.report.as_ref().map(|x| x.text.as_str()), Some("did a"));
    // 会话：标题、记在运行名下、进程收掉了
    for (i, e) in execs.iter().enumerate() {
        let sid = e.exec.session_id.clone().expect("a session");
        let s = r.f.get(&sid).await;
        assert_eq!(s.title, format!("Mini · {}", e.exec.node));
        let link = s.flow_run.expect("flow_run");
        assert_eq!(
            (link.run_id.as_str(), link.seq, link.node.as_str()),
            (run.as_str(), e.exec.seq, e.exec.node.as_str())
        );
        assert!(r.td().fake.handle(i).shutdowns.load(Ordering::SeqCst) >= 1, "step {i}'s process was retired");
        // 第一条消息由运行发，`message_id` 由运行 id 和 seq 定出来
        assert!(r.td().ctx.store.find_user_message(&sid, &exec_message_id(&run, e.exec.seq)).await.unwrap().is_some());
    }
    // 审计
    let dispatches = r.audit("flow.dispatch").await;
    assert_eq!(dispatches.len(), 3);
    assert_eq!(dispatches[0].detail["node"], "a");
    assert_eq!(dispatches[0].detail["role"], "w");
    assert_eq!(dispatches[0].detail["agent"], "fake");
    assert_eq!(dispatches[0].detail["session_id"], json!(execs[0].exec.session_id));
    assert_eq!((dispatches[0].device_id.as_str(), dispatches[0].device_name.as_str()), (run.as_str(), "flow"));
    let creates: Vec<_> =
        r.audit("session.create").await.into_iter().filter(|e| e.detail["flow_run"] == json!(true)).collect();
    assert_eq!(creates.len(), 3);
    // 提交之后才做的：审计、`turn_finished`
    r.wait_audit("flow.finish", 1).await;
    r.wait_pushes(NotifyCategory::TurnFinished, 1).await;
    // 「经过」、activity、通知
    let history = r.history(&todo).await;
    assert!(history
        .iter()
        .any(|e| matches!(&e.data, TodoEventData::FlowFinished { outcome: FlowRunOutcome::Done, dispatches: 3, .. })));
    assert!(waiting_events(&history).is_empty());
    let mut c = r.td().local_cli_client();
    let list: TodoListResult = c.call(r.td(), methods::TODO_LIST, json!({})).await.unwrap();
    assert_eq!(list.todos.iter().find(|t| t.id == todo).unwrap().activity, Some(TodoActivity::Review));
    let last_sid = execs[2].exec.session_id.clone().unwrap();
    let finished = r.pushes(NotifyCategory::TurnFinished);
    assert_eq!(finished.iter().filter(|b| b.session_id.as_deref() == Some(&last_sid)).count(), 1);
    assert_eq!(finished.len(), 1, "the earlier steps' sessions stay quiet");
    // `flow.run_exec`：每条执行插入一次、结束一次
    let notes = r.exec_notes();
    for e in &execs {
        let mine: Vec<_> = notes.iter().filter(|n| n.exec.seq == e.exec.seq).map(|n| n.exec.status).collect();
        assert_eq!(mine.first(), Some(&FlowExecStatus::Running), "seq {}: {mine:?}", e.exec.seq);
        assert_eq!(mine.last(), Some(&FlowExecStatus::Ok), "seq {}: {mine:?}", e.exec.seq);
    }
    r.finish().await;
}

#[tokio::test]
async fn the_first_message_carries_the_item_the_commit_and_the_output_form() {
    let mut r = Rig::new().await;
    let seen: Arc<Mutex<Vec<String>>> = Arc::default();
    let s = seen.clone();
    install(r.td(), move |_, _, req| {
        s.lock().unwrap().push(req.content.clone());
        reply(&with_block("ok", json!({ "verdict": "pass" })), vec![])
    });
    let flow = r.put(vec![agent("a", json!({ "outputs": verdict(), "changes": "discard" }))]).await;
    let (run, _) = r.start(&flow).await;
    r.wait_status(&run, FlowRunStatus::Done).await;
    let base = r.td().ctx.store.flow_run_base(&run).await.unwrap().unwrap();
    let msg = seen.lock().unwrap()[0].clone();
    assert!(msg.starts_with("STEP:a do it\n\n---\nOverall goal"), "{msg}");
    assert!(msg.contains("Item title") && msg.contains("Item body"));
    assert!(msg.contains(&format!("This run's branch started at commit {}.", base.base_sha)));
    assert!(msg.contains("Do not change any files"));
    assert!(msg.contains("anycon-output"));
    r.finish().await;
}

#[tokio::test]
async fn the_builtin_flow_stops_at_its_gate_with_the_draft_an_event_and_a_push() {
    let mut r = Rig::new().await;
    install(r.td(), |step, _, _| match step {
        "plan" => reply(
            &with_block("planned", json!({ "steps": [{ "title": "t1", "what": "w1", "done_when": "d1" }] })),
            vec![file("scratch.txt", "plan notes")],
        ),
        other => panic!("unexpected step {other}"),
    });
    let (run, todo) = r.start(BUILTIN).await;
    let waiting = r.wait_status(&run, FlowRunStatus::Waiting).await;
    let gate = waiting.gate.clone().expect("the run points at its gate");
    assert_eq!((gate.node.as_str(), gate.form, gate.seq), ("approve", FlowGateForm::Review, 2));
    let execs = r.execs(&run).await;
    assert_eq!((execs[0].exec.node.as_str(), execs[0].exec.status), ("plan", FlowExecStatus::Ok));
    let g = &execs[1];
    assert_eq!((g.kind, g.exec.status, g.exec.node.as_str()), (FlowExecKind::Gate, FlowExecStatus::Waiting, "approve"));
    assert_eq!(g.exec.draft, Some(vec![json!({ "title": "t1", "what": "w1", "done_when": "d1" })]));
    // `plan` 是 discard：它留下的文件存成了引用，分支没动
    let (dir, branch) = r.wt(&run).await;
    assert!(!dir.join("scratch.txt").exists());
    assert_eq!(r.git(&dir, &["show", &format!("refs/anycon/flows/{run}/1:scratch.txt")]), "plan notes");
    assert_eq!(execs[0].exec.output_sha, execs[0].exec.input_sha);
    assert_eq!(r.git(&dir, &["rev-parse", &branch]), execs[0].exec.output_sha.clone().unwrap());
    // 「经过」记一条，推一次
    let ws = waiting_events(&r.history(&todo).await);
    assert_eq!(ws, vec![("gate".to_string(), Some("approve".to_string()))]);
    r.wait_pushes(NotifyCategory::FlowWaiting, 1).await;
    let pushes = r.pushes(NotifyCategory::FlowWaiting);
    assert_eq!(pushes.len(), 1);
    assert_eq!(pushes[0].session_id.as_deref(), Some(format!("todo_{todo}").as_str()));
    // 等待期间什么都不再发生：不开新的会话
    let n = r.td().fake.handle_count();
    r.wake_and_wait(&run).await;
    assert_eq!((r.td().fake.handle_count(), r.execs(&run).await.len()), (n, 2));
    assert_eq!(r.pushes(NotifyCategory::FlowWaiting).len(), 1);
    // 名额：等人的运行不占会话名额
    assert_eq!(r.td().ctx.store.flow_active_sessions().await.unwrap(), 0);
    r.finish().await;
}

// ---------------------------------------------------------------- 失败和重来

#[tokio::test]
async fn a_failed_step_is_retried_from_the_failed_input_sha_and_leftovers_are_saved() {
    let mut r = Rig::new().await;
    install(r.td(), |_, n, req| {
        if n == 1 {
            // 失败的这一次还提交了：分支已经离开了 `input_sha`，重来要把它重置回去
            std::fs::write(req.cwd.join("leftover.txt"), "half done").unwrap();
            for args in [
                vec!["add", "-A"],
                vec!["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "-m", "failed attempt commit"],
            ] {
                let out = std::process::Command::new("git").args(&args).current_dir(&req.cwd).output().unwrap();
                assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
            }
            FakeReply { error: Some(("boom".into(), None)), end: TurnDoneReason::Error, ..Default::default() }
        } else {
            reply("fine", vec![file("a.txt", "a")])
        }
    });
    let flow = r.put(vec![agent("a", json!({ "retries": 1 }))]).await;
    let (run, _) = r.start(&flow).await;
    let done = r.wait_status(&run, FlowRunStatus::Done).await;
    let execs = r.execs(&run).await;
    assert_eq!(execs.len(), 2);
    let (first, second) = (&execs[0].exec, &execs[1].exec);
    assert_eq!((first.status, first.error.as_ref().map(|e| e.code.as_str())), (FlowExecStatus::Failed, Some("boom")));
    assert_eq!((second.status, second.attempt), (FlowExecStatus::Ok, 2));
    assert_eq!(second.input_sha, first.input_sha, "the retry starts from the failed attempt's input");
    assert_eq!(done.dispatches, 2);
    let (dir, branch) = r.wt(&run).await;
    assert!(!dir.join("leftover.txt").exists(), "the failed attempt's changes do not mix into the retry");
    let subjects = r.git(&dir, &["log", "--format=%s", &branch]);
    assert!(!subjects.contains("failed attempt commit"), "the failed commit left the branch: {subjects}");
    assert_eq!(r.git(&dir, &["rev-parse", &format!("{branch}~1")]), first.input_sha.clone().unwrap());
    // 失败的那次的提交（和它的文件）存在引用里
    assert_eq!(r.git(&dir, &["show", &format!("refs/anycon/flows/{run}/1:leftover.txt")]), "half done");
    assert_ne!(first.session_id, second.session_id);
    r.finish().await;
}

#[tokio::test]
async fn attempts_used_up_pause_the_run_with_the_error_code_recorded_and_pushed() {
    let mut r = Rig::new().await;
    install(r.td(), |_, n, _| {
        if n == 1 {
            FakeReply { error: Some(("boom".into(), None)), end: TurnDoneReason::Error, ..Default::default() }
        } else {
            reply("recovered", vec![])
        }
    });
    let flow = r.put(vec![agent("a", json!({}))]).await;
    let (run, todo) = r.start(&flow).await;
    let paused = r.wait_pause(&run, FlowPauseReason::Error).await;
    assert_eq!(paused.pause.as_ref().and_then(|p| p.detail.as_deref()), Some("boom"));
    assert_eq!(paused.pause.as_ref().and_then(|p| p.node.as_deref()), Some("a"));
    assert_eq!(paused.pause.as_ref().and_then(|p| p.resume_at_ms), None);
    let execs = r.execs(&run).await;
    assert_eq!(execs.len(), 1);
    assert_eq!(execs[0].exec.status, FlowExecStatus::Failed);
    assert_eq!(waiting_events(&r.history(&todo).await), vec![("error".to_string(), Some("a".to_string()))]);
    r.wait_audit("flow.pause", 1).await;
    assert_eq!(r.pushes(NotifyCategory::FlowWaiting).len(), 1);
    assert_eq!(r.audit("flow.pause").await.len(), 1);
    assert_eq!(r.audit("flow.pause").await[0].detail["reason"], "error");
    // 再叫醒也不会再写、再推
    r.wake_and_wait(&run).await;
    assert_eq!(r.pushes(NotifyCategory::FlowWaiting).len(), 1);
    assert_eq!(r.td().ctx.store.flow_active_sessions().await.unwrap(), 0, "a paused run holds no capacity");
    assert_eq!(
        r.resume(&run, json!({ "limits": { "max_dispatches": 2 } })).await.unwrap().status,
        FlowRunStatus::Running
    );
    assert_eq!(r.wait_status(&run, FlowRunStatus::Done).await.dispatches, 2);
    assert_eq!(r.execs(&run).await[1].exec.attempt, 2);
    r.finish().await;
}

#[tokio::test]
async fn bad_output_is_re_asked_once_with_the_re_ask_message_id_and_then_accepted() {
    let mut r = Rig::new().await;
    install(r.td(), |step, _, _| match step {
        "a" => reply("forgot the block", vec![file("a.txt", "a")]),
        "reask" => reply(&with_block("here", json!({ "verdict": "pass" })), vec![]),
        other => panic!("unexpected {other}"),
    });
    let flow = r.put(vec![agent("a", json!({ "outputs": verdict() }))]).await;
    let (run, _) = r.start(&flow).await;
    r.wait_status(&run, FlowRunStatus::Done).await;
    let execs = r.execs(&run).await;
    assert_eq!(execs.len(), 1);
    assert!(execs[0].reprompted);
    assert_eq!(execs[0].exec.outputs.get("verdict"), Some(&json!("pass")));
    let sid = execs[0].exec.session_id.clone().unwrap();
    assert!(r.td().ctx.store.find_user_message(&sid, &reask_message_id(&run, 1)).await.unwrap().is_some());
    assert_eq!(r.audit("flow.dispatch").await.len(), 1, "a re-ask is not a dispatch");
    assert_eq!(r.run(&run).await.dispatches, 1);
    // 修改仍然提交了
    let (dir, branch) = r.wt(&run).await;
    assert_eq!(r.git(&dir, &["log", "-1", "--format=%s", &branch]), "anycon: a #1");
    r.finish().await;
}

#[tokio::test]
async fn bad_output_after_the_re_ask_fails_the_step_and_pauses_with_bad_output() {
    let mut r = Rig::new().await;
    install(r.td(), |step, n, _| {
        if step == "a" && n == 2 {
            reply(&with_block("ok", json!({ "verdict": "pass" })), vec![])
        } else {
            reply("no block here", vec![])
        }
    });
    let flow = r.put(vec![agent("a", json!({ "outputs": verdict() }))]).await;
    let (run, _) = r.start(&flow).await;
    let paused = r.wait_pause(&run, FlowPauseReason::BadOutput).await;
    assert_eq!(paused.pause.as_ref().and_then(|p| p.detail.as_deref()), Some("bad_output"));
    let execs = r.execs(&run).await;
    assert_eq!(execs.len(), 1);
    assert_eq!((execs[0].exec.status, execs[0].reprompted), (FlowExecStatus::Failed, true));
    assert_eq!(execs[0].exec.error.as_ref().map(|e| e.code.as_str()), Some("bad_output"));
    r.resume(&run, json!({ "limits": { "max_dispatches": 2 } })).await.unwrap();
    assert_eq!(r.wait_status(&run, FlowRunStatus::Done).await.dispatches, 2);
    r.finish().await;
}

// ---------------------------------------------------------------- 收尾表

#[tokio::test]
async fn max_turns_fails_the_step_with_turn_limit() {
    let mut r = Rig::new().await;
    install(r.td(), |_, _, _| FakeReply { end: TurnDoneReason::MaxTurns, ..Default::default() });
    let flow = r.put(vec![agent("a", json!({}))]).await;
    let (run, _) = r.start(&flow).await;
    let paused = r.wait_pause(&run, FlowPauseReason::Error).await;
    assert_eq!(paused.pause.as_ref().and_then(|p| p.detail.as_deref()), Some("turn_limit"));
    r.finish().await;
}

#[tokio::test]
async fn a_deleted_session_fails_the_step_with_session_gone() {
    let mut r = Rig::new().await;
    install(r.td(), |_, _, _| FakeReply { delay: Duration::from_secs(20), ..Default::default() });
    let flow = r.put(vec![agent("a", json!({}))]).await;
    let (run, _) = r.start(&flow).await;
    let execs = r.wait_run(&run, "a session", |_, e| e.first().is_some_and(|e| e.exec.session_id.is_some())).await;
    let _ = execs;
    let sid = r.execs(&run).await[0].exec.session_id.clone().unwrap();
    // 运行自己（`Caller::flow`）能删当前执行的会话；人的删除会被护栏挡掉
    let p = SessionDeleteParams { session_id: sid, worktree: WorktreeDisposal::Auto, delete_branch: false };
    r.td().ctx.sessions.delete_with(&Caller::flow(&run), p).await.unwrap();
    let paused = r.wait_pause(&run, FlowPauseReason::Error).await;
    assert_eq!(paused.pause.as_ref().and_then(|p| p.detail.as_deref()), Some("session_gone"));
    r.finish().await;
}

#[tokio::test]
async fn a_human_cancel_pauses_taken_over_which_is_recorded_but_not_pushed() {
    let mut r = Rig::new().await;
    install_opt(r.td(), |_, n, _| (n > 1).then(|| reply("retry", vec![])));
    let flow = r.put(vec![agent("a", json!({ "prompt": "STEP:a hold" }))]).await;
    let (run, todo) = r.start(&flow).await;
    r.wait_run(&run, "a session", |_, e| e.first().is_some_and(|e| e.exec.session_id.is_some())).await;
    let sid = r.execs(&run).await[0].exec.session_id.clone().unwrap();
    let mut c = r.td().local_cli_client();
    r.wait_turn_open(&sid).await;
    let _: Value = c.call(r.td(), methods::SESSION_CANCEL, json!({ "session_id": sid })).await.unwrap();
    let paused = r.wait_pause(&run, FlowPauseReason::TakenOver).await;
    assert_eq!(paused.pause.as_ref().and_then(|p| p.seq), Some(1));
    let execs = r.execs(&run).await;
    assert_eq!(execs[0].exec.status, FlowExecStatus::Running, "the step stays running for the person");
    assert_eq!(waiting_events(&r.history(&todo).await), vec![("taken_over".to_string(), Some("a".to_string()))]);
    r.wait_audit("flow.pause", 1).await;
    assert!(r.pushes(NotifyCategory::FlowWaiting).is_empty(), "taken_over is recorded but not pushed");
    // 暂停着 `taken_over` 时收尾什么都不做：不收进程、不提交
    r.wake_and_wait(&run).await;
    assert_eq!(r.r_status(&run).await, FlowRunStatus::Paused);
    assert_eq!(r.execs(&run).await[0].exec.status, FlowExecStatus::Running);
    r.resume(&run, json!({ "limits": { "max_dispatches": 2 } })).await.unwrap();
    assert_eq!(r.wait_status(&run, FlowRunStatus::Done).await.dispatches, 2);
    assert_eq!(r.execs(&run).await[0].exec.error.as_ref().unwrap().code, "taken_over");
    r.finish().await;
}

impl Rig {
    async fn r_status(&self, run: &str) -> FlowRunStatus {
        self.run(run).await.status
    }
}

#[tokio::test]
async fn a_cancel_that_finds_the_worktree_replaced_pauses_worktree_not_taken_over() {
    let mut r = Rig::new().await;
    let flow = r.put(vec![agent("a", json!({ "prompt": "STEP:a hold" }))]).await;
    let (run, _) = r.start(&flow).await;
    r.wait_run(&run, "a session", |_, e| e.first().is_some_and(|e| e.exec.session_id.is_some())).await;
    let sid = r.execs(&run).await[0].exec.session_id.clone().unwrap();
    // 开轮之后、发消息之前还要复核目录。等假 agent 收到消息并进入等待，保证由取消结束这一轮。
    r.f.wait_status(&sid, SessionStatus::Running).await;
    // 把 worktree 目录换成另一个目录，再取消 turn（daemon 在关联目录被换掉时取消 turn 也是这个样子）
    let (dir, _) = r.wt(&run).await;
    let moved = dir.with_file_name("moved-away");
    std::fs::rename(&dir, &moved).unwrap();
    std::fs::create_dir(&dir).unwrap();
    let mut c = r.td().local_cli_client();
    let _: Value = c.call(r.td(), methods::SESSION_CANCEL, json!({ "session_id": sid })).await.unwrap();
    let paused = r.wait_pause(&run, FlowPauseReason::Worktree).await;
    assert_eq!(paused.pause.as_ref().and_then(|p| p.seq), Some(1));
    assert_eq!(r.execs(&run).await[0].exec.status, FlowExecStatus::Running);
    assert!(paused.pause.as_ref().and_then(|p| p.detail.as_deref()).is_some_and(|d| !d.contains('/')));
    std::fs::remove_dir(&dir).unwrap();
    std::fs::rename(&moved, &dir).unwrap();
    let resumed = r.resume(&run, json!({ "limits": { "max_dispatches": 2 } })).await.unwrap();
    assert_eq!(resumed.status, FlowRunStatus::Running);
    r.wait_run(&run, "reopened step after restoring the worktree", |_, e| e.len() == 2).await;
    r.finish().await;
}

#[tokio::test]
async fn usage_limit_within_a_day_pauses_with_a_resume_time_and_no_event_or_push() {
    let mut r = Rig::new().await;
    let reset = r.td().ctx.judge.clock().now() + 3_600_000;
    install(r.td(), move |_, _, _| FakeReply {
        files: vec![file("half.txt", "half")],
        error: Some(("usage_limit".into(), Some(reset))),
        end: TurnDoneReason::Error,
        ..Default::default()
    });
    let flow = r.put(vec![agent("a", json!({}))]).await;
    let (run, todo) = r.start(&flow).await;
    let paused = r.wait_pause(&run, FlowPauseReason::UsageLimit).await;
    assert_eq!(paused.pause.as_ref().and_then(|p| p.resume_at_ms), Some(reset + 60_000));
    let execs = r.execs(&run).await;
    assert_eq!((execs[0].exec.status, execs[0].limit_hits), (FlowExecStatus::Running, 1));
    assert!(waiting_events(&r.history(&todo).await).is_empty());
    r.wait_audit("flow.pause", 1).await;
    assert!(r.pushes(NotifyCategory::FlowWaiting).is_empty());
    // 不重置工作区、不收进程、不提交
    let (dir, branch) = r.wt(&run).await;
    assert!(dir.join("half.txt").is_file());
    assert_eq!(r.git(&dir, &["rev-parse", &branch]), execs[0].exec.input_sha.clone().unwrap());
    // 每次暂停只数一次
    for _ in 0..3 {
        r.wake_and_wait(&run).await;
    }
    assert_eq!(r.execs(&run).await[0].limit_hits, 1);
    assert_eq!(r.audit("flow.pause").await.len(), 1);
    r.finish().await;
}

#[tokio::test]
async fn usage_limit_beyond_a_day_needs_a_person_so_it_is_recorded_and_pushed() {
    let mut r = Rig::new().await;
    let reset = r.td().ctx.judge.clock().now() + 30 * 3_600_000;
    install(r.td(), move |_, _, _| FakeReply {
        error: Some(("usage_limit".into(), Some(reset))),
        end: TurnDoneReason::Error,
        ..Default::default()
    });
    let flow = r.put(vec![agent("a", json!({}))]).await;
    let (run, todo) = r.start(&flow).await;
    let paused = r.wait_pause(&run, FlowPauseReason::UsageLimit).await;
    assert_eq!(paused.pause.as_ref().and_then(|p| p.resume_at_ms), None);
    assert_eq!(waiting_events(&r.history(&todo).await), vec![("usage_limit".to_string(), Some("a".to_string()))]);
    r.wait_pushes(NotifyCategory::FlowWaiting, 1).await;
    r.finish().await;
}

#[tokio::test]
async fn rate_limited_backs_off_five_minutes_the_first_time() {
    let mut r = Rig::new().await;
    install(r.td(), |_, _, _| FakeReply {
        error: Some(("rate_limited".into(), None)),
        end: TurnDoneReason::Error,
        ..Default::default()
    });
    let flow = r.put(vec![agent("a", json!({}))]).await;
    let before = r.td().ctx.judge.clock().now();
    let (run, _) = r.start(&flow).await;
    let paused = r.wait_pause(&run, FlowPauseReason::UsageLimit).await;
    let after = r.td().ctx.judge.clock().now();
    let at = paused.pause.as_ref().and_then(|p| p.resume_at_ms).expect("a timer");
    assert!((before + 300_000..=after + 300_000).contains(&at), "{at} not within 5 minutes of {before}..{after}");
    r.finish().await;
}

// ---------------------------------------------------------------- 进程退出没确认

#[tokio::test]
async fn an_unconfirmed_process_exit_never_commits_and_pauses_stuck() {
    let mut r = Rig::new().await;
    *r.td().fake.shutdown_delay.lock().unwrap() = Duration::from_secs(60);
    install(r.td(), |_, _, _| reply("wrote it", vec![file("a.txt", "a")]));
    let flow = r.put(vec![agent("a", json!({}))]).await;
    let (run, _) = r.start(&flow).await;
    let paused = r.wait_pause(&run, FlowPauseReason::Stuck).await;
    assert_eq!(paused.pause.as_ref().and_then(|p| p.detail.as_deref()), Some("agent_exit_unconfirmed"));
    let execs = r.execs(&run).await;
    assert_eq!(execs[0].exec.status, FlowExecStatus::Running);
    let (dir, branch) = r.wt(&run).await;
    assert_eq!(r.git(&dir, &["rev-parse", &branch]), execs[0].exec.input_sha.clone().unwrap(), "nothing was committed");
    assert!(dir.join("a.txt").is_file());
    // 暂停着的时候再来几次也不提交（进程已经从会话上摘掉，再收一次也回「没确认」，暂停里记着这个结论）
    for _ in 0..3 {
        r.wake_and_wait(&run).await;
    }
    assert_eq!(r.git(&dir, &["rev-parse", &branch]), execs[0].exec.input_sha.clone().unwrap());
    assert_eq!(r.execs(&run).await[0].exec.status, FlowExecStatus::Running);
    assert_eq!(r.resume(&run, json!({})).await.unwrap().status, FlowRunStatus::Running);
    assert_eq!(r.wait_status(&run, FlowRunStatus::Done).await.dispatches, 1);
    let input = execs[0].exec.input_sha.as_deref().unwrap();
    let range = format!("{input}..{branch}");
    assert_eq!(r.timed_git(&dir, &["log", "--format=%s", &range]).await, "anycon: a #1");
    r.finish().await;
}

// ---------------------------------------------------------------- 取消

#[tokio::test]
async fn cancelling_mid_step_retires_the_process_and_commits_nothing() {
    let mut r = Rig::new().await;
    install(r.td(), |_, _, _| FakeReply {
        delay: Duration::from_secs(20),
        files: vec![file("a.txt", "never written")],
        ..Default::default()
    });
    let flow = r.put(vec![agent("a", json!({})), agent("b", json!({}))]).await;
    let (run, _) = r.start(&flow).await;
    r.wait_run(&run, "a session", |_, e| e.first().is_some_and(|e| e.exec.session_id.is_some())).await;
    let sid = r.execs(&run).await[0].exec.session_id.clone().unwrap();
    r.wait_turn_open(&sid).await;
    // 取消的时候工作区里有没提交的改动：不提交、不存引用、也不清掉（§ 30.10：已经做的改动留在分支的 worktree 里）
    let (dir0, _) = r.wt(&run).await;
    std::fs::write(dir0.join("dirty.txt"), "uncommitted").unwrap();
    let mut c = r.td().local_cli_client();
    let cancelled: FlowRun = c.call(r.td(), methods::FLOW_RUN_CANCEL, json!({ "id": run })).await.unwrap();
    assert_eq!(cancelled.status, FlowRunStatus::Cancelled);
    // 进程被退役：假 agent 的 handle 收到了 shutdown
    let h = r.td().fake.handle(0);
    assert!(eventually(T, || async { h.shutdowns.load(Ordering::SeqCst) >= 1 }).await, "the process was retired");
    let execs = r.execs(&run).await;
    assert_eq!(execs.len(), 1, "no new step starts");
    assert_eq!(
        (execs[0].exec.status, execs[0].exec.error.as_ref().map(|e| e.code.as_str())),
        (FlowExecStatus::Failed, Some("cancelled"))
    );
    let (dir, branch) = r.wt(&run).await;
    assert_eq!(r.git(&dir, &["rev-parse", &branch]), execs[0].exec.input_sha.clone().unwrap(), "nothing committed");
    assert!(!dir.join("a.txt").exists());
    assert_eq!(
        std::fs::read_to_string(dir.join("dirty.txt")).unwrap(),
        "uncommitted",
        "the changes stay in the worktree"
    );
    let refs = r.git(&dir, &["for-each-ref", "refs/anycon"]);
    assert!(refs.is_empty(), "nothing saved: {refs}");
    assert_eq!(r.run(&run).await.status, FlowRunStatus::Cancelled);
    r.finish().await;
}

// ---------------------------------------------------------------- 人的消息和提交

/// 一个可以关上的门：包在真 pass 外面，让测试决定 pass 什么时候跑。
fn gated_pass(gate: Arc<tokio::sync::watch::Sender<bool>>) -> PassFn {
    Arc::new(move |c: Arc<anycon_daemon::daemon::Ctx>, run_id: String, mut cache: RunCache| -> PassFuture {
        let mut rx = gate.subscribe();
        Box::pin(async move {
            let _ = rx.wait_for(|open| *open).await;
            let next: Next = exec::pass(&c, &run_id, &mut cache).await;
            (next, cache)
        })
    })
}

#[tokio::test]
async fn a_human_send_racing_the_ok_write_is_caught_and_lands_in_that_step_not_the_next() {
    let mut r = Rig::new().await;
    install(r.td(), |step, _, _| match step {
        "a" => reply("did a", vec![file("a.txt", "a")]),
        "b" => reply("did b", vec![file("b.txt", "b")]),
        "other" => reply("human", vec![file("human.txt", "from a person")]),
        other => panic!("unexpected {other}"),
    });
    // 停在第一步提交之后、写 `ok` 之前（占着 `Committing`）
    let gate = Arc::new(anycon_daemon::flows::sched::AnnounceGate::default());
    r.td().ctx.flows.hooks.gates.lock().unwrap().insert("before_finish".into(), gate.clone());
    let flow = r.put(vec![agent("a", json!({})), agent("b", json!({}))]).await;
    let (run, _) = r.start(&flow).await;
    tokio::time::timeout(T, gate.entered.notified()).await.expect("the pass reached the gate");
    let sid = r.execs(&run).await[0].exec.session_id.clone().unwrap();
    let (dir, branch) = r.wt(&run).await;
    let first_commit = r.git(&dir, &["rev-parse", &branch]);
    // 人在这当中给当前会话发一条消息：当前执行还是它，所以收下；worktree 被占着，turn 排队
    let mut c = r.td().local_cli_client();
    let _: SessionSendResult = c
        .call(
            r.td(),
            methods::SESSION_SEND,
            json!({ "session_id": sid, "message_id": "human-1", "content": "also add a file" }),
        )
        .await
        .unwrap();
    gate.release.notify_one();
    r.wait_pause(&run, FlowPauseReason::TakenOver).await;
    r.f.wait(&sid, "human turn finished", |s| s.usage.turns >= 2).await;
    assert_eq!(r.execs(&run).await[0].exec.status, FlowExecStatus::Running);
    assert_eq!(r.resume(&run, json!({})).await.unwrap().status, FlowRunStatus::Running);
    let done = r.wait_status(&run, FlowRunStatus::Done).await;
    assert_eq!(done.dispatches, 2);
    let execs = r.execs(&run).await;
    // 第一次写 `ok` 看到会话忙、没有写；人的那一轮做完之后再收尾一次：第二个提交带着人的文件，`ok` 的 `output_sha` 是它
    let log = r.git(&dir, &["log", "--format=%H %s", &branch]);
    let a_commits: Vec<&str> = log.lines().filter(|l| l.ends_with("anycon: a #1")).collect();
    assert_eq!(a_commits.len(), 2, "{log}");
    assert!(a_commits[1].starts_with(&first_commit));
    assert_eq!(execs[0].exec.output_sha.as_deref(), a_commits[0].split(' ').next());
    let a2 = r.git(&dir, &["show", "--name-only", "--format=%s", &format!("{branch}~1")]);
    let b = r.git(&dir, &["show", "--name-only", "--format=%s", &branch]);
    assert!(a2.contains("human.txt"), "{a2}");
    assert!(b.contains("anycon: b #2") && b.contains("b.txt") && !b.contains("human.txt"), "{b}");
    assert_eq!(execs[0].exec.status, FlowExecStatus::Ok);
    r.finish().await;
}

#[tokio::test]
async fn a_human_send_to_a_step_that_already_ended_is_refused() {
    let mut r = Rig::new().await;
    install(r.td(), |_, _, _| reply("ok", vec![]));
    let flow = r.put(vec![agent("a", json!({})), json!({ "kind": "gate", "id": "g", "form": "confirm" })]).await;
    let (run, _) = r.start(&flow).await;
    r.wait_status(&run, FlowRunStatus::Waiting).await;
    let sid = r.execs(&run).await[0].exec.session_id.clone().unwrap();
    let mut c = r.td().local_cli_client();
    let e = c
        .call::<Value>(
            r.td(),
            methods::SESSION_SEND,
            json!({ "session_id": sid, "message_id": "late", "content": "hi" }),
        )
        .await
        .unwrap_err();
    assert_eq!(e.data.as_ref().and_then(|d| d.reason.as_deref()), Some("flow_run"));
    r.finish().await;
}

// ---------------------------------------------------------------- 起点和崩溃点

#[tokio::test]
async fn a_crash_between_the_exec_row_and_the_session_opens_exactly_one_session_after_restart() {
    let mut r = Rig::new().await;
    install(r.td(), |_, _, _| reply("ok", vec![file("a.txt", "a")]));
    r.td().ctx.flows.hooks.stop_after_exec_insert.store(true, Ordering::SeqCst);
    let flow = r.put(vec![agent("a", json!({}))]).await;
    let (run, _) = r.start(&flow).await;
    r.wait_run(&run, "the exec row", |_, e| e.len() == 1).await;
    r.wake_and_wait(&run).await;
    assert_eq!(r.execs(&run).await[0].exec.session_id, None, "the crash happened before the session");
    assert_eq!(session_count(&r).await, 0);
    r.f.td.restart().await;
    let done = r.wait_status(&run, FlowRunStatus::Done).await;
    assert_eq!(done.dispatches, 1);
    assert_eq!(session_count(&r).await, 1);
    let execs = r.execs(&run).await;
    assert_eq!((execs.len(), execs[0].exec.status, execs[0].exec.attempt), (1, FlowExecStatus::Ok, 1));
    let sid = execs[0].exec.session_id.clone().unwrap();
    assert!(r.td().ctx.store.find_user_message(&sid, &exec_message_id(&run, 1)).await.unwrap().is_some());
    r.f.td.shutdown().await;
}

async fn session_count(r: &Rig) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM sessions").fetch_one(r.td().ctx.store.pool()).await.unwrap()
}

#[tokio::test]
async fn a_restart_during_a_turn_retries_the_step_and_the_interruption_does_not_count() {
    let mut r = Rig::new().await;
    install(r.td(), |_, n, _| {
        if n == 1 {
            FakeReply { delay: Duration::from_secs(20), ..Default::default() }
        } else {
            reply("fine", vec![file("a.txt", "a")])
        }
    });
    let flow = r.put(vec![agent("a", json!({}))]).await;
    let (run, _) = r.start_with(&flow, json!({ "limits": { "max_dispatches": 3 } })).await;
    r.wait_run(&run, "a session", |_, e| e.first().is_some_and(|e| e.exec.session_id.is_some())).await;
    let sid = r.execs(&run).await[0].exec.session_id.clone().unwrap();
    r.wait_turn_open(&sid).await;
    r.f.td.restart().await;
    let done = r.wait_status(&run, FlowRunStatus::Done).await;
    let execs = r.execs(&run).await;
    assert_eq!(execs.len(), 2);
    assert_eq!(execs[0].exec.error.as_ref().map(|e| e.code.as_str()), Some("interrupted"));
    assert_eq!((execs[1].exec.status, execs[1].exec.attempt), (FlowExecStatus::Ok, 2));
    assert_eq!(done.dispatches, 2);
    r.f.td.shutdown().await;
}

#[tokio::test]
async fn a_restart_while_paused_still_closes_the_step_out_and_sends_nothing() {
    let mut r = Rig::new().await;
    install(r.td(), |_, _, _| FakeReply { delay: Duration::from_secs(20), ..Default::default() });
    let flow = r.put(vec![agent("a", json!({})), agent("b", json!({}))]).await;
    let (run, todo) = r.start(&flow).await;
    r.wait_run(&run, "a session", |_, e| e.first().is_some_and(|e| e.exec.session_id.is_some())).await;
    let sid = r.execs(&run).await[0].exec.session_id.clone().unwrap();
    r.wait_turn_open(&sid).await;
    // 人暂停了运行（`user`）：这一轮还在跑
    sqlx::query("UPDATE flow_runs SET status = 'paused', pause = ? WHERE id = ?")
        .bind(json!({ "reason": "user" }).to_string())
        .bind(&run)
        .execute(r.td().ctx.store.pool())
        .await
        .unwrap();
    let spawns = r.td().fake.spawn_count();
    r.f.td.restart().await;
    // 重启：那一轮被打断，收尾照常把执行记成失败；暂停着，所以不重来、不发消息、不开会话
    r.wait_run(&run, "the interrupted step closed out", |_, e| {
        e.first().is_some_and(|e| e.exec.status == FlowExecStatus::Failed)
    })
    .await;
    r.wake_and_wait(&run).await;
    let run_now = r.run(&run).await;
    assert_eq!(run_now.status, FlowRunStatus::Paused);
    assert_eq!(run_now.pause.as_ref().map(|p| p.reason), Some(FlowPauseReason::User));
    let execs = r.execs(&run).await;
    assert_eq!(execs.len(), 1);
    assert_eq!(execs[0].exec.error.as_ref().map(|e| e.code.as_str()), Some("interrupted"));
    assert_eq!(r.td().fake.spawn_count(), spawns, "nothing was started");
    assert_eq!(session_count(&r).await, 1);
    assert!(waiting_events(&r.history(&todo).await).is_empty(), "a user pause is not recorded");
    r.f.td.shutdown().await;
}

#[tokio::test]
async fn a_stuck_step_pauses_stuck_when_nothing_happens_for_the_limit() {
    let mut r = Rig::new().await;
    r.td().ctx.flows.hooks.stuck_after_ms.store(400, Ordering::SeqCst);
    r.td().ctx.flows.hooks.stuck_check_ms.store(100, Ordering::SeqCst);
    install(r.td(), |_, _, _| FakeReply { delay: Duration::from_secs(20), ..Default::default() });
    let flow = r.put(vec![agent("a", json!({}))]).await;
    let (run, todo) = r.start(&flow).await;
    let paused = r.wait_pause(&run, FlowPauseReason::Stuck).await;
    assert_eq!(paused.pause.as_ref().and_then(|p| p.seq), Some(1));
    assert_eq!(r.execs(&run).await[0].exec.status, FlowExecStatus::Running, "the session is not cancelled");
    assert_eq!(waiting_events(&r.history(&todo).await), vec![("stuck".to_string(), Some("a".to_string()))]);
    r.wait_pushes(NotifyCategory::FlowWaiting, 1).await;
    r.finish().await;
}

// ---------------------------------------------------------------- 启动前检查

#[tokio::test]
async fn dispatch_limit_deadline_and_budget_each_pause_before_the_next_step() {
    // 派发次数
    let mut r = Rig::new().await;
    install(r.td(), |_, _, _| reply("ok", vec![]));
    let flow = r.put(vec![agent("a", json!({})), agent("b", json!({}))]).await;
    let (run, _) = r.start_with(&flow, json!({ "limits": { "max_dispatches": 1 } })).await;
    let paused = r.wait_pause(&run, FlowPauseReason::Limit).await;
    assert_eq!(paused.pause.as_ref().and_then(|p| p.node.as_deref()), Some("b"));
    assert_eq!((paused.dispatches, r.execs(&run).await.len()), (1, 1));
    // 今天的次数
    let mut c = r.td().local_cli_client();
    let _: FlowConfigGetResult =
        c.call(r.td(), methods::FLOW_CONFIG_SET, json!({ "daily_dispatches": 2 })).await.unwrap();
    let (run2, _) = r.start(&flow).await;
    let paused = r.wait_pause(&run2, FlowPauseReason::Budget).await;
    assert_eq!(paused.dispatches, 1, "the budget (2) was used up by the first run's dispatch and this run's first");
    let exhausted = r.resume(&run2, json!({})).await.unwrap_err();
    assert_eq!(exhausted.data.unwrap().reason.as_deref(), Some("budget"));
    let missing = r.resume(&run, json!({})).await.unwrap_err();
    assert_eq!(missing.data.unwrap().field.as_deref(), Some("limits.max_dispatches"));
    let _: FlowConfigGetResult =
        c.call(r.td(), methods::FLOW_CONFIG_SET, json!({ "daily_dispatches": 5 })).await.unwrap();
    r.resume(&run2, json!({})).await.unwrap();
    assert_eq!(r.wait_status(&run2, FlowRunStatus::Done).await.dispatches, 2);
    let resumed = r.resume(&run, json!({ "limits": { "max_dispatches": 2 } })).await.unwrap();
    assert_eq!(resumed.limits.max_dispatches, 2);
    assert_eq!(r.wait_status(&run, FlowRunStatus::Done).await.dispatches, 2);
    r.finish().await;
}

#[tokio::test]
async fn a_deadline_that_passes_during_a_step_pauses_before_the_next_one() {
    let mut r = Rig::new().await;
    install_opt(r.td(), |_, _, _| None);
    let flow = r.put(vec![agent("a", json!({ "prompt": "STEP:a hold" })), agent("b", json!({}))]).await;
    let now = r.td().ctx.judge.clock().now();
    let (run, _) = r.start_with(&flow, json!({ "limits": { "deadline_ms": now + 600_000 } })).await;
    r.wait_run(&run, "a session", |_, e| e.first().is_some_and(|e| e.exec.session_id.is_some())).await;
    let sid = r.execs(&run).await[0].exec.session_id.clone().unwrap();
    r.wait_turn_open(&sid).await;
    // 时钟越过截止时间，再让这一轮做完
    r.td().ctx.judge.clock().set(now + 660_000);
    r.td().fake.handle(0).release();
    let paused = r.wait_run(&run, "paused", |r, _| r.status == FlowRunStatus::Paused).await;
    assert_eq!(paused.pause.as_ref().map(|p| p.reason), Some(FlowPauseReason::Deadline));
    assert_eq!((paused.dispatches, paused.pause.and_then(|p| p.node)), (1, Some("b".to_string())));
    let err = r.resume(&run, json!({})).await.unwrap_err();
    assert_eq!(err.data.unwrap().field.as_deref(), Some("limits.deadline_ms"));
    let resumed = r.resume(&run, json!({ "clear": ["deadline_ms"] })).await.unwrap();
    assert!(resumed.limits.deadline_ms.is_none());
    assert_eq!(r.wait_status(&run, FlowRunStatus::Done).await.dispatches, 2);
    r.finish().await;
}

#[tokio::test]
async fn the_node_pause_switch_holds_a_run_and_config_set_lets_it_go() {
    let mut r = Rig::new().await;
    install(r.td(), |_, _, _| reply("ok", vec![]));
    r.f.td.set_flow_boot(FlowBoot { no_passes: true, pass: None });
    let flow = r.put(vec![agent("a", json!({}))]).await;
    let (run, _) = r.start(&flow).await;
    let mut c = r.td().local_cli_client();
    let _: FlowConfigGetResult = c.call(r.td(), methods::FLOW_CONFIG_SET, json!({ "paused": true })).await.unwrap();
    r.td().ctx.flows.hooks.no_passes.store(false, Ordering::SeqCst);
    let held = eventually(T, || async { r.td().ctx.flows.hold_of(&run) == Some(FlowHold::NodePaused) }).await;
    assert!(held, "hold is node_paused");
    let got: FlowRunGetResult = c.call(r.td(), methods::FLOW_RUN_GET, json!({ "id": run })).await.unwrap();
    assert_eq!((got.run.status, got.run.hold), (FlowRunStatus::Running, Some(FlowHold::NodePaused)));
    assert!(r.execs(&run).await.is_empty());
    let _: FlowConfigGetResult = c.call(r.td(), methods::FLOW_CONFIG_SET, json!({ "paused": false })).await.unwrap();
    r.wait_status(&run, FlowRunStatus::Done).await;
    // `hold` 是调度器在 pass 返回之后才清的，不和运行的状态同步
    assert!(eventually(T, || async { r.td().ctx.flows.hold_of(&run).is_none() }).await, "the hold is cleared");
    r.finish().await;
}

#[tokio::test]
async fn a_full_node_holds_the_second_run_until_the_first_step_ends_without_waiting_for_the_backstop() {
    let mut r = Rig::new().await;
    r.td().ctx.flows.hooks.held_backstop_ms.store(600_000, Ordering::SeqCst);
    install_opt(r.td(), |step, _, _| (step != "a").then(|| reply("ok", vec![])));
    let mut c = r.td().local_cli_client();
    let _: FlowConfigGetResult = c.call(r.td(), methods::FLOW_CONFIG_SET, json!({ "max_sessions": 1 })).await.unwrap();
    // 第一次运行的第二步是 `gate`：第一步结束后它不再占名额、也不会马上又开一个会话，名额只能是第一步结束的那次写放出来的
    let one = r
        .put(vec![
            agent("a", json!({ "prompt": "STEP:a hold" })),
            json!({ "kind": "gate", "id": "g", "form": "confirm" }),
        ])
        .await;
    let two = r.put(vec![agent("c", json!({}))]).await;
    let (first, _) = r.start(&one).await;
    r.wait_run(&first, "the first step's session", |_, e| e.first().is_some_and(|e| e.exec.session_id.is_some())).await;
    let (second, _) = r.start(&two).await;
    let held = eventually(T, || async { r.td().ctx.flows.hold_of(&second) == Some(FlowHold::Capacity) }).await;
    assert!(held, "the second run waits for capacity");
    let got: FlowRunGetResult = c.call(r.td(), methods::FLOW_RUN_GET, json!({ "id": second })).await.unwrap();
    assert_eq!(got.run.hold, Some(FlowHold::Capacity));
    assert!(r.execs(&second).await.is_empty());
    let t = std::time::Instant::now();
    r.td().fake.handle(0).release();
    r.wait_status(&first, FlowRunStatus::Waiting).await;
    r.wait_status(&second, FlowRunStatus::Done).await;
    assert!(t.elapsed() < Duration::from_secs(20), "released by the finishing step, not by the 10 minute backstop");
    r.finish().await;
}

#[tokio::test]
async fn a_replaced_worktree_directory_pauses_the_run_before_the_next_step() {
    let mut r = Rig::new().await;
    install(r.td(), |_, _, _| reply("ok", vec![]));
    r.f.td.set_flow_boot(FlowBoot { no_passes: true, pass: None });
    let flow = r.put(vec![agent("a", json!({}))]).await;
    let (run, _) = r.start(&flow).await;
    let cell = anycon_daemon::flows::worktree::ensure_run_worktree(&r.td().ctx, &run).await.unwrap();
    let dir = r.f.repo.join(cell.row().rel_path);
    std::fs::remove_dir_all(&dir).unwrap();
    std::fs::create_dir(&dir).unwrap();
    r.td().ctx.flows.hooks.no_passes.store(false, Ordering::SeqCst);
    let paused = r.wait_pause(&run, FlowPauseReason::Worktree).await;
    assert!(paused.pause.as_ref().and_then(|p| p.detail.as_deref()).is_some_and(|d| !d.contains('/')));
    assert!(r.execs(&run).await.is_empty());
    r.finish().await;
}

// ---------------------------------------------------------------- git 的问题

#[tokio::test]
async fn a_detached_head_pauses_git_state_and_commits_nothing() {
    let mut r = Rig::new().await;
    install(r.td(), |_, _, req| {
        let out = std::process::Command::new("git")
            .args(["checkout", "--detach", "-q"])
            .current_dir(&req.cwd)
            .output()
            .unwrap();
        assert!(out.status.success());
        reply("detached", vec![file("a.txt", "a")])
    });
    let flow = r.put(vec![agent("a", json!({}))]).await;
    let (run, todo) = r.start(&flow).await;
    let paused = r.wait_pause(&run, FlowPauseReason::GitState).await;
    assert!(paused.pause.as_ref().and_then(|p| p.detail.as_deref()).is_some_and(|d| d.len() <= 2048));
    assert_eq!(r.execs(&run).await[0].exec.status, FlowExecStatus::Running);
    let (dir, _) = r.wt(&run).await;
    assert_eq!(r.git(&dir, &["log", "-1", "--format=%s"]), "initial", "no commit was made");
    assert_eq!(waiting_events(&r.history(&todo).await), vec![("git_state".to_string(), Some("a".to_string()))]);
    let (_, branch) = r.wt(&run).await;
    r.timed_git(&dir, &["checkout", &branch]).await;
    r.resume(&run, json!({})).await.unwrap();
    assert_eq!(r.wait_status(&run, FlowRunStatus::Done).await.dispatches, 1);
    assert_eq!(r.timed_git(&dir, &["log", "-1", "--format=%s"]).await, "anycon: a #1");
    r.finish().await;
}

#[tokio::test]
async fn a_commit_that_fails_because_no_identity_is_set_pauses_git_state() {
    let mut r = Rig::new().await;
    // 仓库自己的配置里把身份清空：全局配置里的 `user.email` 被盖掉，提交失败
    r.git(&r.f.repo.clone(), &["config", "user.name", ""]);
    r.git(&r.f.repo.clone(), &["config", "user.email", ""]);
    install(r.td(), |_, _, _| reply("wrote", vec![file("a.txt", "a")]));
    let flow = r.put(vec![agent("a", json!({}))]).await;
    let (run, _) = r.start(&flow).await;
    let paused = r.wait_pause(&run, FlowPauseReason::GitState).await;
    let detail = paused.pause.as_ref().and_then(|p| p.detail.clone()).expect("a detail");
    assert!(!detail.is_empty() && detail.len() <= 2048, "{} bytes", detail.len());
    assert_eq!(r.execs(&run).await[0].exec.status, FlowExecStatus::Running);
    r.finish().await;
}

// ---------------------------------------------------------------- 进程退出没确认：持久、越过再次收进程

async fn unconfirmed_while_paused(reason: FlowPauseReason) -> (Rig, String) {
    let mut r = Rig::new().await;
    *r.td().fake.shutdown_delay.lock().unwrap() = Duration::from_secs(60);
    install_opt(r.td(), |_, _, _| None);
    let flow = r.put(vec![agent("a", json!({ "prompt": "STEP:a hold" }))]).await;
    let (run, _) = r.start(&flow).await;
    r.wait_run(&run, "a session", |_, e| e.first().is_some_and(|e| e.exec.session_id.is_some())).await;
    let sid = r.execs(&run).await[0].exec.session_id.clone().unwrap();
    r.wait_turn_open(&sid).await;
    // 运行先因为卡住暂停了（turn 还在跑）
    let stuck = FlowPause { reason, node: Some("a".into()), seq: Some(1), resume_at_ms: None, detail: None };
    sqlx::query("UPDATE flow_runs SET status = 'paused', pause = ? WHERE id = ?")
        .bind(serde_json::to_string(&stuck).unwrap())
        .bind(&run)
        .execute(r.td().ctx.store.pool())
        .await
        .unwrap();
    let (dir, branch) = r.wt(&run).await;
    std::fs::write(dir.join("a.txt"), "work").unwrap();
    let input = r.execs(&run).await[0].exec.input_sha.clone().unwrap();
    // 这一轮做完：收进程等了 `SHUTDOWN_TIMEOUT` 没确认，原来的暂停换成 `agent_exit_unconfirmed`
    r.td().fake.handle(0).release();
    let paused = r
        .wait_run(&run, "the pause names the unconfirmed exit", |r, _| {
            r.pause.as_ref().is_some_and(|p| p.detail.as_deref() == Some("agent_exit_unconfirmed"))
        })
        .await;
    assert_eq!(paused.pause.as_ref().map(|p| p.reason), Some(reason));
    // 之后再来几次：进程已经从会话上摘掉了，再收一次也不会让收尾提交
    for _ in 0..3 {
        r.wake_and_wait(&run).await;
    }
    assert_eq!(r.git(&dir, &["rev-parse", &branch]), input, "nothing was committed");
    assert_eq!(r.execs(&run).await[0].exec.status, FlowExecStatus::Running);
    (r, run)
}

#[tokio::test]
async fn an_unconfirmed_exit_while_the_run_is_already_paused_replaces_the_pause_and_never_commits() {
    let (r, _run) = unconfirmed_while_paused(FlowPauseReason::Stuck).await;
    r.finish().await;
}

#[tokio::test]
async fn an_unconfirmed_exit_keeps_a_user_pause_and_only_records_the_detail_without_event_or_push() {
    let (r, run) = unconfirmed_while_paused(FlowPauseReason::User).await;
    let todo = r.run(&run).await.todo_id;
    assert!(waiting_events(&r.history(&todo).await).is_empty());
    assert!(r.pushes(NotifyCategory::FlowWaiting).is_empty());
    r.finish().await;
}

#[tokio::test]
async fn retire_agent_keeps_answering_unconfirmed_after_the_process_was_detached() {
    let mut f = Fx::quiet().await;
    let s = f.ready("hello").await;
    *f.td.fake.shutdown_delay.lock().unwrap() = Duration::from_secs(60);
    let sessions = f.td.ctx.sessions.clone();
    assert_eq!(sessions.retire_agent(&s.id, true).await, anycon_daemon::sessions::RetireOutcome::Unconfirmed);
    // 进程已经摘掉了，但那次说过「可能还活着」：再问不能变成「没有进程」
    assert_eq!(sessions.retire_agent(&s.id, true).await, anycon_daemon::sessions::RetireOutcome::Unconfirmed);
    f.td.shutdown().await;
}

#[tokio::test]
async fn retire_agent_answers_retired_for_a_process_that_was_already_closed_by_someone_else() {
    let mut f = Fx::quiet().await;
    let s = f.ready("hello").await;
    let sessions = f.td.ctx.sessions.clone();
    assert_eq!(sessions.retire_agent(&s.id, true).await, anycon_daemon::sessions::RetireOutcome::Retired);
    assert_eq!(sessions.retire_agent(&s.id, true).await, anycon_daemon::sessions::RetireOutcome::Retired);
    f.td.shutdown().await;
}

// ---------------------------------------------------------------- 取消之后

#[tokio::test]
async fn a_cancelled_run_leaves_the_processes_a_person_starts_afterwards_alone() {
    let mut r = Rig::new().await;
    install(r.td(), |step, _, _| match step {
        "a" => FakeReply { delay: Duration::from_secs(20), ..Default::default() },
        _ => FakeReply { text: "working".into(), background_tasks: 1, ..Default::default() },
    });
    let flow = r.put(vec![agent("a", json!({}))]).await;
    let (run, _) = r.start(&flow).await;
    r.wait_run(&run, "a session", |_, e| e.first().is_some_and(|e| e.exec.session_id.is_some())).await;
    let sid = r.execs(&run).await[0].exec.session_id.clone().unwrap();
    r.wait_turn_open(&sid).await;
    let mut c = r.td().local_cli_client();
    let _: FlowRun = c.call(r.td(), methods::FLOW_RUN_CANCEL, json!({ "id": run })).await.unwrap();
    let h0 = r.td().fake.handle(0);
    assert!(
        eventually(T, || async { h0.shutdowns.load(Ordering::SeqCst) >= 1 }).await,
        "the run's own process was retired"
    );
    // 运行结束了，人接着用这个会话：新的进程里有后台任务
    let _: SessionSendResult = c
        .call(r.td(), methods::SESSION_SEND, json!({ "session_id": sid, "message_id": "human-1", "content": "hi" }))
        .await
        .unwrap();
    let started = eventually(T, || async {
        r.td().fake.handle_count() >= 2
            && r.td().ctx.sessions.flow_view(&sid).await.is_some_and(|v| v.background_tasks == 1)
    })
    .await;
    assert!(started, "the person's turn started a background task");
    let store = &r.td().ctx.store;
    let newest = store.session_turns_desc(&sid, 1).await.unwrap()[0].turn_id;
    let now = r.td().ctx.judge.clock().now();
    for turn in newest + 1..=newest + 20 {
        store.turn_start(&sid, turn, "", now).await.unwrap();
        store.turn_end(&sid, turn, now, "completed", None).await.unwrap();
    }
    for _ in 0..3 {
        r.wake_and_wait(&run).await;
    }
    assert_eq!(r.td().fake.handle(1).shutdowns.load(Ordering::SeqCst), 0, "the person's process was not touched");
    assert_eq!(r.td().ctx.sessions.flow_view(&sid).await.map(|v| v.background_tasks), Some(1));
    r.finish().await;
}

#[tokio::test]
async fn deleting_the_item_retires_the_process_of_its_running_step() {
    let mut r = Rig::new().await;
    install(r.td(), |_, _, _| FakeReply { delay: Duration::from_secs(20), ..Default::default() });
    let flow = r.put(vec![agent("a", json!({}))]).await;
    let (run, todo) = r.start(&flow).await;
    r.wait_run(&run, "a session", |_, e| e.first().is_some_and(|e| e.exec.session_id.is_some())).await;
    let sid = r.execs(&run).await[0].exec.session_id.clone().unwrap();
    r.wait_turn_open(&sid).await;
    let mut c = r.td().local_cli_client();
    let _: Empty = c.call(r.td(), methods::TODO_DELETE, json!({ "id": todo })).await.unwrap();
    let h0 = r.td().fake.handle(0);
    assert!(eventually(T, || async { h0.shutdowns.load(Ordering::SeqCst) >= 1 }).await, "the process was retired");
    r.finish().await;
}

// ---------------------------------------------------------------- 补要的消息没送到

#[tokio::test]
async fn a_re_ask_that_was_accepted_but_never_delivered_counts_as_an_interruption() {
    let mut r = Rig::new().await;
    install(r.td(), |step, n, _| match step {
        "a" if n == 1 => FakeReply { delay: Duration::from_millis(300), text: "no block".into(), ..Default::default() },
        "a" => reply(&with_block("ok", json!({ "verdict": "pass" })), vec![]),
        _ => reply(&with_block("ok", json!({ "verdict": "pass" })), vec![]),
    });
    let gate = Arc::new(tokio::sync::watch::channel(true).0);
    r.f.td.set_flow_boot(FlowBoot { no_passes: false, pass: Some(gated_pass(gate.clone())) });
    let flow = r.put(vec![agent("a", json!({ "outputs": verdict() }))]).await;
    let (run, _) = r.start_with(&flow, json!({ "limits": { "max_dispatches": 3 } })).await;
    r.wait_run(&run, "a session", |_, e| e.first().is_some_and(|e| e.exec.session_id.is_some())).await;
    gate.send_replace(false);
    let sid = r.execs(&run).await[0].exec.session_id.clone().unwrap();
    r.f.wait_status(&sid, SessionStatus::Idle).await;
    // 补要的消息收下了（记了 `reprompted`），可是 worktree 被占着，它没有开出 turn
    let row = r.td().ctx.store.get_worktree(&r.run(&run).await.worktree.unwrap().id).await.unwrap().unwrap();
    let cell = r.td().ctx.sessions.wt_cell(row);
    assert!(r.td().ctx.sessions.wt_begin_git(&cell, anycon_daemon::sessions::WtBusy::Committing));
    let p = SessionSendParams {
        session_id: sid.clone(),
        message_id: reask_message_id(&run, 1),
        content: "Your last message did not end with a valid anycon-output block: x".into(),
        attachments: vec![],
    };
    r.td().ctx.sessions.send(&Caller::flow(&run), p).await.unwrap();
    sqlx::query("UPDATE flow_execs SET reprompted = 1 WHERE run_id = ? AND seq = 1")
        .bind(&run)
        .execute(r.td().ctx.store.pool())
        .await
        .unwrap();
    gate.send_replace(true);
    r.td().ctx.flows.wait_idle().await;
    // 重启：积压里的消息没有保留
    r.f.td.restart().await;
    let done = r.wait_status(&run, FlowRunStatus::Done).await;
    let execs = r.execs(&run).await;
    assert_eq!(execs[0].exec.error.as_ref().map(|e| e.code.as_str()), Some("interrupted"), "{:?}", execs[0].exec);
    assert_eq!(execs.len(), 2);
    assert_eq!(done.dispatches, 2);
    r.f.td.shutdown().await;
}

// ---------------------------------------------------------------- 崩溃留下的会话

fn link(run: &str, todo: &str, cell: &Arc<anycon_daemon::sessions::WtCell>) -> anycon_daemon::sessions::FlowLink {
    anycon_daemon::sessions::FlowLink {
        todo_id: todo.into(),
        run_id: run.into(),
        seq: 1,
        node: "a".into(),
        title: "Mini · a".into(),
        worktree: cell.clone(),
    }
}

fn create_params(prompt: Option<&str>, message_id: Option<String>) -> SessionCreateParams {
    SessionCreateParams {
        project: Some("proj".into()),
        agent: "fake".into(),
        prompt: prompt.map(str::to_string),
        message_id,
        settings: Default::default(),
        attachments: vec![],
        workspace: None,
        origin_session: None,
    }
}

#[tokio::test]
async fn a_session_row_without_its_first_message_is_replaced_not_adopted() {
    let mut r = Rig::new().await;
    install(r.td(), |_, _, _| reply("ok", vec![file("a.txt", "a")]));
    r.td().ctx.flows.hooks.stop_after_exec_insert.store(true, Ordering::SeqCst);
    let flow = r.put(vec![agent("a", json!({}))]).await;
    let (run, todo) = r.start(&flow).await;
    r.wait_run(&run, "the exec row", |_, e| e.len() == 1).await;
    // 崩溃在 `create_session` 里面：会话行有了，第一条消息还没落库
    let cell = anycon_daemon::flows::worktree::ensure_run_worktree(&r.td().ctx, &run).await.unwrap();
    let orphan = r
        .td()
        .ctx
        .sessions
        .create_for_flow(&Caller::flow(&run), create_params(None, None), link(&run, &todo, &cell), None)
        .await
        .unwrap();
    assert_eq!(session_count(&r).await, 1);
    r.f.td.restart().await;
    r.wait_status(&run, FlowRunStatus::Done).await;
    assert_eq!(session_count(&r).await, 1, "exactly one session for the exec");
    let sid = r.execs(&run).await[0].exec.session_id.clone().unwrap();
    assert_ne!(sid, orphan.id, "the half-created session was replaced");
    assert!(r.td().ctx.store.find_user_message(&sid, &exec_message_id(&run, 1)).await.unwrap().is_some());
    r.f.td.shutdown().await;
}

#[tokio::test]
async fn a_session_created_with_the_exec_message_id_before_a_crash_is_adopted() {
    let mut r = Rig::new().await;
    install(r.td(), |_, _, _| reply("ok", vec![file("a.txt", "a")]));
    r.td().ctx.flows.hooks.stop_after_exec_insert.store(true, Ordering::SeqCst);
    let flow = r.put(vec![agent("a", json!({}))]).await;
    let (run, todo) = r.start(&flow).await;
    r.wait_run(&run, "the exec row", |_, e| e.len() == 1).await;
    let cell = anycon_daemon::flows::worktree::ensure_run_worktree(&r.td().ctx, &run).await.unwrap();
    let made = r
        .td()
        .ctx
        .sessions
        .create_for_flow(
            &Caller::flow(&run),
            create_params(Some("manual first message"), Some(exec_message_id(&run, 1))),
            link(&run, &todo, &cell),
            None,
        )
        .await
        .unwrap();
    // 它的第一轮做完（重启会打断还在跑的）
    r.f.wait_status(&made.id, SessionStatus::Idle).await;
    assert_eq!(r.execs(&run).await[0].exec.session_id, None);
    r.f.td.restart().await;
    r.wait_status(&run, FlowRunStatus::Done).await;
    assert_eq!(session_count(&r).await, 1, "no second session was opened");
    assert_eq!(r.execs(&run).await[0].exec.session_id.as_deref(), Some(made.id.as_str()));
    r.f.td.shutdown().await;
}

// ---------------------------------------------------------------- 锁里再看一次

#[tokio::test]
async fn the_node_pause_switch_is_checked_again_under_the_lock() {
    let mut r = Rig::new().await;
    install(r.td(), |_, _, _| reply("ok", vec![]));
    let gate = Arc::new(anycon_daemon::flows::sched::AnnounceGate::default());
    r.td().ctx.flows.hooks.gates.lock().unwrap().insert("before_dispatch_lock".into(), gate.clone());
    let flow = r.put(vec![agent("a", json!({}))]).await;
    let (run, _) = r.start(&flow).await;
    // 启动前的检查都过了，还没取清单锁：这时整体暂停
    tokio::time::timeout(T, gate.entered.notified()).await.expect("the pass reached the gate");
    let mut c = r.td().local_cli_client();
    let _: FlowConfigGetResult = c.call(r.td(), methods::FLOW_CONFIG_SET, json!({ "paused": true })).await.unwrap();
    gate.release.notify_one();
    let held = eventually(T, || async { r.td().ctx.flows.hold_of(&run) == Some(FlowHold::NodePaused) }).await;
    assert!(held, "the run is held, not dispatched");
    assert!(r.execs(&run).await.is_empty(), "no exec was inserted");
    assert_eq!(r.run(&run).await.dispatches, 0);
    r.finish().await;
}

// ---------------------------------------------------------------- 认领有内容的会话、agent 自己开的轮次、锁里的预算

#[tokio::test]
async fn a_half_created_session_that_already_has_a_message_is_adopted_not_deleted() {
    let mut r = Rig::new().await;
    install(r.td(), |_, _, _| reply("ok", vec![file("a.txt", "a")]));
    r.td().ctx.flows.hooks.stop_after_exec_insert.store(true, Ordering::SeqCst);
    let flow = r.put(vec![agent("a", json!({}))]).await;
    let (run, todo) = r.start(&flow).await;
    r.wait_run(&run, "the exec row", |_, e| e.len() == 1).await;
    // 会话行是 `(run, seq)` 的，里面已经有一条别的消息（不是 `exec_message_id` 那条）
    let cell = anycon_daemon::flows::worktree::ensure_run_worktree(&r.td().ctx, &run).await.unwrap();
    let made = r
        .td()
        .ctx
        .sessions
        .create_for_flow(&Caller::flow(&run), create_params(None, None), link(&run, &todo, &cell), None)
        .await
        .unwrap();
    let _: SessionSendResult = r
        .td()
        .local_cli_client()
        .call(
            r.td(),
            methods::SESSION_SEND,
            json!({
                "session_id": made.id, "message_id": "human-msg", "content": "a person's words",
            }),
        )
        .await
        .unwrap();
    r.wait_pause(&run, FlowPauseReason::TakenOver).await;
    r.f.wait(&made.id, "the human turn finished", |s| s.usage.turns >= 1).await;
    r.f.td.restart().await;
    r.wake_and_wait(&run).await;
    assert_eq!(r.run(&run).await.pause.unwrap().reason, FlowPauseReason::TakenOver);
    assert_eq!(r.execs(&run).await[0].exec.status, FlowExecStatus::Running);
    assert_eq!(r.execs(&run).await[0].exec.session_id.as_deref(), Some(made.id.as_str()));
    assert!(r.td().ctx.store.find_user_message(&made.id, "human-msg").await.unwrap().is_some(), "the message survived");
    assert_eq!(session_count(&r).await, 1);
    r.resume(&run, json!({})).await.unwrap();
    assert_eq!(r.wait_status(&run, FlowRunStatus::Done).await.dispatches, 1);
    r.f.td.shutdown().await;
}

#[tokio::test]
async fn a_cancelled_run_still_retires_a_process_whose_newest_turn_the_agent_started() {
    let mut r = Rig::new().await;
    install(r.td(), |_, _, _| FakeReply { text: "started a task".into(), background_tasks: 1, ..Default::default() });
    let flow = r.put(vec![agent("a", json!({}))]).await;
    let (run, _) = r.start(&flow).await;
    r.wait_run(&run, "a session", |_, e| e.first().is_some_and(|e| e.exec.session_id.is_some())).await;
    let sid = r.execs(&run).await[0].exec.session_id.clone().unwrap();
    let h = {
        let t = std::time::Instant::now();
        while r.td().fake.handle_count() == 0 {
            assert!(t.elapsed() < T);
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        r.td().fake.handle(0)
    };
    // 后台任务在跑，agent 自己又开了一轮（没有开启者）
    r.f.wait(&sid, "first turn done", |s| s.usage.turns >= 1).await;
    h.inject(anycon_agent_api::AgentEvent::TurnStarted).await;
    h.inject(anycon_agent_api::AgentEvent::Event(Event::TextDelta { text: "task output".into() })).await;
    h.inject(anycon_agent_api::AgentEvent::Event(Event::TextDone {})).await;
    h.inject(anycon_agent_api::AgentEvent::Event(Event::TurnDone {
        turn_id: 0,
        reason: TurnDoneReason::Completed,
        usage: None,
    }))
    .await;
    r.f.wait(&sid, "agent turn", |s| s.usage.turns >= 2).await;
    let mut c = r.td().local_cli_client();
    let _: FlowRun = c.call(r.td(), methods::FLOW_RUN_CANCEL, json!({ "id": run })).await.unwrap();
    assert!(
        eventually(T, || async { h.shutdowns.load(Ordering::SeqCst) >= 1 }).await,
        "the process with the agent's own turn was retired"
    );
    r.finish().await;
}

#[tokio::test]
async fn the_daily_budget_is_checked_again_under_the_lock_without_deadlocking_it() {
    let mut r = Rig::new().await;
    install(r.td(), |_, _, _| reply("ok", vec![]));
    let flow = r.put(vec![agent("a", json!({}))]).await;
    let (first, _) = r.start(&flow).await;
    r.wait_status(&first, FlowRunStatus::Done).await;
    let gate = Arc::new(anycon_daemon::flows::sched::AnnounceGate::default());
    r.td().ctx.flows.hooks.gates.lock().unwrap().insert("before_dispatch_lock".into(), gate.clone());
    let (second, _) = r.start(&flow).await;
    tokio::time::timeout(T, gate.entered.notified()).await.expect("the pass reached the gate");
    // 第二次运行的启动前检查都过了；这时把每天的次数调到已经用完（一次）
    let mut c = r.td().local_cli_client();
    let _: FlowConfigGetResult =
        c.call(r.td(), methods::FLOW_CONFIG_SET, json!({ "daily_dispatches": 1 })).await.unwrap();
    gate.release.notify_one();
    // 暂停要取清单锁：锁里忘了先放就会在这里死等，下面的等待超时
    let paused = r.wait_pause(&second, FlowPauseReason::Budget).await;
    assert_eq!(paused.dispatches, 0);
    assert!(r.execs(&second).await.is_empty());
    // 清单锁没有被占着
    let _free = tokio::time::timeout(Duration::from_secs(5), r.td().ctx.store.todo_lock().lock())
        .await
        .expect("the todo lock is free");
    drop(_free);
    r.finish().await;
}

// ---------------------------------------------------------------- 人的控制和限额续做

#[tokio::test]
async fn a_person_can_pause_without_stopping_the_turn_and_resume_from_the_written_state() {
    let mut r = Rig::new().await;
    install_opt(r.td(), |step, _, _| (step != "a").then(|| reply("done", vec![])));
    let flow = r.put(vec![agent("a", json!({ "prompt": "STEP:a hold" })), agent("b", json!({}))]).await;
    let (run, todo) = r.start(&flow).await;
    r.wait_run(&run, "a session", |_, e| e.first().is_some_and(|e| e.exec.session_id.is_some())).await;
    let sid = r.execs(&run).await[0].exec.session_id.clone().unwrap();
    r.wait_turn_open(&sid).await;
    let mut client = r.td().local_cli_client();
    let info: NodeInfo = client.call(r.td(), methods::NODE_INFO, json!({})).await.unwrap();
    assert!(info.capabilities.flow);
    let paused: FlowRun = client.call(r.td(), methods::FLOW_RUN_PAUSE, json!({ "id": run })).await.unwrap();
    assert_eq!(paused.pause.unwrap().reason, FlowPauseReason::User);
    let error = client.call::<FlowRun>(r.td(), methods::FLOW_RUN_PAUSE, json!({ "id": run })).await.unwrap_err();
    assert_eq!(error.data.unwrap().reason.as_deref(), Some("not_running"));
    r.wait_turn_open(&sid).await;
    r.td().fake.handle(0).release();
    r.wait_run(&run, "the first step closed out while paused", |r, e| {
        r.status == FlowRunStatus::Paused && e.len() == 1 && e[0].exec.status == FlowExecStatus::Ok
    })
    .await;
    assert!(waiting_events(&r.history(&todo).await).is_empty());
    assert!(r.pushes(NotifyCategory::FlowWaiting).is_empty());
    let unexpected = r.resume(&run, json!({ "loop": "again" })).await.unwrap_err();
    assert_eq!(unexpected.data.unwrap().field.as_deref(), Some("loop"));

    let resumed = r.resume(&run, json!({})).await.unwrap();
    assert_eq!((resumed.status, resumed.dispatches, resumed.last_seq), (FlowRunStatus::Running, 1, 1));
    r.wait_status(&run, FlowRunStatus::Done).await;
    assert!(r.history(&todo).await.iter().any(|event| {
        matches!(&event.data, TodoEventData::FlowResumed { by, .. } if by.kind == TodoSourceKind::Local)
    }));
    assert_eq!(r.audit("flow.resume").await.len(), 1);
    r.finish().await;
}

#[tokio::test]
async fn gate_approval_freezes_the_review_and_stop_finishes_the_run() {
    let mut r = Rig::new().await;
    install(r.td(), |step, _, _| match step {
        "plan" => reply(&with_block("draft", json!({ "items": [{ "name": "first" }] })), vec![]),
        "last" => reply("done", vec![]),
        _ => panic!("unexpected dispatch"),
    });
    let flow = r
        .put(vec![
            agent("plan", json!({ "outputs": { "items": { "type": "list", "max_items": 1, "fields": ["name"] } }})),
            json!({ "kind": "gate", "id": "review", "form": "review", "of": { "step": "plan", "field": "items" } }),
            json!({ "kind": "gate", "id": "confirm", "form": "confirm" }),
            agent("last", json!({})),
        ])
        .await;
    let (run, todo) = r.start(&flow).await;
    r.wait_status(&run, FlowRunStatus::Waiting).await;
    let mut client = r.td().local_cli_client();
    for bad in [json!([{"name": "x", "extra": "y"}]), json!([{"name": "é".repeat(1025)}])] {
        let err = client
            .call::<FlowRun>(
                r.td(),
                methods::FLOW_GATE_ANSWER,
                json!({
                    "run_id": run, "seq": 2, "decision": "approve", "approved": bad,
                }),
            )
            .await
            .unwrap_err();
        assert_eq!(err.data.unwrap().field.as_deref(), Some("approved"));
    }
    reject_gate_fields(&r, &run, 2, json!({"approved":[]}), &["choice", "answer"]).await;
    let edited = json!([{ "name": "edited" }]);
    let approved: FlowRun = client
        .call(
            r.td(),
            methods::FLOW_GATE_ANSWER,
            json!({
                "run_id": run, "seq": 2, "decision": "approve", "approved": edited,
            }),
        )
        .await
        .unwrap();
    assert_eq!((approved.status, approved.last_seq), (FlowRunStatus::Running, 2));
    let review = &r.execs(&run).await[1].exec;
    assert_eq!(review.outputs["approved"], edited);
    assert!(review.draft.is_none());
    assert_eq!(review.decided_by.as_ref().unwrap().kind, TodoSourceKind::Local);
    let err = client
        .call::<FlowRun>(
            r.td(),
            methods::FLOW_GATE_ANSWER,
            json!({
                "run_id": run, "seq": 2, "decision": "stop",
            }),
        )
        .await
        .unwrap_err();
    assert_eq!(err.data.unwrap().reason.as_deref(), Some("not_waiting"));

    r.wait_run(&run, "confirmation gate", |run, _| run.gate.as_ref().is_some_and(|g| g.seq == 3)).await;
    reject_gate_fields(&r, &run, 3, json!({}), &["choice", "answer", "approved"]).await;
    let stopped: FlowRun = client
        .call(
            r.td(),
            methods::FLOW_GATE_ANSWER,
            json!({
                "run_id": run, "seq": 3, "decision": "stop",
            }),
        )
        .await
        .unwrap();
    assert_eq!(stopped.status, FlowRunStatus::Cancelled);
    let execs = r.execs(&run).await;
    assert_eq!(execs[2].exec.error.as_ref().unwrap().code, "stopped");
    assert!(execs[2].exec.finished_ms.is_some());
    assert_eq!(execs.len(), 3);
    let events = r.history(&todo).await;
    assert_eq!(events.iter().filter(|e| matches!(e.data, TodoEventData::FlowResumed { .. })).count(), 1);
    assert!(matches!(
        events.first().unwrap().data,
        TodoEventData::FlowFinished { outcome: FlowRunOutcome::Cancelled, .. }
    ));
    let audit = r.audit("flow.gate").await;
    assert_eq!(audit.len(), 2);
    assert_eq!(audit[0].detail, json!({ "seq": 2, "node": "review", "decision": "approve", "items": 1 }));
    assert_eq!(audit[1].detail["decision"], "stop");
    r.finish().await;
}

#[tokio::test]
async fn loop_again_advances_past_the_paused_round_for_both_loop_reasons() {
    let mut r = Rig::new().await;
    for (max, reason) in [(2, FlowPauseReason::LoopMax), (4, FlowPauseReason::NoProgress)] {
        install(r.td(), |_, n, _| {
            reply(
                &with_block(
                    "verdict",
                    json!({
                        "verdict": if n == 3 { "pass" } else { "changes" }
                    }),
                ),
                vec![],
            )
        });
        let flow = r
            .put(vec![json!({
                "kind": "loop", "id": "cycle", "max": max,
                "until": { "all": [{ "ref": { "step": "work", "field": "verdict" }, "op": "eq", "value": "pass" }] },
                "body": [agent("work", json!({ "outputs": verdict() }))]
            })])
            .await;
        let (run, _) = r.start_with(&flow, json!({ "limits": { "max_dispatches": 6 } })).await;
        let paused = r.wait_pause(&run, reason).await;
        assert_eq!(paused.dispatches, 2);
        let pause = paused.pause.unwrap();
        assert_eq!(pause.node.as_deref(), Some("cycle"));
        assert_eq!(pause.seq, Some(paused.last_seq));
        let last = r.td().ctx.store.flow_exec_get(&run, pause.seq.unwrap()).await.unwrap().unwrap();
        assert!(last.lane.is_none());
        assert_eq!(last.at, vec![FlowAt { node: "cycle".into(), index: 2 }]);
        let err = r.resume(&run, json!({})).await.unwrap_err();
        assert_eq!(err.data.unwrap().field.as_deref(), Some("loop"));
        assert_eq!(r.resume(&run, json!({ "loop": "again" })).await.unwrap().status, FlowRunStatus::Running);
        assert_eq!(r.wait_status(&run, FlowRunStatus::Done).await.dispatches, 3);
        let overrides = r.td().ctx.store.flow_run_overrides(&run).await.unwrap().unwrap();
        assert_eq!(overrides.loops["cycle"].progress_ok_through_round, 2);
        assert_eq!(overrides.loops["cycle"].extra_rounds, u32::from(max == 2));

        install(r.td(), |_, _, _| reply(&with_block("verdict", json!({ "verdict": "changes" })), vec![]));
        let (proceed, _) = r.start(&flow).await;
        assert_eq!(r.wait_pause(&proceed, reason).await.dispatches, 2);
        r.resume(&proceed, json!({ "loop": "proceed" })).await.unwrap();
        assert_eq!(r.wait_status(&proceed, FlowRunStatus::Done).await.dispatches, 2);
        let overrides = r.td().ctx.store.flow_run_overrides(&proceed).await.unwrap().unwrap();
        assert_eq!(overrides.loops["cycle"].proceed_at_round, Some(2));
    }
    r.finish().await;
}

fn limit_reply(reset_at_ms: u64) -> FakeReply {
    FakeReply {
        error: Some(("usage_limit".into(), Some(reset_at_ms))),
        end: TurnDoneReason::Error,
        ..Default::default()
    }
}

#[tokio::test]
async fn a_timed_resume_reuses_the_session_and_has_no_human_resume_event() {
    let mut r = Rig::new().await;
    let reset = r.td().ctx.judge.clock().now() + 3_600_000;
    let counts = install(r.td(), move |step, n, _| match (step, n) {
        ("a", 1) => limit_reply(reset),
        ("continue", 1) => limit_reply(reset + 1_800_000),
        ("continue", 2) => reply("finished both limits", vec![]),
        _ => panic!("unexpected step {step} #{n}"),
    });
    let flow = r.put(vec![agent("a", json!({}))]).await;
    let (run, todo) = r.start(&flow).await;
    let at = r.wait_pause(&run, FlowPauseReason::UsageLimit).await.pause.unwrap().resume_at_ms.unwrap();
    let sid = r.execs(&run).await[0].exec.session_id.clone().unwrap();
    assert_eq!(r.execs(&run).await[0].limit_hits, 1);
    r.td().ctx.judge.clock().set(at);
    // 直接等定时；不手动叫醒运行。
    let second = r
        .wait_run(&run, "a second timed pause", |run, execs| {
            run.pause.as_ref().is_some_and(|p| p.reason == FlowPauseReason::UsageLimit) && execs[0].limit_hits == 2
        })
        .await;
    r.td().ctx.judge.clock().set(second.pause.unwrap().resume_at_ms.unwrap());
    let done = r.wait_status(&run, FlowRunStatus::Done).await;
    assert_eq!(done.dispatches, 1);
    assert_eq!(r.execs(&run).await[0].exec.session_id.as_deref(), Some(sid.as_str()));
    for hit in 1..=2 {
        let mid = continue_message_id(&run, 1, hit);
        let turn = r.td().ctx.store.turn_of_message(&sid, &mid).await.unwrap();
        assert_eq!(turn, Some(u64::from(hit) + 1));
    }
    assert_eq!(counts.lock().unwrap()["continue"], 2);
    assert!(!r.history(&todo).await.iter().any(|e| matches!(e.data, TodoEventData::FlowResumed { .. })));
    assert_eq!(r.audit("flow.resume").await.len(), 2);
    assert!(r.pushes(NotifyCategory::FlowWaiting).is_empty());
    r.finish().await;
}

#[tokio::test]
async fn a_person_can_resume_an_untimed_usage_limit_without_dispatching_again() {
    let mut r = Rig::new().await;
    let reset = r.td().ctx.judge.clock().now() + 30 * 3_600_000;
    install(r.td(), move |step, _, _| if step == "a" { limit_reply(reset) } else { reply("done", vec![]) });
    let flow = r.put(vec![agent("a", json!({}))]).await;
    let (run, todo) = r.start(&flow).await;
    let paused = r.wait_pause(&run, FlowPauseReason::UsageLimit).await;
    assert_eq!(paused.pause.unwrap().resume_at_ms, None);
    let sid = r.execs(&run).await[0].exec.session_id.clone().unwrap();
    assert_eq!(r.resume(&run, json!({})).await.unwrap().status, FlowRunStatus::Running);
    assert_eq!(r.wait_status(&run, FlowRunStatus::Done).await.dispatches, 1);
    let turns = r.td().ctx.store.session_turns_desc(&sid, 2).await.unwrap();
    assert_eq!(turns[0].message_id, continue_message_id(&run, 1, 1));
    assert_eq!(turns[0].opened_by.as_deref(), Some(run.as_str()));
    assert!(r.history(&todo).await.iter().any(|e| matches!(e.data, TodoEventData::FlowResumed { .. })));
    r.finish().await;
}

#[tokio::test]
async fn a_human_send_replaces_a_timed_limit_and_cancels_the_timer() {
    let mut r = Rig::new().await;
    let reset = r.td().ctx.judge.clock().now() + 3_600_000;
    let counts =
        install(r.td(), move |step, _, _| if step == "a" { limit_reply(reset) } else { reply("finished", vec![]) });
    let flow = r.put(vec![agent("a", json!({}))]).await;
    let (run, todo) = r.start(&flow).await;
    let at = r.wait_pause(&run, FlowPauseReason::UsageLimit).await.pause.unwrap().resume_at_ms.unwrap();
    let sid = r.execs(&run).await[0].exec.session_id.clone().unwrap();
    let _: SessionSendResult = r
        .td()
        .local_cli_client()
        .call(
            r.td(),
            methods::SESSION_SEND,
            json!({
                "session_id": sid, "message_id": "human-send", "content": "I will finish this",
            }),
        )
        .await
        .unwrap();
    assert_eq!(r.wait_pause(&run, FlowPauseReason::TakenOver).await.pause.unwrap().resume_at_ms, None);
    r.f.wait(&sid, "human turn completed", |s| s.usage.turns >= 2).await;
    r.td().ctx.judge.clock().set(at);
    r.wake_and_wait(&run).await;
    assert_eq!(r.run(&run).await.pause.unwrap().reason, FlowPauseReason::TakenOver);
    assert_eq!(r.execs(&run).await[0].exec.status, FlowExecStatus::Running);
    assert_eq!(waiting_events(&r.history(&todo).await), vec![("taken_over".to_string(), Some("a".into()))]);
    assert!(r.pushes(NotifyCategory::FlowWaiting).is_empty());
    r.resume(&run, json!({})).await.unwrap();
    assert_eq!(r.wait_status(&run, FlowRunStatus::Done).await.dispatches, 1);
    assert_eq!(counts.lock().unwrap().get("continue"), None);
    r.finish().await;
}

#[tokio::test]
async fn a_stuck_resume_restarts_the_clock_and_leaves_the_active_turn_running() {
    let mut r = Rig::new().await;
    let ctx = r.td().ctx.clone();
    let clock = ctx.judge.clock();
    let now = clock.now();
    clock.set(now);
    r.td().ctx.flows.hooks.stuck_after_ms.store(60_000, Ordering::SeqCst);
    r.td().ctx.flows.hooks.stuck_check_ms.store(5_000, Ordering::SeqCst);
    install_opt(r.td(), |_, _, _| None);
    let flow = r.put(vec![agent("a", json!({ "prompt": "STEP:a hold" }))]).await;
    let (run, _) = r.start(&flow).await;
    r.wait_run(&run, "a session", |_, execs| execs.first().is_some_and(|e| e.exec.session_id.is_some())).await;
    let sid = r.execs(&run).await[0].exec.session_id.clone().unwrap();
    r.wait_turn_open(&sid).await;
    clock.set(now + 70_000);
    r.wait_pause(&run, FlowPauseReason::Stuck).await;
    assert_eq!(r.resume(&run, json!({})).await.unwrap().status, FlowRunStatus::Running);
    clock.set(now + 76_000);
    r.wake_and_wait(&run).await;
    assert_eq!(r.run(&run).await.status, FlowRunStatus::Running);
    r.wait_turn_open(&sid).await;
    clock.set(now + 136_000);
    r.wait_pause(&run, FlowPauseReason::Stuck).await;
    assert_eq!(r.execs(&run).await[0].exec.session_id.as_deref(), Some(sid.as_str()));
    r.td().fake.handle(0).release();
    r.finish().await;
}

#[tokio::test]
async fn an_internal_send_into_the_current_session_does_not_take_the_todo_lock_or_pause() {
    let mut r = Rig::new().await;
    r.td().ctx.flows.hooks.stop_after_exec_insert.store(true, Ordering::SeqCst);
    install(r.td(), |_, _, _| reply("finished", vec![]));
    let flow = r.put(vec![agent("a", json!({}))]).await;
    let (run, todo) = r.start(&flow).await;
    r.wait_run(&run, "current exec", |_, e| e.len() == 1).await;
    let cell = anycon_daemon::flows::worktree::ensure_run_worktree(&r.td().ctx, &run).await.unwrap();
    let caller = Caller::flow(&run);
    let made = r
        .td()
        .ctx
        .sessions
        .create_for_flow(&caller, create_params(None, None), link(&run, &todo, &cell), None)
        .await
        .unwrap();
    let guard = r.td().ctx.store.todo_lock().lock().await;
    tokio::time::timeout(
        T,
        r.td().ctx.sessions.send(
            &caller,
            SessionSendParams {
                session_id: made.id.clone(),
                message_id: "flow-send".into(),
                content: "the flow".into(),
                attachments: vec![],
            },
        ),
    )
    .await
    .expect("the internal caller must return while the todo lock is held")
    .unwrap();
    drop(guard);
    assert_eq!(r.run(&run).await.status, FlowRunStatus::Running);
    assert!(waiting_events(&r.history(&todo).await).is_empty());
    r.finish().await;
}

#[tokio::test]
async fn resuming_a_stuck_step_can_close_out_after_turn_done_with_background_tasks() {
    let mut r = Rig::new().await;
    let now = r.td().ctx.judge.clock().now();
    r.td().ctx.judge.clock().set(now);
    r.td().ctx.flows.hooks.stuck_after_ms.store(60_000, Ordering::SeqCst);
    r.td().ctx.flows.hooks.stuck_check_ms.store(5_000, Ordering::SeqCst);
    install(r.td(), |_, _, _| FakeReply { text: "done".into(), background_tasks: 1, ..Default::default() });
    let flow = r.put(vec![agent("a", json!({}))]).await;
    let (run, _) = r.start(&flow).await;
    r.wait_run(&run, "a session", |_, execs| execs.first().is_some_and(|e| e.exec.session_id.is_some())).await;
    let sid = r.execs(&run).await[0].exec.session_id.clone().unwrap();
    assert!(
        eventually(T, || async {
            r.td().ctx.sessions.flow_view(&sid).await.is_some_and(|v| !v.turn_running && v.background_tasks == 1)
        })
        .await
    );
    r.td().ctx.judge.clock().set(now + 70_000);
    r.wait_pause(&run, FlowPauseReason::Stuck).await;
    r.resume(&run, json!({})).await.unwrap();
    assert_eq!(r.wait_status(&run, FlowRunStatus::Done).await.dispatches, 1);
    assert_eq!(r.td().fake.handle(0).shutdowns.load(Ordering::SeqCst), 1);
    r.finish().await;
}

fn ask() -> Value {
    json!({"kind":"gate","id":"ask","form":"question","note":"Proceed?","options":[{"value":"yes","label":"Go"},{"value":"no"}]})
}

fn route(id: &str, body: Value, otherwise: Value) -> Value {
    let when = json!({"all":[{"ref":{"step":"ask","field":"choice"},"op":"eq","value":"yes"}]});
    json!({"kind":"choice","id":id,"branches":[{"when":when,"body":body}],"otherwise":otherwise})
}

async fn answer_gate(r: &Rig, id: &str, seq: u64, mut p: Value) -> Result<FlowRun, RpcError> {
    p["run_id"] = json!(id);
    p["seq"] = json!(seq);
    if p.get("decision").is_none() {
        p["decision"] = json!("approve");
    }
    r.td().local_cli_client().call(r.td(), methods::FLOW_GATE_ANSWER, p).await
}

async fn reject_gate_fields(r: &Rig, id: &str, seq: u64, base: Value, fields: &[&str]) {
    for field in fields {
        let mut p = base.clone();
        p[field] = if *field == "approved" { json!([]) } else { json!("yes") };
        let err = answer_gate(r, id, seq, p).await.unwrap_err();
        assert_eq!(code(&err), ErrorCode::Invalid);
        assert_eq!(err.data.unwrap().field.as_deref(), Some(*field));
    }
}

#[tokio::test]
async fn questions_route_to_the_first_match_and_answers_reach_the_agent() {
    let mut r = Rig::new().await;
    let seen: Arc<Mutex<Vec<String>>> = Arc::default();
    let record = seen.clone();
    install(r.td(), move |_, _, req| {
        record.lock().unwrap().push(req.content.clone());
        reply("done", vec![])
    });
    let work = agent(
        "work",
        json!({"inputs":[{"ref":{"step":"ask","field":"answer"},"label":"Advice"},{"ref":{"step":"ask","field":"choice"}}]}),
    );
    let mut choice = route("route", json!([work]), json!([]));
    let second = json!({"when":choice["branches"][0]["when"],"body":[agent("wrong",json!({}))]});
    choice["branches"].as_array_mut().unwrap().push(second);
    let flow = r.put(vec![ask(), choice]).await;
    let (run, _) = r.start(&flow).await;
    let waiting = r.wait_status(&run, FlowRunStatus::Waiting).await;
    assert_eq!(waiting.gate.unwrap().form, FlowGateForm::Question);
    assert!(r.execs(&run).await[0].exec.draft.is_none());
    for (params, field) in [
        (json!({}), "choice"),
        (json!({"choice":"Go"}), "choice"),
        (json!({"choice":1}), "choice"),
        (json!({"choice":"yes","answer":true}), "answer"),
        (json!({"choice":"yes","approved":"wrong"}), "approved"),
        (json!({"choice":"yes","answer":"a\0b"}), "answer"),
        (json!({"choice":"yes","answer":"é".repeat(2049)}), "answer"),
        (json!({"choice":"yes","approved":[]}), "approved"),
    ] {
        let e = answer_gate(&r, &run, 1, params).await.unwrap_err();
        assert_eq!(code(&e), ErrorCode::Invalid);
        assert_eq!(e.data.unwrap().field.as_deref(), Some(field));
    }
    answer_gate(&r, &run, 1, json!({"choice":"yes","answer":"  private\r\nline\t2\r  "})).await.unwrap();
    let done = r.wait_status(&run, FlowRunStatus::Done).await;
    assert_eq!(done.dispatches, 1);
    let rows = r.execs(&run).await;
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0].exec.outputs["choice"], "yes");
    assert_eq!(rows[0].exec.outputs["answer"], "private\nline\t2");
    assert!(rows[0].exec.decided_by.is_some());
    assert_eq!(rows[1].kind, FlowExecKind::Choice);
    assert_eq!((rows[1].exec.branch, rows[1].exec.status), (Some(1), FlowExecStatus::Ok));
    assert!(rows[1].exec.at.is_empty() && rows[1].exec.finished_ms.is_some());
    assert_eq!(rows[2].exec.node, "work");
    assert!(r.exec_notes().iter().any(|n| n.run_id == run && n.exec.seq == 2 && n.exec.branch == Some(1)));
    let msg = seen.lock().unwrap()[0].clone();
    assert!(msg.contains("Answer \"Advice\" (written by the user during this run). Every line starts with \"> \":\n> private\n> line\t2\nEnd of answer \"Advice\"."));
    assert!(msg.contains("Answer \"ask\" (written by the user during this run). Every line starts with \"> \":\n> yes"));
    assert_eq!(r.audit("flow.gate").await[0].detail, json!({"seq":1,"node":"ask","decision":"approve","choice":"yes"}));
    r.finish().await;
}

#[tokio::test]
async fn otherwise_and_no_match_are_recorded_and_replayed_after_restart() {
    let mut r = Rig::new().await;
    let never = json!([{"kind":"gate","id":"never","form":"confirm"}]);
    let mut skip = route("skip", never, json!([]));
    skip.as_object_mut().unwrap().remove("otherwise");
    let fallback = json!([{"kind":"gate","id":"text","form":"question","note":"why?"}]);
    let flow = r.put(vec![ask(), skip, route("fallback", json!([]), fallback)]).await;
    let (run, _) = r.start(&flow).await;
    r.wait_status(&run, FlowRunStatus::Waiting).await;
    answer_gate(&r, &run, 1, json!({"choice":"no"})).await.unwrap();
    r.wait_run(&run, "text", |run, _| run.gate.as_ref().is_some_and(|g| g.node == "text")).await;
    let h = r.execs(&run).await;
    assert_eq!(h[0].exec.outputs["answer"], "");
    assert_eq!((h[1].exec.branch, h[2].exec.branch), (Some(0), Some(0)));
    // 人为改变上游输入以区分重算和重放；重算会在 never 停下。
    sqlx::query("UPDATE flow_execs SET outputs=? WHERE run_id=? AND seq=1")
        .bind(json!({"choice":"yes","answer":""}).to_string())
        .bind(&run)
        .execute(r.td().ctx.store.pool())
        .await
        .unwrap();
    r.f.td.restart().await;
    reject_gate_fields(&r, &run, 4, json!({"answer":"x"}), &["choice", "approved"]).await;
    for bad in [json!({}), json!({"answer":" \n\t "})] {
        let err = answer_gate(&r, &run, 4, bad).await.unwrap_err();
        assert_eq!(err.data.unwrap().field.as_deref(), Some("answer"));
    }
    answer_gate(&r, &run, 4, json!({"answer":"ok"})).await.unwrap();
    let done = r.wait_status(&run, FlowRunStatus::Done).await;
    assert_eq!((done.last_seq, done.dispatches), (4, 0));
    let h = r.execs(&run).await;
    assert_eq!(h[3].exec.outputs.len(), 1);
    assert_eq!(h[3].exec.outputs["answer"], "ok");
    assert_eq!(h[2].exec.branch, Some(0));
    let (run, _) = r.start(&flow).await;
    r.wait_status(&run, FlowRunStatus::Waiting).await;
    answer_gate(&r, &run, 1, json!({"decision":"stop","approved":false,"choice":"invalid","answer":"secret"}))
        .await
        .unwrap();
    assert!(r.execs(&run).await[0].exec.outputs.is_empty());
    let entry = r.audit("flow.gate").await.into_iter().find(|e| e.target.as_deref() == Some(&run)).unwrap();
    assert_eq!(entry.detail, json!({"seq":1,"node":"ask","decision":"stop"}));
    r.finish().await;
}

#[tokio::test]
async fn choices_use_the_loop_round_as_their_position() {
    let mut r = Rig::new().await;
    install(r.td(), |_, _, _| reply("done", vec![]));
    let choice = route("b", json!([agent("work", json!({}))]), json!([]));
    let flow = r
        .put(vec![json!({
            "kind":"loop", "id":"l", "max":3,
            "until":{"all":[{"ref":{"step":"ask","field":"choice"},"op":"eq","value":"yes"}]},
            "body":[ask(),choice]
        })])
        .await;
    let (run, _) = r.start(&flow).await;
    for (seq, value) in [(1, "no"), (3, "yes")] {
        r.wait_run(&run, "question", |run, _| run.gate.as_ref().is_some_and(|g| g.seq == seq)).await;
        answer_gate(&r, &run, seq, json!({"choice":value})).await.unwrap();
    }
    r.wait_status(&run, FlowRunStatus::Done).await;
    let h = r.execs(&run).await;
    assert_eq!(h.len(), 5);
    assert_eq!((h[1].exec.branch, h[3].exec.branch), (Some(0), Some(1)));
    assert_eq!(h[1].exec.at, [FlowAt { node: "l".into(), index: 1 }]);
    assert_eq!(h[3].exec.at, [FlowAt { node: "l".into(), index: 2 }]);
    assert_eq!(h[4].exec.at, h[3].exec.at);
    r.finish().await;
}

#[path = "flow_exec/routing.rs"]
mod routing;

#[tokio::test]
async fn one_pass_records_all_fifty_empty_branches() {
    let mut r = Rig::new().await;
    install(r.td(), |_, _, _| reply(&with_block("items", json!({"items":vec![json!({"name":"x"});50]})), vec![]));
    let source = agent("source", json!({"outputs":{"items":{"type":"list","max_items":50,"fields":["name"]}}}));
    let skip = route("route", json!([{"kind":"gate","id":"g","form":"confirm"}]), json!([]));
    let map = json!({"kind":"map","id":"m","max":50,"over":{"step":"source","field":"items"},"body":[skip]});
    let flow = r.put(vec![source, ask(), map]).await;
    let (run, _) = r.start(&flow).await;
    r.wait_status(&run, FlowRunStatus::Waiting).await;
    r.f.td.set_flow_boot(FlowBoot { no_passes: true, pass: None });
    let ctx = &r.td().ctx;
    ctx.flows.wait_idle().await;
    answer_gate(&r, &run, 2, json!({"choice":"no"})).await.unwrap();
    let mut cache = RunCache::new(ctx.judge.clock().now());
    let next = exec::pass(ctx, &run, &mut cache).await;
    let rows = r.execs(&run).await;
    assert_eq!(rows.len(), 52);
    for (i, row) in rows[2..].iter().enumerate() {
        assert_eq!(row.exec.node, "route");
        assert_eq!(row.exec.at, [FlowAt { node: "m".into(), index: i as u32 + 1 }]);
        assert_eq!(row.exec.branch, Some(0));
    }
    assert_eq!(next, Next::Exit);
    assert_eq!(r.run(&run).await.status, FlowRunStatus::Done);
    r.finish().await;
}
