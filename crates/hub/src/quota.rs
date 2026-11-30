//! 配额（仅 `multi`，docs/spec/hub.md § 7.1）：用量快照、`quota_update` 扇出、每日配对记账。
//!
//! `single` 没有配额（`Config.quota` 为 `None`）：这里的函数在 `single` 里要么返回 `None`，要么什么都不做，
//! 调用方不用自己再判断模式。四项配额各自在哪里执行：
//!
//! - **设备 / daemon 数**：配对和接入收尾建新设备那一步，由 [`crate::store::Store::create_devices_within_limits`]
//!   在一个写事务里「数 + 插」，并发收尾不会冲过上限（`pairing::try_finalize`）；
//! - **在线连接数**：永久设备认证时，[`crate::ws::registry::Registry::register_counted`] 在登记的同一把锁里检查；
//! - **每日配对与接入次数**：默认上限只有一份，[`crate::config::Limits::daily_pairings_per_account`]（账号可以单独设，见下）。
//!   规则是「每个成功的撮合恰好记一次」：
//!   `pair_begin` 和 `enroll_begin`（发起一次配对 / 接入）在已知账号时检查并记一次（[`record_pairing_attempt`]），撮合表记住
//!   这次登记记过账了；`pair_join` 先检查（[`pairing_quota_left`]），撮合成立之前如果 host 的登记没记过账（host 是第一次启动、
//!   还没有账号的 daemon），才对加入方的账号检查并记一次，否则不记。输错的短码撮合不成，什么都不记；一次配对也不会让双方
//!   各算一次；滚动 24 小时的窗口；
//! - **用量展示**：`auth_ok.quota`、`quota_update`（[`broadcast`]）和 `GET /api/quota`（[`usage`]）。
//!
//! **生效上限**（ADR-67）：每一项是「账号单独设的值，没有就用全局默认」，只有 [`limits_for`] 和 [`daily_limit_for`]
//! 这一份实现。单独设的值以库（`account_quotas`）为准，内存里留一份（[`QuotaOverrides`]）给不能查库的检查点用；
//! 建设备的事务自己在库里读（[`crate::store::Store::create_devices_within_limits`]）。
//!
//! 日志纪律（docs/spec/hub.md § 10）：配额日志只记哪一项（`limit = "devices"` 之类），不记账号 id、邮箱。

use std::collections::HashMap;
use std::sync::RwLock;

use anycon_protocol::{Control, Quota};
use serde::Serialize;

use crate::app::AppState;
use crate::config::QuotaLimits;
use crate::store::{DeviceLimits, QuotaOverride, StoreResult};

/// 单独配额在内存里的那一份。库是真相：hub 启动时整表读进来（[`QuotaOverrides::load`]），管理员改了之后先写库、
/// 提交之后再改这里（[`QuotaOverrides::set`]）。在线连接数在路由表的锁里检查、每日配对在内存里记，都不能（也不该）查库，
/// 所以读这里。表很小：只有单独设过的账号才有一项。
#[derive(Debug, Default)]
pub struct QuotaOverrides {
    map: RwLock<HashMap<String, QuotaOverride>>,
}

impl QuotaOverrides {
    /// 整体替换（启动时）。空的项不存。
    pub fn load(&self, entries: impl IntoIterator<Item = (String, QuotaOverride)>) {
        *self.map.write().expect("quota overrides") = entries.into_iter().filter(|(_, q)| !q.is_empty()).collect();
    }

    /// 账号单独设的值；没设过是全 `None`。
    pub fn get(&self, account_id: &str) -> QuotaOverride {
        self.map.read().expect("quota overrides").get(account_id).copied().unwrap_or_default()
    }

    /// 写库之后跟着改：全空就去掉这一项。
    pub fn set(&self, account_id: &str, quota: QuotaOverride) {
        let mut map = self.map.write().expect("quota overrides");
        if quota.is_empty() {
            map.remove(account_id);
        } else {
            map.insert(account_id.to_string(), quota);
        }
    }
}

/// 账号此刻生效的数量类上限：单独设的值，没有就用 `ANYCON_QUOTA_*`。`single`（没有配额）是 `None`。
pub fn limits_for(state: &AppState, account_id: &str) -> Option<QuotaLimits> {
    let defaults = state.config.quota?;
    let own = state.quota_overrides.get(account_id);
    Some(QuotaLimits {
        devices: own.devices.unwrap_or(defaults.devices),
        daemons: own.daemons.unwrap_or(defaults.daemons),
        connections: own.connections.unwrap_or(defaults.connections),
    })
}

/// 账号此刻生效的每日配对与接入上限。没配每日上限（`single` 默认）是 `None`；`multi` 里单独设了的以它为准
/// （`single` 不看单独设的值，和别的配额一样）。
pub fn daily_limit_for(state: &AppState, account_id: &str) -> Option<u32> {
    let default = state.config.limits.daily_pairings_per_account?;
    let own = state.config.quota.and_then(|_| state.quota_overrides.get(account_id).daily_pairings);
    Some(own.unwrap_or(default))
}

/// 配额里和「新建设备」有关的两项。
pub fn device_limits(limits: &QuotaLimits) -> DeviceLimits {
    DeviceLimits { devices: limits.devices, daemons: limits.daemons }
}

/// 拼出协议里的 [`Quota`]：`*_max` 都是 `Some`（`multi` 的配额总是有上限；无上限的 `single` 根本不发 `Quota`）。
pub fn build(limits: &QuotaLimits, devices: u32, daemons: u32, connections: usize) -> Quota {
    Quota {
        devices,
        devices_max: Some(limits.devices),
        daemons,
        daemons_max: Some(limits.daemons),
        connections: u32::try_from(connections).unwrap_or(u32::MAX),
        connections_max: Some(limits.connections),
    }
}

/// 账号的设备、daemon 或连接数变了：把新的用量作为 `quota_update` 发给它此刻在线的每条永久连接。
/// `skip_conn` 是刚认证的那条连接（它在 `auth_ok` 里已经拿到了）。`single` 里什么都不做。
///
/// 设备数从库里读，连接数和收件人在发送的同一刻从注册表读：并发的两次变化可能让设备数晚一拍，下一次变化会补正。
/// 没有收件人就不查库（常见情形：账号只有一条连接）。
pub async fn broadcast(state: &AppState, account_id: &str, skip_conn: Option<u64>) {
    let Some(limits) = limits_for(state, account_id) else { return };
    if state.shutdown.is_cancelled() {
        return;
    }
    let has_recipient =
        |conns: &[std::sync::Arc<crate::ws::registry::Conn>]| conns.iter().any(|c| Some(c.id) != skip_conn);
    if !has_recipient(&state.registry.permanent_conns_of(account_id)) {
        return;
    }
    let (devices, daemons) = match state.store.count_devices(account_id).await {
        Ok(counts) => counts,
        Err(e) => {
            tracing::warn!(error = %e, "failed to read device counts for a quota update");
            return;
        }
    };
    let recipients = state.registry.permanent_conns_of(account_id);
    let msg = Control::QuotaUpdate { quota: build(&limits, devices, daemons, recipients.len()) };
    for conn in recipients.iter().filter(|c| Some(c.id) != skip_conn) {
        conn.send_control(&msg);
    }
}

/// 检查并记一次「发起配对 / 接入」（`pair_begin`、`enroll_begin`，已知账号时）。窗口里已经满了返回 `false`
/// （这次不记）。没配每日上限（`single` 默认）永远 `true`。
pub fn record_pairing_attempt(state: &AppState, account_id: &str) -> bool {
    let (Some(window), Some(limit)) = (&state.account_limits.daily_pairings, daily_limit_for(state, account_id)) else {
        return true;
    };
    if window.try_record_within(&account_id.to_string(), limit).is_err() {
        state.metrics.inc(crate::metrics::Counter::QuotaRejected);
        tracing::info!(limit = "daily_pairings", "quota exceeded");
        return false;
    }
    true
}

/// 只检查今天还有没有额度，不记（`pair_join` 加入前，已知账号时）：额度已经满了返回 `false`。
/// 记账不在这里：host 的 `pair_begin` 已经记过的配对，加入方不再花名额；host 没有账号（没记过）的，由撮合表在撮合成立之前
/// 对加入方的账号 [`record_pairing_attempt`]。输错的短码撮合不成，什么都不记。
pub fn pairing_quota_left(state: &AppState, account_id: &str) -> bool {
    let (Some(window), Some(limit)) = (&state.account_limits.daily_pairings, daily_limit_for(state, account_id)) else {
        return true;
    };
    if window.is_full_within(&account_id.to_string(), limit) {
        state.metrics.inc(crate::metrics::Counter::QuotaRejected);
        tracing::info!(limit = "daily_pairings", "quota exceeded");
        return false;
    }
    true
}

/// `GET /api/quota` 的响应。`*_max` 为 `null` 表示不限（`single` 总是）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct QuotaView {
    pub devices: u32,
    pub devices_max: Option<u32>,
    pub daemons: u32,
    pub daemons_max: Option<u32>,
    pub connections: u32,
    pub connections_max: Option<u32>,
    /// 滚动 24 小时内的配对与接入尝试次数。
    pub daily_pairings: u32,
    pub daily_pairings_max: Option<u32>,
}

/// 账号的用量，`single` 里计数照样是真的（上限为 `None`，`daily_pairings` 在没配每日上限时是 0）。
/// 上限是这个账号生效的值（[`limits_for`]、[`daily_limit_for`]）。
pub async fn usage(state: &AppState, account_id: &str) -> StoreResult<QuotaView> {
    let (devices, daemons) = state.store.count_devices(account_id).await?;
    let limits = limits_for(state, account_id);
    let daily = state.account_limits.daily_pairings.as_ref().map_or(0, |window| window.count(&account_id.to_string()));
    Ok(QuotaView {
        devices,
        devices_max: limits.map(|l| l.devices),
        daemons,
        daemons_max: limits.map(|l| l.daemons),
        connections: u32::try_from(state.registry.permanent_count_of(account_id)).unwrap_or(u32::MAX),
        connections_max: limits.map(|l| l.connections),
        daily_pairings: u32::try_from(daily).unwrap_or(u32::MAX),
        daily_pairings_max: daily_limit_for(state, account_id),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_reports_every_limit_and_saturates_the_connection_count() {
        let limits = QuotaLimits { devices: 10, daemons: 3, connections: 5 };
        let q = build(&limits, 4, 2, 3);
        assert_eq!(
            q,
            Quota {
                devices: 4,
                devices_max: Some(10),
                daemons: 2,
                daemons_max: Some(3),
                connections: 3,
                connections_max: Some(5),
            }
        );
        assert_eq!(build(&limits, 0, 0, usize::MAX).connections, u32::MAX);
        assert_eq!(device_limits(&limits), DeviceLimits { devices: 10, daemons: 3 });
    }
}
