//! 远程管理预览端口：`preview.set_port_allowed`（docs/spec/daemon.md § 19.3）。
//!
//! 会话之外的端口只有写在 `preview.allow_ports` 里才能预览；这个方法让已配对的客户端加 / 删其中的条目，
//! 写入走和 `node.set_config` 同一条路径（`set_toml_values`：保留注释和格式、整份配置校验、原子替换、
//! 进程内锁 + `config.toml.lock`），之后热加载，和别的配置写入共用 [`SET_LOCK`](crate::remote_config::SET_LOCK)。
//!
//! 不要主人确认：只有已配对的设备能拿到预览票据，而且已配对的设备本来就能经 agent 访问本机回环上的服务。
//! 删掉一个端口通过现有的机制生效：端口策略每次都读当前配置，隧道每 30 秒复核一次，不再允许就发 `GOAWAY`。

use anycon_protocol::{ErrorCode, PreviewSetPortAllowedParams, PreviewSetPortAllowedResult, RpcError};
use serde_json::json;

use crate::clients::Caller;
use crate::daemon::Ctx;
use crate::preview::ports::local_hub_port;
use crate::remote_config::{forbidden, human_only, invalid, process_env_overrides, reload, SET_LOCK};

/// `preview.allow_ports` 最多几个端口。
pub const MAX_ALLOW_PORTS: usize = 64;
const KEY: &str = "preview.allow_ports";

/// `preview.set_port_allowed`：成功（含空操作）时返回写入后的名单，升序。
pub async fn set_port_allowed(
    c: &Ctx,
    caller: &Caller,
    p: PreviewSetPortAllowedParams,
) -> Result<PreviewSetPortAllowedResult, RpcError> {
    human_only(caller)?;
    let port = u16::try_from(p.port)
        .ok()
        .filter(|port| *port != 0)
        .ok_or_else(|| invalid("port", "range", "must be between 1 and 65535".into()))?;
    let _one_at_a_time = SET_LOCK.lock().await;
    reload(&c.config).await?;
    let cfg = c.config.get();
    if process_env_overrides(KEY) {
        return Err(forbidden(KEY, "env_override", "is set by an environment variable, which overrides config.toml"));
    }
    // 本机 hub 的端口永远不能预览（否则预览页能经隧道碰到 hub 的内部接口）：加不进去，也没有必要列在名单里
    // （名单里已经有它时仍然可以删）
    if p.allowed && local_hub_port(cfg.hub.url.as_deref()) == Some(port) {
        return Err(invalid("port", "hub_port", "is the port of the local hub, which can never be previewed".into()));
    }
    let mut ports: Vec<u16> = cfg.preview_allow_ports();
    ports.sort_unstable();
    ports.dedup();
    let listed = ports.binary_search(&port).is_ok();
    if listed == p.allowed {
        return Ok(PreviewSetPortAllowedResult { allow_ports: ports });
    }
    if p.allowed {
        if ports.len() >= MAX_ALLOW_PORTS {
            return Err(invalid("port", "too_many", format!("at most {MAX_ALLOW_PORTS} allowed ports")));
        }
        ports.push(port);
        ports.sort_unstable();
    } else {
        ports.retain(|x| *x != port);
    }
    let array: toml_edit::Array = ports.iter().map(|x| i64::from(*x)).collect();
    let edits = vec![(KEY.to_string(), toml_edit::Value::Array(array))];
    crate::config::set_toml_values_blocking(&c.paths, edits).await.map_err(|e| match e {
        crate::config::ConfigError::Invalid(m) | crate::config::ConfigError::Parse(m) => {
            RpcError::new(ErrorCode::Invalid, m)
        }
        crate::config::ConfigError::Io(e) => {
            RpcError::new(ErrorCode::Internal, format!("cannot write config.toml: {e}"))
        }
    })?;
    reload(&c.config).await?;
    let action = if p.allowed { "preview.port_allowed" } else { "preview.port_disallowed" };
    c.audit.record(caller, action, Some(&port.to_string()), json!({ "port": port })).await;
    tracing::info!(port, allowed = p.allowed, device = %caller.device_id, "preview port list changed by a client");
    if p.allowed {
        c.enroll.announce_owner_change(caller).await;
    }
    Ok(PreviewSetPortAllowedResult { allow_ports: ports })
}
