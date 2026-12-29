//! 复用执行器的真实仓库、调度器和假 agent；检查命令直接调用本测试程序，不依赖 shell。

use super::*;
use anycon_daemon::judge::{service::Position, CallError, JudgeReply};
use anycon_daemon::local_methods::{FLOW_CHECK_DELETE, FLOW_CHECK_SET};
use anycon_daemon::testutil::FakeJudgeBackend;
use std::fs::{self, File};
use std::path::Path;

const JUDGE: &[(&str, &str)] = &[
    ("judge.backends.local", "{kind='api',format='openai',model='fake',base_url='http://localhost:1',timeout='10s'}"),
    ("judge.flow", "local"),
];

fn fake(td: &TestDaemon) -> Arc<FakeJudgeBackend> {
    let fake = FakeJudgeBackend::new([]);
    let backend = fake.clone();
    td.ctx.judge.set_backend_factory(Arc::new(move |_| backend.clone()));
    fake
}

fn configure(td: &TestDaemon, key: &str, value: &str) {
    anycon_daemon::config::set_value(&td.paths, key, value).unwrap();
    td.ctx.config.reload().unwrap();
}

fn response(text: &str) -> Result<JudgeReply, CallError> {
    Ok(JudgeReply { text: text.into(), ..Default::default() })
}

fn decision(retries: u32) -> Value {
    json!({"kind":"judge","id":"choose","question":"Which path?","values":["left","right"],"retries":retries})
}

fn check(id: &str, name: &str) -> Value {
    json!({"kind":"check","id":id,"name":name})
}

async fn define(r: &Rig, name: &str, command: Value) {
    r.td()
        .local_cli_client()
        .call::<FlowCheck>(r.td(), FLOW_CHECK_SET, json!({"project":"proj","name":name,"command":command}))
        .await
        .unwrap();
}

#[tokio::test]
async fn start_checks_base_then_all_names_then_judge_then_roles() {
    let mut r = Rig::new().await;
    let branch = route("b", json!([check("a", "alpha"), decision(0)]), json!([check("b2", "zed")]));
    let flow = r.put(vec![ask(), branch, check("c", "zed")]).await;
    let todo = r.todo().await;
    let bad = json!({"roles":{"w":{"agent":"missing"}}});
    let err = r.start_on(&flow, &todo, json!({"base":"missing"})).await.unwrap_err();
    assert_eq!(reason(&err), Some("bad_base"));
    let err = r.start_on(&flow, &todo, bad.clone()).await.unwrap_err();
    assert_eq!(code(&err), ErrorCode::Invalid);
    assert_eq!(reason(&err), Some("undefined"));
    let data = err.data.unwrap();
    assert_eq!(data.field.as_deref(), Some("checks"));
    assert_eq!(data.names, ["alpha", "zed"]);
    for name in ["alpha", "zed"] {
        define(&r, name, json!(["git", "status"])).await;
    }
    let err = r.start_on(&flow, &todo, bad).await.unwrap_err();
    assert_eq!(code(&err), ErrorCode::Invalid);
    assert_eq!(reason(&err), Some("not_configured"));
    assert_eq!(err.data.unwrap().field.as_deref(), Some("judge"));
    assert!(r.td().ctx.store.flow_run_ids(&todo).await.unwrap().is_empty());
    r.finish().await;
}

#[tokio::test]
async fn start_rejects_undefined_checks_in_parallel_branches() {
    let mut r = Rig::new().await;
    let flow = r
        .put(vec![json!({"kind":"parallel","id":"p","branches":[
            {"body":[check("a","alpha")]}, {"body":[check("z","zed")]}
        ]})])
        .await;
    let todo = r.todo().await;
    for missing in [vec!["alpha", "zed"], vec!["zed"]] {
        let error = r.start_on(&flow, &todo, json!({})).await.unwrap_err();
        assert_eq!(code(&error), ErrorCode::Invalid);
        assert_eq!(reason(&error), Some("undefined"));
        let data = error.data.unwrap();
        assert_eq!(data.field.as_deref(), Some("checks"));
        assert_eq!(data.names, missing);
        define(&r, "alpha", json!(["git", "status"])).await;
    }
    assert!(r.td().ctx.store.flow_run_ids(&todo).await.unwrap().is_empty());
    r.finish().await;
}

/// 用 libtest 的过滤参数带入子进程的动作，平时跑全套测试时什么也不做。
fn worker(mode: &str, dir: &Path) -> Vec<String> {
    vec![
        std::env::current_exe().unwrap().to_string_lossy().into_owned(),
        "--exact".into(),
        "routing::check_worker".into(),
        "--nocapture".into(),
        "--skip".into(),
        format!("worker={mode}"),
        "--skip".into(),
        format!("dir={}", dir.display()),
    ]
}

#[test]
fn check_worker() {
    let arg = |key: &str| std::env::args().find_map(|v| v.strip_prefix(key).map(str::to_owned));
    let Some(mode) = arg("worker=") else { return };
    let dir = PathBuf::from(arg("dir=").unwrap());
    assert_eq!(std::env::var("ANYCON_AGENT").unwrap(), "1");
    assert!(std::env::var_os("ANYCON_SESSION_ID").is_none());
    assert!(std::env::var_os("FLOW_AGENT_ONLY").is_none());
    assert!(Path::new(".git").is_file());
    match mode.as_str() {
        "write" => {
            fs::write("README.md", "changed").unwrap();
            fs::write("added", "new").unwrap();
            fs::write("cache", "cached").unwrap();
            println!("{}END", "a".repeat(100_000));
            std::process::exit(7);
        }
        "tree" => {
            let args = worker("child", &dir);
            let status = std::process::Command::new(&args[0]).args(&args[1..]).status().unwrap();
            assert!(status.success());
        }
        "child" => {
            let file = File::create(dir.join("alive")).unwrap();
            file.lock().unwrap();
            fs::write(dir.join("started"), "").unwrap();
            let start = std::time::Instant::now();
            while !dir.join("release").exists() {
                assert!(start.elapsed() < Duration::from_secs(60));
                std::thread::park_timeout(Duration::from_millis(10));
            }
        }
        _ => panic!("unexpected helper action"),
    }
}

async fn tree(r: &mut Rig, dir: &Path) -> (String, String) {
    define(r, "test", json!(worker("tree", dir))).await;
    let flow = r.put(vec![check("c", "test")]).await;
    let ids = r.start(&flow).await;
    assert!(eventually(T, || async { dir.join("started").exists() }).await);
    assert!(!released(dir));
    ids
}

fn released(dir: &Path) -> bool {
    File::options().read(true).write(true).open(dir.join("alive")).unwrap().try_lock().is_ok()
}

/// 写下 git_state 暂停后，同一次调度还会复核未收尾的执行。Windows 上 git 以工作区为当前目录时不能改名。
/// 先等调度结束，再以操作成功为准等句柄释放；只重试改名和只读查询，不重试结果断言。
async fn after_check<T>(r: &Rig, mut op: impl AsyncFnMut() -> Result<T, String>) -> T {
    let mut last = String::from("waiting for flow close-out");
    tokio::time::timeout(Duration::from_secs(10), async {
        r.td().ctx.flows.wait_idle().await;
        loop {
            match op().await {
                Ok(value) => return value,
                Err(e) => last = e,
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("worktree still unavailable after check: {last}"))
}

async fn read_git_after_check(r: &Rig, dir: &Path, args: &[&str]) -> String {
    after_check(r, async || {
        let out = r.td().ctx.worktrees.git().at(dir).args(args).secs(10).run().await.map_err(|e| e.to_string())?;
        if !out.success() {
            return Err(format!("git {args:?} failed: {}", out.err_tail(1000)));
        }
        Ok(out.text().trim().to_owned())
    })
    .await
}

#[tokio::test]
async fn check_keeps_tail_saves_tracked_and_new_files_and_leaves_ignored_files() {
    let mut r = Rig::with(&[("agents.env.FLOW_AGENT_ONLY", "private")]).await;
    r.td().commit_file(&r.f.repo, ".gitignore", "cache\n", "ignore cache");
    define(&r, "edit", json!(worker("write", r.td().dir.path()))).await;
    define(&r, "clean", json!(["git", "status", "--porcelain"])).await;
    let flow = r.put(vec![check("edit", "edit"), check("clean", "clean")]).await;
    let (run, _) = r.start(&flow).await;
    let done = r.wait_status(&run, FlowRunStatus::Done).await;
    assert_eq!((done.limits.max_dispatches, done.dispatches), (1, 0));
    let h = r.execs(&run).await;
    let first = &h[0].exec;
    assert_eq!(first.status, FlowExecStatus::Ok);
    assert!(first.input_sha.is_some());
    assert_eq!(first.input_sha, first.output_sha);
    assert_eq!(first.outputs["result"], "fail");
    assert_eq!(first.outputs["output"], format!("{}END\n[exit code 7]", "a".repeat(8188)));
    assert_eq!(h[1].exec.outputs["result"], "pass");
    assert_eq!(h[1].exec.outputs["output"], "[exit code 0]");
    let (dir, _) = r.wt(&run).await;
    assert_eq!(fs::read_to_string(dir.join("README.md")).unwrap().trim(), "# readme");
    assert!(!dir.join("added").exists());
    assert!(dir.join("cache").exists());
    for (name, content) in [("README.md", "changed"), ("added", "new")] {
        assert_eq!(
            read_git_after_check(&r, &dir, &["show", &format!("refs/anycon/flows/{run}/1:{name}")]).await,
            content
        );
    }
    r.wait_audit("flow.check", 2).await;
    let audit = r.audit("flow.check").await;
    assert_eq!(audit.len(), 2);
    let edit = audit.iter().find(|entry| entry.detail["seq"] == 1).unwrap();
    assert_eq!(edit.target.as_deref(), Some(run.as_str()));
    assert_eq!(
        edit.detail,
        json!({
            "actor":{"kind":"flow","id":run}, "seq":1, "node":"edit", "attempt":1, "name":"edit",
            "result":"fail", "exit_code":7, "timed_out":false
        })
    );
    r.finish().await;
}

#[tokio::test]
async fn spawn_failure_saves_and_restores_existing_changes_before_pausing() {
    let mut r = Rig::new().await;
    define(&r, "test", json!(["./missing-check", "private-argument"])).await;
    let gate = Arc::new(anycon_daemon::flows::sched::AnnounceGate::default());
    r.td().ctx.flows.hooks.gates.lock().unwrap().insert("before_dispatch_lock".into(), gate.clone());
    let flow = r.put(vec![check("c", "test")]).await;
    let (run, _) = r.start(&flow).await;
    tokio::time::timeout(T, gate.entered.notified()).await.unwrap();
    // 已经读了 input_sha，还没启动命令。启动失败也要保住工作区里原有的改动。
    let (dir, _) = r.wt(&run).await;
    let input = r.timed_git(&dir, &["rev-parse", "HEAD"]).await;
    fs::write(dir.join("README.md"), "edited").unwrap();
    fs::write(dir.join("new.txt"), "untracked").unwrap();
    gate.release.notify_one();
    let paused = r.wait_pause(&run, FlowPauseReason::Check).await;
    assert_eq!(paused.pause.unwrap().detail.as_deref(), Some("spawn"));
    let exec = &r.execs(&run).await[0].exec;
    assert_eq!(exec.status, FlowExecStatus::Failed);
    assert_eq!(exec.error.as_ref().unwrap().code, "spawn");
    assert_eq!(exec.input_sha.as_deref(), Some(input.as_str()));
    assert_eq!(read_git_after_check(&r, &dir, &["rev-parse", "HEAD"]).await, input);
    assert!(read_git_after_check(&r, &dir, &["status", "--porcelain"]).await.is_empty());
    for (name, contents) in [("README.md", "edited"), ("new.txt", "untracked")] {
        assert_eq!(
            read_git_after_check(&r, &dir, &["show", &format!("refs/anycon/flows/{run}/1:{name}")]).await,
            contents
        );
    }
    r.wait_audit("flow.check", 1).await;
    let audit = r.audit("flow.check").await;
    assert_eq!(audit.len(), 1);
    assert_eq!(audit[0].target.as_deref(), Some(run.as_str()));
    assert_eq!(
        audit[0].detail,
        json!({"actor":{"kind":"flow","id":run}, "seq":1, "node":"c", "attempt":1, "name":"test"})
    );
    r.finish().await;
}

#[tokio::test]
async fn cancelling_before_closeout_git_preserves_check_and_agent_edits() {
    let mut r = Rig::new().await;
    define(&r, "edit", json!(worker("write", r.td().dir.path()))).await;
    install(r.td(), |_, _, _| reply("ok", vec![file("README.md", "changed"), file("added", "new")]));
    for step in [check("c", "edit"), agent("keep", json!({})), agent("discard", json!({"changes":"discard"}))] {
        let gate = Arc::new(anycon_daemon::flows::sched::AnnounceGate::default());
        r.td().ctx.flows.hooks.gates.lock().unwrap().insert("before_closeout_git".into(), gate.clone());
        let flow = r.put(vec![step]).await;
        let (run, _) = r.start(&flow).await;
        tokio::time::timeout(T, gate.entered.notified()).await.unwrap();
        let (dir, _) = r.wt(&run).await;
        let input = r.execs(&run).await[0].exec.input_sha.clone().unwrap();
        let cancelled: FlowRun = r.f.call(methods::FLOW_RUN_CANCEL, json!({"id":run})).await.unwrap();
        assert_eq!(cancelled.status, FlowRunStatus::Cancelled);
        gate.release.notify_one();
        assert_eq!(r.execs(&run).await[0].exec.error.as_ref().unwrap().code, "cancelled");
        assert_eq!(read_git_after_check(&r, &dir, &["rev-parse", "HEAD"]).await, input);
        assert!(read_git_after_check(&r, &dir, &["for-each-ref", &format!("refs/anycon/flows/{run}/")])
            .await
            .is_empty());
        assert_eq!(fs::read_to_string(dir.join("README.md")).unwrap(), "changed");
        assert_eq!(fs::read_to_string(dir.join("added")).unwrap(), "new");
    }
    assert!(r.audit("flow.check").await.is_empty());
    r.finish().await;
}

#[tokio::test]
async fn timeout_kills_descendants_and_is_a_failed_result() {
    let mut r = Rig::new().await;
    let dir = tempfile::tempdir().unwrap();
    define(&r, "test", json!(worker("tree", dir.path()))).await;
    // 线上设置最短十秒，直接缩短夹具库里的时限。
    sqlx::query("UPDATE flow_checks SET timeout_ms=2000").execute(r.td().ctx.store.pool()).await.unwrap();
    let flow = r.put(vec![check("c", "test")]).await;
    let (run, _) = r.start(&flow).await;
    r.wait_status(&run, FlowRunStatus::Done).await;
    assert!(dir.path().join("started").exists());
    assert!(eventually(T, || async { released(dir.path()) }).await);
    let exec = &r.execs(&run).await[0].exec;
    assert_eq!(exec.outputs["result"], "fail");
    assert!(exec.outputs["output"].as_str().unwrap().ends_with("[timed out after 2 s]"));
    r.finish().await;
}

#[tokio::test]
async fn a_check_can_run_while_the_only_session_slot_is_reserved_for_people() {
    let mut r = Rig::with(&[("sessions.max_concurrent", "1")]).await;
    r.f.call::<Value>(methods::FLOW_CONFIG_SET, json!({"max_sessions":1})).await.unwrap();
    let flow = r.put(vec![agent("a", json!({}))]).await;
    let (held, _) = r.start(&flow).await;
    assert!(eventually(T, || async { r.td().ctx.flows.hold_of(&held) == Some(FlowHold::Capacity) }).await);
    // 人把唯一的会话名额也用上，流程名额仍然空着。
    let session = r.f.create(Some("proj"), Some("hold"), None).await.unwrap();
    r.f.wait_status(&session.id, SessionStatus::Running).await;
    define(&r, "test", json!(["git", "status"])).await;
    let flow = r.put(vec![check("c", "test")]).await;
    let (run, _) = r.start(&flow).await;
    r.wait_status(&run, FlowRunStatus::Done).await;
    assert_eq!(r.execs(&run).await[0].exec.outputs["result"], "pass");
    assert_eq!(r.f.get(&session.id).await.status, SessionStatus::Running);
    assert!(r.execs(&held).await.is_empty());
    r.finish().await;
}

#[tokio::test]
async fn a_running_check_uses_capacity_and_settles_during_pause() {
    let mut r = Rig::new().await;
    r.f.call::<Value>(methods::FLOW_CONFIG_SET, json!({"max_sessions":1})).await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let (first, _) = tree(&mut r, dir.path()).await;
    let config: FlowConfigGetResult = r.f.call(methods::FLOW_CONFIG_GET, json!({})).await.unwrap();
    assert_eq!(config.active_sessions, 1);
    define(&r, "quick", json!(["git", "status"])).await;
    let flow = r.put(vec![check("q", "quick")]).await;
    let (second, _) = r.start(&flow).await;
    assert!(eventually(T, || async { r.td().ctx.flows.hold_of(&second) == Some(FlowHold::Capacity) }).await);
    assert_eq!(r.run(&second).await.last_seq, 0);
    r.f.call::<FlowRun>(methods::FLOW_RUN_PAUSE, json!({"id":first})).await.unwrap();
    r.wait_status(&second, FlowRunStatus::Done).await;
    assert!(!released(dir.path()));
    fs::write(dir.path().join("release"), "").unwrap();
    r.wait_run(&first, "paused check settled", |run, h| {
        run.status == FlowRunStatus::Paused && h[0].exec.status == FlowExecStatus::Ok
    })
    .await;
    r.resume(&first, json!({})).await.unwrap();
    r.wait_status(&first, FlowRunStatus::Done).await;
    r.finish().await;
}

#[tokio::test]
async fn cancelled_and_deleted_runs_kill_check_descendants() {
    let mut r = Rig::new().await;
    for delete in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let (run, todo) = tree(&mut r, dir.path()).await;
        if delete {
            r.f.call::<Value>(methods::TODO_DELETE, json!({"id":todo})).await.unwrap();
        } else {
            r.f.call::<Value>(methods::FLOW_RUN_CANCEL, json!({"id":run})).await.unwrap();
            assert_eq!(r.execs(&run).await[0].exec.error.as_ref().unwrap().code, "cancelled");
        }
        assert!(eventually(T, || async { released(dir.path()) }).await);
    }
    r.finish().await;
}

#[tokio::test]
async fn shutdown_kills_check_and_restart_retries_once() {
    let mut r = Rig::new().await;
    let dir = tempfile::tempdir().unwrap();
    let (run, _) = tree(&mut r, dir.path()).await;
    define(&r, "test", json!(["git", "status"])).await;
    tokio::time::timeout(T, r.f.td.stop()).await.unwrap();
    assert!(eventually(T, || async { released(dir.path()) }).await);
    r.f.td.start_again().await;
    let done = r.wait_status(&run, FlowRunStatus::Done).await;
    assert_eq!((done.last_seq, done.dispatches), (2, 0));
    let h = r.execs(&run).await;
    assert_eq!(h[0].exec.error.as_ref().unwrap().code, "interrupted");
    assert_eq!(h[1].exec.attempt, 2);
    assert_eq!(h[1].exec.outputs["result"], "pass");
    r.finish().await;
}

#[tokio::test]
async fn undefined_then_spawn_pause_and_resume_at_the_same_position() {
    let mut r = Rig::new().await;
    define(&r, "test", json!(["git", "status"])).await;
    let flow = r.put(vec![ask(), check("c", "test")]).await;
    let (run, _) = r.start(&flow).await;
    r.wait_status(&run, FlowRunStatus::Waiting).await;
    r.f.call::<Value>(FLOW_CHECK_DELETE, json!({"project":"proj","name":"test"})).await.unwrap();
    answer_gate(&r, &run, 1, json!({"choice":"yes"})).await.unwrap();
    let paused = r.wait_pause(&run, FlowPauseReason::Check).await;
    assert_eq!(paused.pause.unwrap().detail.as_deref(), Some("undefined"));
    assert_eq!(paused.last_seq, 1);
    assert_eq!(reason(&r.resume(&run, json!({})).await.unwrap_err()), Some("undefined"));
    define(&r, "test", json!(["anycon-nonexistent-check"])).await;
    r.resume(&run, json!({})).await.unwrap();
    let paused = r.wait_pause(&run, FlowPauseReason::Check).await;
    assert_eq!(paused.pause.unwrap().detail.as_deref(), Some("spawn"));
    assert_eq!(r.execs(&run).await[1].exec.error.as_ref().unwrap().code, "spawn");
    define(&r, "test", json!(["git", "status"])).await;
    r.resume(&run, json!({})).await.unwrap();
    r.wait_status(&run, FlowRunStatus::Done).await;
    assert_eq!(r.execs(&run).await[2].exec.attempt, 2);
    r.finish().await;
}

#[tokio::test]
async fn a_later_agent_fixes_a_failing_check_for_the_next_round() {
    let mut r = Rig::new().await;
    install(r.td(), |_, _, _| reply("fixed", vec![file("ready", "yes")]));
    define(&r, "test", json!(["git", "show", "HEAD:ready"])).await;
    let flow = r
        .put(vec![json!({"kind":"loop","id":"l","max":3,
        "until":{"all":[{"ref":{"step":"test","field":"result"},"op":"eq","value":"pass"}]},
        "body":[check("test","test"),agent("fix",json!({}))]})])
        .await;
    let (run, _) = r.start(&flow).await;
    assert_eq!(r.wait_status(&run, FlowRunStatus::Done).await.dispatches, 2);
    let h = r.execs(&run).await;
    assert_eq!(h[0].exec.outputs["result"], "fail");
    assert_eq!(h[2].exec.outputs["result"], "pass");
    r.finish().await;
}

async fn count_calls(td: &TestDaemon) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM judge_calls WHERE position='flow' AND finished_ms IS NOT NULL")
        .fetch_one(td.ctx.store.pool())
        .await
        .unwrap()
}

#[tokio::test]
async fn judge_routes_a_choice_and_passes_reason_as_data() {
    let mut r = Rig::with(JUDGE).await;
    let judge = fake(r.td());
    judge.push(response(r#"{"value":"left","reason":" private reason "}"#));
    let messages = Arc::new(Mutex::new(Vec::new()));
    let seen = messages.clone();
    install(r.td(), move |_, _, req| {
        seen.lock().unwrap().push(req.content.clone());
        reply("unlisted agent report", vec![])
    });
    let mut j = decision(0);
    j["inputs"] = json!([{"ref":{"step":"ask","field":"answer"},"label":"preference"}]);
    let branch = json!({"kind":"choice","id":"route","branches":[{"when":{"all":[{"ref":{"step":"choose","field":"value"},"op":"eq","value":"left"}]},
        "body":[agent("work",json!({"inputs":[{"ref":{"step":"choose","field":"reason"}}]}))]}]});
    let flow = r.put(vec![agent("prior", json!({})), ask(), j, branch]).await;
    let (run, _) = r.start(&flow).await;
    r.wait_status(&run, FlowRunStatus::Waiting).await;
    answer_gate(&r, &run, 2, json!({"choice":"yes","answer":"private answer"})).await.unwrap();
    let done = r.wait_status(&run, FlowRunStatus::Done).await;
    assert_eq!(done.dispatches, 2);
    let h = r.execs(&run).await;
    assert_eq!(h[2].exec.outputs["reason"], "private reason");
    assert_eq!(h[3].exec.branch, Some(1));
    let msg = messages.lock().unwrap()[1].clone();
    assert!(msg.contains("Input \"choose\"") && msg.contains("> private reason"));
    let prompt = judge.requests.lock().unwrap()[0].prompt.clone();
    for part in
        ["Which path?", "left\nright", "Item title", "Item body", "preference", "private answer", "written by the user"]
    {
        assert!(prompt.contains(part), "{part}");
    }
    for part in ["unlisted agent report", "STEP:", "Proceed?"] {
        assert!(!prompt.contains(part));
    }
    assert_eq!(count_calls(r.td()).await, 1);
    let audit = r.audit("flow.judge").await;
    assert_eq!(audit.len(), 1);
    assert!(audit[0].detail["call_id"].is_string());
    assert_eq!(audit[0].detail["backend"], "local");
    assert!(!audit[0].detail.to_string().contains("private"));
    r.finish().await;
}

#[tokio::test]
async fn judge_reads_the_text_the_run_started_with() {
    let mut r = Rig::with(JUDGE).await;
    let judge = fake(r.td());
    judge.push(response(r#"{"value":"left"}"#));
    let flow = r.put(vec![ask(), decision(0)]).await;
    let (run, todo) = r.start(&flow).await;
    r.wait_status(&run, FlowRunStatus::Waiting).await;
    let mut c = r.td().local_cli_client();
    let _: Todo = c
        .call(r.td(), methods::TODO_UPDATE, json!({ "id": todo, "title": "Edited title", "body": "Edited body" }))
        .await
        .unwrap();
    answer_gate(&r, &run, 1, json!({"choice":"yes"})).await.unwrap();
    r.wait_status(&run, FlowRunStatus::Done).await;
    let prompt = judge.requests.lock().unwrap()[0].prompt.clone();
    assert!(prompt.contains("Item title") && prompt.contains("Item body"), "{prompt}");
    assert!(!prompt.contains("Edited"), "{prompt}");
    assert!(!prompt.contains("REQUESTED CHANGES") && !prompt.contains("Requested changes"), "{prompt}");

    // 返工运行：原话跟在总目标后面。这个流程没有要 worktree 的步骤，交付提交就是开始时的那一个
    judge.push(response(r#"{"value":"left"}"#));
    let sha = r.td().ctx.store.flow_run_base(&run).await.unwrap().unwrap().base_sha;
    let next = r
        .start_on(&flow, &todo, json!({ "rework": { "run_id": run, "sha": sha, "note": "Mind the gap\n\n" } }))
        .await
        .unwrap();
    r.wait_status(&next, FlowRunStatus::Waiting).await;
    answer_gate(&r, &next, 1, json!({"choice":"yes"})).await.unwrap();
    r.wait_status(&next, FlowRunStatus::Done).await;
    let prompt = judge.requests.lock().unwrap()[1].prompt.clone();
    let key = prompt.split("BEGIN ").nth(1).unwrap().split_whitespace().next().unwrap().to_owned();
    let section = format!(
        "Edited body\nEND {key} TO-DO BODY (DATA)\n\nBEGIN {key} REQUESTED CHANGES (WRITTEN BY THE USER)\n\
         Requested changes (written by the user after reviewing the previous result; this run's branch starts from that \
         result):\nMind the gap\nEND {key} REQUESTED CHANGES (WRITTEN BY THE USER)"
    );
    assert!(prompt.contains(&section), "{prompt}");
    r.finish().await;
}

#[tokio::test]
async fn judge_retries_bad_output_and_reports_backend_errors_without_dispatch() {
    let mut r = Rig::with(JUDGE).await;
    let judge = fake(r.td());
    judge.push(response("not json"));
    judge.push(response(r#"{"value":"other"}"#));
    judge.push(response(r#"{"value":"left"}"#));
    judge.push(Err(CallError::RateLimited));
    let once = r.put(vec![decision(0)]).await;
    let (run, _) = r.start(&once).await;
    let bad = r.wait_pause(&run, FlowPauseReason::BadOutput).await;
    assert_eq!(bad.pause.unwrap().detail.as_deref(), Some("bad_output"));
    let twice = r.put(vec![decision(1)]).await;
    let (run, _) = r.start(&twice).await;
    let done = r.wait_status(&run, FlowRunStatus::Done).await;
    assert_eq!((done.last_seq, done.dispatches), (2, 0));
    assert!(done.worktree.is_none());
    assert_eq!(r.execs(&run).await[1].exec.attempt, 2);
    let (run, _) = r.start(&once).await;
    let failed = r.wait_pause(&run, FlowPauseReason::Error).await;
    assert_eq!(failed.pause.unwrap().detail.as_deref(), Some("rate_limited"));
    assert_eq!(count_calls(r.td()).await, 4);
    r.finish().await;
}

#[tokio::test]
async fn judge_configuration_and_budget_are_rechecked_on_resume() {
    let mut r = Rig::with(JUDGE).await;
    let judge = fake(r.td());
    judge.push(response(r#"{"value":"right"}"#));
    let flow = r.put(vec![ask(), decision(0)]).await;
    let (run, _) = r.start(&flow).await;
    r.wait_status(&run, FlowRunStatus::Waiting).await;
    configure(r.td(), "judge.flow", "");
    answer_gate(&r, &run, 1, json!({"choice":"no"})).await.unwrap();
    let paused = r.wait_pause(&run, FlowPauseReason::Judge).await;
    assert_eq!(paused.pause.unwrap().detail.as_deref(), Some("not_configured"));
    assert_eq!(paused.last_seq, 1);
    assert_eq!(reason(&r.resume(&run, json!({})).await.unwrap_err()), Some("not_configured"));
    configure(r.td(), "judge.flow", "local");
    r.resume(&run, json!({})).await.unwrap();
    r.wait_status(&run, FlowRunStatus::Done).await;
    configure(r.td(), "judge.daily_calls", "1");
    let flow = r.put(vec![decision(0)]).await;
    let (run, _) = r.start(&flow).await;
    let paused = r.wait_pause(&run, FlowPauseReason::Judge).await;
    assert_eq!(paused.pause.unwrap().detail.as_deref(), Some("budget"));
    assert_eq!(paused.last_seq, 0);
    assert_eq!(reason(&r.resume(&run, json!({})).await.unwrap_err()), Some("budget"));
    configure(r.td(), "judge.daily_calls", "2");
    judge.push(response(r#"{"value":"left"}"#));
    r.resume(&run, json!({})).await.unwrap();
    r.wait_status(&run, FlowRunStatus::Done).await;
    r.finish().await;
}

#[tokio::test]
async fn busy_judge_waits_for_the_fifteen_second_timer() {
    let mut r = Rig::with(JUDGE).await;
    let judge = fake(r.td());
    judge.push(response(r#"{"value":"left"}"#));
    let other = r.td().ctx.judge.begin(Position::Flow).await.unwrap();
    let now = r.td().ctx.judge.clock().now();
    r.td().ctx.judge.clock().set(now);
    let flow = r.put(vec![decision(0)]).await;
    let (run, _) = r.start(&flow).await;
    assert!(eventually(T, || async { r.td().ctx.flows.hold_of(&run) == Some(FlowHold::Judge) }).await);
    r.td().ctx.flows.wait_idle().await;
    assert!(r.execs(&run).await.is_empty());
    drop(other);
    r.td().ctx.judge.clock().set(now + 15_000);
    r.wait_status(&run, FlowRunStatus::Done).await;
    assert_eq!(count_calls(r.td()).await, 1);
    r.finish().await;
}

#[tokio::test]
async fn interrupted_judge_gets_one_free_retry_after_restart() {
    let mut r = Rig::with(JUDGE).await;
    let judge = fake(r.td());
    *judge.delay.lock().unwrap() = Duration::from_secs(60);
    let flow = r.put(vec![decision(0)]).await;
    let (run, _) = r.start(&flow).await;
    assert!(eventually(T, || async { !judge.requests.lock().unwrap().is_empty() }).await);
    r.f.td.set_flow_boot(FlowBoot { no_passes: true, pass: None });
    r.f.td.restart().await;
    let judge = fake(r.td());
    judge.push(response(r#"{"value":"left"}"#));
    r.f.td.set_flow_boot(FlowBoot::default());
    let done = r.wait_status(&run, FlowRunStatus::Done).await;
    assert_eq!(done.last_seq, 2);
    assert_eq!(r.execs(&run).await[0].exec.error.as_ref().unwrap().code, "interrupted");
    assert_eq!(count_calls(r.td()).await, 2);
    r.finish().await;
}

const VALID: &str = r#"{"id":"invented","name":"Private Flow","roles":{"a":{}},"body":[{"kind":"agent","role":"a","id":"work","prompt":"Work"}]}"#;
const INVALID: &str = r#"{"name":"Private Flow","roles":{"a":{}},"body":[]}"#;

async fn draft(r: &mut Rig) -> Result<Value, RpcError> {
    r.f.call(methods::FLOW_DRAFT, json!({"description":"  Private task  ","project":"proj"})).await
}

#[tokio::test]
async fn draft_is_ephemeral_uses_names_only_and_repairs_once() {
    let mut r = Rig::with(JUDGE).await;
    let judge = fake(r.td());
    define(&r, "lint", json!(["private-program", "secret"])).await;
    let before = r.f.call::<Value>(methods::FLOW_LIST, json!({})).await.unwrap();
    judge.push(response(VALID));
    judge.push(response(INVALID));
    judge.push(response(VALID));
    for _ in 0..2 {
        let got = draft(&mut r).await.unwrap();
        assert_eq!(got["bounds"]["max_dispatches"], 1);
        assert_eq!(got["errors"], json!([]));
        assert_eq!(got["flow"]["format"], 1);
        assert!(got["flow"].get("id").is_none());
    }
    assert_eq!(before, r.f.call::<Value>(methods::FLOW_LIST, json!({})).await.unwrap());
    let requests = judge.requests.lock().unwrap().clone();
    assert_eq!(requests.len(), 3);
    let prompt = &requests[0].prompt;
    assert!(prompt.contains("Private task") && prompt.contains("fake") && prompt.contains("lint"));
    assert!(!prompt.contains("private-program") && !prompt.contains("secret"));
    assert!(requests[2].prompt.contains(INVALID) && requests[2].prompt.contains("\"code\":\"empty\""));
    assert_eq!(count_calls(r.td()).await, 3);
    let audit = r.audit("flow.draft").await;
    assert_eq!(audit.len(), 2);
    assert_eq!(audit[1].detail, json!({"calls":2,"ok":true,"nodes":1}));
    assert!(audit[1].target.is_none());
    r.finish().await;
}

#[tokio::test]
async fn draft_handles_refusals_parse_errors_backend_errors_and_last_call() {
    let mut r = Rig::with(JUDGE).await;
    let judge = fake(r.td());
    let other = r.td().ctx.judge.begin(Position::Flow).await.unwrap();
    assert_eq!(reason(&draft(&mut r).await.unwrap_err()), Some("busy"));
    drop(other);
    judge.push(response("no"));
    judge.push(response("still no"));
    judge.push(Err(CallError::Http(502)));
    judge.push(response(INVALID));
    judge.push(Err(CallError::Timeout));
    judge.push(response(INVALID));
    let bad = draft(&mut r).await.unwrap();
    assert_eq!(bad, json!({"errors":[],"warnings":[],"error":{"code":"bad_output"}}));
    let err = draft(&mut r).await.unwrap();
    assert_eq!(err["error"], json!({"code":"http","status":502}));
    let failed_repair = draft(&mut r).await.unwrap();
    assert_eq!(failed_repair["errors"][0]["code"], "empty");
    assert!(failed_repair.get("bounds").is_none());
    configure(r.td(), "judge.daily_calls", "6");
    let last = draft(&mut r).await.unwrap();
    assert_eq!(last, failed_repair);
    assert_eq!(r.audit("flow.draft").await.last().unwrap().detail["calls"], 1);
    let err = draft(&mut r).await.unwrap_err();
    assert_eq!(reason(&err), Some("budget"));
    let data = err.data.unwrap();
    assert_eq!((data.used, data.limit), (Some(6), Some(6)));
    assert_eq!(count_calls(r.td()).await, 6);
    r.finish().await;
}

#[tokio::test]
async fn check_result_survives_git_and_worktree_pauses_until_restore() {
    let mut r = Rig::new().await;
    let dir = tempfile::tempdir().unwrap();
    let (run, _) = tree(&mut r, dir.path()).await;
    let (wt, _) = r.wt(&run).await;
    r.timed_git(&wt, &["checkout", "--detach", "HEAD"]).await;
    fs::write(wt.join("trace"), "must survive").unwrap();
    fs::write(dir.path().join("release"), "").unwrap();
    r.wait_pause(&run, FlowPauseReason::GitState).await;
    assert!(wt.join("trace").exists());
    assert_eq!(r.execs(&run).await[0].exec.status, FlowExecStatus::Running);
    // 人把目录移走，恢复时按原分支重建。已经拿到的命令结果不丢，也不再跑一次。
    let saved = r.td().dir.path().join("saved");
    after_check(&r, async || fs::rename(&wt, &saved).map_err(|e| format!("rename: {e}"))).await;
    assert_eq!(fs::read_to_string(saved.join("trace")).unwrap(), "must survive");
    r.resume(&run, json!({})).await.unwrap();
    r.wait_pause(&run, FlowPauseReason::Worktree).await;
    r.resume(&run, json!({})).await.unwrap();
    let done = r.wait_status(&run, FlowRunStatus::Done).await;
    assert_eq!(done.last_seq, 1);
    assert!(wt.join("README.md").is_file());
    assert_eq!(r.execs(&run).await[0].exec.outputs["result"], "pass");
    assert_eq!(r.audit("flow.check").await.len(), 1);
    r.finish().await;
}

#[tokio::test]
async fn cancelling_a_judge_drops_its_result_but_the_call_finishes() {
    let mut r = Rig::with(JUDGE).await;
    let judge = fake(r.td());
    judge.push(response(r#"{"value":"left","reason":"private"}"#));
    *judge.delay.lock().unwrap() = Duration::from_secs(2);
    let flow = r.put(vec![decision(0)]).await;
    let (run, _) = r.start(&flow).await;
    assert!(eventually(T, || async { !judge.requests.lock().unwrap().is_empty() }).await);
    r.f.call::<FlowRun>(methods::FLOW_RUN_CANCEL, json!({"id":run})).await.unwrap();
    r.td().ctx.judge.wait_idle().await;
    let status: String = sqlx::query_scalar("SELECT status FROM judge_calls WHERE position='flow'")
        .fetch_one(r.td().ctx.store.pool())
        .await
        .unwrap();
    assert_eq!(status, "ok");
    let h = r.execs(&run).await;
    assert_eq!(h[0].exec.error.as_ref().unwrap().code, "cancelled");
    assert!(h[0].exec.outputs.is_empty());
    r.finish().await;
}
