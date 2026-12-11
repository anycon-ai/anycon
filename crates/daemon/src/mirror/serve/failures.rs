//! 源节点的镜像失败日志，只收稳定的分类和退出码。

use std::collections::{HashMap, HashSet, VecDeque};
use std::time::Duration;

use tokio::time::Instant;

// 首次拉起失败时没有运行记录。保留最近失败的 ID 供重试去重，限制未入库 ID 的内存占用。
const PENDING_LIMIT: usize = 1024;
// 项目节点会反复拉起失败的运行。压住短期重试的刷屏，同时让持续或再次发生的故障可见。
const SPAWN_WARNING_WINDOW: Duration = Duration::from_secs(60 * 60);

type SpawnWarnings = HashMap<&'static str, Instant>;

#[derive(Default)]
pub(super) struct History {
    stored: HashMap<String, SpawnWarnings>,
    pending: VecDeque<Pending>,
}

struct Pending {
    run_id: String,
    requester: String,
    agent: String,
    warnings: SpawnWarnings,
}

impl History {
    pub(super) fn record_spawn_failure(
        &mut self,
        run_id: &str,
        requester: &str,
        agent: &str,
        stored: bool,
        kind: &'static str,
    ) -> bool {
        let warnings = if stored {
            self.promote_pending(run_id, requester, agent);
            self.stored.entry(run_id.into()).or_default()
        } else {
            let warnings = self.take_pending(run_id, requester, agent).unwrap_or_default();
            if self.pending.len() == PENDING_LIMIT {
                self.pending.pop_front();
            }
            self.pending.push_back(Pending {
                run_id: run_id.into(),
                requester: requester.into(),
                agent: agent.into(),
                warnings,
            });
            &mut self.pending.back_mut().expect("pending warning inserted").warnings
        };
        let now = Instant::now();
        if warnings.get(kind).is_some_and(|last| now.duration_since(*last) < SPAWN_WARNING_WINDOW) {
            return false;
        }
        warnings.insert(kind, now);
        true
    }

    pub(super) fn promote_pending(&mut self, run_id: &str, requester: &str, agent: &str) {
        if self.stored.contains_key(run_id) {
            return;
        }
        if let Some(warnings) = self.take_pending(run_id, requester, agent) {
            self.stored.insert(run_id.into(), warnings);
        }
    }

    pub(super) fn forget(&mut self, run_id: &str) {
        self.stored.remove(run_id);
        self.pending.retain(|entry| entry.run_id != run_id);
    }

    pub(super) fn forget_pending(&mut self, run_id: &str, requester: &str) {
        self.pending.retain(|entry| entry.run_id != run_id || entry.requester != requester);
    }

    pub(super) fn revoke(&mut self, requester: &str) {
        self.pending.retain(|entry| entry.requester != requester);
    }

    fn take_pending(&mut self, run_id: &str, requester: &str, agent: &str) -> Option<SpawnWarnings> {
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
pub(super) struct DriverWarnings(HashSet<(Stage, &'static str)>);

impl DriverWarnings {
    pub(super) fn warn(&mut self, run_id: &str, agent: &str, stage: Stage, kind: &'static str, exit_code: Option<i32>) {
        if self.0.insert((stage, kind)) {
            warn(run_id, agent, stage, kind, exit_code);
        }
    }
}

pub(super) fn warn(run_id: &str, agent: &str, stage: Stage, kind: &'static str, exit_code: Option<i32>) {
    tracing::warn!(run_id, agent, stage = stage.as_str(), kind, exit_code, "mirror agent failed");
}
