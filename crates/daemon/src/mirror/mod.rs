//! 项目节点上的镜像 agent。adapter 将源运行与本地工作区工具门合成一个普通会话句柄。
//! `serve` 在源节点 A 上为镜像设备提供运行，`link` 及其余模块在项目节点 B 上工作。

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
pub(crate) mod link;
pub mod serve;
pub mod source;

pub use adapter::MirrorAdapter;
pub(crate) use adapter::TrustFlag;
pub use audit::MirrorAudit;
pub use convert::{AllowedBy, AuditRecord, CallResult, GateOutput, ToolCall};
pub use gate::ToolGate;

#[cfg(test)]
mod tests;

const RUN_NOTICE_CAPACITY: usize = 4096;

fn encoded_size(value: &(impl serde::Serialize + ?Sized)) -> serde_json::Result<usize> {
    #[derive(Default)]
    struct Size(usize);

    impl std::io::Write for Size {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0 += bytes.len();
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    let mut size = Size::default();
    serde_json::to_writer(&mut size, value)?;
    Ok(size.0)
}

fn valid_agent_id(name: &str) -> bool {
    name.len() <= 32
        && name.bytes().next().is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        && name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_'))
}

/// 工具门判断「审查器放行过」时现读的开关：这条连接的 `trust_reviewer` 和源最近的状态里这个 agent 的 `reviewer`。
/// 调用方在每次判断时调用，不缓存。
#[derive(Clone)]
pub(crate) struct Reviewer(std::sync::Arc<dyn Fn() -> bool + Send + Sync>);

impl Reviewer {
    pub(crate) fn new(live: impl Fn() -> bool + Send + Sync + 'static) -> Self {
        Self(std::sync::Arc::new(live))
    }

    /// 两个开关此刻都成立。
    pub(crate) fn live(&self) -> bool {
        (self.0)()
    }
}

/// 运行和工具门使用同一代开关。关掉后立刻重开，旧运行仍然要结束。
#[derive(Clone)]
struct Target {
    config: std::sync::Arc<crate::config::ConfigStore>,
    epoch: u64,
}

impl Target {
    fn enabled(&self) -> bool {
        self.config.mirror_target_epoch() == Some(self.epoch)
    }

    async fn disabled(&self) {
        let mut changes = self.config.subscribe();
        while self.enabled() && changes.changed().await.is_ok() {}
    }
}
