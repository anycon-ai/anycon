//! `session.read_file`：只读会话里成功结束的「读文件」调用读的那个文件；图片按块 base64、文本照 `fs.read` 的文本模式。

use std::path::Path;

use anycon_daemon::testutil::{TestClient, TestDaemon};
use anycon_protocol::*;
use base64::Engine as _;
use serde_json::{json, Value};

async fn session(td: &TestDaemon, c: &mut TestClient) -> String {
    let s: SessionSummary = c.call(td, methods::SESSION_CREATE, json!({"agent":"fake"})).await.unwrap();
    s.id
}

/// 直接在库里给会话记一条事件。会话可能同时在写自己的事件：撞上同一个 seq 时换下一个。
async fn append(td: &TestDaemon, sid: &str, event: Event) {
    for _ in 0..50 {
        let seq = td.ctx.store.max_seq(sid).await.unwrap() + 1;
        let ev = SessionEvent { session_id: sid.into(), seq, ts_ms: 1, turn_id: None, event: event.clone() };
        match td.ctx.store.append_event(&ev).await {
            Ok(()) => return,
            Err(anycon_daemon::store::StoreError::Db(e))
                if e.as_database_error().is_some_and(|d| d.is_unique_violation()) => {}
            Err(e) => panic!("append: {e}"),
        }
    }
    panic!("could not append an event");
}

fn call(id: &str, category: ToolCategory, input: Value) -> Event {
    Event::ToolCall {
        id: id.into(),
        name: "Read".into(),
        category,
        title: "Read".into(),
        input,
        detail: None,
        parent_id: None,
    }
}

fn result(id: &str, is_error: bool) -> Event {
    Event::ToolResult { id: id.into(), output: json!([]), is_error, detail: None }
}

/// 一次成功的「读文件」调用。
async fn read_call(td: &TestDaemon, sid: &str, id: &str, path: &Path) {
    append(td, sid, call(id, ToolCategory::FileRead, json!({"file_path": path}))).await;
    append(td, sid, result(id, false)).await;
}

async fn read(td: &TestDaemon, c: &mut TestClient, params: Value) -> Result<FsReadResult, RpcError> {
    c.call(td, methods::SESSION_READ_FILE, params).await
}

fn reason(e: &RpcError) -> Option<&str> {
    e.data.as_ref().and_then(|d| d.reason.as_deref())
}

/// 一个 PNG 文件头加上 `len - 8` 个字节。
fn png(len: usize) -> Vec<u8> {
    let mut v = vec![0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A];
    v.extend((0..len - 8).map(|i| (i % 251) as u8));
    v
}

#[tokio::test]
async fn reads_an_image_outside_the_workspace_in_chunks() {
    let td = TestDaemon::start().await;
    let mut c = td.local_cli_client();
    let sid = session(&td, &mut c).await;
    // workspace 根目录之外（`fs.read` 读不到）
    let outside = tempfile::tempdir().unwrap();
    let file = outside.path().join("shot.png");
    let bytes = png(600 * 1024);
    std::fs::write(&file, &bytes).unwrap();
    read_call(&td, &sid, "t1", &file).await;

    let mut got = Vec::new();
    let mut offset = 0u64;
    loop {
        let r =
            read(&td, &mut c, json!({"session_id": sid, "tool_call_id": "t1", "encoding": "base64", "offset": offset}))
                .await
                .unwrap();
        assert_eq!((r.bytes, r.offset), (bytes.len() as u64, Some(offset)));
        let chunk = base64::engine::general_purpose::STANDARD.decode(r.data_base64.unwrap()).unwrap();
        offset += chunk.len() as u64;
        got.extend(chunk);
        if !r.truncated {
            break;
        }
    }
    assert_eq!(got, bytes);

    let audit: NodeAuditResult = c.call(&td, methods::NODE_AUDIT, json!({})).await.unwrap();
    let reads: Vec<_> = audit.entries.iter().filter(|e| e.action == methods::SESSION_READ_FILE).collect();
    assert_eq!(reads.len(), 1, "chunks of the same file are audited once");
    assert_eq!(reads[0].target.as_deref(), Some(file.to_string_lossy().as_ref()));

    let info: NodeInfo = c.call(&td, methods::NODE_INFO, json!({})).await.unwrap();
    assert!(info.capabilities.session_read_file);
}

#[tokio::test]
async fn text_mode_reads_text_and_relative_paths_use_the_session_directory() {
    let td = TestDaemon::start().await;
    let mut c = td.local_cli_client();
    let sid = session(&td, &mut c).await;
    let dir = td.ctx.workspace.scratch_path(&sid).unwrap();
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("notes.txt"), "hello\n").unwrap();
    append(&td, &sid, call("t1", ToolCategory::FileRead, json!({"file_path": "notes.txt"}))).await;
    append(&td, &sid, result("t1", false)).await;

    let r = read(&td, &mut c, json!({"session_id": sid, "tool_call_id": "t1"})).await.unwrap();
    assert_eq!((r.text.as_str(), r.binary, r.truncated, r.bytes), ("hello\n", false, false, 6));
    // 文本模式不能从中间读
    let e = read(&td, &mut c, json!({"session_id": sid, "tool_call_id": "t1", "offset": 1})).await.unwrap_err();
    assert_eq!(e.stable_code(), Some(ErrorCode::Invalid));
}

#[tokio::test]
async fn base64_is_only_for_images_in_every_chunk() {
    let td = TestDaemon::start().await;
    let mut c = td.local_cli_client();
    let sid = session(&td, &mut c).await;
    let outside = tempfile::tempdir().unwrap();
    let file = outside.path().join("secret.bin");
    // 第二个字节起才像 PNG：从 offset 1 读起也不能把它当图片读走
    let mut bytes = vec![0u8];
    bytes.extend(png(64));
    std::fs::write(&file, &bytes).unwrap();
    read_call(&td, &sid, "t1", &file).await;

    for offset in [0, 1] {
        let e =
            read(&td, &mut c, json!({"session_id": sid, "tool_call_id": "t1", "encoding": "base64", "offset": offset}))
                .await
                .unwrap_err();
        assert_eq!(
            (e.stable_code(), reason(&e)),
            (Some(ErrorCode::Invalid), Some("unsupported_type")),
            "offset {offset}"
        );
    }
    // 文本模式对二进制文件不返回内容
    let r = read(&td, &mut c, json!({"session_id": sid, "tool_call_id": "t1"})).await.unwrap();
    assert!(r.binary && r.text.is_empty() && r.data_base64.is_none());
}

#[tokio::test]
async fn only_successful_file_reads_of_this_session_count() {
    let td = TestDaemon::start().await;
    let mut c = td.local_cli_client();
    let sid = session(&td, &mut c).await;
    let other = session(&td, &mut c).await;
    let outside = tempfile::tempdir().unwrap();
    let file = outside.path().join("a.png");
    std::fs::write(&file, png(32)).unwrap();

    // 还没有结果（例如在等审批）
    append(&td, &sid, call("pending", ToolCategory::FileRead, json!({"file_path": file}))).await;
    // 失败了（例如审批被拒）
    append(&td, &sid, call("denied", ToolCategory::FileRead, json!({"file_path": file}))).await;
    append(&td, &sid, result("denied", true)).await;
    // 不是读文件
    append(&td, &sid, call("shell", ToolCategory::Shell, json!({"file_path": file}))).await;
    append(&td, &sid, result("shell", false)).await;
    // 别的会话里成功读过
    read_call(&td, &other, "elsewhere", &file).await;

    let cases = [
        ("pending", ErrorCode::Invalid, Some("not_read")),
        ("denied", ErrorCode::Invalid, Some("not_read")),
        ("shell", ErrorCode::Invalid, Some("not_file_read")),
        ("elsewhere", ErrorCode::NotFound, None),
        ("missing", ErrorCode::NotFound, None),
    ];
    for (id, code, why) in cases {
        let e =
            read(&td, &mut c, json!({"session_id": sid, "tool_call_id": id, "encoding": "base64"})).await.unwrap_err();
        assert_eq!((e.stable_code(), reason(&e)), (Some(code), why), "{id}");
    }
    let e = read(&td, &mut c, json!({"session_id": "nope", "tool_call_id": "elsewhere"})).await.unwrap_err();
    assert_eq!(e.stable_code(), Some(ErrorCode::NotFound));

    // 文件之后被删了
    read_call(&td, &sid, "gone", &outside.path().join("gone.png")).await;
    let e =
        read(&td, &mut c, json!({"session_id": sid, "tool_call_id": "gone", "encoding": "base64"})).await.unwrap_err();
    assert_eq!(e.stable_code(), Some(ErrorCode::NotFound));
}
