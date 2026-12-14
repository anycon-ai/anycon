//! 限制来自源节点的状态，统一处理网络应答和库中的旧快照。

use std::sync::Mutex;
use std::time::Duration;

use anycon_protocol::{MirrorChecksStatus, MirrorStatus};
use tokio::sync::{watch, Notify};
use tokio::time::Instant;

use crate::client::{is_invisible_format, sanitize_label};

pub(super) const STATUS_TIMEOUT: Duration = Duration::from_secs(5);
pub(super) const ACTIVE_STATUS_INTERVAL: Duration = Duration::from_secs(60);
pub(super) const STATUS_FALLBACK: Duration = Duration::from_secs(5 * 60);
pub(super) const STATUS_PROBE_AGE: Duration = Duration::from_secs(5);
pub(super) const STATUS_PUSH_INTERVAL: Duration = Duration::from_secs(1);

/// 同一连接的读取都由 monitor 执行，显式探测可以等待进行中的读取。
pub(super) struct Refresh {
    pub(super) requested: Notify,
    read: Mutex<Read>,
    done: watch::Sender<()>,
    probe_age: Duration,
}

struct Read {
    last: Option<Instant>,
    pending: bool,
}

impl Refresh {
    pub(super) fn new(last: Option<Instant>, probe_age: Duration) -> Self {
        Self {
            requested: Notify::new(),
            read: Mutex::new(Read { last, pending: false }),
            done: watch::channel(()).0,
            probe_age,
        }
    }

    pub(super) fn begin(&self) {
        *self.read.lock().unwrap() = Read { last: Some(Instant::now()), pending: true };
    }

    pub(super) fn complete(&self) {
        let mut read = self.read.lock().unwrap();
        read.pending = false;
        self.done.send_replace(());
    }

    pub(super) async fn if_stale(&self) {
        let mut done = {
            let mut read = self.read.lock().unwrap();
            if !read.pending {
                if read.last.is_some_and(|at| at.elapsed() <= self.probe_age) {
                    return;
                }
                read.pending = true;
                self.requested.notify_one();
            }
            self.done.subscribe()
        };
        let _ = tokio::time::timeout(STATUS_TIMEOUT, done.changed()).await;
    }
}

pub(super) fn refresh_on(error: &crate::mirror::source::SourceError) -> bool {
    use crate::mirror::source::{Refusal, SourceError};
    matches!(
        error,
        SourceError::Rejected(
            Refusal::OutOfScope
                | Refusal::Paused
                | Refusal::Budget
                | Refusal::NoCapacity
                | Refusal::SourceOff
                | Refusal::AgentNotReady
                | Refusal::NoReviewer
        )
    )
}

const MAX_STATUS_BYTES: usize = 256 * 1024;

pub(super) fn clean(mut status: MirrorStatus, fallback: &str) -> Option<MirrorStatus> {
    status.name = sanitize_label(&status.name, 64, &sanitize_label(fallback, 64, ""));
    status.agents.retain(|agent| crate::mirror::valid_agent_id(&agent.id));
    status.agents.truncate(32);
    for agent in &mut status.agents {
        agent.label = sanitize_label(&agent.label, 64, "Agent");
        clean_text(&mut agent.version, 64);
        if let Some(issue) = &mut agent.issue {
            issue.code = issue.code.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '_').take(64).collect();
            issue.message = sanitize_label(&issue.message, 256, "");
        }
        agent.models.retain(|model| printable_id(&model.id));
        agent.models.truncate(64);
        for model in &mut agent.models {
            model.id.truncate(model.id.floor_char_boundary(128));
            model.label = sanitize_label(&model.label, 256, "");
            clean_text(&mut model.description, 256);
            model.tags.truncate(16);
            for tag in &mut model.tags {
                *tag = sanitize_label(tag, 64, "");
            }
            if let Some(thinking) = &mut model.thinking {
                thinking.default = thinking.default.take().filter(|id| printable_id(id));
                if let Some(default) = &mut thinking.default {
                    truncate_chars(default, 64);
                }
                thinking.options.retain(|option| printable_id(&option.id));
                thinking.options.truncate(16);
                for option in &mut thinking.options {
                    truncate_chars(&mut option.id, 64);
                    option.label = sanitize_label(&option.label, 64, "");
                    clean_text(&mut option.description, 256);
                }
            }
        }
    }
    if let Some(checks) = &mut status.checks {
        clean_checks(checks);
    }
    let bytes = serde_json::to_vec(&status).ok()?.len();
    if bytes > MAX_STATUS_BYTES {
        tracing::warn!(length = bytes, "mirror status exceeds the size limit");
        return None;
    }
    Some(status)
}

/// 范围里至多的项目数和每个项目的检查数（§ 30.22）。
const MAX_CHECK_PROJECTS: usize = 20;
const MAX_CHECK_NAMES: usize = 20;
/// 项目名要原样发回源节点，不能改写：不合格的整个丢掉。
const MAX_PROJECT_BYTES: usize = 255;

fn clean_checks(checks: &mut MirrorChecksStatus) {
    checks
        .projects
        .retain(|p| !p.project.is_empty() && p.project.len() <= MAX_PROJECT_BYTES && printable_id(&p.project));
    checks.projects.truncate(MAX_CHECK_PROJECTS);
    for project in &mut checks.projects {
        project.names.retain(|name| crate::flows::validate::check_name(name));
        project.names.truncate(MAX_CHECK_NAMES);
        let names = &project.names;
        project.defined.retain(|name| names.contains(name));
        project.defined.truncate(MAX_CHECK_NAMES);
    }
    checks.max = checks.max.clamp(1, 4);
    checks.remaining = checks.remaining.min(1000);
}

fn printable_id(id: &str) -> bool {
    use unicode_general_category::{get_general_category, GeneralCategory};
    id.chars()
        .all(|c| !c.is_control() && !is_invisible_format(c) && get_general_category(c) != GeneralCategory::Unassigned)
}

fn clean_text(text: &mut Option<String>, limit: usize) {
    if let Some(text) = text {
        *text = sanitize_label(text, limit, "");
    }
}

fn truncate_chars(text: &mut String, limit: usize) {
    if let Some((end, _)) = text.char_indices().nth(limit) {
        text.truncate(end);
    }
}

pub(super) fn view_changed(old: Option<&MirrorStatus>, new: &MirrorStatus) -> bool {
    // 和轮数一样，今天还剩几次检查不算视图变化
    let checks = |s: &MirrorStatus| s.checks.as_ref().map(|c| (c.projects.clone(), c.max));
    old.is_none_or(|old| {
        old.name != new.name
            || old.enabled != new.enabled
            || old.paused != new.paused
            || old.agents != new.agents
            || checks(old) != checks(new)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use anycon_protocol::{AgentStatus, Choice, MirrorAgent, MirrorAgentIssue, ModelInfo, ThinkingOptions};

    fn agent(id: &str) -> MirrorAgent {
        MirrorAgent {
            id: id.into(),
            label: " \u{202e}Agent\n ".into(),
            version: Some(format!("\x1b{}", "版".repeat(70))),
            status: AgentStatus::Ready,
            issue: Some(MirrorAgentIssue { code: "_-☃".repeat(70), message: format!("\n{}", "错".repeat(260)) }),
            models: vec![],
            allow_custom_model: false,
            reviewer: false,
        }
    }

    fn status(agents: Vec<MirrorAgent>) -> MirrorStatus {
        MirrorStatus {
            name: "\u{200b}".into(),
            enabled: true,
            paused: false,
            agents,
            remaining_runs: 1,
            remaining_turns: 8,
            checks: None,
        }
    }

    fn model() -> ModelInfo {
        ModelInfo {
            id: "模".repeat(50),
            label: format!("\x1b{}", "名".repeat(300)),
            description: Some(format!("\u{202e}{}", "述".repeat(300))),
            default: true,
            thinking: None,
            tags: vec!["\u{200b}tag".into(); 20],
        }
    }

    #[test]
    fn mirror_status_bounds_and_sanitizes_display_fields() {
        let mut first = agent("mock");
        first.models = vec![model(); 70];
        first.models[0].thinking = Some(ThinkingOptions {
            default: Some("级".repeat(65)),
            options: vec![
                Choice {
                    id: "级".repeat(65),
                    label: format!("\x1b{}", "高".repeat(70)),
                    description: Some("\u{202e}description".into()),
                };
                20
            ],
        });
        let agents = [agent("not@valid"), first].into_iter().chain((0..40).map(|i| agent(&format!("mock-{i}"))));
        let cleaned = clean(status(agents.collect()), "Source").unwrap();
        assert_eq!(cleaned.name, "Source");
        assert_eq!(cleaned.agents.len(), 32);
        let first = &cleaned.agents[0];
        assert_eq!(first.id, "mock");
        assert_eq!(first.label, "Agent");
        assert_eq!(first.version.as_deref().unwrap(), "版".repeat(64));
        let issue = first.issue.as_ref().unwrap();
        assert_eq!(issue.code, "_".repeat(64));
        assert_eq!(issue.message, "错".repeat(256));
        assert_eq!(first.models.len(), 64);
        let model = &first.models[0];
        assert_eq!(model.id, "模".repeat(42));
        assert_eq!(model.label, "名".repeat(256));
        assert_eq!(model.description.as_deref().unwrap(), "述".repeat(256));
        assert_eq!(model.tags, vec!["tag"; 16]);
        let thinking = model.thinking.as_ref().unwrap();
        assert_eq!(thinking.options.len(), 16);
        assert_eq!(thinking.default.as_deref().unwrap(), "级".repeat(64));
        let option = &thinking.options[0];
        assert_eq!(option.id, "级".repeat(64));
        assert_eq!(option.label, "高".repeat(64));
        assert_eq!(option.description.as_deref(), Some("description"));
    }

    #[test]
    fn mirror_status_discards_nonprintable_identifiers() {
        for bad in ["\x1b[31mred\x1b[0m", "line\nbreak", "zero\u{200b}width", "\u{2028}", "\u{0378}"] {
            let mut first = agent("mock");
            let mut good = ModelInfo { id: "模型".into(), ..model() };
            good.thinking = Some(ThinkingOptions {
                default: Some(bad.into()),
                options: vec![
                    Choice { id: bad.into(), label: "Bad".into(), description: None },
                    Choice { id: "高".into(), label: "High".into(), description: None },
                ],
            });
            first.models = vec![ModelInfo { id: bad.into(), ..model() }, good];
            let cleaned = clean(status(vec![first]), "Source").unwrap();
            let [model] = cleaned.agents[0].models.as_slice() else {
                panic!("expected only the printable model for {bad:?}");
            };
            assert_eq!(model.id, "模型");
            let thinking = model.thinking.as_ref().unwrap();
            assert_eq!(thinking.default, None);
            assert_eq!(thinking.options.iter().map(|o| o.id.as_str()).collect::<Vec<_>>(), ["高"]);
        }
    }

    #[test]
    fn mirror_status_discards_an_oversize_snapshot_and_ignores_budget_in_view_comparison() {
        let mut first = agent("mock");
        first.models = vec![model(); 64];
        assert!(clean(status(vec![first; 32]), "Source").is_none());
        let old = status(vec![agent("mock")]);
        let mut new = old.clone();
        new.remaining_turns -= 1;
        new.remaining_runs -= 1;
        assert!(!view_changed(Some(&old), &new));
        new.paused = true;
        assert!(view_changed(Some(&old), &new));
    }
}
