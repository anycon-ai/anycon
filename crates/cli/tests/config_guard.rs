//! `anycon config` 的写命令在 anycon 拉起的 agent 里（环境里有 `ANYCON_AGENT`）被拒绝；只读的 `config get` / `config path` 照常。
//! 这是护栏，不是安全边界（agent 能清掉环境变量）。

mod common;

use common::*;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn config_writes_are_refused_inside_an_agent_session_but_reads_are_not() {
    let d = tempfile::tempdir().unwrap();
    let home = d.path().join("home");
    init(&home, &d.path().join("ws"), "box", None).await;
    let before = std::fs::read_to_string(home.join("config.toml")).unwrap();

    for env in [[("ANYCON_AGENT", "1")], [("ANYCON_AGENT", "claude-code")]] {
        for args in [&["config", "set", "permissions.allow_dangerous_modes", "true"][..], &["config", "edit"]] {
            let r = anycon(&home, args, None, &env).await;
            assert_eq!(r.code, 5, "{args:?}: {}", r.stderr);
            assert!(
                r.stderr.contains("not available inside an anycon agent session") && r.stderr.contains("ANYCON_AGENT"),
                "{}",
                r.stderr
            );
        }
        // 读照常
        let r = anycon(&home, &["config", "get", "sessions.max_concurrent"], None, &env).await;
        assert_eq!(r.code, 0, "{}", r.stderr);
        assert_eq!(anycon(&home, &["config", "path"], None, &env).await.code, 0);
    }
    assert_eq!(std::fs::read_to_string(home.join("config.toml")).unwrap(), before, "nothing was written");

    // 不在 agent 里（没有这个变量，或者是 `0`）：照常写
    let r = anycon(&home, &["config", "set", "sessions.max_concurrent", "3"], None, &[]).await;
    assert_eq!(r.code, 0, "{}", r.stderr);
    let r = anycon(&home, &["config", "set", "sessions.max_concurrent", "4"], None, &[("ANYCON_AGENT", "0")]).await;
    assert_eq!(r.code, 0, "{}", r.stderr);
    assert_eq!(anycon(&home, &["config", "get", "sessions.max_concurrent"], None, &[]).await.stdout.trim(), "4");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn passwd_writes_are_refused_inside_an_agent_session_but_status_is_not() {
    let d = tempfile::tempdir().unwrap();
    let home = d.path().join("home");
    init(&home, &d.path().join("ws"), "box", None).await;
    for a in ["claude-code", "codex"] {
        assert_eq!(anycon(&home, &["config", "set", &format!("agents.{a}.enabled"), "false"], None, &[]).await.code, 0);
    }
    let daemon = start_daemon(&home, &[]).await;

    let env = [("ANYCON_AGENT", "claude-code")];
    for args in [
        &["passwd", "--stdin"][..],
        &["passwd", "--clear", "--yes"],
        &["passwd", "--enable", "--yes"],
        &["passwd", "--disable"],
    ] {
        let r = anycon(&home, args, Some("correct horse battery\n"), &env).await;
        assert_eq!(r.code, 5, "{args:?}: {}", r.stderr);
        assert!(
            r.stderr.contains("not available inside an anycon agent session") && r.stderr.contains("ANYCON_AGENT"),
            "{}",
            r.stderr
        );
    }
    // 没有口令被设出来；`--status` 照常
    let st = anycon(&home, &["passwd", "--status", "--json"], None, &env).await;
    assert_eq!(st.code, 0, "{}", st.stderr);
    assert_eq!(st.json()["password"]["set"], false, "{}", st.stdout);

    // 不在 agent 里：照常设
    let r = anycon(&home, &["passwd", "--stdin"], Some("correct horse battery\n"), &[]).await;
    assert_eq!(r.code, 0, "{}", r.stderr);
    let st = anycon(&home, &["passwd", "--status", "--json"], None, &[]).await;
    assert_eq!(st.json()["password"]["set"], true, "{}", st.stdout);
    daemon.stop().await;
}
