//! hub 进程里的计数器和依赖状态（ADR-68 第 5 条，docs/spec/hub.md § 11）。
//!
//! - [`Counter`]：一组原子计数器，从启动算起，重启清零。**只有数量**：没有账号、设备、IP 的维度，也没有任何内容。
//!   转发路径上的两个（`envelopes_forwarded` / `envelopes_undelivered`）每封信封只是一次 `Relaxed` 的原子加。
//! - [`Dependency`]：SMTP、推送服务、GitHub、Google 各记最近一次成功和最近一次失败的时间。在 hub 真的调用它们的地方被动记录，
//!   不主动探测；推送订阅已失效（`404` / `410`）是推送服务正常的回答，不算失败。
//!
//! 管理页（`/api/admin/status`、采样表 [`samples`]）和 `/metrics`（[`prometheus`]）读的是同一组计数器。

pub mod prometheus;
pub mod samples;

use std::sync::atomic::{AtomicU64, Ordering};

use serde::Serialize;

/// 计数器。顺序就是 `/api/admin/status.counters`、`hub_samples` 的列和 `/metrics` 里的顺序。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Counter {
    /// 登录成功（任何方式，和审计 `login_ok` 一一对应）。
    LoginOk,
    /// 登录失败（审计 `login_fail`）。
    LoginFail,
    /// 新建账号（审计 `account_created`）。
    AccountsCreated,
    /// 设备认证失败：hub 回了 `auth_fail`（不认识的 token、已吊销、被停用、超出连接配额、协议版本不对、第一帧不对）。
    WsAuthFail,
    /// 任何一处限速触发（HTTP 的 `429`、WebSocket 升级、`pair_join`、`enroll_begin` 等，docs/spec/hub.md § 7.2）。
    RateLimited,
    /// 任何一项配额拒绝（设备数、daemon 数、在线连接、每日配对、预览连接数）。
    QuotaRejected,
    /// 转发给对端的信封（`handshake` / `data` / `notify`）。
    EnvelopesForwarded,
    /// 没转发出去的信封：对端不在线、对端连接正在关闭，或者被背压退回给发送方。没配对的不算（那是非法的信封）。
    EnvelopesUndelivered,
    /// 发出的邮件（验证码、通知）。
    EmailsSent,
    /// 发送失败的邮件。
    EmailsFailed,
    /// 推送服务接受了的 Web Push。
    PushesSent,
    /// 没发出去的 Web Push（订阅已失效的不算）。
    PushesFailed,
}

impl Counter {
    pub const ALL: [Counter; 12] = [
        Counter::LoginOk,
        Counter::LoginFail,
        Counter::AccountsCreated,
        Counter::WsAuthFail,
        Counter::RateLimited,
        Counter::QuotaRejected,
        Counter::EnvelopesForwarded,
        Counter::EnvelopesUndelivered,
        Counter::EmailsSent,
        Counter::EmailsFailed,
        Counter::PushesSent,
        Counter::PushesFailed,
    ];

    /// 对外的名字（JSON 键、`hub_samples` 的列名、`/metrics` 指标名的主体）。
    pub fn name(self) -> &'static str {
        match self {
            Counter::LoginOk => "login_ok",
            Counter::LoginFail => "login_fail",
            Counter::AccountsCreated => "accounts_created",
            Counter::WsAuthFail => "ws_auth_fail",
            Counter::RateLimited => "rate_limited",
            Counter::QuotaRejected => "quota_rejected",
            Counter::EnvelopesForwarded => "envelopes_forwarded",
            Counter::EnvelopesUndelivered => "envelopes_undelivered",
            Counter::EmailsSent => "emails_sent",
            Counter::EmailsFailed => "emails_failed",
            Counter::PushesSent => "pushes_sent",
            Counter::PushesFailed => "pushes_failed",
        }
    }

    /// `/metrics` 的说明文字。
    pub fn help(self) -> &'static str {
        match self {
            Counter::LoginOk => "Successful sign-ins",
            Counter::LoginFail => "Failed sign-ins",
            Counter::AccountsCreated => "Accounts created",
            Counter::WsAuthFail => "Device authentications answered with auth_fail",
            Counter::RateLimited => "Requests and messages refused by a rate limit",
            Counter::QuotaRejected => "Requests refused by a per-account quota",
            Counter::EnvelopesForwarded => "Envelopes forwarded to the target device",
            Counter::EnvelopesUndelivered => "Envelopes not delivered (target offline or backpressure)",
            Counter::EmailsSent => "Emails sent",
            Counter::EmailsFailed => "Emails that could not be sent",
            Counter::PushesSent => "Web Push messages accepted by the push service",
            Counter::PushesFailed => "Web Push messages that could not be sent",
        }
    }

    /// 审计事件对应的计数器：`login_ok` / `login_fail` / `account_created` 都只在写审计的地方发生，计数跟着审计走
    /// （[`crate::app::AppState::audit`]），不会漏、不会重复。
    pub fn for_audit_event(event: &str) -> Option<Counter> {
        match event {
            "login_ok" => Some(Counter::LoginOk),
            "login_fail" => Some(Counter::LoginFail),
            "account_created" => Some(Counter::AccountsCreated),
            _ => None,
        }
    }
}

/// 计数器的一份快照（或两份快照之差），按名字展开成 JSON 对象。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct CounterValues {
    pub login_ok: u64,
    pub login_fail: u64,
    pub accounts_created: u64,
    pub ws_auth_fail: u64,
    pub rate_limited: u64,
    pub quota_rejected: u64,
    pub envelopes_forwarded: u64,
    pub envelopes_undelivered: u64,
    pub emails_sent: u64,
    pub emails_failed: u64,
    pub pushes_sent: u64,
    pub pushes_failed: u64,
}

impl CounterValues {
    pub fn get(&self, c: Counter) -> u64 {
        match c {
            Counter::LoginOk => self.login_ok,
            Counter::LoginFail => self.login_fail,
            Counter::AccountsCreated => self.accounts_created,
            Counter::WsAuthFail => self.ws_auth_fail,
            Counter::RateLimited => self.rate_limited,
            Counter::QuotaRejected => self.quota_rejected,
            Counter::EnvelopesForwarded => self.envelopes_forwarded,
            Counter::EnvelopesUndelivered => self.envelopes_undelivered,
            Counter::EmailsSent => self.emails_sent,
            Counter::EmailsFailed => self.emails_failed,
            Counter::PushesSent => self.pushes_sent,
            Counter::PushesFailed => self.pushes_failed,
        }
    }

    pub fn set(&mut self, c: Counter, v: u64) {
        let slot = match c {
            Counter::LoginOk => &mut self.login_ok,
            Counter::LoginFail => &mut self.login_fail,
            Counter::AccountsCreated => &mut self.accounts_created,
            Counter::WsAuthFail => &mut self.ws_auth_fail,
            Counter::RateLimited => &mut self.rate_limited,
            Counter::QuotaRejected => &mut self.quota_rejected,
            Counter::EnvelopesForwarded => &mut self.envelopes_forwarded,
            Counter::EnvelopesUndelivered => &mut self.envelopes_undelivered,
            Counter::EmailsSent => &mut self.emails_sent,
            Counter::EmailsFailed => &mut self.emails_failed,
            Counter::PushesSent => &mut self.pushes_sent,
            Counter::PushesFailed => &mut self.pushes_failed,
        };
        *slot = v;
    }

    /// `self - earlier`，逐项（计数器只增，不会是负的；万一是，按 0）。
    pub fn since(&self, earlier: &CounterValues) -> CounterValues {
        let mut out = CounterValues::default();
        for c in Counter::ALL {
            out.set(c, self.get(c).saturating_sub(earlier.get(c)));
        }
        out
    }

    /// 逐项相加（采样合并成大桶时用）。
    pub fn add(&mut self, other: &CounterValues) {
        for c in Counter::ALL {
            self.set(c, self.get(c).saturating_add(other.get(c)));
        }
    }
}

/// hub 真的会去调用的外部依赖（数据库另算：管理页每次现查，见 `/api/admin/status`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dependency {
    Smtp,
    Push,
    Github,
    Google,
}

impl Dependency {
    pub const ALL: [Dependency; 4] = [Dependency::Smtp, Dependency::Push, Dependency::Github, Dependency::Google];

    pub fn name(self) -> &'static str {
        match self {
            Dependency::Smtp => "smtp",
            Dependency::Push => "push",
            Dependency::Github => "github",
            Dependency::Google => "google",
        }
    }

    fn index(self) -> usize {
        match self {
            Dependency::Smtp => 0,
            Dependency::Push => 1,
            Dependency::Github => 2,
            Dependency::Google => 3,
        }
    }
}

/// 一个依赖最近一次成功 / 失败的时间（Unix 毫秒；0 = 还没有过）。
#[derive(Default)]
struct DependencyState {
    last_ok_ms: AtomicU64,
    last_error_ms: AtomicU64,
}

/// [`Metrics::dependency`] 的结果。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DependencyTimes {
    pub last_ok_ms: Option<u64>,
    pub last_error_ms: Option<u64>,
}

/// 计数器和依赖状态，挂在 [`crate::app::AppState::metrics`] 上（每个 hub 实例一份：测试在一个进程里起好几个 hub）。
#[derive(Default)]
pub struct Metrics {
    counters: [AtomicU64; 12],
    dependencies: [DependencyState; 4],
}

impl Metrics {
    /// 计一次。只是一次 `Relaxed` 的原子加：转发路径上也这么调。
    #[inline]
    pub fn inc(&self, c: Counter) {
        self.counters[c as usize].fetch_add(1, Ordering::Relaxed);
    }

    /// 此刻各计数器的值（从启动算起）。
    pub fn snapshot(&self) -> CounterValues {
        let mut out = CounterValues::default();
        for c in Counter::ALL {
            out.set(c, self.counters[c as usize].load(Ordering::Relaxed));
        }
        out
    }

    /// 这次调用依赖成功了。
    pub fn dependency_ok(&self, d: Dependency, now_ms: u64) {
        self.dependencies[d.index()].last_ok_ms.fetch_max(now_ms, Ordering::Relaxed);
    }

    /// 这次调用依赖失败了。
    pub fn dependency_error(&self, d: Dependency, now_ms: u64) {
        self.dependencies[d.index()].last_error_ms.fetch_max(now_ms, Ordering::Relaxed);
    }

    /// 一封邮件的结果：计数，加上 SMTP 的状态。
    pub fn email_result(&self, ok: bool, now_ms: u64) {
        if ok {
            self.inc(Counter::EmailsSent);
            self.dependency_ok(Dependency::Smtp, now_ms);
        } else {
            self.inc(Counter::EmailsFailed);
            self.dependency_error(Dependency::Smtp, now_ms);
        }
    }

    /// 一次 Web Push 的结果：计数，加上推送服务的状态。订阅已失效（`404` / `410`）是推送服务正常的回答：
    /// 推送服务算成功，两个计数都不加。
    pub fn push_result(&self, outcome: &crate::push::PushOutcome, now_ms: u64) {
        match outcome {
            crate::push::PushOutcome::Delivered => {
                self.inc(Counter::PushesSent);
                self.dependency_ok(Dependency::Push, now_ms);
            }
            crate::push::PushOutcome::Gone => self.dependency_ok(Dependency::Push, now_ms),
            crate::push::PushOutcome::Failed { .. } => {
                self.inc(Counter::PushesFailed);
                self.dependency_error(Dependency::Push, now_ms);
            }
        }
    }

    pub fn dependency(&self, d: Dependency) -> DependencyTimes {
        let s = &self.dependencies[d.index()];
        let nonzero = |v: u64| (v != 0).then_some(v);
        DependencyTimes {
            last_ok_ms: nonzero(s.last_ok_ms.load(Ordering::Relaxed)),
            last_error_ms: nonzero(s.last_error_ms.load(Ordering::Relaxed)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counters_are_indexed_in_declaration_order() {
        for (i, c) in Counter::ALL.iter().enumerate() {
            assert_eq!(*c as usize, i, "{}", c.name());
        }
        let names: Vec<&str> = Counter::ALL.iter().map(|c| c.name()).collect();
        let json = serde_json::to_value(CounterValues::default()).unwrap();
        let keys: Vec<&str> = json.as_object().unwrap().keys().map(String::as_str).collect();
        let mut sorted_names = names.clone();
        sorted_names.sort_unstable();
        assert_eq!(keys, sorted_names, "every counter has a JSON field with the same name");
    }

    #[test]
    fn snapshots_and_deltas() {
        let m = Metrics::default();
        m.inc(Counter::LoginOk);
        m.inc(Counter::LoginOk);
        m.inc(Counter::PushesFailed);
        let a = m.snapshot();
        assert_eq!((a.login_ok, a.pushes_failed, a.login_fail), (2, 1, 0));
        m.inc(Counter::LoginOk);
        let b = m.snapshot();
        let d = b.since(&a);
        assert_eq!((d.login_ok, d.pushes_failed), (1, 0));
        let mut sum = d;
        sum.add(&a);
        assert_eq!(sum, b);
        assert_eq!(Counter::for_audit_event("login_fail"), Some(Counter::LoginFail));
        assert_eq!(Counter::for_audit_event("device_paired"), None);
    }

    #[test]
    fn dependency_times_only_move_forward() {
        let m = Metrics::default();
        assert_eq!(m.dependency(Dependency::Smtp), DependencyTimes::default());
        m.dependency_ok(Dependency::Smtp, 20);
        m.dependency_ok(Dependency::Smtp, 10);
        m.dependency_error(Dependency::Smtp, 15);
        assert_eq!(m.dependency(Dependency::Smtp), DependencyTimes { last_ok_ms: Some(20), last_error_ms: Some(15) });
        assert_eq!(m.dependency(Dependency::Google), DependencyTimes::default());
    }
}
