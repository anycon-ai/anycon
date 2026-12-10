//! 源节点的镜像失败日志，只收稳定的分类和退出码。

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex};

// 首次拉起失败时没有运行记录。保留最近失败的 ID 供重试去重，限制未入库 ID 的内存占用。
const PENDING_LIMIT: usize = 1024;

#[derive(Default)]
pub(super) struct History {
    stored: HashMap<String, Arc<Warnings>>,
    pending: VecDeque<Pending>,
}

struct Pending {
    run_id: String,
    requester: String,
    agent: String,
    warnings: Arc<Warnings>,
}

impl History {
    pub(super) fn for_spawn_failure(&mut self, run_id: &str, requester: &str, agent: &str) -> Arc<Warnings> {
        if let Some(warnings) = self.stored.get(run_id) {
            return warnings.clone();
        }
        let warnings = self.take_pending(run_id, requester, agent).unwrap_or_default();
        if self.pending.len() == PENDING_LIMIT {
            self.pending.pop_front();
        }
        self.pending.push_back(Pending {
            run_id: run_id.into(),
            requester: requester.into(),
            agent: agent.into(),
            warnings: warnings.clone(),
        });
        warnings
    }

    pub(super) fn for_started_run(&mut self, run_id: &str, requester: &str, agent: &str) -> Arc<Warnings> {
        if let Some(warnings) = self.stored.get(run_id) {
            return warnings.clone();
        }
        let warnings = self.take_pending(run_id, requester, agent).unwrap_or_default();
        self.stored.insert(run_id.into(), warnings.clone());
        warnings
    }

    pub(super) fn forget(&mut self, run_id: &str) {
        self.stored.remove(run_id);
        self.pending.retain(|entry| entry.run_id != run_id);
    }

    fn take_pending(&mut self, run_id: &str, requester: &str, agent: &str) -> Option<Arc<Warnings>> {
        let index = self
            .pending
            .iter()
            .position(|entry| entry.run_id == run_id && entry.requester == requester && entry.agent == agent)?;
        self.pending.remove(index).map(|entry| entry.warnings)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Stage {
    Spawn,
    Send,
    Exit,
}

impl Stage {
    fn as_str(self) -> &'static str {
        match self {
            Self::Spawn => "spawn",
            Self::Send => "send",
            Self::Exit => "exit",
        }
    }
}

#[derive(Default)]
pub(super) struct Warnings(Mutex<HashSet<(Stage, &'static str)>>);

impl Warnings {
    pub(super) fn warn(&self, run_id: &str, agent: &str, stage: Stage, kind: &'static str, exit_code: Option<i32>) {
        if self.0.lock().unwrap().insert((stage, kind)) {
            tracing::warn!(run_id, agent, stage = stage.as_str(), kind, exit_code, "mirror agent failed");
        }
    }
}
