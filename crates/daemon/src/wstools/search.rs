//! `Glob`（按名字找文件）和 `Grep`（搜内容）（docs/spec/daemon.md § 29.6）。daemon 自己实现，不依赖机器上装了 `rg`。
//!
//! 两个工具都从工作目录里的一个目录往下走，**不跟随符号链接**（链接本身不算文件，也不进链接指向的目录），所以走不出
//! 工作目录；都不进 `.git`。`Grep` 另外遵守 `.gitignore`、`.git/info/exclude` 和 `.ignore`，跳过二进制文件；`Glob` 不看
//! 忽略规则（找构建产物是常见用法）。读文件内容经 `fsopen::open_file_in`。
//!
//! 都有上限：走过的目录项数、结果条数、输出字节数、`Grep` 的总时间。碰到上限时结果末尾注明，模型可以缩小范围再搜。

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use anycon_protocol::ToolResultDetail;
use globset::{GlobBuilder, GlobMatcher};
use ignore::WalkBuilder;
use regex::RegexBuilder;
use serde::Deserialize;

use super::{paths, text, ToolContent, ToolOutput};
use crate::fsopen;

/// `Glob` 最多返回这么多条。
pub(super) const GLOB_MAX_RESULTS: usize = 1000;
/// 一次搜索最多走过这么多个目录项。
const WALK_MAX_ENTRIES: usize = 200_000;
/// `Grep` 不搜比这更大的文件。
const GREP_MAX_FILE_BYTES: u64 = 8 * 1024 * 1024;
/// `Grep` 输出的字节上限。
pub(super) const GREP_OUTPUT_MAX: usize = 256 * 1024;
/// `Grep` 缺省的输出行数上限（`head_limit` 可以改）。
const GREP_DEFAULT_LINES: usize = 500;
/// `Grep` 一行最多显示这么多字符。
const GREP_LINE_CHARS: usize = 500;
/// `Grep` 最多跑这么久。
const GREP_TIME_BUDGET: Duration = Duration::from_secs(30);

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct GlobInput {
    pub pattern: String,
    #[serde(default)]
    pub path: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct GrepInput {
    pub pattern: String,
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub glob: Option<String>,
    #[serde(default)]
    pub output_mode: Option<String>,
    #[serde(default, rename = "-i")]
    pub ignore_case: Option<bool>,
    #[serde(default, rename = "-n")]
    pub line_numbers: Option<bool>,
    #[serde(default, rename = "-A")]
    pub after: Option<u32>,
    #[serde(default, rename = "-B")]
    pub before: Option<u32>,
    #[serde(default, rename = "-C")]
    pub context: Option<u32>,
    #[serde(default)]
    pub head_limit: Option<u64>,
}

/// glob → 匹配器。没有 `/` 的模式（`*.rs`）匹配任意深度的文件名；带 `/` 的匹配相对搜索目录的路径，`*` 不跨目录、`**` 跨。
/// Windows 上不区分大小写，模式里的 `\` 当 `/`。
fn matcher(pattern: &str) -> Result<GlobMatcher, String> {
    let mut pattern = if cfg!(windows) { pattern.replace('\\', "/") } else { pattern.to_string() };
    if pattern.trim().is_empty() {
        return Err("The pattern is empty.".to_string());
    }
    if !pattern.contains('/') {
        pattern = format!("**/{pattern}");
    }
    GlobBuilder::new(pattern.trim_start_matches("./"))
        .literal_separator(true)
        .case_insensitive(cfg!(windows))
        .build()
        .map(|g| g.compile_matcher())
        .map_err(|e| format!("Invalid glob pattern: {e}"))
}

/// `path` 相对 `base`，用 `/` 分隔（给 glob 匹配用）。
fn rel_slash(base: &Path, path: &Path) -> String {
    let rel = path.strip_prefix(base).unwrap_or(path);
    rel.components().map(|c| c.as_os_str().to_string_lossy()).collect::<Vec<_>>().join("/")
}

/// 搜索的起点：缺省是工作目录。
fn start(root: &Path, path: Option<&str>) -> Result<PathBuf, String> {
    match path {
        None => Ok(root.to_path_buf()),
        Some(raw) => paths::existing(root, raw).map_err(|e| e.message(raw)),
    }
}

/// 从 `base` 往下走的遍历器：不跟随符号链接、不进 `.git`、按文件名排序（结果稳定）。`ignore_rules` 决定看不看忽略规则。
fn walker(base: &Path, ignore_rules: bool) -> ignore::Walk {
    let mut wb = WalkBuilder::new(base);
    wb.standard_filters(false)
        .hidden(false)
        .follow_links(false)
        .git_ignore(ignore_rules)
        .git_exclude(ignore_rules)
        .ignore(ignore_rules)
        // 用户全局的 gitignore 不看：结果只取决于项目自己
        .git_global(false)
        // 搜子目录时也要套用仓库根的 `.gitignore`。往上只到带 `.git` 的那一级为止（`ignore` 的行为），所以 worktree 不会吃到
        // 外层项目的规则
        .parents(ignore_rules)
        .sort_by_file_name(|a, b| a.cmp(b))
        .filter_entry(|e| !paths::is_dot_git(e.file_name()));
    wb.build()
}

impl GlobInput {
    pub(super) fn prepare(&self, root: &Path) -> Result<(PathBuf, GlobMatcher), String> {
        let base = start(root, self.path.as_deref())?;
        if !base.is_dir() {
            return Err(format!("{} is not a directory.", base.display()));
        }
        Ok((base, matcher(&self.pattern)?))
    }
}

pub(super) fn glob(root: &Path, input: &GlobInput) -> ToolOutput {
    let (base, m) = match input.prepare(root) {
        Ok(search) => search,
        Err(why) => return ToolOutput::error(why),
    };
    let mut found: Vec<(SystemTime, PathBuf)> = Vec::new();
    let mut cut_short = false;
    for (visited, entry) in walker(&base, false).enumerate() {
        if visited >= WALK_MAX_ENTRIES {
            cut_short = true;
            break;
        }
        let Ok(entry) = entry else { continue };
        if !entry.file_type().is_some_and(|t| t.is_file()) {
            continue;
        }
        if m.is_match(rel_slash(&base, entry.path())) {
            let modified = entry.metadata().ok().and_then(|md| md.modified().ok()).unwrap_or(SystemTime::UNIX_EPOCH);
            found.push((modified, entry.into_path()));
        }
    }
    let total = found.len();
    // 最近改过的在前；时间相同按路径，结果稳定
    found.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    found.truncate(GLOB_MAX_RESULTS);
    let mut out = String::new();
    for (_, p) in &found {
        out.push_str(&p.display().to_string());
        out.push('\n');
    }
    if total == 0 {
        out.push_str("No files match the pattern.");
    }
    if total > found.len() {
        out.push_str(&format!("[The {} most recently modified of {total} matching files.]", found.len()));
    }
    if cut_short {
        out.push_str("[The search stopped early: the directory is very large. Search a subdirectory to see the rest.]");
    }
    ToolOutput {
        content: vec![ToolContent::Text(out)],
        detail: ToolResultDetail { match_count: Some(u32::try_from(total).unwrap_or(u32::MAX)), ..Default::default() },
        ..Default::default()
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Files,
    Content,
    Count,
}

/// 读一个文件当文本搜。太大、读不了、是二进制的返回 `None`（跳过）。
fn searchable(root: &Path, path: &Path) -> Option<String> {
    let f = fsopen::open_file_in(path, root).ok()?;
    if f.metadata().ok()?.len() > GREP_MAX_FILE_BYTES {
        return None;
    }
    let bytes = {
        use std::io::Read as _;
        let mut b = Vec::new();
        f.take(GREP_MAX_FILE_BYTES + 1).read_to_end(&mut b).ok()?;
        b
    };
    if let Some(d) = text::decode(&bytes) {
        return Some(d.text);
    }
    // 不是认得的编码：开头没有 NUL 的仍当文本（比如 Latin-1 的源码），按有损的 UTF-8 搜
    if bytes.iter().take(8192).any(|b| *b == 0) {
        return None;
    }
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

fn clip_line(line: &str) -> String {
    match line.char_indices().nth(GREP_LINE_CHARS) {
        Some((cut, _)) => format!("{}…", &line[..cut]),
        None => line.to_string(),
    }
}

pub(super) struct GrepPlan {
    base: PathBuf,
    mode: Mode,
    re: regex::Regex,
    name_filter: Option<GlobMatcher>,
}

impl GrepInput {
    pub(super) fn prepare(&self, root: &Path) -> Result<GrepPlan, String> {
        let mode = match self.output_mode.as_deref() {
            None | Some("files_with_matches") => Mode::Files,
            Some("content") => Mode::Content,
            Some("count") => Mode::Count,
            Some(other) => {
                return Err(format!("Unknown output_mode {other:?}. Use files_with_matches, content or count."))
            }
        };
        let re = RegexBuilder::new(&self.pattern)
            .case_insensitive(self.ignore_case.unwrap_or(false))
            .build()
            .map_err(|e| format!("Invalid regular expression: {e}"))?;
        let name_filter = self.glob.as_deref().map(matcher).transpose()?;
        let base = start(root, self.path.as_deref())?;
        Ok(GrepPlan { base, mode, re, name_filter })
    }
}

pub(super) fn grep(root: &Path, input: &GrepInput) -> ToolOutput {
    let GrepPlan { base, mode, re, name_filter } = match input.prepare(root) {
        Ok(plan) => plan,
        Err(why) => return ToolOutput::error(why),
    };
    let (before, after) =
        (input.before.or(input.context).unwrap_or(0) as usize, input.after.or(input.context).unwrap_or(0) as usize);
    let numbers = input.line_numbers.unwrap_or(true);
    let max_lines = input.head_limit.map_or(GREP_DEFAULT_LINES, |n| usize::try_from(n).unwrap_or(usize::MAX)).max(1);

    let single = base.is_file();
    let files: Box<dyn Iterator<Item = PathBuf>> = if single {
        Box::new(std::iter::once(base.clone()))
    } else {
        let filter_base = base.clone();
        Box::new(
            walker(&base, true)
                .filter_map(Result::ok)
                .filter(|e| e.file_type().is_some_and(|t| t.is_file()))
                .filter_map(move |e| match &name_filter {
                    Some(m) if !m.is_match(rel_slash(&filter_base, e.path())) => None,
                    _ => Some(e.into_path()),
                }),
        )
    };

    let began = Instant::now();
    let mut out = String::new();
    let (mut lines_out, mut matches, mut files_hit) = (0usize, 0u64, 0u64);
    let mut stopped: Option<&str> = None;
    'files: for (visited, path) in files.enumerate() {
        if visited >= WALK_MAX_ENTRIES {
            stopped = Some("the directory is very large");
            break;
        }
        if began.elapsed() > GREP_TIME_BUDGET {
            stopped = Some("the search took too long");
            break;
        }
        let Some(body) = searchable(root, &path) else { continue };
        let lines: Vec<&str> = body.lines().collect();
        let hits: Vec<usize> = lines.iter().enumerate().filter(|(_, l)| re.is_match(l)).map(|(i, _)| i).collect();
        if hits.is_empty() {
            continue;
        }
        files_hit += 1;
        matches += hits.len() as u64;
        let shown = path.display();
        let mut emit = |line: String, out: &mut String| -> bool {
            if lines_out >= max_lines || out.len() + line.len() + 1 > GREP_OUTPUT_MAX {
                return false;
            }
            out.push_str(&line);
            out.push('\n');
            lines_out += 1;
            true
        };
        match mode {
            Mode::Files => {
                if !emit(shown.to_string(), &mut out) {
                    stopped = Some("the output limit was reached");
                    break 'files;
                }
            }
            Mode::Count => {
                if !emit(format!("{shown}:{}", hits.len()), &mut out) {
                    stopped = Some("the output limit was reached");
                    break 'files;
                }
            }
            Mode::Content => {
                // 每个命中连同上下文是一段；相邻或重叠的段合在一起，不相连的段之间一行 `--`
                let mut next = 0usize;
                for (k, &hit) in hits.iter().enumerate() {
                    let from = hit.saturating_sub(before).max(next);
                    let to = (hit + after).min(lines.len() - 1);
                    if k > 0 && from > next && (before > 0 || after > 0) && !emit("--".to_string(), &mut out) {
                        stopped = Some("the output limit was reached");
                        break 'files;
                    }
                    for (i, line) in lines.iter().enumerate().take(to + 1).skip(from) {
                        let sep = if hits.binary_search(&i).is_ok() { ':' } else { '-' };
                        let line = clip_line(line);
                        let row = match (single, numbers) {
                            (true, true) => format!("{}{sep}{line}", i + 1),
                            (true, false) => line,
                            (false, true) => format!("{shown}{sep}{}{sep}{line}", i + 1),
                            (false, false) => format!("{shown}{sep}{line}"),
                        };
                        if !emit(row, &mut out) {
                            stopped = Some("the output limit was reached");
                            break 'files;
                        }
                    }
                    next = to + 1;
                }
            }
        }
    }
    if files_hit == 0 {
        out.push_str("No matches found.");
    }
    if let Some(why) = stopped {
        out.push_str(&format!(
            "[The results are incomplete: {why}. Narrow the search with path, glob or a more specific pattern.]"
        ));
    }
    let count = if mode == Mode::Files { files_hit } else { matches };
    ToolOutput {
        content: vec![ToolContent::Text(out)],
        detail: ToolResultDetail { match_count: Some(u32::try_from(count).unwrap_or(u32::MAX)), ..Default::default() },
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn root() -> (tempfile::TempDir, PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let root = crate::sys::canonicalize(tmp.path()).unwrap();
        (tmp, root)
    }

    fn put(root: &Path, rel: &str, body: &str) {
        let p = root.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, body).unwrap();
    }

    fn glob_in(root: &Path, pattern: &str, path: Option<&str>) -> ToolOutput {
        glob(root, &GlobInput { pattern: pattern.to_string(), path: path.map(str::to_string) })
    }

    fn grep_with(root: &Path, pattern: &str, f: impl FnOnce(&mut GrepInput)) -> ToolOutput {
        let mut input = GrepInput {
            pattern: pattern.to_string(),
            path: None,
            glob: None,
            output_mode: None,
            ignore_case: None,
            line_numbers: None,
            after: None,
            before: None,
            context: None,
            head_limit: None,
        };
        f(&mut input);
        grep(root, &input)
    }

    /// 结果里的路径换成相对工作目录、`/` 分隔的写法，方便比较。
    fn rel_lines(root: &Path, out: &ToolOutput) -> Vec<String> {
        let prefix = format!("{}{}", root.display(), std::path::MAIN_SEPARATOR);
        out.joined_text().lines().map(|l| l.replace(&prefix, "").replace('\\', "/")).collect()
    }

    #[test]
    fn glob_matches_names_at_any_depth_and_paths_with_slashes() {
        let (_tmp, root) = root();
        for f in ["a.rs", "src/b.rs", "src/deep/c.rs", "src/d.txt", "docs/e.md"] {
            put(&root, f, "x");
        }
        let mut all_rs = rel_lines(&root, &glob_in(&root, "*.rs", None));
        all_rs.sort();
        assert_eq!(all_rs, ["a.rs", "src/b.rs", "src/deep/c.rs"]);
        // 带 `/` 的模式：`*` 不跨目录，`**` 跨
        assert_eq!(rel_lines(&root, &glob_in(&root, "src/*.rs", None)), ["src/b.rs"]);
        let mut nested = rel_lines(&root, &glob_in(&root, "src/**/*.rs", None));
        nested.sort();
        assert_eq!(nested, ["src/b.rs", "src/deep/c.rs"]);
        // 从子目录搜：模式相对那个目录
        assert_eq!(rel_lines(&root, &glob_in(&root, "deep/*.rs", Some("src"))), ["src/deep/c.rs"]);
        let none = glob_in(&root, "*.zig", None);
        assert_eq!(none.joined_text(), "No files match the pattern.");
        assert_eq!(none.detail.match_count, Some(0));
    }

    #[test]
    fn glob_lists_the_most_recently_modified_first() {
        let (_tmp, root) = root();
        put(&root, "old.txt", "x");
        put(&root, "new.txt", "x");
        let past = SystemTime::now() - Duration::from_secs(3600);
        std::fs::File::options().write(true).open(root.join("old.txt")).unwrap().set_modified(past).unwrap();
        assert_eq!(rel_lines(&root, &glob_in(&root, "*.txt", None)), ["new.txt", "old.txt"]);
    }

    #[test]
    fn glob_skips_dot_git_but_not_ignored_files() {
        let (_tmp, root) = root();
        put(&root, ".git/config", "x");
        put(&root, ".gitignore", "target/\n");
        put(&root, "target/out.bin", "x");
        put(&root, ".hidden/h.txt", "x");
        let mut all = rel_lines(&root, &glob_in(&root, "**/*", None));
        all.sort();
        assert_eq!(all, [".gitignore", ".hidden/h.txt", "target/out.bin"]);
    }

    #[test]
    fn glob_refuses_bad_patterns_and_paths_outside() {
        let (_tmp, root) = root();
        put(&root, "f.txt", "x");
        assert!(glob_in(&root, "a{b", None).is_error);
        assert!(glob_in(&root, " ", None).is_error);
        let outside = glob_in(&root, "*", Some(".."));
        assert!(outside.is_error && outside.joined_text().contains("outside the working directory"), "{outside:?}");
        assert!(glob_in(&root, "*", Some("f.txt")).is_error, "a file is not a directory to search");
    }

    #[cfg(unix)]
    #[test]
    fn searches_do_not_follow_links_out_of_the_working_directory() {
        let (_tmp, root) = root();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("secret.txt"), "needle outside").unwrap();
        put(&root, "inside.txt", "needle inside");
        std::os::unix::fs::symlink(outside.path(), root.join("linkdir")).unwrap();
        std::os::unix::fs::symlink(outside.path().join("secret.txt"), root.join("linkfile.txt")).unwrap();
        assert_eq!(rel_lines(&root, &glob_in(&root, "*.txt", None)), ["inside.txt"]);
        assert_eq!(rel_lines(&root, &grep_with(&root, "needle", |_| {})), ["inside.txt"]);
        let direct = grep_with(&root, "needle", |i| i.path = Some("linkdir".into()));
        assert!(direct.is_error && direct.joined_text().contains("outside the working directory"), "{direct:?}");
    }

    #[test]
    fn grep_lists_files_counts_and_matching_lines() {
        let (_tmp, root) = root();
        put(&root, "a.rs", "fn alpha() {}\nfn beta() {}\n// alpha again\n");
        put(&root, "src/b.rs", "fn gamma() {}\n");
        put(&root, "notes.md", "alpha in prose\n");

        let files = grep_with(&root, "alpha", |_| {});
        assert_eq!(rel_lines(&root, &files), ["a.rs", "notes.md"]);
        assert_eq!(files.detail.match_count, Some(2));

        let counts = grep_with(&root, "alpha", |i| i.output_mode = Some("count".into()));
        assert_eq!(rel_lines(&root, &counts), ["a.rs:2", "notes.md:1"]);
        assert_eq!(counts.detail.match_count, Some(3));

        let content = grep_with(&root, r"fn \w+", |i| {
            i.output_mode = Some("content".into());
            i.glob = Some("*.rs".into());
        });
        assert_eq!(
            rel_lines(&root, &content),
            ["a.rs:1:fn alpha() {}", "a.rs:2:fn beta() {}", "src/b.rs:1:fn gamma() {}"]
        );

        let none = grep_with(&root, "zeta", |_| {});
        assert_eq!(none.joined_text(), "No matches found.");
        assert!(!none.is_error);
    }

    #[test]
    fn grep_options_case_line_numbers_context_and_limits() {
        let (_tmp, root) = root();
        put(&root, "f.txt", "one\ntwo\nTHREE\nfour\nfive\nsix\nthree again\n");
        let file = |i: &mut GrepInput| {
            i.path = Some("f.txt".into());
            i.output_mode = Some("content".into());
        };
        // 搜单个文件时不重复文件名
        let insensitive = grep_with(&root, "three", |i| {
            file(i);
            i.ignore_case = Some(true);
        });
        assert_eq!(insensitive.joined_text(), "3:THREE\n7:three again\n");
        let bare = grep_with(&root, "three", |i| {
            file(i);
            i.line_numbers = Some(false);
        });
        assert_eq!(bare.joined_text(), "three again\n");
        // 上下文行用 `-` 标，不相连的两段之间一行 `--`
        let ctx = grep_with(&root, "(?i)three", |i| {
            file(i);
            i.context = Some(1);
        });
        assert_eq!(ctx.joined_text(), "2-two\n3:THREE\n4-four\n--\n6-six\n7:three again\n");
        // 相邻的段合并，不重复行
        let merged = grep_with(&root, "two|THREE", |i| {
            file(i);
            i.before = Some(1);
            i.after = Some(1);
        });
        assert_eq!(merged.joined_text(), "1-one\n2:two\n3:THREE\n4-four\n");
        let limited = grep_with(&root, ".", |i| {
            file(i);
            i.head_limit = Some(2);
        });
        assert!(limited.joined_text().starts_with("1:one\n2:two\n[The results are incomplete"), "{limited:?}");
    }

    #[test]
    fn glob_and_grep_refuse_dot_git_as_the_path_and_never_walk_into_it() {
        let (_tmp, root) = root();
        put(&root, ".git/HEAD", "ref: refs/heads/main\n");
        put(&root, ".git/logs/HEAD", "0000 1111 commit: zebramarker subject\n");
        put(&root, "sub/.git/logs/HEAD", "0000 1111 commit: zebramarker nested\n");
        put(&root, "wt/.git", "gitdir: /x/.git/worktrees/wt zebramarker\n");
        put(&root, "src/main.rs", "zebramarker in source\n");
        put(&root, ".hidden/h.txt", "zebramarker hidden\n");
        put(&root, "target/out.txt", "zebramarker ignored\n");
        put(&root, ".gitignore", "target/\n");
        let refused = ".git is inside .git. The file tools do not read there.";
        for path in [".git", ".git/logs", "sub/.GIT"] {
            let g = glob_in(&root, "*", Some(path));
            assert!(g.is_error && g.joined_text().ends_with("The file tools do not read there."), "{path}: {g:?}");
            let r = grep_with(&root, "zebramarker", |i| i.path = Some(path.into()));
            assert!(r.is_error && r.joined_text().ends_with("The file tools do not read there."), "{path}: {r:?}");
        }
        assert_eq!(glob_in(&root, "*", Some(".git")).joined_text(), refused);

        // 自己走的时候不进 `.git`：隐藏的、被忽略的文件在别处也一样
        for pattern in ["**/*", "HEAD", "*", "**/HEAD", "config", "logs/*"] {
            let found = rel_lines(&root, &glob_in(&root, pattern, None));
            assert!(
                found.iter().all(|l| !l.contains(".git/") && l != ".git" && !l.ends_with("/.git")),
                "{pattern}: {found:?}"
            );
        }
        let all = rel_lines(&root, &glob_in(&root, "**/*", None));
        assert!(all.contains(&".hidden/h.txt".to_string()) && all.contains(&"target/out.txt".to_string()), "{all:?}");
        assert_eq!(glob_in(&root, "HEAD", None).joined_text(), "No files match the pattern.");

        for mode in [None, Some("content"), Some("count")] {
            let out = grep_with(&root, "zebramarker", |i| i.output_mode = mode.map(str::to_string));
            let text = out.joined_text().replace('\\', "/");
            assert!(
                !text.contains(".git") && !text.contains("subject") && !text.contains("nested"),
                "{mode:?}: {text}"
            );
            assert!(text.contains("src/main.rs"), "{mode:?}: {text}");
        }
        let only_in_git = grep_with(&root, "zebramarker subject", |_| {});
        assert!(!only_in_git.is_error, "{only_in_git:?}");
        assert!(!only_in_git.joined_text().contains(".git"), "{only_in_git:?}");
        assert_eq!(only_in_git.detail.match_count, Some(0), "{only_in_git:?}");
    }

    #[test]
    fn grep_honours_gitignore_and_skips_dot_git_and_binaries() {
        let (_tmp, root) = root();
        put(&root, ".git/HEAD", "needle in git\n");
        put(&root, ".gitignore", "target/\n*.log\n");
        put(&root, "target/out.txt", "needle in build output\n");
        put(&root, "debug.log", "needle in a log\n");
        put(&root, "src/main.rs", "needle in source\n");
        put(&root, ".hidden/h.txt", "needle in a hidden directory\n");
        std::fs::write(root.join("blob.bin"), b"needle\x00\x01\x02").unwrap();
        assert_eq!(rel_lines(&root, &grep_with(&root, "needle", |_| {})), [".hidden/h.txt", "src/main.rs"]);
        // 搜子目录时仓库根的规则照样生效
        put(&root, "src/gen/x.log", "needle generated\n");
        assert_eq!(rel_lines(&root, &grep_with(&root, "needle", |i| i.path = Some("src".into()))), ["src/main.rs"]);
        // 直接点名一个被忽略的文件：照搜
        let named = grep_with(&root, "needle", |i| i.path = Some("debug.log".into()));
        assert_eq!(rel_lines(&root, &named), ["debug.log"]);
    }

    /// worktree 在项目目录里面（`<项目>/.anycon/worktrees/<名字>`），外层项目的忽略规则不该让它里面的文件全被跳过。
    #[test]
    fn a_working_directory_nested_in_another_repository_ignores_the_outer_rules() {
        let (_tmp, outer) = root();
        put(&outer, ".git/HEAD", "ref: refs/heads/main\n");
        put(&outer, ".gitignore", ".anycon/\n");
        let wt = outer.join(".anycon/worktrees/one");
        put(&wt, ".git", "gitdir: ../../../.git/worktrees/one\n");
        put(&wt, "src/lib.rs", "needle in the worktree\n");
        assert_eq!(rel_lines(&wt, &grep_with(&wt, "needle", |_| {})), ["src/lib.rs"]);
    }

    #[test]
    fn grep_reads_utf16_and_crlf_files() {
        let (_tmp, root) = root();
        let utf16 = text::encode("first\nneedle here\n", text::Encoding::Utf16Le, true);
        std::fs::write(root.join("wide.txt"), utf16).unwrap();
        let out = grep_with(&root, "needle", |i| i.output_mode = Some("content".into()));
        assert_eq!(rel_lines(&root, &out), ["wide.txt:2:needle here"]);
    }

    #[test]
    fn grep_reports_bad_input() {
        let (_tmp, root) = root();
        put(&root, "f.txt", "x");
        let bad_re = grep_with(&root, "a(", |_| {});
        assert!(bad_re.is_error && bad_re.joined_text().starts_with("Invalid regular expression"), "{bad_re:?}");
        let bad_mode = grep_with(&root, "a", |i| i.output_mode = Some("lines".into()));
        assert!(bad_mode.is_error && bad_mode.joined_text().contains("Unknown output_mode"), "{bad_mode:?}");
        let outside = grep_with(&root, "a", |i| i.path = Some("../..".into()));
        assert!(outside.is_error && outside.joined_text().contains("outside the working directory"), "{outside:?}");
        let missing = grep_with(&root, "a", |i| i.path = Some("nope".into()));
        assert!(missing.is_error && missing.joined_text().contains("does not exist"), "{missing:?}");
    }
}
