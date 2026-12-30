//! clap 定义：全部子命令（docs/spec/cli.md § 3）。
//!
//! 这里的 `///` 文档注释就是 `--help` 的文字，面向用户，用英文写；其余注释照常用中文。

use clap::{Args, Parser, Subcommand};

#[derive(Parser, Debug)]
#[command(
    name = "anycon",
    version,
    about = "Control your coding agents from anywhere: daemon + CLI in one binary",
    propagate_version = true
)]
pub struct Cli {
    /// Machine-readable output (streaming commands print NDJSON, one event per line)
    #[arg(long, global = true)]
    pub json: bool,
    /// Disable colors (setting NO_COLOR also works)
    #[arg(long, global = true)]
    pub no_color: bool,
    /// Hub URL to use when there is more than one hub
    #[arg(long, global = true, value_name = "URL")]
    pub hub: Option<String>,
    /// Node to use when there are several (name or id prefix)
    #[arg(long, global = true, value_name = "NODE")]
    pub node: Option<String>,
    /// Always use the local daemon's socket (a named pipe on Windows)
    #[arg(long, global = true)]
    pub local: bool,
    /// How long to wait for each request, in seconds
    #[arg(long, global = true, value_name = "SECS", default_value_t = 30)]
    pub timeout: u64,
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Subcommand, Debug)]
pub enum Command {
    /// Generate the config and Noise keys, and create the workspace directory
    ///
    /// In a terminal, it asks for each value not given as a flag, explaining it and suggesting a default (the public
    /// hub, ~/anycon, the hostname), then offers to start the daemon as a service and pair a browser. With all of
    /// --hub, --workspace and --name, with --yes or --json, or without a terminal, it asks nothing
    Init(InitArgs),
    /// Run the daemon in the foreground (leave backgrounding to launchd / systemd / the Windows scheduled task)
    Daemon(DaemonArgs),
    /// Check for or install a verified update on this machine
    Update(UpdateArgs),
    /// Install and manage the user-level service (launchd / systemd user unit / Windows scheduled task)
    #[command(subcommand)]
    Service(ServiceCmd),
    /// Have the daemon start pairing and print a pairing code (`--enroll`: a 6-digit join code for a new device signed
    /// in to the same account)
    Pair(PairArgs),
    /// Node password: lets a new device unlock this node when no paired device is at hand (local socket)
    Passwd(PasswdArgs),
    /// List paired client devices
    Devices,
    /// Revoke a device (name or id prefix)
    Revoke { device: String },
    /// Rename a device
    RenameDevice { device: String, name: String },
    /// Run diagnostic checks one by one
    Doctor,
    /// List local and mirrored agents with their status, models, and permission modes
    Agents(AgentsArgs),
    /// Projects (folders in the workspace)
    Projects(ProjectsArgs),
    /// List sessions
    Ls(LsArgs),
    /// Start a session and send its first message
    New(NewArgs),
    /// Fork a session at the end of its current conversation
    Fork(ForkArgs),
    /// Rewind to just before a user message
    ///
    /// File restore covers edits made with the agent's editing tools, including approved
    /// edits outside the working directory. Shell changes,
    /// Git commits, and pushes remain in place. A failed restore can leave files
    /// partially restored. Use Git to inspect and handle changes in a worktree.
    Rewind(RewindArgs),
    /// List or import an agent's native sessions from a project directory
    #[command(subcommand)]
    Native(NativeCmd),
    /// Send another message to a session
    Send(SendArgs),
    /// Follow a session's event stream (Ctrl+C detaches; it does not cancel)
    Attach(AttachArgs),
    /// Interrupt the session's current turn
    Cancel { session: String },
    /// List permission requests waiting for approval
    Pending,
    /// Approve a permission request
    Approve(ApproveArgs),
    /// Deny a permission request
    Deny(DenyArgs),
    /// Print a session's history
    History(HistoryArgs),
    /// Change a session's title
    Rename { session: String, title: String },
    /// Archive a session (for a session in its own worktree, the worktree is removed by default only if it has no
    /// uncommitted changes)
    Archive(ArchiveArgs),
    /// Unarchive a session (a removed worktree is recreated from its branch)
    Unarchive { session: String },
    /// Delete a session with its history and scratch folder (its worktree is removed by default only if it has no
    /// uncommitted changes)
    Delete(DeleteArgs),
    /// Show a session's changes: against its base (default) or uncommitted only
    Diff(DiffArgs),
    /// Merge new commits from the base into the session's worktree branch
    Sync(SyncArgs),
    /// List the worktrees anycon created, or remove one
    Worktrees(WorktreesArgs),
    /// Full-text search across sessions
    Search(SearchArgs),
    /// Turn a scratch session into a project
    Promote { session: String, project_name: String },
    /// Export session history and attachments to a zip file, for backups or moving to another machine (the local daemon
    /// does the work; the file contains conversation content in plain text, so keep it as private as the data directory)
    Export(ExportArgs),
    /// Import the sessions in a zip file made by `anycon export`; sessions that already exist are skipped, never
    /// overwritten (the local daemon does the work)
    Import(ImportArgs),
    /// Your to-do list on this node: add, list, close, reopen and remove items
    #[command(subcommand)]
    Todo(TodoCmd),
    /// Your standing rules on this node: how you want agents to work. Active rules are added to the system prompt of
    /// the sessions that to-dos are handed to (and of other sessions when the node is set to do so)
    #[command(subcommand)]
    Rule(RuleCmd),
    /// Inspect or install a platform plugin on this machine
    #[command(subcommand)]
    Plugin(crate::integration_cmds::PluginCmd),
    /// Connect platforms, review incoming tasks, and send or reply
    #[command(subcommand)]
    Integration(crate::integration_cmds::IntegrationCmd),
    /// Configure the twin, inspect its decisions and answer its questions
    #[command(subcommand)]
    Twin(TwinCmd),
    /// Manage flow definitions, runs, and gates on a node
    #[command(subcommand)]
    Flow(FlowCmd),
    /// Connect nodes so a project on one node can use agents on another
    ///
    /// A mirror device is the record the node that has the agent keeps for the node that has the project.
    #[command(subcommand)]
    Mirror(MirrorCmd),
    /// Run an MCP server on stdio so other agents can look at and drive this node's sessions through MCP tools
    /// (use `anycon mcp` as the server command in an MCP client's config)
    Mcp(McpArgs),
    #[command(hide = true)]
    WorkspaceMcp,
    /// Show the local audit log
    Audit(AuditArgs),
    /// Read and write config.toml
    #[command(subcommand)]
    Config(ConfigCmd),
    /// Show the daemon's logs
    Logs(LogsArgs),
    /// Show runtime statistics
    Stats,
    /// Show version information
    Version,
    /// Generate shell completions
    Completions { shell: clap_complete::Shell },
    /// Pair this machine's CLI with a daemon as a client device
    Connect(ConnectArgs),
    /// List the nodes this CLI is paired with
    Nodes,
    /// Forget this machine's pairing with a node
    Disconnect { node: String },
}

#[derive(Subcommand, Debug)]
pub enum FlowCmd {
    /// List built-in and saved flows
    Ls,
    /// Show roles, step outline, parallel branches, conflict resolution, and limits on dispatches, sessions and judge calls
    Show { id: String },
    /// Print a flow definition as JSON
    Export { id: String },
    /// Validate a flow JSON file
    Validate { file: std::path::PathBuf },
    /// Draft a flow as JSON without saving it
    ///
    /// Drafting costs one or two judge calls. Review the output before using
    /// `anycon flow save`. The CLI allows at least 16 minutes for a reply, or
    /// longer if you set a larger global --timeout. If the CLI times out, the
    /// node finishes the call and counts it toward the daily limit.
    Draft {
        /// Describe what you want the flow to do
        description: String,
        /// Let the judge use checks defined for this project
        #[arg(long, value_name = "NAME")]
        project: Option<String>,
    },
    /// List checks or manage them on the node's machine
    #[command(subcommand)]
    Check(FlowCheckCmd),
    /// Save a flow JSON file, generating an ID if missing. Parallel definitions require capabilities.flow_parallel
    Save { file: std::path::PathBuf },
    /// Remove a saved flow
    Rm { id: String },
    /// Start a flow run on a to-do
    ///
    /// An agent in an anycon session can run this when the person in that session asked for it: the node accepts it
    /// only while a turn that a person's message started is in progress, and records it as theirs through that
    /// session.
    Run(FlowRunArgs),
    /// List recent flow runs
    Runs {
        /// Filter by to-do ID or unique prefix
        #[arg(long, value_name = "ID")]
        todo: Option<String>,
    },
    /// Show step and parallel part states, worktree paths, merge results, conflicts and recovery commands
    Status {
        run: String,
        /// Include the tail of each check's output
        #[arg(long)]
        verbose: bool,
    },
    /// Pause a running flow before it starts another step
    Pause { run: String },
    /// Cancel an unfinished flow run
    Cancel { run: String },
    /// Resume a paused flow run
    Resume(FlowResumeArgs),
    /// Approve a gate or answer a question. Omit the answer to see the question.
    Approve {
        run: String,
        #[command(flatten)]
        options: FlowApproveOptions,
    },
    /// Stop the run at its waiting gate
    Stop { run: String },
    /// Read or change node-wide flow settings
    Config(FlowConfigArgs),
}

#[derive(Args, Debug)]
pub struct FlowApproveOptions {
    /// JSON list to approve at a review gate (defaults to the gate's draft)
    #[arg(long, value_name = "JSON")]
    pub file: Option<std::path::PathBuf>,
    /// Value to select when the question offers choices
    #[arg(long, value_name = "VALUE")]
    pub choice: Option<String>,
    /// Answer the question in your own words (required when there are no choices)
    #[arg(long, value_name = "ANSWER")]
    pub text: Option<String>,
}

#[derive(Subcommand, Debug)]
pub enum FlowCheckCmd {
    /// List check commands and their time limits on the selected node
    ///
    /// Paired devices can read the full command line. Keep secrets out of it.
    /// Checks run as the daemon's user, outside the agent's permission approvals and sandbox.
    Ls {
        /// Show only checks for this project
        #[arg(long, value_name = "NAME")]
        project: Option<String>,
    },
    /// Define or replace a check on the node's machine
    ///
    /// Checks run directly on the node as the daemon's user, with the daemon's
    /// environment, outside the agent's permission approvals and sandbox.
    /// A check may run code an agent wrote earlier in the same run.
    /// Paired devices can read the command line, so it must not contain secrets.
    ///
    /// The daemon runs the program without a shell. For pipes, invoke a shell explicitly.
    /// For example, `anycon flow check set app lint -- sh -c 'git ls-files | grep -q README'`.
    Set {
        /// Project whose worktree the check runs in
        project: String,
        /// Check name used in flows (1–32 characters from [a-z0-9_-])
        name: String,
        /// Stop each check after this duration (10s to 2h, node default 10m)
        #[arg(long = "time-limit", value_name = "DURATION", value_parser = parse_check_timeout)]
        timeout_ms: Option<u64>,
        /// Program and arguments to run directly in the worktree, without a shell
        #[arg(last = true, required = true, num_args = 1.., value_name = "COMMAND")]
        command: Vec<String>,
    },
    /// Remove a check on the node's machine
    ///
    /// A run that reaches this check after removal will pause until you define it again.
    Rm {
        /// Project the check belongs to
        project: String,
        /// Check name to remove (1–32 characters from [a-z0-9_-])
        name: String,
    },
}

fn parse_check_timeout(value: &str) -> Result<u64, String> {
    use std::time::Duration;

    let duration = anycon_daemon::util::parse_duration(value)?;
    if !(Duration::from_secs(10)..=Duration::from_secs(7200)).contains(&duration) {
        return Err("check time limit must be between 10s and 2h".into());
    }
    Ok(duration.as_millis() as u64)
}

#[derive(Args, Debug)]
pub struct FlowRunArgs {
    /// To-do ID or unique prefix
    pub todo: String,
    /// Flow definition ID
    #[arg(long, value_name = "ID", default_value = anycon_daemon::flows::builtin::PLAN_BUILD_REVIEW_ID)]
    pub flow: String,
    /// Override a role's agent and optionally its model (repeatable)
    ///
    /// For a mirrored agent, use <agent>@<node ID>, <agent>@<unique node name>, or <agent>@<unique node ID prefix>.
    #[arg(long, value_name = "NAME=AGENT[:MODEL]", value_parser = parse_flow_role)]
    pub role: Vec<(String, String, Option<String>)>,
    /// Override a role's permission mode (repeatable)
    #[arg(long, value_name = "NAME=MODE", value_parser = parse_flow_mode)]
    pub mode: Vec<(String, String)>,
    /// Allow a role to push (repeatable)
    #[arg(long, value_name = "NAME", value_parser = parse_flow_role_name)]
    pub allow_push: Vec<String>,
    /// Run a check step on another node instead of this one (repeatable)
    ///
    /// STEP is the ID of a check step in the flow. The node is written as in --role: its full ID, unique name, or unique
    /// ID prefix (see `anycon mirror links`). PROJECT is the project on that node and defaults to the name of the run's
    /// project.
    #[arg(long, value_name = "STEP=NODE[:PROJECT]", value_parser = parse_flow_check)]
    pub check: Vec<(String, String)>,
    /// Project for the run (defaults to the to-do's project)
    #[arg(long, value_name = "NAME")]
    pub project: Option<String>,
    /// Git ref to use as the worktree base
    #[arg(long, value_name = "REF")]
    pub base: Option<String>,
    #[command(flatten)]
    pub limits: FlowLimitArgs,
}

#[derive(Args, Debug)]
pub struct FlowLimitArgs {
    /// Maximum number of agent dispatches for the run
    #[arg(long, value_name = "N")]
    pub max_dispatches: Option<u32>,
    /// Deadline for starting new steps (a UTC date or RFC 3339 time)
    #[arg(long, value_name = "TIME", value_parser = parse_flow_deadline)]
    pub deadline: Option<u64>,
}

#[derive(Debug)]
pub struct FlowResumeArgs(pub FlowResumeOptions);

impl std::ops::Deref for FlowResumeArgs {
    type Target = FlowResumeOptions;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl Args for FlowResumeArgs {
    fn augment_args(cmd: clap::Command) -> clap::Command {
        FlowResumeOptions::augment_args(cmd)
    }

    fn augment_args_for_update(cmd: clap::Command) -> clap::Command {
        FlowResumeOptions::augment_args_for_update(cmd)
    }
}

// clap 的声明式依赖只能要求另一个参数存在，不能要求它等于某个值。
// 在 FromArgMatches 中检查，保证 try_parse_from 也在连接节点之前拒绝错误组合。
impl clap::FromArgMatches for FlowResumeArgs {
    fn from_arg_matches(matches: &clap::ArgMatches) -> Result<Self, clap::Error> {
        Self::checked(FlowResumeOptions::from_arg_matches(matches)?)
    }

    fn update_from_arg_matches(&mut self, matches: &clap::ArgMatches) -> Result<(), clap::Error> {
        self.0.update_from_arg_matches(matches)?;
        Self::validate(&self.0)
    }
}

impl FlowResumeArgs {
    fn checked(args: FlowResumeOptions) -> Result<Self, clap::Error> {
        Self::validate(&args)?;
        Ok(Self(args))
    }

    fn validate(args: &FlowResumeOptions) -> Result<(), clap::Error> {
        if args.merge_role.is_some() && args.merge.as_deref() != Some("agent") {
            return Err(clap::Error::raw(
                clap::error::ErrorKind::ArgumentConflict,
                "--merge-role can only be used with --merge agent",
            ));
        }
        Ok(())
    }
}

#[derive(Args, Debug)]
pub struct FlowResumeOptions {
    pub run: String,
    /// Give a paused loop one more iteration
    #[arg(long, conflicts_with = "proceed")]
    pub again: bool,
    /// Exit a paused loop and continue after it
    #[arg(long)]
    pub proceed: bool,
    /// Resume a merge conflict: agent retries with a role, resolved accepts your staged or already committed merge,
    /// drop discards this part's code changes while keeping its outputs and a saved git reference
    #[arg(long, value_parser = ["agent", "resolved", "drop"], conflicts_with_all = ["again", "proceed"])]
    pub merge: Option<String>,
    /// Role for --merge agent; defaults to resolve.role and is required when the flow has no resolve role
    #[arg(long, value_name = "NAME", requires = "merge", value_parser = parse_flow_role_name)]
    pub merge_role: Option<String>,
    #[command(flatten)]
    pub limits: FlowLimitArgs,
    /// Clear the run's deadline
    #[arg(long, conflicts_with = "deadline")]
    pub no_deadline: bool,
}

#[derive(Args, Debug)]
pub struct FlowConfigArgs {
    /// Pause new runs and new steps across the node
    #[arg(long, conflicts_with = "unpause")]
    pub pause: bool,
    /// Allow new runs and steps again
    #[arg(long)]
    pub unpause: bool,
    /// Maximum dispatches per local day
    #[arg(long, value_name = "N")]
    pub daily_dispatches: Option<u32>,
    /// Maximum simultaneous flow sessions
    #[arg(long, value_name = "N")]
    pub max_sessions: Option<u32>,
}

fn parse_flow_role_name(name: &str) -> Result<String, String> {
    if name.is_empty()
        || name.len() > 32
        || !name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
    {
        return Err("role names must have 1–32 lowercase letters, digits, or underscores".into());
    }
    Ok(name.into())
}

fn parse_flow_mode(value: &str) -> Result<(String, String), String> {
    let (name, mode) = value.split_once('=').filter(|(_, mode)| !mode.trim().is_empty()).ok_or("expected NAME=MODE")?;
    Ok((parse_flow_role_name(name)?, mode.into()))
}

fn parse_flow_role(value: &str) -> Result<(String, String, Option<String>), String> {
    let (name, target) = value.split_once('=').ok_or("expected NAME=AGENT[:MODEL]")?;
    let (agent, model) = target.split_once(':').map_or((target, None), |(agent, model)| (agent, Some(model)));
    if agent.trim().is_empty() || model.is_some_and(|model| model.trim().is_empty()) {
        return Err("expected NAME=AGENT[:MODEL]".into());
    }
    Ok((parse_flow_role_name(name)?, agent.into(), model.map(str::to_string)))
}

// 节点名和项目名都可能含 `:`，这里只切出步骤 id，剩下的部分等读到镜像连接之后再解析。
fn parse_flow_check(value: &str) -> Result<(String, String), String> {
    let (step, target) =
        value.split_once('=').filter(|(_, target)| !target.trim().is_empty()).ok_or("expected STEP=NODE[:PROJECT]")?;
    if parse_flow_role_name(step).is_err() {
        return Err("step IDs must have 1–32 lowercase letters, digits, or underscores".into());
    }
    Ok((step.into(), target.into()))
}

// 项目名可以含 `:`，检查名不能，所以在最后一个 `:` 处切。
fn parse_scope_check(value: &str) -> Result<(String, String), String> {
    let (project, name) =
        value.rsplit_once(':').filter(|(project, _)| !project.is_empty()).ok_or("expected PROJECT:NAME")?;
    if name.is_empty()
        || name.len() > 32
        || !name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
    {
        return Err("check names must have 1–32 lowercase letters, digits, underscores, or hyphens".into());
    }
    Ok((project.into(), name.into()))
}

fn parse_flow_deadline(time: &str) -> Result<u64, String> {
    crate::todo_cmds::parse_time(time, "--deadline").map_err(|err| err.message)
}

#[derive(Subcommand, Debug)]
pub enum TodoCmd {
    /// Change an item's repeat rule (not available inside an anycon agent session)
    Edit(TodoEditArgs),
    /// Choose who handles an item (not available inside an anycon agent session)
    Assign {
        /// To-do id (a prefix is enough)
        id: String,
        /// Handler: me or twin
        #[arg(value_parser=["me", "twin"])]
        handler: String,
    },
    /// Add an item to the node's to-do list. Inside an agent session that anycon started, the item is marked as added by
    /// an agent and waits for you to review it
    Add(TodoAddArgs),
    /// List open items, newest change first
    Ls(TodoLsArgs),
    /// Mark an item done (not available inside an anycon agent session)
    Done {
        /// To-do id (a prefix is enough)
        id: String,
    },
    /// Mark an item dropped, meaning you will not do it (not available inside an anycon agent session)
    Drop {
        /// To-do id (a prefix is enough)
        id: String,
    },
    /// Open a done or dropped item again (not available inside an anycon agent session)
    Reopen {
        /// To-do id (a prefix is enough)
        id: String,
    },
    /// Remove an item for good (not available inside an anycon agent session)
    Rm {
        /// To-do id (a prefix is enough)
        id: String,
    },
    /// Hand an item to an agent: opens a session for it (in a new git worktree when the project allows it), links the
    /// session to the item and keeps the item's state in step with the session.
    ///
    /// An agent in an anycon session can run this when the person in that session asked for it: the node accepts it
    /// only while a turn that a person's message started is in progress, records it as theirs through that session,
    /// and refuses agent modes that skip approvals.
    Run(TodoRunArgs),
    /// Create one copy of a repeating item right now, as if its time had come. The schedule is not changed. Not
    /// available inside an anycon agent session
    RepeatNow {
        /// Id of the repeating item (a prefix is enough)
        id: String,
    },
    /// Show what happened on an item: each dispatch, the report each turn ended with, and state changes (newest first)
    History(TodoHistoryArgs),
    /// Read and write the state a repeating item keeps across its runs: a small key-value table that belongs to the
    /// repeating item (turn it on with `--keep-state`). The agent in each copy's session uses it to remember what
    /// earlier runs already handled. `--todo` takes the repeating item or any of its copies. Inside an anycon agent
    /// session every command except `clear` works
    #[command(subcommand)]
    State(TodoStateCmd),
}

#[derive(Subcommand, Debug)]
pub enum TodoStateCmd {
    /// Read keys from stdin, one per line, and print the ones that are not stored (in the order given, without
    /// duplicates). Empty lines are skipped
    Unseen(TodoStateTarget),
    /// Store a key (replacing its value if it is stored). When the table is full (2000 entries) the entry written
    /// longest ago is dropped
    Set {
        #[command(flatten)]
        target: TodoStateTarget,
        /// The key: one line, at most 200 bytes
        key: String,
        /// The value, at most 1 KiB (empty when left out)
        #[arg(default_value = "")]
        value: String,
    },
    /// Print the value stored for a key; exits with status 1 when the key is not stored
    Get {
        #[command(flatten)]
        target: TodoStateTarget,
        key: String,
    },
    /// List the stored entries, ordered by key
    Ls {
        #[command(flatten)]
        target: TodoStateTarget,
        /// Only keys that start with this
        #[arg(long)]
        prefix: Option<String>,
    },
    /// Remove a key
    Rm {
        #[command(flatten)]
        target: TodoStateTarget,
        key: String,
    },
    /// Remove every entry (not available inside an anycon agent session)
    Clear(TodoStateTarget),
}

#[derive(Args, Debug)]
pub struct TodoStateTarget {
    /// The repeating item or one of its copies (a prefix is enough); both reach the same table
    #[arg(long = "todo", value_name = "ID")]
    pub todo: String,
}

#[derive(Subcommand, Debug)]
pub enum RuleCmd {
    /// Extract proposed rules from a session (not available inside an anycon agent session)
    Extract {
        /// Session id (a unique prefix is enough)
        session: String,
        /// Start extraction and return immediately
        #[arg(long)]
        no_wait: bool,
    },
    /// Show the latest 20 extraction runs and today's call budget
    Runs {
        /// Only show runs for this session (a unique prefix is enough)
        #[arg(long)]
        session: Option<String>,
    },
    /// Add a rule: a sentence or two about how you want agents to work. It takes effect at once. Inside an agent
    /// session that anycon started, the rule is marked as proposed by an agent and does nothing until you confirm it
    Add(RuleAddArgs),
    /// List the rules that are active or waiting for your confirmation
    Ls(RuleLsArgs),
    /// Show one rule in full: its whole text, status, project and where it came from. Look at a rule here before you
    /// confirm it
    Show {
        /// Rule id (a prefix is enough)
        id: String,
    },
    /// Confirm a rule that is waiting for you, so it takes effect; prints its full text (not available inside an anycon
    /// agent session)
    Confirm {
        /// Rule id (a prefix is enough)
        id: String,
    },
    /// Reject a rule: it is kept, so the same suggestion is not made again, but it never takes effect (not available
    /// inside an anycon agent session)
    Reject {
        /// Rule id (a prefix is enough)
        id: String,
    },
    /// Switch a rule off without removing it (not available inside an anycon agent session)
    Disable {
        /// Rule id (a prefix is enough)
        id: String,
    },
    /// Switch a disabled rule on again; prints its full text (not available inside an anycon agent session)
    Enable {
        /// Rule id (a prefix is enough)
        id: String,
    },
    /// Give a stale rule back to agents (a rule goes stale after 60 days without being used); prints its full text (not
    /// available inside an anycon agent session)
    Restore {
        /// Rule id (a prefix is enough)
        id: String,
    },
    /// Remove a rule for good (not available inside an anycon agent session)
    Rm {
        /// Rule id (a prefix is enough)
        id: String,
    },
}

#[derive(Args, Debug)]
pub struct RuleAddArgs {
    /// Mark this rule for group sync; Web copies it to other nodes during sync or alignment
    #[arg(long)]
    pub group: bool,
    /// One or two sentences, at most 600 characters; line breaks are allowed
    pub text: String,
    /// Only apply the rule to sessions of this project (default: every project on this node)
    #[arg(long)]
    pub project: Option<String>,
}

#[derive(Args, Debug)]
pub struct RuleLsArgs {
    /// Include disabled and rejected rules
    #[arg(long)]
    pub all: bool,
}

#[derive(Args, Debug)]
pub struct TodoRunArgs {
    /// To-do id (a prefix is enough)
    pub id: String,
    /// Agent ID from `anycon agents` (defaults to the only ready agent)
    ///
    /// For a mirrored agent, use <agent>@<node ID>, <agent>@<unique node name>, or <agent>@<unique node ID prefix>.
    #[arg(long)]
    pub agent: Option<String>,
    #[arg(long)]
    pub model: Option<String>,
    /// Permission mode from the selected agent's list in `anycon agents` (defaults to that agent's default mode)
    #[arg(long)]
    pub mode: Option<String>,
    /// Project name; defaults to the item's project. When it differs from the item's, the item is moved to it
    #[arg(long)]
    pub project: Option<String>,
    /// Work in the project directory itself instead of a new git worktree. There is no isolation: the agent's changes
    /// land in your working directory
    #[arg(long)]
    pub local: bool,
    /// Let the agent push and open pull requests. By default the session is started with the agent's "no push, no pull
    /// request" option on, and the dispatch is refused for an agent that does not have the option
    #[arg(long)]
    pub allow_push: bool,
    /// Print the first message the agent would get right now (what `run` would send, including earlier reports) and
    /// send nothing: no session is opened and nothing is recorded on the item. Active rules are listed after it
    #[arg(long)]
    pub dry_run: bool,
}

#[derive(Args, Debug)]
pub struct TodoHistoryArgs {
    /// To-do id (a prefix is enough)
    pub id: String,
}

#[derive(Args, Debug)]
pub struct TodoAddArgs {
    /// Let the twin handle this item (not available inside an anycon agent session)
    #[arg(long)]
    pub twin: bool,
    /// One line, at most 200 characters
    pub title: String,
    /// Longer notes in Markdown (at most 16 KiB)
    #[arg(long)]
    pub body: Option<String>,
    /// Project name (not checked against the node's projects)
    #[arg(long)]
    pub project: Option<String>,
    /// Do it before this time: a date like 2026-12-01 (midnight UTC), or an RFC 3339 time like 2026-12-01T09:00:00Z or
    /// 2026-12-01T17:00+08:00
    #[arg(long, value_name = "TIME")]
    pub due: Option<String>,
    /// Make this a repeating item (node-local time): `daily@09:00`, `weekdays@09:00`, `weekly:mon@09:00`, or several
    /// times a day `<days>@<from>-<until>/<every>` where <days> is daily, weekdays or weekly:<mon..sun> and <every> is
    /// `<n>m` or `<n>h` (15m to 12h), for example `weekdays@09:00-18:00/2h`. The item is a template; at each time the
    /// node copies it into a new open item. Not available inside an anycon agent session
    #[arg(long, value_name = "SPEC")]
    pub repeat: Option<String>,
    /// With --repeat: when the twin decides a copy is done, close it instead of moving it to review, and archive the
    /// sessions it started
    #[arg(long, requires = "repeat", conflicts_with = "no_auto_close")]
    pub auto_close: bool,
    /// With --repeat: leave the copies for you to accept (the default)
    #[arg(long, requires = "repeat")]
    pub no_auto_close: bool,
    /// With --repeat: keep a small key-value table across the runs, which the agent in each copy's session reads and
    /// writes with `anycon todo state` (to remember, say, which merge requests it already reviewed). The first message
    /// of each copy tells the agent how to use it
    #[arg(long, requires = "repeat")]
    pub keep_state: bool,
    /// With --keep-state: leave the usage note out of the first message; you describe the commands in the notes
    /// yourself (`anycon todo state` with the repeating item's id works for every copy)
    #[arg(long, requires = "keep_state")]
    pub no_state_hint: bool,
}

#[derive(Args, Debug)]
pub struct TodoEditArgs {
    /// To-do id (a prefix is enough)
    pub id: String,
    /// Set or replace the repeat rule (node-local time): `daily@09:00`, `weekdays@09:00`, `weekly:mon@09:00`, or several
    /// times a day `<days>@<from>-<until>/<every>` where <days> is daily, weekdays or weekly:<mon..sun> and <every> is
    /// `<n>m` or `<n>h` (15m to 12h), for example `weekdays@09:00-18:00/2h`. Without --auto-close / --no-auto-close the
    /// item keeps its current auto-close setting
    #[arg(
        long,
        value_name = "SPEC",
        conflicts_with = "no_repeat",
        required_unless_present_any = [
            "no_repeat", "auto_close", "no_auto_close", "keep_state", "no_keep_state", "state_hint", "no_state_hint"
        ]
    )]
    pub repeat: Option<String>,
    /// Stop repeating: the item becomes an ordinary item
    #[arg(
        long,
        conflicts_with_all = ["auto_close", "no_auto_close", "keep_state", "no_keep_state", "state_hint", "no_state_hint"]
    )]
    pub no_repeat: bool,
    /// When the twin decides a copy is done, close it instead of moving it to review, and archive the sessions it
    /// started (the item must already repeat, or be given --repeat)
    #[arg(long, conflicts_with = "no_auto_close")]
    pub auto_close: bool,
    /// Leave the copies for you to accept
    #[arg(long)]
    pub no_auto_close: bool,
    /// Keep a small key-value table across the runs for the agents in the copies' sessions (`anycon todo state`)
    #[arg(long, conflicts_with = "no_keep_state")]
    pub keep_state: bool,
    /// Stop offering the table to the copies' agents. The stored entries are kept until you run `anycon todo state
    /// clear` or remove the item
    #[arg(long)]
    pub no_keep_state: bool,
    /// Put the usage note for the table back into each copy's first message
    #[arg(long, conflicts_with = "no_state_hint")]
    pub state_hint: bool,
    /// Leave the usage note out of each copy's first message (you describe the commands in the notes yourself)
    #[arg(long)]
    pub no_state_hint: bool,
}

#[derive(Args, Debug)]
pub struct TodoLsArgs {
    /// Include done and dropped items
    #[arg(long)]
    pub all: bool,
    /// Only items of this project
    #[arg(long)]
    pub project: Option<String>,
}

#[derive(Args, Debug)]
pub struct McpArgs {
    /// Let `create_session` choose permission modes the node marks as dangerous (modes that run tools without
    /// asking a person), and let `send_message` write to sessions that are already in such a mode. Off by default:
    /// an agent using this server could otherwise start or drive sessions nobody supervises. The node's own
    /// `permissions.allow_dangerous_modes` must be on as well
    #[arg(long)]
    pub allow_dangerous_modes: bool,
    /// Allow `create_session`, `send_message` and `cancel_turn` even when this server was started inside an anycon
    /// agent session (the environment has ANYCON_AGENT set). By default an agent that runs in an anycon session
    /// cannot start or drive other sessions through this server; this is a guard against accidents, not a security
    /// boundary, and `sessions.max_concurrent` on the node remains the real limit
    #[arg(long)]
    pub allow_nested: bool,
}

#[derive(Args, Debug)]
pub struct InitArgs {
    /// Hub URL, e.g. `https://hub.anycon.ai`
    #[arg(long)]
    pub hub: Option<String>,
    /// Workspace root directory (default: ~/anycon)
    #[arg(long)]
    pub workspace: Option<String>,
    /// Node display name (default: the hostname)
    #[arg(long)]
    pub name: Option<String>,
    /// Don't ask anything: the workspace defaults to ~/anycon and the node name to the hostname. Without `--hub`, no hub
    /// is configured (set one later with `anycon config set hub.url <url>`)
    #[arg(long, short = 'y')]
    pub yes: bool,
    /// Initialize again if already initialized (every paired device stops working)
    #[arg(long)]
    pub force: bool,
}

#[derive(Args, Debug)]
pub struct DaemonArgs {
    /// Run in the foreground (already the default; kept for service units)
    #[arg(long)]
    pub foreground: bool,
    /// Data directory, instead of ANYCON_HOME (used by the Windows scheduled task, which cannot set environment variables)
    #[arg(long, value_name = "DIR", hide = true)]
    pub home: Option<std::path::PathBuf>,
}

#[derive(Args, Debug)]
pub struct UpdateArgs {
    /// Check for a new release without installing it
    #[arg(long)]
    pub check: bool,
    /// Install without an interactive confirmation
    #[arg(short = 'y', long)]
    pub yes: bool,
    /// Restart the daemon without waiting for active work to finish
    #[arg(long, conflicts_with = "check")]
    pub now: bool,
}

#[derive(Subcommand, Debug)]
pub enum ServiceCmd {
    Install,
    Uninstall,
    Start,
    Stop,
    Restart,
    Status,
}

#[derive(Args, Debug)]
pub struct PairArgs {
    /// Render a QR code in the terminal
    #[arg(long)]
    pub qr: bool,
    /// Name to give the new device once paired (renames it; defaults to the name the device reports)
    #[arg(long)]
    pub name: Option<String>,
    /// Return as soon as the code is printed instead of waiting for pairing to finish
    #[arg(long)]
    pub no_wait: bool,
    /// 16-character code (about 79 bits). This is the default; the flag is a no-op kept for old scripts
    #[arg(long, conflicts_with = "short")]
    pub long: bool,
    /// 8-character code (about 40 bits, easier to type). Only for a hub you run yourself: a malicious hub run by
    /// someone else can brute-force it offline
    #[arg(long)]
    pub short: bool,
    /// Create a 6-digit join code (the web UI calls it an access code) for a new device already signed in to the same
    /// account. It is valid for 5 minutes and 3 tries in total, and a new code replaces the old one. On the new device,
    /// choose "I have an access code" on the web unlock page, or run `anycon connect <hub> --via code`. Can't be
    /// combined with `--short` / `--long` / `--qr`
    #[arg(long, conflicts_with_all = ["short", "long", "qr"])]
    pub enroll: bool,
}

/// `anycon passwd`: manage the node password (over the local socket). With no action flag it sets or changes the
/// password (typed twice, not echoed); the password is never taken as a command-line argument, so it stays out of
/// shell history. A password set here can also confirm security-relevant setting changes made from paired devices.
#[derive(Args, Debug)]
pub struct PasswdArgs {
    /// Read the password as one line from stdin (required when stdin is not a terminal)
    #[arg(long, conflicts_with_all = ["clear", "enable", "disable", "status"])]
    pub stdin: bool,
    /// Remove the password; password unlock stops working
    #[arg(long, group = "action")]
    pub clear: bool,
    /// Turn password unlock on. If it is locked out, print the recent failures first, then on confirmation lift the
    /// lockout and reset the failure count
    #[arg(long, group = "action")]
    pub enable: bool,
    /// Turn password unlock off (the password is kept)
    #[arg(long, group = "action")]
    pub disable: bool,
    /// Show whether a password is set, its state (enabled / disabled / locked), consecutive failures, and when the next
    /// attempt is allowed
    #[arg(long, group = "action")]
    pub status: bool,
    /// Don't ask for confirmation (`--clear`, or `--enable` lifting a lockout)
    #[arg(long, short = 'y')]
    pub yes: bool,
}

/// How joining with your account (`anycon connect <hub-url>` without `--code`) unlocks the node.
#[derive(clap::ValueEnum, Clone, Copy, Debug, PartialEq, Eq)]
pub enum ViaArg {
    /// Draw a QR code in the terminal; scan and approve it in the web UI on a paired phone
    Scan,
    /// Ask a paired device for approval, then type the 6-digit code it shows
    Approve,
    /// Type a join code from a paired device's "Add device" or from `anycon pair --enroll`
    Code,
    /// Type the node password (set with `anycon passwd`)
    Password,
}

#[derive(Args, Debug)]
pub struct AgentsArgs {
    /// Probe again, including the model list
    #[arg(long)]
    pub refresh: bool,
}

#[derive(Args, Debug)]
pub struct ProjectsArgs {
    #[command(subcommand)]
    pub cmd: Option<ProjectsCmd>,
}

#[derive(Subcommand, Debug)]
pub enum ProjectsCmd {
    /// Create an empty project
    Create {
        name: String,
        /// Also run git init
        #[arg(long)]
        git: bool,
        /// Workspace root to create it in (default: the primary root). Must be one of the node's roots:
        /// `workspace.root` or an entry of `workspace.extra_roots`
        #[arg(long, value_name = "PATH")]
        root: Option<String>,
    },
    /// Clone a repository (streams progress)
    Clone {
        url: String,
        #[arg(long)]
        name: Option<String>,
        /// Workspace root to clone into (default: the primary root). Must be one of the node's roots:
        /// `workspace.root` or an entry of `workspace.extra_roots`
        #[arg(long, value_name = "PATH")]
        root: Option<String>,
    },
    Rename {
        from: String,
        to: String,
    },
    /// Move a project to the trash (a linked directory can't be trashed; use `unlink`)
    Trash {
        name: String,
    },
    /// Link an existing local directory as a project (nothing is moved or copied; the directory must be inside the
    /// node's `workspace.link_roots`)
    Link {
        /// Directory. A relative path is resolved against the current directory before sending (sent as-is when
        /// `--node` points to a remote node; the node expands `~`)
        path: String,
        /// Project name (default: the directory name)
        #[arg(long)]
        name: Option<String>,
    },
    /// Unlink a project: remove it from the project list without deleting the directory or its files
    Unlink {
        name: String,
    },
    /// List directories that can be linked (subdirectories inside `workspace.link_roots`)
    Browse {
        /// Directory to list (default: the first entry of link_roots)
        path: Option<String>,
        /// Also list directories whose names start with `.`
        #[arg(long)]
        all: bool,
    },
}

#[derive(Args, Debug)]
pub struct LsArgs {
    #[arg(long)]
    pub project: Option<String>,
    /// running | waiting | idle | ended | error | queued
    #[arg(long)]
    pub status: Option<String>,
    /// List everything (archived sessions included, no limit on the count)
    #[arg(long)]
    pub all: bool,
}

#[derive(Args, Debug)]
pub struct NewArgs {
    /// Project name; omit it for a scratch session
    #[arg(long)]
    pub project: Option<String>,
    /// Agent ID from `anycon agents` (defaults to the only ready agent)
    ///
    /// For a mirrored agent, use <agent>@<node ID>, <agent>@<unique node name>, or <agent>@<unique node ID prefix>.
    #[arg(long)]
    pub agent: Option<String>,
    #[arg(long)]
    pub model: Option<String>,
    #[arg(long)]
    pub thinking: Option<String>,
    /// Permission mode from the selected agent's list in `anycon agents` (defaults to that agent's default mode)
    #[arg(long)]
    pub mode: Option<String>,
    /// Agent-specific option as key=value (the value is parsed as JSON, or taken as a string if that fails)
    #[arg(short = 'o', long = "option", value_name = "KEY=VALUE")]
    pub options: Vec<String>,
    #[command(flatten)]
    pub workspace: SessionWorkspaceArgs,
    /// Print only the session id; don't follow the output
    #[arg(long)]
    pub no_wait: bool,
    /// Approve every permission request automatically (dangerous)
    #[arg(long)]
    pub auto_approve: bool,
    /// Show the agent's thinking
    #[arg(long)]
    pub show_thinking: bool,
    /// Attach any file to the first message (repeatable; at most 20 attachments and 20 MiB in total, and the node's
    /// per-file limit). The agent gets it as an image if it takes that type natively; otherwise the node saves it in
    /// the session's working directory (.anycon/attachments/) and tells the agent the path
    #[arg(long = "file", value_name = "PATH")]
    pub files: Vec<std::path::PathBuf>,
    /// Prompt for the first message; can be left out when --file is given
    #[arg(required_unless_present = "files")]
    pub prompt: Option<String>,
}

#[derive(Args, Debug)]
pub struct SessionWorkspaceArgs {
    /// Work in a new git worktree and branch (the project must be a repository root with at least one commit)
    #[arg(long, conflicts_with = "here")]
    pub worktree: bool,
    /// Work in the project directory itself
    #[arg(long, conflicts_with_all = ["base", "branch"])]
    pub here: bool,
    /// Ref to start the worktree's branch from (a branch, `origin/main`, or a commit); implies --worktree
    #[arg(long, value_name = "REF")]
    pub base: Option<String>,
    /// Name of the worktree's branch (must not exist yet); implies --worktree
    #[arg(long, value_name = "NAME")]
    pub branch: Option<String>,
}

#[derive(Subcommand, Debug)]
pub enum NativeCmd {
    /// List native sessions in the project directory
    ///
    /// When listing all agents, results are printed even if some agents fail.
    /// Failures are reported per agent and the command exits with a nonzero status.
    Ls {
        #[arg(long)]
        project: String,
        /// Only show sessions from this agent (default: all ready agents that support import)
        #[arg(long)]
        agent: Option<String>,
    },
    /// Bring a terminal session into anycon
    ///
    /// By default, take over the same agent session. Continuing it in the terminal
    /// while using anycon can make both clients write to the same session. The daemon
    /// cannot detect an open terminal session. Use --copy if the terminal session is still open.
    ///
    /// With --copy, the first message forks a separate agent session and preserves
    /// the original conversation. This requires an agent with fork support.
    Import {
        #[arg(value_name = "AGENT_SESSION_ID")]
        agent_session_id: String,
        #[arg(long)]
        project: String,
        #[arg(long)]
        agent: String,
        /// Fork a separate agent conversation when the first message is sent
        #[arg(long)]
        copy: bool,
    },
}

#[derive(Args, Debug)]
pub struct ForkArgs {
    /// Source session id or prefix
    pub session: String,
    /// Optional first message for the new session
    pub prompt: Option<String>,
    /// Fork the conversation as it was at the end of this turn of the source: the `turn_id` of a `turn_done`
    /// event in `anycon history --json`. Files are not rewound: the new session starts from the working
    /// directory as it is now
    #[arg(long, value_name = "TURN")]
    pub at_turn: Option<u64>,
    #[command(flatten)]
    pub workspace: SessionWorkspaceArgs,
    /// Print only the session id; don't follow the output
    #[arg(long)]
    pub no_wait: bool,
}

#[derive(Clone, Copy, Debug, clap::ValueEnum)]
pub enum RewindScopeArg {
    Conversation,
    Files,
    Both,
}

#[derive(Args, Debug)]
#[group(id = "rewind_target", required = true, multiple = false)]
pub struct RewindTargetArgs {
    /// ID of the user message to rewind to
    #[arg(long)]
    pub to: Option<String>,
    /// Use the most recent user message that opened a turn and has not been rewound
    #[arg(long)]
    pub last: bool,
}

/// Restore files changed through the agent's editing tools, including approved edits outside
/// the working directory. Shell changes, commits, and pushes
/// remain in place. File restore is not atomic. On failure, inspect the worktree with Git.
#[derive(Args, Debug)]
pub struct RewindArgs {
    /// Session id or prefix
    pub session: String,
    #[command(flatten)]
    pub target: RewindTargetArgs,
    /// What to rewind (default: conversation)
    #[arg(long, value_enum, default_value = "conversation")]
    pub scope: RewindScopeArg,
    /// Skip confirmation. Required with --json and when stdin is not a terminal
    #[arg(short, long)]
    pub yes: bool,
}

#[derive(Args, Debug)]
pub struct ArchiveArgs {
    /// Session id (a prefix is enough) or `last`
    pub session: String,
    /// Keep the worktree, even if it is clean
    #[arg(long, conflicts_with = "remove_worktree")]
    pub keep_worktree: bool,
    /// Remove the worktree and discard uncommitted changes (asks first in an interactive terminal; needs --yes
    /// otherwise)
    #[arg(long)]
    pub remove_worktree: bool,
    /// Don't ask for confirmation
    #[arg(long, short = 'y')]
    pub yes: bool,
}

#[derive(Args, Debug)]
pub struct DeleteArgs {
    /// Session id (a prefix is enough) or `last`
    pub session: String,
    /// Keep the worktree (it becomes a worktree with no session; clean it up later with `anycon worktrees remove`)
    #[arg(long, conflicts_with = "remove_worktree")]
    pub keep_worktree: bool,
    /// Remove the worktree and discard uncommitted changes (asks first in an interactive terminal; needs --yes
    /// otherwise)
    #[arg(long)]
    pub remove_worktree: bool,
    /// Once the worktree is removed, delete its branch too (unmerged commits on it are lost; asks first in an
    /// interactive terminal, needs --yes otherwise)
    #[arg(long)]
    pub delete_branch: bool,
    /// Don't ask for confirmation
    #[arg(long, short = 'y')]
    pub yes: bool,
}

#[derive(Args, Debug)]
pub struct DiffArgs {
    /// Session id (a prefix is enough) or `last`
    pub session: String,
    /// Show only uncommitted changes (always the case for a session working in the project directory itself)
    #[arg(long)]
    pub uncommitted: bool,
    /// List only the files and `+N −M`; don't print the patch
    #[arg(long)]
    pub stat: bool,
    /// Limit to these paths (files or directory prefixes)
    pub paths: Vec<String>,
}

#[derive(Args, Debug)]
pub struct SyncArgs {
    /// Session id (a prefix is enough) or `last`
    pub session: String,
    /// Abort a merge that ran into conflicts
    #[arg(long)]
    pub abort: bool,
}

#[derive(Args, Debug)]
pub struct WorktreesArgs {
    /// Only list this project's worktrees
    #[arg(long)]
    pub project: Option<String>,
    #[command(subcommand)]
    pub cmd: Option<WorktreesCmd>,
}

#[derive(Subcommand, Debug)]
pub enum WorktreesCmd {
    /// Remove a kept or session-less worktree (not allowed while its session is not archived)
    Remove {
        /// Worktree id (a prefix is enough; `wt_` can be left out)
        id: String,
        /// Remove it even with uncommitted changes, discarding them (asks first in an interactive terminal; needs --yes
        /// otherwise)
        #[arg(long)]
        force: bool,
        /// Delete the branch too (unmerged commits on it are lost; asks first in an interactive terminal, needs --yes
        /// otherwise)
        #[arg(long)]
        delete_branch: bool,
        /// Don't ask for confirmation
        #[arg(long, short = 'y')]
        yes: bool,
    },
}

#[derive(Args, Debug)]
pub struct SendArgs {
    /// Session id (a prefix is enough) or `last`
    pub session: String,
    /// Message text; can be left out when --image or --file is given
    #[arg(required_unless_present_any = ["images", "files"])]
    pub text: Option<String>,
    /// Attach an image (PNG / JPEG / GIF / WebP; repeatable; not resized). Counts toward the same limits as --file
    #[arg(long = "image", value_name = "PATH")]
    pub images: Vec<std::path::PathBuf>,
    /// Attach any file (repeatable; at most 20 attachments and 20 MiB in total per message, and the node's per-file
    /// limit). The agent gets it as an image if it takes that type natively; otherwise the node saves it in the
    /// session's working directory (.anycon/attachments/) and tells the agent the path
    #[arg(long = "file", value_name = "PATH")]
    pub files: Vec<std::path::PathBuf>,
    #[arg(long)]
    pub no_wait: bool,
    #[arg(long)]
    pub auto_approve: bool,
    #[arg(long)]
    pub show_thinking: bool,
}

#[derive(Args, Debug)]
pub struct AttachArgs {
    pub session: String,
    #[arg(long)]
    pub auto_approve: bool,
    #[arg(long)]
    pub show_thinking: bool,
    /// First replay the history after this seq
    #[arg(long, value_name = "SEQ")]
    pub since: Option<u64>,
}

#[derive(Args, Debug)]
pub struct ApproveArgs {
    pub request_id: String,
    /// Allow for the rest of the session (picks an allow_always-style option)
    #[arg(long)]
    pub session: bool,
}

#[derive(Args, Debug)]
pub struct DenyArgs {
    pub request_id: String,
    #[arg(short = 'm', long)]
    pub message: Option<String>,
}

#[derive(Args, Debug)]
pub struct HistoryArgs {
    pub session: String,
    #[arg(long, value_name = "SEQ", default_value_t = 0)]
    pub since: u64,
    #[arg(long)]
    pub show_thinking: bool,
}

#[derive(Args, Debug)]
pub struct SearchArgs {
    pub query: String,
    #[arg(long)]
    pub project: Option<String>,
}

#[derive(Args, Debug)]
pub struct ExportArgs {
    /// File to write, or an existing directory to put the default name in (default:
    /// ./anycon-export-<node name>-<date>.zip, the date in UTC). Written to a temporary file next to it first, with
    /// permissions 0600; an existing file is only replaced with --force
    #[arg(long, value_name = "FILE")]
    pub out: Option<std::path::PathBuf>,
    /// Only sessions of this project
    #[arg(long)]
    pub project: Option<String>,
    /// Only sessions whose last activity is not older than this: a duration (`7d`, `12h`), a date (`2026-10-01`, UTC
    /// midnight), a UTC time (`2026-10-01T12:30:00Z`) or Unix milliseconds
    #[arg(long, value_name = "DATE|DURATION")]
    pub since: Option<String>,
    /// Only this session (id, id prefix or `last`); repeat for several. A named session is exported even with
    /// --exclude-archived
    #[arg(long = "session", value_name = "SESSION")]
    pub sessions: Vec<String>,
    /// Leave archived sessions out. By default everything is exported, archived sessions included, so that a plain
    /// `anycon export` is a full backup
    #[arg(long)]
    pub exclude_archived: bool,
    /// Replace the output file if it already exists
    #[arg(long)]
    pub force: bool,
}

#[derive(Args, Debug)]
pub struct ImportArgs {
    /// Zip file made by `anycon export`
    pub file: std::path::PathBuf,
    /// Check the file and report what would be imported, without writing anything
    #[arg(long)]
    pub dry_run: bool,
}

#[derive(Args, Debug)]
pub struct AuditArgs {
    /// How far back to look, e.g. 1h or 2d (or a Unix timestamp in milliseconds)
    #[arg(long)]
    pub since: Option<String>,
    /// Device id
    #[arg(long)]
    pub device: Option<String>,
    #[arg(long, short = 'n', default_value_t = 100)]
    pub limit: u32,
}

#[derive(Subcommand, Debug)]
pub enum ConfigCmd {
    /// Read a key, e.g. sessions.max_concurrent
    Get { key: String },
    /// Write a key; hot-reloadable keys take effect immediately, otherwise you are told to restart
    Set { key: String, value: String },
    /// Open config.toml in $EDITOR
    Edit,
    /// Print the path of config.toml
    Path,
}

#[derive(Args, Debug)]
pub struct LogsArgs {
    /// Keep following new lines
    #[arg(short = 'f', long)]
    pub follow: bool,
    #[arg(short = 'n', long, default_value_t = 200)]
    pub lines: usize,
}

#[derive(Args, Debug)]
pub struct ConnectArgs {
    pub hub_url: String,
    /// Pairing code, or the pairing link printed by `anycon pair` or the web UI (`…/pair#code=XXXX-XXXX`). Without it
    /// you
    /// join with your account: sign in, then unlock one of the account's nodes (`--node`, `--via`, `--email`); see
    /// docs/spec/cli.md § 3.3
    #[arg(long, value_name = "CODE-OR-LINK", conflicts_with_all = ["via", "email"])]
    pub code: Option<String>,
    /// Joining with your account: how to unlock the node (omit it to choose interactively)
    #[arg(long, value_enum)]
    pub via: Option<ViaArg>,
    /// Joining with your account: the email address for signing in with an email code (omit it to be prompted)
    #[arg(long, value_name = "ADDR")]
    pub email: Option<String>,
    /// Name for this device (default: the hostname)
    #[arg(long)]
    pub name: Option<String>,
}

#[derive(Subcommand, Debug)]
pub enum TwinCmd {
    /// Show the twin's scope, state and today's usage
    Status(TwinStatusArgs),
    /// Pause automatic work
    Pause,
    /// Resume automatic work
    Resume,
    /// Request a wake, subject to the merge window
    Wake,
    /// Inspect a plan without executing it (uses one judgement call)
    DryRun,
    /// List recent runs
    Runs,
    /// List questions waiting for an answer
    Questions,
    /// Answer an open question
    Answer { id: String, text: String },
    /// Update scope and limits; omitted fields stay unchanged
    Set(TwinSetArgs),
    /// Print a one-time code that lets another node's twin use this node (valid for 10 minutes; not available inside
    /// an anycon agent session)
    LinkCode,
    /// Let this node's twin use another node: pair with the code `anycon twin link-code` printed on that node (not
    /// available inside an anycon agent session)
    Link {
        /// The one-time code printed by `anycon twin link-code` on the other node
        code: String,
        /// The other node's id (not `--node`, which picks the node this command runs on); the pairing is dropped if the
        /// code belongs to a different node
        #[arg(long)]
        peer: String,
    },
    /// List the nodes this node's twin can use, whether they are online, and what they open to it
    Links,
    /// Forget a node this node's twin uses (its id, a unique id prefix or its name); the twin device stays paired on
    /// that node until you revoke it there (not available inside an anycon agent session)
    Unlink {
        /// The linked node: its id, a unique id prefix or its name
        #[arg(value_name = "NODE")]
        target: String,
    },
}

#[derive(Subcommand, Debug)]
pub enum MirrorCmd {
    /// Create a one-time code on the node that has the agent (valid for 10 minutes)
    LinkCode,
    /// Show what the node that has the agent shares with a mirror device, including today's usage
    Scope {
        /// Mirror device ID, unique ID prefix, or unique name. Optional when there is just one mirror device.
        #[arg(long, value_name = "DEVICE")]
        requester: Option<String>,
    },
    /// Change what the node that has the agent shares with a mirror device
    ///
    /// A new mirror device starts with no agents shared and no remote checks. Use --agent and --check to grant access.
    /// Fields you omit stay unchanged. Adding or widening remote checks only works on this node's own machine.
    SetScope(MirrorSetScopeArgs),
    /// List mirror devices and their access on the node that has the agent
    Devices,
    /// Use a one-time code to connect from the node that has the project
    ///
    /// Run this command in a terminal on the node that has the project.
    Link {
        /// One-time code printed by `anycon mirror link-code` on the node that has the agent
        code: String,
        /// Full ID of the node that has the agent
        #[arg(long, value_name = "NODE_ID")]
        peer: String,
    },
    /// List connections and mirrored agent IDs on the node that has the project
    Links,
    /// Forget a connection on the node that has the project
    Unlink {
        /// Linked node ID, unique ID prefix, or unique name
        #[arg(value_name = "NODE")]
        target: String,
    },
    /// Trust the reviewer of a linked node, on the node that has the project
    ///
    /// With trust on, sessions that use that node's agents can pick Auto mode. In Auto mode, commands the agent's own
    /// reviewer allows run on this node without your approval. The reviewer runs on the other node and this node
    /// cannot verify it, so trust is off until you turn it on. Turning trust on from another device needs the node
    /// password, which the CLI does not ask for: run this on the node that has the project, or use the Web UI. --off
    /// works from any device.
    Trust {
        /// Linked node ID, unique ID prefix, or unique name
        #[arg(value_name = "NODE")]
        target: String,
        /// Turn trust off instead of on
        #[arg(long)]
        off: bool,
    },
}

#[derive(Args, Debug)]
pub struct MirrorSetScopeArgs {
    /// Mirror device ID, unique ID prefix, or unique name (see `anycon mirror devices`)
    #[arg(long, value_name = "DEVICE")]
    pub requester: String,
    /// Replace the shared agent list with these agent IDs (repeatable)
    #[arg(long, value_name = "ID", conflicts_with = "no_agents")]
    pub agent: Vec<String>,
    /// Clear the shared agent list
    #[arg(long)]
    pub no_agents: bool,
    /// Replace the allowed model list with these model IDs (repeatable)
    #[arg(long, value_name = "ID", conflicts_with = "all_models")]
    pub model: Vec<String>,
    /// Allow all models of the shared agents
    #[arg(long)]
    pub all_models: bool,
    /// Maximum number of sessions this device can run at the same time
    #[arg(long, value_name = "N")]
    pub max_runs: Option<u32>,
    /// Maximum number of messages this device can send per day
    #[arg(long, value_name = "N")]
    pub daily_turns: Option<u32>,
    /// Replace the remote checks this device may run with these (repeatable)
    ///
    /// NAME is a check defined on this node for PROJECT (see `anycon flow check ls`). Checks also need
    /// `anycon config set mirror.checks true` on this machine.
    #[arg(long, value_name = "PROJECT:NAME", value_parser = parse_scope_check, conflicts_with = "no_checks")]
    pub check: Vec<(String, String)>,
    /// Remove every remote check this device may run
    #[arg(long)]
    pub no_checks: bool,
    /// Maximum number of remote checks this device can start per day (1–1000)
    #[arg(long, value_name = "N", value_parser = clap::value_parser!(u32).range(1..=1000))]
    pub daily_checks: Option<u32>,
    /// Maximum number of remote checks this device can run at the same time (1–4)
    #[arg(long, value_name = "N", value_parser = clap::value_parser!(u32).range(1..=4))]
    pub max_checks: Option<u32>,
    /// Pause this mirror device's access
    #[arg(long, conflicts_with = "resume")]
    pub pause: bool,
    /// Resume this mirror device's access
    #[arg(long)]
    pub resume: bool,
}

#[derive(Args, Debug)]
pub struct TwinStatusArgs {
    /// Show what this node lets one twin device (another node's twin) do, instead of this node's own twin. Takes the
    /// device's id, a unique id prefix or its name (see `anycon devices`)
    #[arg(long)]
    pub requester: Option<String>,
}

#[derive(Args, Debug)]
pub struct TwinSetArgs {
    /// Change the scope of one twin device (another node's twin) instead of this node's own twin. Takes the device's
    /// id, a unique id prefix or its name (see `anycon devices`)
    #[arg(long)]
    pub requester: Option<String>,
    /// Allowed projects, separated by commas; an empty string clears them
    #[arg(long)]
    pub projects: Option<String>,
    /// Agent to dispatch to
    #[arg(long)]
    pub agent: Option<String>,
    /// Model for dispatched sessions
    #[arg(long)]
    pub model: Option<String>,
    /// Permission mode for dispatched sessions
    #[arg(long)]
    pub mode: Option<String>,
    /// Maximum simultaneous items
    #[arg(long)]
    pub max_sessions: Option<u32>,
    /// Maximum dispatches per local day
    #[arg(long)]
    pub daily_dispatches: Option<u32>,
    /// Restore the default agent
    #[arg(long)]
    pub clear_agent: bool,
    /// Restore the agent's default model
    #[arg(long)]
    pub clear_model: bool,
    /// Restore automatic mode selection
    #[arg(long)]
    pub clear_mode: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<Cli, clap::Error> {
        let mut v = vec!["anycon"];
        v.extend(args);
        Cli::try_parse_from(v)
    }

    #[test]
    fn flow_check_set_keeps_argv_and_separates_the_two_timeouts() {
        let cli = parse(&[
            "flow",
            "check",
            "set",
            "app",
            "lint",
            "--timeout",
            "4",
            "--time-limit",
            "1.5min",
            "--",
            "tool",
            "--json",
            "two words",
            "--timeout",
            "3",
            "--",
            "-v",
        ])
        .unwrap();
        assert_eq!(cli.timeout, 4);
        assert!(!cli.json);
        let Command::Flow(FlowCmd::Check(FlowCheckCmd::Set { timeout_ms, command, .. })) = cli.command else {
            panic!("expected flow check set")
        };
        assert_eq!(timeout_ms, Some(90_000));
        assert_eq!(command, ["tool", "--json", "two words", "--timeout", "3", "--", "-v"]);

        let cli = parse(&["flow", "check", "set", "app", "test", "--json", "--", "test"]).unwrap();
        assert_eq!(cli.timeout, 30);
        assert!(cli.json);
        assert!(matches!(cli.command, Command::Flow(FlowCmd::Check(FlowCheckCmd::Set { timeout_ms: None, .. }))));
        for tail in [
            &["cargo", "test"][..],
            &["--"],
            &["--time-limit", "9s", "--", "tool"],
            &["--time-limit", "3h", "--", "tool"],
            &["--time-limit", "bad", "--", "tool"],
            &["--timeout", "1m", "--", "tool"],
            &["--rpc-timeout", "4", "--", "tool"],
        ] {
            let mut args = vec!["flow", "check", "set", "app", "test"];
            args.extend(tail);
            assert!(parse(&args).is_err(), "{args:?}");
        }
        assert_eq!(parse_check_timeout("10000ms").unwrap(), 10_000);
        assert_eq!(parse_check_timeout("2h").unwrap(), 7_200_000);
    }

    #[test]
    fn flow_draft_and_status_options() {
        let cli = parse(&["flow", "draft", "Run tests", "--project", "app", "--json"]).unwrap();
        assert!(cli.json);
        let Command::Flow(FlowCmd::Draft { description, project }) = cli.command else { panic!("expected draft") };
        assert_eq!(description, "Run tests");
        assert_eq!(project.as_deref(), Some("app"));
        let cli = parse(&["flow", "status", "id", "--verbose"]).unwrap();
        assert!(matches!(cli.command, Command::Flow(FlowCmd::Status { verbose: true, .. })));
    }

    #[test]
    fn flow_run_parses_role_overrides_and_global_json() {
        let cli = parse(&[
            "flow",
            "run",
            "todo",
            "--role",
            "a=agent:model",
            "--role",
            "b=other",
            "--mode",
            "a=auto",
            "--allow-push",
            "a",
            "--allow-push",
            "b",
            "--json",
        ])
        .unwrap();
        assert!(cli.json);
        let Command::Flow(FlowCmd::Run(args)) = cli.command else { panic!("expected flow run") };
        assert_eq!(args.flow, "builtin:plan-build-review");
        assert_eq!(args.role, [("a".into(), "agent".into(), Some("model".into())), ("b".into(), "other".into(), None)]);
        assert_eq!(args.mode, [("a".into(), "auto".into())]);
        assert_eq!(args.allow_push, ["a", "b"]);
        for (flag, value) in
            [("--role", "a"), ("--role", "a=:model"), ("--role", "a=agent:"), ("--mode", "a="), ("--allow-push", "a=b")]
        {
            assert!(parse(&["flow", "run", "todo", flag, value]).is_err(), "{flag} {value}");
        }
        assert_eq!(parse_flow_role("a=agent:provider:model").unwrap().2.as_deref(), Some("provider:model"));
    }

    #[test]
    fn flow_run_keeps_check_targets_whole() {
        let cli = parse(&["flow", "run", "todo", "--check", "test=Lab: 2:app", "--check", "lint=abc"]).unwrap();
        let Command::Flow(FlowCmd::Run(args)) = cli.command else { panic!("expected flow run") };
        assert_eq!(args.check, [("test".into(), "Lab: 2:app".into()), ("lint".into(), "abc".into())]);
        for value in ["test", "test=", "=node", "Test=node"] {
            assert!(parse(&["flow", "run", "todo", "--check", value]).is_err(), "{value}");
        }
    }

    #[test]
    fn mirror_scope_checks_are_parsed_and_limited() {
        let set = |flags: &[&str]| {
            let mut args = vec!["mirror", "set-scope", "--requester", "device"];
            args.extend_from_slice(flags);
            parse(&args)
        };
        let cli = set(&["--check", "a:b:test-1", "--daily-checks", "1000", "--max-checks", "4"]).unwrap();
        let Command::Mirror(MirrorCmd::SetScope(args)) = cli.command else { panic!("expected set-scope") };
        assert_eq!(args.check, [("a:b".into(), "test-1".into())]);
        assert_eq!((args.daily_checks, args.max_checks), (Some(1000), Some(4)));
        for flags in [
            &["--check", "test"][..],
            &["--check", ":test"],
            &["--check", "app:"],
            &["--check", "app:Test"],
            &["--check", "app:test", "--no-checks"],
            &["--daily-checks", "0"],
            &["--daily-checks", "1001"],
            &["--max-checks", "0"],
            &["--max-checks", "5"],
        ] {
            assert!(set(flags).is_err(), "{flags:?}");
        }
    }

    #[test]
    fn flow_deadline_accepts_the_same_dates_and_times_as_due() {
        for time in ["2027-12-01", "2027-12-01T09:30Z", "2027-12-01T17:00:00+08:00", "2027-12-01T17:00-05:30"] {
            let cli = parse(&["flow", "run", "todo", "--deadline", time]).unwrap();
            let Command::Flow(FlowCmd::Run(args)) = cli.command else { panic!("expected flow run") };
            assert_eq!(args.limits.deadline.unwrap(), crate::todo_cmds::parse_due(time).unwrap());
        }
        let err = parse(&["flow", "resume", "run", "--deadline", "tomorrow"]).unwrap_err().to_string();
        assert!(err.contains("--deadline") && !err.contains("--due"), "{err}");
    }

    #[test]
    fn flow_resume_and_config_reject_conflicting_flags() {
        for flags in [&["--again", "--proceed"][..], &["--no-deadline", "--deadline", "2027-12-01"][..]] {
            let mut args = vec!["flow", "resume", "run"];
            args.extend_from_slice(flags);
            assert_eq!(parse(&args).unwrap_err().kind(), clap::error::ErrorKind::ArgumentConflict);
        }
        let cli = parse(&["flow", "resume", "run", "--again", "--no-deadline", "--max-dispatches", "42"]).unwrap();
        let Command::Flow(FlowCmd::Resume(args)) = cli.command else { panic!("expected flow resume") };
        assert!(args.again && args.no_deadline);
        assert_eq!(args.limits.max_dispatches, Some(42));
        let err = parse(&["flow", "config", "--pause", "--unpause"]).unwrap_err();
        assert_eq!(err.kind(), clap::error::ErrorKind::ArgumentConflict);
    }

    #[test]
    fn rewind_requires_one_target_and_defaults_to_conversation() {
        assert!(parse(&["rewind", "s1"]).is_err());
        assert!(parse(&["rewind", "s1", "--last", "--to", "m1"]).is_err());
        let Command::Rewind(args) = parse(&["rewind", "s1", "--last", "-y"]).unwrap().command else {
            panic!("expected rewind command");
        };
        assert!(args.target.last && args.yes);
        assert!(matches!(args.scope, RewindScopeArg::Conversation));
    }

    #[test]
    fn new_takes_a_working_place_and_rejects_contradictions() {
        let ok = parse(&["new", "--project", "p", "--worktree", "--base", "origin/main", "--branch", "x/y", "do it"])
            .unwrap();
        let Command::New(a) = ok.command else { panic!() };
        assert!(a.workspace.worktree && !a.workspace.here);
        assert_eq!((a.workspace.base.as_deref(), a.workspace.branch.as_deref()), (Some("origin/main"), Some("x/y")));
        let Command::New(a) = parse(&["new", "--here", "hi"]).unwrap().command else { panic!() };
        assert!(a.workspace.here);
        let Command::Fork(fork) =
            Cli::try_parse_from(["anycon", "fork", "sess_source", "--base", "main", "--no-wait"]).unwrap().command
        else {
            panic!("expected fork");
        };
        assert_eq!(fork.session, "sess_source");
        assert_eq!(fork.workspace.base.as_deref(), Some("main"));
        assert!(fork.prompt.is_none() && fork.no_wait);
        // --worktree 和 --here 互斥；--base / --branch 和 --here 互斥
        assert!(parse(&["new", "--worktree", "--here", "hi"]).is_err());
        assert!(parse(&["new", "--here", "--base", "main", "hi"]).is_err());
        assert!(parse(&["new", "--here", "--branch", "x", "hi"]).is_err());
    }

    #[test]
    fn send_and_new_take_files_and_the_text_becomes_optional() {
        let Command::Send(a) =
            parse(&["send", "last", "--file", "a.pdf", "--file", "b.txt", "--image", "c.png"]).unwrap().command
        else {
            panic!()
        };
        assert_eq!(a.files, ["a.pdf", "b.txt"].map(std::path::PathBuf::from));
        assert_eq!(a.images, [std::path::PathBuf::from("c.png")]);
        assert!(a.text.is_none());
        // 什么都没有：缺文字
        assert!(parse(&["send", "last"]).is_err());
        let Command::New(a) = parse(&["new", "--file", "a.pdf"]).unwrap().command else { panic!() };
        assert_eq!(a.files, [std::path::PathBuf::from("a.pdf")]);
        assert!(a.prompt.is_none());
        let Command::New(a) = parse(&["new", "--file", "a.pdf", "read it"]).unwrap().command else { panic!() };
        assert_eq!(a.prompt.as_deref(), Some("read it"));
        assert!(parse(&["new"]).is_err(), "a prompt or a file is needed");
    }

    #[test]
    fn passwd_takes_one_action_and_never_a_password_argument() {
        let Command::Passwd(a) = parse(&["passwd"]).unwrap().command else { panic!() };
        assert!(!a.stdin && !a.clear && !a.enable && !a.disable && !a.status && !a.yes);
        let Command::Passwd(a) = parse(&["passwd", "--stdin"]).unwrap().command else { panic!() };
        assert!(a.stdin);
        let Command::Passwd(a) = parse(&["passwd", "--clear", "--yes"]).unwrap().command else { panic!() };
        assert!(a.clear && a.yes);
        let Command::Passwd(a) = parse(&["passwd", "--status", "--json"]).unwrap().command else { panic!() };
        assert!(a.status);
        assert!(parse(&["--json", "passwd", "--status"]).unwrap().json);
        // 动作互斥；--stdin 只用于设置；口令不能写在命令行上
        assert!(parse(&["passwd", "--clear", "--enable"]).is_err());
        assert!(parse(&["passwd", "--enable", "--disable"]).is_err());
        assert!(parse(&["passwd", "--stdin", "--clear"]).is_err());
        assert!(parse(&["passwd", "--stdin", "--status"]).is_err());
        assert!(parse(&["passwd", "hunter2hunter2"]).is_err(), "no positional password");
        assert!(parse(&["passwd", "--password", "x"]).is_err());
    }

    #[test]
    fn pair_enroll_does_not_mix_with_the_short_code_options() {
        let Command::Pair(a) = parse(&["pair", "--enroll", "--no-wait", "--json"]).unwrap().command else { panic!() };
        assert!(a.enroll && a.no_wait);
        assert!(parse(&["pair", "--enroll", "--short"]).is_err());
        assert!(parse(&["pair", "--enroll", "--long"]).is_err());
        assert!(parse(&["pair", "--enroll", "--qr"]).is_err());
        let Command::Pair(a) = parse(&["pair", "--short"]).unwrap().command else { panic!() };
        assert!(!a.enroll && a.short);
    }

    #[test]
    fn connect_is_either_a_short_code_pairing_or_an_account_enrollment() {
        let Command::Connect(a) = parse(&["connect", "https://hub", "--code", "ABCD-EFGH"]).unwrap().command else {
            panic!()
        };
        assert_eq!((a.code.as_deref(), a.via), (Some("ABCD-EFGH"), None));
        let c =
            parse(&["connect", "https://hub", "--node", "mac-mini", "--via", "password", "--email", "a@b.c"]).unwrap();
        assert_eq!(c.node.as_deref(), Some("mac-mini"), "--node is the global option");
        let Command::Connect(a) = c.command else { panic!() };
        assert_eq!((a.code, a.via, a.email.as_deref()), (None, Some(ViaArg::Password), Some("a@b.c")));
        for via in ["scan", "approve", "code", "password"] {
            assert!(parse(&["connect", "https://hub", "--via", via]).is_ok(), "{via}");
        }
        assert!(parse(&["connect", "https://hub", "--via", "magic"]).is_err());
        // 短码配对和账号内接入的选项不能混着用
        assert!(parse(&["connect", "https://hub", "--code", "X", "--via", "scan"]).is_err());
        assert!(parse(&["connect", "https://hub", "--code", "X", "--email", "a@b.c"]).is_err());
    }

    #[test]
    fn native_commands_take_a_project_and_only_import_requires_an_agent() {
        let c = parse(&["native", "ls", "--project", "app", "--json"]).unwrap();
        assert!(
            c.json && matches!(c.command, Command::Native(NativeCmd::Ls { project, agent: None }) if project == "app")
        );
        let c = parse(&["native", "import", "thread-1", "--project", "app", "--agent", "codex", "--copy"]).unwrap();
        assert!(
            matches!(c.command, Command::Native(NativeCmd::Import { agent_session_id, copy: true, .. }) if agent_session_id == "thread-1")
        );
        assert!(parse(&["native", "import", "thread-1", "--project", "app"]).is_err());
        let help = parse(&["native", "import", "--help"]).unwrap_err().to_string();
        assert!(help.contains("write to the same session") && help.contains("--copy"));
    }

    #[test]
    fn export_and_import_take_their_options() {
        let Command::Export(a) = parse(&["export"]).unwrap().command else { panic!() };
        assert!(a.out.is_none() && a.project.is_none() && a.since.is_none() && a.sessions.is_empty());
        assert!(!a.exclude_archived && !a.force);
        let Command::Export(a) = parse(&[
            "export",
            "--out",
            "b.zip",
            "--project",
            "p",
            "--since",
            "7d",
            "--session",
            "last",
            "--session",
            "sess_x",
            "--exclude-archived",
            "--force",
        ])
        .unwrap()
        .command
        else {
            panic!()
        };
        assert_eq!(a.out.as_deref(), Some(std::path::Path::new("b.zip")));
        assert_eq!((a.project.as_deref(), a.since.as_deref()), (Some("p"), Some("7d")));
        assert_eq!(a.sessions, vec!["last".to_string(), "sess_x".to_string()]);
        assert!(a.exclude_archived && a.force);
        // 旧名字 --all 没有了：导出缺省就是全部
        assert!(parse(&["export", "--all"]).is_err());
        let Command::Import(a) = parse(&["import", "b.zip", "--dry-run"]).unwrap().command else { panic!() };
        assert!(a.dry_run);
        assert_eq!(a.file, std::path::PathBuf::from("b.zip"));
        // import 要一个文件
        assert!(parse(&["import"]).is_err());
        assert!(parse(&["import", "a.zip", "b.zip"]).is_err());
    }

    #[test]
    fn archive_and_delete_take_a_disposal_and_a_confirmation() {
        let Command::Archive(a) = parse(&["archive", "last", "--remove-worktree", "--yes"]).unwrap().command else {
            panic!()
        };
        assert!(a.remove_worktree && a.yes && !a.keep_worktree);
        let Command::Delete(d) = parse(&["delete", "abc", "--keep-worktree", "--delete-branch"]).unwrap().command
        else {
            panic!()
        };
        assert!(d.keep_worktree && d.delete_branch && !d.remove_worktree);
        assert!(parse(&["archive", "x", "--keep-worktree", "--remove-worktree"]).is_err());
        assert!(parse(&["delete", "x", "--keep-worktree", "--remove-worktree"]).is_err());
        // 旧写法照常
        assert!(matches!(parse(&["archive", "x"]).unwrap().command, Command::Archive(_)));
        assert!(matches!(parse(&["unarchive", "x"]).unwrap().command, Command::Unarchive { .. }));
    }

    #[test]
    fn diff_sync_and_worktrees_parse() {
        let Command::Diff(d) = parse(&["diff", "last", "--uncommitted", "--stat", "src", "a.rs"]).unwrap().command
        else {
            panic!()
        };
        assert!(d.uncommitted && d.stat);
        assert_eq!(d.paths, vec!["src".to_string(), "a.rs".to_string()]);
        let Command::Sync(s) = parse(&["sync", "x", "--abort"]).unwrap().command else { panic!() };
        assert!(s.abort);
        let Command::Worktrees(w) = parse(&["worktrees", "--project", "p"]).unwrap().command else { panic!() };
        assert_eq!(w.project.as_deref(), Some("p"));
        assert!(w.cmd.is_none());
        let Command::Worktrees(w) =
            parse(&["worktrees", "remove", "wt_abc", "--force", "--delete-branch"]).unwrap().command
        else {
            panic!()
        };
        assert!(matches!(w.cmd, Some(WorktreesCmd::Remove { force: true, delete_branch: true, yes: false, .. })));
        let Command::Worktrees(w) = parse(&["worktrees", "remove", "wt_abc", "--delete-branch", "-y"]).unwrap().command
        else {
            panic!()
        };
        assert!(matches!(w.cmd, Some(WorktreesCmd::Remove { delete_branch: true, yes: true, .. })));
    }
    #[test]
    fn projects_create_and_clone_take_an_optional_workspace_root() {
        let Command::Projects(p) =
            parse(&["projects", "create", "app", "--git", "--root", "/mnt/ext"]).unwrap().command
        else {
            panic!()
        };
        assert!(matches!(p.cmd, Some(ProjectsCmd::Create { git: true, root: Some(ref r), .. }) if r == "/mnt/ext"));
        let Command::Projects(p) = parse(&["projects", "create", "app"]).unwrap().command else { panic!() };
        assert!(matches!(p.cmd, Some(ProjectsCmd::Create { root: None, git: false, .. })));
        let Command::Projects(p) =
            parse(&["projects", "clone", "https://x/y.git", "--name", "yy", "--root", "~/ext"]).unwrap().command
        else {
            panic!()
        };
        assert!(matches!(
            p.cmd,
            Some(ProjectsCmd::Clone { ref name, root: Some(ref r), .. }) if name.as_deref() == Some("yy") && r == "~/ext"
        ));
        let Command::Projects(p) = parse(&["projects", "clone", "https://x/y.git"]).unwrap().command else { panic!() };
        assert!(matches!(p.cmd, Some(ProjectsCmd::Clone { root: None, .. })));
        // `--root` needs a value; the other project commands do not take it
        assert!(parse(&["projects", "create", "app", "--root"]).is_err());
        assert!(parse(&["projects", "trash", "app", "--root", "/x"]).is_err());
        assert!(parse(&["projects", "rename", "a", "b", "--root", "/x"]).is_err());
    }
}
