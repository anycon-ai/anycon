//! 会话里的 agent 替用户派发清单项、开始流程运行（docs/spec/daemon.md § 22.9，ADR-89）。
//!
//! `todo.dispatch` 和 `flow.start` 带了 `origin_session` 时走这里：只有那个会话当前这一轮是人发消息开的才接受。
//! 接受之后，「经过」和运行记录里的发起者是开那一轮的人，另带会话 id。
//!
//! `origin_session` 是调用方自报的。带了它只会多这一层检查，所以不核对调用方是不是真的那个会话里的进程：
//! 这是护栏，不是边界（有 shell 的 agent 可以不带它直接发请求，同 § 22.2）。这里读的会话内容只有「谁开的这一轮」，
//! 不读消息的文字。

use anycon_protocol::{DeviceKind, ErrorCode, RpcError, SessionSummary, TodoActor, TodoSourceKind};

use crate::daemon::Ctx;
use crate::store::TurnRow;

type RpcResult<T> = Result<T, RpcError>;

/// 本机通道上的调用方在事件里的设备 id（[`crate::clients::Caller::local`]）。
const LOCAL_DEVICE: &str = "local";

/// 拒绝的原因，线路上是 `data.reason`（`data.field = "origin_session"`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// 这个节点上没有这个会话。
    NotFound,
    /// 会话属于一次流程运行，或者是 Twin 派出的：没有人在这个会话里。
    Unattended,
    /// 会话当前这一轮不是人发消息开的。
    Turn,
}

impl Refusal {
    pub fn as_str(self) -> &'static str {
        match self {
            Refusal::NotFound => "not_found",
            Refusal::Unattended => "unattended",
            Refusal::Turn => "turn",
        }
    }

    fn message(self) -> &'static str {
        match self {
            Refusal::NotFound => "origin_session is not a session on this node",
            Refusal::Unattended => {
                "a session started by a flow run or by the twin cannot start work on the user's behalf"
            }
            Refusal::Turn => "the session's current turn was not started by a message from a person",
        }
    }

    fn into_error(self) -> RpcError {
        let mut e = RpcError::new(ErrorCode::Forbidden, self.message());
        if let Some(d) = e.data.as_mut() {
            d.field = Some("origin_session".into());
            d.reason = Some(self.as_str().into());
        }
        e
    }
}

/// 开这一轮的是谁（纯函数）。`turns` 是会话最近的两轮，新的在前；`human_device` 判断一个设备 id 是不是人用的已配对设备。
///
/// - 没有进行中的一轮、agent 自己开的一轮（没有对应的用户消息）→ 拒绝。
/// - 从清单项派发出来的会话，第一轮是 daemon 组装的派发消息开的，不算人在会话里发的消息 → 拒绝。
/// - 由 agent 创建的会话（`origin_session` 有值）里，本机通道发来的消息多半是创建它的那个 agent 发的 → 拒绝。
/// - 开轮的设备是 Twin 设备、镜像设备，或者已经不在配对列表里 → 拒绝。
pub fn opener_of(
    session: &SessionSummary,
    turns: &[TurnRow],
    human_device: impl Fn(&str) -> bool,
) -> Result<TodoActor, Refusal> {
    let latest = turns.first().ok_or(Refusal::Turn)?;
    if latest.ended_ms.is_some() || latest.message_id.is_empty() {
        return Err(Refusal::Turn);
    }
    if session.todo_id.is_some() && turns.len() == 1 {
        return Err(Refusal::Turn);
    }
    let by = latest.opened_by.as_deref().ok_or(Refusal::Turn)?;
    let (kind, device_id) = if by == LOCAL_DEVICE {
        if session.origin_session.is_some() {
            return Err(Refusal::Turn);
        }
        (TodoSourceKind::Local, None)
    } else if human_device(by) {
        (TodoSourceKind::Device, Some(by.to_string()))
    } else {
        return Err(Refusal::Turn);
    };
    Ok(TodoActor { kind, id: None, device_id, session_id: Some(session.id.clone()) })
}

/// `origin_session` 的检查。通过时返回「经过」里用的发起者。
pub async fn check(c: &Ctx, origin: &str) -> RpcResult<TodoActor> {
    let internal = |e: crate::store::StoreError| {
        tracing::warn!(error = %e, "cannot check a session that starts work on the user's behalf");
        RpcError::new(ErrorCode::Internal, "storage error")
    };
    let session = c.sessions.get_summary(origin).await.map_err(|_| Refusal::NotFound.into_error())?;
    if session.flow_run.is_some() || c.store.twin_session_exists(origin).await.map_err(internal)? {
        return Err(Refusal::Unattended.into_error());
    }
    let turns = c.store.session_turns_desc(origin, 2).await.map_err(internal)?;
    let peers = c.store.list_peers().await.map_err(internal)?;
    let human = |id: &str| {
        peers.iter().any(|p| p.device_id == id && matches!(p.kind, DeviceKind::Web | DeviceKind::Cli | DeviceKind::Sdk))
    };
    opener_of(&session, &turns, human).map_err(Refusal::into_error)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session(todo: bool, child: bool) -> SessionSummary {
        let mut s: SessionSummary = serde_json::from_value(serde_json::json!({
            "id": "sess_a", "agent": "mock", "title": "", "status": "running", "settings": {},
            "created_at_ms": 0, "updated_at_ms": 0, "last_seq": 0, "pending_permissions": 0
        }))
        .unwrap();
        s.todo_id = todo.then(|| "t".to_string());
        s.origin_session = child.then(|| "sess_parent".to_string());
        s
    }

    fn turn(id: u64, message: &str, by: Option<&str>, ended: bool) -> TurnRow {
        TurnRow {
            turn_id: id,
            message_id: message.into(),
            opened_by: by.map(str::to_string),
            started_ms: 1,
            ended_ms: ended.then_some(2),
            reason: None,
        }
    }

    fn human(id: &str) -> bool {
        id == "dev-web"
    }

    #[test]
    fn a_running_turn_opened_by_a_person_is_accepted() {
        let local = opener_of(&session(false, false), &[turn(1, "m", Some("local"), false)], human).unwrap();
        assert_eq!(
            local,
            TodoActor { kind: TodoSourceKind::Local, id: None, device_id: None, session_id: Some("sess_a".into()) }
        );
        let device = opener_of(&session(false, false), &[turn(1, "m", Some("dev-web"), false)], human).unwrap();
        assert_eq!(
            device,
            TodoActor {
                kind: TodoSourceKind::Device,
                id: None,
                device_id: Some("dev-web".into()),
                session_id: Some("sess_a".into())
            }
        );
    }

    #[test]
    fn turns_that_no_person_opened_are_refused() {
        let plain = session(false, false);
        // 没有任何一轮、这一轮已经结束、agent 自己开的一轮、找不到开轮的消息
        assert_eq!(opener_of(&plain, &[], human), Err(Refusal::Turn));
        assert_eq!(opener_of(&plain, &[turn(1, "m", Some("local"), true)], human), Err(Refusal::Turn));
        assert_eq!(
            opener_of(&plain, &[turn(2, "", None, false), turn(1, "m", Some("local"), true)], human),
            Err(Refusal::Turn)
        );
        assert_eq!(opener_of(&plain, &[turn(1, "m", None, false)], human), Err(Refusal::Turn));
        // 开轮的不是人用的设备：流程运行的 id、Twin 设备、已经吊销的设备
        assert_eq!(opener_of(&plain, &[turn(1, "m", Some("run-1"), false)], human), Err(Refusal::Turn));
    }

    #[test]
    fn the_dispatch_message_and_messages_from_a_parent_agent_do_not_count() {
        // 派发出来的会话：第一轮是派发消息开的；之后人发消息开的一轮算
        let dispatched = session(true, false);
        assert_eq!(opener_of(&dispatched, &[turn(1, "m", Some("local"), false)], human), Err(Refusal::Turn));
        let later = [turn(2, "m2", Some("local"), false), turn(1, "m", Some("local"), true)];
        assert!(opener_of(&dispatched, &later, human).is_ok());
        // agent 创建的会话：本机通道发来的不算，已配对设备上的人发的算
        let child = session(false, true);
        assert_eq!(opener_of(&child, &[turn(1, "m", Some("local"), false)], human), Err(Refusal::Turn));
        assert!(opener_of(&child, &[turn(1, "m", Some("dev-web"), false)], human).is_ok());
    }

    #[test]
    fn a_refusal_names_the_field_and_the_reason() {
        let e = Refusal::Unattended.into_error();
        let d = e.data.unwrap();
        assert_eq!(
            (d.code, d.field.as_deref(), d.reason.as_deref()),
            (ErrorCode::Forbidden, Some("origin_session"), Some("unattended"))
        );
    }
}
