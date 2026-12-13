//! 发现本项目的 agent 原生会话，接管或记下待分叉来源。

use std::future::Future;

use anycon_agent_api::{Adapter, NativeSessionListRequest};
use anycon_protocol::{SessionImportListParams, SessionImportListResult, SessionImportParams, SessionImportSource};
use tokio::sync::OwnedSemaphorePermit;
use tokio::time::Instant as AsyncInstant;

use super::*;

const PAGE_LIMIT: u32 = 100;
pub(super) const QUERY_CONCURRENCY: usize = 3;
const PAGE_TIMEOUT: Duration = Duration::from_secs(8);
const VERIFY_TIMEOUT: Duration = Duration::from_secs(15);
const QUERY_CLEANUP_GRACE: Duration = Duration::from_secs(5);
const MAX_CURSOR_BYTES: usize = 4096;

pub(crate) struct NativeQuery {
    permit: OwnedSemaphorePermit,
    deadline: AsyncInstant,
}

impl NativeQuery {
    async fn run<T: Send + 'static, F: Future<Output = anycon_agent_api::Result<T>> + Send>(
        self,
        mut req: NativeSessionListRequest,
        call: impl FnOnce(NativeSessionListRequest) -> F + Send + 'static,
    ) -> RpcResult<T> {
        req.timeout = self.deadline.saturating_duration_since(AsyncInstant::now());
        if req.timeout.is_zero() {
            return Err(query_busy());
        }
        let NativeQuery { permit, deadline } = self;
        // daemon 请求可以先超时，adapter 的收尾仍占用名额，直到 adapter 返回。
        let task = tokio::spawn(async move {
            let _permit = permit;
            call(req).await
        });
        tokio::time::timeout_at(deadline + QUERY_CLEANUP_GRACE, task)
            .await
            .map_err(|_| err(ErrorCode::AgentUnavailable, "native session query timed out"))?
            .map_err(|_| err(ErrorCode::AgentUnavailable, "native session query failed"))?
            .map_err(adapter_error)
    }
}

fn query_busy() -> RpcError {
    err(ErrorCode::Busy, "all native session query slots are in use")
}

impl Sessions {
    pub(crate) async fn admit_native_query(&self, verify: bool) -> RpcResult<NativeQuery> {
        let deadline = AsyncInstant::now() + if verify { VERIFY_TIMEOUT } else { PAGE_TIMEOUT };
        let permit = tokio::time::timeout_at(deadline, self.native_queries.clone().acquire_owned())
            .await
            .map_err(|_| query_busy())?
            .map_err(|_| query_busy())?;
        Ok(NativeQuery { permit, deadline })
    }

    pub(crate) async fn import_list(
        &self,
        p: SessionImportListParams,
        query: NativeQuery,
    ) -> RpcResult<SessionImportListResult> {
        let (adapter, mut req, loc) = self.native_context(&p.project, &p.agent)?;
        req.cursor = p.cursor;
        if req.cursor.as_ref().is_some_and(|c| c.len() > MAX_CURSOR_BYTES || c.is_empty()) {
            return Err(err(ErrorCode::Invalid, "invalid native session list cursor"));
        }
        req.limit = p.limit.unwrap_or(30).clamp(1, PAGE_LIMIT);
        let mut result =
            query.run(req.clone(), move |req| async move { adapter.list_native_sessions(req).await }).await?;
        self.recheck_native_project(&p.project, &req.cwd, &loc)?;
        let owners = self
            .d
            .store
            .native_session_owners(&p.agent, &result.sessions)
            .await
            .map_err(|e| err(ErrorCode::Internal, format!("cannot check native session ownership: {e}")))?;
        for session in &mut result.sessions {
            session.imported_session_id = owners.get(&session.agent_session_id).cloned();
        }
        Ok(result)
    }

    pub(crate) async fn import_native(
        self: &Arc<Self>,
        p: SessionImportParams,
        query: NativeQuery,
    ) -> RpcResult<SessionSummary> {
        let (adapter, req, loc) = self.native_context(&p.project, &p.agent)?;
        if p.copy && !req.agent_info.capabilities.fork {
            return Err(err(ErrorCode::Unsupported, format!("agent {} cannot fork native sessions", p.agent)));
        }
        let handle = adapter.native_resume_handle(&p.agent_session_id).map_err(adapter_error)?;
        let id = p.agent_session_id.clone();
        let found =
            query.run(req.clone(), move |req| async move { adapter.has_native_session(req, &id).await }).await?;
        if !found {
            return Err(err(ErrorCode::NotFound, "native session was not found in this project"));
        }
        let _namespace = self.d.workspace.lock_namespace().await;
        self.recheck_native_project(&p.project, &req.cwd, &loc)?;
        // 列表查询期间配置可能重载。确认找到的 id 仍属于将用于续接的 agent 环境。
        let (_, current, _) = self.native_context(&p.project, &p.agent)?;
        if current.config != req.config || current.env != req.env || current.agent_info.path != req.agent_info.path {
            return Err(err(ErrorCode::Busy, "the agent configuration changed; try again"));
        }
        if p.copy && !current.agent_info.capabilities.fork {
            return Err(err(ErrorCode::Unsupported, format!("agent {} cannot fork native sessions", p.agent)));
        }
        let settings = self.d.agents.apply_defaults(&p.agent, &current.agent_info, p.settings.unwrap_or_default());
        self.d.agents.validate_settings(&p.agent, &current.agent_info, &settings)?;
        // 接管要把设置应用到已存在的对话，受 agent 的已有会话设置约束。
        if !p.copy {
            self.d.agents.validate_settings_change(&p.agent, &SessionSettings::default(), &settings)?;
        }

        let now = now_ms();
        let (resume, pending_fork) = if p.copy { (None, Some(handle)) } else { (Some(handle), None) };
        let row = SessionRow {
            id: new_session_id(),
            project: Some(self.d.workspace.canonical_project_name(&p.project)),
            project_loc: Some(loc),
            agent: p.agent,
            title: String::new(),
            title_locked: false,
            status: SessionStatus::Idle,
            archived: false,
            follow_up: false,
            read_seq: 0,
            settings,
            agent_session_id: resume.as_ref().map(|r| r.agent_session_id.clone()),
            launch_args: resume.map_or(serde_json::Value::Null, |r| r.launch_args),
            created_ms: now,
            updated_ms: now,
            last_seq: 0,
            next_turn_id: 1,
            usage: UsageTotals::default(),
            preview: None,
            worktree_id: None,
            todo_id: None,
            forked_from: None,
            origin_session: None,
            imported_from: Some(SessionImportSource { agent_session_id: p.agent_session_id, copy: p.copy, at_ms: now }),
            pending_fork,
            pending_rewind: None,
            fork_source_reused: false,
            flow_run: None,
        };
        if let Some(owner) = self
            .d
            .store
            .insert_native_session(&row)
            .await
            .map_err(|e| err(ErrorCode::Internal, format!("cannot record the session: {e}")))?
        {
            let mut error = err(ErrorCode::Invalid, format!("native session is already in use by {owner}"));
            if let Some(data) = error.data.as_mut() {
                data.reason = Some("already_imported".into());
                data.session_id = Some(owner);
            }
            return Err(error);
        }

        let id = row.id.clone();
        let mut st = St::new(row);
        st.idle_since = Some(Instant::now());
        let summary = self.summary(&st);
        let changed = self.changed_payload(&st);
        let sess = Arc::new(Session { id: id.clone(), st: AsyncMutex::new(st) });
        self.map.write().unwrap().insert(id, sess);
        self.push_changed(changed, true);
        Ok(summary)
    }

    fn native_context(
        &self,
        project: &str,
        agent: &str,
    ) -> RpcResult<(Arc<dyn Adapter>, NativeSessionListRequest, String)> {
        let cwd = self.d.workspace.project_path(project)?;
        let loc = self.d.workspace.project_loc(project)?;
        let info = self.d.agents.info(agent).ok_or_else(|| err(ErrorCode::AgentUnavailable, "unknown agent"))?;
        if info.status != AgentStatus::Ready {
            return Err(unavailable(&info.status, agent));
        }
        if !info.capabilities.import || !info.capabilities.resume {
            return Err(err(ErrorCode::Unsupported, format!("agent {agent} does not support native session import")));
        }
        let adapter =
            self.d.agents.adapter(agent).ok_or_else(|| err(ErrorCode::AgentUnavailable, "unknown adapter"))?;
        let cfg = self.d.config.get();
        let config = cfg
            .adapter_config(agent)
            .filter(|config| config.enabled)
            .cloned()
            .ok_or_else(|| unavailable(&AgentStatus::Disabled, agent))?;
        let env = self.d.env.for_session(&cfg, agent, None, &Default::default());
        Ok((
            adapter,
            NativeSessionListRequest {
                cwd,
                cursor: None,
                limit: PAGE_LIMIT,
                env,
                config,
                agent_info: info,
                timeout: PAGE_TIMEOUT,
            },
            loc,
        ))
    }

    fn recheck_native_project(&self, project: &str, cwd: &std::path::Path, loc: &str) -> RpcResult<()> {
        let (current_cwd, _) = self.resolve_session_cwd(project, Some(loc))?;
        if current_cwd != cwd || self.d.workspace.project_loc(project)? != loc {
            return Err(err(ErrorCode::NotFound, "the project directory changed while listing native sessions"));
        }
        Ok(())
    }
}

fn adapter_error(error: AdapterError) -> RpcError {
    match error {
        AdapterError::Unsupported(message) => err(ErrorCode::Unsupported, message),
        AdapterError::InvalidSettings { reason, .. } => err(ErrorCode::Invalid, reason),
        AdapterError::NativeSessionDirectorySymlink => {
            let mut e = err(ErrorCode::AgentUnavailable, error.to_string());
            if let Some(data) = &mut e.data {
                data.reason = Some("native_projects_symlink".into());
            }
            e
        }
        _ => err(ErrorCode::AgentUnavailable, "could not list the agent's native sessions"),
    }
}
