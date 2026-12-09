//! 合并每台镜像设备的状态失效通知，保留合并窗口末尾的变更。

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anycon_protocol::{methods, Empty, RpcNotification};
use tokio::time::Instant;

use super::is_mirror_device;
use crate::clients::{Clients, NotificationExt};

const PUSH_INTERVAL: Duration = Duration::from_secs(1);

#[derive(Default)]
pub(crate) struct StatusPushes {
    devices: Mutex<HashMap<String, Push>>,
    #[cfg(any(test, feature = "testing"))]
    reads: Mutex<HashMap<String, usize>>,
}

struct Push {
    last: Instant,
    pending: bool,
}

impl StatusPushes {
    pub(crate) fn announce(&self, clients: &Arc<Clients>, requester: Option<&str>) {
        let devices: HashSet<_> = clients
            .snapshot()
            .iter()
            .filter(|client| !client.is_gone())
            .map(|client| client.caller())
            .filter(|caller| is_mirror_device(caller) && requester.is_none_or(|id| caller.device_id == id))
            .map(|caller| caller.device_id)
            .collect();
        if devices.is_empty() {
            return;
        }
        let mut state = self.devices.lock().unwrap();
        let now = Instant::now();
        state.retain(|_, push| push.pending || now < push.last + PUSH_INTERVAL);
        for device in devices {
            if let Some(push) = state.get_mut(&device) {
                if push.pending {
                    continue;
                }
                push.pending = true;
                let deadline = push.last + PUSH_INTERVAL;
                let clients = Arc::downgrade(clients);
                tokio::spawn(async move {
                    tokio::time::sleep_until(deadline).await;
                    if let Some(clients) = clients.upgrade() {
                        let mut state = clients.mirror_status.devices.lock().unwrap();
                        state.insert(device.clone(), Push { last: Instant::now(), pending: false });
                        Self::send(&clients, &device);
                    }
                });
            } else {
                state.insert(device.clone(), Push { last: Instant::now(), pending: false });
                Self::send(clients, &device);
            }
        }
    }

    fn send(clients: &Clients, device: &str) {
        let notice = RpcNotification::new(methods::MIRROR_STATUS_CHANGED, Empty {}).unwrap();
        if let Some(client) = clients.by_device(device).filter(|client| !client.is_gone()) {
            client.notify(&notice);
        }
    }

    #[cfg(any(test, feature = "testing"))]
    pub(crate) fn record_read(&self, device: &str) {
        *self.reads.lock().unwrap().entry(device.into()).or_default() += 1;
    }

    #[cfg(any(test, feature = "testing"))]
    pub(crate) fn reads(&self, device: &str) -> usize {
        self.reads.lock().unwrap().get(device).copied().unwrap_or(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clients::{testing::ChanSink, Caller};
    use anycon_protocol::DeviceKind;
    use tokio::sync::mpsc;

    fn client(clients: &Clients, id: &str, kind: DeviceKind) -> mpsc::UnboundedReceiver<RpcNotification> {
        let (tx, rx) = mpsc::unbounded_channel();
        clients.register(
            Caller { device_id: id.into(), device_name: id.into(), kind, local: false },
            Box::new(ChanSink(tx)),
        );
        rx
    }

    #[tokio::test(start_paused = true)]
    async fn mirror_status_push_targets_the_requester_and_coalesces_agent_changes_per_device() {
        let clients = Clients::new();
        let mut first = client(&clients, "first", DeviceKind::Mirror);
        let mut second = client(&clients, "second", DeviceKind::Mirror);
        let mut twin = client(&clients, "twin", DeviceKind::Twin);
        let mut web = client(&clients, "web", DeviceKind::Web);
        let check = |notice: RpcNotification| {
            assert_eq!(notice.method, methods::MIRROR_STATUS_CHANGED);
            assert_eq!(notice.params, serde_json::json!({}));
        };

        clients.mirror_status.announce(&clients, Some("first"));
        check(first.try_recv().unwrap());
        assert!(second.try_recv().is_err());
        let start = Instant::now();
        for _ in 0..5 {
            clients.mirror_status.announce(&clients, None);
        }
        check(second.try_recv().unwrap());
        assert!(first.try_recv().is_err());
        assert!(second.try_recv().is_err());
        tokio::time::timeout(Duration::from_secs(2), async {
            check(first.recv().await.unwrap());
            check(second.recv().await.unwrap());
        })
        .await
        .unwrap();
        assert!(start.elapsed() >= PUSH_INTERVAL);
        assert!(first.try_recv().is_err());
        assert!(second.try_recv().is_err());
        assert!(twin.try_recv().is_err());
        assert!(web.try_recv().is_err());
    }
}
