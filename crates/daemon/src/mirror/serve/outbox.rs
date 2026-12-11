//! 一个序号空间的内存补发队列和连接绑定，由工作区调用共用的短锁保护。
//!
//! 每个活着的运行占一份发件箱额度，在绑定的连接上另有两份额度加一条通知。
//! 一台设备在一条连接上的镜像通知内存因此约为活着的运行数乘以三份发件箱额度，
//! 运行数由 `max_runs` 封顶。旧绑定已入队的通知随原连接写出或丢弃时释放。

use std::collections::VecDeque;
use std::sync::atomic::AtomicUsize;
use std::sync::Arc;

use anycon_protocol::RpcNotification;
use serde::Serialize;
use tokio::time::Instant;

use crate::clients::{ClientHandle, NotificationExt};

pub(super) struct Notice {
    pub(super) seq: u64,
    pub(super) bytes: usize,
    pub(super) notification: RpcNotification,
}

impl Notice {
    pub(super) fn encode(seq: u64, method: &str, params: impl Serialize) -> Option<Self> {
        let notification = RpcNotification::new(method, params)?;
        let bytes = serde_json::to_vec(&notification).ok()?.len();
        Some(Self { seq, bytes, notification })
    }

    pub(super) fn sequence_call(&mut self, seq: u64) {
        // 待发布的调用用一位序号预留空间，发布时补记其余的十进制数字。
        self.bytes += seq.ilog10() as usize;
        self.seq = seq;
        self.notification.params["seq"] = seq.into();
    }

    pub(super) fn add_parent(&mut self, parent: String) {
        self.notification.params["parent_tool_use_id"] = parent.into();
        self.bytes = serde_json::to_vec(&self.notification).expect("mirror notice is JSON").len();
    }

    pub(super) fn delivery(&self) -> (&RpcNotification, usize) {
        (&self.notification, self.bytes)
    }
}

pub(super) struct Outbox {
    last: u64,
    acked: u64,
    unacked: VecDeque<Arc<Notice>>,
    bytes: usize,
    limit: usize,
    bound: Option<Binding>,
    unbound_at: Instant,
    pub(super) lost: bool,
}

pub(super) struct Binding {
    client: Arc<ClientHandle>,
    backlog: Arc<AtomicUsize>,
}

impl Binding {
    pub(super) fn new(client: Arc<ClientHandle>, run_id: &str) -> Option<Self> {
        let backlog = client.mirror_backlog(run_id)?;
        Some(Self { client, backlog })
    }

    fn notify(&self, notices: &[(&RpcNotification, usize)], limit: usize) -> bool {
        self.client.notify_mirror(&self.backlog, notices, limit)
    }
}

impl Outbox {
    pub(super) fn new(client: Arc<ClientHandle>, run_id: &str, limit: usize) -> Self {
        let bound = Binding::new(client.clone(), run_id);
        let unbound_at = client.disconnected_at().unwrap_or_else(Instant::now);
        Self { last: 0, acked: 0, unacked: VecDeque::new(), bytes: 0, limit, bound, unbound_at, lost: false }
    }

    pub(super) fn next_seq(&self) -> u64 {
        self.last + 1
    }

    pub(super) fn has_room(&self, bytes: usize, staged: usize) -> bool {
        bytes <= self.limit.saturating_sub(self.bytes).saturating_sub(staged)
    }

    pub(super) fn push(&mut self, notice: Notice, staged: usize) -> Option<Arc<Notice>> {
        if self.unacked.len() >= crate::mirror::RUN_NOTICE_CAPACITY || !self.has_room(notice.bytes, staged) {
            self.lose();
            return None;
        }

        self.last = notice.seq;
        self.bytes += notice.bytes;
        let notice = Arc::new(notice);
        self.unacked.push_back(notice.clone());
        self.unbind_disconnected();
        if self.bound.as_ref().is_some_and(|bound| !bound.notify(&[notice.delivery()], self.limit)) {
            self.lose();
            return None;
        }
        Some(notice)
    }

    pub(super) fn ack(&mut self, seq: u64, mut awaiting_result: impl FnMut(&Notice) -> bool) {
        if self.lost || seq <= self.acked || seq > self.last {
            return;
        }
        self.acked = seq;
        while self.unacked.front().is_some_and(|notice| notice.seq <= seq) {
            let notice = self.unacked.pop_front().expect("front exists");
            if !awaiting_result(&notice) {
                self.bytes -= notice.bytes;
            }
        }
    }

    pub(super) fn release_call(&mut self, notice: Option<&Notice>) {
        if let Some(notice) = notice.filter(|notice| notice.seq <= self.acked) {
            self.bytes -= notice.bytes;
        }
    }

    pub(super) fn replay(&self, after_seq: u64) -> Option<impl Iterator<Item = &Notice>> {
        (!self.lost && self.acked <= after_seq && after_seq <= self.last)
            .then(|| self.unacked.iter().filter(move |notice| notice.seq > after_seq).map(Arc::as_ref))
    }

    pub(super) fn deliver_replay(&self, binding: &Binding, notices: &[(&RpcNotification, usize)]) -> bool {
        binding.notify(notices, self.limit)
    }

    pub(super) fn bind(&mut self, binding: Binding) {
        self.bound = Some(binding);
    }

    pub(super) fn connection(&mut self) -> Option<Arc<ClientHandle>> {
        self.unbind_disconnected();
        self.bound.as_ref().map(|bound| bound.client.clone())
    }

    fn unbind_disconnected(&mut self) {
        if let Some(at) = self.bound.as_ref().and_then(|bound| bound.client.disconnected_at()) {
            self.bound = None;
            self.unbound_at = at;
        }
    }

    pub(super) fn unbound_at(&self) -> Instant {
        self.unbound_at
    }

    pub(super) fn clear(&mut self) {
        self.unacked = VecDeque::new();
        self.bytes = 0;
        if let Some(bound) = self.bound.take() {
            self.unbound_at = bound.client.disconnected_at().unwrap_or_else(Instant::now);
        }
    }

    pub(super) fn lose(&mut self) {
        self.lost = true;
        self.clear();
    }

    #[cfg(any(test, feature = "testing"))]
    pub(super) fn bytes(&self) -> usize {
        self.bytes
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clients::{testing::ChanSink, Caller, Clients};
    use anycon_protocol::{methods, DeviceKind};
    use serde_json::json;

    #[test]
    fn mirror_outbox_bounds_unacked_notice_count_even_below_its_byte_limit() {
        let clients = Clients::new();
        clients.mirror_owners().insert("run".into(), "requester".into());
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let client = clients.register(
            Caller { device_id: "requester".into(), device_name: "B".into(), kind: DeviceKind::Mirror, local: false },
            Box::new(ChanSink(tx)),
        );
        let mut outbox = Outbox::new(client, "run", 8 * 1024 * 1024);
        let push = |outbox: &mut Outbox| {
            let seq = outbox.next_seq();
            outbox.push(Notice::encode(seq, methods::MIRROR_EVENT, json!({ "run_id":"run","seq":seq })).unwrap(), 0)
        };
        for _ in 0..4096 {
            assert!(push(&mut outbox).is_some());
        }
        outbox.ack(1, |_| false);
        assert!(push(&mut outbox).is_some());
        assert!(outbox.bytes() < 1024 * 1024);
        assert!(push(&mut outbox).is_none());
        assert!(outbox.lost);
        assert!(outbox.replay(1).is_none());
    }
}
