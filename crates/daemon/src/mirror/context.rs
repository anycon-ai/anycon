//! 在项目节点收集本次拉起的上下文，按工作目录边界和字节预算读取项目说明。

use std::{io::Read, path::Path, time::Duration};

use anycon_agent_api::SpawnRequest;

use super::source::SourceContext;
use crate::{fsopen, gitops::Git, wstools::ShellKind};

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

#[cfg(any(windows, test))]
fn system_root(env: &std::collections::HashMap<String, String>) -> Option<&Path> {
    env.iter().find(|(k, _)| k.eq_ignore_ascii_case("SystemRoot")).map(|(_, root)| Path::new(root))
}

/// `%SystemRoot%\System32\cmd.exe`，各段用 `join` 拼，路径里不能有 `/`：cmd.exe 在自己的整条命令行里找 `/c`，
/// `System32/cmd.exe` 里的 `/cmd.exe` 会被当成 `/c` 开关，接着把 `md.exe" /d /c ver` 当成命令执行，在工作目录里建出一个
/// `.exe` 目录，版本也读不到（在 Windows 11 上实测）。
#[cfg(windows)]
fn cmd_exe(root: &Path) -> std::path::PathBuf {
    root.join("System32").join("cmd.exe")
}

async fn os_version(req: &SpawnRequest) -> Option<String> {
    #[cfg(target_os = "macos")]
    let (program, args) = ("/usr/bin/sw_vers", vec!["-productVersion".into()]);
    #[cfg(all(unix, not(target_os = "macos")))]
    let (program, args) = ("/usr/bin/uname", vec!["-r".into()]);
    #[cfg(windows)]
    let (program, args) = {
        let root = system_root(&req.env)?;
        (cmd_exe(root), vec!["/d".into(), "/c".into(), "ver".into()])
    };
    let out =
        anycon_adapters::common::run_capture(Path::new(&program), &args, &req.env, &req.cwd, Duration::from_secs(1))
            .await;
    out.success().then(|| out.stdout.trim().to_owned())
}

pub(super) async fn collect(req: &SpawnRequest, root: &Path, shell: Option<ShellKind>) -> SourceContext {
    let git = Git::new(req.env.clone());
    let dir = root.to_owned();
    let docs = tokio::task::spawn_blocking(move || (project_doc(&dir, "CLAUDE.md"), project_doc(&dir, "AGENTS.md")));
    let (version, repo, docs) = tokio::join!(
        os_version(req),
        git.at(root).args(["rev-parse", "--is-inside-work-tree"]).secs(1).cap(256).run(),
        docs
    );
    let mut lines = vec![
        format!("OS: {} {}", std::env::consts::OS, version.unwrap_or_default()).trim_end().to_owned(),
        format!("Working directory: {}", root.display()),
    ];
    if let Some(kind) = shell {
        lines.push(format!("Shell: {}", kind.label()));
    }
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

    /// 版本探测不能在工作目录里留下东西，并且确实读到了版本（路径里带 `/` 时 cmd.exe 会建出 `.exe` 目录、读不到版本）。
    #[cfg(windows)]
    #[tokio::test]
    async fn windows_version_probe_reads_the_version_and_leaves_the_directory_alone() {
        let dir = tempfile::tempdir().unwrap();
        let env: std::collections::HashMap<String, String> =
            std::env::vars().map(|(k, v)| (k.to_uppercase(), v)).collect();
        let program = cmd_exe(system_root(&env).unwrap());
        assert!(!program.to_string_lossy().contains('/'), "{}", program.display());
        let args: Vec<String> = vec!["/d".into(), "/c".into(), "ver".into()];
        let out =
            anycon_adapters::common::run_capture(&program, &args, &env, dir.path(), Duration::from_secs(10)).await;
        assert!(out.success() && out.stdout.contains("Windows"), "{out:?}");
        let left: Vec<_> = std::fs::read_dir(dir.path()).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert!(left.is_empty(), "{left:?}");
    }

    #[test]
    fn system_root_accepts_mixed_case_environment_keys() {
        let env = [("sYsTeMrOoT".into(), r"C:\Windows".into())].into();
        assert_eq!(system_root(&env), Some(Path::new(r"C:\Windows")));
    }
}
