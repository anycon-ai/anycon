//! 项目节点上的镜像 agent。adapter 将源运行与本地工作区工具门合成一个普通会话句柄。
//! `serve` 在源节点 A 上为镜像设备提供运行，其余模块在项目节点 B 上工作。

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
pub mod serve;
pub mod source;

pub use adapter::MirrorAdapter;
pub use audit::MirrorAudit;
pub use convert::{AllowedBy, AuditRecord, CallResult, GateOutput, ToolCall};
pub use gate::ToolGate;

#[cfg(test)]
mod tests;

/// 镜像协议已登记，运行和连接处理尚未启用。
pub(crate) fn not_implemented() -> anycon_protocol::RpcError {
    crate::worktree::err_reason(
        anycon_protocol::ErrorCode::Unsupported,
        "mirror connections are not implemented",
        "not_implemented",
    )
}
