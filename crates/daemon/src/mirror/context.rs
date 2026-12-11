//! 在项目节点收集本次拉起的上下文，按工作目录边界和字节预算读取项目说明。

use std::{io::Read, path::Path};

use anycon_agent_api::SpawnRequest;
use anycon_protocol::NodeOs;

use super::source::SourceContext;
use crate::{fsopen, gitops::Git, node_os, wstools::ShellKind};

const DOC_BYTES: usize = 32 * 1024;

fn project_doc(root: &Path, name: &str) -> Option<String> {
    let path = crate::sys::canonicalize(root.join(name)).ok()?;
    let file = fsopen::open_file_in(&path, root).ok()?;
    let mut bytes = Vec::new();
    file.take(DOC_BYTES as u64 + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() <= DOC_BYTES {
        return String::from_utf8(bytes).ok();
    }
    const SUFFIX: &str = "\n[truncated]";
    bytes.truncate(DOC_BYTES - SUFFIX.len());
    let len = match std::str::from_utf8(&bytes) {
        Ok(s) => s.len(),
        Err(e) if e.error_len().is_none() => e.valid_up_to(),
        Err(_) => return None,
    };
    bytes.truncate(len);
    bytes.extend_from_slice(SUFFIX.as_bytes());
    String::from_utf8(bytes).ok()
}

fn environment_lines(root: &Path, shell: Option<ShellKind>, os: Option<&NodeOs>) -> Vec<String> {
    let mut lines = Vec::new();
    if let Some(os) = os {
        lines.push(format!("OS: {}", node_os::display(os)));
    }
    lines.push(format!("Working directory: {}", root.display()));
    if let Some(kind) = shell {
        lines.push(format!("Shell: {}", kind.label()));
    }
    lines
}

pub(super) async fn collect(req: &SpawnRequest, root: &Path, shell: Option<ShellKind>) -> SourceContext {
    let git = Git::new(req.env.clone());
    let dir = root.to_owned();
    let docs = tokio::task::spawn_blocking(move || (project_doc(&dir, "CLAUDE.md"), project_doc(&dir, "AGENTS.md")));
    let (repo, docs) =
        tokio::join!(git.at(root).args(["rev-parse", "--is-inside-work-tree"]).secs(1).cap(256).run(), docs);
    let mut lines = environment_lines(root, shell, node_os::cached());
    if let Ok(out) = repo {
        if out.success() {
            let inside = out.text();
            lines.push(format!("Git work tree: {inside}"));
            if inside == "true" {
                if let Ok(branch) =
                    git.at(root).args(["symbolic-ref", "--quiet", "--short", "HEAD"]).secs(1).cap(4096).run().await
                {
                    if branch.success() {
                        lines.push(format!("Git branch: {}", branch.text()));
                    }
                }
            }
        } else if out.err_tail(512).contains("not a git repository") {
            lines.push("Git work tree: false".into());
        }
    }
    let (claude_md, agents_md) = docs.unwrap_or_default();
    SourceContext {
        environment: lines.join("\n"),
        claude_md,
        agents_md,
        system_prompt_append: req.settings.system_prompt_append.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn environment_includes_os_version_and_machine_architecture() {
        let root = Path::new("project");
        let os = NodeOs {
            name: "Windows 11 Pro".into(),
            version: Some("11 (26300)".into()),
            arch: "aarch64".into(),
            daemon_arch: Some("x86_64".into()),
        };
        assert_eq!(
            environment_lines(root, None, Some(&os)),
            ["OS: Windows 11 Pro 11 (26300), aarch64", "Working directory: project"]
        );
        assert_eq!(environment_lines(root, None, None), ["Working directory: project"]);
    }
}
