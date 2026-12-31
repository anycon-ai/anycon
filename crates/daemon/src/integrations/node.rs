//! 给 `runtime = "node"` 的插件找本机的 Node.js。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anycon_adapters::common::bin::collect_candidates;
use anycon_adapters::common::run::run_capture;

const MIN_MAJOR: u32 = 22;
const PROBE_TIMEOUT: Duration = Duration::from_secs(5);
pub(super) const MISSING: &str = "this plugin needs Node.js 22 or later, which was not found on this machine";

pub(super) struct Finder {
    /// daemon 的登录环境。
    env: Arc<HashMap<String, String>>,
    /// 运行候选时的工作目录，只有本人可访问。不能用公用临时目录：asdf 之类的转发程序会从工作目录往上找版本文件，
    /// 其他用户在那里放一个就能指定 daemon 运行哪个程序，之后插件和连接凭据也会交给它。
    dir: PathBuf,
    /// 测试里顶替本机查到的候选，使结果和机器上装没装 Node 无关。
    #[cfg(test)]
    pub(super) candidates: std::sync::Mutex<Option<Vec<PathBuf>>>,
}

impl Finder {
    pub(super) fn new(env: Arc<HashMap<String, String>>, dir: PathBuf) -> Self {
        Self {
            env,
            // 相对路径会被查找候选时换成公用临时目录。
            dir: std::path::absolute(&dir).unwrap_or(dir),
            #[cfg(test)]
            candidates: Default::default(),
        }
    }

    /// 返回可以直接运行的 Node。不缓存：Homebrew 之类升级后旧的真实路径会消失。
    pub(super) async fn find(&self) -> Option<PathBuf> {
        // 目录不存在时 `run_capture` 会退回公用临时目录。
        if let Err(error) = std::fs::create_dir_all(&self.dir).and_then(|()| crate::sys::restrict_to_owner(&self.dir)) {
            tracing::warn!(%error, "the integrations directory is unavailable; not looking for Node.js");
            return None;
        }
        pick(&self.candidates().await, &self.env, &self.dir, PROBE_TIMEOUT).await
    }

    async fn candidates(&self) -> Vec<PathBuf> {
        #[cfg(test)]
        if let Some(fixed) = self.candidates.lock().unwrap().clone() {
            return fixed;
        }
        let env = self.env.clone();
        let dir = self.dir.clone();
        tokio::task::spawn_blocking(move || {
            collect_candidates("node", &env, &dir).into_iter().map(|(path, _)| path).collect()
        })
        .await
        .unwrap_or_default()
    }
}

/// 依次运行候选，返回第一个版本够新的 Node 报告的 `process.execPath`。
///
/// 不能返回候选路径本身：volta、asdf、mise 装的 `node` 是转发程序，要靠 `HOME`、`PATH` 才能找到真正的 Node，
/// 而插件启动时环境是空的，直接用转发程序会失败。
async fn pick(candidates: &[PathBuf], env: &HashMap<String, String>, cwd: &Path, timeout: Duration) -> Option<PathBuf> {
    let args = ["-p".to_string(), "process.versions.node+' '+process.execPath".to_string()];
    for candidate in candidates {
        let output = run_capture(candidate, &args, env, cwd, timeout).await;
        if !output.success() {
            continue;
        }
        let Some((version, path)) = output.stdout.trim().split_once(' ') else { continue };
        let major = version.split_once('.').and_then(|(major, _)| major.parse::<u32>().ok());
        let path = PathBuf::from(path);
        if major.is_some_and(|major| major >= MIN_MAJOR) && path.is_absolute() && path.is_file() {
            return Some(path);
        }
    }
    None
}

#[cfg(all(test, unix))]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    fn script(dir: &Path, name: &str, body: &str) -> PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
        path
    }

    #[tokio::test]
    async fn picks_the_exec_path_of_the_first_usable_candidate() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let real = script(dir, "real-node", "exit 0");
        let other = script(dir, "other-node", "exit 0");
        let report = |version: &str, path: &Path| format!("echo '{version} {}'", path.display());
        let mut candidates = vec![
            script(dir, "old", &report("21.9.0", &real)),
            script(dir, "broken", &format!("{}; exit 1", report("24.0.0", &real))),
            script(dir, "slow", &format!("sleep 30; {}", report("24.0.0", &real))),
            script(dir, "garbage", "echo hello world"),
            script(dir, "silent", "exit 0"),
            script(dir, "relative", "echo '24.0.0 real-node'"),
            script(dir, "vanished", &report("24.0.0", &dir.join("no-such-node"))),
            dir.join("not-there"),
        ];
        let timeout = Duration::from_secs(2);
        let env = HashMap::from([("SHIM_HOME".to_string(), "set".to_string())]);
        assert_eq!(pick(&candidates, &env, dir, timeout).await, None);

        // 和转发程序一样：只有拿到登录环境才能回答。
        candidates.push(script(
            dir,
            "shim",
            &format!("[ \"$SHIM_HOME\" = set ] || exit 1; {}", report("22.0.0", &real)),
        ));
        candidates.push(script(dir, "later", &report("24.0.0", &other)));
        assert_eq!(pick(&candidates, &env, dir, timeout).await, Some(real));
    }

    #[tokio::test]
    async fn candidates_run_in_the_given_directory() {
        let tmp = tempfile::tempdir().unwrap();
        let cwd = tmp.path().join("private");
        std::fs::create_dir(&cwd).unwrap();
        let candidate = script(tmp.path(), "node", "pwd -P > \"$0.cwd\"");
        pick(std::slice::from_ref(&candidate), &HashMap::new(), &cwd, Duration::from_secs(5)).await;
        let seen = std::fs::read_to_string(tmp.path().join("node.cwd")).unwrap();
        assert_eq!(Path::new(seen.trim_end()), cwd.canonicalize().unwrap());
    }
}
