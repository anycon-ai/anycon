//! adapter 实现：`claude-code`（stream-json 双向）、`codex`（`codex app-server` JSON-RPC）、`acp`（任何 ACP agent，
//! 每个 agent 一个 adapter 实例）与 `mock`（测试与 E2E）。
//!
//! daemon 通过 [`all_with_acp`] 拿到全部 adapter，按配置决定启用哪些；`mock` 默认 `Disabled`，
//! 由 `agents.mock.enabled = true` 或 `ANYCON_MOCK_AGENT=1` 打开（daemon 把结果写进 `AdapterConfig.enabled`）。
//! 诊断文本走 [`diagnose()`]（ACP 的在 `Adapter::diagnose`）。共用工具在 [`common`]。

use std::sync::Arc;

use anycon_agent_api::Adapter;

pub mod acp;
pub mod claude_code;
pub mod codex;
pub mod common;
mod diagnose;
pub mod mock;

pub use acp::AcpAdapter;
pub use claude_code::ClaudeCodeAdapter;
pub use codex::CodexAdapter;
pub use diagnose::{diagnose, Diagnosable};
pub use mock::MockAdapter;

/// 内置 adapter（claude-code、codex、antigravity、mock）。是否启用由 daemon 按配置决定（mock 的 `probe` 在未启用时返回 `Disabled`）。
pub fn all() -> Vec<Arc<dyn Adapter>> {
    all_with_acp_adapter(&acp::adapter_for)
}

/// [`all`]，内置的 ACP agent（antigravity）由 `acp_adapter` 按 id 造（daemon 的测试用它换上缩短的 [`acp::Timings`]）。
pub fn all_with_acp_adapter(acp_adapter: &dyn Fn(&str) -> Arc<dyn Adapter>) -> Vec<Arc<dyn Adapter>> {
    vec![
        Arc::new(ClaudeCodeAdapter::new()),
        Arc::new(CodexAdapter::new()),
        acp_adapter(acp::ANTIGRAVITY_ID),
        Arc::new(MockAdapter::new()),
    ]
}

/// [`all`] 加上 ACP agent：内置注册表里的，加上 `acp_names`（用户在 `[agents.acp.<name>]` 里加的）。
pub fn all_with_acp<I, S>(acp_names: I) -> Vec<Arc<dyn Adapter>>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut v = all();
    v.extend(acp::adapters(acp_names));
    v
}

#[cfg(test)]
mod tests {
    #[tokio::test]
    async fn unsupported_adapters_reject_workspace_before_launch() {
        use anycon_agent_api::{
            AdapterConfig, AdapterError, SpawnRequest, WorkspaceBinding, WorkspaceCall, WorkspaceCallResult,
            WorkspaceCaller, WorkspaceContext,
        };
        use std::sync::Arc;

        struct NoCaller;
        #[async_trait::async_trait]
        impl WorkspaceCaller for NoCaller {
            async fn call(&self, _: WorkspaceCall) -> WorkspaceCallResult {
                panic!("rejected workspace must not be called");
            }
        }
        for adapter in super::all_with_acp(["custom"]) {
            if matches!(adapter.id(), "mock" | "claude-code" | "codex")
                || super::acp::registry_entry(adapter.id()).is_some_and(|entry| entry.mirror.is_some())
            {
                continue;
            }
            // 构造探测结果，测试无需执行真实 CLI，也不会读机器上的安装情况。
            let info = serde_json::from_value(serde_json::json!({
                "id": adapter.id(), "label": adapter.label(), "driver": adapter.driver(),
                "enabled": true, "status": "ready", "probed_at_ms": 0, "capabilities": anycon_protocol::AgentCapabilities::default(),
            })).unwrap();
            let result = adapter
                .spawn(SpawnRequest {
                    session_id: "test".into(),
                    cwd: std::path::PathBuf::from("unused"),
                    settings: Default::default(),
                    env: Arc::default(),
                    config: AdapterConfig { enabled: true, ..Default::default() },
                    resume: None,
                    fork_from: None,
                    allow_account_switch: false,
                    agent_info: Arc::new(info),
                    workspace: Some(WorkspaceBinding {
                        server: Default::default(),
                        parents: Default::default(),
                        review: None,
                        tools: Vec::new(),
                        context: WorkspaceContext {
                            environment: "remote".into(),
                            claude_md: None,
                            agents_md: None,
                            system_prompt_append: None,
                        },
                        caller: Arc::new(NoCaller),
                    }),
                })
                .await;
            assert!(
                matches!(result, Err(AdapterError::Unsupported(message)) if message == "this agent cannot be mirrored"),
                "{}",
                adapter.id()
            );
        }
    }

    #[test]
    fn acp_agents_are_added_per_name_without_duplicates() {
        let ids: Vec<String> =
            super::all_with_acp(["mine", "opencode", "Bad Name", "codex"]).iter().map(|a| a.id().to_string()).collect();
        assert_eq!(
            ids,
            [
                "claude-code",
                "codex",
                "antigravity",
                "mock",
                "opencode",
                "gemini",
                "goose",
                "kimi",
                "qwen",
                "cursor",
                "copilot",
                "pi",
                "mine"
            ]
        );
        let adapters = super::all_with_acp(Vec::<String>::new());
        assert_eq!(adapters.iter().filter(|a| a.driver() == "acp").count(), 8);
    }

    #[test]
    fn all_lists_every_builtin_adapter() {
        let ids: Vec<String> = super::all().iter().map(|a| a.id().to_string()).collect();
        assert_eq!(ids, vec!["claude-code", "codex", "antigravity", "mock"]);
    }
}
