//! 工作区工具：镜像 agent 的文件工具和命令工具，由项目所在的节点在会话的工作目录里执行
//! （docs/spec/daemon.md § 29.6，[ADR-79](../../../../docs/decisions.md)）。
//!
//! agent 进程在别的节点上，它那边的内置文件工具和命令工具是关着的；模型调的是这里的七个工具，名字和参数照
//! Claude Code 的内置工具：
//!
//! | 工具 | 类别 | 模块 |
//! |---|---|---|
//! | `Read` | `file_read` | [`files`] |
//! | `Write`、`Edit` | `file_edit` | [`files`] |
//! | `Glob`、`Grep` | `search` | [`search`] |
//! | `Diff` | `search` | [`diff`] |
//! | `Shell` | `shell` | [`shell`] |
//!
//! [`Workspace`] 是一个会话的工作目录加上执行这些工具要的东西（环境、shell）。它只负责**执行**：
//!
//! - 文件工具只在工作目录里（[`paths`]），任何权限模式下都一样；
//! - 命令在工作目录里用这台机器的 shell 执行，放进自己的进程树，带超时和输出上限。命令能做的事不受工作目录限制，
//!   和本机 agent 的 shell 一样没有沙箱；
//! - 该不该执行、要不要先问人，由调用方按 [`policy`] 决定之后再调 [`Workspace::call`]。[`Workspace::preview`] 给出
//!   问人时要展示的东西（路径、命令、将要产生的 diff），不改任何文件。
//!
//! 工具的输入和输出都是会话内容：不写进日志，也不进审计。

#![deny(missing_docs)]

mod diff;
#[cfg(test)]
pub(crate) use diff::{test_git, test_git_env};
mod files;
pub mod nopush;
mod paths;
pub mod policy;
mod search;
mod shell;
mod text;

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::gitops::Git;
use anycon_protocol::{EditKind, FileChangeKind, ToolCallDetail, ToolCategory, ToolResultDetail};
use serde::de::DeserializeOwned;
use serde_json::{json, Value};

pub use shell::{detect_shell, ShellInfo, ShellKind};

/// 把工具表写成一段文字：每个工具一段，依次是名字、用法说明、参数的 JSON Schema，段之间空一行。这三样就是 agent
/// 收到的工具定义；镜像会话把这段文字记进会话历史，用户据此读到原文（docs/spec/daemon.md § 31）。
pub fn describe(specs: &[ToolSpec]) -> String {
    specs
        .iter()
        .map(|spec| format!("{}\n{}\nInput schema: {}", spec.name, spec.description, spec.input_schema))
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// 一个工具给模型看的定义。
#[derive(Debug, Clone, PartialEq)]
pub struct ToolSpec {
    /// 模型调用时使用的工具名。
    pub name: &'static str,
    /// 给模型的工具用法说明。
    pub description: String,
    /// JSON Schema（`additionalProperties: false`）。
    pub input_schema: Value,
    /// 不改任何东西（读、搜索）。
    pub read_only: bool,
    /// 工具的协议类别。
    pub category: ToolCategory,
    /// 这个工具的调用在审查的运行里要先过 agent 所在节点的审查器（docs/spec/daemon.md § 29.14）。只有命令是。
    pub review: bool,
}

/// 工具结果里的一块内容。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolContent {
    /// 返回给模型的文本。
    Text(String),
    /// 读到的图片，原始字节。
    Image {
        /// 图片的媒体类型。
        mime: &'static str,
        /// 图片的原始字节。
        data: Vec<u8>,
    },
}

/// 一次工具调用的结果。
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ToolOutput {
    /// 返回给模型的有序内容块。
    pub content: Vec<ToolContent>,
    /// 工具是否执行失败。
    pub is_error: bool,
    /// 给 `tool_result` 事件的归一化字段：退出码、diff、命中数。
    pub detail: ToolResultDetail,
    /// 成功的写和改：改了哪个文件（给 `file_changed` 事件）。
    pub changed: Option<(String, FileChangeKind)>,
}

impl ToolOutput {
    /// 构造成功的文本结果。
    pub fn text(s: impl Into<String>) -> ToolOutput {
        ToolOutput { content: vec![ToolContent::Text(s.into())], ..Default::default() }
    }

    /// 构造给模型看的错误结果。
    pub fn error(s: impl Into<String>) -> ToolOutput {
        ToolOutput { content: vec![ToolContent::Text(s.into())], is_error: true, ..Default::default() }
    }

    /// 所有文字块连起来。
    pub fn joined_text(&self) -> String {
        let mut out = String::new();
        for c in &self.content {
            if let ToolContent::Text(t) = c {
                out.push_str(t);
            }
        }
        out
    }
}

/// 问人之前要展示的东西（[`Workspace::preview`]）。
#[derive(Debug, Clone, PartialEq)]
pub struct Preview {
    /// 工具的协议类别。
    pub category: ToolCategory,
    /// 给 `tool_call` 事件和权限卡片的归一化字段：路径、命令和工作目录、搜索词。
    pub detail: ToolCallDetail,
    /// 写和改：执行之后会产生的 unified diff。供权限卡片展示。
    pub diff: Option<String>,
    fingerprints: Option<files::Fingerprints>,
}

/// 工具名 → 类别。不是这里的工具返回 `None`。
pub fn category(tool: &str) -> Option<ToolCategory> {
    Some(match tool {
        "Read" => ToolCategory::FileRead,
        "Write" | "Edit" => ToolCategory::FileEdit,
        "Glob" | "Grep" | "Diff" => ToolCategory::Search,
        "Shell" => ToolCategory::Shell,
        _ => return None,
    })
}

struct Inner {
    /// 会话的工作目录，规范路径。
    root: PathBuf,
    /// 命令的全部环境（和本机 agent 进程拿到的一样）。
    env: HashMap<String, String>,
    shell: Option<ShellInfo>,
    /// `Diff` 用的 git 运行器（用 `env`）。
    git: Git,
    /// `Read` 返回图片的大小上限。
    max_image_bytes: u64,
}

/// 一个会话的工作目录，以及在里面执行工具要的东西。克隆很便宜，各个克隆共用同一把「会改东西的调用」的锁。
#[derive(Clone)]
pub struct Workspace {
    inner: Arc<Inner>,
    /// 写、改、命令一次只执行一个；读和搜索不拿它。
    mutating: Arc<tokio::sync::Mutex<()>>,
}

impl Workspace {
    /// `root` 必须是存在的目录。`shell` 为 `None` 时 `Shell` 工具不可用（调用回错误）。
    pub fn new(
        root: &Path,
        env: HashMap<String, String>,
        shell: Option<ShellInfo>,
        max_image_bytes: u64,
    ) -> io::Result<Workspace> {
        let root = crate::sys::canonicalize(root)?;
        if !root.is_dir() {
            return Err(io::Error::new(io::ErrorKind::NotADirectory, "the working directory is not a directory"));
        }
        let git = Git::new(Arc::new(env.clone()));
        Ok(Workspace {
            inner: Arc::new(Inner { root, env, shell, git, max_image_bytes }),
            mutating: Arc::new(tokio::sync::Mutex::new(())),
        })
    }

    /// 工作目录的规范路径。
    pub fn root(&self) -> &Path {
        &self.inner.root
    }

    /// 给模型的工具表。说明里写着实际的系统和 shell。
    pub fn specs(&self) -> Vec<ToolSpec> {
        let os = os_name();
        let string = json!({ "type": "string" });
        let schema = |props: Value, required: &[&str]| json!({ "type": "object", "properties": props, "required": required, "additionalProperties": false });
        let mut specs = vec![
            ToolSpec {
                name: "Read",
                description: format!(
                    "Read a file from the working directory on the remote {os} machine. Text comes back with line \
                     numbers; PNG, JPEG, GIF and WebP files come back as images. By default the first {} lines are \
                     returned; use offset (1-based line number) and limit to read other parts of a large file.",
                    files::DEFAULT_LINE_LIMIT
                ),
                input_schema: schema(
                    json!({
                        "file_path": { "type": "string", "description": "Path of the file, absolute or relative to the working directory." },
                        "offset": { "type": "integer", "minimum": 1, "description": "Line to start from (1-based)." },
                        "limit": { "type": "integer", "minimum": 1, "description": "Number of lines to return." },
                    }),
                    &["file_path"],
                ),
                read_only: true,
                category: ToolCategory::FileRead,
                review: false,
            },
            ToolSpec {
                name: "Write",
                description: format!(
                    "Create a file, or replace the whole content of an existing one, in the working directory on the \
                     remote {os} machine. Missing parent directories are created. An existing file keeps its line \
                     endings and encoding. Prefer Edit for changing part of a file."
                ),
                input_schema: schema(json!({ "file_path": string, "content": string }), &["file_path", "content"]),
                read_only: false,
                category: ToolCategory::FileEdit,
                review: false,
            },
            ToolSpec {
                name: "Edit",
                description: format!(
                    "Replace old_string with new_string in a file in the working directory on the remote {os} \
                     machine. old_string must match the file exactly and appear exactly once, unless replace_all is \
                     true. Write line breaks as \\n whatever the file uses."
                ),
                input_schema: schema(
                    json!({
                        "file_path": string,
                        "old_string": string,
                        "new_string": string,
                        "replace_all": { "type": "boolean", "description": "Replace every occurrence." },
                    }),
                    &["file_path", "old_string", "new_string"],
                ),
                read_only: false,
                category: ToolCategory::FileEdit,
                review: false,
            },
            ToolSpec {
                name: "Glob",
                description: format!(
                    "Find files by name in the working directory on the remote {os} machine. A pattern without a \
                     slash (\"*.rs\") matches file names at any depth; a pattern with one (\"src/**/*.ts\") matches \
                     paths relative to the searched directory. Results are full paths, most recently modified first, \
                     at most {}.",
                    search::GLOB_MAX_RESULTS
                ),
                input_schema: schema(
                    json!({
                        "pattern": string,
                        "path": { "type": "string", "description": "Directory to search. Defaults to the working directory." },
                    }),
                    &["pattern"],
                ),
                read_only: true,
                category: ToolCategory::Search,
                review: false,
            },
            ToolSpec {
                name: "Grep",
                description: format!(
                    "Search file contents with a regular expression in the working directory on the remote {os} \
                     machine. Files ignored by .gitignore and binary files are skipped. output_mode is \
                     \"files_with_matches\" (default), \"content\" (matching lines) or \"count\"."
                ),
                input_schema: schema(
                    json!({
                        "pattern": { "type": "string", "description": "Regular expression (Rust regex syntax)." },
                        "path": { "type": "string", "description": "File or directory to search. Defaults to the working directory." },
                        "glob": { "type": "string", "description": "Only search files whose name or path matches this glob." },
                        "output_mode": { "type": "string", "enum": ["files_with_matches", "content", "count"] },
                        "-i": { "type": "boolean", "description": "Case-insensitive." },
                        "-n": { "type": "boolean", "description": "Show line numbers in content mode. Defaults to true." },
                        "-A": { "type": "integer", "minimum": 0, "description": "Lines of context after each match (content mode)." },
                        "-B": { "type": "integer", "minimum": 0, "description": "Lines of context before each match (content mode)." },
                        "-C": { "type": "integer", "minimum": 0, "description": "Lines of context before and after each match (content mode)." },
                        "head_limit": { "type": "integer", "minimum": 1, "description": "Stop after this many output lines." },
                    }),
                    &["pattern"],
                ),
                read_only: true,
                category: ToolCategory::Search,
                review: false,
            },
            ToolSpec {
                name: "Diff",
                description: format!(
                    "Show what changed in the git repository of the working directory on the remote {os} machine. \
                     By default it shows the uncommitted changes (staged and unstaged) since the last commit. With \
                     base (a commit, branch or tag) it shows everything since the point where the current history and \
                     base diverged, including uncommitted changes. path limits the output to one file or directory. \
                     stat: true gives one line per changed file instead of the patch. Untracked files are listed by \
                     name. It only reads and needs no approval, so prefer it over running git diff with Shell."
                ),
                input_schema: schema(
                    json!({
                        "base": { "type": "string", "description": "Commit, branch or tag to compare with. Defaults to the last commit (HEAD)." },
                        "path": { "type": "string", "description": "File or directory to limit the output to, absolute or relative to the working directory." },
                        "stat": { "type": "boolean", "description": "One line per changed file (added and deleted lines) instead of the patch." },
                    }),
                    &[],
                ),
                read_only: true,
                category: ToolCategory::Search,
                review: false,
            },
        ];
        if let Some(shell) = &self.inner.shell {
            specs.push(ToolSpec {
                name: "Shell",
                description: format!(
                    "Run a command on the remote {os} machine with {}, in the working directory ({}). Each call is a \
                     new process: the current directory and variables do not carry over, so chain steps in one \
                     command. There is no stdin, so the command must not wait for input. Standard output and standard \
                     error come back together, followed by the exit code when it is not zero. The default timeout is \
                     {} seconds and the longest allowed is {}; long-running servers cannot be started this way.{}",
                    shell.kind.label(),
                    self.inner.root.display(),
                    shell::DEFAULT_TIMEOUT.as_secs(),
                    shell::MAX_TIMEOUT.as_secs(),
                    shell.kind.hint(),
                ),
                input_schema: schema(
                    json!({
                        "command": string,
                        "timeout_ms": { "type": "integer", "minimum": 1, "description": "Timeout in milliseconds." },
                        "description": { "type": "string", "description": "What the command does, in a few words." },
                    }),
                    &["command"],
                ),
                read_only: false,
                category: ToolCategory::Shell,
                review: true,
            });
        }
        specs
    }

    /// 问人之前要展示的东西。参数不合法、路径越界这些在这里就报出来（`Err` 里是要回给模型的那句错误）：
    /// 这样的调用不用问人，直接回错误结果。不改任何文件，不执行命令。
    pub async fn preview(&self, tool: &str, input: &Value) -> Result<Preview, String> {
        let root = self.inner.root.clone();
        match tool {
            "Read" => {
                let i: files::ReadInput = parse(tool, input)?;
                let path = blocking(move || files::read_path(&root, &i.file_path)).await?;
                Ok(Preview {
                    category: ToolCategory::FileRead,
                    detail: path_detail(&path, None),
                    diff: None,
                    fingerprints: None,
                })
            }
            "Write" | "Edit" => {
                let mutation = FileMutation::parse(tool, input)?;
                let kind = mutation.kind();
                let plan = blocking(move || mutation.plan(&root)).await?;
                Ok(plan.preview(kind))
            }
            "Glob" => {
                let i: search::GlobInput = parse(tool, input)?;
                blocking(move || {
                    i.prepare(&root)?;
                    let detail = ToolCallDetail { query: Some(i.pattern), path: i.path, ..Default::default() };
                    Ok(Preview { category: ToolCategory::Search, detail, diff: None, fingerprints: None })
                })
                .await
            }
            "Grep" => {
                let i: search::GrepInput = parse(tool, input)?;
                blocking(move || {
                    i.prepare(&root)?;
                    let detail = ToolCallDetail { query: Some(i.pattern), path: i.path, ..Default::default() };
                    Ok(Preview { category: ToolCategory::Search, detail, diff: None, fingerprints: None })
                })
                .await
            }
            "Diff" => {
                let i: diff::DiffInput = parse(tool, input)?;
                blocking(move || {
                    i.prepare(&root)?;
                    let base = i.base.as_deref().map(str::trim);
                    let description = match base {
                        Some(base) => format!("Changes since {base}"),
                        None => "Uncommitted changes".to_owned(),
                    };
                    let detail = ToolCallDetail {
                        query: base.map(str::to_owned),
                        path: i.path,
                        description: Some(description),
                        ..Default::default()
                    };
                    Ok(Preview { category: ToolCategory::Search, detail, diff: None, fingerprints: None })
                })
                .await
            }
            "Shell" => {
                let (_, i) = self.shell_input(input)?;
                let detail = ToolCallDetail {
                    command: Some(i.command),
                    cwd: Some(root.display().to_string()),
                    description: i.description,
                    ..Default::default()
                };
                Ok(Preview { category: ToolCategory::Shell, detail, diff: None, fingerprints: None })
            }
            _ => Err(format!("Unknown tool: {tool}")),
        }
    }

    /// 执行一次调用。失败（参数不对、路径越界、文件不存在、命令退出码非 0……）都是 `is_error` 的结果，不是 `Err`：
    /// 它们要原样回给模型。丢弃这个 future 会终止正在跑的命令；已经开始的文件写入会做完。
    pub async fn call(&self, tool: &str, input: &Value) -> ToolOutput {
        self.call_observed(tool, input, || {}).await
    }

    /// 真正开始执行时通知调用方一次。会修改工作区的工具先取得独占锁。
    pub async fn call_observed(&self, tool: &str, input: &Value, on_start: impl FnOnce()) -> ToolOutput {
        self.call_with_approval(tool, input, None, on_start).await.unwrap_or_else(ToolOutput::error)
    }

    fn shell_input(&self, input: &Value) -> Result<(&ShellInfo, shell::ShellInput), String> {
        let i: shell::ShellInput = parse("Shell", input)?;
        let sh = self.inner.shell.as_ref().ok_or(shell::NO_SHELL)?;
        if i.command.trim().is_empty() {
            return Err("The command is empty.".into());
        }
        Ok((sh, i))
    }

    /// on_start 标志操作已派发；已派发的写入必须等它返回。核对批准的内容失败时回 Err，不记执行审计。
    pub(crate) async fn call_with_approval(
        &self,
        tool: &str,
        input: &Value,
        approved: Option<&Preview>,
        on_start: impl FnOnce(),
    ) -> Result<ToolOutput, String> {
        self.call_with_gate(tool, input, approved, || {
            on_start();
            Ok(())
        })
        .await
    }

    /// 在拿到文件写入或 Shell 的串行锁以后，允许调用方再次核对执行许可。
    pub(crate) async fn call_with_gate(
        &self,
        tool: &str,
        input: &Value,
        approved: Option<&Preview>,
        on_start: impl FnOnce() -> Result<(), String>,
    ) -> Result<ToolOutput, String> {
        let inner = self.inner.clone();
        match tool {
            "Read" => {
                let i: files::ReadInput = parse(tool, input)?;
                on_start()?;
                Ok(blocking(move || files::read(&inner.root, inner.max_image_bytes, &i)).await)
            }
            "Glob" => {
                let i: search::GlobInput = parse(tool, input)?;
                on_start()?;
                Ok(blocking(move || search::glob(&inner.root, &i)).await)
            }
            "Grep" => {
                let i: search::GrepInput = parse(tool, input)?;
                on_start()?;
                Ok(blocking(move || search::grep(&inner.root, &i)).await)
            }
            "Diff" => {
                let i: diff::DiffInput = parse(tool, input)?;
                on_start()?;
                let root = inner.root.clone();
                let prepared = blocking(move || i.prepare(&root)).await;
                Ok(match prepared {
                    Ok(p) => diff::diff(&inner.git, &inner.root, &p).await,
                    Err(why) => ToolOutput::error(why),
                })
            }
            "Write" | "Edit" => {
                let mutation = FileMutation::parse(tool, input)?;
                let failed = if tool == "Write" { "Cannot write" } else { "Cannot edit" };
                let guard = self.mutating.clone().lock_owned().await;
                if let Some(expected) = approved {
                    let fingerprints = expected.fingerprints.clone();
                    let path = expected.detail.path.clone();
                    on_start()?;
                    return blocking(move || {
                        let _guard = guard;
                        let plan = mutation
                            .plan(&inner.root)
                            .ok()
                            .filter(|p| {
                                Some(p.fingerprints()) == fingerprints && path.as_deref() == Some(&p.display_path())
                            })
                            .ok_or_else(|| {
                                "The file changed while waiting for approval. Read the file again and retry.".to_owned()
                            })?;
                        Ok(files::apply(&inner.root, plan, failed))
                    })
                    .await;
                }
                on_start()?;
                Ok(blocking(move || {
                    let _guard = guard;
                    match mutation.plan(&inner.root) {
                        Ok(plan) => files::apply(&inner.root, plan, failed),
                        Err(why) => ToolOutput::error(why),
                    }
                })
                .await)
            }
            "Shell" => {
                let (sh, i) = self.shell_input(input)?;
                let _guard = self.mutating.lock().await;
                on_start()?;
                Ok(shell::run(sh, &inner.root, &inner.env, &i).await)
            }
            _ => Err(format!("Unknown tool: {tool}")),
        }
    }
}

enum FileMutation {
    Write(files::WriteInput),
    Edit(files::EditInput),
}

impl FileMutation {
    fn parse(tool: &str, input: &Value) -> Result<Self, String> {
        match tool {
            "Write" => Ok(Self::Write(parse(tool, input)?)),
            "Edit" => Ok(Self::Edit(parse(tool, input)?)),
            _ => unreachable!(),
        }
    }

    fn kind(&self) -> EditKind {
        match self {
            Self::Write(_) => EditKind::Write,
            Self::Edit(_) => EditKind::Edit,
        }
    }

    fn plan(&self, root: &Path) -> Result<files::WritePlan, String> {
        match self {
            Self::Write(i) => files::plan_write(root, i),
            Self::Edit(i) => files::plan_edit(root, i),
        }
    }
}

/// 这台机器的系统，写进工具说明里。
fn os_name() -> &'static str {
    match std::env::consts::OS {
        "windows" => "Windows",
        "macos" => "macOS",
        "linux" => "Linux",
        other => other,
    }
}

fn path_detail(path: &Path, edit_kind: Option<EditKind>) -> ToolCallDetail {
    ToolCallDetail { path: Some(path.display().to_string()), edit_kind, ..Default::default() }
}

/// 按工具的参数类型解析输入；多余的字段、类型不对都回给模型一句说明。
fn parse<T: DeserializeOwned>(tool: &str, input: &Value) -> Result<T, String> {
    if !input.is_object() {
        return Err(format!("Invalid arguments for {tool}: expected an object."));
    }
    let minima: &[(&str, i64)] = match tool {
        "Read" => &[("offset", 1), ("limit", 1)],
        "Shell" => &[("timeout_ms", 1)],
        "Grep" => &[("head_limit", 1), ("-A", 0), ("-B", 0), ("-C", 0)],
        _ => &[],
    };
    for &(key, minimum) in minima {
        if input[key].as_i64().is_some_and(|n| n < minimum) {
            return Err(format!("Invalid arguments for {tool}: {key} must be at least {minimum}."));
        }
    }
    serde_json::from_value(input.clone()).map_err(|e| format!("Invalid arguments for {tool}: {e}"))
}

/// 在阻塞线程池里跑文件系统的活。任务 panic 时回一个错误结果，不把 panic 带进调用方。
async fn blocking<T: Send + 'static + FromPanic>(f: impl FnOnce() -> T + Send + 'static) -> T {
    match tokio::task::spawn_blocking(f).await {
        Ok(v) => v,
        Err(_) => T::from_panic(),
    }
}

/// [`blocking`] 的任务没跑完（panic）时返回什么。
trait FromPanic {
    fn from_panic() -> Self;
}

const INTERNAL: &str = "The tool failed unexpectedly.";

impl FromPanic for ToolOutput {
    fn from_panic() -> Self {
        ToolOutput::error(INTERNAL)
    }
}

impl<T> FromPanic for Result<T, String> {
    fn from_panic() -> Self {
        Err(INTERNAL.to_string())
    }
}

#[cfg(test)]
mod tests;
