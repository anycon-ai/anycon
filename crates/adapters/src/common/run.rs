//! 带超时的一次性子进程调用（`--version`、`auth status`、`type -a` 这类）。
//!
//! stdout / stderr 各只保留前 [`MAX_CAPTURE_BYTES`] 字节（超出的部分读掉丢弃，不让子进程卡在写管道上），
//! 子进程放进自己的进程组（Windows：Job Object，见 [`super::proctree`]），超时或 leader 退出时整组清掉
//! （nvm / volta 的 shim 会再起一层 node）。leader 被回收之后不再对这个 pid / pgid 发信号（pid 可能已被复用），见 `child::Reaped`。
//! cwd 缺省（目录不存在）时用系统临时目录，**绝不继承 daemon 当前所在的目录**（可能是用户的家目录或项目）。
//!
//! [`run_merged`] 是给「执行命令」这类工具用的变体：两个输出流合并、保留头尾、可以取消，工作目录不存在时不执行。

use std::collections::{HashMap, VecDeque};
use std::path::Path;
use std::process::Stdio;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;

use super::child::Reaped;
use super::proctree::Tree;

/// 每个输出流最多保留的字节数。
pub const MAX_CAPTURE_BYTES: usize = 1024 * 1024;

#[derive(Debug, Clone, Default)]
pub struct RunOutput {
    /// 正常退出时的退出码；被信号杀死时为 `None`。
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub timed_out: bool,
    /// 起不来（找不到、无权限…）时的原因。
    pub spawn_error: Option<String>,
    /// 已起进程，但等待它退出时出错。
    pub wait_error: Option<String>,
    /// stdout 或 stderr 超过 [`MAX_CAPTURE_BYTES`]，被截断了。
    pub truncated: bool,
}

impl RunOutput {
    pub fn success(&self) -> bool {
        self.code == Some(0) && !self.timed_out && self.spawn_error.is_none() && self.wait_error.is_none()
    }

    /// 一句话描述失败原因，给 `AgentIssue.message` 用。
    pub fn failure_reason(&self) -> String {
        if let Some(e) = &self.spawn_error {
            return format!("failed to start: {e}");
        }
        if let Some(e) = &self.wait_error {
            return format!("failed to wait for the process: {e}");
        }
        if self.timed_out {
            return "timed out".to_string();
        }
        let tail = super::truncate_bytes(self.stderr.trim(), 200);
        match (self.code, tail.is_empty()) {
            (Some(c), true) => format!("exited with code {c}"),
            (Some(c), false) => format!("exited with code {c}: {tail}"),
            (None, _) => "killed by signal".to_string(),
        }
    }
}

#[derive(Default)]
struct Capture {
    bytes: Vec<u8>,
    truncated: bool,
}

impl Capture {
    /// 读到 EOF；超限后继续排空管道。超时取消时已捕获的内容仍可用于诊断。
    async fn read(&mut self, mut reader: impl AsyncRead + Unpin) {
        let mut chunk = [0u8; 8192];
        while let Ok(n) = reader.read(&mut chunk).await {
            if n == 0 {
                break;
            }
            let room = MAX_CAPTURE_BYTES.saturating_sub(self.bytes.len());
            self.bytes.extend_from_slice(&chunk[..n.min(room)]);
            self.truncated |= n > room;
        }
    }
}

/// 运行 `program args…`：清空继承的环境，只用 `env`；stdin 为空；超时即杀（整个进程组）。
pub async fn run_capture(
    program: &Path,
    args: &[String],
    env: &HashMap<String, String>,
    cwd: &Path,
    timeout: Duration,
) -> RunOutput {
    run_capture_with_input(program, args, env, cwd, timeout, None).await
}

/// 和 run_capture 使用同一个进程组及超时，允许一次性写入协议请求后关 stdin。
pub(crate) async fn run_capture_with_input(
    program: &Path,
    args: &[String],
    env: &HashMap<String, String>,
    cwd: &Path,
    timeout: Duration,
    input: Option<&str>,
) -> RunOutput {
    let mut cmd = Command::new(program);
    cmd.args(args)
        .env_clear()
        .envs(env)
        .stdin(if input.is_some() { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    super::proctree::isolate(&mut cmd);
    if cwd.is_dir() {
        cmd.current_dir(cwd);
    } else {
        cmd.current_dir(super::neutral_cwd());
    }
    // ETXTBSY：刚写完的脚本可能被别的线程 fork 时短暂继承了写句柄（测试里常见），稍等重试。
    let mut attempts = 0;
    let mut child = loop {
        match cmd.spawn() {
            Ok(c) => break c,
            Err(e) if e.kind() == std::io::ErrorKind::ExecutableFileBusy && attempts < 50 => {
                attempts += 1;
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            Err(e) => return RunOutput { spawn_error: Some(e.to_string()), ..Default::default() },
        }
    };
    let tree = Tree::attach(&child);
    let stdin = child.stdin.take();
    let (stdout, stderr) = (child.stdout.take().expect("piped stdout"), child.stderr.take().expect("piped stderr"));
    let reap = Reaped::default();
    let mut out = Capture::default();
    let mut err = Capture::default();
    let work = async {
        // leader 一退出就清掉进程组，免得后台进程拖住管道。reap 防止超时分支再向已回收的进程发信号。
        let wait = async {
            let status = reap.wait(&mut child).await;
            tree.kill();
            status
        };
        let write = async move {
            if let (Some(mut stdin), Some(input)) = (stdin, input) {
                let _ = stdin.write_all(input.as_bytes()).await;
            }
        };
        let (_, _, _, status) = tokio::join!(out.read(stdout), err.read(stderr), write, wait);
        status
    };
    let mut result = match tokio::time::timeout(timeout, work).await {
        Ok(Ok(status)) => RunOutput { code: status.code(), ..Default::default() },
        Ok(Err(e)) => RunOutput { wait_error: Some(e.to_string()), ..Default::default() },
        Err(_) => {
            if reap.signal_if_alive(|| tree.kill()) {
                let _ = tokio::time::timeout(Duration::from_secs(1), reap.wait(&mut child)).await;
            }
            RunOutput { timed_out: true, ..Default::default() }
        }
    };
    result.stdout = String::from_utf8_lossy(&out.bytes).into_owned();
    result.stderr = String::from_utf8_lossy(&err.bytes).into_owned();
    result.truncated = out.truncated || err.truncated;
    result
}

/// [`run_merged`] 的参数。
pub struct MergedSpec<'a> {
    pub program: &'a Path,
    pub args: &'a [String],
    /// 子进程的全部环境（继承的环境被清空）。
    pub env: &'a HashMap<String, String>,
    /// 必须是存在的目录。不是就不拉起：命令不会退到别的目录里执行。
    pub cwd: &'a Path,
    pub timeout: Duration,
    /// 输出超过 `head_bytes + tail_bytes` 时，保留开头和结尾各这么多字节。
    pub head_bytes: usize,
    pub tail_bytes: usize,
}

/// [`run_merged`] 的结果。
#[derive(Debug, Clone, Default)]
pub struct MergedOutput {
    /// 正常退出时的退出码；被杀死时为 `None`。
    pub code: Option<i32>,
    /// stdout 和 stderr 按到达顺序合并之后的开头一段。
    pub head: Vec<u8>,
    /// 输出超过 `head_bytes` 之后的结尾一段；没超过为空。
    pub tail: Vec<u8>,
    /// 头尾之间丢掉的字节数。
    pub dropped: u64,
    pub timed_out: bool,
    /// 起不来（找不到、无权限、工作目录不存在…）时的原因。
    pub spawn_error: Option<String>,
    /// 已起进程，但等待它退出时出错。
    pub wait_error: Option<String>,
}

impl MergedOutput {
    /// 输出的文字（不是合法 UTF-8 的字节换成替换字符）。丢过字节时在头尾之间插一行说明。
    pub fn text(&self) -> String {
        if self.dropped == 0 {
            // 头尾相接：先拼字节再转，免得接缝处被切开的字符变成两个替换字符
            let mut all = Vec::with_capacity(self.head.len() + self.tail.len());
            all.extend_from_slice(&self.head);
            all.extend_from_slice(&self.tail);
            return String::from_utf8_lossy(&all).into_owned();
        }
        format!(
            "{}\n… [{} bytes of output omitted] …\n{}",
            String::from_utf8_lossy(&self.head),
            self.dropped,
            String::from_utf8_lossy(&self.tail)
        )
    }
}

/// 开头 `head_max` 字节和结尾 `tail_max` 字节，中间的丢掉并计数。
struct HeadTail {
    head: Vec<u8>,
    tail: VecDeque<u8>,
    dropped: u64,
    head_max: usize,
    tail_max: usize,
}

impl HeadTail {
    fn push(&mut self, bytes: &[u8]) {
        let room = self.head_max.saturating_sub(self.head.len());
        let (to_head, rest) = bytes.split_at(bytes.len().min(room));
        self.head.extend_from_slice(to_head);
        if rest.len() >= self.tail_max {
            self.dropped += (self.tail.len() + rest.len() - self.tail_max) as u64;
            self.tail.clear();
            self.tail.extend(&rest[rest.len() - self.tail_max..]);
        } else {
            let over = (self.tail.len() + rest.len()).saturating_sub(self.tail_max);
            self.tail.drain(..over);
            self.dropped += over as u64;
            self.tail.extend(rest);
        }
    }
}

/// 把一条管道读到 EOF，读到的都交给 `sink`。
async fn pump(mut reader: impl AsyncRead + Unpin, sink: &Mutex<HeadTail>) {
    let mut chunk = [0u8; 8192];
    while let Ok(n) = reader.read(&mut chunk).await {
        if n == 0 {
            break;
        }
        sink.lock().unwrap_or_else(PoisonError::into_inner).push(&chunk[..n]);
    }
}

/// [`run_merged`] 的 future 被丢弃时（调用方取消了这次调用），leader 还没被回收就清掉整棵进程树。
struct KillOnDrop<'a> {
    tree: &'a Tree,
    reap: &'a Reaped,
}

impl Drop for KillOnDrop<'_> {
    fn drop(&mut self) {
        self.reap.signal_if_alive(|| self.tree.kill());
    }
}

/// 给「执行命令」这类工具用的一次性调用。和 [`run_capture`] 一样清空继承的环境、stdin 为空、进程放进自己的进程组
/// （Windows：Job Object）、超时或 leader 退出时整组清掉。不同的三处：
///
/// - stdout 和 stderr 按到达顺序合并成一份（两条管道各自读，顺序是读到的顺序，不是写出的顺序）；
/// - 超过上限时保留**开头和结尾**：构建和测试的错误通常在最后；
/// - 这个 future 被丢弃时也清掉进程树，调用方可以随时取消。
pub async fn run_merged(spec: MergedSpec<'_>) -> MergedOutput {
    if !spec.cwd.is_dir() {
        return MergedOutput {
            spawn_error: Some("the working directory does not exist".to_string()),
            ..Default::default()
        };
    }
    let mut cmd = Command::new(spec.program);
    cmd.args(spec.args)
        .env_clear()
        .envs(spec.env)
        .current_dir(spec.cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    super::proctree::isolate(&mut cmd);
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => return MergedOutput { spawn_error: Some(e.to_string()), ..Default::default() },
    };
    let tree = Tree::attach(&child);
    let (stdout, stderr) = (child.stdout.take().expect("piped stdout"), child.stderr.take().expect("piped stderr"));
    let reap = Reaped::default();
    let guard = KillOnDrop { tree: &tree, reap: &reap };
    let sink = Mutex::new(HeadTail {
        head: Vec::new(),
        tail: VecDeque::new(),
        dropped: 0,
        head_max: spec.head_bytes,
        tail_max: spec.tail_bytes,
    });
    let work = async {
        // leader 一退出就清掉进程组：留下的后台进程攥着管道的话，读取永远不会结束
        let wait = async {
            let status = reap.wait(&mut child).await;
            tree.kill();
            status
        };
        let (_, _, status) = tokio::join!(pump(stdout, &sink), pump(stderr, &sink), wait);
        status
    };
    let mut result = match tokio::time::timeout(spec.timeout, work).await {
        Ok(Ok(status)) => MergedOutput { code: status.code(), ..Default::default() },
        Ok(Err(e)) => MergedOutput { wait_error: Some(e.to_string()), ..Default::default() },
        Err(_) => {
            if reap.signal_if_alive(|| tree.kill()) {
                let _ = tokio::time::timeout(Duration::from_secs(1), reap.wait(&mut child)).await;
            }
            MergedOutput { timed_out: true, ..Default::default() }
        }
    };
    drop(guard);
    let captured = sink.into_inner().unwrap_or_else(PoisonError::into_inner);
    result.head = captured.head;
    result.tail = captured.tail.into();
    result.dropped = captured.dropped;
    result
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn env() -> HashMap<String, String> {
        HashMap::from([("PATH".to_string(), "/usr/bin:/bin".to_string())])
    }

    #[tokio::test]
    async fn captures_stdout_and_code() {
        let out = run_capture(
            Path::new("/bin/sh"),
            &["-c".into(), "echo hi; echo oops >&2; exit 3".into()],
            &env(),
            Path::new("/"),
            Duration::from_secs(5),
        )
        .await;
        assert_eq!(out.code, Some(3));
        assert_eq!(out.stdout.trim(), "hi");
        assert_eq!(out.stderr.trim(), "oops");
        assert!(!out.success());
        assert!(out.failure_reason().contains("oops"));
    }

    #[tokio::test]
    async fn times_out() {
        let out = run_capture(
            Path::new("/bin/sh"),
            &["-c".into(), "sleep 5".into()],
            &env(),
            Path::new("/"),
            Duration::from_millis(100),
        )
        .await;
        assert!(out.timed_out);
        assert_eq!(out.failure_reason(), "timed out");
    }

    #[tokio::test]
    async fn no_killpg_on_timeout_once_the_leader_was_reaped() {
        // leader 立刻退出（被回收，回收时清一次进程组），但它留下的后台进程自己 `setsid` 逃出了进程组，
        // 还攥着 stdout 管道，所以读取一直不结束，直到超时。超时分支此时不能再对这个（可能已被复用的）pid 发 killpg。
        let tmp = tempfile::tempdir().unwrap();
        let pidfile = tmp.path().join("leader.pid");
        let ready = tmp.path().join("escaped");
        // 等后台进程 `setsid` 完（写出 ready 文件）再让 leader 退出，免得它还在组里时被回收时那次 killpg 一并杀掉
        let script = format!(
            "echo $$ > '{pid}'; perl -e 'use POSIX; POSIX::setsid(); open(F, \">\", $ARGV[0]); close F; sleep 3' '{ready}' & \
             while [ ! -e '{ready}' ]; do sleep 0.05; done; exit 0",
            pid = pidfile.display(),
            ready = ready.display()
        );
        let out = run_capture(
            Path::new("/bin/sh"),
            &["-c".into(), script],
            &HashMap::from([("PATH".to_string(), "/usr/bin:/bin:/usr/local/bin".to_string())]),
            Path::new("/"),
            Duration::from_millis(1500),
        )
        .await;
        assert!(out.timed_out, "{out:?}");
        let pid: u32 = std::fs::read_to_string(&pidfile).unwrap().trim().parse().unwrap();
        let n = crate::common::proctree::KILL_LOG
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .filter(|p| **p == pid)
            .count();
        assert_eq!(n, 1, "only the cleanup right after the reaping may killpg pid {pid}");
    }

    #[tokio::test]
    async fn timeout_with_a_live_leader_still_kills_the_group_once() {
        let tmp = tempfile::tempdir().unwrap();
        let pidfile = tmp.path().join("leader.pid");
        let script = format!("echo $$ > '{}'; sleep 5", pidfile.display());
        let out = run_capture(
            Path::new("/bin/sh"),
            &["-c".into(), script],
            &env(),
            Path::new("/"),
            Duration::from_millis(400),
        )
        .await;
        assert!(out.timed_out);
        let pid: u32 = std::fs::read_to_string(&pidfile).unwrap().trim().parse().unwrap();
        let n = crate::common::proctree::KILL_LOG
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .filter(|p| **p == pid)
            .count();
        assert_eq!(n, 1, "the leader was alive at the deadline: exactly one killpg");
    }

    #[tokio::test]
    async fn missing_binary() {
        let out = run_capture(Path::new("/no/such/bin"), &[], &env(), Path::new("/"), Duration::from_secs(1)).await;
        assert!(out.spawn_error.is_some());
        assert!(out.failure_reason().starts_with("failed to start"));
    }

    #[tokio::test]
    async fn env_is_not_inherited() {
        std::env::set_var("ANYCON_TEST_LEAK", "1");
        let out = run_capture(
            Path::new("/bin/sh"),
            &["-c".into(), "echo \"[$ANYCON_TEST_LEAK]\"".into()],
            &env(),
            Path::new("/"),
            Duration::from_secs(5),
        )
        .await;
        assert_eq!(out.stdout.trim(), "[]");
    }

    fn merged<'a>(args: &'a [String], env: &'a HashMap<String, String>, cwd: &'a Path, ms: u64) -> MergedSpec<'a> {
        MergedSpec {
            program: Path::new("/bin/sh"),
            args,
            env,
            cwd,
            timeout: Duration::from_millis(ms),
            head_bytes: 4096,
            tail_bytes: 4096,
        }
    }

    #[tokio::test]
    async fn merged_output_interleaves_both_streams_and_keeps_the_exit_code() {
        let args = ["-c".to_string(), "echo a; sleep 0.2; echo b >&2; sleep 0.2; echo c; exit 4".to_string()];
        let out = run_merged(merged(&args, &env(), Path::new("/"), 5000)).await;
        assert_eq!(out.code, Some(4));
        assert_eq!(out.text(), "a\nb\nc\n");
        assert_eq!((out.dropped, out.timed_out), (0, false));
    }

    #[tokio::test]
    async fn merged_output_keeps_the_head_and_the_tail_of_a_long_output() {
        let args = ["-c".to_string(), "i=0; while [ $i -lt 5000 ]; do echo line-$i; i=$((i+1)); done".to_string()];
        let e = env();
        let mut spec = merged(&args, &e, Path::new("/"), 20_000);
        (spec.head_bytes, spec.tail_bytes) = (64, 64);
        let out = run_merged(spec).await;
        assert_eq!(out.code, Some(0));
        assert_eq!((out.head.len(), out.tail.len()), (64, 64));
        let total: u64 = (0..5000).map(|i| format!("line-{i}\n").len() as u64).sum();
        assert_eq!(out.dropped, total - 128);
        let text = out.text();
        assert!(text.starts_with("line-0\nline-1\n"), "{text}");
        assert!(text.ends_with("line-4998\nline-4999\n"), "{text}");
        assert!(text.contains(&format!("[{} bytes of output omitted]", total - 128)), "{text}");
    }

    #[test]
    fn head_and_tail_that_meet_are_joined_before_decoding() {
        // 「é」的两个字节正好被头尾的边界切开
        let out = MergedOutput { head: vec![b'a', 0xC3], tail: vec![0xA9, b'b'], ..Default::default() };
        assert_eq!(out.text(), "aéb");
    }

    #[tokio::test]
    async fn merged_run_times_out_and_kills_the_group() {
        let args = ["-c".to_string(), "echo started; sleep 5".to_string()];
        let out = run_merged(merged(&args, &env(), Path::new("/"), 300)).await;
        assert!(out.timed_out);
        assert_eq!(out.code, None);
        assert_eq!(out.text(), "started\n");
    }

    #[tokio::test]
    async fn merged_run_refuses_a_missing_working_directory() {
        let args = ["-c".to_string(), "echo ran".to_string()];
        let out = run_merged(merged(&args, &env(), Path::new("/no/such/dir"), 5000)).await;
        assert!(out.spawn_error.is_some(), "{out:?}");
        assert!(out.head.is_empty());
    }

    /// 进程还在跑。已经被杀、只是还没被回收的（僵尸）不算：`kill(pid, 0)` 对它仍然成功，所以再看一眼状态。
    fn running(pid: i32) -> bool {
        if nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid), None).is_err() {
            return false;
        }
        let stat = std::process::Command::new("/bin/ps").args(["-o", "stat=", "-p", &pid.to_string()]).output();
        stat.is_ok_and(|o| {
            let s = String::from_utf8_lossy(&o.stdout);
            !s.trim().is_empty() && !s.trim().starts_with('Z')
        })
    }

    #[tokio::test]
    async fn dropping_a_merged_run_kills_the_whole_group() {
        let tmp = tempfile::tempdir().unwrap();
        let pids = tmp.path().join("pids");
        // leader 和它派生的一个后台进程都写下自己的 pid
        let script = format!("sleep 30 & echo $$ $! > '{}'; wait", pids.display());
        let args = ["-c".to_string(), script];
        let e = env();
        let mut run = Box::pin(run_merged(merged(&args, &e, Path::new("/"), 30_000)));
        let started = async {
            while std::fs::read_to_string(&pids).map_or(true, |s| !s.ends_with('\n')) {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        };
        tokio::select! {
            out = &mut run => panic!("the command finished on its own: {out:?}"),
            _ = started => {}
        }
        let both: Vec<i32> =
            std::fs::read_to_string(&pids).unwrap().split_whitespace().map(|p| p.parse().unwrap()).collect();
        assert_eq!(both.len(), 2);
        assert!(both.iter().all(|p| running(*p)));
        // 丢弃这个 future：等价于调用方取消
        drop(run);
        for _ in 0..100 {
            if !both.iter().any(|p| running(*p)) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("processes {both:?} survived the cancelled call");
    }
}

#[cfg(all(test, windows))]
mod windows_tests {
    use super::*;

    fn cmd_exe() -> std::path::PathBuf {
        std::env::var_os("ComSpec").map(Into::into).unwrap_or_else(|| r"C:\Windows\System32\cmd.exe".into())
    }

    fn env() -> HashMap<String, String> {
        std::env::vars().collect()
    }

    #[tokio::test]
    async fn merged_output_has_both_streams_and_the_exit_code() {
        let args = ["/D".to_string(), "/C".to_string(), "echo a& echo b 1>&2& exit /b 3".to_string()];
        let cwd = std::env::temp_dir();
        let out = run_merged(MergedSpec {
            program: &cmd_exe(),
            args: &args,
            env: &env(),
            cwd: &cwd,
            timeout: Duration::from_secs(20),
            head_bytes: 4096,
            tail_bytes: 4096,
        })
        .await;
        assert_eq!(out.code, Some(3), "{out:?}");
        let text = out.text();
        assert!(text.contains('a') && text.contains('b'), "{text}");
    }

    #[tokio::test]
    async fn merged_run_times_out_and_terminates_the_job() {
        // `ping -n 30` 大约跑 29 秒
        let args = ["/D".to_string(), "/C".to_string(), "echo started& ping -n 30 127.0.0.1 >NUL".to_string()];
        let cwd = std::env::temp_dir();
        let begun = std::time::Instant::now();
        let out = run_merged(MergedSpec {
            program: &cmd_exe(),
            args: &args,
            env: &env(),
            cwd: &cwd,
            timeout: Duration::from_millis(1500),
            head_bytes: 4096,
            tail_bytes: 4096,
        })
        .await;
        assert!(out.timed_out, "{out:?}");
        assert!(begun.elapsed() < Duration::from_secs(15), "the pipes stayed open after the timeout");
        assert!(out.text().contains("started"), "{out:?}");
    }

    #[tokio::test]
    async fn merged_run_refuses_a_missing_working_directory() {
        let args = ["/D".to_string(), "/C".to_string(), "echo ran".to_string()];
        let out = run_merged(MergedSpec {
            program: &cmd_exe(),
            args: &args,
            env: &env(),
            cwd: Path::new(r"C:\no\such\dir"),
            timeout: Duration::from_secs(5),
            head_bytes: 4096,
            tail_bytes: 4096,
        })
        .await;
        assert!(out.spawn_error.is_some(), "{out:?}");
    }
}
