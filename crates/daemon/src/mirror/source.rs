//! 镜像源的运行接口。请求只含源需要的字段，运行事件和工具调用共用一条有序通道。

use std::sync::Arc;

use anycon_agent_api::{AgentEvent, PermissionDecision, SettingsApply};
use anycon_protocol::{AgentIssue, AgentStatus, ModelInfo, SessionSettings, TurnDoneReason, Usage};
use tokio::sync::{mpsc, watch};

use super::{CallResult, ToolCall};
use crate::wstools::ToolSpec;

/// 源公开的一个 agent，不含登录身份、环境或安装路径。
#[derive(Clone)]
pub struct SourceAgent {
    /// 源上的标识。
    pub id: String,
    /// 显示名称。
    pub label: String,
    /// 安装版本。
    pub version: Option<String>,
    /// 当前可用性。
    pub status: AgentStatus,
    /// 不可用的原因。
    pub issue: Option<AgentIssue>,
    /// 模型、思考等级及缺省值。
    pub models: Vec<ModelInfo>,
    /// 支持用户直接指定模型。
    pub allow_custom_model: bool,
    /// 源声明这个 agent 有能用的审查器（docs/spec/daemon.md § 29.14）。
    pub reviewer: bool,
}

/// 源需要的设置。权限模式属于项目所在节点，源只知道这个运行要不要用审查器。
#[derive(Clone, Default, PartialEq, Eq)]
pub struct SourceSettings {
    /// 模型标识。
    pub model: Option<String>,
    /// 思考等级。
    pub thinking: Option<String>,
    /// 会话的模式是 `auto`：要源上的审查器审查要审的工具。
    pub review: bool,
}

impl From<&SessionSettings> for SourceSettings {
    fn from(settings: &SessionSettings) -> Self {
        Self {
            model: settings.model.clone(),
            thinking: settings.thinking.clone(),
            review: settings.mode.as_deref() == Some(crate::wstools::policy::Mode::Auto.id()),
        }
    }
}

/// 源建立或续接对话时使用的项目上下文。
#[derive(Clone)]
pub struct SourceContext {
    /// 项目所在机器和工作目录的说明。
    pub environment: String,
    /// 根目录的 CLAUDE.md。
    pub claude_md: Option<String>,
    /// 根目录的 AGENTS.md。
    pub agents_md: Option<String>,
    /// 会话设置追加的系统提示。
    pub system_prompt_append: Option<String>,
}

/// 一次拉起或续接。
#[derive(Clone)]
pub struct SourceSpawn {
    /// 镜像节点生成并保存的运行标识。
    pub run_id: String,
    /// 源上的 agent 标识。
    pub agent: String,
    /// 模型和思考等级。
    pub settings: SourceSettings,
    /// 每次拉起时重新收集的上下文。
    pub context: SourceContext,
    /// 交给模型的工作区工具表。
    pub tools: Vec<ToolSpec>,
}

/// § 29.3 的拒绝原因。
#[derive(Clone, Debug, thiserror::Error, PartialEq, Eq)]
pub enum Refusal {
    /// agent 或模型不在范围内。
    #[error("out_of_scope")]
    OutOfScope,
    /// 没有并发名额。
    #[error("no_capacity")]
    NoCapacity,
    /// 本日额度用完。
    #[error("budget")]
    Budget,
    /// 源暂停了这条连接。
    #[error("paused")]
    Paused,
    /// 源关闭了镜像。
    #[error("source_off")]
    SourceOff,
    /// 源上的 agent 不可用。
    #[error("agent_not_ready")]
    AgentNotReady,
    /// 同一运行已在处理其他请求。
    #[error("busy")]
    Busy,
    /// 该连接的拉起次数已到上限。
    #[error("rate_limited")]
    RateLimited,
    /// 运行属于另一台镜像设备。
    #[error("mirror_device")]
    RunOwnedByAnotherDevice,
    /// 源上这个 agent 现在没有审查器，拒绝了 `review = true` 的请求。
    #[error("no_reviewer")]
    NoReviewer,
    /// 对端返回了本节点不认识的拒绝码。
    #[error("{0}")]
    Unknown(String),
}

/// 源操作错误。不把会话内容放进错误或日志。
#[derive(Debug, thiserror::Error)]
pub enum SourceError {
    /// 运行或连接已经丢失。
    #[error("mirror source offline")]
    Offline,
    /// hub 拒绝了已被吊销的镜像设备身份。
    #[error("mirror device revoked")]
    Revoked,
    /// 源不再接受此镜像设备。
    #[error("mirror source did not accept this device")]
    Refused,
    /// 源拒绝了操作请求。
    #[error("{0}")]
    Rejected(Refusal),
    /// 其他源端错误。
    #[error("mirror source error")]
    Other,
}

/// 单个源操作的结果。
pub type SourceResult<T> = Result<T, SourceError>;

/// 项目节点分配的轮次。续接同一运行时也会换连接代。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UserTurnId {
    /// 本次连接的随机标记。
    pub generation: uuid::Uuid,
    /// 句柄内从 1 开始递增的序号。
    pub sequence: u64,
}

/// 两端独立分配轮次号，取消和结束都保留发起方。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnId {
    /// 项目节点发消息开启的轮次。
    User(UserTurnId),
    /// 源自发开启的轮次，标记由源在运行内唯一分配。
    Source(u64),
}

/// 来自同一次运行的有序推送。
pub enum SourceEvent {
    /// 普通源事件须经句柄过滤。轮次边界只能使用带标记的推送。
    Agent(Box<AgentEvent>),
    /// 源在后台任务结束等情况下自发开轮。
    TurnStarted(u64),
    /// 原样回传所属轮次的标记。
    TurnDone {
        /// 开轮时分配的标记。
        turn: TurnId,
        /// 完成原因。
        reason: TurnDoneReason,
        /// 本轮用量。
        usage: Option<Usage>,
    },
    /// 在项目节点执行的工具调用。
    Call(ToolCall),
    /// 源撤回调用。
    CallCancel(String),
}

impl From<AgentEvent> for SourceEvent {
    fn from(event: AgentEvent) -> Self {
        Self::Agent(Box::new(event))
    }
}

/// 每个运行专属的事件接收端。
pub struct SourceEvents(EventReceiver);

enum EventReceiver {
    #[cfg(any(test, feature = "testing"))]
    Local(mpsc::Receiver<SourceEvent>, u64),
    Network(super::link::RunEvents),
}

impl SourceEvents {
    pub(crate) fn network(events: super::link::RunEvents) -> Self {
        Self(EventReceiver::Network(events))
    }

    pub(crate) fn len(&self) -> usize {
        match &self.0 {
            #[cfg(any(test, feature = "testing"))]
            EventReceiver::Local(events, _) => events.len(),
            EventReceiver::Network(events) => events.len(),
        }
    }

    // 已取走和已入队的位置。断流时被丢弃的尾部不会进入下一条流。
    pub(crate) fn positions(&self) -> (u64, u64) {
        match &self.0 {
            #[cfg(any(test, feature = "testing"))]
            EventReceiver::Local(events, consumed) => (*consumed, *consumed + events.len() as u64),
            EventReceiver::Network(events) => events.positions(),
        }
    }

    #[cfg(test)]
    pub(crate) fn is_closed(&self) -> bool {
        match &self.0 {
            EventReceiver::Local(events, _) => events.is_closed(),
            EventReceiver::Network(events) => events.is_closed(),
        }
    }

    pub(crate) fn try_recv(&mut self) -> Result<SourceEvent, mpsc::error::TryRecvError> {
        match &mut self.0 {
            #[cfg(any(test, feature = "testing"))]
            EventReceiver::Local(events, consumed) => {
                let event = events.try_recv()?;
                *consumed += 1;
                Ok(event)
            }
            EventReceiver::Network(events) => events.try_recv(),
        }
    }

    /// 等待一个事件。事件流断开时返回 `None`。
    pub async fn recv(&mut self) -> Option<SourceEvent> {
        match &mut self.0 {
            #[cfg(any(test, feature = "testing"))]
            EventReceiver::Local(events, consumed) => {
                let event = events.recv().await?;
                *consumed += 1;
                Some(event)
            }
            EventReceiver::Network(events) => events.recv().await,
        }
    }
}

#[cfg(any(test, feature = "testing"))]
impl From<mpsc::Receiver<SourceEvent>> for SourceEvents {
    fn from(events: mpsc::Receiver<SourceEvent>) -> Self {
        Self(EventReceiver::Local(events, 0))
    }
}

/// 运行的控制端和专属接收端。
pub struct StartedRun {
    /// 本次运行的控制接口。
    pub run: Arc<dyn SourceRun>,
    /// 来自源的事件。关闭表示源离线。
    pub events: SourceEvents,
    /// 撤掉运行时独立于事件队列通知句柄，避免消费失效的工作区调用。
    pub disconnected: Option<watch::Receiver<bool>>,
}

/// 同一个节点提供的 agent 和运行。
#[async_trait::async_trait]
pub trait MirrorSource: Send + Sync {
    /// 获取本连接范围内各 agent 的可用性、模型和思考等级。
    async fn status(&self, refresh: bool) -> SourceResult<Vec<SourceAgent>>;
    /// 启动或续接。保持后续事件有序，项目节点自行公布续接句柄。
    async fn spawn(&self, req: SourceSpawn) -> SourceResult<StartedRun>;
    /// 源最近一次的状态是否说这个 agent 有审查器。调用时现读，不等网络；离线、暂停、没有状态一律为假。
    fn reviewer(&self, _agent: &str) -> bool {
        false
    }
}

/// 一次运行的 RPC。控制响应独立于推送消费；这些方法只等源接收操作。
/// 每次成功的 `send` 恰好对应一个带同一编号的 `TurnDone`。源自发的一轮还在运行时，消息排在该轮之后。
/// 已结束的轮次收到 `cancel` 时无操作，不再发送结束事件。源自发轮次的标记在整个运行内唯一，跨重连也不重复。
/// 不同工作区调用的 `call_id` 在整个运行内唯一。工具门自行生成历史事件 id，与源给的 `tool_use_id` 无关。
#[async_trait::async_trait]
pub trait SourceRun: Send + Sync {
    /// 运行已断开时的原因。
    fn disconnect_reason(&self) -> SourceError {
        SourceError::Offline
    }

    /// 开始一轮。
    async fn send(&self, turn_id: UserTurnId, message_id: &str, text: &str) -> SourceResult<()>;
    /// 答复源自己的权限请求；迟到或已撤回的答复成功空操作。
    async fn respond(&self, request_id: &str, decision: PermissionDecision) -> SourceResult<()>;
    /// 交付一次调用的结果，源按调用标识去重。
    async fn result(&self, result: CallResult) -> SourceResult<()>;
    /// 取消当前轮；源用 TurnDone 确认结束。
    async fn cancel(&self, turn_id: TurnId) -> SourceResult<()>;
    /// 改变模型或思考等级。
    async fn set_settings(&self, settings: SourceSettings) -> SourceResult<SettingsApply>;
    /// 停止进程，保留运行记录。
    async fn shutdown(&self) -> SourceResult<()>;
    /// 同 [`SourceRun::shutdown`]，但向源要应答最多等 `limit`。缺省实现不另设期限。
    async fn shutdown_within(&self, _limit: std::time::Duration) -> SourceResult<()> {
        self.shutdown().await
    }
}
