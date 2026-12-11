//! 已连接的客户端：本机 socket 连接和经 hub 的 Noise 对端是同一种东西。
//!
//! 每个客户端有一个 [`ClientSink`]（通知出口）和一个 watch 集合。事件按 watcher 逐个发，
//! 列表级通知（`session.changed`、`permission.request` 等）发给所有客户端（docs/spec/daemon.md § 12）。

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock, Weak};

use anycon_protocol::{DeviceKind, RpcNotification};
use serde::{Deserialize, Serialize};
use tokio::sync::watch;
use tokio::time::Instant;

use crate::mirror::serve::runs::MirrorLimits;

/// 调用方身份，审计用（docs/spec/daemon.md § 13）。
#[derive(Debug, Clone)]
pub struct Caller {
    pub device_id: String,
    pub device_name: String,
    pub kind: DeviceKind,
    /// 本机 socket（Windows 命名管道）或 daemon 内部调用为 true；Noise 对端为 false。
    pub local: bool,
}

impl Caller {
    /// daemon 自己发起的操作（PR 合并后自动归档、保留期清理…）的审计身份。
    pub fn daemon() -> Self {
        Caller { device_id: "daemon".into(), device_name: "daemon".into(), kind: DeviceKind::Daemon, local: true }
    }

    /// Twin 内部操作的请求方身份；不用于客户端自报。
    pub fn twin(requester: &str) -> Self {
        Self { device_id: requester.into(), device_name: "twin".into(), kind: DeviceKind::Daemon, local: true }
    }

    /// 流程运行（docs/spec/daemon.md § 30）内部操作的请求方身份：`device_id` 是运行 id，不用于客户端自报。
    pub fn flow(run_id: &str) -> Self {
        Self { device_id: run_id.into(), device_name: "flow".into(), kind: DeviceKind::Daemon, local: true }
    }

    pub fn is_flow(&self) -> bool {
        self.local && self.kind == DeviceKind::Daemon && self.device_name == "flow"
    }

    /// 经 hub 来的 Twin 设备（另一个节点的 Twin，`DeviceKind::Twin`）：只能调白名单里的方法、只收到过滤后的通知
    /// （[`crate::twin_device`]）。和 [`Caller::is_twin`]（本机 Twin 自己的内部操作）不是一回事。
    pub fn is_twin_device(&self) -> bool {
        crate::twin_device::is_twin_device(self)
    }

    /// 镜像设备（另一个节点使用的 `DeviceKind::Mirror` 身份），经 hub 或直连。
    pub fn is_mirror_device(&self) -> bool {
        crate::mirror::serve::is_mirror_device(self)
    }

    pub fn is_twin(&self) -> bool {
        self.local && self.kind == DeviceKind::Daemon && self.device_name == "twin"
    }

    pub fn local_cli() -> Self {
        Self::local(LocalClientKind::Cli)
    }

    /// 这是不是一条自报了 `local.set_client { client: "mcp" }` 的本机连接（`anycon mcp`）。自报的，只是标注：
    /// 清单据此把它加的项记成 agent 加的，并且它清不掉 `unreviewed`（docs/spec/daemon.md § 21.2）。
    pub fn is_mcp(&self) -> bool {
        self.local && self.kind == DeviceKind::Cli && self.device_name == LocalClientKind::Mcp.device_name()
    }

    /// 本机通道上的调用方。`device_id` 固定是 `local`，`device_name` 随自报的客户端种类变（审计里分得出来）。
    pub fn local(kind: LocalClientKind) -> Self {
        Caller { device_id: "local".into(), device_name: kind.device_name().into(), kind: DeviceKind::Cli, local: true }
    }
}

/// 本机通道上的客户端自报的种类（`local.set_client`）。固定枚举，不接受自由文本：审计里的设备名只会是下面几个值之一，
/// 一个本机进程没法把自己写成别的名字。这只是「谁在用本机通道」的标注，不是权限：本机 socket 的权限由文件属主决定（ADR-27）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LocalClientKind {
    /// 人敲的 `anycon` 命令（缺省，不声明就是它）。
    Cli,
    /// `anycon mcp`：别的 agent 经 MCP 工具在操作这个节点（ADR-49）。
    Mcp,
}

impl LocalClientKind {
    pub fn as_str(self) -> &'static str {
        match self {
            LocalClientKind::Cli => "cli",
            LocalClientKind::Mcp => "mcp",
        }
    }

    /// 审计里的设备名。
    pub fn device_name(self) -> &'static str {
        match self {
            LocalClientKind::Cli => "local-cli",
            LocalClientKind::Mcp => "local-mcp",
        }
    }
}

/// 通知出口。实现必须是非阻塞的（把消息放进队列就返回）。
pub trait ClientSink: Send + Sync {
    fn send(&self, n: RpcNotification);

    fn send_mirror(&self, n: RpcNotification, bytes: MirrorBytes);
}

/// 已交给连接的镜像通知。最后一个持有者写完或丢弃它后，才归还字节额度。
#[derive(Debug)]
pub struct MirrorBytes {
    backlog: Arc<AtomicUsize>,
    bytes: usize,
}

impl Drop for MirrorBytes {
    fn drop(&mut self) {
        self.backlog.fetch_sub(self.bytes, Ordering::Relaxed);
    }
}

/// 一个客户端最多 watch 的会话数。
pub const MAX_WATCHES: usize = 5;

pub struct ClientHandle {
    pub conn_id: u64,
    /// Twin 设备的项和会话的归属，推送过滤用（[`crate::twin_device::pushable`]）。
    owners: Arc<crate::twin_device::TwinOwners>,
    mirror_owners: Arc<crate::mirror::serve::Owners>,
    /// 本机连接可以用 `local.set_client` 改自己的审计身份，所以放在锁里；读用 [`ClientHandle::caller`]。
    caller: RwLock<Caller>,
    sink: Box<dyn ClientSink>,
    mirror_limits: Arc<OnceLock<MirrorLimits>>,
    mirror_backlogs: Mutex<HashMap<String, Weak<AtomicUsize>>>,
    watching: Mutex<HashMap<String, bool>>,
    /// 连接已经断开（[`Clients::unregister`] 置位）。长请求（导出 / 导入）据此取消。
    disconnected: watch::Sender<Option<Instant>>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum WatchError {
    LimitReached,
}

impl ClientHandle {
    /// 当前的调用方身份（一份拷贝）。
    pub fn caller(&self) -> Caller {
        self.caller.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// 本机连接声明自己的客户端种类。非本机连接返回 `false`，身份不变：经 hub 的连接身份由配对的设备决定。
    pub fn set_local_kind(&self, kind: LocalClientKind) -> bool {
        let mut c = self.caller.write().unwrap_or_else(|e| e.into_inner());
        if !c.local || c.kind == DeviceKind::Daemon {
            return false;
        }
        *c = Caller::local(kind);
        true
    }

    /// 送一条通知给这个客户端。**所有通知都经这里**（`broadcast`、`to_watchers`、导出的进度）。
    /// 镜像设备只收自己的运行通知。Twin 设备只收 [`crate::twin_device::PUSHED`] 里自己的项和会话的通知。
    pub fn notify(&self, n: &RpcNotification) {
        if !self.can_notify(n) {
            return;
        }
        if crate::mirror::serve::is_run_notice(&n.method) {
            if let Ok(encoded) = serde_json::to_vec(n) {
                let limit = MirrorLimits::configured(&self.mirror_limits).outbox_bytes;
                if encoded.len() <= limit {
                    let run_id = n.params["run_id"].as_str().expect("checked by can_notify");
                    if let Some(backlog) = self.mirror_backlog(run_id) {
                        self.notify_mirror(&backlog, &[(n, encoded.len())], limit);
                    }
                }
            }
        } else {
            self.sink.send(n.clone());
        }
    }

    fn can_notify(&self, n: &RpcNotification) -> bool {
        let twin_device = {
            let c = self.caller.read().unwrap_or_else(|e| e.into_inner());
            if !crate::mirror::serve::pushable(&self.mirror_owners, &c, n) {
                return false;
            }
            c.is_twin_device().then(|| c.device_id.clone())
        };
        twin_device
            .is_none_or(|device| crate::twin_device::pushable(&self.owners, &device, |sid| self.is_watching(sid), n))
    }

    /// 绑定和已入队的通知持有计数器。接回同一连接时，仍在其队列中的通知继续占该运行的额度。
    pub(crate) fn mirror_backlog(&self, run_id: &str) -> Option<Arc<AtomicUsize>> {
        let mut backlogs = self.mirror_backlogs.lock().unwrap();
        if self.is_gone() {
            return None;
        }
        if let Some(backlog) = backlogs.get(run_id).and_then(Weak::upgrade) {
            return Some(backlog);
        }
        backlogs.retain(|_, backlog| backlog.strong_count() != 0);
        let backlog = Arc::default();
        backlogs.insert(run_id.to_owned(), Arc::downgrade(&backlog));
        Some(backlog)
    }

    /// 补发的整批通知一起预留额度，失败时一条也不入队。只允许最后一条跨过两倍发件箱的阈值。
    pub(crate) fn notify_mirror(
        &self,
        backlog: &Arc<AtomicUsize>,
        notices: &[(&RpcNotification, usize)],
        outbox_limit: usize,
    ) -> bool {
        let Some((_, last)) = notices.last() else { return true };
        let total = notices.iter().map(|(_, bytes)| bytes).sum::<usize>();
        let prior = total - last;
        let limit = outbox_limit.saturating_mul(2);
        if backlog
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |queued| {
                let after = queued.checked_add(total)?;
                (queued <= limit && prior <= limit - queued).then_some(after)
            })
            .is_err()
        {
            return false;
        }
        let mut reserved = MirrorBytes { backlog: backlog.clone(), bytes: total };
        for &(notice, bytes) in notices {
            if self.can_notify(notice) {
                reserved.bytes -= bytes;
                self.sink.send_mirror(notice.clone(), MirrorBytes { backlog: reserved.backlog.clone(), bytes });
            }
        }
        true
    }

    #[cfg(any(test, feature = "testing"))]
    pub fn mirror_backlog_bytes(&self, run_id: &str) -> usize {
        self.mirror_backlogs
            .lock()
            .unwrap()
            .get(run_id)
            .and_then(Weak::upgrade)
            .map_or(0, |backlog| backlog.load(Ordering::Relaxed))
    }

    /// 这个连接已经断开了。
    pub fn is_gone(&self) -> bool {
        self.disconnected_at().is_some()
    }

    pub(crate) fn disconnected_at(&self) -> Option<Instant> {
        *self.disconnected.borrow()
    }

    pub(crate) async fn disconnected(&self) {
        let mut state = self.disconnected.subscribe();
        let _ = state.wait_for(Option::is_some).await;
    }

    fn disconnect(&self) {
        let mut backlogs = self.mirror_backlogs.lock().unwrap();
        self.disconnected.send_if_modified(|at| {
            if at.is_some() {
                return false;
            }
            *at = Some(Instant::now());
            true
        });
        backlogs.clear();
    }

    pub fn watch(&self, session_id: &str, rewind_events: bool) -> Result<(), WatchError> {
        let mut w = self.watching.lock().unwrap();
        if !w.contains_key(session_id) && w.len() >= MAX_WATCHES {
            return Err(WatchError::LimitReached);
        }
        w.insert(session_id.to_string(), rewind_events);
        Ok(())
    }

    pub fn unwatch(&self, session_id: &str) {
        self.watching.lock().unwrap().remove(session_id);
    }

    pub fn is_watching(&self, session_id: &str) -> bool {
        self.watching.lock().unwrap().contains_key(session_id)
    }

    pub fn watched(&self) -> Vec<String> {
        self.watching.lock().unwrap().keys().cloned().collect()
    }
}

#[derive(Default)]
pub struct Clients {
    next: AtomicU64,
    map: Mutex<HashMap<u64, Arc<ClientHandle>>>,
    owners: Arc<crate::twin_device::TwinOwners>,
    mirror_owners: Arc<crate::mirror::serve::Owners>,
    pub(crate) mirror_limits: Arc<OnceLock<MirrorLimits>>,
    pub(crate) mirror_status: crate::mirror::serve::StatusPushes,
}

impl Clients {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    pub fn register(&self, caller: Caller, sink: Box<dyn ClientSink>) -> Arc<ClientHandle> {
        let conn_id = self.next.fetch_add(1, Ordering::Relaxed) + 1;
        let h = Arc::new(ClientHandle {
            conn_id,
            owners: self.owners.clone(),
            mirror_owners: self.mirror_owners.clone(),
            caller: RwLock::new(caller),
            sink,
            mirror_limits: self.mirror_limits.clone(),
            mirror_backlogs: Mutex::default(),
            watching: Mutex::new(HashMap::new()),
            disconnected: watch::Sender::new(None),
        });
        self.map.lock().unwrap().insert(conn_id, h.clone());
        h
    }

    /// Twin 设备的项和会话的归属（推送过滤用）。
    pub fn owners(&self) -> &Arc<crate::twin_device::TwinOwners> {
        &self.owners
    }

    pub(crate) fn mirror_owners(&self) -> &crate::mirror::serve::Owners {
        &self.mirror_owners
    }

    pub fn unregister(&self, conn_id: u64) {
        if let Some(h) = self.map.lock().unwrap().remove(&conn_id) {
            h.disconnect();
        }
    }

    /// 按设备 id 取当前 Noise 对端。
    pub fn by_device(&self, device_id: &str) -> Option<Arc<ClientHandle>> {
        self.map
            .lock()
            .unwrap()
            .values()
            .find(|c| {
                let caller = c.caller();
                !caller.local && caller.device_id == device_id
            })
            .cloned()
    }

    /// 注销某设备的所有（非本机）连接。
    pub fn unregister_device(&self, device_id: &str) {
        self.map.lock().unwrap().retain(|_, c| {
            let caller = c.caller();
            let keep = caller.local || caller.device_id != device_id;
            if !keep {
                c.disconnect();
            }
            keep
        });
    }

    pub(crate) fn snapshot(&self) -> Vec<Arc<ClientHandle>> {
        self.map.lock().unwrap().values().cloned().collect()
    }

    /// 发给所有在线客户端。
    pub fn broadcast(&self, method: &str, params: impl Serialize) {
        let n = match RpcNotification::new(method, params) {
            Some(n) => n,
            None => return,
        };
        for c in self.snapshot() {
            c.notify(&n);
        }
    }

    /// 只发给 watch 了该会话的客户端。返回送达的客户端数。
    pub fn to_watchers(&self, session_id: &str, method: &str, params: impl Serialize) -> usize {
        let Some(n) = RpcNotification::new(method, params) else { return 0 };
        let mut count = 0;
        for c in self.snapshot() {
            if c.is_watching(session_id) {
                c.notify(&n);
                count += 1;
            }
        }
        count
    }

    /// 旧客户端在相同序号收到认识的提示事件。
    pub fn rewind_to_watchers(&self, event: &anycon_protocol::SessionEvent) {
        let method = anycon_protocol::methods::SESSION_EVENT;
        let (Some(native), Some(compat)) =
            (RpcNotification::new(method, event), RpcNotification::new(method, crate::sessions::rewind_notice(event)))
        else {
            return;
        };
        for client in self.snapshot() {
            let accepts = client.watching.lock().unwrap().get(&event.session_id).copied();
            if let Some(accepts) = accepts {
                client.notify(if accepts { &native } else { &compat });
            }
        }
    }

    pub fn has_watchers(&self, session_id: &str) -> bool {
        self.snapshot().iter().any(|c| c.is_watching(session_id))
    }

    /// 会话被删除后，从所有 watch 集合里去掉。
    pub fn forget_session(&self, session_id: &str) {
        for c in self.snapshot() {
            c.unwatch(session_id);
        }
    }

    pub fn len(&self) -> usize {
        self.map.lock().unwrap().len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// `RpcNotification` 的构造便利。
pub trait NotificationExt: Sized {
    fn new(method: &str, params: impl Serialize) -> Option<Self>;
}

impl NotificationExt for RpcNotification {
    fn new(method: &str, params: impl Serialize) -> Option<Self> {
        let params = serde_json::to_value(params).ok()?;
        Some(RpcNotification { jsonrpc: "2.0".into(), method: method.to_string(), params })
    }
}

#[cfg(any(test, feature = "testing"))]
pub mod testing {
    use super::*;
    use tokio::sync::mpsc;

    /// 测试用：把通知收进 channel。
    pub struct ChanSink(pub mpsc::UnboundedSender<RpcNotification>);

    impl ClientSink for ChanSink {
        fn send(&self, n: RpcNotification) {
            let _ = self.0.send(n);
        }

        fn send_mirror(&self, n: RpcNotification, _bytes: crate::clients::MirrorBytes) {
            self.send(n);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::testing::ChanSink;
    use super::*;
    use tokio::sync::mpsc;

    #[test]
    fn watch_limit_and_routing() {
        let clients = Clients::new();
        let (tx1, mut rx1) = mpsc::unbounded_channel();
        let (tx2, mut rx2) = mpsc::unbounded_channel();
        let a = clients.register(Caller::local_cli(), Box::new(ChanSink(tx1)));
        let b = clients.register(Caller::local_cli(), Box::new(ChanSink(tx2)));
        a.watch("s1", false).unwrap();
        for i in 0..MAX_WATCHES - 1 {
            a.watch(&format!("x{i}"), false).unwrap();
        }
        assert_eq!(a.watch("one-too-many", false), Err(WatchError::LimitReached));
        a.watch("s1", false).unwrap(); // 已在集合里，不算超限
        assert_eq!(clients.to_watchers("s1", "session.event", serde_json::json!({"n": 1})), 1);
        assert!(rx1.try_recv().is_ok());
        assert!(rx2.try_recv().is_err());
        clients.broadcast("session.changed", serde_json::json!({}));
        assert!(rx1.try_recv().is_ok());
        assert!(rx2.try_recv().is_ok());
        assert!(clients.has_watchers("s1"));
        clients.forget_session("s1");
        assert!(!clients.has_watchers("s1"));
        clients.unregister(b.conn_id);
        assert_eq!(clients.len(), 1);
    }

    #[test]
    fn local_kind_changes_only_the_device_name_and_only_for_local_connections() {
        let clients = Clients::new();
        let (tx, _rx) = mpsc::unbounded_channel();
        let local = clients.register(Caller::local_cli(), Box::new(ChanSink(tx)));
        assert_eq!(local.caller().device_name, "local-cli");
        assert!(local.set_local_kind(LocalClientKind::Mcp));
        let c = local.caller();
        assert_eq!((c.device_id.as_str(), c.device_name.as_str(), c.local), ("local", "local-mcp", true));
        assert!(local.set_local_kind(LocalClientKind::Cli));
        assert_eq!(local.caller().device_name, "local-cli");

        // 经 hub 的连接：身份由配对的设备决定，声明被拒绝，身份不变
        let (tx, _rx) = mpsc::unbounded_channel();
        let remote = clients.register(
            Caller { device_id: "dev1".into(), device_name: "Phone".into(), kind: DeviceKind::Web, local: false },
            Box::new(ChanSink(tx)),
        );
        assert!(!remote.set_local_kind(LocalClientKind::Mcp));
        assert_eq!((remote.caller().device_id.as_str(), remote.caller().device_name.as_str()), ("dev1", "Phone"));
    }

    #[test]
    fn local_kind_is_a_closed_set() {
        for (text, kind) in [("cli", LocalClientKind::Cli), ("mcp", LocalClientKind::Mcp)] {
            assert_eq!(serde_json::from_value::<LocalClientKind>(serde_json::json!(text)).unwrap(), kind);
            assert_eq!(kind.as_str(), text);
        }
        for bad in ["", "CLI", "local-mcp", "web", "anything I like"] {
            assert!(serde_json::from_value::<LocalClientKind>(serde_json::json!(bad)).is_err(), "{bad:?}");
        }
    }
}
