//! 确定性的 mock agent：E2E 与各层测试用。行为表见同目录 `README.md`。
//!
//! 不碰网络。唯一会写文件的地方是 `write` 关键词：只写 `cwd` 里的 `anycon-mock.txt`，不跟随符号链接
//! （给 daemon / e2e 测试在 worktree 里制造改动用）；唯一会读文件的地方是 daemon 交给它的附件文件
//! （回显里报文件大小和 SHA-256 前缀，证明 daemon 给的路径对）；其它关键词（`echo hi` 之类）只发事件，
//! 不执行任何东西。

//! 一次性调用：prompt 中第一个 `MOCK_ONESHOT:` 后紧接一个标准 base64 词（到空白为止），
//! 解码为 UTF-8 回答；没有标记时返回 `{"rules":[]}`。非法编码返回固定的 Failed。

mod session;

/// `big` 关键词产生的确定性大输出文本（测试 / e2e 用来对照）。
pub use session::big_output_text;
/// `write` 关键词写的文件名，以及每个 turn 写进去的那一行（测试 / e2e 用来对照）。
pub use session::{write_line, LINK_URL, WRITE_FILE_NAME};

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use anycon_agent_api::{
    Adapter, AdapterConfig, AdapterError, AgentHandle, NativeSessionListRequest, ProbeContext, Result, ResumeHandle,
    SpawnRequest,
};
use anycon_protocol::{
    AgentCapabilities, AgentInfo, AgentIssue, AgentStatus, Choice, ConfigOption, ConfigOptionKind, DiagnosticField,
    ModeInfo, ModeRisk, ModelInfo, NativeSession, SessionImportListResult, ThinkingOptions,
};

use crate::common::now_ms;
use crate::diagnose::{fields_to_text, Diagnosable};

pub const ID: &str = "mock";
pub const MODEL_LARGE: &str = "mock-large";
pub const MODEL_SMALL: &str = "mock-small";
pub const MODE_ASK: &str = "ask";
pub const MODE_PLAN: &str = "plan";
pub const MODE_YOLO: &str = "yolo";
/// 只给测试用的开关：`agents.mock.env` 里这一项为 `1` 时 mock 才声明审查器，`review-*` 脚本行才生效。
/// mock 在正式构建里也注册、可以被配置打开，而它的「已审查」状态完全由 prompt 里的文字驱动，
/// 所以默认必须关着：否则对端节点发来的文字能让一条命令被当成审查过。
/// 走每个 daemon 实例自己的 agent 配置，不用进程全局的环境变量（测试之间会互相干扰）。
pub const REVIEWER_ENV: &str = "ANYCON_MOCK_REVIEWER";
pub const ENABLE_HINT: &str = "set agents.mock.enabled = true or ANYCON_MOCK_AGENT=1";

type ProjectSessions = HashMap<PathBuf, HashMap<String, NativeSession>>;

#[derive(Debug, Default, Clone)]
pub struct MockAdapter {
    sessions: Arc<Mutex<ProjectSessions>>,
}

impl MockAdapter {
    pub fn new() -> Self {
        Self::default()
    }
}

/// 这份配置是否为测试打开了审查器。
pub(crate) fn reviewer_enabled(config: &AdapterConfig) -> bool {
    config.env.get(REVIEWER_ENV).is_some_and(|v| v == "1")
}

fn choice(id: &str, label: &str) -> Choice {
    Choice { id: id.to_string(), label: label.to_string(), description: None }
}

/// 内置模型表（`spawn` 解析默认值也用它，不依赖 daemon 传来的 `agent_info`）。
pub(crate) fn builtin_models() -> Vec<ModelInfo> {
    vec![
        ModelInfo {
            id: MODEL_LARGE.into(),
            label: "Mock Large".into(),
            description: Some("Deterministic mock model with thinking".into()),
            default: true,
            thinking: Some(ThinkingOptions {
                options: vec![choice("low", "Low"), choice("high", "High")],
                default: Some("high".into()),
            }),
            tags: vec![],
        },
        ModelInfo {
            id: MODEL_SMALL.into(),
            label: "Mock Small".into(),
            description: Some("Deterministic mock model without thinking".into()),
            default: false,
            thinking: None,
            tags: vec![],
        },
    ]
}

/// 内置模型 + `config.additional_models`（按 id 去重，内置的在前）。`probe` 和会话解析设置时都用它，
/// 所以 `additional_models` 里的模型既能被探测到，也能真的被选用。
pub(crate) fn models_with(config: &AdapterConfig) -> Vec<ModelInfo> {
    let mut models = builtin_models();
    for m in &config.additional_models {
        if !models.iter().any(|x| x.id == m.id) {
            models.push(m.clone());
        }
    }
    models
}

fn builtin_modes() -> Vec<ModeInfo> {
    vec![
        ModeInfo {
            id: MODE_ASK.into(),
            label: "Ask".into(),
            description: Some("Ask before running commands".into()),
            default: true,
            risk: ModeRisk::Normal,
            unattended: true,
        },
        ModeInfo {
            id: MODE_PLAN.into(),
            label: "Plan".into(),
            description: Some("Plan only, never run anything".into()),
            default: false,
            risk: ModeRisk::Safe,
            unattended: false,
        },
        ModeInfo {
            id: MODE_YOLO.into(),
            label: "YOLO".into(),
            description: Some("Run everything without asking".into()),
            default: false,
            risk: ModeRisk::Dangerous,
            unattended: false,
        },
    ]
}

fn builtin_options() -> Vec<ConfigOption> {
    vec![
        ConfigOption {
            id: "verbose".into(),
            label: "Verbose".into(),
            description: Some("Add an extra line to every reply".into()),
            kind: ConfigOptionKind::Bool,
            choices: vec![],
            default: serde_json::Value::Bool(false),
        },
        // Twin 派出的会话固定带它（daemon.md § 26.2）：mock 不会 push，只在回显里写出来
        ConfigOption {
            id: "no_push".into(),
            label: "No push".into(),
            description: Some("Never push or open a pull request (echoed as no_push=on)".into()),
            kind: ConfigOptionKind::Bool,
            choices: vec![],
            default: serde_json::Value::Bool(false),
        },
    ]
}

#[async_trait::async_trait]
impl Adapter for MockAdapter {
    fn id(&self) -> &'static str {
        ID
    }

    fn label(&self) -> &'static str {
        "Mock Agent"
    }

    fn driver(&self) -> &'static str {
        "mock"
    }

    async fn probe(&self, ctx: &ProbeContext) -> AgentInfo {
        let mut info = AgentInfo {
            host: None,
            id: ID.into(),
            label: self.label().into(),
            driver: self.driver().into(),
            enabled: ctx.config.enabled,
            status: AgentStatus::Ready,
            version: Some(env!("CARGO_PKG_VERSION").to_string()),
            path: None,
            issue: None,
            models: vec![],
            commands: Vec::new(),
            allow_custom_model: false,
            modes: vec![],
            options: vec![],
            capabilities: AgentCapabilities { mirrorable: true, ..Default::default() },
            probed_at_ms: now_ms(),
        };
        if !ctx.config.enabled {
            info.status = AgentStatus::Disabled;
            info.issue = Some(AgentIssue {
                code: "disabled".into(),
                message: "the mock agent is disabled".into(),
                hint: Some(ENABLE_HINT.into()),
            });
            return info;
        }
        info.models = models_with(&ctx.config);
        info.modes = builtin_modes();
        info.options = builtin_options();
        info.capabilities = AgentCapabilities {
            resume: true,
            interrupt: true,
            interject: false,
            task_control: false,
            attachments: crate::common::IMAGE_MIMES.iter().map(|m| m.to_string()).collect(),
            thinking_stream: true,
            usage: true,
            structured_output: false,
            env: false,
            rewind: true,
            rewind_files: true,
            fork: true,
            import: true,
            // 回显里能看到 `system_prompt_append`（README 的「回显」一节）
            system_prompt: true,
            mirrorable: true,
            // 只有测试通过 `REVIEWER_ENV` 打开时才声明（见该常量的说明）
            mirror_reviewer: reviewer_enabled(&ctx.config),
            oneshot: true,
        };
        info
    }

    async fn oneshot(
        &self,
        req: anycon_agent_api::OneshotRequest,
    ) -> std::result::Result<anycon_agent_api::OneshotReply, anycon_agent_api::OneshotError> {
        use anycon_agent_api::{OneshotError, OneshotReply};
        use base64::Engine;
        if !req.config.enabled {
            return Err(OneshotError::Unsupported);
        }
        let text = if let Some((_, script)) = req.prompt.split_once("MOCK_ONESHOT:") {
            let encoded = script.split_whitespace().next().ok_or(OneshotError::Failed)?;
            String::from_utf8(
                base64::engine::general_purpose::STANDARD.decode(encoded).map_err(|_| OneshotError::Failed)?,
            )
            .map_err(|_| OneshotError::Failed)?
        } else {
            r#"{"rules":[]}"#.into()
        };
        Ok(OneshotReply { text, input_tokens: Some(0), output_tokens: Some(0), cost_usd: Some(0.0) })
    }

    async fn list_native_sessions(&self, req: NativeSessionListRequest) -> Result<SessionImportListResult> {
        use base64::Engine;
        use sha2::{Digest, Sha256};
        let offset = crate::common::native::offset(req.cursor.as_deref())?;
        let path = req.cwd.to_string_lossy();
        let hash = Sha256::digest(path.as_bytes());
        let digest = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(&hash[..12]);
        let mut sessions: HashMap<_, _> = self.sessions.lock().unwrap().get(&req.cwd).cloned().unwrap_or_default();
        for index in 1..=3 {
            let id = format!("mock-native-{digest}-{index}");
            sessions.entry(id.clone()).or_insert_with(|| NativeSession {
                agent_session_id: id,
                title: Some(format!("Mock terminal session {index}")),
                preview: Some(format!("A terminal conversation in the mock agent ({index})")),
                updated_ms: 1_700_000_000_000 - index * 60_000,
                created_ms: None,
                imported_session_id: None,
            });
        }
        let mut sessions: Vec<_> = sessions.into_values().collect();
        crate::common::native::sort(&mut sessions);
        Ok(crate::common::native::page(sessions, offset, req.limit))
    }

    fn native_resume_handle(&self, id: &str) -> Result<ResumeHandle> {
        crate::common::native::resume(id, serde_json::Value::Null)
    }

    fn rewind_unavailable(&self, position: &serde_json::Value, files: bool) -> Option<&'static str> {
        (files && position.get("file").is_none()).then_some("no_rewind_point")
    }

    async fn rewind_files(
        &self,
        req: SpawnRequest,
        position: &serde_json::Value,
    ) -> std::result::Result<(), anycon_agent_api::FileRewindError> {
        let checkpoint = position
            .get("file")
            .ok_or_else(|| anycon_agent_api::FileRewindError::before_start("missing mock file checkpoint"))?
            .as_str()
            .map(str::to_owned);
        tokio::task::spawn_blocking(move || session::restore_file(&req.cwd, checkpoint.as_deref()))
            .await
            .map_err(|e| anycon_agent_api::FileRewindError::before_start(e.to_string()))?
            .map_err(|e| anycon_agent_api::FileRewindError::before_start(e.to_string()))
    }

    async fn rewind_conversation(
        &self,
        req: SpawnRequest,
        position: &serde_json::Value,
    ) -> Result<anycon_agent_api::ConversationRewind> {
        let mut resume = req.resume.ok_or(AdapterError::RewindUnavailable("no_rewind_point"))?;
        resume.launch_args["mock_rewind"] = position["turn"].clone();
        Ok(anycon_agent_api::ConversationRewind { resume, deferred: true })
    }

    async fn spawn(&self, req: SpawnRequest) -> Result<Box<dyn AgentHandle>> {
        if !req.config.enabled {
            return Err(AdapterError::Spawn(format!("mock agent is disabled: {ENABLE_HINT}")));
        }
        self.validate_settings(&req.agent_info, &req.settings)?;
        let local_cwd =
            req.workspace.is_none().then(|| dunce::canonicalize(&req.cwd).unwrap_or_else(|_| req.cwd.clone()));
        let handle = session::MockHandle::start(req)?;
        if let (Some(cwd), Some(resume)) = (local_cwd, handle.resume_handle()) {
            let id = resume.agent_session_id;
            self.sessions.lock().unwrap().entry(cwd).or_default().entry(id.clone()).or_insert_with(|| NativeSession {
                agent_session_id: id,
                title: None,
                preview: None,
                updated_ms: now_ms(),
                created_ms: None,
                imported_session_id: None,
            });
        }
        Ok(Box::new(handle))
    }
}

#[async_trait::async_trait]
impl Diagnosable for MockAdapter {
    async fn diagnose(&self, ctx: &ProbeContext) -> (String, Vec<DiagnosticField>) {
        let info = self.probe(ctx).await;
        let fields = vec![
            DiagnosticField { label: "adapter".into(), value: ID.into() },
            DiagnosticField { label: "enabled".into(), value: ctx.config.enabled.to_string() },
            DiagnosticField { label: "status".into(), value: format!("{:?}", info.status).to_lowercase() },
            DiagnosticField { label: "models".into(), value: info.models.len().to_string() },
        ];
        (fields_to_text("Mock Agent (mock)", &fields), fields)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::sync::Arc;
    use std::time::Duration;

    pub(crate) fn ctx(enabled: bool) -> ProbeContext {
        ProbeContext {
            env: Arc::new(HashMap::new()),
            config: AdapterConfig { enabled, ..Default::default() },
            deadline: Duration::from_secs(5),
            cheap: false,
            previous: None,
            scratch_dir: std::env::temp_dir(),
        }
    }

    #[test]
    fn only_ask_is_unattended() {
        assert!(builtin_modes().iter().all(|m| m.unattended == (m.id == MODE_ASK)));
    }

    #[tokio::test]
    async fn disabled_by_default_with_hint() {
        let info = MockAdapter::new().probe(&ctx(false)).await;
        assert_eq!(info.status, AgentStatus::Disabled);
        assert!(!info.enabled);
        assert_eq!(info.issue.unwrap().hint.as_deref(), Some(ENABLE_HINT));
        assert!(info.models.is_empty());
    }

    #[tokio::test]
    async fn enabled_probe_shape() {
        let info = MockAdapter::new().probe(&ctx(true)).await;
        assert_eq!(info.status, AgentStatus::Ready);
        assert_eq!(info.models.len(), 2);
        let large = &info.models[0];
        assert_eq!(large.id, "mock-large");
        let th = large.thinking.as_ref().unwrap();
        assert_eq!(th.options.iter().map(|o| o.id.as_str()).collect::<Vec<_>>(), vec!["low", "high"]);
        assert_eq!(th.default.as_deref(), Some("high"));
        assert!(info.models[1].thinking.is_none());
        assert_eq!(info.modes.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), vec!["ask", "plan", "yolo"]);
        assert_eq!(info.modes[0].risk, ModeRisk::Normal);
        assert!(info.modes[0].default);
        assert_eq!(info.modes[1].risk, ModeRisk::Safe);
        assert_eq!(info.modes[2].risk, ModeRisk::Dangerous);
        assert_eq!(info.options.iter().map(|o| o.id.as_str()).collect::<Vec<_>>(), vec!["verbose", "no_push"]);
        assert_eq!(info.options[0].kind, ConfigOptionKind::Bool);
        let c = &info.capabilities;
        assert!(c.resume && c.interrupt && c.thinking_stream && c.usage && c.mirrorable);
        assert!(!c.interject);
        assert!(!c.mirror_reviewer);
        assert_eq!(c.attachments, vec!["image/png", "image/jpeg", "image/gif", "image/webp"]);
    }

    #[tokio::test]
    async fn reviewer_is_declared_only_when_the_test_switch_is_on() {
        let mut on = ctx(true);
        on.config.env.insert(REVIEWER_ENV.into(), "1".into());
        assert!(MockAdapter::new().probe(&on).await.capabilities.mirror_reviewer);
        assert!(!MockAdapter::new().probe(&ctx(true)).await.capabilities.mirror_reviewer);
    }
}
