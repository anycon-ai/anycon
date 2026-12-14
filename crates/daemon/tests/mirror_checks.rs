//! 远程检查的 C 侧（§ 30.22）：通过 RPC 扮演项目节点 B 的镜像设备。
//!
//! 检查命令要用 shell 时写成 git 的 `!` 别名：由 git 带的 sh 执行，Windows 上也有。

mod common;

use std::path::{Path, PathBuf};
use std::time::Duration;

use anycon_daemon::local_methods::FLOW_CHECK_SET;
use anycon_daemon::testutil::{TestClient, TestDaemon};
use anycon_protocol::methods::*;
use anycon_protocol::{ErrorCode, RpcError};
use base64::Engine as _;
use common::Schemas;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

const WAIT: Duration = Duration::from_secs(30);

fn assert_error(err: RpcError, code: ErrorCode, reason: Option<&str>) {
    assert_eq!(err.stable_code(), Some(code), "{err:?}");
    assert_eq!(err.data.as_ref().and_then(|d| d.reason.as_deref()), reason, "{err:?}");
}

fn assert_field(err: RpcError, field: &str) {
    assert_eq!(err.stable_code(), Some(ErrorCode::Invalid), "{err:?}");
    assert_eq!(err.data.as_ref().and_then(|d| d.field.as_deref()), Some(field), "{err:?}");
}

fn check_id(n: u32) -> String {
    format!("{n:08x}-1111-4222-8333-444444444444")
}

/// C 节点（被测的 daemon）和 B：B 是一台已配对的镜像设备，外加它自己的一份克隆。
struct Fx {
    td: TestDaemon,
    /// 本机 CLI。
    human: TestClient,
    b: TestClient,
    /// C 上的项目 `proj`。
    repo: PathBuf,
    /// B 的克隆。
    clone: PathBuf,
    base: String,
    schemas: Schemas,
}

impl Fx {
    async fn new() -> Fx {
        Fx::with(&[("mirror.checks", "true")]).await
    }

    async fn with(overrides: &[(&str, &str)]) -> Fx {
        let td = TestDaemon::start_mirror_serve_git(overrides).await;
        let repo = td.new_repo("proj");
        let base = td.git(&repo, &["rev-parse", "HEAD"]);
        let clone = td.dir.path().join("b-clone");
        td.git(td.dir.path(), &["clone", "-q", repo.to_str().unwrap(), clone.to_str().unwrap()]);
        let human = td.local_cli_client();
        let b = td.mirror_device_client("b", "B").await;
        Fx { td, human, b, repo, clone, base, schemas: Schemas::load() }
    }

    async fn call(&mut self, method: &str, params: Value) -> Result<Value, RpcError> {
        self.b.call(&self.td, method, params).await
    }

    async fn ok(&mut self, method: &str, params: Value) -> Value {
        self.call(method, params).await.unwrap_or_else(|e| panic!("{method}: {e:?}"))
    }

    async fn err(&mut self, method: &str, params: Value) -> RpcError {
        self.call(method, params).await.expect_err(method)
    }

    async fn local(&mut self, method: &str, params: Value) -> Value {
        self.human.call(&self.td, method, params).await.unwrap_or_else(|e| panic!("{method}: {e:?}"))
    }

    async fn define(&mut self, name: &str, script: &str) {
        let alias = format!("alias.check=!{script}");
        self.define_command(name, json!(["git", "-c", alias, "check"])).await;
    }

    async fn define_command(&mut self, name: &str, command: Value) {
        self.local(FLOW_CHECK_SET, json!({"project":"proj","name":name,"command":command})).await;
    }

    async fn grant(&mut self, mut changes: Value) {
        changes["requester"] = json!("b");
        self.local(MIRROR_SCOPE_SET, changes).await;
    }

    /// 定义好 `test` 并放进范围。
    async fn allow(&mut self, script: &str) {
        self.define("test", script).await;
        self.grant(json!({"checks":[{"project":"proj","names":["test"]}]})).await;
    }

    fn set_config(&self, key: &str, value: &str) {
        anycon_daemon::config::set_value(&self.td.paths, key, value).unwrap();
        self.td.ctx.config.reload().unwrap();
    }

    fn params(&self, n: u32, input: &str) -> Value {
        json!({"check_id":check_id(n),"project":"proj","name":"test","base_sha":self.base,"input_sha":input})
    }

    /// 只在 B 的克隆里有的提交。
    fn commit_on_b(&self, marker: &str) -> String {
        self.td.commit_file(&self.clone, "marker.txt", marker, "from b")
    }

    fn bundle(&self, n: u32, input: &str) -> Vec<u8> {
        let id = check_id(n);
        let refname = format!("refs/anycon/check/{id}");
        let file = self.td.dir.path().join(format!("{id}.bundle"));
        self.td.git(&self.clone, &["update-ref", &refname, input]);
        self.td.git(&self.clone, &["bundle", "create", file.to_str().unwrap(), &refname, &format!("^{}", self.base)]);
        std::fs::read(file).unwrap()
    }

    async fn upload(&mut self, bytes: &[u8]) -> String {
        let begun = self.ok(BLOB_PUT_BEGIN, begin(bytes.len(), &hex::encode(Sha256::digest(bytes)))).await;
        self.schemas.check("BlobPutBeginResult", &begun, BLOB_PUT_BEGIN);
        let id = begun["blob_id"].as_str().unwrap().to_string();
        let size = begun["chunk_size"].as_u64().unwrap() as usize;
        for (index, chunk) in bytes.chunks(size).enumerate() {
            let data = base64::engine::general_purpose::STANDARD.encode(chunk);
            self.ok(BLOB_PUT_CHUNK, json!({"blob_id":id,"index":index,"data":data})).await;
        }
        let done = self.ok(BLOB_PUT_END, json!({"blob_id":id})).await;
        self.schemas.check("AttachmentRef", &done, BLOB_PUT_END);
        id
    }

    /// 发 `check_start`，应答符合 schema。
    async fn start(&mut self, params: Value) -> u64 {
        let started = self.ok(MIRROR_CHECK_START, params).await;
        self.schemas.check("MirrorCheckStartResult", &started, MIRROR_CHECK_START);
        started["accepted_ms"].as_u64().unwrap()
    }

    async fn done(&mut self, n: u32) -> Value {
        let id = check_id(n);
        let notice = self
            .b
            .wait_notification(WAIT, |m| m.method == MIRROR_CHECK_DONE && m.params["check_id"] == id.as_str())
            .await
            .expect("mirror.check_done");
        self.schemas.check("MirrorCheck", &notice.params, MIRROR_CHECK_DONE);
        notice.params
    }

    async fn get(&mut self, n: u32) -> Value {
        let got = self.ok(MIRROR_CHECK_GET, json!({"check_id":check_id(n)})).await;
        self.schemas.check("MirrorCheck", &got, MIRROR_CHECK_GET);
        got
    }

    async fn cancel(&mut self, n: u32) {
        let got = self.ok(MIRROR_CHECK_CANCEL, json!({"check_id":check_id(n)})).await;
        self.schemas.check("Empty", &got, MIRROR_CHECK_CANCEL);
    }

    async fn remaining(&mut self) -> u64 {
        self.ok(MIRROR_STATUS, json!({})).await["checks"]["remaining"].as_u64().unwrap()
    }

    /// 临时 worktree 和引用都不在了。
    fn assert_clean(&self) {
        self.assert_clean_at(&self.repo);
    }

    fn assert_clean_at(&self, repo: &Path) {
        let worktrees = self.td.git(repo, &["worktree", "list", "--porcelain"]);
        assert!(!worktrees.contains("remote-checks"), "{worktrees}");
        assert_eq!(self.td.git(repo, &["for-each-ref", "refs/anycon"]), "");
        let left = std::fs::read_dir(checks_dir(repo)).map(|d| d.count()).unwrap_or(0);
        assert_eq!(left, 0);
        assert_eq!(self.td.git(repo, &["status", "--porcelain"]), "");
    }

    /// 轮询到检查结束。
    async fn finished(&mut self, n: u32) -> Value {
        let deadline = tokio::time::Instant::now() + WAIT;
        loop {
            let got = self.get(n).await;
            if got["status"] != "running" {
                return got;
            }
            assert!(tokio::time::Instant::now() < deadline, "check {n} did not finish");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    async fn scope_checks(&mut self) -> Value {
        self.local(MIRROR_SCOPE_GET, json!({"requester":"b"})).await["scope"]["checks"].clone()
    }

    /// 一条长时间运行的检查：把自己的进程号写到仓库外面。
    async fn allow_slow(&mut self) -> PathBuf {
        let pid = self.td.dir.path().join("pid");
        self.allow(&format!("echo $$ > '{0}.tmp'; /bin/mv '{0}.tmp' '{0}'; exec /bin/sleep 120", sh_path(&pid))).await;
        pid
    }
}

fn begin(size: usize, sha256: &str) -> Value {
    json!({"name":"check.bundle","mime":"application/octet-stream","size":size,"sha256":sha256,"purpose":"git_bundle"})
}

async fn until(what: &str, mut ready: impl FnMut() -> bool) {
    let deadline = tokio::time::Instant::now() + WAIT;
    while !ready() {
        assert!(tokio::time::Instant::now() < deadline, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

async fn running_pid(file: &Path) -> String {
    until("the check to run", || file.exists()).await;
    let pid = std::fs::read_to_string(file).unwrap().trim().to_string();
    std::fs::remove_file(file).unwrap();
    pid
}

/// 脚本里记下的进程号只在 Unix 上是系统的进程号；Windows 上是 git 的 sh 自己编的，查不了。
async fn assert_killed(pid: &str) {
    #[cfg(unix)]
    until("the check process to die", || {
        !std::process::Command::new("/bin/kill")
            .args(["-0", pid])
            .stderr(std::process::Stdio::null())
            .status()
            .unwrap()
            .success()
    })
    .await;
    #[cfg(not(unix))]
    let _ = pid;
}

/// sh 脚本里的路径。
fn sh_path(path: &Path) -> String {
    path.display().to_string().replace('\\', "/")
}

fn checks_dir(repo: &Path) -> PathBuf {
    repo.join(".anycon").join("remote-checks")
}

#[tokio::test]
async fn rejects_in_order_then_runs_the_check_on_the_bundled_commit() {
    let mut f = Fx::with(&[]).await;
    let input = f.commit_on_b("from-b\n");
    let runs = f.td.dir.path().join("runs");
    let script = format!(
        "echo run >> '{}'; /bin/cat marker.txt; echo agent=$ANYCON_AGENT session=${{ANYCON_SESSION_ID:-none}}",
        sh_path(&runs)
    );
    f.define("test", &script).await;
    std::fs::create_dir(f.td.workspace.join("plain")).unwrap();
    std::fs::create_dir(f.td.workspace.join("gone")).unwrap();
    f.grant(json!({"checks":[
        {"project":"proj","names":["test","ghost"]},
        {"project":"plain","names":["test"]},
        {"project":"gone","names":["test"]},
    ]}))
    .await;
    // 进了范围之后项目没了
    std::fs::remove_dir(f.td.workspace.join("gone")).unwrap();

    // 开关缺省关着：状态里没有 `checks`，不能开始，也不能上传
    let info = f.ok(NODE_INFO, json!({})).await;
    assert_eq!(info["mirror_checks"], false);
    assert_eq!(info["capabilities"]["mirror_checks"], true);
    assert!(f.ok(MIRROR_STATUS, json!({})).await.get("checks").is_none());
    let p = f.params(1, &input);
    assert_error(f.err(MIRROR_CHECK_START, p.clone()).await, ErrorCode::Forbidden, Some("checks_off"));
    assert_error(f.err(BLOB_PUT_BEGIN, begin(1, &"0".repeat(64))).await, ErrorCode::Forbidden, Some("checks_off"));

    f.set_config("mirror.checks", "true");
    assert_eq!(f.ok(NODE_INFO, json!({})).await["mirror_checks"], true);
    let status = f.ok(MIRROR_STATUS, json!({})).await;
    f.schemas.check("MirrorStatus", &status, MIRROR_STATUS);
    assert_eq!(
        status["checks"],
        json!({"projects":[
            {"project":"proj","names":["test","ghost"],"defined":["test"]},
            {"project":"plain","names":["test"],"defined":[]},
            {"project":"gone","names":["test"],"defined":[]},
        ],"remaining":20,"max":1})
    );

    let with = |key: &str, value: &str| {
        let mut p = p.clone();
        p[key] = json!(value);
        p
    };
    for (key, value) in [("check_id", "nope"), ("name", "Bad Name"), ("base_sha", "HEAD"), ("input_sha", "--help")] {
        assert_field(f.err(MIRROR_CHECK_START, with(key, value)).await, key);
    }
    for (key, value) in [("name", "other"), ("project", "elsewhere")] {
        assert_error(f.err(MIRROR_CHECK_START, with(key, value)).await, ErrorCode::Forbidden, Some("out_of_scope"));
    }
    for project in ["gone", "plain"] {
        assert_error(f.err(MIRROR_CHECK_START, with("project", project)).await, ErrorCode::Invalid, Some("no_project"));
    }
    assert_error(f.err(MIRROR_CHECK_START, with("name", "ghost")).await, ErrorCode::Invalid, Some("undefined"));
    assert_error(
        f.err(MIRROR_CHECK_START, with("base_sha", &"0".repeat(40))).await,
        ErrorCode::Invalid,
        Some("base_missing"),
    );
    assert_error(f.err(MIRROR_CHECK_START, p.clone()).await, ErrorCode::Invalid, Some("need_bundle"));
    assert_error(
        f.err(MIRROR_CHECK_START, with("bundle", &"0".repeat(32))).await,
        ErrorCode::Invalid,
        Some("bundle_missing"),
    );
    // 坏的 bundle：不是 bundle 的文件、和这次的 `check_id` 对不上的 bundle
    let garbage = f.upload(b"not a bundle").await;
    assert_error(f.err(MIRROR_CHECK_START, with("bundle", &garbage)).await, ErrorCode::Invalid, Some("bad_bundle"));
    let other = f.bundle(99, &input);
    let other = f.upload(&other).await;
    assert_error(f.err(MIRROR_CHECK_START, with("bundle", &other)).await, ErrorCode::Invalid, Some("bad_bundle"));
    // 引用名对得上，指向的却是别的提交
    let newer = f.commit_on_b("newer\n");
    let moved = f.bundle(1, &newer);
    let moved = f.upload(&moved).await;
    assert_error(f.err(MIRROR_CHECK_START, with("bundle", &moved)).await, ErrorCode::Invalid, Some("bad_bundle"));
    // 拒绝掉的不计次数、不留记录、不留引用
    assert_eq!(f.remaining().await, 20);
    assert_error(f.err(MIRROR_CHECK_GET, json!({"check_id":check_id(1)})).await, ErrorCode::NotFound, None);
    assert_eq!(f.td.git(&f.repo, &["for-each-ref", "refs/anycon"]), "");

    let bytes = f.bundle(1, &input);
    let bundle = f.upload(&bytes).await;
    let params = with("bundle", &bundle);
    let accepted = f.start(params.clone()).await;
    let done = f.done(1).await;
    assert_eq!(done["status"], "done");
    assert_eq!(done["result"], "pass");
    assert_eq!(done["output"], "from-b\nagent=1 session=none\n[exit code 0]");
    assert_eq!(done["exit"], json!({"code":0}));
    assert_eq!(f.get(1).await, done);
    f.assert_clean();
    assert_eq!(std::fs::read_dir(f.td.ctx.bundles.dir()).unwrap().count(), 0);

    // 同一个 `check_id` 不跑两遍，不再计次数；参数不同被拒
    assert_eq!(f.start(params).await, accepted);
    assert_eq!(f.start(p.clone()).await, accepted);
    assert_field(f.err(MIRROR_CHECK_START, with("input_sha", &"1".repeat(40))).await, "check_id");
    assert_eq!(std::fs::read_to_string(&runs).unwrap(), "run\n");
    assert_eq!(f.remaining().await, 19);
    // 已经结束的取消是空操作
    f.cancel(1).await;
    assert_eq!(f.get(1).await["status"], "done");

    let audit = f.local(NODE_AUDIT, json!({"limit":100})).await;
    let entries: Vec<_> =
        audit["entries"].as_array().unwrap().iter().filter(|e| e["action"] == "mirror.check").collect();
    assert_eq!(entries.len(), 1);
    assert_eq!(
        entries[0]["detail"],
        json!({"requester":"b","check_id":check_id(1),"project":"proj","name":"test","status":"done",
               "result":"pass","exit_code":0,"timed_out":false})
    );
}

#[tokio::test]
async fn failing_checks_on_commits_the_node_already_has_need_no_bundle() {
    let mut f = Fx::new().await;
    f.allow("echo boom; exit 3").await;
    let base = f.base.clone();
    let p = f.params(1, &base);
    f.start(p).await;
    let done = f.done(1).await;
    assert_eq!((done["status"].as_str(), done["result"].as_str()), (Some("done"), Some("fail")));
    assert_eq!(done["output"], "boom\n[exit code 3]");
    assert_eq!(done["exit"], json!({"code":3}));
    f.assert_clean();

    // 带来的 bundle 用不着：不导入，直接删掉
    let input = f.commit_on_b("unused");
    let bytes = f.bundle(2, &input);
    let bundle = f.upload(&bytes).await;
    let mut p = f.params(2, &base);
    p["bundle"] = json!(bundle);
    f.define_command("test", json!(["git", "--version"])).await;
    f.start(p).await;
    let done = f.done(2).await;
    assert_eq!(done["result"], "pass");
    assert_eq!(std::fs::read_dir(f.td.ctx.bundles.dir()).unwrap().count(), 0);
    f.assert_clean();

    // 启动不了
    f.define_command("test", json!(["anycon-no-such-program"])).await;
    let p = f.params(3, &base);
    f.start(p).await;
    let done = f.done(3).await;
    assert_eq!((done["status"].as_str(), done["error"]["code"].as_str()), (Some("failed"), Some("spawn")));
    f.assert_clean();

    // 被信号杀掉
    #[cfg(unix)]
    {
        f.define_command("test", json!(["/bin/sh", "-c", "kill -9 $$"])).await;
        let p = f.params(4, &base);
        f.start(p).await;
        let done = f.done(4).await;
        assert_eq!(done["result"], "fail");
        assert_eq!(done["exit"], json!({"signal":true}));
        f.assert_clean();
    }
}

#[tokio::test]
async fn concurrency_daily_budget_cancel_and_ownership() {
    let mut f = Fx::new().await;
    let pid = f.allow_slow().await;
    f.grant(json!({"daily_checks":2})).await;
    let base = f.base.clone();
    let first = f.params(1, &base);
    f.start(first).await;
    let running = running_pid(&pid).await;
    assert_eq!(f.get(1).await, json!({"check_id":check_id(1),"status":"running"}));
    let second = f.params(2, &base);
    assert_error(f.err(MIRROR_CHECK_START, second.clone()).await, ErrorCode::Busy, Some("no_capacity"));

    // 别的镜像设备碰不到
    let mut other = f.td.mirror_device_client("c", "C").await;
    for method in [MIRROR_CHECK_GET, MIRROR_CHECK_CANCEL] {
        let err = other.call::<Value>(&f.td, method, json!({"check_id":check_id(1)})).await.unwrap_err();
        assert_error(err, ErrorCode::Forbidden, Some("mirror_device"));
        assert_error(f.err(method, json!({"check_id":check_id(7)})).await, ErrorCode::NotFound, None);
    }
    f.cancel(1).await;
    let done = f.done(1).await;
    assert_eq!(done, json!({"check_id":check_id(1),"status":"cancelled"}));
    assert_killed(&running).await;
    f.assert_clean();
    // 结果只推给发起的那台
    assert!(other.drain_now().iter().all(|n| n.method != MIRROR_CHECK_DONE));
    for method in [MIRROR_CHECK_GET, MIRROR_CHECK_CANCEL] {
        let err = other.call::<Value>(&f.td, method, json!({"check_id":check_id(1)})).await.unwrap_err();
        assert_error(err, ErrorCode::Forbidden, Some("mirror_device"));
    }

    f.grant(json!({"max_checks":2})).await;
    f.start(second).await;
    let running = running_pid(&pid).await;
    let third = f.params(3, &base);
    assert_error(f.err(MIRROR_CHECK_START, third).await, ErrorCode::Busy, Some("budget"));
    assert_eq!(f.remaining().await, 0);
    let scope = f.local(MIRROR_SCOPE_GET, json!({"requester":"b"})).await;
    assert_eq!(scope["used_checks"], 2);
    f.cancel(2).await;
    f.done(2).await;
    assert_killed(&running).await;
}

#[tokio::test]
async fn bundles_cannot_be_read_referenced_or_touched_by_others() {
    let mut f = Fx::new().await;
    f.allow("true").await;
    let sha = hex::encode(Sha256::digest(b"abc"));
    let mut plain = begin(3, &sha);
    plain.as_object_mut().unwrap().remove("purpose");
    assert_error(f.err(BLOB_PUT_BEGIN, plain.clone()).await, ErrorCode::Forbidden, Some("mirror_device"));
    let mut hub = f.td.hub_client("phone", "Phone");
    for client in [&mut hub, &mut f.human] {
        let err = client.call::<Value>(&f.td, BLOB_PUT_BEGIN, begin(3, &sha)).await.unwrap_err();
        assert_error(err, ErrorCode::Forbidden, Some("not_mirror_device"));
    }
    assert_error(f.err(BLOB_PUT_BEGIN, begin(64 * 1024 * 1024 + 1, &sha)).await, ErrorCode::Invalid, Some("too_large"));
    assert_error(f.err(BLOB_GET, json!({"blob_id":"0".repeat(32)})).await, ErrorCode::Forbidden, Some("mirror_device"));

    // 一个传完的、一个上传中的：第三个超了
    let done = f.upload(b"abc").await;
    let pending = f.ok(BLOB_PUT_BEGIN, begin(3, &sha)).await["blob_id"].as_str().unwrap().to_string();
    assert_error(f.err(BLOB_PUT_BEGIN, begin(3, &sha)).await, ErrorCode::Busy, None);

    assert!(f.td.ctx.store.blob_get(&done).await.unwrap().is_none());
    let mut other = f.td.mirror_device_client("c", "C").await;
    let chunk = json!({"blob_id":pending,"index":0,"data":"YWJj"});
    for client in [&mut hub, &mut f.human, &mut other] {
        for (method, params) in [
            (BLOB_PUT_CHUNK, chunk.clone()),
            (BLOB_PUT_END, json!({"blob_id":pending})),
            (BLOB_DISCARD, json!({"blob_id":pending})),
            (BLOB_DISCARD, json!({"blob_id":done})),
        ] {
            let err = client.call::<Value>(&f.td, method, params).await.unwrap_err();
            assert_error(err, ErrorCode::NotFound, None);
        }
    }
    for client in [&mut hub, &mut f.human] {
        let err = client.call::<Value>(&f.td, BLOB_GET, json!({"blob_id":done})).await.unwrap_err();
        assert_eq!(err.stable_code(), Some(ErrorCode::NotFound));
        // 会话消息引用不了
        let attachment = json!({"blob_id":done,"name":"check.bundle","mime":"application/octet-stream","bytes":3});
        let err = client
            .call::<Value>(
                &f.td,
                SESSION_CREATE,
                json!({"agent":"fake","prompt":"x","message_id":"m1","attachments":[attachment]}),
            )
            .await
            .unwrap_err();
        assert_eq!(err.stable_code(), Some(ErrorCode::NotFound), "{err:?}");
    }

    // 镜像设备也碰不到普通的 blob
    let normal = f.local(BLOB_PUT_BEGIN, plain).await["blob_id"].as_str().unwrap().to_string();
    let chunk = json!({"blob_id":normal,"index":0,"data":"YWJj"});
    assert_error(f.err(BLOB_PUT_CHUNK, chunk.clone()).await, ErrorCode::NotFound, None);
    assert_error(f.err(BLOB_PUT_END, json!({"blob_id":normal})).await, ErrorCode::NotFound, None);
    f.ok(BLOB_DISCARD, json!({"blob_id":normal})).await;
    f.local(BLOB_PUT_CHUNK, chunk).await;
    f.local(BLOB_PUT_END, json!({"blob_id":normal})).await;

    // 哈希对不上的丢掉
    f.ok(BLOB_DISCARD, json!({"blob_id":pending})).await;
    let wrong = f.ok(BLOB_PUT_BEGIN, begin(3, &"0".repeat(64))).await["blob_id"].as_str().unwrap().to_string();
    assert_error(f.err(BLOB_PUT_END, json!({"blob_id":wrong})).await, ErrorCode::Invalid, Some("incomplete"));
    f.ok(BLOB_PUT_CHUNK, json!({"blob_id":wrong,"index":0,"data":"YWJj"})).await;
    assert_error(f.err(BLOB_PUT_END, json!({"blob_id":wrong})).await, ErrorCode::Invalid, Some("hash_mismatch"));

    // 10 分钟没用掉就回收
    f.td.ctx.bundles.advance_clock(Duration::from_secs(10 * 60));
    let input = f.commit_on_b("late");
    let mut p = f.params(1, &input);
    p["bundle"] = json!(done);
    assert_error(f.err(MIRROR_CHECK_START, p).await, ErrorCode::Invalid, Some("bundle_missing"));
    assert_eq!(std::fs::read_dir(f.td.ctx.bundles.dir()).unwrap().count(), 0);

    // daemon 重启清空目录
    let kept = f.upload(b"abc").await;
    f.td.restart().await;
    assert_eq!(std::fs::read_dir(f.td.ctx.bundles.dir()).unwrap().count(), 0);
    f.b = f.td.mirror_connection("b");
    let mut p = f.params(1, &input);
    p["bundle"] = json!(kept);
    assert_error(f.err(MIRROR_CHECK_START, p).await, ErrorCode::Invalid, Some("bundle_missing"));
}

#[tokio::test]
async fn turning_off_checks_or_source_kills_running_checks() {
    let mut f = Fx::new().await;
    let pid = f.allow_slow().await;
    let base = f.base.clone();
    for (n, key) in [(1, "mirror.checks"), (2, "mirror.source")] {
        let p = f.params(n, &base);
        f.start(p).await;
        let running = running_pid(&pid).await;
        f.set_config(key, "false");
        assert_killed(&running).await;
        let done = f.done(n).await;
        assert_eq!(done["status"], "cancelled");
        f.assert_clean();
        let p = f.params(10 + n, &base);
        assert_error(f.err(MIRROR_CHECK_START, p).await, ErrorCode::Forbidden, Some("checks_off"));
        let upload = begin(1, &"0".repeat(64));
        assert_error(f.err(BLOB_PUT_BEGIN, upload).await, ErrorCode::Forbidden, Some("checks_off"));
        f.set_config(key, "true");
    }
    // 范围保留
    let scope = f.local(MIRROR_SCOPE_GET, json!({"requester":"b"})).await;
    assert_eq!(scope["scope"]["checks"], json!([{"project":"proj","names":["test"]}]));
}

#[tokio::test]
async fn revoking_the_device_kills_its_checks_and_deletes_its_records() {
    let mut f = Fx::new().await;
    let pid = f.allow_slow().await;
    let base = f.base.clone();
    let p = f.params(1, &base);
    f.start(p).await;
    let running = running_pid(&pid).await;
    f.upload(b"abc").await;
    f.local(NODE_REVOKE_DEVICE, json!({"device_id":"b"})).await;
    assert_killed(&running).await;
    for query in [
        "SELECT COUNT(*) FROM mirror_checks",
        "SELECT COUNT(*) FROM mirror_check_days",
        "SELECT COUNT(*) FROM mirror_scopes",
    ] {
        let count: i64 = sqlx::query_scalar(query).fetch_one(f.td.ctx.store.pool()).await.unwrap();
        assert_eq!(count, 0, "{query}");
    }
    assert_eq!(std::fs::read_dir(f.td.ctx.bundles.dir()).unwrap().count(), 0);
    f.assert_clean();
}

#[tokio::test]
async fn a_restart_records_running_checks_as_interrupted_and_cleans_up() {
    let mut f = Fx::new().await;
    let pid = f.allow_slow().await;
    let base = f.base.clone();
    let p = f.params(1, &base);
    let accepted = f.start(p.clone()).await;
    let running = running_pid(&pid).await;
    f.td.restart().await;
    assert_killed(&running).await;
    f.b = f.td.mirror_connection("b");
    f.human = f.td.local_cli_client();
    let got = f.get(1).await;
    assert_eq!(got, json!({"check_id":check_id(1),"status":"failed","error":{"code":"interrupted"}}));
    f.assert_clean();
    // 同一个 `check_id` 不重跑
    assert_eq!(f.start(p).await, accepted);
    assert!(!pid.exists());
}

#[tokio::test]
async fn records_expire_after_a_day_and_each_device_keeps_at_most_200() {
    let mut f = Fx::new().await;
    f.allow("true").await;
    let base = f.base.clone();
    let now = anycon_daemon::util::now_ms() as i64;
    let day = 24 * 60 * 60 * 1000;
    for n in 0..=200u32 {
        let finished = if n == 200 { now - day - 1 } else { now - 1000 - i64::from(n) };
        sqlx::query(
            "INSERT INTO mirror_checks (check_id, requester, project, name, base_sha, input_sha, status, started_ms,
             finished_ms) VALUES (?, 'b', 'proj', 'test', '', '', 'cancelled', 0, ?)",
        )
        .bind(check_id(1000 + n))
        .bind(finished)
        .execute(f.td.ctx.store.pool())
        .await
        .unwrap();
    }
    let p = f.params(1, &base);
    f.start(p).await;
    f.done(1).await;
    // 清理在推送之后
    let gone = |n: u32| json!({"check_id":check_id(1000 + n)});
    let deadline = tokio::time::Instant::now() + WAIT;
    while f.call(MIRROR_CHECK_GET, gone(199)).await.is_ok() {
        assert!(tokio::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_error(f.err(MIRROR_CHECK_GET, gone(200)).await, ErrorCode::NotFound, None);
    assert_eq!(f.ok(MIRROR_CHECK_GET, gone(198)).await["status"], "cancelled");
    let count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM mirror_checks").fetch_one(f.td.ctx.store.pool()).await.unwrap();
    assert_eq!(count, 200);
}

#[tokio::test]
async fn scope_can_only_be_widened_on_the_machine_and_follows_project_names() {
    let mut f = Fx::new().await;
    f.define("test", "true").await;
    let mut phone = f.td.hub_client("phone", "Phone");
    let granted = json!([{"project":"proj","names":["test","lint"]}]);
    f.grant(json!({"checks":granted,"daily_checks":10,"max_checks":2})).await;
    for (field, value) in [
        ("checks", json!([{"project":"proj","names":["test","lint","more"]}])),
        ("checks", json!([{"project":"other","names":["test"]}])),
        ("daily_checks", json!(11)),
        ("max_checks", json!(3)),
    ] {
        let mut p = json!({"requester":"b","agents":["mock"]});
        p[field] = value;
        let err = phone.call::<Value>(&f.td, MIRROR_SCOPE_SET, p).await.unwrap_err();
        assert_eq!(err.data.as_ref().and_then(|d| d.field.as_deref()), Some(field));
        assert_error(err, ErrorCode::Forbidden, Some("local_only"));
    }
    // 整个请求一起拒绝
    let scope = f.local(MIRROR_SCOPE_GET, json!({"requester":"b"})).await;
    assert_eq!(scope["scope"]["agents"], json!([]));
    assert_eq!(scope["scope"]["checks"], granted);

    let tightened = json!([{"project":"proj","names":["test"]}]);
    let set: Value = phone
        .call(&f.td, MIRROR_SCOPE_SET, json!({"requester":"b","checks":tightened,"daily_checks":5,"max_checks":1}))
        .await
        .unwrap();
    assert_eq!((&set["checks"], &set["daily_checks"], &set["max_checks"]), (&tightened, &json!(5), &json!(1)));

    for (field, value) in [
        ("checks", json!([{"project":"proj","names":[]}])),
        ("checks", json!([{"project":"proj","names":["Bad"]}])),
        ("checks", json!([{"project":"proj","names":["a"]},{"project":"proj","names":["b"]}])),
        ("checks", json!("proj")),
        ("daily_checks", json!(0)),
        ("daily_checks", json!(1001)),
        ("max_checks", json!(0)),
        ("max_checks", json!(5)),
    ] {
        let mut p = json!({"requester":"b"});
        p[field] = value;
        assert_field(f.human.call::<Value>(&f.td, MIRROR_SCOPE_SET, p).await.unwrap_err(), field);
    }

    // 远程只能关开关
    for client in [&mut phone, &mut f.human] {
        f.td.ctx.config.reload().unwrap();
        anycon_daemon::config::set_value(&f.td.paths, "mirror.checks", "false").unwrap();
        let on = json!({"changes":[{"key":"mirror.checks","value":true}]});
        let err = client.call::<Value>(&f.td, NODE_SET_CONFIG, on).await.unwrap_err();
        assert_error(err, ErrorCode::Forbidden, Some("local_only"));
    }
    // 带着节点口令也一样
    const PASSWORD: &str = "owner password 1";
    f.local(NODE_SET_ENROLL_PASSWORD, json!({"password":PASSWORD})).await;
    anycon_daemon::config::set_value(&f.td.paths, "mirror.checks", "false").unwrap();
    f.td.ctx.config.reload().unwrap();
    let on = json!({"changes":[{"key":"mirror.checks","value":true}],"password":PASSWORD});
    let err = phone.call::<Value>(&f.td, NODE_SET_CONFIG, on).await.unwrap_err();
    assert_error(err, ErrorCode::Forbidden, Some("local_only"));
    assert!(!f.td.ctx.config.get().mirror.checks);

    f.set_config("mirror.checks", "true");
    let off = json!({"changes":[{"key":"mirror.checks","value":false}]});
    phone.call::<Value>(&f.td, NODE_SET_CONFIG, off).await.unwrap();
    assert!(!f.td.ctx.config.get().mirror.checks);
    f.set_config("mirror.checks", "true");

    // 开关关了、开了，推 `status_changed`
    for on in ["false", "true"] {
        f.b.drain_for(Duration::from_millis(1500)).await;
        f.set_config("mirror.checks", on);
        f.b.wait_notification(WAIT, |n| n.method == MIRROR_STATUS_CHANGED).await.expect("status_changed");
    }

    // 定义变了，推 `status_changed`
    f.b.drain_for(Duration::from_millis(1500)).await;
    f.define("lint", "true").await;
    f.b.wait_notification(WAIT, |n| n.method == MIRROR_STATUS_CHANGED).await.expect("status_changed");

    // 项目改名：范围里的条目一起删掉
    f.b.drain_for(Duration::from_millis(1500)).await;
    f.local(WORKSPACE_RENAME, json!({"from":"proj","to":"renamed"})).await;
    f.b.wait_notification(WAIT, |n| n.method == MIRROR_STATUS_CHANGED).await.expect("status_changed");
    let scope = f.local(MIRROR_SCOPE_GET, json!({"requester":"b"})).await;
    assert!(scope["scope"].get("checks").is_none(), "{scope}");
}

#[tokio::test]
async fn scope_accepts_new_projects_only_while_they_exist() {
    let mut f = Fx::new().await;
    std::fs::create_dir(f.td.workspace.join("later")).unwrap();
    let granted = json!([{"project":"proj","names":["test"]},{"project":"later","names":["test"]}]);
    f.grant(json!({"checks":granted})).await;
    std::fs::remove_dir(f.td.workspace.join("later")).unwrap();
    // 原来就在范围里的不复查
    f.grant(json!({"checks":granted,"daily_checks":5})).await;
    assert_eq!(f.scope_checks().await, granted);
    let mut more = granted.clone();
    more.as_array_mut().unwrap().push(json!({"project":"never","names":["test"]}));
    let set = json!({"requester":"b","checks":more});
    let err = f.human.call::<Value>(&f.td, MIRROR_SCOPE_SET, set).await.unwrap_err();
    assert_eq!(err.data.as_ref().and_then(|d| d.field.as_deref()), Some("checks"));
    assert_error(err, ErrorCode::Invalid, Some("no_project"));
    assert_eq!(f.scope_checks().await, granted);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn simultaneous_starts_stay_within_the_concurrency_and_the_daily_budget() {
    let mut f = Fx::new().await;
    f.allow_slow().await;
    let base = f.base.clone();
    let mut second = f.td.mirror_connection("b");
    // 先是同时几条的上限，再是每日次数（已经用掉一次，还剩一次）
    for (first_n, changes, reason, remaining) in
        [(1, json!({}), "no_capacity", 19), (3, json!({"max_checks":4,"daily_checks":2}), "budget", 0)]
    {
        f.grant(changes).await;
        let (a, b) = (f.params(first_n, &base), f.params(first_n + 1, &base));
        let (one, two) = tokio::join!(
            f.b.call::<Value>(&f.td, MIRROR_CHECK_START, a),
            second.call::<Value>(&f.td, MIRROR_CHECK_START, b)
        );
        let (accepted, error) = match (one, two) {
            (Ok(_), Err(error)) => (first_n, error),
            (Err(error), Ok(_)) => (first_n + 1, error),
            other => panic!("expected exactly one of them to be accepted: {other:?}"),
        };
        assert_error(error, ErrorCode::Busy, Some(reason));
        assert_eq!(f.remaining().await, remaining);
        f.cancel(accepted).await;
        assert_eq!(f.finished(accepted).await["status"], "cancelled");
    }
}

#[tokio::test]
async fn temporary_directories_never_touch_what_a_check_did_not_create() {
    let mut f = Fx::new().await;
    f.allow("exit 0").await;
    let base = f.base.clone();
    // 分支 `fix/remote-deadbeef` 的会话 worktree：目录名和 `check_id` 的前 8 位撞上
    let session = f.repo.join(".anycon").join("worktrees").join("remote-deadbeef");
    f.td.git(&f.repo, &["worktree", "add", "-q", "-b", "fix/remote-deadbeef", session.to_str().unwrap()]);
    std::fs::write(session.join("uncommitted.txt"), "work in progress").unwrap();
    let p = f.params(0xdead_beef, &base);
    f.start(p).await;
    assert_eq!(f.done(0xdead_beef).await["result"], "pass");
    assert_eq!(std::fs::read_to_string(session.join("uncommitted.txt")).unwrap(), "work in progress");
    assert!(f.td.git(&f.repo, &["worktree", "list", "--porcelain"]).contains("remote-deadbeef"));

    // 这次要用的路径上已经有东西：失败，不动它
    let taken = checks_dir(&f.repo).join(check_id(2));
    std::fs::create_dir_all(&taken).unwrap();
    std::fs::write(taken.join("keep"), "keep").unwrap();
    let p = f.params(2, &base);
    f.start(p).await;
    let done = f.done(2).await;
    assert_eq!((done["status"].as_str(), done["error"]["code"].as_str()), (Some("failed"), Some("git")));
    assert!(taken.join("keep").exists());
}

/// `.anycon` 是链接：建不了临时目录，也不能顺着链接删东西。
#[cfg(unix)]
#[tokio::test]
async fn a_linked_anycon_directory_is_never_written_or_deleted_through() {
    let mut f = Fx::new().await;
    f.allow("exit 0").await;
    let outside = f.td.dir.path().join("outside");
    let keep = outside.join("remote-checks").join(check_id(1)).join("keep");
    std::fs::create_dir_all(keep.parent().unwrap()).unwrap();
    std::fs::write(&keep, "keep").unwrap();
    std::os::unix::fs::symlink(&outside, f.repo.join(".anycon")).unwrap();
    let base = f.base.clone();
    let p = f.params(1, &base);
    f.start(p).await;
    let done = f.done(1).await;
    assert_eq!((done["status"].as_str(), done["error"]["code"].as_str()), (Some("failed"), Some("git")));
    assert!(keep.exists());
    // 启动时的清理也不顺着链接删
    f.td.restart().await;
    assert!(keep.exists());
}

#[tokio::test]
async fn renaming_or_trashing_the_project_stops_its_checks_and_cleans_up_first() {
    for trash in [false, true] {
        let mut f = Fx::new().await;
        let pid = f.allow_slow().await;
        let base = f.base.clone();
        let p = f.params(1, &base);
        f.start(p).await;
        let running = running_pid(&pid).await;
        let moved = if trash {
            let entry = f.local(WORKSPACE_TRASH, json!({"name":"proj"})).await;
            f.td.workspace.join(".trash").join(entry["id"].as_str().unwrap())
        } else {
            f.local(WORKSPACE_RENAME, json!({"from":"proj","to":"renamed"})).await;
            f.td.workspace.join("renamed")
        };
        // 返回时已经停下、清理完
        assert_eq!(f.get(1).await, json!({"check_id":check_id(1),"status":"cancelled"}));
        assert_killed(&running).await;
        f.assert_clean_at(&moved);
    }
}

#[tokio::test]
async fn a_failed_move_puts_the_scope_entry_back() {
    let mut f = Fx::new().await;
    f.allow("exit 0").await;
    let granted = f.scope_checks().await;
    // 回收站的位置被一个文件占着
    let bin = f.td.workspace.join(".trash");
    std::fs::remove_dir(&bin).unwrap();
    std::fs::write(&bin, "").unwrap();
    f.human.call::<Value>(&f.td, WORKSPACE_TRASH, json!({"name":"proj"})).await.unwrap_err();
    assert_eq!(f.scope_checks().await, granted);

    // 根目录不可写，改名失败
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = |mode| std::fs::set_permissions(&f.td.workspace, std::fs::Permissions::from_mode(mode)).unwrap();
        mode(0o555);
        let renamed = f.human.call::<Value>(&f.td, WORKSPACE_RENAME, json!({"from":"proj","to":"renamed"})).await;
        mode(0o755);
        renamed.unwrap_err();
        assert_eq!(f.scope_checks().await, granted);
    }
}

#[tokio::test]
async fn a_paused_device_cannot_start_checks_and_running_ones_go_on() {
    let mut f = Fx::new().await;
    let pid = f.allow_slow().await;
    std::fs::create_dir(f.td.workspace.join("plain")).unwrap();
    f.grant(json!({"checks":[{"project":"proj","names":["test"]},{"project":"plain","names":["test"]}]})).await;
    let base = f.base.clone();
    let p = f.params(1, &base);
    f.start(p).await;
    running_pid(&pid).await;
    f.grant(json!({"paused":true})).await;
    assert_eq!(f.get(1).await["status"], "running");
    let p = f.params(2, &base);
    assert_error(f.err(MIRROR_CHECK_START, p.clone()).await, ErrorCode::Busy, Some("paused"));
    // 范围在前、项目在后
    let mut other = p.clone();
    other["name"] = json!("other");
    assert_error(f.err(MIRROR_CHECK_START, other).await, ErrorCode::Forbidden, Some("out_of_scope"));
    let mut plain = p;
    plain["project"] = json!("plain");
    assert_error(f.err(MIRROR_CHECK_START, plain).await, ErrorCode::Busy, Some("paused"));
    let status = f.ok(MIRROR_STATUS, json!({})).await;
    assert_eq!(status["paused"], true);
    assert_eq!(status["checks"]["remaining"], 19);
    f.cancel(1).await;
    f.done(1).await;
}

#[tokio::test]
async fn a_start_clears_refs_and_directories_without_a_running_record() {
    let mut f = Fx::new().await;
    f.allow("exit 0").await;
    let base = f.base.clone();
    let p = f.params(1, &base);
    f.start(p).await;
    f.done(1).await;
    let refname = format!("refs/anycon/remote/b/{}", check_id(2));
    f.td.git(&f.repo, &["update-ref", &refname, &base]);
    let left = checks_dir(&f.repo).join(check_id(2));
    f.td.git(&f.repo, &["worktree", "add", "-q", "--detach", left.to_str().unwrap(), &base]);
    // 不是按 `check_id` 起名的不动
    let notes = checks_dir(&f.repo).join("notes");
    std::fs::create_dir(&notes).unwrap();
    f.td.restart().await;
    assert_eq!(f.td.git(&f.repo, &["for-each-ref", "refs/anycon"]), "");
    assert!(!left.exists());
    assert!(!f.td.git(&f.repo, &["worktree", "list", "--porcelain"]).contains("remote-checks"));
    assert!(notes.exists());
}
