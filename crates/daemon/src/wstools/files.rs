//! `Read`、`Write`、`Edit`（docs/spec/daemon.md § 29.6）。
//!
//! **读**：路径先解析成工作目录里的规范路径（[`super::paths::existing`]），再经 `fsopen::open_file_in` 打开——从工作目录起
//! 逐级不跟随符号链接，所以解析之后才被换成链接的那一级读不到外面。
//!
//! **写**：`Write` 和 `Edit` 都先算出一份 [`WritePlan`]（落在哪、写什么字节、diff 是什么），再原子地写下去：
//! 同一个目录里建临时文件、写完、改名盖过去。别的进程不会读到写了一半的文件；失败时原文件不动。
//!
//! - **unix**：从工作目录起逐级 `openat(O_NOFOLLOW)` 拿到目标目录的 fd（缺的目录这时才建），临时文件和改名都相对这个 fd。
//!   拿到 fd 之后路径上的任何一级被换成什么都不影响文件落在哪里。已有文件的权限位保留。
//! - **Windows** 没有相对句柄的创建：逐级确认是真目录之后按路径建临时文件、改名，写完再按句柄复核文件还在工作目录里。
//!   检查和创建之间有一个很短的窗口——恰好在这一刻把某一级目录换成指向外面的链接，文件会落到那里，复核只能事后报出来
//!   （和落到工作目录的附件同一个限制，daemon.md § 7.10）。
//!
//! 编码和换行见 [`super::text`]：已有文件保持原样，新文件是 UTF-8、换行照模型给的。

use std::ffi::OsString;
use std::io::{self, Read as _};
use std::path::Path;

use anycon_adapters::acp::diff::unified_diff;
use anycon_protocol::{EditKind, FileChangeKind, ToolCallDetail, ToolCategory, ToolResultDetail};
use serde::Deserialize;
use sha2::{Digest, Sha256};

use super::paths::{self, PathError, Target};
use super::text::{self, Decoded, Encoding};
use super::{Preview, ToolContent, ToolOutput};
use crate::fsopen::{self, OpenError};

/// 当成文本处理的文件最大这么大。更大的不读进内存。
pub(super) const MAX_TEXT_FILE_BYTES: u64 = 16 * 1024 * 1024;
/// `Read` 一次返回的文字上限。
pub(super) const READ_OUTPUT_MAX: usize = 256 * 1024;
/// `Read` 缺省返回的行数。
pub(super) const DEFAULT_LINE_LIMIT: usize = 2000;
/// 一行超过这么多字符就截断。
const MAX_LINE_CHARS: usize = 2000;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ReadInput {
    pub file_path: String,
    #[serde(default)]
    pub offset: Option<u64>,
    #[serde(default)]
    pub limit: Option<u64>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct WriteInput {
    pub file_path: String,
    pub content: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct EditInput {
    pub file_path: String,
    pub old_string: String,
    pub new_string: String,
    #[serde(default, deserialize_with = "nullable_bool")]
    pub replace_all: bool,
}

fn nullable_bool<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<bool, D::Error> {
    Ok(Option::<bool>::deserialize(deserializer)?.unwrap_or_default())
}

fn open_message(e: &OpenError) -> String {
    match e {
        OpenError::Escaped => "it leads outside the working directory".to_string(),
        OpenError::WrongKind => "it is not a regular file".to_string(),
        OpenError::Io(e) => e.to_string(),
    }
}

/// 读整个文件，最多 `max` 字节。`real` 是工作目录 `root` 里的规范路径。
fn load(root: &Path, real: &Path, max: u64) -> Result<Vec<u8>, String> {
    let f = fsopen::open_file_in(real, root).map_err(|e| open_message(&e))?;
    let len = f.metadata().map_err(|e| e.to_string())?.len();
    if len > max {
        return Err(format!("it is too large ({len} bytes; the limit is {max})"));
    }
    let mut bytes = Vec::with_capacity(len as usize);
    f.take(max + 1).read_to_end(&mut bytes).map_err(|e| e.to_string())?;
    if bytes.len() as u64 > max {
        return Err(format!("it is too large (the limit is {max} bytes)"));
    }
    Ok(bytes)
}

pub(super) fn read_path(root: &Path, raw: &str) -> Result<std::path::PathBuf, String> {
    let path = paths::existing(root, raw).map_err(|e| e.message(raw))?;
    if path.is_dir() {
        return Err(format!("{raw} is a directory. Use Glob to list the files in it."));
    }
    if !path.is_file() {
        return Err(format!("{raw} is not a regular file."));
    }
    Ok(path)
}

pub(super) fn read(root: &Path, max_image_bytes: u64, input: &ReadInput) -> ToolOutput {
    let raw = &input.file_path;
    let real = match read_path(root, raw) {
        Ok(path) => path,
        Err(why) => return ToolOutput::error(why),
    };
    let bytes = match load(root, &real, MAX_TEXT_FILE_BYTES.max(max_image_bytes)) {
        Ok(b) => b,
        Err(why) => return ToolOutput::error(format!("Cannot read {raw}: {why}.")),
    };
    if let Some(mime) = crate::blobs::sniff_mime(&bytes) {
        if bytes.len() as u64 > max_image_bytes {
            return ToolOutput::error(format!(
                "{raw} is an image of {} bytes, larger than the {max_image_bytes} bytes that can be shown.",
                bytes.len()
            ));
        }
        return ToolOutput { content: vec![ToolContent::Image { mime, data: bytes }], ..Default::default() };
    }
    if bytes.len() as u64 > MAX_TEXT_FILE_BYTES {
        return ToolOutput::error(format!("Cannot read {raw}: it is too large ({} bytes).", bytes.len()));
    }
    let Some(decoded) = text::decode(&bytes) else {
        return ToolOutput::error(format!(
            "{raw} is a binary file ({} bytes) and cannot be shown as text.",
            bytes.len()
        ));
    };
    ToolOutput::text(numbered(&decoded.text, input.offset, input.limit))
}

/// 带行号的一段：`offset` 是从 1 起的行号，`limit` 是行数。没给全的地方在末尾注明还有多少、怎么接着读。
fn numbered(text: &str, offset: Option<u64>, limit: Option<u64>) -> String {
    if text.is_empty() {
        return "[The file exists but is empty.]".to_string();
    }
    let mut lines: Vec<&str> = text.split('\n').collect();
    // 以换行结尾的文件，最后那个空串不是一行
    if lines.last() == Some(&"") {
        lines.pop();
    }
    let total = lines.len();
    let first = usize::try_from(offset.unwrap_or(1).max(1)).unwrap_or(usize::MAX);
    if first > total {
        return format!("[The file has {total} lines; there is nothing at line {first}.]");
    }
    let want = usize::try_from(limit.unwrap_or(DEFAULT_LINE_LIMIT as u64).max(1)).unwrap_or(usize::MAX);
    let mut out = String::new();
    let mut shown = 0;
    for (i, line) in lines.iter().enumerate().skip(first - 1).take(want) {
        let mut piece = format!("{:>6}\t", i + 1);
        match line.char_indices().nth(MAX_LINE_CHARS) {
            Some((cut, _)) => {
                piece.push_str(&line[..cut]);
                piece.push_str("… [line truncated]");
            }
            None => piece.push_str(line),
        }
        piece.push('\n');
        // 至少给一行，哪怕它自己就超了
        if shown > 0 && out.len() + piece.len() > READ_OUTPUT_MAX {
            break;
        }
        out.push_str(&piece);
        shown += 1;
    }
    let last = first - 1 + shown;
    if first > 1 || last < total {
        out.push_str(&format!(
            "[Lines {first}-{last} of {total}.{}]",
            if last < total { format!(" Continue with offset {}.", last + 1) } else { String::new() }
        ));
    }
    out
}

#[derive(Debug, Clone, PartialEq)]
pub(super) struct Fingerprints {
    original: Option<[u8; 32]>,
    replacement: [u8; 32],
}

/// 一次写入的全部内容：落在哪、写什么、看起来是什么改动。算它不改任何文件。
#[derive(Debug)]
pub(super) struct WritePlan {
    target: Target,
    original: Option<[u8; 32]>,
    bytes: Vec<u8>,
    /// 新建（原来没有这个文件）。
    created: bool,
    /// 文件已经是要写的内容：不写，不碰它的修改时间。
    unchanged: bool,
    /// unified diff；文件太大或原来是二进制时没有。
    diff: Option<String>,
    /// 成功之后回给模型的一句话。
    summary: String,
}

impl WritePlan {
    pub(super) fn fingerprints(&self) -> Fingerprints {
        Fingerprints { original: self.original, replacement: Sha256::digest(&self.bytes).into() }
    }

    pub(super) fn display_path(&self) -> String {
        self.target.path().display().to_string()
    }

    pub(super) fn preview(&self, kind: EditKind) -> Preview {
        let detail = ToolCallDetail { path: Some(self.display_path()), edit_kind: Some(kind), ..Default::default() };
        Preview {
            category: ToolCategory::FileEdit,
            detail,
            diff: self.diff.clone(),
            fingerprints: Some(self.fingerprints()),
        }
    }
}

/// diff 文件头里的名字：相对工作目录、用 `/` 分隔。
fn rel_name(root: &Path, path: &Path) -> String {
    let rel = path.strip_prefix(root).unwrap_or(path);
    rel.components().map(|c| c.as_os_str().to_string_lossy()).collect::<Vec<_>>().join("/")
}

fn diff_of(root: &Path, path: &Path, old: Option<&str>, new: &str) -> Option<String> {
    let rel = rel_name(root, path);
    let old_name = if old.is_some() { format!("a/{rel}") } else { "/dev/null".to_string() };
    unified_diff(&old_name, &format!("b/{rel}"), old, new).filter(|d| !d.is_empty())
}

fn line_count(text: &str) -> usize {
    if text.is_empty() {
        0
    } else {
        text.split('\n').count() - usize::from(text.ends_with('\n'))
    }
}

/// 保留原始字节的摘要；二进制文件也可整体替换。
struct Existing {
    hash: [u8; 32],
    decoded: Option<Decoded>,
}

fn load_existing(root: &Path, target: &Target) -> Result<Option<Existing>, String> {
    if !target.create.is_empty() {
        return Ok(None);
    }
    let path = target.path();
    match std::fs::symlink_metadata(&path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.to_string()),
        Ok(md) if md.is_dir() => return Err("it is a directory".to_string()),
        Ok(_) => {}
    }
    let bytes = load(root, &path, MAX_TEXT_FILE_BYTES)?;
    Ok(Some(Existing { hash: Sha256::digest(&bytes).into(), decoded: text::decode(&bytes) }))
}

pub(super) fn plan_write(root: &Path, input: &WriteInput) -> Result<WritePlan, String> {
    let raw = &input.file_path;
    let target = paths::target(root, raw).map_err(|e| e.message(raw))?;
    let path = target.path();
    let existing = load_existing(root, &target).map_err(|why| format!("Cannot write {raw}: {why}."))?;
    let original = existing.as_ref().map(|old| old.hash);
    let new_text = text::to_lf(&input.content).into_owned();
    let lines = line_count(&new_text);
    let shown = path.display();
    let (bytes, created, unchanged, diff, summary) = match existing {
        None => {
            let bytes = text::encode(&new_text, Encoding::Utf8, false);
            (bytes, true, false, diff_of(root, &path, None, &new_text), format!("Created {shown} ({lines} lines)."))
        }
        Some(Existing { decoded: Some(old), .. }) => {
            let bytes = text::encode(&new_text, old.encoding, old.crlf);
            let diff = diff_of(root, &path, Some(&old.text), &new_text);
            let unchanged = old.text == new_text;
            let summary = if unchanged {
                format!("{shown} already has this content; nothing changed.")
            } else {
                format!("Updated {shown} ({lines} lines).")
            };
            (bytes, false, unchanged, diff, summary)
        }
        // 原来是二进制：整个换掉，没有 diff
        Some(Existing { decoded: None, .. }) => {
            let bytes = text::encode(&new_text, Encoding::Utf8, false);
            (bytes, false, false, None, format!("Replaced the binary file {shown} with text ({lines} lines)."))
        }
    };
    Ok(WritePlan { target, original, bytes, created, unchanged, diff, summary })
}

pub(super) fn plan_edit(root: &Path, input: &EditInput) -> Result<WritePlan, String> {
    let raw = &input.file_path;
    let (old, new) = (text::to_lf(&input.old_string), text::to_lf(&input.new_string));
    if old == new {
        return Err("old_string and new_string are the same; there is nothing to change.".to_string());
    }
    let target = match paths::target(root, raw) {
        Ok(t) => t,
        Err(e) => return Err(e.message(raw)),
    };
    let existing = load_existing(root, &target).map_err(|why| format!("Cannot edit {raw}: {why}."))?;
    let (file, hash) = match existing {
        Some(Existing { decoded: Some(d), hash }) => (d, hash),
        Some(Existing { decoded: None, .. }) => {
            return Err(format!("{raw} is a binary file and cannot be edited as text."))
        }
        // 空的 old_string 加上不存在的文件：新建
        None if old.is_empty() => {
            return plan_write(root, &WriteInput { file_path: raw.clone(), content: new.into_owned() });
        }
        None => return Err(PathError::NotFound.message(raw)),
    };
    let path = target.path();
    let shown = path.display();
    let (new_text, count) = if old.is_empty() {
        if !file.text.is_empty() {
            return Err(format!(
                "old_string is empty but {raw} is not. Give the text to replace, or use Write to replace the whole file."
            ));
        }
        (new.into_owned(), 1)
    } else {
        let count = file.text.matches(&*old).count();
        match count {
            0 => {
                return Err(format!(
                    "old_string was not found in {raw}. It must match the file exactly, including indentation. Read \
                     the file again: it may have changed."
                ))
            }
            1 => (file.text.replacen(&*old, &new, 1), 1),
            n if input.replace_all => (file.text.replace(&*old, &new), n),
            n => {
                return Err(format!(
                    "old_string appears {n} times in {raw}. Add surrounding lines so that it matches exactly one \
                     place, or set replace_all to change every occurrence."
                ))
            }
        }
    };
    let bytes = text::encode(&new_text, file.encoding, file.crlf);
    let diff = diff_of(root, &path, Some(&file.text), &new_text);
    let summary = format!("Edited {shown} ({count} replacement{}).", if count == 1 { "" } else { "s" });
    Ok(WritePlan { target, original: Some(hash), bytes, created: false, unchanged: false, diff, summary })
}

pub(super) fn apply(root: &Path, plan: WritePlan, failed: &str) -> ToolOutput {
    if plan.unchanged {
        return ToolOutput::text(plan.summary);
    }
    if let Err(why) = write_atomic(root, &plan.target, &plan.bytes) {
        return ToolOutput::error(format!("{failed} {}: {why}.", plan.display_path()));
    }
    let kind = if plan.created { FileChangeKind::Created } else { FileChangeKind::Modified };
    ToolOutput {
        content: vec![ToolContent::Text(plan.summary.clone())],
        is_error: false,
        detail: ToolResultDetail { unified_diff: plan.diff.clone(), ..Default::default() },
        changed: Some((plan.display_path(), kind)),
    }
}

#[cfg(test)]
fn write(root: &Path, input: &WriteInput) -> ToolOutput {
    match plan_write(root, input) {
        Ok(plan) => apply(root, plan, "Cannot write"),
        Err(why) => ToolOutput::error(why),
    }
}

#[cfg(test)]
fn edit(root: &Path, input: &EditInput) -> ToolOutput {
    match plan_edit(root, input) {
        Ok(plan) => apply(root, plan, "Cannot edit"),
        Err(why) => ToolOutput::error(why),
    }
}

fn tmp_name() -> OsString {
    OsString::from(format!(".anycon-{:016x}.tmp", rand::random::<u64>()))
}

#[cfg(unix)]
fn write_atomic(root: &Path, target: &Target, bytes: &[u8]) -> Result<(), String> {
    write_via_fds(root, target, bytes)
}

#[cfg(not(unix))]
fn write_atomic(root: &Path, target: &Target, bytes: &[u8]) -> Result<(), String> {
    write_via_paths(root, target, bytes)
}

/// 相对目录 fd 的原子写（模块说明）。
#[cfg(unix)]
fn write_via_fds(root: &Path, target: &Target, bytes: &[u8]) -> Result<(), String> {
    use std::ffi::OsStr;
    use std::io::Write as _;
    use std::os::unix::fs::PermissionsExt;

    use crate::fsopen::EntryKind;

    let create: Vec<(&OsStr, Option<u32>)> = target.create.iter().map(|s| (s.as_os_str(), Some(0o777))).collect();
    let dir = fsopen::open_dir_chain(root, &target.dir, &create)
        .map_err(|e| format!("{}: {}", e.at.display(), open_message(&e.error)))?;
    let keep_mode = match fsopen::entry_kind_at(&dir, &target.name).map_err(|e| e.to_string())? {
        EntryKind::Missing => None,
        EntryKind::File { mode } => Some(mode),
        EntryKind::Dir => return Err("it is a directory".to_string()),
        // 解析路径的时候它还不是链接：之后被换掉了
        EntryKind::Symlink => return Err("it was replaced by a symbolic link".to_string()),
        EntryKind::Other => return Err("it is not a regular file".to_string()),
    };
    let tmp = tmp_name();
    // 新文件按 umask 得到平常的权限；已有的文件先建成只有属主可读写，写完再设成原来的权限位
    let mut f = fsopen::create_new_file_at(&dir, &tmp, if keep_mode.is_some() { 0o600 } else { 0o666 })
        .map_err(|e| e.to_string())?;
    let done = (|| -> io::Result<()> {
        f.write_all(bytes)?;
        if let Some(mode) = keep_mode {
            f.set_permissions(std::fs::Permissions::from_mode(mode))?;
        }
        fsopen::rename_at(&dir, &tmp, &target.name)
    })();
    if let Err(e) = done {
        let _ = fsopen::unlink_file_at(&dir, &tmp);
        return Err(e.to_string());
    }
    Ok(())
}

/// 按路径的原子写（Windows 用；别的系统上只有测试调它）。有模块说明里的那个窗口。
#[cfg(any(not(unix), test))]
fn write_via_paths(root: &Path, target: &Target, bytes: &[u8]) -> Result<(), String> {
    use std::io::Write as _;

    let mut segs: Vec<&str> = Vec::with_capacity(target.create.len());
    for s in &target.create {
        segs.push(s.to_str().ok_or("a directory name is not valid Unicode")?);
    }
    let dir = crate::worktree::ensure_real_dirs(&target.dir, &segs, &|_, _| Ok(()))?;
    let dest = dir.join(&target.name);
    match std::fs::symlink_metadata(&dest) {
        Ok(md) if md.file_type().is_symlink() => return Err("it was replaced by a symbolic link".to_string()),
        Ok(md) if md.is_dir() => return Err("it is a directory".to_string()),
        Ok(md) if !md.is_file() => return Err("it is not a regular file".to_string()),
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.to_string()),
    }
    let tmp = dir.join(tmp_name());
    let done = (|| -> io::Result<()> {
        let mut f = std::fs::OpenOptions::new().write(true).create_new(true).open(&tmp)?;
        f.write_all(bytes)?;
        drop(f);
        // 杀毒软件、索引服务、编辑器会短暂地攥着目标文件：稍等再试几次
        let mut attempt = 0;
        loop {
            match std::fs::rename(&tmp, &dest) {
                Ok(()) => return Ok(()),
                Err(e) if e.kind() == io::ErrorKind::PermissionDenied && attempt < 5 => {
                    attempt += 1;
                    std::thread::sleep(std::time::Duration::from_millis(40 * attempt));
                }
                Err(e) => return Err(e),
            }
        }
    })();
    if let Err(e) = done {
        let _ = std::fs::remove_file(&tmp);
        return Err(e.to_string());
    }
    // 事后复核：按句柄看，写下去的文件还在工作目录里
    match fsopen::open_file_in(&dest, root) {
        Err(OpenError::Escaped) => {
            Err("a directory on the way was replaced while writing, and the file landed outside the working directory"
                .to_string())
        }
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    fn root() -> (tempfile::TempDir, PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let root = crate::sys::canonicalize(tmp.path()).unwrap();
        (tmp, root)
    }

    fn read_in(root: &Path, path: &str, offset: Option<u64>, limit: Option<u64>) -> ToolOutput {
        read(root, 1024 * 1024, &ReadInput { file_path: path.to_string(), offset, limit })
    }

    fn write_in(root: &Path, path: &str, content: &str) -> ToolOutput {
        write(root, &WriteInput { file_path: path.to_string(), content: content.to_string() })
    }

    fn edit_in(root: &Path, path: &str, old: &str, new: &str, all: bool) -> ToolOutput {
        edit(
            root,
            &EditInput {
                file_path: path.to_string(),
                old_string: old.to_string(),
                new_string: new.to_string(),
                replace_all: all,
            },
        )
    }

    /// 工作目录里除了 `expect` 之外没有别的文件（临时文件都收拾掉了）。
    fn files_in(dir: &Path) -> Vec<String> {
        let mut out = Vec::new();
        fn go(base: &Path, dir: &Path, out: &mut Vec<String>) {
            for e in std::fs::read_dir(dir).unwrap().flatten() {
                let p = e.path();
                if e.file_type().unwrap().is_dir() {
                    go(base, &p, out);
                } else {
                    out.push(p.strip_prefix(base).unwrap().to_string_lossy().replace('\\', "/"));
                }
            }
        }
        go(dir, dir, &mut out);
        out.sort();
        out
    }

    #[test]
    fn read_numbers_the_lines_and_normalises_crlf() {
        let (_tmp, root) = root();
        std::fs::write(root.join("a.txt"), "one\r\ntwo\r\nthree\r\n").unwrap();
        let out = read_in(&root, "a.txt", None, None);
        assert!(!out.is_error);
        assert_eq!(out.joined_text(), "     1\tone\n     2\ttwo\n     3\tthree\n");
    }

    #[test]
    fn read_pages_with_offset_and_limit_and_says_where_to_continue() {
        let (_tmp, root) = root();
        let body: String = (1..=10).map(|i| format!("l{i}\n")).collect();
        std::fs::write(root.join("a.txt"), body).unwrap();
        let out = read_in(&root, "a.txt", Some(4), Some(3)).joined_text();
        assert_eq!(out, "     4\tl4\n     5\tl5\n     6\tl6\n[Lines 4-6 of 10. Continue with offset 7.]");
        let tail = read_in(&root, "a.txt", Some(9), None).joined_text();
        assert_eq!(tail, "     9\tl9\n    10\tl10\n[Lines 9-10 of 10.]");
        let past = read_in(&root, "a.txt", Some(11), None).joined_text();
        assert_eq!(past, "[The file has 10 lines; there is nothing at line 11.]");
    }

    #[test]
    fn read_caps_the_default_page_long_lines_and_the_total_size() {
        let (_tmp, root) = root();
        let many: String = (0..DEFAULT_LINE_LIMIT + 5).map(|i| format!("{i}\n")).collect();
        std::fs::write(root.join("many.txt"), many).unwrap();
        let out = read_in(&root, "many.txt", None, None).joined_text();
        assert!(out.ends_with(&format!(
            "[Lines 1-{} of {}. Continue with offset {}.]",
            DEFAULT_LINE_LIMIT,
            DEFAULT_LINE_LIMIT + 5,
            DEFAULT_LINE_LIMIT + 1
        )));

        std::fs::write(root.join("wide.txt"), format!("{}\nshort\n", "é".repeat(MAX_LINE_CHARS + 10))).unwrap();
        let wide = read_in(&root, "wide.txt", None, None).joined_text();
        let first = wide.lines().next().unwrap();
        assert!(first.ends_with("… [line truncated]"));
        assert_eq!(first.matches('é').count(), MAX_LINE_CHARS);

        // 每行 1 000 字符、1 000 行，共约 1 MB：一页放不下
        let big: String = (0..1000).map(|_| format!("{}\n", "x".repeat(1000))).collect();
        std::fs::write(root.join("big.txt"), big).unwrap();
        let page = read_in(&root, "big.txt", None, None).joined_text();
        assert!(page.len() <= READ_OUTPUT_MAX + 200, "{}", page.len());
        assert!(page.contains(" of 1000. Continue with offset "), "{}", &page[page.len() - 80..]);
    }

    #[test]
    fn read_reports_empty_binary_missing_and_directories() {
        let (_tmp, root) = root();
        std::fs::write(root.join("empty"), "").unwrap();
        std::fs::write(root.join("bin"), b"\x00\x01\x02\xff").unwrap();
        std::fs::create_dir(root.join("dir")).unwrap();
        assert_eq!(read_in(&root, "empty", None, None).joined_text(), "[The file exists but is empty.]");
        let bin = read_in(&root, "bin", None, None);
        assert!(bin.is_error && bin.joined_text().contains("binary file (4 bytes)"), "{bin:?}");
        let missing = read_in(&root, "nope", None, None);
        assert!(missing.is_error && missing.joined_text().contains("does not exist"), "{missing:?}");
        let dir = read_in(&root, "dir", None, None);
        assert!(dir.is_error && dir.joined_text().contains("is a directory"), "{dir:?}");
        let outside = read_in(&root, "../x", None, None);
        assert!(outside.is_error && outside.joined_text().contains("outside the working directory"), "{outside:?}");
    }

    #[test]
    fn read_returns_images_as_images_up_to_the_limit() {
        let (_tmp, root) = root();
        let mut png = vec![0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A];
        png.extend(std::iter::repeat_n(7u8, 100));
        std::fs::write(root.join("pic.png"), &png).unwrap();
        let out = read(&root, 1024, &ReadInput { file_path: "pic.png".into(), offset: None, limit: None });
        assert_eq!(out.content, vec![ToolContent::Image { mime: "image/png", data: png }]);
        let small = read(&root, 50, &ReadInput { file_path: "pic.png".into(), offset: None, limit: None });
        assert!(small.is_error && small.joined_text().contains("is an image of 108 bytes"), "{small:?}");
    }

    #[test]
    fn write_creates_the_file_and_its_parent_directories() {
        let (_tmp, root) = root();
        let out = write_in(&root, "src/deep/new.rs", "fn main() {}\n");
        assert!(!out.is_error, "{out:?}");
        assert_eq!(std::fs::read_to_string(root.join("src/deep/new.rs")).unwrap(), "fn main() {}\n");
        let shown = root.join("src").join("deep").join("new.rs").display().to_string();
        assert_eq!(out.joined_text(), format!("Created {shown} (1 lines)."));
        assert_eq!(out.changed, Some((shown, FileChangeKind::Created)));
        let diff = out.detail.unified_diff.unwrap();
        assert!(diff.starts_with("--- /dev/null\n+++ b/src/deep/new.rs\n"), "{diff}");
        assert!(diff.contains("+fn main() {}"), "{diff}");
        assert_eq!(files_in(&root), vec!["src/deep/new.rs"]);
    }

    #[test]
    fn write_keeps_the_line_endings_and_bom_of_an_existing_file() {
        let (_tmp, root) = root();
        std::fs::write(root.join("w.txt"), b"\xEF\xBB\xBFold\r\nline\r\n").unwrap();
        let out = write_in(&root, "w.txt", "new\nline\nmore\n");
        assert!(!out.is_error, "{out:?}");
        assert_eq!(std::fs::read(root.join("w.txt")).unwrap(), b"\xEF\xBB\xBFnew\r\nline\r\nmore\r\n");
        assert_eq!(out.changed.as_ref().unwrap().1, FileChangeKind::Modified);
        let diff = out.detail.unified_diff.unwrap();
        assert!(diff.starts_with("--- a/w.txt\n+++ b/w.txt\n") && diff.contains("-old\n+new\n"), "{diff}");
        assert_eq!(files_in(&root), vec!["w.txt"]);
    }

    #[test]
    fn writing_the_same_content_says_so_and_has_no_diff() {
        let (_tmp, root) = root();
        std::fs::write(root.join("same.txt"), "a\nb\n").unwrap();
        let past = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
        std::fs::File::options().write(true).open(root.join("same.txt")).unwrap().set_modified(past).unwrap();
        let before = std::fs::metadata(root.join("same.txt")).unwrap().modified().unwrap();
        let out = write_in(&root, "same.txt", "a\nb\n");
        assert!(!out.is_error && out.joined_text().contains("nothing changed"), "{out:?}");
        assert_eq!((out.detail.unified_diff, out.changed), (None, None));
        // 文件没有被重写：修改时间没动
        assert_eq!(std::fs::metadata(root.join("same.txt")).unwrap().modified().unwrap(), before);
    }

    #[cfg(unix)]
    #[test]
    fn write_keeps_the_permission_bits_of_an_existing_file() {
        use std::os::unix::fs::PermissionsExt;
        let (_tmp, root) = root();
        let script = root.join("run.sh");
        std::fs::write(&script, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o750)).unwrap();
        assert!(!write_in(&root, "run.sh", "#!/bin/sh\necho hi\n").is_error);
        assert_eq!(std::fs::metadata(&script).unwrap().permissions().mode() & 0o7777, 0o750);
        assert_eq!(std::fs::read_to_string(&script).unwrap(), "#!/bin/sh\necho hi\n");
    }

    #[test]
    fn read_refuses_everything_inside_dot_git() {
        let (_tmp, root) = root();
        for f in [".git/config", ".git/logs/HEAD", "sub/.git/HEAD"] {
            let p = root.join(f);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, "secret commit subject\n").unwrap();
        }
        // worktree 里的 `.git` 是个文件
        std::fs::create_dir(root.join("wt")).unwrap();
        std::fs::write(root.join("wt/.git"), "gitdir: /elsewhere/.git/worktrees/wt\n").unwrap();
        for path in [
            ".git/config",
            ".git/logs/HEAD",
            ".GIT/config",
            "sub/.git/HEAD",
            "wt/.git",
            ".git",
            ".git/nope",
            "GIT~1/config",
        ] {
            let out = read_in(&root, path, None, None);
            assert!(
                out.is_error
                    && out.joined_text() == format!("{path} is inside .git. The file tools do not read there."),
                "{path}: {out:?}"
            );
        }
        // 名字像而不是的照常读
        for (path, body) in [(".gitignore", "target/\n"), (".github/x", "gh\n"), ("agit/.gitkeep", "keep\n")] {
            std::fs::create_dir_all(root.join(path).parent().unwrap()).unwrap();
            std::fs::write(root.join(path), body).unwrap();
            let out = read_in(&root, path, None, None);
            assert!(!out.is_error && out.joined_text().contains(body.trim()), "{path}: {out:?}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn read_refuses_a_link_that_resolves_into_dot_git() {
        let (_tmp, root) = root();
        std::fs::create_dir(root.join(".git")).unwrap();
        std::fs::write(root.join(".git/config"), "url = https://user:token@example.com/r.git\n").unwrap();
        std::os::unix::fs::symlink(root.join(".git/config"), root.join("link")).unwrap();
        std::os::unix::fs::symlink(".git", root.join("gitlink")).unwrap();
        for path in ["link", "gitlink/config"] {
            let out = read_in(&root, path, None, None);
            assert!(out.is_error && out.joined_text().contains("inside .git"), "{path}: {out:?}");
            assert!(!out.joined_text().contains("token"), "{path}: {out:?}");
        }
    }

    #[test]
    fn write_refuses_directories_dot_git_and_the_outside() {
        let (_tmp, root) = root();
        std::fs::create_dir_all(root.join(".git/hooks")).unwrap();
        std::fs::create_dir(root.join("dir")).unwrap();
        for (path, needle) in [
            ("dir", "is a directory"),
            (".git/hooks/pre-commit", "inside .git"),
            ("../escape.txt", "outside the working directory"),
            (".", "working directory itself"),
        ] {
            let out = write_in(&root, path, "x");
            assert!(out.is_error && out.joined_text().contains(needle), "{path}: {out:?}");
        }
        assert!(files_in(&root).is_empty());
        assert!(!root.parent().unwrap().join("escape.txt").exists());
    }

    #[cfg(unix)]
    #[test]
    fn write_does_not_follow_links_out_of_the_working_directory() {
        let (_tmp, root) = root();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("victim"), "untouched").unwrap();
        std::os::unix::fs::symlink(outside.path(), root.join("out")).unwrap();
        std::os::unix::fs::symlink(outside.path().join("victim"), root.join("leak")).unwrap();
        for path in ["out/new.txt", "out/victim", "leak"] {
            let out = write_in(&root, path, "pwned");
            assert!(out.is_error && out.joined_text().contains("outside the working directory"), "{path}: {out:?}");
        }
        assert_eq!(std::fs::read_to_string(outside.path().join("victim")).unwrap(), "untouched");
        assert_eq!(std::fs::read_dir(outside.path()).unwrap().count(), 1);
    }

    /// 路径解析完之后、打开之前，把一级目录换成指向外面的符号链接：写入被拒绝，外面什么都没有多出来。
    #[cfg(unix)]
    #[test]
    fn a_directory_swapped_for_a_link_after_the_check_is_not_written_through() {
        let (_tmp, root) = root();
        let outside = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.join("a/b")).unwrap();
        let (swap_at, link_to) = (root.join("a"), outside.path().to_path_buf());
        let fired = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = fired.clone();
        let _guard = fsopen::add_before_open_hook(Box::new(move |p: &Path| {
            if p == swap_at && !flag.swap(true, std::sync::atomic::Ordering::SeqCst) {
                std::fs::rename(&swap_at, swap_at.with_file_name("a.moved")).unwrap();
                std::os::unix::fs::symlink(&link_to, &swap_at).unwrap();
            }
        }));
        let out = write_in(&root, "a/b/file.txt", "x");
        assert!(fired.load(std::sync::atomic::Ordering::SeqCst), "the hook never ran");
        assert!(out.is_error && out.joined_text().contains("outside the working directory"), "{out:?}");
        assert_eq!(std::fs::read_dir(outside.path()).unwrap().count(), 0, "something was written behind the link");
    }

    #[test]
    fn the_path_based_writer_creates_overwrites_and_leaves_no_temporary_files() {
        let (_tmp, root) = root();
        let fresh = paths::target(&root, "p/q/new.txt").unwrap();
        write_via_paths(&root, &fresh, b"one").unwrap();
        assert_eq!(std::fs::read(root.join("p/q/new.txt")).unwrap(), b"one");
        let again = paths::target(&root, "p/q/new.txt").unwrap();
        write_via_paths(&root, &again, b"two").unwrap();
        assert_eq!(std::fs::read(root.join("p/q/new.txt")).unwrap(), b"two");
        std::fs::create_dir(root.join("p/dir")).unwrap();
        let dir = Target { dir: root.join("p"), create: Vec::new(), name: "dir".into() };
        assert!(write_via_paths(&root, &dir, b"x").unwrap_err().contains("directory"));
        assert_eq!(files_in(&root), vec!["p/q/new.txt"]);
    }

    #[test]
    fn edit_replaces_one_exact_match() {
        let (_tmp, root) = root();
        std::fs::write(root.join("e.rs"), "fn a() {}\nfn b() {}\n").unwrap();
        let out = edit_in(&root, "e.rs", "fn b() {}", "fn b() { todo!() }", false);
        assert!(!out.is_error, "{out:?}");
        assert_eq!(std::fs::read_to_string(root.join("e.rs")).unwrap(), "fn a() {}\nfn b() { todo!() }\n");
        assert!(out.joined_text().ends_with("(1 replacement)."), "{out:?}");
        let diff = out.detail.unified_diff.unwrap();
        assert!(diff.contains("-fn b() {}\n+fn b() { todo!() }\n"), "{diff}");
        assert_eq!(out.changed.unwrap().1, FileChangeKind::Modified);
    }

    #[test]
    fn edit_needs_a_unique_match_unless_replace_all() {
        let (_tmp, root) = root();
        std::fs::write(root.join("e.txt"), "x = 1\nx = 1\ny = 2\n").unwrap();
        let ambiguous = edit_in(&root, "e.txt", "x = 1", "x = 9", false);
        assert!(ambiguous.is_error && ambiguous.joined_text().contains("appears 2 times"), "{ambiguous:?}");
        assert_eq!(std::fs::read_to_string(root.join("e.txt")).unwrap(), "x = 1\nx = 1\ny = 2\n");
        let all = edit_in(&root, "e.txt", "x = 1", "x = 9", true);
        assert!(!all.is_error && all.joined_text().ends_with("(2 replacements)."), "{all:?}");
        assert_eq!(std::fs::read_to_string(root.join("e.txt")).unwrap(), "x = 9\nx = 9\ny = 2\n");
    }

    #[test]
    fn edit_reports_what_it_cannot_do_and_leaves_the_file_alone() {
        let (_tmp, root) = root();
        std::fs::write(root.join("e.txt"), "hello\n").unwrap();
        std::fs::write(root.join("bin"), b"\x00\x01").unwrap();
        for (path, old, new, needle) in [
            ("e.txt", "absent", "x", "was not found"),
            ("e.txt", "same", "same", "are the same"),
            ("e.txt", "", "x", "old_string is empty"),
            ("missing.txt", "a", "b", "does not exist"),
            ("bin", "a", "b", "binary file"),
            ("../e.txt", "a", "b", "outside the working directory"),
        ] {
            let out = edit_in(&root, path, old, new, false);
            assert!(out.is_error && out.joined_text().contains(needle), "{path}: {out:?}");
        }
        assert_eq!(std::fs::read_to_string(root.join("e.txt")).unwrap(), "hello\n");
        assert_eq!(files_in(&root), vec!["bin", "e.txt"]);
    }

    #[test]
    fn edit_matches_across_lines_in_a_crlf_file_and_keeps_crlf() {
        let (_tmp, root) = root();
        std::fs::write(root.join("win.cs"), "class A\r\n{\r\n    int x;\r\n}\r\n").unwrap();
        // 模型给的是 `\n`
        let out = edit_in(&root, "win.cs", "{\n    int x;\n}", "{\n    int x;\n    int y;\n}", false);
        assert!(!out.is_error, "{out:?}");
        assert_eq!(std::fs::read(root.join("win.cs")).unwrap(), b"class A\r\n{\r\n    int x;\r\n    int y;\r\n}\r\n");
        // diff 里只有真的变了的那一行
        let diff = out.detail.unified_diff.unwrap();
        assert_eq!(diff.lines().filter(|l| l.starts_with('+') && !l.starts_with("+++")).count(), 1, "{diff}");
        assert_eq!(diff.lines().filter(|l| l.starts_with('-') && !l.starts_with("---")).count(), 0, "{diff}");
    }

    #[test]
    fn edit_with_an_empty_old_string_creates_a_missing_file_or_fills_an_empty_one() {
        let (_tmp, root) = root();
        let created = edit_in(&root, "new/file.txt", "", "hello\n", false);
        assert!(!created.is_error, "{created:?}");
        assert_eq!(created.changed.as_ref().unwrap().1, FileChangeKind::Created);
        assert_eq!(std::fs::read_to_string(root.join("new/file.txt")).unwrap(), "hello\n");
        std::fs::write(root.join("blank.txt"), "").unwrap();
        let filled = edit_in(&root, "blank.txt", "", "content\n", false);
        assert!(!filled.is_error, "{filled:?}");
        assert_eq!(std::fs::read_to_string(root.join("blank.txt")).unwrap(), "content\n");
    }

    #[test]
    fn planning_changes_nothing_on_disk() {
        let (_tmp, root) = root();
        std::fs::write(root.join("p.txt"), "a\n").unwrap();
        let w = plan_write(&root, &WriteInput { file_path: "dir/new.txt".into(), content: "x\n".into() }).unwrap();
        assert!(w.preview(EditKind::Write).diff.unwrap().contains("+x"));
        let e = plan_edit(
            &root,
            &EditInput {
                file_path: "p.txt".into(),
                old_string: "a".into(),
                new_string: "b".into(),
                replace_all: false,
            },
        )
        .unwrap();
        let preview = e.preview(EditKind::Edit);
        assert_eq!(preview.detail.path, Some(root.join("p.txt").display().to_string()));
        assert!(preview.diff.unwrap().contains("-a\n+b\n"));
        assert_eq!(files_in(&root), vec!["p.txt"]);
        assert_eq!(std::fs::read_to_string(root.join("p.txt")).unwrap(), "a\n");
    }
}
