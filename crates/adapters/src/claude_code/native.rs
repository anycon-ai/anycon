//! 有界地读取 Claude Code 原生会话的列表字段。

use std::collections::BinaryHeap;
use std::fs::File;
use std::io::{self, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use anycon_agent_api::{env_home, env_key_canonical, AdapterError, NativeSessionListRequest, Result, ResumeHandle};
use anycon_protocol::{NativeSession, SessionImportListResult};
use serde_json::json;

use super::process::{check_session_id, MARKER_CONVERSATION_STARTED};
use crate::common::native::{cursor_error, excerpt, same_cwd, SessionKey};

mod lines;

const MAX_FILES: usize = 1000;
const MAX_SCAN_BYTES: u64 = 8 * 1024 * 1024;
const TITLE_TAIL_BYTES: u64 = 64 * 1024;

pub(super) fn resume(id: &str) -> Result<ResumeHandle> {
    check_session_id("agent_session_id", id)?;
    Ok(ResumeHandle { agent_session_id: id.into(), launch_args: json!({ MARKER_CONVERSATION_STARTED: true }) })
}

pub(super) async fn list(req: NativeSessionListRequest) -> Result<SessionImportListResult> {
    let deadline = Instant::now() + req.timeout;
    let progress = Arc::new(Mutex::new(PageProgress::default()));
    let work = tokio::task::spawn_blocking({
        let progress = progress.clone();
        move || scan(&req, deadline, &progress)
    });
    let result = match tokio::time::timeout_at(deadline.into(), work).await {
        Ok(result) => result.map_err(|_| AdapterError::Protocol("Claude Code native session scan failed".into()))?,
        Err(_) => Err(timed_out().into()),
    };
    // 同步 I/O 可能尚未返回。已经完成的候选可独立发布，游标指向下一个待扫描的位置。
    let completed = std::mem::take(&mut *progress.lock().unwrap());
    completed.finish(result)
}

fn timed_out() -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, "Claude Code native session scan timed out")
}

#[derive(Default)]
struct PageProgress {
    processed: bool,
    sessions: Vec<NativeSession>,
    next: Option<SessionKey>,
}

impl PageProgress {
    fn finish(self, result: Result<()>) -> Result<SessionImportListResult> {
        match result {
            Err(AdapterError::Io(e)) if e.kind() == io::ErrorKind::TimedOut && self.processed => {}
            other => other?,
        }
        let next_cursor = self.next.map(|key| serde_json::to_string(&key)).transpose().map_err(|_| cursor_error())?;
        Ok(SessionImportListResult { sessions: self.sessions, next_cursor })
    }
}

fn scan(req: &NativeSessionListRequest, deadline: Instant, progress: &Mutex<PageProgress>) -> Result<()> {
    let after: Option<SessionKey> =
        req.cursor.as_deref().map(serde_json::from_str).transpose().map_err(|_| cursor_error())?;
    let root = req
        .env
        .get(&*env_key_canonical("CLAUDE_CONFIG_DIR"))
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from)
        .or_else(|| env_home(&req.env).map(|home| Path::new(home).join(".claude")));
    let Some(root) = root else { return Ok(()) };
    // 相对的配置目录和 Claude Code 进程一样，按工作目录解析。
    let root = match req.cwd.join(root).canonicalize() {
        Ok(dir) => dir,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.into()),
    };
    let dir_name = project_dir_name(&req.cwd);
    let dir = match directory::Directory::open(&root, &dir_name) {
        Ok(dir) => dir,
        Err(AdapterError::Io(e)) if matches!(e.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory) => {
            return Ok(())
        }
        Err(e) => return Err(e),
    };
    // 只保留最近的候选文件。页游标数的是候选，允许中间一页没有匹配的会话。
    let mut newest = BinaryHeap::new();
    dir.visit(deadline, |name, modified| {
        let modified_ns = modified
            .duration_since(UNIX_EPOCH)
            .ok()
            .map_or(0, |time| u64::try_from(time.as_nanos()).unwrap_or(u64::MAX));
        let entry = SessionKey(std::cmp::Reverse(modified_ns), name);
        if newest.len() < MAX_FILES {
            newest.push(entry);
        } else if newest.peek().is_some_and(|oldest| entry < *oldest) {
            *newest.peek_mut().expect("a full heap is nonempty") = entry;
        }
        Ok(())
    })?;
    let limit = req.limit.max(1) as usize;
    let candidates: Vec<_> = newest
        .into_sorted_vec()
        .into_iter()
        .filter(|key| after.as_ref().is_none_or(|after| key > after))
        .take(limit + 1)
        .collect();
    scan_candidates(candidates, limit, deadline, progress, |name| {
        let id = name.strip_suffix(".jsonl").expect("only session filenames are candidates");
        let file = match dir.file(name) {
            Ok(file) => file,
            // 文件在两次打开之间消失或被换成非普通文件。
            Err(e) if matches!(e.kind(), io::ErrorKind::NotFound | io::ErrorKind::InvalidData) => return Ok(None),
            Err(e) => return Err(e),
        };
        metadata(file, id, &req.cwd, deadline)
    })?;
    Ok(())
}

fn scan_candidates(
    candidates: Vec<SessionKey>,
    limit: usize,
    deadline: Instant,
    progress: &Mutex<PageProgress>,
    mut read: impl FnMut(&str) -> io::Result<Option<NativeSession>>,
) -> io::Result<()> {
    let len = candidates.len();
    for (index, key) in candidates.into_iter().take(limit).enumerate() {
        if Instant::now() >= deadline {
            return Err(timed_out());
        }
        let session = read(&key.1)?;
        let mut page = progress.lock().unwrap();
        if let Some(mut session) = session {
            let SessionKey(std::cmp::Reverse(modified_ns), _) = &key;
            session.updated_ms = modified_ns / 1_000_000;
            page.sessions.push(session);
        }
        page.processed = true;
        page.next = (index + 1 < len).then_some(key);
    }
    Ok(())
}

fn project_dir_name(cwd: &Path) -> String {
    let path = cwd.to_string_lossy();
    let mut hash = 0i32;
    let mut encoded = String::new();
    for unit in path.encode_utf16() {
        hash = hash.wrapping_mul(31).wrapping_add(i32::from(unit));
        if encoded.len() < 201 {
            encoded.push(u8::try_from(unit).ok().filter(u8::is_ascii_alphanumeric).map_or('-', char::from));
        }
    }
    if encoded.len() <= 200 {
        return encoded;
    }
    encoded.truncate(200);
    let mut hash = hash.unsigned_abs();
    let mut digits = Vec::new();
    loop {
        digits.push(char::from_digit(hash % 36, 36).expect("base 36 digit"));
        hash /= 36;
        if hash == 0 {
            break;
        }
    }
    encoded.push('-');
    encoded.extend(digits.into_iter().rev());
    encoded
}

fn session_filename(name: &str) -> bool {
    name.strip_suffix(".jsonl").is_some_and(|id| id.len() == 36 && uuid::Uuid::parse_str(id).is_ok())
}

fn metadata(mut file: File, id: &str, cwd: &Path, deadline: Instant) -> io::Result<Option<NativeSession>> {
    let mut head = BufReader::new((&mut file).take(MAX_SCAN_BYTES));
    let mut left = MAX_SCAN_BYTES;
    let mut matched = false;
    let mut seen_user = false;
    let mut preview = None;
    while !matched || !seen_user {
        let row = match lines::read_row(&mut head, &mut left, deadline) {
            Ok(Some(row)) => row,
            Ok(None) => break,
            Err(_) if matched => break, // 归属已经确认，预览可以缺省。
            Err(e) => return Err(e),
        };
        let recorded_cwd = match row {
            lines::Row::Short(row) => {
                if row["isSidechain"].as_bool() == Some(true) || row["sessionId"].as_str().is_some_and(|sid| sid != id)
                {
                    continue;
                }
                if !seen_user
                    && row["type"] == "user"
                    && row["isMeta"].as_bool() != Some(true)
                    && row["isCompactSummary"].as_bool() != Some(true)
                {
                    seen_user = true;
                    let content = &row["message"]["content"];
                    preview = content.as_str().and_then(excerpt).or_else(|| {
                        content.as_array()?.iter().find_map(|block| {
                            (block["type"] == "text").then(|| block["text"].as_str().and_then(excerpt)).flatten()
                        })
                    });
                }
                row["cwd"].as_str().map(str::to_owned)
            }
            lines::Row::Long(fields) if fields.session_id.as_deref().is_none_or(|sid| sid == id) => {
                if !seen_user && fields.is_user() {
                    seen_user = true;
                    preview = fields.preview;
                }
                fields.cwd
            }
            _ => None,
        };
        if !matched {
            if let Some(recorded_cwd) = recorded_cwd {
                if !same_cwd(&recorded_cwd, cwd) {
                    return Ok(None);
                }
                matched = true;
            }
        }
    }
    Ok(matched.then(|| NativeSession {
        agent_session_id: id.into(),
        title: tail_title(&mut file, id, deadline).unwrap_or_default(),
        preview,
        updated_ms: 0,
        created_ms: None,
        imported_session_id: None,
    }))
}

fn tail_title(file: &mut File, id: &str, deadline: Instant) -> io::Result<Option<String>> {
    if Instant::now() >= deadline {
        return Ok(None);
    }
    let offset = file.metadata()?.len().saturating_sub(TITLE_TAIL_BYTES);
    let mut starts_on_line = true;
    if offset != 0 {
        file.seek(SeekFrom::Start(offset - 1))?;
        let mut previous = [0];
        file.read_exact(&mut previous)?;
        starts_on_line = previous[0] == b'\n';
    } else {
        file.rewind()?;
    }
    let mut tail = Vec::new();
    file.take(TITLE_TAIL_BYTES).read_to_end(&mut tail)?;
    let bytes = if starts_on_line {
        &tail[..]
    } else if let Some(newline) = tail.iter().position(|&byte| byte == b'\n') {
        &tail[newline + 1..]
    } else {
        return Ok(None);
    };
    for line in bytes.rsplit(|&byte| byte == b'\n') {
        if Instant::now() >= deadline {
            break;
        }
        let Ok(row) = serde_json::from_slice::<serde_json::Value>(line) else { continue };
        if row["sessionId"].as_str().is_some_and(|sid| sid != id) || row["isSidechain"].as_bool() == Some(true) {
            continue;
        }
        let name = match row["type"].as_str() {
            Some("ai-title") => row["aiTitle"].as_str(),
            Some("custom-title") => row["customTitle"].as_str(),
            _ => None,
        };
        if let Some(title) = name.and_then(excerpt) {
            return Ok(Some(title));
        }
    }
    Ok(None)
}

#[cfg(unix)]
mod directory {
    use super::*;
    use std::os::fd::OwnedFd;

    use rustix::fs::{fstat, open, openat, statat, AtFlags, Dir, FileType, Mode, OFlags};

    fn directory_error(e: rustix::io::Errno) -> io::Error {
        if e == rustix::io::Errno::LOOP {
            io::ErrorKind::NotADirectory.into()
        } else {
            e.into()
        }
    }

    pub(super) struct Directory(OwnedFd);

    impl Directory {
        pub(super) fn open(root: &Path, project: &str) -> Result<Self> {
            let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
            let root = open(root, flags, Mode::empty()).map_err(directory_error)?;
            let projects = match openat(&root, "projects", flags, Mode::empty()) {
                Ok(dir) => dir,
                Err(e) => {
                    if statat(&root, "projects", AtFlags::SYMLINK_NOFOLLOW)
                        .is_ok_and(|s| FileType::from_raw_mode(s.st_mode) == FileType::Symlink)
                    {
                        return Err(AdapterError::NativeSessionDirectorySymlink);
                    }
                    return Err(directory_error(e).into());
                }
            };
            Ok(Self(openat(&projects, project, flags, Mode::empty()).map_err(directory_error)?))
        }

        pub(super) fn visit(
            &self,
            deadline: Instant,
            mut visit: impl FnMut(String, SystemTime) -> io::Result<()>,
        ) -> io::Result<()> {
            for entry in Dir::read_from(&self.0)? {
                if Instant::now() >= deadline {
                    return Err(io::Error::new(io::ErrorKind::TimedOut, "native session scan timed out"));
                }
                let entry = entry?;
                let Ok(name) = entry.file_name().to_str() else { continue };
                if !session_filename(name) {
                    continue;
                }
                let Ok(stat) = statat(&self.0, entry.file_name(), AtFlags::SYMLINK_NOFOLLOW) else { continue };
                if FileType::from_raw_mode(stat.st_mode) == FileType::RegularFile {
                    let modified = u64::try_from(stat.st_mtime)
                        .ok()
                        .and_then(|secs| {
                            UNIX_EPOCH.checked_add(std::time::Duration::new(secs, stat.st_mtime_nsec as u32))
                        })
                        .unwrap_or(UNIX_EPOCH);
                    visit(name.into(), modified)?;
                }
            }
            Ok(())
        }

        pub(super) fn file(&self, name: &str) -> io::Result<File> {
            let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
            let fd = openat(&self.0, name, flags, Mode::empty()).map_err(|e| {
                if e == rustix::io::Errno::LOOP {
                    io::ErrorKind::InvalidData.into()
                } else {
                    io::Error::from(e)
                }
            })?;
            if FileType::from_raw_mode(fstat(&fd)?.st_mode) != FileType::RegularFile {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "not a regular file"));
            }
            Ok(File::from(fd))
        }
    }
}

#[cfg(windows)]
mod directory {
    use super::*;
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};

    // 保留目录句柄、不给 FILE_SHARE_DELETE，防止检查过的目录在读文件时被换成链接。
    const SHARE_READ_WRITE: u32 = 0x3;
    const OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    const BACKUP_SEMANTICS: u32 = 0x0200_0000;
    const REPARSE_POINT: u32 = 0x400;

    pub(super) struct Directory {
        path: PathBuf,
        _parents: [File; 3],
    }

    impl Directory {
        pub(super) fn open(root: &Path, project: &str) -> Result<Self> {
            let projects = root.join("projects");
            let path = projects.join(project);
            let root = open(root, true)?;
            let projects = open(&projects, true).map_err(|e| {
                if std::fs::symlink_metadata(&projects).is_ok_and(|m| m.file_attributes() & REPARSE_POINT != 0) {
                    AdapterError::NativeSessionDirectorySymlink
                } else {
                    e.into()
                }
            })?;
            let parents = [root, projects, open(&path, true)?];
            Ok(Self { path, _parents: parents })
        }

        pub(super) fn visit(
            &self,
            deadline: Instant,
            mut visit: impl FnMut(String, SystemTime) -> io::Result<()>,
        ) -> io::Result<()> {
            for entry in self.path.read_dir()? {
                if Instant::now() >= deadline {
                    return Err(io::Error::new(io::ErrorKind::TimedOut, "native session scan timed out"));
                }
                let entry = entry?;
                let Ok(name) = entry.file_name().into_string() else { continue };
                if !session_filename(&name) {
                    continue;
                }
                let Ok(md) = entry.metadata() else { continue };
                if md.is_file() && md.file_attributes() & REPARSE_POINT == 0 {
                    visit(name, md.modified().unwrap_or(UNIX_EPOCH))?;
                }
            }
            Ok(())
        }

        pub(super) fn file(&self, name: &str) -> io::Result<File> {
            open(&self.path.join(name), false)
        }
    }

    fn open(path: &Path, dir: bool) -> io::Result<File> {
        let file = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(SHARE_READ_WRITE)
            .custom_flags(OPEN_REPARSE_POINT | BACKUP_SEMANTICS)
            .open(path)?;
        let md = file.metadata()?;
        if md.file_attributes() & REPARSE_POINT != 0 || if dir { !md.is_dir() } else { !md.is_file() } {
            return Err(io::Error::new(
                if dir { io::ErrorKind::NotADirectory } else { io::ErrorKind::InvalidData },
                "unexpected native session file type",
            ));
        }
        Ok(file)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::fs;
    use std::sync::Arc;
    use std::time::Duration;

    use anycon_agent_api::{Adapter, AdapterConfig, ProbeContext};
    use serde_json::Value;

    const MAIN: &str = "00000000-0000-4000-8000-000000000001";
    const LARGE: &str = "00000000-0000-4000-8000-000000000002";
    const COLLISION: &str = "00000000-0000-4000-8000-000000000003";
    const EMPTY: &str = "00000000-0000-4000-8000-000000000004";
    const SIDECHAIN: &str = "00000000-0000-4000-8000-000000000005";
    const LINK: &str = "00000000-0000-4000-8000-000000000006";
    const IMAGE: &str = "00000000-0000-4000-8000-000000000007";

    async fn request(cwd: PathBuf, home: &Path, config: &Path) -> NativeSessionListRequest {
        let adapter = super::super::ClaudeCodeAdapter::new();
        let env = Arc::new(HashMap::from([
            ("HOME".into(), home.to_string_lossy().into_owned()),
            ("USERPROFILE".into(), home.to_string_lossy().into_owned()),
            ("CLAUDE_CONFIG_DIR".into(), config.to_string_lossy().into_owned()),
        ]));
        let config = AdapterConfig::default(); // 禁用探测，测试不调用真实 CLI。
        let info = adapter
            .probe(&ProbeContext {
                env: env.clone(),
                config: config.clone(),
                deadline: Duration::ZERO,
                cheap: false,
                previous: None,
                scratch_dir: home.into(),
            })
            .await;
        NativeSessionListRequest {
            cwd,
            cursor: None,
            limit: 1,
            env,
            config,
            agent_info: Arc::new(info),
            timeout: Duration::from_secs(5),
        }
    }

    fn row(id: &str, cwd: &Path, sidechain: bool, message: Value) -> Value {
        json!({
            "type": "user", "sessionId": id, "cwd": cwd, "isSidechain": sidechain,
            "message": { "role": "user", "content": message },
        })
    }

    #[test]
    fn project_names_use_claude_codes_utf16_length_and_wrapping_hash() {
        let ascii = format!("/{}", "ab".repeat(101));
        assert_eq!(project_dir_name(Path::new(&ascii)), format!("-{}a-9mi51o", "ab".repeat(99)));
        let unicode = format!("/é/😀/{}", "a".repeat(196));
        assert_eq!(project_dir_name(Path::new(&unicode)), format!("------{}-wgbmyx", "a".repeat(194)));
        assert_eq!(project_dir_name(Path::new(&format!("/{}", "a".repeat(199)))), format!("-{}", "a".repeat(199)));
    }

    #[tokio::test]
    async fn ownership_after_large_messages_is_found_without_using_message_contents() {
        let tmp = tempfile::tempdir().unwrap();
        let cwd = dunce::canonicalize(tmp.path()).unwrap();
        let config = cwd.join("config");
        let dir = config.join("projects").join(project_dir_name(&cwd));
        fs::create_dir_all(&dir).unwrap();
        let path = |id| dir.join(format!("{id}.jsonl"));
        let real = serde_json::to_string(&cwd).unwrap();
        let text = "QmFzZTY0".repeat(200 * 1024 / 8);
        let image = "QmFzZTY0".repeat(500 * 1024 / 8);
        // 首条用户消息超过缓冲区，cwd 位于末尾。
        fs::write(
            path(MAIN),
            format!(r#"{{"type":"user","message":{{"content":"{text}"}},"cwd":{real},"sessionId":"{MAIN}"}}"#,),
        )
        .unwrap();
        fs::write(
            path(IMAGE),
            format!(r#"{{"type":"user","message":{{"content":[{{"type":"image","source":{{"data":"{image}","text":"ignored"}}}},{{"text":"Describe the image.","type":"text"}}]}},"cwd":{real},"sessionId":"{IMAGE}"}}"#),
        )
        .unwrap();
        // 只有后续附件行的顶层 cwd 属于项目。正文里的 JSON 和嵌套键不能确认归属。
        fs::write(
            path(LARGE),
            format!(
                r#"{{"message":{{"cwd":"/elsewhere","content":[{{"data":"{image}"}}]}},"type":"user"}}
{{"sessionId":"{LARGE}","type":"attachment","attachment":{{"data":"{text}"}},"cwd":{real},"isSidechain":false}}"#,
            ),
        )
        .unwrap();
        fs::write(
            path(SIDECHAIN),
            format!(r#"{{"cwd":{real},"message":"{image}","type":"user","isSidechain":true}}"#,),
        )
        .unwrap();
        fs::write(path(COLLISION), format!(r#"{{"cwd":"/elsewhere","message":{{"cwd":{real},"content":"{text}"}}}}"#,))
            .unwrap();
        fs::write(path(EMPTY), format!(
            "{}\n{}",
            "x".repeat(MAX_SCAN_BYTES as usize),
            row(EMPTY, &cwd, false, json!("beyond scan limit")),
        )).unwrap();
        // 提前出现的 cwd 同样有效，正文里的转义引号不能改变扫描状态。
        fs::write(
            path(LINK),
            format!(r#"{{"cwd":{real},"sessionId":"{LINK}","message":"\"cwd\":\"/elsewhere\" {image}"}}"#,),
        )
        .unwrap();
        let mut req = request(cwd, tmp.path(), &config).await;
        req.limit = 10;
        let page = list(req.clone()).await.unwrap();
        assert_eq!(page.sessions.len(), 4);
        for s in page.sessions {
            match s.agent_session_id.as_str() {
                MAIN => assert_eq!(s.preview.as_deref(), Some(&text[..200])),
                IMAGE => assert_eq!(s.preview.as_deref(), Some("Describe the image.")),
                LARGE | LINK => assert!(s.preview.is_none()),
                other => panic!("unexpected session {other}"),
            }
        }
        let adapter = super::super::ClaudeCodeAdapter::new();
        assert!(adapter.has_native_session(req.clone(), LARGE).await.unwrap());
        assert!(!adapter.has_native_session(req, COLLISION).await.unwrap());
    }

    #[tokio::test]
    async fn file_cursor_uses_name_for_tied_times_and_survives_insertion_and_deletion() {
        let tmp = tempfile::tempdir().unwrap();
        let cwd = dunce::canonicalize(tmp.path()).unwrap();
        let config = cwd.join("config");
        let dir = config.join("projects").join(project_dir_name(&cwd));
        fs::create_dir_all(&dir).unwrap();
        let path = |id| dir.join(format!("{id}.jsonl"));
        let add = |id, secs| {
            use std::io::Write;
            let mut f = File::create(path(id)).unwrap();
            writeln!(f, "{}", row(id, &cwd, false, json!("a session"))).unwrap();
            f.set_modified(UNIX_EPOCH + Duration::from_secs(secs)).unwrap();
        };
        add(MAIN, 10);
        add(LARGE, 10);
        add(COLLISION, 9);
        let mut req = request(cwd.clone(), tmp.path(), &config).await;
        let first = list(req.clone()).await.unwrap();
        assert_eq!(first.sessions[0].agent_session_id, MAIN);
        fs::remove_file(path(MAIN)).unwrap();
        add(EMPTY, 11);
        add(SIDECHAIN, 12);
        req.cursor = first.next_cursor;
        let second = list(req.clone()).await.unwrap();
        assert_eq!(second.sessions[0].agent_session_id, LARGE);
        req.cursor = second.next_cursor;
        let last = list(req).await.unwrap();
        assert_eq!(last.sessions[0].agent_session_id, COLLISION);
        assert!(last.next_cursor.is_none());
    }

    #[tokio::test]
    async fn page_timeout_keeps_completed_candidates_and_retries_the_interrupted_one() {
        let tmp = tempfile::tempdir().unwrap();
        let cwd = dunce::canonicalize(tmp.path()).unwrap();
        let config = cwd.join("config");
        let dir = config.join("projects").join(project_dir_name(&cwd));
        fs::create_dir_all(&dir).unwrap();
        let name = |id| format!("{id}.jsonl");
        let now = UNIX_EPOCH + Duration::from_secs(10);
        for id in [MAIN, LARGE, IMAGE] {
            fs::write(dir.join(name(id)), row(id, &cwd, false, json!("test")).to_string()).unwrap();
            fs::OpenOptions::new().write(true).open(dir.join(name(id))).unwrap().set_modified(now).unwrap();
        }
        let mut req = request(cwd.clone(), tmp.path(), &config).await;
        req.limit = 3;
        let candidates: Vec<_> = [MAIN, LARGE, IMAGE]
            .into_iter()
            .map(|id| SessionKey(std::cmp::Reverse(10_000_000_000), name(id)))
            .collect();
        let deadline = Instant::now() + req.timeout;
        let progress = Mutex::new(PageProgress::default());
        let first = scan_candidates(candidates.clone(), 3, deadline, &progress, |_| Err(timed_out()));
        assert!(matches!(
            progress.into_inner().unwrap().finish(first.map_err(Into::into)),
            Err(AdapterError::Io(e)) if e.kind() == io::ErrorKind::TimedOut
        ));

        let progress = Mutex::new(PageProgress::default());
        let partial = scan_candidates(candidates, 3, deadline, &progress, |name| {
            if name.starts_with(LARGE) {
                return Err(timed_out());
            }
            metadata(File::open(dir.join(name))?, MAIN, &cwd, deadline)
        });
        let page = progress.into_inner().unwrap().finish(partial.map_err(Into::into)).unwrap();
        assert_eq!(page.sessions[0].agent_session_id, MAIN);
        req.cursor = page.next_cursor;
        assert!(req.cursor.is_some());
        let rest = list(req).await.unwrap();
        assert_eq!(rest.sessions.iter().map(|s| s.agent_session_id.as_str()).collect::<Vec<_>>(), [LARGE, IMAGE]);
        assert!(rest.next_cursor.is_none());
    }

    #[test]
    fn title_uses_the_latest_complete_title_record_in_the_tail() {
        let tmp = tempfile::tempdir().unwrap();
        let cwd = dunce::canonicalize(tmp.path()).unwrap();
        let path = tmp.path().join("session.jsonl");
        let deadline = Instant::now() + Duration::from_secs(10);
        let user = row(MAIN, &cwd, false, json!("first message"));
        let old = json!({"type":"ai-title", "aiTitle":"Old title", "sessionId":MAIN});
        let latest = json!({"type":"custom-title", "customTitle":"New title", "sessionId":MAIN});
        let foreign = json!({"type":"ai-title", "aiTitle":"Another session", "sessionId":IMAGE});
        let wide = "x".repeat(TITLE_TAIL_BYTES as usize);
        fs::write(&path, format!("{user}\n{wide}\n{old}\n{latest}\n{foreign}\n{{\"type\":\"ai-title\",")).unwrap();
        let found = metadata(File::open(&path).unwrap(), MAIN, &cwd, deadline).unwrap().unwrap();
        assert_eq!(found.title.as_deref(), Some("New title"));
        assert_eq!(found.preview.as_deref(), Some("first message"));

        // 尾窗正好落在一行的 JSON 部分开头，也不能把这一行当完整记录。
        let suffix = format!("{latest}\n");
        let padding = " ".repeat(TITLE_TAIL_BYTES as usize - suffix.len());
        fs::write(&path, format!("{user}\nx{suffix}{padding}")).unwrap();
        let found = metadata(File::open(&path).unwrap(), MAIN, &cwd, deadline).unwrap().unwrap();
        assert!(found.title.is_none());
    }

    #[tokio::test]
    async fn bounded_metadata_parsing_confirms_cwd_and_skips_symlinks_and_sidechains() {
        let tmp = tempfile::tempdir().unwrap();
        let cwd = tmp.path().join("a-b");
        let collision = tmp.path().join("a/b");
        for p in [&cwd, &collision] {
            fs::create_dir_all(p).unwrap();
        }
        let cwd = dunce::canonicalize(cwd).unwrap();
        let collision = dunce::canonicalize(collision).unwrap();
        let name = project_dir_name(&cwd);
        assert_eq!(name, project_dir_name(&collision));
        let config = tmp.path().join("different-config");
        let dir = config.join("projects").join(name);
        fs::create_dir_all(&dir).unwrap();
        let path = |id| dir.join(format!("{id}.jsonl"));
        let content = "😀".repeat(250);
        let recorded_cwd = tmp.path().join("a-b");
        fs::write(
            path(MAIN),
            format!(
                "broken\n{}\n{}\n",
                json!({"type":"custom-title", "customTitle":"Native title"}),
                row(MAIN, &recorded_cwd, false, json!([{"type":"text","text":content}]))
            ),
        )
        .unwrap();
        fs::write(path(COLLISION), row(COLLISION, &collision, false, json!("not this project")).to_string()).unwrap();
        fs::write(path(EMPTY), "").unwrap();
        fs::write(path(SIDECHAIN), row(SIDECHAIN, &cwd, true, json!("sidechain")).to_string()).unwrap();
        fs::write(path("agent-not-an-uuid"), row("agent-not-an-uuid", &cwd, false, json!("not a session")).to_string())
            .unwrap();
        #[cfg(unix)]
        {
            let external = tmp.path().join("outside-config.jsonl");
            fs::write(&external, row(LINK, &cwd, false, json!("outside config")).to_string()).unwrap();
            std::os::unix::fs::symlink(external, path(LINK)).unwrap();
        }
        #[cfg(not(unix))]
        let _ = LINK;

        let mut req = request(cwd, tmp.path(), &config).await;
        let mut found = Vec::new();
        loop {
            let page = list(req.clone()).await.unwrap();
            assert!(page.sessions.len() <= 1);
            found.extend(page.sessions);
            let Some(cursor) = page.next_cursor else { break };
            req.cursor = Some(cursor);
        }
        assert_eq!(found.len(), 1);
        let main = found.iter().find(|s| s.agent_session_id == MAIN).unwrap();
        assert_eq!(main.title.as_deref(), Some("Native title"));
        assert_eq!(main.preview.as_deref(), Some("😀".repeat(200).as_str()));
        assert!(main.updated_ms > 0);
        assert!(resume(MAIN).unwrap().conversation_started());
        assert!(resume("../outside").is_err());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn does_not_follow_project_directory_symlinks() {
        let temp = tempfile::tempdir().unwrap();
        let cwd = dunce::canonicalize(temp.path()).unwrap();
        let target = temp.path().join("outside");
        fs::create_dir(&target).unwrap();
        let config = temp.path().join("config");
        fs::create_dir_all(config.join("projects")).unwrap();
        fs::write(target.join(format!("{MAIN}.jsonl")), row(MAIN, &cwd, false, json!("outside")).to_string()).unwrap();
        std::os::unix::fs::symlink(&target, config.join("projects").join(project_dir_name(&cwd))).unwrap();
        let req = request(cwd, temp.path(), &config).await;
        assert!(list(req.clone()).await.is_ok_and(|p| p.sessions.is_empty()));
        fs::remove_dir_all(config.join("projects")).unwrap();
        std::os::unix::fs::symlink(&target, config.join("projects")).unwrap();
        assert!(matches!(list(req).await, Err(AdapterError::NativeSessionDirectorySymlink)));
    }
}
