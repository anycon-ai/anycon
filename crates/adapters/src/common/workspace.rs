//! 镜像 adapter 共用的提示拼接、命令参数限制和能力探测。

use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};

use anycon_agent_api::{AdapterError, Result, WorkspaceContext};
use anycon_protocol::{AgentInputKind, Event};

use super::{version_at_least, Resolution};

pub(crate) fn prompt(
    context: &WorkspaceContext,
    tool_prefix: &str,
    project: Option<&str>,
    scratch_directory: &str,
    extra_instructions: Option<&str>,
) -> Result<String> {
    let instructions = format!(
        "The project is on another machine. Read and write files and run commands only with the {tool_prefix}* tools. \
         Paths refer to that machine: use paths relative to the project's working directory there, or absolute paths \
         on that machine. The working directory of this local process is {scratch_directory} that has nothing \
         to do with the project; never use it in a path. There are no project files on this machine."
    );
    let prompt = [
        Some(instructions.as_str()),
        extra_instructions,
        Some(context.environment.as_str()),
        project,
        context.system_prompt_append.as_deref(),
    ]
    .into_iter()
    .flatten()
    .filter(|part| !part.is_empty())
    .collect::<Vec<_>>()
    .join("\n\n");
    if prompt.contains('\0') {
        return Err(AdapterError::Spawn("workspace context contains a NUL byte".into()));
    }
    Ok(prompt)
}

/// 镜像运行拉起之后报告给 daemon 的事件：交给 agent 的说明全文（[`prompt`] 的结果）。目标节点把它记进会话历史，
/// 用户据此读到 agent 实际收到的原文（docs/spec/daemon.md § 31）。
pub(crate) fn instructions_event(text: String) -> Event {
    Event::AgentInput {
        kind: AgentInputKind::MirrorInstructions,
        text,
        message_ids: Vec::new(),
        request_id: None,
        truncated: false,
    }
}

pub(crate) fn mirrorable(resolution: &Resolution, version: Option<&semver::Version>, min_version: &str) -> bool {
    mirror_command_supported(&resolution.prefix_args)
        && version.is_some_and(|version| version_at_least(version, min_version))
}

pub(crate) fn mirror_command_supported(args: &[String]) -> bool {
    args.is_empty()
}

pub(crate) fn prefix_args(mut args: Vec<String>, mirrored: bool, agent: &str) -> Vec<String> {
    if mirrored && !mirror_command_supported(&args) {
        tracing::warn!(agent, count = args.len(), "ignoring configured agent arguments for mirror run");
        args.clear();
    }
    args
}

/// 每代进程各用一个文件。退出和拉起失败都通过同一处释放，旧进程收尾时不会删到新一代的提示。
pub(crate) struct PromptFile {
    path: PathBuf,
    /// 写进文件的全文。
    text: String,
}

impl PromptFile {
    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    pub(crate) fn text(&self) -> &str {
        &self.text
    }

    pub(crate) fn write(cwd: &Path, prompt: &str) -> Result<Self> {
        let path = std::path::absolute(cwd)
            .map_err(|e| AdapterError::Spawn(format!("could not resolve mirror prompt directory: {e}")))?
            .join(format!("prompt-{}.md", uuid::Uuid::new_v4()));
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let fail = |e| AdapterError::Spawn(format!("could not write mirror prompt file: {e}"));
        let mut file = options.open(&path).map_err(fail)?;
        let prompt_file = Self { path, text: prompt.to_string() };
        let result = file.write_all(prompt.as_bytes());
        drop(file);
        result.map_err(fail)?;
        Ok(prompt_file)
    }
}

impl Drop for PromptFile {
    fn drop(&mut self) {
        if let Err(error) = std::fs::remove_file(&self.path) {
            if error.kind() != std::io::ErrorKind::NotFound {
                tracing::warn!(%error, "could not remove mirror prompt file");
            }
        }
    }
}
