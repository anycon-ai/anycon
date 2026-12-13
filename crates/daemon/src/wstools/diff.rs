//! `Diff` 工具：给出会话工作目录所在 git 仓库里的改动（docs/spec/daemon.md § 29.6）。
//!
//! 它只读，在所有权限模式下都不问人（和 `Read`、`Glob`、`Grep` 一样），所以能读到的东西必须限定在
//! 「工作目录 + 当前提交的历史」之内：
//!
//! - 对比的起点永远是 `base` 和 `HEAD` 的 merge base，而不是 `base` 本身。只存在于别的分支上的内容
//!   （没合进当前历史的提交）不会被读出来；`base` 本来就是 `HEAD` 的祖先时，merge base 就是它自己。
//! - 终点是工作树，所以已提交、已暂存、未暂存的改动都在里面。未跟踪的文件不在 `git diff` 里，单独列出文件名。
//! - `path` 和别的读工具一样不能越出工作目录，符号链接指到外面的也拒绝，也不能指到 `.git` 里（按词法路径和解析之后的路径
//!   都判断）；但它可以不存在（已删除的文件也有 diff）。
//! - git 通过 [`crate::gitops::Git`] 执行（安全配置、去掉 `GIT_*` 重定向变量、超时、杀进程组）；
//!   `--no-ext-diff --no-textconv` 不执行仓库配置里的外部程序，`GIT_LITERAL_PATHSPECS=1` 让 `path` 不被当成 pathspec 魔法或通配符。
//! - 不取回对象：`GIT_NO_LAZY_FETCH=1`（git 2.44 起认）、`protocol.allow=never` 和 `GIT_ALLOW_PROTOCOL=anycon-no-transport`。
//!   后两个都要：配置里的 `protocol.<名>.allow` 会盖过 `protocol.allow`，而 `GIT_ALLOW_PROTOCOL` 一旦设了
//!   （`anycon-no-transport` 是一份不含任何真实协议的允许名单；不用 `none`，它可能碰上恰好叫 `none` 的远程助手）就整个替换协议配置，连继承来的值一起盖掉。
//!   不用空串：带空值的环境变量能不能原样传到 Windows 上的 git 没有把握。
//! - 子模块只以 `Subproject commit <id>` 出现（`--submodule=short`）：用户的 `diff.submodule` 设成 `log` 或 `diff`
//!   时 git 会去读子模块自己的 `.git`（提交标题、文件内容），那是工具范围之外的内容。
//!
//! 输入和输出都是会话内容，不写日志。

use std::path::{Path, PathBuf};

use serde::Deserialize;

use super::{paths, ToolOutput};
use crate::gitops::{Git, GitError, GitOut};

/// 每次 git 调用的超时。
const GIT_TIMEOUT_SECS: u64 = 30;
/// 整个输出（含未跟踪文件名单）的字节上限，和 `Grep` 的输出上限相同。
const OUTPUT_MAX: usize = super::search::GREP_OUTPUT_MAX;
/// `base` 最长这么多字节。
const BASE_MAX_BYTES: usize = 200;
/// 最多列出这么多个未跟踪的文件。
const UNTRACKED_MAX: usize = 200;
/// 报错时带上的 git stderr 尾部长度。
const STDERR_TAIL: usize = 1000;
/// 有未跟踪文件要列时，给名单留的字节数（补丁或统计部分因此少这么多）。
const UNTRACKED_RESERVE: usize = 4096;
/// 名单末行 `… and N more` 预留的字节数。
const MORE_LINE_RESERVE: usize = 32;
const TRUNCATED_NOTE: &str = "[diff truncated: pass path to see one file, or stat: true for a summary]";

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct DiffInput {
    #[serde(default)]
    pub base: Option<String>,
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub stat: Option<bool>,
}

/// 校验过的输入。
pub(super) struct Prepared {
    /// 去掉首尾空白的 `base`。
    base: Option<String>,
    /// 相对工作目录、用 `/` 分隔的路径；`None` 是整个工作目录。
    pathspec: Option<String>,
    stat: bool,
}

impl DiffInput {
    /// 校验 `base` 和 `path`，不调 git，不要求 `path` 存在。
    pub(super) fn prepare(&self, root: &Path) -> Result<Prepared, String> {
        let base = self.base.as_deref().map(valid_base).transpose()?;
        let pathspec = match self.path.as_deref() {
            None => None,
            Some(raw) => git_path(root, raw)?,
        };
        Ok(Prepared { base, pathspec, stat: self.stat.unwrap_or(false) })
    }
}

/// 校验 `base`：只放行提交号、分支名、标签名，后面可带 `~N`、`^N`、`@`。
///
/// git 的另外几种写法会让解析结果取决于仓库里别处的内容：`:/正则` 和 `引用^{/正则}` 按提交信息搜索，
/// 命中与否在「Unknown commit」和正常结果之间分得出来，不问人的调用方就能拿它逐位试出别的分支、stash
/// 和没被引用的提交上的提交信息，所以这两种必须挡掉，花括号、冒号和空白因此都不在白名单里（同时挡掉
/// reflog 的 `@{…}`、`提交:路径`、`^{tree}`）。`..` 是范围写法，开头的 `-` 会被当成选项，开头的 `^` 是排除。
fn valid_base(raw: &str) -> Result<String, String> {
    let base = raw.trim();
    let allowed = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '/' | '-' | '~' | '^' | '@');
    if base.is_empty()
        || base.len() > BASE_MAX_BYTES
        || base.starts_with(['-', '^'])
        || base.contains("..")
        || !base.chars().all(allowed)
    {
        return Err("Invalid base.".into());
    }
    Ok(base.to_owned())
}

/// `raw` 在工作目录里的位置，给 git 当 pathspec 用（相对工作目录）。工作目录本身返回 `None`。
fn git_path(root: &Path, raw: &str) -> Result<Option<String>, String> {
    let lexical = paths::resolve(root, raw).map_err(|e| e.message(raw))?;
    if paths::has_git_segment(root, &lexical) {
        return Err(paths::PathError::GitDirRead.message(raw));
    }
    let real = locate(root, &lexical).map_err(|e| e.message(raw))?;
    if paths::has_git_segment(root, &real) {
        return Err(paths::PathError::GitDirRead.message(raw));
    }
    let rel = real.strip_prefix(root).map_err(|_| paths::PathError::Outside.message(raw))?;
    if rel.as_os_str().is_empty() {
        return Ok(None);
    }
    let parts: Option<Vec<&str>> = rel.components().map(|c| c.as_os_str().to_str()).collect();
    match parts {
        Some(parts) => Ok(Some(parts.join("/"))),
        None => Err(paths::PathError::Invalid("the path is not valid UTF-8".into()).message(raw)),
    }
}

/// 解析符号链接之后的位置，必须在工作目录里。路径不存在时按最近的、存在的上级目录解析，再接上剩下的各段。
fn locate(root: &Path, lexical: &Path) -> Result<PathBuf, paths::PathError> {
    use paths::PathError;
    match crate::sys::canonicalize(lexical) {
        Ok(real) => return if real.starts_with(root) { Ok(real) } else { Err(PathError::Outside) },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(PathError::Io(e.to_string())),
    }
    if std::fs::symlink_metadata(lexical).is_ok() {
        return Err(PathError::Invalid("this is a symbolic link that points nowhere".into()));
    }
    let mut tail = Vec::new();
    let mut cur = lexical;
    loop {
        tail.push(cur.file_name().ok_or(PathError::Outside)?.to_os_string());
        cur = cur.parent().ok_or(PathError::Outside)?;
        match crate::sys::canonicalize(cur) {
            Ok(mut real) => {
                if !real.starts_with(root) {
                    return Err(PathError::Outside);
                }
                real.extend(tail.iter().rev());
                return Ok(real);
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(PathError::Io(e.to_string())),
        }
    }
}

/// 每条 git 调用都带的环境，保证没经批准的调用取不回对象（部分克隆里补取缺失对象会执行配置里的
/// ssh 命令和凭证程序）：
///
/// - `GIT_NO_LAZY_FETCH=1`：不按需补取（git 2.44 起认，老版本忽略）。
/// - `protocol.allow=never`（经 `GIT_CONFIG_*`）：所有传输默认关。
/// - `GIT_ALLOW_PROTOCOL=anycon-no-transport`：不含任何真实协议的允许名单（不用 `none`：可能碰上叫 `none` 的远程助手；不用空串：空值的变量在 Windows 上不一定传得到 git）。
///   配置里的 `protocol.<名>.allow` 会盖过上一条，而设了这个变量之后 git 不再读协议配置，也盖掉继承来的值。
fn fetch_guard_env() -> [(&'static str, &'static str); 5] {
    [
        ("GIT_NO_LAZY_FETCH", "1"),
        ("GIT_ALLOW_PROTOCOL", "anycon-no-transport"),
        ("GIT_CONFIG_COUNT", "1"),
        ("GIT_CONFIG_KEY_0", "protocol.allow"),
        ("GIT_CONFIG_VALUE_0", "never"),
    ]
}

/// 跑一条 git；不能启动、超时都变成给模型看的一句话。
async fn run(git: &Git, root: &Path, args: &[&str], literal_paths: bool, cap: Option<usize>) -> Result<GitOut, String> {
    // 没经批准的调用不能触发 fetch：部分克隆里补取缺失对象会执行配置里的 ssh 命令和凭证程序。
    // 三道各管一层，见 [`fetch_guard_env`]。
    // 经 `GIT_CONFIG_COUNT` 传：这几条子命令都在运行器的只读名单里，运行器不会改写这几个变量
    // （非只读的子命令会为了关 hook 而改写 `GIT_CONFIG_COUNT`，把这一项冲掉），所以这里断言一下。
    debug_assert!(!crate::gitops::git_needs_hook_guard(args), "{args:?} is not a read-only git call");
    let mut cmd = git.at(root).args(args).secs(GIT_TIMEOUT_SECS);
    for (key, value) in fetch_guard_env() {
        cmd = cmd.env(key, value);
    }
    if literal_paths {
        cmd = cmd.env("GIT_LITERAL_PATHSPECS", "1");
    }
    if let Some(cap) = cap {
        cmd = cmd.cap(cap);
    }
    cmd.run().await.map_err(|e| match e {
        e if e.is_not_found() => "git is not installed on this machine.".to_owned(),
        e if e.is_timeout() => "git did not finish in time.".to_owned(),
        GitError::Spawn { .. } | GitError::Timeout { .. } | GitError::ConfiguredHooks => "Cannot run git.".to_owned(),
    })
}

/// 一句固定的话，后面带 git 的 stderr 尾部（有的话）。
fn failed(what: &str, out: &GitOut) -> String {
    let tail = out.err_tail(STDERR_TAIL);
    if tail.is_empty() {
        what.to_owned()
    } else {
        format!("{what} {tail}")
    }
}

pub(super) async fn diff(git: &Git, root: &Path, p: &Prepared) -> ToolOutput {
    match diff_inner(git, root, p).await {
        Ok(text) => ToolOutput::text(text),
        Err(why) => ToolOutput::error(why),
    }
}

async fn diff_inner(git: &Git, root: &Path, p: &Prepared) -> Result<String, String> {
    let inside = run(git, root, &["rev-parse", "--is-inside-work-tree"], false, None).await?;
    if !inside.success() || inside.text() != "true" {
        // git 平常的「不是仓库」不带细节；别的拒绝（比如 safe.directory 的 dubious ownership）带上 stderr，不能报成不是仓库
        return Err(if is_plain_not_a_repository(&inside.stderr) {
            "The working directory is not a git repository.".to_owned()
        } else {
            failed("The working directory is not a git repository.", &inside)
        });
    }
    let head = run(git, root, &["rev-parse", "--verify", "--quiet", "HEAD^{commit}"], false, None).await?;
    if !head.success() || head.text().is_empty() {
        return Err("The repository has no commits yet.".into());
    }

    let mut from = head.text();
    let mut merge_base_of = None;
    if let Some(base) = &p.base {
        let spec = format!("{base}^{{commit}}");
        let resolved =
            run(git, root, &["rev-parse", "--verify", "--quiet", "--end-of-options", &spec], false, None).await?;
        if !resolved.success() || resolved.text().is_empty() {
            return Err(format!("Unknown commit: {base}"));
        }
        let resolved = resolved.text();
        let mb = run(git, root, &["merge-base", &resolved, "HEAD"], false, None).await?;
        if mb.code == Some(1) && mb.text().is_empty() {
            return Err(format!("{base} has no history in common with the current commit."));
        }
        if !mb.success() || mb.text().is_empty() {
            return Err(failed("Cannot find the merge base.", &mb));
        }
        from = mb.text();
        if from != resolved {
            merge_base_of = Some(base.as_str());
        }
    }

    let mut args = vec!["diff", "--no-ext-diff", "--no-textconv", "--no-color", "--find-renames", "--relative"];
    // 不让用户的 `diff.submodule` 去读子模块自己的仓库（见模块说明）
    args.push("--submodule=short");
    if p.stat {
        args.push("--numstat");
        args.push("-z");
    }
    args.push(&from);
    args.push("--");
    if let Some(path) = &p.pathspec {
        args.push(path);
    }
    let out = run(git, root, &args, true, Some(OUTPUT_MAX)).await?;
    if !out.truncated && !out.success() {
        return Err(failed("git diff failed.", &out));
    }
    let mut cut = out.truncated;
    let body = if p.stat {
        let mut bytes = out.stdout.as_slice();
        if cut {
            // 最后一条记录可能不完整：只留到最后一个 NUL
            bytes = complete_numstat_records(bytes);
        }
        stat_lines(&crate::gitops::parse_numstat_z(bytes))
    } else {
        let mut raw = String::from_utf8_lossy(&out.stdout).into_owned();
        if cut {
            // 在上限处被截断的字节可能劈开了一个字符
            while raw.ends_with('\u{FFFD}') {
                raw.pop();
            }
        }
        raw
    };

    let mut ls = vec!["ls-files", "-z", "--others", "--exclude-standard", "--"];
    if let Some(path) = &p.pathspec {
        ls.push(path);
    }
    let others = run(git, root, &ls, true, Some(OUTPUT_MAX)).await?;
    if !others.success() && !others.truncated {
        return Err(failed("git ls-files failed.", &others));
    }
    let mut names: Vec<String> = others
        .stdout
        .split(|b| *b == 0)
        .filter(|n| !n.is_empty())
        .map(|n| String::from_utf8_lossy(n).into_owned())
        .collect();
    if others.truncated {
        // 最后一项可能不完整
        names.pop();
    }

    let short: String = from.chars().take(12).collect();
    let more_unknown = others.truncated;
    if body.trim_end_matches('\n').is_empty() && names.is_empty() && !more_unknown {
        return Ok(format!("No changes since {short}."));
    }
    let mut header = format!("Changes since {short}");
    if let Some(base) = merge_base_of {
        header.push_str(&format!(" (merge base of {base} and the current commit)"));
    }
    header.push_str(", including uncommitted changes.");

    // 整个输出不超过 OUTPUT_MAX：有未跟踪文件要列时给它们留一份预算，补丁或统计部分让出来
    let reserve = if names.is_empty() && !more_unknown { 0 } else { UNTRACKED_RESERVE };
    let body_budget = OUTPUT_MAX.saturating_sub(header.len() + TRUNCATED_NOTE.len() + 2 + reserve);
    let mut body = body.trim_end_matches('\n');
    if body.len() > body_budget {
        let mut end = body_budget;
        while !body.is_char_boundary(end) {
            end -= 1;
        }
        body = &body[..end];
        cut = true;
    }
    let mut text = header;
    if !body.is_empty() {
        text.push('\n');
        text.push_str(body);
    }
    if cut {
        text.push('\n');
        text.push_str(TRUNCATED_NOTE);
    }
    if !names.is_empty() || more_unknown {
        text.push_str(&untracked_section(&names, more_unknown, OUTPUT_MAX.saturating_sub(text.len())));
    }
    Ok(text)
}

/// `rev-parse --is-inside-work-tree` 失败时，stderr 说的是不是「不是 git 仓库」这种平常情况（空，或 git 的
/// `fatal: not a git repository …`）。别的拒绝（比如 `dubious ownership`）不是，要带上 stderr 原文。
fn is_plain_not_a_repository(stderr: &[u8]) -> bool {
    stderr.is_empty() || String::from_utf8_lossy(stderr).to_lowercase().contains("not a git repository")
}

/// 被截断的 `git diff --numstat -z` 输出里，保留完整的记录、丢掉末尾不完整的那一条。
/// 普通记录是一个 NUL 结尾的字段；改名是 `<增>\t<删>\t\0<旧>\0<新>\0` 三个字段，少一个都不算完整。
fn complete_numstat_records(bytes: &[u8]) -> &[u8] {
    let mut end = 0;
    let mut pos = 0;
    while let Some(len) = bytes[pos..].iter().position(|b| *b == 0) {
        let field = &bytes[pos..pos + len];
        pos += len + 1;
        let next_field = |pos: &mut usize| {
            let len = bytes[*pos..].iter().position(|b| *b == 0)?;
            *pos += len + 1;
            Some(())
        };
        let is_rename = field.splitn(3, |b| *b == b'\t').nth(2).is_some_and(<[u8]>::is_empty);
        if is_rename && !(next_field(&mut pos).is_some() && next_field(&mut pos).is_some()) {
            break;
        }
        end = pos;
    }
    &bytes[..end]
}

/// 名字里有控制字符时加引号、把控制字符转义（`\n` 之类），免得文件名伪造出输出里的行；别的名字原样。
fn display_name(name: &str) -> String {
    if name.chars().any(char::is_control) {
        let mut out = String::from("\"");
        for c in name.chars() {
            match c {
                '"' => out.push_str("\\\""),
                '\\' => out.push_str("\\\\"),
                c if c.is_control() => out.extend(c.escape_default()),
                c => out.push(c),
            }
        }
        out.push('"');
        out
    } else {
        name.to_owned()
    }
}

/// 未跟踪文件的名单，连同前面的空行不超过 `budget` 字节，最多 [`UNTRACKED_MAX`] 个。
/// 放不下的名字不列，数目写在末行；`more_unknown`（`ls-files` 的输出自己被截断了）时数目未知，写 `… and more`。
fn untracked_section(names: &[String], more_unknown: bool, budget: usize) -> String {
    let mut text = String::from("\n\nUntracked files (new, not shown above):");
    let mut shown = 0;
    for name in names.iter().take(UNTRACKED_MAX) {
        let name = display_name(name);
        if text.len() + 3 + name.len() + MORE_LINE_RESERVE > budget {
            break;
        }
        text.push_str("\n  ");
        text.push_str(&name);
        shown += 1;
    }
    if more_unknown {
        text.push_str("\n… and more");
    } else if shown < names.len() {
        text.push_str(&format!("\n… and {} more", names.len() - shown));
    }
    text
}

/// `git diff --numstat -z` 的解析结果 → 每个文件一行：`+<增> -<删>  <路径>`，二进制文件是 `binary  <路径>`，
/// 改名的路径写成 `<旧> => <新>`。
fn stat_lines(entries: &[crate::gitops::NumstatEntry]) -> String {
    let lines: Vec<String> = entries
        .iter()
        .map(|e| {
            let path = match &e.old_path {
                Some(old) => format!("{} => {}", display_name(old), display_name(&e.path)),
                None => display_name(&e.path),
            };
            match (e.additions, e.deletions) {
                (Some(added), Some(deleted)) => format!("+{added} -{deleted}  {path}"),
                _ => format!("binary  {path}"),
            }
        })
        .collect();
    lines.join("\n")
}

/// 测试用的 git 环境：不读用户和系统的 git 配置，去掉从 hook 等处继承来的 `GIT_DIR`、`GIT_INDEX_FILE` 这类变量，
/// 免得搭仓库的 `git add` / `git commit` 跑到别的仓库里去。
#[cfg(test)]
pub(crate) fn test_git_env() -> std::collections::HashMap<String, String> {
    let mut env: std::collections::HashMap<String, String> =
        std::env::vars().filter(|(k, _)| crate::gitops::git_env_kept(k)).collect();
    env.insert("GIT_CONFIG_NOSYSTEM".into(), "1".into());
    env.insert("GIT_CONFIG_GLOBAL".into(), if cfg!(windows) { "NUL" } else { "/dev/null" }.into());
    env
}

/// 在 `dir` 里直接跑 git（测试搭仓库用），失败就 panic，返回去掉首尾空白的 stdout。
#[cfg(test)]
pub(crate) fn test_git(dir: &Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .args(args)
        .current_dir(dir)
        .env_clear()
        .envs(test_git_env())
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::fs;

    use anycon_protocol::ToolCategory;
    use serde_json::{json, Value};

    use super::super::Workspace;
    use super::*;

    fn git_env() -> HashMap<String, String> {
        test_git_env()
    }

    fn git(dir: &Path, args: &[&str]) -> String {
        test_git(dir, args)
    }

    fn put(dir: &Path, rel: &str, content: &str) {
        let p = dir.join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, content).unwrap();
    }

    fn commit_all(dir: &Path, msg: &str) {
        git(dir, &["add", "-A"]);
        git(dir, &["commit", "-q", "-m", msg]);
    }

    fn init(dir: &Path) {
        git(dir, &["init", "-q", "-b", "main"]);
        git(dir, &["config", "user.name", "Test"]);
        git(dir, &["config", "user.email", "test@example.com"]);
    }

    /// 有一个提交（`a.txt` 和 `sub/b.txt`）的仓库。
    fn repo() -> (tempfile::TempDir, Workspace) {
        let tmp = tempfile::tempdir().unwrap();
        init(tmp.path());
        put(tmp.path(), "a.txt", "one\ntwo\n");
        put(tmp.path(), "sub/b.txt", "bee\n");
        commit_all(tmp.path(), "first");
        let ws = Workspace::new(tmp.path(), git_env(), None, 0).unwrap();
        (tmp, ws)
    }

    async fn run_diff(ws: &Workspace, input: Value) -> ToolOutput {
        ws.call("Diff", &input).await
    }

    fn ok(out: &ToolOutput) -> String {
        assert!(!out.is_error, "{}", out.joined_text());
        out.joined_text()
    }

    fn err(out: &ToolOutput) -> String {
        assert!(out.is_error, "{}", out.joined_text());
        out.joined_text()
    }

    #[tokio::test]
    async fn staged_unstaged_and_untracked_changes_are_shown() {
        let (tmp, ws) = repo();
        let head = git(tmp.path(), &["rev-parse", "HEAD"]);
        put(tmp.path(), "a.txt", "one\nTWO\n");
        put(tmp.path(), "sub/b.txt", "bee\nstaged line\n");
        git(tmp.path(), &["add", "sub/b.txt"]);
        put(tmp.path(), "new.txt", "fresh\n");
        let text = ok(&run_diff(&ws, json!({})).await);
        assert!(
            text.starts_with(&format!("Changes since {}, including uncommitted changes.\n", &head[..12])),
            "{text}"
        );
        assert!(text.contains("-two\n+TWO"), "{text}");
        assert!(text.contains("+staged line"), "{text}");
        assert!(text.ends_with("\n\nUntracked files (new, not shown above):\n  new.txt"), "{text}");
        assert!(!text.contains("fresh"), "{text}");
    }

    #[tokio::test]
    async fn no_changes_is_one_line() {
        let (tmp, ws) = repo();
        let head = git(tmp.path(), &["rev-parse", "HEAD"]);
        assert_eq!(ok(&run_diff(&ws, json!({})).await), format!("No changes since {}.", &head[..12]));
    }

    #[tokio::test]
    async fn an_earlier_base_shows_committed_and_uncommitted_changes() {
        let (tmp, ws) = repo();
        let first = git(tmp.path(), &["rev-parse", "HEAD"]);
        put(tmp.path(), "a.txt", "one\ntwo\ncommitted\n");
        commit_all(tmp.path(), "second");
        put(tmp.path(), "a.txt", "one\ntwo\ncommitted\nloose\n");
        let text = ok(&run_diff(&ws, json!({ "base": first })).await);
        assert!(text.starts_with(&format!("Changes since {}, including", &first[..12])), "{text}");
        assert!(!text.contains("merge base"), "{text}");
        assert!(text.contains("+committed") && text.contains("+loose"), "{text}");
    }

    #[tokio::test]
    async fn a_diverged_branch_is_compared_from_the_merge_base() {
        let (tmp, ws) = repo();
        let fork = git(tmp.path(), &["rev-parse", "HEAD"]);
        git(tmp.path(), &["checkout", "-q", "-b", "other"]);
        put(tmp.path(), "a.txt", "one\ntwo\nonly on other\n");
        commit_all(tmp.path(), "other work");
        git(tmp.path(), &["checkout", "-q", "main"]);
        put(tmp.path(), "sub/b.txt", "bee\nmain work\n");
        commit_all(tmp.path(), "main work");
        let text = ok(&run_diff(&ws, json!({ "base": "other" })).await);
        assert!(
            text.starts_with(&format!(
                "Changes since {} (merge base of other and the current commit), including uncommitted changes.",
                &fork[..12]
            )),
            "{text}"
        );
        assert!(text.contains("+main work"), "{text}");
        assert!(!text.contains("only on other"), "{text}");
    }

    #[tokio::test]
    async fn bad_bases_are_refused() {
        let (tmp, ws) = repo();
        assert_eq!(err(&run_diff(&ws, json!({ "base": "no-such-ref" })).await), "Unknown commit: no-such-ref");

        // 没有共同历史：孤儿分支
        git(tmp.path(), &["checkout", "-q", "--orphan", "island"]);
        put(tmp.path(), "island.txt", "x\n");
        commit_all(tmp.path(), "island");
        git(tmp.path(), &["checkout", "-q", "main"]);
        assert_eq!(
            err(&run_diff(&ws, json!({ "base": "island" })).await),
            "island has no history in common with the current commit."
        );

        let marker = tmp.path().join("pwned");
        let option = format!("--output={}", marker.display());
        for base in [option.as_str(), "-x", "", "  ", "a\nb", &"x".repeat(201)] {
            assert_eq!(err(&run_diff(&ws, json!({ "base": base })).await), "Invalid base.", "{base:?}");
            assert_eq!(ws.preview("Diff", &json!({ "base": base })).await, Err("Invalid base.".to_owned()));
        }
        assert!(!marker.exists());
    }

    #[tokio::test]
    async fn base_syntaxes_that_search_or_navigate_are_refused_before_git() {
        let (_tmp, ws) = repo();
        for base in [
            ":/fix",
            ":/fix|",
            "main^{/fix}",
            "HEAD@{1}",
            "stash@{0}",
            "HEAD:README.md",
            "HEAD^{tree}",
            "main..HEAD",
            "^main",
            "ma in",
            "mäin",
        ] {
            assert_eq!(err(&run_diff(&ws, json!({ "base": base })).await), "Invalid base.", "{base:?}");
            assert_eq!(ws.preview("Diff", &json!({ "base": base })).await, Err("Invalid base.".to_owned()), "{base:?}");
        }
    }

    #[tokio::test]
    async fn plain_revisions_are_accepted_as_base() {
        let (tmp, ws) = repo();
        let first = git(tmp.path(), &["rev-parse", "HEAD"]);
        git(tmp.path(), &["tag", "v1.0.2"]);
        git(tmp.path(), &["branch", "feature/x"]);
        put(tmp.path(), "a.txt", "one\ntwo\nthree\n");
        commit_all(tmp.path(), "second");
        for base in [first.as_str(), &first[..8], "feature/x", "v1.0.2", "HEAD~1", "HEAD^", "@", " HEAD~1 "] {
            let text = ok(&run_diff(&ws, json!({ "base": base })).await);
            assert!(text.starts_with(&format!("Changes since {}", &first[..12])) || base == "@", "{base}: {text}");
        }
    }

    #[tokio::test]
    async fn the_commit_message_search_oracle_is_closed() {
        let (tmp, ws) = repo();
        git(tmp.path(), &["checkout", "-q", "-b", "other"]);
        put(tmp.path(), "o.txt", "o\n");
        commit_all(tmp.path(), "zebramarker work");
        git(tmp.path(), &["checkout", "-q", "main"]);
        for base in [":/zebramarker", "other^{/zebramarker}", ":/nomatchatall"] {
            assert_eq!(err(&run_diff(&ws, json!({ "base": base })).await), "Invalid base.", "{base}");
        }
    }

    #[tokio::test]
    async fn dot_git_cannot_be_named_as_the_path() {
        let (tmp, ws) = repo();
        let refused = "is inside .git. The file tools do not read there.";
        for p in [".git", ".git/config", ".GIT", "sub/.git", ".git/logs/HEAD"] {
            let text = err(&run_diff(&ws, json!({ "path": p })).await);
            assert_eq!(text, format!("{p} {refused}"), "{p}");
            assert!(ws.preview("Diff", &json!({ "path": p })).await.is_err(), "{p}");
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(tmp.path().join(".git"), tmp.path().join("link")).unwrap();
            let text = err(&run_diff(&ws, json!({ "path": "link" })).await);
            assert!(text.contains(refused), "{text}");
        }
        // 名字像而不是的照常
        put(tmp.path(), ".gitignore", "x\n");
        assert!(ok(&run_diff(&ws, json!({ "path": ".gitignore" })).await).contains("Untracked"));
    }

    #[tokio::test]
    async fn path_limits_the_output_and_may_be_a_deleted_file() {
        let (tmp, ws) = repo();
        put(tmp.path(), "a.txt", "one\nTWO\n");
        put(tmp.path(), "sub/b.txt", "changed\n");
        put(tmp.path(), "sub/new.txt", "n\n");
        put(tmp.path(), "top-new.txt", "n\n");
        let text = ok(&run_diff(&ws, json!({ "path": "sub" })).await);
        assert!(text.contains("+changed") && !text.contains("TWO"), "{text}");
        assert!(text.contains("  sub/new.txt") && !text.contains("top-new.txt"), "{text}");
        let absolute = ws.root().join("a.txt");
        let text = ok(&run_diff(&ws, json!({ "path": absolute.to_str().unwrap() })).await);
        assert!(text.contains("+TWO") && !text.contains("changed"), "{text}");

        fs::remove_file(tmp.path().join("sub/b.txt")).unwrap();
        let text = ok(&run_diff(&ws, json!({ "path": "sub/b.txt" })).await);
        assert!(text.contains("deleted file mode") && text.contains("-bee"), "{text}");
        // 整个目录都没了
        fs::remove_dir_all(tmp.path().join("sub")).unwrap();
        assert!(ok(&run_diff(&ws, json!({ "path": "sub/b.txt" })).await).contains("-bee"));
    }

    #[tokio::test]
    async fn a_path_outside_the_working_directory_is_refused() {
        let (tmp, ws) = repo();
        let expected = "../x is outside the working directory. The file tools only work inside the working directory.";
        assert_eq!(err(&run_diff(&ws, json!({ "path": "../x" })).await), expected);
        assert_eq!(ws.preview("Diff", &json!({ "path": "../x" })).await, Err(expected.to_owned()));
        let elsewhere = tmp.path().parent().unwrap().join("elsewhere");
        let text = err(&run_diff(&ws, json!({ "path": elsewhere.to_str().unwrap() })).await);
        assert!(text.contains("is outside the working directory"), "{text}");
        #[cfg(unix)]
        {
            let outside = tempfile::tempdir().unwrap();
            std::os::unix::fs::symlink(outside.path(), tmp.path().join("out")).unwrap();
            for p in ["out", "out/file.txt"] {
                let text = err(&run_diff(&ws, json!({ "path": p })).await);
                assert!(text.contains("is outside the working directory"), "{p}: {text}");
            }
        }
    }

    #[tokio::test]
    async fn pathspec_magic_in_path_is_literal() {
        let (tmp, ws) = repo();
        put(tmp.path(), "a.txt", "one\nTWO\n");
        put(tmp.path(), "sub/b.txt", "changed\n");
        for magic in [":(top)", "*", ":/", "*.txt", ":(exclude)a.txt"] {
            let out = run_diff(&ws, json!({ "path": magic })).await;
            if cfg!(windows) {
                // Windows 上这些字符不能出现在路径里，路径规则直接拒绝
                err(&out);
            } else {
                let text = ok(&out);
                assert!(text.starts_with("No changes since "), "{magic}: {text}");
            }
        }
        // 真有一个叫 `*` 的文件
        #[cfg(unix)]
        {
            put(tmp.path(), "*", "star\n");
            git(tmp.path(), &["add", "-f", "--", "*"]);
            let text = ok(&run_diff(&ws, json!({ "path": "*" })).await);
            assert!(text.contains("+star") && !text.contains("TWO"), "{text}");
        }
    }

    #[tokio::test]
    async fn a_subdirectory_working_directory_only_shows_its_own_changes() {
        let (tmp, _ws) = repo();
        put(tmp.path(), "a.txt", "one\nOUTSIDE\n");
        put(tmp.path(), "sub/b.txt", "bee\nINSIDE\n");
        put(tmp.path(), "outside-new.txt", "n\n");
        put(tmp.path(), "sub/inside-new.txt", "n\n");
        let ws = Workspace::new(&tmp.path().join("sub"), git_env(), None, 0).unwrap();
        let text = ok(&run_diff(&ws, json!({})).await);
        assert!(text.contains("+INSIDE") && text.contains("a/b.txt"), "{text}");
        assert!(!text.contains("OUTSIDE") && !text.contains("outside-new"), "{text}");
        assert!(text.contains("  inside-new.txt"), "{text}");
        let text = ok(&run_diff(&ws, json!({ "path": "b.txt" })).await);
        assert!(text.contains("+INSIDE"), "{text}");
    }

    #[tokio::test]
    async fn not_a_repository_and_no_commits_are_errors() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = Workspace::new(tmp.path(), git_env(), None, 0).unwrap();
        // 临时目录落在某个仓库里时，「不是仓库」这一支测不了（运行器会去掉 GIT_CEILING_DIRECTORIES，没法拦住向上查找）
        let outer = std::process::Command::new("git")
            .args(["rev-parse", "--is-inside-work-tree"])
            .current_dir(tmp.path())
            .env_clear()
            .envs(git_env())
            .output()
            .unwrap();
        if !outer.status.success() {
            assert_eq!(err(&run_diff(&ws, json!({})).await), "The working directory is not a git repository.");
        }
        init(tmp.path());
        put(tmp.path(), "f.txt", "x\n");
        assert_eq!(err(&run_diff(&ws, json!({})).await), "The repository has no commits yet.");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn configured_external_programs_do_not_run() {
        use std::os::unix::fs::PermissionsExt;
        let (tmp, ws) = repo();
        let scripts = tempfile::tempdir().unwrap();
        let marker = scripts.path().join("ran");
        let script = scripts.path().join("tool.sh");
        fs::write(&script, format!("#!/bin/sh\ntouch '{}'\ncat \"$1\" 2>/dev/null\n", marker.display())).unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        git(tmp.path(), &["config", "diff.external", script.to_str().unwrap()]);
        git(tmp.path(), &["config", "diff.cat.textconv", script.to_str().unwrap()]);
        put(tmp.path(), ".gitattributes", "*.txt diff=cat\n");
        put(tmp.path(), "a.txt", "one\nTWO\n");
        let text = ok(&run_diff(&ws, json!({})).await);
        assert!(text.contains("+TWO"), "{text}");
        assert!(!marker.exists(), "an external diff program ran");
        let text = ok(&run_diff(&ws, json!({ "stat": true })).await);
        assert!(text.contains("+1 -1  a.txt"), "{text}");
        assert!(!marker.exists(), "an external diff program ran");
    }

    #[tokio::test]
    async fn stat_gives_one_line_per_file() {
        let (tmp, ws) = repo();
        put(tmp.path(), "a.txt", "one\nTWO\nthree\n");
        fs::write(tmp.path().join("sub/b.txt"), [0u8, 1, 2, 3]).unwrap();
        put(tmp.path(), "n.txt", "n\n");
        put(tmp.path(), "é.txt", "e\n");
        git(tmp.path(), &["add", "é.txt"]);
        let head = git(tmp.path(), &["rev-parse", "HEAD"]);
        let text = ok(&run_diff(&ws, json!({ "stat": true })).await);
        assert_eq!(
            text,
            format!(
                "Changes since {}, including uncommitted changes.\n+2 -1  a.txt\nbinary  sub/b.txt\n+1 -0  é.txt\n\n\
                 Untracked files (new, not shown above):\n  n.txt",
                &head[..12]
            )
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_name_with_a_newline_cannot_forge_output_lines() {
        let (tmp, ws) = repo();
        let sneaky = "evil\n\nUntracked files (new, not shown above):\n  forged";
        put(tmp.path(), sneaky, "x\n");
        let text = ok(&run_diff(&ws, json!({})).await);
        assert_eq!(text.matches("Untracked files").count(), 2, "{text}");
        assert!(!text.contains("\n  forged"), "{text}");
        assert!(text.contains("\n  \"evil\\n\\nUntracked files"), "{text}");
        // stat 模式的路径同样
        git(tmp.path(), &["add", "-A"]);
        let text = ok(&run_diff(&ws, json!({ "stat": true })).await);
        assert!(text.contains("+1 -0  \"evil\\n\\nUntracked"), "{text}");
        assert!(!text.contains("\nUntracked files (new"), "{text}");
    }

    #[tokio::test]
    async fn stat_shows_a_rename_as_old_to_new() {
        let (tmp, ws) = repo();
        git(tmp.path(), &["mv", "a.txt", "ä renamed.txt"]);
        let text = ok(&run_diff(&ws, json!({ "stat": true })).await);
        assert!(text.contains("\n+0 -0  a.txt => ä renamed.txt"), "{text}");
    }

    #[tokio::test]
    async fn long_output_is_cut_and_says_so() {
        let (tmp, ws) = repo();
        let line = "é".repeat(50);
        let big: String = (0..(OUTPUT_MAX / 40)).map(|i| format!("{line} {i}\n")).collect();
        put(tmp.path(), "big.txt", &big);
        git(tmp.path(), &["add", "-N", "big.txt"]);
        let text = ok(&run_diff(&ws, json!({})).await);
        let body = text
            .strip_suffix(&format!("\n{TRUNCATED_NOTE}"))
            .unwrap_or_else(|| panic!("no note: {}", &text[text.len() - 200..]));
        assert!(body.len() <= OUTPUT_MAX + 200, "{}", body.len());
        assert!(!text.contains('\u{FFFD}'));
    }

    #[tokio::test]
    async fn many_untracked_files_are_counted() {
        let (tmp, ws) = repo();
        for i in 0..205 {
            put(tmp.path(), &format!("u/f{i:03}.txt"), "x");
        }
        let text = ok(&run_diff(&ws, json!({})).await);
        assert_eq!(text.matches("\n  u/f").count(), 200, "{text}");
        assert!(text.ends_with("\n… and 5 more"), "{text}");
    }

    #[tokio::test]
    async fn long_untracked_names_stay_inside_the_total_cap() {
        let (tmp, ws) = repo();
        let big: String = (0..(OUTPUT_MAX / 40)).map(|i| format!("{} {i}\n", "é".repeat(50))).collect();
        put(tmp.path(), "big.txt", &big);
        git(tmp.path(), &["add", "-N", "big.txt"]);
        // 名字短、放在同一个目录里（Windows 上过长的路径 git 打不开）；字节数靠数量撑过剩下的预算
        for i in 0..200 {
            put(tmp.path(), &format!("ddd/{}{i:03}.txt", "n".repeat(100)), "x");
        }
        let text = ok(&run_diff(&ws, json!({})).await);
        assert!(text.len() <= OUTPUT_MAX, "{}", text.len());
        assert!(text.contains(TRUNCATED_NOTE) && text.contains("\n\nUntracked files"), "{}", text.len());
        let shown = text.matches("\n  ddd").count();
        assert!(shown > 0 && shown < 200, "{shown}");
        assert!(text.ends_with(&format!("\n… and {} more", 200 - shown)), "{}", &text[text.len() - 60..]);
    }

    #[test]
    fn a_rename_record_cut_by_the_cap_is_dropped() {
        let whole = b"1\t2\ta.txt\0";
        let rename = b"3\t4\t\0old.txt\0new.txt\0";
        let mut all = whole.to_vec();
        all.extend_from_slice(rename);
        assert_eq!(complete_numstat_records(&all), &all[..]);
        // 在改名记录的每个位置截断，留下的只能是完整的记录
        let start = whole.len();
        for cut in start..all.len() {
            let kept = complete_numstat_records(&all[..cut]);
            assert_eq!(kept, whole, "cut at {cut}");
        }
        let kept = complete_numstat_records(b"1\t2\ta.txt\0" as &[u8]);
        assert_eq!(stat_lines(&crate::gitops::parse_numstat_z(kept)), "+1 -2  a.txt");
        let cut = complete_numstat_records(b"1\t2\ta.txt\x003\t4\t\0old.txt\0");
        assert_eq!(stat_lines(&crate::gitops::parse_numstat_z(cut)), "+1 -2  a.txt");
        // 路径末尾恰好是制表符的普通记录不是改名
        assert_eq!(complete_numstat_records(b"1\t2\tname\t\0"), b"1\t2\tname\t\0");
        assert_eq!(complete_numstat_records(b""), b"");
        assert_eq!(complete_numstat_records(b"1\t2\tno nul yet"), b"");
    }

    #[test]
    fn names_with_control_characters_are_quoted() {
        assert_eq!(display_name("plain name é.txt"), "plain name é.txt");
        assert_eq!(display_name("a\nb"), "\"a\\nb\"");
        assert_eq!(display_name("tab\there \"q\" \\ \u{1b}[0m"), "\"tab\\there \\\"q\\\" \\\\ \\u{1b}[0m\"");
        let text =
            untracked_section(&["x\n\nUntracked files (new, not shown above):\n  fake".to_owned()], false, 10_000);
        assert_eq!(text.lines().count(), 4, "{text}");
        assert!(text.ends_with("\n  \"x\\n\\nUntracked files (new, not shown above):\\n  fake\""), "{text}");
    }

    #[test]
    fn only_the_ordinary_git_message_counts_as_not_a_repository() {
        assert!(is_plain_not_a_repository(b""));
        assert!(is_plain_not_a_repository(b"fatal: not a git repository (or any of the parent directories): .git\n"));
        assert!(!is_plain_not_a_repository(b"fatal: detected dubious ownership in repository at '/x'\n"));
        assert!(!is_plain_not_a_repository(b"fatal: unable to read config file\n"));
    }

    #[test]
    fn untracked_section_counts_known_remainders_and_admits_unknown_ones() {
        let names: Vec<String> = (0..5).map(|i| format!("f{i}")).collect();
        assert!(untracked_section(&names, false, 10_000).ends_with("\n  f4"));
        assert!(untracked_section(&names, false, 60).ends_with("\n… and 5 more"));
        let text = untracked_section(&names, true, 10_000);
        assert!(text.ends_with("\n  f4\n… and more"), "{text}");
        assert!(untracked_section(&[], true, 10_000).ends_with("files (new, not shown above):\n… and more"));
    }

    #[tokio::test]
    async fn every_git_call_runs_with_transports_disabled() {
        let (tmp, ws) = repo();
        let git = crate::gitops::Git::new(std::sync::Arc::new(git_env()));
        // 这个 helper 跑的就是工具用的那一套环境：`config --get` 读到的是经环境传进去的值
        let out = run(&git, ws.root(), &["config", "--get", "protocol.allow"], false, None).await.unwrap();
        assert_eq!(out.text(), "never");
        // 同样的设置下，别的 diff 照常
        put(tmp.path(), "a.txt", "one\nTWO\n");
        assert!(ok(&run_diff(&ws, json!({})).await).contains("+TWO"));
        // 不带这个设置的运行器里它没有值：上面读到的不是仓库或用户配置里原有的
        let plain = git.at(ws.root()).args(["config", "--get", "protocol.allow"]).run().await.unwrap();
        assert!(plain.text().is_empty() && plain.code == Some(1), "{plain:?}");
    }

    #[test]
    fn the_per_call_environment_closes_every_fetch_path() {
        let env: HashMap<_, _> = fetch_guard_env().into_iter().collect();
        assert_eq!(env["GIT_NO_LAZY_FETCH"], "1");
        assert_eq!(env["GIT_ALLOW_PROTOCOL"], "anycon-no-transport");
        assert_eq!(env["GIT_CONFIG_COUNT"], "1");
        assert_eq!((env["GIT_CONFIG_KEY_0"], env["GIT_CONFIG_VALUE_0"]), ("protocol.allow", "never"));
    }

    #[tokio::test]
    async fn a_partial_clone_does_not_fetch_a_missing_object_even_when_the_config_allows_the_transport() {
        let origin = tempfile::tempdir().unwrap();
        init(origin.path());
        git(origin.path(), &["config", "uploadpack.allowFilter", "true"]);
        git(origin.path(), &["config", "uploadpack.allowAnySHA1InWant", "true"]);
        put(origin.path(), "a.txt", "old content\n");
        commit_all(origin.path(), "first");
        let first = git(origin.path(), &["rev-parse", "HEAD"]);
        put(origin.path(), "a.txt", "new content\n");
        commit_all(origin.path(), "second");
        let old_blob = git(origin.path(), &["rev-parse", &format!("{first}:a.txt")]);

        let parent = tempfile::tempdir().unwrap();
        let clone = parent.path().join("clone");
        let url = format!("file://{}", origin.path().display());
        let made = std::process::Command::new("git")
            .args(["-c", "protocol.file.allow=always", "clone", "-q", "--no-checkout", "--filter=blob:none"])
            .args([url.as_str(), clone.to_str().unwrap()])
            .env_clear()
            .envs(git_env())
            .output()
            .unwrap();
        if !made.status.success() {
            eprintln!("skipped: this git cannot make a partial clone: {}", String::from_utf8_lossy(&made.stderr));
            return;
        }
        git(&clone, &["config", "user.name", "Test"]);
        git(&clone, &["config", "user.email", "test@example.com"]);
        git(&clone, &["config", "protocol.file.allow", "always"]);
        git(&clone, &["checkout", "-q", "main"]);
        let present = |dir: &Path| {
            std::process::Command::new("git")
                .args(["cat-file", "-e", &old_blob])
                .current_dir(dir)
                .env_clear()
                .envs(git_env())
                .env("GIT_NO_LAZY_FETCH", "1")
                .status()
                .unwrap()
                .success()
        };
        if present(&clone) {
            eprintln!("skipped: this git fetched the blob during the clone");
            return;
        }
        let ws = Workspace::new(&clone, git_env(), None, 0).unwrap();
        let out = run_diff(&ws, json!({ "base": first })).await;
        assert!(out.is_error, "{}", out.joined_text());
        assert!(!present(&clone), "the missing object was fetched");
    }

    #[test]
    fn the_protocol_allow_list_alone_refuses_a_transport_the_config_allows() {
        let remote = tempfile::tempdir().unwrap();
        init(remote.path());
        put(remote.path(), "a.txt", "x\n");
        commit_all(remote.path(), "first");
        let local = tempfile::tempdir().unwrap();
        init(local.path());
        git(local.path(), &["config", "protocol.file.allow", "always"]);
        let url = format!("file://{}", remote.path().display());
        // 不带 `GIT_NO_LAZY_FETCH`：拒绝只能来自 `GIT_ALLOW_PROTOCOL`
        let ls_remote = |with_allow_list: bool| {
            let mut cmd = std::process::Command::new("git");
            cmd.args(["ls-remote", url.as_str()]).current_dir(local.path()).env_clear().envs(git_env());
            for (key, value) in fetch_guard_env() {
                if key != "GIT_NO_LAZY_FETCH" && (with_allow_list || key != "GIT_ALLOW_PROTOCOL") {
                    cmd.env(key, value);
                }
            }
            cmd.output().unwrap()
        };
        let refused = ls_remote(true);
        let stderr = String::from_utf8_lossy(&refused.stderr);
        assert!(!refused.status.success(), "the transport was allowed");
        assert!(stderr.contains("transport 'file' not allowed"), "{stderr}");
        // 对照：同样的环境去掉允许名单，配置里放行的传输照常工作（`protocol.allow=never` 盖不过 `protocol.file.allow`）
        let control = ls_remote(false);
        assert!(control.status.success(), "{}", String::from_utf8_lossy(&control.stderr));
        assert!(!control.stdout.is_empty());
    }

    #[tokio::test]
    async fn a_changed_submodule_shows_only_the_commit_ids_in_the_patch_and_no_log_lines_in_the_stat() {
        let tmp = tempfile::tempdir().unwrap();
        init(tmp.path());
        put(tmp.path(), "a.txt", "one\n");
        let inner = tmp.path().join("inner");
        fs::create_dir_all(&inner).unwrap();
        init(&inner);
        put(&inner, "f.txt", "x\n");
        commit_all(&inner, "first inner");
        git(tmp.path(), &["add", "-A"]);
        git(tmp.path(), &["commit", "-q", "-m", "outer"]);
        assert_eq!(git(tmp.path(), &["ls-files", "-s", "inner"]).split(' ').next(), Some("160000"));
        put(&inner, "f.txt", "y\n");
        commit_all(&inner, "DISTINCTIVE-SUBJECT");
        git(tmp.path(), &["config", "diff.submodule", "log"]);
        let ws = Workspace::new(tmp.path(), git_env(), None, 0).unwrap();
        let text = ok(&run_diff(&ws, json!({})).await);
        assert!(!text.contains("DISTINCTIVE-SUBJECT"), "{text}");
        assert!(text.contains("Subproject commit"), "{text}");
        // 统计只列出变了的路径和行数，不带子模块里的提交标题
        let text = ok(&run_diff(&ws, json!({ "stat": true })).await);
        assert!(text.contains("inner"), "{text}");
        assert!(!text.contains("DISTINCTIVE-SUBJECT"), "{text}");
        git(tmp.path(), &["config", "diff.submodule", "diff"]);
        let text = ok(&run_diff(&ws, json!({})).await);
        assert!(!text.contains("+y"), "{text}");
    }

    #[tokio::test]
    async fn specs_and_preview() {
        let (_tmp, ws) = repo();
        let specs = ws.specs();
        let names: Vec<_> = specs.iter().map(|s| s.name).collect();
        assert_eq!(names, ["Read", "Write", "Edit", "Glob", "Grep", "Diff"]);
        let spec = specs.iter().find(|s| s.name == "Diff").unwrap();
        assert!(spec.read_only);
        assert_eq!(spec.category, ToolCategory::Search);
        assert_eq!(crate::wstools::category("Diff"), Some(ToolCategory::Search));

        // 预览不碰 git：没有仓库、没有这个文件也能通过校验
        let preview = ws.preview("Diff", &json!({ "base": "main", "path": "gone/file.txt" })).await.unwrap();
        assert_eq!(preview.category, ToolCategory::Search);
        assert_eq!(preview.detail.query.as_deref(), Some("main"));
        let padded = ws.preview("Diff", &json!({ "base": "  main \t" })).await.unwrap();
        assert_eq!(padded.detail.query.as_deref(), Some("main"));
        assert_eq!(preview.detail.path.as_deref(), Some("gone/file.txt"));
        assert_eq!(preview.detail.description.as_deref(), Some("Changes since main"));
        assert!(preview.diff.is_none());
        let plain = ws.preview("Diff", &json!({})).await.unwrap();
        assert_eq!(plain.detail.description.as_deref(), Some("Uncommitted changes"));
        assert!(ws.preview("Diff", &json!({ "bogus": 1 })).await.is_err());
        assert!(ws.preview("Diff", &json!({ "stat": "yes" })).await.is_err());
    }
}
