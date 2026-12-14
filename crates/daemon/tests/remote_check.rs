//! 一个真 hub、两个 daemon 上的远程检查（§ 30.22）：节点 B 跑流程（mock agent），`check` 步骤放在节点 C 上执行。
//!
//! 检查命令是 git 或 git 的 `!` 别名（由 git 带的 sh 执行），Windows 上也能跑。

mod common;

use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::time::Duration;

use anycon_daemon::client::HubState;
use anycon_daemon::local_methods::FLOW_CHECK_SET;
use anycon_daemon::testutil::{FakeWeb, TestClient, TestDaemon};
use anycon_protocol::*;
use common::hub::{account, HubProxy, TestHub};
use serde_json::{json, Value};

const WAIT: Duration = Duration::from_secs(60);

struct World {
    hub: TestHub,
    /// C 经它连 hub：停掉它就是 C 掉线。
    proxy: HubProxy,
    c: TestDaemon,
    b: TestDaemon,
    /// C 的网页端，经 hub 收范围。
    c_web: FakeWeb,
    /// B 的网页端：账号建好之后留着。
    _b_web: FakeWeb,
    c_cli: TestClient,
    b_cli: TestClient,
    node: String,
    /// C 上的项目 `proj`。
    repo: PathBuf,
    /// B 上的项目 `proj`，是 C 那个仓库的克隆。
    clone: PathBuf,
}

impl World {
    /// 两台配对好的节点：C 开着 `mirror.checks`，定义了 `checks` 里的检查并全部放进给 B 的范围。
    async fn start(checks: &[(&str, Value)]) -> World {
        let hub = TestHub::start().await;
        let proxy = HubProxy::start(&hub).await;
        let c = TestDaemon::start_mirror_serve_git_hub(&[("mirror.checks", "true")], Some(&proxy.url())).await;
        let b = TestDaemon::start_mirror_serve_git_hub(&[], Some(&hub.url())).await;
        let mut c_web = account(&hub, &c, WAIT).await;
        let mut b_web = account(&hub, &b, WAIT).await;
        c_web.ik().await.expect("C's setup device establishes its encrypted session");
        b_web.ik().await.expect("B's setup device establishes its encrypted session");
        let repo = c.new_repo("proj");
        let clone = b.workspace.join("proj");
        b.git(&b.workspace, &["clone", "-q", repo.to_str().unwrap(), clone.to_str().unwrap()]);
        let node = c.ctx.identity.device_id().unwrap();
        let c_cli = c.local_cli_client();
        let b_cli = b.local_cli_client();
        let mut w = World { hub, proxy, c, b, c_web, _b_web: b_web, c_cli, b_cli, node, repo, clone };

        let code: NodeMirrorLinkCodeResult =
            w.c_cli.call(&w.c, methods::NODE_MIRROR_LINK_CODE, json!({})).await.unwrap();
        let _: MirrorLink =
            w.b_cli.call(&w.b, methods::MIRROR_LINK, json!({"code":code.code,"node_id":w.node})).await.unwrap();
        for (name, command) in checks {
            let params = json!({"project":"proj","name":name,"command":command});
            let _: Value = w.c_cli.call(&w.c, FLOW_CHECK_SET, params).await.unwrap();
        }
        let names: Vec<&str> = checks.iter().map(|(name, _)| *name).collect();
        w.grant(json!([{"project":"proj","names":names}])).await;
        w.wait_link("B sees the checks of C", |link| {
            let checks = link.status.as_ref().and_then(|s| s.checks.as_ref());
            checks.is_some_and(|c| c.projects.iter().any(|p| p.project == "proj" && p.defined.len() == names.len()))
        })
        .await;
        w
    }

    /// 给 B 的检查范围。放宽只能在 C 本机做。
    async fn grant(&mut self, checks: Value) {
        let params = json!({"requester":self.requester(),"checks":checks});
        let _: MirrorScope = self.c_cli.call(&self.c, methods::MIRROR_SCOPE_SET, params).await.unwrap();
    }

    /// C 的网页端经 hub 收掉给 B 的全部检查。
    async fn revoke(&mut self) {
        let params = json!({"requester":self.requester(),"checks":[]});
        let _: MirrorScope = self.c_web.call(methods::MIRROR_SCOPE_SET, params).await.unwrap();
    }

    /// B 作为镜像设备在 C 上的 id。
    fn requester(&self) -> String {
        HubState::load(&self.b.paths.mirror_dir(), &self.hub.url()).device_id.unwrap()
    }

    async fn wait_link(&mut self, what: &str, ready: impl Fn(&MirrorLink) -> bool) {
        let deadline = tokio::time::Instant::now() + WAIT;
        loop {
            let links: MirrorLinksResult = self.b_cli.call(&self.b, methods::MIRROR_LINKS, json!({})).await.unwrap();
            if links.links.first().is_some_and(&ready) {
                return;
            }
            assert!(tokio::time::Instant::now() < deadline, "timed out: {what}: {:?}", links.links);
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// 在 B 上起一个运行，`remote` 里的 `check` 步骤放到 C 上。
    async fn run_flow(&mut self, body: Value, remote: &[&str]) -> String {
        let flow = uuid::Uuid::new_v4().to_string();
        let params = json!({"flow":{"id":flow,"name":"Remote","format":1,"roles":{"w":{"agent":"mock"}},"body":body}});
        let _: Flow = self.b_cli.call(&self.b, methods::FLOW_PUT, params).await.unwrap();
        let params = json!({"id":uuid::Uuid::new_v4().to_string(),"title":"Remote","project":"proj"});
        let todo: Todo = self.b_cli.call(&self.b, methods::TODO_ADD, params).await.unwrap();
        let checks: serde_json::Map<String, Value> =
            remote.iter().map(|s| (s.to_string(), json!({"node":self.node,"project":"proj"}))).collect();
        let params = json!({"flow_id":flow,"todo_id":todo.id,"checks":checks,"roles":{"w":{"no_push":false}},
                            "limits":{"max_dispatches":20}});
        let started: FlowStartResult = self.b_cli.call(&self.b, methods::FLOW_START, params).await.unwrap();
        started.run.id
    }

    async fn get(&mut self, run: &str) -> FlowRunGetResult {
        self.b_cli.call(&self.b, methods::FLOW_RUN_GET, json!({"id":run})).await.unwrap()
    }

    async fn wait_run(&mut self, run: &str, what: &str, ready: impl Fn(&FlowRun) -> bool) -> FlowRunGetResult {
        let deadline = tokio::time::Instant::now() + WAIT;
        loop {
            let got = self.get(run).await;
            if ready(&got.run) {
                return got;
            }
            assert!(tokio::time::Instant::now() < deadline, "timed out: {what}: {:?} {:?}", got.run, got.execs);
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    async fn done(&mut self, run: &str) -> FlowRunGetResult {
        self.wait_run(run, "the run finishes", |r| r.status == FlowRunStatus::Done).await
    }

    async fn paused(&mut self, run: &str, reason: FlowPauseReason, detail: &str) -> FlowRunGetResult {
        self.wait_run(run, detail, |r| {
            r.pause.as_ref().is_some_and(|p| p.reason == reason && p.detail.as_deref() == Some(detail))
        })
        .await
    }

    /// mock agent 停在权限请求上：这时改 C 的状态，之后放行。
    async fn permission(&mut self) -> String {
        let note = self
            .b_cli
            .wait_notification(WAIT, |note| note.method == methods::PERMISSION_REQUEST)
            .await
            .expect("the agent step asks for permission");
        note.params["request_id"].as_str().unwrap().to_string()
    }

    async fn allow(&mut self, request: &str) {
        let params = json!({"request_id":request,"option_id":"allow"});
        let _: Empty = self.b_cli.call(&self.b, methods::PERMISSION_RESPOND, params).await.unwrap();
    }

    /// C 的审计里每条检查的结局：`(check_id, status)`。
    async fn finished_on_c(&self) -> Vec<(String, String)> {
        let audit = self.c.ctx.audit.query(None, None, 1000).await;
        audit
            .iter()
            .filter(|a| a.action == "mirror.check")
            .map(|a| (a.target.clone().unwrap(), a.detail["status"].as_str().unwrap().to_string()))
            .collect()
    }

    async fn wait_finished_on_c(&self) {
        let deadline = tokio::time::Instant::now() + WAIT;
        while self.finished_on_c().await.is_empty() {
            assert!(tokio::time::Instant::now() < deadline, "C did not finish the check");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// C 上没有留下临时引用和临时 worktree，B 上没有留下打包用的引用。
    fn assert_clean(&self) {
        assert_eq!(self.c.git(&self.repo, &["for-each-ref", "refs/anycon/remote"]), "");
        let left = std::fs::read_dir(self.repo.join(".anycon/remote-checks")).map(|d| d.count()).unwrap_or(0);
        assert_eq!(left, 0);
        let worktrees = self.c.git(&self.repo, &["worktree", "list", "--porcelain"]);
        assert!(!worktrees.contains("remote-checks"), "{worktrees}");
        assert_eq!(self.b.git(&self.clone, &["for-each-ref", "refs/anycon/check"]), "");
    }

    async fn stop(self) {
        self.b.shutdown().await;
        self.c.shutdown().await;
    }
}

async fn until(what: &str, mut ready: impl FnMut() -> bool) {
    let deadline = tokio::time::Instant::now() + WAIT;
    while !ready() {
        assert!(tokio::time::Instant::now() < deadline, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// 由 git 带的 sh 执行的脚本。测试里 daemon 的 `PATH` 只有 git，系统命令的目录要自己补上。
fn shell(script: &str) -> Value {
    json!(["git", "-c", format!("alias.check=!PATH=\"$PATH:/usr/bin:/bin\"; {script}"), "check"])
}

fn head_exists() -> Value {
    json!(["git", "rev-parse", "--verify", "HEAD"])
}

fn sh_path(path: &Path) -> String {
    path.display().to_string().replace('\\', "/")
}

fn check(id: &str, name: &str) -> Value {
    json!({"kind":"check","id":id,"name":name})
}

/// mock agent：`write` 往运行的 worktree 里追加一行；`permission` 让它先问一次权限，测试放行之前步骤停在那里。
fn agent(id: &str, prompt: &str) -> Value {
    json!({"kind":"agent","id":id,"role":"w","prompt":prompt})
}

fn execs_of<'a>(got: &'a FlowRunGetResult, step: &str) -> Vec<&'a FlowExec> {
    got.execs.iter().filter(|e| e.node == step).collect()
}

#[tokio::test]
async fn a_loop_turns_on_the_results_of_the_node() {
    // agent 每轮追加一行：第一轮不过，第二轮过
    let two_lines = shell("test $(wc -l < anycon-mock.txt) -ge 2");
    let mut w = World::start(&[("test", two_lines)]).await;
    let until = json!({"all":[{"ref":{"step":"t","field":"result"},"op":"eq","value":"pass"}]});
    let body = json!([{"kind":"loop","id":"l","max":3,"until":until,"body":[agent("a", "write permission"), check("t", "test")]}]);
    let run = w.run_flow(body, &["t"]).await;
    for _ in 0..2 {
        let request = w.permission().await;
        w.allow(&request).await;
    }
    let got = w.done(&run).await;

    let checks = execs_of(&got, "t");
    assert_eq!(checks.len(), 2, "{checks:?}");
    for (exec, (result, code)) in checks.iter().zip([("fail", 1), ("pass", 0)]) {
        assert_eq!(exec.status, FlowExecStatus::Ok);
        assert_eq!(exec.remote_node.as_deref(), Some(w.node.as_str()));
        // 和本机的 `check` 同形
        assert_eq!(exec.outputs.keys().map(String::as_str).collect::<Vec<_>>(), ["output", "result"]);
        assert_eq!(exec.outputs["result"], result);
        let output = exec.outputs["output"].as_str().unwrap();
        assert!(output.ends_with(&format!("[exit code {code}]")), "{output}");
        // 这个提交是 B 上的 agent 做的：C 有它说明 bundle 传到并导入了
        let input = exec.input_sha.as_deref().unwrap();
        w.c.git(&w.repo, &["cat-file", "-e", input]);
    }
    let finished = w.finished_on_c().await;
    assert_eq!(finished.len(), 2);
    assert!(finished.iter().all(|(_, status)| status == "done"), "{finished:?}");
    w.assert_clean();
    w.stop().await;
}

#[tokio::test]
async fn a_scope_taken_back_pauses_the_run_at_the_next_check() {
    let mut w = World::start(&[("test", head_exists())]).await;
    let body = json!([check("t", "test"), agent("a", "write permission"), check("u", "test")]);
    let run = w.run_flow(body, &["t", "u"]).await;
    let request = w.permission().await;
    let got = w.get(&run).await;
    assert_eq!(execs_of(&got, "t")[0].outputs["result"], "pass");

    w.revoke().await;
    w.allow(&request).await;
    let got = w.paused(&run, FlowPauseReason::Check, "out_of_scope").await;
    assert_eq!(got.run.pause.unwrap().resume_at_ms, None);
    assert_eq!(w.finished_on_c().await.len(), 1);
    w.assert_clean();
    w.stop().await;
}

#[tokio::test]
async fn cancelling_the_run_cancels_the_check_on_the_node() {
    let dir = tempfile::tempdir().unwrap();
    let started = dir.path().join("started");
    // 一直不结束，直到被杀掉
    let forever = shell(&format!(": > '{}'; while :; do sleep 1; done", sh_path(&started)));
    let mut w = World::start(&[("slow", forever)]).await;
    let run = w.run_flow(json!([check("t", "slow")]), &["t"]).await;
    until("the check runs on C", || started.exists()).await;

    let _: FlowRun = w.b_cli.call(&w.b, methods::FLOW_RUN_CANCEL, json!({"id":run})).await.unwrap();
    w.wait_finished_on_c().await;
    assert_eq!(w.finished_on_c().await[0].1, "cancelled");
    w.assert_clean();
    w.stop().await;
}

#[tokio::test]
async fn a_disconnected_node_pauses_the_run_which_resumes_when_it_is_back() {
    let mut w = World::start(&[("test", head_exists())]).await;
    let body = json!([agent("a", "write permission"), check("t", "test")]);
    let run = w.run_flow(body, &["t"]).await;
    let request = w.permission().await;

    w.proxy.pause(true);
    w.wait_link("C goes offline", |link| !link.online).await;
    w.allow(&request).await;
    let got = w.paused(&run, FlowPauseReason::NodeUnavailable, "offline").await;
    assert_eq!(got.run.pause.unwrap().resume_at_ms, None);
    assert!(w.finished_on_c().await.is_empty());

    w.proxy.pause(false);
    let got = w.done(&run).await;
    let exec = execs_of(&got, "t")[0];
    assert_eq!(exec.remote_node.as_deref(), Some(w.node.as_str()));
    assert_eq!(exec.outputs["result"], "pass");
    assert_eq!(execs_of(&got, "t").len(), 1);
    w.assert_clean();
    w.stop().await;
}

#[tokio::test]
async fn a_result_reached_while_the_node_is_away_is_fetched_afterwards() {
    let dir = tempfile::tempdir().unwrap();
    let (started, release) = (dir.path().join("started"), dir.path().join("release"));
    let gate = format!(": > '{}'; while [ ! -f '{}' ]; do sleep 1; done", sh_path(&started), sh_path(&release));
    let mut w = World::start(&[("gate", shell(&gate))]).await;
    w.b.ctx.flows.hooks.remote_offline_ms.store(500, Ordering::SeqCst);
    let run = w.run_flow(json!([check("t", "gate")]), &["t"]).await;
    until("the check runs on C", || started.exists()).await;

    w.proxy.pause(true);
    w.paused(&run, FlowPauseReason::NodeUnavailable, "offline").await;
    // C 掉线期间检查照样跑完
    std::fs::write(&release, "").unwrap();
    w.wait_finished_on_c().await;

    w.proxy.pause(false);
    let got = w.done(&run).await;
    assert_eq!(execs_of(&got, "t").len(), 1);
    assert_eq!(execs_of(&got, "t")[0].outputs["result"], "pass");
    // 取回的是那一次的结果，没有再跑
    assert_eq!(w.finished_on_c().await.len(), 1);
    w.assert_clean();
    w.stop().await;
}
