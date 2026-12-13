//! 判断后端的公开状态和错误：只含元数据，不含地址、密钥、提示或回应。

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum JudgeBackendKind {
    Api,
    Agent,
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum JudgeApiFormat {
    Anthropic,
    Openai,
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum JudgeProblem {
    NoKey,
    AgentMissing,
    AgentUnsupported,
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum JudgeErrorCode {
    Timeout,
    Network,
    Http,
    Auth,
    RateLimited,
    BadOutput,
    AgentFailed,
    Cancelled,
    Internal,
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct JudgeInfo {
    pub backends: Vec<JudgeBackendInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extract: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub triage: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub advisor: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flow: Option<String>,
    pub daily_calls: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct JudgeBackendInfo {
    pub name: String,
    pub kind: JudgeBackendKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format: Option<JudgeApiFormat>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<JudgeProblem>,
    /// 可以用 `node.set_judge_backend` / `node.delete_judge_backend` 远程改 / 删。用环境变量里的密钥（`api_key_env`）
    /// 或回环 `http` 地址的后端是在机器上定义的，只能在机器上改，这里是 `false`。旧 daemon 不给，读作 `false`。
    #[serde(default)]
    pub remote_editable: bool,
    /// 生效的单次调用时限（毫秒），含缺省值。旧 daemon 不给。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<u64>,
    /// 生效的思考深度；只有 `anthropic` 格式且设了才给。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<JudgeEffort>,
    /// 生效的输出 token 上限；只有 `api` 后端给。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_output_tokens: Option<u32>,
}

/// `anthropic` 格式后端的思考深度（`effort`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum JudgeEffort {
    Low,
    Medium,
    High,
    Xhigh,
    Max,
}

/// `node.set_judge_backend` 参数：新建或整体替换 `[judge.backends.<name>]`，字段和 `config.toml` 里的一一对应。
/// 刻意没有 `api_key_env`：远程调用方可以把 `base_url` 指向自己的服务器、再指定本机任意环境变量，daemon 就会把它发出去。
///
/// - `kind = agent`：`agent` 必填（本节点配置里有的 agent id），`model` / `timeout` 可选；带了 api 专用的字段 → `invalid`。不需要主人确认。
/// - `kind = api`：`format`、`model` 必填；`base_url` 可选（缺省按格式），必须是 `https`；`max_output_tokens` / `effort` / `timeout` 可选。
///   `api_key` 新建时必填；替换已有的 api 后端时可以省略以沿用已存的密钥，但只有 `format` 和生效的 `base_url` 都没变才行，
///   否则 `invalid`（`data.field = "api_key"`，`data.reason = "key_required"`）。必须带 `password` 做主人确认。
///
/// 错误：
/// - `invalid`：参数不合法（`data.field` 是字段名）；`name` 不合法、后端已满 20 个；
/// - `forbidden`：`data.reason = "local_backend"`（已有的同名后端是在机器上定义的）、`env_override`（`judge.backends` 被 `ANYCON_*` 覆盖）；
///   主人确认没通过时 `data.field = "password"`，`data.reason` 同 `node.set_config`（`owner_required` / `owner_password_unset` /
///   `owner_password_untrusted` / `owner_backoff`（带 `data.retry_after_ms`）/ `owner_wrong_password`）。
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct NodeSetJudgeBackendParams {
    /// 1–40 个字符，`[A-Za-z0-9_-]`。
    pub name: String,
    pub kind: JudgeBackendKind,
    /// `kind = agent`：agent id。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// 时限，如 `"2m"`（10s–60m）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout: Option<String>,
    /// `kind = api`：回应格式。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format: Option<JudgeApiFormat>,
    /// `kind = api`：服务地址，必须是 `https`；缺省按格式。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    /// `kind = api`：密钥。只写不读：任何结果、日志、审计、错误里都没有它。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_output_tokens: Option<u32>,
    /// 只有 `format = anthropic` 能设。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<JudgeEffort>,
    /// 节点口令，`kind = api` 时的主人确认。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password: Option<String>,
}

impl std::fmt::Debug for NodeSetJudgeBackendParams {
    /// 密钥和口令不进 Debug 输出（日志、panic 信息）；地址也不输出。
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NodeSetJudgeBackendParams")
            .field("name", &self.name)
            .field("kind", &self.kind)
            .field("agent", &self.agent)
            .field("model", &self.model)
            .field("timeout", &self.timeout)
            .field("format", &self.format)
            .field("base_url", &self.base_url.as_ref().map(|_| "<omitted>"))
            .field("api_key", &self.api_key.as_ref().map(|_| "<redacted>"))
            .field("max_output_tokens", &self.max_output_tokens)
            .field("effort", &self.effort)
            .field("password", &self.password.as_ref().map(|_| "<redacted>"))
            .finish()
    }
}

/// `node.delete_judge_backend` 参数。名字不存在 → `not_found`；是在机器上定义的后端 → `forbidden`（`data.reason = "local_backend"`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct NodeDeleteJudgeBackendParams {
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct JudgeError {
    pub code: JudgeErrorCode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<u16>,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize, schemars::JsonSchema)]
pub struct JudgeUsage {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_usd: Option<f64>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn future_enum_values_are_accepted() {
        let value = serde_json::json!("future");
        assert_eq!(serde_json::from_value::<JudgeBackendKind>(value.clone()).unwrap(), JudgeBackendKind::Unknown);
        assert_eq!(serde_json::from_value::<JudgeApiFormat>(value.clone()).unwrap(), JudgeApiFormat::Unknown);
        assert_eq!(serde_json::from_value::<JudgeProblem>(value.clone()).unwrap(), JudgeProblem::Unknown);
        assert_eq!(serde_json::from_value::<JudgeErrorCode>(value.clone()).unwrap(), JudgeErrorCode::Unknown);
        assert_eq!(
            serde_json::from_value::<crate::ExtractTrigger>(value.clone()).unwrap(),
            crate::ExtractTrigger::Unknown
        );
        assert_eq!(serde_json::from_value::<crate::ExtractRunStatus>(value).unwrap(), crate::ExtractRunStatus::Unknown);
    }

    #[test]
    fn old_nodes_and_optional_usage_remain_compatible() {
        let node: crate::NodeInfo = serde_json::from_value(serde_json::json!({
            "node_id":"n", "name":"n", "version":"1", "protocol_version":1, "platform":"test",
            "started_at_ms":1, "capabilities":{"workspace":true,"fs":true,"search":true,"blobs":true,"audit":true}
        }))
        .unwrap();
        assert!(node.judge.is_none());
        assert!(!node.capabilities.rule_extract);
        assert_eq!(serde_json::to_value(JudgeUsage::default()).unwrap(), serde_json::json!({}));
        let result: crate::RuleExtractResult = serde_json::from_value(serde_json::json!({"points":0})).unwrap();
        assert!(result.run.is_none());
        let params: crate::RuleExtractRunsParams = serde_json::from_value(serde_json::json!({})).unwrap();
        assert!(params.session_id.is_none() && params.limit.is_none());
    }
}
