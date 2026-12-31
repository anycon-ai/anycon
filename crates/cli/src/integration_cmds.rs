//! 平台插件的本机安装、连接管理及配对客户端收件操作。

use std::{
    fs::File,
    io::{self, IsTerminal, Read},
    path::{Component, Path, PathBuf},
};

use anycon_daemon::rpc::local_methods as local;
use anycon_protocol::{integration::*, methods, Todo};
use clap::{Args, Subcommand, ValueEnum};
use serde::Serialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

use crate::{
    commands::{refuse_inside_agent_session, App},
    conn::Conn,
    error::{CliError, Result},
    output::visible,
    passwd,
};

const MESSAGE_TEXT_MAX_BYTES: u64 = 8192;

#[derive(Subcommand, Debug)]
pub enum PluginCmd {
    /// List the installed plugins
    List,
    /// Read a local package manifest and executable digest without running it
    Inspect { directory: PathBuf },
    /// Install a trusted, local platform plugin package
    Install {
        directory: PathBuf,
        /// Confirm installation for a package whose author you trust
        #[arg(long)]
        yes: bool,
    },
    /// Remove a plugin after revoking all its connections
    Uninstall {
        id: String,
        /// Confirm removing the installed package
        #[arg(long)]
        yes: bool,
    },
}

#[derive(Subcommand, Debug)]
pub enum IntegrationCmd {
    /// Show connections, callback addresses, rules and delivery results
    Status,
    /// Create or replace the settings for one connection on this machine
    Configure(ConfigureArgs),
    /// Pause an integration connection
    Pause { id: String },
    /// Resume an integration connection
    Resume { id: String },
    /// Revoke a connection and permanently remove its local credentials and pending data
    Revoke {
        id: String,
        #[arg(long)]
        yes: bool,
    },
    /// Forget this node's registration for an unreachable public callback and pause the connection
    ForgetEndpoint { id: String },
    /// Choose or disable a connection's hub callback mode
    Reception {
        id: String,
        #[arg(value_enum)]
        mode: ReceptionMode,
        /// Permanently remove queued events when disabling hosted reception
        #[arg(long)]
        discard_queued: bool,
    },
    /// Add or update a rule on this machine
    Rule(RuleArgs),
    /// Delete a rule on this machine
    RuleDelete { id: String },
    /// List incoming platform tasks and their sources
    Inbox {
        /// Maximum number of items to list on this page
        #[arg(long)]
        limit: Option<u32>,
        /// Continue from the cursor returned by the previous page
        #[arg(long)]
        cursor: Option<String>,
        /// Show only tasks that have not been added to the to-do list
        #[arg(long)]
        pending_only: bool,
    },
    /// Review an incoming task and add it to your to-do list
    Accept {
        id: String,
        #[arg(long)]
        title: String,
        /// Description of the to-do. Defaults to the incoming message text; pass an empty string to leave it empty
        #[arg(long)]
        description: Option<String>,
        #[arg(long)]
        project: Option<String>,
    },
    /// Dismiss an incoming platform task
    Ignore { id: String },
    /// Queue a reply to the original platform message after reviewing the recipient and text
    Reply(MessageArgs),
    /// Queue text for the configured target of a local connection
    Send {
        #[command(flatten)]
        message: MessageArgs,
        /// A target field declared by the platform, as KEY=VALUE
        #[arg(long, value_name = "KEY=VALUE")]
        target: Vec<String>,
    },
}

#[derive(Clone, Copy, Debug, ValueEnum)]
pub enum ReceptionMode {
    /// Independent receiver that can read and retain webhooks for up to 48 hours
    Hosted,
    /// Online TLS passthrough to the node, without offline storage
    Passthrough,
    /// Disable the hub callback and use the node's local handler
    Local,
}

#[derive(Debug, Args)]
pub struct ConfigureArgs {
    plugin_id: String,
    /// Replace the settings of this connection ID
    #[arg(long)]
    id: Option<String>,
    #[arg(long)]
    label: String,
    /// One capability from the installed manifest, for example receive.http
    #[arg(long, required = true, value_name = "CAPABILITY")]
    capability: Vec<String>,
    /// A non-secret connection field, as KEY=VALUE
    #[arg(long, value_name = "KEY=VALUE")]
    field: Vec<String>,
    /// Read a JSON object of named credentials from standard input
    #[arg(long)]
    secrets_stdin: bool,
    /// Read a named credential from a local file, as KEY=PATH
    #[arg(long, value_name = "KEY=PATH")]
    secret_file: Vec<String>,
    /// Leave the connection paused
    #[arg(long)]
    paused: bool,
}

#[derive(Debug, Args)]
pub struct RuleArgs {
    /// Event from the source plugin manifest or a notice.* event on this node
    event: String,
    /// Accept matching items for review or send a fixed status message
    #[arg(value_enum)]
    action: RuleAction,
    #[arg(long)]
    id: Option<String>,
    /// Connection ID for platform events
    #[arg(long)]
    source: Option<String>,
    /// An exact-match filter, as KEY=VALUE
    #[arg(long, value_name = "KEY=VALUE")]
    filter: Vec<String>,
    /// Destination connection ID for a send rule
    #[arg(long)]
    target_connection: Option<String>,
    /// A destination field, as KEY=VALUE
    #[arg(long, value_name = "KEY=VALUE")]
    target: Vec<String>,
    /// The public source label to include with status messages
    #[arg(long)]
    source_label: Option<String>,
}

#[derive(Clone, Copy, Debug, ValueEnum)]
enum RuleAction {
    Inbox,
    Send,
}

#[derive(Debug, Args)]
pub struct MessageArgs {
    id: String,
    /// The exact text to send
    #[arg(long, conflicts_with = "text_file", required_unless_present = "text_file")]
    text: Option<String>,
    /// Read the exact text from a local file
    #[arg(long, value_name = "PATH")]
    text_file: Option<PathBuf>,
    /// Repeat a request with the same ID to prevent duplicate delivery
    #[arg(long)]
    request_id: Option<String>,
    /// Confirm sending the specified text
    #[arg(long)]
    yes: bool,
}

#[derive(Serialize)]
struct PluginInspection {
    manifest: IntegrationPluginManifest,
    sha256: String,
    manifest_sha256: String,
}

fn inspect(directory: &Path) -> Result<PluginInspection> {
    let directory = directory.canonicalize()?;
    let manifest_path = directory.join("plugin.toml");
    if !manifest_path.symlink_metadata()?.is_file() {
        return Err(CliError::usage("the plugin manifest must be a regular file"));
    }
    let raw = read_limited(File::open(manifest_path)?, 64 * 1024)?;
    let manifest: IntegrationPluginManifest =
        toml_edit::de::from_str(&raw).map_err(|_| CliError::usage("invalid integration plugin manifest"))?;
    let entry = Path::new(&manifest.entry);
    if entry.as_os_str().is_empty() || !entry.components().all(|c| matches!(c, Component::Normal(_))) {
        return Err(CliError::usage("the plugin entry must be a relative path inside the package"));
    }
    let mut path = directory;
    for component in entry.components() {
        path.push(component);
        if path.symlink_metadata()?.is_symlink() {
            return Err(CliError::usage("the plugin executable path cannot use symbolic links"));
        }
    }
    if !path.is_file() {
        return Err(CliError::usage("the plugin entry must be a file inside the package"));
    }
    let mut file = File::open(path)?.take(INTEGRATION_PLUGIN_BINARY_MAX + 1);
    let mut hasher = Sha256::new();
    let mut buffer = [0; 32 * 1024];
    loop {
        let size = file.read(&mut buffer)?;
        if size == 0 {
            break;
        }
        hasher.update(&buffer[..size]);
    }
    if file.limit() == 0 {
        return Err(CliError::usage("the plugin executable exceeds the package size limit"));
    }
    Ok(PluginInspection {
        manifest,
        sha256: hex::encode(hasher.finalize()),
        manifest_sha256: hex::encode(Sha256::digest(raw.as_bytes())),
    })
}

fn print_package(package: &PluginInspection, print: impl Fn(&str)) {
    let manifest = &package.manifest;
    print(&format!("{} v{} ({})", visible(&manifest.id), visible(&manifest.version), visible(&manifest.entry)));
    if manifest.runtime == Some(IntegrationRuntime::Node) {
        print("Runs on Node.js 22 or later from this machine (the digest covers only the plugin file)");
    }
    print(&format!("Executable SHA-256 {}", package.sha256));
    print(&format!("Manifest SHA-256 {}", package.manifest_sha256));
    for capability in &manifest.capabilities {
        print(&format!("  Capability {}", enum_name(capability)));
    }
    for (key, scopes) in &manifest.secrets {
        let scopes: Vec<_> = scopes.iter().map(enum_name).collect();
        print(&format!("  Credential {} ({})", visible(key), scopes.join(", ")));
    }
    for field in &manifest.fields {
        let label = field.label.get("en").unwrap_or(&field.key);
        print(&format!(
            "  Field {} · {}{}",
            visible(&field.key),
            visible(label),
            if field.required { " (required)" } else { "" }
        ));
    }
    for event in &manifest.events {
        let label = event.label.get("en").unwrap_or(&event.name);
        print(&format!(
            "  Event {} · {} [{}]",
            visible(&event.name),
            visible(label),
            visible(&event.filters.join(", "))
        ));
    }
}

pub async fn plugin(app: &App, cmd: PluginCmd) -> Result<u8> {
    match cmd {
        PluginCmd::List => {
            let result = status(&machine_conn(app).await?).await?;
            emit(app, &result.plugins, || {
                for p in &result.plugins {
                    println!("{} v{}", visible(&p.id), visible(&p.version));
                }
            });
        }
        PluginCmd::Inspect { directory } => {
            let package = inspect(&directory)?;
            emit(app, &package, || print_package(&package, |line| println!("{line}")));
        }
        PluginCmd::Install { directory, yes } => {
            refuse_inside_agent_session("plugin install")?;
            let conn = machine_conn(app).await?;
            let package = inspect(&directory)?;
            print_package(&package, |line| eprintln!("{line}"));
            eprintln!("The installed plugin runs with this node user's system permissions.");
            confirm(yes, "Install this plugin package?")?;
            let path = directory
                .canonicalize()?
                .into_os_string()
                .into_string()
                .map_err(|_| CliError::usage("the plugin package path must be UTF-8"))?;
            let result: IntegrationPluginManifest = conn
                .call(
                    local::INTEGRATION_INSTALL,
                    IntegrationInstallParams {
                        path,
                        expected_sha256: Some(package.sha256),
                        expected_manifest_sha256: Some(package.manifest_sha256),
                    },
                )
                .await?;
            emit(app, &result, || println!("Installed {} v{}", visible(&result.id), visible(&result.version)));
        }
        PluginCmd::Uninstall { id, yes } => {
            refuse_inside_agent_session("plugin uninstall")?;
            let conn = machine_conn(app).await?;
            let state = status(&conn).await?;
            if state.connections.iter().any(|connection| connection.plugin_id == id) {
                return Err(CliError::usage("revoke this plugin's connections before uninstalling it"));
            }
            if !state.plugins.iter().any(|plugin| plugin.id == id) {
                return Err(CliError::usage("no installed plugin matches this ID"));
            }
            eprintln!("Remove the local package for {}.", visible(&id));
            confirm(yes, "Uninstall this plugin?")?;
            let result: serde_json::Value = conn.call(local::INTEGRATION_UNINSTALL, IntegrationIdParams { id }).await?;
            emit(app, &result, || println!("Plugin uninstalled."));
        }
    }
    Ok(0)
}

async fn machine_conn(app: &App) -> Result<Conn> {
    if app.node.is_some() || app.hub.is_some() {
        return Err(CliError::usage("run this command on the node itself without --node or --hub"));
    }
    app.local_conn().await
}

fn enum_name(value: &impl Serialize) -> String {
    serde_json::to_value(value).ok().and_then(|v| v.as_str().map(str::to_owned)).unwrap_or_default()
}

fn emit(app: &App, value: &impl Serialize, human: impl FnOnce()) {
    if app.json() {
        app.out.json_line(value);
    } else {
        human();
    }
}

fn confirm(yes: bool, question: &str) -> Result<()> {
    if yes || (io::stdin().is_terminal() && passwd::confirm(question)) {
        Ok(())
    } else {
        Err(CliError::denied("cancelled", "confirmation declined"))
    }
}

fn read_limited(input: impl Read, max: u64) -> Result<Zeroizing<String>> {
    let mut data = Zeroizing::new(Vec::new());
    input.take(max + 1).read_to_end(&mut data)?;
    if data.len() as u64 > max {
        return Err(CliError::usage(format!("input exceeds the {max}-byte limit")));
    }
    let text = std::str::from_utf8(&data).map_err(|_| CliError::usage("input must be UTF-8"))?;
    Ok(Zeroizing::new(text.to_owned()))
}

fn key_value(pair: &str) -> Result<(&str, &str)> {
    pair.split_once('=').filter(|(key, _)| !key.is_empty()).ok_or_else(|| CliError::usage("expected KEY=VALUE"))
}

fn field_map(pairs: &[String]) -> Result<IntegrationFields> {
    let mut fields = IntegrationFields::new();
    for pair in pairs {
        let (key, value) = key_value(pair)?;
        if fields.insert(key.into(), value.into()).is_some() {
            return Err(CliError::usage("a field was provided more than once"));
        }
    }
    Ok(fields)
}

async fn status(conn: &Conn) -> Result<IntegrationStatus> {
    conn.call(methods::INTEGRATION_STATUS, json!({})).await
}

async fn existing_rule_source(conn: &Conn, id: Option<&str>) -> Option<String> {
    let id = id?;
    rule_status(conn).await?.rules.into_iter().find(|rule| rule.id == id)?.source_connection_id
}

async fn rule_status(conn: &Conn) -> Option<IntegrationStatus> {
    tokio::time::timeout(std::time::Duration::from_secs(2), status(conn)).await.ok()?.ok()
}

async fn warn_rule_sync(conn: &Conn, sources: [Option<&str>; 2]) {
    if sources.iter().all(Option::is_none) {
        return;
    }
    if let Some(state) = rule_status(conn).await {
        for connection in state.connections {
            if connection.hosted_authorization_pending && sources.contains(&Some(connection.id.as_str())) {
                eprintln!("Rule change saved on this node. The hosted receiver for {} has not confirmed the new authorization. Callbacks arriving before synchronization may be skipped.", visible(&connection.label));
            }
        }
    }
}

async fn configure(app: &App, args: ConfigureArgs) -> Result<()> {
    let conn = machine_conn(app).await?;
    let installed = status(&conn).await?;
    let manifest = installed
        .plugins
        .iter()
        .find(|p| p.id == args.plugin_id)
        .ok_or_else(|| CliError::usage("install this platform plugin before configuring it"))?;
    let capabilities: Vec<IntegrationCapability> = args
        .capability
        .iter()
        .map(|name| serde_json::from_value(json!(name)).map_err(|_| CliError::usage("unknown integration capability")))
        .collect::<Result<_>>()?;
    if capabilities.iter().any(|c| !manifest.capabilities.contains(c)) {
        return Err(CliError::usage("the plugin does not declare one of these capabilities"));
    }
    let config = field_map(&args.field)?;
    if config.keys().any(|key| !manifest.fields.iter().any(|field| &field.key == key)) {
        return Err(CliError::usage("unknown connection field; pass credentials through stdin or a credential file"));
    }
    let required: Vec<_> = manifest
        .secrets
        .iter()
        .filter(|(_, scopes)| scopes.iter().any(|capability| capabilities.contains(capability)))
        .map(|(key, _)| key)
        .collect();
    let mut secrets: IntegrationFields = if args.secrets_stdin {
        if io::stdin().is_terminal() {
            return Err(CliError::usage("pipe credential JSON into --secrets-stdin"));
        }
        let data = read_limited(io::stdin().lock(), 64 * 1024)?;
        serde_json::from_str(&data).map_err(|_| CliError::usage("invalid credential JSON"))?
    } else {
        IntegrationFields::new()
    };
    for item in &args.secret_file {
        let (key, path) = key_value(item)?;
        let data = read_limited(File::open(path)?, 16 * 1024)?;
        if secrets.insert(key.to_owned(), data.trim_end_matches(['\r', '\n']).to_owned()).is_some() {
            return Err(CliError::usage("a credential was provided more than once"));
        }
    }
    if secrets.keys().any(|key| !required.contains(&key)) {
        return Err(CliError::usage("a credential does not apply to an enabled capability"));
    }
    for key in required {
        if secrets.contains_key(key) {
            continue;
        }
        if !io::stdin().is_terminal() {
            return Err(CliError::usage(format!("provide {} with --secrets-stdin or --secret-file", visible(key))));
        }
        let value = passwd::read_secret(&format!("{}: ", visible(key)))?;
        secrets.insert(key.clone(), value.to_string());
    }
    let result: IntegrationConnection = conn
        .call(
            local::INTEGRATION_CONNECTION_PUT,
            IntegrationConnectionPutParams {
                id: args.id,
                plugin_id: args.plugin_id,
                label: args.label,
                capabilities,
                config,
                secrets,
                enabled: !args.paused,
            },
        )
        .await?;
    emit(app, &result, || print_connection(&result));
    Ok(())
}

fn print_connection(connection: &IntegrationConnection) {
    println!(
        "{} · {} · {} · {} · plugin {}",
        visible(&connection.id),
        visible(&connection.label),
        visible(&connection.plugin_id),
        enum_name(&connection.mode),
        enum_name(&connection.condition)
    );
    if connection.outbound_paused {
        print_outbound_pause(connection);
    }
    if let Some(path) = &connection.callback_path {
        println!("  Callback {}", visible(path));
    }
    if let Some(hosted) = &connection.hosted {
        println!(
            "  {} ({}) · up to {} hours",
            visible(&hosted.operator),
            visible(&hosted.origin),
            hosted.retention_ms / 3_600_000
        );
    }
    if connection.hosted_draining {
        println!("  Intake stopped. The node is retrieving queued events.");
    }
    if connection.hosted_authorization_pending {
        println!("  Rule changes are saved on this node. The hosted receiver has not confirmed the new authorization. Callbacks arriving before synchronization may be skipped.");
    }
    if let Some(status) = &connection.hosted_status {
        let now = anycon_daemon::util::now_ms();
        let stale = connection.hosted_status_at_ms.is_none_or(|at| now.saturating_sub(at) > 60_000);
        if stale {
            println!("  Hosted receiver metrics may be out of date.");
        } else {
            if status.oldest_expiry_ms.is_some_and(|at| at.saturating_sub(now) <= 2 * 60 * 60 * 1000) {
                println!("  Queued events can expire within two hours.");
            }
            if connection.hosted.as_ref().is_some_and(|terms| {
                near_limit(status.queued_events, terms.max_events) || near_limit(status.queued_bytes, terms.max_bytes)
            }) {
                println!("  The receiver is close to its queue limit and may reject new events soon.");
            }
        }
        println!(
            "  {} queued events, {} bytes · {} rejected · {} expired · {} quarantined",
            status.queued_events,
            status.queued_bytes,
            status.rejected_events,
            status.expired_events,
            status.quarantined_events
        );
        if let Some(at) = status.oldest_expiry_ms {
            println!("  Earliest expiry (Unix ms) {at}");
        }
        if let Some(at) = status.last_ack_ms {
            println!("  Last node acknowledgment (Unix ms) {at}");
        }
        if let Some(at) = connection.hosted_status_at_ms {
            println!("  Last checked (Unix ms) {at}");
        }
    } else if connection.mode == IntegrationMode::Hosted {
        println!("  Receiver queue metrics unavailable.");
    }
    if connection.stale_hosted_events > 0 {
        println!("  {} hosted events arrived under previous authorization", connection.stale_hosted_events);
    }
}

fn near_limit(value: u64, limit: u64) -> bool {
    limit > 0 && value >= limit - limit / 10
}

fn print_outbound_pause(connection: &IntegrationConnection) {
    println!("  The platform rejected the outbound credentials. Sending and replies are paused.");
    if connection.enabled
        && !connection.hosted_draining
        && connection.capabilities.iter().any(|cap| {
            matches!(
                cap,
                IntegrationCapability::ReceiveHttp
                    | IntegrationCapability::ReceivePoll
                    | IntegrationCapability::ReceiveStream
            )
        })
    {
        println!("  Inbound reception remains enabled.");
    }
    let id = visible(&connection.id);
    println!("  Restore the platform authorization, then run anycon integration resume {id} on the node.");
    if connection.mode != IntegrationMode::Local {
        println!("  To replace credentials, first run anycon integration reception {id} local.");
        if connection.mode == IntegrationMode::Hosted {
            println!("  Let the hosted queue drain before reconfiguring the connection.");
        }
    }
    println!(
        "  Use anycon integration configure {} --id {id} to reconfigure the connection.",
        visible(&connection.plugin_id)
    );
}

fn print_status(result: &IntegrationStatus) {
    if result.connections.is_empty() {
        println!("No connections. Use anycon plugin list and anycon integration configure.");
    }
    for connection in &result.connections {
        print_connection(connection);
    }
    if result
        .connections
        .iter()
        .any(|c| c.mode == IntegrationMode::Local && c.capabilities.contains(&IntegrationCapability::ReceiveHttp))
    {
        if !result.local_listener_configured {
            println!(
                "Local HTTP listener has not been configured. Set integration_listen or choose a hub reception mode."
            );
        } else if !result.local_listener_ready {
            println!("Local HTTP listener is unavailable. Check the integration_listen address and node logs.");
        } else {
            println!("Local HTTP listener is ready.");
        }
    }
    for rule in &result.rules {
        println!("Rule {} · {} · {}", visible(&rule.id), visible(&rule.event), enum_name(&rule.action));
    }
    for delivery in &result.deliveries {
        println!(
            "Delivery {} · {} · {} · {} attempts",
            visible(&delivery.id),
            visible(&delivery.connection_id),
            enum_name(&delivery.state),
            delivery.attempts
        );
    }
    if result.dropped_notices > 0 {
        println!("Dropped automatic messages: {}", result.dropped_notices);
    }
}

async fn reception(app: &App, id: String, mode: ReceptionMode, discard_queued: bool) -> Result<()> {
    let conn = machine_conn(app).await?;
    let current = status(&conn)
        .await?
        .connections
        .into_iter()
        .find(|c| c.id == id)
        .ok_or_else(|| CliError::usage("unknown integration connection"))?;
    if discard_queued && (!matches!(mode, ReceptionMode::Local) || current.mode != IntegrationMode::Hosted) {
        return Err(CliError::usage("--discard-queued applies when disabling an existing hosted callback"));
    }
    let result: IntegrationConnection = match mode {
        ReceptionMode::Hosted => {
            if current.mode == IntegrationMode::Passthrough {
                return Err(CliError::usage(
                    "disable the existing passthrough callback before enabling hosted reception",
                ));
            }
            let preview: IntegrationHostedPreview =
                conn.call(local::INTEGRATION_HOSTED_PREVIEW, IntegrationIdParams { id: id.clone() }).await?;
            if preview.notice_version != 1 {
                return Err(CliError::usage("this CLI cannot show the receiver's current authorization terms"));
            }
            hosted_notice(&current, &preview);
            confirm(false, "Trust this operator and enable hosted reception for this connection?")?;
            conn.call(
                local::INTEGRATION_HOSTED_ENABLE,
                IntegrationHostedEnableParams { id, confirmation: preview.confirmation },
            )
            .await?
        }
        ReceptionMode::Passthrough => {
            if current.mode == IntegrationMode::Hosted {
                return Err(CliError::usage(
                    "disable hosted reception and let queued events drain before enabling passthrough",
                ));
            }
            let preview: IntegrationPassthroughPreview =
                conn.call(local::INTEGRATION_PASSTHROUGH_PREVIEW, IntegrationIdParams { id: id.clone() }).await?;
            eprintln!(
                "{} ({}) forwards incoming TLS connections to this node for {}.",
                visible(&preview.operator),
                visible(&preview.origin),
                visible(&current.label)
            );
            eprintln!("The relay can see source IP addresses, domain names, connection times and traffic volumes. Trust the operator that controls the domain and certificates.");
            eprintln!("Only an online node with working TLS can receive webhooks. Offline deliveries are never queued and may be lost.");
            if current.plugin_id == "github" {
                eprintln!("GitHub does not automatically retry failed deliveries. You can redeliver them from GitHub.");
            }
            eprintln!("Update the callback address on the platform when the new endpoint is ready.");
            confirm(false, "Enable online TLS passthrough for this connection?")?;
            conn.call(
                local::INTEGRATION_PASSTHROUGH_ENABLE,
                IntegrationHostedEnableParams { id, confirmation: preview.confirmation },
            )
            .await?
        }
        ReceptionMode::Local => {
            match current.mode {
                IntegrationMode::Hosted => {
                    eprintln!("The receiver will stop taking new callbacks. Update the platform callback and rotate the inbound credentials after the queue is closed.");
                    if !discard_queued {
                        eprintln!("The node will retrieve queued events before closing the hosted callback. Accepted callbacks may still trigger matching rules.");
                    }
                    confirm(false, "Stop hosted reception for this connection?")?;
                    if discard_queued {
                        confirm(false, "Permanently remove all queued events without retrieving them?")?;
                    }
                    conn.call(
                        local::INTEGRATION_HOSTED_DISABLE,
                        IntegrationHostedDisableParams { id, purge: discard_queued },
                    )
                    .await?
                }
                IntegrationMode::Passthrough => {
                    eprintln!("The online passthrough address will stop accepting requests. Update the callback on the platform.");
                    confirm(false, "Disable online TLS passthrough for this connection?")?;
                    conn.call(local::INTEGRATION_PASSTHROUGH_DISABLE, IntegrationIdParams { id }).await?
                }
                IntegrationMode::Local => return Ok(()),
            }
        }
    };
    emit(app, &result, || print_connection(&result));
    Ok(())
}

async fn forget_endpoint(app: &App, id: String) -> Result<()> {
    let conn = machine_conn(app).await?;
    let connection = status(&conn)
        .await?
        .connections
        .into_iter()
        .find(|connection| connection.id == id)
        .ok_or_else(|| CliError::usage("unknown integration connection"))?;
    if connection.mode == IntegrationMode::Local {
        return Err(CliError::usage("this connection has no public callback to forget"));
    }
    eprintln!("Forget this node's public callback registration for {}.", visible(&connection.label));
    if let Some(hosted) = connection.hosted {
        eprintln!("The last known receiver was {} ({}).", visible(&hosted.operator), visible(&hosted.origin));
    }
    eprintln!(
        "Prefer anycon integration reception {} local when the old service is reachable so it can stop accepting callbacks and the node can retrieve queued events.",
        visible(&id)
    );
    eprintln!("Forgetting clears this node's route and key, invalidates the callback locally, and pauses the connection. Remote revocation and retrieval of queued events require access to the old service.");
    eprintln!("The old service may retain the verification credentials and continue receiving callbacks. Disable the platform subscription, rotate its credentials, and revoke the endpoint through the old hub or its operator. Reconfigure the connection before resuming it.");
    confirm(false, "Forget only the local callback registration and key?")?;
    confirm(false, "Confirm the old service may still receive callbacks after the node forgets it?")?;
    let result: IntegrationConnection =
        conn.call(local::INTEGRATION_FORGET_ENDPOINT, IntegrationIdParams { id }).await?;
    emit(app, &result, || print_connection(&result));
    Ok(())
}

fn hosted_notice(connection: &IntegrationConnection, preview: &IntegrationHostedPreview) {
    eprintln!("The receiver can read your webhooks for {}.", visible(&connection.label));
    eprintln!("{} ({}) terminates HTTPS even while this node is online and can read all headers and complete payloads, including events your node ignores.",
        visible(&preview.operator), visible(&preview.origin));
    eprintln!("The receiver will hold the inbound credentials {}. Anyone with those credentials may be able to forge callbacks.",
        visible(&preview.credentials.join(", ")));
    eprintln!("The receiver configuration retains these credentials for as long as hosted reception is active.");
    match preview.verifier.as_str() {
        "github.hmac.v1" => eprintln!("Payloads can contain private repository data and comments. GitHub does not automatically retry failed deliveries."),
        "feishu.events.v1" => eprintln!("The Encrypt Key can decrypt app events. The Verification Token verifies this app's URL challenge and events."),
        "telegram.token.v1" => eprintln!("Payloads can include private and group messages. The receiver gets the webhook-only secret_token."),
        _ => {}
    }
    eprintln!("Envelopes are encrypted after receipt and removed from the queue after node acknowledgment or after up to {} hours.",
        preview.retention_ms / 3_600_000);
    eprintln!("At the queue limit of {} events or {} bytes, new events are rejected. Expired or rejected deliveries may be lost. Queued deliveries cannot run tasks or send notifications.",
        preview.max_events, preview.max_bytes);
    eprintln!("Update the callback on the platform once the address is ready.");
}

fn print_inbox_item(item: &IntegrationInboxItem, print: impl Fn(&str)) {
    print(&format!("{} · {} · {}", visible(&item.id), visible(&item.connection_label), visible(&item.event)));
    if let Some(sender) = &item.sender {
        print(&format!("  Sender {}", visible(sender)));
    }
    for (key, value) in &item.source {
        print(&format!("  {} {}", visible(key), visible(value)));
    }
    if let Some(text) = &item.text {
        print(&visible(text));
    }
    if let Some(todo) = &item.todo_id {
        print(&format!("  To-do {}", visible(todo)));
    }
}

fn message_text(args: &MessageArgs) -> Result<String> {
    let text = match (&args.text, &args.text_file) {
        (Some(text), None) => text.to_owned(),
        (None, Some(path)) => read_limited(File::open(path)?, MESSAGE_TEXT_MAX_BYTES)?.to_string(),
        _ => return Err(CliError::usage("provide --text or --text-file")),
    };
    if text.len() as u64 > MESSAGE_TEXT_MAX_BYTES {
        return Err(CliError::usage(format!("message text exceeds the {MESSAGE_TEXT_MAX_BYTES}-byte UTF-8 limit")));
    }
    if text.trim().is_empty() || text.contains('\0') {
        return Err(CliError::usage("provide non-empty message text without NUL characters"));
    }
    Ok(text)
}

fn request_id(args: &MessageArgs) -> String {
    args.request_id.clone().unwrap_or_else(|| uuid::Uuid::new_v4().to_string())
}

fn print_delivery(result: &IntegrationDelivery) {
    println!("{} · {}", visible(&result.id), enum_name(&result.state));
}

pub async fn integration(app: &App, cmd: IntegrationCmd) -> Result<u8> {
    if !matches!(&cmd, IntegrationCmd::Status | IntegrationCmd::Inbox { .. }) {
        refuse_inside_agent_session("integration")?;
    }
    let enable = matches!(&cmd, IntegrationCmd::Resume { .. });
    match cmd {
        IntegrationCmd::Status => {
            let conn = app.conn().await?;
            let value = status(&conn).await?;
            emit(app, &value, || print_status(&value));
        }
        IntegrationCmd::Configure(args) => configure(app, args).await?,
        IntegrationCmd::Pause { id } | IntegrationCmd::Resume { id } => {
            let conn = machine_conn(app).await?;
            let result: IntegrationConnection = conn
                .call(local::INTEGRATION_CONNECTION_SET_ENABLED, IntegrationSetEnabledParams { enabled: enable, id })
                .await?;
            emit(app, &result, || print_connection(&result));
        }
        IntegrationCmd::Revoke { id, yes } => {
            let conn = machine_conn(app).await?;
            eprintln!("Revoking {} permanently removes its credentials and pending data. Update the platform subscription and rotate any shared credentials.", visible(&id));
            confirm(yes, "Revoke this connection?")?;
            let result: serde_json::Value =
                conn.call(local::INTEGRATION_CONNECTION_REVOKE, IntegrationIdParams { id }).await?;
            emit(app, &result, || println!("Connection revoked."));
        }
        IntegrationCmd::ForgetEndpoint { id } => forget_endpoint(app, id).await?,
        IntegrationCmd::Reception { id, mode, discard_queued } => reception(app, id, mode, discard_queued).await?,
        IntegrationCmd::Rule(args) => {
            let conn = machine_conn(app).await?;
            let action = match args.action {
                RuleAction::Inbox => IntegrationAction::Inbox,
                RuleAction::Send => IntegrationAction::Send,
            };
            let target = if args.target_connection.is_some() { Some(field_map(&args.target)?) } else { None };
            if target.is_none() && !args.target.is_empty() {
                return Err(CliError::usage("a target field requires --target-connection"));
            }
            let previous_source = existing_rule_source(&conn, args.id.as_deref()).await;
            let result: IntegrationRule = conn
                .call(
                    local::INTEGRATION_RULE_PUT,
                    IntegrationRulePutParams {
                        id: args.id,
                        source_connection_id: args.source,
                        event: args.event,
                        filters: field_map(&args.filter)?,
                        action,
                        target_connection_id: args.target_connection,
                        target,
                        source_label: args.source_label,
                    },
                )
                .await?;
            emit(app, &result, || println!("Saved rule {}", visible(&result.id)));
            warn_rule_sync(&conn, [previous_source.as_deref(), result.source_connection_id.as_deref()]).await;
        }
        IntegrationCmd::RuleDelete { id } => {
            let conn = machine_conn(app).await?;
            let previous_source = existing_rule_source(&conn, Some(&id)).await;
            let result: serde_json::Value =
                conn.call(local::INTEGRATION_RULE_DELETE, IntegrationIdParams { id }).await?;
            emit(app, &result, || println!("Rule deleted."));
            warn_rule_sync(&conn, [previous_source.as_deref(), None]).await;
        }
        IntegrationCmd::Inbox { limit, cursor, pending_only } => {
            let value: IntegrationInbox = app
                .conn()
                .await?
                .call(
                    methods::INTEGRATION_INBOX,
                    IntegrationInboxParams {
                        id: None,
                        todo_id: None,
                        limit,
                        cursor,
                        pending_only: pending_only.then_some(true),
                    },
                )
                .await?;
            emit(app, &value, || {
                for item in &value.items {
                    print_inbox_item(item, |line| println!("{line}"));
                }
                if value.items.is_empty() {
                    println!("No integration items.");
                }
                if let Some(cursor) = &value.next_cursor {
                    println!(
                        "For the next page, run this command with --cursor {} and the same other options.",
                        visible(cursor)
                    );
                }
            });
        }
        IntegrationCmd::Accept { id, title, description, project } => {
            let todo: Todo = app
                .conn()
                .await?
                .call(methods::INTEGRATION_ACCEPT, IntegrationAcceptParams { id, title, description, project })
                .await?;
            emit(app, &todo, || println!("Created to-do {}", visible(&todo.id)));
        }
        IntegrationCmd::Ignore { id } => {
            let result: serde_json::Value =
                app.conn().await?.call(methods::INTEGRATION_IGNORE, IntegrationIdParams { id }).await?;
            emit(app, &result, || println!("Incoming task ignored."));
        }
        IntegrationCmd::Reply(args) => {
            let text = message_text(&args)?;
            let conn = app.conn().await?;
            let inbox: IntegrationInbox = conn
                .call(
                    methods::INTEGRATION_INBOX,
                    IntegrationInboxParams {
                        id: Some(args.id.clone()),
                        todo_id: None,
                        limit: Some(1),
                        cursor: None,
                        pending_only: None,
                    },
                )
                .await?;
            let item = inbox
                .items
                .iter()
                .find(|item| item.id == args.id && item.can_reply)
                .ok_or_else(|| CliError::usage("could not find a replyable item; see anycon integration inbox"))?;
            print_inbox_item(item, |line| eprintln!("{line}"));
            eprintln!("Reply text\n{}", visible(&text));
            eprintln!("The platform may interpret mentions and format text.");
            confirm(args.yes, "Queue this reply in the original platform conversation?")?;
            let result: IntegrationDelivery = conn
                .call(
                    methods::INTEGRATION_REPLY,
                    IntegrationReplyParams { request_id: request_id(&args), id: args.id, text },
                )
                .await?;
            emit(app, &result, || print_delivery(&result));
        }
        IntegrationCmd::Send { message, target } => {
            let text = message_text(&message)?;
            let conn = machine_conn(app).await?;
            let connection = status(&conn)
                .await?
                .connections
                .into_iter()
                .find(|c| c.id == message.id)
                .ok_or_else(|| CliError::usage("unknown integration connection"))?;
            if connection.outbound_paused {
                return Err(CliError::denied(
                    "outbound_paused",
                    "outbound authorization is paused. See anycon integration status for recovery",
                ));
            }
            let target = field_map(&target)?;
            eprintln!(
                "Recipients in {} ({}) will be able to read this text.",
                visible(&connection.label),
                visible(&connection.id)
            );
            for (key, value) in &target {
                eprintln!("  {} {}", visible(key), visible(value));
            }
            eprintln!("Message text\n{}", visible(&text));
            eprintln!("The platform may interpret mentions and format text.");
            confirm(message.yes, "Queue this message?")?;
            let result: IntegrationDelivery = conn
                .call(
                    local::INTEGRATION_SEND,
                    IntegrationSendParams { request_id: request_id(&message), id: message.id, text, target },
                )
                .await?;
            emit(app, &result, || print_delivery(&result));
        }
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_node_package_says_what_runs_it() {
        let lines = |runtime: &str| {
            let manifest = toml_edit::de::from_str(&format!(
                "id='example'\nversion='1'\nprotocol=1\nentry='plugin.mjs'\ncapabilities=['send.text']\n{runtime}"
            ))
            .unwrap();
            let package = PluginInspection { manifest, sha256: String::new(), manifest_sha256: String::new() };
            let lines = std::cell::RefCell::new(Vec::new());
            print_package(&package, |line| lines.borrow_mut().push(line.to_owned()));
            lines.into_inner()
        };
        assert_eq!(
            lines("runtime='node'")[1],
            "Runs on Node.js 22 or later from this machine (the digest covers only the plugin file)"
        );
        assert!(!lines("").iter().any(|line| line.contains("Node.js")));
    }

    #[test]
    fn message_text_checks_utf8_byte_length_in_arguments_and_files() {
        let max = format!("{}xy", "界".repeat(2730));
        assert_eq!(max.len() as u64, MESSAGE_TEXT_MAX_BYTES);
        let oversized = format!("{max}z");
        let mut args = MessageArgs {
            id: "synthetic".into(),
            text: Some(max.clone()),
            text_file: None,
            request_id: None,
            yes: false,
        };
        assert_eq!(message_text(&args).unwrap(), max);
        args.text = Some(oversized.clone());
        assert!(message_text(&args).unwrap_err().message.contains("8192-byte"));
        let file = tempfile::NamedTempFile::new().unwrap();
        args.text = None;
        args.text_file = Some(file.path().to_owned());
        std::fs::write(file.path(), &max).unwrap();
        assert_eq!(message_text(&args).unwrap(), max);
        std::fs::write(file.path(), &oversized).unwrap();
        assert!(message_text(&args).unwrap_err().message.contains("8192-byte"));
    }
}
