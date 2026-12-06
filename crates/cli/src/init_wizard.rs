//! `anycon init` 的交互向导（docs/spec/cli.md § 3.1）。
//!
//! 只在终端里、没有 `--yes` / `--json`、且 hub / workspace / 节点名至少有一项没用参数给出时运行：
//! - [`ask_values`]：逐项解释并问出没给的值（回车取方括号里的缺省），汇总后确认；确认之前什么都不写；
//! - [`follow_ups`]：配置写好之后，问要不要装成服务并启动、等 daemon 起来并连上 hub，再问要不要立刻配对浏览器。
//!
//! 提示和说明走 [`Ui`]（终端上是 stderr），结果行走 [`Effects::print`]（stdout）。有副作用的步骤（装服务、等 daemon、配对）
//! 都在 [`Effects`] 后面，测试用假实现驱动整个流程。

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anycon_daemon::config::{Config, Paths};
use anycon_daemon::setup::InitOptions;
use anycon_protocol::{methods, NodeInfo, NodeStats};
use serde_json::json;

use crate::cli::PairArgs;
use crate::commands::App;
use crate::enroll::Ui;
use crate::error::{CliError, Result};

/// 公共 hub：向导里 hub 一步的缺省值。`--yes` 不用它（不给 `--hub` 就是不配置 hub）。
pub(crate) const PUBLIC_HUB: &str = "https://hub.anycon.ai";
/// 在 hub 一步输入它表示先不配置 hub（不区分大小写）。
const NO_HUB: &str = "none";
/// 装好服务之后等 daemon 的本地通道起来最多多久。
const DAEMON_START_TIMEOUT: Duration = Duration::from_secs(20);
/// 等 daemon 连上 hub 最多多久（daemon 首次连接要先登记节点，公共 hub 在远处，给宽一点）。
const HUB_CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
/// 轮询 daemon 的间隔和单次尝试的上限（一次卡住的请求不能吃掉整个等待时间）。
const POLL_INTERVAL: Duration = Duration::from_millis(500);
const POLL_ATTEMPT_TIMEOUT: Duration = Duration::from_secs(5);

/// 不在向导里启动 daemon 时给的下一步（非交互的 `init` 也打印这一行）。
pub(crate) const NEXT_HINT: &str =
    "Next: `anycon daemon` (foreground) or `anycon service install`, then `anycon pair`.";
/// 以后再配置 hub 的办法（`hub.url` 要重启 daemon 才生效）。
const SET_HUB_LATER: &str =
    "set one later with `anycon config set hub.url <url>` and restart the daemon (`anycon service restart`)";

// ---------------------------------------------------------------- 问值

/// 各步的缺省值。`hub` 为 `None` 表示缺省是不配置 hub。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Defaults {
    pub hub: Option<String>,
    pub workspace: String,
    pub name: String,
}

impl Defaults {
    pub fn standard() -> Self {
        Self { hub: Some(PUBLIC_HUB.into()), workspace: "~/anycon".into(), name: anycon_daemon::config::hostname() }
    }

    /// `--force` 重新初始化：缺省取现有 `config.toml` 里的值；文件不在或读不了就用标准缺省。
    pub fn from_existing(paths: &Paths) -> Self {
        let standard = Self::standard();
        if !paths.config_toml().exists() {
            return standard;
        }
        match Config::load(paths) {
            Ok(cfg) => Self {
                hub: cfg.hub.url.clone().filter(|u| !u.trim().is_empty()),
                workspace: Some(cfg.workspace.root.clone())
                    .filter(|r| !r.trim().is_empty())
                    .unwrap_or(standard.workspace),
                name: cfg.node_name(),
            },
            Err(_) => standard,
        }
    }
}

/// 向导要不要跑：交互模式下（调用方判断），三项里至少有一项没用参数给出。
pub(crate) fn needed(opts: &InitOptions) -> bool {
    opts.hub.is_none() || opts.workspace.is_none() || opts.name.is_none()
}

/// 和 `setup::init` 同样的检查，另外不收含空白的值（一整行粘贴进来的命令不能被当成地址）。
fn check_hub(url: &str) -> std::result::Result<(), String> {
    if url.chars().any(char::is_whitespace) {
        return Err(format!("invalid hub url: {url} (an address has no spaces)"));
    }
    anycon_daemon::hub::ws_url(url).map(|_| ())
}

/// 和 `setup::init` 一样展开 workspace 路径（`~`、相对路径按当前目录），只用于汇总里显示。
fn expand_workspace(text: &str) -> PathBuf {
    let p = anycon_daemon::util::expand_tilde(text);
    if p.is_relative() {
        std::env::current_dir().map(|d| d.join(&p)).unwrap_or(p)
    } else {
        p
    }
}

/// 配置写入之前的错误（输入结束等）：说明什么都没写。
fn nothing_written(e: CliError) -> CliError {
    if e.exit == crate::error::EXIT_INTERRUPTED {
        return e;
    }
    CliError::new(e.exit, e.code, format!("{}; nothing was written", e.message))
}

/// 问一行，空回答取 `default`。
fn ask_default(ui: &dyn Ui, prompt: &str, default: &str) -> Result<String> {
    let a = ui.ask(&format!("{prompt} [{default}]: "))?;
    let a = a.trim();
    Ok(if a.is_empty() { default.to_string() } else { a.to_string() })
}

/// 是 / 否，回车是「是」。只认 y / yes / n / no（不区分大小写），别的都重问。
fn confirm(ui: &dyn Ui, question: &str) -> Result<bool> {
    loop {
        let a = ui.ask(&format!("{question} [Y/n] "))?;
        match a.trim().to_ascii_lowercase().as_str() {
            "" | "y" | "yes" => return Ok(true),
            "n" | "no" => return Ok(false),
            _ => ui.say("Please answer y or n (Enter means yes)."),
        }
    }
}

fn ask_hub(ui: &dyn Ui, default: Option<&str>) -> Result<Option<String>> {
    let shown = default.unwrap_or(NO_HUB);
    loop {
        let v = ask_default(ui, "Hub address", shown)?;
        if v.eq_ignore_ascii_case(NO_HUB) {
            return Ok(None);
        }
        match check_hub(&v) {
            Ok(()) => return Ok(Some(v)),
            Err(m) => ui.say(&format!("{m}. Enter an address such as {PUBLIC_HUB}, or `{NO_HUB}`.")),
        }
    }
}

/// 逐步问出 `given` 里没有的值，汇总后确认。返回要交给 `setup::init` 的选项；用户在汇总处说「否」、
/// 或输入结束时返回错误，这时什么都没写。
pub(crate) fn ask_values(ui: &dyn Ui, given: InitOptions, defaults: &Defaults, home: &Path) -> Result<InitOptions> {
    ask_values_inner(ui, given, defaults, home).map_err(nothing_written)
}

fn ask_values_inner(ui: &dyn Ui, given: InitOptions, defaults: &Defaults, home: &Path) -> Result<InitOptions> {
    // 参数给的 hub 先校验：不要问完了才报错
    if let Some(h) = &given.hub {
        anycon_daemon::hub::ws_url(h).map_err(CliError::usage)?;
    }
    let total = [given.hub.is_none(), given.workspace.is_none(), given.name.is_none()].iter().filter(|m| **m).count();
    let mut step = 0;
    let mut header = |title: &str| {
        step += 1;
        ui.say("");
        ui.say(&format!("Step {step} of {total}: {title}"));
    };
    ui.say(&format!(
        "This sets up anycon on this machine. It writes the configuration to {}, then offers to start the daemon and to pair a browser.",
        home.display()
    ));
    ui.say("Press Enter to accept the value in [brackets].");

    let hub = match given.hub {
        Some(h) => Some(h),
        None => {
            header("Hub");
            ui.say("The hub relays end-to-end encrypted traffic between this machine and your devices and serves the Web UI.");
            ui.say("It sees metadata (which device talks to which, when, how many bytes). The Web UI's code is served by the hub, so using the Web UI means trusting the hub's operator.");
            ui.say(&format!(
                "Press Enter for the hub in brackets, enter the address of a hub you run yourself, or type `{NO_HUB}` to {SET_HUB_LATER}."
            ));
            ask_hub(ui, defaults.hub.as_deref())?
        }
    };
    let workspace = match given.workspace {
        Some(w) => w,
        None => {
            header("Workspace");
            ui.say("Every folder directly inside this directory is a project you can work in. It is created if it does not exist.");
            ask_default(ui, "Workspace directory", &defaults.workspace)?
        }
    };
    let name = match given.name {
        Some(n) => n,
        None => {
            header("Node name");
            ui.say("This is how this machine appears in the Web UI and in `anycon nodes`.");
            ask_default(ui, "Node name", &defaults.name)?
        }
    };

    ui.say("");
    ui.say("Summary:");
    ui.say(&format!("  hub:       {}", hub.as_deref().unwrap_or("none (no hub is configured)")));
    ui.say(&format!("  workspace: {}", expand_workspace(&workspace).display()));
    ui.say(&format!("  node name: {name}"));
    if !confirm(ui, "Write this configuration?")? {
        return Err(CliError::general("aborted"));
    }
    Ok(InitOptions { hub, workspace: Some(workspace), name: Some(name), force: given.force })
}

// ---------------------------------------------------------------- 写好之后

/// 向导后半段有副作用的步骤。
pub(crate) trait Effects {
    /// 一行结果（stdout）。
    fn print(&self, line: &str);
    /// 注册并启动服务，返回给用户看的说明。
    async fn install_service(&self) -> Result<String>;
    /// 等 daemon 的本地通道能应答。
    async fn wait_daemon(&self, timeout: Duration) -> Result<()>;
    /// 等 daemon 连上 hub。
    async fn wait_hub(&self, timeout: Duration) -> Result<()>;
    /// `anycon pair`（缺省参数：16 位码，等配对完成）。
    async fn pair(&self) -> Result<u8>;
}

/// 配置已经写好之后某一步失败：说清楚配置在、哪一步坏了、接下来跑什么。退出码沿用原错误的。
fn written_but(e: CliError, what: &str) -> CliError {
    if e.exit == crate::error::EXIT_INTERRUPTED {
        return e;
    }
    CliError::new(
        e.exit,
        e.code,
        format!(
            "{what} failed: {}. The configuration is written. Run `anycon doctor` to see what is wrong, then `anycon service install` to start the daemon and `anycon pair` to pair a browser.",
            e.message
        ),
    )
}

/// 配置写好之后在提示处出错（输入结束等）：说明配置已经写好、接下来跑什么。
fn written_at_prompt(e: CliError) -> CliError {
    if e.exit == crate::error::EXIT_INTERRUPTED {
        return e;
    }
    CliError::new(e.exit, e.code, format!("{}; the configuration is written. {NEXT_HINT}", e.message))
}

/// 配置写好之后：启动 daemon（服务）、等它连上 hub、配对浏览器。`hub` 是写进配置的 hub 地址。
pub(crate) async fn follow_ups(ui: &dyn Ui, fx: &impl Effects, hub: Option<&str>) -> Result<u8> {
    ui.say("");
    ui.say("Starting the daemon registers a background service for your user (no administrator rights needed).");
    let start = confirm(ui, "Start the daemon now and at every login?").map_err(written_at_prompt)?;
    if !start {
        fx.print(NEXT_HINT);
        return Ok(0);
    }
    let msg = fx.install_service().await.map_err(|e| written_but(e, "installing the service"))?;
    fx.print(msg.trim_end());
    ui.say("Waiting for the daemon to start...");
    fx.wait_daemon(DAEMON_START_TIMEOUT).await.map_err(|e| written_but(e, "starting the daemon"))?;
    let Some(hub) = hub else {
        ui.say("The daemon is running.");
        fx.print(&format!(
            "No hub is configured, so there is nothing to pair a browser with yet: {SET_HUB_LATER}, then run `anycon pair`."
        ));
        return Ok(0);
    };
    ui.say(&format!("The daemon is running. Waiting for it to connect to {hub}..."));
    fx.wait_hub(HUB_CONNECT_TIMEOUT).await.map_err(|e| written_but(e, &format!("connecting to {hub}")))?;
    ui.say(&format!("Connected to {hub}."));
    ui.say("");
    ui.say(&format!("To pair a browser, open {hub} in it, sign in, and enter the pairing code shown here."));
    if !confirm(ui, "Pair a browser now?").map_err(written_at_prompt)? {
        fx.print("Run `anycon pair` when you want to pair a browser.");
        return Ok(0);
    }
    fx.pair().await
}

/// 真的副作用：装服务、经本地 socket 轮询 daemon、跑 `anycon pair`。
pub(crate) struct RealEffects<'a> {
    pub app: &'a App,
}

impl RealEffects<'_> {
    /// 重复 `probe` 直到它返回 `Some`，或超时。每次尝试也有上限。
    async fn poll<T>(&self, timeout: Duration, mut probe: impl AsyncFnMut() -> Option<T>) -> Option<T> {
        let deadline = Instant::now() + timeout;
        loop {
            if let Ok(Some(v)) = tokio::time::timeout(POLL_ATTEMPT_TIMEOUT, probe()).await {
                return Some(v);
            }
            if Instant::now() >= deadline {
                return None;
            }
            tokio::time::sleep(POLL_INTERVAL).await;
        }
    }
}

impl Effects for RealEffects<'_> {
    fn print(&self, line: &str) {
        println!("{line}");
    }

    async fn install_service(&self) -> Result<String> {
        crate::service::install(&self.app.paths.home).await
    }

    async fn wait_daemon(&self, timeout: Duration) -> Result<()> {
        let up = self
            .poll(timeout, async || {
                let c = self.app.local_conn().await.ok()?;
                c.call::<NodeInfo>(methods::NODE_INFO, json!({})).await.ok().map(|_| ())
            })
            .await;
        up.ok_or_else(|| {
            CliError::offline(format!(
                "the daemon did not answer on its local socket within {} seconds",
                timeout.as_secs()
            ))
        })
    }

    async fn wait_hub(&self, timeout: Duration) -> Result<()> {
        let connected = self
            .poll(timeout, async || {
                let c = self.app.local_conn().await.ok()?;
                let s: NodeStats = c.call(methods::NODE_STATS, json!({})).await.ok()?;
                s.hub_connected.then_some(())
            })
            .await;
        if connected.is_some() {
            return Ok(());
        }
        // 没连上：带上 daemon 记下的最后一个错误（如果有）
        let last_error = match self.app.local_conn().await {
            Ok(c) => c
                .call_raw(anycon_daemon::local_methods::STATUS, json!({}))
                .await
                .ok()
                .and_then(|s| s["hub"]["last_error"].as_str().map(str::to_owned)),
            Err(_) => None,
        };
        let mut msg = format!("the daemon did not connect to the hub within {} seconds", timeout.as_secs());
        if let Some(e) = last_error {
            msg.push_str(&format!(" (last error: {e})"));
        }
        Err(CliError::offline(msg))
    }

    async fn pair(&self) -> Result<u8> {
        let args = PairArgs { qr: false, name: None, no_wait: false, long: false, short: false, enroll: false };
        crate::commands::pair(self.app, args).await
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;
    use crate::scripted_ui::{Answer, ScriptedUi};

    fn defaults() -> Defaults {
        Defaults { hub: Some(PUBLIC_HUB.into()), workspace: "~/anycon".into(), name: "box".into() }
    }

    fn none_given() -> InitOptions {
        InitOptions::default()
    }

    fn said(ui: &ScriptedUi) -> String {
        ui.said.lock().unwrap().join("\n")
    }

    fn home() -> PathBuf {
        PathBuf::from("/tmp/anycon-home")
    }

    #[test]
    fn enter_accepts_every_default() {
        let ui = ScriptedUi::default()
            .text("Hub address", "")
            .text("Workspace directory", "")
            .text("Node name", "")
            .text("Write this configuration?", "");
        let o = ask_values(&ui, none_given(), &defaults(), &home()).unwrap();
        assert_eq!(o.hub.as_deref(), Some(PUBLIC_HUB));
        assert_eq!(o.workspace.as_deref(), Some("~/anycon"));
        assert_eq!(o.name.as_deref(), Some("box"));
        let s = said(&ui);
        assert!(
            s.contains("Step 1 of 3: Hub")
                && s.contains("Step 2 of 3: Workspace")
                && s.contains("Step 3 of 3: Node name"),
            "{s}"
        );
        // 汇总里显示展开后的 workspace 路径
        let expanded = anycon_daemon::util::expand_tilde("~/anycon");
        assert!(s.contains(&format!("workspace: {}", expanded.display())), "{s}");
        assert!(s.contains("sees metadata") && s.contains("Web UI's code is served by the hub"), "{s}");
        let asked = ui.asked.lock().unwrap().clone();
        assert!(asked[0].contains(&format!("[{PUBLIC_HUB}]")), "{asked:?}");
        assert!(ui.unexpected.lock().unwrap().is_empty());
    }

    #[test]
    fn flags_skip_their_steps_and_steps_are_renumbered() {
        let ui = ScriptedUi::default().text("Node name", "mini").text("Write this configuration?", "y");
        let given = InitOptions {
            hub: Some("http://127.0.0.1:8900".into()),
            workspace: Some("/tmp/ws".into()),
            name: None,
            force: false,
        };
        let o = ask_values(&ui, given, &defaults(), &home()).unwrap();
        assert_eq!(o.hub.as_deref(), Some("http://127.0.0.1:8900"));
        assert_eq!(o.workspace.as_deref(), Some("/tmp/ws"));
        assert_eq!(o.name.as_deref(), Some("mini"));
        let s = said(&ui);
        assert!(s.contains("Step 1 of 1: Node name"), "{s}");
        assert!(!s.contains("Step 1 of 1: Hub") && !s.contains("Workspace directory"), "{s}");
        assert!(s.contains("hub:       http://127.0.0.1:8900"), "{s}");

        let ui = ScriptedUi::default().text("Hub address", "").text("Write this configuration?", "");
        let given = InitOptions { hub: None, workspace: Some("/tmp/ws".into()), name: Some("n".into()), force: true };
        let o = ask_values(&ui, given, &defaults(), &home()).unwrap();
        assert!(o.force);
        assert!(said(&ui).contains("Step 1 of 1: Hub"));
    }

    #[test]
    fn a_bad_hub_flag_is_rejected_before_any_question() {
        let ui = ScriptedUi::default();
        let given = InitOptions { hub: Some("not a url".into()), ..Default::default() };
        let e = ask_values(&ui, given, &defaults(), &home()).unwrap_err();
        assert_eq!(e.exit, crate::error::EXIT_USAGE);
        assert!(ui.asked.lock().unwrap().is_empty());
    }

    #[test]
    fn an_invalid_hub_is_asked_again() {
        let ui = ScriptedUi::default()
            .text("Hub address", "hub.example.com")
            .text("Hub address", "https://hub.example.com anycon service install")
            .text("Hub address", "https://hub.example.com")
            .text("Workspace directory", "")
            .text("Node name", "")
            .text("Write this configuration?", "yes");
        let o = ask_values(&ui, none_given(), &defaults(), &home()).unwrap();
        assert_eq!(o.hub.as_deref(), Some("https://hub.example.com"));
        let said = ui.said.lock().unwrap().clone();
        assert_eq!(said.iter().filter(|l| l.contains("invalid hub url")).count(), 2, "{said:?}");
    }

    #[test]
    fn none_configures_no_hub() {
        let ui = ScriptedUi::default()
            .text("Hub address", "NONE")
            .text("Workspace directory", "")
            .text("Node name", "")
            .text("Write this configuration?", "");
        let o = ask_values(&ui, none_given(), &defaults(), &home()).unwrap();
        assert_eq!(o.hub, None);
        assert!(said(&ui).contains("hub:       none"));
    }

    #[test]
    fn force_defaults_come_from_the_existing_config() {
        let d = tempfile::tempdir().unwrap();
        let paths = Paths::new(d.path());
        assert_eq!(Defaults::from_existing(&paths), Defaults::standard());
        let ws = d.path().join("ws");
        std::fs::write(
            paths.config_toml(),
            anycon_daemon::config::default_config_toml(
                Some("http://10.0.0.2:8900"),
                Some("old-name"),
                &ws.to_string_lossy(),
            ),
        )
        .unwrap();
        let got = Defaults::from_existing(&paths);
        assert_eq!(got.hub.as_deref(), Some("http://10.0.0.2:8900"));
        assert_eq!(got.workspace, ws.to_string_lossy());
        assert_eq!(got.name, "old-name");
        // 现有配置没有 hub：缺省就是不配置
        std::fs::write(paths.config_toml(), anycon_daemon::config::default_config_toml(None, None, "/x")).unwrap();
        let got = Defaults::from_existing(&paths);
        assert_eq!(got.hub, None);
        let ui = ScriptedUi::default().text("Hub address", "").text("Write this configuration?", "");
        let given = InitOptions { workspace: Some("/x".into()), name: Some("n".into()), ..Default::default() };
        assert_eq!(ask_values(&ui, given, &got, &home()).unwrap().hub, None);
        assert!(ui.asked.lock().unwrap()[0].contains("[none]"));
        // 读不了就用标准缺省
        std::fs::write(paths.config_toml(), "this is = = not toml").unwrap();
        assert_eq!(Defaults::from_existing(&paths), Defaults::standard());
    }

    #[test]
    fn no_at_the_summary_aborts() {
        let ui = ScriptedUi::default()
            .text("Hub address", "")
            .text("Workspace directory", "")
            .text("Node name", "")
            .text("Write this configuration?", "n");
        let e = ask_values(&ui, none_given(), &defaults(), &home()).unwrap_err();
        assert!(e.message.contains("aborted") && e.message.contains("nothing was written"), "{}", e.message);
    }

    #[test]
    fn end_of_input_aborts() {
        let ui = ScriptedUi::default().text("Hub address", "").script("Workspace directory", Answer::Eof);
        let e = ask_values(&ui, none_given(), &defaults(), &home()).unwrap_err();
        assert_eq!(e.exit, crate::error::EXIT_ERROR);
        assert!(e.message.contains("end of input") && e.message.contains("nothing was written"), "{}", e.message);
    }

    #[test]
    fn garbage_at_a_yes_no_prompt_is_asked_again() {
        let ui = ScriptedUi::default()
            .text("Write this configuration?", "anycon service install")
            .text("Write this configuration?", "maybe")
            .text("Write this configuration?", "Y");
        let given = InitOptions { hub: None, workspace: Some("/w".into()), name: Some("n".into()), force: false };
        // hub 没给，所以还会问 hub：在脚本前面补一个
        ui.answers.lock().unwrap().push_front(("Hub address", Answer::Text(String::new())));
        ask_values(&ui, given, &defaults(), &home()).unwrap();
        let said = ui.said.lock().unwrap().clone();
        assert_eq!(said.iter().filter(|l| l.starts_with("Please answer y or n")).count(), 2, "{said:?}");
    }

    // ------------------------------------------------------------ 写好之后

    #[derive(Default)]
    struct FakeEffects {
        printed: Mutex<Vec<String>>,
        calls: Mutex<Vec<&'static str>>,
        install_fails: bool,
        daemon_fails: bool,
        hub_fails: bool,
    }

    impl FakeEffects {
        fn calls(&self) -> Vec<&'static str> {
            self.calls.lock().unwrap().clone()
        }
        fn printed(&self) -> String {
            self.printed.lock().unwrap().join("\n")
        }
    }

    impl Effects for FakeEffects {
        fn print(&self, line: &str) {
            self.printed.lock().unwrap().push(line.to_string());
        }
        async fn install_service(&self) -> Result<String> {
            self.calls.lock().unwrap().push("install");
            if self.install_fails {
                return Err(CliError::general("launchctl bootstrap failed: boom"));
            }
            Ok("installed the service\n".into())
        }
        async fn wait_daemon(&self, _: Duration) -> Result<()> {
            self.calls.lock().unwrap().push("wait_daemon");
            if self.daemon_fails {
                return Err(CliError::offline("the daemon did not answer"));
            }
            Ok(())
        }
        async fn wait_hub(&self, _: Duration) -> Result<()> {
            self.calls.lock().unwrap().push("wait_hub");
            if self.hub_fails {
                return Err(CliError::offline("the daemon did not connect to the hub within 30 seconds"));
            }
            Ok(())
        }
        async fn pair(&self) -> Result<u8> {
            self.calls.lock().unwrap().push("pair");
            Ok(0)
        }
    }

    const HUB: Option<&str> = Some(PUBLIC_HUB);

    #[tokio::test]
    async fn service_declined_prints_the_next_hint() {
        let ui = ScriptedUi::default().text("Start the daemon", "n");
        let fx = FakeEffects::default();
        assert_eq!(follow_ups(&ui, &fx, HUB).await.unwrap(), 0);
        assert!(fx.calls().is_empty());
        assert_eq!(fx.printed(), NEXT_HINT);
    }

    #[tokio::test]
    async fn service_failure_says_the_configuration_is_written() {
        let ui = ScriptedUi::default().text("Start the daemon", "");
        let fx = FakeEffects { install_fails: true, ..Default::default() };
        let e = follow_ups(&ui, &fx, HUB).await.unwrap_err();
        assert_eq!(e.exit, crate::error::EXIT_ERROR);
        assert!(e.message.contains("installing the service failed: launchctl bootstrap failed"), "{}", e.message);
        assert!(e.message.contains("configuration is written") && e.message.contains("anycon doctor"), "{}", e.message);
        assert_eq!(fx.calls(), ["install"]);

        let fx = FakeEffects { daemon_fails: true, ..Default::default() };
        let ui = ScriptedUi::default().text("Start the daemon", "y");
        let e = follow_ups(&ui, &fx, HUB).await.unwrap_err();
        assert_eq!(e.exit, crate::error::EXIT_OFFLINE);
        assert!(e.message.starts_with("starting the daemon failed"), "{}", e.message);
    }

    #[tokio::test]
    async fn hub_never_connects() {
        let ui = ScriptedUi::default().text("Start the daemon", "");
        let fx = FakeEffects { hub_fails: true, ..Default::default() };
        let e = follow_ups(&ui, &fx, HUB).await.unwrap_err();
        assert_eq!(e.exit, crate::error::EXIT_OFFLINE);
        assert!(e.message.contains(&format!("connecting to {PUBLIC_HUB} failed")), "{}", e.message);
        assert!(e.message.contains("anycon service install") && e.message.contains("anycon pair"), "{}", e.message);
        assert_eq!(fx.calls(), ["install", "wait_daemon", "wait_hub"]);
        // 没问配对
        assert!(!ui.asked.lock().unwrap().iter().any(|p| p.contains("Pair")));
    }

    #[tokio::test]
    async fn pairing_declined() {
        let ui = ScriptedUi::default().text("Start the daemon", "yes").text("Pair a browser now?", "No");
        let fx = FakeEffects::default();
        assert_eq!(follow_ups(&ui, &fx, HUB).await.unwrap(), 0);
        assert_eq!(fx.calls(), ["install", "wait_daemon", "wait_hub"]);
        assert!(fx.printed().contains("installed the service") && fx.printed().contains("Run `anycon pair`"));
        assert!(said(&ui).contains(&format!("open {PUBLIC_HUB} in it, sign in")), "{}", said(&ui));
    }

    #[tokio::test]
    async fn pairing_runs() {
        let ui = ScriptedUi::default()
            .text("Start the daemon", "")
            .text("Pair a browser now?", "what")
            .text("Pair a browser now?", "");
        let fx = FakeEffects::default();
        assert_eq!(follow_ups(&ui, &fx, HUB).await.unwrap(), 0);
        assert_eq!(fx.calls(), ["install", "wait_daemon", "wait_hub", "pair"]);
    }

    #[tokio::test]
    async fn without_a_hub_pairing_is_skipped() {
        let ui = ScriptedUi::default().text("Start the daemon", "");
        let fx = FakeEffects::default();
        assert_eq!(follow_ups(&ui, &fx, None).await.unwrap(), 0);
        assert_eq!(fx.calls(), ["install", "wait_daemon"]);
        assert!(fx.printed().contains("No hub is configured") && fx.printed().contains("anycon config set hub.url"));
        assert!(ui.unexpected.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn end_of_input_after_writing_says_so() {
        let ui = ScriptedUi::default().script("Start the daemon", Answer::Eof);
        let fx = FakeEffects::default();
        let e = follow_ups(&ui, &fx, HUB).await.unwrap_err();
        assert!(e.message.contains("end of input") && e.message.contains("configuration is written"), "{}", e.message);
        assert!(fx.calls().is_empty());
    }
}
