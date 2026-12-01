//! ACP 的 agent 专属约定。通用 profile 不采用上游未标准化的行为。

use anycon_agent_api::{AdapterError, Result};
use anycon_protocol::SessionSettings;
use serde_json::{json, Value};

use super::wire::AgentCaps;

pub const ANTIGRAVITY_ID: &str = "antigravity";
const ANTIGRAVITY_LABEL: &str = "Antigravity CLI";
pub const ANTIGRAVITY_LOGIN: &str =
    "Run `agy` once to log in, or run `agy acp --login`; for API key authentication set `GEMINI_API_KEY`.";

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) enum Profile {
    #[default]
    Generic,
    Antigravity,
}

impl Profile {
    pub fn for_id(id: &str) -> Self {
        if id == ANTIGRAVITY_ID {
            Self::Antigravity
        } else {
            Self::Generic
        }
    }

    pub fn driver(self) -> &'static str {
        match self {
            Self::Generic => super::probe::DRIVER,
            Self::Antigravity => "antigravity-acp",
        }
    }

    pub fn label(self) -> Option<&'static str> {
        (self == Self::Antigravity).then_some(ANTIGRAVITY_LABEL)
    }

    pub fn default_command(self) -> Option<&'static str> {
        (self == Self::Antigravity).then_some("agy acp")
    }

    pub fn install_hint(self) -> Option<&'static str> {
        (self == Self::Antigravity).then_some(if cfg!(windows) {
            "irm https://antigravity.google/cli/install.ps1 | iex"
        } else {
            "curl -fsSL https://antigravity.google/cli/install.sh | bash"
        })
    }

    pub fn config_path(self, id: &str) -> String {
        match self {
            Self::Generic => format!("agents.acp.{id}"),
            Self::Antigravity => format!("agents.{id}"),
        }
    }

    pub fn supports_append(self, caps: &AgentCaps) -> bool {
        self == Self::Antigravity
            && caps.meta.pointer("/antigravity/systemPrompt/append").and_then(Value::as_bool) == Some(true)
    }

    pub fn validate_append_change(self, old: &SessionSettings, new: &SessionSettings) -> Result<()> {
        if self == Self::Antigravity
            && old.system_prompt_append.as_deref().unwrap_or_default()
                != new.system_prompt_append.as_deref().unwrap_or_default()
        {
            // agy 把 session/new 的追加保存到会话，续接只能再叠一层，不能替换或清除原来的文字。
            return Err(AdapterError::InvalidSettings {
                field: "system_prompt_append".into(),
                reason: "Antigravity saves the system prompt append when it creates a session. Start a new session to change it.".into(),
            });
        }
        Ok(())
    }

    pub fn add_append(self, params: &mut Value, append: &str) {
        if self == Self::Antigravity {
            params["_meta"] = json!({"antigravity": {"systemPrompt": {"append": append}}});
        }
    }
}
