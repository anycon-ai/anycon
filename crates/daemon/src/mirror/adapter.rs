//! 一个源上的一个 agent 在项目节点的身份、探测和拉起。

use std::{
    collections::VecDeque,
    sync::{atomic::AtomicBool, atomic::Ordering, Arc, Mutex},
};

use anycon_adapters::claude_code::probe::OPTION_NO_PUSH;
use anycon_agent_api::{
    Adapter, AdapterError, AgentHandle, DisconnectReason, ProbeContext, Result, ResumeHandle, SpawnRequest,
};
use anycon_protocol::{
    AgentCapabilities, AgentHost, AgentInfo, AgentIssue, AgentStatus, ConfigOption, ConfigOptionKind, SessionSettings,
};
use uuid::Uuid;

use super::{
    context,
    handle::{MirrorHandle, Startup},
    source::*,
    MirrorAudit, Reviewer, Target, ToolGate,
};
use crate::wstools::{
    detect_shell,
    policy::{self, Mode, SessionRules},
    Workspace,
};

type SharedRules = Arc<Mutex<SessionRules>>;

/// 这条连接上 B 的主人是否信任 A 的审查器（`mirror_links.trust_reviewer` 的内存副本）。同一条连接上的 agent 共用一个。
pub(crate) type TrustFlag = Arc<AtomicBool>;

/// 一个镜像 agent。源、显示身份、附件上限和审计出口由装配方提供。
pub struct MirrorAdapter {
    id: String,
    label: String,
    host: AgentHost,
    agent: String,
    source: Arc<dyn MirrorSource>,
    audit: Arc<dyn MirrorAudit>,
    max_attachment_bytes: u64,
    config: Option<Arc<crate::config::ConfigStore>>,
    rules: Mutex<VecDeque<(String, SharedRules)>>,
    trust: TrustFlag,
}

impl MirrorAdapter {
    /// 根据源上的身份建立 adapter；节点名称使用和其他对端相同的显示规则。
    pub fn new(
        node_id: &str,
        node_name: &str,
        agent: &str,
        agent_label: &str,
        source: Arc<dyn MirrorSource>,
        audit: Arc<dyn MirrorAudit>,
        max_attachment_bytes: u64,
    ) -> Option<Self> {
        if node_id.is_empty()
            || node_id.len() > 128
            || !node_id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        {
            tracing::warn!(length = node_id.len(), "invalid mirror node id");
            return None;
        }
        if !super::valid_agent_id(agent) {
            tracing::warn!(length = agent.len(), "invalid mirror agent id");
            return None;
        }
        let agent_label = crate::client::sanitize_label(agent_label, 64, "Agent");
        // 节点 id 已验证为 ASCII；空的显示名回退到 id 时仍遵守显示上限。
        let node = crate::client::sanitize_label(node_name, 64, &node_id[..node_id.len().min(64)]);
        Some(Self {
            id: format!("{agent}@{node_id}"),
            label: format!("{agent_label} · {node}"),
            host: AgentHost { node_id: node_id.into(), name: node },
            agent: agent.into(),
            source,
            audit,
            max_attachment_bytes,
            config: None,
            rules: Mutex::default(),
            trust: TrustFlag::default(),
        })
    }

    /// 接上连接的信任开关。没有接的 adapter 永远不信任审查器，也就没有 `auto` 模式。
    pub(crate) fn with_trust(mut self, trust: TrustFlag) -> Self {
        self.trust = trust;
        self
    }

    /// 工具门现读：连接信任开着，源最近的状态说这个 agent 有审查器。
    fn reviewer(&self) -> Reviewer {
        let (trust, source, agent) = (self.trust.clone(), self.source.clone(), self.agent.clone());
        Reviewer::new(move || trust.load(Ordering::Acquire) && source.reviewer(&agent))
    }

    /// 读不到源的状态时保留上次列出的 `auto`（只要信任和 target 还开着）：模式列表不该因为一次掉线就变，
    /// 否则 `auto` 会话的下一轮会被报成设置无效，而不是 agent 不可用。
    fn keep_auto(&self, info: &mut AgentInfo, ctx: &ProbeContext) {
        let listed = ctx.previous.as_ref().is_some_and(|prev| prev.modes.iter().any(|m| m.id == Mode::Auto.id()));
        if listed && self.trust.load(Ordering::Acquire) {
            info.modes = policy::modes_with_auto();
        }
    }

    fn target_on(&self) -> bool {
        self.config.as_ref().is_none_or(|config| config.get().mirror.target)
    }
    pub(crate) fn with_config(mut self, config: Arc<crate::config::ConfigStore>) -> Self {
        self.config = Some(config);
        self
    }

    pub(crate) fn mark_target_off(info: &mut AgentInfo) {
        // `auto` 要 `[mirror] target` 开着；关着时模式列表里不留它
        info.modes.retain(|mode| mode.id != Mode::Auto.id());
        info.status = AgentStatus::Disabled;
        info.issue =
            Some(AgentIssue { code: "target_off".into(), message: "Mirror target is disabled".into(), hint: None });
    }

    pub(super) fn session_rules(&self, session: &str) -> SharedRules {
        const LIMIT: usize = 1024;
        let mut recent = self.rules.lock().unwrap();
        let entry = if let Some(i) = recent.iter().position(|(id, _)| id == session) {
            recent.remove(i).unwrap()
        } else {
            if recent.len() == LIMIT {
                recent.pop_front();
            }
            (session.to_owned(), SharedRules::default())
        };
        let rules = entry.1.clone();
        recent.push_back(entry);
        rules
    }
}

/// 「不 push、不开 PR」（docs/spec/daemon.md § 29.15）：只在这个节点的工具门上起作用，不传给源节点，改了立即生效。
fn no_push_option() -> ConfigOption {
    ConfigOption {
        id: OPTION_NO_PUSH.to_string(),
        label: "No push, no pull requests".to_string(),
        description: Some(
            "Refuse `git push`, `gh pr create` and `gh pr merge` in commands this node runs for the agent. \
             A guard rail against routine pushes, not a boundary: a script that pushes still gets through."
                .to_string(),
        ),
        kind: ConfigOptionKind::Bool,
        choices: vec![],
        default: serde_json::Value::Bool(false),
    }
}

pub(super) fn mode(settings: &SessionSettings) -> Result<Mode> {
    let id = settings.mode.as_deref().unwrap_or("default");
    Mode::parse(id)
        .ok_or_else(|| AdapterError::InvalidSettings { field: "mode".into(), reason: format!("unknown mode {id}") })
}

impl From<SourceError> for AdapterError {
    fn from(error: SourceError) -> Self {
        match error {
            SourceError::Offline => Self::Exited(error.to_string()),
            SourceError::Rejected(reason) => Self::RequestRejected(refusal_message(reason)),
            _ => Self::Protocol(error.to_string()),
        }
    }
}

fn refusal_message(reason: Refusal) -> String {
    let message = match reason {
        Refusal::OutOfScope => {
            "The node that has the agent hasn't shared this agent or model with this node. Choose a shared option or ask its owner to update the scope."
        }
        Refusal::NoCapacity => {
            "The node that has the agent has no free session slot, or it cannot make room for another saved conversation. Choose “Restart agent” in another idle session that uses an agent from that node, or raise the applicable limit there. To raise the limit for this node, use Settings › Devices › Scope or `anycon mirror set-scope --max-runs`. To raise the total limit, increase `sessions.max_concurrent`."
        }
        Refusal::Budget => {
            "This node has used today's message allowance on the node that has the agent. Try again tomorrow when it resets or raise the allowance there."
        }
        Refusal::Paused => {
            "The node that has the agent has paused this node's access. Ask its owner to resume access and try again."
        }
        Refusal::SourceOff => {
            "Agent sharing is turned off on the node that has the agent. Ask its owner to turn it back on and try again."
        }
        Refusal::AgentNotReady => {
            "The agent isn't ready on the node that has it. Check the agent's status there and try again when it's ready."
        }
        Refusal::NoReviewer => {
            "The agent's node no longer offers a reviewer for this agent. Choose another permission mode."
        }
        Refusal::Busy => {
            "The agent is still handling an earlier request in this session. Wait for it to finish before sending another message."
        }
        Refusal::RateLimited => {
            "The node that has the agent is limiting how often this node can make requests. Wait a minute and try again."
        }
        Refusal::RunOwnedByAnotherDevice => {
            "The node that has the agent denied access to this conversation because it belongs to another mirror device. Start a new session with this agent."
        }
        Refusal::Unknown(code) => {
            return format!("The node that has the agent refused the request ({code}). Check its settings or try again later.");
        }
    };
    message.into()
}

pub(super) fn source_status_issue(error: SourceError) -> (String, String) {
    match error {
        SourceError::Revoked => ("link_revoked".into(), "Mirror device was revoked".into()),
        SourceError::Refused => ("link_revoked".into(), error.to_string()),
        SourceError::Offline => ("host_offline".into(), "Mirror source offline".into()),
        SourceError::Rejected(Refusal::Paused) => ("source_paused".into(), "Mirror source paused".into()),
        SourceError::Rejected(reason) => (reason.to_string(), reason.to_string()),
        SourceError::Other => ("source_error".into(), "Mirror source status failed".into()),
    }
}

#[async_trait::async_trait]
impl Adapter for MirrorAdapter {
    fn id(&self) -> &str {
        &self.id
    }
    fn label(&self) -> &str {
        &self.label
    }
    fn driver(&self) -> &'static str {
        "mirror"
    }

    async fn probe(&self, ctx: &ProbeContext) -> AgentInfo {
        let mut info = AgentInfo {
            host: Some(self.host.clone()),
            id: self.id.clone(),
            label: self.label.clone(),
            driver: self.driver().into(),
            enabled: true,
            status: AgentStatus::Error,
            version: None,
            path: None,
            models: vec![],
            issue: None,
            allow_custom_model: false,
            modes: policy::modes(),
            options: vec![no_push_option()],
            // 源上 agent 的斜杠命令读的是源那台机器上的文件，镜像 agent 不列。
            commands: Vec::new(),
            capabilities: AgentCapabilities {
                resume: true,
                interrupt: true,
                system_prompt: true,
                env: true,
                ..Default::default()
            },
            probed_at_ms: crate::util::now_ms(),
        };
        if self.config.as_ref().is_some_and(|config| !config.get().mirror.target) {
            Self::mark_target_off(&mut info);
            return info;
        }
        let issue = match tokio::time::timeout(ctx.deadline, self.source.status(!ctx.cheap)).await {
            Ok(Ok(agents)) => match agents.into_iter().find(|a| a.id == self.agent) {
                Some(agent) => {
                    info.status = agent.status;
                    info.issue = agent.issue;
                    info.models = agent.models;
                    info.version = agent.version;
                    info.allow_custom_model = agent.allow_custom_model;
                    // `auto`：连接的信任、源报的 reviewer、`[mirror] target` 三样都成立才列出
                    if self.trust.load(Ordering::Acquire) && agent.reviewer && self.target_on() {
                        info.modes = policy::modes_with_auto();
                    }
                    return info;
                }
                None => ("out_of_scope".into(), "Source does not offer this agent".into()),
            },
            Ok(Err(error)) => {
                // 只有 A 够不着时才保留；A 明确拒绝（撤销、停用、源关了……）时 `auto` 不再成立
                if matches!(error, SourceError::Offline) {
                    self.keep_auto(&mut info, ctx);
                }
                source_status_issue(error)
            }
            Err(_) => {
                self.keep_auto(&mut info, ctx);
                source_status_issue(SourceError::Offline)
            }
        };
        info.issue = Some(AgentIssue { code: issue.0, message: issue.1, hint: None });
        info
    }

    fn validate_settings(&self, info: &AgentInfo, settings: &SessionSettings) -> Result<()> {
        mode(settings)?;
        anycon_agent_api::default_validate(info, settings)
    }

    async fn spawn(&self, req: SpawnRequest) -> Result<Box<dyn AgentHandle>> {
        let target = self
            .config
            .as_ref()
            .map(|config| {
                config.mirror_target_epoch().map(|epoch| Target { config: config.clone(), epoch }).ok_or_else(|| {
                    AdapterError::Disconnected {
                        reason: DisconnectReason::Unavailable,
                        message: super::gate::TARGET_OFF.into(),
                    }
                })
            })
            .transpose()?;
        anycon_agent_api::reject_workspace(&req)?;
        if req.fork_from.is_some() {
            return Err(AdapterError::Unsupported("forking mirror runs".into()));
        }
        let mode = mode(&req.settings)?;
        let reviewer = self.reviewer();
        // 只看信任和 target：模式列表在短暂掉线时有意保留 `auto`，源离线要走下面照常的离线路径；
        // 「A 不在线算没有审查器」由工具门逐个调用判断
        if mode == Mode::Auto && !(self.trust.load(Ordering::Acquire) && self.target_on()) {
            return Err(AdapterError::InvalidSettings {
                field: "mode".into(),
                reason: "auto needs a trusted reviewer on the agent's node".into(),
            });
        }
        let shell = detect_shell(&req.env);
        let kind = shell.as_ref().map(|sh| sh.kind);
        let ws = Workspace::new(&req.cwd, (*req.env).clone(), shell, self.max_attachment_bytes)?;
        let tools_text = crate::wstools::describe(&ws.specs());
        let mut spawn = SourceSpawn {
            run_id: req
                .resume
                .as_ref()
                .map(|r| r.agent_session_id.clone())
                .unwrap_or_else(|| Uuid::new_v4().to_string()),
            agent: self.agent.clone(),
            settings: SourceSettings::from(&req.settings),
            tools: ws.specs(),
            context: context::collect(&req, ws.root(), kind).await,
        };
        let mut context_reset = false;
        let source = loop {
            if target.as_ref().is_some_and(|target| !target.enabled()) {
                return Err(AdapterError::Disconnected {
                    reason: DisconnectReason::Unavailable,
                    message: super::gate::TARGET_OFF.into(),
                });
            }
            match self.source.spawn(spawn.clone()).await {
                Err(SourceError::Rejected(Refusal::RunOwnedByAnotherDevice))
                    if req.resume.is_some() && !context_reset =>
                {
                    spawn.run_id = Uuid::new_v4().to_string();
                    context_reset = true;
                }
                result => break result,
            }
        }
        .map_err(|e| match e {
            SourceError::Offline => AdapterError::Disconnected {
                reason: DisconnectReason::Offline,
                message: "Mirror source offline.".into(),
            },
            SourceError::Refused | SourceError::Revoked => {
                AdapterError::Disconnected { reason: DisconnectReason::Unavailable, message: e.to_string() }
            }
            other => other.into(),
        })?;
        let rules = self.session_rules(&req.session_id);
        let gate = ToolGate::with_rules(ws, mode, rules, target, Some(reviewer));
        let resume = ResumeHandle { agent_session_id: spawn.run_id, launch_args: serde_json::Value::Null };
        Ok(Box::new(MirrorHandle::start(
            source,
            gate,
            req.settings,
            resume,
            Startup { context_reset, tools_text },
            req.session_id,
            self.audit.clone(),
        )))
    }
}
