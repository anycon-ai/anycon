//! 运行的有序推送和工作区调用。撤回可以从 future 的 drop 同步执行。

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use anycon_agent_api::{
    WorkspaceCall, WorkspaceCallResult, WorkspaceCaller, WorkspaceContent, WorkspaceParents, WorkspaceReview,
};
use anycon_protocol::{
    methods, MirrorCall, MirrorCallCancel, MirrorContent, MirrorEvent, MirrorEventNotice, MirrorResultParams,
    MirrorToolSpec, RpcError,
};
use serde::Serialize;
use tokio::sync::{oneshot, Notify};
use tokio::time::Instant;

use super::invalid_field;
use super::outbox::{Binding, Notice, Outbox};
use crate::clients::ClientHandle;

pub(super) const MAX_PENDING: usize = 64;

struct Pending {
    published: bool,
    /// 已确认的调用仍可能没结果，保留同一份原通知供重发。
    notice: Option<Arc<Notice>>,
    reply: oneshot::Sender<WorkspaceCallResult>,
}

struct State {
    closed: bool,
    silent: bool,
    outbox: Outbox,
    pending: HashMap<String, Pending>,
    /// 驱动先处理 adapter 已经送出的事件，再给这批调用分配序号。
    queued: VecDeque<(String, Notice)>,
    queued_bytes: usize,
}

pub(super) struct Calls {
    run_id: String,
    state: Mutex<State>,
    pub(super) parents: WorkspaceParents,
    /// `Some` 当且仅当这个运行按 `review` 拉起；和 `WorkspaceBinding.review` 是同一个句柄。
    review: Option<WorkspaceReview>,
    /// 工具表里 `review` 为真的工具名。
    review_tools: HashSet<String>,
    pub(super) ready: Notify,
    pub(super) binding_changed: Notify,
}

fn failed(text: &str) -> WorkspaceCallResult {
    WorkspaceCallResult { is_error: true, content: vec![WorkspaceContent::Text { text: text.into() }] }
}

impl Calls {
    #[cfg(test)]
    pub(super) fn new(run_id: String, client: Arc<ClientHandle>, limit: usize) -> Arc<Self> {
        Self::reviewed(run_id, client, limit, None, &[])
    }

    /// `review` 是 `Some` 时这个运行按审查拉起，调用的 `reviewed` 由它和工具表决定。
    pub(super) fn reviewed(
        run_id: String,
        client: Arc<ClientHandle>,
        limit: usize,
        review: Option<WorkspaceReview>,
        tools: &[MirrorToolSpec],
    ) -> Arc<Self> {
        let outbox = Outbox::new(client, &run_id, limit);
        Arc::new(Self {
            run_id,
            state: Mutex::new(State {
                closed: false,
                silent: false,
                outbox,
                pending: HashMap::new(),
                queued: VecDeque::new(),
                queued_bytes: 0,
            }),
            parents: WorkspaceParents::default(),
            review,
            review_tools: tools.iter().filter(|tool| tool.review).map(|tool| tool.name.clone()).collect(),
            ready: Notify::new(),
            binding_changed: Notify::new(),
        })
    }

    /// 这个运行是否按审查拉起。
    pub(super) fn is_reviewed(&self) -> bool {
        self.review.is_some()
    }

    /// 一次调用创建时判断一次 `reviewed`，值写进通知，重发用的是同一份通知。
    /// 三个条件缺一个都是 `false`：运行按审查拉起、工具要审、审查状态放行。
    /// 不要审的工具不查审查状态。
    fn take_reviewed(&self, tool: &str, tool_use_id: Option<&str>) -> bool {
        self.review.as_ref().is_some_and(|review| self.review_tools.contains(tool) && review.take_reviewed(tool_use_id))
    }

    /// 序号分配、缓冲和交给发送队列都持同一把锁。
    fn push<T: Serialize>(
        &self,
        state: &mut State,
        method: &str,
        notice: impl FnOnce(u64) -> T,
    ) -> Option<Arc<Notice>> {
        if state.silent || state.outbox.lost {
            return None;
        }
        let seq = state.outbox.next_seq();
        let notice = Notice::encode(seq, method, notice(seq))?;
        self.push_notice(state, notice)
    }

    fn push_notice(&self, state: &mut State, notice: Notice) -> Option<Arc<Notice>> {
        let notice = state.outbox.push(notice, state.queued_bytes);
        if state.outbox.lost {
            self.discard_replays(state);
        }
        notice
    }

    fn discard_replays(&self, state: &mut State) {
        state.queued.clear();
        state.queued_bytes = 0;
        for pending in state.pending.values_mut() {
            pending.notice = None;
        }
        self.binding_changed.notify_one();
    }

    pub(super) fn event(&self, event: MirrorEvent) {
        let mut state = self.state.lock().unwrap();
        self.push(&mut state, methods::MIRROR_EVENT, |seq| MirrorEventNotice {
            run_id: self.run_id.clone(),
            seq,
            event,
        });
    }

    pub(super) fn publish(&self) {
        let mut state = self.state.lock().unwrap();
        let Some((call_id, mut notice)) = state.queued.pop_front() else { return };
        state.queued_bytes -= notice.bytes;
        notice.sequence_call(state.outbox.next_seq());
        if notice.notification.params.get("parent_tool_use_id").is_none() {
            if let Some(parent) =
                notice.notification.params["tool_use_id"].as_str().and_then(|id| self.parents.take(id))
            {
                notice.add_parent(parent);
            }
        }
        let notice = self.push_notice(&mut state, notice);
        let pending = state.pending.get_mut(&call_id).expect("pending call is locked");
        pending.published = notice.is_some();
        pending.notice = notice;
        if !state.queued.is_empty() {
            self.ready.notify_one();
        }
    }

    pub(super) fn attach(&self, client: &Arc<ClientHandle>, after_seq: u64) -> bool {
        let mut state = self.state.lock().unwrap();
        if state.closed {
            return false;
        }
        let Some(replay) = state.outbox.replay(after_seq) else { return false };
        let Some(binding) = Binding::new(client.clone(), &self.run_id) else { return false };
        let mut pending: Vec<_> = state
            .pending
            .values()
            .filter_map(|pending| pending.notice.as_ref())
            .filter(|notice| notice.seq <= after_seq)
            .collect();
        pending.sort_unstable_by_key(|notice| notice.seq);
        let notices: Vec<_> = replay.chain(pending.into_iter().map(Arc::as_ref)).map(Notice::delivery).collect();
        if !state.outbox.deliver_replay(&binding, &notices) {
            state.outbox.lose();
            self.discard_replays(&mut state);
            return false;
        }
        state.outbox.bind(binding);
        self.binding_changed.notify_one();
        true
    }

    pub(super) fn ack(&self, seq: u64) {
        let State { outbox, pending, .. } = &mut *self.state.lock().unwrap();
        outbox.ack(seq, |notice| {
            notice.notification.method == methods::MIRROR_CALL
                && notice.notification.params["call_id"]
                    .as_str()
                    .and_then(|id| pending.get(id))
                    .is_some_and(|pending| pending.notice.is_some())
        });
    }

    pub(super) fn connection(&self) -> Result<Arc<ClientHandle>, Instant> {
        let mut state = self.state.lock().unwrap();
        state.outbox.connection().ok_or_else(|| state.outbox.unbound_at())
    }

    pub(super) fn claim_offline_timeout(&self, idle_since: Option<Instant>, limit: Duration) -> bool {
        let mut state = self.state.lock().unwrap();
        if state.outbox.connection().is_some() {
            return false;
        }
        let at = state.outbox.unbound_at();
        if idle_since.map_or(at, |idle| idle.max(at)).elapsed() < limit {
            return false;
        }
        if idle_since.is_some() {
            // 空闲回收一旦开始，attach 就回 gap，不能重新绑定一个正在关闭的进程。
            state.closed = true;
        }
        true
    }

    #[cfg(any(test, feature = "testing"))]
    pub(super) fn stats(&self) -> (bool, usize) {
        let state = self.state.lock().unwrap();
        (state.outbox.lost, state.outbox.bytes())
    }

    pub(super) fn result(&self, p: MirrorResultParams) {
        let pending = {
            let mut state = self.state.lock().unwrap();
            if !state.pending.get(&p.call_id).is_some_and(|pending| pending.published) {
                return;
            }
            let mut pending = state.pending.remove(&p.call_id);
            let notice = pending.as_mut().and_then(|pending| pending.notice.take());
            state.outbox.release_call(notice.as_deref());
            pending
        };
        if let Some(pending) = pending {
            let content = p
                .content
                .into_iter()
                .map(|item| match item {
                    MirrorContent::Text { text } => WorkspaceContent::Text { text },
                    MirrorContent::Image { mime, data } => WorkspaceContent::Image { mime, data },
                })
                .collect();
            let _ = pending.reply.send(WorkspaceCallResult { content, is_error: p.is_error });
        }
    }

    fn cancel_notice(&self, state: &mut State, call_id: String) {
        self.push(state, methods::MIRROR_CALL_CANCEL, |seq| MirrorCallCancel {
            run_id: self.run_id.clone(),
            seq,
            call_id,
        });
    }

    fn withdraw(&self, call_id: &str) {
        let mut state = self.state.lock().unwrap();
        if let Some(mut pending) = state.pending.remove(call_id) {
            state.outbox.release_call(pending.notice.take().as_deref());
            if pending.published {
                self.cancel_notice(&mut state, call_id.into());
            } else if let Some(index) = state.queued.iter().position(|(id, _)| id == call_id) {
                let (_, notice) = state.queued.remove(index).expect("queued call is locked");
                state.queued_bytes -= notice.bytes;
            }
        }
    }

    pub(super) fn is_closed(&self) -> bool {
        self.state.lock().unwrap().closed
    }

    pub(super) fn close(&self, silent: bool) {
        let mut state = self.state.lock().unwrap();
        state.closed = true;
        state.silent |= silent;
        self.finish_pending(&mut state, "Mirror run ended");
    }

    pub(super) fn end_turn(&self) {
        self.finish_pending(&mut self.state.lock().unwrap(), "Mirror turn ended");
    }

    fn finish_pending(&self, state: &mut State, message: &str) {
        state.queued.clear();
        state.queued_bytes = 0;
        let mut pending = std::mem::take(&mut state.pending);
        for call in pending.values_mut() {
            state.outbox.release_call(call.notice.take().as_deref());
        }
        for (id, pending) in pending {
            if pending.published {
                self.cancel_notice(state, id);
            }
            let _ = pending.reply.send(failed(message));
        }
    }

    pub(super) fn retire(&self) {
        self.state.lock().unwrap().outbox.clear();
    }
}

struct Withdrawal<'a> {
    calls: &'a Calls,
    call_id: String,
}

impl Drop for Withdrawal<'_> {
    fn drop(&mut self) {
        self.calls.withdraw(&self.call_id);
    }
}

pub(super) struct Caller(pub(super) Weak<Calls>);

#[async_trait::async_trait]
impl WorkspaceCaller for Caller {
    async fn call(&self, call: WorkspaceCall) -> WorkspaceCallResult {
        let Some(calls) = self.0.upgrade() else { return failed("Mirror run ended") };
        let (reply, wait) = oneshot::channel();
        let call_id = uuid::Uuid::new_v4().to_string();
        {
            let mut state = calls.state.lock().unwrap();
            if state.closed {
                return failed("Mirror run ended");
            }
            if state.pending.len() >= MAX_PENDING {
                return failed("Too many pending workspace calls");
            }
            if state.outbox.lost {
                drop(call);
            } else {
                let reviewed = calls.take_reviewed(&call.tool, call.tool_use_id.as_deref());
                let notice = Notice::encode(
                    1,
                    methods::MIRROR_CALL,
                    MirrorCall {
                        run_id: calls.run_id.clone(),
                        seq: 1,
                        call_id: call_id.clone(),
                        tool: call.tool,
                        input: call.input,
                        tool_use_id: call.tool_use_id,
                        parent_tool_use_id: call.parent_tool_use_id,
                        reviewed,
                    },
                )
                .expect("mirror call is JSON");
                if state.outbox.has_room(notice.bytes, state.queued_bytes) {
                    state.queued_bytes += notice.bytes;
                    state.queued.push_back((call_id.clone(), notice));
                    calls.ready.notify_one();
                } else {
                    state.outbox.lose();
                    calls.discard_replays(&mut state);
                }
            }
            state.pending.insert(call_id.clone(), Pending { published: false, notice: None, reply });
        }
        let _withdrawal = Withdrawal { calls: &calls, call_id };
        wait.await.unwrap_or_else(|_| failed("Mirror run ended"))
    }
}

pub(super) fn validate(p: &MirrorResultParams) -> Result<(), RpcError> {
    const MIB: usize = 1024 * 1024;
    if p.content.len() > 64 {
        return Err(invalid_field("content"));
    }
    let mut total = 0usize;
    for item in &p.content {
        match item {
            MirrorContent::Text { text } if text.len() <= MIB => total += text.len(),
            MirrorContent::Image { mime, data } if data.len() <= 8 * MIB => {
                total = total.saturating_add(mime.len()).saturating_add(data.len());
            }
            _ => return Err(invalid_field("content")),
        }
        if total > 12 * MIB {
            return Err(invalid_field("content"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clients::{testing::ChanSink, Caller as ClientCaller, Clients};
    use anycon_protocol::DeviceKind;
    use serde_json::json;
    use tokio::sync::mpsc;

    #[tokio::test]
    async fn mirror_acknowledged_large_calls_lose_the_outbox_when_results_are_delayed() {
        let clients = Clients::new();
        let (tx, mut notices) = mpsc::unbounded_channel();
        let client = clients.register(
            ClientCaller { device_id: "b".into(), device_name: "B".into(), kind: DeviceKind::Mirror, local: false },
            Box::new(ChanSink(tx)),
        );
        let id = uuid::Uuid::new_v4().to_string();
        clients.mirror_owners().insert(id.clone(), "b".into());
        let calls = Calls::new(id, client.clone(), 8_192);
        let caller = Caller(Arc::downgrade(&calls));
        let mut waiting = Vec::new();
        for i in 1..=32 {
            let mut call = caller.call(WorkspaceCall {
                tool: "Read".into(),
                input: json!({"arg":"x".repeat(2_500)}),
                tool_use_id: None,
                parent_tool_use_id: None,
            });
            assert!(futures::poll!(&mut call).is_pending());
            waiting.push(call);
            calls.publish();
            if i <= 3 {
                let notice = notices.try_recv().unwrap();
                assert_eq!(notice.params["seq"], i);
                calls.ack(i);
            } else {
                assert!(notices.try_recv().is_err());
                assert_eq!(calls.stats(), (true, 0));
            }
        }
        assert!(!calls.attach(&client, 3));
        calls.end_turn();
        for call in waiting {
            assert!(call.await.is_error);
        }
    }

    fn shell(review: bool) -> MirrorToolSpec {
        serde_json::from_value(json!({
            "name": if review { "Shell" } else { "Read" }, "description": "d",
            "input_schema": {}, "read_only": false, "review": review
        }))
        .unwrap()
    }

    fn call(tool: &str, id: Option<&str>) -> WorkspaceCall {
        WorkspaceCall { tool: tool.into(), input: json!({}), tool_use_id: id.map(Into::into), parent_tool_use_id: None }
    }

    #[tokio::test]
    async fn reviewed_is_decided_once_and_a_resent_call_keeps_it() {
        let clients = Clients::new();
        let (tx, mut notices) = mpsc::unbounded_channel();
        let caller_info =
            ClientCaller { device_id: "b".into(), device_name: "B".into(), kind: DeviceKind::Mirror, local: false };
        let client = clients.register(caller_info.clone(), Box::new(ChanSink(tx)));
        let id = uuid::Uuid::new_v4().to_string();
        clients.mirror_owners().insert(id.clone(), "b".into());
        let review = WorkspaceReview::default();
        review.confirm();
        let calls = Calls::reviewed(id, client.clone(), 1 << 20, Some(review.clone()), &[shell(true), shell(false)]);
        let caller = Caller(Arc::downgrade(&calls));
        let mut waiting = vec![
            Box::pin(caller.call(call("Shell", Some("a")))),
            Box::pin(caller.call(call("Shell", None))),
            Box::pin(caller.call(call("Read", Some("a")))),
        ];
        for call in &mut waiting {
            assert!(futures::poll!(call.as_mut()).is_pending());
            calls.publish();
        }
        let reviewed: Vec<_> = (0..3).map(|_| notices.try_recv().unwrap().params.get("reviewed").cloned()).collect();
        assert_eq!(reviewed, [Some(json!(true)), None, None]);

        // 状态之后变了：id a 被报为 asked，确认也没了。重发的通知仍然是原来的值。
        review.asked("a");
        review.revoke();
        assert!(calls.attach(&client, 0));
        let mut replayed = Vec::new();
        while let Ok(notice) = notices.try_recv() {
            replayed.push(notice.params.get("reviewed").cloned());
        }
        assert_eq!(replayed, [Some(json!(true)), None, None]);
        // 重发不重新判断：此刻的审查状态已经是未审查
        assert!(!review.take_reviewed(Some("a")));
        calls.end_turn();
    }
}
