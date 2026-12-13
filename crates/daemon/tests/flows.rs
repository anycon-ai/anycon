//! 流程定义（`flow.*`，docs/spec/daemon.md § 30.12、§ 30.13）端到端：内置模板、保存 / 读取 / 列出 / 删除、
//! 相同内容的空操作、校验失败的形状、`if_updated_ms`、100 份的上限、`flow.changed`、审计里没有用户内容、谁能写。

use std::time::Duration;

use anycon_daemon::flows::store::{encode_definition, FlowRow};
use anycon_daemon::testutil::{TestClient, TestDaemon};
use anycon_protocol::*;
use serde_json::{json, Value};

fn id() -> String {
    uuid::Uuid::new_v4().to_string()
}

/// 带一串可以在审计里搜的用户文字的流程。
fn def(id: &str) -> Value {
    json!({
        "id": id,
        "name": "  Zebra Quartz Name  ",
        "format": 1,
        "roles": { "dev": { "label": "Zebra Label" } },
        "body": [
            { "kind": "agent", "id": "build", "title": "Zebra Title", "role": "dev", "prompt": "zebra prompt text" },
            { "kind": "gate", "id": "ok", "form": "confirm", "note": "zebra note text" }
        ]
    })
}

async fn put(td: &TestDaemon, c: &mut TestClient, params: Value) -> Result<Flow, RpcError> {
    c.call(td, methods::FLOW_PUT, params).await
}

async fn get(td: &TestDaemon, c: &mut TestClient, id: &str) -> Result<Flow, RpcError> {
    c.call(td, methods::FLOW_GET, json!({ "id": id })).await
}

async fn list(td: &TestDaemon, c: &mut TestClient) -> Vec<FlowSummary> {
    c.call::<FlowListResult>(td, methods::FLOW_LIST, json!({})).await.unwrap().flows
}

fn changes(c: &mut TestClient) -> Vec<FlowChanged> {
    c.drain_now()
        .into_iter()
        .filter(|n| n.method == methods::FLOW_CHANGED)
        .map(|n| serde_json::from_value(n.params).unwrap())
        .collect()
}

/// 流程的审计行，从早到晚（`query` 本身是新的在前）。
async fn audit(td: &TestDaemon) -> Vec<AuditEntry> {
    let mut rows: Vec<AuditEntry> =
        td.ctx.audit.query(None, None, 1000).await.into_iter().filter(|e| e.action.starts_with("flow.")).collect();
    rows.reverse();
    rows
}

fn data(e: &RpcError) -> RpcErrorData {
    *e.data.clone().expect("error data")
}

#[tokio::test]
async fn a_fresh_node_lists_only_the_builtin_template() {
    let td = TestDaemon::start().await;
    let mut c = td.local_cli_client();
    let flows = list(&td, &mut c).await;
    assert_eq!(flows.len(), 1);
    let f = &flows[0];
    assert_eq!((f.id.as_str(), f.builtin, f.name.as_str()), ("builtin:plan-build-review", true, "Plan, build, review"));
    assert_eq!(f.bounds.max_dispatches, 74);
    assert_eq!(f.roles["reviewer"].label.as_deref(), Some("Reviewer"));
    // 内置的可以读
    let full = get(&td, &mut c, "builtin:plan-build-review").await.unwrap();
    assert!(full.builtin && !full.body.is_empty());
    assert_eq!(get(&td, &mut c, "builtin:nope").await.unwrap_err().data.unwrap().code, ErrorCode::NotFound);
    td.shutdown().await;
}

#[tokio::test]
async fn put_get_list_delete_lifecycle() {
    let td = TestDaemon::start().await;
    let mut c = td.local_cli_client();
    let fid = id();
    let saved = put(&td, &mut c, json!({ "flow": def(&fid) })).await.unwrap();
    assert_eq!(saved.id, fid);
    assert_eq!(saved.name, "Zebra Quartz Name");
    assert!(!saved.builtin);
    assert_eq!(saved.created_ms, saved.updated_ms);
    assert!(saved.created_ms > 0);
    assert_eq!(saved.bounds, FlowBounds { max_dispatches: 1, max_parallel: 1, max_judge_calls: 0 });
    assert!(saved.warnings.is_empty());
    assert_eq!(get(&td, &mut c, &fid).await.unwrap(), saved);

    let flows = list(&td, &mut c).await;
    assert_eq!(
        flows.iter().map(|f| f.id.as_str()).collect::<Vec<_>>(),
        vec!["builtin:plan-build-review", fid.as_str()]
    );
    assert_eq!(flows[1], FlowSummary::from(&saved));

    let _: Empty = c.call(&td, methods::FLOW_DELETE, json!({ "id": fid })).await.unwrap();
    assert_eq!(get(&td, &mut c, &fid).await.unwrap_err().data.unwrap().code, ErrorCode::NotFound);
    assert_eq!(list(&td, &mut c).await.len(), 1);
    let e = c.call::<Empty>(&td, methods::FLOW_DELETE, json!({ "id": fid })).await.unwrap_err();
    assert_eq!(data(&e).code, ErrorCode::NotFound);
    td.shutdown().await;
}

#[tokio::test]
async fn an_identical_put_is_a_no_op_and_a_changed_one_bumps_updated_ms() {
    let td = TestDaemon::start().await;
    let mut c = td.local_cli_client();
    let fid = id();
    let first = put(&td, &mut c, json!({ "flow": def(&fid) })).await.unwrap();
    assert_eq!(changes(&mut c).len(), 1);
    assert_eq!(audit(&td).await.len(), 1);

    // 名字前后的空白不算变化
    let again = put(&td, &mut c, json!({ "flow": def(&fid) })).await.unwrap();
    assert_eq!(again, first);
    assert!(changes(&mut c).is_empty());
    assert_eq!(audit(&td).await.len(), 1);

    let mut changed = def(&fid);
    changed["name"] = json!("Another name");
    let second = put(&td, &mut c, json!({ "flow": changed, "if_updated_ms": first.updated_ms })).await.unwrap();
    assert!(second.updated_ms > first.updated_ms);
    assert_eq!(second.created_ms, first.created_ms);
    assert_eq!(second.name, "Another name");
    let ch = changes(&mut c);
    assert_eq!(ch.len(), 1);
    assert_eq!(ch[0].flow.as_ref().unwrap().updated_ms, second.updated_ms);
    let rows = audit(&td).await;
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[1].detail["replaced"], json!(true));
    // 立刻再改一次：updated_ms 严格递增，即使在同一毫秒
    let mut again = def(&fid);
    again["name"] = json!("Third");
    let third = put(&td, &mut c, json!({ "flow": again })).await.unwrap();
    assert!(third.updated_ms > second.updated_ms);
    td.shutdown().await;
}

#[tokio::test]
async fn an_invalid_flow_is_rejected_with_every_issue() {
    let td = TestDaemon::start().await;
    let mut c = td.local_cli_client();
    let mut bad = def(&id());
    bad["format"] = json!(2);
    bad["body"][0]["role"] = json!("ghost");
    bad["body"][0]["prompt"] = json!("");
    let e = put(&td, &mut c, json!({ "flow": bad })).await.unwrap_err();
    let d = data(&e);
    assert_eq!((d.code, d.field.as_deref(), d.reason.as_deref()), (ErrorCode::Invalid, Some("flow"), Some("format")));
    let want = vec![
        FlowIssue { node: None, code: FlowIssueCode::Format, field: Some("format".into()) },
        FlowIssue { node: Some("build".into()), code: FlowIssueCode::Role, field: Some("role".into()) },
        FlowIssue { node: Some("build".into()), code: FlowIssueCode::Field, field: Some("prompt".into()) },
    ];
    assert_eq!(d.issues, want);
    assert!(!e.message.contains("Zebra"));
    // 什么都没存
    assert_eq!(list(&td, &mut c).await.len(), 1);
    assert!(audit(&td).await.is_empty());

    // 不认识的 kind（原始 JSON）：错误码用 unsupported
    let mut raw = def(&id());
    raw["body"][1] = json!({ "kind": "teleport", "id": "x" });
    let e = put(&td, &mut c, json!({ "flow": raw })).await.unwrap_err();
    let d = data(&e);
    assert_eq!(
        (d.code, d.field.as_deref(), d.reason.as_deref()),
        (ErrorCode::Unsupported, Some("flow"), Some("unsupported"))
    );
    assert_eq!(d.issues.len(), 1);
    td.shutdown().await;
}

#[tokio::test]
async fn builtin_ids_are_forbidden_to_write_and_bad_ids_are_invalid() {
    let td = TestDaemon::start().await;
    let mut c = td.local_cli_client();
    let e = put(&td, &mut c, json!({ "flow": def("builtin:plan-build-review") })).await.unwrap_err();
    let d = data(&e);
    assert_eq!((d.code, d.reason.as_deref()), (ErrorCode::Forbidden, Some("builtin")));
    let e = c.call::<Empty>(&td, methods::FLOW_DELETE, json!({ "id": "builtin:plan-build-review" })).await.unwrap_err();
    assert_eq!((data(&e).code, data(&e).reason), (ErrorCode::Forbidden, Some("builtin".into())));
    for bad in ["", "not-a-uuid", "7C1E5A3B-9F4C-4E2E-8A64-0F2B5D9E1A90"] {
        let e = put(&td, &mut c, json!({ "flow": def(bad) })).await.unwrap_err();
        assert_eq!((data(&e).code, data(&e).field), (ErrorCode::Invalid, Some("id".into())), "{bad:?}");
        let e = get(&td, &mut c, bad).await.unwrap_err();
        assert_eq!((data(&e).code, data(&e).field), (ErrorCode::Invalid, Some("id".into())), "{bad:?}");
        let e = c.call::<Empty>(&td, methods::FLOW_DELETE, json!({ "id": bad })).await.unwrap_err();
        assert_eq!((data(&e).code, data(&e).field), (ErrorCode::Invalid, Some("id".into())), "{bad:?}");
    }
    assert!(audit(&td).await.is_empty());
    td.shutdown().await;
}

#[tokio::test]
async fn if_updated_ms_must_match_the_stored_value_and_the_flow_must_exist() {
    let td = TestDaemon::start().await;
    let mut c = td.local_cli_client();
    let fid = id();
    // 不存在的流程带 if_updated_ms：not_found
    let e = put(&td, &mut c, json!({ "flow": def(&fid), "if_updated_ms": 5 })).await.unwrap_err();
    assert_eq!(data(&e).code, ErrorCode::NotFound);
    let saved = put(&td, &mut c, json!({ "flow": def(&fid) })).await.unwrap();
    let mut changed = def(&fid);
    changed["name"] = json!("Other");
    let e =
        put(&td, &mut c, json!({ "flow": changed.clone(), "if_updated_ms": saved.updated_ms + 1 })).await.unwrap_err();
    let d = data(&e);
    assert_eq!(
        (d.code, d.field.as_deref(), d.reason.as_deref(), d.updated_ms),
        (ErrorCode::Invalid, Some("if_updated_ms"), Some("changed"), Some(saved.updated_ms))
    );
    assert_eq!(get(&td, &mut c, &fid).await.unwrap().name, "Zebra Quartz Name");
    put(&td, &mut c, json!({ "flow": changed, "if_updated_ms": saved.updated_ms })).await.unwrap();
    td.shutdown().await;
}

#[tokio::test]
async fn at_most_one_hundred_flows_can_be_saved() {
    let td = TestDaemon::start().await;
    let mut c = td.local_cli_client();
    let roles = serde_json::from_value(json!({ "dev": {} })).unwrap();
    let body: Vec<FlowNode> =
        serde_json::from_value(json!([{ "kind": "gate", "id": "g", "form": "confirm" }])).unwrap();
    for i in 0..100u64 {
        let row = FlowRow {
            id: id(),
            name: format!("flow {i}"),
            definition: encode_definition(1, &roles, &body).unwrap(),
            created_ms: 1000 + i,
            updated_ms: 1000 + i,
        };
        td.ctx.store.flow_upsert(&row).await.unwrap();
    }
    assert_eq!(list(&td, &mut c).await.len(), 101);
    let e = put(&td, &mut c, json!({ "flow": def(&id()) })).await.unwrap_err();
    let d = data(&e);
    assert_eq!(
        (d.code, d.field.as_deref(), d.reason.as_deref()),
        (ErrorCode::Invalid, Some("flows"), Some("too_many"))
    );
    // 替换已有的不受影响
    let existing = list(&td, &mut c).await[1].id.clone();
    put(&td, &mut c, json!({ "flow": def(&existing) })).await.unwrap();
    // 删一份就又能存
    let _: Empty = c.call(&td, methods::FLOW_DELETE, json!({ "id": existing })).await.unwrap();
    put(&td, &mut c, json!({ "flow": def(&id()) })).await.unwrap();
    // 最近改的在前
    assert_eq!(list(&td, &mut c).await[1].name, "Zebra Quartz Name");
    td.shutdown().await;
}

#[tokio::test]
async fn an_unreadable_stored_row_stays_listed_and_can_be_deleted_or_replaced() {
    let td = TestDaemon::start().await;
    let mut c = td.local_cli_client();
    let bad = id();
    let row =
        FlowRow { id: bad.clone(), name: "x".into(), definition: "{not json".into(), created_ms: 7, updated_ms: 9 };
    td.ctx.store.flow_upsert(&row).await.unwrap();
    let flows = list(&td, &mut c).await;
    assert_eq!(flows.len(), 2);
    let s = &flows[1];
    assert_eq!((s.id.as_str(), s.name.as_str(), s.format, s.created_ms, s.updated_ms), (bad.as_str(), "x", 0, 7, 9));
    assert!(s.roles.is_empty());
    assert_eq!(s.bounds, FlowBounds { max_dispatches: 0, max_parallel: 1, max_judge_calls: 0 });
    assert_eq!(s.errors, vec![FlowIssue { node: None, code: FlowIssueCode::Format, field: Some("definition".into()) }]);
    assert_eq!(get(&td, &mut c, &bad).await.unwrap_err().data.unwrap().code, ErrorCode::Internal);

    // 整份替换它：created_ms 保持，审计里是 replaced
    let saved = put(&td, &mut c, json!({ "flow": def(&bad) })).await.unwrap();
    assert_eq!(saved.created_ms, 7);
    assert!(saved.updated_ms > 9);
    assert_eq!(audit(&td).await[0].detail["replaced"], json!(true));
    assert!(get(&td, &mut c, &bad).await.unwrap().errors.is_empty());

    // 另一份读不出来的行可以删
    let bad2 = id();
    let row = FlowRow { id: bad2.clone(), name: "y".into(), definition: "[]".into(), created_ms: 1, updated_ms: 1 };
    td.ctx.store.flow_upsert(&row).await.unwrap();
    assert_eq!(list(&td, &mut c).await.len(), 3);
    let _: Empty = c.call(&td, methods::FLOW_DELETE, json!({ "id": bad2 })).await.unwrap();
    assert_eq!(list(&td, &mut c).await.len(), 2);
    td.shutdown().await;
}

#[tokio::test]
async fn a_stored_flow_that_no_longer_validates_reports_its_errors() {
    let td = TestDaemon::start().await;
    let mut c = td.local_cli_client();
    let fid = id();
    let definition = json!({
        "format": 1,
        "roles": { "dev": {} },
        "body": [{ "kind": "parallel", "id": "x" }]
    })
    .to_string();
    let row = FlowRow { id: fid.clone(), name: "newer".into(), definition, created_ms: 5, updated_ms: 5 };
    td.ctx.store.flow_upsert(&row).await.unwrap();
    let want = FlowIssue { node: None, code: FlowIssueCode::Unsupported, field: Some("kind".into()) };
    let f = get(&td, &mut c, &fid).await.unwrap();
    assert_eq!(f.errors, vec![want.clone()]);
    assert_eq!(f.bounds.max_parallel, 1);
    let s = list(&td, &mut c).await.into_iter().find(|s| s.id == fid).unwrap();
    assert_eq!(s.errors, vec![want]);
    assert_eq!(s.bounds, FlowBounds { max_dispatches: 0, max_parallel: 1, max_judge_calls: 0 });
    // errors 在请求里被忽略
    let mut req = def(&id());
    req["errors"] = json!([{ "code": "format" }]);
    assert!(put(&td, &mut c, json!({ "flow": req })).await.unwrap().errors.is_empty());
    td.shutdown().await;
}

#[tokio::test]
async fn error_messages_carry_no_user_text() {
    let td = TestDaemon::start().await;
    let mut c = td.local_cli_client();
    let mut bad = def(&id());
    bad["body"][0]["retries"] = json!("zebra secret");
    let e = put(&td, &mut c, json!({ "flow": bad })).await.unwrap_err();
    assert_eq!(data(&e).code, ErrorCode::Invalid);
    assert_eq!(e.message, "invalid params");
    assert!(!format!("{e:?}").contains("zebra"));
    let e = get(&td, &mut c, &format!("builtin:{}", "x".repeat(10_000))).await.unwrap_err();
    assert_eq!(data(&e).code, ErrorCode::NotFound);
    assert!(e.message.len() < 100, "{}", e.message.len());
    td.shutdown().await;
}

#[tokio::test]
async fn concurrent_puts_with_the_same_if_updated_ms_let_exactly_one_win() {
    let td = TestDaemon::start().await;
    let mut a = td.local_cli_client();
    let mut b = td.local_cli_client();
    let fid = id();
    let saved = put(&td, &mut a, json!({ "flow": def(&fid) })).await.unwrap();
    let (mut one, mut two) = (def(&fid), def(&fid));
    one["name"] = json!("One");
    two["name"] = json!("Two");
    let (r1, r2) = tokio::join!(
        put(&td, &mut a, json!({ "flow": one, "if_updated_ms": saved.updated_ms })),
        put(&td, &mut b, json!({ "flow": two, "if_updated_ms": saved.updated_ms })),
    );
    let (ok, err) = match (r1, r2) {
        (Ok(f), Err(e)) | (Err(e), Ok(f)) => (f, e),
        other => panic!("exactly one put must win: {other:?}"),
    };
    let d = data(&err);
    assert_eq!((d.code, d.reason.as_deref(), d.updated_ms), (ErrorCode::Invalid, Some("changed"), Some(ok.updated_ms)));
    assert_eq!(get(&td, &mut a, &fid).await.unwrap().name, ok.name);
    td.shutdown().await;
}

#[tokio::test]
async fn spelling_out_the_defaults_is_still_a_no_op() {
    let td = TestDaemon::start().await;
    let mut c = td.local_cli_client();
    let fid = id();
    let first = put(&td, &mut c, json!({ "flow": def(&fid) })).await.unwrap();
    let mut spelled = def(&fid);
    spelled["body"][0]["changes"] = json!("keep");
    spelled["body"][0]["retries"] = json!(0);
    let _ = changes(&mut c);
    let again = put(&td, &mut c, json!({ "flow": spelled })).await.unwrap();
    assert_eq!(again, first);
    assert!(changes(&mut c).is_empty());
    assert_eq!(audit(&td).await.len(), 1);
    td.shutdown().await;
}

#[tokio::test]
async fn validation_comes_before_the_if_updated_ms_check() {
    let td = TestDaemon::start().await;
    let mut c = td.local_cli_client();
    let fid = id();
    let saved = put(&td, &mut c, json!({ "flow": def(&fid) })).await.unwrap();
    let mut bad = def(&fid);
    bad["format"] = json!(2);
    let e = put(&td, &mut c, json!({ "flow": bad, "if_updated_ms": saved.updated_ms + 100 })).await.unwrap_err();
    let d = data(&e);
    assert_eq!((d.code, d.field.as_deref(), d.reason.as_deref()), (ErrorCode::Invalid, Some("flow"), Some("format")));
    td.shutdown().await;
}

#[tokio::test]
async fn an_agent_connection_gets_plain_forbidden_for_a_builtin_id() {
    let td = TestDaemon::start().await;
    let mut mcp = td.local_mcp_client();
    let mut cli = td.local_cli_client();
    let e = put(&td, &mut mcp, json!({ "flow": def("builtin:plan-build-review") })).await.unwrap_err();
    assert_eq!((data(&e).code, data(&e).reason), (ErrorCode::Forbidden, None));
    let e =
        mcp.call::<Empty>(&td, methods::FLOW_DELETE, json!({ "id": "builtin:plan-build-review" })).await.unwrap_err();
    assert_eq!((data(&e).code, data(&e).reason), (ErrorCode::Forbidden, None));
    let e = put(&td, &mut cli, json!({ "flow": def("builtin:plan-build-review") })).await.unwrap_err();
    assert_eq!((data(&e).code, data(&e).reason), (ErrorCode::Forbidden, Some("builtin".into())));
    td.shutdown().await;
}

#[tokio::test]
async fn an_oversized_put_reports_only_the_flow_level_size_issues_and_stores_nothing() {
    let td = TestDaemon::start().await;
    let mut c = td.local_cli_client();
    let note = "n".repeat(1000);
    let body: Vec<Value> =
        (0..1000).map(|i| json!({ "kind": "gate", "id": format!("g{i}"), "form": "confirm", "note": note })).collect();
    let mut big = def(&id());
    big["body"] = Value::Array(body);
    assert!(big.to_string().len() > 1_000_000);
    let e = put(&td, &mut c, json!({ "flow": big })).await.unwrap_err();
    let d = data(&e);
    assert_eq!((d.code, d.reason.as_deref()), (ErrorCode::Invalid, Some("size")));
    assert_eq!(
        d.issues,
        vec![
            FlowIssue { node: None, code: FlowIssueCode::Size, field: Some("body".into()) },
            FlowIssue { node: None, code: FlowIssueCode::Size, field: Some("flow".into()) },
        ]
    );
    assert_eq!(list(&td, &mut c).await.len(), 1);
    assert!(audit(&td).await.is_empty());
    td.shutdown().await;
}

#[tokio::test]
async fn flow_changed_is_broadcast_with_the_summary() {
    let td = TestDaemon::start().await;
    let mut writer = td.local_cli_client();
    let mut watcher = td.client("phone");
    let fid = id();
    let saved = put(&td, &mut writer, json!({ "flow": def(&fid) })).await.unwrap();
    let n = watcher
        .wait_notification(Duration::from_secs(5), |n| n.method == methods::FLOW_CHANGED)
        .await
        .expect("flow.changed after put");
    let ch: FlowChanged = serde_json::from_value(n.params).unwrap();
    assert_eq!(ch, FlowChanged { id: fid.clone(), flow: Some(FlowSummary::from(&saved)), deleted: false });
    assert!(ch.flow.as_ref().is_some_and(|s| s.roles["dev"].label.as_deref() == Some("Zebra Label")));
    let _: Empty = writer.call(&td, methods::FLOW_DELETE, json!({ "id": fid })).await.unwrap();
    let n = watcher
        .wait_notification(Duration::from_secs(5), |n| n.method == methods::FLOW_CHANGED)
        .await
        .expect("flow.changed after delete");
    let ch: FlowChanged = serde_json::from_value(n.params).unwrap();
    assert_eq!(ch, FlowChanged { id: fid, flow: None, deleted: true });
    td.shutdown().await;
}

#[tokio::test]
async fn the_audit_trail_holds_no_flow_text() {
    let td = TestDaemon::start().await;
    let mut c = td.local_cli_client();
    let fid = id();
    put(&td, &mut c, json!({ "flow": def(&fid) })).await.unwrap();
    let _: Empty = c.call(&td, methods::FLOW_DELETE, json!({ "id": fid })).await.unwrap();
    let rows = audit(&td).await;
    assert_eq!(rows.iter().map(|r| r.action.as_str()).collect::<Vec<_>>(), vec!["flow.put", "flow.delete"]);
    assert_eq!(rows[0].target.as_deref(), Some(fid.as_str()));
    assert_eq!(rows[0].detail, json!({ "replaced": false, "nodes": 2, "roles": 1, "max_dispatches": 1 }));
    assert_eq!(rows[1].detail, json!({}));
    let all = serde_json::to_string(&rows).unwrap().to_lowercase();
    for word in ["zebra", "quartz", "prompt text", "note text"] {
        assert!(!all.contains(word), "audit leaked {word:?}: {all}");
    }
    td.shutdown().await;
}

#[tokio::test]
async fn an_agent_connection_can_read_and_validate_but_not_write() {
    let td = TestDaemon::start().await;
    let mut mcp = td.local_mcp_client();
    let fid = id();
    assert_eq!(list(&td, &mut mcp).await.len(), 1);
    assert!(get(&td, &mut mcp, "builtin:plan-build-review").await.is_ok());
    let v: FlowValidateResult = mcp.call(&td, methods::FLOW_VALIDATE, json!({ "flow": def(&fid) })).await.unwrap();
    assert!(v.errors.is_empty());
    let e = put(&td, &mut mcp, json!({ "flow": def(&fid) })).await.unwrap_err();
    assert_eq!(data(&e).code, ErrorCode::Forbidden);
    let mut cli = td.local_cli_client();
    put(&td, &mut cli, json!({ "flow": def(&fid) })).await.unwrap();
    let e = mcp.call::<Empty>(&td, methods::FLOW_DELETE, json!({ "id": fid })).await.unwrap_err();
    assert_eq!(data(&e).code, ErrorCode::Forbidden);
    assert!(get(&td, &mut cli, &fid).await.is_ok());
    td.shutdown().await;
}

#[tokio::test]
async fn validate_reports_without_saving_and_needs_no_id() {
    let td = TestDaemon::start().await;
    let mut c = td.local_cli_client();
    let mut flow = def("");
    flow.as_object_mut().unwrap().remove("id");
    let v: FlowValidateResult = c.call(&td, methods::FLOW_VALIDATE, json!({ "flow": flow })).await.unwrap();
    assert_eq!(v.bounds, Some(FlowBounds { max_dispatches: 1, max_parallel: 1, max_judge_calls: 0 }));
    assert!(v.errors.is_empty() && v.warnings.is_empty());

    flow["roles"] = json!({});
    let v: FlowValidateResult = c.call(&td, methods::FLOW_VALIDATE, json!({ "flow": flow })).await.unwrap();
    assert_eq!(v.bounds, None);
    assert_eq!(v.errors[0], FlowIssue { node: None, code: FlowIssueCode::Size, field: Some("roles".into()) });
    assert_eq!(list(&td, &mut c).await.len(), 1);
    assert!(audit(&td).await.is_empty());
    assert!(changes(&mut c).is_empty());
    td.shutdown().await;
}
