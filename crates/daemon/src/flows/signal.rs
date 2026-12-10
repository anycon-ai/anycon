//! 会话 → 流程调度器的信号（docs/spec/daemon.md § 28.8）：会话这一侧只往这里放「这次运行需要重新看一眼」和
//! 「有名额空出来了」，不等任何东西、不取别的锁；调度器收到之后自己从存下来的状态重新推出该做什么。
//!
//! 照 [`crate::todo_dispatch::TodoSignal`] 的做法：只在自己的叶子锁里改一个小集合，持有期间不取别的锁，不跨 `.await`。
//! 漏一次或多一次通知都不影响对错——调度器不信任信号里的内容，只把它当「该醒了」。

use std::collections::HashSet;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::Mutex;

use tokio::sync::Notify;

#[derive(Default)]
struct Inner {
    /// 要重新看一眼的运行。
    dirty: HashSet<String>,
    /// 有会话让出了并发名额，而且有运行在等名额。
    capacity: bool,
}

/// 会话发给流程调度器的信号。
#[derive(Default)]
pub struct FlowSignal {
    inner: Mutex<Inner>,
    /// 正在等并发名额的运行数；为 0 时 [`FlowSignal::capacity_changed`] 什么也不做，免得每个会话的每次状态变化都去唤醒调度器。
    held: AtomicUsize,
    /// 名额变化的次数（不管有没有运行在等）。只算会话状态变化（离开 queued / starting / running / waiting_permission）和别处显式
    /// 调用 [`FlowSignal::capacity_changed`] 的地方：名额不是被会话占着、而是被别的东西（比如运行状态变化）改变时，
    /// 要由那处自己调用。调度器在 pass 开始前读它，pass 返回「等名额」之后再读一次，
    /// 变过就说明名额是在 pass 看到「满」之后、`raise_held` 之前空出来的，那次 `capacity_changed` 看到 `held == 0` 什么也没做。
    capacity_epoch: AtomicU64,
    notify: Notify,
}

impl FlowSignal {
    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// 这次运行要重新看一眼（它的会话状态、后台任务、归档、删除有变化）。
    pub fn wake(&self, run_id: &str) {
        self.lock().dirty.insert(run_id.to_string());
        self.notify.notify_one();
    }

    /// 有会话离开了 queued / starting / running / waiting_permission，名额可能空出来了。没有运行在等名额时什么也不做。
    pub fn capacity_changed(&self) {
        // 先记次数再看 `held`：和 `raise_held` 之后读次数的一方总有一个看得到对方
        self.capacity_epoch.fetch_add(1, Ordering::SeqCst);
        if self.held.load(Ordering::SeqCst) == 0 {
            return;
        }
        self.lock().capacity = true;
        self.notify.notify_one();
    }

    /// 又有一个运行在等名额：之后的 [`FlowSignal::capacity_changed`] 才会唤醒调度器。
    pub fn raise_held(&self) {
        self.held.fetch_add(1, Ordering::SeqCst);
    }

    /// 一个等名额的运行不再等了（开始了、暂停了、结束了）。
    pub fn lower_held(&self) {
        let mut n = self.held.load(Ordering::SeqCst);
        while n > 0 {
            match self.held.compare_exchange(n, n - 1, Ordering::SeqCst, Ordering::SeqCst) {
                Ok(_) => break,
                Err(now) => n = now,
            }
        }
    }

    /// [`FlowSignal::capacity_changed`] 被调用的次数。
    pub fn capacity_epoch(&self) -> u64 {
        self.capacity_epoch.load(Ordering::SeqCst)
    }

    /// 正在等名额的运行数。
    pub fn held(&self) -> usize {
        self.held.load(Ordering::SeqCst)
    }

    /// 取走攒着的信号：要重新看的运行（按 id 排序），以及名额有没有变过。
    pub fn drain(&self) -> (Vec<String>, bool) {
        let mut g = self.lock();
        let mut runs: Vec<String> = std::mem::take(&mut g.dirty).into_iter().collect();
        runs.sort();
        (runs, std::mem::take(&mut g.capacity))
    }

    /// 等到有新的信号（`notify_one` 会留一个许可：信号先到、等待后到也不会丢）。
    pub async fn notified(&self) {
        self.notify.notified().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn wake_reaches_drain_once_and_sorted() {
        let s = FlowSignal::default();
        s.wake("run-b");
        s.wake("run-a");
        s.wake("run-b");
        assert_eq!(s.drain(), (vec!["run-a".to_string(), "run-b".to_string()], false));
        assert_eq!(s.drain(), (vec![], false));
    }

    #[test]
    fn capacity_changed_is_a_no_op_until_some_run_waits_for_capacity() {
        let s = FlowSignal::default();
        s.capacity_changed();
        assert_eq!(s.drain(), (vec![], false));
        s.raise_held();
        s.capacity_changed();
        assert_eq!(s.drain(), (vec![], true));
        assert_eq!(s.drain(), (vec![], false), "the flag is taken");
        s.lower_held();
        s.lower_held();
        assert_eq!(s.held(), 0, "lowering never goes below zero");
        s.capacity_changed();
        assert_eq!(s.drain(), (vec![], false));
    }

    #[tokio::test]
    async fn a_signal_sent_before_the_wait_is_not_lost() {
        let s = FlowSignal::default();
        s.wake("r");
        tokio::time::timeout(Duration::from_secs(5), s.notified()).await.expect("the stored permit wakes the waiter");
        assert_eq!(s.drain().0, vec!["r".to_string()]);
        assert!(tokio::time::timeout(Duration::from_millis(50), s.notified()).await.is_err(), "nothing pending");
    }
}
