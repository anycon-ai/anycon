//! 通知触发（docs/spec/daemon.md § 14）。
//!
//! daemon 发 `kind = notify` 的信封，外层只带类别枚举 + 会话 id。同一会话同一类别 60 秒内只发一次；`enroll_requested` 和 `flow_waiting` 不受这条限制。
//! 真正的发送（给所有已配对设备）由 [`NotifyOut`] 的实现完成（hub 连接侧）；这里只管「该不该发」。
//!
//! v0.1 不带密文详情（`detail = None`）：`Transport` 是有状态的计数器加密，带外的 notify 信封解密会打乱数据流的计数，
//! 而离线客户端本来就没有可解密的会话。详情留给后续版本（单独的封装密钥）。

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anycon_protocol::{NotifyBody, NotifyCategory};

use crate::clients::Clients;
use crate::config::ConfigStore;

pub trait NotifyOut: Send + Sync {
    fn send(&self, body: NotifyBody);
}

const DEDUPE_WINDOW: Duration = Duration::from_secs(60);

pub struct Notifier {
    out: Mutex<Option<Arc<dyn NotifyOut>>>,
    integration: Mutex<Option<std::sync::Weak<crate::integrations::Integrations>>>,
    config: Arc<ConfigStore>,
    clients: Arc<Clients>,
    last: Mutex<HashMap<(String, NotifyCategory), Instant>>,
}

impl Notifier {
    pub fn new(config: Arc<ConfigStore>, clients: Arc<Clients>) -> Arc<Self> {
        Arc::new(Notifier {
            out: Mutex::new(None),
            integration: Mutex::new(None),
            config,
            clients,
            last: Mutex::new(HashMap::new()),
        })
    }

    /// 后绑定发送出口（hub 连接建好之后）。
    pub fn set_out(&self, out: Arc<dyn NotifyOut>) {
        *self.out.lock().unwrap() = Some(out);
    }

    pub(crate) fn set_integration(&self, i: &Arc<crate::integrations::Integrations>) {
        *self.integration.lock().unwrap() = Some(Arc::downgrade(i));
    }

    fn fire(&self, category: NotifyCategory, session_id: &str) {
        if !self.admit(session_id, category) {
            return;
        }
        self.emit(category, Some(session_id.to_string()));
    }

    /// 同一（会话，类别）60 秒内只放行一次。
    fn admit(&self, key: &str, category: NotifyCategory) -> bool {
        let mut last = self.last.lock().unwrap();
        let key = (key.to_string(), category);
        if last.get(&key).is_some_and(|t| t.elapsed() < DEDUPE_WINDOW) {
            return false;
        }
        last.insert(key, Instant::now());
        // 顺手清理过期项，防止无限增长
        if last.len() > 1024 {
            last.retain(|_, t| t.elapsed() < DEDUPE_WINDOW);
        }
        true
    }

    fn emit(&self, category: NotifyCategory, session_id: Option<String>) {
        self.emit_checked(category, session_id, None);
    }

    fn emit_checked(&self, category: NotifyCategory, session_id: Option<String>, permission_id: Option<String>) {
        let body = NotifyBody { category, session_id, detail: None };
        if let Some(i) = self.integration.lock().unwrap().as_ref().and_then(std::sync::Weak::upgrade) {
            i.notice(crate::integrations::Notice { body: body.clone(), permission_id });
        }
        if let Some(out) = self.out.lock().unwrap().clone() {
            out.send(body);
        }
    }

    /// 每次 `permission` 事件，立即。
    pub fn permission_requested(&self, session_id: &str) {
        self.fire(NotifyCategory::PermissionRequested, session_id);
    }

    pub(crate) fn permission_requested_for(&self, session_id: &str, request_id: &str) {
        let category = NotifyCategory::PermissionRequested;
        if self.admit(session_id, category) {
            self.emit_checked(category, Some(session_id.to_owned()), Some(request_id.to_owned()));
        }
    }

    /// 会话完成：`turn_done`，按 `notify.turn_finished`。标了「完成后提醒」（`follow_up`）的会话只发 `follow_up`：
    /// 标记是用户的明确要求，不受 `notify.turn_finished` 和有没有人在看的限制，也不再另发 `turn_finished`。
    /// 标记只提醒一次，由调用方在这之后清掉；通知被 60 秒去重挡掉时标记也照样清。
    pub fn turn_finished(&self, session_id: &str, follow_up: bool) {
        if follow_up {
            self.fire(NotifyCategory::FollowUp, session_id);
            return;
        }
        match self.config.get().notify.turn_finished.as_str() {
            "never" => {}
            "always" => self.fire(NotifyCategory::TurnFinished, session_id),
            _ => {
                if !self.clients.has_watchers(session_id) {
                    self.fire(NotifyCategory::TurnFinished, session_id);
                }
            }
        }
    }

    /// 不可恢复的 error 事件，或会话进入 error。
    pub fn error(&self, session_id: &str) {
        self.fire(NotifyCategory::Error, session_id);
    }

    /// 会话 idle 超过 `session_idle_after` 且期间没人看过。
    pub fn session_idle(&self, session_id: &str) {
        self.fire(NotifyCategory::SessionIdle, session_id);
    }

    /// 有设备请求批准接入（ADR-36，`code` 且 `approval = true`）：每个请求一次，立即，不合并。没有 `session_id`，不带任何细节。
    pub fn enroll_requested(&self) {
        self.emit(NotifyCategory::EnrollRequested, None);
    }

    /// 接入相关的安全事件（新设备经接入加入、口令连续失败 / 锁定、口令或 `[enroll]` 被改）：没有会话，按节点算，
    /// 60 秒内的多条合并成一次（详情经 `node.security_event` 逐条发给在线客户端）。
    pub fn security(&self) {
        if self.admit("", NotifyCategory::Security) {
            self.emit(NotifyCategory::Security, None);
        }
    }

    /// 清单通知用带前缀的不透明 id 作落点；详情仍不进入明文信封。
    pub fn todo(&self, category: NotifyCategory, todo_id: &str) {
        self.fire(category, &format!("todo_{todo_id}"));
    }

    /// 流程运行在等人处理：落点同 `twin_question`（`todo_<todo_id>`），`detail` 为空，流程名、步骤和原因不进明文信封。
    /// 不做 60 秒去重：每次进入等人的状态各推一次。「每次进入只一次」由调度器保证（状态写是有条件的，只有写成功的一方宣布），
    /// 而每次新的等待都跟在人的动作之后（答复 gate、恢复），60 秒内吞掉第二次会让人以为运行没有再停下来。
    /// 设备上同一项的通知由 Web 按 `todo:<node>:<todo>` 的 tag 合并。
    pub fn flow_waiting(&self, todo_id: &str) {
        self.emit(NotifyCategory::FlowWaiting, Some(format!("todo_{todo_id}")));
    }

    pub fn forget(&self, session_id: &str) {
        self.last.lock().unwrap().retain(|(sid, _), _| sid != session_id);
    }
}

#[cfg(any(test, feature = "testing"))]
pub mod testing {
    use super::*;

    /// 测试用：记录发出的通知。
    #[derive(Default)]
    pub struct Recorder(pub Mutex<Vec<NotifyBody>>);

    impl NotifyOut for Recorder {
        fn send(&self, body: NotifyBody) {
            self.0.lock().unwrap().push(body);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::testing::Recorder;
    use super::*;
    use crate::clients::testing::ChanSink;
    use crate::clients::Caller;
    use crate::config::{Config, Paths};

    #[test]
    fn enroll_requests_are_never_merged_and_security_pushes_merge_per_node() {
        let d = tempfile::tempdir().unwrap();
        let config = ConfigStore::with_config(Paths::new(d.path()), Config::default());
        let n = Notifier::new(config, Clients::new());
        let rec = Arc::new(Recorder::default());
        n.set_out(rec.clone());
        // 每个请求批准的接入各推一次，不带会话 id 和任何细节
        n.enroll_requested();
        n.enroll_requested();
        // security 没有会话，按节点算：60 秒内的多条合并成一次
        n.security();
        n.security();
        n.security();
        // 和会话类别互不影响
        n.permission_requested("s1");
        let got = rec.0.lock().unwrap().clone();
        let cats: Vec<NotifyCategory> = got.iter().map(|b| b.category).collect();
        assert_eq!(
            cats,
            vec![
                NotifyCategory::EnrollRequested,
                NotifyCategory::EnrollRequested,
                NotifyCategory::Security,
                NotifyCategory::PermissionRequested
            ]
        );
        assert!(got[..3].iter().all(|b| b.session_id.is_none() && b.detail.is_none()));
    }

    #[test]
    fn flow_waiting_uses_the_todo_landing_without_detail_and_is_not_deduped() {
        let d = tempfile::tempdir().unwrap();
        let config = ConfigStore::with_config(Paths::new(d.path()), Config::default());
        let n = Notifier::new(config, Clients::new());
        let rec = Arc::new(Recorder::default());
        n.set_out(rec.clone());
        n.flow_waiting("t1");
        // 不去重：60 秒内再来一次照样发
        n.flow_waiting("t1");
        // 同一项的 twin_question 仍按 60 秒去重
        n.todo(NotifyCategory::TwinQuestion, "t1");
        n.todo(NotifyCategory::TwinQuestion, "t1");
        let got = rec.0.lock().unwrap().clone();
        let cats: Vec<NotifyCategory> = got.iter().map(|b| b.category).collect();
        assert_eq!(cats, vec![NotifyCategory::FlowWaiting, NotifyCategory::FlowWaiting, NotifyCategory::TwinQuestion]);
        assert!(got.iter().all(|b| b.session_id.as_deref() == Some("todo_t1") && b.detail.is_none()));
    }

    #[test]
    fn dedupe_and_turn_finished_rules() {
        let d = tempfile::tempdir().unwrap();
        let config = ConfigStore::with_config(Paths::new(d.path()), Config::default());
        let clients = Clients::new();
        let n = Notifier::new(config, clients.clone());
        let rec = Arc::new(Recorder::default());
        n.set_out(rec.clone());
        n.permission_requested("s1");
        n.permission_requested("s1"); // 60 秒内同类别去重
        n.permission_requested("s2");
        assert_eq!(rec.0.lock().unwrap().len(), 2);
        // when_unwatched：没人看才发
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let c = clients.register(Caller::local_cli(), Box::new(ChanSink(tx)));
        c.watch("s3", false).unwrap();
        n.turn_finished("s3", false);
        assert_eq!(rec.0.lock().unwrap().len(), 2);
        n.turn_finished("s4", false);
        let got = rec.0.lock().unwrap().clone();
        assert_eq!(got.len(), 3);
        assert_eq!(got[2].category, NotifyCategory::TurnFinished);
        assert_eq!(got[2].session_id.as_deref(), Some("s4"));
        assert!(got.iter().all(|b| b.detail.is_none()));
    }

    #[test]
    fn a_follow_up_session_notifies_follow_up_only_whatever_the_turn_finished_setting() {
        let d = tempfile::tempdir().unwrap();
        let mut cfg = Config::default();
        cfg.notify.turn_finished = "never".into();
        let config = ConfigStore::with_config(Paths::new(d.path()), cfg);
        let clients = Clients::new();
        let n = Notifier::new(config, clients.clone());
        let rec = Arc::new(Recorder::default());
        n.set_out(rec.clone());
        // 有人在看也照发；`never` 也拦不住；不再另发 turn_finished
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let c = clients.register(Caller::local_cli(), Box::new(ChanSink(tx)));
        c.watch("s1", false).unwrap();
        n.turn_finished("s1", true);
        n.turn_finished("s1", true); // 60 秒内同类别去重
        n.turn_finished("s2", false); // 没标的照旧：never 不发
        let got = rec.0.lock().unwrap().clone();
        assert_eq!(got.len(), 1);
        assert_eq!((got[0].category, got[0].session_id.as_deref()), (NotifyCategory::FollowUp, Some("s1")));
    }
}
