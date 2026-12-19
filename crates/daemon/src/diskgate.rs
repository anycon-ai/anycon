//! 盘闸：短文件操作在阻塞池执行，超时后隔离该位置，等所有卡住的调用返回再通知恢复。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
#[cfg(any(test, feature = "testing"))]
use std::sync::atomic::AtomicU64;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anycon_protocol::{ErrorCode, RpcError};
use tokio::sync::broadcast;

pub const DISK_OP_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, thiserror::Error)]
pub enum DiskError {
    #[error("Directory {} is not responding; please check the disk", .0.display())]
    NotResponding(PathBuf),
    #[error("Disk operation in {} failed: {message}; please check the disk", path.display())]
    Failed { path: PathBuf, message: String },
}

impl From<DiskError> for RpcError {
    fn from(error: DiskError) -> Self {
        let code = match error {
            DiskError::NotResponding(_) => ErrorCode::Busy,
            DiskError::Failed { .. } => ErrorCode::Internal,
        };
        let mut rpc = RpcError::new(code, error.to_string());
        if code == ErrorCode::Busy {
            if let Some(data) = rpc.data.as_mut() {
                data.reason = Some("disk_not_responding".into());
            }
        }
        rpc
    }
}

#[derive(Debug, Clone)]
pub enum DiskEvent {
    Down(PathBuf),
    Recovered(PathBuf),
}

struct Inner {
    stuck: Mutex<HashMap<PathBuf, usize>>,
    events: broadcast::Sender<DiskEvent>,
    #[cfg(any(test, feature = "testing"))]
    timeout_ms: AtomicU64,
    #[cfg(any(test, feature = "testing"))]
    hangs: Mutex<Vec<(PathBuf, Arc<Hang>)>>,
}

pub struct DiskGate {
    inner: Arc<Inner>,
}

impl Default for DiskGate {
    fn default() -> Self {
        let (events, _) = broadcast::channel(256);
        Self {
            inner: Arc::new(Inner {
                stuck: Mutex::new(HashMap::new()),
                events,
                #[cfg(any(test, feature = "testing"))]
                timeout_ms: AtomicU64::new(DISK_OP_TIMEOUT.as_millis() as u64),
                #[cfg(any(test, feature = "testing"))]
                hangs: Mutex::new(Vec::new()),
            }),
        }
    }
}

const RUNNING: u8 = 0;
const FINISHED: u8 = 1;
const TIMED_OUT: u8 = 2;

/// 即使操作 panic 也完成记账；超时方先持有计数锁，再 CAS，避免先减后加。
struct Completion {
    inner: Arc<Inner>,
    loc: PathBuf,
    state: Arc<AtomicU8>,
}

impl Drop for Completion {
    fn drop(&mut self) {
        if self.state.swap(FINISHED, Ordering::AcqRel) == TIMED_OUT {
            let mut counts = self.inner.stuck.lock().unwrap();
            let count = counts.get_mut(&self.loc).expect("timed out operation is counted");
            *count -= 1;
            if *count == 0 {
                counts.remove(&self.loc);
                let _ = self.inner.events.send(DiskEvent::Recovered(self.loc.clone()));
            }
        }
    }
}

impl DiskGate {
    pub fn subscribe(&self) -> broadcast::Receiver<DiskEvent> {
        self.inner.events.subscribe()
    }

    pub fn down_at(&self, path: &Path) -> Option<PathBuf> {
        self.inner.stuck.lock().unwrap().keys().filter(|loc| path.starts_with(loc)).min().cloned()
    }

    pub fn is_down(&self, path: &Path) -> bool {
        self.down_at(path).is_some()
    }

    /// 根恢复之前，它里面其它已知卡住的位置也必须先返回。
    pub fn affects(&self, path: &Path) -> bool {
        self.inner.stuck.lock().unwrap().keys().any(|loc| path.starts_with(loc) || loc.starts_with(path))
    }

    pub fn check(&self, path: &Path) -> Result<(), DiskError> {
        match self.down_at(path) {
            Some(loc) => Err(DiskError::NotResponding(loc)),
            None => Ok(()),
        }
    }

    pub async fn run<T, F>(&self, loc: &Path, f: F) -> Result<T, DiskError>
    where
        T: Send + 'static,
        F: FnOnce() -> T + Send + 'static,
    {
        self.check(loc)?;
        let deadline = tokio::time::Instant::now() + self.operation_timeout(loc);
        let state = Arc::new(AtomicU8::new(RUNNING));
        let completion = Completion { inner: self.inner.clone(), loc: loc.to_path_buf(), state: state.clone() };
        let mut task = tokio::task::spawn_blocking(move || {
            let completion = completion;
            let check = || {
                if completion.state.load(Ordering::Acquire) == TIMED_OUT
                    || completion.inner.stuck.lock().unwrap().keys().any(|p| completion.loc.starts_with(p))
                {
                    Err(DiskError::NotResponding(completion.loc.clone()))
                } else {
                    Ok(())
                }
            };
            check()?;
            #[cfg(any(test, feature = "testing"))]
            wait_for_hangs(&completion.inner, &completion.loc, true);
            check()?;
            Ok(f())
        });
        let (tx, rx) = tokio::sync::oneshot::channel();
        let inner = self.inner.clone();
        let location = loc.to_path_buf();
        // 计时和记账独立于请求的生命周期；请求取消后仍然持有阻塞任务，直到它结束或超时。
        tokio::spawn(async move {
            let result = match tokio::time::timeout_at(deadline, &mut task).await {
                Ok(result) => result,
                Err(_) => {
                    let timed_out = {
                        let mut counts = inner.stuck.lock().unwrap();
                        if state.compare_exchange(RUNNING, TIMED_OUT, Ordering::AcqRel, Ordering::Acquire).is_ok() {
                            *counts.entry(location.clone()).or_default() += 1;
                            let _ = inner.events.send(DiskEvent::Down(location.clone()));
                            true
                        } else {
                            false
                        }
                    };
                    if timed_out {
                        let _ = tx.send(Err(DiskError::NotResponding(location)));
                        return;
                    }
                    task.await
                }
            };
            let result =
                result.map_err(|e| DiskError::Failed { path: location, message: e.to_string() }).and_then(|r| r);
            let _ = tx.send(result);
        });
        rx.await.unwrap_or_else(|e| Err(DiskError::Failed { path: loc.to_path_buf(), message: e.to_string() }))
    }

    /// 长操作和目录浏览只限制等待时间，不改变盘的位置状态。
    pub async fn run_untracked<T, F>(&self, loc: &Path, timeout: Duration, f: F) -> Result<T, DiskError>
    where
        T: Send + 'static,
        F: FnOnce() -> T + Send + 'static,
    {
        self.check(loc)?;
        let timeout = self.untracked_timeout(loc, timeout);
        let deadline = tokio::time::Instant::now() + timeout;
        let inner = self.inner.clone();
        let location = loc.to_path_buf();
        let task = tokio::task::spawn_blocking(move || {
            if tokio::time::Instant::now() >= deadline
                || inner.stuck.lock().unwrap().keys().any(|p| location.starts_with(p))
            {
                return Err(DiskError::NotResponding(location));
            }
            #[cfg(any(test, feature = "testing"))]
            wait_for_hangs(&inner, &location, false);
            if tokio::time::Instant::now() >= deadline
                || inner.stuck.lock().unwrap().keys().any(|p| location.starts_with(p))
            {
                return Err(DiskError::NotResponding(location));
            }
            Ok(f())
        });
        tokio::time::timeout_at(deadline, task)
            .await
            .map_err(|_| DiskError::NotResponding(loc.to_path_buf()))?
            .map_err(|e| DiskError::Failed { path: loc.to_path_buf(), message: e.to_string() })?
    }

    pub(crate) fn untracked_timeout(&self, _loc: &Path, timeout: Duration) -> Duration {
        #[cfg(any(test, feature = "testing"))]
        if self.has_hang(_loc, false) {
            return Duration::from_millis(self.inner.timeout_ms.load(Ordering::Relaxed));
        }
        timeout
    }

    #[cfg(any(test, feature = "testing"))]
    fn has_hang(&self, loc: &Path, gated: bool) -> bool {
        self.inner
            .hangs
            .lock()
            .unwrap()
            .iter()
            .any(|(prefix, hang)| loc.starts_with(prefix) && (!gated || hang.gated) && !*hang.released.lock().unwrap())
    }

    fn operation_timeout(&self, _loc: &Path) -> Duration {
        #[cfg(any(test, feature = "testing"))]
        if self.has_hang(_loc, true) {
            return Duration::from_millis(self.inner.timeout_ms.load(Ordering::Relaxed));
        }
        DISK_OP_TIMEOUT
    }

    #[cfg(any(test, feature = "testing"))]
    pub fn set_timeout_for_test(&self, timeout: Duration) {
        self.inner.timeout_ms.store(timeout.as_millis() as u64, Ordering::Relaxed);
    }

    #[cfg(any(test, feature = "testing"))]
    pub fn stuck_count_for_test(&self, loc: &Path) -> usize {
        self.inner.stuck.lock().unwrap().get(loc).copied().unwrap_or(0)
    }

    #[cfg(any(test, feature = "testing"))]
    pub fn hang_for_test(&self, prefix: &Path) -> HangGuard {
        self.inject_hang(prefix, true)
    }

    #[cfg(any(test, feature = "testing"))]
    pub fn hang_untracked_for_test(&self, prefix: &Path) -> HangGuard {
        self.inject_hang(prefix, false)
    }

    #[cfg(any(test, feature = "testing"))]
    pub(crate) fn wait_untracked_for_test(&self, loc: &Path) {
        wait_for_hangs(&self.inner, loc, false);
    }

    #[cfg(any(test, feature = "testing"))]
    fn inject_hang(&self, prefix: &Path, gated: bool) -> HangGuard {
        let hang = Arc::new(Hang {
            released: Mutex::new(false),
            wake: std::sync::Condvar::new(),
            gated,
            entered: std::sync::atomic::AtomicUsize::new(0),
        });
        self.inner.hangs.lock().unwrap().push((prefix.to_path_buf(), hang.clone()));
        HangGuard { hang }
    }
}

#[cfg(any(test, feature = "testing"))]
fn wait_for_hangs(inner: &Inner, loc: &Path, gated: bool) {
    let hangs: Vec<_> = inner
        .hangs
        .lock()
        .unwrap()
        .iter()
        .filter(|(p, h)| loc.starts_with(p) && (!gated || h.gated))
        .map(|(_, h)| h.clone())
        .collect();
    for hang in hangs {
        let mut released = hang.released.lock().unwrap();
        if !*released {
            hang.entered.fetch_add(1, Ordering::Relaxed);
        }
        while !*released {
            released = hang.wake.wait(released).unwrap();
        }
    }
}

#[cfg(any(test, feature = "testing"))]
struct Hang {
    gated: bool,
    entered: std::sync::atomic::AtomicUsize,
    released: Mutex<bool>,
    wake: std::sync::Condvar,
}

/// drop 释放所有命中该注入器的阻塞操作，避免失败的测试留下阻塞线程。
#[cfg(any(test, feature = "testing"))]
pub struct HangGuard {
    hang: Arc<Hang>,
}

#[cfg(any(test, feature = "testing"))]
impl HangGuard {
    pub fn entered_for_test(&self) -> usize {
        self.hang.entered.load(Ordering::Relaxed)
    }
}

#[cfg(any(test, feature = "testing"))]
impl Drop for HangGuard {
    fn drop(&mut self) {
        *self.hang.released.lock().unwrap() = true;
        self.hang.wake.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    #[tokio::test]
    async fn timeout_is_counted_fast_failure_respects_path_components_and_release_notifies() {
        let gate = DiskGate::default();
        gate.set_timeout_for_test(Duration::from_millis(20));
        let path = Path::new("/a/ws");
        let hang = gate.hang_for_test(path);
        let mut events = gate.subscribe();
        assert!(matches!(gate.run(path, || 42).await, Err(DiskError::NotResponding(_))));
        assert_eq!(gate.stuck_count_for_test(path), 1);
        assert!(gate.is_down(Path::new("/a/ws/project")));
        assert!(!gate.is_down(Path::new("/a/ws2")));
        let calls = Arc::new(AtomicUsize::new(0));
        for _ in 0..10 {
            let calls = calls.clone();
            assert!(gate.run(&path.join("project"), move || calls.fetch_add(1, Ordering::Relaxed)).await.is_err());
        }
        assert_eq!(calls.load(Ordering::Relaxed), 0);
        assert_eq!(gate.run(Path::new("/a/ws2"), || 7).await.unwrap(), 7);
        assert!(matches!(events.recv().await.unwrap(), DiskEvent::Down(loc) if loc == path));
        drop(hang);
        assert!(
            matches!(tokio::time::timeout(Duration::from_secs(1), events.recv()).await.unwrap().unwrap(), DiskEvent::Recovered(loc) if loc == path)
        );
        assert_eq!(gate.stuck_count_for_test(path), 0);
        assert_eq!(gate.run(path, || 42).await.unwrap(), 42);
    }

    #[tokio::test(start_paused = true)]
    async fn every_inflight_timeout_must_finish_before_recovery() {
        let gate = Arc::new(DiskGate::default());
        gate.set_timeout_for_test(Duration::from_millis(40));
        let path = Path::new("/multiple");
        let (a_tx, a_rx) = std::sync::mpsc::channel();
        let (b_tx, b_rx) = std::sync::mpsc::channel();
        let (started_tx, mut started_rx) = tokio::sync::mpsc::unbounded_channel();
        let mut tasks = Vec::new();
        for rx in [a_rx, b_rx] {
            let gate = gate.clone();
            let tx = started_tx.clone();
            tasks.push(tokio::spawn(async move {
                gate.run(path, move || {
                    tx.send(()).unwrap();
                    rx.recv().unwrap();
                })
                .await
            }));
        }
        for _ in 0..2 {
            loop {
                match started_rx.try_recv() {
                    Ok(()) => break,
                    Err(tokio::sync::mpsc::error::TryRecvError::Empty) => tokio::task::yield_now().await,
                    Err(error) => panic!("blocking operation never started: {error}"),
                }
            }
        }
        tokio::time::advance(DISK_OP_TIMEOUT).await;
        tokio::time::resume();
        for task in tasks {
            assert!(task.await.unwrap().is_err());
        }
        assert_eq!(gate.stuck_count_for_test(path), 2);
        let mut events = gate.subscribe();
        a_tx.send(()).unwrap();
        tokio::time::timeout(Duration::from_secs(1), async {
            while gate.stuck_count_for_test(path) != 1 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert!(events.try_recv().is_err());
        b_tx.send(()).unwrap();
        assert!(matches!(
            tokio::time::timeout(Duration::from_secs(1), events.recv()).await.unwrap().unwrap(),
            DiskEvent::Recovered(_)
        ));
    }

    #[tokio::test]
    async fn panic_is_an_error_and_does_not_mark_the_disk_down() {
        let gate = DiskGate::default();
        let path = Path::new("/panic");
        let error = gate.run(path, || panic!("operation panicked")).await.unwrap_err();
        assert!(matches!(error, DiskError::Failed { .. }));
        let rpc: RpcError = error.into();
        assert_eq!(rpc.stable_code(), Some(ErrorCode::Internal));
        assert!(rpc.data.as_ref().is_none_or(|data| data.reason.is_none()));
        assert!(!gate.is_down(path));
        let rpc: RpcError = DiskError::NotResponding(path.into()).into();
        assert_eq!(rpc.stable_code(), Some(ErrorCode::Busy));
        assert_eq!(rpc.data.unwrap().reason.as_deref(), Some("disk_not_responding"));
    }

    #[test]
    fn cancellation_keeps_accounting_and_expired_queued_work_never_runs() {
        let runtime =
            tokio::runtime::Builder::new_current_thread().enable_all().max_blocking_threads(1).build().unwrap();
        runtime.block_on(async {
            let gate = DiskGate::default();
            let path = Path::new("/cancelled");
            gate.set_timeout_for_test(Duration::from_millis(40));
            let _hang = gate.hang_for_test(path);
            let (release, wait) = std::sync::mpsc::channel();
            let (started, ready) = tokio::sync::oneshot::channel();
            let blocker = tokio::task::spawn_blocking(move || {
                let _ = started.send(());
                let _ = wait.recv();
            });
            ready.await.unwrap();
            let calls = Arc::new(AtomicUsize::new(0));
            let count = calls.clone();
            let mut events = gate.subscribe();
            let mut pending = Box::pin(gate.run(path, move || {
                count.fetch_add(1, Ordering::Relaxed);
            }));
            assert!(futures::poll!(&mut pending).is_pending());
            drop(pending);
            assert!(matches!(
                tokio::time::timeout(Duration::from_secs(3), events.recv()).await.unwrap().unwrap(),
                DiskEvent::Down(_)
            ));
            assert_eq!(gate.stuck_count_for_test(path), 1);
            release.send(()).unwrap();
            blocker.await.unwrap();
            assert!(matches!(
                tokio::time::timeout(Duration::from_secs(3), events.recv()).await.unwrap().unwrap(),
                DiskEvent::Recovered(_)
            ));
            assert_eq!(calls.load(Ordering::Relaxed), 0);
            assert!(!gate.is_down(path));
        });
    }

    #[tokio::test]
    async fn shortened_timeouts_only_apply_to_injected_locations() {
        let gate = DiskGate::default();
        gate.set_timeout_for_test(Duration::from_millis(1));
        let _hang = gate.hang_for_test(Path::new("/hung"));
        assert_eq!(
            gate.run(Path::new("/healthy"), || {
                std::thread::sleep(Duration::from_millis(30));
                7
            })
            .await
            .unwrap(),
            7
        );
    }

    #[tokio::test]
    async fn untracked_timeouts_do_not_mark_a_location_down() {
        let gate = DiskGate::default();
        gate.set_timeout_for_test(Duration::from_millis(20));
        let path = Path::new("/browse");
        let _hang = gate.hang_for_test(path);
        assert!(gate.run_untracked(path, DISK_OP_TIMEOUT, || ()).await.is_err());
        assert!(!gate.is_down(path));
    }

    #[tokio::test(start_paused = true)]
    async fn completion_at_the_deadline_does_not_leave_a_false_stuck_count() {
        let gate = Arc::new(DiskGate::default());
        let path = Path::new("/boundary");
        let (release, wait) = std::sync::mpsc::channel();
        let (started, mut ready) = tokio::sync::oneshot::channel();
        let this = gate.clone();
        let task = tokio::spawn(async move {
            this.run(path, move || {
                started.send(()).unwrap();
                wait.recv().unwrap();
                1
            })
            .await
        });
        loop {
            match ready.try_recv() {
                Ok(()) => break,
                Err(tokio::sync::oneshot::error::TryRecvError::Empty) => tokio::task::yield_now().await,
                Err(error) => panic!("blocking operation never started: {error}"),
            }
        }
        // 同一逻辑时刻释放并推进截止时间；两种调度顺序都允许，但最终不能留下计数。
        release.send(()).unwrap();
        tokio::time::advance(DISK_OP_TIMEOUT).await;
        tokio::time::resume();
        let _ = task.await.unwrap();
        // 用另一个阻塞任务让运行时有机会接收前一个任务的完成通知。
        tokio::task::spawn_blocking(|| {}).await.unwrap();
        tokio::time::timeout(Duration::from_secs(1), async {
            while gate.is_down(path) {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert_eq!(gate.stuck_count_for_test(path), 0);
        assert_eq!(gate.run(path, || 2).await.unwrap(), 2);
    }
}
