//! 流程的远程检查（docs/spec/daemon.md § 30.22）用到的那部分镜像连接：对某个节点发请求、在线状态和上下线订阅、
//! `mirror.check_done` 按 `check_id` 交给等它的任务。`Peer`、`Client` 仍然不离开镜像模块。
//!
//! 日志只带节点 id 和错误码：参数里有 bundle 的内容，应答里有检查的输出。

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anycon_protocol::{ErrorCode, MirrorCheck, MirrorCheckStatus, MirrorChecksStatus, RpcNotification};
use serde::{de::DeserializeOwned, Serialize};
use tokio::sync::watch;

use super::{run::RunRoutes, source::Peer, store, Connection, Links};
use crate::daemon::Ctx;
use crate::store::StoreError;

/// 请求没成功的样子。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum RequestError {
    /// 发不出去、等不到应答，或者没有这条连接、B 的 `[mirror] target` 关着。
    Offline,
    /// 对端回了错误。
    Rejected { code: ErrorCode, reason: Option<String> },
}

impl RequestError {
    pub(crate) fn reason(&self) -> Option<&str> {
        match self {
            RequestError::Rejected { reason, .. } => reason.as_deref(),
            RequestError::Offline => None,
        }
    }
}

/// 一条镜像连接此刻和远程检查有关的样子。
#[derive(Debug, Clone)]
pub(crate) struct RemoteNode {
    pub(crate) online: bool,
    /// 最近一次 `mirror.status` 里的 `checks`；C 没开或者还没读到是 `None`。
    pub(crate) checks: Option<MirrorChecksStatus>,
}

/// 交给等结果的任务的那一端：只留最新的一份结果，对端发多少都不积压。
type Latest = watch::Sender<Option<MirrorCheck>>;

/// `(节点, check_id)` → 等结果的任务。
#[derive(Default)]
pub(super) struct CheckRoutes(Mutex<HashMap<(String, String), Latest>>);

impl CheckRoutes {
    pub(super) fn dispatch(&self, node: &str, notice: RpcNotification) {
        let Ok(check) = serde_json::from_value::<MirrorCheck>(notice.params) else { return };
        // 还在跑的通知没有要做的事，也不能盖掉已经到的结果
        if check.status == MirrorCheckStatus::Running {
            return;
        }
        let routes = self.0.lock().unwrap();
        if let Some(sender) = routes.get(&(node.to_string(), check.check_id.clone())) {
            sender.send_replace(Some(check));
        }
    }
}

/// 一条检查的 `mirror.check_done`。丢掉时注销。
pub(crate) struct CheckWatch {
    routes: Arc<RunRoutes>,
    key: (String, String),
    pub(crate) events: watch::Receiver<Option<MirrorCheck>>,
}

impl Drop for CheckWatch {
    fn drop(&mut self) {
        let mut routes = self.routes.checks().0.lock().unwrap();
        // 同一个 check_id 的新任务可能已经换上自己的发送端
        if routes.get(&self.key).is_some_and(|s| s.subscribe().same_channel(&self.events)) {
            routes.remove(&self.key);
        }
    }
}

impl Links {
    fn connection(&self, node: &str) -> Option<Arc<Connection>> {
        self.sources.lock().unwrap().get(node).cloned()
    }

    fn peer(&self, c: &Ctx, node: &str) -> Option<(Arc<Connection>, Peer)> {
        if !c.config.get().mirror.target {
            return None;
        }
        let connection = self.connection(node)?;
        let peer = connection.source.peer.clone()?;
        Some((connection, peer))
    }

    /// 和这个节点的连接此刻能用。
    pub(crate) fn node_online(&self, c: &Ctx, node: &str) -> bool {
        self.peer(c, node).is_some_and(|(connection, _)| connection.source.online())
    }

    /// 这条连接存着的状态和在线情况；没有这条连接是 `None`。
    pub(crate) async fn remote_node(&self, c: &Ctx, node: &str) -> Result<Option<RemoteNode>, StoreError> {
        let row = store::row(&c.store, node).await?;
        Ok(row.map(|row| {
            // 连接里的快照比库里的新：库写失败时两者可能不一样
            let status = self.connection(node).and_then(|cn| cn.source.status_snapshot()).or(row.status);
            RemoteNode { online: self.node_online(c, node), checks: status.and_then(|s| s.checks) }
        }))
    }

    /// 对节点发一个请求并等应答，最多等 `timeout`。C 说范围或额度对不上时顺带重读它的状态。
    pub(crate) async fn request<T: DeserializeOwned>(
        &self,
        c: &Ctx,
        node: &str,
        method: &'static str,
        params: impl Serialize,
        timeout: Duration,
    ) -> Result<T, RequestError> {
        let (connection, peer) = self.peer(c, node).ok_or(RequestError::Offline)?;
        let value = match peer.client.request(&peer.node, method, params, timeout).await {
            Ok(value) => value,
            Err(error) => {
                let rejected = error
                    .rpc
                    .as_ref()
                    .and_then(|rpc| rpc.data.as_deref())
                    .map(|data| RequestError::Rejected { code: data.code, reason: data.reason.clone() });
                // 记下「对端拒绝这台设备」，和其他方法一样
                peer.request_error(method, error);
                let rejected = rejected.unwrap_or(RequestError::Offline);
                if matches!(rejected.reason(), Some("checks_off" | "out_of_scope" | "budget" | "undefined")) {
                    connection.source.refresh.requested.notify_one();
                }
                return Err(rejected);
            }
        };
        serde_json::from_value(value)
            .map_err(|_| RequestError::Rejected { code: ErrorCode::Internal, reason: Some("bad_reply".into()) })
    }

    /// 发一个不等结果的请求（取消时用：调用方不能等网络）。节点不在就什么都不做。
    pub(crate) fn request_detached(
        &self,
        c: &Ctx,
        node: &str,
        method: &'static str,
        params: impl Serialize + Send + 'static,
        timeout: Duration,
    ) {
        let Some((_, peer)) = self.peer(c, node) else { return };
        tokio::spawn(async move {
            if let Err(error) = peer.client.request(&peer.node, method, params, timeout).await {
                tracing::debug!(node_id = %peer.node, code = %error.code, "a detached mirror request failed");
            }
        });
    }

    /// 在发 `mirror.check_start` 之前登记：结果可能紧跟着应答到。
    pub(crate) fn watch_check(&self, node: &str, check_id: &str) -> CheckWatch {
        let (sender, events) = watch::channel(None);
        let key = (node.to_string(), check_id.to_string());
        self.routes.checks().0.lock().unwrap().insert(key.clone(), sender);
        CheckWatch { routes: self.routes.clone(), key, events }
    }

    /// 任何一条连接上线、下线、建立或断开时变一次。
    pub(crate) fn subscribe_nodes(&self) -> watch::Receiver<()> {
        self.nodes_changed.subscribe()
    }

    pub(super) fn bump_nodes(&self) {
        self.nodes_changed.send_replace(());
    }
}

#[cfg(test)]
impl Links {
    /// 测试：不经 hub 装上一个假的对端，状态里带 `checks`。返回的传输收得到 B 发出的请求。
    pub(crate) async fn add_test_peer(
        &self,
        c: &Ctx,
        node: &str,
        checks: Option<MirrorChecksStatus>,
    ) -> crate::client::TestTransport {
        let (client, transport) = crate::client::TestTransport::connected(node);
        self.routes.install(&client);
        let entry =
            crate::client::NodeEntry { id: node.into(), name: "C".into(), pubkey: String::new(), paired_at_ms: 0 };
        let row = store::save(&c.store, &entry).await.unwrap();
        let status = test_status(checks);
        store::update(&c.store, node, &status).await.unwrap();
        let mut row = row;
        row.status = Some(status);
        let notes = client.subscribe();
        let peer = Peer::new(client, node.to_string(), self.routes.clone());
        self.add(c, &row, Some(peer), Some((notes, Some(tokio::time::Instant::now()))));
        transport
    }
}

/// 假对端的状态。
#[cfg(test)]
pub(crate) fn test_status(checks: Option<MirrorChecksStatus>) -> anycon_protocol::MirrorStatus {
    anycon_protocol::MirrorStatus {
        name: "C".into(),
        enabled: true,
        paused: false,
        agents: vec![],
        remaining_runs: 1,
        remaining_turns: 1,
        checks,
    }
}
