//! `Shell`：在会话的工作目录里执行一条命令（docs/spec/daemon.md § 29.6）。
//!
//! - **用哪个 shell**（[`detect_shell`]）：Windows 上先找 `pwsh`（PowerShell 7），没有用 `powershell`（Windows PowerShell 5.1）；
//!   别的系统先找 `bash`，没有用 `sh`。工具说明里写着实际用的是哪个。
//! - **每次调用一个新进程**，cwd 是会话的工作目录，不保留上一次的目录和变量。stdin 是空的。
//! - 进程放进自己的进程树（unix 进程组 / Windows Job Object），工具等命令结束，超时或会话取消时杀掉整个进程组 / Job Object。
//!   unix 上自己 `setsid` 脱离进程组的后代不在其内，进程组杀不到它。
//! - stdout 和 stderr 合在一起，太长时保留头尾（`anycon_adapters::common::run_merged`）。
//! - 环境由调用方给全（和本机 agent 进程拿到的一样），不继承 daemon 自己的。
//!
//! **PowerShell 的三处处理**（[`powershell_script`]）：
//!
//! - 不加载 profile、不交互（`-NoProfile -NonInteractive`）：结果不取决于这台机器上谁的 profile 里写了什么；
//! - 控制台输出编码设成 UTF-8：中文系统上缺省是 GBK，原样读回来是乱码。原生程序自己按别的编码写的输出管不到；
//! - 退出码：`powershell -Command` 自己只回 0 或 1。命令最后一步是原生程序时，把它的退出码原样带出来；
//!   最后一步成功就是 0，和别的 shell 里「退出码是最后一条命令的」一致。
//!
//! 没有沙箱：命令能做的事不受工作目录限制。要不要执行由调用方按 `policy` 决定。

use std::collections::HashMap;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anycon_adapters::common::{run_merged, MergedOutput, MergedSpec};
use anycon_protocol::ToolResultDetail;
use serde::Deserialize;

use super::{ToolContent, ToolOutput};

/// 没给 `timeout_ms` 时的超时。
pub(super) const DEFAULT_TIMEOUT: Duration = Duration::from_secs(120);
/// `timeout_ms` 的上限，更大的按它算。
pub(super) const MAX_TIMEOUT: Duration = Duration::from_secs(600);
/// 输出超过两者之和时，保留开头和结尾各这么多字节。
const OUTPUT_HEAD_BYTES: usize = 128 * 1024;
const OUTPUT_TAIL_BYTES: usize = 128 * 1024;

pub(super) const NO_SHELL: &str = "No shell was found on this machine, so commands cannot be run.";

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ShellInput {
    pub command: String,
    #[serde(default)]
    pub timeout_ms: Option<u64>,
    #[serde(default)]
    pub description: Option<String>,
}

/// 工作区命令所使用的解释器种类。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellKind {
    /// PowerShell 7（`pwsh`）。
    Pwsh,
    /// Windows PowerShell 5.1（`powershell.exe`）。
    WindowsPowerShell,
    /// Bash 命令解释器。
    Bash,
    /// 系统的 POSIX shell。
    Sh,
}

impl ShellKind {
    /// 写进工具说明里的名字。
    pub fn label(self) -> &'static str {
        match self {
            ShellKind::Pwsh => "PowerShell 7 (pwsh)",
            ShellKind::WindowsPowerShell => "Windows PowerShell 5.1",
            ShellKind::Bash => "bash",
            ShellKind::Sh => "sh",
        }
    }

    /// 工具说明末尾多出的一句，告诉模型这个 shell 和它习惯的 bash 哪里不一样。
    pub(super) fn hint(self) -> &'static str {
        match self {
            ShellKind::Pwsh => " Write PowerShell syntax, not bash.",
            ShellKind::WindowsPowerShell => {
                " Write PowerShell syntax, not bash. This version has no && or || between commands: use ';' and \
                 check $LASTEXITCODE or $? instead."
            }
            ShellKind::Bash | ShellKind::Sh => "",
        }
    }
}

/// 解释器种类和实际执行的程序。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellInfo {
    /// 决定命令行参数和脚本语法的解释器种类。
    pub kind: ShellKind,
    /// 可执行文件的绝对路径。
    pub program: PathBuf,
}

/// 在 `PATH` 的各个目录里按顺序找 `names` 中的第一个。相对的目录项跳过：它们按当前目录解析，会找到项目里自带的同名程序。
fn find_in(path_var: &OsStr, names: &[&str]) -> Option<PathBuf> {
    for name in names {
        for dir in std::env::split_paths(path_var) {
            if !dir.is_absolute() {
                continue;
            }
            let candidate = dir.join(name);
            if std::fs::metadata(&candidate).is_ok_and(|md| crate::sys::is_executable(&md)) {
                return Some(candidate);
            }
        }
    }
    None
}

/// 这台机器上执行命令用的 shell。`env` 是命令会拿到的环境（`PATH` 取自它）。一个都找不到返回 `None`。
pub fn detect_shell(env: &HashMap<String, String>) -> Option<ShellInfo> {
    let path = env.iter().find(|(k, _)| k.eq_ignore_ascii_case("PATH")).map(|(_, v)| OsStr::new(v.as_str()));
    let found = |names: &[&str]| path.and_then(|p| find_in(p, names));
    if cfg!(windows) {
        if let Some(program) = found(&["pwsh.exe"]) {
            return Some(ShellInfo { kind: ShellKind::Pwsh, program });
        }
        let builtin = env
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("SYSTEMROOT"))
            .map(|(_, root)| Path::new(root).join(r"System32\WindowsPowerShell\v1.0\powershell.exe"))
            .filter(|p| p.is_file());
        found(&["powershell.exe"]).or(builtin).map(|program| ShellInfo { kind: ShellKind::WindowsPowerShell, program })
    } else {
        let fixed = |p: &str| Some(PathBuf::from(p)).filter(|p| p.is_file());
        if let Some(program) = found(&["bash"]).or_else(|| fixed("/bin/bash")) {
            return Some(ShellInfo { kind: ShellKind::Bash, program });
        }
        found(&["sh"]).or_else(|| fixed("/bin/sh")).map(|program| ShellInfo { kind: ShellKind::Sh, program })
    }
}

/// 命令前面加的：不出进度条（否则它会以 CLIXML 的形式混进 stderr），控制台输出编码设成 UTF-8。没有控制台时设不了，不算错。
const PS_PREAMBLE: &str = "$ProgressPreference = 'SilentlyContinue'; \
try { [Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false); $OutputEncoding = [Console]::OutputEncoding } catch {}";

/// 命令后面加的：最后一步成功就是 0；失败时带出原生程序的退出码，没有就是 1。
const PS_EPILOGUE: &str = "if ($?) { exit 0 } elseif ($LASTEXITCODE) { exit $LASTEXITCODE } else { exit 1 }";

/// 交给 PowerShell `-Command` 的整段脚本（模块说明）。命令自己占中间的几行：它结尾的注释不会吞掉后面那一行。
fn powershell_script(command: &str) -> String {
    format!("{PS_PREAMBLE}\n{command}\n{PS_EPILOGUE}")
}

/// shell 的参数：命令是**一个** argv 元素，里面的引号和空格不会被拆开。
fn invocation(kind: ShellKind, command: &str) -> Vec<String> {
    match kind {
        ShellKind::Bash | ShellKind::Sh => vec!["-c".to_string(), command.to_string()],
        ShellKind::Pwsh | ShellKind::WindowsPowerShell => {
            let mut args: Vec<String> =
                ["-NoLogo", "-NoProfile", "-NonInteractive", "-OutputFormat", "Text", "-Command"]
                    .map(String::from)
                    .into();
            args.push(powershell_script(command));
            args
        }
    }
}

fn effective_timeout(timeout_ms: Option<u64>) -> Duration {
    timeout_ms.map_or(DEFAULT_TIMEOUT, |ms| Duration::from_millis(ms).clamp(Duration::from_secs(1), MAX_TIMEOUT))
}

pub(super) async fn run(
    shell: &ShellInfo,
    cwd: &Path,
    env: &HashMap<String, String>,
    input: &ShellInput,
) -> ToolOutput {
    if input.command.trim().is_empty() {
        return ToolOutput::error("The command is empty.");
    }
    let timeout = effective_timeout(input.timeout_ms);
    let args = invocation(shell.kind, &input.command);
    let out = run_merged(MergedSpec {
        program: &shell.program,
        args: &args,
        env,
        cwd,
        timeout,
        head_bytes: OUTPUT_HEAD_BYTES,
        tail_bytes: OUTPUT_TAIL_BYTES,
    })
    .await;
    render(&out, timeout)
}

/// 命令的结果 → 给模型的文字：输出在前，退出码非 0、超时这些在最后一行注明。
fn render(out: &MergedOutput, timeout: Duration) -> ToolOutput {
    if let Some(why) = &out.spawn_error {
        return ToolOutput::error(format!("The command could not be started: {why}."));
    }
    let mut text = out.text();
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    let is_error = if out.timed_out {
        text.push_str(&format!(
            "[The command did not finish within {} seconds and was terminated, together with everything it started.]",
            timeout.as_secs()
        ));
        true
    } else if let Some(why) = &out.wait_error {
        text.push_str(&format!("[Waiting for the command failed: {why}.]"));
        true
    } else {
        match out.code {
            Some(0) => {
                if text.is_empty() {
                    text.push_str("[The command finished with no output.]");
                }
                false
            }
            Some(code) => {
                text.push_str(&format!("[Exit code: {code}]"));
                true
            }
            None => {
                text.push_str("[The command was killed.]");
                true
            }
        }
    };
    ToolOutput {
        content: vec![ToolContent::Text(text)],
        is_error,
        detail: ToolResultDetail { exit_code: out.code, ..Default::default() },
        changed: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn posix_shells_get_the_command_as_one_argument() {
        let cmd = r#"echo "a b" && printf '%s\n' $HOME"#;
        assert_eq!(invocation(ShellKind::Bash, cmd), ["-c", cmd]);
        assert_eq!(invocation(ShellKind::Sh, cmd), ["-c", cmd]);
    }

    #[test]
    fn powershell_gets_one_script_with_the_command_on_its_own_lines() {
        let cmd = "cargo test # trailing comment";
        for kind in [ShellKind::Pwsh, ShellKind::WindowsPowerShell] {
            let args = invocation(kind, cmd);
            assert_eq!(args[..6], ["-NoLogo", "-NoProfile", "-NonInteractive", "-OutputFormat", "Text", "-Command"]);
            assert_eq!(args.len(), 7);
            let lines: Vec<&str> = args[6].split('\n').collect();
            assert_eq!(lines.len(), 3);
            assert!(lines[0].contains("[Console]::OutputEncoding") && lines[0].contains("$ProgressPreference"));
            assert_eq!(lines[1], cmd);
            assert_eq!(lines[2], PS_EPILOGUE);
        }
    }

    #[test]
    fn the_timeout_has_a_default_a_floor_and_a_ceiling() {
        assert_eq!(effective_timeout(None), DEFAULT_TIMEOUT);
        assert_eq!(effective_timeout(Some(5_000)), Duration::from_secs(5));
        assert_eq!(effective_timeout(Some(1)), Duration::from_secs(1));
        assert_eq!(effective_timeout(Some(u64::MAX)), MAX_TIMEOUT);
    }

    #[test]
    fn results_put_the_output_first_and_the_outcome_last() {
        let t = Duration::from_secs(7);
        let ok = render(&MergedOutput { code: Some(0), head: b"built".to_vec(), ..Default::default() }, t);
        assert_eq!((ok.joined_text().as_str(), ok.is_error, ok.detail.exit_code), ("built\n", false, Some(0)));
        let silent = render(&MergedOutput { code: Some(0), ..Default::default() }, t);
        assert_eq!(silent.joined_text(), "[The command finished with no output.]");
        let failed = render(&MergedOutput { code: Some(101), head: b"error: x\n".to_vec(), ..Default::default() }, t);
        assert_eq!((failed.joined_text().as_str(), failed.is_error), ("error: x\n[Exit code: 101]", true));
        assert_eq!(failed.detail.exit_code, Some(101));
        let slow = render(&MergedOutput { timed_out: true, head: b"partial".to_vec(), ..Default::default() }, t);
        assert!(
            slow.is_error && slow.joined_text().starts_with("partial\n[The command did not finish within 7 seconds")
        );
        let unstarted = render(&MergedOutput { spawn_error: Some("not found".into()), ..Default::default() }, t);
        assert!(unstarted.is_error && unstarted.joined_text().contains("could not be started: not found"));
    }

    #[test]
    fn path_lookup_takes_the_first_match_and_skips_relative_entries() {
        let tmp = tempfile::tempdir().unwrap();
        let (a, b) = (tmp.path().join("a"), tmp.path().join("b"));
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        let exe = |dir: &Path, name: &str| {
            let p = dir.join(name);
            std::fs::write(&p, "").unwrap();
            crate::sys::set_mode_bits(&p, 0o755).unwrap();
            p
        };
        let in_b = exe(&b, "tool");
        let path = std::env::join_paths([Path::new("relative/dir"), Path::new("."), &a, &b]).unwrap();
        assert_eq!(find_in(&path, &["tool"]), Some(in_b));
        let in_a = exe(&a, "tool");
        assert_eq!(find_in(&path, &["missing", "tool"]), Some(in_a));
        assert_eq!(find_in(&path, &["missing"]), None);
        // 目录不算
        std::fs::create_dir(a.join("dir-tool")).unwrap();
        assert_eq!(find_in(&path, &["dir-tool"]), None);
    }

    #[cfg(unix)]
    mod unix {
        use super::*;

        fn sh() -> ShellInfo {
            ShellInfo { kind: ShellKind::Sh, program: PathBuf::from("/bin/sh") }
        }

        fn env() -> HashMap<String, String> {
            HashMap::from([
                ("PATH".to_string(), "/usr/bin:/bin".to_string()),
                ("ANYCON_AGENT".to_string(), "1".to_string()),
            ])
        }

        async fn run_in(cwd: &Path, command: &str, timeout_ms: Option<u64>) -> ToolOutput {
            run(&sh(), cwd, &env(), &ShellInput { command: command.to_string(), timeout_ms, description: None }).await
        }

        #[test]
        fn a_shell_is_found_from_the_path_in_the_given_environment() {
            let found = detect_shell(&env()).expect("a POSIX shell");
            assert!(matches!(found.kind, ShellKind::Bash | ShellKind::Sh));
            assert!(found.program.is_absolute() && found.program.is_file());
            // 没有 PATH 时退到固定的位置
            assert!(detect_shell(&HashMap::new()).is_some());
        }

        #[tokio::test]
        async fn commands_run_in_the_working_directory_with_the_given_environment() {
            let tmp = tempfile::tempdir().unwrap();
            let cwd = crate::sys::canonicalize(tmp.path()).unwrap();
            let out = run_in(&cwd, r#"pwd; echo "agent=$ANYCON_AGENT home=[$HOME]""#, None).await;
            assert!(!out.is_error, "{out:?}");
            assert_eq!(out.joined_text(), format!("{}\nagent=1 home=[]\n", cwd.display()));
        }

        #[tokio::test]
        async fn a_failing_command_reports_its_output_and_exit_code() {
            let tmp = tempfile::tempdir().unwrap();
            let out = run_in(tmp.path(), "echo to-stdout; echo to-stderr >&2; exit 3", None).await;
            assert!(out.is_error);
            assert_eq!(out.detail.exit_code, Some(3));
            let text = out.joined_text();
            assert!(text.contains("to-stdout\n") && text.contains("to-stderr\n"), "{text}");
            assert!(text.ends_with("[Exit code: 3]"), "{text}");
        }

        #[tokio::test]
        async fn a_command_that_outlives_its_timeout_is_terminated() {
            let tmp = tempfile::tempdir().unwrap();
            let began = std::time::Instant::now();
            let out = run_in(tmp.path(), "echo before; sleep 30; echo after", Some(1000)).await;
            assert!(began.elapsed() < Duration::from_secs(10));
            assert!(out.is_error && out.detail.exit_code.is_none(), "{out:?}");
            assert!(out.joined_text().starts_with("before\n[The command did not finish within 1 seconds"), "{out:?}");
        }

        #[tokio::test]
        async fn an_empty_command_is_refused_without_running_anything() {
            let tmp = tempfile::tempdir().unwrap();
            let out = run_in(tmp.path(), "  \n", None).await;
            assert!(out.is_error && out.joined_text() == "The command is empty.", "{out:?}");
        }

        #[tokio::test]
        async fn state_does_not_carry_over_between_calls() {
            let tmp = tempfile::tempdir().unwrap();
            let cwd = crate::sys::canonicalize(tmp.path()).unwrap();
            std::fs::create_dir(cwd.join("sub")).unwrap();
            assert!(!run_in(&cwd, "cd sub; X=1; export X", None).await.is_error);
            let second = run_in(&cwd, r#"pwd; echo "[$X]""#, None).await;
            assert_eq!(second.joined_text(), format!("{}\n[]\n", cwd.display()));
        }
    }

    /// 只在 Windows 上跑：真实的 PowerShell。这些断言对应模块说明里的三处处理。
    #[cfg(windows)]
    mod windows {
        use super::*;

        fn env() -> HashMap<String, String> {
            std::env::vars().collect()
        }

        fn shells() -> Vec<ShellInfo> {
            let env = env();
            let mut found = Vec::new();
            if let Some(s) = detect_shell(&env) {
                found.push(s);
            }
            // 装了 pwsh 的机器上两个都测：5.1 一定在
            let system_root = env.iter().find(|(k, _)| k.eq_ignore_ascii_case("SYSTEMROOT")).map(|(_, v)| v.clone());
            let builtin =
                Path::new(&system_root.expect("SystemRoot")).join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
            if builtin.is_file() && !found.iter().any(|s| s.kind == ShellKind::WindowsPowerShell) {
                found.push(ShellInfo { kind: ShellKind::WindowsPowerShell, program: builtin });
            }
            found
        }

        async fn run_with(shell: &ShellInfo, cwd: &Path, command: &str, timeout_ms: Option<u64>) -> ToolOutput {
            run(shell, cwd, &env(), &ShellInput { command: command.to_string(), timeout_ms, description: None }).await
        }

        #[test]
        fn powershell_is_found_on_every_windows_machine() {
            let found = detect_shell(&env()).expect("PowerShell");
            assert!(matches!(found.kind, ShellKind::Pwsh | ShellKind::WindowsPowerShell));
            assert!(found.program.is_file());
        }

        #[tokio::test]
        async fn commands_run_in_the_working_directory_and_keep_their_quoting() {
            let tmp = tempfile::tempdir().unwrap();
            let cwd = crate::sys::canonicalize(tmp.path()).unwrap();
            for shell in shells() {
                let out = run_with(&shell, &cwd, "(Get-Location).Path", None).await;
                assert!(!out.is_error, "{shell:?}: {out:?}");
                assert_eq!(out.joined_text().trim(), cwd.display().to_string(), "{shell:?}");
                let quoted = run_with(&shell, &cwd, r#"Write-Output "a  b" 'c "d" e' ('x' + '|' + 'y')"#, None).await;
                assert_eq!(quoted.joined_text().replace("\r\n", "\n"), "a  b\nc \"d\" e\nx|y\n", "{shell:?}");
            }
        }

        #[tokio::test]
        async fn output_comes_back_as_utf8() {
            let tmp = tempfile::tempdir().unwrap();
            for shell in shells() {
                let out = run_with(&shell, tmp.path(), "Write-Output 'héllo 你好'", None).await;
                assert_eq!(out.joined_text().trim(), "héllo 你好", "{shell:?}");
            }
        }

        #[tokio::test]
        async fn the_exit_code_of_a_native_program_comes_through() {
            let tmp = tempfile::tempdir().unwrap();
            for shell in shells() {
                let failed = run_with(&shell, tmp.path(), "cmd /c exit 7", None).await;
                assert!(failed.is_error, "{shell:?}: {failed:?}");
                assert_eq!(failed.detail.exit_code, Some(7), "{shell:?}");
                assert!(failed.joined_text().ends_with("[Exit code: 7]"), "{shell:?}: {failed:?}");
                // 最后一步成功：0，和前面某一步的退出码无关
                let recovered = run_with(&shell, tmp.path(), "cmd /c exit 3; Write-Output done", None).await;
                assert!(!recovered.is_error, "{shell:?}: {recovered:?}");
                assert_eq!(recovered.detail.exit_code, Some(0), "{shell:?}");
                // cmdlet 失败没有退出码：1
                let cmdlet = run_with(&shell, tmp.path(), r"Get-Item 'C:\no\such\path-anycon'", None).await;
                assert!(cmdlet.is_error, "{shell:?}: {cmdlet:?}");
                assert_eq!(cmdlet.detail.exit_code, Some(1), "{shell:?}");
                // 命令自己 `exit`
                let explicit = run_with(&shell, tmp.path(), "exit 42", None).await;
                assert_eq!(explicit.detail.exit_code, Some(42), "{shell:?}");
            }
        }

        #[tokio::test]
        async fn stderr_is_merged_in_as_plain_text() {
            let tmp = tempfile::tempdir().unwrap();
            for shell in shells() {
                let out = run_with(
                    &shell,
                    tmp.path(),
                    "[Console]::Out.WriteLine('to-out'); [Console]::Error.WriteLine('to-err'); Write-Progress -Activity 'x'",
                    None,
                )
                .await;
                let text = out.joined_text();
                assert!(text.contains("to-out") && text.contains("to-err"), "{shell:?}: {text}");
                assert!(!text.contains("CLIXML"), "{shell:?}: {text}");
            }
        }

        #[tokio::test]
        async fn a_command_that_outlives_its_timeout_is_terminated_with_its_children() {
            let tmp = tempfile::tempdir().unwrap();
            for shell in shells() {
                let began = std::time::Instant::now();
                let out =
                    run_with(&shell, tmp.path(), "Write-Output before; ping -n 60 127.0.0.1 | Out-Null", Some(3000))
                        .await;
                assert!(began.elapsed() < Duration::from_secs(30), "{shell:?}");
                assert!(
                    out.is_error && out.joined_text().contains("did not finish within 3 seconds"),
                    "{shell:?}: {out:?}"
                );
            }
        }
    }
}
