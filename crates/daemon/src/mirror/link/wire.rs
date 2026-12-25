//! 镜像源接口与线上请求、通知之间的转换。诊断只记录稳定的方法名和长度。

use std::time::Duration;

use anycon_agent_api::{AgentEvent, DisconnectReason, PendingPermission, PermissionDecision, SettingsApply};
use anycon_protocol::{
    methods, AgentIssue, ErrorCode, MirrorAgent, MirrorCall, MirrorCallCancel, MirrorContent, MirrorContext,
    MirrorDecision, MirrorEvent, MirrorEventNotice, MirrorResultParams, MirrorSetSettingsResult, MirrorSettings,
    MirrorSpawnParams, MirrorToolSpec, MirrorTurnId, RpcNotification,
};
use base64::{engine::general_purpose::STANDARD, Engine};
use uuid::Uuid;

use crate::client::{sanitize_label, ClientError, ErrorClass};
use crate::mirror::{source::*, CallResult, ToolCall};
use crate::wstools::{ToolContent, ToolSpec};

pub(super) fn source_error(method: &str, error: ClientError) -> SourceError {
    let data = error.rpc.as_ref().and_then(|rpc| rpc.data.as_deref());
    let code = data.map(|data| data.code);
    match data.and_then(|data| data.reason.as_deref()) {
        Some("out_of_scope") => SourceError::Rejected(Refusal::OutOfScope),
        Some("no_capacity") => SourceError::Rejected(Refusal::NoCapacity),
        Some("budget") => SourceError::Rejected(Refusal::Budget),
        Some("paused") => SourceError::Rejected(Refusal::Paused),
        Some("source_off") => SourceError::Rejected(Refusal::SourceOff),
        Some("agent_not_ready") => SourceError::Rejected(Refusal::AgentNotReady),
        Some("busy") => SourceError::Rejected(Refusal::Busy),
        Some("no_reviewer")
            if code == Some(ErrorCode::Invalid)
                && matches!(method, methods::MIRROR_SPAWN | methods::MIRROR_SET_SETTINGS) =>
        {
            SourceError::Rejected(Refusal::NoReviewer)
        }
        Some("rate_limited") => SourceError::Rejected(Refusal::RateLimited),
        Some("not_running") => SourceError::Offline,
        Some("not_paired") if code == Some(ErrorCode::Forbidden) => SourceError::Refused,
        // 旧的源在 status 上用 mirror_device 表示设备未登记。其他方法是在拒绝访问具体运行，
        // 不能据此把整条连接标为被拒。
        Some("mirror_device") if code == Some(ErrorCode::Forbidden) => match method {
            methods::MIRROR_STATUS => SourceError::Refused,
            methods::MIRROR_SPAWN => SourceError::Rejected(Refusal::RunOwnedByAnotherDevice),
            methods::MIRROR_SEND => SourceError::Offline,
            _ => SourceError::Other,
        },
        Some(reason)
            if matches!(method, methods::MIRROR_SPAWN | methods::MIRROR_SEND)
                && matches!(
                    code,
                    Some(
                        ErrorCode::Invalid
                            | ErrorCode::Forbidden
                            | ErrorCode::Busy
                            | ErrorCode::NodeBusy
                            | ErrorCode::AgentUnavailable
                    )
                ) =>
        {
            SourceError::Rejected(Refusal::Unknown(sanitize_label(reason, 64, "unknown")))
        }
        _ if matches!(error.class, ErrorClass::Offline | ErrorClass::NotPaired) => SourceError::Offline,
        _ => SourceError::Other,
    }
}

impl From<MirrorAgent> for SourceAgent {
    fn from(value: MirrorAgent) -> Self {
        Self {
            id: value.id,
            label: value.label,
            version: value.version,
            status: value.status,
            issue: value.issue.map(|issue| AgentIssue { code: issue.code, message: issue.message, hint: None }),
            models: value.models,
            allow_custom_model: value.allow_custom_model,
            reviewer: value.reviewer,
        }
    }
}

impl From<SourceSettings> for MirrorSettings {
    fn from(value: SourceSettings) -> Self {
        Self { model: value.model, thinking: value.thinking, review: value.review }
    }
}

impl From<SourceContext> for MirrorContext {
    fn from(value: SourceContext) -> Self {
        Self {
            environment: value.environment,
            claude_md: value.claude_md,
            agents_md: value.agents_md,
            system_prompt_append: value.system_prompt_append,
        }
    }
}

impl From<ToolSpec> for MirrorToolSpec {
    fn from(value: ToolSpec) -> Self {
        Self {
            name: value.name.into(),
            description: value.description,
            input_schema: value.input_schema,
            read_only: value.read_only,
            review: value.review,
        }
    }
}

impl From<SourceSpawn> for MirrorSpawnParams {
    fn from(value: SourceSpawn) -> Self {
        Self {
            run_id: value.run_id,
            agent: value.agent,
            settings: value.settings.into(),
            context: value.context.into(),
            tools: value.tools.into_iter().map(Into::into).collect(),
        }
    }
}

impl From<TurnId> for MirrorTurnId {
    fn from(value: TurnId) -> Self {
        match value {
            TurnId::User(id) => Self::User { generation: id.generation.to_string(), sequence: id.sequence },
            TurnId::Source(marker) => Self::Source { marker },
        }
    }
}

impl TryFrom<MirrorTurnId> for TurnId {
    type Error = usize;

    fn try_from(value: MirrorTurnId) -> Result<Self, usize> {
        match value {
            MirrorTurnId::User { generation, sequence } => {
                let parsed = Uuid::parse_str(&generation).map_err(|_| generation.len())?;
                if parsed.hyphenated().to_string() != generation {
                    return Err(generation.len());
                }
                Ok(Self::User(UserTurnId { generation: parsed, sequence }))
            }
            MirrorTurnId::Source { marker } => Ok(Self::Source(marker)),
        }
    }
}

pub(super) fn decision(value: PermissionDecision) -> MirrorDecision {
    // 没有答复设备 = 本机 daemon 自动答复的，带的原因不是人写的
    MirrorDecision {
        automatic: value.by_device.is_none(),
        option_id: value.option_id,
        message: value.message,
        answers: value.answers,
    }
}

pub(super) fn settings_applied(value: MirrorSetSettingsResult) -> SettingsApply {
    SettingsApply { applied_now: !value.restart_required, restart_required: value.restart_required }
}

pub(super) fn call_result(run_id: &str, result: CallResult) -> MirrorResultParams {
    MirrorResultParams {
        run_id: run_id.into(),
        call_id: result.call_id,
        content: result
            .content
            .into_iter()
            .map(|part| match part {
                ToolContent::Text(text) => MirrorContent::Text { text },
                ToolContent::Image { mime, data } => {
                    MirrorContent::Image { mime: mime.into(), data: STANDARD.encode(data) }
                }
            })
            .collect(),
        is_error: result.is_error,
    }
}

pub(super) fn notice(note: RpcNotification) -> Option<SourceEvent> {
    let params = note.params;
    let event = match note.method.as_str() {
        methods::MIRROR_EVENT => decoded::<MirrorEventNotice>(params).and_then(|note| event(note.event)),
        methods::MIRROR_CALL => decoded::<MirrorCall>(params).and_then(|wire| {
            checked_id(&wire.call_id)?;
            if wire.tool.len() > 64 {
                return Err(wire.tool.len());
            }
            for id in [&wire.tool_use_id, &wire.parent_tool_use_id].into_iter().flatten() {
                checked_id(id)?;
            }
            Ok(Some(SourceEvent::Call(ToolCall {
                call_id: wire.call_id,
                tool: wire.tool,
                input: wire.input,
                tool_use_id: wire.tool_use_id,
                parent_tool_use_id: wire.parent_tool_use_id,
                reviewed: wire.reviewed,
            })))
        }),
        methods::MIRROR_CALL_CANCEL => decoded::<MirrorCallCancel>(params).and_then(|wire| {
            checked_id(&wire.call_id)?;
            Ok(Some(SourceEvent::CallCancel(wire.call_id)))
        }),
        _ => return None,
    };
    match event {
        Ok(event) => event,
        Err(length) => {
            tracing::warn!(method = %note.method, length, "invalid mirror notification");
            None
        }
    }
}

fn decoded<T: serde::de::DeserializeOwned>(value: serde_json::Value) -> Result<T, usize> {
    serde_json::from_value(value).map_err(|_| 0)
}

fn checked_id(id: &str) -> Result<(), usize> {
    if id.is_empty() || id.len() > 128 {
        Err(id.len())
    } else {
        Ok(())
    }
}

fn event(wire: MirrorEvent) -> Result<Option<SourceEvent>, usize> {
    Ok(Some(match wire {
        MirrorEvent::Session { event } => AgentEvent::Event(event).into(),
        MirrorEvent::Permission { request_id, kind, title, detail, options, expires_in_ms } => {
            checked_id(&request_id)?;
            AgentEvent::Permission(PendingPermission {
                request_id,
                kind,
                title,
                detail,
                options,
                expires_in: expires_in_ms.map(Duration::from_millis),
            })
            .into()
        }
        MirrorEvent::PermissionWithdrawn { request_id } => {
            checked_id(&request_id)?;
            AgentEvent::PermissionWithdrawn { request_id }.into()
        }
        MirrorEvent::TurnStarted { marker } => SourceEvent::TurnStarted(marker),
        MirrorEvent::TurnDone { turn, reason, usage } => {
            SourceEvent::TurnDone { turn: turn.try_into()?, reason, usage }
        }
        MirrorEvent::Background { tasks } => AgentEvent::Background { tasks }.into(),
        MirrorEvent::Title { title } => AgentEvent::Title(title).into(),
        MirrorEvent::Exited { code: None, error: None } | MirrorEvent::Disconnected { .. } => {
            AgentEvent::Disconnected {
                reason: DisconnectReason::Offline,
                message: "Mirror source disconnected.".into(),
            }
            .into()
        }
        MirrorEvent::Exited { code, error } => {
            AgentEvent::Exited { code, error: error.map(|_| "Mirror agent exited with an error".into()) }.into()
        }
        MirrorEvent::Unknown => return Ok(None),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use anycon_protocol::{AgentStatus, MirrorAgentIssue};
    use serde_json::json;

    #[test]
    fn mirror_only_treats_an_authenticated_not_paired_reply_as_device_refusal() {
        let local = ClientError::not_paired("no authenticated reply");
        assert!(matches!(source_error(methods::MIRROR_STATUS, local), SourceError::Offline));
        let remote = ClientError::from_rpc(crate::worktree::err_reason(
            ErrorCode::Forbidden,
            "mirror device is not paired",
            "not_paired",
        ));
        assert!(matches!(source_error(methods::MIRROR_STATUS, remote), SourceError::Refused));
    }

    #[test]
    fn mirror_refusals_map_to_actionable_adapter_errors() {
        use anycon_agent_api::AdapterError;

        let cases = [
            ("out_of_scope", Refusal::OutOfScope, "shared this agent or model", "update the scope"),
            ("no_capacity", Refusal::NoCapacity, "no free session slot", "Restart agent"),
            ("budget", Refusal::Budget, "today's message allowance", "Try again tomorrow"),
            ("paused", Refusal::Paused, "paused this node's access", "resume access"),
            ("source_off", Refusal::SourceOff, "Agent sharing is turned off", "turn it back on"),
            ("agent_not_ready", Refusal::AgentNotReady, "agent isn't ready", "Check the agent's status"),
            ("busy", Refusal::Busy, "earlier request", "Wait for it to finish"),
            ("rate_limited", Refusal::RateLimited, "limiting how often", "Wait a minute"),
            (
                "future\u{202e}_limit",
                Refusal::Unknown("future_limit".into()),
                "refused the request (future_limit)",
                "try again later",
            ),
        ];
        for method in [methods::MIRROR_SPAWN, methods::MIRROR_SEND] {
            for (code, refusal, problem, action) in &cases {
                let rpc = crate::worktree::err_reason(ErrorCode::Invalid, "mirror request rejected", code);
                let error = source_error(method, ClientError::from_rpc(rpc));
                assert!(matches!(&error, SourceError::Rejected(actual) if actual == refusal), "{error:?}");
                let error = AdapterError::from(error);
                assert!(matches!(&error, AdapterError::RequestRejected(_)), "{error:?}");
                let message = error.to_string();
                assert!(message.contains(problem) && message.contains(action), "{message}");
            }
        }
    }

    #[test]
    fn mirror_request_rejection_fallback_requires_a_refusal_reply() {
        let invalid_settings = anycon_protocol::RpcError::invalid_settings("model", "model setting is invalid");
        assert!(matches!(
            source_error(methods::MIRROR_SPAWN, ClientError::from_rpc(invalid_settings)),
            SourceError::Other
        ));
        assert!(matches!(
            source_error(methods::MIRROR_SEND, ClientError::general("malformed response")),
            SourceError::Other
        ));
        let inactive = crate::worktree::err_reason(ErrorCode::Invalid, "mirror request rejected", "not_running");
        assert!(matches!(source_error(methods::MIRROR_SEND, ClientError::from_rpc(inactive)), SourceError::Offline));
    }

    #[test]
    fn an_answer_without_a_device_is_marked_automatic_on_the_wire() {
        let answer = |by_device: Option<&str>| PermissionDecision {
            by_device: by_device.map(str::to_string),
            option_id: Some("deny".into()),
            message: Some("timeout".into()),
            answers: None,
        };
        // 人答复的：线上没有这个字段，旧的源节点看到的和以前一样
        let by_person = decision(answer(Some("phone")));
        assert!(!by_person.automatic);
        assert_eq!(serde_json::to_value(&by_person).unwrap(), json!({"option_id":"deny","message":"timeout"}));
        let automatic = decision(answer(None));
        assert_eq!(
            serde_json::to_value(&automatic).unwrap(),
            json!({"option_id":"deny","message":"timeout","automatic":true})
        );
        // 旧的目标节点不发这个字段：按人的答复处理
        let old: MirrorDecision = serde_json::from_value(json!({"option_id":"deny"})).unwrap();
        assert!(!old.automatic);
    }

    #[test]
    fn mirror_turns_round_trip_in_both_directions() {
        let user = TurnId::User(UserTurnId { generation: Uuid::new_v4(), sequence: 17 });
        let source = TurnId::Source(9);
        for id in [user, source] {
            let wire = MirrorTurnId::from(id);
            let json = serde_json::to_value(&wire).unwrap();
            let decoded = serde_json::from_value::<MirrorTurnId>(json).unwrap();
            assert_eq!(TurnId::try_from(decoded.clone()), Ok(id));
            assert_eq!(MirrorTurnId::from(TurnId::try_from(decoded).unwrap()), wire);
        }
    }

    #[test]
    fn mirror_spawn_result_and_status_keep_their_wire_fields() {
        let spawn = MirrorSpawnParams::from(SourceSpawn {
            run_id: "r".into(),
            agent: "mock".into(),
            settings: SourceSettings { model: Some("custom".into()), thinking: None, review: true },
            context: SourceContext {
                environment: "workspace".into(),
                claude_md: Some("guide".into()),
                agents_md: None,
                system_prompt_append: Some("more".into()),
            },
            tools: vec![ToolSpec {
                name: "Read",
                description: "read".into(),
                input_schema: json!({"type":"object"}),
                read_only: true,
                category: anycon_protocol::ToolCategory::FileRead,
                review: false,
            }],
        });
        assert_eq!(serde_json::from_value::<MirrorSpawnParams>(serde_json::to_value(&spawn).unwrap()).unwrap(), spawn);
        let result = call_result(
            "r",
            CallResult {
                call_id: "c".into(),
                content: vec![
                    ToolContent::Text("text".into()),
                    ToolContent::Image { mime: "image/png", data: vec![1, 2, 3] },
                ],
                is_error: true,
            },
        );
        let raw = serde_json::to_value(&result).unwrap();
        assert_eq!(raw["content"][1]["data"], "AQID");
        assert_eq!(serde_json::from_value::<MirrorResultParams>(raw).unwrap(), result);
        let agent = MirrorAgent {
            id: "mock".into(),
            label: "Mock".into(),
            version: Some("1".into()),
            status: AgentStatus::NotAuthenticated,
            issue: Some(MirrorAgentIssue { code: "login".into(), message: "Please sign in".into() }),
            models: vec![],
            allow_custom_model: true,
            reviewer: false,
        };
        let raw = serde_json::to_value(&agent).unwrap();
        let source: SourceAgent = serde_json::from_value::<MirrorAgent>(raw).unwrap().into();
        assert_eq!(source.id, agent.id);
        assert_eq!(source.status, agent.status);
        assert_eq!(source.issue.unwrap().code, "login");
        assert!(source.allow_custom_model);
        assert!(!source.reviewer);
        let reviewer = MirrorAgent { reviewer: true, ..agent };
        assert!(SourceAgent::from(reviewer).reviewer);
    }

    #[test]
    fn review_flags_travel_to_the_wire_and_reviewed_comes_back() {
        let settings = MirrorSettings::from(SourceSettings { review: true, ..Default::default() });
        assert!(settings.review);
        assert!(!MirrorSettings::from(SourceSettings::default()).review);
        let shell = ToolSpec {
            name: "Shell",
            description: "run".into(),
            input_schema: json!({"type":"object"}),
            read_only: false,
            category: anycon_protocol::ToolCategory::Shell,
            review: true,
        };
        assert!(MirrorToolSpec::from(shell.clone()).review);
        assert!(!MirrorToolSpec::from(ToolSpec { review: false, ..shell }).review);
        for reviewed in [true, false] {
            let note = RpcNotification {
                jsonrpc: "2.0".into(),
                method: methods::MIRROR_CALL.into(),
                params: json!({"run_id":"r","seq":1,"call_id":"c","tool":"Shell","input":{},"reviewed":reviewed}),
            };
            let Some(SourceEvent::Call(call)) = notice(note) else { panic!("a call") };
            assert_eq!(call.reviewed, reviewed);
        }
        // 旧版本的源不带这个字段，按未审查处理。
        let old = RpcNotification {
            jsonrpc: "2.0".into(),
            method: methods::MIRROR_CALL.into(),
            params: json!({"run_id":"r","seq":1,"call_id":"c","tool":"Shell","input":{}}),
        };
        let Some(SourceEvent::Call(call)) = notice(old) else { panic!("a call") };
        assert!(!call.reviewed);
    }

    #[test]
    fn no_reviewer_refusal_is_recognised_on_spawn_and_set_settings_only() {
        let rpc = || crate::worktree::err_reason(ErrorCode::Invalid, "mirror request rejected", "no_reviewer");
        for method in [methods::MIRROR_SPAWN, methods::MIRROR_SET_SETTINGS] {
            let error = source_error(method, ClientError::from_rpc(rpc()));
            assert!(matches!(error, SourceError::Rejected(Refusal::NoReviewer)), "{method}: {error:?}");
        }
        let error = source_error(methods::MIRROR_SEND, ClientError::from_rpc(rpc()));
        assert!(matches!(error, SourceError::Rejected(Refusal::Unknown(_))), "{error:?}");
    }
}
