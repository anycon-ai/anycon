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

/// `%SystemRoot%\System32\cmd.exe`，各段用 `join` 拼，路径里不能有 `/`：cmd.exe 在自己的整条命令行里找 `/c`，连带引号的
/// 程序路径也算，`System32/cmd.exe` 里的 `/cmd.exe` 会被当成 `/c` 开关，接着把 `md.exe" /d /c ver` 当成命令执行，在工作目录
/// 里建出一个 `.exe` 目录，版本也读不到（在 Windows 11 上实测）。`SystemRoot` 本身写成 `C:/Windows` 时一并换成 `\`。
#[cfg(windows)]
fn cmd_exe(root: &Path) -> std::path::PathBuf {
    let root = std::path::PathBuf::from(root.to_string_lossy().replace('/', "\\"));
    root.join("System32").join("cmd.exe")
}

async fn os_version(req: &SpawnRequest) -> Option<String> {
    os_version_with(&req.env, &req.cwd).await
}

/// 版本探测。Windows 上不在项目目录里跑（`ver` 是内建命令，用不着它），命令行万一被误读也写不进用户的项目。
/// 超时 3 秒：Windows 上 cmd.exe 冷启动或被杀毒软件扫描时 1 秒可能不够，超时只是少一行环境说明。
async fn os_version_with(env: &std::collections::HashMap<String, String>, cwd: &Path) -> Option<String> {
    #[cfg(target_os = "macos")]
    let (program, args, cwd) = (std::path::PathBuf::from("/usr/bin/sw_vers"), vec!["-productVersion".into()], cwd);
    #[cfg(all(unix, not(target_os = "macos")))]
    let (program, args, cwd) = (std::path::PathBuf::from("/usr/bin/uname"), vec!["-r".into()], cwd);
    #[cfg(windows)]
    let (program, args, cwd) = {
        let _ = cwd;
        let root = system_root(env)?;
        (cmd_exe(root), vec!["/d".into(), "/c".into(), "ver".into()], root)
    };
    let out = anycon_adapters::common::run_capture(&program, &args, env, cwd, Duration::from_secs(3)).await;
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

    /// 拉起时真正调用的版本探测：读到版本，并且不在工作目录里留下任何东西（cmd.exe 的路径里带 `/` 时，它会在工作目录里
    /// 建出 `.exe` 目录、读不到版本）。各个系统都跑。
    #[tokio::test]
    async fn version_probe_reads_the_version_and_leaves_the_working_directory_alone() {
        let dir = tempfile::tempdir().unwrap();
        let env: std::collections::HashMap<String, String> =
            std::env::vars().map(|(k, v)| (k.to_uppercase(), v)).collect();
        let version = os_version_with(&env, dir.path()).await;
        assert!(version.as_deref().is_some_and(|v| !v.is_empty()), "{version:?}");
        #[cfg(windows)]
        assert!(version.as_deref().is_some_and(|v| v.contains("Windows")), "{version:?}");
        let left: Vec<_> = std::fs::read_dir(dir.path()).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert!(left.is_empty(), "{left:?}");
    }

    #[cfg(windows)]
    #[test]
    fn cmd_exe_path_has_no_forward_slash_even_when_system_root_does() {
        for root in [r"C:\Windows", "C:/Windows"] {
            let program = cmd_exe(Path::new(root));
            assert!(!program.to_string_lossy().contains('/'), "{}", program.display());
            assert!(program.ends_with(r"System32\cmd.exe"), "{}", program.display());
        }
    }

    #[test]
    fn system_root_accepts_mixed_case_environment_keys() {
        let env = [("sYsTeMrOoT".into(), r"C:\Windows".into())].into();
        assert_eq!(system_root(&env), Some(Path::new(r"C:\Windows")));
    }
}
