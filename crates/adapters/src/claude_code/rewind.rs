//! Claude Code 的文件检查点与下一次启动时的对话截断位置。

use anycon_agent_api::{AdapterError, ConversationRewind, FileRewindError, Result, SpawnRequest};
use serde_json::{json, Value};
use std::time::Duration;

use super::process::{self, LaunchOptions, FORK_MESSAGE, REWIND_EMPTY, REWIND_PENDING};

pub(super) fn unavailable(position: &Value, files: bool) -> Option<&'static str> {
    let known = if files {
        position["user"].is_string()
    } else {
        position["before"].is_string() || position["before"] == false
    };
    (!known).then_some("no_rewind_point")
}

pub(super) fn conversation(req: SpawnRequest, position: &Value) -> Result<ConversationRewind> {
    let mut resume = req.resume.ok_or_else(|| AdapterError::Protocol("missing Claude Code session id".into()))?;
    let args = resume
        .launch_args
        .as_object_mut()
        .ok_or_else(|| AdapterError::Protocol("missing Claude Code launch arguments".into()))?;
    args.insert(REWIND_PENDING.into(), json!(true));
    if let Some(before) = position["before"].as_str() {
        process::check_session_id("rewind message", before)?;
        args.insert(FORK_MESSAGE.into(), json!(before));
        args.remove(REWIND_EMPTY);
    } else if position["before"] == false {
        args.remove(FORK_MESSAGE);
        args.insert(REWIND_EMPTY.into(), json!(true));
    } else {
        return Err(AdapterError::Protocol("missing Claude Code conversation boundary".into()));
    }
    Ok(ConversationRewind { resume, deferred: true })
}

pub(super) async fn restore(
    req: SpawnRequest,
    position: &Value,
    timeout: Duration,
) -> std::result::Result<(), FileRewindError> {
    if !req.config.enabled {
        return Err(FileRewindError::before_start("Claude Code is disabled"));
    }
    let Some(resume) = req.resume.as_ref() else {
        return Err(FileRewindError::before_start("missing Claude Code session id"));
    };
    let Some(user) = position["user"].as_str() else {
        return Err(FileRewindError::before_start("missing Claude Code checkpoint id"));
    };
    let before_start = |e: AdapterError| FileRewindError::before_start(e.to_string());
    process::check_session_id("rewind session", &resume.agent_session_id).map_err(before_start)?;
    process::check_session_id("rewind user message", user).map_err(before_start)?;
    if !req.cwd.is_dir() {
        return Err(FileRewindError::before_start("the session working directory does not exist"));
    }
    let opts =
        LaunchOptions::resolve(&req.settings, &req.config, &req.agent_info, Some(resume)).map_err(before_start)?;
    if !opts.file_checkpoints {
        return Err(FileRewindError {
            reason: "file_checkpoints_disabled",
            message: "file checkpoints are disabled for this session".into(),
            partial: false,
        });
    }
    let (program, mut args) =
        process::resolve_program(&req.config, req.agent_info.path.as_deref(), &req.env).map_err(before_start)?;
    args.extend(opts.to_args().into_iter().filter(|a| a.starts_with("--settings=")));
    args.extend(["--resume".into(), resume.agent_session_id.clone()]);
    args.push("--strict-mcp-config".into());
    let env = opts.child_env(&req.env);
    let started = tokio::time::Instant::now();
    let mut control_args = args.clone();
    control_args
        .extend(["-p", "--input-format=stream-json", "--output-format=stream-json", "--verbose"].map(str::to_owned));
    let init = json!({"type":"control_request","request_id":"init","request":{"subtype":"initialize","hooks":null}});
    let rewind = json!({"type":"control_request","request_id":"rewind","request":{"subtype":"rewind_files","user_message_id":user,"dry_run":false}});
    let input = format!("{init}\n{rewind}\n");
    let out =
        crate::common::run_capture_with_input(&program, &control_args, &env, &req.cwd, timeout, Some(&input)).await;
    let reply = out
        .stdout
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .find(|line| line["type"] == "control_response" && line["response"]["request_id"] == "rewind")
        .map(|line| line["response"].clone());
    let result = reply.as_ref().filter(|reply| reply["subtype"] == "success").map(|reply| &reply["response"]);
    if out.success()
        && result.is_some_and(|result| {
            result["canRewind"] == true && result.get("skippedLinks").is_none_or(|count| count.as_u64() == Some(0))
        })
    {
        return Ok(());
    }
    // 只在控制请求明确未被识别时再尝试独立命令，防止已经开始恢复后重复执行。
    if !out.timed_out
        && reply.as_ref().is_some_and(|reply| {
            reply["subtype"] == "error"
                && reply["error"].as_str().is_some_and(|error| {
                    let error = error.to_ascii_lowercase();
                    error.starts_with("unknown control request") && error.contains("rewind_files")
                })
        })
    {
        args.extend(["--rewind-files".into(), user.into()]);
        let remaining = timeout.saturating_sub(started.elapsed());
        if remaining.is_zero() {
            return Err(FileRewindError {
                reason: "file_rewind_timeout",
                message: "Timed out before the standalone file restore could start".into(),
                partial: false,
            });
        }
        let out = crate::common::run_capture(&program, &args, &env, &req.cwd, remaining).await;
        if out.success() && out.stderr.is_empty() && !out.truncated {
            return Ok(());
        }
        return Err(restore_error(out, None, true));
    }
    Err(restore_error(out, reply.as_ref(), false))
}

fn restore_error(out: crate::common::RunOutput, reply: Option<&Value>, standalone: bool) -> FileRewindError {
    if let Some(error) = out.spawn_error {
        return FileRewindError::before_start(error);
    }
    // 2.1.332 在打开检查点之前以这条错误拒绝未知消息，尚未尝试恢复。
    let no_checkpoint = !out.timed_out
        && (reply.is_some_and(|reply| {
            reply["subtype"] == "error" && reply["error"] == "No file checkpoint found for this message."
        }) || (standalone
            && out.stdout.trim().is_empty()
            && (out.stderr.trim() == "Error: No file checkpoint found for this message."
                || out
                    .stderr
                    .trim()
                    .strip_prefix("Error: --rewind-files requires a user message UUID, but ")
                    .and_then(|s| s.strip_suffix(" is not a user message in this session"))
                    .is_some_and(|id| uuid::Uuid::parse_str(id).is_ok()))));
    let reason = if out.timed_out {
        "file_rewind_timeout"
    } else if no_checkpoint {
        "file_checkpoint_missing"
    } else {
        "file_rewind_incomplete"
    };
    // initialize 的输出和其它帧可能含原生会话信息，只给用户看文件恢复本身的回执。
    let details = match reply {
        Some(reply) => reply["error"].as_str().map(str::to_owned).unwrap_or_else(|| reply["response"].to_string()),
        None if standalone => out.stdout.trim().to_owned(),
        None => String::new(),
    };
    let message =
        [out.stderr.trim(), details.trim()].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join("\n");
    let message = if message.is_empty() {
        if out.success() {
            "Claude Code did not confirm a complete file restore".into()
        } else {
            out.failure_reason()
        }
    } else {
        message
    };
    FileRewindError { reason, message, partial: !no_checkpoint }
}
