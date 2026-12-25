//! ACP client adapter：驱动任何说 [Agent Client Protocol](https://agentclientprotocol.com) v1 的 agent（stdio，换行分隔的
//! JSON-RPC 2.0）——OpenCode、Gemini CLI、Goose、Kimi Code、Qwen Code、Cursor、GitHub Copilot、Pi 等。协议版本、驱动方式、
//! 映射表和已知限制见 README.md。
//!
//! **每个 ACP agent 是一个独立的 adapter 实例**（id 就是它的名字，`config.agents.acp.<id>`）：内置注册表（`registry`）一张，
//! 用户可以覆盖命令、也可以加自己的。**一个 agent 一个进程，服务它的所有会话**（`conn::Pool`）。
//!
//! 模块：`registry`（内置注册表、名字规则）、`rpc`（JSON-RPC 行分类与请求 / 响应对应）、`wire`（`initialize` 响应的宽松解析）、
//! `options`（`configOptions` / `modes` ↔ `AgentInfo`）、`translate`（`session/update` → 事件，纯同步）、`tools`（工具调用归一化）、
//! `diff`（`diff` 内容块 → unified diff）、`permissions`（权限请求 / elicitation ↔ 权限请求）、`conn`（进程、进程池、会话、读任务）、
//! `probe`（探测与诊断）、`handle`（`AgentHandle`）。

pub mod conn;
pub mod diff;
pub mod handle;
mod native;
pub mod options;
pub mod permissions;
pub mod probe;
mod profile;
pub mod registry;
pub mod rpc;
pub mod tools;
pub mod translate;
pub mod wire;
mod workspace;

use std::sync::Arc;

use anycon_agent_api::{
    default_validate, Adapter, AdapterConfig, AdapterError, AgentHandle, ProbeContext, Result, SpawnRequest,
};
use anycon_protocol::{AgentInfo, DiagnosticField, SessionSettings};

use crate::common::bin::resolve_program;
use crate::diagnose::fields_to_text;

pub use conn::Timings;
pub use probe::DRIVER;
use profile::Profile;
pub use profile::ANTIGRAVITY_ID;
pub use registry::{registry_entry, registry_ids, validate_name, RegistryEntry, REGISTRY, RESERVED_NAMES};
pub use workspace::{
    Mirror, ISOLATION_ERROR as MIRROR_ISOLATION_ERROR, MODEL_REQUIRED as MIRROR_MODEL_REQUIRED,
    UNCHECKED_ERROR as MIRROR_UNCHECKED_ERROR,
};

/// 一个 ACP agent。
pub struct AcpAdapter {
    id: String,
    label: String,
    profile: Profile,
    pool: Arc<conn::Pool>,
    mirror: Option<Mirror>,
    timings: Timings,
    memo: probe::ProbeMemo,
}

impl AcpAdapter {
    /// `id`：agent 的名字（注册表里的，或用户在 `[agents.acp.<id>]` 里起的）。
    pub fn new(id: &str) -> Self {
        Self::with_timings(id, Timings::default())
    }

    /// 自定义等待时间（测试里把各种上限缩短）。
    pub fn with_timings(id: &str, timings: Timings) -> Self {
        let profile = Profile::for_id(id);
        let label = profile.label().or_else(|| registry_entry(id).map(|e| e.label)).unwrap_or(id).to_string();
        Self {
            id: id.to_string(),
            label,
            profile,
            mirror: registry_entry(id).and_then(|entry| entry.mirror),
            pool: Arc::new(conn::Pool::new()),
            timings,
            memo: probe::ProbeMemo::default(),
        }
    }

    fn launch(
        &self,
        config: &AdapterConfig,
        env: &Arc<std::collections::HashMap<String, String>>,
        info: &AgentInfo,
    ) -> Result<conn::LaunchSpec> {
        let config_path = self.profile.config_path(&self.id);
        let command = effective_command(&self.id, config).ok_or_else(|| {
            AdapterError::Spawn(format!(
                "no command is configured for the ACP agent {}: set {config_path}.command",
                self.id
            ))
        })?;
        // 探测时选中的路径优先，没有就现找。
        let with_command = AdapterConfig { command: Some(command), ..config.clone() };
        let hint = self
            .profile
            .install_hint()
            .or_else(|| registry_entry(&self.id).map(|e| e.install_hint))
            .map(str::to_owned)
            .unwrap_or_else(|| format!("fix {config_path}.command"));
        let (program, args) = resolve_program(&with_command, info.path.as_deref(), env, &self.id, &hint)?;
        Ok(conn::LaunchSpec { program, args, env: env.clone(), profile: self.profile, mirrored: None, cwd: None })
    }
}

#[async_trait::async_trait]
impl Adapter for AcpAdapter {
    fn id(&self) -> &str {
        &self.id
    }

    fn label(&self) -> &str {
        &self.label
    }

    fn driver(&self) -> &'static str {
        self.profile.driver()
    }

    async fn probe(&self, ctx: &ProbeContext) -> AgentInfo {
        probe::run_probe(ctx, &self.id, &self.label, false, &self.memo).await.info
    }

    /// 通用校验（模型 / 模式 / 选项存在）+ 当前 ACP profile 不支持的字段，
    /// 这样 daemon 在 `session.create` / `session.set_settings` 时就能以 `invalid_settings` 拒绝。
    fn validate_settings(&self, info: &AgentInfo, settings: &SessionSettings) -> Result<()> {
        default_validate(info, settings)?;
        handle::validate_settings_values(settings, self.profile, info.capabilities.system_prompt)
    }

    fn shares_process(&self) -> bool {
        true
    }

    fn validate_settings_change(&self, old: &SessionSettings, new: &SessionSettings) -> Result<()> {
        self.profile.validate_append_change(old, new)
    }

    async fn list_native_sessions(
        &self,
        req: anycon_agent_api::NativeSessionListRequest,
    ) -> Result<anycon_protocol::SessionImportListResult> {
        let launch = self.launch(&req.config, &req.env, &req.agent_info)?;
        native::list(req, launch, self.label.clone(), self.timings).await
    }

    fn native_resume_handle(&self, id: &str) -> Result<anycon_agent_api::ResumeHandle> {
        native_resume(id)
    }

    async fn spawn(&self, req: SpawnRequest) -> Result<Box<dyn AgentHandle>> {
        let mirrored = if req.workspace.is_some() {
            if self.mirror.is_none() {
                anycon_agent_api::reject_workspace(&req)?;
            }
            self.mirror
        } else {
            None
        };
        if !req.config.enabled {
            return Err(AdapterError::Spawn(format!("{} is disabled in the config", self.id)));
        }
        let mut req = req;
        if mirrored.is_some() {
            req.settings = workspace::settings(&req.settings);
        }
        self.validate_settings(&req.agent_info, &req.settings)?;
        let mut launch = self.launch(&req.config, &req.env, &req.agent_info)?;
        if !req.cwd.is_dir() {
            return Err(AdapterError::Spawn(format!("working directory does not exist: {}", req.cwd.display())));
        }
        let (pool, prompt) = if let Some(mirror) = mirrored {
            if !mirror.supports(req.config.command.as_deref()) {
                tracing::warn!(agent = %self.id, check = "command_override", "mirror launch check failed");
                return Err(AdapterError::Unsupported("this ACP command does not support mirroring".into()));
            }
            // 单个运行独占进程，配置、cwd 和工作区 MCP 都不能与普通 ACP 会话共用。
            (Arc::new(conn::Pool::new()), Some(mirror.prepare(&req, &mut launch).await?))
        } else {
            (self.pool.clone(), None)
        };

        // 错误消息里用探测到的名字（自己加的 agent 的名字来自它的 `agentInfo`）
        let label = if req.agent_info.label.is_empty() { self.label.clone() } else { req.agent_info.label.clone() };
        let mirror_prompt = prompt.as_ref().map(|prompt| prompt.text().to_string());
        let connection = pool.acquire(&launch, &label, &self.timings, prompt).await?;
        let (session, opened) = match connection.open_session(&req, &self.timings).await {
            Ok(x) => x,
            Err(e) => {
                pool.release(connection, &self.timings).await;
                return Err(e);
            }
        };
        let mut handle =
            handle::AcpHandle::new(pool, connection.clone(), session.clone(), req.settings.clone(), self.timings);
        // 新会话 / 续接的会话都先把当前设置应用上（和 agent 现在的值一样的不发请求）；应用不上的不让会话失败，
        // 作为可恢复的 `error` 告诉用户，会话照常用 agent 当前的值
        handle.announce_started();
        // 镜像运行：这一代进程读的说明文件里是这段文字，把原文报告给 daemon
        if let Some(text) = mirror_prompt {
            session.emit_event(crate::common::workspace::instructions_event(text));
        }
        let problems =
            handle::apply_settings(&connection.rpc, &session, &req.settings, None, self.timings.request).await;
        for p in problems {
            if mirrored.is_some() && p.field == "model" {
                // 镜像预检核对的是指定模型，不能退回未经这次核对的模型。
                let _ = handle.shutdown().await;
                return Err(AdapterError::Spawn(MIRROR_ISOLATION_ERROR.into()));
            }
            session.emit_event(anycon_protocol::Event::Error {
                code: "agent_setting_failed".to_string(),
                message: format!("{} could not be applied ({}); the agent keeps its own value", p.field, p.reason),
                recoverable: true,
                resets_at_ms: None,
                limit_scope: None,
            });
        }
        if let conn::Opened::ContextReset(why) = opened {
            // 续接不上原来的会话，开了新的：可恢复的提示，不让 turn 失败
            session.emit_event(anycon_protocol::Event::Error {
                code: "agent_context_reset".to_string(),
                message: format!(
                    "{} could not restore this conversation ({why}), so it started a new session: the agent can no longer see what was said before.",
                    self.label
                ),
                recoverable: true,
                resets_at_ms: None,
                limit_scope: None,
            });
        }
        Ok(Box::new(handle))
    }

    async fn diagnose(&self, ctx: &ProbeContext) -> Option<(String, Vec<DiagnosticField>)> {
        let fields = probe::diagnose_fields(ctx, &self.id, &self.label, &self.memo).await;
        Some((fields_to_text(&format!("{} ({})", self.label, self.id), &fields), fields))
    }
}

fn effective_command(id: &str, config: &AdapterConfig) -> Option<String> {
    registry::effective_command(id, config).or_else(|| Profile::for_id(id).default_command().map(str::to_owned))
}

/// 一个 ACP agent 的 adapter。
pub fn adapter_for(id: &str) -> Arc<dyn Adapter> {
    Arc::new(AcpAdapter::new(id))
}

/// 注册表里每个 agent 加上 `extra`（用户在 `[agents.acp.<name>]` 里加的）各一个 adapter，按名字去重；
/// 不合规的名字（见 [`validate_name`]）跳过并警告。
pub fn adapters<I, S>(extra: I) -> Vec<Arc<dyn Adapter>>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    let names = registry_ids().map(str::to_string).chain(extra.into_iter().map(|s| s.as_ref().to_string()));
    for name in names {
        if let Err(why) = validate_name(&name) {
            tracing::warn!(%name, %why, "skipping an ACP agent");
            continue;
        }
        if seen.insert(name.clone()) {
            out.push(adapter_for(&name));
        }
    }
    out
}

fn native_resume(id: &str) -> Result<anycon_agent_api::ResumeHandle> {
    crate::common::native::resume(id, serde_json::Value::Null)
}
