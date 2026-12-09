//! 本地直连的监听地址、试用窗口和握手限制（ADR-80，docs/protocol.md § 12）。

use std::{ops::RangeInclusive, time::Duration};

/// 在 `127.0.0.1` 上按顺序尝试的监听端口，包含两端。
pub const DIRECT_PORTS: RangeInclusive<u16> = 18900..=18909;
/// 直连 WebSocket 的请求路径。
pub const DIRECT_PATH: &str = "/v1/direct";
/// 没有设备完成握手时，试用监听保持开启的时间。
pub const DIRECT_TRIAL_WINDOW: Duration = Duration::from_secs(5 * 60);
/// 同时允许的未完成握手连接数。
pub const DIRECT_MAX_PENDING_HANDSHAKES: usize = 8;
/// 监听端等待一个连接完成握手的最长时间。
pub const DIRECT_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
