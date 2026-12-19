//! 分叉时保存源会话的历史边界、续接句柄和工作位置；每一轮结束时记下分叉点，供 `at_turn` 从那一轮分叉。

use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::path::Path;

use serde_json::Value;

use super::*;
use crate::fsopen::{self, OpenError};
use crate::workspace::{SCRATCH_FORK_DEPTH, SCRATCH_FORK_PREFIX};
use crate::worktree::{base_spec, InheritedWorktreeBase};

const SCRATCH_COPY_TIMEOUT: Duration = Duration::from_secs(10);
const SCRATCH_COPY_BYTES: u64 = 256 * 1024 * 1024;
const SCRATCH_COPY_ENTRIES: usize = 10_000;

pub(super) struct ForkSnapshot {
    pub source: SessionForkSource,
    /// 快照时源会话的 `last_seq`。复制 scratch 用它确认源目录在复制期间没变；`at_turn` 分叉时 `source.seq` 比它小。
    pub watermark: u64,
    pub resume: ResumeHandle,
    pub agent: String,
    pub project: Option<String>,
    pub project_loc: Option<String>,
    pub worktree: Option<InheritedWorktreeBase>,
    pub title: String,
    pub settings: SessionSettings,
}

pub(super) fn invalid(reason: &str, message: impl Into<String>) -> RpcError {
    let mut e = err(ErrorCode::Invalid, message);
    if let Some(d) = e.data.as_mut() {
        d.reason = Some(reason.into());
    }
    e
}

impl Sessions {
    /// 会话现在的分叉边界（`Adapter::fork_boundary`）。待分叉、待回退的会话还没有自己的原生边界。
    pub(super) fn fork_boundary(&self, st: &St) -> Option<Value> {
        if st.row.pending_fork.is_some() || st.row.pending_rewind.is_some() {
            return None;
        }
        let resume = st.row.resume_handle()?;
        self.d.agents.adapter(&st.row.agent)?.fork_boundary(&resume)
    }

    /// 一轮结束、`turn_done` 刚落库：边界比这一轮开始时变了，就把这一轮记成分叉点（§ 7.8）。没变的轮次（agent 没有回复、
    /// 拉起失败、待回退的位置没用上）不记：从那里分叉拿到的对话里没有这一轮。
    pub(super) async fn record_fork_point(&self, st: &St, turn_id: u64, before: Option<Value>) {
        let Some(after) = self.fork_boundary(st) else { return };
        if before.as_ref() == Some(&after) {
            return;
        }
        let Some(resume) = st.row.resume_handle() else { return };
        warn_err("record fork point", self.d.store.set_fork_point(&st.row.id, turn_id, st.row.last_seq, &resume).await);
    }

    /// 从哪里分叉：`(历史水位, 续接句柄)`，不能分叉时是原因（`session.fork_check` 和 `session.fork` 共用）。
    /// `at_turn` 缺省是源会话末尾；给了就是那一轮结束时记下的分叉点，那一轮已经被回退时不能用。
    async fn fork_source_at(
        &self,
        st: &St,
        at_turn: Option<u64>,
    ) -> RpcResult<Result<(u64, ResumeHandle), &'static str>> {
        if st.deleted {
            return Err(err(ErrorCode::NotFound, "session was deleted"));
        }
        if st.turn.is_some()
            || st.queued
            || !st.backlog.is_empty()
            || st.promoting
            || st.scratch_copy.try_lock().is_err()
            || st.wt_busy().is_some()
            || matches!(
                st.row.status,
                SessionStatus::Queued
                    | SessionStatus::Starting
                    | SessionStatus::Running
                    | SessionStatus::WaitingPermission
            )
        {
            return Ok(Err("busy"));
        }
        if self.d.agents.info(&st.row.agent).is_some_and(|i| !i.capabilities.fork) {
            return Ok(Err("unsupported"));
        }
        let Some(turn) = at_turn else {
            let resume = st
                .row
                .pending_rewind
                .clone()
                .or_else(|| st.row.resume_handle())
                .filter(|r| !r.agent_session_id.is_empty() && r.conversation_started());
            return Ok(resume.map(|r| (st.row.last_seq, r)).ok_or("no_agent_session"));
        };
        let store_error =
            |e: crate::store::StoreError| err(ErrorCode::Internal, format!("cannot read the fork point: {e}"));
        let Some((seq, resume)) = self.d.store.fork_point(&st.row.id, turn).await.map_err(store_error)? else {
            return Ok(Err("no_fork_point"));
        };
        if self.d.store.is_rewound(&st.row.id, seq, false).await.map_err(store_error)? {
            return Ok(Err("already_rewound"));
        }
        Ok(Ok((seq, resume)))
    }

    pub(crate) async fn fork_check(&self, p: SessionForkCheckParams) -> RpcResult<SessionForkCheckResult> {
        let sess = self.get(&p.session_id)?;
        let st = sess.st.lock().await;
        let reason = self.fork_source_at(&st, p.at_turn).await?.err();
        Ok(SessionForkCheckResult { available: reason.is_none(), reason: reason.map(str::to_owned) })
    }

    pub(super) async fn fork_snapshot(
        &self,
        id: &str,
        workspace: Option<&SessionWorkspace>,
        at_turn: Option<u64>,
    ) -> RpcResult<ForkSnapshot> {
        let sess = self.get(id)?;
        let st = sess.st.lock().await;
        st.scratch_cleanup_idle()?;
        let (seq, resume) = self.fork_source_at(&st, at_turn).await?.map_err(|reason| match reason {
            "busy" => invalid("busy", "the source session is busy"),
            "unsupported" => {
                err(ErrorCode::Unsupported, format!("agent {} does not support session.fork", st.row.agent))
            }
            "no_agent_session" => invalid(reason, "the source session has no agent conversation to fork"),
            "no_fork_point" => invalid(reason, "no fork point was recorded at the end of this turn"),
            "already_rewound" => invalid(reason, "this turn has been rewound"),
            _ => invalid(reason, "the session cannot be forked here"),
        })?;
        let inherit_base = match workspace {
            None => true,
            Some(SessionWorkspace::Worktree { base, .. }) => base.as_deref().is_none_or(str::is_empty),
            Some(SessionWorkspace::Local) => false,
        };
        let worktree = match (&st.row.project, st.wt_row()) {
            (Some(project), Some(wt)) if inherit_base => {
                // 读分支时仍持会话锁，同一个 send 不能跨过历史水位和分支快照。
                if !self.d.worktrees.available() {
                    return Err(err(ErrorCode::Unsupported, "git is not available on this node"));
                }
                let (dir, _) = self.resolve_session_cwd(project, st.row.project_loc.as_deref())?;
                let start_sha = self.d.worktrees.branch_tip(&dir, &wt.branch).await.ok_or_else(|| {
                    invalid(
                        "source_branch_missing",
                        format!(
                            "the source branch {:?} no longer names a commit; select a workspace explicitly",
                            wt.branch
                        ),
                    )
                })?;
                let base_sha =
                    self.d.worktrees.resolve_commit(&dir, &base_spec(&wt)).await.unwrap_or_else(|| wt.base_sha.clone());
                Some(InheritedWorktreeBase {
                    base: wt.base.clone(),
                    base_display: wt.base_display.clone(),
                    base_sha,
                    start_sha,
                })
            }
            _ => None,
        };
        Ok(ForkSnapshot {
            source: SessionForkSource { session_id: st.row.id.clone(), seq },
            watermark: st.row.last_seq,
            resume,
            agent: st.row.agent.clone(),
            project: st.row.project.clone(),
            project_loc: st.row.project_loc.clone(),
            worktree,
            title: st.row.title.clone(),
            settings: st.row.settings.clone(),
        })
    }

    pub(super) async fn copy_fork_scratch(&self, source: &str, watermark: u64, id: &str) -> RpcResult<()> {
        let sess = self.get(source)?;
        let mark = {
            let st = sess.st.lock().await;
            st.scratch_cleanup_idle()?;
            check_scratch_source(&st, watermark)?;
            st.scratch_copy.clone().try_lock_owned().map_err(|_| invalid("busy", "the source session is busy"))?
        };
        #[cfg(any(test, feature = "testing"))]
        {
            let pause = self.scratch_copy_pause.lock().unwrap().take();
            if let Some((reached, resume)) = pause {
                let _ = reached.send(());
                let _ = resume.await;
            }
        }
        let Some((from, to, location)) = self.d.workspace.scratch_fork_paths(source, id).await? else {
            let checked = {
                let st = sess.st.lock().await;
                check_scratch_source(&st, watermark)
            };
            if checked.is_err() {
                self.d.workspace.remove_scratch(id).await;
            }
            return checked;
        };
        self.d.workspace.check_location(&from)?;
        let copy_error =
            |e: io::Error| invalid("scratch_copy_failed", format!("cannot copy the source scratch directory: {e}"));
        let deadline = Instant::now() + SCRATCH_COPY_TIMEOUT;
        let copy_from = from.clone();
        let gate = self.d.workspace.disk_gate().clone();
        let task = tokio::task::spawn_blocking(move || {
            gate.check(&copy_from).map_err(io::Error::other)?;
            copy_scratch(&copy_from, deadline)
        });
        let tmp = tokio::time::timeout_at(deadline.into(), task)
            .await
            .map_err(|_| copy_error(io::Error::other("time limit exceeded")))?
            .map_err(|e| copy_error(io::Error::other(e)))?
            .map_err(copy_error)?;
        let published: RpcResult<()> = async {
            let st = sess.st.lock().await;
            check_scratch_source(&st, watermark)?;
            self.d.workspace.check_location(&from)?;
            let source = tmp.path().to_path_buf();
            self.d
                .workspace
                .disk_gate()
                .run(&location, move || fs::rename(source, to))
                .await
                .map_err(RpcError::from)?
                .map_err(copy_error)
        }
        .await;
        drop(mark);
        tokio::task::spawn_blocking(move || drop(tmp));
        published
    }
}

fn check_scratch_source(st: &St, seq: u64) -> RpcResult<()> {
    if st.deleted {
        return Err(err(ErrorCode::NotFound, "session was deleted"));
    }
    if st.row.last_seq != seq || st.row.project.is_some() || st.promoting {
        return Err(invalid("busy", "the source scratch session changed while being forked; try again"));
    }
    Ok(())
}

impl St {
    pub(super) fn scratch_cleanup_idle(&self) -> RpcResult<()> {
        if self.scratch_cleaning.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(err(
                ErrorCode::Busy,
                "the session's scratch directory is being cleaned up; try again in a moment",
            ));
        }
        Ok(())
    }

    pub(super) fn scratch_copy_idle(&self) -> RpcResult<()> {
        self.scratch_cleanup_idle()?;
        if self.wt_busy() == Some(WtBusy::Rewinding) {
            return Err(err(ErrorCode::Busy, "the session is rewinding"));
        }
        self.scratch_copy.try_lock().map(|_| ()).map_err(|_| {
            err(ErrorCode::Busy, "the session's scratch directory is being copied for a fork; try again in a moment")
        })
    }
}

struct CopyBudget {
    deadline: Instant,
    bytes: u64,
    entries: usize,
}

impl CopyBudget {
    fn check_deadline(&self) -> io::Result<()> {
        if Instant::now() >= self.deadline {
            return Err(io::Error::other("time limit exceeded"));
        }
        Ok(())
    }
}

fn copy_scratch(from: &Path, deadline: Instant) -> io::Result<tempfile::TempDir> {
    let mut budget = CopyBudget { deadline, bytes: SCRATCH_COPY_BYTES, entries: SCRATCH_COPY_ENTRIES };
    budget.check_deadline()?;
    let parent = from.parent().ok_or_else(|| io::Error::other("missing scratch root"))?;
    if !fs::symlink_metadata(parent)?.is_dir() {
        return Err(io::Error::other("the source is not a scratch directory"));
    }
    let tmp = tempfile::Builder::new().prefix(SCRATCH_FORK_PREFIX).tempdir_in(parent)?;
    match fs::symlink_metadata(from) {
        Ok(metadata) if metadata.is_dir() => copy_contents(from, from, tmp.path(), &mut budget, 0)?,
        // scratch 的保留期只删工作目录；原生会话仍然可以分叉。
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Ok(_) => return Err(io::Error::other("the source is not a scratch directory")),
        Err(e) => return Err(e),
    }
    Ok(tmp)
}

fn copy_contents(boundary: &Path, from: &Path, to: &Path, budget: &mut CopyBudget, depth: usize) -> io::Result<()> {
    budget.check_deadline()?;
    if depth > SCRATCH_FORK_DEPTH {
        return Err(io::Error::other("too many nested directories"));
    }
    let (real, names) = fsopen::list_dir_verified_at_most(from, boundary, budget.entries).map_err(copy_open_error)?;
    if real != from {
        return Err(io::Error::other("scratch directory changed during copy"));
    }
    budget.entries -= names.len();
    for name in names {
        budget.check_deadline()?;
        let src = from.join(&name);
        let dst = to.join(name);
        let kind = fs::symlink_metadata(&src)?.file_type();
        if kind.is_symlink() {
            copy_link(&src, &dst, kind)?;
        } else if kind.is_dir() {
            fs::create_dir(&dst)?;
            copy_contents(boundary, &src, &dst, budget, depth + 1)?;
        } else if kind.is_file() {
            copy_file(boundary, &src, &dst, budget)?;
        } else {
            return Err(io::Error::other("scratch contains a special file"));
        }
    }
    budget.check_deadline()
}

fn copy_open_error(error: OpenError) -> io::Error {
    match error {
        OpenError::Escaped | OpenError::WrongKind => io::Error::other("scratch path changed during copy"),
        OpenError::Io(error) => error,
    }
}

fn copy_file(boundary: &Path, src: &Path, dst: &Path, budget: &mut CopyBudget) -> io::Result<()> {
    let mut input = fsopen::open_file_in(src, boundary).map_err(copy_open_error)?;
    let metadata = input.metadata()?;
    if metadata.len() > budget.bytes {
        return Err(io::Error::other("size limit exceeded (256 MiB)"));
    }
    let mut output = OpenOptions::new().write(true).create_new(true).open(dst)?;
    let mut buf = [0; 64 * 1024];
    loop {
        budget.check_deadline()?;
        let n = input.read(&mut buf)?;
        if n == 0 {
            break;
        }
        budget.bytes =
            budget.bytes.checked_sub(n as u64).ok_or_else(|| io::Error::other("size limit exceeded (256 MiB)"))?;
        output.write_all(&buf[..n])?;
    }
    if let Some(mode) = crate::sys::mode_bits(&metadata) {
        crate::sys::set_mode_bits(dst, mode)?;
    }
    Ok(())
}

fn copy_link(src: &Path, dst: &Path, _kind: fs::FileType) -> io::Result<()> {
    let target = fs::read_link(src)?;
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, dst)
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::FileTypeExt;
        if _kind.is_symlink_dir() {
            std::os::windows::fs::symlink_dir(target, dst)
        } else {
            std::os::windows::fs::symlink_file(target, dst)
        }
    }
}
