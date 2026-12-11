//! Twin 和镜像连接共用的设备解析、写操作护栏和配对错误处理。

use anycon_protocol::{methods, DeviceKind, NodeDevicesResult, PeerDevice};
use serde_json::json;

use crate::conn::Conn;
use crate::error::{CliError, Result};
use crate::output::visible;

pub(crate) fn write_allowed(group: &str) -> Result<()> {
    if crate::mcp::started_inside_a_session() {
        return Err(CliError::denied(
            "forbidden",
            format!(
                "{group} write commands (`anycon {group} ...`) are not available inside an anycon agent session \
                 (ANYCON_AGENT is set); run them from your own terminal"
            ),
        ));
    }
    Ok(())
}

pub(crate) async fn devices(conn: &Conn, kind: DeviceKind) -> Result<Vec<PeerDevice>> {
    let result: NodeDevicesResult = conn.call(methods::NODE_DEVICES, json!({})).await?;
    Ok(result.devices.into_iter().filter(|d| d.kind == kind).collect())
}

// 完整 ID 优先，其次是完全相等的名字，最后是 ID 前缀。失败时返回候选，空列表表示无匹配。
pub(crate) fn by_id_or_name<'a, T>(
    items: &'a [T],
    key: &str,
    id: impl Fn(&T) -> &str,
    name: impl Fn(&T) -> &str,
) -> std::result::Result<&'a T, Vec<&'a T>> {
    if let Some(item) = items.iter().find(|item| id(item) == key) {
        return Ok(item);
    }
    let names: Vec<_> = items.iter().filter(|item| name(item) == key).collect();
    let matches = if names.is_empty() {
        items.iter().filter(|item| !key.is_empty() && id(item).starts_with(key)).collect()
    } else {
        names
    };
    match matches.as_slice() {
        [item] => Ok(item),
        _ => Err(matches),
    }
}

pub(crate) fn link_code_pairing_hint(mut error: CliError, group: &str) -> CliError {
    error.message.push_str(&format!(
        ". Run `anycon pair` on this node and enter the pairing code in a browser or on your phone while signed in \
         to your account. Then run `anycon {group} link-code` again."
    ));
    error
}

pub(crate) fn link_error(mut error: CliError, kind: DeviceKind) -> CliError {
    // daemon 给两类配对共用的英文说明。Twin 保留原样，镜像补充如何操作。
    if kind == DeviceKind::Mirror {
        match error.reason.as_deref() {
            Some("target_off") => {
                error.message = "Mirroring is disabled here. Run `anycon config set mirror.target true` on the node that has the project.".into();
            }
            Some("local_only") => {
                error.message = "Run `anycon mirror link` from a terminal on the node that has the project.".into();
            }
            Some("not_found") => {
                error.message = "The code was not found, expired, or was already used. Check that both nodes are on the same hub, then get a fresh code with `anycon mirror link-code`.".into();
            }
            Some(reason) => {
                let hint = match reason {
                    "node_mismatch" => "Use the full --peer ID printed with the code by `anycon mirror link-code`.",
                    "timeout" => "Check both nodes are on the same hub, then get a fresh code with `anycon mirror link-code` on the node that has the agent.",
                    "forbidden" => "Check that the nodes belong to the same account.",
                    "no_hub" => "Set hub.url on the node that has the project to the hub used by the node that has the agent.",
                    "offline" | "peer_gone" => "Check both nodes are connected to the hub with `anycon doctor`, then try again.",
                    "hub_changed" => "Use the original hub or remove the old connections with `anycon mirror unlink` before linking on the new hub.",
                    _ => "",
                };
                error.message = visible(&error.message).replace('\n', "\\n");
                if !hint.is_empty() {
                    error.message.push(' ');
                    error.message.push_str(hint);
                }
            }
            None => {}
        }
    }
    if matches!(error.reason.as_deref(), Some("no_hub" | "offline")) {
        return CliError::offline(error.message);
    }
    error
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_full_ids_then_exact_names_then_prefixes() {
        let items = [("node-123", "laptop"), ("node-234", "laptop"), ("laptop-1", "node-1"), ("other", "node-123")];
        let pick = |key| by_id_or_name(&items, key, |item| item.0, |item| item.1);
        assert_eq!(pick("node-123"), Ok(&items[0]));
        assert_eq!(pick("node-2"), Ok(&items[1]));
        assert_eq!(pick("node-1"), Ok(&items[2]));
        assert_eq!(pick("node-"), Err(vec![&items[0], &items[1]]));
        assert_eq!(pick("laptop"), Err(vec![&items[0], &items[1]]));
        assert_eq!(pick(""), Err(vec![]));
        assert_eq!(pick("missing"), Err(vec![]));
    }
}
