//! 镜像连接的显示元数据。配对身份与节点公钥以 nodes.json 为准。

use anycon_protocol::{MirrorLink, MirrorStatus};
use sqlx::Row;

use crate::client::{sanitize_label, HubState, NodeEntry};
use crate::store::{Result, Store};
use crate::util::now_ms;

pub(super) fn label(name: &str, fallback: &str) -> String {
    sanitize_label(name, 64, fallback)
}

fn entry_view(entry: &NodeEntry) -> MirrorLink {
    MirrorLink {
        node_id: entry.id.clone(),
        device_id: None,
        name: label(&entry.name, ""),
        fingerprint: hex::decode(&entry.pubkey)
            .ok()
            .and_then(|bytes| <[u8; 32]>::try_from(bytes).ok())
            .map(|key| anycon_crypto::fingerprint(&key))
            .unwrap_or_default(),
        paired_ms: entry.paired_at_ms,
        online: false,
        status: None,
        trust_reviewer: false,
    }
}

pub(super) async fn rows(store: &Store) -> Result<Vec<MirrorLink>> {
    let rows = sqlx::query(
        "SELECT node_id, name, fingerprint, paired_ms, status, trust_reviewer FROM mirror_links ORDER BY name, node_id",
    )
    .fetch_all(store.pool())
    .await?;
    Ok(rows.into_iter().map(read_row).collect())
}

/// 一个节点的那一行。
pub(super) async fn row(store: &Store, node: &str) -> Result<Option<MirrorLink>> {
    let row = sqlx::query(
        "SELECT node_id, name, fingerprint, paired_ms, status, trust_reviewer FROM mirror_links WHERE node_id = ?",
    )
    .bind(node)
    .fetch_optional(store.pool())
    .await?;
    Ok(row.map(read_row))
}

fn read_row(row: sqlx::sqlite::SqliteRow) -> MirrorLink {
    let name: String = row.get("name");
    let status = row
        .get::<Option<String>, _>("status")
        .and_then(|status| serde_json::from_str(&status).ok())
        .and_then(|status| super::status::clean(status, &name));
    MirrorLink {
        node_id: row.get("node_id"),
        device_id: None,
        name: label(&name, ""),
        fingerprint: row.get("fingerprint"),
        paired_ms: row.get::<i64, _>("paired_ms") as u64,
        online: false,
        status,
        trust_reviewer: row.get::<i64, _>("trust_reviewer") != 0,
    }
}

pub(super) async fn save(store: &Store, entry: &NodeEntry) -> Result<MirrorLink> {
    let view = entry_view(entry);
    let row = sqlx::query(
        "INSERT INTO mirror_links (node_id, name, fingerprint, paired_ms) VALUES (?,?,?,?)
         ON CONFLICT(node_id) DO UPDATE SET fingerprint=excluded.fingerprint, paired_ms=excluded.paired_ms,
             trust_reviewer=CASE WHEN fingerprint=excluded.fingerprint THEN trust_reviewer ELSE 0 END
         RETURNING node_id, name, fingerprint, paired_ms, status, trust_reviewer",
    )
    .bind(&view.node_id)
    .bind(&view.name)
    .bind(&view.fingerprint)
    .bind(view.paired_ms as i64)
    .fetch_one(store.pool())
    .await?;
    Ok(read_row(row))
}

pub(super) async fn update(store: &Store, node: &str, status: &MirrorStatus) -> Result<()> {
    sqlx::query("UPDATE mirror_links SET name=?, status=?, status_ms=? WHERE node_id=?")
        .bind(&status.name)
        .bind(serde_json::to_string(status)?)
        .bind(now_ms() as i64)
        .bind(node)
        .execute(store.pool())
        .await?;
    Ok(())
}

/// 写信任开关。连接不存在时返回假。
pub(super) async fn set_trust(store: &Store, node: &str, on: bool) -> Result<bool> {
    Ok(sqlx::query("UPDATE mirror_links SET trust_reviewer=? WHERE node_id=?")
        .bind(on as i64)
        .bind(node)
        .execute(store.pool())
        .await?
        .rows_affected()
        != 0)
}

pub(super) async fn delete(store: &Store, node: &str) -> Result<bool> {
    Ok(sqlx::query("DELETE FROM mirror_links WHERE node_id=?").bind(node).execute(store.pool()).await?.rows_affected()
        != 0)
}

pub(super) async fn reconcile(store: &Store, state: &HubState) -> Result<Vec<MirrorLink>> {
    for row in rows(store).await? {
        if !state.nodes.iter().any(|node| node.id == row.node_id) {
            delete(store, &row.node_id).await?;
        }
    }
    for entry in &state.nodes {
        save(store, entry).await?;
    }
    rows(store).await
}

/// 运行标识在 B 的会话里持久化，因而重启后仍可以尽力忘掉它们。
pub(super) async fn remembered(store: &Store, node: &str) -> Result<Vec<String>> {
    let suffix = format!("@{node}");
    let runs: Vec<String> = sqlx::query_scalar(
        "SELECT DISTINCT agent_session_id FROM sessions
         WHERE agent_session_id IS NOT NULL AND substr(agent, -length(?)) = ?",
    )
    .bind(&suffix)
    .bind(&suffix)
    .fetch_all(store.pool())
    .await?;
    Ok(runs.into_iter().filter(|run| uuid::Uuid::parse_str(run).is_ok()).collect())
}
