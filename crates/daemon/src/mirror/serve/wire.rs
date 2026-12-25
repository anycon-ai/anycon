//! 把 adapter 事件转换为源节点的线上事件，保留驱动需要处理的轮次边界和续接句柄。

use std::collections::HashSet;

use anycon_agent_api::{AdapterError, AgentEvent, ResumeHandle};
use anycon_protocol::{AgentInputKind, Event, MirrorEvent, ToolCategory, TurnDoneReason, Usage};

const RESERVED_ID: &str = "anycon_ws_";

pub(super) enum Output {
    Notice(Box<MirrorEvent>),
    Resume(ResumeHandle),
    Start,
    Done(TurnDoneReason, Option<Usage>),
    Exit { code: Option<i32>, error: Option<&'static str> },
    Ignore,
}

impl Output {
    fn notice(event: MirrorEvent) -> Self {
        Self::Notice(Box::new(event))
    }
}

#[derive(Default)]
pub(super) struct Events {
    tools: HashSet<String>,
    workspace_tools: HashSet<String>,
}

impl Events {
    pub(super) fn new(workspace_tools: HashSet<String>) -> Self {
        Self { workspace_tools, ..Self::default() }
    }

    pub(super) fn translate(&mut self, event: AgentEvent) -> Output {
        match event {
            AgentEvent::Event(Event::TurnDone { reason, usage, .. }) => Output::Done(reason, usage),
            AgentEvent::Event(event) => {
                if self.session_event(&event) {
                    Output::notice(MirrorEvent::Session { event })
                } else {
                    Output::Ignore
                }
            }
            AgentEvent::Permission(p) => Output::notice(MirrorEvent::Permission {
                request_id: p.request_id,
                kind: p.kind,
                title: p.title,
                detail: p.detail,
                options: p.options,
                expires_in_ms: p.expires_in.map(|d| d.as_millis() as u64),
            }),
            AgentEvent::PermissionWithdrawn { request_id } => {
                Output::notice(MirrorEvent::PermissionWithdrawn { request_id })
            }
            AgentEvent::Title(title) => Output::notice(MirrorEvent::Title { title }),
            AgentEvent::Background { tasks } => Output::notice(MirrorEvent::Background { tasks }),
            AgentEvent::Started { resume } | AgentEvent::ResumeUpdated { resume } => Output::Resume(resume),
            AgentEvent::TurnStarted => Output::Start,
            AgentEvent::Exited { code, error } => {
                Output::Exit { code, error: error.map(|_| "Mirror agent exited with an error") }
            }
            AgentEvent::Disconnected { .. } => Output::Exit { code: None, error: Some("Mirror agent disconnected") },
            AgentEvent::RewindPoint { .. }
            | AgentEvent::RewindApplied { .. }
            | AgentEvent::InterjectionRead { .. }
            | AgentEvent::OpeningPromptRejected { .. }
            | AgentEvent::ForkSourceReused { .. } => Output::Ignore,
        }
    }

    fn session_event(&mut self, event: &Event) -> bool {
        match event {
            Event::ToolCall { category, id, name, parent_id, .. } => {
                let allowed = matches!(
                    category,
                    ToolCategory::Web | ToolCategory::Subagent | ToolCategory::Mcp | ToolCategory::Other
                ) && !id.starts_with(RESERVED_ID)
                    && !parent_id.as_ref().is_some_and(|id| id.starts_with(RESERVED_ID))
                    && !self.workspace_tools.contains(name);
                if allowed {
                    self.tools.insert(id.clone());
                } else {
                    self.tools.remove(id);
                }
                allowed
            }
            Event::ToolOutputDelta { id, .. } => self.tools.contains(id),
            Event::ToolResult { id, .. } => self.tools.remove(id),
            Event::TextDelta { .. }
            | Event::TextDone {}
            | Event::ThinkingDelta { .. }
            | Event::ThinkingDone { .. }
            | Event::Plan { .. }
            | Event::Error { .. }
            | Event::Task { .. }
            | Event::Notice { .. }
            | Event::Activity { .. } => true,
            // adapter 报告它交给 agent 的文字：目标节点记进会话历史
            Event::AgentInput { kind, .. } => matches!(
                kind,
                AgentInputKind::PermissionReply
                    | AgentInputKind::InstructionsChanged
                    | AgentInputKind::MirrorInstructions
                    | AgentInputKind::MirrorReviewer
            ),
            Event::TurnStart { .. }
            | Event::TurnDone { .. }
            | Event::FileChanged { .. }
            | Event::Rewind { .. }
            | Event::UserMessage { .. }
            | Event::Permission { .. }
            | Event::PermissionResolved { .. }
            | Event::Status { .. }
            | Event::SettingsChanged { .. }
            | Event::TitleChanged { .. }
            | Event::Git { .. }
            | Event::MessageDelivery { .. }
            | Event::Unknown => false,
        }
    }
}

pub(super) fn error_kind(error: &AdapterError) -> &'static str {
    // 线上错误和本机 warn 共用稳定码。即使某个调用点只传固定文字，也不在这里展开载荷。
    match error {
        // 安装提示可能含命令路径；认证提示可能来自 agent 或包含账号信息。
        AdapterError::NotInstalled(_) => "not_installed",
        AdapterError::NotAuthenticated(_) => "not_authenticated",
        // 版本说明和能力说明是自由文本；设置的字段和值也可能来自请求或 agent。
        AdapterError::UnsupportedVersion(_) => "unsupported_version",
        AdapterError::InvalidSettings { .. } => "invalid_settings",
        // 回退原因是静态码；此处只需区分变体。符号链接与轮次结束变体不带载荷。
        AdapterError::RewindUnavailable(_) => "rewind_unavailable",
        AdapterError::Unsupported(_) => "unsupported",
        AdapterError::NativeSessionDirectorySymlink => "native_session_directory_symlink",
        // 断开、拉起、协议和退出的说明可能引用 agent 的回复或 stderr。
        AdapterError::Disconnected { .. } => "disconnected",
        AdapterError::Spawn(_) => "spawn",
        AdapterError::RequestRejected(_) => "request_rejected",
        AdapterError::Protocol(_) => "protocol",
        AdapterError::Exited(_) => "exited",
        // AgentConfig 的载荷是 agent 原话。IO 和 Other 的错误链可能含路径和任意上下文。
        AdapterError::AgentConfig(_) => "agent_config",
        AdapterError::TurnEnded => "turn_ended",
        AdapterError::Io(_) => "io",
        AdapterError::Other(_) => "other",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// adapter 报告它交给 agent 的文字（`agent_input`）：转给目标节点，由它记进会话历史。合并的消息、附件清单和工作区
    /// 工具的定义由目标节点自己记，这里不转。
    #[test]
    fn agent_input_reported_by_the_adapter_is_forwarded_and_the_targets_own_kinds_are_not() {
        let mut events = Events::default();
        let report = |kind| {
            AgentEvent::Event(Event::AgentInput {
                kind,
                text: "text".into(),
                message_ids: vec![],
                request_id: None,
                truncated: false,
            })
        };
        for kind in [
            AgentInputKind::PermissionReply,
            AgentInputKind::InstructionsChanged,
            AgentInputKind::MirrorInstructions,
            AgentInputKind::MirrorReviewer,
        ] {
            let Output::Notice(notice) = events.translate(report(kind)) else { panic!("{kind:?} is forwarded") };
            assert!(matches!(*notice, MirrorEvent::Session { event: Event::AgentInput { kind: sent, ref text, .. } }
                    if sent == kind && text == "text"));
        }
        for kind in
            [AgentInputKind::Attachments, AgentInputKind::Merged, AgentInputKind::MirrorTools, AgentInputKind::Unknown]
        {
            assert!(matches!(events.translate(report(kind)), Output::Ignore), "{kind:?}");
        }
    }
}
