//! 工作区工具调用、权限卡片和会话事件之间的转换。

use std::fmt;

use anycon_agent_api::{AgentEvent, PendingPermission};
use anycon_protocol::{
    Event, PermissionDetail, PermissionKind, PermissionOption, PermissionOptionKind, ToolCallDetail, ToolCategory,
    ToolPermissionDetail,
};
use serde_json::{json, Value};

use crate::wstools::{self, Preview, ToolContent, ToolOutput, Workspace};

/// 源节点提交的工作区工具调用。
#[derive(Clone, PartialEq)]
pub struct ToolCall {
    /// 一次运行内唯一的调用标识，重发沿用原值。
    pub call_id: String,
    /// 工作区工具名。
    pub tool: String,
    /// 源节点提供的完整原始参数。
    pub input: Value,
    /// 模型给出的工具调用标识。工具门独立生成历史事件 id，与此字段无关。
    pub tool_use_id: Option<String>,
    /// 子代理所属的父调用标识。
    pub parent_tool_use_id: Option<String>,
    /// 源报告这次调用被审查器放行过。只是一个声明：放不放行由工具门此刻的判断决定，旧版本的源不带它，按 `false`。
    pub reviewed: bool,
}

impl ToolCall {
    fn category(&self) -> ToolCategory {
        wstools::category(&self.tool).unwrap_or(ToolCategory::Other)
    }

    fn title(&self) -> String {
        let name = if self.tool == "Shell" { "Bash" } else { &self.tool };
        anycon_adapters::claude_code::tools::title_of(name, &self.input)
    }

    /// 按本地事件标识和预览构造历史事件。
    pub(super) fn event(&self, event_id: &str, detail: Option<ToolCallDetail>) -> GateOutput {
        GateOutput::from(AgentEvent::Event(Event::ToolCall {
            id: event_id.into(),
            name: self.tool.clone(),
            category: self.category(),
            title: self.title(),
            input: self.input.clone(),
            detail,
            parent_id: self.parent_tool_use_id.clone(),
        }))
    }

    /// 用原始参数和工作目录构造本地权限卡片。
    pub(super) fn permission(&self, preview: &Preview, workspace: &Workspace, request_id: String) -> PendingPermission {
        let option = |id: &str, label: String, kind, needs_message| PermissionOption {
            id: id.into(),
            label,
            kind,
            needs_message,
        };
        PendingPermission {
            request_id,
            kind: PermissionKind::Tool,
            title: if self.tool == "Shell" { "Run command".into() } else { self.title() },
            detail: PermissionDetail {
                tool: Some(ToolPermissionDetail {
                    tool: self.tool.clone(),
                    category: preview.category,
                    input: self.input.clone(),
                    cwd: Some(workspace.root().display().to_string()),
                    detail: Some(preview.detail.clone()),
                }),
                ..Default::default()
            },
            options: vec![
                option("allow", "Allow".into(), PermissionOptionKind::AllowOnce, false),
                option(
                    "allow_session",
                    format!("Allow {} for this session", self.tool),
                    PermissionOptionKind::AllowAlways,
                    false,
                ),
                option("deny", "Deny".into(), PermissionOptionKind::RejectOnce, true),
            ],
            expires_in: None,
        }
    }

    /// 按用途拆分历史事件、文件变更和模型结果。
    pub(super) fn complete(&self, event_id: &str, output: ToolOutput) -> (AgentEvent, Option<AgentEvent>, CallResult) {
        let event = AgentEvent::Event(Event::ToolResult {
            id: event_id.into(),
            output: event_output(&output),
            is_error: output.is_error,
            detail: (output.detail != Default::default()).then_some(output.detail),
        });
        let changed = output.changed.map(|(path, kind)| AgentEvent::Event(Event::FileChanged { path, kind }));
        let result = CallResult { call_id: self.call_id.clone(), content: output.content, is_error: output.is_error };
        (event, changed, result)
    }

    /// 记录工具类别、动作和放行依据。
    pub(super) fn audit(&self, allowed_by: Option<AllowedBy>) -> AuditRecord {
        AuditRecord {
            action: if allowed_by.is_some() { "mirror.tool" } else { "mirror.tool_denied" },
            tool: self.tool.clone(),
            category: self.category(),
            allowed_by,
            denied_by: None,
            rule: None,
        }
    }
}

/// 交回源节点的原始工具结果。
#[derive(Clone, PartialEq, Eq)]
pub struct CallResult {
    /// 一次运行内唯一的调用标识，重发沿用原值。
    pub call_id: String,
    /// 给模型的文本及原始图片。
    pub content: Vec<ToolContent>,
    /// 工具调用是否失败。
    pub is_error: bool,
}

/// 执行工具时采用的放行依据。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AllowedBy {
    /// 由本轮权限模式放行。
    Mode,
    /// 由已保存的会话规则放行。
    SessionRule,
    /// 用户批准了本次请求。
    User(String),
    /// 命令由源上 agent 的审查器放行，B 的主人信任这条连接（§ 29.14）。
    Reviewer,
}

/// 一次执行或拒绝的审计元数据。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditRecord {
    /// 区分实际执行和人工拒绝的动作名。
    pub action: &'static str,
    /// 工作区工具名。
    pub tool: String,
    /// 工具的协议类别。
    pub category: ToolCategory,
    /// 允许执行的依据，拒绝时为空。
    pub allowed_by: Option<AllowedBy>,
    /// 人工拒绝时的设备 id。
    pub denied_by: Option<String>,
    /// 门按哪条规则拒绝（不经人）；其余记录为空。只记规则名，不含命令。
    pub rule: Option<&'static str>,
}

/// 按调用内顺序送给会话、源节点或审计记录器的输出。
#[derive(PartialEq)]
pub enum GateOutput {
    /// 进入会话历史的事件或权限通知。
    Event(Box<AgentEvent>),
    /// 交回源节点的工具结果。
    Result(CallResult),
    /// 执行或拒绝的审计元数据。
    Audit(AuditRecord),
}

impl From<AgentEvent> for GateOutput {
    fn from(event: AgentEvent) -> Self {
        Self::Event(Box::new(event))
    }
}

impl CallResult {
    /// 按原始文本和图片计算缓存占用的内容字节数。
    pub(super) fn content_bytes(&self) -> usize {
        self.content
            .iter()
            .map(|c| match c {
                ToolContent::Text(text) => text.len(),
                ToolContent::Image { data, .. } => data.len(),
            })
            .sum()
    }
}

impl fmt::Debug for ToolCall {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ToolCall")
            .field("call_id", &self.call_id)
            .field("tool", &self.tool)
            .field("category", &self.category())
            .finish_non_exhaustive()
    }
}

impl fmt::Debug for CallResult {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CallResult")
            .field("call_id", &self.call_id)
            .field("content_bytes", &self.content_bytes())
            .field("is_error", &self.is_error)
            .finish()
    }
}

impl fmt::Debug for GateOutput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Event(event) => match event.as_ref() {
                AgentEvent::Event(Event::ToolCall { id, category, .. }) => {
                    f.debug_struct("ToolCall").field("id", id).field("category", category).finish()
                }
                AgentEvent::Event(Event::ToolResult { id, is_error, .. }) => {
                    f.debug_struct("ToolResult").field("id", id).field("is_error", is_error).finish()
                }
                AgentEvent::Event(Event::FileChanged { .. }) => f.write_str("FileChanged"),
                AgentEvent::Permission(p) => f.debug_struct("Permission").field("id", &p.request_id).finish(),
                AgentEvent::PermissionWithdrawn { request_id } => {
                    f.debug_struct("PermissionWithdrawn").field("id", request_id).finish()
                }
                _ => f.write_str("Event"),
            },
            Self::Result(result) => f.debug_tuple("Result").field(result).finish(),
            Self::Audit(record) => f.debug_tuple("Audit").field(record).finish(),
        }
    }
}

fn event_output(output: &ToolOutput) -> Value {
    if output.content.iter().all(|c| matches!(c, ToolContent::Text(_))) {
        return Value::String(output.joined_text());
    }
    Value::Array(output.content.iter().map(|c| match c {
        ToolContent::Text(text) => json!({"type": "text", "text": text}),
        ToolContent::Image { mime, data } => {
            let len = data.len().div_ceil(3) * 4;
            json!({"type":"image", "source":{"type":"base64","media_type":mime,"data":format!("[omitted: {len} bytes of base64]")}})
        }
    }).collect())
}
