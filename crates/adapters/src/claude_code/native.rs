//! 有界地读取 Claude Code 原生会话的列表字段。

use std::collections::BinaryHeap;
use std::fs::File;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use anycon_agent_api::{env_home, env_key_canonical, AdapterError, NativeSessionListRequest, Result, ResumeHandle};
use anycon_protocol::{NativeSession, SessionImportListResult};
use serde_json::{json, Value};

use super::process::{check_session_id, MARKER_CONVERSATION_STARTED};
use crate::common::native::{excerpt, offset, same_cwd};

const MAX_FILES: usize = 1000;
const MAX_BYTES: usize = 64 * 1024;

pub(super) fn resume(id: &str) -> Result<ResumeHandle> {
    check_session_id("agent_session_id", id)?;
    Ok(ResumeHandle { agent_session_id: id.into(), launch_args: json!({ MARKER_CONVERSATION_STARTED: true }) })
}

pub(super) async fn list(req: NativeSessionListRequest) -> Result<SessionImportListResult> {
    let deadline = Instant::now() + req.timeout;
    let work = tokio::task::spawn_blocking(move || scan(&req, deadline));
    tokio::time::timeout_at(deadline.into(), work)
        .await
        .map_err(|_| timed_out())?
        .map_err(|_| AdapterError::Protocol("Claude Code native session scan failed".into()))?
}

fn timed_out() -> AdapterError {
    AdapterError::Protocol("Claude Code native session scan timed out".into())
}

fn scan(req: &NativeSessionListRequest, deadline: Instant) -> Result<SessionImportListResult> {
    let offset = offset(req.cursor.as_deref())?;
    let empty = SessionImportListResult { sessions: Vec::new(), next_cursor: None };
    let root = req
        .env
        .get(&*env_key_canonical("CLAUDE_CONFIG_DIR"))
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from)
        .or_else(|| env_home(&req.env).map(|home| Path::new(home).join(".claude")));
    let Some(root) = root else { return Ok(empty) };
    // 相对的配置目录和 Claude Code 进程一样，按工作目录解析。
    let root = match req.cwd.join(root).canonicalize() {
        Ok(dir) => dir,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(empty),
        Err(e) => return Err(e.into()),
    };
    let dir_name = project_dir_name(&req.cwd);
    let dir = match directory::Directory::open(&root, &dir_name) {
        Ok(dir) => dir,
        Err(e) if e.kind() == io::ErrorKind::NotFound || e.kind() == io::ErrorKind::NotADirectory => return Ok(empty),
        Err(e) => return Err(e.into()),
    };
    // 只保留最近的候选文件。页游标数的是候选，允许中间一页没有匹配的会话。
    let mut newest = BinaryHeap::new();
    dir.visit(deadline, |name, modified| {
        let entry = (std::cmp::Reverse(modified), name);
        if newest.len() < MAX_FILES {
            newest.push(entry);
        } else if newest.peek().is_some_and(|oldest| entry < *oldest) {
            *newest.peek_mut().expect("a full heap is nonempty") = entry;
        }
        Ok(())
    })?;
    let limit = req.limit as usize;
    let end = offset.saturating_add(limit);
    let next_cursor = (end < newest.len()).then(|| end.to_string());
    let mut sessions = Vec::new();
    for (std::cmp::Reverse(modified), name) in newest.into_sorted_vec().into_iter().skip(offset).take(limit) {
        if Instant::now() >= deadline {
            return Err(timed_out());
        }
        let Some(id) = name.strip_suffix(".jsonl") else { continue };
        if let Some(mut session) = dir.file(&name).ok().and_then(|file| metadata(file, id, &req.cwd)) {
            session.updated_ms = modified.duration_since(UNIX_EPOCH).ok().map_or(0, |d| d.as_millis() as u64);
            sessions.push(session);
        }
    }
    Ok(SessionImportListResult { sessions, next_cursor })
}

fn project_dir_name(cwd: &Path) -> String {
    cwd.to_string_lossy()
        .encode_utf16()
        .map(|c| u8::try_from(c).ok().filter(u8::is_ascii_alphanumeric).map_or('-', char::from))
        .collect()
}

fn session_filename(name: &str) -> bool {
    name.strip_suffix(".jsonl").is_some_and(|id| id.len() == 36 && uuid::Uuid::parse_str(id).is_ok())
}

fn metadata(file: File, id: &str, cwd: &Path) -> Option<NativeSession> {
    let mut bytes = Vec::new();
    file.take(MAX_BYTES as u64).read_to_end(&mut bytes).ok()?;
    if bytes.len() == MAX_BYTES {
        // 从有限前缀丢掉可能截断的最后一行。
        bytes.truncate(bytes.iter().rposition(|&b| b == b'\n').map_or(0, |end| end + 1));
    }
    let mut matched_cwd = false;
    let mut title = None;
    let mut preview = None;
    for line in bytes.split(|b| *b == b'\n') {
        let Ok(row) = serde_json::from_slice::<Value>(line) else { continue };
        if row["isSidechain"].as_bool() == Some(true) || row["sessionId"].as_str().is_some_and(|sid| sid != id) {
            continue;
        }
        if let Some(recorded_cwd) = row["cwd"].as_str() {
            if !matched_cwd {
                if !same_cwd(recorded_cwd, cwd) {
                    return None;
                }
                matched_cwd = true;
            }
        }
        if title.is_none() {
            title = ["customTitle", "aiTitle", "summary", "title"]
                .iter()
                .find_map(|key| row[*key].as_str().and_then(excerpt));
        }
        if preview.is_none()
            && row["type"] == "user"
            && row["isMeta"].as_bool() != Some(true)
            && row["isCompactSummary"].as_bool() != Some(true)
        {
            let content = &row["message"]["content"];
            preview = content.as_str().and_then(excerpt).or_else(|| {
                content.as_array()?.iter().find_map(|block| {
                    (block["type"] == "text").then(|| block["text"].as_str().and_then(excerpt)).flatten()
                })
            });
        }
    }
    matched_cwd.then_some(NativeSession {
        agent_session_id: id.into(),
        title,
        preview,
        updated_ms: 0,
        created_ms: None,
        imported_session_id: None,
    })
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
        pub(super) fn open(root: &Path, project: &str) -> io::Result<Self> {
            let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
            let root = open(root, flags, Mode::empty())?;
            let projects = openat(&root, "projects", flags, Mode::empty()).map_err(directory_error)?;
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
            let fd = openat(&self.0, name, flags, Mode::empty())?;
            if FileType::from_raw_mode(fstat(&fd)?.st_mode) != FileType::RegularFile {
                return Err(io::Error::other("not a regular file"));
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
        pub(super) fn open(root: &Path, project: &str) -> io::Result<Self> {
            let projects = root.join("projects");
            let path = projects.join(project);
            let parents = [open(root, true)?, open(&projects, true)?, open(&path, true)?];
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
            return Err(io::Error::new(io::ErrorKind::NotADirectory, "unexpected native session file type"));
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

    const MAIN: &str = "00000000-0000-4000-8000-000000000001";
    const LARGE: &str = "00000000-0000-4000-8000-000000000002";
    const COLLISION: &str = "00000000-0000-4000-8000-000000000003";
    const EMPTY: &str = "00000000-0000-4000-8000-000000000004";
    const SIDECHAIN: &str = "00000000-0000-4000-8000-000000000005";
    const LINK: &str = "00000000-0000-4000-8000-000000000006";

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
        fs::write(
            path(LARGE),
            format!(
                "{}\n{}\n{}",
                json!({"type":"mode","cwd": &cwd}),
                "x".repeat(MAX_BYTES * 2),
                row(LARGE, &cwd, false, json!("outside the byte budget"))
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
        assert_eq!(found.len(), 2);
        assert!(found.windows(2).all(|a| a[0].updated_ms >= a[1].updated_ms));
        let main = found.iter().find(|s| s.agent_session_id == MAIN).unwrap();
        assert_eq!(main.title.as_deref(), Some("Native title"));
        assert_eq!(main.preview.as_deref(), Some("😀".repeat(200).as_str()));
        assert!(main.updated_ms > 0);
        let large = found.iter().find(|s| s.agent_session_id == LARGE).unwrap();
        assert_eq!(large.preview, None);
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
        assert!(list(req).await.is_ok_and(|p| p.sessions.is_empty()));
    }
}
