//! 运行项目定义的检查命令（§ 30.18）。沿用适配器的进程组 / Job Object、取消和双管道排空。
//! 只把末尾的输出交给执行记录；启动错误可能带参数或路径，不能透传。

use std::path::Path;
use std::time::Duration;

use anycon_adapters::common::{bin::which_all, run_merged, MergedOutput, MergedSpec};
use anycon_protocol::FlowCheck;
use serde_json::json;

use super::background::Completion;
use crate::env::DaemonEnv;

const TAIL: usize = 8192;

/// 一次跑完的检查命令。
pub(crate) struct CheckRun {
    pub(crate) pass: bool,
    /// 输出末尾加结尾那一行。
    pub(crate) output: String,
    /// `None` = 没有退出码（超时被杀，或被信号终止）。
    pub(crate) exit_code: Option<i32>,
    pub(crate) timed_out: bool,
}

impl CheckRun {
    pub(crate) fn result(&self) -> &'static str {
        if self.pass {
            "pass"
        } else {
            "fail"
        }
    }
}

/// 在 `cwd` 里执行这条检查命令；启动不了返回 `None`。丢掉这个 future 会杀掉进程树。
pub(crate) async fn execute(env: &DaemonEnv, def: &FlowCheck, cwd: &Path) -> Option<CheckRun> {
    let (program, args) = def.command.split_first()?;
    let program = if program.contains(std::path::is_separator) {
        cwd.join(program)
    } else {
        which_all(program, &env.path(), cwd).into_iter().next()?
    };
    let mut env = (*env.base).clone();
    env.remove("ANYCON_SESSION_ID");
    env.insert("ANYCON_AGENT".into(), "1".into());
    let timeout = Duration::from_millis(def.timeout_ms);
    let out =
        run_merged(MergedSpec { program: &program, args, env: &env, cwd, timeout, head_bytes: 0, tail_bytes: TAIL })
            .await;
    if out.spawn_error.is_some() || out.wait_error.is_some() {
        return None;
    }
    Some(CheckRun {
        pass: !out.timed_out && out.code == Some(0),
        output: output(&out, timeout),
        exit_code: out.code,
        timed_out: out.timed_out,
    })
}

pub(super) async fn run(env: &DaemonEnv, def: &FlowCheck, cwd: &Path) -> Completion {
    let Some(run) = execute(env, def, cwd).await else {
        return Completion { outputs: Err("spawn"), audit: json!({"name":def.name}), blocked: None };
    };
    let result = run.result();
    let mut audit = json!({"name":def.name,"result":result,"timed_out":run.timed_out});
    if let Some(code) = run.exit_code {
        audit["exit_code"] = json!(code);
    }
    Completion {
        outputs: Ok([("result".into(), json!(result)), ("output".into(), json!(run.output))].into()),
        audit,
        blocked: None,
    }
}

fn output(out: &MergedOutput, timeout: Duration) -> String {
    let mut bytes = out.tail.as_slice();
    if out.dropped != 0 {
        // 最长四字节，开头至多三个续字节可能属于被截断的码点。
        let skip = bytes.iter().take(3).take_while(|b| **b & 0xc0 == 0x80).count();
        bytes = &bytes[skip..];
    }
    let mut text = String::from_utf8_lossy(bytes).into_owned();
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    if out.timed_out {
        text.push_str(&format!("[timed out after {} s]", timeout.as_secs_f64()));
    } else if let Some(code) = out.code {
        text.push_str(&format!("[exit code {code}]"));
    } else {
        text.push_str("[terminated by a signal]");
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tail_drops_only_a_cut_character_and_keeps_invalid_data_lossy() {
        let mut out = MergedOutput { dropped: 1, tail: vec![0x89, 0x8c, b'x', 0xff, b'\n'], ..Default::default() };
        assert_eq!(output(&out, Duration::ZERO), "x�\n[terminated by a signal]");
        out.dropped = 0;
        out.code = Some(12);
        assert_eq!(output(&out, Duration::ZERO), "��x�\n[exit code 12]");
        out.timed_out = true;
        out.tail.clear();
        assert_eq!(output(&out, Duration::from_secs(10)), "[timed out after 10 s]");
        assert_eq!(output(&out, Duration::from_millis(10_125)), "[timed out after 10.125 s]");
    }
}
