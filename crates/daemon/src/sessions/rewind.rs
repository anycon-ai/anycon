//! 回退验证、原生执行和追加会话中的回退边界。

use anycon_agent_api::{ConversationRewind, FileRewindError};
use anycon_protocol::{
    NoticeLevel, RewindAvailability, RewindScope, SessionRewindCheckParams, SessionRewindCheckResult,
    SessionRewindParams, SessionRewindResult,
};
use serde_json::Value;

use super::*;

pub(crate) fn rewind_notice(event: &SessionEvent) -> SessionEvent {
    let Event::Rewind { scope, .. } = event.event else { return event.clone() };
    let message = match scope {
        RewindScope::Files => "Files restored to an earlier checkpoint.",
        RewindScope::Both => "Conversation rewound and files restored to an earlier checkpoint.",
        _ => "Conversation rewound to an earlier message.",
    };
    SessionEvent {
        event: Event::Notice {
            code: "session_rewind".into(),
            level: NoticeLevel::Info,
            message: message.into(),
            model_from: None,
            model_to: None,
            resets_at_ms: None,
        },
        ..event.clone()
    }
}

fn availability(reason: Option<&str>) -> RewindAvailability {
    RewindAvailability { available: reason.is_none(), reason: reason.map(str::to_owned) }
}

fn busy(st: &St) -> bool {
    st.turn.is_some()
        || st.queued
        || !st.backlog.is_empty()
        || !st.perms.is_empty()
        || st.background_tasks > 0
        || st.promoting
        || st.scratch_copy.try_lock().is_err()
        || st.wt_busy().is_some()
        || matches!(
            st.row.status,
            SessionStatus::Queued | SessionStatus::Starting | SessionStatus::Running | SessionStatus::WaitingPermission
        )
}

fn reason_error(code: ErrorCode, reason: &str, message: impl Into<String>) -> RpcError {
    let mut error = err(code, message);
    if let Some(data) = error.data.as_mut() {
        data.reason = Some(reason.into());
    }
    error
}

fn store_error(error: crate::store::StoreError) -> RpcError {
    err(ErrorCode::Internal, error.to_string())
}

struct RewindTarget {
    message_seq: u64,
    turn_seq: u64,
    resume: ResumeHandle,
    position: Value,
    already_rewound: bool,
}

impl Sessions {
    async fn rewind_target(&self, st: &St, message: &str) -> RpcResult<Result<RewindTarget, &'static str>> {
        if st.deleted {
            return Err(err(ErrorCode::NotFound, "session was deleted"));
        }
        if busy(st) {
            return Ok(Err("busy"));
        }
        let sid = &st.row.id;
        let store = &self.d.store;
        let Some(message_seq) = store.find_user_message(sid, message).await.map_err(store_error)? else {
            return Ok(Err("not_own_message"));
        };
        let Some(turn_seq) = store.rewind_turn_seq(sid, message).await.map_err(store_error)? else {
            return Ok(Err("not_turn_start"));
        };
        // 旧版本可能在摘掉 driver 之后重新排队一条迟到的插话，使消息和开轮顺序不同。
        let already_rewound = store.is_rewound(sid, message_seq, true).await.map_err(store_error)?
            || store.is_rewound(sid, turn_seq, false).await.map_err(store_error)?;
        if already_rewound && store.latest_rewind_message(sid).await.map_err(store_error)?.as_deref() != Some(message) {
            return Ok(Err("already_rewound"));
        }
        let Some(mut resume) = st.row.resume_handle() else {
            return Ok(Err("no_rewind_point"));
        };
        let Some((agent_session_id, position)) = store.rewind_point(sid, message).await.map_err(store_error)? else {
            return Ok(Err("no_rewind_point"));
        };
        if resume.agent_session_id != agent_session_id && !already_rewound {
            return Ok(Err("no_rewind_point"));
        }
        resume.agent_session_id = agent_session_id;
        Ok(Ok(RewindTarget { message_seq, turn_seq, resume, position, already_rewound }))
    }

    fn rewind_directory(&self, st: &St) -> RpcResult<PathBuf> {
        let cwd = if let Some(project) = &st.row.project {
            let (dir, _) = self.resolve_session_cwd(project, st.row.project_loc.as_deref())?;
            match st.wt_row() {
                Some(wt) => {
                    if !matches!(wt.state, WorktreeState::Active | WorktreeState::Kept)
                        || self.worktree_changed_since(st, &dir).is_some()
                    {
                        return Err(reason_error(
                            ErrorCode::Invalid,
                            "work_directory_unavailable",
                            "the worktree is unavailable",
                        ));
                    }
                    dir.join(&wt.rel_path)
                }
                None => dir,
            }
        } else {
            self.d.workspace.scratch_path(&st.row.id)?
        };
        self.d.workspace.check_location(&cwd)?;
        if !cwd.is_dir() {
            return Err(reason_error(
                ErrorCode::Invalid,
                "work_directory_unavailable",
                "the session working directory is unavailable",
            ));
        }
        Ok(cwd)
    }

    pub(crate) async fn rewind_check(&self, p: SessionRewindCheckParams) -> RpcResult<SessionRewindCheckResult> {
        let session = self.get(&p.session_id)?;
        let st = session.st.lock().await;
        self.flow_guard(&st, super::FlowSessionOp::Rewind, None).await?;
        let target = self.rewind_target(&st, &p.message_id).await?;
        let info = self.d.agents.info(&st.row.agent);
        let adapter = self.d.agents.adapter(&st.row.agent);
        let cfg = self.d.config.get();
        let config = cfg.adapter_config(&st.row.agent).cloned().unwrap_or_default();
        let disabled = adapter.as_ref().and_then(|a| a.rewind_files_disabled(&st.row.settings, &config));
        let usable_directory = target.is_ok() && self.rewind_directory(&st).is_ok();
        let scope = |files: bool| {
            let supported = info.as_ref().is_some_and(|info| {
                if files {
                    info.capabilities.rewind_files
                } else {
                    info.capabilities.rewind
                }
            });
            let reason = match &target {
                Err("busy") => Some("busy"),
                _ if !supported || adapter.is_none() => Some("unsupported"),
                _ if files && disabled.is_some() => disabled,
                Err(reason) => Some(*reason),
                Ok(target) if target.already_rewound && !files => Some("already_rewound"),
                Ok(_) if info.as_ref().is_none_or(|info| info.status != AgentStatus::Ready) => {
                    Some("agent_unavailable")
                }
                Ok(target) => adapter
                    .as_ref()
                    .and_then(|a| a.rewind_unavailable(&target.position, files))
                    .or_else(|| (!usable_directory).then_some("work_directory_unavailable")),
            };
            availability(reason)
        };
        Ok(SessionRewindCheckResult {
            target: availability(target.as_ref().err().copied()),
            conversation: scope(false),
            files: scope(true),
        })
    }

    pub(crate) async fn rewind(
        self: &Arc<Self>,
        caller: &Caller,
        p: &SessionRewindParams,
    ) -> RpcResult<SessionRewindResult> {
        if p.scope == RewindScope::Unknown {
            return Err(reason_error(ErrorCode::Invalid, "unknown_scope", "unknown rewind scope"));
        }
        let session = self.get(&p.session_id)?;
        let (guard, adapter, req, target, closing, worktree) = {
            let mut st = session.st.lock().await;
            if st.deleted {
                return Err(err(ErrorCode::NotFound, "session was deleted"));
            }
            self.flow_guard(&st, super::FlowSessionOp::Rewind, None).await?;
            st.scratch_cleanup_idle()?;
            if busy(&st) {
                return Err(reason_error(ErrorCode::Busy, "busy", "the session is busy"));
            }
            let agent = &st.row.agent;
            let adapter =
                self.d.agents.adapter(agent).ok_or_else(|| err(ErrorCode::AgentUnavailable, "agent is unavailable"))?;
            let info =
                self.d.agents.info(agent).ok_or_else(|| err(ErrorCode::AgentUnavailable, "agent is unavailable"))?;
            if (p.scope.conversation() && !info.capabilities.rewind)
                || (p.scope.files() && !info.capabilities.rewind_files)
            {
                return Err(reason_error(
                    ErrorCode::Unsupported,
                    "unsupported",
                    "the agent does not support the requested rewind scope",
                ));
            }
            let target = self.rewind_target(&st, &p.message_id).await?.map_err(|reason| {
                reason_error(ErrorCode::Invalid, reason, "this message cannot be used as a rewind target")
            })?;
            if p.scope.conversation() && target.already_rewound {
                return Err(reason_error(
                    ErrorCode::Invalid,
                    "already_rewound",
                    "this message has already been rewound",
                ));
            }
            let cfg = self.d.config.get();
            let config = cfg.adapter_config(agent).cloned().unwrap_or_default();
            if p.scope.files() {
                if let Some(reason) = adapter.rewind_files_disabled(&st.row.settings, &config) {
                    return Err(reason_error(
                        ErrorCode::Unsupported,
                        reason,
                        "file checkpoints are disabled for this session",
                    ));
                }
            }
            for (requested, files) in [(p.scope.conversation(), false), (p.scope.files(), true)] {
                if requested {
                    if let Some(reason) = adapter.rewind_unavailable(&target.position, files) {
                        let code =
                            if reason == "no_rewind_point" { ErrorCode::Invalid } else { ErrorCode::Unsupported };
                        return Err(reason_error(code, reason, "the agent cannot rewind to this checkpoint"));
                    }
                }
            }
            if info.status != AgentStatus::Ready {
                return Err(unavailable(&info.status, agent));
            }
            self.recheck_settings(&st)?;
            let cwd = self.rewind_directory(&st)?;
            let req = SpawnRequest {
                workspace: None,
                session_id: p.session_id.clone(),
                cwd,
                settings: st.row.settings.clone(),
                env: self.d.env.for_session(&cfg, agent, Some(&p.session_id), &st.row.settings.env),
                config,
                resume: Some(target.resume.clone()),
                fork_from: None,
                allow_account_switch: false,
                agent_info: info,
            };
            // 和复制 scratch 互斥的操作也必须等文件恢复结束。worktree 操作另看 wt_busy。
            let guard = st
                .scratch_copy
                .clone()
                .try_lock_owned()
                .map_err(|_| reason_error(ErrorCode::Busy, "busy", "the session is busy"))?;
            if st.try_claim_wt(WtBusy::Rewinding).is_err() {
                return Err(reason_error(ErrorCode::Busy, "busy", "the session is busy"));
            }
            if let Some(driver) = self.detach_driver(&mut st).await {
                self.retire(&mut st, driver);
            }
            (guard, adapter, req, target, st.closing.clone(), st.wt.is_some())
        };

        if let Some(closing) = closing {
            closing.await;
        }
        {
            let mut st = session.st.lock().await;
            if self.rewind_directory(&st).as_ref().ok() != Some(&req.cwd) {
                st.closing = None;
                st.release_wt(WtBusy::Rewinding);
                return Err(reason_error(
                    ErrorCode::Invalid,
                    "work_directory_unavailable",
                    "the session working directory changed during rewind",
                ));
            }
        }
        let file_result =
            if p.scope.files() { adapter.rewind_files(req.clone(), &target.position).await } else { Ok(()) };
        let files_restored = p.scope.files() && file_result.is_ok();
        let refresh = worktree && (files_restored || file_result.as_ref().is_err_and(|e| e.partial));
        let conversation = if file_result.is_ok() && p.scope.conversation() {
            adapter.rewind_conversation(req.clone(), &target.position).await.map(Some)
        } else {
            Ok(None)
        };
        if refresh {
            self.d.worktrees.status_in(&req.cwd).await;
        }
        let result = {
            let mut st = session.st.lock().await;
            st.closing = None;
            st.release_wt(WtBusy::Rewinding);
            st.needs_restart = false;
            match (file_result, conversation) {
                (Err(error), _) => Err(self.file_rewind_failure(&mut st, error, &req.env).await),
                (Ok(()), Ok(conversation)) => self.append_rewind(&mut st, p, &target, conversation).await,
                (Ok(()), Err(error)) => {
                    let mut error = match error {
                        AdapterError::RewindUnavailable(reason) => reason_error(
                            ErrorCode::Unsupported,
                            reason,
                            "the agent cannot rewind this native conversation",
                        ),
                        error => {
                            reason_error(ErrorCode::AgentUnavailable, "conversation_rewind_failed", error.to_string())
                        }
                    };
                    if files_restored {
                        let files = SessionRewindParams { scope: RewindScope::Files, ..p.clone() };
                        match self.append_rewind(&mut st, &files, &target, None).await {
                            Ok(restored) => {
                                if let Some(data) = &mut error.data {
                                    data.rewind_result = Some(restored);
                                }
                            }
                            Err(store_error) => error = store_error,
                        }
                    }
                    Err(error)
                }
            }
            .inspect_err(|error| {
                if refresh && files_restored && error.data.as_ref().is_none_or(|data| data.rewind_result.is_none()) {
                    self.push_changed(self.changed_payload(&st), true);
                }
            })
        };
        drop(guard);
        if result.is_ok() || result.as_ref().is_err_and(|e| e.data.as_ref().is_some_and(|d| d.rewind_result.is_some()))
        {
            let ctx = self.twin_ctx.read().unwrap().upgrade();
            if let Some(ctx) = ctx {
                if let Err(error) = crate::twin::taken_over(&ctx, caller, &p.session_id).await {
                    tracing::warn!(session = %p.session_id, code = ?error.stable_code(), "failed to record takeover after rewind");
                }
            }
        }
        result
    }

    async fn append_rewind(
        self: &Arc<Self>,
        st: &mut St,
        p: &SessionRewindParams,
        target: &RewindTarget,
        conversation: Option<ConversationRewind>,
    ) -> RpcResult<SessionRewindResult> {
        let mut row = st.row.clone();
        if let Some(ConversationRewind { resume, deferred }) = conversation {
            if deferred {
                row.pending_rewind = Some(resume);
            } else {
                row.pending_rewind = None;
                row.agent_session_id = Some(resume.agent_session_id);
                row.launch_args = resume.launch_args;
            }
        }
        row.last_seq += 1;
        row.updated_ms = now_ms();
        let message_count =
            self.d.store.rewind_message_count(&row.id, target.message_seq).await.map_err(store_error)?;
        let event = SessionEvent {
            session_id: row.id.clone(),
            seq: row.last_seq,
            ts_ms: row.updated_ms,
            turn_id: None,
            event: Event::Rewind {
                message_id: p.message_id.clone(),
                to_seq: target.message_seq,
                turn_seq: Some(target.turn_seq),
                scope: p.scope,
                message_count,
            },
        };
        self.d.store.commit_rewind(&row, &event).await.map_err(store_error)?;
        st.row = row;
        // 回退之前记下的 `agent_input` 可能已经不在用户看到的历史里：下次拉起时重新记
        st.agent_input_seen.clear();
        self.d.clients.rewind_to_watchers(&event);
        self.push_changed(self.changed_payload(st), true);
        Ok(SessionRewindResult {
            seq: event.seq,
            to_seq: target.message_seq,
            conversation: p.scope.conversation(),
            files: p.scope.files(),
        })
    }

    async fn file_rewind_failure(
        self: &Arc<Self>,
        st: &mut St,
        failure: FileRewindError,
        env: &HashMap<String, String>,
    ) -> RpcError {
        let mut message = failure.message;
        for (key, value) in env {
            if value.len() >= 4 && ["KEY", "TOKEN", "SECRET", "PASSWORD"].iter().any(|word| key.contains(word)) {
                message = message.replace(value, "[redacted]");
            }
        }
        if let Some(clipped) = limits::truncate_middle(&message, 4096, 3072, 1024) {
            message = clipped;
        }
        if failure.partial {
            self.emit(
                st,
                Event::Notice {
                    code: "file_rewind_incomplete".into(),
                    level: NoticeLevel::Warning,
                    message: format!(
                        "File restore did not complete. The working directory may be partially restored.\n{message}"
                    ),
                    model_from: None,
                    model_to: None,
                    resets_at_ms: None,
                },
            )
            .await;
            self.persist(st).await;
            self.push_changed(self.changed_payload(st), true);
        }
        let mut error = reason_error(ErrorCode::AgentUnavailable, failure.reason, message);
        if let Some(data) = &mut error.data {
            data.partial = Some(failure.partial);
        }
        error
    }
}
