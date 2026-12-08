//! 项目节点上的镜像 agent。adapter 将源运行与本地工作区工具门合成一个普通会话句柄。

#![deny(missing_docs)]

mod adapter;
mod audit;
mod context;
mod convert;
#[cfg(any(test, feature = "testing"))]
pub mod fake;
pub mod gate;
mod handle;
mod ids;
pub mod source;

pub use adapter::MirrorAdapter;
pub use audit::MirrorAudit;
pub use convert::{AllowedBy, AuditRecord, CallResult, GateOutput, ToolCall};
pub use gate::ToolGate;

#[cfg(test)]
mod tests;
