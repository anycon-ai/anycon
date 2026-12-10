//! 镜像 adapter 共用的提示拼接、命令参数限制和能力探测。

use anycon_agent_api::{AdapterError, Result, WorkspaceContext};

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

pub(crate) fn mirrorable(resolution: &Resolution, version: Option<&semver::Version>, min_version: &str) -> bool {
    resolution.prefix_args.is_empty() && version.is_some_and(|version| version_at_least(version, min_version))
}

pub(crate) fn prefix_args(mut args: Vec<String>, mirrored: bool, agent: &str) -> Vec<String> {
    if mirrored && !args.is_empty() {
        tracing::warn!(agent, count = args.len(), "ignoring configured agent arguments for mirror run");
        args.clear();
    }
    args
}
