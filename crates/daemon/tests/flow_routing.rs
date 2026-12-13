//! 流程路由的定义、权限和项目生命周期（docs/spec/daemon.md § 30.12、§ 30.18–§ 30.20）。
//! 运行和答复使用 flow_exec.rs 的假 agent 夹具。

mod common;

use anycon_daemon::local_methods::{FLOW_CHECK_DELETE as DELETE, FLOW_CHECK_SET as SET};
use anycon_protocol::*;
use common::wt::{code, reason, Fx};
use serde_json::{json, Value};

fn params(project: &str, name: &str) -> Value {
    json!({"project":project,"name":name,"command":["test","private arg"]})
}

#[tokio::test]
async fn checks_are_local_to_write_readable_by_devices_and_redacted_in_audit() {
    let mut f = Fx::new().await;
    let p = params("proj", "test-code");
    let mut mcp = f.td.local_mcp_client();
    let mut phone = f.td.hub_client("phone", "Phone");
    for method in [SET, DELETE] {
        for c in [&mut mcp, &mut phone] {
            assert_eq!(code(&c.call::<Value>(&f.td, method, p.clone()).await.unwrap_err()), ErrorCode::Forbidden);
        }
    }
    let check: FlowCheck = f.call(SET, p.clone()).await.unwrap();
    assert_eq!(check.command, ["test", "private arg"]);
    assert_eq!(check.timeout_ms, 600_000);
    for c in [&mut mcp, &mut phone] {
        let got: FlowChecksResult = c.call(&f.td, methods::FLOW_CHECKS, json!({"project":"proj"})).await.unwrap();
        assert_eq!(got.checks, std::slice::from_ref(&check));
    }
    let mut changed = p.clone();
    changed["command"] = json!(["private replacement"]);
    changed["timeout_ms"] = json!(10000);
    let replaced: FlowCheck = f.call(SET, changed).await.unwrap();
    assert_eq!(replaced.timeout_ms, 10000);
    assert_eq!(replaced.command, ["private replacement"]);
    let all: FlowChecksResult = f.call(methods::FLOW_CHECKS, json!({})).await.unwrap();
    assert_eq!(all.checks, [replaced]);
    assert_eq!(f.call::<Value>(DELETE, p.clone()).await.unwrap(), json!({}));
    assert_eq!(code(&f.call::<Value>(DELETE, p).await.unwrap_err()), ErrorCode::NotFound);
    let audit: Vec<_> =
        f.td.ctx
            .audit
            .query(None, None, 100)
            .await
            .into_iter()
            .filter(|a| a.action.starts_with("flow.check_"))
            .collect();
    assert_eq!(audit.len(), 3);
    assert!(audit
        .iter()
        .all(|a| a.target.as_deref() == Some("proj/test-code") && !a.detail.to_string().contains("private")));
    assert!(audit.iter().any(|a| a.action == "flow.check_set"
        && a.detail["replaced"] == true
        && a.detail["args"] == 1
        && a.detail["timeout_ms"] == 10000));
    assert!(audit
        .iter()
        .any(|a| a.action == "flow.check_delete" && a.detail == json!({"project":"proj","name":"test-code"})));
    f.td.shutdown().await;
}

#[tokio::test]
async fn checks_validate_each_field_and_limit_new_names_per_project() {
    let mut f = Fx::new().await;
    for method in [SET, DELETE] {
        assert_eq!(code(&f.call::<Value>(method, params("missing", "test")).await.unwrap_err()), ErrorCode::NotFound);
        for bad in ["", "A", "a.b", "a b", "å", &"a".repeat(33)] {
            let e = f.call::<Value>(method, params("proj", bad)).await.unwrap_err();
            assert_eq!(code(&e), ErrorCode::Invalid);
            assert_eq!(e.data.unwrap().field.as_deref(), Some("name"));
        }
    }
    for (field, values) in [
        (
            "command",
            vec![
                json!([]),
                json!(vec!["x"; 65]),
                json!([""]),
                json!(["a\0b"]),
                json!([1]),
                json!("cmd"),
                json!(["é".repeat(2049)]),
                json!(vec!["a".repeat(4096); 5]),
            ],
        ),
        ("timeout_ms", vec![json!(9999), json!(7200001), json!(-1), json!("hour")]),
    ] {
        for value in values {
            let mut p = params("proj", "test");
            p[field] = value;
            let e = f.call::<Value>(SET, p).await.unwrap_err();
            assert_eq!(code(&e), ErrorCode::Invalid);
            assert_eq!(e.data.unwrap().field.as_deref(), Some(field));
        }
    }
    for i in (0..20).rev() {
        f.call::<Value>(SET, params("proj", &format!("c{i:02}"))).await.unwrap();
    }
    let e = f.call::<Value>(SET, params("proj", "new")).await.unwrap_err();
    assert_eq!(code(&e), ErrorCode::Invalid);
    assert_eq!(reason(&e), Some("too_many"));
    assert_eq!(e.data.unwrap().field.as_deref(), Some("name"));
    f.call::<Value>(SET, params("proj", "c01")).await.unwrap();
    std::fs::create_dir(f.td.workspace.join("other")).unwrap();
    f.call::<Value>(SET, params("other", "c01")).await.unwrap();
    let all: FlowChecksResult = f.call(methods::FLOW_CHECKS, json!({})).await.unwrap();
    assert_eq!(all.checks.len(), 21);
    assert_eq!(all.checks[0].project, "other");
    assert_eq!(all.checks[1].name, "c00");
    assert_eq!(all.checks[20].name, "c19");
    for (name, count) in [("missing", 0), ("other", 1), ("proj", 20)] {
        let got: FlowChecksResult = f.call(methods::FLOW_CHECKS, json!({"project":name})).await.unwrap();
        assert_eq!(got.checks.len(), count);
    }
    f.td.shutdown().await;
}

#[tokio::test]
async fn checks_are_removed_on_rename_trash_and_unlink() {
    let mut f = Fx::new().await;
    let root = anycon_daemon::sys::canonicalize(f.td.dir.path()).unwrap().join("machine");
    let dir = root.join("linked");
    std::fs::create_dir_all(&dir).unwrap();
    anycon_daemon::config::set_value(&f.td.paths, "workspace.link_roots", &json!([root]).to_string()).unwrap();
    f.td.ctx.config.reload().unwrap();
    f.call::<Value>(methods::WORKSPACE_LINK, json!({"path":dir,"name":"linked"})).await.unwrap();
    for (project, method, p) in [
        ("proj", methods::WORKSPACE_RENAME, json!({"from":"proj","to":"renamed"})),
        ("renamed", methods::WORKSPACE_TRASH, json!({"name":"renamed"})),
        ("linked", methods::WORKSPACE_RENAME, json!({"from":"linked","to":"another"})),
        ("another", methods::WORKSPACE_UNLINK, json!({"name":"another"})),
    ] {
        f.call::<Value>(SET, params(project, "test")).await.unwrap();
        f.call::<Value>(method, p).await.unwrap();
        let all: FlowChecksResult = f.call(methods::FLOW_CHECKS, json!({})).await.unwrap();
        assert!(all.checks.is_empty(), "{method}");
    }
    f.td.shutdown().await;
}

#[tokio::test]
async fn flow_judge_follows_triage_and_deletion_clears_an_explicit_selection() {
    let mut f = Fx::new().await;
    for name in ["tri", "chosen"] {
        f.call::<JudgeInfo>(methods::NODE_SET_JUDGE_BACKEND, json!({"name":name,"kind":"agent","agent":"fake"}))
            .await
            .unwrap();
    }
    for (key, value) in [("judge.triage", "tri"), ("judge.flow", "chosen")] {
        f.call::<Value>(methods::NODE_SET_CONFIG, json!({"changes":[{"key":key,"value":value}]})).await.unwrap();
        let info: NodeInfo = f.call(methods::NODE_INFO, json!({})).await.unwrap();
        assert!(info.capabilities.flow_routing);
        assert_eq!(info.judge.unwrap().flow.as_deref(), Some(value));
    }
    let info: JudgeInfo = f.call(methods::NODE_DELETE_JUDGE_BACKEND, json!({"name":"chosen"})).await.unwrap();
    assert_eq!(info.flow.as_deref(), Some("tri"));
    assert!(f.td.ctx.config.get().judge.flow.is_empty());
    f.td.shutdown().await;
}

#[tokio::test]
async fn draft_checks_caller_description_and_project_before_declining() {
    let mut f = Fx::new().await;
    use anycon_daemon::clients::Caller;
    for mut client in
        [f.td.local_mcp_client(), f.td.client_as(Caller::flow("run")), f.td.client_as(Caller::twin("self"))]
    {
        let e = client.call::<Value>(&f.td, methods::FLOW_DRAFT, json!({})).await.unwrap_err();
        assert_eq!(code(&e), ErrorCode::Forbidden);
    }
    for description in [Value::Null, json!(" \n "), json!("雪".repeat(2001))] {
        let e = f.call::<Value>(methods::FLOW_DRAFT, json!({"description":description})).await.unwrap_err();
        assert_eq!(code(&e), ErrorCode::Invalid);
        assert_eq!(e.data.unwrap().field.as_deref(), Some("description"));
    }
    for (project, expected) in [("missing", ErrorCode::NotFound), ("proj", ErrorCode::Invalid)] {
        let e = f
            .call::<Value>(
                methods::FLOW_DRAFT,
                json!({"project":project,"description":format!(" {} \n","雪".repeat(2000))}),
            )
            .await
            .unwrap_err();
        assert_eq!(code(&e), expected);
        if project == "proj" {
            assert_eq!(reason(&e), Some("not_configured"));
        }
    }
    f.td.shutdown().await;
}

#[tokio::test]
async fn put_accepts_all_routing_kinds_and_computes_independent_bounds() {
    let mut f = Fx::new().await;
    let flow = json!({"name":"routing","id":uuid::Uuid::new_v4().to_string(),"format":1,"roles":{"dev":{}},"body":[
        {"kind":"gate","id":"ask","form":"question","note":"which?","options":[{"value":"a"},{"value":"b"}]},
        {"kind":"check","id":"test","name":"run-tests"},
        {"kind":"choice","id":"b","branches":[{"when":{"all":[{"ref":{"step":"test","field":"result"},"op":"eq","value":"fail"}]},
            "body":[{"kind":"judge","id":"j","question":"fix?","inputs":[{"ref":{"step":"ask","field":"answer"}},{"ref":{"step":"test","field":"output"}}],"values":["yes","no"],"retries":2}]}],
            "otherwise":[{"kind":"agent","id":"a","role":"dev","prompt":"finish"}]}
    ]});
    let saved: Flow = f.call(methods::FLOW_PUT, json!({"flow":flow})).await.unwrap();
    assert_eq!(saved.bounds, FlowBounds { max_dispatches: 1, max_parallel: 1, max_judge_calls: 3 });
    f.td.shutdown().await;
}

#[tokio::test]
async fn orphaned_checks_remain_readable_and_deletable_but_cannot_be_replaced() {
    let mut f = Fx::new().await;
    let mut p = params("proj", "test");
    p["timeout_ms"] = Value::Null;
    let saved: FlowCheck = f.call(SET, p.clone()).await.unwrap();
    assert_eq!(saved.timeout_ms, 600_000);
    std::fs::rename(&f.repo, f.td.workspace.join("elsewhere")).unwrap();
    let e = f.call::<Value>(methods::WORKSPACE_TRASH, json!({"name":"proj"})).await.unwrap_err();
    assert_eq!(code(&e), ErrorCode::NotFound);
    assert_eq!(code(&f.call::<Value>(SET, p.clone()).await.unwrap_err()), ErrorCode::NotFound);
    let got: FlowChecksResult = f.call(methods::FLOW_CHECKS, json!({"project":"proj"})).await.unwrap();
    assert_eq!(got.checks, [saved]);
    f.call::<Value>(DELETE, p.clone()).await.unwrap();
    assert_eq!(code(&f.call::<Value>(DELETE, p).await.unwrap_err()), ErrorCode::NotFound);
    f.td.shutdown().await;
}

#[tokio::test]
async fn occupied_destination_and_failed_deletion_do_not_move_projects_or_remove_checks() {
    let mut f = Fx::new().await;
    std::fs::create_dir(f.td.workspace.join("other")).unwrap();
    for project in ["proj", "other"] {
        f.call::<Value>(SET, params(project, "test")).await.unwrap();
    }
    let before = f.td.ctx.store.flow_checks(None).await.unwrap();
    let rename = json!({"from":"proj","to":"other"});
    let err = f.call::<Value>(methods::WORKSPACE_RENAME, rename.clone()).await.unwrap_err();
    assert_eq!(code(&err), ErrorCode::Exists);
    assert_eq!(f.td.ctx.store.flow_checks(None).await.unwrap(), before);
    std::fs::remove_dir(f.td.workspace.join("other")).unwrap();
    // 在清理目标名时拒绝删除，原项目的删除也要回滚。
    sqlx::query(
        "CREATE TRIGGER refuse_checks BEFORE DELETE ON flow_checks WHEN old.project='other'
                 BEGIN SELECT RAISE(ABORT,'refused'); END",
    )
    .execute(f.td.ctx.store.pool())
    .await
    .unwrap();
    let err = f.call::<Value>(methods::WORKSPACE_RENAME, rename).await.unwrap_err();
    assert_eq!(code(&err), ErrorCode::Internal);
    assert!(f.repo.is_dir() && !f.td.workspace.join("other").exists());
    assert_eq!(f.td.ctx.store.flow_checks(None).await.unwrap(), before);
    f.td.shutdown().await;
}

#[tokio::test]
async fn new_project_owners_never_inherit_stale_commands() {
    let mut f = Fx::new().await;
    let trash = f.td.ctx.workspace.trash("proj").await.unwrap();
    for name in ["proj", "new", "linked", "renamed", "other"] {
        let path = f.td.workspace.join(name);
        std::fs::create_dir(&path).unwrap();
        f.call::<Value>(SET, params(name, "test")).await.unwrap();
        std::fs::remove_dir(path).unwrap();
    }
    f.td.ctx.workspace.restore(&trash.id).await.unwrap();
    f.td.ctx.workspace.create("new", false, None).await.unwrap();
    assert!(f.td.ctx.store.flow_checks(Some("new")).await.unwrap().is_empty());
    f.td.ctx.workspace.rename("new", "renamed").await.unwrap();
    let root = anycon_daemon::sys::canonicalize(f.td.dir.path()).unwrap().join("machine");
    let dir = root.join("linked");
    std::fs::create_dir_all(&dir).unwrap();
    anycon_daemon::config::set_value(&f.td.paths, "workspace.link_roots", &json!([root]).to_string()).unwrap();
    f.td.ctx.config.reload().unwrap();
    f.call::<Value>(methods::WORKSPACE_LINK, json!({"path":dir,"name":"linked"})).await.unwrap();
    let left = f.td.ctx.store.flow_checks(None).await.unwrap();
    assert_eq!(left.iter().map(|c| c.project.as_str()).collect::<Vec<_>>(), ["other"]);
    f.td.ctx.workspace.rename("linked", "other").await.unwrap();
    assert!(f.td.ctx.store.flow_checks(None).await.unwrap().is_empty());
    f.td.shutdown().await;
}

#[tokio::test]
async fn check_names_follow_workspace_spelling_even_after_external_removal() {
    let mut f = Fx::new().await;
    let path = f.td.workspace.join("Café");
    std::fs::create_dir(&path).unwrap();
    let alias = if f.td.ctx.workspace.same_project_name("a", "A") { "cafe\u{301}" } else { "Cafe\u{301}" };
    let saved: FlowCheck = f.call(SET, params(alias, "test")).await.unwrap();
    assert_eq!(saved.project, f.td.ctx.workspace.canonical_project_name("Café"));
    for name in [alias, "Café"] {
        let got: FlowChecksResult = f.call(methods::FLOW_CHECKS, json!({"project":name})).await.unwrap();
        assert_eq!(got.checks, std::slice::from_ref(&saved));
    }
    f.call::<Value>(DELETE, params(alias, "test")).await.unwrap();
    f.call::<Value>(SET, params("Café", "test")).await.unwrap();
    std::fs::remove_dir(path).unwrap();
    f.call::<Value>(DELETE, params(alias, "test")).await.unwrap();
    f.td.shutdown().await;
}
