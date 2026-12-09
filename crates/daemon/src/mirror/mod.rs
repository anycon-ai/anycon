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

/// 镜像协议已登记，运行和连接处理尚未启用。
pub(crate) fn not_implemented() -> anycon_protocol::RpcError {
    crate::worktree::err_reason(
        anycon_protocol::ErrorCode::Unsupported,
        "mirror connections are not implemented",
        "not_implemented",
    )
}

/// 以镜像设备身份连接的远端调用方（docs/spec/daemon.md § 28.3）。
pub(crate) fn is_mirror_device(caller: &crate::clients::Caller) -> bool {
    !caller.local && caller.kind == anycon_protocol::DeviceKind::Mirror
}

/// 镜像设备无权调用此方法。
pub(crate) fn mirror_device_forbidden() -> anycon_protocol::RpcError {
    crate::worktree::err_reason(
        anycon_protocol::ErrorCode::Forbidden,
        "method is not available to mirror devices",
        "mirror_device",
    )
}
