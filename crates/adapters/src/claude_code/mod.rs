//! Claude Code adapter：`claude -p --output-format stream-json --input-format stream-json` 双向模式，
//! 权限走 `control_request { subtype: can_use_tool }`（MCP server 的 `elicitation` 请求也交给用户答复）。
//! 细节与对真实 CLI 的观察见 README.md。
//!
//! 模块：`probe`（找二进制、版本、认证、模型清单、诊断）、`models`（CLI 清单 → 模型表，内置表兜底）、`process`（启动参数）、
//! `translate`（stream-json → 事件，纯同步）、`permissions`（权限请求 ↔ 答复）、`tools`（工具分类与渲染字段）、
//! `input`（用户输入 → stream-json 用户消息，含图片附件）、`usage`（账号的用量窗口）、`handle`（`AgentHandle`）。

mod oneshot;
mod rewind;
mod usage;

mod native;
mod workspace;

pub mod commands;
pub mod handle;
pub mod input;
pub mod models;
pub mod permissions;
pub mod probe;
pub mod process;
pub mod tools;
pub mod translate;

use anycon_agent_api::{default_validate, Adapter, AdapterError, AgentHandle, ProbeContext, Result, SpawnRequest};
use anycon_protocol::{AgentInfo, DiagnosticField, SessionSettings};

use crate::diagnose::{fields_to_text, Diagnosable};

pub use handle::{ClaudeHandle, Timings};
pub use probe::{DRIVER, ID, LABEL};

#[derive(Debug, Clone, Default)]
pub struct ClaudeCodeAdapter {
    timings: Timings,
    /// 上一次 `initialize` 问到的模型表，cheap 探测沿用。
    models_memo: std::sync::Arc<probe::CliModelsMemoCell>,
}

impl ClaudeCodeAdapter {
    pub fn new() -> Self {
        Self::default()
    }

    /// 自定义等待时间（测试里把 3 秒 / 5 秒缩短）。
    pub fn with_timings(timings: Timings) -> Self {
        Self { timings, ..Self::default() }
    }
}

#[async_trait::async_trait]
impl Adapter for ClaudeCodeAdapter {
    fn id(&self) -> &'static str {
        ID
    }

    fn label(&self) -> &'static str {
        LABEL
    }

    fn driver(&self) -> &'static str {
        DRIVER
    }

    async fn probe(&self, ctx: &ProbeContext) -> AgentInfo {
        probe::run_probe(ctx, false, &self.models_memo).await.info
    }

    /// 通用校验（模型 / 模式 / 选项存在）+ 会进 argv 的值的检查（字符集、长度、预算有限性），
    /// 这样 daemon 在 `session.create` / `session.set_settings` 时就能以 `invalid_settings` 拒绝。
    fn validate_settings(&self, info: &AgentInfo, settings: &SessionSettings) -> Result<()> {
        default_validate(info, settings)?;
        process::validate_settings_values(settings)
    }

    async fn oneshot(
        &self,
        req: anycon_agent_api::OneshotRequest,
    ) -> std::result::Result<anycon_agent_api::OneshotReply, anycon_agent_api::OneshotError> {
        oneshot::call(req).await
    }

    async fn account_usage(&self, ctx: &ProbeContext) -> Result<Vec<anycon_protocol::UsageWindow>> {
        usage::read(ctx).await
    }

    async fn list_native_sessions(
        &self,
        req: anycon_agent_api::NativeSessionListRequest,
    ) -> Result<anycon_protocol::SessionImportListResult> {
        native::list(req).await
    }

    fn native_resume_handle(&self, id: &str) -> Result<anycon_agent_api::ResumeHandle> {
        native::resume(id)
    }

    fn rewind_unavailable(&self, position: &serde_json::Value, files: bool) -> Option<&'static str> {
        rewind::unavailable(position, files)
    }

    fn fork_boundary(&self, resume: &anycon_agent_api::ResumeHandle) -> Option<serde_json::Value> {
        process::fork_boundary(resume)
    }

    fn rewind_files_disabled(
        &self,
        settings: &SessionSettings,
        config: &anycon_agent_api::AdapterConfig,
    ) -> Option<&'static str> {
        (process::checkpoint_option(settings, config) == Some(&serde_json::Value::Bool(false)))
            .then_some("file_checkpoints_disabled")
    }

    async fn rewind_files(
        &self,
        req: SpawnRequest,
        position: &serde_json::Value,
    ) -> std::result::Result<(), anycon_agent_api::FileRewindError> {
        rewind::restore(req, position, self.timings.file_rewind_timeout).await
    }

    async fn rewind_conversation(
        &self,
        req: SpawnRequest,
        position: &serde_json::Value,
    ) -> Result<anycon_agent_api::ConversationRewind> {
        rewind::conversation(req, position)
    }

    async fn spawn(&self, req: SpawnRequest) -> Result<Box<dyn AgentHandle>> {
        if !req.config.enabled {
            return Err(AdapterError::Spawn("claude-code is disabled in the config".into()));
        }
        let settings = req.workspace.as_ref().map(|_| workspace::settings(&req.settings));
        let settings = settings.as_ref().unwrap_or(&req.settings);
        self.validate_settings(&req.agent_info, settings)?;
        // `req.settings` 是完整目标设置；resume 只从 `req.resume` 取 agent 会话 id，`launch_args` 不参与
        let resume = req.resume.as_ref().filter(|r| r.launch_args[process::REWIND_EMPTY] != true);
        let opts = process::LaunchOptions::resolve(settings, &req.config, &req.agent_info, resume)?;
        let (program, prefix) = process::resolve_program(&req.config, req.agent_info.path.as_deref(), &req.env)?;
        Ok(Box::new(ClaudeHandle::start(&req, opts, program, prefix, self.timings)?))
    }
}

#[async_trait::async_trait]
impl Diagnosable for ClaudeCodeAdapter {
    async fn diagnose(&self, ctx: &ProbeContext) -> (String, Vec<DiagnosticField>) {
        let fields: Vec<DiagnosticField> = probe::diagnose_fields(ctx).await;
        (fields_to_text("Claude Code (claude-code)", &fields), fields)
    }
}
