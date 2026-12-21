//! worktree 相关集成测试共用的夹具：带 git 配置的 daemon、一个有提交的仓库项目、常用调用。

#![allow(dead_code)]

use std::path::PathBuf;
use std::time::{Duration, Instant};

use anycon_daemon::testutil::{eventually, TestClient, TestDaemon};
use anycon_protocol::*;
use serde_json::{json, Value};

/// git 比纯内存操作慢：等待上限放宽。
pub const T: Duration = Duration::from_secs(30);

pub struct Fx {
    pub td: TestDaemon,
    pub c: TestClient,
    pub repo: PathBuf,
}

pub fn code(e: &RpcError) -> ErrorCode {
    e.stable_code().expect("stable code")
}

pub fn reason(e: &RpcError) -> Option<&str> {
    e.data.as_ref().and_then(|d| d.reason.as_deref())
}

pub fn uuid() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static N: AtomicU64 = AtomicU64::new(0);
    format!("wt-msg-{}", N.fetch_add(1, Ordering::SeqCst))
}

impl Fx {
    /// 带 git 夹具的 daemon + 项目 `proj`（`main` 分支上有一个提交）。
    pub async fn new() -> Fx {
        Self::with(&[]).await
    }

    pub async fn with(overrides: &[(&str, &str)]) -> Fx {
        let td = TestDaemon::start_git(overrides).await;
        let repo = td.new_repo("proj");
        let c = td.client("a");
        Fx { td, c, repo }
    }

    /// 同 [`Fx::new`]，调度器不起 pass：测试自己搭会话和执行记录，不要和真的调度撞车。
    pub async fn quiet() -> Fx {
        Self::quiet_with(&[]).await
    }

    /// 同 [`Fx::with`]，调度器不起 pass（见 [`Fx::quiet`]）。
    pub async fn quiet_with(overrides: &[(&str, &str)]) -> Fx {
        let mut f = Self::with(overrides).await;
        f.td.set_flow_boot(anycon_daemon::flows::sched::FlowBoot { no_passes: true, pass: None });
        f
    }

    /// 已经启动好的 daemon（比如 `TestDaemon::start_mock_git`）和它的仓库项目。
    pub fn from_daemon(td: TestDaemon, repo: PathBuf) -> Fx {
        let c = td.client("a");
        Fx { td, c, repo }
    }

    pub async fn call<T: serde::de::DeserializeOwned>(&mut self, method: &str, params: Value) -> Result<T, RpcError> {
        self.c.call(&self.td, method, params).await
    }

    /// `session.create`（agent = fake）。`workspace` 为 `None` 就不带这个字段（等于 local）。
    pub async fn create(
        &mut self,
        project: Option<&str>,
        prompt: Option<&str>,
        workspace: Option<Value>,
    ) -> Result<SessionSummary, RpcError> {
        let mut p = json!({ "agent": "fake" });
        if let Some(project) = project {
            p["project"] = json!(project);
        }
        if let Some(pr) = prompt {
            p["prompt"] = json!(pr);
            p["message_id"] = json!(uuid());
        }
        if let Some(w) = workspace {
            p["workspace"] = w;
        }
        self.call(methods::SESSION_CREATE, p).await
    }

    /// `proj` 里新 worktree 会话（缺省 base / 分支）。
    pub async fn create_wt(&mut self, prompt: &str) -> SessionSummary {
        self.create(Some("proj"), Some(prompt), Some(json!({ "mode": "worktree" }))).await.unwrap()
    }

    pub async fn get(&mut self, sid: &str) -> SessionSummary {
        self.call(methods::SESSION_GET, json!({ "session_id": sid })).await.unwrap()
    }

    pub async fn wait<F: Fn(&SessionSummary) -> bool>(&mut self, sid: &str, what: &str, f: F) -> SessionSummary {
        let t = Instant::now();
        loop {
            let s = self.get(sid).await;
            if f(&s) {
                return s;
            }
            assert!(
                t.elapsed() < T,
                "timed out waiting for {what}; last: status {:?}, worktree {:?}",
                s.status,
                s.worktree
            );
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }

    pub async fn wait_status(&mut self, sid: &str, want: SessionStatus) -> SessionSummary {
        self.wait(sid, &format!("status {want:?}"), |s| s.status == want).await
    }

    /// 等到会话有一轮开着、并且假 agent 已经收到消息。turn 行在进程拉起、消息派发之前就落库，只看它不够：这时取消，
    /// 消息就没有送到；注入的结束事件会被丢掉；人发的消息会并进这一轮。延迟的假回复不发事件，会话状态不会变成 `running`，所以不看状态。
    pub async fn wait_turn_delivered(&self, sid: &str) {
        let ok = eventually(T, || async {
            let turns = self.td.ctx.store.session_turns_desc(sid, 1).await.unwrap();
            let spawn = self.td.fake.spawns.lock().unwrap().iter().rposition(|s| s.session_id == sid);
            turns.first().is_some_and(|t| t.ended_ms.is_none())
                && spawn.is_some_and(|i| !self.td.fake.handle(i).inputs.lock().unwrap().is_empty())
        })
        .await;
        assert!(ok, "no open turn whose message reached the agent in {sid}");
    }

    pub async fn wait_wt_state(&mut self, sid: &str, want: WorktreeState) -> SessionSummary {
        self.wait(sid, &format!("worktree state {want:?}"), |s| s.worktree.as_ref().is_some_and(|w| w.state == want))
            .await
    }

    pub async fn send(&mut self, sid: &str, text: &str) -> Result<SessionSendResult, RpcError> {
        self.call(methods::SESSION_SEND, json!({ "session_id": sid, "message_id": uuid(), "content": text })).await
    }

    pub async fn events(&mut self, sid: &str) -> Vec<SessionEvent> {
        let r: SessionHistoryResult =
            self.call(methods::SESSION_HISTORY, json!({ "session_id": sid, "limit": 1000 })).await.unwrap();
        r.events
    }

    /// 历史里的 `git` 事件：(动作, 事件本身)。
    pub async fn git_events(&mut self, sid: &str) -> Vec<Event> {
        self.events(sid).await.into_iter().map(|e| e.event).filter(|e| matches!(e, Event::Git { .. })).collect()
    }

    pub async fn git_actions(&mut self, sid: &str) -> Vec<GitAction> {
        self.git_events(sid)
            .await
            .into_iter()
            .filter_map(|e| match e {
                Event::Git { action, .. } => Some(action),
                _ => None,
            })
            .collect()
    }

    /// worktree 目录（绝对路径）。
    pub fn dir_of(&self, s: &SessionSummary) -> PathBuf {
        self.repo.join(&s.worktree.as_ref().expect("a worktree session").path)
    }

    pub fn branches(&self) -> Vec<String> {
        self.td
            .git(&self.repo, &["for-each-ref", "--format=%(refname:short)", "refs/heads"])
            .lines()
            .map(String::from)
            .collect()
    }

    pub fn registered_worktrees(&self) -> Vec<String> {
        self.td
            .git(&self.repo, &["worktree", "list", "--porcelain"])
            .lines()
            .filter_map(|l| l.strip_prefix("worktree "))
            .map(String::from)
            .collect()
    }

    /// 建一个 worktree 会话并等它跑完第一个 turn（idle，worktree active）。
    pub async fn ready(&mut self, prompt: &str) -> SessionSummary {
        let s = self.create_wt(prompt).await;
        self.wait_wt_state(&s.id, WorktreeState::Active).await;
        self.wait_status(&s.id, SessionStatus::Idle).await
    }
}

/// 没有调度器的运行里，会话没有「当前执行」，人发的消息会被运行的护栏拦下：像调度器那样以会话所属的运行的身份发
/// （`Caller::flow(<运行 id>)`，docs/spec/daemon.md § 30.11）。
pub trait FlowSend {
    async fn fsend(&mut self, sid: &str, text: &str) -> Result<SessionSendResult, RpcError>;
}

impl FlowSend for Fx {
    async fn fsend(&mut self, sid: &str, text: &str) -> Result<SessionSendResult, RpcError> {
        let run = self.td.ctx.sessions.get_summary(sid).await?.flow_run.map(|f| f.run_id).unwrap_or_default();
        let p =
            SessionSendParams { session_id: sid.into(), message_id: uuid(), content: text.into(), attachments: vec![] };
        self.td.ctx.sessions.send(&anycon_daemon::clients::Caller::flow(&run), p).await
    }
}
