//! 远程检查的 B 侧（docs/spec/daemon.md § 30.22「测试」）：真调度器、真 git，节点 C 是一个假对端，
//! 拒绝、断线、`bundle_missing` 这些靠它造出来。

use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

use anycon_protocol::*;
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};

use super::background::State;
use super::engine;
use super::run_store::ExecRow;
use super::sched::AnnounceGate;
use crate::client::{TestRequest, TestTransport};
use crate::mirror::link::test_status;
use crate::testutil::{eventually, TestClient, TestDaemon};
use crate::worktree::err_reason;

const NODE: &str = "c";
const REMOTE: &str = "remote-proj";
const WAIT: Duration = Duration::from_secs(30);
/// 检查输出里的标记：不许出现在审计里。
const SECRET: &str = "OUTPUT-SECRET";

fn checks(max: u32) -> MirrorChecksStatus {
    MirrorChecksStatus {
        projects: vec![MirrorCheckProject {
            project: REMOTE.into(),
            names: vec!["test".into(), "lint".into(), "later".into()],
            defined: vec!["test".into(), "lint".into()],
        }],
        remaining: 100,
        max,
    }
}

fn check(id: &str) -> Value {
    json!({"kind":"check","id":id,"name":"test"})
}

fn agent(id: &str) -> Value {
    json!({"kind":"agent","id":id,"role":"w","prompt":format!("STEP:{id} hold")})
}

fn remote(steps: &[&str]) -> Value {
    steps
        .iter()
        .map(|s| (s.to_string(), json!({"node":NODE,"project":REMOTE})))
        .collect::<serde_json::Map<_, _>>()
        .into()
}

struct Rig {
    td: TestDaemon,
    peer: TestTransport,
    c: TestClient,
    repo: PathBuf,
    max: u32,
    online: bool,
}

impl Rig {
    async fn new(max: u32) -> Rig {
        let td = TestDaemon::start_git(&[]).await;
        let repo = td.new_repo("proj");
        td.ctx.flows.hooks.retry_ms.store(10, Ordering::SeqCst);
        let peer = td.ctx.mirror_links.add_test_peer(&td.ctx, NODE, Some(checks(max))).await;
        let c = td.local_cli_client();
        Rig { td, peer, c, repo, max, online: true }
    }

    fn set_online(&mut self, online: bool) {
        self.online = online;
        self.peer.online(online);
    }

    /// 下一个发给 C 的请求；读状态的顺手答掉，C 不在线时的请求直接丢掉（应答通道关闭，B 当成发不出去）。
    async fn next(&mut self) -> TestRequest {
        loop {
            let request = self.peer.next().await;
            if !self.online {
                continue;
            }
            if request.method == methods::MIRROR_STATUS {
                request.reply(json!(test_status(Some(checks(self.max)))));
                continue;
            }
            return request;
        }
    }

    async fn expect(&mut self, method: &str) -> TestRequest {
        let request = self.next().await;
        assert_eq!(request.method, method, "{}", request.params);
        request
    }

    /// 收下一个 `mirror.check_start` 并接受，返回它的参数。
    /// 一段时间里 B 什么都没发（读状态不算）。
    async fn silent(&mut self) {
        if let Ok(request) = tokio::time::timeout(Duration::from_millis(700), self.next()).await {
            panic!("unexpected {} {}", request.method, request.params);
        }
    }

    /// 同 [`Rig::expect`]，跳过丢掉没用上的 bundle 的请求（它们不等结果，先后不定）。
    async fn expect_upload(&mut self, method: &str) -> TestRequest {
        loop {
            let request = self.next().await;
            if request.method == methods::BLOB_DISCARD && method != methods::BLOB_DISCARD {
                request.reply(json!({}));
                continue;
            }
            assert_eq!(request.method, method, "{}", request.params);
            return request;
        }
    }

    /// 重启 B 并重新装上假对端，节点此后给的同时上限是 `max`。
    async fn restart(&mut self, max: u32) {
        self.td.restart().await;
        self.td.ctx.flows.hooks.retry_ms.store(10, Ordering::SeqCst);
        self.max = max;
        self.peer = self.td.ctx.mirror_links.add_test_peer(&self.td.ctx, NODE, Some(checks(max))).await;
        self.c = self.td.local_cli_client();
    }

    async fn pause(&mut self, id: &str) {
        let _: FlowRun = self.c.call(&self.td, methods::FLOW_RUN_PAUSE, json!({"id":id})).await.unwrap();
    }

    async fn accept(&mut self) -> Value {
        let request = self.expect(methods::MIRROR_CHECK_START).await;
        let params = request.params.clone();
        request.reply(json!({"accepted_ms":1}));
        params
    }

    fn done(&self, params: &Value, result: &str) {
        self.peer.notify(methods::MIRROR_CHECK_DONE, done(params, result));
    }

    async fn put(&mut self, body: Vec<Value>) -> (String, String) {
        let flow = uuid::Uuid::new_v4().to_string();
        let _: Flow = self
            .c
            .call(
                &self.td,
                methods::FLOW_PUT,
                json!({"flow":{"id":flow,"name":"Remote","format":1,"roles":{"w":{}},"body":body}}),
            )
            .await
            .unwrap();
        let todo: Todo = self
            .c
            .call(
                &self.td,
                methods::TODO_ADD,
                json!({"id":uuid::Uuid::new_v4().to_string(),"title":"Remote","project":"proj"}),
            )
            .await
            .unwrap();
        (flow, todo.id)
    }

    async fn try_start(&mut self, ids: &(String, String), checks: Value) -> Result<FlowStartResult, RpcError> {
        self.c
            .call(
                &self.td,
                methods::FLOW_START,
                json!({"flow_id":ids.0,"todo_id":ids.1,"checks":checks,"roles":{"w":{"no_push":false}},
                       "limits":{"max_dispatches":20}}),
            )
            .await
    }

    async fn start(&mut self, body: Vec<Value>, steps: &[&str]) -> String {
        let ids = self.put(body).await;
        self.try_start(&ids, remote(steps)).await.unwrap().run.id
    }

    async fn run(&self, id: &str) -> FlowRun {
        self.td.ctx.store.flow_run_get(id).await.unwrap().unwrap()
    }

    async fn execs(&self, id: &str) -> Vec<ExecRow> {
        self.td.ctx.store.flow_execs_all(id).await.unwrap()
    }

    async fn wait(&self, id: &str, pred: impl Fn(&FlowRun, &[ExecRow]) -> bool) -> FlowRun {
        assert!(
            eventually(WAIT, || async { pred(&self.run(id).await, &self.execs(id).await) }).await,
            "run: {:?}; execs: {:?}",
            self.run(id).await,
            self.execs(id).await
        );
        self.run(id).await
    }

    async fn finished(&self, id: &str) -> FlowRun {
        self.wait(id, |r, _| r.status == FlowRunStatus::Done).await
    }

    async fn paused(&self, id: &str, reason: FlowPauseReason, detail: &str) -> FlowRun {
        self.wait(id, |r, _| {
            r.pause.as_ref().is_some_and(|p| p.reason == reason && p.detail.as_deref() == Some(detail))
        })
        .await
    }

    async fn resume(&mut self, id: &str) {
        let _: FlowRun = self.c.call(&self.td, methods::FLOW_RUN_RESUME, json!({"id":id})).await.unwrap();
    }

    /// 让正在跑的 agent 步骤在运行分支上写一个文件然后结束。
    async fn finish_agent(&self, run: &str, file: &str) {
        self.wait(run, |_, es| es.iter().any(running_agent)).await;
        let exec = self.execs(run).await.into_iter().find(running_agent).unwrap().exec;
        let sid = exec.session_id.unwrap();
        assert!(
            eventually(WAIT, || async {
                let turns = self.td.ctx.store.session_turns_desc(&sid, 1).await.unwrap();
                turns.first().is_some_and(|t| t.ended_ms.is_none())
            })
            .await
        );
        let base = self.td.ctx.store.flow_run_base(run).await.unwrap().unwrap();
        let row = self.td.ctx.store.get_worktree(&base.worktree_id.unwrap()).await.unwrap().unwrap();
        std::fs::write(self.repo.join(row.rel_path).join(file), "change\n").unwrap();
        let index = self.td.fake.spawns.lock().unwrap().iter().rposition(|s| s.session_id == sid).unwrap();
        self.td.fake.handle(index).release();
    }
}

fn running_agent(e: &ExecRow) -> bool {
    e.exec.node == "a" && e.exec.status == FlowExecStatus::Running && e.exec.session_id.is_some()
}

fn done(params: &Value, result: &str) -> Value {
    json!({"check_id":params["check_id"],"status":"done","result":result,"output":format!("{SECRET} {result}"),
           "exit":{"code":i32::from(result != "pass")}})
}

fn refuse(request: TestRequest, code: ErrorCode, reason: &str) {
    request.reject(err_reason(code, "refused", reason));
}

#[tokio::test]
async fn start_validates_the_remote_steps_and_records_them() {
    let mut rig = Rig::new(1).await;
    let body = vec![
        check("t"),
        json!({"kind":"check","id":"later","name":"later"}),
        json!({"kind":"check","id":"gone","name":"gone"}),
        agent("a"),
    ];
    let ids = rig.put(body).await;
    let at = |node: &str, project: &str| json!({"node":node,"project":project});
    let data = |e: RpcError| {
        let d = e.data.unwrap();
        (d.code, d.field.unwrap_or_default(), d.reason.unwrap_or_default(), d.names)
    };

    let unknown = rig.try_start(&ids, json!({"a":at(NODE, REMOTE)})).await.unwrap_err();
    assert_eq!(data(unknown).1, "checks.a");
    // 没指定节点的步骤仍然要本机的定义
    let missing = rig.try_start(&ids, json!({"t":at(NODE, REMOTE)})).await.unwrap_err();
    assert_eq!(data(missing).3, ["gone", "later"]);

    let body = vec![check("t"), json!({"kind":"check","id":"later","name":"later"})];
    let ids = rig.put(body).await;
    let all = |t: Value| json!({"t":t,"later":{"node":NODE,"project":REMOTE}});
    // `later` 在范围里但没有定义
    let got = data(rig.try_start(&ids, all(at(NODE, REMOTE))).await.unwrap_err());
    assert_eq!((got.0, got.1.as_str(), got.2.as_str()), (ErrorCode::Invalid, "checks.later", "out_of_scope"));
    let ids = rig.put(vec![check("t")]).await;
    for (target, reason) in [(at("nobody", REMOTE), "not_linked"), (at(NODE, "other"), "out_of_scope")] {
        let e = rig.try_start(&ids, json!({"t":target})).await.unwrap_err();
        let got = data(e);
        assert_eq!((got.0, got.1.as_str(), got.2.as_str()), (ErrorCode::Invalid, "checks.t", reason));
    }
    rig.set_online(false);
    assert!(eventually(WAIT, || async { !rig.td.ctx.mirror_links.node_online(&rig.td.ctx, NODE) }).await);
    let e = rig.try_start(&ids, remote(&["t"])).await.unwrap_err();
    let got = data(e);
    assert_eq!((got.0, got.1.as_str()), (ErrorCode::AgentUnavailable, "checks.t"));

    rig.set_online(true);
    assert!(eventually(WAIT, || async { rig.td.ctx.mirror_links.node_online(&rig.td.ctx, NODE) }).await);
    let run = rig.try_start(&ids, remote(&["t"])).await.unwrap().run;
    assert_eq!(run.checks["t"], FlowRemoteCheck { node: NODE.into(), project: REMOTE.into() });
    rig.accept().await;
    rig.td.shutdown().await;
}

#[tokio::test]
async fn a_remote_result_enters_outputs_and_drives_the_loop() {
    let mut rig = Rig::new(1).await;
    let until = json!({"all":[{"ref":{"step":"t","field":"result"},"op":"eq","value":"pass"}]});
    let steps = vec![json!({"kind":"loop","id":"l","max":3,"until":until,"body":[agent("a"), check("t")]})];
    let run = rig.start(steps, &["t"]).await;

    rig.finish_agent(&run, "one.txt").await;
    let first = rig.accept().await;
    assert_eq!((first["project"].as_str(), first["name"].as_str()), (Some(REMOTE), Some("test")));
    assert_eq!(first["check_id"], engine::check_id(&run, 2, 1));
    assert!(first["bundle"].is_null());
    assert_eq!(rig.td.ctx.store.flow_active_sessions().await.unwrap(), 0, "a remote check takes no capacity here");
    rig.done(&first, "fail");

    rig.finish_agent(&run, "two.txt").await;
    let second = rig.accept().await;
    assert_ne!(first["check_id"], second["check_id"]);
    assert_ne!(first["input_sha"], second["input_sha"]);
    assert_eq!(first["base_sha"], second["base_sha"]);
    rig.done(&second, "pass");
    rig.finished(&run).await;

    let execs: Vec<_> = rig.execs(&run).await.into_iter().filter(|e| e.exec.node == "t").collect();
    assert_eq!(execs.len(), 2);
    for (e, result) in execs.iter().zip(["fail", "pass"]) {
        assert_eq!(e.exec.status, FlowExecStatus::Ok);
        assert_eq!(e.exec.remote_node.as_deref(), Some(NODE));
        assert_eq!(e.exec.outputs["result"], result);
        assert_eq!(e.exec.outputs["output"], format!("{SECRET} {result}"));
        assert_eq!(e.exec.output_sha, e.exec.input_sha);
    }
    let audit = rig.td.ctx.audit.query(None, None, 1000).await;
    let checks: Vec<_> = audit.iter().filter(|a| a.action == "flow.check").collect();
    assert_eq!(checks.len(), 2);
    assert!(checks.iter().all(|a| a.detail["remote_node"] == NODE && a.detail["name"] == "test"));
    assert!(!serde_json::to_string(&audit).unwrap().contains(SECRET));
    rig.td.shutdown().await;
}

#[tokio::test]
async fn the_result_can_also_be_fetched_and_a_forgotten_check_is_resent() {
    let mut rig = Rig::new(1).await;
    rig.td.ctx.flows.hooks.remote_poll_ms.store(50, Ordering::SeqCst);
    let run = rig.start(vec![check("t")], &["t"]).await;
    let first = rig.accept().await;
    // C 那边没有这条了（重装、过期）：用同一个 id 再发
    refuse(rig.expect(methods::MIRROR_CHECK_GET).await, ErrorCode::NotFound, "");
    let again = rig.accept().await;
    assert_eq!(first["check_id"], again["check_id"]);
    let get = rig.expect(methods::MIRROR_CHECK_GET).await;
    assert_eq!(get.params["check_id"], again["check_id"]);
    get.reply(done(&again, "pass"));
    rig.finished(&run).await;
    assert_eq!(rig.execs(&run).await.len(), 1);
    rig.td.shutdown().await;
}

/// 收完一次上传（`put_begin` → 分块 → `put_end`），返回拼起来的内容。
async fn receive_upload(rig: &mut Rig, blob: &str) -> Vec<u8> {
    let begin = rig.expect(methods::BLOB_PUT_BEGIN).await;
    assert_eq!(begin.params["purpose"], "git_bundle");
    let size = begin.params["size"].as_u64().unwrap() as usize;
    let chunk = 100;
    begin.reply(json!({"blob_id":blob,"chunk_size":chunk,"expires_at_ms":u64::MAX / 2}));
    let mut data = vec![0; size];
    for _ in 0..size.div_ceil(chunk) {
        let put = rig.expect(methods::BLOB_PUT_CHUNK).await;
        let at = put.params["index"].as_u64().unwrap() as usize * chunk;
        let part = STANDARD.decode(put.params["data"].as_str().unwrap()).unwrap();
        data[at..at + part.len()].copy_from_slice(&part);
        put.reply(json!({}));
    }
    let end = rig.expect(methods::BLOB_PUT_END).await;
    end.reply(json!({"blob_id":blob,"name":"check.bundle","mime":"application/x-git-bundle","bytes":size}));
    data
}

#[tokio::test]
async fn missing_commits_are_bundled_uploaded_and_uploaded_again_when_the_bundle_is_gone() {
    let mut rig = Rig::new(1).await;
    let run = rig.start(vec![agent("a"), check("t")], &["t"]).await;
    rig.finish_agent(&run, "made.txt").await;

    let request = rig.expect(methods::MIRROR_CHECK_START).await;
    let params = request.params.clone();
    assert_ne!(params["base_sha"], params["input_sha"]);
    // 不是返工的运行：base 是运行开始时的提交
    assert_eq!(params["base_sha"], rig.td.ctx.store.flow_run_base(&run).await.unwrap().unwrap().base_sha);
    refuse(request, ErrorCode::Invalid, "need_bundle");
    let first = receive_upload(&mut rig, "1".repeat(32).as_str()).await;
    let request = rig.expect(methods::MIRROR_CHECK_START).await;
    assert_eq!(request.params["bundle"], "1".repeat(32));
    refuse(request, ErrorCode::Invalid, "bundle_missing");
    let second = receive_upload(&mut rig, "2".repeat(32).as_str()).await;
    let params = rig.accept().await;
    assert_eq!(params["bundle"], "2".repeat(32));

    // bundle 带着这次检查的临时引用；本地的引用打完就删了
    let file = rig.td.dir.path().join("got.bundle");
    for data in [first, second] {
        std::fs::write(&file, data).unwrap();
        let heads = rig.td.git(&rig.repo, &["bundle", "list-heads", file.to_str().unwrap()]);
        let name = format!("refs/anycon/check/{}", params["check_id"].as_str().unwrap());
        assert_eq!(heads, format!("{} {name}", params["input_sha"].as_str().unwrap()));
    }
    assert_eq!(rig.td.git(&rig.repo, &["for-each-ref", "refs/anycon/check"]), "");

    rig.done(&params, "pass");
    rig.finished(&run).await;
    rig.td.shutdown().await;
}

#[tokio::test]
async fn parallel_lanes_do_not_exceed_the_limit_of_the_node() {
    let mut rig = Rig::new(1).await;
    let body = vec![json!({"kind":"parallel","id":"p","branches":[{"body":[check("x")]},{"body":[check("y")]}]})];
    let run = rig.start(body, &["x", "y"]).await;
    let first = rig.accept().await;
    rig.wait(&run, |_, es| es.iter().filter(|e| e.exec.remote_node.is_some()).count() == 1).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(rig.execs(&run).await.iter().filter(|e| e.exec.remote_node.is_some()).count(), 1);
    assert_eq!(rig.run(&run).await.status, FlowRunStatus::Running);
    rig.done(&first, "pass");
    let second = rig.accept().await;
    assert_ne!(first["check_id"], second["check_id"]);
    rig.done(&second, "pass");
    rig.finished(&run).await;
    rig.td.shutdown().await;
}

#[tokio::test]
async fn a_restart_asks_for_the_result_before_deciding_to_send_again() {
    for forgotten in [false, true] {
        let mut rig = Rig::new(1).await;
        let run = rig.start(vec![check("t")], &["t"]).await;
        let sent = rig.accept().await;
        // 打包途中停下留下的临时引用，启动时清掉
        let stale = "refs/anycon/check/00000000-0000-4000-8000-000000000000";
        rig.td.git(&rig.repo, &["update-ref", stale, "HEAD"]);
        rig.restart(1).await;
        assert!(eventually(WAIT, || async { rig.td.git(&rig.repo, &["for-each-ref", stale]).is_empty() }).await);
        let get = rig.expect(methods::MIRROR_CHECK_GET).await;
        assert_eq!(get.params["check_id"], sent["check_id"]);
        if forgotten {
            refuse(get, ErrorCode::NotFound, "");
            let again = rig.accept().await;
            assert_eq!(again["check_id"], sent["check_id"]);
            rig.done(&again, "pass");
        } else {
            get.reply(done(&sent, "pass"));
        }
        rig.finished(&run).await;
        assert_eq!(rig.execs(&run).await.len(), 1, "forgotten: {forgotten}");
        rig.td.shutdown().await;
    }
}

#[tokio::test]
async fn an_offline_node_pauses_the_run_and_it_resumes_when_the_node_is_back() {
    let mut rig = Rig::new(1).await;
    let run = rig.start(vec![agent("a"), check("t")], &["t"]).await;
    rig.set_online(false);
    assert!(eventually(WAIT, || async { !rig.td.ctx.mirror_links.node_online(&rig.td.ctx, NODE) }).await);
    rig.finish_agent(&run, "made.txt").await;
    // 假对端不会像真的连接那样马上报错：收下请求丢掉
    drop(rig.peer.next().await);
    let paused = rig.paused(&run, FlowPauseReason::NodeUnavailable, "offline").await;
    assert_eq!(paused.pause.unwrap().resume_at_ms, None);
    let exec = rig.execs(&run).await.pop().unwrap();
    assert_eq!(exec.exec.status, FlowExecStatus::Running);
    assert_eq!(exec.limit_hits, 1);

    rig.set_online(true);
    let get = rig.expect(methods::MIRROR_CHECK_GET).await;
    refuse(get, ErrorCode::NotFound, "");
    let params = rig.accept().await;
    assert_eq!(params["check_id"], engine::check_id(&run, exec.exec.seq, 1));
    rig.done(&params, "pass");
    rig.finished(&run).await;
    rig.td.shutdown().await;
}

#[tokio::test]
async fn a_long_disconnect_while_waiting_pauses_without_sending_again() {
    let mut rig = Rig::new(1).await;
    rig.td.ctx.flows.hooks.remote_offline_ms.store(300, Ordering::SeqCst);
    let run = rig.start(vec![check("t")], &["t"]).await;
    let sent = rig.accept().await;
    rig.set_online(false);
    rig.paused(&run, FlowPauseReason::NodeUnavailable, "offline").await;
    rig.set_online(true);
    // 回来之后先取结果
    let get = rig.expect(methods::MIRROR_CHECK_GET).await;
    assert_eq!(get.params["check_id"], sent["check_id"]);
    get.reply(done(&sent, "pass"));
    rig.finished(&run).await;
    assert_eq!(rig.execs(&run).await.len(), 1);
    rig.td.shutdown().await;
}

#[tokio::test]
async fn a_budget_refusal_is_retried_at_intervals() {
    let mut rig = Rig::new(1).await;
    rig.td.ctx.judge.clock().set(1_000_000);
    let run = rig.start(vec![check("t")], &["t"]).await;
    let mut now = 1_000_000;
    let mut id = Value::Null;
    for minutes in [5, 15, 60] {
        let request = rig.expect(methods::MIRROR_CHECK_START).await;
        if !id.is_null() {
            assert_eq!(request.params["check_id"], id, "never accepted: the same id");
        }
        id = request.params["check_id"].clone();
        refuse(request, ErrorCode::Busy, "budget");
        let paused = rig.paused(&run, FlowPauseReason::NodeUnavailable, "refused").await;
        assert_eq!(paused.pause.unwrap().resume_at_ms, Some(now + minutes * 60_000));
        now += minutes * 60_000 + 1;
        rig.td.ctx.judge.clock().set(now);
        rig.td.ctx.sessions.flow_signal().wake(&run);
        // 定时恢复之后先问 C 有没有这条
        refuse(rig.expect(methods::MIRROR_CHECK_GET).await, ErrorCode::NotFound, "");
    }
    refuse(rig.expect(methods::MIRROR_CHECK_START).await, ErrorCode::Busy, "no_capacity");
    let paused = rig.paused(&run, FlowPauseReason::NodeUnavailable, "refused").await;
    assert_eq!(paused.pause.unwrap().resume_at_ms, None, "after three times a person decides");
    rig.td.shutdown().await;
}

#[tokio::test]
async fn a_scope_refusal_waits_for_a_person_and_resume_sends_again() {
    let mut rig = Rig::new(1).await;
    let run = rig.start(vec![check("t")], &["t"]).await;
    for reason in ["out_of_scope", "undefined"] {
        let request = rig.expect(methods::MIRROR_CHECK_START).await;
        let code = if reason == "undefined" { ErrorCode::Invalid } else { ErrorCode::Forbidden };
        refuse(request, code, reason);
        let paused = rig.paused(&run, FlowPauseReason::Check, reason).await;
        assert_eq!(paused.pause.unwrap().resume_at_ms, None);
        assert_eq!(rig.execs(&run).await[0].exec.status, FlowExecStatus::Running);
        rig.resume(&run).await;
        refuse(rig.expect(methods::MIRROR_CHECK_GET).await, ErrorCode::NotFound, "");
    }
    let params = rig.accept().await;
    rig.done(&params, "pass");
    rig.finished(&run).await;
    assert_eq!(rig.execs(&run).await.len(), 1);
    rig.td.shutdown().await;
}

#[tokio::test]
async fn an_interrupted_check_is_redone_once_without_counting() {
    let mut rig = Rig::new(1).await;
    let run = rig.start(vec![check("t")], &["t"]).await;
    let first = rig.accept().await;
    let interrupted =
        |params: &Value| json!({"check_id":params["check_id"],"status":"failed","error":{"code":"interrupted"}});
    rig.peer.notify(methods::MIRROR_CHECK_DONE, interrupted(&first));
    let second = rig.accept().await;
    assert_ne!(first["check_id"], second["check_id"]);
    rig.done(&second, "pass");
    rig.finished(&run).await;
    let execs = rig.execs(&run).await;
    assert_eq!(execs.len(), 2);
    assert_eq!(execs[0].exec.error.as_ref().unwrap().code, "interrupted");
    rig.td.shutdown().await;
}

#[tokio::test]
async fn a_check_cancelled_by_the_node_is_retried_under_a_new_id() {
    let mut rig = Rig::new(1).await;
    let run = rig.start(vec![check("t")], &["t"]).await;
    let first = rig.accept().await;
    rig.peer.notify(methods::MIRROR_CHECK_DONE, json!({"check_id":first["check_id"],"status":"cancelled"}));
    rig.paused(&run, FlowPauseReason::NodeUnavailable, "refused").await;
    rig.resume(&run).await;
    let get = rig.expect(methods::MIRROR_CHECK_GET).await;
    assert_eq!(get.params["check_id"], engine::check_id_gen(&run, 1, 1, 1));
    refuse(get, ErrorCode::NotFound, "");
    let second = rig.accept().await;
    assert_eq!(second["check_id"], engine::check_id_gen(&run, 1, 1, 1));
    rig.done(&second, "pass");
    rig.finished(&run).await;
    assert_eq!(rig.execs(&run).await.len(), 1);
    rig.td.shutdown().await;
}

#[tokio::test]
async fn cancelling_the_run_cancels_the_check_on_the_node() {
    let mut rig = Rig::new(1).await;
    let run = rig.start(vec![check("t")], &["t"]).await;
    let sent = rig.accept().await;
    let _: FlowRun = rig.c.call(&rig.td, methods::FLOW_RUN_CANCEL, json!({"id":run})).await.unwrap();
    let cancel = rig.expect(methods::MIRROR_CHECK_CANCEL).await;
    assert_eq!(cancel.params["check_id"], sent["check_id"]);
    cancel.reply(json!({"check_id":sent["check_id"],"status":"cancelled"}));
    rig.td.shutdown().await;
}

#[tokio::test]
async fn a_run_paused_while_it_waits_for_a_slot_sends_nothing() {
    let mut rig = Rig::new(2).await;
    let a = rig.start(vec![check("t")], &["t"]).await;
    // A 的那条没被节点接受
    let unanswered = rig.expect(methods::MIRROR_CHECK_START).await;
    let b = rig.start(vec![check("t")], &["t"]).await;
    let sent = rig.accept().await;
    rig.restart(1).await;
    drop(unanswered);

    let mut gets = [rig.expect(methods::MIRROR_CHECK_GET).await, rig.expect(methods::MIRROR_CHECK_GET).await];
    if gets[0].params["check_id"] != sent["check_id"] {
        gets.swap(0, 1);
    }
    let [of_b, of_a] = gets;
    of_b.reply(json!({"check_id":sent["check_id"],"status":"running"}));
    assert!(eventually(WAIT, || async { rig.td.ctx.flows.remote.held(NODE).iter().any(|(run, _)| *run == b) }).await);
    refuse(of_a, ErrorCode::NotFound, "");
    rig.silent().await;
    rig.pause(&a).await;
    rig.done(&sent, "pass");
    rig.finished(&b).await;
    rig.silent().await;
    let exec = rig.execs(&a).await.pop().unwrap();
    assert_eq!((exec.exec.status, exec.limit_hits), (FlowExecStatus::Running, 0));
    assert_eq!(rig.run(&a).await.pause.unwrap().reason, FlowPauseReason::User);

    rig.resume(&a).await;
    refuse(rig.expect(methods::MIRROR_CHECK_GET).await, ErrorCode::NotFound, "");
    let params = rig.accept().await;
    rig.done(&params, "pass");
    rig.finished(&a).await;
    rig.td.shutdown().await;
}

#[tokio::test]
async fn two_runs_starting_at_once_do_not_exceed_the_limit_of_the_node() {
    let mut rig = Rig::new(1).await;
    let gate = Arc::new(AnnounceGate::default());
    rig.td.ctx.flows.hooks.gates.lock().unwrap().insert("before_dispatch_lock".into(), gate.clone());
    let a = rig.start(vec![check("t")], &["t"]).await;
    // A 过了启动前的检查、还没取清单锁：这时 B 占掉唯一的名额
    tokio::time::timeout(WAIT, gate.entered.notified()).await.expect("the pass reached the gate");
    let b = rig.start(vec![check("t")], &["t"]).await;
    let first = rig.accept().await;
    assert_eq!(first["check_id"], engine::check_id(&b, 1, 1));
    gate.release.notify_one();
    rig.silent().await;
    assert!(rig.execs(&a).await.is_empty());
    assert_eq!(rig.run(&a).await.status, FlowRunStatus::Running);

    rig.done(&first, "pass");
    let second = rig.accept().await;
    assert_eq!(second["check_id"], engine::check_id(&a, 1, 1));
    rig.done(&second, "pass");
    rig.finished(&a).await;
    rig.finished(&b).await;
    rig.td.shutdown().await;
}

#[tokio::test]
async fn a_bundle_gone_twice_is_a_bad_bundle() {
    let mut rig = Rig::new(1).await;
    let run = rig.start(vec![agent("a"), check("t")], &["t"]).await;
    rig.finish_agent(&run, "made.txt").await;
    refuse(rig.expect(methods::MIRROR_CHECK_START).await, ErrorCode::Invalid, "need_bundle");
    for blob in ["1", "2"] {
        receive_upload(&mut rig, blob.repeat(32).as_str()).await;
        refuse(rig.expect(methods::MIRROR_CHECK_START).await, ErrorCode::Invalid, "bundle_missing");
    }
    rig.paused(&run, FlowPauseReason::Check, "bad_bundle").await;
    rig.silent().await;
    rig.td.shutdown().await;
}

#[tokio::test]
async fn an_upload_the_node_lost_is_done_again_and_other_upload_errors_are_retried_later() {
    let mut rig = Rig::new(1).await;
    let run = rig.start(vec![agent("a"), check("t")], &["t"]).await;
    rig.finish_agent(&run, "made.txt").await;
    refuse(rig.expect(methods::MIRROR_CHECK_START).await, ErrorCode::Invalid, "need_bundle");

    let begun = |id: &str| json!({"blob_id":id.repeat(32),"chunk_size":1 << 19,"expires_at_ms":u64::MAX / 2});
    let gone = || RpcError::new(ErrorCode::NotFound, "no such upload");
    rig.expect_upload(methods::BLOB_PUT_BEGIN).await.reply(begun("1"));
    rig.expect_upload(methods::BLOB_PUT_CHUNK).await.reject(gone());
    rig.expect_upload(methods::BLOB_PUT_BEGIN).await.reply(begun("2"));
    rig.expect_upload(methods::BLOB_PUT_CHUNK).await.reply(json!({}));
    rig.expect_upload(methods::BLOB_PUT_END).await.reject(gone());
    rig.paused(&run, FlowPauseReason::Check, "bad_bundle").await;

    rig.resume(&run).await;
    refuse(rig.expect_upload(methods::MIRROR_CHECK_GET).await, ErrorCode::NotFound, "");
    refuse(rig.expect_upload(methods::MIRROR_CHECK_START).await, ErrorCode::Invalid, "need_bundle");
    rig.expect_upload(methods::BLOB_PUT_BEGIN).await.reject(RpcError::new(ErrorCode::Invalid, "too large"));
    let paused = rig.paused(&run, FlowPauseReason::NodeUnavailable, "refused").await;
    assert!(paused.pause.unwrap().resume_at_ms.is_some());
    rig.td.shutdown().await;
}

#[tokio::test]
async fn cancelling_after_a_new_id_cancels_the_new_one() {
    let mut rig = Rig::new(1).await;
    let run = rig.start(vec![check("t")], &["t"]).await;
    let first = rig.accept().await;
    rig.peer.notify(methods::MIRROR_CHECK_DONE, json!({"check_id":first["check_id"],"status":"cancelled"}));
    rig.paused(&run, FlowPauseReason::NodeUnavailable, "refused").await;
    rig.resume(&run).await;
    refuse(rig.expect(methods::MIRROR_CHECK_GET).await, ErrorCode::NotFound, "");
    rig.accept().await;
    let _: FlowRun = rig.c.call(&rig.td, methods::FLOW_RUN_CANCEL, json!({"id":run})).await.unwrap();
    let cancel = rig.expect(methods::MIRROR_CHECK_CANCEL).await;
    assert_eq!(cancel.params["check_id"], engine::check_id_gen(&run, 1, 1, 1));
    cancel.reply(json!({}));
    rig.td.shutdown().await;
}

#[tokio::test]
async fn pausing_and_resuming_during_a_remote_check_never_sends_it_twice() {
    let mut rig = Rig::new(1).await;
    rig.td.ctx.flows.hooks.remote_offline_ms.store(300, Ordering::SeqCst);
    let run = rig.start(vec![check("t")], &["t"]).await;
    let sent = rig.accept().await;
    // 任务还在等：暂停、恢复什么也不发
    rig.pause(&run).await;
    rig.resume(&run).await;
    rig.silent().await;

    // 暂停期间断开太久，任务放弃了：恢复之后先取结果
    rig.pause(&run).await;
    rig.set_online(false);
    assert!(eventually(WAIT, || async { matches!(rig.td.ctx.flows.tasks.state(&run, 1), State::Interrupted) }).await);
    assert_eq!(rig.run(&run).await.pause.unwrap().reason, FlowPauseReason::User);
    rig.set_online(true);
    assert!(eventually(WAIT, || async { rig.td.ctx.mirror_links.node_online(&rig.td.ctx, NODE) }).await);
    rig.resume(&run).await;
    let get = rig.expect(methods::MIRROR_CHECK_GET).await;
    assert_eq!(get.params["check_id"], sent["check_id"]);
    get.reply(done(&sent, "pass"));
    rig.finished(&run).await;
    assert_eq!(rig.execs(&run).await.len(), 1);
    rig.td.shutdown().await;
}

#[tokio::test]
async fn automatic_resumes_and_direct_retries_share_one_limit() {
    let mut rig = Rig::new(1).await;
    rig.td.ctx.judge.clock().set(1_000_000);
    let run = rig.start(vec![check("t")], &["t"]).await;
    refuse(rig.expect(methods::MIRROR_CHECK_START).await, ErrorCode::Busy, "budget");
    rig.paused(&run, FlowPauseReason::NodeUnavailable, "refused").await;
    rig.td.ctx.judge.clock().set(1_000_000 + 5 * 60_000 + 1);
    rig.td.ctx.sessions.flow_signal().wake(&run);
    // 定时恢复用掉一次，还能直接重试 9 次；节点显示在线、请求丢了
    for _ in 0..10 {
        drop(rig.expect(methods::MIRROR_CHECK_GET).await);
    }
    let paused = rig.paused(&run, FlowPauseReason::NodeUnavailable, "offline").await;
    assert_eq!(paused.pause.unwrap().resume_at_ms, None);
    assert_eq!(rig.execs(&run).await[0].limit_hits, engine::AUTO_RESUME_MAX_HITS + 1);
    rig.silent().await;
    // 节点断开又回来也不再自动恢复
    rig.set_online(false);
    assert!(eventually(WAIT, || async { !rig.td.ctx.mirror_links.node_online(&rig.td.ctx, NODE) }).await);
    rig.set_online(true);
    rig.silent().await;
    assert_eq!(rig.run(&run).await.status, FlowRunStatus::Paused);
    rig.td.shutdown().await;
}

#[tokio::test]
async fn a_bundle_the_node_did_not_accept_is_discarded() {
    for cancel in [false, true] {
        let mut rig = Rig::new(1).await;
        let run = rig.start(vec![agent("a"), check("t")], &["t"]).await;
        rig.finish_agent(&run, "made.txt").await;
        refuse(rig.expect(methods::MIRROR_CHECK_START).await, ErrorCode::Invalid, "need_bundle");
        let blob = "1".repeat(32);
        receive_upload(&mut rig, &blob).await;
        let request = rig.expect(methods::MIRROR_CHECK_START).await;
        // 请求在途时运行被取消：任务丢掉了，应答照样要处理
        if cancel {
            let _: FlowRun = rig.c.call(&rig.td, methods::FLOW_RUN_CANCEL, json!({"id":run})).await.unwrap();
            rig.expect(methods::MIRROR_CHECK_CANCEL).await.reply(json!({}));
        }
        refuse(request, ErrorCode::Busy, "paused");
        let discard = rig.expect(methods::BLOB_DISCARD).await;
        assert_eq!(discard.params["blob_id"], blob);
        discard.reply(json!({}));
        if !cancel {
            rig.paused(&run, FlowPauseReason::NodeUnavailable, "refused").await;
        }
        rig.td.shutdown().await;
    }
}

#[tokio::test]
async fn cancelling_during_an_upload_discards_it() {
    for during in [methods::BLOB_PUT_BEGIN, methods::BLOB_PUT_CHUNK] {
        let mut rig = Rig::new(1).await;
        let run = rig.start(vec![agent("a"), check("t")], &["t"]).await;
        rig.finish_agent(&run, "made.txt").await;
        refuse(rig.expect(methods::MIRROR_CHECK_START).await, ErrorCode::Invalid, "need_bundle");
        let blob = "1".repeat(32);
        let begun = json!({"blob_id":blob,"chunk_size":1 << 19,"expires_at_ms":u64::MAX / 2});
        let mut pending = rig.expect(methods::BLOB_PUT_BEGIN).await;
        if during == methods::BLOB_PUT_CHUNK {
            pending.reply(begun.clone());
            pending = rig.expect(methods::BLOB_PUT_CHUNK).await;
        }
        let _: FlowRun = rig.c.call(&rig.td, methods::FLOW_RUN_CANCEL, json!({"id":run})).await.unwrap();
        // 后台任务丢掉了（名额跟着放开）
        assert!(eventually(WAIT, || async { rig.td.ctx.flows.remote.held(NODE).is_empty() }).await);
        // `put_begin` 的应答这时才到：上传照样要删
        if during == methods::BLOB_PUT_BEGIN {
            pending.reply(begun);
        }
        let (mut discarded, mut cancelled) = (false, false);
        while !(discarded && cancelled) {
            let request = rig.next().await;
            if request.method == methods::BLOB_DISCARD {
                assert_eq!(request.params["blob_id"], blob);
                discarded = true;
            } else {
                assert_eq!(request.method, methods::MIRROR_CHECK_CANCEL, "{during}: {}", request.params);
                cancelled = true;
            }
            request.reply(json!({}));
        }
        rig.silent().await;
        rig.td.shutdown().await;
    }
}

#[tokio::test]
async fn a_rework_run_sends_the_commit_the_whole_work_started_from_as_the_base() {
    let mut rig = Rig::new(1).await;
    let ids = rig.put(vec![agent("a")]).await;
    let first = rig.try_start(&ids, json!({})).await.unwrap().run.id;
    rig.finish_agent(&first, "made.txt").await;
    rig.finished(&first).await;
    rig.td.ctx.flows.wait_idle().await;
    let earlier = rig.td.ctx.store.flow_run_base(&first).await.unwrap().unwrap();
    let row = rig.td.ctx.store.get_worktree(earlier.worktree_id.as_deref().unwrap()).await.unwrap().unwrap();
    let delivery = rig.td.git(&rig.repo.join(row.rel_path), &["rev-parse", "HEAD"]);
    assert_ne!(delivery, earlier.base_sha);

    let (flow, _) = rig.put(vec![check("t")]).await;
    let started: FlowStartResult = rig
        .c
        .call(
            &rig.td,
            methods::FLOW_START,
            json!({"flow_id":flow,"todo_id":ids.1,"checks":remote(&["t"]),"roles":{"w":{"no_push":false}},
                   "rework":{"run_id":first,"sha":delivery,"note":"again"}}),
        )
        .await
        .unwrap();
    let run = started.run.id;

    // 交付提交只在 B 的本地分支上：C 按 `base_sha` 认得的是更早的提交，bundle 从那里算起
    let request = rig.expect(methods::MIRROR_CHECK_START).await;
    assert_eq!(request.params["base_sha"], earlier.base_sha);
    assert_eq!(request.params["input_sha"], delivery);
    refuse(request, ErrorCode::Invalid, "need_bundle");
    let data = receive_upload(&mut rig, "1".repeat(32).as_str()).await;
    let header_end = data.windows(2).position(|w| w == b"\n\n").unwrap();
    let header = String::from_utf8_lossy(&data[..header_end]);
    assert!(header.lines().any(|l| l.starts_with(&format!("-{}", earlier.base_sha))), "{header}");
    let params = rig.accept().await;
    assert_eq!(params["base_sha"], earlier.base_sha);
    rig.done(&params, "pass");
    rig.finished(&run).await;
    rig.td.shutdown().await;
}
