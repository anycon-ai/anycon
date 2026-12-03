//! Antigravity profile 的 ACP 进程级测试（不联网）。
#![cfg(unix)]

mod common;

use anycon_agent_api::{Adapter, AdapterError, AgentEvent, PermissionDecision, UserInput};
use anycon_protocol::{AgentStatus, Event, FileChangeKind, ModeRisk, SessionSettings, TurnDoneReason};
use common::*;

fn agy() -> AcpHarness {
    AcpHarness::with_id("antigravity").var("FAKE_ACP_ANTIGRAVITY", "1")
}

#[tokio::test]
async fn probe_identifies_antigravity_and_gates_append_on_its_capability() {
    let h = agy();
    let info = h.info().await;
    assert_eq!((&*info.label, &*info.driver, info.status), ("Antigravity CLI", "antigravity-acp", AgentStatus::Ready));
    assert!(info.capabilities.interject && info.capabilities.system_prompt && info.capabilities.resume);
    assert!(!info.capabilities.env && !info.capabilities.rewind);
    assert!(!info.options.iter().any(|o| o.id == "no_push"));
    for mode in &info.modes {
        assert_eq!(mode.unattended, mode.id == "auto");
        assert_eq!(mode.risk, if mode.id == "plan" { ModeRisk::Safe } else { ModeRisk::Normal });
    }
    let no_append = agy().var("FAKE_ACP_NO_APPEND", "1");
    let without = no_append.info().await;
    assert!(!without.capabilities.system_prompt);
    let s = SessionSettings { system_prompt_append: Some("rules".into()), ..Default::default() };
    assert!(matches!(no_append.adapter.validate_settings(&without, &s), Err(AdapterError::InvalidSettings { .. })));

    let generic = AcpHarness::new().var("FAKE_ACP_ANTIGRAVITY", "1");
    let info = generic.info().await;
    assert!(!info.capabilities.system_prompt && !info.capabilities.interject);
    let mut a = generic.spawn(SessionSettings::default(), None).await;
    started(&mut a).await;
    let evs = run_turn(&mut a, "plain").await;
    assert!(
        matches!(evs.last(), Some(AgentEvent::Event(Event::TurnDone { usage: Some(u), .. })) if u.input_tokens.is_none())
    );
    a.shutdown().await.unwrap();
}

#[tokio::test]
async fn missing_and_logged_out_servers_have_appropriate_hints() {
    let h = agy().var("FAKE_ACP_AUTH", "required");
    let info = h.adapter.probe(&h.probe_ctx()).await;
    assert_eq!(info.status, AgentStatus::NotAuthenticated);
    let hint = info.issue.unwrap().hint.unwrap();
    assert!(hint.contains("agy acp --login") && hint.contains("GEMINI_API_KEY"));
    assert!(!h.methods().iter().any(|m| m == "authenticate" || m == "session/prompt"));
    let mut ctx = h.probe_ctx();
    // 固定一个不存在的配置命令，不依赖测试机所有已知安装目录的状态。
    ctx.config.command = Some(format!("{}/missing-agy acp", h.dir.path().display()));
    let info = h.adapter.probe(&ctx).await;
    assert_eq!(info.status, AgentStatus::NotInstalled);
    assert!(info.issue.unwrap().hint.unwrap().contains("antigravity.google/cli/install.sh"));
}

#[tokio::test]
async fn append_is_saved_on_new_not_resent_on_resume_or_load() {
    for caps in ["resume,close", "load,close"] {
        let h = agy().var("FAKE_ACP_CAPS", caps);
        let s =
            SessionSettings { system_prompt_append: Some("Always prefer small changes".into()), ..Default::default() };
        let mut a = h.spawn(s.clone(), None).await;
        let resume = started(&mut a).await;
        assert_eq!(text_of(&run_turn(&mut a, "agy-append").await), "Always prefer small changes");
        assert!(a.set_settings(&SessionSettings::default()).await.is_err());
        a.shutdown().await.unwrap();
        let mut b = h.spawn(s, Some(resume.clone())).await;
        assert_eq!(started(&mut b).await.agent_session_id, resume.agent_session_id);
        assert_eq!(text_of(&run_turn(&mut b, "agy-append").await), "Always prefer small changes");
        b.shutdown().await.unwrap();
        assert_eq!(
            h.requests("session/new")[0]["params"]["_meta"]["antigravity"]["systemPrompt"]["append"],
            "Always prefer small changes"
        );
        let method = if caps.starts_with("load") { "session/load" } else { "session/resume" };
        assert!(h.requests(method)[0]["params"].get("_meta").is_none());
    }
}

fn assert_usage_and_done(events: &[AgentEvent]) {
    assert!(
        matches!(events.last(), Some(AgentEvent::Event(Event::TurnDone { reason: TurnDoneReason::Completed, usage: Some(u), .. }))
        if (u.input_tokens,u.output_tokens,u.cache_read_tokens,u.cache_write_tokens,u.cost_usd) == (Some(11),Some(7),Some(5),Some(3),None)),
        "{events:?}"
    );
}

#[tokio::test]
async fn tools_and_usage_follow_anticipatory_tool_updates() {
    let h = agy();
    let mut a = h.spawn(SessionSettings::default(), None).await;
    started(&mut a).await;
    let events = run_turn(&mut a, "agy-tools").await;
    assert_usage_and_done(&events);
    assert!(events.iter().any(|e| matches!(e, AgentEvent::Event(Event::ToolCall { id, detail: Some(d), .. })
        if id == "shell" && d.command.as_deref() == Some("echo anycon-probe") && d.cwd.as_deref().is_some_and(|cwd| same_path(std::path::Path::new(cwd), &h.project)))));
    assert!(events
        .iter()
        .any(|e| matches!(e, AgentEvent::Event(Event::ToolResult { id, output, detail: Some(d), .. })
        if id == "shell" && output == "anycon-probe\r\n" && d.exit_code == Some(0))));
    assert!(events.iter().any(|e| matches!(e, AgentEvent::Event(Event::FileChanged { path, kind: FileChangeKind::Modified }) if path == "existing.txt")));
    assert!(events.iter().any(|e| matches!(e, AgentEvent::Event(Event::FileChanged { path, kind: FileChangeKind::Created }) if path == "new.txt")));
    a.shutdown().await.unwrap();
}

#[tokio::test]
async fn steering_finishes_only_on_the_latest_prompt_and_cancel_handles_both() {
    let h = agy();
    let mut a = h.spawn(SessionSettings::default(), None).await;
    started(&mut a).await;
    for cancel in [false, true] {
        a.send(input("agy-hold")).await.unwrap();
        collect_until(&mut a, |e| matches!(e, AgentEvent::Event(Event::TextDelta { .. }))).await;
        a.send(UserInput { message_id: "held".into(), ..interject("agy-steer-hold") }).await.unwrap();
        if cancel {
            a.cancel().await.unwrap();
        } else {
            a.send(UserInput { message_id: "latest".into(), ..interject("steered") }).await.unwrap();
        }
        let evs = collect_until(&mut a, is_turn_done).await;
        let confirmed: Vec<_> = evs
            .iter()
            .filter_map(|e| match e {
                AgentEvent::InterjectionRead { message_id } => Some(message_id.as_str()),
                _ => None,
            })
            .collect();
        if cancel {
            assert!(confirmed.is_empty(), "{evs:?}");
            assert!(matches!(
                evs.last(),
                Some(AgentEvent::Event(Event::TurnDone { reason: TurnDoneReason::Cancelled, .. }))
            ));
        } else {
            assert_eq!(confirmed, ["latest"], "{evs:?}");
            assert_eq!(text_of(&evs), "steered");
            assert_usage_and_done(&evs);
        }
    }
    a.shutdown().await.unwrap();
    assert_eq!(h.requests("session/prompt").len(), 5);
    assert_eq!(h.requests("session/cancel").len(), 1);
}

#[tokio::test]
async fn permission_blocks_interjection_without_ending_the_running_turn() {
    let h = agy();
    let mut a = h.spawn(SessionSettings::default(), None).await;
    started(&mut a).await;
    for race in [false, true] {
        a.send(input(if race { "agy-permission-race" } else { "agy-permission" })).await.unwrap();
        if race {
            collect_until(&mut a, |e| matches!(e, AgentEvent::Event(Event::TextDelta { .. }))).await;
            a.send(interject("racing")).await.unwrap();
        }
        let evs = collect_until(&mut a, is_permission).await;
        if race {
            assert!(evs
                .iter()
                .any(|e| matches!(e, AgentEvent::Event(Event::Error { code, .. }) if code == "interjection_blocked")));
        }
        assert!(matches!(a.send(interject("while blocked")).await, Err(AdapterError::TurnEnded)));
        let Some(AgentEvent::Permission(p)) = evs.last() else { unreachable!() };
        a.respond_permission(
            &p.request_id,
            PermissionDecision { option_id: Some("allow".into()), ..Default::default() },
        )
        .await
        .unwrap();
        let evs = collect_until(&mut a, is_turn_done).await;
        assert_usage_and_done(&evs);
        assert_eq!(text_of(&evs), "after permission");
    }
    a.shutdown().await.unwrap();
    assert_eq!(h.requests("session/prompt").len(), 3);
}

#[tokio::test]
async fn wake_turn_routes_permissions_and_finishes_when_quiet() {
    let h = agy();
    let mut a = h.spawn(SessionSettings::default(), None).await;
    started(&mut a).await;
    assert_usage_and_done(&run_turn(&mut a, "agy-wake").await);
    assert_eq!(next_event(&mut a).await, AgentEvent::TurnStarted);
    let evs = collect_until(&mut a, is_permission).await;
    let Some(AgentEvent::Permission(p)) = evs.last() else { unreachable!() };
    assert!(a.is_busy());
    // 有未答请求的时候不能被静默收尾：等过一整个静默窗口也没有 turn_done。
    let past_window = ACP_FAST_WAKE_QUIET + std::time::Duration::from_millis(500);
    assert!(tokio::time::timeout(past_window, a.events().recv()).await.is_err());
    a.respond_permission(&p.request_id, PermissionDecision { option_id: Some("allow".into()), ..Default::default() })
        .await
        .unwrap();
    let evs = collect_until(&mut a, is_turn_done).await;
    assert_eq!(text_of(&evs), "woke up");
    assert!(
        matches!(evs.last(), Some(AgentEvent::Event(Event::TurnDone { reason: TurnDoneReason::Completed, usage: Some(u), .. }))
        if u.input_tokens.is_none() && u.context_tokens == Some(123))
    );
    assert!(!a.is_busy());
    a.shutdown().await.unwrap();
}

#[tokio::test]
async fn an_opening_prompt_rejected_during_a_wake_leaves_the_permission_request_active() {
    let h = agy();
    let mut a = h.spawn(SessionSettings::default(), None).await;
    started(&mut a).await;
    assert_usage_and_done(&run_turn(&mut a, "agy-wake-prompt-race").await);
    assert_eq!(next_event(&mut a).await, AgentEvent::TurnStarted);
    collect_until(&mut a, |e| matches!(e, AgentEvent::Event(Event::TextDelta { text }) if text == "wake is active"))
        .await;

    // daemon 若还没处理 TurnStarted，此时送来的是普通开轮消息。
    a.send(UserInput { message_id: "racing-input".into(), ..input("ordinary prompt") }).await.unwrap();
    let evs = collect_until(&mut a, |e| matches!(e, AgentEvent::Event(Event::Error { .. }))).await;
    assert!(
        matches!(evs.last(), Some(AgentEvent::Event(Event::Error { code, .. })) if code == "interjection_blocked"),
        "{evs:?}"
    );
    assert!(
        evs.iter()
            .any(|e| matches!(e, AgentEvent::OpeningPromptRejected { message_id } if message_id == "racing-input")),
        "{evs:?}"
    );
    let request = evs
        .iter()
        .find_map(|e| match e {
            AgentEvent::Permission(p) => Some(&p.request_id),
            _ => None,
        })
        .expect("the wake requested permission before rejecting the prompt");
    let past_window = ACP_FAST_WAKE_QUIET + std::time::Duration::from_millis(100);
    assert!(tokio::time::timeout(past_window, a.events().recv()).await.is_err());
    assert!(a.is_busy());

    a.respond_permission(request, PermissionDecision { option_id: Some("allow".into()), ..Default::default() })
        .await
        .unwrap();
    let evs = collect_until(&mut a, is_turn_done).await;
    assert_eq!(text_of(&evs), "woke after permission");
    assert!(evs.iter().any(|e| matches!(e, AgentEvent::Event(Event::ToolResult { is_error: false, .. }))), "{evs:?}");
    assert!(
        matches!(evs.last(), Some(AgentEvent::Event(Event::TurnDone { reason: TurnDoneReason::Completed, .. }))),
        "{evs:?}"
    );
    a.shutdown().await.unwrap();
}

#[tokio::test]
async fn wake_turn_stays_open_across_a_pause_between_model_steps() {
    use std::time::Duration;
    // 生产是 30 秒的窗口；真实流量里一次唤醒的两步之间静默了 4.15 秒，超过旧的 3 秒窗口（窗口的 1/10）。
    // 这里按比例缩短：窗口 2 秒，两步之间静默 1 秒——超过「旧窗口」，短于新窗口。
    let window = Duration::from_secs(2);
    let gap = Duration::from_secs(1);
    assert!(gap > window / 10 && gap < window);
    let h = agy()
        .var("FAKE_ACP_WAKE_GAP_MS", &gap.as_millis().to_string())
        .timings(anycon_adapters::acp::Timings { wake_quiet: window, ..acp_fast_timings() });
    let mut a = h.spawn(SessionSettings::default(), None).await;
    started(&mut a).await;
    assert_usage_and_done(&run_turn(&mut a, "agy-wake-steps").await);
    assert_eq!(next_event(&mut a).await, AgentEvent::TurnStarted);
    let evs = collect_until(&mut a, is_turn_done).await;
    assert!(!evs.contains(&AgentEvent::TurnStarted), "the wakeup was split into several turns: {evs:?}");
    assert_eq!(text_of(&evs), "second step");
    let tools: Vec<_> = evs
        .iter()
        .filter_map(|e| match e {
            AgentEvent::Event(Event::ToolResult { id, .. }) => Some(id.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(tools, ["step1", "step2"]);
    assert!(matches!(
        evs.last(),
        Some(AgentEvent::Event(Event::TurnDone { reason: TurnDoneReason::Completed, usage: Some(u), .. }))
        if u.context_tokens == Some(456)
    ));
    assert!(!a.is_busy());
    // 收尾之后没有再开 turn。
    assert!(tokio::time::timeout(window, a.events().recv()).await.is_err());
    a.shutdown().await.unwrap();
}
