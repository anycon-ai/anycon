//! [`Workspace`] 这一层的测试：工具表、参数校验、预览、分发、会改东西的调用一次一个。各个工具自己的行为在各自的模块里测。

use std::time::{Duration, Instant};

use serde_json::json;

use super::*;

fn workspace(with_shell: bool) -> (tempfile::TempDir, Workspace) {
    let tmp = tempfile::tempdir().unwrap();
    let env: HashMap<String, String> = std::env::vars().collect();
    let shell = if with_shell { detect_shell(&env) } else { None };
    assert_eq!(shell.is_some(), with_shell, "these tests need a shell on the machine");
    let ws = Workspace::new(tmp.path(), env, shell, 1024 * 1024).unwrap();
    (tmp, ws)
}

/// 这台机器的 shell 里「睡 `secs` 秒」和「往文件末尾加一行」的写法。
fn sleep_cmd(secs: f32) -> String {
    if cfg!(windows) {
        format!("Start-Sleep -Milliseconds {}", (secs * 1000.0) as u32)
    } else {
        format!("sleep {secs}")
    }
}

fn append_cmd(file: &str, line: &str) -> String {
    if cfg!(windows) {
        format!("Add-Content -Path {file} -Value {line}")
    } else {
        format!("echo {line} >> {file}")
    }
}

#[test]
fn the_working_directory_must_exist_and_be_a_directory() {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(tmp.path().join("file"), "x").unwrap();
    assert!(Workspace::new(&tmp.path().join("missing"), HashMap::new(), None, 0).is_err());
    assert!(Workspace::new(&tmp.path().join("file"), HashMap::new(), None, 0).is_err());
    let ws = Workspace::new(tmp.path(), HashMap::new(), None, 0).unwrap();
    assert_eq!(ws.root(), crate::sys::canonicalize(tmp.path()).unwrap());
}

#[test]
fn the_tool_table_matches_the_categories_and_closes_its_schemas() {
    let (_tmp, ws) = workspace(true);
    let specs = ws.specs();
    assert_eq!(
        specs.iter().map(|s| s.name).collect::<Vec<_>>(),
        ["Read", "Write", "Edit", "Glob", "Grep", "Diff", "Shell"]
    );
    for spec in &specs {
        assert_eq!(Some(spec.category), category(spec.name), "{}", spec.name);
        let read_only = matches!(spec.category, ToolCategory::FileRead | ToolCategory::Search);
        assert_eq!(spec.read_only, read_only, "{}", spec.name);
        assert_eq!(spec.input_schema["type"], "object", "{}", spec.name);
        assert_eq!(spec.input_schema["additionalProperties"], false, "{}", spec.name);
        let props = spec.input_schema["properties"].as_object().unwrap();
        for required in spec.input_schema["required"].as_array().unwrap() {
            assert!(props.contains_key(required.as_str().unwrap()), "{}: {required}", spec.name);
        }
        assert!(spec.description.contains(os_name()), "{}", spec.name);
    }
    let shell = specs.last().unwrap();
    assert!(shell.description.contains(&ws.root().display().to_string()));
    assert_eq!(category("Bash"), None);
}

#[test]
fn without_a_shell_there_is_no_shell_tool() {
    let (_tmp, ws) = workspace(false);
    assert!(ws.specs().iter().all(|s| s.name != "Shell"));
}

#[tokio::test]
async fn calling_shell_without_a_shell_is_an_error_result() {
    let (_tmp, ws) = workspace(false);
    let out = ws.call("Shell", &json!({ "command": "echo hi" })).await;
    assert!(out.is_error && out.joined_text() == shell::NO_SHELL, "{out:?}");
    assert!(ws.preview("Shell", &json!({ "command": "echo hi" })).await.is_err());
}

#[tokio::test]
async fn unknown_tools_and_bad_arguments_come_back_as_error_results() {
    let (_tmp, ws) = workspace(true);
    let unknown = ws.call("Bash", &json!({ "command": "ls" })).await;
    assert!(unknown.is_error && unknown.joined_text() == "Unknown tool: Bash", "{unknown:?}");
    for (tool, input) in [
        ("Read", json!({})),
        ("Read", json!({ "file_path": "a", "extra": true })),
        ("Read", json!({ "file_path": 5 })),
        ("Write", json!({ "file_path": "a" })),
        ("Edit", json!({ "file_path": "a", "old_string": "x" })),
        ("Glob", json!({ "path": "." })),
        ("Grep", json!({ "pattern": "x", "-C": "many" })),
        ("Shell", json!({ "command": "echo", "env": { "A": "1" } })),
        ("Shell", json!("echo")),
    ] {
        let out = ws.call(tool, &input).await;
        assert!(out.is_error, "{tool} {input}");
        assert!(out.joined_text().starts_with(&format!("Invalid arguments for {tool}: ")), "{tool}: {out:?}");
        assert!(ws.preview(tool, &input).await.is_err(), "{tool} {input}");
    }
    assert!(std::fs::read_dir(ws.root()).unwrap().next().is_none(), "nothing may have been written");
}

#[tokio::test]
async fn the_file_tools_work_end_to_end() {
    let (_tmp, ws) = workspace(false);
    let written = ws.call("Write", &json!({ "file_path": "src/lib.rs", "content": "pub fn one() {}\n" })).await;
    assert!(!written.is_error, "{written:?}");
    let edited = ws.call("Edit", &json!({ "file_path": "src/lib.rs", "old_string": "one", "new_string": "two" })).await;
    assert!(!edited.is_error, "{edited:?}");
    let read = ws.call("Read", &json!({ "file_path": "src/lib.rs" })).await;
    assert_eq!(read.joined_text(), "     1\tpub fn two() {}\n");
    let found = ws.call("Glob", &json!({ "pattern": "*.rs" })).await;
    assert_eq!(found.joined_text().trim(), ws.root().join("src").join("lib.rs").display().to_string());
    let grepped =
        ws.call("Grep", &json!({ "pattern": "fn two", "output_mode": "content", "path": "src/lib.rs" })).await;
    assert_eq!(grepped.joined_text(), "1:pub fn two() {}\n");
}

#[tokio::test]
async fn previews_describe_the_call_without_doing_it() {
    let (_tmp, ws) = workspace(true);
    std::fs::write(ws.root().join("a.txt"), "old\n").unwrap();

    let write = ws.preview("Write", &json!({ "file_path": "new/b.txt", "content": "hello\n" })).await.unwrap();
    assert_eq!(write.category, ToolCategory::FileEdit);
    assert_eq!(write.detail.path, Some(ws.root().join("new").join("b.txt").display().to_string()));
    assert_eq!(write.detail.edit_kind, Some(EditKind::Write));
    assert!(write.diff.unwrap().contains("+hello"));
    assert!(!ws.root().join("new").exists(), "a preview creates nothing");

    let edit =
        ws.preview("Edit", &json!({ "file_path": "a.txt", "old_string": "old", "new_string": "new" })).await.unwrap();
    assert_eq!(edit.detail.edit_kind, Some(EditKind::Edit));
    assert!(edit.diff.unwrap().contains("-old\n+new\n"));
    assert_eq!(std::fs::read_to_string(ws.root().join("a.txt")).unwrap(), "old\n");

    let shell = ws.preview("Shell", &json!({ "command": "cargo test", "description": "run the tests" })).await.unwrap();
    assert_eq!(shell.category, ToolCategory::Shell);
    assert_eq!(shell.detail.command.as_deref(), Some("cargo test"));
    assert_eq!(shell.detail.cwd, Some(ws.root().display().to_string()));
    assert_eq!(shell.detail.description.as_deref(), Some("run the tests"));

    let read = ws.preview("Read", &json!({ "file_path": "a.txt" })).await.unwrap();
    assert_eq!((read.category, read.diff), (ToolCategory::FileRead, None));
    std::fs::create_dir(ws.root().join("src")).unwrap();
    let grep = ws.preview("Grep", &json!({ "pattern": "x", "path": "src" })).await.unwrap();
    assert_eq!((grep.detail.query.as_deref(), grep.detail.path.as_deref()), (Some("x"), Some("src")));

    // 不合法的调用在预览时就报出来，不用问人
    for (tool, input, needle) in [
        ("Write", json!({ "file_path": "../x", "content": "" }), "outside the working directory"),
        ("Write", json!({ "file_path": ".git/hooks/pre-commit", "content": "" }), "inside .git"),
        ("Edit", json!({ "file_path": "a.txt", "old_string": "absent", "new_string": "x" }), "was not found"),
        ("Read", json!({ "file_path": "../x" }), "outside the working directory"),
        ("Shell", json!({ "command": "  " }), "command is empty"),
        ("Nope", json!({}), "Unknown tool"),
    ] {
        let err = ws.preview(tool, &input).await.unwrap_err();
        assert!(err.contains(needle), "{tool}: {err}");
    }
}

#[tokio::test]
async fn shell_runs_in_the_working_directory() {
    let (_tmp, ws) = workspace(true);
    let cmd = append_cmd("made-by-shell.txt", "hello");
    let out = ws.call("Shell", &json!({ "command": cmd })).await;
    assert!(!out.is_error, "{out:?}");
    assert_eq!(std::fs::read_to_string(ws.root().join("made-by-shell.txt")).unwrap().trim(), "hello");
}

/// 两条命令同时发来：第二条等第一条跑完才开始，不会交错。
#[tokio::test]
async fn calls_that_change_things_run_one_at_a_time() {
    let (_tmp, ws) = workspace(true);
    let step = |name: &str| {
        let sep = if cfg!(windows) { "; " } else { " && " };
        [append_cmd("log.txt", &format!("{name}-start")), sleep_cmd(0.4), append_cmd("log.txt", &format!("{name}-end"))]
            .join(sep)
    };
    let (a, b) = (json!({ "command": step("a") }), json!({ "command": step("b") }));
    let other = ws.clone();
    let (first, second) = tokio::join!(ws.call("Shell", &a), other.call("Shell", &b));
    assert!(!first.is_error && !second.is_error, "{first:?} {second:?}");
    let log = std::fs::read_to_string(ws.root().join("log.txt")).unwrap();
    let lines: Vec<&str> = log.lines().map(str::trim).collect();
    assert!(
        lines == ["a-start", "a-end", "b-start", "b-end"] || lines == ["b-start", "b-end", "a-start", "a-end"],
        "{lines:?}"
    );
}

/// 读不等正在跑的命令。
#[tokio::test]
async fn reads_do_not_wait_for_a_running_command() {
    let (_tmp, ws) = workspace(true);
    std::fs::write(ws.root().join("r.txt"), "content\n").unwrap();
    let slow_input = json!({ "command": sleep_cmd(3.0) });
    let other = ws.clone();
    let slow = tokio::spawn(async move { other.call("Shell", &slow_input).await });
    tokio::time::sleep(Duration::from_millis(300)).await;
    let began = Instant::now();
    let read = ws.call("Read", &json!({ "file_path": "r.txt" })).await;
    assert_eq!(read.joined_text(), "     1\tcontent\n");
    assert!(began.elapsed() < Duration::from_secs(2), "the read waited for the command");
    assert!(!slow.await.unwrap().is_error);
}

/// 取消（丢弃调用的 future）之后，排在后面的调用马上能跑：锁没有被带走。
#[tokio::test]
async fn a_cancelled_command_releases_the_queue() {
    let (_tmp, ws) = workspace(true);
    let slow_input = json!({ "command": sleep_cmd(30.0) });
    {
        let slow = ws.call("Shell", &slow_input);
        tokio::pin!(slow);
        tokio::select! {
            out = &mut slow => panic!("the slow command finished: {out:?}"),
            _ = tokio::time::sleep(Duration::from_millis(500)) => {}
        }
    }
    let began = Instant::now();
    let next = ws.call("Write", &json!({ "file_path": "after.txt", "content": "x" })).await;
    assert!(!next.is_error, "{next:?}");
    assert!(began.elapsed() < Duration::from_secs(5), "the queue stayed blocked after the cancel");
}

#[tokio::test]
async fn preview_and_execution_share_argument_and_path_errors() {
    let (_tmp, ws) = workspace(true);
    std::fs::write(ws.root().join("file"), "text").unwrap();
    for (tool, input, reason) in [
        ("Read", json!(["file", 0, 0]), "object"),
        ("Read", json!({"file_path":"file","offset":0}), "offset"),
        ("Read", json!({"file_path":"file","limit":0}), "limit"),
        ("Read", json!({"file_path":"missing"}), "does not exist"),
        ("Read", json!({"file_path":"."}), "directory"),
        ("Glob", json!({"pattern":"*","path":"file"}), "directory"),
        ("Glob", json!({"pattern":"*","path":"missing"}), "does not exist"),
        ("Glob", json!({"pattern":"["}), "glob"),
        ("Grep", json!({"pattern":"x","path":"missing"}), "does not exist"),
        ("Grep", json!({"pattern":"x","path":"../outside"}), "outside"),
        ("Grep", json!({"pattern":"x","output_mode":"bad"}), "output_mode"),
        ("Grep", json!({"pattern":"["}), "regular expression"),
        ("Grep", json!({"pattern":"x","glob":"["}), "glob"),
        ("Grep", json!({"pattern":"x","head_limit":0}), "head_limit"),
        ("Grep", json!({"pattern":"x","-A":-1}), "-A"),
        ("Grep", json!({"pattern":"x","-B":-1}), "-B"),
        ("Grep", json!({"pattern":"x","-C":-1}), "-C"),
        ("Shell", json!({"command":"echo hi","timeout_ms":0}), "timeout_ms"),
    ] {
        let error = ws.preview(tool, &input).await.unwrap_err();
        assert!(error.contains(reason), "{tool}: {error}");
        let output = ws.call(tool, &input).await;
        assert!(output.is_error);
        assert_eq!(output.joined_text(), error);
    }
    for (tool, input) in [
        ("Read", json!({"file_path":"file","offset":null,"limit":null})),
        ("Grep", json!({"pattern":"text","output_mode":null,"-C":0})),
        ("Shell", json!({"command":"echo hi","description":null})),
        ("Edit", json!({"file_path":"file","old_string":"text","new_string":"new","replace_all":null})),
    ] {
        ws.preview(tool, &input).await.unwrap();
        assert!(!ws.call(tool, &input).await.is_error);
    }
}

#[tokio::test]
async fn observed_mutations_start_only_after_acquiring_the_shared_lock() {
    use std::cell::Cell;
    let (_dir, ws) = workspace(false);
    let lock = ws.mutating.lock().await;
    let calls = Cell::new(0);
    let input = json!({"file_path":"file","content":"text"});
    let write = ws.call_observed("Write", &input, || calls.set(calls.get() + 1));
    tokio::pin!(write);
    assert!(futures::poll!(&mut write).is_pending());
    assert_eq!(calls.get(), 0);
    drop(lock);
    assert!(!write.await.is_error);
    assert_eq!(calls.get(), 1);
}

#[test]
fn schema_fields_have_single_types_and_concrete_enum_values() {
    let (_dir, ws) = workspace(true);
    for spec in ws.specs() {
        for (name, field) in spec.input_schema["properties"].as_object().unwrap() {
            assert!(field["type"].is_string(), "{}.{name}", spec.name);
            if let Some(values) = field["enum"].as_array() {
                assert!(!values.contains(&Value::Null));
            }
        }
    }
}

#[tokio::test]
async fn approval_binds_the_replacement_bytes_even_without_a_diff() {
    let (dir, ws) = workspace(false);
    std::fs::write(dir.path().join("binary"), [0, 1, 2]).unwrap();
    let approved = ws.preview("Write", &json!({"file_path":"binary","content":"first"})).await.unwrap();
    assert!(approved.diff.is_none());
    let other = json!({"file_path":"binary","content":"second"});
    let result = ws.call_with_approval("Write", &other, Some(&approved), || {}).await;
    assert!(result.unwrap_err().contains("while waiting for approval"));
    assert_eq!(std::fs::read(dir.path().join("binary")).unwrap(), [0, 1, 2]);
}

#[test]
fn approved_mutations_finish_on_the_worker_without_another_async_poll() {
    tokio::runtime::Builder::new_current_thread().enable_all().max_blocking_threads(1).build().unwrap().block_on(
        async {
            let (dir, ws) = workspace(false);
            for (tool, input) in [
                ("Write", json!({"file_path":"file","content":"written"})),
                ("Edit", json!({"file_path":"file","old_string":"written","new_string":"edited"})),
            ] {
                let preview = ws.preview(tool, &input).await.unwrap();
                let call = ws.call_with_approval(tool, &input, Some(&preview), || {});
                tokio::pin!(call);
                // 只 poll 这一次。阻塞线程偶尔在这一次 poll 里就跑完了（Windows 的 CI 上出现过），
                // 那样调用已经有结果，同样满足这里要查的事：不用再 poll，写入也会完成。
                let first = futures::poll!(&mut call);
                // 同一阻塞线程已跑完核对；故意不再 poll 调用，检查写入也已完成。
                tokio::task::spawn_blocking(|| {}).await.unwrap();
                assert_eq!(
                    std::fs::read_to_string(dir.path().join("file")).unwrap(),
                    if tool == "Write" { "written" } else { "edited" }
                );
                let result = match first {
                    std::task::Poll::Ready(result) => result,
                    std::task::Poll::Pending => call.await,
                };
                assert!(!result.unwrap().is_error);
            }
        },
    );
}
