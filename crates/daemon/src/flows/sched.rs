//! 流程运行的调度器（docs/spec/daemon.md § 28.7「每次运行一个串行的调度」、§ 28.8「daemon 重启」「卡住」）：
//! 一个后台任务（[`spawn`]）收会话那边的信号（[`super::signal::FlowSignal`]）、到点的定时和兜底，给每次运行起 pass
//! （[`super::exec::pass`]），保证**同一次运行同一时刻最多一个 pass**；pass 在跑时又来了信号，等它结束之后再做一次（合并成一次）。
//!
//! 调度器不信任信号的内容，也不保存运行的状态：每次 pass 都从库里重新推出该做什么。它只在内存里记
//! - 每次运行的执行器：有没有 pass 在跑、跑完要不要再来一次、[`super::exec::RunCache`]、下一次定时（judge 时钟）；
//! - 每次运行的 `hold`（pass 返回的 [`Next::Idle`] 里的），读取时填进 `FlowRun.hold`（[`Flows::hold_of`]），变了就发 `flow.run_changed`；
//!   `Capacity` 的运行数通过 `FlowSignal::raise_held` / `lower_held` 告诉会话那边，`capacity_changed` 才会叫醒调度器；
//! - 在跑的 pass 数（[`Flows::wait_idle`]）。
//!
//! 叶子锁（`std::sync::Mutex`），不跨 `.await`，持有期间不取别的锁。调度器任务自己不碰库以外的东西：读运行列表、起 pass、
//! 发 `flow.run_changed`（`hold` 变了的时候）。
//!
//! 接线：`Ctx.flows`（`daemon.rs`，紧跟 `twin_links`，`Default::default()`）；`Daemon::start` 在 `todo_repeat::spawn` 之后
//! [`spawn`]；`Daemon::shutdown` 在 `twin.wait_idle()` 之后、`sessions.shutdown_all()` 之前 [`Flows::wait_idle`]
//! （pass 可能还在收进程、跑 git，会话要等它们停下再关）。

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use anycon_protocol::{FlowHold, FlowRun};

use super::exec::{self, Next, RunCache};
use crate::daemon::Ctx;

/// 卡住的时限（§ 28.8「卡住」：2 小时没有任何事件）。
pub const STUCK_AFTER_MS: u64 = 2 * 3600 * 1000;
/// 卡住检查的间隔（每 5 分钟）。
pub const STUCK_CHECK_MS: u64 = 5 * 60 * 1000;
/// 等名额、等节点取消暂停的运行，没有信号时多久兜底再看一次。
pub const HELD_BACKSTOP_MS: u64 = 30 * 1000;
/// 「稍后再试」的间隔：worktree 正被别的操作占着、agent 还在 `Loading`、读写库失败。
pub const RETRY_MS: u64 = 5 * 1000;

/// pass 用到的时间参数（毫秒）。生产里是上面的常量；测试里可以用 [`FlowHooks`] 改（0 = 用常量）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FlowTimings {
    pub stuck_after_ms: u64,
    pub stuck_check_ms: u64,
    pub held_backstop_ms: u64,
    pub retry_ms: u64,
}

/// 一次 pass：`(ctx, run_id, 缓存) → (下一步, 缓存)`。缓存按值进出，pass 的 future 是 `'static` 的，可以 `tokio::spawn`。
pub type PassFuture = Pin<Box<dyn Future<Output = (Next, RunCache)> + Send + 'static>>;
/// 调度器调用的 pass。生产里是 [`default_pass`]；测试可以换成别的（[`Flows::set_pass`]），单独测调度器。
pub type PassFn = Arc<dyn Fn(Arc<Ctx>, String, RunCache) -> PassFuture + Send + Sync>;

/// 真正的 pass：[`exec::pass`]。这里的 `Box::pin` 同时在编译时保证 `exec::pass` 的 future 是 `Send`。
pub fn default_pass() -> PassFn {
    Arc::new(|c: Arc<Ctx>, run_id: String, mut cache: RunCache| -> PassFuture {
        Box::pin(async move {
            let next = exec::pass(&c, &run_id, &mut cache).await;
            (next, cache)
        })
    })
}

/// 调度器的共享状态，放在 `Ctx.flows`：执行器表、`hold`、定时、在跑的 pass 数、测试换上的 pass。
#[derive(Default)]
pub struct Flows {
    /// 测试钩子。
    #[cfg(any(test, feature = "testing"))]
    pub hooks: FlowHooks,
}

impl Flows {
    /// 这次运行此刻为什么 `running` 却没往下走（`FlowRun.hold`，§ 28.7）：最近一次 pass 返回的 `hold`；没有执行器、或者 pass 没说时为 `None`。
    /// 叶子锁，不等 pass。
    pub fn hold_of(&self, run_id: &str) -> Option<FlowHold> {
        let _ = run_id;
        todo!("writer C")
    }

    /// 读出来的运行填上 `hold`：`run.status` 是 `running` 时取 [`Flows::hold_of`]，别的状态清掉。`flow.runs`、`flow.run_get`、
    /// 调度器自己发的 `flow.run_changed` 都经过它。
    pub fn fill_hold(&self, run: &mut FlowRun) {
        let _ = run;
        todo!("writer C")
    }

    /// 叫醒所有 `hold` 有值的运行（`flow.config_set` 改了 `paused` / `max_sessions` 之后调；不等、不取别的锁）。
    pub fn wake_held(&self) {
        todo!("writer C")
    }

    /// 时间参数：生产里是常量；测试构建里 [`FlowHooks`] 的非 0 值优先。
    pub fn timings(&self) -> FlowTimings {
        todo!("writer C")
    }

    /// 关停时等调度器安静下来：调用前 `shutdown_tx` 已经是 `true`，调度器任务不再起新的 pass；这里等所有在跑的 pass 返回。
    /// 不打断 pass（pass 自己在每一步之前看 `shutdown_tx`，不再开始新的 git 和会话）；最坏等一个 pass 里正在跑的 git 命令
    /// （60 秒）或一次 `retire_agent`。`Daemon::shutdown` 在 `sessions.shutdown_all()` 之前调它。可以调多次。
    pub async fn wait_idle(&self) {
        todo!("writer C")
    }

    /// 测试：换掉之后起的 pass（已经在跑的不受影响）。
    #[cfg(any(test, feature = "testing"))]
    pub fn set_pass(&self, pass: PassFn) {
        let _ = pass;
        todo!("writer C")
    }
}

/// 启动调度器（`Daemon::start` 里调一次）：
///
/// 1. 启动时的恢复（§ 28.8「daemon 重启」）：`Store::flow_runs_unfinished()` 列出的每次运行——`running`、`waiting`、`paused`
///    都算——各做一次 pass（收尾和定时在 pass 里重新算出来）。
/// 2. 之后循环，`select!`：`c.sessions.flow_signal().notified()`、`shutdown_tx` 变了、最早的定时到了、[`HELD_BACKSTOP_MS`]（只在有
///    `hold` 的运行时）。每次醒来 `drain()`：列出的运行各起一次 pass；`capacity` 为真时 `hold = Capacity` 的运行都起；兜底到了时所有
///    `hold` 有值的运行都起；到点的定时各起。
/// 3. 起 pass：这次运行已经有 pass 在跑 → 只记「跑完再来一次」；否则用它的 [`RunCache`]（第一次见到时 `RunCache::new(judge 时钟的现在)`）
///    `tokio::spawn` 一个 pass。pass 返回：`Exit` → 丢掉执行器（`hold` 若有，`lower_held`）；`Idle { at_ms, hold }` → 存下缓存、定时和
///    `hold`（`Capacity` 进出时 `raise_held` / `lower_held`；`hold` 变了就读一次运行、[`Flows::fill_hold`]、发 `flow.run_changed`），
///    有「再来一次」就马上再起。pass panic 了（实现的 bug）：记一条只带 `run_id` 的错误，丢掉执行器，不让整个调度器停下。
/// 4. `shutdown_tx` 为真：不再起新的 pass，退出循环（在跑的由 [`Flows::wait_idle`] 等）。
///
/// 定时用 `c.judge.clock()` 的毫秒（测试能拨），睡眠用真实时间（`at_ms - now`，过去的立刻到）。
pub fn spawn(c: &Arc<Ctx>) -> tokio::task::JoinHandle<()> {
    let _ = c;
    todo!("writer C")
}

/// 调度器的测试钩子（只在测试构建里）。时间字段为 0 时用常量。
#[cfg(any(test, feature = "testing"))]
#[derive(Default)]
pub struct FlowHooks {
    /// 卡住的时限（毫秒），代替 [`STUCK_AFTER_MS`]。
    pub stuck_after_ms: std::sync::atomic::AtomicU64,
    /// 卡住检查的间隔（毫秒），代替 [`STUCK_CHECK_MS`]。
    pub stuck_check_ms: std::sync::atomic::AtomicU64,
    /// 等名额 / 节点暂停的兜底间隔（毫秒），代替 [`HELD_BACKSTOP_MS`]。
    pub held_backstop_ms: std::sync::atomic::AtomicU64,
    /// 稍后再试的间隔（毫秒），代替 [`RETRY_MS`]。
    pub retry_ms: std::sync::atomic::AtomicU64,
    /// 设了：pass 写下执行记录之后、开会话之前直接返回 `Idle { at_ms: None, hold: None }`（模拟这当中崩溃；`exec::start_step` 读它）。
    pub stop_after_exec_insert: std::sync::atomic::AtomicBool,
    /// 设了：调度器照常收信号，但不起 pass（只测运行记录的测试用它挡住调度）。
    pub no_passes: std::sync::atomic::AtomicBool,
    /// 结束了的 pass 数（测试等调度器做完一轮）。
    pub passes: std::sync::atomic::AtomicU64,
}
