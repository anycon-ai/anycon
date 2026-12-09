//! 真实 Claude Code 的探测冒烟测试。默认 `#[ignore]`，且需要 `ANYCON_REAL_AGENT_TESTS=1`：
//!
//! ```text
//! ANYCON_REAL_AGENT_TESTS=1 cargo test -p anycon-adapters --test real_claude_probe -- --ignored --nocapture
//! ```
//!
//! `real_claude_probe_lists_slash_commands`：对真 `claude` 跑一次完整探测（`initialize`，在临时目录里，不碰任何项目），
//! 检查斜杠命令清单（docs/spec/daemon.md § 5.4）：非空、带着几个内置命令、去掉了 anycon 自己有控件的那些。
//! 不发消息，不花 token；没装 `claude` 或没登录就跳过。

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use anycon_adapters::ClaudeCodeAdapter;
use anycon_agent_api::{Adapter, AdapterConfig, ProbeContext, ENV_STRIP};
use anycon_protocol::AgentStatus;

fn enabled() -> bool {
    std::env::var("ANYCON_REAL_AGENT_TESTS").ok().as_deref() == Some("1")
}

fn real_env() -> HashMap<String, String> {
    std::env::vars().filter(|(k, _)| !ENV_STRIP.contains(&k.as_str())).collect()
}

#[tokio::test]
#[ignore = "needs a real, logged-in claude; set ANYCON_REAL_AGENT_TESTS=1"]
async fn real_claude_probe_lists_slash_commands() {
    if !enabled() {
        return;
    }
    let scratch = tempfile::tempdir().unwrap();
    let ctx = ProbeContext {
        env: Arc::new(real_env()),
        config: AdapterConfig { enabled: true, ..Default::default() },
        deadline: Duration::from_secs(90),
        cheap: false,
        previous: None,
        scratch_dir: scratch.path().to_path_buf(),
    };
    let info = ClaudeCodeAdapter::new().probe(&ctx).await;
    if info.status != AgentStatus::Ready {
        eprintln!("claude is not ready ({:?}: {:?}), skipping", info.status, info.issue);
        return;
    }
    let names: Vec<&str> = info.commands.iter().map(|c| c.name.as_str()).collect();
    eprintln!("{} commands: {}", names.len(), names.join(" "));
    for builtin in ["compact", "context"] {
        assert!(names.contains(&builtin), "{builtin} is missing from {names:?}");
    }
    for hidden in ["model", "effort", "fast", "advisor", "config", "clear", "color", "focus", "heapdump"] {
        assert!(!names.contains(&hidden), "{hidden} must not be listed");
    }
    assert!(names.iter().all(|n| !n.starts_with('_')));
    assert!(info.commands.iter().all(|c| c.description.as_deref().is_none_or(|d| !d.contains('\n'))));
}
