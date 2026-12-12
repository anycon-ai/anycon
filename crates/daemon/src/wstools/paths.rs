//! 工具给的路径 → 会话工作目录里的路径（docs/spec/daemon.md § 29.6「路径」）。
//!
//! 两层：
//!
//! - [`resolve`] 是纯词法的：相对路径按工作目录解析，`.` / `..` 折叠，结果必须在工作目录之下。不碰文件系统。
//! - [`existing`]（读）和 [`target`]（写）再按文件系统的实际情况核一遍：解析符号链接之后的规范路径必须还在工作目录里。
//!   工作目录里指向工作目录里的符号链接照常可用，指向外面的不行。
//!
//! 这两层都只是「决定去打开哪里」。真正打开和写入时还有一层（`fsopen`）：逐级不跟随符号链接，所以检查之后才被换掉的
//! 目录不会把读写带到工作目录之外（Windows 上写入有一个很短的窗口，见 `files` 模块）。
//!
//! **`.git`**：[`target`] 拒绝写它下面的任何东西，也拒绝写名为 `.git` 的文件（worktree 里它是指向管理目录的指针）。
//! 工作目录是主 checkout 时 `hooks/` 就在里面，写进去的脚本会在用户之后的 `git commit` 里执行（ADR-34 第 9 条）。
//! [`existing`]（读）同样拒绝：读不经审批，而 `.git` 里有 reflog（所有分支和 stash 上的提交信息）、`packed-refs`、
//! `config`（远端地址里可能带凭证）。词法路径和解析符号链接之后的路径都判断，所以指到 `.git` 里面的链接也不行。
//! 文件系统会把几种别的写法也当成 `.git`，一并拒绝：大小写不同的、Windows 上结尾带点或空格的、NTFS 的短名 `GIT~1`、
//! HFS+ 上夹了不可见字符的。

use std::ffi::{OsStr, OsString};
use std::io;
use std::path::{Component, Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum PathError {
    Empty,
    /// 不在工作目录里（词法上，或者解析符号链接之后）。
    Outside,
    /// 要写的地方在 `.git` 里。
    GitDir,
    /// 要读的地方在 `.git` 里。
    GitDirRead,
    NotFound,
    Invalid(String),
    Io(String),
}

impl PathError {
    /// 给模型看的一句话。`raw` 是它给的路径。
    pub(super) fn message(&self, raw: &str) -> String {
        match self {
            PathError::Empty => "The path is empty.".to_string(),
            PathError::Outside => {
                format!(
                    "{raw} is outside the working directory. The file tools only work inside the working directory."
                )
            }
            PathError::GitDir => format!("{raw} is inside .git. The file tools do not write there."),
            PathError::GitDirRead => format!("{raw} is inside .git. The file tools do not read there."),
            PathError::NotFound => format!("{raw} does not exist."),
            PathError::Invalid(why) => format!("{raw}: {why}."),
            PathError::Io(why) => format!("{raw}: {why}"),
        }
    }
}

/// 两段路径名是不是同一个。Windows 的文件名不区分大小写，模型写的盘符和目录名常常和实际的大小写不一样。
fn same_name(a: &OsStr, b: &OsStr, ignore_case: bool) -> bool {
    if ignore_case {
        a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase()
    } else {
        a == b
    }
}

/// HFS+ 比较文件名时忽略的字符（和 git 的 `is_hfs_dotgit` 同一张表）。
fn hfs_ignorable(c: char) -> bool {
    matches!(c, '\u{200C}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{206A}'..='\u{206F}' | '\u{FEFF}')
}

/// 这一段在某种文件系统上会不会被当成 `.git`。
pub(super) fn is_dot_git(name: &OsStr) -> bool {
    let s: String = name.to_string_lossy().chars().filter(|c| !hfs_ignorable(*c)).collect();
    let s = s.trim_end_matches(['.', ' ']).to_ascii_lowercase();
    s == ".git" || s == "git~1"
}

/// `path`（在 `root` 之下）相对 `root` 的各段里有没有 `.git`。
pub(super) fn has_git_segment(root: &Path, path: &Path) -> bool {
    path.strip_prefix(root).is_ok_and(|rel| rel.components().any(|c| is_dot_git(c.as_os_str())))
}

/// Windows 上不能当文件名用、或者含义不是「这个名字的文件」的写法。别的系统上这些都是普通名字。
pub(super) fn windows_name_problem(name: &str) -> Option<&'static str> {
    if name.contains(':') {
        return Some("a name with ':' addresses an alternate data stream on Windows");
    }
    if name.ends_with(['.', ' ']) {
        return Some("Windows drops a trailing dot or space from a name");
    }
    if name.chars().any(|c| c.is_control() || matches!(c, '<' | '>' | '"' | '|' | '?' | '*')) {
        return Some("the name has a character that Windows does not allow");
    }
    let stem = name.split('.').next().unwrap_or(name).trim_end_matches(' ').to_ascii_uppercase();
    let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$")
        || (stem.len() == 4
            && (stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.as_bytes()[3].is_ascii_digit()
            && stem.as_bytes()[3] != b'0');
    reserved.then_some("the name is a reserved device name on Windows")
}

/// 词法解析：`raw` → 工作目录 `root` 之下的绝对路径。`root` 是规范路径。不碰文件系统。
pub(super) fn resolve(root: &Path, raw: &str) -> Result<PathBuf, PathError> {
    resolve_as(root, raw, cfg!(windows))
}

/// [`resolve`]，`windows` 决定名字比较是否不区分大小写、是否套用 Windows 的文件名规则（测试里两种都走）。
fn resolve_as(root: &Path, raw: &str, windows: bool) -> Result<PathBuf, PathError> {
    if raw.trim().is_empty() {
        return Err(PathError::Empty);
    }
    if raw.contains('\0') {
        return Err(PathError::Invalid("the path has a NUL character".to_string()));
    }
    let given = crate::sys::simplified(Path::new(raw));
    let joined;
    let body: &Path = if given.is_absolute() {
        given
    } else {
        // Windows 上 `C:foo`（带盘符的相对路径）和 `\foo`（没有盘符的根）都不算绝对路径，指向哪里取决于进程的当前目录
        if given.components().any(|c| matches!(c, Component::Prefix(_) | Component::RootDir)) {
            return Err(PathError::Invalid("use a path relative to the working directory, or a full path".to_string()));
        }
        joined = root.join(given);
        &joined
    };
    let mut parts: Vec<Component<'_>> = Vec::new();
    for c in body.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => match parts.last() {
                Some(Component::Normal(_)) => {
                    parts.pop();
                }
                _ => return Err(PathError::Outside),
            },
            other => parts.push(other),
        }
    }
    let base: Vec<Component<'_>> = root.components().collect();
    let under = parts.len() >= base.len()
        && base.iter().zip(&parts).all(|(a, b)| same_name(a.as_os_str(), b.as_os_str(), windows));
    if !under {
        return Err(PathError::Outside);
    }
    let mut out = root.to_path_buf();
    for c in &parts[base.len()..] {
        let Component::Normal(name) = c else { return Err(PathError::Outside) };
        if windows {
            if let Some(why) = windows_name_problem(&name.to_string_lossy()) {
                return Err(PathError::Invalid(why.to_string()));
            }
        }
        out.push(name);
    }
    Ok(out)
}

fn io_error(e: &io::Error) -> PathError {
    if e.kind() == io::ErrorKind::NotFound {
        PathError::NotFound
    } else {
        PathError::Io(e.to_string())
    }
}

/// 一个已经存在的文件或目录：返回它的规范路径（符号链接已解析），必须在工作目录里、不在 `.git` 里。
pub(super) fn existing(root: &Path, raw: &str) -> Result<PathBuf, PathError> {
    let p = resolve(root, raw)?;
    if has_git_segment(root, &p) {
        return Err(PathError::GitDirRead);
    }
    let real = crate::sys::canonicalize(&p).map_err(|e| io_error(&e))?;
    if !real.starts_with(root) {
        return Err(PathError::Outside);
    }
    if has_git_segment(root, &real) {
        return Err(PathError::GitDirRead);
    }
    Ok(real)
}

/// 要写的一个文件：在哪个已经存在的目录下、还要建哪几级目录、文件名是什么。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Target {
    /// 已经存在的那一级目录：规范路径，在工作目录里（可以就是工作目录）。
    pub dir: PathBuf,
    /// `dir` 下面还要建的各级目录，从外到里。
    pub create: Vec<OsString>,
    pub name: OsString,
}

impl Target {
    pub(super) fn path(&self) -> PathBuf {
        let mut p = self.dir.clone();
        p.extend(&self.create);
        p.push(&self.name);
        p
    }
}

/// 要写的文件 `raw` 落在哪里。文件已经存在时写它的规范路径（经工作目录里的符号链接指到的那个文件）；不存在时，
/// 已经存在的那一级上级目录按规范路径算。两种情况都必须在工作目录里、不在 `.git` 里。
pub(super) fn target(root: &Path, raw: &str) -> Result<Target, PathError> {
    let p = resolve(root, raw)?;
    if p == root {
        return Err(PathError::Invalid("this is the working directory itself".to_string()));
    }
    match crate::sys::canonicalize(&p) {
        Ok(real) => {
            let (Some(dir), Some(name)) = (real.parent(), real.file_name()) else { return Err(PathError::Outside) };
            if !real.starts_with(root) || real == root {
                return Err(PathError::Outside);
            }
            if has_git_segment(root, &real) {
                return Err(PathError::GitDir);
            }
            return Ok(Target { dir: dir.to_path_buf(), create: Vec::new(), name: name.to_os_string() });
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(PathError::Io(e.to_string())),
    }
    // 解析不出来但名字在：悬空的符号链接。不顺着它去建文件
    if std::fs::symlink_metadata(&p).is_ok() {
        return Err(PathError::Invalid("this is a symbolic link that points nowhere".to_string()));
    }
    let Some(name) = p.file_name().map(OsStr::to_os_string) else { return Err(PathError::Outside) };
    // 往上找到已经存在的那一级。`p` 在 `root` 之下，最迟到 `root` 停下
    let mut create: Vec<OsString> = Vec::new();
    let mut cur = p.parent().ok_or(PathError::Outside)?;
    loop {
        match std::fs::symlink_metadata(cur) {
            Ok(_) => break,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                create.push(cur.file_name().ok_or(PathError::Outside)?.to_os_string());
                cur = cur.parent().ok_or(PathError::Outside)?;
            }
            Err(e) => return Err(PathError::Io(e.to_string())),
        }
    }
    create.reverse();
    let dir = crate::sys::canonicalize(cur).map_err(|e| PathError::Io(e.to_string()))?;
    if !dir.starts_with(root) {
        return Err(PathError::Outside);
    }
    if !dir.is_dir() {
        return Err(PathError::Invalid("a parent of this path is not a directory".to_string()));
    }
    let t = Target { dir, create, name };
    if has_git_segment(root, &t.path()) {
        return Err(PathError::GitDir);
    }
    Ok(t)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn root() -> (tempfile::TempDir, PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let root = crate::sys::canonicalize(tmp.path()).unwrap();
        (tmp, root)
    }

    #[test]
    fn relative_paths_resolve_under_the_working_directory() {
        let (_tmp, root) = root();
        assert_eq!(resolve(&root, "src/main.rs").unwrap(), root.join("src/main.rs"));
        assert_eq!(resolve(&root, "./a/../b/./c.txt").unwrap(), root.join("b/c.txt"));
        assert_eq!(resolve(&root, ".").unwrap(), root);
    }

    #[test]
    fn absolute_paths_must_be_under_the_working_directory() {
        let (_tmp, root) = root();
        let inside = root.join("a/b.txt");
        assert_eq!(resolve(&root, inside.to_str().unwrap()).unwrap(), inside);
        let dotted = format!("{}/a/../c.txt", root.display());
        assert_eq!(resolve(&root, &dotted).unwrap(), root.join("c.txt"));
        let outside = root.parent().unwrap().join("elsewhere.txt");
        assert_eq!(resolve(&root, outside.to_str().unwrap()), Err(PathError::Outside));
        // 名字以工作目录的名字开头的兄弟目录不算在里面
        let sibling = format!("{}-other/x", root.display());
        assert_eq!(resolve(&root, &sibling), Err(PathError::Outside));
    }

    #[test]
    fn dot_dot_cannot_climb_out() {
        let (_tmp, root) = root();
        assert_eq!(resolve(&root, "../x"), Err(PathError::Outside));
        assert_eq!(resolve(&root, "a/../../x"), Err(PathError::Outside));
        let climbing = format!("{}/../x", root.display());
        assert_eq!(resolve(&root, &climbing), Err(PathError::Outside));
        // 以 `/` 开头的在 Windows 上不是绝对路径（没有盘符），报的是另一种错；哪种都不能解析出来
        assert!(resolve(&root, "/../../../etc/passwd").is_err());
    }

    #[test]
    fn empty_and_nul_paths_are_refused() {
        let (_tmp, root) = root();
        assert_eq!(resolve(&root, "  "), Err(PathError::Empty));
        assert!(matches!(resolve(&root, "a\0b"), Err(PathError::Invalid(_))));
    }

    #[test]
    fn windows_rules_ignore_case_and_refuse_names_that_mean_something_else() {
        let (_tmp, root) = root();
        let shouting = root.to_str().unwrap().to_uppercase();
        if shouting != root.to_str().unwrap() {
            assert_eq!(resolve_as(&root, &format!("{shouting}/a.txt"), true).unwrap(), root.join("a.txt"));
            assert_eq!(resolve_as(&root, &format!("{shouting}/a.txt"), false), Err(PathError::Outside));
        }
        for bad in ["a.txt:stream", "dir./x", "trailing ", "NUL", "nul.txt", "COM1", "lpt9.log", "a?b", "a*b", "x|y"] {
            assert!(matches!(resolve_as(&root, bad, true), Err(PathError::Invalid(_))), "{bad}");
            assert!(resolve_as(&root, bad, false).is_ok(), "{bad} is an ordinary name elsewhere");
        }
        for fine in ["COM0", "com10.txt", "null", "console.log", "a.b.c", "auxiliary"] {
            assert!(resolve_as(&root, fine, true).is_ok(), "{fine}");
        }
    }

    #[test]
    fn dot_git_is_recognised_in_the_spellings_file_systems_accept() {
        for yes in
            [".git", ".GIT", ".Git", ".git.", ".git ", ".git. .", "git~1", "GIT~1", ".g\u{200c}it", "\u{feff}.git"]
        {
            assert!(is_dot_git(OsStr::new(yes)), "{yes:?}");
        }
        for no in [".gitignore", ".github", "git", ".git2", "x.git", "git~2", ".gitattributes"] {
            assert!(!is_dot_git(OsStr::new(no)), "{no:?}");
        }
    }

    #[test]
    fn existing_paths_are_canonical_and_must_stay_inside() {
        let (_tmp, root) = root();
        std::fs::create_dir_all(root.join("real")).unwrap();
        std::fs::write(root.join("real/f.txt"), "x").unwrap();
        assert_eq!(existing(&root, "real/f.txt").unwrap(), root.join("real/f.txt"));
        assert_eq!(existing(&root, "nope.txt"), Err(PathError::NotFound));
        assert_eq!(existing(&root, "../x"), Err(PathError::Outside));
    }

    #[cfg(unix)]
    #[test]
    fn links_inside_are_followed_and_links_to_the_outside_are_refused() {
        let (_tmp, root) = root();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("secret"), "s").unwrap();
        std::fs::create_dir_all(root.join("real")).unwrap();
        std::fs::write(root.join("real/f.txt"), "x").unwrap();
        std::os::unix::fs::symlink(root.join("real"), root.join("alias")).unwrap();
        std::os::unix::fs::symlink(outside.path(), root.join("out")).unwrap();
        std::os::unix::fs::symlink(outside.path().join("secret"), root.join("leak")).unwrap();

        assert_eq!(existing(&root, "alias/f.txt").unwrap(), root.join("real/f.txt"));
        assert_eq!(existing(&root, "out/secret"), Err(PathError::Outside));
        assert_eq!(existing(&root, "leak"), Err(PathError::Outside));

        // 写：经里面的链接落到真实的那个文件；经指向外面的链接一律拒绝，新文件也一样
        let t = target(&root, "alias/f.txt").unwrap();
        assert_eq!((t.dir.clone(), t.create.len(), t.path()), (root.join("real"), 0, root.join("real/f.txt")));
        assert_eq!(target(&root, "alias/new.txt").unwrap().path(), root.join("real/new.txt"));
        assert_eq!(target(&root, "leak"), Err(PathError::Outside));
        assert_eq!(target(&root, "out/new.txt"), Err(PathError::Outside));
        assert_eq!(target(&root, "out/deeper/new.txt"), Err(PathError::Outside));
    }

    #[cfg(unix)]
    #[test]
    fn a_dangling_link_is_not_written_through() {
        let (_tmp, root) = root();
        std::os::unix::fs::symlink(root.join("missing-target"), root.join("dangling")).unwrap();
        assert!(matches!(target(&root, "dangling"), Err(PathError::Invalid(_))));
    }

    #[test]
    fn targets_name_the_existing_directory_and_what_is_still_to_create() {
        let (_tmp, root) = root();
        std::fs::create_dir_all(root.join("a")).unwrap();
        let t = target(&root, "a/b/c/new.txt").unwrap();
        assert_eq!(t.dir, root.join("a"));
        assert_eq!(t.create, vec![OsString::from("b"), OsString::from("c")]);
        assert_eq!(t.name, OsString::from("new.txt"));
        assert_eq!(t.path(), root.join("a/b/c/new.txt"));

        let top = target(&root, "top.txt").unwrap();
        assert_eq!((top.dir, top.create.len()), (root.clone(), 0));

        assert!(matches!(target(&root, "."), Err(PathError::Invalid(_))));
        std::fs::write(root.join("a/file"), "x").unwrap();
        assert!(matches!(target(&root, "a/file/under.txt"), Err(PathError::Invalid(_) | PathError::Io(_))));
    }

    #[test]
    fn nothing_is_written_inside_dot_git() {
        let (_tmp, root) = root();
        std::fs::create_dir_all(root.join(".git/hooks")).unwrap();
        std::fs::write(root.join(".git/config"), "x").unwrap();
        for p in [".git/config", ".git/hooks/pre-commit", ".git/new/deep.txt", ".git", "sub/.git/hooks/x", "sub/.GIT/x"]
        {
            assert_eq!(target(&root, p), Err(PathError::GitDir), "{p}");
        }
        // 读也一样
        for p in [".git/config", ".git", "sub/.git/HEAD", ".GIT/config", ".git/nope"] {
            assert_eq!(existing(&root, p), Err(PathError::GitDirRead), "{p}");
        }
        // 名字像而不是的照常
        assert!(target(&root, ".gitignore").is_ok());
        assert!(target(&root, ".github/workflows/ci.yml").is_ok());
    }

    #[cfg(unix)]
    #[test]
    fn a_link_into_dot_git_does_not_get_around_the_rule() {
        let (_tmp, root) = root();
        std::fs::create_dir_all(root.join(".git/hooks")).unwrap();
        std::os::unix::fs::symlink(root.join(".git/hooks"), root.join("innocent")).unwrap();
        assert_eq!(target(&root, "innocent/pre-commit"), Err(PathError::GitDir));
        assert_eq!(existing(&root, "innocent"), Err(PathError::GitDirRead));
    }
}
