//! `session.read_file`（docs/protocol.md § 5.4、docs/spec/daemon.md § 16）：读会话里一次「读文件」调用读的那个文件，
//! 给 Web 在调用那一行下面显示 agent 看过的图片。
//!
//! 边界：客户端只给调用的 id，路径从 daemon 自己存的事件里取；只认 `category = file_read`、并且已经**成功**结束的调用
//! （权限请求被拒、读失败、还没结束的都不行）。所以这个方法能读到的只是 agent 在这个会话里已经读过的文件（的现在的内容），
//! 不在 workspace 根目录之内也一样——`/tmp` 里的截图就是这种。`encoding = base64` 只给四种图片（按文件头判断），文本模式
//! 对二进制文件和 `fs.read` 一样不返回内容。
//!
//! 路径是会话内容的一部分：日志里不带，审计和 `fs.read` 一样记路径（审计在本机，不经 hub）。

use std::path::{Path, PathBuf};

use anycon_protocol::{ErrorCode, Event, FsReadEncoding, FsReadResult, SessionReadFileParams, ToolCategory};
use serde_json::Value;

use super::{err, RpcResult, Sessions};
use crate::worktree::err_reason;

impl Sessions {
    /// `session.read_file`。返回结果和读的是哪个文件（绝对路径，审计用）。
    pub async fn read_file(&self, p: SessionReadFileParams) -> RpcResult<(FsReadResult, String)> {
        if p.encoding == FsReadEncoding::Text && p.offset > 0 {
            return Err(err(ErrorCode::Invalid, "offset needs encoding \"base64\""));
        }
        let sess = self.get(&p.session_id)?;
        let cwd = {
            let st = sess.st.lock().await;
            if st.deleted {
                return Err(err(ErrorCode::NotFound, "session was deleted"));
            }
            self.session_cwd(&st).map(|w| w.cwd)
        };
        let (call, result) = self.d.store.tool_call_events(&p.session_id, &p.tool_call_id).await.map_err(|e| {
            tracing::warn!(error = %e, "session.read_file: reading events failed");
            err(ErrorCode::Internal, "storage error")
        })?;
        let Some(Event::ToolCall { category, input, detail, .. }) = call else {
            return Err(err(ErrorCode::NotFound, "no such tool call in this session"));
        };
        if category != ToolCategory::FileRead {
            return Err(err_reason(ErrorCode::Invalid, "this tool call did not read a file", "not_file_read"));
        }
        if !matches!(result, Some(Event::ToolResult { is_error: false, .. })) {
            return Err(err_reason(ErrorCode::Invalid, "the agent has not read this file successfully", "not_read"));
        }
        let raw = detail.and_then(|d| d.path).or_else(|| input_path(&input));
        let Some(raw) = raw.filter(|s| !s.is_empty()) else {
            return Err(err_reason(ErrorCode::Invalid, "this tool call has no file path", "no_path"));
        };
        let path = absolute(&raw, cwd.as_deref())?;
        self.d.workspace.check_location(&path)?;
        let shown = path.to_string_lossy().into_owned();
        let encoding = p.encoding;
        let (max_bytes, offset) = (p.max_bytes, p.offset);
        let res = tokio::task::spawn_blocking(move || read_blocking(&path, encoding, max_bytes, offset))
            .await
            .map_err(|e| err(ErrorCode::Internal, format!("session.read_file: {e}")))??;
        Ok((res, shown))
    }
}

/// 调用参数里的路径（没有 `detail.path` 的 agent）：和 Web 显示用的字段一样。
fn input_path(input: &Value) -> Option<String> {
    ["file_path", "path", "notebook_path"].iter().find_map(|k| input.get(k)?.as_str().map(str::to_string))
}

/// 相对路径按会话现在的工作目录解析（agent 是在那里读的）；工作目录解析不了就读不了。
fn absolute(raw: &str, cwd: Option<&Path>) -> RpcResult<PathBuf> {
    let p = Path::new(raw);
    if p.is_absolute() {
        return Ok(p.to_path_buf());
    }
    match cwd {
        Some(c) => Ok(c.join(p)),
        None => Err(err(ErrorCode::NotFound, "the session's working directory cannot be resolved")),
    }
}

fn read_blocking(
    path: &Path,
    encoding: FsReadEncoding,
    max_bytes: Option<u64>,
    offset: u64,
) -> RpcResult<FsReadResult> {
    let mut f = open_regular(path)?;
    if encoding == FsReadEncoding::Base64 {
        // 每一块都看文件头：只看第 0 块的话，从 offset 1 读起就能把任何文件当图片读走
        let (head, _) = crate::workspace::read_range(&mut f, 0, 16)?;
        if crate::blobs::sniff_mime(&head).is_none() {
            return Err(err_reason(
                ErrorCode::Invalid,
                "only PNG, JPEG, GIF and WebP images can be read",
                "unsupported_type",
            ));
        }
    }
    let max = crate::workspace::read_limit(encoding, max_bytes);
    let (buf, total) = crate::workspace::read_range(&mut f, offset, max)?;
    Ok(crate::workspace::read_result(buf, total, offset, encoding))
}

/// 打开一个普通文件读（跟随符号链接：agent 读的时候也是跟随的）。unix 上带 `O_NONBLOCK`：路径被换成 FIFO 也不会卡住；
/// 打开之后再按打开的那个文件判断是不是普通文件。
fn open_regular(path: &Path) -> RpcResult<std::fs::File> {
    let mut o = std::fs::OpenOptions::new();
    o.read(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::custom_flags(&mut o, libc::O_NONBLOCK);
    let f = o.open(path).map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => err(ErrorCode::NotFound, "the file no longer exists"),
        std::io::ErrorKind::PermissionDenied => err(ErrorCode::Forbidden, "the daemon cannot read this file"),
        _ => err(ErrorCode::Invalid, "the file cannot be opened"),
    })?;
    let md = f.metadata().map_err(|e| err(ErrorCode::Internal, e.to_string()))?;
    if !md.is_file() {
        return Err(err(ErrorCode::Invalid, "not a regular file"));
    }
    Ok(f)
}
