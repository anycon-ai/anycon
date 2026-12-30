//! 守护镜像设备的请求和推送白名单。新增的协议方法必须在这里分类。

use std::collections::BTreeSet;
use std::time::Duration;

use anycon_agent_api::AgentEvent;

use anycon_crypto::{Handshake, Keypair, Role};
use anycon_daemon::mirror::serve::{ALLOWED, PUSHED, UPLOADS};
use anycon_daemon::store::PeerRow;
use anycon_daemon::testutil::{eventually, FakeHubLink, TestDaemon};
use anycon_protocol::methods::{self, Direction, REGISTRY};
use anycon_protocol::{DeviceKind, ErrorCode, NodeInfo};
use serde_json::{json, Value};

// 连接方法已对人开放，镜像设备仍在请求白名单之外。
const DENIED: &[&str] = &[
    methods::NODE_MIRROR_LINK_CODE,
    methods::NODE_DIRECT_OPEN,
    methods::NODE_DIRECT_CLOSE,
    methods::MIRROR_SCOPE_GET,
    methods::MIRROR_SCOPE_SET,
    methods::MIRROR_TOOL_LIST,
    methods::MIRROR_TOOL_CALL,
    methods::MIRROR_TOOL_CANCEL,
    methods::MIRROR_LINK,
    methods::MIRROR_LINK_SET,
    methods::MIRROR_LINKS,
    methods::MIRROR_UNLINK,
    methods::NODE_UPDATE,
    methods::NODE_UPDATE_CHECK,
    methods::NODE_DEVICES,
    methods::NODE_REVOKE_DEVICE,
    methods::NODE_PAIR_BEGIN,
    methods::NODE_STATS,
    methods::NODE_DOCTOR,
    methods::NODE_AUDIT,
    methods::NODE_SET_AGENT_DEFAULTS,
    methods::NODE_TWIN_LINK_CODE,
    methods::NODE_GET_CONFIG,
    methods::NODE_SET_CONFIG,
    methods::NODE_SET_JUDGE_BACKEND,
    methods::NODE_DELETE_JUDGE_BACKEND,
    methods::NODE_LOGS,
    methods::NODE_ENROLL_LIST,
    methods::NODE_ENROLL_APPROVE,
    methods::NODE_ENROLL_DENY,
    methods::NODE_ENROLL_CODE,
    methods::NODE_ENROLL_STATUS,
    methods::NODE_SET_ENROLL_PASSWORD,
    methods::NODE_SET_ENROLL_ENABLED,
    methods::INTEGRATION_STATUS,
    methods::INTEGRATION_INBOX,
    methods::INTEGRATION_ACCEPT,
    methods::INTEGRATION_IGNORE,
    methods::INTEGRATION_PAUSE,
    methods::INTEGRATION_REPLY,
    methods::AGENT_DIAGNOSE,
    methods::AGENT_USAGE,
    methods::WORKSPACE_LIST,
    methods::WORKSPACE_CREATE,
    methods::WORKSPACE_CLONE,
    methods::WORKSPACE_RENAME,
    methods::WORKSPACE_TRASH,
    methods::WORKSPACE_TRASH_LIST,
    methods::WORKSPACE_RESTORE,
    methods::WORKSPACE_PURGE,
    methods::WORKSPACE_LINK,
    methods::WORKSPACE_UNLINK,
    methods::WORKSPACE_BROWSE,
    methods::WORKSPACE_BRANCHES,
    methods::WORKSPACE_WORKTREES,
    methods::WORKSPACE_REMOVE_WORKTREE,
    methods::JOB_CANCEL,
    methods::FS_LIST,
    methods::FS_READ,
    methods::SESSION_LIST,
    methods::SESSION_CREATE,
    methods::SESSION_FORK,
    methods::SESSION_FORK_CHECK,
    methods::SESSION_REWIND,
    methods::SESSION_REWIND_CHECK,
    methods::SESSION_ALLOW_ACCOUNT_SWITCH,
    methods::SESSION_TASK_STOP,
    methods::SESSION_TASK_OUTPUT,
    methods::SESSION_IMPORT_LIST,
    methods::SESSION_IMPORT,
    methods::SESSION_SEND,
    methods::SESSION_SET_SETTINGS,
    methods::SESSION_RENAME,
    methods::SESSION_ARCHIVE,
    methods::SESSION_UNARCHIVE,
    methods::SESSION_SET_MARKS,
    methods::SESSION_MARK_READ,
    methods::SESSION_DELETE,
    methods::SESSION_RESTART,
    methods::SESSION_SEARCH,
    methods::SESSION_PROMOTE,
    methods::SESSION_GIT_STATUS,
    methods::SESSION_SYNC_BASE,
    methods::SESSION_READ_FILE,
    methods::TODO_UPDATE,
    methods::TODO_DELETE,
    methods::TODO_DISPATCH_PREVIEW,
    methods::TODO_REPEAT_NOW,
    methods::TODO_REPEAT_PREVIEW,
    methods::TODO_STATE_GET,
    methods::TODO_STATE_SET,
    methods::TODO_STATE_DELETE,
    methods::TODO_STATE_LIST,
    methods::TODO_STATE_UNSEEN,
    methods::TODO_STATE_CLEAR,
    methods::RULE_LIST,
    methods::RULE_ADD,
    methods::RULE_UPDATE,
    methods::RULE_DELETE,
    methods::RULE_PREVIEW,
    methods::RULE_EXTRACT,
    methods::RULE_EXTRACT_RUNS,
    methods::TWIN_GET,
    methods::TWIN_SET,
    methods::TWIN_WAKE,
    methods::TWIN_DRY_RUN,
    methods::TWIN_RUNS,
    methods::TWIN_STATS,
    methods::TWIN_DELETE_RUNS,
    methods::TWIN_QUESTIONS,
    methods::TWIN_ANSWER,
    methods::TWIN_LINK,
    methods::TWIN_LINKS,
    methods::TWIN_UNLINK,
    methods::BLOB_GET,
    methods::PERMISSION_RESPOND,
    methods::PERMISSION_LIST,
    methods::PREVIEW_OPEN,
    methods::PREVIEW_CLOSE,
    methods::PREVIEW_LIST,
    methods::PREVIEW_PORTS,
    methods::PREVIEW_SET_PORT_ALLOWED,
    methods::AGENT_LIST,
    methods::TWIN_PEER_STATUS,
    methods::TODO_ADD,
    methods::TODO_GET,
    methods::TODO_LIST,
    methods::TODO_HISTORY,
    methods::TODO_DISPATCH,
    methods::SESSION_GET,
    methods::SESSION_HISTORY,
    methods::SESSION_WATCH,
    methods::SESSION_UNWATCH,
    methods::SESSION_CANCEL,
    methods::SESSION_DIFF,
    methods::FLOW_LIST,
    methods::FLOW_GET,
    methods::FLOW_VALIDATE,
    methods::FLOW_PUT,
    methods::FLOW_DELETE,
    methods::FLOW_START,
    methods::FLOW_RUNS,
    methods::FLOW_RUN_GET,
    methods::FLOW_RUN_CANCEL,
    methods::FLOW_RUN_PAUSE,
    methods::FLOW_RUN_RESUME,
    methods::FLOW_GATE_ANSWER,
    methods::FLOW_DRAFT,
    methods::FLOW_CHECKS,
    methods::FLOW_CONFIG_GET,
    methods::FLOW_CONFIG_SET,
];

const NEVER_PUSHED: &[&str] = &[
    methods::MIRROR_CHANGED,
    methods::NODE_UPDATE_CHANGED,
    methods::PAIR_ACK,
    methods::NODE_ENROLL_REQUESTED,
    methods::NODE_ENROLL_RESOLVED,
    methods::NODE_SECURITY_EVENT,
    methods::AGENT_CHANGED,
    methods::AGENT_USAGE_CHANGED,
    methods::WORKSPACE_CHANGED,
    methods::JOB_PROGRESS,
    methods::JOB_DONE,
    methods::RULE_CHANGED,
    methods::RULE_EXTRACT_DONE,
    methods::TODO_STATE_CHANGED,
    methods::TWIN_CHANGED,
    methods::TWIN_QUESTION,
    methods::PERMISSION_REQUEST,
    methods::PERMISSION_RESOLVED,
    methods::TODO_CHANGED,
    methods::TODO_EVENT,
    methods::SESSION_CHANGED,
    methods::SESSION_EVENT,
    methods::FLOW_CHANGED,
    methods::FLOW_RUN_CHANGED,
    methods::FLOW_RUN_EXEC,
    methods::FLOW_CONFIG_CHANGED,
];

fn check_classification(direction: Direction, allowed: &[&str], denied: &[&str]) {
    let listed: BTreeSet<_> = allowed.iter().chain(denied).copied().collect();
    assert_eq!(listed.len(), allowed.len() + denied.len(), "duplicate classification");
    let registered: BTreeSet<_> = REGISTRY.iter().filter(|m| m.direction == direction).map(|m| m.name).collect();
    assert_eq!(listed, registered);
}

#[test]
fn mirror_requests_and_notifications_are_all_classified() {
    check_classification(Direction::Request, &[ALLOWED, UPLOADS].concat(), DENIED);
    check_classification(Direction::Notification, PUSHED, NEVER_PUSHED);
    assert_eq!(
        PUSHED.iter().copied().collect::<BTreeSet<_>>(),
        BTreeSet::from([
            methods::MIRROR_EVENT,
            methods::MIRROR_CALL,
            methods::MIRROR_CALL_CANCEL,
            methods::MIRROR_STATUS_CHANGED,
            methods::MIRROR_CHECK_DONE
        ]),
    );
}

#[tokio::test]
async fn denied_methods_and_notices_are_filtered() {
    let td = TestDaemon::start_mirror_serve(&[]).await;
    let mut b = td.mirror_device_client("mirror-b", "B").await;
    for method in DENIED.iter().copied().chain([
        "local.set_client",
        "local.flow_check_set",
        "local.flow_check_delete",
        "no.such_method",
    ]) {
        let err = b.call::<Value>(&td, method, json!({})).await.expect_err(method);
        assert_eq!(err.stable_code(), Some(ErrorCode::Forbidden), "{method}: {err:?}");
        assert_eq!(err.data.unwrap().reason.as_deref(), Some("mirror_device"), "{method}");
    }
    let mut human = td.hub_client("remote-human", "Remote human");
    for method in [methods::MIRROR_TOOL_LIST, methods::MIRROR_TOOL_CALL, methods::MIRROR_TOOL_CANCEL] {
        let error = human.call::<Value>(&td, method, json!({})).await.unwrap_err();
        assert_eq!(error.stable_code(), Some(ErrorCode::Forbidden), "{method}");
    }
    let mut twin = td.twin_device_client("twin", "Twin").await;
    let twin_info: NodeInfo = twin.call(&td, methods::NODE_INFO, json!({})).await.unwrap();
    let mirror_info: NodeInfo = b.call(&td, methods::NODE_INFO, json!({})).await.unwrap();
    assert_eq!(serde_json::to_value(twin_info).unwrap(), serde_json::to_value(&mirror_info).unwrap());
    assert!(mirror_info.workspace_root.is_none() && mirror_info.workspace_roots.is_empty());
    assert!(mirror_info.judge.is_none() && mirror_info.update.is_none());
    let run = uuid::Uuid::new_v4().to_string();
    td.local_cli_client()
        .call::<Value>(&td, methods::MIRROR_SCOPE_SET, json!({"requester":"mirror-b","agents":["fake"]}))
        .await
        .unwrap();
    let status = b.wait_notification(Duration::from_secs(5), |_| true).await.unwrap();
    assert_eq!(status.method, methods::MIRROR_STATUS_CHANGED);
    assert_eq!(status.params, json!({}));
    b.call::<Value>(
        &td,
        methods::MIRROR_SPAWN,
        json!({
            "run_id":run,"agent":"fake","settings":{},"context":{"environment":""},"tools":[]
        }),
    )
    .await
    .unwrap();
    let mut web = td.hub_client("phone", "Phone");
    for method in NEVER_PUSHED.iter().chain(PUSHED) {
        if *method == methods::MIRROR_STATUS_CHANGED {
            td.ctx.clients.broadcast(method, json!({}));
            let status = b.wait_notification(Duration::from_secs(5), |_| true).await.unwrap();
            assert_eq!(status.method, methods::MIRROR_STATUS_CHANGED);
        } else {
            td.ctx.clients.broadcast(method, json!({"run_id":"not-owned"}));
        }
    }
    td.fake.last_handle().inject(AgentEvent::Title("broadcast boundary".into())).await;
    let notice =
        b.wait_notification(Duration::from_secs(5), |n| n.method != methods::MIRROR_STATUS_CHANGED).await.unwrap();
    assert_eq!(notice.method, methods::MIRROR_EVENT);
    assert_eq!(notice.params["event"]["title"], "broadcast boundary");

    td.ctx.clients.broadcast(methods::MIRROR_CHANGED, json!({"marker":true}));
    let mut seen = false;
    loop {
        let n = web.wait_notification(Duration::from_secs(5), |_| true).await.unwrap();
        assert!(!PUSHED.contains(&n.method.as_str()), "ordinary client received {}", n.method);
        if n.method == methods::MIRROR_CHANGED {
            if n.params["marker"] == true {
                break;
            }
            seen = true;
        }
    }
    assert!(seen);
    td.shutdown().await;
}

#[tokio::test]
async fn mirror_source_switch_drops_the_transport_and_controls_the_ik_handshake() {
    let td = TestDaemon::start().await;
    let mut link = FakeHubLink::attach(&td);
    let key = Keypair::generate();
    td.ctx
        .peers
        .add_test_peer(PeerRow {
            device_id: "mirror".into(),
            pubkey: key.public,
            name: "Mirror".into(),
            kind: DeviceKind::Mirror,
            paired_at_ms: 1,
            last_seen_ms: None,
        })
        .await;
    let mut hs = Handshake::reconnect(Role::Initiator, &key, Some(&td.ctx.identity.public())).unwrap();
    link.send_raw(&td, "mirror", &hs.write(&[]).unwrap()).await;
    let replies = link.take_handshakes("mirror");
    assert_eq!(replies.len(), 1);
    hs.read(&replies[0]).unwrap();
    assert!(hs.is_finished());
    assert!(td.ctx.clients.by_device("mirror").unwrap().caller().is_mirror_device());

    anycon_daemon::config::set_value(&td.paths, "mirror.source", "false").unwrap();
    td.ctx.config.reload().unwrap();
    assert!(
        eventually(Duration::from_secs(5), || async {
            td.ctx.peers.online_count() == 0 && td.ctx.clients.by_device("mirror").is_none()
        })
        .await,
        "turning off source removes the established mirror transport"
    );
    assert!(
        link.take_data("mirror").contains(&anycon_protocol::envelope::frame::reset_body()),
        "A sends RESET on the old transport"
    );
    let mut refused = Handshake::reconnect(Role::Initiator, &key, Some(&td.ctx.identity.public())).unwrap();
    link.send_raw(&td, "mirror", &refused.write(&[]).unwrap()).await;
    assert!(link.take_handshakes("mirror").is_empty(), "A does not answer the device's IK while source is off");
    assert_eq!(td.ctx.peers.record("mirror").unwrap().pubkey, key.public);

    anycon_daemon::config::set_value(&td.paths, "mirror.source", "true").unwrap();
    td.ctx.config.reload().unwrap();
    let mut resumed = Handshake::reconnect(Role::Initiator, &key, Some(&td.ctx.identity.public())).unwrap();
    link.send_raw(&td, "mirror", &resumed.write(&[]).unwrap()).await;
    let replies = link.take_handshakes("mirror");
    assert_eq!(replies.len(), 1, "A accepts the same mirror identity after reopening source");
    resumed.read(&replies[0]).unwrap();
    assert!(resumed.is_finished());
    assert_eq!(td.ctx.peers.online_count(), 1);
    td.shutdown().await;
}
