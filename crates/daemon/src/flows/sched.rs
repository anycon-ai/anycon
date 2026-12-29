//! 流程运行的调度器（docs/spec/daemon.md § 30.7「每次运行一个串行的调度」、§ 30.8「daemon 重启」「卡住」）：
//! 一个后台任务（[`spawn`]）收会话那边的信号（[`super::signal::FlowSignal`]）、到点的定时和兜底，给每次运行起 pass
//! （[`super::exec::pass`]），保证**同一次运行同一时刻最多一个 pass**；pass 在跑时又来了信号，等它结束之后再做一次（合并成一次）。
//!
//! 调度器不信任信号的内容，也不保存运行的状态：每次 pass 都从库里重新推出该做什么。它只在内存里记
//! - 每次运行的执行器：有没有 pass 在跑、跑完要不要再来一次、[`super::exec::RunCache`]、下一次定时（judge 时钟）；
//! - 每次运行完整的车道 hold 快照，读取时填进 `FlowRun.hold`（[`Flows::hold_of`]），正常快照由 pass 更新并广播；
//!   `Capacity` 的运行数通过 `FlowSignal::raise_held` / `lower_held` 告诉会话那边，`capacity_changed` 才会叫醒调度器；
//! - 在跑的 pass 和取消维护任务数（[`Flows::wait_idle`]）。
//!
//! 叶子锁（`std::sync::Mutex`），不跨 `.await`，持有期间不取别的锁。调度器任务读运行列表、起 pass；正常广播由 pass 负责，drive 仅为未管理快照的 pass 和崩溃清理补发。
//!
//! 接线：`Ctx.flows`（`daemon.rs`，紧跟 `twin_links`，`Default::default()`）；`Daemon::start` 在 `todo_repeat::spawn` 之后
//! [`spawn`]；`Daemon::shutdown` 在 `twin.wait_idle()` 之后、`sessions.shutdown_all()` 之前 [`Flows::wait_idle`]
//! （pass 可能还在收进程、跑 git：最多等 [`WAIT_IDLE_MAX`]，之后不管它们继续关停）。

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use anycon_protocol::{methods, AgentInfo, AgentStatus, FlowHold, FlowPause, FlowRun, FlowRunChanged, FlowRunStatus};
use tokio::sync::Notify;

use super::collect::AwayKind;
use super::exec::{self, Next, RunCache};
use crate::daemon::Ctx;

/// 卡住的时限（§ 30.8「卡住」：2 小时没有任何事件）。
pub const STUCK_AFTER_MS: u64 = 2 * 3600 * 1000;
/// 卡住检查的间隔（每 5 分钟）。
pub const STUCK_CHECK_MS: u64 = 5 * 60 * 1000;
/// 等名额、等节点取消暂停的运行，没有信号时多久兜底再看一次。
pub const HELD_BACKSTOP_MS: u64 = 30 * 1000;
/// 「稍后再试」的间隔：worktree 正被别的操作占着、agent 还在 `Loading`、读写库失败。
pub const RETRY_MS: u64 = 5 * 1000;
/// 远程检查多久向执行的节点取一次结果（§ 30.22）。
pub const REMOTE_POLL_MS: u64 = 60 * 1000;
/// 等远程检查的结果期间，和节点断开超过这么久就暂停。
pub const REMOTE_OFFLINE_MS: u64 = 10 * 60 * 1000;

/// pass 用到的时间参数（毫秒）。生产里是上面的常量；测试里可以用 [`FlowHooks`] 改（0 = 用常量）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FlowTimings {
    pub stuck_after_ms: u64,
    pub stuck_check_ms: u64,
    pub held_backstop_ms: u64,
    pub retry_ms: u64,
    pub remote_poll_ms: u64,
    pub remote_offline_ms: u64,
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

/// 调度器一次睡眠最长多久（毫秒）。
const SLEEP_CAP_MS: u64 = 30_000;

/// [`Flows::wait_idle`] 最多等多久。
///
/// 比一个 pass 里最长的一步（git 的 60 秒超时，或者两次最长 8 秒的 `retire_agent`）长。超时之后 pass 被放弃：关停继续，
/// pass 的 future 随运行时丢掉，它的 git 子进程由 `kill_on_drop` 杀掉；被杀的提交可能留下 `index.lock`，重启之后这次运行
/// 因 `git_state` 暂停（等人处理），不会在损坏的索引上继续提交。
pub const WAIT_IDLE_MAX: Duration = Duration::from_secs(90);

/// 一个因为镜像 agent 不可用而暂停的运行在等什么（§ 30.16「自己恢复」）。调度器的 pass 看到这样的暂停时登记
/// （[`Flows::set_agent_wait`]），agent 注册表宣布变化时据此决定要不要恢复；暂停结束、运行结束时撤掉。
#[derive(Debug, Clone, PartialEq)]
pub struct AgentWait {
    /// 这一步的角色用的 agent。
    pub agent: String,
    /// `pause.detail`。
    pub kind: AwayKind,
    /// 登记时运行的暂停：恢复时核对运行还停在这一次暂停上。
    pub pause: FlowPause,
    /// 开始等的时候这个 agent 的信息（`probed_at_ms` 清零，同注册表比较变化的做法）；`refused` 用它判断「状态变了」。
    pub baseline: Option<AgentInfo>,
}

/// 去掉探测时间的 agent 信息：注册表只在别的字段变了才算变化。
pub fn without_probe_time(info: &AgentInfo) -> AgentInfo {
    let mut i = info.clone();
    i.probed_at_ms = 0;
    i
}

impl AgentWait {
    /// 这个 agent 现在的样子（`None` = 不在列表里）够不够恢复。
    /// `not_ready` / `offline` 等它重新变成 ready；`refused` 等它的信息有任何变化（A 改了范围、解除了暂停……）。纯函数。
    pub fn is_due(&self, now: Option<&AgentInfo>) -> bool {
        match self.kind {
            AwayKind::Refused => now.map(without_probe_time) != self.baseline,
            AwayKind::NotReady | AwayKind::Offline => now.is_some_and(|i| i.status == AgentStatus::Ready),
        }
    }
}

/// 一次运行的执行器：调度器在内存里替它记的东西。
struct Exec {
    /// 有 pass 在跑。
    running: bool,
    /// pass 在跑时又来了信号：跑完再来一次（合并成一次）。
    again: bool,
    /// pass 之间的缓存；pass 在跑时它在 pass 手里。
    cache: Option<RunCache>,
    stuck_reset_ms: HashMap<u64, u64>,
    /// 下一次定时（judge 时钟的毫秒）。
    timer_ms: Option<u64>,
    /// 最近一次 pass 返回的 `hold`。
    hold: Option<FlowHold>,
    capacity_held: bool,
    /// 连续崩溃的 pass 数（正常返回清零）：崩溃之后的重试间隔按它加倍。
    panics: u32,
}

#[derive(Default)]
struct State {
    execs: HashMap<String, Exec>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct HoldSnapshot {
    /// 引擎书写顺序；None 是根车道，编号大小不能代替嵌套分支的书写顺序。
    holds: Vec<(Option<u32>, FlowHold)>,
}

#[derive(Default)]
pub(crate) struct RunMaintenance {
    pub refs_deleted: tokio::sync::Mutex<bool>,
    pub cancel_queued: AtomicBool,
}

/// 终态维护离开之后回收只有登记表持有的条目；并发的 pass / 移除操作仍持有时由最后一方回收。
pub(crate) struct MaintenanceReaper {
    registry: Arc<Mutex<HashMap<String, Arc<RunMaintenance>>>>,
    executors: Arc<Mutex<State>>,
    run: String,
}
impl Drop for MaintenanceReaper {
    fn drop(&mut self) {
        let executors = self.executors.lock().unwrap_or_else(|e| e.into_inner());
        let mut registry = self.registry.lock().unwrap_or_else(|e| e.into_inner());
        if !executors.execs.contains_key(&self.run)
            && registry.get(&self.run).is_some_and(|s| Arc::strong_count(s) == 1)
        {
            registry.remove(&self.run);
        }
    }
}
pub(crate) struct BackgroundGuard {
    inflight: Arc<AtomicUsize>,
    idle: Arc<Notify>,
}
impl Drop for BackgroundGuard {
    fn drop(&mut self) {
        if self.inflight.fetch_sub(1, Ordering::SeqCst) == 1 {
            self.idle.notify_waiters();
        }
    }
}

/// 调度器的共享状态，放在 `Ctx.flows`：执行器表、`hold`、定时、在跑的 pass 数、测试换上的 pass。
#[derive(Default)]
pub struct Flows {
    maintenance: Arc<Mutex<HashMap<String, Arc<RunMaintenance>>>>,
    pub(crate) tasks: super::background::Tasks,
    pub(crate) remote: super::remote::Remote,
    state: Arc<Mutex<State>>,
    lane_holds: Mutex<HashMap<String, HoldSnapshot>>,
    /// 返工的开始（`flow.start` 带 `rework`）一次只做一个：起点引用的写和删不交错。在清单锁之前拿。
    pub(super) rework_starts: tokio::sync::Mutex<()>,
    /// 在跑的 pass 和取消维护任务数；各自的 guard 结束时减。
    inflight: Arc<AtomicUsize>,
    /// pass 和取消维护任务全部结束时叫醒 [`Flows::wait_idle`]。
    idle: Arc<Notify>,
    /// [`Flows::wake_held`] 立的标记，调度器取走。
    kick_held: AtomicBool,
    /// pass 返回之后叫醒调度器重新算下一次醒来的时刻。
    resched: Notify,
    /// 等着镜像 agent 回来的运行（[`AgentWait`]），键是运行 id。
    agent_waits: Mutex<HashMap<String, AgentWait>>,
    /// 拒绝（`refused`）暂停写下之前读到的 agent 信息（`baseline` 的来源）：暂停之后到下一遍 pass 登记等待之前，agent 的信息可能
    /// 又变了（拒绝引起的状态重读），那一次变化不能算「A 改了范围」。只在内存里，重启之后没有，登记时用当时的信息。
    refused_baselines: Mutex<HashMap<String, Option<AgentInfo>>>,
    /// `agent_waits` 里的个数：agent 注册表每宣布一次变化只读它，为 0 就什么都不做，不取锁、不读库。
    agent_waiting: AtomicUsize,
    /// 测试换上的 pass。
    #[cfg(any(test, feature = "testing"))]
    pass: Mutex<Option<PassFn>>,
    /// 测试钩子。
    #[cfg(any(test, feature = "testing"))]
    pub hooks: FlowHooks,
}

impl Flows {
    pub(crate) fn maintenance(&self, run: &str) -> Arc<RunMaintenance> {
        self.maintenance.lock().unwrap_or_else(|e| e.into_inner()).entry(run.into()).or_default().clone()
    }
    pub(crate) fn maintenance_reaper(&self, run: &str) -> MaintenanceReaper {
        MaintenanceReaper { registry: self.maintenance.clone(), executors: self.state.clone(), run: run.into() }
    }
    #[cfg(any(test, feature = "testing"))]
    pub fn maintenance_count(&self) -> usize {
        self.maintenance.lock().unwrap_or_else(|e| e.into_inner()).len()
    }
    pub(crate) fn background_guard(&self) -> BackgroundGuard {
        self.inflight.fetch_add(1, Ordering::SeqCst);
        BackgroundGuard { inflight: self.inflight.clone(), idle: self.idle.clone() }
    }

    pub(crate) fn set_lane_holds(&self, run: &str, holds: Vec<(Option<u32>, FlowHold)>) -> bool {
        let mut all = self.lane_holds.lock().unwrap_or_else(|e| e.into_inner());
        let snapshot = HoldSnapshot { holds };
        let changed = all.get(run).cloned().unwrap_or_default() != snapshot;
        all.insert(run.to_string(), snapshot);
        changed
    }

    /// 启动已经落库：只清这条车道的旧 hold，尚未重算的车道保留原顺序和原因。
    pub(crate) fn started_lane(&self, run: &str, lane: Option<u32>) {
        let mut all = self.lane_holds.lock().unwrap_or_else(|e| e.into_inner());
        all.entry(run.to_string()).or_default().holds.retain(|(no, _)| *no != lane);
    }

    fn waits_for_capacity(&self, run: &str, hold: Option<FlowHold>) -> bool {
        hold == Some(FlowHold::Capacity)
            || self
                .lane_holds
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(run)
                .is_some_and(|h| h.holds.iter().any(|(_, h)| *h == FlowHold::Capacity))
    }

    fn capacity_ids(&self) -> Vec<String> {
        self.state().execs.iter().filter(|(_, e)| e.capacity_held).map(|(id, _)| id.clone()).collect()
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// 这次运行此刻为什么 `running` 却没往下走（`FlowRun.hold`，§ 30.7）：最近一次完整的车道快照按书写顺序取第一个；没有快照时回退到执行器返回值。
    /// 叶子锁，不等 pass。
    pub fn hold_of(&self, run_id: &str) -> Option<FlowHold> {
        let observed = self
            .lane_holds
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(run_id)
            .map(|h| h.holds.first().map(|(_, hold)| *hold));
        observed.unwrap_or_else(|| self.state().execs.get(run_id).and_then(|e| e.hold))
    }

    /// 读出来的运行填上 `hold`：`run.status` 是 `running` 时取 [`Flows::hold_of`]，别的状态清掉。`flow.runs`、`flow.run_get`、
    /// 调度器自己发的 `flow.run_changed` 都经过它。
    pub fn fill_hold(&self, run: &mut FlowRun) {
        let observed = self.lane_holds.lock().unwrap_or_else(|e| e.into_inner()).get(&run.id).cloned();
        for lane in &mut run.lanes {
            lane.hold = if run.status == FlowRunStatus::Running {
                observed
                    .as_ref()
                    .and_then(|h| h.holds.iter().find(|(no, _)| *no == Some(lane.no)).map(|(_, hold)| *hold))
            } else {
                None
            };
        }
        run.hold = if run.status == FlowRunStatus::Running {
            observed
                .map(|h| h.holds.first().map(|(_, hold)| *hold))
                .unwrap_or_else(|| self.state().execs.get(&run.id).and_then(|e| e.hold))
        } else {
            None
        };
    }

    /// 叫醒所有 `hold` 有值的运行（`flow.config_set` 改了 `paused` / `max_sessions` 之后调；不等、不取别的锁）：
    /// 只立一个标记，调度器醒来时把当时 `hold` 有值的运行都起一次 pass。
    pub fn wake_held(&self) {
        self.kick_held.store(true, Ordering::SeqCst);
        self.resched.notify_one();
    }

    fn held_ids(&self, keep: impl Fn(FlowHold) -> bool) -> Vec<String> {
        let st = self.state();
        let mut ids: Vec<String> =
            st.execs.iter().filter(|(_, e)| e.hold.is_some_and(&keep)).map(|(id, _)| id.clone()).collect();
        ids.sort();
        ids
    }

    /// 登记或撤掉一次运行在等的镜像 agent（`None` 撤掉）。登记的内容没变（同一次暂停）时保留原来的 `baseline`：
    /// 它是开始等的那一刻的样子，不是每次 pass 的。叶子锁。
    pub(super) fn set_agent_wait(&self, run_id: &str, wait: Option<AgentWait>) {
        let mut waits = self.agent_waits.lock().unwrap_or_else(|e| e.into_inner());
        match wait {
            Some(w) => match waits.get(run_id) {
                Some(old) if old.pause == w.pause && old.agent == w.agent => {}
                _ => {
                    waits.insert(run_id.to_string(), w);
                }
            },
            None => {
                waits.remove(run_id);
                self.refused_baselines.lock().unwrap_or_else(|e| e.into_inner()).remove(run_id);
            }
        }
        self.agent_waiting.store(waits.len(), Ordering::SeqCst);
    }

    /// 记下拒绝暂停写下之前这个 agent 的信息（去掉探测时间）。
    pub(super) fn note_refused_baseline(&self, run_id: &str, baseline: Option<AgentInfo>) {
        self.refused_baselines.lock().unwrap_or_else(|e| e.into_inner()).insert(run_id.to_string(), baseline);
    }

    /// 取走 [`Flows::note_refused_baseline`] 记下的信息；没有记过为 `None`。
    pub(super) fn take_refused_baseline(&self, run_id: &str) -> Option<Option<AgentInfo>> {
        self.refused_baselines.lock().unwrap_or_else(|e| e.into_inner()).remove(run_id)
    }

    /// 在等镜像 agent 的运行数。
    pub fn agent_waiting(&self) -> usize {
        self.agent_waiting.load(Ordering::SeqCst)
    }

    /// 某次运行此刻登记的等待（测试和恢复时核对用）。
    pub fn agent_wait_of(&self, run_id: &str) -> Option<AgentWait> {
        self.agent_waits.lock().unwrap_or_else(|e| e.into_inner()).get(run_id).cloned()
    }

    fn agent_wait_list(&self) -> Vec<(String, AgentWait)> {
        let mut v: Vec<_> = self
            .agent_waits
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .map(|(id, w)| (id.clone(), w.clone()))
            .collect();
        v.sort_by(|a, b| a.0.cmp(&b.0));
        v
    }

    /// 恢复卡住的运行时重设计时；正在跑的 pass 也能在下次卡住检查前看到它（§ 30.10）。
    pub(super) fn reset_stuck_clock(&self, run_id: &str, seq: u64, now_ms: u64) {
        if let Some(exec) = self.state().execs.get_mut(run_id) {
            exec.stuck_reset_ms.insert(seq, now_ms);
        }
    }

    pub(super) fn take_stuck_reset(&self, run_id: &str, seq: u64) -> Option<u64> {
        self.state().execs.get_mut(run_id).and_then(|e| e.stuck_reset_ms.remove(&seq))
    }

    /// 时间参数：生产里是常量；测试构建里 [`FlowHooks`] 的非 0 值优先。
    pub fn timings(&self) -> FlowTimings {
        #[allow(unused_mut)]
        let mut t = FlowTimings {
            stuck_after_ms: STUCK_AFTER_MS,
            stuck_check_ms: STUCK_CHECK_MS,
            held_backstop_ms: HELD_BACKSTOP_MS,
            retry_ms: RETRY_MS,
            remote_poll_ms: REMOTE_POLL_MS,
            remote_offline_ms: REMOTE_OFFLINE_MS,
        };
        #[cfg(any(test, feature = "testing"))]
        {
            use std::sync::atomic::Ordering::Relaxed;
            let h = &self.hooks;
            for (slot, hook) in [
                (&mut t.stuck_after_ms, &h.stuck_after_ms),
                (&mut t.stuck_check_ms, &h.stuck_check_ms),
                (&mut t.held_backstop_ms, &h.held_backstop_ms),
                (&mut t.retry_ms, &h.retry_ms),
                (&mut t.remote_poll_ms, &h.remote_poll_ms),
                (&mut t.remote_offline_ms, &h.remote_offline_ms),
            ] {
                let v = hook.load(Relaxed);
                if v != 0 {
                    *slot = v;
                }
            }
        }
        t
    }

    /// 关停时等调度器和取消维护安静下来：调用前 `shutdown_tx` 已经是 `true`，调度器任务不再起新的 pass；这里等所有在跑的 pass 和维护任务返回。
    /// 不打断 pass（pass 自己在每一步之前看 `shutdown_tx`，不再开始新的 git 和会话）。最多等 [`WAIT_IDLE_MAX`]：
    /// 一个卡住的 pass 不能让 `Daemon::shutdown` 一直挂着，超时记一条只带运行 id 的警告就返回，被放弃的 pass 的后果见
    /// [`WAIT_IDLE_MAX`]。`Daemon::shutdown` 在 `sessions.shutdown_all()` 之前调它。可以调多次。
    pub async fn wait_idle(&self) {
        let quiet = async {
            loop {
                // `notify_waiters` 只叫醒已经创建的 `Notified`：先创建，再看计数
                let notified = self.idle.notified();
                if self.inflight.load(Ordering::SeqCst) == 0 {
                    return;
                }
                notified.await;
            }
        };
        if tokio::time::timeout(WAIT_IDLE_MAX, quiet).await.is_err() {
            tracing::warn!(runs = ?self.running_ids(), "flow passes are still running; shutting down anyway");
        }
    }

    /// `hold` 有值或者有 pass 在跑的运行（一次锁里取）。
    fn held_or_running_ids(&self) -> Vec<String> {
        let st = self.state();
        let mut ids: Vec<String> =
            st.execs.iter().filter(|(_, e)| e.running || e.hold.is_some()).map(|(id, _)| id.clone()).collect();
        ids.sort();
        ids
    }

    /// 有 pass 在跑的运行。
    fn running_ids(&self) -> Vec<String> {
        let st = self.state();
        let mut ids: Vec<String> = st.execs.iter().filter(|(_, e)| e.running).map(|(id, _)| id.clone()).collect();
        ids.sort();
        ids
    }

    /// 测试：套上调度器启动前就要生效的开关（[`FlowBoot`]）。
    #[cfg(any(test, feature = "testing"))]
    pub fn apply_boot(&self, boot: &FlowBoot) {
        self.hooks.no_passes.store(boot.no_passes, Ordering::SeqCst);
        *self.pass.lock().unwrap_or_else(|e| e.into_inner()) = boot.pass.clone();
    }

    /// 测试：换掉之后起的 pass（已经在跑的不受影响）。
    #[cfg(any(test, feature = "testing"))]
    pub fn set_pass(&self, pass: PassFn) {
        *self.pass.lock().unwrap_or_else(|e| e.into_inner()) = Some(pass);
    }

    fn pass_fn(&self) -> PassFn {
        #[cfg(any(test, feature = "testing"))]
        if let Some(p) = self.pass.lock().unwrap_or_else(|e| e.into_inner()).clone() {
            return p;
        }
        default_pass()
    }

    fn passes_done(&self) {
        #[cfg(any(test, feature = "testing"))]
        self.hooks.passes.fetch_add(1, Ordering::SeqCst);
    }
}

/// 启动调度器（`Daemon::start` 里调一次）：
///
/// 1. 启动时的恢复（§ 30.8「daemon 重启」，列表读失败就每 `retry_ms` 重试；恢复用信号 `wake`）：`Store::flow_runs_unfinished()` 列出的每次运行——`running`、`waiting`、`paused`
///    都算——各做一次 pass（收尾和定时在 pass 里重新算出来）；另扫无根工作区、车道已移除的终态运行补删引用。
/// 2. 之后循环，`select!`：`c.sessions.flow_signal().notified()`、`shutdown_tx` 变了、最早的定时到了、[`HELD_BACKSTOP_MS`]（只在有
///    `hold` 的运行时）。每次醒来 `drain()`：列出的运行各起一次 pass；`capacity` 为真时任意车道等名额的运行都起；兜底到了时所有
///    等名额、等节点取消暂停的运行都起；判断后端忙用单独的 15 秒定时。
/// 3. 起 pass：这次运行已经有 pass 在跑 → 只记「跑完再来一次」；否则用它的 [`RunCache`]（第一次见到时 `RunCache::new(judge 时钟的现在)`）
///    `tokio::spawn` 一个 pass。pass 返回：`Exit` → 丢掉执行器（`hold` 若有，`lower_held`）；`Idle { at_ms, hold }` → 存下缓存、定时和
///    `hold`（`Capacity` 进出时 `raise_held` / `lower_held`；正常 pass 自己更新并广播快照，drive 只为没有管理快照的 pass 补发），
///    有「再来一次」就马上再起。pass panic 了（实现的 bug）：记一条只带 `run_id` 的错误，丢掉执行器（它的 `hold` 清掉并广播）；跑着时又来过唤醒的，`retry_ms` 之后用新的缓存再来；不让整个调度器停下。
/// 4. `shutdown_tx` 为真：不再起新的 pass，退出循环（在跑的由 [`Flows::wait_idle`] 等）。
///
/// 定时用 `c.judge.clock()` 的毫秒（测试能拨），睡眠用真实时间（`at_ms - now`，过去的立刻到）。
pub fn spawn(c: &Arc<Ctx>) -> tokio::task::JoinHandle<()> {
    let c = c.clone();
    tokio::spawn(async move {
        let mut shutdown = c.shutdown_tx.subscribe();
        // agent 注册表的变化通知（和 Twin 用的是同一个）：没有运行在等镜像 agent 时只读一个计数
        let mut agents_changed = c.agents.subscribe();
        let mut nodes_changed = c.mirror_links.subscribe_nodes();
        let mut config_changed = c.config.subscribe();
        let flows = &c.flows;
        let signal = c.sessions.flow_signal();
        let mut recovered = false;
        let mut recover_at = Instant::now();
        let mut last_backstop = Instant::now();
        // 打包用的临时引用只在这里清一次：pass 只从下面的循环起，这时还没有任务在打包
        super::remote::startup_cleanup(&c).await;
        loop {
            if *shutdown.borrow() {
                break;
            }
            if !recovered && Instant::now() >= recover_at {
                // 恢复用信号走：测试挡住调度时它们留在信号里，放开之后照常被取走
                match c.store.flow_runs_unfinished().await {
                    Ok(mut ids) => {
                        match c.store.flow_runs_cancel_cleanup().await {
                            Ok(cancelled) => ids.extend(cancelled),
                            Err(_) => {
                                recover_at = Instant::now() + Duration::from_millis(flows.timings().retry_ms);
                                continue;
                            }
                        }
                        match super::worktree::startup_ref_cleanup(&c).await {
                            Ok(ended) => ids.extend(ended),
                            Err(_) => {
                                recover_at = Instant::now() + Duration::from_millis(flows.timings().retry_ms);
                                continue;
                            }
                        }
                        ids.iter().for_each(|id| signal.wake(id));
                        recovered = true;
                    }
                    Err(e) => {
                        tracing::warn!(error = %e, "cannot list the unfinished flow runs; retrying");
                        recover_at = Instant::now() + Duration::from_millis(flows.timings().retry_ms);
                    }
                }
            }
            let backstop = Duration::from_millis(flows.timings().held_backstop_ms);
            let any_hold = !flows.held_ids(|_| true).is_empty();
            if !any_hold {
                // 兜底从有运行开始等的那一刻算起
                last_backstop = Instant::now();
            }
            let mut sleep = Duration::from_secs(3600);
            if passes_off(flows) {
                // 只有测试会走到这里：挡住调度时只等信号，隔一会儿看看开关放开了没有
                sleep = Duration::from_millis(50);
            } else {
                if let Some(at) = next_timer(flows) {
                    let ms = at.saturating_sub(c.judge.clock().now());
                    // 睡眠用的是单调时钟，机器休眠时它停着，而定时是 judge（墙上）时钟的时刻：封顶之后至少每 30 秒
                    // 重读一次墙上时钟，休眠之后最多晚 30 秒。测试里 judge 时钟会被拨动，封顶 1 秒
                    #[cfg(any(test, feature = "testing"))]
                    let ms = ms.min(1000);
                    let ms = ms.min(SLEEP_CAP_MS);
                    sleep = sleep.min(Duration::from_millis(ms));
                }
                if any_hold {
                    sleep = sleep.min(backstop.saturating_sub(last_backstop.elapsed()));
                }
            }
            if !recovered {
                sleep = sleep.min(recover_at.saturating_duration_since(Instant::now()));
            }
            tokio::select! {
                _ = signal.notified() => {}
                _ = flows.resched.notified() => {}
                _ = shutdown.changed() => {}
                _ = agents_changed.changed() => {
                    if flows.agent_waiting() > 0 && !passes_off(flows) && !*shutdown.borrow() {
                        agents_changed_for_waits(&c);
                    }
                }
                // 等节点回来的运行（§ 30.22）：连接变了，或者 `[mirror] target` 改了
                _ = nodes_changed.changed() => nodes_changed_for_waits(&c),
                _ = config_changed.changed() => nodes_changed_for_waits(&c),
                _ = tokio::time::sleep(sleep) => {}
            }
            if *shutdown.borrow() {
                break;
            }
            if passes_off(flows) {
                // 测试要自己读信号（`FlowSignal::drain`），或者之后放开：这时调度器不取走它们
                continue;
            }
            let (mut ids, capacity) = signal.drain();
            let kicked = flows.kick_held.swap(false, Ordering::SeqCst);
            if capacity {
                ids.extend(flows.capacity_ids());
            }
            let backstop_due = any_hold && last_backstop.elapsed() >= backstop;
            if kicked || backstop_due {
                last_backstop = Instant::now();
            }
            if kicked {
                // 正在跑的 pass 可能正要返回一个 `hold`，而它的 `hold` 现在还是旧的：也再来一次（对它们这只是记「跑完再来」）。
                // 一次锁里取：pass 在两次取之间返回一个 `hold`，就两边都漏了
                ids.extend(flows.held_or_running_ids());
            } else if backstop_due {
                ids.extend(flows.held_ids(|h| h != FlowHold::Judge));
            }
            ids.extend(due_timers(flows, c.judge.clock().now()));
            ids.sort();
            ids.dedup();
            for id in &ids {
                start_pass(&c, id);
            }
        }
    })
}

/// 和某个节点的连接变了：叫醒在等的节点此刻在线的运行，恢复本身由它的 pass 做。
fn nodes_changed_for_waits(c: &Arc<Ctx>) {
    if c.flows.remote.waiting() == 0 || passes_off(&c.flows) || *c.shutdown_tx.borrow() {
        return;
    }
    for (run_id, wait) in c.flows.remote.waits() {
        if c.mirror_links.node_online(c, &wait.node) {
            c.sessions.flow_signal().wake(&run_id);
        }
    }
}

/// agent 注册表宣布了变化，而且有运行在等镜像 agent：只做便宜的一半，逐个看它们等的 agent 现在够不够恢复，够就叫醒那次运行。
/// 恢复本身（清单锁、读库、会话锁）由它的 pass 开头的 [`super::exec`] `sync_agent_wait` 做：自动恢复只有这一条路，
/// 而且不占着调度循环。
fn agents_changed_for_waits(c: &Arc<Ctx>) {
    for (run_id, wait) in c.flows.agent_wait_list() {
        if wait.is_due(c.agents.info(&wait.agent).as_deref()) {
            c.sessions.flow_signal().wake(&run_id);
        }
    }
}

/// 测试挡住了调度（[`FlowHooks::no_passes`]）。生产里恒为 `false`。
fn passes_off(f: &Flows) -> bool {
    #[cfg(any(test, feature = "testing"))]
    return f.hooks.no_passes.load(Ordering::SeqCst);
    #[cfg(not(any(test, feature = "testing")))]
    {
        let _ = f;
        false
    }
}

fn next_timer(f: &Flows) -> Option<u64> {
    f.state().execs.values().filter(|e| !e.running).filter_map(|e| e.timer_ms).min()
}

fn due_timers(f: &Flows, now_ms: u64) -> Vec<String> {
    f.state()
        .execs
        .iter()
        .filter(|(_, e)| !e.running && e.timer_ms.is_some_and(|t| t <= now_ms))
        .map(|(id, _)| id.clone())
        .collect()
}

/// 一个在跑的 pass 任务结束了。
fn leave(f: &Flows) {
    if f.inflight.fetch_sub(1, Ordering::SeqCst) == 1 {
        f.idle.notify_waiters();
    }
}

/// 这次运行起一个 pass；已经有一个在跑就只记「跑完再来一次」。
fn start_pass(c: &Arc<Ctx>, run_id: &str) {
    if passes_off(&c.flows) {
        return;
    }
    // 先计数再看关停：`wait_idle` 看到 0 之后不会再有 pass 起来
    c.flows.inflight.fetch_add(1, Ordering::SeqCst);
    if *c.shutdown_tx.borrow() {
        leave(&c.flows);
        return;
    }
    let cache = {
        let mut st = c.flows.state();
        let e = st.execs.entry(run_id.to_string()).or_insert_with(|| Exec {
            running: false,
            again: false,
            cache: None,
            stuck_reset_ms: HashMap::new(),
            timer_ms: None,
            hold: None,
            capacity_held: false,
            panics: 0,
        });
        if e.running {
            e.again = true;
            None
        } else {
            e.running = true;
            e.again = false;
            e.timer_ms = None;
            Some(e.cache.take())
        }
    };
    let Some(cache) = cache else {
        leave(&c.flows);
        return;
    };
    let cache = cache.unwrap_or_else(|| RunCache::new(c.judge.clock().now()));
    tokio::spawn(drive(c.clone(), run_id.to_string(), cache));
}

/// 一个 pass 之后第一步的结果。
enum Step {
    /// 执行器不在了（`Exit`，或 pass 崩了又没有等着的唤醒）。
    Done,
    /// 执行器还在；`Option` 是下一次定时。
    Idle(Option<u64>),
}

/// 一次运行的 pass 循环：跑一个 pass，记下结果；有「再来一次」就接着跑。
async fn drive(c: Arc<Ctx>, run_id: String, mut cache: RunCache) {
    let signal = c.sessions.flow_signal();
    let _guard = DriveGuard { c: c.clone(), run_id: run_id.clone() };
    loop {
        // pass 开始前的名额次数：pass 返回「等名额」时变过，说明名额是在它看到「满」之后空出来的
        let epoch = signal.capacity_epoch();
        // 单独一个任务（连取 pass 函数和造 future 也在里面）：pass panic 了只丢这次运行的执行器
        let joined = {
            let (c, run_id) = (c.clone(), run_id.clone());
            tokio::spawn(async move { (c.flows.pass_fn())(c.clone(), run_id, cache).await }).await
        };
        c.flows.passes_done();
        // 第一步：记下结果。`running` 保持为真，直到下面发完 `flow.run_changed`：
        // 否则下一个 pass 的广播可能先发，这一次旧的后到
        let (announce, step) = {
            let mut st = c.flows.state();
            match joined {
                Ok((Next::Idle { at_ms, hold }, next_cache)) if st.execs.contains_key(&run_id) => {
                    let e = st.execs.get_mut(&run_id).expect("checked above");
                    // 提前返回没有完成规划：保留最近一次完整的运行和车道 hold 快照。
                    // 测试替换的 pass 不写快照，仍使用它返回的 hold。
                    let snapshot = c.flows.lane_holds.lock().unwrap_or_else(|e| e.into_inner()).get(&run_id).cloned();
                    let hold = snapshot.as_ref().map_or(hold, |s| s.holds.first().map(|(_, h)| *h));
                    let changed = e.hold != hold;
                    let capacity = c.flows.waits_for_capacity(&run_id, hold);
                    if !e.capacity_held && capacity {
                        signal.raise_held();
                    } else if e.capacity_held && !capacity {
                        signal.lower_held();
                    }
                    e.capacity_held = capacity;
                    e.hold = hold;
                    e.panics = 0;
                    e.cache = Some(next_cache);
                    if capacity && signal.capacity_epoch() != epoch {
                        e.again = true;
                    }
                    // 真 pass 在启动或完整规划结束时已经广播；仅没管理快照的 pass 由 drive 兜底。
                    (changed && snapshot.is_none(), Step::Idle(at_ms))
                }
                Ok(_) => {
                    let snapshot = c.flows.lane_holds.lock().unwrap_or_else(|e| e.into_inner()).remove(&run_id);
                    // 正常 pass 已发布终态；仅替未管理快照的 pass 补发清空 hold。
                    let mut had_hold = false;
                    if let Some(e) = st.execs.remove(&run_id) {
                        had_hold = e.hold.is_some();
                        if e.capacity_held {
                            signal.lower_held();
                        }
                    }
                    (had_hold && snapshot.is_none(), Step::Done)
                }
                Err(err) => {
                    let snapshot = c.flows.lane_holds.lock().unwrap_or_else(|e| e.into_inner()).remove(&run_id);
                    tracing::error!(run = %run_id, panicked = err.is_panic(), "a flow pass failed");
                    let retry = st.execs.get(&run_id).is_some_and(|e| e.again);
                    let (had_hold, was_capacity) = match st.execs.get_mut(&run_id) {
                        Some(e) => {
                            // 启动可能已经清掉旧 hold 并广播；清理崩溃状态时以最新快照为准，避免再发一次相同的空值。
                            let r =
                                (snapshot.as_ref().map_or(e.hold.is_some(), |s| !s.holds.is_empty()), e.capacity_held);
                            e.hold = None;
                            e.capacity_held = false;
                            e.cache = None;
                            r
                        }
                        None => (false, false),
                    };
                    if was_capacity {
                        signal.lower_held();
                    }
                    if retry {
                        // 崩溃的 pass 跑着时又来了唤醒：不丢，过一会儿用新的缓存再来；连续崩溃的间隔加倍，最长 5 分钟
                        let mut delay = c.flows.timings().retry_ms;
                        if let Some(e) = st.execs.get_mut(&run_id) {
                            e.again = false;
                            delay = delay.saturating_mul(1 << e.panics.min(20)).min(PANIC_BACKOFF_MAX_MS);
                            e.panics += 1;
                        }
                        let at = c.judge.clock().now() + delay;
                        (had_hold, Step::Idle(Some(at)))
                    } else {
                        st.execs.remove(&run_id);
                        (had_hold, Step::Done)
                    }
                }
            }
        };
        if announce {
            announce_hold(&c, &run_id).await;
        }
        // 第二步：放开执行器，或者接着跑
        let again = match step {
            Step::Done => {
                drop(c.flows.maintenance_reaper(&run_id));
                None
            }
            Step::Idle(at_ms) => {
                let mut st = c.flows.state();
                st.execs.get_mut(&run_id).and_then(|e| {
                    let again = std::mem::take(&mut e.again) && !*c.shutdown_tx.borrow();
                    e.timer_ms = if again { None } else { at_ms };
                    e.running = again;
                    again.then(|| e.cache.take().unwrap_or_else(|| RunCache::new(c.judge.clock().now())))
                })
            }
        };
        c.flows.resched.notify_one();
        match again {
            Some(next) => cache = next,
            None => break,
        }
    }
}

/// 连续崩溃之后重试间隔的上限（毫秒）。
const PANIC_BACKOFF_MAX_MS: u64 = 5 * 60 * 1000;

/// `drive` 结束（正常或展开）时：放掉在跑的 pass 计数。展开时（`drive` 自己 panic，比如 `announce_hold`）还要放开执行器，
/// 否则 `running` 永远为真，这次运行再也不会被调度。
struct DriveGuard {
    c: Arc<Ctx>,
    run_id: String,
}

impl Drop for DriveGuard {
    fn drop(&mut self) {
        if std::thread::panicking() {
            if let Some(e) = self.c.flows.state().execs.remove(&self.run_id) {
                if e.capacity_held {
                    self.c.sessions.flow_signal().lower_held();
                }
            }
            self.c.flows.lane_holds.lock().unwrap_or_else(|e| e.into_inner()).remove(&self.run_id);
        }
        leave(&self.c.flows);
    }
}

/// `hold` 变了：读一次运行，填上 `hold`，发 `flow.run_changed`。读和发都在清单锁里：`cancel_locked` 等在清单锁里写状态、
/// 发广播，不然这里先读到 `running`、取消提交并广播之后才发，旧的会压在新的上面。调度器这时不持有别的锁（清单锁 → 叶子锁）。
async fn announce_hold(c: &Arc<Ctx>, run_id: &str) {
    let _todo = c.store.todo_lock().lock().await;
    match c.store.flow_run_get(run_id).await {
        Ok(Some(mut run)) => {
            c.flows.fill_hold(&mut run);
            #[cfg(any(test, feature = "testing"))]
            let gate = c.flows.hooks.announce_gate.lock().unwrap_or_else(|e| e.into_inner()).take();
            #[cfg(any(test, feature = "testing"))]
            if let Some(gate) = gate {
                gate.entered.notify_one();
                gate.release.notified().await;
            }
            c.clients.broadcast(methods::FLOW_RUN_CHANGED, FlowRunChanged { run });
        }
        Ok(None) => {}
        Err(e) => tracing::warn!(run = %run_id, error = %e, "cannot read a flow run to announce its hold"),
    }
}

/// 测试：卡住下一次 `announce_hold`（读完运行、广播之前）的一次性门。
#[cfg(any(test, feature = "testing"))]
#[derive(Default)]
pub struct AnnounceGate {
    /// `announce_hold` 到了门前。
    pub entered: tokio::sync::Notify,
    /// 放行。
    pub release: tokio::sync::Notify,
}

/// 测试：调度器 `spawn` 之前就要生效的开关（[`DaemonOptions::flow_boot`](crate::daemon::DaemonOptions)、
/// `TestDaemon::set_flow_boot`；后者保留到之后的每次重启）。
#[cfg(any(test, feature = "testing"))]
#[derive(Clone, Default)]
pub struct FlowBoot {
    /// 同 [`FlowHooks::no_passes`]：重启恢复的信号留着，放开（把 `hooks.no_passes` 设回 `false`）之后才起 pass。
    pub no_passes: bool,
    /// 换上的 pass（同 [`Flows::set_pass`]），重启恢复的第一批 pass 也用它。
    pub pass: Option<PassFn>,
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
    /// 远程检查取结果的间隔（毫秒），代替 [`REMOTE_POLL_MS`]。
    pub remote_poll_ms: std::sync::atomic::AtomicU64,
    /// 远程检查断开多久算不在（毫秒），代替 [`REMOTE_OFFLINE_MS`]。
    pub remote_offline_ms: std::sync::atomic::AtomicU64,
    /// 设了：pass 写下执行记录之后、开会话之前直接返回 `Idle { at_ms: None, hold: None }`（模拟这当中崩溃；`exec::start_step` 读它）。
    pub stop_after_exec_insert: std::sync::atomic::AtomicBool,
    /// 合并已计派发、尚未尝试开会话时停止，模拟这两次写之间的重启。
    pub stop_after_merge_dispatch: std::sync::atomic::AtomicBool,
    /// 合并 git 已完成、结果尚未写库时模拟进程退出。
    pub stop_after_merge_git: std::sync::atomic::AtomicBool,
    /// 取消维护实际捕获现场和启动后台任务的次数，核对持久化完成标记与读取失败的行为。
    pub cancel_captures: std::sync::atomic::AtomicU64,
    pub cancel_tasks: std::sync::atomic::AtomicU64,
    /// 设了：调度器不取走信号、不起 pass（只测运行记录的测试用它挡住调度；直接读 `FlowSignal::drain` 的测试也要它，不然信号被调度器取走）。
    /// 设回 `false`：攒着的信号（和重启恢复的信号）最多 50 毫秒之内被取走。daemon 启动之前就要生效时用 [`FlowBoot`]。
    pub no_passes: std::sync::atomic::AtomicBool,
    /// 一次性的门：下一次 `announce_hold` 读完运行之后停在这里，直到 [`AnnounceGate::release`]（取走即失效）。
    pub announce_gate: Mutex<Option<Arc<AnnounceGate>>>,
    /// 执行器里按名字停住的位置（`exec::gate_point`）：`before_dispatch_lock`（启动前检查之后、取清单锁之前）、
    /// `before_closeout_git`（占住工作区、最后复核运行之前）、`before_finish`（提交之后、写执行 `ok` 之前）。一次性：停过就取走。
    pub gates: Mutex<std::collections::HashMap<String, Arc<AnnounceGate>>>,
    /// 结束了的 pass 数（测试等调度器做完一轮）。
    pub passes: std::sync::atomic::AtomicU64,
}

#[cfg(test)]
mod agent_wait_tests {
    use anycon_protocol::FlowPauseReason;

    use super::*;

    fn info(status: AgentStatus, version: Option<&str>, probed_at_ms: u64) -> AgentInfo {
        serde_json::from_value(serde_json::json!({
            "id": "claude-code@n1", "label": "Claude Code", "driver": "mirror", "enabled": true,
            "status": status, "probed_at_ms": probed_at_ms, "version": version,
        }))
        .unwrap()
    }

    fn wait(kind: AwayKind, baseline: Option<AgentInfo>) -> AgentWait {
        AgentWait {
            agent: "claude-code@n1".into(),
            kind,
            pause: FlowPause {
                reason: FlowPauseReason::AgentUnavailable,
                node: Some("work".into()),
                seq: Some(1),
                resume_at_ms: None,
                detail: Some(kind.as_str().into()),
            },
            baseline,
        }
    }

    #[test]
    fn a_noted_refusal_baseline_is_taken_once_and_dropped_with_the_wait() {
        let f = Flows::default();
        assert_eq!(f.take_refused_baseline("r1"), None);
        let before = info(AgentStatus::Ready, Some("1"), 5);
        f.note_refused_baseline("r1", Some(without_probe_time(&before)));
        assert_eq!(f.take_refused_baseline("r1"), Some(Some(without_probe_time(&before))));
        assert_eq!(f.take_refused_baseline("r1"), None);
        f.note_refused_baseline("r1", None);
        f.set_agent_wait("r1", None);
        assert_eq!(f.take_refused_baseline("r1"), None, "a cleared wait forgets it");
    }

    #[test]
    fn not_ready_and_offline_resume_only_when_the_agent_is_ready_again() {
        for kind in [AwayKind::NotReady, AwayKind::Offline] {
            let w = wait(kind, Some(info(AgentStatus::Error, None, 1)));
            assert!(!w.is_due(Some(&info(AgentStatus::Error, Some("2"), 2))), "{kind:?}: still away");
            assert!(!w.is_due(None), "{kind:?}: not listed");
            assert!(w.is_due(Some(&info(AgentStatus::Ready, None, 3))), "{kind:?}: back");
        }
    }

    #[test]
    fn refused_resumes_on_any_change_except_the_probe_time() {
        let base = info(AgentStatus::Ready, None, 1);
        let w = wait(AwayKind::Refused, Some(without_probe_time(&base)));
        assert!(!w.is_due(Some(&info(AgentStatus::Ready, None, 99))), "only the probe time moved");
        assert!(w.is_due(Some(&info(AgentStatus::Ready, Some("2"), 1))), "another field changed");
        assert!(w.is_due(Some(&info(AgentStatus::Error, None, 1))));
        assert!(w.is_due(None), "the agent is gone");
    }

    #[test]
    fn the_waiting_counter_follows_the_registered_runs_and_keeps_the_first_baseline() {
        let f = Flows::default();
        assert_eq!(f.agent_waiting(), 0);
        let first = wait(AwayKind::Refused, Some(info(AgentStatus::Ready, None, 0)));
        f.set_agent_wait("r1", Some(first.clone()));
        f.set_agent_wait("r2", Some(wait(AwayKind::Offline, None)));
        assert_eq!(f.agent_waiting(), 2);
        // 同一次暂停再登记一次：基线不变
        f.set_agent_wait("r1", Some(wait(AwayKind::Refused, Some(info(AgentStatus::Ready, Some("9"), 0)))));
        assert_eq!(f.agent_wait_of("r1"), Some(first));
        f.set_agent_wait("r1", None);
        f.set_agent_wait("r1", None);
        assert_eq!(f.agent_waiting(), 1);
        f.set_agent_wait("r2", None);
        assert_eq!(f.agent_waiting(), 0);
    }
}

#[cfg(test)]
mod hold_tests {
    use super::*;

    #[test]
    fn starting_a_lane_keeps_definition_order_instead_of_lane_number_order() {
        let flows = Flows::default();
        flows.set_lane_holds(
            "r",
            vec![(Some(3), FlowHold::Judge), (Some(2), FlowHold::Capacity), (None, FlowHold::NodePaused)],
        );
        flows.started_lane("r", Some(3));
        assert_eq!(flows.hold_of("r"), Some(FlowHold::Capacity));
        flows.started_lane("r", Some(2));
        assert_eq!(flows.hold_of("r"), Some(FlowHold::NodePaused));
        flows.started_lane("r", None);
        assert_eq!(flows.hold_of("r"), None);
        assert!(!flows.set_lane_holds("r", Vec::new()));
    }
}
