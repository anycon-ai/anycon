//! 返工运行（docs/spec/daemon.md § 30.6「返工」）：从较早那次运行的交付提交开一次新的运行。

use super::*;

const NOTE: &str = "Also handle the empty case.\n- and log it  \n\n";

/// 每一步写一个按次数命名的文件（所以每次运行都有新提交）；返回收到的消息。
fn script(r: &Rig) -> Arc<Mutex<Vec<String>>> {
    let seen: Arc<Mutex<Vec<String>>> = Arc::default();
    let out = seen.clone();
    install_opt(r.td(), move |step, n, req| {
        (step != "other").then(|| {
            out.lock().unwrap().push(req.content.clone());
            reply(&format!("did {step}"), vec![file(&format!("{step}-{n}.txt"), "x")])
        })
    });
    seen
}

/// 跑完的一次运行，和它交付的东西。
struct Delivery {
    flow: String,
    run: String,
    todo: String,
    /// 交付提交。
    sha: String,
    /// 这次运行开始时的提交。
    base: String,
    dir: PathBuf,
    branch: String,
}

async fn delivered(r: &mut Rig) -> Delivery {
    let flow = r.put(vec![agent("a", json!({}))]).await;
    let (run, todo) = r.start(&flow).await;
    r.wait_status(&run, FlowRunStatus::Done).await;
    r.td().ctx.flows.wait_idle().await;
    let (dir, branch) = r.wt(&run).await;
    let sha = r.git(&dir, &["rev-parse", "HEAD"]);
    let base = base_sha(r, &run).await;
    assert_ne!(sha, base);
    Delivery { flow, run, todo, sha, base, dir, branch }
}

async fn base_sha(r: &Rig, run: &str) -> String {
    r.td().ctx.store.flow_run_base(run).await.unwrap().unwrap().base_sha
}

fn rework(run: &str, sha: &str) -> Value {
    json!({ "rework": { "run_id": run, "sha": sha, "note": NOTE } })
}

/// 开一次应该被拒的返工，返回错误的数据。
async fn refused(r: &mut Rig, flow: &str, todo: &str, extra: Value) -> RpcErrorData {
    let before = r.td().ctx.store.flow_run_ids(todo).await.unwrap();
    let e = r.start_on(flow, todo, extra.clone()).await.expect_err(&format!("accepted: {extra}"));
    assert_eq!(r.td().ctx.store.flow_run_ids(todo).await.unwrap(), before, "a refused start creates nothing");
    *e.data.expect("error data")
}

fn shape(d: &RpcErrorData) -> (ErrorCode, Option<&str>, Option<&str>) {
    (d.code, d.field.as_deref(), d.reason.as_deref())
}

fn invalid<'a>(field: &'a str, reason: &'a str) -> (ErrorCode, Option<&'a str>, Option<&'a str>) {
    (ErrorCode::Invalid, Some(field), Some(reason))
}

/// 仓库里流程运行留下的引用名。
fn refs(r: &Rig, run: &str) -> Vec<String> {
    r.git(&r.f.repo, &["for-each-ref", "--format=%(refname) %(objectname)", &format!("refs/anycon/flows/{run}/")])
        .lines()
        .map(String::from)
        .collect()
}

/// 这个提交之后第几次运行都不会再动仓库。
fn commit_in(r: &Rig, dir: &std::path::Path, name: &str) -> String {
    std::fs::write(dir.join(name), "later").unwrap();
    r.git(dir, &["add", "-A"]);
    r.git(dir, &["commit", "-m", "later"]);
    r.git(dir, &["rev-parse", "HEAD"])
}

async fn run_get(r: &Rig, run: &str, after_seq: u64) -> FlowRunGetResult {
    let mut c = r.td().local_cli_client();
    c.call(r.td(), methods::FLOW_RUN_GET, json!({ "id": run, "after_seq": after_seq })).await.unwrap()
}

#[tokio::test]
async fn a_rework_run_starts_from_the_delivery_and_leaves_the_earlier_run_alone() {
    let mut r = Rig::new().await;
    let seen = script(&r);
    let d = delivered(&mut r).await;
    let earlier = r.run(&d.run).await;
    let first_message = seen.lock().unwrap()[0].clone();
    let goal = "STEP:a do it\n\n---\nOverall goal (the user's to-do item; your step is one part of it):\n\
                Item title\n\nItem body";
    let tail = "Leave your changes in the working tree; they are committed for you when you finish.";
    // 不是返工的运行，整条消息和原来一样
    assert_eq!(first_message, format!("{goal}\n\nThis run's branch started at commit {}.\n\n{tail}", d.base));

    seen.lock().unwrap().clear();
    let next = r.start_on(&d.flow, &d.todo, rework(&d.run, &d.sha.to_uppercase())).await.unwrap();
    r.wait_status(&next, FlowRunStatus::Done).await;
    r.td().ctx.flows.wait_idle().await;
    assert_eq!(
        seen.lock().unwrap()[0],
        format!(
            "{goal}\n\nRequested changes (written by the user after reviewing the previous result; this run's branch \
             starts from that result):\nAlso handle the empty case.\n- and log it\n\n\
             This run's branch started at commit {}.\n\n{tail}",
            d.sha
        )
    );
    let run = r.run(&next).await;
    let expected = Some(FlowRework { run_id: d.run.clone(), sha: d.sha.clone(), origin_sha: d.base.clone() });
    assert_eq!(run.rework, expected);
    assert_eq!(run.project, earlier.project);
    let wt = run.worktree.clone().unwrap();
    assert_eq!((wt.base_sha.as_str(), wt.base.as_str()), (d.sha.as_str(), &d.sha[..12]));
    assert_ne!(wt.branch, d.branch);
    assert_eq!(r.execs(&next).await[0].exec.input_sha.as_deref(), Some(d.sha.as_str()));
    assert_eq!(base_sha(&r, &next).await, d.sha);

    // `flow.run_get` 每一页都带原话（原样），摘要里没有
    for after in [0, 1] {
        let got = run_get(&r, &next, after).await;
        assert_eq!(got.run.rework, expected);
        assert_eq!(got.rework_note.as_deref(), Some(NOTE));
    }
    let got = run_get(&r, &d.run, 0).await;
    assert_eq!((got.run.rework, got.rework_note), (None, None));
    assert!(serde_json::to_value(&run).unwrap().get("note").is_none());

    let reworks: Vec<_> = r
        .history(&d.todo)
        .await
        .into_iter()
        .filter_map(|e| match e.data {
            TodoEventData::FlowStarted { run_id, rework_of, .. } => Some((run_id, rework_of)),
            _ => None,
        })
        .collect();
    assert!(reworks.contains(&(next.clone(), Some(d.run.clone()))));
    assert!(reworks.contains(&(d.run.clone(), None)));
    let starts = r.audit("flow.start").await;
    assert_eq!(starts.last().unwrap().detail["rework_of"], json!(d.run));
    assert!(!starts.last().unwrap().detail.to_string().contains("empty case"));

    // 较早那次运行、它的分支和 worktree 都没动
    assert_eq!(r.run(&d.run).await, earlier);
    assert_eq!(r.git(&d.dir, &["rev-parse", "HEAD"]), d.sha);
    assert_eq!(r.git(&r.f.repo, &["rev-parse", &d.branch]), d.sha);
    assert_eq!(r.git(&d.dir, &["status", "--porcelain"]), "");

    // 返工的返工：比较起点还是第一次运行开始时的提交
    let (next_dir, _) = r.wt(&next).await;
    let sha = r.git(&next_dir, &["rev-parse", "HEAD"]);
    let third = r.start_on(&d.flow, &d.todo, rework(&next, &sha)).await.unwrap();
    assert_eq!(r.run(&third).await.rework, Some(FlowRework { run_id: next.clone(), sha, origin_sha: d.base.clone() }));
    r.wait_status(&third, FlowRunStatus::Done).await;

    let mut c = r.td().local_cli_client();
    let info: NodeInfo = c.call(r.td(), methods::NODE_INFO, json!({})).await.unwrap();
    assert!(info.capabilities.flow_rework);
    r.finish().await;
}

#[tokio::test]
async fn the_start_commit_is_held_by_a_ref_until_the_run_ends_without_a_worktree() {
    let mut r = Rig::new().await;
    script(&r);
    let d = delivered(&mut r).await;
    let gated = r.put(vec![json!({"kind":"gate","id":"g","form":"confirm"}), agent("b", json!({}))]).await;

    // 开始没成（后面的校验不过）：引用去掉
    let id = uuid::Uuid::new_v4().to_string();
    let mut extra = rework(&d.run, &d.sha);
    extra["run_id"] = json!(id);
    extra["limits"] = json!({ "max_dispatches": 0 });
    let err = refused(&mut r, &gated, &d.todo, extra).await;
    assert_eq!(err.field.as_deref(), Some("limits.max_dispatches"));
    assert!(refs(&r, &id).is_empty());

    // 停在 gate 上、还没有 worktree：起点靠引用留着；取消之后引用删掉
    let next = r.start_on(&gated, &d.todo, rework(&d.run, &d.sha)).await.unwrap();
    r.wait_status(&next, FlowRunStatus::Waiting).await;
    assert!(r.run(&next).await.worktree.is_none());
    assert_eq!(refs(&r, &next), [format!("refs/anycon/flows/{next}/start {}", d.sha)]);
    // 同一时刻只能有一个没结束的运行
    let err = refused(&mut r, &d.flow, &d.todo, rework(&d.run, &d.sha)).await;
    assert_eq!(shape(&err), invalid("todo_id", "run_active"));
    assert_eq!(err.run_id.as_deref(), Some(next.as_str()));
    let mut c = r.td().local_cli_client();
    let _: FlowRun = c.call(r.td(), methods::FLOW_RUN_CANCEL, json!({ "id": next })).await.unwrap();
    assert!(eventually(T, || async { refs(&r, &next).is_empty() }).await, "{:?}", refs(&r, &next));

    // 删掉清单项时，还没建过 worktree 的返工运行的引用一起删
    let last = r.start_on(&gated, &d.todo, rework(&d.run, &d.sha)).await.unwrap();
    r.wait_status(&last, FlowRunStatus::Waiting).await;
    assert_eq!(refs(&r, &last).len(), 1);
    let _: Empty = c.call(r.td(), methods::TODO_DELETE, json!({ "id": d.todo })).await.unwrap();
    assert!(eventually(T, || async { refs(&r, &last).is_empty() }).await, "{:?}", refs(&r, &last));
    r.finish().await;
}

#[tokio::test]
async fn a_retried_start_returns_the_same_run_without_checking_the_delivery_again() {
    let mut r = Rig::new().await;
    script(&r);
    let d = delivered(&mut r).await;
    let id = uuid::Uuid::new_v4().to_string();
    let mut extra = rework(&d.run, &d.sha);
    extra["run_id"] = json!(id);
    assert_eq!(r.start_on(&d.flow, &d.todo, extra.clone()).await.unwrap(), id);
    r.wait_status(&id, FlowRunStatus::Done).await;
    commit_in(&r, &d.dir, "later.txt");
    assert_eq!(r.start_on(&d.flow, &d.todo, extra).await.unwrap(), id);
    assert_eq!(r.td().ctx.store.flow_run_ids(&d.todo).await.unwrap(), [d.run.clone(), id]);
    r.finish().await;
}

#[tokio::test]
async fn a_delivery_that_changed_since_it_was_read_is_refused() {
    let mut r = Rig::new().await;
    script(&r);
    let d = delivered(&mut r).await;

    // 未跟踪的文件
    std::fs::write(d.dir.join("untracked.txt"), "u").unwrap();
    let err = refused(&mut r, &d.flow, &d.todo, rework(&d.run, &d.sha)).await;
    assert_eq!(shape(&err), invalid("rework.sha", "dirty"));
    std::fs::remove_file(d.dir.join("untracked.txt")).unwrap();
    // 已跟踪文件的改动
    std::fs::write(d.dir.join("README.md"), "changed\n").unwrap();
    let err = refused(&mut r, &d.flow, &d.todo, rework(&d.run, &d.sha)).await;
    assert_eq!(shape(&err), invalid("rework.sha", "dirty"));
    r.git(&d.dir, &["checkout", "--", "README.md"]);

    // 会话里还有一轮在跑
    let sid = r.execs(&d.run).await[0].exec.session_id.clone().unwrap();
    r.f.send(&sid, "hold on").await.unwrap();
    r.f.wait_turn_delivered(&sid).await;
    let err = refused(&mut r, &d.flow, &d.todo, rework(&d.run, &d.sha)).await;
    assert_eq!(shape(&err), (ErrorCode::Busy, None, Some("flow_run")));
    assert_eq!(err.run_id.as_deref(), Some(d.run.as_str()));
    super::follow_up::handle_of(&r, &sid).release();
    assert!(
        eventually(T, || async { !r.td().ctx.sessions.flow_view(&sid).await.unwrap().busy }).await,
        "the session never settled"
    );

    let head = commit_in(&r, &d.dir, "later.txt");
    let err = refused(&mut r, &d.flow, &d.todo, rework(&d.run, &d.sha)).await;
    assert_eq!(shape(&err), invalid("rework.sha", "moved"));
    assert_eq!(err.head.as_deref(), Some(head.as_str()));
    r.finish().await;
}

#[tokio::test]
async fn without_the_worktree_the_branch_and_then_the_commit_are_checked() {
    let mut r = Rig::new().await;
    script(&r);
    let d = delivered(&mut r).await;
    let row = r.run(&d.run).await.worktree.unwrap();
    assert!(eventually(T, || async { !r.td().ctx.sessions.project_busy("proj").await }).await);
    let _: Empty = r.f.call(methods::WORKSPACE_REMOVE_WORKTREE, json!({ "id": row.id, "force": true })).await.unwrap();
    assert!(!d.dir.exists());

    r.git(&r.f.repo, &["update-ref", &format!("refs/heads/{}", d.branch), &d.base]);
    let err = refused(&mut r, &d.flow, &d.todo, rework(&d.run, &d.sha)).await;
    assert_eq!(shape(&err), invalid("rework.sha", "moved"));
    assert_eq!(err.head.as_deref(), Some(d.base.as_str()));
    r.git(&r.f.repo, &["update-ref", &format!("refs/heads/{}", d.branch), &d.sha]);

    let next = r.start_on(&d.flow, &d.todo, rework(&d.run, &d.sha)).await.unwrap();
    r.wait_status(&next, FlowRunStatus::Done).await;
    assert_eq!(r.execs(&next).await[0].exec.input_sha.as_deref(), Some(d.sha.as_str()));

    // 分支也没了：只要提交对象还在
    r.git(&r.f.repo, &["update-ref", "-d", &format!("refs/heads/{}", d.branch)]);
    let err = refused(&mut r, &d.flow, &d.todo, rework(&d.run, &"1".repeat(40))).await;
    assert_eq!(shape(&err), invalid("rework.sha", "gone"));
    let third = r.start_on(&d.flow, &d.todo, rework(&d.run, &d.sha)).await.unwrap();
    r.wait_status(&third, FlowRunStatus::Done).await;
    r.finish().await;
}

#[tokio::test]
async fn rework_requests_are_checked_in_order() {
    let mut r = Rig::new().await;
    script(&r);
    let d = delivered(&mut r).await;
    let note = |note: String| json!({ "rework": { "run_id": d.run, "sha": d.sha, "note": note } });

    for (extra, field, reason) in [
        (rework("nope", &d.sha), "rework.run_id", "format"),
        (rework(&d.run, &d.sha[..12]), "rework.sha", "format"),
        (note(" \n\t".into()), "rework.note", "empty"),
        (note("x".repeat(4097)), "rework.note", "too_long"),
        (rework(&uuid::Uuid::new_v4().to_string(), &d.sha), "rework.run_id", "not_found"),
    ] {
        let err = refused(&mut r, &d.flow, &d.todo, extra).await;
        assert_eq!(shape(&err), invalid(field, reason));
    }
    let mut extra = rework(&d.run, &d.sha);
    extra["base"] = json!("main");
    assert_eq!(shape(&refused(&mut r, &d.flow, &d.todo, extra).await), invalid("base", "rework"));
    // 改什么只由看过结果的人写：会话里的 agent 不能替人开返工运行
    let mut extra = rework(&d.run, &d.sha);
    extra["origin_session"] = json!(r.execs(&d.run).await[0].exec.session_id);
    assert_eq!(shape(&refused(&mut r, &d.flow, &d.todo, extra).await), invalid("origin_session", "rework"));
    let mut extra = rework(&d.run, &d.sha);
    extra["project"] = json!("other");
    assert_eq!(shape(&refused(&mut r, &d.flow, &d.todo, extra).await), invalid("project", "rework"));

    // 别的清单项的运行
    let other = r.todo().await;
    let err = refused(&mut r, &d.flow, &other, rework(&d.run, &d.sha)).await;
    assert_eq!(shape(&err), invalid("rework.run_id", "not_found"));

    // 还没结束的、取消了的运行
    let gated = r.put(vec![json!({"kind":"gate","id":"g","form":"confirm"})]).await;
    let running = r.start_on(&gated, &other, json!({})).await.unwrap();
    r.wait_status(&running, FlowRunStatus::Waiting).await;
    let err = refused(&mut r, &d.flow, &other, rework(&running, &d.sha)).await;
    assert_eq!(shape(&err), invalid("rework.run_id", "not_done"));
    let mut c = r.td().local_cli_client();
    let _: FlowRun = c.call(r.td(), methods::FLOW_RUN_CANCEL, json!({ "id": running })).await.unwrap();
    let err = refused(&mut r, &d.flow, &other, rework(&running, &d.sha)).await;
    assert_eq!(shape(&err), invalid("rework.run_id", "not_done"));

    // 返工也算进这一项的 20 次
    let done = r.run(&d.run).await;
    let mut conn = r.td().ctx.store.pool().acquire().await.unwrap();
    for i in 0..19u64 {
        let mut run = done.clone();
        run.id = uuid::Uuid::new_v4().to_string();
        run.started_ms = i + 1;
        let new = anycon_daemon::flows::run_store::NewRun {
            run,
            base: d.base.clone(),
            base_display: "main".into(),
            base_sha: d.base.clone(),
            definition: "{}".into(),
            goal: None,
            rework_note: None,
        };
        anycon_daemon::flows::run_store::flow_run_insert_on(&mut conn, &new).await.unwrap();
    }
    drop(conn);
    let err = refused(&mut r, &d.flow, &d.todo, note("x".repeat(4096))).await;
    assert_eq!(shape(&err), invalid("todo_id", "too_many_runs"));
    r.finish().await;
}

#[tokio::test]
async fn an_unusable_earlier_worktree_is_refused_with_a_way_to_fix_it() {
    let mut r = Rig::new().await;
    script(&r);
    let d = delivered(&mut r).await;
    let pointer = d.dir.join(".git");
    let original = std::fs::read_to_string(&pointer).unwrap();

    // `.git` 指针对不上：修它的办法是 `git worktree repair`，不能叫人移除
    std::fs::write(&pointer, "gitdir: /nonexistent\n").unwrap();
    let err = refused(&mut r, &d.flow, &d.todo, rework(&d.run, &d.sha)).await;
    assert_eq!(shape(&err), invalid("rework.sha", "worktree"));
    let message = r.start_on(&d.flow, &d.todo, rework(&d.run, &d.sha)).await.unwrap_err().message;
    assert!(message.contains("git worktree repair") && !message.contains("remove"), "{message}");

    // `.git` 不是文件
    std::fs::remove_file(&pointer).unwrap();
    std::fs::create_dir(&pointer).unwrap();
    let err = refused(&mut r, &d.flow, &d.todo, rework(&d.run, &d.sha)).await;
    assert_eq!(shape(&err), invalid("rework.sha", "worktree"));
    let message = r.start_on(&d.flow, &d.todo, rework(&d.run, &d.sha)).await.unwrap_err().message;
    assert!(message.contains("check or repair") && !message.contains("remove"), "{message}");

    std::fs::remove_dir(&pointer).unwrap();
    std::fs::write(&pointer, original).unwrap();
    let next = r.start_on(&d.flow, &d.todo, rework(&d.run, &d.sha)).await.unwrap();
    r.wait_status(&next, FlowRunStatus::Done).await;
    r.finish().await;
}

#[tokio::test]
async fn without_a_worktree_record_only_the_commit_is_checked() {
    let mut r = Rig::new().await;
    script(&r);
    let d = delivered(&mut r).await;
    // 记录随最后一个会话删掉之后，分支名无从得知
    let row = r.run(&d.run).await.worktree.unwrap();
    r.td().ctx.store.delete_worktree(&row.id).await.unwrap();
    r.git(&r.f.repo, &["update-ref", &format!("refs/heads/{}", d.branch), &d.base]);

    let err = refused(&mut r, &d.flow, &d.todo, rework(&d.run, &"1".repeat(40))).await;
    assert_eq!(shape(&err), invalid("rework.sha", "gone"));
    let next = r.start_on(&d.flow, &d.todo, rework(&d.run, &d.sha)).await.unwrap();
    r.wait_status(&next, FlowRunStatus::Done).await;
    assert_eq!(base_sha(&r, &next).await, d.sha);
    r.finish().await;
}

#[tokio::test]
async fn a_rework_run_writes_its_project_back_and_shows_on_the_item_at_once() {
    let mut r = Rig::new().await;
    script(&r);
    let d = delivered(&mut r).await;
    let mut c = r.td().local_cli_client();
    let _: Todo = c.call(r.td(), methods::TODO_UPDATE, json!({ "id": d.todo, "project": "other" })).await.unwrap();
    let gated = r.put(vec![json!({"kind":"gate","id":"g","form":"confirm"})]).await;
    let mut p = json!({ "todo_id": d.todo, "flow_id": gated, "roles": { "w": { "no_push": false } } });
    p["rework"] = rework(&d.run, &d.sha)["rework"].clone();
    let started: FlowStartResult = c.call(r.td(), methods::FLOW_START, p).await.unwrap();
    assert_eq!(started.run.project, "proj");
    assert_eq!(started.todo.project.as_deref(), Some("proj"));
    assert_eq!(started.todo.activity, Some(TodoActivity::Working));
    r.wait_status(&started.run.id, FlowRunStatus::Waiting).await;
    let got: Todo = c.call(r.td(), methods::TODO_GET, json!({ "id": d.todo })).await.unwrap();
    assert_eq!((got.project.as_deref(), got.activity), (Some("proj"), Some(TodoActivity::Waiting)));
    r.finish().await;
}

/// 同一个 `run_id` 的两次调用同时进来，不论谁先：建成的那次运行的起点引用在，而且指着它自己的起点。
#[tokio::test]
async fn concurrent_starts_with_one_run_id_leave_the_run_holding_its_own_start_commit() {
    let mut r = Rig::new().await;
    script(&r);
    let d = delivered(&mut r).await;
    let second = r.start_on(&d.flow, &d.todo, rework(&d.run, &d.sha)).await.unwrap();
    r.wait_status(&second, FlowRunStatus::Done).await;
    r.td().ctx.flows.wait_idle().await;
    let (second_dir, _) = r.wt(&second).await;
    let second_sha = r.git(&second_dir, &["rev-parse", "HEAD"]);
    let gated = r.put(vec![json!({"kind":"gate","id":"g","form":"confirm"})]).await;

    let call = |id: &str, extra: Value| {
        let mut p =
            json!({ "todo_id": d.todo, "flow_id": gated, "run_id": id, "roles": { "w": { "no_push": false } } });
        for (k, v) in extra.as_object().cloned().unwrap() {
            p[k] = v;
        }
        let mut c = r.td().local_cli_client();
        let td = r.td();
        async move {
            let started: Result<FlowStartResult, RpcError> = c.call(td, methods::FLOW_START, p).await;
            started
        }
    };
    let mut failing = rework(&d.run, &d.sha);
    failing["limits"] = json!({ "max_dispatches": 0 });
    // 两个起点不同；一个调用注定失败、另一个成功
    let cases = [(rework(&d.run, &d.sha), rework(&second, &second_sha)), (failing, rework(&d.run, &d.sha))];
    let mut cancel = r.td().local_cli_client();
    for (first, other) in cases {
        let id = uuid::Uuid::new_v4().to_string();
        let (a, b) = tokio::join!(call(&id, first), call(&id, other));
        let run = b.as_ref().or(a.as_ref()).expect("one call starts the run").run.clone();
        let start = run.rework.expect("a rework run").sha;
        assert_eq!(refs(&r, &id), [format!("refs/anycon/flows/{id}/start {start}")]);
        let _: FlowRun = cancel.call(r.td(), methods::FLOW_RUN_CANCEL, json!({ "id": id })).await.unwrap();
    }
    r.finish().await;
}
