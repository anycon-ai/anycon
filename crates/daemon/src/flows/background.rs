//! 命令和判断调用的内存交接（§ 30.7）。清单锁内提交执行后登记，取消提交后摘掉。
//! 后台任务只交结果、叫醒调度器。直到收尾写成功才丢结果，git 暂停、库写失败都能重试。

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};

use serde_json::Value;
use tokio::sync::watch;

use crate::daemon::Ctx;

pub(super) struct Completion {
    pub outputs: Result<BTreeMap<String, Value>, &'static str>,
    /// 只含 § 30.13 允许的元数据，绝不从输出对象复制。
    pub audit: Value,
}

struct Task {
    result: watch::Receiver<Option<Arc<Completion>>>,
}

#[derive(Default)]
pub(crate) struct Tasks {
    tasks: Mutex<HashMap<(String, u64), Task>>,
    // 取消时不在清单锁内等进程；关停时连已摘下、还没清理完的命令也等。
    checks: watch::Sender<()>,
}

pub(super) enum State {
    Running,
    Finished(Arc<Completion>),
    Interrupted,
}

impl Tasks {
    pub(super) fn start(
        &self,
        c: &Arc<Ctx>,
        run: &str,
        seq: u64,
        check: bool,
        work: impl std::future::Future<Output = Completion> + Send + 'static,
    ) {
        let (tx, result) = watch::channel(None);
        self.tasks.lock().unwrap().insert((run.into(), seq), Task { result });
        let mut shutdown = c.shutdown_tx.subscribe();
        let tracked = check.then(|| self.checks.subscribe());
        let sessions = c.sessions.clone();
        let run = run.to_owned();
        tokio::spawn(async move {
            let _tracked = tracked;
            // 判断调用由服务负责关停，取消运行只丢结果。命令的 future 析构时适配器会杀整个进程树。
            let done = if check {
                tokio::select! {
                    biased;
                    _ = shutdown.wait_for(|v| *v) => return,
                    _ = tx.closed() => return,
                    done = work => done,
                }
            } else {
                work.await
            };
            if tx.send(Some(Arc::new(done))).is_ok() {
                sessions.flow_signal().wake(&run);
            }
        });
    }

    pub(super) fn state(&self, run: &str, seq: u64) -> State {
        let tasks = self.tasks.lock().unwrap();
        let Some(task) = tasks.get(&(run.to_string(), seq)) else { return State::Interrupted };
        let closed = task.result.has_changed().is_err();
        let result = task.result.borrow().clone();
        match result {
            Some(done) => State::Finished(done),
            None if closed => State::Interrupted,
            None => State::Running,
        }
    }

    pub(super) fn remove(&self, run: &str, seq: u64) {
        self.tasks.lock().unwrap().remove(&(run.to_string(), seq));
    }

    pub(super) fn remove_run(&self, run: &str) {
        self.tasks.lock().unwrap().retain(|(r, _), _| r != run);
    }

    pub(crate) async fn wait_checks(&self) {
        self.checks.closed().await;
    }
}
