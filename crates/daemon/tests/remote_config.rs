//! `node.get_config` / `node.set_config` / `node.logs` 端到端（ADR-43，docs/spec/daemon.md § 3 / § 13 / § 17）：
//! 白名单、只能收紧的开关、整体校验与原子性、写文件保留注释、热加载生效、审计、并发、日志尾部。
//! 环境变量覆盖要改进程环境，单独在 `remote_config_env.rs`（单独的进程）里测。

use std::time::Duration;

use anycon_daemon::clients::Caller;
use anycon_daemon::testutil::{TestClient, TestDaemon};
use anycon_protocol::*;
use serde_json::{json, Value};

fn item<'a>(r: &'a NodeConfigResult, key: &str) -> &'a ConfigItem {
    r.items.iter().find(|i| i.key == key).unwrap_or_else(|| panic!("{key} is not in the list"))
}

fn changes(pairs: &[(&str, Value)]) -> Value {
    json!({ "changes": pairs.iter().map(|(k, v)| json!({ "key": k, "value": v })).collect::<Vec<_>>() })
}

async fn audit(td: &TestDaemon) -> Vec<AuditEntry> {
    td.ctx.audit.query(None, None, 200).await.into_iter().filter(|e| e.action == "config.changed").collect()
}

/// 平台上的绝对路径：Windows 上 `/srv` 不是绝对路径（没有盘符），`workspace.link_roots` 的校验会拒绝它。
fn abs(p: &str) -> String {
    if cfg!(windows) {
        format!("C:{p}")
    } else {
        p.to_string()
    }
}

fn file(td: &TestDaemon) -> String {
    std::fs::read_to_string(td.paths.config_toml()).unwrap()
}

fn code(e: &RpcError) -> (ErrorCode, Option<String>, Option<String>) {
    let d = e.data.clone().expect("error data");
    (d.code, d.field, d.reason)
}

#[tokio::test]
async fn get_config_lists_exactly_the_whitelist_with_the_effective_values() {
    let td = TestDaemon::start_with(&[("sessions.max_concurrent", "5"), ("log.level", "\"warn\"")], false).await;
    let mut c = td.client("web");
    let r: NodeConfigResult = c.call(&td, methods::NODE_GET_CONFIG, json!({})).await.unwrap();

    // 固定的键在前；之后是每个 agent 的按 agent 键（ADR-64）
    let keys: Vec<&str> = r.items.iter().map(|i| i.key.as_str()).filter(|k| !k.starts_with("agents.")).collect();
    let agent_keys: Vec<&str> = r.items.iter().map(|i| i.key.as_str()).filter(|k| k.starts_with("agents.")).collect();
    // 没带 `extended: true`：形状和旧版本完全一样，没有列表项，也没有非开关的收紧型项
    assert!(r.items.iter().all(|i| i.kind != ConfigValueKind::List));
    assert!(agent_keys.contains(&"agents.fake.start_timeout"), "{agent_keys:?}");
    assert!(agent_keys.contains(&"agents.fake.enabled"), "{agent_keys:?}");
    assert!(!agent_keys.iter().any(|k| k.ends_with(".dangerous_modes")), "{agent_keys:?}");
    assert!(
        agent_keys
            .iter()
            .all(|k| k == &"agents.probe_interval" || k.ends_with(".start_timeout") || k.ends_with(".enabled")),
        "{agent_keys:?}"
    );
    assert_eq!(
        keys,
        vec![
            "hub.group",
            "transport.compression",
            "transport.compress_min_bytes",
            "sessions.max_concurrent",
            "sessions.idle_timeout",
            "sessions.max_attachment_bytes",
            "permissions.allow_dangerous_modes",
            "permissions.allow_session_env",
            "permissions.request_timeout",
            "worktree.default",
            "worktree.branch_prefix",
            "worktree.auto_archive_on_pr_close",
            "worktree.include_max_files",
            "worktree.include_max_bytes",
            "preview.enabled",
            "preview.ticket_ttl",
            "rules.inject_manual_sessions",
            "rules.extract_auto",
            "judge.extract",
            "judge.triage",
            "judge.advisor",
            "judge.flow",
            "twin.enabled",
            "twin.accept_links",
            "mirror.source",
            "mirror.target",
            "mirror.checks",
            "judge.daily_calls",
            "notify.turn_finished",
            "notify.session_idle_after",
            "log.level",
        ]
    );
    // 主人确认的状态：没设口令
    assert_eq!(r.owner_confirm, Some(OwnerConfirm { status: OwnerConfirmStatus::Unset, retry_after_ms: None }));
    // 值是当前生效的（文件里改过的、没改的默认值）
    assert_eq!(item(&r, "sessions.max_concurrent").value, json!(5));
    assert_eq!(item(&r, "log.level").value, json!("warn"));
    assert_eq!(item(&r, "sessions.idle_timeout").value, json!("20m"));
    assert_eq!(item(&r, "worktree.default").value, json!("worktree"));
    assert_eq!(item(&r, "preview.enabled").value, json!(true));
    // 规则注入手动开的会话：缺省关，布尔，任意改
    let inject = item(&r, "rules.inject_manual_sessions");
    assert_eq!(
        (&inject.value, inject.kind, inject.editable),
        (&json!(false), ConfigValueKind::Bool, ConfigEditable::Any)
    );
    // 可改程度和约束
    let dangerous = item(&r, "permissions.allow_dangerous_modes");
    assert_eq!((dangerous.editable, dangerous.kind), (ConfigEditable::TightenOnly, ConfigValueKind::Bool));
    assert_eq!(item(&r, "preview.enabled").editable, ConfigEditable::TightenOnly);
    let mc = item(&r, "sessions.max_concurrent");
    assert_eq!((mc.editable, mc.kind, mc.min, mc.max), (ConfigEditable::Any, ConfigValueKind::Int, Some(1), Some(32)));
    assert_eq!(item(&r, "log.level").options, vec!["error", "warn", "info", "debug", "trace"]);
    assert!(r.items.iter().all(|i| !i.env_override));
    // 不暴露白名单之外的东西（值里也不能有：这些键不在列表里）
    let text = serde_json::to_string(&r).unwrap();
    for hidden in [
        // agent 只有按 agent 的那几个键（`start_timeout`），命令、环境、开关、默认值都不在
        "agents.fake.command",
        "agents.fake.env",
        "agents.fake.default_",
        "agents.env",
        "workspace.root",
        "extra_roots",
        "link_roots",
        "hub.url",
        "hub.name",
        "enroll",
        "session_env_allow",
        "allow_ports",
        "agents.fake.dangerous_modes",
    ] {
        assert!(!text.contains(hidden), "{hidden} leaked into node.get_config: {text}");
    }
    td.shutdown().await;
}

#[tokio::test]
async fn set_config_writes_the_file_applies_it_at_once_audits_and_returns_the_new_list() {
    let td = TestDaemon::start().await;
    let mut c = td.client("Pixel 9");
    let before = td.ctx.config.get();
    assert_eq!((before.sessions.max_concurrent, before.log.level.as_str()), (6, "info"));

    let r: NodeConfigResult = c
        .call(
            &td,
            methods::NODE_SET_CONFIG,
            changes(&[
                ("sessions.max_concurrent", json!(8)),
                ("sessions.idle_timeout", json!("45m")),
                ("log.level", json!("debug")),
                ("worktree.branch_prefix", json!("team")),
                ("worktree.auto_archive_on_pr_close", json!(true)),
                ("notify.turn_finished", json!("never")),
                ("rules.inject_manual_sessions", json!(true)),
                // 和现在一样的值：空操作，不写、不审计
                ("worktree.default", json!("worktree")),
            ]),
        )
        .await
        .unwrap();

    // 返回的就是新的 node.get_config
    assert_eq!(item(&r, "sessions.max_concurrent").value, json!(8));
    assert_eq!(item(&r, "sessions.idle_timeout").value, json!("45m"));
    assert_eq!(item(&r, "log.level").value, json!("debug"));
    let again: NodeConfigResult = c.call(&td, methods::NODE_GET_CONFIG, json!({})).await.unwrap();
    assert_eq!(again, r);

    // 写进了 config.toml，字符串就是字符串（"123" 这样的前缀不会被当成整数）
    let text = file(&td);
    assert!(text.contains("max_concurrent = 8"), "{text}");
    assert!(text.contains("idle_timeout = \"45m\""), "{text}");
    assert!(text.contains("branch_prefix = \"team\""), "{text}");

    // 热加载：不用等 500 ms 的文件轮询，调用返回时 daemon 已经在用新值
    let now = td.ctx.config.get();
    assert_eq!(
        (now.sessions.max_concurrent, now.sessions.idle_timeout.as_str(), now.log.level.as_str()),
        (8, "45m", "debug")
    );
    assert_eq!(now.worktree.branch_prefix, "team");
    assert!(now.worktree.auto_archive_on_pr_close);
    assert_eq!(now.notify.turn_finished, "never");
    assert!(now.rules.inject_manual_sessions);

    // 审计：每个真正变了的键一条 config.changed，带旧值、新值和发起的设备
    let entries = audit(&td).await;
    let mut targets: Vec<_> = entries.iter().map(|e| e.target.clone().unwrap()).collect();
    targets.sort();
    assert_eq!(
        targets,
        vec![
            "log.level",
            "notify.turn_finished",
            "rules.inject_manual_sessions",
            "sessions.idle_timeout",
            "sessions.max_concurrent",
            "worktree.auto_archive_on_pr_close",
            "worktree.branch_prefix",
        ]
    );
    let e = entries.iter().find(|e| e.target.as_deref() == Some("sessions.max_concurrent")).unwrap();
    assert_eq!((e.device_name.as_str(), e.device_id.as_str()), ("Pixel 9", "dev-Pixel 9"));
    assert_eq!(e.detail, json!({ "old": 6, "new": 8 }));
    let e = entries.iter().find(|e| e.target.as_deref() == Some("log.level")).unwrap();
    assert_eq!(e.detail, json!({ "old": "info", "new": "debug" }));
    td.shutdown().await;
}

#[tokio::test]
async fn an_agents_start_timeout_is_set_like_any_other_key() {
    let td = TestDaemon::start().await;
    let mut c = td.client("web");
    let r: NodeConfigResult = c.call(&td, methods::NODE_GET_CONFIG, json!({})).await.unwrap();
    let t = item(&r, "agents.fake.start_timeout");
    assert_eq!(
        (&t.value, t.kind, t.min, t.max),
        (&json!("2m"), ConfigValueKind::Duration, Some(10_000), Some(3_600_000))
    );

    let r: NodeConfigResult =
        c.call(&td, methods::NODE_SET_CONFIG, changes(&[("agents.fake.start_timeout", json!("5m"))])).await.unwrap();
    assert_eq!(item(&r, "agents.fake.start_timeout").value, json!("5m"));
    // 写进 `[agents.fake]`，立即生效，审计带旧值（缺省值）和新值
    assert!(file(&td).contains("start_timeout = \"5m\""), "{}", file(&td));
    assert_eq!(td.ctx.config.get().agent_start_timeout("fake"), Duration::from_secs(300));
    let a = audit(&td).await;
    let e = a.iter().find(|e| e.target.as_deref() == Some("agents.fake.start_timeout")).expect("audited");
    assert_eq!(e.detail, json!({ "old": "2m", "new": "5m" }));

    // 范围之外、别的 agent 键：拒绝，什么都不写
    let e = c
        .call::<NodeConfigResult>(&td, methods::NODE_SET_CONFIG, changes(&[("agents.fake.start_timeout", json!("2h"))]))
        .await
        .unwrap_err();
    assert_eq!(code(&e), (ErrorCode::Invalid, Some("agents.fake.start_timeout".into()), Some("range".into())));
    let e = c
        .call::<NodeConfigResult>(&td, methods::NODE_SET_CONFIG, changes(&[("agents.fake.command", json!("sh"))]))
        .await
        .unwrap_err();
    assert_eq!(code(&e).2.as_deref(), Some("not_editable"));
    assert_eq!(td.ctx.config.get().agent_start_timeout("fake"), Duration::from_secs(300));
    td.shutdown().await;
}

#[tokio::test]
async fn a_noop_request_writes_nothing_and_audits_nothing() {
    let td = TestDaemon::start().await;
    let mut c = td.client("web");
    let before = file(&td);
    let r: NodeConfigResult = c
        .call(
            &td,
            methods::NODE_SET_CONFIG,
            changes(&[("sessions.max_concurrent", json!(6)), ("log.level", json!("info"))]),
        )
        .await
        .unwrap();
    assert_eq!(item(&r, "sessions.max_concurrent").value, json!(6));
    assert_eq!(file(&td), before);
    assert!(audit(&td).await.is_empty());
    td.shutdown().await;
}

#[tokio::test]
async fn set_config_keeps_the_comments_and_the_rest_of_the_file_as_it_was() {
    let td = TestDaemon::start().await;
    let mut c = td.client("web");
    // 手写的注释：整行注释、行内注释、段落之间的空行
    let mut text = file(&td);
    text = text.replace("max_concurrent = 6", "max_concurrent = 6 # keep this comment");
    text.push_str("\n# my own notes, do not touch\n");
    std::fs::write(td.paths.config_toml(), &text).unwrap();
    td.ctx.config.reload().unwrap();

    let _: NodeConfigResult = c
        .call(
            &td,
            methods::NODE_SET_CONFIG,
            changes(&[("sessions.max_concurrent", json!(7)), ("log.level", json!("warn"))]),
        )
        .await
        .unwrap();

    let after = file(&td);
    let expected = text
        .replace("max_concurrent = 6 # keep this comment", "max_concurrent = 7 # keep this comment")
        .replace("level = \"info\"", "level = \"warn\"");
    assert_eq!(after, expected, "only the two values changed; comments and layout are untouched");
    assert!(after.contains("# my own notes, do not touch"));
    td.shutdown().await;
}

#[tokio::test]
async fn one_bad_change_means_none_is_written() {
    let td = TestDaemon::start().await;
    let mut c = td.client("web");
    let before = file(&td);
    let cfg_before = td.ctx.config.get();

    // 前面的改动是合法的，最后一个越界：整个请求失败、文件不动、不审计、daemon 的配置不变
    let e = c
        .call::<Value>(
            &td,
            methods::NODE_SET_CONFIG,
            changes(&[
                ("sessions.max_concurrent", json!(8)),
                ("log.level", json!("debug")),
                ("preview.ticket_ttl", json!("1m")),
            ]),
        )
        .await
        .unwrap_err();
    assert_eq!(code(&e), (ErrorCode::Invalid, Some("preview.ticket_ttl".into()), Some("range".into())));
    assert_eq!(file(&td), before);
    assert_eq!(*td.ctx.config.get(), *cfg_before);
    assert!(audit(&td).await.is_empty());

    // 类型不对、枚举不对、范围不对、键重复、空请求：都是 invalid，带出错的键
    for (req, field, reason) in [
        (changes(&[("sessions.max_concurrent", json!("8"))]), Some("sessions.max_concurrent"), Some("type")),
        (changes(&[("sessions.max_concurrent", json!(0))]), Some("sessions.max_concurrent"), Some("range")),
        (changes(&[("sessions.max_concurrent", json!(33))]), Some("sessions.max_concurrent"), Some("range")),
        (changes(&[("log.level", json!("verbose"))]), Some("log.level"), Some("format")),
        (changes(&[("worktree.branch_prefix", json!("main"))]), Some("worktree.branch_prefix"), Some("format")),
        (changes(&[("sessions.idle_timeout", json!("later"))]), Some("sessions.idle_timeout"), Some("format")),
        (changes(&[("log.level", json!("info")), ("log.level", json!("warn"))]), Some("log.level"), Some("duplicate")),
        (json!({ "changes": [] }), None, None),
    ] {
        let e = c.call::<Value>(&td, methods::NODE_SET_CONFIG, req.clone()).await.unwrap_err();
        assert_eq!(code(&e), (ErrorCode::Invalid, field.map(String::from), reason.map(String::from)), "{req}");
    }
    // 参数形状不对（不是 `{ changes: [...] }`）
    let e = c
        .call::<Value>(&td, methods::NODE_SET_CONFIG, json!({ "key": "log.level", "value": "warn" }))
        .await
        .unwrap_err();
    assert_eq!(e.data.unwrap().code, ErrorCode::Invalid);
    assert_eq!(file(&td), before);
    assert!(audit(&td).await.is_empty());
    td.shutdown().await;
}

#[tokio::test]
async fn keys_outside_the_whitelist_are_refused_and_nothing_is_written() {
    let td = TestDaemon::start().await;
    let mut c = td.client("web");
    let before = file(&td);
    for key in [
        "agents.claude-code.command",
        "agents.claude-code.env",
        "agents.env",
        "workspace.root",
        "workspace.extra_roots",
        "preview.allow_ports",
        "hub.url",
        "enroll.approval",
        "enroll.password",
        "agents.probe_timeout",
        "agents.fake.command",
        "agents.fake.default_mode",
        "log.retention_days",
    ] {
        let e = c
            .call::<Value>(&td, methods::NODE_SET_CONFIG, changes(&[("log.level", json!("warn")), (key, json!("x"))]))
            .await
            .unwrap_err();
        assert_eq!(code(&e), (ErrorCode::Forbidden, Some(key.into()), Some("not_editable".into())), "{key}");
    }
    assert_eq!(file(&td), before);
    assert_eq!(td.ctx.config.get().log.level, "info");
    assert!(audit(&td).await.is_empty());
    td.shutdown().await;
}

#[tokio::test]
async fn the_security_switches_can_be_turned_off_freely_and_back_on_only_with_the_owner_password() {
    let td = TestDaemon::start().await;
    let mut c = td.hub_client("dev-stolen", "stolen-phone");
    assert!(td.ctx.config.get().permissions.allow_dangerous_modes && td.ctx.config.get().preview.enabled);
    let info: NodeInfo = c.call(&td, methods::NODE_INFO, json!({})).await.unwrap();
    assert!(info.capabilities.preview);
    let _ = c.drain_now();

    // true -> false：放行，而且热加载走完整条路径（预览关了、agent 列表里不再有危险模式并推 agent.changed）
    let r: NodeConfigResult = c
        .call(
            &td,
            methods::NODE_SET_CONFIG,
            changes(&[("permissions.allow_dangerous_modes", json!(false)), ("preview.enabled", json!(false))]),
        )
        .await
        .unwrap();
    assert_eq!(item(&r, "permissions.allow_dangerous_modes").value, json!(false));
    assert_eq!(item(&r, "preview.enabled").value, json!(false));
    let info: NodeInfo = c.call(&td, methods::NODE_INFO, json!({})).await.unwrap();
    assert!(!info.capabilities.preview, "preview.enabled = false is applied immediately");
    let list: AgentListResult = c.call(&td, methods::AGENT_LIST, json!({})).await.unwrap();
    assert!(
        list.agents.iter().flat_map(|a| &a.modes).all(|m| m.risk != ModeRisk::Dangerous),
        "dangerous modes are gone from the client view"
    );
    assert!(c.wait_notification(Duration::from_secs(5), |n| n.method == methods::AGENT_CHANGED).await.is_some());

    // false -> true：放宽，没有口令（节点没设）：forbidden，文件和 daemon 的配置都不动，同一请求里别的合法改动也不写
    let before = file(&td);
    for key in ["permissions.allow_dangerous_modes", "preview.enabled"] {
        let e = c
            .call::<Value>(&td, methods::NODE_SET_CONFIG, changes(&[("log.level", json!("trace")), (key, json!(true))]))
            .await
            .unwrap_err();
        assert_eq!(code(&e), (ErrorCode::Forbidden, Some(key.into()), Some("owner_password_unset".into())), "{key}");
    }
    assert_eq!(file(&td), before);
    assert!(!td.ctx.config.get().permissions.allow_dangerous_modes && !td.ctx.config.get().preview.enabled);
    assert_eq!(td.ctx.config.get().log.level, "info");

    // 已经关着再发 false：空操作，不报错
    let _: NodeConfigResult =
        c.call(&td, methods::NODE_SET_CONFIG, changes(&[("preview.enabled", json!(false))])).await.unwrap();

    // 审计里能看到是谁、关了什么（收紧不带 owner_confirmed）
    let entries = audit(&td).await;
    assert_eq!(entries.len(), 2);
    assert!(entries.iter().all(|e| e.device_name == "stolen-phone"));
    let e = entries.iter().find(|e| e.target.as_deref() == Some("permissions.allow_dangerous_modes")).unwrap();
    assert_eq!(e.detail, json!({ "old": true, "new": false }));

    // 在机器上放宽（本机 CLI 的 `anycon config set`）仍然可以
    anycon_daemon::config::set_value_blocking(&td.paths, "preview.enabled", "true").await.unwrap();
    td.ctx.config.reload().unwrap();
    assert!(td.ctx.config.get().preview.enabled);
    td.shutdown().await;
}

const OWNER_PW: &str = "owner password 1";

fn local_caller() -> Caller {
    Caller::local_cli()
}

async fn owner_row(td: &TestDaemon) -> anycon_daemon::store::EnrollPasswordRow {
    td.ctx.store.enroll_password_get().await.unwrap().expect("a node password")
}

fn with_password(pairs: &[(&str, Value)], pw: &str) -> Value {
    let mut v = changes(pairs);
    v["password"] = json!(pw);
    v
}

/// 主人确认的每一种失败原因、一项都不写、没有放宽时不看口令、成功时审计带 `owner_confirmed`、其他设备收到通知。
#[tokio::test]
async fn loosening_needs_a_trusted_password_and_reports_every_reason() {
    let td = TestDaemon::start().await;
    let mut phone = td.hub_client("dev-phone", "Phone");
    let mut watcher = td.hub_client("dev-watch", "Watcher");
    let _: NodeConfigResult = phone
        .call(
            &td,
            methods::NODE_SET_CONFIG,
            changes(&[("preview.enabled", json!(false)), ("twin.accept_links", json!(false))]),
        )
        .await
        .unwrap();
    let before = file(&td);
    let _ = watcher.drain_now();
    let loosen = || {
        changes(&[("log.level", json!("debug")), ("preview.enabled", json!(true)), ("twin.accept_links", json!(true))])
    };
    let reason = |e: &RpcError| {
        let (c, f, r) = code(e);
        assert_eq!(
            (c, f.as_deref()),
            (ErrorCode::Forbidden, Some("preview.enabled")),
            "the first loosening key is the field"
        );
        r.unwrap()
    };

    // 节点没有口令
    let e = phone.call::<Value>(&td, methods::NODE_SET_CONFIG, loosen()).await.unwrap_err();
    assert_eq!(reason(&e), "owner_password_unset");
    let r: NodeConfigResult = phone.call(&td, methods::NODE_GET_CONFIG, json!({})).await.unwrap();
    assert_eq!(r.owner_confirm.unwrap().status, OwnerConfirmStatus::Unset);

    // 远程设了一个口令（节点还没有口令时可以直接设）：不可信，带对了也不行
    phone.call::<Value>(&td, methods::NODE_SET_ENROLL_PASSWORD, json!({ "password": OWNER_PW })).await.unwrap();
    assert!(!owner_row(&td).await.trusted);
    let st: NodeEnrollStatusResult = phone.call(&td, methods::NODE_ENROLL_STATUS, json!({})).await.unwrap();
    assert!(st.password.set && !st.password.trusted);
    let r: NodeConfigResult = phone.call(&td, methods::NODE_GET_CONFIG, json!({})).await.unwrap();
    assert_eq!(r.owner_confirm.unwrap().status, OwnerConfirmStatus::Untrusted);
    let e = phone
        .call::<Value>(&td, methods::NODE_SET_CONFIG, with_password(&[("preview.enabled", json!(true))], OWNER_PW))
        .await
        .unwrap_err();
    assert_eq!(reason(&e), "owner_password_untrusted");
    assert_eq!(owner_row(&td).await.owner_failures, 0, "an untrusted password is not even tried");

    // 在机器上设一次：可信
    let mut cli = td.local_cli_client();
    cli.call::<Value>(&td, methods::NODE_SET_ENROLL_PASSWORD, json!({ "password": OWNER_PW })).await.unwrap();
    assert!(owner_row(&td).await.trusted);
    let st: NodeEnrollStatusResult = phone.call(&td, methods::NODE_ENROLL_STATUS, json!({})).await.unwrap();
    assert!(st.password.trusted);
    let r: NodeConfigResult = phone.call(&td, methods::NODE_GET_CONFIG, json!({})).await.unwrap();
    assert_eq!(r.owner_confirm, Some(OwnerConfirm { status: OwnerConfirmStatus::Ready, retry_after_ms: None }));

    // 没带口令 / 口令不对
    let e = phone.call::<Value>(&td, methods::NODE_SET_CONFIG, loosen()).await.unwrap_err();
    assert_eq!(reason(&e), "owner_required");
    let e = phone
        .call::<Value>(
            &td,
            methods::NODE_SET_CONFIG,
            with_password(
                &loosen()["changes"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|c| (c["key"].as_str().unwrap().to_string(), c["value"].clone()))
                    .collect::<Vec<_>>()
                    .iter()
                    .map(|(k, v)| (k.as_str(), v.clone()))
                    .collect::<Vec<_>>(),
                "not the password",
            ),
        )
        .await
        .unwrap_err();
    assert_eq!(reason(&e), "owner_wrong_password");
    assert_eq!(owner_row(&td).await.owner_failures, 1);
    // 一项都没写（包括不要求确认的 log.level）
    assert_eq!(file(&td), before);
    assert!(!td.ctx.config.get().preview.enabled && td.ctx.config.get().log.level == "info");

    // 没有放宽的改动：口令完全被忽略，不校验、不计数
    let _: NodeConfigResult = phone
        .call(
            &td,
            methods::NODE_SET_CONFIG,
            with_password(&[("log.level", json!("warn"))], "garbage that is never checked"),
        )
        .await
        .unwrap();
    assert_eq!(td.ctx.config.get().log.level, "warn");
    assert_eq!(owner_row(&td).await.owner_failures, 1);

    // 对了：写入，审计带 owner_confirmed，失败计数清零
    let r: NodeConfigResult = phone
        .call(
            &td,
            methods::NODE_SET_CONFIG,
            with_password(
                &[("log.level", json!("debug")), ("preview.enabled", json!(true)), ("twin.accept_links", json!(true))],
                OWNER_PW,
            ),
        )
        .await
        .unwrap();
    assert_eq!(item(&r, "preview.enabled").value, json!(true));
    assert!(td.ctx.config.get().preview.enabled && td.ctx.config.get().twin.accept_links);
    assert_eq!(owner_row(&td).await.owner_failures, 0);
    let changed = audit(&td).await;
    let detail = |key: &str| changed.iter().find(|e| e.target.as_deref() == Some(key)).unwrap().detail.clone();
    assert_eq!(detail("preview.enabled"), json!({ "old": false, "new": true, "owner_confirmed": true }));
    assert_eq!(detail("twin.accept_links"), json!({ "old": false, "new": true, "owner_confirmed": true }));
    assert_eq!(detail("log.level"), json!({ "old": "warn", "new": "debug" }), "only the loosening carries the flag");
    // 被拒的确认进了审计：键名和原因，没有口令
    let all = td.ctx.audit.query(None, None, 500).await;
    let rejected: Vec<&AuditEntry> = all.iter().filter(|e| e.action == "config.owner_rejected").collect();
    let reasons: Vec<&str> = rejected.iter().map(|e| e.detail["reason"].as_str().unwrap()).collect();
    for want in ["owner_password_unset", "owner_password_untrusted", "owner_required", "owner_wrong_password"] {
        assert!(reasons.contains(&want), "{want} missing from {reasons:?}");
    }
    assert!(rejected.iter().all(|e| e.detail["keys"].as_array().unwrap().iter().any(|k| k == "preview.enabled")));
    let dump = serde_json::to_string(&all).unwrap();
    assert!(!dump.contains(OWNER_PW) && !dump.contains("not the password") && !dump.contains("garbage"), "{dump}");
    // 其他已配对设备收到 settings_changed
    let n = watcher
        .wait_notification(Duration::from_secs(5), |n| {
            n.method == methods::NODE_SECURITY_EVENT
                && n.params["kind"] == "settings_changed"
                && n.params["by_device"] == "dev-phone"
        })
        .await;
    assert!(n.is_some(), "a loosening is announced to the other devices");
    td.shutdown().await;
}

#[tokio::test]
async fn owner_confirmation_backs_off_separately_from_enrollment_and_is_not_reset_remotely() {
    let td = TestDaemon::start().await;
    let mut phone = td.hub_client("dev-phone", "Phone");
    let mut watcher = td.hub_client("dev-watch", "Watcher");
    td.ctx.enroll.set_password(&local_caller(), Some(OWNER_PW.into())).await.unwrap();
    anycon_daemon::config::set_value_blocking(&td.paths, "twin.enabled", "false").await.unwrap();
    td.ctx.config.reload().unwrap();
    let _ = watcher.drain_now();
    let attempt = |pw: &str| with_password(&[("twin.enabled", json!(true))], pw);

    for n in 1..=3u32 {
        let e = phone.call::<Value>(&td, methods::NODE_SET_CONFIG, attempt("wrong password")).await.unwrap_err();
        assert_eq!(code(&e).2.as_deref(), Some("owner_wrong_password"), "attempt {n}");
        assert_eq!(owner_row(&td).await.owner_failures, n);
    }
    // 第 3 次连续失败：通知其他设备
    let n = watcher
        .wait_notification(Duration::from_secs(5), |n| {
            n.method == methods::NODE_SECURITY_EVENT && n.params["kind"] == "password_failures"
        })
        .await
        .expect("three failures in a row are announced");
    assert_eq!(n.params["failures"], 3);

    // 退避中：连对的口令也不收，带 retry_after_ms，不再计数
    let e = phone.call::<Value>(&td, methods::NODE_SET_CONFIG, attempt(OWNER_PW)).await.unwrap_err();
    assert_eq!(code(&e).2.as_deref(), Some("owner_backoff"));
    let wait = e.data.as_ref().unwrap().retry_after_ms.expect("retry_after_ms");
    assert!((50_000..=60_000).contains(&wait), "{wait}");
    assert_eq!(owner_row(&td).await.owner_failures, 3);
    let r: NodeConfigResult = phone.call(&td, methods::NODE_GET_CONFIG, json!({})).await.unwrap();
    let oc = r.owner_confirm.unwrap();
    assert_eq!(oc.status, OwnerConfirmStatus::Ready);
    assert!(oc.retry_after_ms.is_some_and(|ms| ms > 0 && ms <= 60_000), "{oc:?}");

    // `node.set_enroll_enabled { password: true }` 清的是接入的计数，不是这个
    td.ctx.store.enroll_password_record(5, 0, false).await.unwrap();
    phone.call::<Value>(&td, methods::NODE_SET_ENROLL_ENABLED, json!({ "password": true })).await.unwrap();
    let row = owner_row(&td).await;
    assert_eq!(
        (row.failures, row.owner_failures),
        (0, 3),
        "the enrollment counter was reset, the owner counter was not"
    );
    let e = phone.call::<Value>(&td, methods::NODE_SET_CONFIG, attempt(OWNER_PW)).await.unwrap_err();
    assert_eq!(code(&e).2.as_deref(), Some("owner_backoff"));

    // 退避期满：第 4 次错了要等 2 分钟；之后 4、8…，24 小时封顶
    td.ctx.enroll.clock().advance(61_000);
    let e = phone.call::<Value>(&td, methods::NODE_SET_CONFIG, attempt("wrong password")).await.unwrap_err();
    assert_eq!(code(&e).2.as_deref(), Some("owner_wrong_password"));
    assert_eq!(owner_row(&td).await.owner_failures, 4);
    let e = phone.call::<Value>(&td, methods::NODE_SET_CONFIG, attempt(OWNER_PW)).await.unwrap_err();
    let wait = e.data.as_ref().unwrap().retry_after_ms.unwrap();
    assert!((110_000..=120_000).contains(&wait), "{wait}");
    // 期满之后对的口令通过，计数清零
    td.ctx.enroll.clock().advance(121_000);
    let _: NodeConfigResult = phone.call(&td, methods::NODE_SET_CONFIG, attempt(OWNER_PW)).await.unwrap();
    assert!(td.ctx.config.get().twin.enabled);
    let row = owner_row(&td).await;
    assert_eq!((row.owner_failures, row.owner_next_allowed_at_ms), (0, 0));

    // 在机器上重设口令也清零
    td.ctx.store.enroll_password_owner_record(7, u64::MAX / 2).await.unwrap();
    td.ctx.enroll.set_password(&local_caller(), Some("another owner pw".into())).await.unwrap();
    let row = owner_row(&td).await;
    assert_eq!((row.owner_failures, row.owner_next_allowed_at_ms, row.trusted), (0, 0, true));
    td.shutdown().await;
}

#[tokio::test]
async fn concurrent_owner_attempts_cannot_get_around_the_backoff() {
    let td = TestDaemon::start().await;
    td.ctx.enroll.set_password(&local_caller(), Some(OWNER_PW.into())).await.unwrap();
    anycon_daemon::config::set_value_blocking(&td.paths, "preview.enabled", "false").await.unwrap();
    td.ctx.config.reload().unwrap();
    let mut clients: Vec<_> = (0..6).map(|i| td.hub_client(&format!("dev-{i}"), "Phone")).collect();
    let body = with_password(&[("preview.enabled", json!(true))], "wrong password");
    let results = futures_join(&td, &mut clients, &body).await;
    let wrong = results.iter().filter(|r| r.as_deref() == Some("owner_wrong_password")).count();
    let backoff = results.iter().filter(|r| r.as_deref() == Some("owner_backoff")).count();
    assert_eq!(
        (wrong, backoff),
        (3, 3),
        "{results:?}: only three guesses fit before the backoff, however they interleave"
    );
    assert_eq!(owner_row(&td).await.owner_failures, 3);
    td.shutdown().await;
}

/// 三个会校验主人口令的入口（放宽类的 `node.set_config`、远程改口令、`api` 后端）共用一个计数：同时各打 3 次错的口令，
/// 过了退避挡板、真正做了校验的次数合计恰好是 3。
#[tokio::test]
async fn the_three_owner_entry_points_share_one_backoff_when_raced() {
    let td = TestDaemon::start().await;
    td.ctx.enroll.set_password(&local_caller(), Some(OWNER_PW.into())).await.unwrap();
    anycon_daemon::config::set_value_blocking(&td.paths, "preview.enabled", "false").await.unwrap();
    td.ctx.config.reload().unwrap();
    let mut clients: Vec<_> = (0..9).map(|i| td.hub_client(&format!("dev-{i}"), "Phone")).collect();
    let calls = clients.iter_mut().enumerate().map(|(i, c)| {
        let td = &td;
        async move {
            let (method, body) = match i % 3 {
                0 => (methods::NODE_SET_CONFIG, with_password(&[("preview.enabled", json!(true))], "wrong password")),
                1 => (
                    methods::NODE_SET_ENROLL_PASSWORD,
                    json!({ "password": "attacker pw 1", "current_password": "wrong password" }),
                ),
                _ => (
                    methods::NODE_SET_JUDGE_BACKEND,
                    json!({
                        "name": format!("b{i}"), "kind": "api", "format": "openai", "model": "m",
                        "api_key": "k", "password": "wrong password"
                    }),
                ),
            };
            c.call::<Value>(td, method, body).await.unwrap_err().data.and_then(|d| d.reason)
        }
    });
    let results = futures::future::join_all(calls).await;
    let wrong = results.iter().filter(|r| r.as_deref() == Some("owner_wrong_password")).count();
    let backoff = results.iter().filter(|r| r.as_deref() == Some("owner_backoff")).count();
    assert_eq!(
        (wrong, backoff),
        (3, 6),
        "{results:?}: three verifications in total, however the entry points interleave"
    );
    assert_eq!(owner_row(&td).await.owner_failures, 3);
    // 谁也没改成：口令没变、配置没变、后端没建
    assert!(!td.ctx.config.get().preview.enabled && !file(&td).contains("judge"));
    td.shutdown().await;
}

async fn futures_join(
    td: &TestDaemon,
    clients: &mut [anycon_daemon::testutil::TestClient],
    body: &Value,
) -> Vec<Option<String>> {
    let calls = clients.iter_mut().map(|c| async move {
        c.call::<Value>(td, methods::NODE_SET_CONFIG, body.clone()).await.unwrap_err().data.and_then(|d| d.reason)
    });
    futures::future::join_all(calls).await
}

#[tokio::test]
async fn a_remote_device_needs_the_current_password_to_change_or_clear_it() {
    let td = TestDaemon::start().await;
    let mut phone = td.hub_client("dev-phone", "Phone");
    let mut cli = td.local_cli_client();
    let status = |td: &TestDaemon| {
        let td_store = td.ctx.store.clone();
        async move { td_store.enroll_password_get().await.unwrap() }
    };

    // 没有口令：远程可以直接设，不可信
    phone
        .call::<Value>(&td, methods::NODE_SET_ENROLL_PASSWORD, json!({ "password": "first remote pw" }))
        .await
        .unwrap();
    assert!(!status(&td).await.unwrap().trusted);
    // 已经有了：改要带当前口令。缺 -> current_password_required；错 -> owner_wrong_password；对 -> 改成，来历不变（仍不可信）
    let e = phone
        .call::<Value>(&td, methods::NODE_SET_ENROLL_PASSWORD, json!({ "password": "attacker pw 1" }))
        .await
        .unwrap_err();
    assert_eq!(
        (e.data.as_ref().unwrap().code, e.data.as_ref().unwrap().reason.as_deref()),
        (ErrorCode::Forbidden, Some("current_password_required"))
    );
    let e = phone
        .call::<Value>(
            &td,
            methods::NODE_SET_ENROLL_PASSWORD,
            json!({ "password": "attacker pw 1", "current_password": "nope nope nope" }),
        )
        .await
        .unwrap_err();
    assert_eq!(code(&e).2.as_deref(), Some("owner_wrong_password"));
    let e = phone
        .call::<Value>(&td, methods::NODE_SET_ENROLL_PASSWORD, json!({ "current_password": "nope nope nope" }))
        .await
        .unwrap_err();
    assert_eq!(code(&e).2.as_deref(), Some("owner_wrong_password"), "clearing needs it too");
    assert_eq!(status(&td).await.unwrap().owner_failures, 2);
    phone
        .call::<Value>(
            &td,
            methods::NODE_SET_ENROLL_PASSWORD,
            json!({ "password": "second remote pw", "current_password": "first remote pw" }),
        )
        .await
        .unwrap();
    let row = status(&td).await.unwrap();
    assert!(
        !row.trusted && row.owner_failures == 0,
        "success clears the counter; a remotely set password stays untrusted"
    );

    // 本机设：不需要当前口令，可信
    cli.call::<Value>(&td, methods::NODE_SET_ENROLL_PASSWORD, json!({ "password": "machine password" })).await.unwrap();
    assert!(status(&td).await.unwrap().trusted);
    // 远程改可信的口令：新口令沿用可信
    phone
        .call::<Value>(
            &td,
            methods::NODE_SET_ENROLL_PASSWORD,
            json!({ "password": "changed remotely", "current_password": "machine password" }),
        )
        .await
        .unwrap();
    let row = status(&td).await.unwrap();
    assert!(row.trusted, "a password changed with the right current password keeps its origin");
    // 新口令生效：旧的不再通过
    let e = phone
        .call::<Value>(
            &td,
            methods::NODE_SET_ENROLL_PASSWORD,
            json!({ "password": "x pass word", "current_password": "machine password" }),
        )
        .await
        .unwrap_err();
    assert_eq!(code(&e).2.as_deref(), Some("owner_wrong_password"));

    // 共用同一个退避：改口令连错 3 次，放宽配置也要等
    for _ in 0..2 {
        let _ = phone
            .call::<Value>(
                &td,
                methods::NODE_SET_ENROLL_PASSWORD,
                json!({ "password": "x pass word", "current_password": "wrong one" }),
            )
            .await;
    }
    assert_eq!(status(&td).await.unwrap().owner_failures, 3);
    let e = phone
        .call::<Value>(
            &td,
            methods::NODE_SET_ENROLL_PASSWORD,
            json!({ "password": "x pass word", "current_password": "changed remotely" }),
        )
        .await
        .unwrap_err();
    assert_eq!(code(&e).2.as_deref(), Some("owner_backoff"));
    assert!(e.data.unwrap().retry_after_ms.is_some());
    anycon_daemon::config::set_value_blocking(&td.paths, "twin.enabled", "false").await.unwrap();
    td.ctx.config.reload().unwrap();
    let e = phone
        .call::<Value>(
            &td,
            methods::NODE_SET_CONFIG,
            with_password(&[("twin.enabled", json!(true))], "changed remotely"),
        )
        .await
        .unwrap_err();
    assert_eq!(code(&e).2.as_deref(), Some("owner_backoff"));
    // 本机不受退避影响，也不需要当前口令；清除不需要
    cli.call::<Value>(&td, methods::NODE_SET_ENROLL_PASSWORD, json!({})).await.unwrap();
    assert!(status(&td).await.is_none());
    let audit_all = td.ctx.audit.query(None, None, 500).await;
    assert!(audit_all
        .iter()
        .any(|e| e.action == "enroll.password_change_rejected" && e.detail["reason"] == "current_password_required"));
    let dump = serde_json::to_string(&audit_all).unwrap();
    for secret in
        ["first remote pw", "second remote pw", "machine password", "changed remotely", "wrong one", "attacker pw 1"]
    {
        assert!(!dump.contains(secret), "{secret} leaked into the audit log");
    }
    td.shutdown().await;
}

#[tokio::test]
async fn list_keys_need_the_opt_in_and_are_written_as_toml_arrays() {
    let td = TestDaemon::start_with(&[("workspace.link_roots", "[\"~/a\", \"~/b\"]")], false).await;
    let mut phone = td.hub_client("dev-phone", "Phone");
    // 没带 extended：和以前一样，没有列表项；带了才有
    let plain: NodeConfigResult = phone.call(&td, methods::NODE_GET_CONFIG, Value::Null).await.unwrap();
    assert!(plain.items.iter().all(|i| i.kind != ConfigValueKind::List));
    let r: NodeConfigResult = phone.call(&td, methods::NODE_GET_CONFIG, json!({ "extended": true })).await.unwrap();
    let l = item(&r, "workspace.link_roots");
    assert_eq!(
        (l.kind, l.editable, l.value.clone(), l.max),
        (ConfigValueKind::List, ConfigEditable::TightenOnly, json!(["~/a", "~/b"]), Some(32))
    );
    assert_eq!(item(&r, "permissions.session_env_allow").value, json!([]));
    assert_eq!(item(&r, "agents.fake.dangerous_modes").kind, ConfigValueKind::List);
    // 写列表键不受 extended 影响，返回的项由 extended 决定
    let r: NodeConfigResult =
        phone.call(&td, methods::NODE_SET_CONFIG, changes(&[("workspace.link_roots", json!(["~/a"]))])).await.unwrap();
    assert!(r.items.iter().all(|i| i.kind != ConfigValueKind::List));
    let mut body = changes(&[("workspace.link_roots", json!(["~/a"]))]);
    body["extended"] = json!(true);
    let r: NodeConfigResult = phone.call(&td, methods::NODE_SET_CONFIG, body.clone()).await.unwrap();
    assert_eq!(
        item(&r, "workspace.link_roots").value,
        json!(["~/a"]),
        "a no-op still returns the list items when asked"
    );
    assert!(file(&td).contains("link_roots = [\"~/a\"]"), "{}", file(&td));
    assert_eq!(td.ctx.config.get().workspace.link_roots, vec!["~/a".to_string()]);
    // 收紧到空：不需要口令
    let _: NodeConfigResult =
        phone.call(&td, methods::NODE_SET_CONFIG, changes(&[("workspace.link_roots", json!([]))])).await.unwrap();
    assert!(td.ctx.config.get().workspace.link_roots.is_empty());
    // 加条目：要口令；写出来是数组，其他内容和注释都在
    let before = file(&td);
    let e = phone
        .call::<Value>(&td, methods::NODE_SET_CONFIG, changes(&[("workspace.link_roots", json!([abs("/srv/x")]))]))
        .await
        .unwrap_err();
    assert_eq!(
        code(&e),
        (ErrorCode::Forbidden, Some("workspace.link_roots".into()), Some("owner_password_unset".into()))
    );
    assert_eq!(file(&td), before);
    td.ctx.enroll.set_password(&local_caller(), Some(OWNER_PW.into())).await.unwrap();
    let _: NodeConfigResult = phone
        .call(
            &td,
            methods::NODE_SET_CONFIG,
            with_password(
                &[
                    ("workspace.link_roots", json!([abs("/srv/x"), "~/y"])),
                    ("permissions.session_env_allow", json!(["MY_FLAG", "FEATURE_*"])),
                ],
                OWNER_PW,
            ),
        )
        .await
        .unwrap();
    let cfg = td.ctx.config.get();
    assert_eq!(cfg.workspace.link_roots, vec![abs("/srv/x"), "~/y".to_string()]);
    assert_eq!(cfg.permissions.session_env_allow, vec!["MY_FLAG".to_string(), "FEATURE_*".to_string()]);
    // 条目不合法：invalid，先于主人确认
    let e = phone
        .call::<Value>(&td, methods::NODE_SET_CONFIG, changes(&[("workspace.link_roots", json!(["relative"]))]))
        .await
        .unwrap_err();
    assert_eq!(code(&e), (ErrorCode::Invalid, Some("workspace.link_roots".into()), Some("format".into())));
    // dangerous_modes：标得更多是收紧；少标是放宽
    let _: NodeConfigResult = phone
        .call(&td, methods::NODE_SET_CONFIG, changes(&[("agents.fake.dangerous_modes", json!(["yolo"]))]))
        .await
        .unwrap();
    assert_eq!(td.ctx.config.get().adapter_config("fake").unwrap().dangerous_modes, vec!["yolo".to_string()]);
    let e = phone
        .call::<Value>(&td, methods::NODE_SET_CONFIG, changes(&[("agents.fake.dangerous_modes", json!([]))]))
        .await
        .unwrap_err();
    assert_eq!(code(&e).2.as_deref(), Some("owner_required"));
    let _: NodeConfigResult = phone
        .call(&td, methods::NODE_SET_CONFIG, with_password(&[("agents.fake.dangerous_modes", json!([]))], OWNER_PW))
        .await
        .unwrap();
    assert!(td.ctx.config.get().adapter_config("fake").unwrap().dangerous_modes.is_empty());
    td.shutdown().await;
}

#[tokio::test]
async fn history_retention_shortening_needs_the_password_and_the_new_any_keys_apply_at_once() {
    let td = TestDaemon::start().await;
    let mut phone = td.hub_client("dev-phone", "Phone");
    td.ctx.enroll.set_password(&local_caller(), Some(OWNER_PW.into())).await.unwrap();
    let e = phone
        .call::<Value>(&td, methods::NODE_SET_CONFIG, changes(&[("sessions.history_retention", json!("30d"))]))
        .await
        .unwrap_err();
    assert_eq!(
        code(&e),
        (ErrorCode::Forbidden, Some("sessions.history_retention".into()), Some("owner_required".into()))
    );
    assert!(td.ctx.config.get().history_retention().is_none());
    let _: NodeConfigResult = phone
        .call(&td, methods::NODE_SET_CONFIG, with_password(&[("sessions.history_retention", json!("30d"))], OWNER_PW))
        .await
        .unwrap();
    assert_eq!(td.ctx.config.get().history_retention(), Some(Duration::from_secs(30 * 86400)));
    // 变长不用口令
    let _: NodeConfigResult = phone
        .call(&td, methods::NODE_SET_CONFIG, changes(&[("sessions.history_retention", json!("forever"))]))
        .await
        .unwrap();
    assert!(td.ctx.config.get().history_retention().is_none());

    // 新的任意改的键
    let _: NodeConfigResult = phone
        .call(
            &td,
            methods::NODE_SET_CONFIG,
            // 回收站保留期从缺省缩短到 3 天是放宽，要口令；其余的键口令被忽略
            with_password(
                &[
                    ("sessions.max_attachment_bytes", json!("4MiB")),
                    ("workspace.trash_retention_days", json!(3)),
                    ("workspace.scratch_retention_days", json!(0)),
                    ("worktree.include_max_files", json!(50)),
                    ("worktree.include_max_bytes", json!("16MiB")),
                    ("agents.probe_interval", json!("10m")),
                    ("agents.fake.enabled", json!(false)),
                ],
                OWNER_PW,
            ),
        )
        .await
        .unwrap();
    let cfg = td.ctx.config.get();
    assert_eq!(cfg.max_attachment_bytes(), 4 * 1024 * 1024);
    assert_eq!((cfg.workspace.trash_retention_days, cfg.workspace.scratch_retention_days), (3, 0));
    assert_eq!((cfg.worktree.include_max_files, cfg.worktree_include_max_bytes()), (50, 16 * 1024 * 1024));
    assert_eq!(cfg.probe_interval(), Duration::from_secs(600));
    assert!(!cfg.adapter_config("fake").unwrap().enabled);
    td.shutdown().await;
}

#[tokio::test]
async fn concurrent_set_config_calls_never_leave_an_inconsistent_file() {
    let td = TestDaemon::start().await;
    let mut cs: Vec<_> = (0..6).map(|i| td.client(&format!("dev{i}"))).collect();
    let mut it = cs.iter_mut();
    let (c0, c1, c2, c3, c4, c5) = (
        it.next().unwrap(),
        it.next().unwrap(),
        it.next().unwrap(),
        it.next().unwrap(),
        it.next().unwrap(),
        it.next().unwrap(),
    );

    // 不同的键同时改：全部生效；同时本机 CLI 也在改一个白名单之外的键（走同一把文件锁）
    let local = anycon_daemon::config::set_value_blocking(&td.paths, "workspace.trash_retention_days", "11");
    let (a, b, c, d, e, l) = tokio::join!(
        c0.call::<NodeConfigResult>(&td, methods::NODE_SET_CONFIG, changes(&[("sessions.max_concurrent", json!(9))])),
        c1.call::<NodeConfigResult>(&td, methods::NODE_SET_CONFIG, changes(&[("sessions.idle_timeout", json!("33m"))])),
        c2.call::<NodeConfigResult>(
            &td,
            methods::NODE_SET_CONFIG,
            changes(&[("notify.session_idle_after", json!("12m"))])
        ),
        c3.call::<NodeConfigResult>(
            &td,
            methods::NODE_SET_CONFIG,
            changes(&[("worktree.branch_prefix", json!("conc"))])
        ),
        c4.call::<NodeConfigResult>(
            &td,
            methods::NODE_SET_CONFIG,
            changes(&[("log.level", json!("warn")), ("preview.enabled", json!(false))])
        ),
        local,
    );
    for r in [a, b, c, d, e] {
        r.unwrap();
    }
    l.unwrap();
    td.ctx.config.reload().unwrap();
    let cfg = td.ctx.config.get();
    assert_eq!(cfg.sessions.max_concurrent, 9);
    assert_eq!(cfg.sessions.idle_timeout, "33m");
    assert_eq!(cfg.notify.session_idle_after, "12m");
    assert_eq!(cfg.worktree.branch_prefix, "conc");
    assert_eq!((cfg.log.level.as_str(), cfg.preview.enabled), ("warn", false));
    assert_eq!(cfg.workspace.trash_retention_days, 11);
    // 文件是一份完整的 TOML，重新加载得到同样的东西
    let reloaded = anycon_daemon::config::Config::load(&td.paths).unwrap();
    assert_eq!(*cfg, reloaded);
    assert_eq!(audit(&td).await.len(), 6);

    // 同一个键同时改成不同的值：最后写的赢，但 daemon 的配置、文件、返回结果三者一致
    let values = [2u64, 4, 6, 10, 20, 30];
    let (r0, r1, r2, r3, r4, r5) = tokio::join!(
        set_max_concurrent(c0, &td, values[0]),
        set_max_concurrent(c1, &td, values[1]),
        set_max_concurrent(c2, &td, values[2]),
        set_max_concurrent(c3, &td, values[3]),
        set_max_concurrent(c4, &td, values[4]),
        set_max_concurrent(c5, &td, values[5]),
    );
    let seen = [r0, r1, r2, r3, r4, r5];
    assert!(seen.iter().all(|v| values.contains(v)), "{seen:?}");
    let on_disk = anycon_daemon::config::Config::load(&td.paths).unwrap().sessions.max_concurrent as u64;
    assert!(values.contains(&on_disk));
    assert_eq!(td.ctx.config.get().sessions.max_concurrent as u64, on_disk);
    // 每次真正的改动都有一条审计；调用是串行处理的，所以最后一条审计的新值就是文件里的值
    let mut chain: Vec<_> =
        audit(&td).await.into_iter().filter(|e| e.target.as_deref() == Some("sessions.max_concurrent")).collect();
    chain.sort_by_key(|e| e.ts_ms);
    assert_eq!(chain.last().unwrap().detail["new"], json!(on_disk));
    td.shutdown().await;
}

async fn set_max_concurrent(c: &mut TestClient, td: &TestDaemon, v: u64) -> u64 {
    let r: NodeConfigResult =
        c.call(td, methods::NODE_SET_CONFIG, changes(&[("sessions.max_concurrent", json!(v))])).await.unwrap();
    item(&r, "sessions.max_concurrent").value.as_u64().unwrap()
}

#[tokio::test]
async fn node_logs_returns_the_tail_of_the_daemon_log_file() {
    let td = TestDaemon::start().await;
    let mut c = td.client("web");
    let dir = td.paths.logs_dir();
    std::fs::create_dir_all(&dir).unwrap();
    let body = [
        "2026-10-30T10:00:00.000000Z  INFO anycon_daemon::daemon: daemon started",
        "2026-10-30T10:00:01.000000Z  WARN anycon_daemon::peers: peer stalled peer=abc",
        "2026-10-30T10:00:02.000000Z ERROR anycon_daemon::store: cannot write error=disk full",
        "2026-10-30T10:00:03.000000Z  WARN anycon_adapters::codex::handle: codex: turn/interrupt failed error=SECRET",
        "2026-10-30T10:00:04.000000Z  WARN anycon_daemon::sessions: cancel failed session=sess_1 error=agent exited: SECRET",
    ]
    .join("\n");
    std::fs::write(dir.join("daemon.log.2026-10-30"), format!("{body}\n")).unwrap();

    let r: NodeLogsResult = c.call(&td, methods::NODE_LOGS, json!({})).await.unwrap();
    assert!(!r.truncated);
    assert_eq!(r.lines.len(), 4, "the adapter line is withheld: {:?}", r.lines);
    assert!(!r.lines.join("\n").contains("SECRET"));
    assert!(r.lines[3].ends_with("error=[withheld]"));

    let r: NodeLogsResult = c.call(&td, methods::NODE_LOGS, json!({ "lines": 1, "level": "warn" })).await.unwrap();
    assert_eq!(r.lines.len(), 1);
    assert!(r.lines[0].contains("cancel failed"));
    assert!(r.truncated);

    let r: NodeLogsResult = c.call(&td, methods::NODE_LOGS, json!({ "level": "error" })).await.unwrap();
    assert_eq!(r.lines.len(), 1);
    assert!(r.lines[0].contains("cannot write"));

    // 级别不是已知的值：invalid
    let e = c.call::<Value>(&td, methods::NODE_LOGS, json!({ "level": "loud" })).await.unwrap_err();
    assert_eq!(e.data.unwrap().code, ErrorCode::Invalid);
    td.shutdown().await;
}

#[tokio::test]
async fn hub_group_is_set_remotely_audited_and_shown_in_node_info() {
    let td = TestDaemon::start().await;
    let mut c = td.client("Pixel 9");
    let info: NodeInfo = c.call(&td, methods::NODE_INFO, json!({})).await.unwrap();
    assert_eq!(info.group, None);

    let r: NodeConfigResult =
        c.call(&td, methods::NODE_SET_CONFIG, changes(&[("hub.group", json!("  Team A "))])).await.unwrap();
    let g = item(&r, "hub.group");
    assert_eq!(
        (g.value.clone(), g.kind, g.editable, g.max),
        (json!("  Team A "), ConfigValueKind::Text, ConfigEditable::Any, Some(40))
    );
    // 写进文件、热加载；node.info 给的是去掉首尾空白的分组名
    assert!(file(&td).contains("group = \"  Team A \""), "{}", file(&td));
    assert_eq!(td.ctx.config.get().hub.group, "  Team A ");
    let info: NodeInfo = c.call(&td, methods::NODE_INFO, json!({})).await.unwrap();
    assert_eq!(info.group.as_deref(), Some("Team A"));
    // 审计：和别的键一样记 config.changed，带旧值和新值
    let e = audit(&td).await;
    assert_eq!(e.len(), 1);
    assert_eq!((e[0].target.as_deref(), &e[0].detail), (Some("hub.group"), &json!({ "old": "", "new": "  Team A " })));
    assert_eq!(e[0].device_name, "Pixel 9");

    // 清空：又回到没有分组
    let _: NodeConfigResult =
        c.call(&td, methods::NODE_SET_CONFIG, changes(&[("hub.group", json!(""))])).await.unwrap();
    let info: NodeInfo = c.call(&td, methods::NODE_INFO, json!({})).await.unwrap();
    assert_eq!(info.group, None);
    assert_eq!(audit(&td).await.len(), 2);

    // 不合格的值：超过 40 个字符、含换行、类型不对；hub.url / hub.name 仍然不在名单里
    for (v, reason) in [(json!("a".repeat(41)), "range"), (json!("a\nb"), "format"), (json!(1), "type")] {
        let e = c.call::<Value>(&td, methods::NODE_SET_CONFIG, changes(&[("hub.group", v.clone())])).await.unwrap_err();
        assert_eq!(code(&e), (ErrorCode::Invalid, Some("hub.group".into()), Some(reason.into())), "{v}");
    }
    for key in ["hub.url", "hub.name"] {
        let e = c.call::<Value>(&td, methods::NODE_SET_CONFIG, changes(&[(key, json!("x"))])).await.unwrap_err();
        assert_eq!(code(&e), (ErrorCode::Forbidden, Some(key.into()), Some("not_editable".into())), "{key}");
    }
    assert_eq!(audit(&td).await.len(), 2, "refused changes are not audited");
    td.shutdown().await;
}

#[tokio::test]
async fn judge_config_rpc_is_hot_and_keeps_backend_secrets_local() {
    let td = TestDaemon::start_with(
        &[(
            "judge.backends",
            "{ z = { kind = 'agent', agent = 'fake' }, \
             a = { kind = 'api', format = 'openai', model = 'm', api_key = 'PRIVATE-KEY' } }",
        )],
        false,
    )
    .await;
    let mut c = td.client("web");
    let r: NodeConfigResult = c.call(&td, methods::NODE_GET_CONFIG, json!({})).await.unwrap();
    for key in ["judge.extract", "judge.triage", "judge.advisor", "judge.flow"] {
        assert_eq!(item(&r, key).options, vec!["", "a", "z"]);
    }
    let text = serde_json::to_string(&r).unwrap();
    assert!(!text.contains("PRIVATE-KEY") && !text.contains("judge.backends"));
    for key in ["judge.backends", "judge.backends.a.api_key", "judge.backends.a.base_url", "judge.backends.z.agent"] {
        let err =
            c.call::<Value>(&td, methods::NODE_SET_CONFIG, changes(&[(key, json!("anything"))])).await.unwrap_err();
        assert_eq!(code(&err), (ErrorCode::Forbidden, Some(key.into()), Some("not_editable".into())));
    }
    let err = c
        .call::<Value>(&td, methods::NODE_SET_CONFIG, changes(&[("judge.extract", json!("absent"))]))
        .await
        .unwrap_err();
    assert_eq!(code(&err).0, ErrorCode::Invalid);
    let _: NodeConfigResult = c
        .call(
            &td,
            methods::NODE_SET_CONFIG,
            changes(&[
                ("judge.triage", json!("a")),
                ("judge.daily_calls", json!(7)),
                ("rules.extract_auto", json!(true)),
            ]),
        )
        .await
        .unwrap();
    let info: NodeInfo = c.call(&td, methods::NODE_INFO, json!({})).await.unwrap();
    assert!(info.capabilities.rule_extract);
    let judge = info.judge.unwrap();
    assert_eq!(judge.extract.as_deref(), Some("a"));
    assert_eq!(judge.triage.as_deref(), Some("a"));
    assert_eq!(judge.daily_calls, 7);
    assert!(td.ctx.config.get().rules.extract_auto);
    assert_eq!(td.ctx.judge.daily_calls(), 7);
    let doctor: NodeDoctorResult = c.call(&td, methods::NODE_DOCTOR, json!({})).await.unwrap();
    let judge = doctor.checks.iter().find(|i| i.id == "judge").unwrap();
    assert!(judge.ok && judge.detail.contains("today: 0 / 7 calls"));
    assert!(!judge.detail.contains("PRIVATE-KEY"));
    td.shutdown().await;
}

#[tokio::test]
async fn twin_switch_only_tightens_and_advisor_selects_configured_backends() {
    let td = TestDaemon::start_with(
        &[("judge.backends", "{ local = { kind = 'agent', agent = 'fake' } }"), ("judge.triage", "\"local\"")],
        false,
    )
    .await;
    let mut c = td.hub_client("dev-phone", "Phone");
    let r: NodeConfigResult = c.call(&td, methods::NODE_GET_CONFIG, json!({})).await.unwrap();
    assert_eq!(item(&r, "twin.enabled").value, json!(true));
    assert_eq!(item(&r, "twin.enabled").editable, ConfigEditable::TightenOnly);
    let advisor = item(&r, "judge.advisor");
    assert_eq!(
        (advisor.kind, advisor.options.clone()),
        (ConfigValueKind::Enum, vec!["".to_string(), "local".to_string()])
    );
    let info: NodeInfo = c.call(&td, methods::NODE_INFO, json!({})).await.unwrap();
    assert_eq!(info.judge.unwrap().advisor.as_deref(), Some("local"));
    assert!(info.capabilities.twin);
    let _: NodeConfigResult = c
        .call(
            &td,
            methods::NODE_SET_CONFIG,
            changes(&[("twin.enabled", json!(false)), ("judge.advisor", json!("local"))]),
        )
        .await
        .unwrap();
    assert!(!td.ctx.config.get().twin.enabled);
    assert_eq!(td.ctx.config.get().judge.advisor, "local");
    let e = c
        .call::<Value>(
            &td,
            methods::NODE_SET_CONFIG,
            changes(&[("twin.enabled", json!(true)), ("judge.advisor", json!(""))]),
        )
        .await
        .unwrap_err();
    assert_eq!(code(&e), (ErrorCode::Forbidden, Some("twin.enabled".into()), Some("owner_password_unset".into())));
    assert_eq!(td.ctx.config.get().judge.advisor, "local");
    let e = c
        .call::<Value>(&td, methods::NODE_SET_CONFIG, changes(&[("judge.advisor", json!("missing"))]))
        .await
        .unwrap_err();
    assert_eq!(e.data.unwrap().code, ErrorCode::Invalid);
    let _: NodeConfigResult =
        c.call(&td, methods::NODE_SET_CONFIG, changes(&[("judge.advisor", json!(""))])).await.unwrap();
    assert!(td.ctx.config.get().judge.advisor.is_empty());
    td.shutdown().await;
}

#[tokio::test]
async fn mirror_switches_require_owner_confirmation_to_reopen() {
    let td = TestDaemon::start().await;
    let mut phone = td.hub_client("dev-phone", "Phone");
    td.ctx.enroll.set_password(&local_caller(), Some(OWNER_PW.into())).await.unwrap();
    for key in ["mirror.source", "mirror.target"] {
        let closed: NodeConfigResult =
            phone.call(&td, methods::NODE_SET_CONFIG, changes(&[(key, json!(false))])).await.unwrap();
        assert_eq!(item(&closed, key).value, json!(false));
        assert_eq!(item(&closed, key).editable, ConfigEditable::TightenOnly);
        let error =
            phone.call::<Value>(&td, methods::NODE_SET_CONFIG, changes(&[(key, json!(true))])).await.unwrap_err();
        assert_eq!(code(&error), (ErrorCode::Forbidden, Some(key.into()), Some("owner_required".into())));
        let reopened: NodeConfigResult =
            phone.call(&td, methods::NODE_SET_CONFIG, with_password(&[(key, json!(true))], OWNER_PW)).await.unwrap();
        assert_eq!(item(&reopened, key).value, json!(true));
    }
    let entries = audit(&td).await;
    for key in ["mirror.source", "mirror.target"] {
        assert!(entries.iter().any(|entry| {
            entry.target.as_deref() == Some(key)
                && entry.detail == json!({"old":false,"new":true,"owner_confirmed":true})
        }));
    }
    td.shutdown().await;
}
