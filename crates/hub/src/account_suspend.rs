//! 管理员对别人账号的处置（docs/spec/hub.md § 2.4、§ 2.7，ADR-67）：停用 / 恢复账号、踢掉它的浏览器会话。
//! 吊销它的设备走 [`crate::app::AppState::revoke_device_by_admin`]，单独配额在 [`crate::quota`]。
//!
//! 停用的顺序和删账号（[`crate::account_delete`]）一样，先库后内存：
//!
//! 1. 库里一个事务（[`crate::store::Store::suspend_account`]）：写停用的三列，删掉这个账号的浏览器会话和预览令牌；
//! 2. 路由表里，同一把锁内把账号加进停用集合、取出它此刻的全部连接（[`crate::ws::registry::Registry::suspend_account`]）。
//!    之后这个账号的连接登记不进路由表，所以停用之前登记上的连接都在取出来的那一批里，之后的都被拒绝；
//! 3. 再删一遍浏览器会话（兜住第 1、2 步之间完成的登录），中止它进行中的配对和接入，以 `4006 suspended` 关掉取出来的连接。
//!
//! 设备不吊销、token 不动：恢复（[`unsuspend`]）之后设备凭原来的 token 重连。
//!
//! 日志只记做了什么和规模（关掉了几条连接），不记账号 id 和停用备注（docs/spec/hub.md § 10）。

use std::sync::Arc;

use anycon_protocol::close_code;
use serde_json::json;

use crate::app::AppState;
use crate::store::{NewAudit, StoreResult};
use crate::util::now_ms;
use crate::ws::registry::Conn;

/// 停用备注最多几个字符（docs/spec/hub.md § 2.4）。
pub const NOTE_MAX_CHARS: usize = 500;

/// 停用账号。`by` 是操作者的账号 id，`ip_prefix` 是操作者这次请求的 IP 前缀（写进审计）。
/// 账号不存在返回 `None`；否则返回这一次是不是从「没停用」变成「停用」（是才写审计 `account_suspended`）。
pub async fn suspend(
    state: &AppState,
    account_id: &str,
    by: &str,
    note: Option<&str>,
    ip_prefix: &str,
) -> StoreResult<Option<bool>> {
    let Some(newly) = state.store.suspend_account(account_id, by, note, now_ms()).await? else { return Ok(None) };
    // 内存里记的时间和库里一致（已经停用过的账号，库里的时间没变）。
    let at = state.store.get_suspension(account_id).await?.map_or_else(now_ms, |s| s.suspended_at_ms);
    let conns = state.registry.suspend_account(account_id, at);
    // 库提交之后、内存集合更新之前那一刻完成的登录（`start_session` 当时还查不到停用）会留下一个会话：现在集合里有了，
    // 之后的登录都建不出会话，再删一遍就一个不剩（否则恢复之后它又能用）。
    state.store.delete_web_sessions_of_account(account_id).await?;
    let devices = state.store.list_devices(account_id).await?;
    for device in &devices {
        state.broker.abort_device(&device.id);
        state.enrolls.abort_device(&device.id);
    }
    let connections = conns.len();
    close_all(state, conns);
    tracing::info!(connections, newly, "account suspended");
    if newly {
        state
            .audit(NewAudit {
                event: "account_suspended",
                account_id: Some(account_id.to_string()),
                actor_id: Some(by.to_string()),
                ip_prefix: Some(ip_prefix.to_string()),
                detail: Some(json!({ "by": by })),
                ..Default::default()
            })
            .await;
    }
    Ok(Some(newly))
}

/// 以 `4006` 关掉一个被停用账号的连接。先从路由表里移除（在线的对端照常收到 `peer_offline`），再关：
/// 收尾时 `unregister` 发现已经不是登记的那条，不再重复通知。临时连接的配对 / 接入登记在临时 id 下，一并中止。
fn close_all(state: &AppState, conns: Vec<Arc<Conn>>) {
    for conn in conns {
        let id = conn.device_id();
        state.broker.abort_device(&id);
        state.enrolls.abort_device(&id);
        state.registry.unregister(&id, conn.id);
        conn.close(close_code::SUSPENDED, "suspended");
    }
}

/// 恢复账号。账号不存在返回 `None`；否则返回原来是不是停用的（是才写审计 `account_unsuspended`）。
pub async fn unsuspend(state: &AppState, account_id: &str, by: &str, ip_prefix: &str) -> StoreResult<Option<bool>> {
    let Some(changed) = state.store.unsuspend_account(account_id).await? else { return Ok(None) };
    state.registry.unsuspend_account(account_id);
    tracing::info!(changed, "account unsuspended");
    if changed {
        state
            .audit(NewAudit {
                event: "account_unsuspended",
                account_id: Some(account_id.to_string()),
                actor_id: Some(by.to_string()),
                ip_prefix: Some(ip_prefix.to_string()),
                detail: Some(json!({ "by": by })),
                ..Default::default()
            })
            .await;
    }
    Ok(Some(changed))
}

/// 踢掉账号的全部浏览器会话（`DELETE /api/admin/accounts/:id/sessions`）：删库里的会话，再以 `4005` 关掉带着这个账号
/// 登录 cookie 的临时连接（配对 / 接入进行到一半的浏览器）。设备（永久连接）不受影响。返回删了几个会话。
pub async fn revoke_sessions(state: &AppState, account_id: &str, by: &str, ip_prefix: &str) -> StoreResult<u64> {
    let count = state.store.delete_web_sessions_of_account(account_id).await?;
    let temporary: Vec<Arc<Conn>> = state
        .registry
        .conns_of_account(account_id)
        .into_iter()
        .filter(|c| !c.is_permanent() && c.preview.is_none())
        .collect();
    let connections = temporary.len();
    for conn in temporary {
        let id = conn.device_id();
        state.broker.abort_device(&id);
        state.enrolls.abort_device(&id);
        state.registry.unregister(&id, conn.id);
        conn.close(close_code::AUTH_TIMEOUT, "auth failed");
    }
    tracing::info!(sessions = count, connections, "browser sessions revoked by an admin");
    state
        .audit(NewAudit {
            event: "sessions_revoked",
            account_id: Some(account_id.to_string()),
            actor_id: Some(by.to_string()),
            ip_prefix: Some(ip_prefix.to_string()),
            detail: Some(json!({ "by": by, "count": count })),
            ..Default::default()
        })
        .await;
    Ok(count)
}
