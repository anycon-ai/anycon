//! 全部子命令的实现。

use std::io::{IsTerminal, Write};
use std::time::Duration;

use anycon_daemon::config::{Config, Paths};
use anycon_protocol::*;
use serde_json::{json, Value};

use crate::cli::*;
use crate::conn::{connect_local, Conn};
use crate::error::{CliError, Result, EXIT_DENIED, EXIT_ERROR, EXIT_OFFLINE};
use crate::follow::{follow, FollowEnd, FollowOpts};
use crate::output::{ago, short_id, table, table_cell, visible, Out};
use crate::remote::{self, HubState, NodeEntry};

#[derive(Clone)]
pub struct App {
    pub out: Out,
    pub hub: Option<String>,
    pub node: Option<String>,
    pub local: bool,
    /// 单个请求的超时（`--timeout`）。
    pub timeout: Duration,
    pub paths: Paths,
}

fn device_name() -> String {
    anycon_daemon::config::hostname()
}

impl App {
    pub fn json(&self) -> bool {
        self.out.json
    }

    pub async fn local_conn(&self) -> Result<Conn> {
        let mut c = connect_local(&self.paths.home).await?;
        c.set_timeout(self.timeout);
        Ok(c)
    }

    /// 打开到某个远程节点的连接：IK 握手之后用 `node.info` 检查协议版本、顺便刷新本地保存的节点名。
    async fn open_remote(&self, h: &HubState, n: &NodeEntry) -> Result<Conn> {
        let mut c = remote::open(h, n, &device_name()).await?;
        c.set_timeout(self.timeout);
        let info: NodeInfo = c.call(methods::NODE_INFO, json!({})).await?;
        remote::check_protocol(info.protocol_version)?;
        let mut state = HubState::load(&h.dir, &h.hub_url);
        remote::refresh_node_name(&mut state, &n.id, &info.name);
        c.node_name = Some(crate::output::sanitize_label(&info.name, 64, &n.id));
        c.remote_target = Some((h.hub_url.clone(), n.id.clone()));
        Ok(c)
    }

    fn hubs(&self) -> Vec<HubState> {
        let all = remote::list_hubs(&self.paths);
        match &self.hub {
            None => all,
            Some(h) => {
                let want = h.trim_end_matches('/');
                let host = remote::host_of(want).ok();
                all.into_iter()
                    .filter(|s| s.hub_url.trim_end_matches('/') == want || remote::host_of(&s.hub_url).ok() == host)
                    .collect()
            }
        }
    }

    /// 客户端命令的目标：本机 daemon 的 socket，或经 hub 的远程节点。
    pub async fn conn(&self) -> Result<Conn> {
        if self.local {
            return self.local_conn().await;
        }
        let hubs = self.hubs();
        if let Some(key) = &self.node {
            // 先看本机 daemon 是不是这个节点（是就走 socket，断网也能用）
            let local = self.local_conn().await.ok();
            let mut found: Option<(&HubState, &NodeEntry)> = None;
            for h in &hubs {
                if let Some(n) = h.find_node(key) {
                    found = Some((h, n));
                    break;
                }
            }
            if let Some(c) = local {
                if let Ok(info) = c.call::<NodeInfo>(methods::NODE_INFO, json!({})).await {
                    let is_it = match found {
                        Some((_, n)) => n.id == info.node_id,
                        None => info.name == *key || info.node_id.starts_with(key.as_str()),
                    };
                    if is_it {
                        return Ok(c);
                    }
                }
            }
            return match found {
                Some((h, n)) => self.open_remote(h, n).await,
                None => Err(CliError::not_paired(format!(
                    "no paired node matches {key:?}; see `anycon nodes`, or pair with `anycon connect`"
                ))),
            };
        }
        let local_err = match self.local_conn().await {
            Ok(c) => return Ok(c),
            Err(e) => e,
        };
        let candidates: Vec<(&HubState, &NodeEntry)> =
            hubs.iter().flat_map(|h| h.nodes.iter().map(move |n| (h, n))).collect();
        match candidates.len() {
            0 => Err(local_err),
            1 => self.open_remote(candidates[0].0, candidates[0].1).await,
            _ => Err(CliError::usage("several nodes are paired; choose one with --node <name>")),
        }
    }
}

fn print_json_or(app: &App, v: &impl serde::Serialize, human: impl FnOnce() -> String) {
    if app.json() {
        app.out.json_line(v);
    } else {
        print!("{}", human());
    }
}

// ============================================================ init / daemon / service

fn ask(prompt: &str, default: &str) -> String {
    eprint!("{prompt} [{default}]: ");
    let _ = std::io::stderr().flush();
    let mut s = String::new();
    let _ = std::io::stdin().read_line(&mut s);
    let t = s.trim();
    if t.is_empty() {
        default.to_string()
    } else {
        t.to_string()
    }
}

pub async fn init(app: &App, a: InitArgs) -> Result<u8> {
    use crate::init_wizard;
    let interactive = !a.yes && std::io::stdin().is_terminal() && !app.json();
    let already = app.paths.config_toml().exists() || app.paths.node_key().exists();
    if already && a.force && interactive {
        let ans =
            ask("Re-initializing replaces this node's key and invalidates every paired device. Continue? (y/N)", "n");
        if !ans.eq_ignore_ascii_case("y") && !ans.eq_ignore_ascii_case("yes") {
            return Err(CliError::general("aborted"));
        }
    }
    let mut opts =
        anycon_daemon::setup::InitOptions { hub: a.hub, workspace: a.workspace, name: a.name, force: a.force };
    // 向导：终端里、能写（没初始化过，或 `--force` 已确认）、且三项里至少有一项没给（docs/spec/cli.md § 3.1）
    let wizard = interactive && (!already || a.force) && init_wizard::needed(&opts);
    let ui = crate::enroll::TermUi;
    if wizard {
        let defaults =
            if already { init_wizard::Defaults::from_existing(&app.paths) } else { init_wizard::Defaults::standard() };
        opts = init_wizard::ask_values(&ui, opts, &defaults, &app.paths.home)?;
    }
    let out = anycon_daemon::setup::init(&app.paths, &opts).await.map_err(|e| match e {
        anycon_daemon::setup::InitError::AlreadyInitialized(_) => CliError::new(EXIT_ERROR, "exists", e.to_string()),
        anycon_daemon::setup::InitError::Invalid(m) => CliError::usage(m),
        other => CliError::general(other.to_string()),
    })?;
    if app.json() {
        app.out.json_line(&json!({ "config": out.config_path, "workspace": out.workspace_root, "name": out.node_name, "reinitialized": out.reinitialized, "home": app.paths.home }));
        return Ok(0);
    }
    println!("initialized {}", app.paths.home.display());
    println!("  config:    {}", out.config_path.display());
    println!("  workspace: {}", out.workspace_root.display());
    println!("  node name: {}", out.node_name);
    if out.reinitialized {
        println!("  note: every previously paired device must be paired again");
    }
    println!();
    // 向导自己接着问要不要启动 daemon、配对；拒绝时它再打印这一行
    if !wizard {
        println!("{}", init_wizard::NEXT_HINT);
    }
    println!("Optional: once the daemon is running, `anycon passwd` sets a node password. With it you can unlock this node from a new device when none of your paired devices is at hand.");
    // 更新检查的说明（ADR-57）：每次 init 都打印，免得用户不知道 daemon 会联系 anycon.ai
    println!("Updates: the daemon asks anycon.ai once a day whether a newer release exists (it sends its version, OS and architecture; anycon.ai sees your IP address). To turn this off: `anycon config set update.check false` or ANYCON_UPDATE_CHECK=0.");
    println!("Automatic installation is off by default. Enable it with `anycon config set update.auto true`, or run `anycon update` manually. Installation downloads assets from GitHub. To disallow paired devices from triggering it: `anycon config set update.remote false`.");
    if !wizard {
        return Ok(0);
    }
    let _ = std::io::stdout().flush();
    init_wizard::follow_ups(&ui, &init_wizard::RealEffects { app }, opts.hub.as_deref()).await
}

pub async fn daemon(app: &App, a: DaemonArgs) -> Result<u8> {
    let paths = match a.home {
        Some(h) => anycon_daemon::config::Paths::new(h),
        None => app.paths.clone(),
    };
    if let Some(code) =
        anycon_daemon::daemon::resume_pending_update(&paths).await.map_err(|e| CliError::general(e.to_string()))?
    {
        return Ok(code);
    }
    let cfg = Config::load(&paths).map_err(|e| {
        if paths.config_toml().exists() {
            CliError::general(e.to_string())
        } else {
            CliError::not_initialized(format!("{} is not initialized; run `anycon init` first", paths.home.display()))
        }
    })?;
    let _guard = anycon_daemon::logging::init(&paths.logs_dir(), &cfg.log.level, cfg.log.retention_days, true);
    match anycon_daemon::daemon::run_with_exit_code(paths).await {
        Ok(code) => Ok(code),
        Err(e) if e.is_not_initialized() => Err(CliError::not_initialized(e.to_string())),
        Err(e) => Err(CliError::general(e.to_string())),
    }
}

pub async fn update(app: &App, args: UpdateArgs) -> Result<u8> {
    use anycon_daemon::local_methods;
    use anycon_daemon::update::{
        check_locally, install_offline, installation_help, reason_message, running_as_root, status_offline,
        RUNNING_VERSION,
    };
    if !args.check && running_as_root() {
        return Err(CliError::general(installation_help(UpdateManagedBy::Root).unwrap()));
    }
    let connection = match app.local_conn().await {
        Ok(conn) => Some(conn),
        Err(e) if e.exit == EXIT_OFFLINE || e.code == "not_initialized" => None,
        Err(e) => return Err(e),
    };
    let mut status = None;
    let mut current = RUNNING_VERSION.to_owned();
    let latest = if let Some(conn) = &connection {
        let info: NodeInfo = conn.call(methods::NODE_INFO, json!({})).await?;
        current = info.version;
        status = info.update;
        if status.is_some() {
            conn.call(local_methods::UPDATE_CHECK, json!({})).await?
        } else if args.check {
            check_locally().await.map_err(|e| CliError::general(e.to_string()))?
        } else {
            return Err(CliError::general(
                "the running daemon lacks self-update support. Upgrade and restart it manually",
            ));
        }
    } else {
        check_locally().await.map_err(|e| CliError::general(e.to_string()))?
    };
    let status = status.unwrap_or_else(|| status_offline(&app.paths, &Config::load(&app.paths).unwrap_or_default()));
    let install = status.managed_by;
    let guidance = installation_help(install);
    if args.check || latest.is_none() {
        if app.json() {
            app.out.json_line(
                &json!({ "current": current, "latest": latest, "managed_by": install, "guidance": guidance, "update": status }),
            );
        } else {
            if let Some(latest) = latest {
                println!("anycon {latest} is available (running {current}).");
            } else {
                println!("anycon {current} is up to date.");
            }
            if let Some(guidance) = guidance {
                println!("{guidance}.");
            }
            if status.phase == UpdatePhase::Unknown {
                println!("Update status is unknown.");
            }
            if let Some(UpdateReason::Unknown) = status.reason {
                println!("{}.", reason_message(UpdateReason::Unknown));
            }
            if let Some(rollback) = status.last_rollback {
                println!("Last rollback from anycon {}. {}", rollback.version, reason_message(rollback.reason));
            }
        }
        return Ok(0);
    }
    let version = latest.expect("latest was checked");
    let claim = install == UpdateManagedBy::Unmanaged;
    if let Some(guidance) = guidance.filter(|_| !claim) {
        return Err(CliError::general(guidance));
    }
    if claim {
        eprintln!("This installation is unmarked. It will be registered for self-update after anycon {version} is installed and the daemon passes its startup checks.");
    }
    if !args.yes {
        if !std::io::stdin().is_terminal() || app.json() {
            return Err(CliError::usage("use -y to confirm the installation non-interactively"));
        }
        if claim {
            eprint!("Install anycon {version} from GitHub and register after a successful startup? [y/N] ");
        } else {
            eprint!("Install anycon {version} from GitHub? [y/N] ");
        }
        std::io::stderr().flush().map_err(|e| CliError::general(e.to_string()))?;
        let mut answer = String::new();
        std::io::stdin().read_line(&mut answer).map_err(|e| CliError::general(e.to_string()))?;
        if !matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes") {
            return Ok(0);
        }
    }
    if let Some(conn) = connection {
        let mut params = json!({ "version": version, "now": args.now });
        if claim {
            params["claim"] = json!(true);
        }
        let status: NodeUpdateStatus = conn.call(local_methods::UPDATE, params).await?;
        if app.json() {
            app.out.json_line(&status);
        } else {
            println!("Update to anycon {version} started. Check progress with `anycon doctor`.");
        }
    } else {
        install_offline(&app.paths, &version, claim).await.map_err(|e| CliError::general(e.to_string()))?;
        if app.json() {
            app.out.json_line(&json!({ "version": version, "phase": "installing" }));
        } else {
            println!("Installed anycon {version}. The next daemon startup will verify its health.");
        }
    }
    Ok(0)
}

pub async fn service(app: &App, cmd: ServiceCmd) -> Result<u8> {
    let msg = match cmd {
        ServiceCmd::Install => crate::service::install(&app.paths.home).await?,
        ServiceCmd::Uninstall => crate::service::uninstall(&app.paths.home).await?,
        ServiceCmd::Start => crate::service::control("start", &app.paths.home).await?,
        ServiceCmd::Stop => crate::service::control("stop", &app.paths.home).await?,
        ServiceCmd::Restart => crate::service::control("restart", &app.paths.home).await?,
        ServiceCmd::Status => crate::service::status(&app.paths.home).await?,
    };
    if app.json() {
        app.out.json_line(&json!({ "message": msg }));
    } else {
        println!("{}", msg.trim_end());
    }
    Ok(0)
}

// ============================================================ 配对与设备

pub async fn pair(app: &App, a: PairArgs) -> Result<u8> {
    // `--enroll`：不是短码，而是 6 位接入码（账号内接入，ADR-36）
    if a.enroll {
        return crate::enroll::pair_enroll(app, a).await;
    }
    let conn = app.local_conn().await?;
    let before: NodeDevicesResult = conn.call(methods::NODE_DEVICES, json!({})).await?;
    // 已知设备再配对一次（同一个设备 id）也要能检测到：比较配对时间而不只是看有没有新 id
    let known: std::collections::HashMap<String, u64> =
        before.devices.iter().map(|d| (d.device_id.clone(), d.paired_at_ms)).collect();
    // 默认 16 位；`--short` 才是 8 位；`--long` 是无操作（旧脚本兼容）
    let long = !a.short;
    let r: NodePairBeginResult = match conn.call(methods::NODE_PAIR_BEGIN, json!({ "long": long })).await {
        Ok(r) => r,
        // `unsupported`：daemon 没连上 hub
        Err(e) if e.code == "unsupported" => return Err(CliError::offline(e.message)),
        // hub 拒绝了登记（每日配对次数用完、被限速……）：和之后的 `pair_failed` 同样处理
        Err(e) => {
            return Err(match pair_begin_refusal(&e) {
                Some(reason) => pair_failure_report(app, reason, true),
                None => e,
            })
        }
    };
    // 8 位短码只适合自建 hub：恶意 hub 拿到 match_id 之后可以离线穷举（即使用了 Argon2id 也只是更贵）
    if a.short {
        if let Some(w) = short_code_warning(r.link.split("/pair#").next().unwrap_or("")) {
            eprintln!("{}", app.out.err_yellow(&w));
        }
    }
    if app.json() {
        app.out.json_line(&json!({ "code": r.code, "link": r.link, "expires_at_ms": r.expires_at_ms }));
    } else {
        println!("Pairing code: {}", app.out.bold(&r.code));
        println!("Link:         {}", r.link);
        println!("Valid for 5 minutes. Enter the code in the web UI (or run `anycon connect <hub-url> --code {}` on another machine).", r.code);
        if a.qr {
            match qrcode::QrCode::new(r.link.as_bytes()) {
                Ok(qr) => {
                    let img = qr.render::<qrcode::render::unicode::Dense1x2>().quiet_zone(true).build();
                    println!("\n{img}\n");
                }
                Err(e) => eprintln!("cannot render a QR code: {e}"),
            }
        }
    }
    if a.no_wait {
        return Ok(0);
    }
    // 阻塞直到出现新设备（或已知设备重新配对）或码过期
    let deadline = std::time::Instant::now()
        + Duration::from_millis(r.expires_at_ms.saturating_sub(anycon_daemon::util::now_ms()).max(1000))
        + Duration::from_secs(2);
    let mut sigint = crate::output::interrupt_signal();
    let mut poll_outcome = true;
    loop {
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_secs(1)) => {}
            _ = sigint.recv() => return Err(CliError::interrupted()),
        }
        let now: NodeDevicesResult = conn.call(methods::NODE_DEVICES, json!({})).await?;
        if let Some(d) = now.devices.iter().find(|d| known.get(&d.device_id).is_none_or(|t| d.paired_at_ms > *t)) {
            // `--name`：给刚配对的设备起名
            let name = match &a.name {
                Some(n) => {
                    conn.call_raw(
                        anycon_daemon::local_methods::RENAME_DEVICE,
                        json!({ "device": d.device_id, "name": n }),
                    )
                    .await?;
                    n.clone()
                }
                None => d.name.clone(),
            };
            let name = crate::output::sanitize_label(&name, 100, &d.device_id);
            if app.json() {
                app.out.json_line(&json!({ "paired": { "device_id": d.device_id, "name": name, "kind": d.kind } }));
            } else {
                println!("Paired with {} ({:?}, {})", name, d.kind, short_id(&d.device_id));
            }
            return Ok(0);
        }
        // 这次配对没成（hub 拒绝了：设备配额满了、对端中途掉线……；或被新的 `pair_begin` 顶掉了）：daemon 记下了结果，
        // 不必干等到短码过期。老版本的 daemon 没有这个本机方法：第一次报「找不到方法」就不再问，退回到只等设备出现；
        // 别的错误只记 debug 日志，下一秒再问。
        if poll_outcome {
            match conn
                .call_raw(anycon_daemon::local_methods::PAIR_OUTCOME, json!({ "expires_at_ms": r.expires_at_ms }))
                .await
            {
                Ok(outcome) => {
                    if let Some(reason) = outcome["failed"]["reason"].as_str() {
                        return Err(pair_failure_report(app, reason, false));
                    }
                }
                Err(e) if is_method_not_found(&e) => {
                    tracing::debug!("this daemon has no local.pair_outcome; waiting for the new device only");
                    poll_outcome = false;
                }
                Err(e) => tracing::debug!(error = %e, "could not ask the daemon how the pairing went"),
            }
        }
        if std::time::Instant::now() > deadline {
            return Err(CliError::general(
                "timed out waiting for the new device to join (the code is valid for 5 minutes)",
            ));
        }
    }
}

/// daemon 说它没有这个方法（比这个 CLI 老的 daemon）。
pub(crate) fn is_method_not_found(e: &CliError) -> bool {
    e.code == "unsupported" && e.message.starts_with("method not found")
}

/// `node.pair_begin` 的错误是不是 hub 拒绝了登记：`busy`（`quota` / `rate_limited`）或 `forbidden`，`data.reason` 是
/// `pair_failed` 的原因。`unsupported`（daemon 没连上 hub）和别的错误不是。
fn pair_begin_refusal(e: &CliError) -> Option<&str> {
    match (e.code.as_str(), e.reason.as_deref()) {
        ("busy" | "forbidden", Some(reason)) => Some(reason),
        _ => None,
    }
}

/// 配对没成：`--json` 时先在 stdout 打一行 `{"failed":{"reason","message"}}`，再返回给 `main` 打印的错误。
/// `at_begin`：是登记短码的时候就被拒绝了（`node.pair_begin` 的错误），而不是登记之后（daemon 记下的结果）。
fn pair_failure_report(app: &App, reason: &str, at_begin: bool) -> CliError {
    let err = if at_begin { pair_begin_failure_error(reason) } else { pair_failure_error(reason) };
    if app.json() {
        app.out.json_line(&json!({ "failed": { "reason": reason, "message": err.message } }));
    }
    err
}

/// 登记短码时 hub 就拒绝了（`node.pair_begin` 的错误）：同 [`pair_failure_error`]，除了 `quota`——这时它只可能是每日配对次数用完了
/// （设备数、节点数的上限要到配对收尾才检查），让用户去移除设备是错的建议：名额随 24 小时滚动窗口自己回来。
pub(crate) fn pair_begin_failure_error(reason: &str) -> CliError {
    if reason == "quota" {
        return CliError::new(
            EXIT_ERROR,
            "quota",
            "the hub refused the pairing: this account has used up its daily pairing attempts. A slot frees up as attempts pass 24 hours old; Settings → Quota in the web UI shows the numbers",
        );
    }
    pair_failure_error(reason)
}

/// daemon 报告的配对失败原因（`pair_failed.reason` 的 snake_case 名字，或 `replaced`）→ 退出码和给用户的话。
/// 这是登记之后的失败：`quota` 是配对收尾时检查的设备数 / 节点数上限。
/// 退出码按 docs/spec/cli.md § 4：配额、超时、限速、对端掉线、短码失效都是 1；账号不匹配（`forbidden`）是 5。
/// 错误码（`error: <code>: …` 里的 `<code>`）就是原因本身。
pub(crate) fn pair_failure_error(reason: &str) -> CliError {
    let retry = "run `anycon pair` again for a new code";
    let (exit, message) = match reason {
        "quota" => (
            EXIT_ERROR,
            "the hub refused the pairing: quota exceeded on the hub. This account has reached its limit on devices or nodes; remove a device you no longer use (Settings → Devices in the web UI) or check which limit is full (Settings → Quota), then run `anycon pair` again".to_string(),
        ),
        "timeout" => (EXIT_ERROR, format!("pairing timed out: the new device did not finish in time; {retry}")),
        "peer_gone" => (EXIT_ERROR, format!("the new device disconnected during pairing; {retry}")),
        "rate_limited" => (
            EXIT_ERROR,
            "the hub rate-limited this pairing (too many attempts); wait a minute, then run `anycon pair` again".to_string(),
        ),
        "not_found" => (
            EXIT_ERROR,
            format!("the hub no longer knows this pairing code (it expired or was already used); {retry}"),
        ),
        "mirror_not_allowed" => (EXIT_DENIED, "this pairing code does not accept a mirror device".into()),
        "twin_not_allowed" => (
            EXIT_DENIED,
            "this device's kind does not fit the code: ordinary pairing codes do not accept a twin device (use \
             `anycon twin link-code` on the node a twin should use), and a twin link code only accepts a twin device"
                .to_string(),
        ),
        "replaced" => (
            EXIT_ERROR,
            format!("another pairing was started on this node (from another client); this code is no longer valid — {retry}"),
        ),
        "forbidden" => (
            EXIT_DENIED,
            "the hub refused this pairing (the devices belong to different accounts, or neither has one)".to_string(),
        ),
        other => (EXIT_ERROR, format!("the hub refused the pairing ({other}); {retry}")),
    };
    let code = if reason.chars().all(|c| c.is_ascii_lowercase() || c == '_') && !reason.is_empty() {
        reason
    } else {
        "pair_failed"
    };
    CliError::new(exit, code, message)
}

/// `--short` 配对时对 hub 地址的警告（本机 / 私网的自建 hub 不警告）。
pub(crate) fn short_code_warning(hub_url: &str) -> Option<String> {
    (!is_private_hub(hub_url)).then(|| {
        format!(
            "warning: an 8-character code is only suitable for a hub you run yourself; {hub_url} does not look like a local or private address. A hub you do not control could brute-force it offline. Drop --short to get a 16-character code."
        )
    })
}

/// 这个 hub 地址是不是 localhost / 回环 / 私网（8 位短码只适合这种自建 hub）。
/// 认的：`localhost`、`*.localhost`、`*.local`、127.0.0.0/8、::1、10/8、172.16/12、192.168/16、fc00::/7。
pub(crate) fn is_private_hub(hub_url: &str) -> bool {
    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
    let rest = hub_url.split_once("://").map(|x| x.1).unwrap_or(hub_url);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let authority = authority.rsplit_once('@').map(|x| x.1).unwrap_or(authority);
    let host = if let Some(v6) = authority.strip_prefix('[') {
        v6.split(']').next().unwrap_or("")
    } else {
        authority.rsplit_once(':').map(|x| x.0).unwrap_or(authority)
    };
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    if host.is_empty() {
        return false;
    }
    if host == "localhost" || host.ends_with(".localhost") || host.ends_with(".local") {
        return true;
    }
    match host.parse::<IpAddr>() {
        Ok(IpAddr::V4(ip)) => ip.is_loopback() || ip.is_private(),
        Ok(IpAddr::V6(ip)) => {
            let unique_local = (ip.segments()[0] & 0xfe00) == 0xfc00;
            ip == Ipv6Addr::LOCALHOST
                || unique_local
                || ip.to_ipv4_mapped().is_some_and(|v4: Ipv4Addr| v4.is_loopback() || v4.is_private())
        }
        Err(_) => false,
    }
}

pub async fn devices(app: &App) -> Result<u8> {
    let conn = app.local_conn().await?;
    let r: NodeDevicesResult = conn.call(methods::NODE_DEVICES, json!({})).await?;
    print_json_or(app, &r, || {
        if r.devices.is_empty() {
            return "no paired devices; run `anycon pair`\n".into();
        }
        let mut rows = vec![vec![
            "NAME".into(),
            "KIND".into(),
            "ID".into(),
            "FINGERPRINT".into(),
            "PAIRED".into(),
            "LAST SEEN".into(),
            "ONLINE".into(),
        ]];
        for d in &r.devices {
            rows.push(vec![
                d.name.clone(),
                format!("{:?}", d.kind).to_lowercase(),
                short_id(&d.device_id),
                d.fingerprint.clone(),
                ago(d.paired_at_ms),
                d.last_seen_ms.map(ago).unwrap_or_else(|| "-".into()),
                if d.online { app.out.green("yes") } else { "no".into() },
            ]);
        }
        table(&rows)
    });
    Ok(0)
}

pub async fn revoke(app: &App, device: String) -> Result<u8> {
    let conn = app.local_conn().await?;
    let _: Empty = conn.call(methods::NODE_REVOKE_DEVICE, json!({ "device_id": device })).await?;
    if app.json() {
        app.out.json_line(&json!({ "revoked": device }));
    } else {
        println!("revoked {device}: its public key was removed here and the hub route was dropped");
    }
    Ok(0)
}

pub async fn rename_device(app: &App, device: String, name: String) -> Result<u8> {
    let conn = app.local_conn().await?;
    conn.call_raw(anycon_daemon::local_methods::RENAME_DEVICE, json!({ "device": device, "name": name })).await?;
    if app.json() {
        app.out.json_line(&json!({ "renamed": device, "name": name }));
    } else {
        println!("renamed {device} to {name}");
    }
    Ok(0)
}

// ============================================================ doctor / stats / version

fn system_description(os: Option<&NodeOs>, platform: &str) -> String {
    let Some(os) = os else {
        return visible(platform).replace('\n', "\\n");
    };
    let mut description = anycon_daemon::node_os::display(os);
    if let Some(arch) = &os.daemon_arch {
        description.push_str(&format!(" (daemon build: {arch})"));
    }
    visible(&description).replace('\n', "\\n")
}

fn with_system(mut output: Value, os: Option<&NodeOs>) -> Value {
    if let Some(os) = os {
        output["os"] = json!(os);
    }
    output
}

pub async fn doctor(app: &App) -> Result<u8> {
    let (checks, conn, os, platform) = match app.local_conn().await {
        Ok(c) => {
            let r: NodeDoctorResult = c.call_slow(methods::NODE_DOCTOR, json!({})).await?;
            let info: Option<NodeInfo> = c.call(methods::NODE_INFO, json!({})).await.ok();
            let (os, platform) =
                info.map(|i| (i.os, i.platform)).unwrap_or_else(|| (None, anycon_daemon::hub::platform()));
            (r.checks, Some(c), os, platform)
        }
        Err(_) => {
            let cfg = Config::load(&app.paths).unwrap_or_default();
            let (checks, os) = tokio::join!(
                anycon_daemon::doctor::run(&app.paths, &cfg, None),
                tokio::task::spawn_blocking(anycon_daemon::node_os::get_or_probe)
            );
            (checks, None, os.ok().cloned(), anycon_daemon::hub::platform())
        }
    };
    let failed = checks.iter().filter(|c| !c.ok).count();
    if app.json() {
        app.out.json_line(&with_system(json!({ "ok": failed == 0, "checks": checks }), os.as_ref()));
    } else {
        println!("OS: {}", system_description(os.as_ref(), &platform));
        for c in &checks {
            let mark = if c.ok {
                app.out.green("ok  ")
            } else if c.id == "judge" {
                app.out.yellow("warn")
            } else {
                app.out.red("FAIL")
            };
            println!("{mark} {:<18} {}", c.id, c.detail);
            if let Some(f) = &c.fix {
                println!("     {}", app.out.yellow(&format!("fix: {f}")));
            }
        }
        // 有问题的 agent：附上诊断全文
        if let Some(conn) = &conn {
            for c in checks.iter().filter(|c| !c.ok && c.id.starts_with("agent:")) {
                let id = c.id.trim_start_matches("agent:");
                if let Ok(d) = conn.call_slow::<AgentDiagnoseResult>(methods::AGENT_DIAGNOSE, json!({ "id": id })).await
                {
                    println!("\n-- diagnosis: {id} --\n{}", d.text.trim_end());
                }
            }
        }
        println!(
            "\n{}",
            if failed == 0 { "all checks passed".to_string() } else { format!("{failed} check(s) failed") }
        );
    }
    Ok(if failed == 0 { 0 } else { 1 })
}

pub async fn stats(app: &App) -> Result<u8> {
    let conn = app.conn().await?;
    let s: NodeStats = conn.call(methods::NODE_STATS, json!({})).await?;
    let info: Option<NodeInfo> = conn.call(methods::NODE_INFO, json!({})).await.ok();
    let status: Option<Value> =
        if conn.local { conn.call_raw(anycon_daemon::local_methods::STATUS, json!({})).await.ok() } else { None };
    if app.json() {
        app.out.json_line(&with_system(
            json!({ "stats": s, "status": status }),
            info.as_ref().and_then(|i| i.os.as_ref()),
        ));
        return Ok(0);
    }
    if let Some(info) = info {
        println!("OS:               {}", system_description(info.os.as_ref(), &info.platform));
    }
    let up = s.uptime_ms / 1000;
    println!("uptime:           {}h {}m {}s", up / 3600, (up % 3600) / 60, up % 60);
    println!(
        "hub:              {}",
        if s.hub_connected { app.out.green("connected") } else { app.out.red("not connected") }
    );
    if let Some(h) = status.as_ref().map(|s| &s["hub"]) {
        if let Some(e) = h["last_error"].as_str() {
            println!("                  last error: {e}");
        }
    }
    println!("clients online:   {}", s.peers_online);
    println!(
        "sessions:         {} running, {} waiting permission, {} queued, {} idle, {} ended, {} error",
        s.sessions.running,
        s.sessions.waiting_permission,
        s.sessions.queued,
        s.sessions.idle,
        s.sessions.ended,
        s.sessions.error
    );
    println!("agent processes:  {}", s.agent_processes);
    println!("database:         {}", anycon_daemon::util::human_bytes(s.db_bytes));
    println!("disk free:        {}", anycon_daemon::util::human_bytes(s.disk_free_bytes));
    Ok(0)
}

pub fn version(app: &App) -> Result<u8> {
    let platform = anycon_daemon::hub::platform();
    let os = Some(anycon_daemon::node_os::get_or_probe());
    if app.json() {
        app.out.json_line(&with_system(
            json!({ "version": env!("CARGO_PKG_VERSION"), "protocol_version": PROTOCOL_VERSION, "envelope_version": ENVELOPE_VERSION, "platform": platform }),
            os,
        ));
    } else {
        println!(
            "anycon {} (protocol {}, {})",
            env!("CARGO_PKG_VERSION"),
            PROTOCOL_VERSION,
            system_description(os, &platform)
        );
    }
    Ok(0)
}

// ============================================================ agents / projects

pub async fn agents(app: &App, a: AgentsArgs) -> Result<u8> {
    let conn = app.conn().await?;
    let r: AgentListResult = if a.refresh {
        conn.call_slow(methods::AGENT_LIST, json!({ "refresh": true })).await?
    } else {
        conn.call(methods::AGENT_LIST, json!({ "refresh": false })).await?
    };
    if app.json() {
        app.out.json_line(&r);
        return Ok(0);
    }
    if r.agents.is_empty() {
        println!("no agents on this node; run `anycon doctor` to see why");
    }
    for ag in &r.agents {
        // 对端字段不能带终端指令，包括 table_cell 为本机颜色保留的 SGR。
        let field = |value: &str| {
            if ag.host.is_some() {
                visible(value).replace('\n', "\\n")
            } else {
                value.to_owned()
            }
        };
        let status = format!("{:?}", ag.status).to_lowercase();
        let colored = if ag.status == AgentStatus::Ready { app.out.green(&status) } else { app.out.yellow(&status) };
        println!(
            "{} ({}) — {}{}",
            app.out.bold(&field(&ag.id)),
            field(&ag.label),
            colored,
            ag.version.as_ref().map(|v| format!(" · {}", field(v))).unwrap_or_default()
        );
        if let Some(host) = &ag.host {
            println!("  source: {} ({})", field(&host.name), field(&host.node_id));
        }
        if let Some(p) = &ag.path {
            println!("  path:   {}", field(p));
        }
        if let Some(i) = &ag.issue {
            if let Some(message) = ag.host.as_ref().and_then(|_| crate::mirror_cmds::issue_message(&i.code)) {
                println!("  issue:  {message}");
            } else {
                println!("  issue:  {}: {}", field(&i.code), field(&i.message));
            }
            if let Some(h) = &i.hint {
                println!("  hint:   {}", field(h));
            }
        }
        if !ag.models.is_empty() {
            println!("  models:");
            for m in &ag.models {
                let thinking = m
                    .thinking
                    .as_ref()
                    .map(|t| {
                        format!(
                            "  thinking: {}{}",
                            t.options.iter().map(|o| field(&o.id)).collect::<Vec<_>>().join("/"),
                            t.default.as_ref().map(|d| format!(" (default {})", field(d))).unwrap_or_default()
                        )
                    })
                    .unwrap_or_default();
                println!("    {}{}{}", field(&m.id), if m.default { " *" } else { "" }, thinking);
            }
        }
        if !ag.modes.is_empty() {
            println!(
                "  modes:  {}",
                ag.modes
                    .iter()
                    .map(|m| format!(
                        "{}{}{}",
                        field(&m.id),
                        if m.default { "*" } else { "" },
                        if m.risk == ModeRisk::Dangerous { " (dangerous)" } else { "" }
                    ))
                    .collect::<Vec<_>>()
                    .join(", ")
            );
        }
        if !ag.options.is_empty() {
            println!(
                "  options: {}",
                ag.options
                    .iter()
                    .map(|o| format!("{} ({:?})", field(&o.id), o.kind).to_lowercase())
                    .collect::<Vec<_>>()
                    .join(", ")
            );
        }
    }
    Ok(0)
}

pub async fn projects(app: &App, a: ProjectsArgs) -> Result<u8> {
    let conn = app.conn().await?;
    match a.cmd {
        None => {
            let r: WorkspaceListResult = conn.call(methods::WORKSPACE_LIST, json!({})).await?;
            print_json_or(app, &r, || {
                if r.projects.is_empty() {
                    return format!(
                        "no projects in {}; create one with `anycon projects create <name>`, or link an existing directory with `anycon projects link <path>`\n",
                        r.root
                    );
                }
                let mut rows =
                    vec![vec!["PROJECT".into(), "GIT".into(), "SESSIONS".into(), "MODIFIED".into(), "LOCATION".into()]];
                for p in &r.projects {
                    let git = p
                        .git
                        .as_ref()
                        .map(|g| {
                            format!(
                                "{}{}",
                                g.branch.clone().unwrap_or_else(|| "-".into()),
                                if g.dirty { " *" } else { "" }
                            )
                        })
                        .unwrap_or_else(|| "-".into());
                    let location = project_location(p, &r.root);
                    rows.push(vec![
                        p.name.clone(),
                        git,
                        p.active_sessions.to_string(),
                        ago(p.modified_at_ms),
                        location,
                    ]);
                }
                table(&rows)
            });
        }
        Some(ProjectsCmd::Create { name, git, root }) => {
            let root = root.map(|r| local_path_arg(&conn, &r)).transpose()?;
            let p: Project =
                conn.call(methods::WORKSPACE_CREATE, json!({ "name": name, "git_init": git, "root": root })).await?;
            print_json_or(app, &p, || format!("created {} at {}\n", visible(&p.name), visible(&p.path)));
        }
        Some(ProjectsCmd::Rename { from, to }) => {
            let r: RenamedProject = conn.call(methods::WORKSPACE_RENAME, json!({ "from": from, "to": to })).await?;
            print_json_or(app, &r, || format!("renamed {} to {}\n", visible(&r.from), visible(&r.to)));
        }
        Some(ProjectsCmd::Trash { name }) => {
            let e: TrashEntry = conn.call(methods::WORKSPACE_TRASH, json!({ "name": name })).await?;
            print_json_or(app, &e, || {
                format!("moved {} to the trash ({})\n", visible(&e.original_name), visible(&e.id))
            });
        }
        Some(ProjectsCmd::Link { path, name }) => {
            let path = local_path_arg(&conn, &path)?;
            let p: Project = conn.call(methods::WORKSPACE_LINK, json!({ "path": path, "name": name })).await?;
            print_json_or(app, &p, || format!("linked {} -> {}\n", visible(&p.name), visible(&p.path)));
        }
        Some(ProjectsCmd::Unlink { name }) => {
            let _: Empty = conn.call(methods::WORKSPACE_UNLINK, json!({ "name": name })).await?;
            print_json_or(app, &Empty {}, || {
                format!("unlinked {} (the directory and its files are untouched)\n", visible(&name))
            });
        }
        Some(ProjectsCmd::Browse { path, all }) => {
            let path = path.map(|p| local_path_arg(&conn, &p)).transpose()?;
            let r: WorkspaceBrowseResult =
                conn.call(methods::WORKSPACE_BROWSE, json!({ "path": path, "show_hidden": all })).await?;
            print_json_or(app, &r, || render_browse(&r));
        }
        Some(ProjectsCmd::Clone { url, name, root }) => {
            let root = root.map(|r| local_path_arg(&conn, &r)).transpose()?;
            return clone(app, conn, url, name, root).await;
        }
    }
    Ok(0)
}

/// `anycon projects` 的 LOCATION 列：关联项目标 `linked` 和路径（目录不在了再标 `missing`）；不在主根里的文件夹项目标出所在的根；
/// 主根下的项目留空。`primary` 是 `workspace.list` 给的主根。路径来自机器上的文件系统，调用方负责可见化（表格输出时统一处理）。
fn project_location(p: &Project, primary: &str) -> String {
    match (p.kind, p.missing) {
        (ProjectKind::Linked, false) => format!("linked: {}", p.path),
        (ProjectKind::Linked, true) => format!("linked: {} (missing)", p.path),
        (ProjectKind::Folder, _) => match p.root.as_deref() {
            Some(root) if root != primary => format!("root: {root}"),
            _ => String::new(),
        },
    }
}

/// 本机 daemon 时，相对路径按 CLI 当前目录转成绝对路径再发（daemon 的 cwd 不是用户的 cwd）；
/// 远程节点（Noise）时一律原样发，本机的当前目录对它没有意义，`~` 由节点展开。
fn local_path_arg(conn: &Conn, raw: &str) -> Result<String> {
    if conn.local {
        absolute_path_arg(raw)
    } else {
        Ok(raw.to_string())
    }
}

/// 绝对路径和 `~` / `~/…`（由 daemon 按它的 HOME 展开）原样返回；其余相对当前目录转成绝对路径（不解析符号链接，daemon 会 canonicalize）。
fn absolute_path_arg(raw: &str) -> Result<String> {
    if std::path::Path::new(raw).is_absolute() || raw == "~" || anycon_daemon::util::strip_tilde_slash(raw).is_some() {
        return Ok(raw.to_string());
    }
    let abs = std::path::absolute(raw)
        .map_err(|e| CliError::usage(format!("cannot resolve {raw:?} to an absolute path: {e}")))?;
    Ok(abs.to_string_lossy().into_owned())
}

/// 浏览时一个目录不能关联的原因，一句话。
fn block_note(b: LinkBlock) -> &'static str {
    match b {
        LinkBlock::Hidden => "hidden directory (list it in workspace.link_roots to allow)",
        LinkBlock::Sensitive => "protected system or credential directory, or one that contains them",
        LinkBlock::Workspace => "inside or containing the workspace",
        LinkBlock::DataDir => "anycon data directory",
        LinkBlock::FilesystemRoot => "filesystem root",
    }
}

/// `projects browse` 的人读输出：当前目录、能不能关联（不能时说明原因）、子目录列表（git 标记、已是项目的标出名字）。
/// 目录名和路径来自机器上的文件系统（可以带控制字符），一律可见化。
fn render_browse(r: &WorkspaceBrowseResult) -> String {
    let mut out = String::new();
    let state = match (&r.project, r.linkable, r.blocked) {
        (Some(p), _, _) => format!("already project {}", visible(p)),
        (None, true, _) => "linkable".to_string(),
        (None, false, Some(b)) => format!("not linkable: {}", block_note(b)),
        (None, false, None) => "not linkable".to_string(),
    };
    out.push_str(&format!("{}  ({state})\n", visible(&r.path)));
    if let Some(parent) = &r.parent {
        out.push_str(&format!("parent: {}\n", visible(parent)));
    }
    if r.entries.is_empty() {
        out.push_str("(no sub-directories)\n");
        return out;
    }
    let mut rows = Vec::new();
    for e in &r.entries {
        let note = match (&e.project, e.linkable, e.blocked) {
            (Some(p), _, _) => format!("project {p}"),
            (None, true, _) => String::new(),
            (None, false, Some(b)) => format!("not linkable: {}", block_note(b)),
            (None, false, None) => "not linkable".to_string(),
        };
        rows.push(vec![e.name.clone(), if e.git { "git".to_string() } else { String::new() }, note]);
    }
    out.push_str(&table(&rows));
    if r.truncated {
        out.push_str("(truncated: only the first entries are shown; give a deeper path)\n");
    }
    out.push_str("link one with: anycon projects link <path> [--name <name>]\n");
    out
}

async fn clone(app: &App, mut conn: Conn, url: String, name: Option<String>, root: Option<String>) -> Result<u8> {
    let mut notes = conn.notifications();
    let job: JobStarted =
        conn.call(methods::WORKSPACE_CLONE, json!({ "url": url, "name": name, "root": root })).await?;
    let mut sigint = crate::output::interrupt_signal();
    let tty = std::io::stderr().is_terminal();
    loop {
        tokio::select! {
            n = notes.recv() => {
                let Some(n) = n else { return Err(CliError::offline("connection lost while cloning")) };
                match n.method.as_str() {
                    methods::JOB_PROGRESS => {
                        let Ok(p) = serde_json::from_value::<JobProgress>(n.params.clone()) else { continue };
                        if p.job_id != job.job_id { continue; }
                        if app.json() {
                            app.out.json_line(&n.params);
                        } else if tty {
                            eprint!("\r\x1b[2K{}{}", p.stage, p.percent.map(|x| format!(" {x:.0}%")).unwrap_or_default());
                            let _ = std::io::stderr().flush();
                        } else if let Some(l) = p.log_line {
                            eprintln!("{l}");
                        }
                    }
                    methods::JOB_DONE => {
                        let Ok(d) = serde_json::from_value::<JobDone>(n.params.clone()) else { continue };
                        if d.job_id != job.job_id { continue; }
                        if app.json() { app.out.json_line(&n.params); } else if tty { eprintln!(); }
                        return if d.ok {
                            if !app.json() { println!("cloned"); }
                            Ok(0)
                        } else {
                            Err(CliError::general(format!("clone failed: {}", d.error.unwrap_or_default())))
                        };
                    }
                    _ => {}
                }
            }
            _ = sigint.recv() => {
                let _ = conn.call::<Empty>(methods::JOB_CANCEL, json!({ "job_id": job.job_id })).await;
                return Err(CliError::interrupted());
            }
        }
    }
}

// ============================================================ 会话

/// 会话引用：完整 id、id 前缀（`sess_` 可省）、`last`。
pub(crate) async fn resolve_session(conn: &Conn, key: &str) -> Result<String> {
    if key.starts_with("sess_") && key.len() == 27 {
        return Ok(key.to_string());
    }
    let l: SessionListResult = conn.call(methods::SESSION_LIST, json!({ "include_archived": true })).await?;
    if key == "last" {
        return l
            .sessions
            .first()
            .map(|s| s.id.clone())
            .ok_or_else(|| CliError::new(EXIT_ERROR, "not_found", "there are no sessions yet"));
    }
    let m: Vec<&SessionSummary> = l
        .sessions
        .iter()
        .filter(|s| s.id.starts_with(key) || s.id.strip_prefix("sess_").is_some_and(|r| r.starts_with(key)))
        .collect();
    match m.len() {
        1 => Ok(m[0].id.clone()),
        0 => Err(CliError::new(EXIT_ERROR, "not_found", format!("no session matches {key:?}"))),
        n => Err(CliError::usage(format!("{key:?} matches {n} sessions; use a longer prefix"))),
    }
}

pub async fn ls(app: &App, a: LsArgs) -> Result<u8> {
    let conn = app.conn().await?;
    let r: SessionListResult =
        conn.call(methods::SESSION_LIST, json!({ "project": a.project, "include_archived": a.all })).await?;
    let want = |s: &SessionSummary| match a.status.as_deref() {
        None => true,
        Some("running") => matches!(s.status, SessionStatus::Running | SessionStatus::Starting),
        Some("waiting") => s.status == SessionStatus::WaitingPermission,
        Some("idle") => s.status == SessionStatus::Idle,
        Some("ended") => matches!(s.status, SessionStatus::Ended | SessionStatus::Interrupted),
        Some("error") => s.status == SessionStatus::Error,
        Some("queued") => s.status == SessionStatus::Queued,
        Some(_) => true,
    };
    if let Some(st) = a.status.as_deref() {
        if !matches!(st, "running" | "waiting" | "idle" | "ended" | "error" | "queued") {
            return Err(CliError::usage("--status must be one of running | waiting | idle | ended | error | queued"));
        }
    }
    let mut sessions: Vec<SessionSummary> = r.sessions.into_iter().filter(want).collect();
    if !a.all {
        sessions.truncate(20);
    }
    if app.json() {
        app.out.json_line(&SessionListResult { sessions });
        return Ok(0);
    }
    if sessions.is_empty() {
        println!("no sessions");
        return Ok(0);
    }
    // 有 worktree 的会话多一列 BRANCH
    let with_branch = sessions.iter().any(|s| s.worktree.is_some());
    let mut header: Vec<String> =
        ["ID", "STATUS", "PROJECT", "AGENT", "UPDATED", "TITLE"].iter().map(|h| h.to_string()).collect();
    if with_branch {
        header.insert(3, "BRANCH".into());
    }
    let mut rows = vec![header];
    for s in &sessions {
        let st = format!("{:?}", s.status).to_lowercase();
        let st =
            if s.pending_permissions > 0 { app.out.yellow(&format!("{st} ({})", s.pending_permissions)) } else { st };
        let title = crate::output::sanitize_label(&s.title, 60, "");
        let mut row = vec![
            short_id(&s.id),
            st,
            s.project.clone().unwrap_or_else(|| "(scratch)".into()),
            s.agent.clone(),
            ago(s.updated_at_ms),
            title,
        ];
        if with_branch {
            row.insert(3, crate::worktree_cmds::branch_cell(s));
        }
        rows.push(row);
    }
    print!("{}", table(&rows));
    Ok(0)
}

fn parse_options(items: &[String]) -> Result<serde_json::Map<String, Value>> {
    let mut m = serde_json::Map::new();
    for it in items {
        let (k, v) = it.split_once('=').ok_or_else(|| CliError::usage(format!("-o expects key=value, got {it:?}")))?;
        let val = serde_json::from_str::<Value>(v).unwrap_or_else(|_| Value::String(v.to_string()));
        m.insert(k.trim().to_string(), val);
    }
    Ok(m)
}

fn pick_ready_agent(agents: &[AgentInfo]) -> Result<&AgentInfo> {
    let ready: Vec<_> = agents.iter().filter(|a| a.status == AgentStatus::Ready).collect();
    match ready.len() {
        1 => Ok(ready[0]),
        0 => Err(CliError::new(
            EXIT_ERROR,
            "agent_unavailable",
            format!(
                "no agent is ready ({}); see `anycon agents` and `anycon doctor`",
                agents
                    .iter()
                    .map(|a| format!("{}: {:?}", a.id, a.status).to_lowercase())
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        )),
        _ => Err(CliError::usage(format!(
            "several agents are ready ({}); choose one with --agent",
            ready.iter().map(|a| a.id.as_str()).collect::<Vec<_>>().join(", ")
        ))),
    }
}

/// `option` 是出错提示里让用户重选的选项名（`--agent`、`--role`）。
pub(crate) fn resolve_mirror_agent<'a>(
    agents: &'a [AgentInfo],
    wanted: &str,
    agent: &str,
    node: &str,
    option: &str,
) -> Result<&'a AgentInfo> {
    if let Some(exact) = agents.iter().find(|info| info.id == wanted) {
        return Ok(exact);
    }
    let matches: Vec<_> = agents
        .iter()
        .filter_map(|info| {
            let host = info.host.as_ref()?;
            (info.id.split_once('@')?.0 == agent).then_some((info, host))
        })
        .collect();
    crate::node_links::by_id_or_name(&matches, node, |(_, host)| &host.node_id, |(_, host)| &host.name)
        .map(|(info, _)| *info)
        .map_err(|candidates| {
            if candidates.is_empty() {
                CliError::usage(format!("No mirrored agent matches {:?}. See `anycon agents`.", table_cell(wanted)))
            } else {
                let ids = candidates.iter().map(|(info, _)| table_cell(&info.id)).collect::<Vec<_>>().join(", ");
                CliError::usage(format!(
                    "More than one mirrored agent matches {:?}. Choose {option} from: {ids}.",
                    table_cell(wanted)
                ))
            }
        })
}

pub(crate) async fn pick_agent(conn: &Conn, wanted: Option<&str>, mode: Option<&str>) -> Result<String> {
    let mirror = match wanted {
        Some(id) => {
            let Some((agent, node)) = id.split_once('@') else {
                // 本机 agent 的显式 ID 和设置仍由 daemon 校验。
                return Ok(id.to_owned());
            };
            Some((id, agent, node))
        }
        None => None,
    };
    let r: AgentListResult = conn.call(methods::AGENT_LIST, json!({})).await?;
    let info = match mirror {
        Some((id, agent, node)) => resolve_mirror_agent(&r.agents, id, agent, node, "--agent")?,
        None => pick_ready_agent(&r.agents)?,
    };
    if let Some(mode) = mode.filter(|mode| info.host.is_some() && !info.modes.iter().any(|m| m.id == *mode)) {
        let modes = info.modes.iter().map(|m| table_cell(&m.id)).collect::<Vec<_>>().join(", ");
        return Err(RpcError::invalid_settings(
            "mode",
            format!(
                "Permission mode {:?} is unavailable for {}. See `anycon agents` for available modes ({}).",
                table_cell(mode),
                table_cell(&info.id),
                modes,
            ),
        )
        .into());
    }
    Ok(info.id.clone())
}

fn end_code(end: &FollowEnd) -> u8 {
    match end {
        FollowEnd::TurnDone(TurnDoneReason::Completed | TurnDoneReason::MaxTurns | TurnDoneReason::Budget) => 0,
        FollowEnd::TurnDone(_) => 1,
        FollowEnd::SessionEnded(_) | FollowEnd::Deleted => 1,
        FollowEnd::Disconnected => EXIT_OFFLINE,
    }
}

pub async fn new_session(app: &App, a: NewArgs) -> Result<u8> {
    // 文件先在本地看一眼（是不是文件、大小、个数）：明显不对的不必连节点
    let files = crate::attach::load_attachments(&[], &a.files)?;
    for advice in files.iter().filter_map(crate::attach::LocalFile::advice) {
        eprintln!("{}", app.out.err_yellow(&advice));
    }
    let mut conn = app.conn().await?;
    // 工作位置（ADR-34）：--worktree / --here / --base / --branch；都不给就按节点的 worktree.default
    let choice = crate::worktree_cmds::choose_workspace(&conn, &a).await?;
    let agent = pick_agent(&conn, a.agent.as_deref(), a.mode.as_deref()).await?;
    let settings = SessionSettings {
        model: a.model,
        thinking: a.thinking,
        mode: a.mode,
        options: parse_options(&a.options)?,
        ..Default::default()
    };
    // 经 blob 通道传文件（ADR-44），第一条消息只带 daemon 返回的引用
    let attachments = crate::attach::upload_all(&conn, &files).await?;
    let message_id = uuid::Uuid::new_v4().to_string();
    let mut notes = conn.notifications();
    let prompt = a.prompt.unwrap_or_default();
    let has_message = !prompt.is_empty() || !attachments.is_empty();
    let mut params = json!({ "project": a.project, "agent": agent, "prompt": prompt, "message_id": message_id, "settings": settings });
    if !attachments.is_empty() {
        params["attachments"] = serde_json::to_value(&attachments)?;
    }
    if let Some(w) = &choice.workspace {
        params["workspace"] = w.clone();
    }
    // 在 anycon 拉起的 agent 里建的会话记下来源会话；节点上没有那个会话时 daemon 自己丢掉
    if let Some(origin) = std::env::var(anycon_daemon::env::SESSION_ID_ENV).ok().filter(|s| !s.is_empty()) {
        params["origin_session"] = json!(origin);
    }
    let created = create_with_retry(app, &mut conn, &mut notes, methods::SESSION_CREATE, &params, has_message).await;
    let s: SessionSummary = match created {
        // 按节点默认值选的 worktree，而项目开不了（不是仓库根目录 / 没有提交）：退回项目目录，不算错
        Err(e) if choice.defaulted && crate::worktree_cmds::is_not_worktree_ready(&e) => {
            if !app.json() {
                eprintln!(
                    "{}",
                    app.out.err_dim("(this project cannot have a worktree; working in the project directory)")
                );
            }
            params.as_object_mut().map(|m| m.remove("workspace"));
            let retried =
                create_with_retry(app, &mut conn, &mut notes, methods::SESSION_CREATE, &params, has_message).await;
            if retried.is_err() {
                crate::attach::discard_all(&conn, &attachments).await;
            }
            retried?
        }
        other => {
            if other.is_err() {
                // 没建成的会话没人引用这些文件：丢掉（建成了只是没收到答复的，daemon 回 in_use，不影响）
                crate::attach::discard_all(&conn, &attachments).await;
            }
            other?
        }
    };
    follow_created(
        &conn,
        &mut notes,
        &s,
        FollowOpts {
            show_thinking: a.show_thinking,
            auto_approve: a.auto_approve,
            explain_unavailable_auto: true,
            out: app.out,
            start_seq: 0,
            wait_message: (!a.no_wait).then_some(message_id),
        },
    )
    .await
}

pub async fn fork_session(app: &App, a: ForkArgs) -> Result<u8> {
    let mut conn = app.conn().await?;
    let session_id = resolve_session(&conn, &a.session).await?;
    let prompt = a.prompt.filter(|text| !text.is_empty());
    let message_id = prompt.as_ref().map(|_| uuid::Uuid::new_v4().to_string());
    let mut notes = conn.notifications();
    let params = anycon_protocol::SessionForkParams {
        session_id,
        workspace: crate::worktree_cmds::explicit_workspace(&a.workspace),
        prompt,
        message_id: message_id.clone(),
        settings: None,
        attachments: Vec::new(),
        clear: Vec::new(),
        at_turn: a.at_turn,
    };
    let params = serde_json::to_value(params)?;
    let session =
        create_with_retry(app, &mut conn, &mut notes, methods::SESSION_FORK, &params, message_id.is_some()).await?;
    follow_created(
        &conn,
        &mut notes,
        &session,
        FollowOpts {
            show_thinking: false,
            auto_approve: false,
            explain_unavailable_auto: false,
            out: app.out,
            start_seq: 0,
            wait_message: message_id.filter(|_| !a.no_wait),
        },
    )
    .await
}

async fn last_rewind_target(conn: &Conn, session_id: &str) -> Result<String> {
    let mut before = None;
    let mut spans = Vec::new();
    loop {
        let page: SessionHistoryResult = conn
            .call(
                methods::SESSION_HISTORY,
                json!({
                    "session_id": session_id, "before_seq": before.unwrap_or(i64::MAX as u64),
                    "limit": 500, "rewind_events": true,
                }),
            )
            .await?;
        for entry in page.events.iter().rev() {
            match &entry.event {
                Event::Rewind { scope, to_seq, turn_seq, .. } if scope.conversation() => {
                    spans.push(turn_seq.unwrap_or(*to_seq)..entry.seq);
                }
                Event::TurnStart { message_id, .. }
                    if !message_id.is_empty() && !spans.iter().any(|range| range.contains(&entry.seq)) =>
                {
                    return Ok(message_id.clone());
                }
                _ => {}
            }
        }
        before = page.events.first().map(|e| e.seq);
        if !page.has_more || before.is_none() {
            return Err(CliError::usage("this session has no turn-opening user message to rewind to"));
        }
    }
}

pub async fn rewind(app: &App, a: RewindArgs) -> Result<u8> {
    let conn = app.conn().await?;
    let info: NodeInfo = conn.call(methods::NODE_INFO, json!({})).await?;
    if !info.capabilities.session_rewind {
        return Err(CliError::new(EXIT_ERROR, "unsupported", "this node does not support rewind"));
    }
    let session_id = resolve_session(&conn, &a.session).await?;
    let message_id = match a.target.to {
        Some(id) => id,
        None => last_rewind_target(&conn, &session_id).await?,
    };
    let scope = match a.scope {
        RewindScopeArg::Conversation => RewindScope::Conversation,
        RewindScopeArg::Files => RewindScope::Files,
        RewindScopeArg::Both => RewindScope::Both,
    };
    let p = SessionRewindParams { session_id, message_id, scope };
    let check: SessionRewindCheckResult = conn
        .call(
            methods::SESSION_REWIND_CHECK,
            json!({
                "session_id": p.session_id, "message_id": p.message_id,
            }),
        )
        .await?;
    for (requested, availability) in [(scope.conversation(), check.conversation), (scope.files(), check.files)] {
        if requested && !availability.available {
            let reason = availability.reason.unwrap_or_else(|| "unavailable".into());
            let exit = if matches!(reason.as_str(), "unsupported" | "busy" | "codex_history_not_paginated") {
                EXIT_ERROR
            } else {
                crate::error::EXIT_USAGE
            };
            return Err(CliError::new(exit, reason, "the requested rewind is unavailable for this message"));
        }
    }
    if !a.yes {
        if !std::io::stdin().is_terminal() || app.json() {
            return Err(CliError::usage("use -y to confirm the rewind non-interactively"));
        }
        eprintln!("Rewind session {} to before message {}.", p.session_id, p.message_id);
        if scope.conversation() {
            eprintln!(
                "This message and later history will be folded. The agent will continue from the earlier conversation."
            );
        }
        if scope.files() {
            eprintln!("Restore covers files changed through the agent's editing tools, including approved edits outside the working directory. Shell changes, Git commits, and pushes remain in place. On failure, files may be partially restored. Use Git to inspect a worktree.");
        }
        eprint!("Continue? [y/N] ");
        std::io::stderr().flush()?;
        let mut answer = String::new();
        std::io::stdin().read_line(&mut answer)?;
        if !matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes") {
            return Ok(0);
        }
    }
    let result: SessionRewindResult = match conn.call_slow(methods::SESSION_REWIND, &p).await {
        Ok(result) => result,
        Err(mut error) => {
            if app.json() && (error.partial.is_some() || error.rewind_result.is_some()) {
                let mut details = json!({"code": error.code, "reason": error.reason, "message": error.message});
                if let Some(partial) = error.partial {
                    details["partial"] = json!(partial);
                }
                if let Some(result) = &error.rewind_result {
                    details["rewind_result"] = json!(result);
                }
                app.out.json_line(&json!({"error": details}));
                return Ok(error.exit);
            }
            if error.partial == Some(true) {
                error.message.push_str("\nThe working directory may be partially restored. Use Git to inspect and handle changes in a worktree.");
            }
            if error.rewind_result.is_some() {
                error.message.push_str("\nFiles were restored. The conversation rewind failed.");
            }
            return Err(error);
        }
    };
    if app.json() {
        app.out.json_line(&result);
    } else if result.conversation && result.files {
        println!("Files restored and conversation rewound.");
    } else if result.files {
        println!("Files restored.");
    } else {
        println!("Conversation rewound.");
    }
    Ok(0)
}

pub async fn native(app: &App, command: NativeCmd) -> Result<u8> {
    let conn = app.conn().await?;
    match command {
        NativeCmd::Ls { project, agent } => {
            let all_agents = agent.is_none();
            let agents = if let Some(agent) = agent {
                vec![agent]
            } else {
                let result: AgentListResult = conn.call(methods::AGENT_LIST, json!({})).await?;
                result
                    .agents
                    .into_iter()
                    .filter(|a| a.status == AgentStatus::Ready && a.capabilities.import)
                    .map(|a| a.id)
                    .collect()
            };
            if agents.is_empty() {
                return Err(CliError::new(EXIT_ERROR, "unsupported", "no ready agent supports native session import"));
            }
            #[derive(serde::Serialize)]
            struct Entry {
                agent: String,
                #[serde(flatten)]
                session: NativeSession,
            }
            let mut sessions = Vec::new();
            let mut errors = Vec::new();
            for agent in agents {
                let mut params = SessionImportListParams {
                    project: project.clone(),
                    agent: agent.clone(),
                    cursor: None,
                    limit: Some(100),
                };
                let mut cursors = std::collections::HashSet::new();
                let result = loop {
                    let page: SessionImportListResult =
                        match conn.call(methods::SESSION_IMPORT_LIST, serde_json::to_value(&params)?).await {
                            Ok(page) => page,
                            Err(error) => break Err(error),
                        };
                    sessions.extend(page.sessions.into_iter().map(|session| Entry { agent: agent.clone(), session }));
                    let Some(next) = page.next_cursor else { break Ok(()) };
                    if !cursors.insert(next.clone()) {
                        break Err(CliError::new(
                            EXIT_ERROR,
                            "invalid",
                            "native session list returned a repeated cursor",
                        ));
                    }
                    params.cursor = Some(next);
                };
                if let Err(error) = result {
                    if !all_agents {
                        return Err(error);
                    }
                    eprintln!("{}: {error}", visible(&agent));
                    errors.push(
                        json!({ "agent": agent, "code": error.code, "message": error.message, "reason": error.reason }),
                    );
                }
            }
            sessions.sort_by_key(|s| std::cmp::Reverse(s.session.updated_ms));
            if app.json() {
                if all_agents {
                    app.out.json_line(&json!({ "sessions": sessions, "errors": errors }));
                } else {
                    app.out.json_line(&json!({ "sessions": sessions }));
                }
            } else if sessions.is_empty() && errors.is_empty() {
                println!("no native sessions");
            } else if !sessions.is_empty() {
                let mut rows = vec![["AGENT", "NATIVE SESSION ID", "UPDATED", "ANYCON SESSION", "TITLE / PREVIEW"]
                    .map(str::to_owned)
                    .to_vec()];
                rows.extend(sessions.into_iter().map(|Entry { agent, session: s }| {
                    let label = s.title.as_deref().or(s.preview.as_deref()).unwrap_or_default();
                    vec![
                        crate::output::sanitize_label(&agent, 64, "-"),
                        visible(&s.agent_session_id),
                        if s.updated_ms > 0 { ago(s.updated_ms) } else { "-".into() },
                        s.imported_session_id.unwrap_or_else(|| "-".into()),
                        crate::output::sanitize_label(label, 72, "-"),
                    ]
                }));
                print!("{}", table(&rows));
            }
            return Ok(if errors.is_empty() { 0 } else { EXIT_ERROR });
        }
        NativeCmd::Import { project, agent, agent_session_id, copy } => {
            let params = SessionImportParams { project, agent, agent_session_id, copy, settings: None };
            let session: SessionSummary = conn.call(methods::SESSION_IMPORT, serde_json::to_value(params)?).await?;
            if app.json() {
                app.out.json_line(&session);
            } else {
                println!("{}", session.id);
            }
        }
    }
    Ok(0)
}

async fn create_with_retry(
    app: &App,
    conn: &mut Conn,
    notes: &mut tokio::sync::mpsc::UnboundedReceiver<RpcNotification>,
    method: &str,
    params: &Value,
    has_message: bool,
) -> Result<SessionSummary> {
    match conn.call(method, params).await {
        Err(e) if has_message && matches!(e.code.as_str(), "offline" | "timeout") => {
            if e.code == "offline" {
                let fresh = if conn.local {
                    app.local_conn().await?
                } else {
                    let Some((url, id)) = &conn.remote_target else { return Err(e) };
                    let hubs = app.hubs();
                    let Some((hub, node)) = hubs
                        .iter()
                        .filter(|h| &h.hub_url == url)
                        .find_map(|h| h.nodes.iter().find(|n| &n.id == id).map(|n| (h, n)))
                    else {
                        return Err(e);
                    };
                    app.open_remote(hub, node).await?
                };
                *conn = fresh;
                *notes = conn.notifications();
            }
            // 请求体保留第一次发出的 message_id；没有第一条消息时 daemon 没有幂等键，不能自动重试。
            conn.call(method, params).await
        }
        other => other,
    }
}

async fn follow_created(
    conn: &Conn,
    notes: &mut tokio::sync::mpsc::UnboundedReceiver<RpcNotification>,
    session: &SessionSummary,
    opts: FollowOpts,
) -> Result<u8> {
    if opts.wait_message.is_none() {
        if opts.out.json {
            opts.out.json_line(session);
        } else {
            println!("{}", session.id);
        }
        return Ok(0);
    }
    if !opts.out.json {
        eprintln!("{}", opts.out.err_dim(&format!("session {}", session.id)));
    }
    let end = follow(conn, notes, &session.id, opts).await?;
    Ok(end_code(&end))
}

pub async fn send(app: &App, a: SendArgs) -> Result<u8> {
    // 附件先在本地看一眼（文件头、大小、个数）：明显不对的不必连节点
    let images = crate::attach::load_attachments(&a.images, &a.files)?;
    for advice in images.iter().filter_map(crate::attach::LocalFile::advice) {
        eprintln!("{}", app.out.err_yellow(&advice));
    }
    let mut conn = app.conn().await?;
    let sid = resolve_session(&conn, &a.session).await?;
    let before: SessionSummary = conn.call(methods::SESSION_GET, json!({ "session_id": sid })).await?;
    let archived = || {
        CliError::usage(format!(
            "session {} is archived; run `anycon unarchive {}` first, then send again",
            short_id(&sid),
            short_id(&sid)
        ))
    };
    // 已归档的会话收不了消息：别先把附件传上去再丢掉
    if before.archived && !images.is_empty() {
        return Err(archived());
    }
    // 经 blob 通道传附件（ADR-35、ADR-44），消息只带 daemon 返回的引用
    let attachments = crate::attach::upload_all(&conn, &images).await?;
    let message_id = uuid::Uuid::new_v4().to_string();
    let mut notes = conn.notifications();
    let mut params = json!({ "session_id": sid, "message_id": message_id, "content": a.text.unwrap_or_default() });
    if !attachments.is_empty() {
        params["attachments"] = serde_json::to_value(&attachments)?;
    }
    let sent: Result<SessionSendResult> = conn.call(methods::SESSION_SEND, params).await;
    if sent.is_err() {
        // 没发出去的附件没人引用：丢掉（发出去了只是没收到答复的，daemon 回 in_use，不影响）
        crate::attach::discard_all(&conn, &attachments).await;
    }
    // 已归档的会话不能直接发消息：告诉用户怎么办（退出码 2，和别的参数 / 状态错误一致）
    let r: SessionSendResult = sent.map_err(|e| if crate::worktree_cmds::is_archived(&e) { archived() } else { e })?;
    if a.no_wait {
        if app.json() {
            app.out.json_line(&r);
        } else {
            println!("{}", if r.queued { "queued" } else { "sent" });
        }
        return Ok(0);
    }
    let end = follow(
        &conn,
        &mut notes,
        &sid,
        FollowOpts {
            show_thinking: a.show_thinking,
            auto_approve: a.auto_approve,
            explain_unavailable_auto: true,
            out: app.out,
            start_seq: before.last_seq,
            wait_message: Some(message_id),
        },
    )
    .await?;
    Ok(end_code(&end))
}

/// attach 的起点：正在跑的会话回放当前 turn（从触发它的用户消息开始），空闲会话从现在开始。
/// 历史页按字节封顶，一页可能装不下整个 turn：往前翻几页再放弃。
async fn attach_start(conn: &Conn, s: &SessionSummary) -> Result<u64> {
    if !matches!(
        s.status,
        SessionStatus::Running | SessionStatus::Starting | SessionStatus::WaitingPermission | SessionStatus::Queued
    ) {
        return Ok(s.last_seq);
    }
    let mut before = s.last_seq + 1;
    let mut turn_start: Option<u64> = None;
    for _ in 0..8 {
        let h: SessionHistoryResult = conn
            .call(
                methods::SESSION_HISTORY,
                json!({ "session_id": s.id, "rewind_events": true, "before_seq": before, "limit": 1000 }),
            )
            .await?;
        if turn_start.is_none() {
            turn_start = h.events.iter().rev().find(|e| matches!(e.event, Event::TurnStart { .. })).map(|e| e.seq);
        }
        if let Some(ts) = turn_start {
            if let Some(um) = h.events.iter().rev().find(|e| e.seq < ts && matches!(e.event, Event::UserMessage { .. }))
            {
                return Ok(um.seq.saturating_sub(1));
            }
            // 用户消息在更早的页里：继续往前
        }
        let Some(first) = h.events.first().map(|e| e.seq) else { break };
        if !h.has_more || first >= before {
            break;
        }
        before = first;
    }
    Ok(turn_start.map(|ts| ts.saturating_sub(1)).unwrap_or(s.last_seq))
}

pub async fn attach(app: &App, a: AttachArgs) -> Result<u8> {
    let mut conn = app.conn().await?;
    let sid = resolve_session(&conn, &a.session).await?;
    let s: SessionSummary = conn.call(methods::SESSION_GET, json!({ "session_id": sid })).await?;
    let start = match a.since {
        Some(n) => n,
        None => attach_start(&conn, &s).await?,
    };
    if !app.json() {
        eprintln!(
            "{}",
            app.out.err_dim(&format!(
                "attached to {} — {} [{}] (Ctrl+C detaches; it does not cancel)",
                short_id(&s.id),
                if s.title.is_empty() { "(untitled)" } else { &s.title },
                format!("{:?}", s.status).to_lowercase()
            ))
        );
    }
    let mut notes = conn.notifications();
    let end = follow(
        &conn,
        &mut notes,
        &sid,
        FollowOpts {
            show_thinking: a.show_thinking,
            auto_approve: a.auto_approve,
            explain_unavailable_auto: true,
            out: app.out,
            start_seq: start,
            wait_message: None,
        },
    )
    .await?;
    Ok(if matches!(end, FollowEnd::Disconnected) { EXIT_OFFLINE } else { 0 })
}

pub async fn simple_session_op(app: &App, method: &'static str, session: String, done: &str) -> Result<u8> {
    let conn = app.conn().await?;
    let sid = resolve_session(&conn, &session).await?;
    let _: Empty = conn.call(method, json!({ "session_id": sid })).await?;
    if app.json() {
        app.out.json_line(&json!({ "session_id": sid, "ok": true }));
    } else {
        println!("{done} {}", short_id(&sid));
    }
    Ok(0)
}

pub async fn rename_session(app: &App, session: String, title: String) -> Result<u8> {
    let conn = app.conn().await?;
    let sid = resolve_session(&conn, &session).await?;
    let _: Empty = conn.call(methods::SESSION_RENAME, json!({ "session_id": sid, "title": title })).await?;
    if app.json() {
        app.out.json_line(&json!({ "session_id": sid, "title": title }));
    } else {
        println!("renamed {}", short_id(&sid));
    }
    Ok(0)
}

pub async fn promote(app: &App, session: String, name: String) -> Result<u8> {
    let conn = app.conn().await?;
    let sid = resolve_session(&conn, &session).await?;
    let _: Empty = conn.call(methods::SESSION_PROMOTE, json!({ "session_id": sid, "name": name })).await?;
    if app.json() {
        app.out.json_line(&json!({ "session_id": sid, "project": name }));
    } else {
        println!("promoted {} to project {name}", short_id(&sid));
    }
    Ok(0)
}

pub async fn history(app: &App, a: HistoryArgs) -> Result<u8> {
    let conn = app.conn().await?;
    let sid = resolve_session(&conn, &a.session).await?;
    let mut after = a.since;
    let mut r = crate::render::Renderer::new(app.out, a.show_thinking);
    loop {
        let before = after;
        let page: SessionHistoryResult = conn
            .call(
                methods::SESSION_HISTORY,
                json!({ "session_id": sid, "rewind_events": true, "after_seq": after, "limit": 500 }),
            )
            .await?;
        for ev in &page.events {
            after = ev.seq;
            if app.json() {
                app.out.json_line(ev);
            } else {
                r.event(ev);
            }
        }
        if !page.has_more {
            break;
        }
        // 防死循环：节点说还有更多、页却没有带来新的事件
        if after == before {
            return Err(CliError::general("the node reports more history but returned no new events; giving up"));
        }
    }
    Ok(0)
}

pub async fn search(app: &App, a: SearchArgs) -> Result<u8> {
    let conn = app.conn().await?;
    let r: SessionSearchResult =
        conn.call(methods::SESSION_SEARCH, json!({ "query": a.query, "project": a.project })).await?;
    print_json_or(app, &r, || {
        if r.hits.is_empty() {
            return "no matches\n".into();
        }
        let mut s = String::new();
        for h in &r.hits {
            // 片段和标题是会话里的文字（agent 说的、工具输出的）：控制字符先显示成转义，再换上我们自己的高亮
            let snippet = crate::output::safe_text(&h.snippet)
                .replace("<mark>", if app.out.color { "\x1b[1;33m" } else { "" })
                .replace("</mark>", if app.out.color { "\x1b[0m" } else { "" })
                .replace("&lt;", "<")
                .replace("&gt;", ">")
                .replace("&amp;", "&");
            s.push_str(&format!(
                "{}  #{}  {}\n    {}\n",
                short_id(&h.session_id),
                h.seq,
                crate::output::sanitize_label(&h.title, 80, "(untitled)"),
                snippet.replace('\n', " ")
            ));
        }
        s
    });
    Ok(0)
}

pub async fn cancel(app: &App, session: String) -> Result<u8> {
    simple_session_op(app, methods::SESSION_CANCEL, session, "cancelled").await
}

// ============================================================ 权限

pub async fn pending(app: &App) -> Result<u8> {
    let conn = app.conn().await?;
    let r: PermissionListResult = conn.call(methods::PERMISSION_LIST, json!({})).await?;
    print_json_or(app, &r, || {
        if r.requests.is_empty() {
            return "no pending requests\n".into();
        }
        let mut rows = vec![vec!["REQUEST".into(), "SESSION".into(), "KIND".into(), "WAITING".into(), "TITLE".into()]];
        for q in &r.requests {
            rows.push(vec![
                q.request_id.clone(),
                short_id(&q.session_id),
                format!("{:?}", q.kind).to_lowercase(),
                ago(q.created_at_ms),
                // 标题是 agent 给的文本：控制字符显示成转义，保持单行
                crate::output::visible(&q.title).replace('\n', " "),
            ]);
        }
        table(&rows)
    });
    Ok(0)
}

async fn find_request(conn: &Conn, key: &str) -> Result<PermissionRequest> {
    let r: PermissionListResult = conn.call(methods::PERMISSION_LIST, json!({})).await?;
    let m: Vec<&PermissionRequest> = r
        .requests
        .iter()
        .filter(|q| q.request_id == key || (!key.is_empty() && q.request_id.starts_with(key)))
        .collect();
    match m.len() {
        1 => Ok(m[0].clone()),
        0 => Err(CliError::new(
            EXIT_ERROR,
            "not_found",
            format!("no pending request matches {key:?} (it may already be answered)"),
        )),
        n => Err(CliError::usage(format!("{key:?} matches {n} requests; use a longer prefix"))),
    }
}

pub async fn approve(app: &App, a: ApproveArgs) -> Result<u8> {
    let conn = app.conn().await?;
    let req = find_request(&conn, &a.request_id).await?;
    // 默认只批准「这一次」；要整个会话都允许得显式 `--session`。没有对应选项时报错，绝不悄悄换成范围更大的授权
    let want = if a.session { PermissionOptionKind::AllowAlways } else { PermissionOptionKind::AllowOnce };
    let opt = req.options.iter().find(|o| o.kind == want).ok_or_else(|| {
        CliError::usage(if a.session {
            "this request has no \"allow for the session\" option"
        } else if req.options.iter().any(|o| o.kind == PermissionOptionKind::AllowAlways) {
            "this request has no one-time allow option; use `anycon approve --session` to allow it for the whole session, or answer it with `anycon attach`"
        } else {
            "this request has no allow option (a question needs `anycon attach`)"
        })
    })?;
    let _: Empty =
        conn.call(methods::PERMISSION_RESPOND, json!({ "request_id": req.request_id, "option_id": opt.id })).await?;
    if app.json() {
        app.out.json_line(&json!({ "request_id": req.request_id, "option_id": opt.id }));
    } else {
        println!("approved ({})", opt.label);
    }
    Ok(0)
}

pub async fn deny(app: &App, a: DenyArgs) -> Result<u8> {
    let conn = app.conn().await?;
    let req = find_request(&conn, &a.request_id).await?;
    let opt = crate::render::first_reject(&req).ok_or_else(|| CliError::usage("this request has no deny option"))?;
    let _: Empty = conn
        .call(
            methods::PERMISSION_RESPOND,
            json!({ "request_id": req.request_id, "option_id": opt.id, "message": a.message }),
        )
        .await?;
    if app.json() {
        app.out.json_line(&json!({ "request_id": req.request_id, "option_id": opt.id }));
    } else {
        println!("denied");
    }
    Ok(0)
}

// ============================================================ audit / config / logs

fn parse_since(s: &str) -> Result<u64> {
    if let Ok(ms) = s.parse::<u64>() {
        if ms > 10_000_000_000 {
            return Ok(ms);
        }
    }
    let d = anycon_daemon::util::parse_duration(s)
        .map_err(|e| CliError::usage(format!("--since: {e} (use e.g. 1h, 2d, or Unix milliseconds)")))?;
    Ok(anycon_daemon::util::now_ms().saturating_sub(d.as_millis() as u64))
}

pub async fn audit(app: &App, a: AuditArgs) -> Result<u8> {
    let conn = app.local_conn().await?;
    let since = a.since.as_deref().map(parse_since).transpose()?;
    let r: NodeAuditResult =
        conn.call(methods::NODE_AUDIT, json!({ "since_ms": since, "device_id": a.device, "limit": a.limit })).await?;
    print_json_or(app, &r, || {
        if r.entries.is_empty() {
            return "no audit entries\n".into();
        }
        let mut rows = vec![vec!["TIME".into(), "DEVICE".into(), "ACTION".into(), "TARGET".into(), "DETAIL".into()]];
        for e in &r.entries {
            let detail = if e.detail.is_null() || e.detail == json!({}) {
                String::new()
            } else {
                e.detail.to_string().chars().take(80).collect()
            };
            rows.push(vec![
                anycon_daemon::util::fmt_utc(e.ts_ms),
                e.device_name.clone(),
                e.action.clone(),
                e.target.clone().map(|t| short_id(&t)).unwrap_or_default(),
                detail,
            ]);
        }
        table(&rows)
    });
    Ok(0)
}

/// 配置写入失败的退出码：值 / 键不合法 = 2（参数错误）；读写文件失败、锁超时等 = 1（一般错误）。
fn config_error(e: anycon_daemon::config::ConfigError) -> CliError {
    use anycon_daemon::config::ConfigError;
    match e {
        ConfigError::Parse(_) | ConfigError::Invalid(_) => CliError::usage(e.to_string()),
        ConfigError::Io(_) => CliError::general(e.to_string()),
    }
}

/// 在 anycon 拉起的 agent 里（环境里有 `ANYCON_AGENT`，和 `anycon twin` / `todo` / `rule` 的写命令是同一个判断）拒绝改配置。
/// 这是**护栏，不是安全边界**：agent 能清掉自己的环境变量再运行，能执行 shell 的 agent 本来也能直接改 `config.toml`。
/// 它防的是 agent 照常干活时顺手把安全开关改松。`command` 是用户敲的命令（如 `config set`、`passwd`），进报错信息。
pub(crate) fn refuse_inside_agent_session(command: &str) -> Result<()> {
    if crate::mcp::started_inside_a_session() {
        return Err(CliError::denied(
            "forbidden",
            format!(
                "`anycon {command}` is not available inside an anycon agent session (ANYCON_AGENT is set); \
                 run it from your own terminal"
            ),
        ));
    }
    Ok(())
}

/// 在 anycon 拉起的 agent 里运行 `todo run` / `flow run`：这是替用户做的，请求里要带上这个会话的 id，节点据此检查
/// 这一轮是不是人发消息开的（docs/spec/daemon.md § 22.9）。不在 agent 里 → `None`，照常是人敲的命令。
/// 环境里没有 `ANYCON_SESSION_ID`（一个进程服务所有会话的 ACP agent，daemon.md § 5.5）就说不出是哪个会话，拒绝。
/// 和别的 `ANYCON_AGENT` 判断一样是**护栏，不是安全边界**。
pub(crate) fn session_acting_for_user(command: &str) -> Result<Option<String>> {
    if !crate::mcp::started_inside_a_session() {
        return Ok(None);
    }
    let var = anycon_daemon::env::SESSION_ID_ENV;
    match std::env::var(var).ok().filter(|s| !s.is_empty()) {
        Some(id) => Ok(Some(id)),
        None => Err(CliError::denied(
            "forbidden",
            format!(
                "`anycon {command}` inside an anycon agent session needs {var} to tell which session is asking, and \
                 it is not set (agents that serve all their sessions from one process do not get it). Tell the user, \
                 who can run it from their own terminal or the web UI"
            ),
        )),
    }
}

/// 节点要认 `origin_session`（`capabilities.dispatch_from_session`）：旧 daemon 会忽略这个参数，不做检查就执行。
pub(crate) fn require_dispatch_from_session(info: &NodeInfo, command: &str) -> Result<()> {
    if info.capabilities.dispatch_from_session {
        return Ok(());
    }
    Err(CliError::denied(
        "forbidden",
        format!(
            "`anycon {command}` inside an anycon agent session needs a node that advertises \
             capabilities.dispatch_from_session; this node's daemon is older. Update the daemon, or tell the user to \
             run it from their own terminal"
        ),
    ))
}

/// 节点因为 `origin_session` 拒绝了 `todo.dispatch` / `flow.start`（§ 22.9）：写明原因。读这句话的是会话里的 agent，
/// 所以也写明接下来该怎么办。
pub(crate) fn friendly_on_behalf(e: CliError, command: &str) -> CliError {
    if e.code != "forbidden" {
        return e;
    }
    let why = match e.reason.as_deref() {
        Some("not_found") => "the node does not have the session this command runs in",
        Some("unattended") => "this session was started by a flow run or by the twin, so no person is in it",
        Some("turn") => "the current turn of this session was not started by a message from a person",
        _ => return e,
    };
    CliError::new(
        e.exit,
        e.code,
        format!(
            "`anycon {command}` was refused: {why}. From inside a session, anycon starts work only when the person \
             in that session asked for it. Tell the user, who can run it from their own terminal or the web UI"
        ),
    )
}

fn config_write_allowed(what: &str) -> Result<()> {
    refuse_inside_agent_session(&format!("config {what}"))
}

pub async fn config(app: &App, cmd: ConfigCmd) -> Result<u8> {
    match &cmd {
        ConfigCmd::Set { .. } => config_write_allowed("set")?,
        ConfigCmd::Edit => config_write_allowed("edit")?,
        ConfigCmd::Path | ConfigCmd::Get { .. } => {}
    }
    match cmd {
        ConfigCmd::Path => {
            if app.json() {
                app.out.json_line(&json!({ "path": app.paths.config_toml() }));
            } else {
                println!("{}", app.paths.config_toml().display());
            }
            Ok(0)
        }
        ConfigCmd::Get { key } => {
            let cfg = Config::load(&app.paths).map_err(|e| CliError::general(e.to_string()))?;
            let v = anycon_daemon::config::get_value(&cfg, &key)
                .ok_or_else(|| CliError::new(EXIT_ERROR, "not_found", format!("no such config key: {key}")))?;
            if app.json() {
                app.out.json_line(&json!({ "key": key, "value": v }));
            } else {
                match v {
                    Value::String(s) => println!("{s}"),
                    other => println!("{other}"),
                }
            }
            Ok(0)
        }
        ConfigCmd::Set { key, value } => {
            anycon_daemon::config::set_value_blocking(&app.paths, &key, &value).await.map_err(config_error)?;
            let hot = anycon_daemon::config::is_hot_key(&key);
            // daemon 在跑就让它立刻重读（它自己也会在 1 秒内轮询到）；返回里带它对 `link_roots` 的判定
            let reloaded = match app.local_conn().await {
                Ok(c) => c.call_raw(anycon_daemon::local_methods::CONFIG_RELOAD, json!({})).await.ok(),
                Err(_) => None,
            };
            let running = reloaded.is_some();
            let unusable: Vec<Value> = if key == "workspace.link_roots" {
                reloaded
                    .as_ref()
                    .and_then(|r| r.get("link_roots_unusable"))
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default()
            } else {
                Vec::new()
            };
            let note = if !running {
                "saved (the daemon is not running; it will read this at the next start)"
            } else if hot {
                "saved and applied"
            } else {
                "saved; this key needs a daemon restart to take effect (`anycon service restart`)"
            };
            // 工作区的根只在 daemon 启动时读：现在就按启动时的规则判一遍，免得重启之后 daemon 起不来才发现
            let root_notes = if matches!(key.as_str(), "workspace.root" | "workspace.extra_roots") {
                workspace_roots_notes(&app.paths)
            } else {
                Vec::new()
            };
            if app.json() {
                let mut out = json!({ "key": key, "applied": running && hot, "restart_required": running && !hot });
                if key == "workspace.link_roots" {
                    out["link_roots_unusable"] = Value::Array(unusable);
                }
                if !root_notes.is_empty() {
                    out["workspace_roots_warnings"] = json!(root_notes);
                }
                app.out.json_line(&out);
            } else {
                println!("{note}");
                for line in link_roots_notes(&unusable).into_iter().chain(root_notes) {
                    println!("{line}");
                }
            }
            Ok(0)
        }
        ConfigCmd::Edit => {
            let editor = std::env::var("VISUAL").or_else(|_| std::env::var("EDITOR")).unwrap_or_else(|_| "vi".into());
            let parts = shell_words_split(&editor);
            let (prog, args) = parts.split_first().ok_or_else(|| CliError::general("$EDITOR is empty"))?;
            let status = std::process::Command::new(prog)
                .args(args)
                .arg(app.paths.config_toml())
                .status()
                .map_err(|e| CliError::general(format!("cannot run {editor}: {e}")))?;
            if !status.success() {
                return Err(CliError::general(format!("{editor} exited with {status}")));
            }
            match Config::load(&app.paths) {
                Ok(_) if app.json() => app.out.json_line(&json!({ "path": app.paths.config_toml(), "valid": true })),
                Ok(_) => println!("config.toml is valid"),
                Err(e) => return Err(CliError::general(format!("config.toml is now invalid: {e}"))),
            }
            Ok(0)
        }
    }
}

/// `config set workspace.link_roots …` 之后 daemon 判定为不能用的项（被忽略的，或目录不存在的），每项一行带原因。
fn link_roots_notes(unusable: &[Value]) -> Vec<String> {
    unusable
        .iter()
        .map(|r| {
            let entry = r.get("entry").and_then(Value::as_str).unwrap_or_default();
            let reason = r.get("reason").and_then(Value::as_str).unwrap_or_default();
            let word =
                if r.get("missing").and_then(Value::as_bool).unwrap_or(false) { "not usable" } else { "ignored" };
            // 引号 + `visible`（控制字符转义），不用 `{:?}`：Windows 路径的反斜杠不该被加倍
            format!("warning: workspace.link_roots entry \"{}\" is {word}: {reason}", crate::output::visible(entry))
        })
        .collect()
}

/// `config set workspace.root / workspace.extra_roots` 之后按 daemon 启动时的规则（[`anycon_daemon::wsroots`]）判一遍：
/// 配置错误（daemon 会拒绝启动）和暂时用不了的额外根（会被跳过），每条一行。
fn workspace_roots_notes(paths: &anycon_daemon::config::Paths) -> Vec<String> {
    let Ok(cfg) = Config::load(paths) else { return Vec::new() };
    match anycon_daemon::wsroots::plan(&cfg, &paths.home) {
        Err(e) => vec![format!("warning: {e}; the daemon will refuse to start with this configuration")],
        Ok(roots) => roots
            .iter()
            .filter_map(|r| {
                let why = r.unavailable.as_ref()?;
                Some(format!(
                    "warning: workspace.extra_roots entry \"{}\" is not usable: {why}; the daemon will skip it",
                    crate::output::visible(&r.configured)
                ))
            })
            .collect(),
    }
}

fn shell_words_split(s: &str) -> Vec<String> {
    s.split_whitespace().map(str::to_string).collect()
}

/// `logs -f` 的跟随状态：按**字节偏移**跟踪当前日志文件，只吐出完整的行。
///
/// - 偏移加的是实际读到的字节数（不是之前 `metadata().len()` 的值）：读的时候文件又长了也不会重复输出；
/// - 最后一行还没写完（没有换行）就先留着，等写完再输出；
/// - 日志轮转（出现了更新的文件）时，先把旧文件剩下的读干净再切到新文件，不丢旧文件的尾部；
/// - 文件被截短（偏移超过长度）就从头读。
struct LogTail {
    path: std::path::PathBuf,
    pos: u64,
    partial: Vec<u8>,
}

impl LogTail {
    /// 读 `path` 里 `pos` 之后新增的内容，吐出完整的行。
    fn drain(&mut self) -> Vec<String> {
        use std::io::{Read, Seek, SeekFrom};
        let Ok(mut f) = std::fs::File::open(&self.path) else { return vec![] };
        let len = f.metadata().map(|m| m.len()).unwrap_or(0);
        if len < self.pos {
            self.pos = 0;
            self.partial.clear();
        }
        if f.seek(SeekFrom::Start(self.pos)).is_err() {
            return vec![];
        }
        let mut buf = Vec::new();
        let Ok(n) = f.read_to_end(&mut buf) else { return vec![] };
        self.pos += n as u64;
        self.partial.extend_from_slice(&buf);
        let Some(last_nl) = self.partial.iter().rposition(|b| *b == b'\n') else { return vec![] };
        let rest = self.partial.split_off(last_nl + 1);
        let complete = std::mem::replace(&mut self.partial, rest);
        String::from_utf8_lossy(&complete).lines().map(str::to_string).collect()
    }

    /// 一次轮询：新增的完整行；如果出现了更新的日志文件，旧文件剩下的先输出（包括没写完的最后一行），再切过去。
    fn poll(&mut self, dir: &std::path::Path) -> Vec<String> {
        let mut out = self.drain();
        if let Some(newest) = anycon_daemon::logging::latest_log(dir) {
            if newest != self.path {
                if !self.partial.is_empty() {
                    out.push(String::from_utf8_lossy(&std::mem::take(&mut self.partial)).into_owned());
                }
                self.path = newest;
                self.pos = 0;
                out.extend(self.drain());
            }
        }
        out
    }
}

pub async fn logs(app: &App, a: LogsArgs) -> Result<u8> {
    let dir = app.paths.logs_dir();
    let Some(path) = anycon_daemon::logging::latest_log(&dir) else {
        return Err(CliError::new(EXIT_ERROR, "not_found", format!("no log files in {}", dir.display())));
    };
    // 日志可能含非 UTF-8 字节：宽松解码，别因此失败
    let bytes = std::fs::read(&path)?;
    let pos = bytes.len() as u64;
    let end = bytes.iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1);
    let text = String::from_utf8_lossy(&bytes[..end]).into_owned();
    let lines: Vec<&str> = text.lines().collect();
    let emit = |l: &str| {
        if app.json() {
            app.out.json_line(&json!({ "line": l }));
        } else {
            println!("{l}");
        }
    };
    for l in &lines[lines.len().saturating_sub(a.lines)..] {
        emit(l);
    }
    if !a.follow {
        // 最后一行没写完也要给出来
        if end < bytes.len() {
            emit(&String::from_utf8_lossy(&bytes[end..]));
        }
        return Ok(0);
    }
    let mut tail = LogTail { path, pos, partial: bytes[end..].to_vec() };
    let mut sigint = crate::output::interrupt_signal();
    loop {
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_millis(500)) => {}
            _ = sigint.recv() => return Err(CliError::interrupted()),
        }
        for l in tail.poll(&dir) {
            emit(&l);
        }
        let _ = std::io::stdout().flush();
    }
}

// ============================================================ 客户端：connect / nodes / disconnect

pub async fn connect(app: &App, a: ConnectArgs) -> Result<u8> {
    // 不带 `--code`：账号内接入（登录账号、选节点、选方式，ADR-36）
    let Some(code) = a.code.clone() else {
        return crate::enroll::connect(app, a).await;
    };
    let name = a.name.unwrap_or_else(device_name);
    let node = remote::pair(&app.paths, &a.hub_url, &code, &name).await?;
    if app.json() {
        app.out.json_line(&json!({ "node": { "id": node.id, "name": node.name }, "hub": a.hub_url }));
    } else {
        println!("Paired with node {} ({}) via {}", node.name, short_id(&node.id), a.hub_url);
        println!("Try: `anycon --node {} agents`", node.name);
    }
    Ok(0)
}

pub async fn nodes(app: &App) -> Result<u8> {
    let hubs = app.hubs();
    let local_id = match app.local_conn().await {
        Ok(c) => c.call::<NodeInfo>(methods::NODE_INFO, json!({})).await.ok().map(|i| i.node_id),
        Err(_) => None,
    };
    let mut rows = vec![vec!["NODE".into(), "ID".into(), "HUB".into(), "STATUS".into()]];
    let mut jv = Vec::new();
    for h in &hubs {
        if let Some(p) = &h.problem {
            eprintln!(
                "{}",
                app.out.err_yellow(&format!("warning: the saved state for {} is unusable: {p}", h.hub_url))
            );
        }
        let online = remote::online_nodes(h, &device_name()).await;
        for n in &h.nodes {
            let shown = crate::output::sanitize_label(&n.name, 64, &n.id);
            let st = match &online {
                Some(list) if list.contains(&n.id) => "online",
                Some(_) => "offline",
                None => "unknown (hub unreachable)",
            };
            let is_local = local_id.as_deref() == Some(n.id.as_str());
            rows.push(vec![
                shown.clone(),
                short_id(&n.id),
                h.hub_url.clone(),
                format!("{st}{}", if is_local { " · this machine" } else { "" }),
            ]);
            jv.push(json!({ "id": n.id, "name": shown, "hub": h.hub_url, "status": st, "local": is_local }));
        }
    }
    if app.json() {
        app.out.json_line(&json!({ "nodes": jv }));
    } else if rows.len() == 1 {
        println!("no paired nodes; pair with `anycon connect <hub-url> --code <code>`");
    } else {
        print!("{}", table(&rows));
    }
    Ok(0)
}

pub async fn disconnect(app: &App, node: String) -> Result<u8> {
    for mut h in app.hubs() {
        if let Some(n) = h.find_node(&node).cloned() {
            h.nodes.retain(|x| x.id != n.id);
            h.save()?;
            if app.json() {
                app.out.json_line(&json!({ "disconnected": n.id }));
            } else {
                println!("removed the local pairing with {} (the node still lists this device; revoke it there with `anycon revoke`)", n.name);
            }
            return Ok(0);
        }
    }
    Err(CliError::not_paired(format!("no paired node matches {node:?}")))
}

pub fn completions(shell: clap_complete::Shell) -> Result<u8> {
    use clap::CommandFactory;
    let mut cmd = Cli::command();
    clap_complete::generate(shell, &mut cmd, "anycon", &mut std::io::stdout());
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn node_system_output_has_the_machine_architecture_and_keeps_platform_fallback() {
        let os = NodeOs {
            name: "Windows 11 Pro".into(),
            version: Some("11 (26300)".into()),
            arch: "aarch64".into(),
            daemon_arch: Some("x86_64".into()),
        };
        let platform = "windows-x86_64";
        assert_eq!(
            system_description(Some(&os), platform),
            "Windows 11 Pro 11 (26300), aarch64 (daemon build: x86_64)"
        );
        assert_eq!(system_description(None, platform), platform);
        let original = json!({ "platform": platform });
        assert_eq!(
            with_system(original.clone(), Some(&os)),
            json!({ "platform": platform, "os": { "name": "Windows 11 Pro", "version": "11 (26300)",
                "arch": "aarch64", "daemon_arch": "x86_64" } }),
        );
        assert_eq!(with_system(original.clone(), None), original);
    }

    #[test]
    fn a_pairing_failure_reported_by_the_daemon_maps_to_an_exit_code_a_code_and_a_message() {
        // 退出码按 docs/spec/cli.md § 4：配额 / 超时 / 限速 / 对端掉线 / 短码失效 → 1；账号不匹配 → 5
        for (reason, exit, words) in [
            ("quota", 1, "quota exceeded on the hub"),
            ("timeout", 1, "timed out"),
            ("peer_gone", 1, "disconnected"),
            ("rate_limited", 1, "rate-limited"),
            ("not_found", 1, "no longer knows"),
            ("replaced", 1, "another pairing was started on this node"),
            ("forbidden", 5, "different accounts"),
        ] {
            let e = pair_failure_error(reason);
            assert_eq!((e.exit, e.code.as_str()), (exit, reason), "{reason}");
            assert!(e.message.contains(words), "{reason}: {}", e.message);
        }
        let quota = pair_failure_error("quota").message;
        // 登记之后的 quota 是设备数 / 节点数：建议移除设备
        assert!(quota.contains("limit on devices or nodes") && quota.contains("Settings → Devices"), "{quota}");
        assert!(quota.contains("Settings → Quota") && quota.contains("anycon pair"), "{quota}");
        // 登记时的 quota 只可能是每日配对次数：不让用户去移除设备，说名额随 24 小时滚动回来
        let at_begin = pair_begin_failure_error("quota");
        assert_eq!((at_begin.exit, at_begin.code.as_str()), (1, "quota"));
        assert!(
            at_begin.message.contains("daily pairing attempts") && at_begin.message.contains("24 hours"),
            "{at_begin}"
        );
        assert!(at_begin.message.contains("Settings → Quota"), "{at_begin}");
        assert!(
            !at_begin.message.contains("remove a device") && !at_begin.message.contains("Settings → Devices"),
            "{at_begin}"
        );
        // 别的原因登记前后说法一样
        for reason in ["rate_limited", "forbidden"] {
            assert_eq!(pair_begin_failure_error(reason).message, pair_failure_error(reason).message, "{reason}");
        }
        // 以后 hub 加了新原因：退出码 1，形状规整（小写字母和下划线）的原因照用做错误码；别的字符串不照抄，退回 pair_failed
        let e = pair_failure_error("brand_new");
        assert_eq!((e.exit, e.code.as_str()), (1, "brand_new"));
        let e = pair_failure_error("Weird Value!");
        assert_eq!((e.exit, e.code.as_str()), (1, "pair_failed"));
    }

    #[test]
    fn only_a_missing_method_stops_the_pair_outcome_polling() {
        use anycon_protocol::{ErrorCode, RpcError};
        // 老 daemon 对不认识的方法的回答（rpc.rs 的 `local_method` 兜底）
        let mut missing = RpcError::new(ErrorCode::Unsupported, "method not found: local.pair_outcome");
        missing.code = -32601;
        assert!(is_method_not_found(&CliError::from(missing)));
        // 别的错误（本机方法被拒、参数不对、连接断了……）不是：下一秒再问
        assert!(!is_method_not_found(&CliError::from(RpcError::new(ErrorCode::Forbidden, "only local"))));
        assert!(!is_method_not_found(&CliError::from(RpcError::new(ErrorCode::Invalid, "expires_at_ms is required"))));
        assert!(!is_method_not_found(&CliError::from(RpcError::new(
            ErrorCode::Unsupported,
            "not connected to the hub"
        ))));
        assert!(!is_method_not_found(&CliError::offline("the connection to the daemon was lost")));
    }

    #[test]
    fn a_hub_refusal_of_pair_begin_is_told_apart_from_the_daemon_being_offline() {
        use anycon_protocol::{ErrorCode, RpcError, RpcErrorData};
        let rpc = |code, reason: Option<&str>| {
            let mut e = RpcError::new(code, "the hub refused the pairing request");
            e.data = Some(Box::new(RpcErrorData {
                code,
                field: None,
                reason: reason.map(str::to_string),
                retry_after_ms: None,
                updated_ms: None,
                bytes: None,
                cap: None,
                used: None,
                limit: None,
                todo_id: None,
                session_id: None,
                partial: None,
                rewind_result: None,
                issues: Vec::new(),
                names: Vec::new(),
                run_id: None,
                head: None,
            }));
            CliError::from(e)
        };
        // 每日配对次数用完 / 被限速：busy + data.reason → 退出码 1；forbidden → 5
        let quota = rpc(ErrorCode::Busy, Some("quota"));
        assert_eq!(pair_begin_refusal(&quota), Some("quota"));
        assert_eq!((pair_failure_error("quota").exit, pair_failure_error("quota").code.as_str()), (1, "quota"));
        assert_eq!(pair_begin_refusal(&rpc(ErrorCode::Busy, Some("rate_limited"))), Some("rate_limited"));
        let forbidden = rpc(ErrorCode::Forbidden, Some("forbidden"));
        assert_eq!(pair_begin_refusal(&forbidden), Some("forbidden"));
        assert_eq!(pair_failure_error("forbidden").exit, 5);
        // 没连上 hub（unsupported）、没有细分原因的 busy / forbidden、别的错误：不算拒绝
        assert_eq!(pair_begin_refusal(&rpc(ErrorCode::Unsupported, None)), None);
        assert_eq!(pair_begin_refusal(&rpc(ErrorCode::Busy, None)), None);
        assert_eq!(pair_begin_refusal(&rpc(ErrorCode::Internal, Some("timeout"))), None);
        assert_eq!(pair_begin_refusal(&CliError::offline("not connected")), None);
    }

    #[test]
    fn config_errors_map_to_usage_only_when_the_input_is_bad() {
        use anycon_daemon::config::ConfigError;
        assert_eq!(config_error(ConfigError::Invalid("sessions.max_concurrent: must be >= 1".into())).exit, 2);
        assert_eq!(config_error(ConfigError::Parse("bad toml".into())).exit, 2);
        let io = std::io::Error::new(std::io::ErrorKind::PermissionDenied, "read-only file system");
        let e = config_error(ConfigError::Io(io));
        assert_eq!((e.exit, e.code.as_str()), (1, "error"), "an I/O failure is not a usage error");
    }

    #[test]
    fn log_follow_neither_repeats_nor_loses_lines_across_races_partial_writes_and_rotation() {
        use std::io::Write;
        let d = tempfile::tempdir().unwrap();
        let old = d.path().join("daemon.log.2026-10-10");
        std::fs::write(&old, "one\ntwo\n").unwrap();
        let mut tail = LogTail { path: old.clone(), pos: 8, partial: vec![] };
        assert!(tail.poll(d.path()).is_empty());
        // 追加：一行完整的 + 一行写了一半的
        let mut f = std::fs::OpenOptions::new().append(true).open(&old).unwrap();
        f.write_all(b"three\nfou").unwrap();
        assert_eq!(tail.poll(d.path()), vec!["three"], "the half-written line is held back");
        assert!(tail.poll(d.path()).is_empty(), "nothing is repeated");
        f.write_all(b"r\n").unwrap();
        assert_eq!(tail.poll(d.path()), vec!["four"]);
        // 轮转：旧文件在切换之前又写了两行（含没换行的结尾），新文件已经出现
        f.write_all(b"five\nsix").unwrap();
        let new = d.path().join("daemon.log.2026-10-11");
        std::fs::write(&new, "seven\neight\n").unwrap();
        assert_eq!(
            tail.poll(d.path()),
            vec!["five", "six", "seven", "eight"],
            "the old file's tail is flushed before switching to the new file"
        );
        assert!(tail.poll(d.path()).is_empty());
        // 非 UTF-8 的字节不会让它失败
        std::fs::OpenOptions::new().append(true).open(&new).unwrap().write_all(b"bad\xff\n").unwrap();
        assert_eq!(tail.poll(d.path()), vec!["bad\u{fffd}"]);
        // 文件被截短：从头读
        std::fs::write(&new, "fresh\n").unwrap();
        assert_eq!(tail.poll(d.path()), vec!["fresh"]);
    }

    #[test]
    fn only_local_and_private_hubs_count_as_self_hosted() {
        for url in [
            "http://localhost:8080",
            "https://LOCALHOST",
            "http://dev.localhost:3000",
            "http://127.0.0.1:8080",
            "http://127.9.9.9",
            "http://[::1]:8080",
            "http://10.1.2.3:8080",
            "http://172.16.0.5",
            "http://172.31.255.1",
            "http://192.168.1.20:8080/base",
            "http://[fd12:3456::1]:8080",
            "http://[fc00::1]",
            "https://nas.local",
            "http://user:pw@192.168.0.2:80",
            "http://[::ffff:10.0.0.1]:80",
        ] {
            assert!(is_private_hub(url), "{url} should count as private");
        }
        for url in [
            "https://hub.example.com",
            "http://8.8.8.8",
            "http://172.32.0.1",
            "http://172.15.0.1",
            "http://192.169.0.1",
            "http://11.0.0.1",
            "http://[2001:db8::1]",
            "http://[fe00::1]",
            "https://localhost.example.com",
            "https://notlocal",
            "https://evil.com/@127.0.0.1",
            "",
        ] {
            assert!(!is_private_hub(url), "{url} should not count as private");
        }
    }

    #[test]
    fn short_codes_warn_unless_the_hub_is_local_or_private() {
        assert!(short_code_warning("http://127.0.0.1:8080").is_none());
        assert!(short_code_warning("http://192.168.1.5").is_none());
        let w = short_code_warning("https://hub.example.com").unwrap();
        assert!(w.contains("only suitable for a hub you run yourself") && w.contains("hub.example.com"), "{w}");
    }

    #[test]
    fn path_arguments_become_absolute_only_when_relative() {
        let abs = if cfg!(windows) { r"C:\abs\x" } else { "/abs/x" };
        assert_eq!(absolute_path_arg(abs).unwrap(), abs);
        assert_eq!(absolute_path_arg("~").unwrap(), "~");
        assert_eq!(absolute_path_arg("~/work/x").unwrap(), "~/work/x");
        let cwd = std::env::current_dir().unwrap();
        assert_eq!(absolute_path_arg("proj").unwrap(), cwd.join("proj").to_string_lossy());
        assert_eq!(absolute_path_arg("./a/./b").unwrap(), cwd.join("a").join("b").to_string_lossy());
        // `~user` 不是 `~/…`：当相对路径处理，由 daemon 判为 invalid 之前先变成绝对路径（不会被误展开）
        assert!(std::path::Path::new(&absolute_path_arg("~user/x").unwrap()).is_absolute());
    }

    #[test]
    fn browse_output_marks_projects_git_and_unlinkable_entries() {
        let entry = |name: &str, git: bool, project: Option<&str>, linkable: bool| BrowseEntry {
            name: name.into(),
            path: format!("/m/{name}"),
            git,
            project: project.map(str::to_string),
            linkable,
            blocked: None,
        };
        let r = WorkspaceBrowseResult {
            path: "/m".into(),
            parent: Some("/".into()),
            roots: vec!["/m".into()],
            linkable: true,
            project: None,
            blocked: None,
            entries: vec![
                entry("app", true, Some("app"), false),
                entry("data", false, None, false),
                entry("free", true, None, true),
                BrowseEntry { blocked: Some(LinkBlock::Hidden), ..entry(".cache", false, None, false) },
                BrowseEntry { blocked: Some(LinkBlock::Sensitive), ..entry("Library", false, None, false) },
            ],
            truncated: true,
        };
        let out = render_browse(&r);
        assert!(out.starts_with("/m  (linkable)\nparent: /\n"), "{out}");
        assert!(out.contains("app") && out.contains("git") && out.contains("project app"), "{out}");
        assert!(out.contains("data") && out.contains("not linkable"), "{out}");
        assert!(out.contains("hidden directory (list it in workspace.link_roots to allow)"), "{out}");
        assert!(out.contains("protected system or credential directory, or one that contains them"), "{out}");
        assert!(out.contains("truncated") && out.contains("anycon projects link"), "{out}");
        // 当前目录不能关联时说明原因；目录名和路径里的控制字符显示成转义
        let blocked = WorkspaceBrowseResult {
            linkable: false,
            blocked: Some(LinkBlock::DataDir),
            path: "/m/\x1b]52;c;ZXZpbA==\x07x".into(),
            entries: vec![entry("evil\x1b[2Kdir\n.git", false, None, true)],
            ..r.clone()
        };
        let out = render_browse(&blocked);
        assert!(out.contains("not linkable: anycon data directory"), "{out}");
        assert!(!out.contains('\x1b') && !out.contains('\x07'), "{out:?}");
        assert!(out.contains("\\x1b]52;c;ZXZpbA==\\x07x") && out.contains("evil\\x1b[2Kdir\\n.git"), "{out}");
        assert_eq!(out.lines().count(), 5, "{out}");
        let empty = WorkspaceBrowseResult { entries: vec![], truncated: false, parent: None, ..r.clone() };
        assert!(render_browse(&empty).contains("(no sub-directories)"));
        let proj = WorkspaceBrowseResult { project: Some("p".into()), ..empty };
        assert!(render_browse(&proj).starts_with("/m  (already project p)"));
    }
    fn project(kind: ProjectKind, path: &str, root: Option<&str>, missing: bool) -> Project {
        Project {
            name: "p".into(),
            path: path.into(),
            root: root.map(Into::into),
            git: None,
            modified_at_ms: 0,
            active_sessions: 0,
            kind,
            missing,
            git_pending: false,
        }
    }

    #[test]
    fn the_location_column_names_a_projects_root_only_when_it_is_not_the_primary_one() {
        let primary = "/home/me/anycon";
        // 主根下的项目、老 daemon 没给 root 的项目：留空
        assert_eq!(
            project_location(&project(ProjectKind::Folder, "/home/me/anycon/a", Some(primary), false), primary),
            ""
        );
        assert_eq!(project_location(&project(ProjectKind::Folder, "/home/me/anycon/a", None, false), primary), "");
        // 额外根下的项目：标出根
        assert_eq!(
            project_location(&project(ProjectKind::Folder, "/mnt/ext/b", Some("/mnt/ext"), false), primary),
            "root: /mnt/ext"
        );
        // 关联项目照旧
        assert_eq!(project_location(&project(ProjectKind::Linked, "/x/c", None, false), primary), "linked: /x/c");
        assert_eq!(
            project_location(&project(ProjectKind::Linked, "/x/c", None, true), primary),
            "linked: /x/c (missing)"
        );
    }
}
