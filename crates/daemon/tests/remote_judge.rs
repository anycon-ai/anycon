//! `node.set_judge_backend` / `node.delete_judge_backend`（docs/spec/daemon.md § 25）：新建 / 替换 / 删除、主人确认、
//! 密钥沿用规则、本机定义的后端不能远程碰、密钥不外泄。

use std::time::Duration;

use anycon_daemon::clients::Caller;
use anycon_daemon::testutil::{TestClient, TestDaemon};
use anycon_protocol::*;
use serde_json::{json, Value};

const OWNER_PW: &str = "owner password 1";
const SECRET: &str = "sk-very-secret-key-123";

fn file(td: &TestDaemon) -> String {
    std::fs::read_to_string(td.paths.config_toml()).unwrap()
}

fn code(e: &RpcError) -> (ErrorCode, Option<String>, Option<String>) {
    let d = e.data.clone().expect("error data");
    (d.code, d.field, d.reason)
}

fn api(name: &str) -> Value {
    json!({ "name": name, "kind": "api", "format": "openai", "model": "gpt-x", "api_key": SECRET, "password": OWNER_PW })
}

async fn trusted_password(td: &TestDaemon) {
    td.ctx.enroll.set_password(&Caller::local_cli(), Some(OWNER_PW.into())).await.unwrap();
}

async fn set(c: &mut TestClient, td: &TestDaemon, p: Value) -> Result<JudgeInfo, RpcError> {
    c.call(td, methods::NODE_SET_JUDGE_BACKEND, p).await
}

fn backend<'a>(j: &'a JudgeInfo, name: &str) -> &'a JudgeBackendInfo {
    j.backends.iter().find(|b| b.name == name).unwrap_or_else(|| panic!("no backend {name}"))
}

async fn audit(td: &TestDaemon, action: &str) -> Vec<AuditEntry> {
    td.ctx.audit.query(None, None, 500).await.into_iter().filter(|e| e.action == action).collect()
}

#[tokio::test]
async fn an_agent_backend_is_created_and_replaced_without_a_password_and_selectable_at_once() {
    let td = TestDaemon::start().await;
    let mut phone = td.hub_client("dev-phone", "Phone");
    let info: NodeInfo = phone.call(&td, methods::NODE_INFO, json!({})).await.unwrap();
    assert!(info.capabilities.judge_backends && info.capabilities.preview_ports_admin);

    let j = set(&mut phone, &td, json!({ "name": "local-agent", "kind": "agent", "agent": "fake", "model": "m1" }))
        .await
        .unwrap();
    let b = backend(&j, "local-agent");
    assert_eq!(
        (b.kind, b.agent.as_deref(), b.model.as_deref(), b.remote_editable),
        (JudgeBackendKind::Agent, Some("fake"), Some("m1"), true)
    );
    // `judge.*` 的可选值马上带上新后端
    let cfg: NodeConfigResult = phone.call(&td, methods::NODE_GET_CONFIG, json!({})).await.unwrap();
    for key in ["judge.extract", "judge.triage", "judge.advisor", "judge.flow"] {
        assert_eq!(cfg.items.iter().find(|i| i.key == key).unwrap().options, vec!["", "local-agent"]);
    }
    let _: NodeConfigResult = phone
        .call(&td, methods::NODE_SET_CONFIG, json!({ "changes": [{ "key": "judge.triage", "value": "local-agent" }] }))
        .await
        .unwrap();
    // node.info 是同一份摘要
    let info: NodeInfo = phone.call(&td, methods::NODE_INFO, json!({})).await.unwrap();
    assert_eq!(info.judge.as_ref().unwrap().triage.as_deref(), Some("local-agent"));
    assert_eq!(info.judge.unwrap().backends, j.backends);

    // 替换：整张表重写，旧字段不留
    let j = set(&mut phone, &td, json!({ "name": "local-agent", "kind": "agent", "agent": "fake", "timeout": "30s" }))
        .await
        .unwrap();
    assert_eq!(backend(&j, "local-agent").model, None);
    let text = file(&td);
    assert!(text.contains("timeout = \"30s\"") && !text.contains("m1"), "{text}");

    // 审计
    let a = audit(&td, "judge.backend_set").await;
    assert_eq!(a.len(), 2);
    assert_eq!(a[0].target.as_deref(), Some("local-agent"));
    td.shutdown().await;
}

#[tokio::test]
async fn invalid_requests_are_refused_with_the_field_named() {
    let td = TestDaemon::start().await;
    trusted_password(&td).await;
    let mut phone = td.hub_client("dev-phone", "Phone");
    let field = |e: RpcError| {
        let (c, f, r) = code(&e);
        assert_eq!(c, ErrorCode::Invalid, "{e:?}");
        (f.unwrap_or_default(), r.unwrap_or_default())
    };
    for (p, want) in [
        (json!({ "name": "", "kind": "agent", "agent": "fake" }), "name"),
        (json!({ "name": "a b", "kind": "agent", "agent": "fake" }), "name"),
        (json!({ "name": "x".repeat(41), "kind": "agent", "agent": "fake" }), "name"),
        (json!({ "name": "a", "kind": "agent" }), "agent"),
        (json!({ "name": "a", "kind": "agent", "agent": "nope" }), "agent"),
        (json!({ "name": "a", "kind": "agent", "agent": "fake", "timeout": "1s" }), "timeout"),
        (json!({ "name": "a", "kind": "agent", "agent": "fake", "format": "openai" }), "format"),
        (json!({ "name": "a", "kind": "agent", "agent": "fake", "api_key": "k" }), "api_key"),
        (json!({ "name": "a", "kind": "bogus" }), "kind"),
        (json!({ "name": "a", "kind": "api", "model": "m", "api_key": "k" }), "format"),
        (json!({ "name": "a", "kind": "api", "format": "openai", "api_key": "k" }), "model"),
        (json!({ "name": "a", "kind": "api", "format": "openai", "model": "m", "api_key": "  " }), "api_key"),
        (
            json!({ "name": "a", "kind": "api", "format": "openai", "model": "m", "api_key": "k", "base_url": "http://127.0.0.1:9" }),
            "base_url",
        ),
        (
            json!({ "name": "a", "kind": "api", "format": "openai", "model": "m", "api_key": "k", "base_url": "http://example.com" }),
            "base_url",
        ),
        (
            json!({ "name": "a", "kind": "api", "format": "openai", "model": "m", "api_key": "k", "base_url": "https://u:p@example.com" }),
            "base_url",
        ),
        (
            json!({ "name": "a", "kind": "api", "format": "openai", "model": "m", "api_key": "k", "max_output_tokens": 0 }),
            "max_output_tokens",
        ),
        (
            json!({ "name": "a", "kind": "api", "format": "openai", "model": "m", "api_key": "k", "effort": "high" }),
            "effort",
        ),
        (
            json!({ "name": "a", "kind": "api", "format": "anthropic", "model": "m", "api_key": "k", "timeout": "2h" }),
            "timeout",
        ),
    ] {
        // 带着对的口令，也不是确认出的问题；不带口令时 `invalid` 也先于主人确认
        let mut with_pw = p.clone();
        with_pw["password"] = json!(OWNER_PW);
        assert_eq!(field(set(&mut phone, &td, with_pw).await.unwrap_err()).0, want, "{p}");
        assert_eq!(field(set(&mut phone, &td, p.clone()).await.unwrap_err()).0, want, "{p}");
    }
    assert!(!file(&td).contains("judge"), "nothing was written");
    // 从没因为 invalid 去校验过口令
    assert_eq!(td.ctx.store.enroll_password_get().await.unwrap().unwrap().owner_failures, 0);
    td.shutdown().await;
}

#[tokio::test]
async fn an_agent_backend_model_cannot_smuggle_an_option_or_whitespace_into_argv() {
    let td = TestDaemon::start().await;
    trusted_password(&td).await;
    let mut phone = td.hub_client("dev-phone", "Phone");
    let long = "m".repeat(201);
    // agent 后端：`-` 开头、含空白 / 控制字符、太长都拒绝；api 后端只拒控制字符和太长
    for (kind_fields, model, reason) in [
        (json!({ "kind": "agent", "agent": "fake" }), "--dangerous".to_string(), "format"),
        (json!({ "kind": "agent", "agent": "fake" }), "-m".to_string(), "format"),
        (json!({ "kind": "agent", "agent": "fake" }), "a b".to_string(), "format"),
        (json!({ "kind": "agent", "agent": "fake" }), "a\tb".to_string(), "format"),
        (json!({ "kind": "agent", "agent": "fake" }), "a\u{7}".to_string(), "format"),
        (json!({ "kind": "agent", "agent": "fake" }), long.clone(), "range"),
        (json!({ "kind": "api", "format": "openai", "api_key": "k" }), "m\nx".to_string(), "format"),
        (json!({ "kind": "api", "format": "openai", "api_key": "k" }), long.clone(), "range"),
    ] {
        let mut p = kind_fields.clone();
        p["name"] = json!("a");
        p["model"] = json!(model);
        p["password"] = json!(OWNER_PW);
        let e = set(&mut phone, &td, p).await.unwrap_err();
        assert_eq!(
            code(&e),
            (ErrorCode::Invalid, Some("model".into()), Some(reason.into())),
            "{kind_fields} {model:?}"
        );
    }
    assert!(!file(&td).contains("judge"), "nothing was written");
    // 合法的 id（含 `/` `:` `.` `[]`）照常通过；api 的 id 开头可以是 `-` 以外的任何东西
    let j =
        set(&mut phone, &td, json!({ "name": "ok", "kind": "agent", "agent": "fake", "model": "claude-opus-4.1[1m]" }))
            .await
            .unwrap();
    assert_eq!(backend(&j, "ok").model.as_deref(), Some("claude-opus-4.1[1m]"));
    td.shutdown().await;
}

#[tokio::test]
async fn an_api_backend_needs_the_owner_password_and_every_refusal_is_reachable() {
    let td = TestDaemon::start().await;
    let mut phone = td.hub_client("dev-phone", "Phone");
    let mut watcher = td.hub_client("dev-watch", "Watcher");
    let mut nopw = api("api1");
    nopw.as_object_mut().unwrap().remove("password");
    let reason = |e: &RpcError| {
        let (c, f, r) = code(e);
        assert_eq!((c, f.as_deref()), (ErrorCode::Forbidden, Some("password")));
        r.unwrap()
    };

    // 没有口令
    let e = set(&mut phone, &td, api("api1")).await.unwrap_err();
    assert_eq!(reason(&e), "owner_password_unset");
    // 远程设的口令：不可信
    phone.call::<Value>(&td, methods::NODE_SET_ENROLL_PASSWORD, json!({ "password": OWNER_PW })).await.unwrap();
    let e = set(&mut phone, &td, api("api1")).await.unwrap_err();
    assert_eq!(reason(&e), "owner_password_untrusted");
    trusted_password(&td).await;
    // 没带 / 错的
    let e = set(&mut phone, &td, nopw).await.unwrap_err();
    assert_eq!(reason(&e), "owner_required");
    let mut wrong = api("api1");
    wrong["password"] = json!("not the password");
    let e = set(&mut phone, &td, wrong.clone()).await.unwrap_err();
    assert_eq!(reason(&e), "owner_wrong_password");
    for _ in 0..2 {
        let _ = set(&mut phone, &td, wrong.clone()).await.unwrap_err();
    }
    // 连错三次：退避，对的口令也不收
    let e = set(&mut phone, &td, api("api1")).await.unwrap_err();
    assert_eq!(reason(&e), "owner_backoff");
    assert!(e.data.as_ref().unwrap().retry_after_ms.unwrap() > 0);
    assert!(!file(&td).contains("api1"), "nothing was written");
    let rejected = audit(&td, "judge.owner_rejected").await;
    assert!(rejected.len() >= 5);
    assert!(rejected.iter().all(|e| e.detail["name"] == "api1"));

    // 退避期满，对的口令：写入，其他设备收到 settings_changed
    td.ctx.enroll.clock().advance(61_000);
    let _ = watcher.drain_now();
    let j = set(&mut phone, &td, api("api1")).await.unwrap();
    let b = backend(&j, "api1");
    assert_eq!(
        (b.kind, b.format, b.model.as_deref(), b.problem),
        (JudgeBackendKind::Api, Some(JudgeApiFormat::Openai), Some("gpt-x"), None)
    );
    assert!(b.remote_editable);
    assert!(watcher
        .wait_notification(Duration::from_secs(5), |n| n.method == methods::NODE_SECURITY_EVENT
            && n.params["kind"] == "settings_changed"
            && n.params["by_device"] == "dev-phone")
        .await
        .is_some());
    // 本机 CLI 同样要口令（和 node.set_config 一致）；agent 后端不要，也不通知
    let _ = watcher.drain_now();
    set(&mut phone, &td, json!({ "name": "ag", "kind": "agent", "agent": "fake" })).await.unwrap();
    assert!(watcher
        .drain_for(Duration::from_millis(300))
        .await
        .iter()
        .all(|n| n.method != methods::NODE_SECURITY_EVENT));

    // 审计 / 结果 / 日志里没有密钥、地址、口令
    let all = serde_json::to_string(&td.ctx.audit.query(None, None, 500).await).unwrap();
    let set_audit = audit(&td, "judge.backend_set").await;
    let a = set_audit.iter().find(|e| e.target.as_deref() == Some("api1")).unwrap();
    assert_eq!(a.detail["kind"], "api");
    assert_eq!((&a.detail["format"], &a.detail["model"]), (&json!("openai"), &json!("gpt-x")));
    for secret in [SECRET, OWNER_PW, "not the password", "api.openai.com"] {
        assert!(!all.contains(secret), "{secret} leaked into the audit log");
        assert!(!serde_json::to_string(&j).unwrap().contains(secret));
    }
    let info: NodeInfo = phone.call(&td, methods::NODE_INFO, json!({})).await.unwrap();
    assert!(!serde_json::to_string(&info).unwrap().contains(SECRET));
    td.shutdown().await;
}

#[tokio::test]
async fn the_stored_key_is_kept_only_while_format_and_address_are_unchanged() {
    let td = TestDaemon::start().await;
    trusted_password(&td).await;
    let mut phone = td.hub_client("dev-phone", "Phone");
    set(&mut phone, &td, api("k")).await.unwrap();
    let no_key = |v: Value| {
        let mut v = v;
        v.as_object_mut().unwrap().remove("api_key");
        v
    };
    let key_required =
        |e: RpcError| assert_eq!(code(&e), (ErrorCode::Invalid, Some("api_key".into()), Some("key_required".into())));

    // 只改模型 / 时限 / 思考以外的：沿用
    set(
        &mut phone,
        &td,
        no_key({
            let mut p = api("k");
            p["model"] = json!("gpt-y");
            p["timeout"] = json!("90s");
            p
        }),
    )
    .await
    .unwrap();
    assert!(file(&td).contains(SECRET) && file(&td).contains("gpt-y"));
    // 显式写出和默认一样的地址：生效的地址没变，也沿用
    let mut same = api("k");
    same["base_url"] = json!("https://api.openai.com/v1/");
    set(&mut phone, &td, no_key(same)).await.unwrap();
    // 地址变了：要新密钥
    let mut moved = api("k");
    moved["base_url"] = json!("https://llm.example.com/v1");
    key_required(set(&mut phone, &td, no_key(moved.clone())).await.unwrap_err());
    // 格式变了：要新密钥
    let mut other = api("k");
    other["format"] = json!("anthropic");
    key_required(set(&mut phone, &td, no_key(other)).await.unwrap_err());
    // 给了新密钥就行；之后同地址再省略仍沿用新的
    moved["api_key"] = json!("sk-new-key");
    set(&mut phone, &td, moved.clone()).await.unwrap();
    assert!(file(&td).contains("sk-new-key") && !file(&td).contains(SECRET));
    set(&mut phone, &td, no_key(moved)).await.unwrap();
    assert!(file(&td).contains("sk-new-key"));
    // 新建没有密钥：要
    key_required(set(&mut phone, &td, no_key(api("fresh"))).await.unwrap_err());
    // 原来是 agent 后端：要
    set(&mut phone, &td, json!({ "name": "was-agent", "kind": "agent", "agent": "fake" })).await.unwrap();
    key_required(set(&mut phone, &td, no_key(api("was-agent"))).await.unwrap_err());
    td.shutdown().await;
}

#[tokio::test]
async fn replacing_a_backend_with_another_kind_leaves_no_stale_fields_and_keeps_the_rest_of_the_file() {
    let td = TestDaemon::start().await;
    trusted_password(&td).await;
    let mut phone = td.hub_client("dev-phone", "Phone");
    std::fs::write(td.paths.config_toml(), format!("{}\n# keep me\n[judge]\ndaily_calls = 9 # inline\n", file(&td)))
        .unwrap();
    let mut full = api("sw");
    full["max_output_tokens"] = json!(512);
    full["timeout"] = json!("45s");
    set(&mut phone, &td, full).await.unwrap();
    let j = set(&mut phone, &td, json!({ "name": "sw", "kind": "agent", "agent": "fake" })).await.unwrap();
    assert_eq!(backend(&j, "sw").kind, JudgeBackendKind::Agent);
    let text = file(&td);
    for stale in ["format", "api_key", "max_output_tokens", "45s", "gpt-x", SECRET] {
        assert!(!text.contains(stale), "{stale} survived: {text}");
    }
    assert!(text.contains("# keep me") && text.contains("daily_calls = 9 # inline"), "{text}");
    // 再换回 api
    set(&mut phone, &td, api("sw")).await.unwrap();
    assert!(!file(&td).contains("agent = "));
    td.shutdown().await;
}

fn local_backends() -> TestDaemonConfig {
    TestDaemonConfig
}
struct TestDaemonConfig;
impl TestDaemonConfig {
    async fn start(self) -> TestDaemon {
        TestDaemon::start_with(
            &[
                (
                    "judge.backends",
                    "{ envkey = { kind = 'api', format = 'openai', model = 'm', api_key_env = 'SOME_SECRET_VAR' }, \
                 loop = { kind = 'api', format = 'openai', model = 'm', base_url = 'http://127.0.0.1:9' }, \
                 remote = { kind = 'api', format = 'openai', model = 'm', api_key = 'abc' }, \
                 ag = { kind = 'agent', agent = 'fake' } }",
                ),
                ("judge.triage", "\"envkey\""),
                ("judge.extract", "\"remote\""),
            ],
            false,
        )
        .await
    }
}

#[tokio::test]
async fn backends_defined_on_the_machine_cannot_be_replaced_or_deleted_remotely() {
    let td = local_backends().start().await;
    trusted_password(&td).await;
    let mut phone = td.hub_client("dev-phone", "Phone");
    let info: NodeInfo = phone.call(&td, methods::NODE_INFO, json!({})).await.unwrap();
    let judge = info.judge.unwrap();
    let editable: Vec<(&str, bool)> = judge.backends.iter().map(|b| (b.name.as_str(), b.remote_editable)).collect();
    assert_eq!(editable, vec![("ag", true), ("envkey", false), ("loop", false), ("remote", true)]);
    let before = file(&td);
    for name in ["envkey", "loop"] {
        let e = set(&mut phone, &td, api(name)).await.unwrap_err();
        assert_eq!(code(&e), (ErrorCode::Forbidden, Some(name.into()), Some("local_backend".into())), "{name}");
        let e = set(&mut phone, &td, json!({ "name": name, "kind": "agent", "agent": "fake" })).await.unwrap_err();
        assert_eq!(code(&e).2.as_deref(), Some("local_backend"));
        let e = phone
            .call::<JudgeInfo>(&td, methods::NODE_DELETE_JUDGE_BACKEND, json!({ "name": name }))
            .await
            .unwrap_err();
        assert_eq!(code(&e), (ErrorCode::Forbidden, Some(name.into()), Some("local_backend".into())), "{name}");
    }
    assert_eq!(file(&td), before);
    // 其他的照常
    set(&mut phone, &td, json!({ "name": "ag", "kind": "agent", "agent": "fake", "model": "z" })).await.unwrap();
    td.shutdown().await;
}

#[tokio::test]
async fn deleting_a_backend_clears_the_slots_that_point_at_it_in_one_write() {
    let td = local_backends().start().await;
    let mut phone = td.hub_client("dev-phone", "Phone");
    let e =
        phone.call::<JudgeInfo>(&td, methods::NODE_DELETE_JUDGE_BACKEND, json!({ "name": "nope" })).await.unwrap_err();
    assert_eq!(e.stable_code(), Some(ErrorCode::NotFound));
    let _: NodeConfigResult = phone
        .call(&td, methods::NODE_SET_CONFIG, json!({ "changes": [{ "key": "judge.advisor", "value": "remote" }] }))
        .await
        .unwrap();
    let j: JudgeInfo = phone.call(&td, methods::NODE_DELETE_JUDGE_BACKEND, json!({ "name": "remote" })).await.unwrap();
    assert!(j.backends.iter().all(|b| b.name != "remote"));
    // 没有单独选的位置回退到分拣的后端
    assert_eq!((j.extract.as_deref(), j.advisor.as_deref()), (Some("envkey"), Some("envkey")));
    let cfg = td.ctx.config.get();
    assert_eq!((cfg.judge.extract.as_str(), cfg.judge.advisor.as_str(), cfg.judge.triage.as_str()), ("", "", "envkey"));
    // 后端的表和指向它的位置都不在文件里了（文件里别处有 `remote` 这个词，比如 `[update] remote`，所以按写法查）
    let after = file(&td);
    assert!(!after.contains("backends.remote") && !after.contains("\"remote\""), "{after}");
    // 选项里也没有了
    let r: NodeConfigResult = phone.call(&td, methods::NODE_GET_CONFIG, json!({})).await.unwrap();
    assert!(r.items.iter().find(|i| i.key == "judge.extract").unwrap().options.iter().all(|o| o != "remote"));
    let a = audit(&td, "judge.backend_deleted").await;
    assert_eq!((a[0].target.as_deref(), &a[0].detail["cleared"]), (Some("remote"), &json!(["extract", "advisor"])));
    assert!(!serde_json::to_string(&a).unwrap().contains("abc"));
    td.shutdown().await;
}

#[tokio::test]
async fn at_most_twenty_backends_can_exist() {
    let td = TestDaemon::start().await;
    let mut phone = td.hub_client("dev-phone", "Phone");
    for i in 0..20 {
        set(&mut phone, &td, json!({ "name": format!("b{i}"), "kind": "agent", "agent": "fake" })).await.unwrap();
    }
    let e = set(&mut phone, &td, json!({ "name": "b20", "kind": "agent", "agent": "fake" })).await.unwrap_err();
    assert_eq!(code(&e), (ErrorCode::Invalid, Some("name".into()), Some("too_many".into())));
    // 替换已有的不受影响；删一个就又能建
    set(&mut phone, &td, json!({ "name": "b3", "kind": "agent", "agent": "fake", "model": "x" })).await.unwrap();
    phone.call::<JudgeInfo>(&td, methods::NODE_DELETE_JUDGE_BACKEND, json!({ "name": "b0" })).await.unwrap();
    set(&mut phone, &td, json!({ "name": "b20", "kind": "agent", "agent": "fake" })).await.unwrap();
    td.shutdown().await;
}

#[tokio::test]
async fn twin_devices_and_mcp_connections_cannot_manage_backends() {
    let td = TestDaemon::start().await;
    trusted_password(&td).await;
    let before = file(&td);
    let mut twin = td.twin_device_client("dev-twin", "Other Twin").await;
    let mut mcp = td.local_mcp_client();
    for (method, p) in [
        (methods::NODE_SET_JUDGE_BACKEND, api("t")),
        (methods::NODE_DELETE_JUDGE_BACKEND, json!({ "name": "t" })),
        (methods::PREVIEW_SET_PORT_ALLOWED, json!({ "port": 3000, "allowed": true })),
    ] {
        for c in [&mut twin, &mut mcp] {
            let e = c.call::<Value>(&td, method, p.clone()).await.unwrap_err();
            assert_eq!(e.stable_code(), Some(ErrorCode::Forbidden), "{method}");
        }
    }
    assert_eq!(file(&td), before);
    // 本机 CLI 可以
    let mut cli = td.local_cli_client();
    cli.call::<JudgeInfo>(&td, methods::NODE_SET_JUDGE_BACKEND, api("t")).await.unwrap();
    td.shutdown().await;
}

#[test]
fn the_params_never_print_the_key_the_password_or_the_address() {
    let p: NodeSetJudgeBackendParams = serde_json::from_value(json!({
        "name": "n", "kind": "api", "format": "openai", "model": "m", "api_key": SECRET, "password": OWNER_PW,
        "base_url": "https://private.example.com"
    }))
    .unwrap();
    let dbg = format!("{p:?}");
    for secret in [SECRET, OWNER_PW, "private.example.com"] {
        assert!(!dbg.contains(secret), "{dbg}");
    }
    assert!(dbg.contains("\"n\"") && dbg.contains("<redacted>"));
}

#[tokio::test]
async fn the_summary_carries_the_effective_non_secret_settings_and_no_address_or_key() {
    let td = TestDaemon::start().await;
    trusted_password(&td).await;
    let mut phone = td.hub_client("dev-phone", "Phone");
    let j = set(
        &mut phone,
        &td,
        json!({
            "name": "claude", "kind": "api", "format": "anthropic", "model": "m", "api_key": SECRET, "password": OWNER_PW,
            "base_url": "https://private.example.com", "timeout": "45s", "effort": "high", "max_output_tokens": 4096
        }),
    )
    .await
    .unwrap();
    let b = backend(&j, "claude");
    assert_eq!((b.timeout_ms, b.effort, b.max_output_tokens), (Some(45_000), Some(JudgeEffort::High), Some(4096)));
    // 没设的取生效的缺省值；openai 没有 effort
    let j = set(&mut phone, &td, api("plain")).await.unwrap();
    let b = backend(&j, "plain");
    assert_eq!((b.timeout_ms, b.effort, b.max_output_tokens), (Some(120_000), None, Some(2048)));
    let j = set(&mut phone, &td, json!({ "name": "ag", "kind": "agent", "agent": "fake" })).await.unwrap();
    let b = backend(&j, "ag");
    assert_eq!((b.timeout_ms, b.effort, b.max_output_tokens), (Some(300_000), None, None));
    // node.info 是同一份摘要；序列化里没有地址和密钥
    let info: NodeInfo = phone.call(&td, methods::NODE_INFO, json!({})).await.unwrap();
    let judge = info.judge.expect("owner device sees the judge summary");
    assert_eq!(judge.backends, j.backends);
    let text = serde_json::to_string(&judge).unwrap();
    for secret in [SECRET, OWNER_PW, "private.example.com", "api.openai.com"] {
        assert!(!text.contains(secret), "{secret} leaked: {text}");
    }
}
