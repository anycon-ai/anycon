//! 分叉时保存源会话的历史边界、续接句柄和工作位置。

use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::path::Path;

use super::*;
use crate::fsopen::{self, OpenError};
use crate::workspace::{SCRATCH_FORK_DEPTH, SCRATCH_FORK_PREFIX};
use crate::worktree::{base_spec, InheritedWorktreeBase};

const SCRATCH_COPY_TIMEOUT: Duration = Duration::from_secs(10);
const SCRATCH_COPY_BYTES: u64 = 256 * 1024 * 1024;
const SCRATCH_COPY_ENTRIES: usize = 10_000;

pub(super) struct ForkSnapshot {
    pub source: SessionForkSource,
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
    pub(super) async fn fork_snapshot(
        &self,
        id: &str,
        workspace: Option<&SessionWorkspace>,
    ) -> RpcResult<ForkSnapshot> {
        let sess = self.get(id)?;
        let st = sess.st.lock().await;
        if st.deleted {
            return Err(err(ErrorCode::NotFound, "session was deleted"));
        }
        if st.turn.is_some()
            || st.queued
            || !st.backlog.is_empty()
            || st.promoting
            || st.scratch_copy.try_lock().is_err()
            || st.wt_busy.is_some()
            || matches!(
                st.row.status,
                SessionStatus::Queued
                    | SessionStatus::Starting
                    | SessionStatus::Running
                    | SessionStatus::WaitingPermission
            )
        {
            return Err(invalid("busy", "the source session is busy"));
        }
        if self.d.agents.info(&st.row.agent).is_some_and(|i| !i.capabilities.fork) {
            return Err(err(ErrorCode::Unsupported, format!("agent {} does not support session.fork", st.row.agent)));
        }
        let resume = st
            .row
            .pending_rewind
            .clone()
            .or_else(|| st.row.resume_handle())
            .filter(|r| !r.agent_session_id.is_empty() && r.conversation_started())
            .ok_or_else(|| invalid("no_agent_session", "the source session has no agent conversation to fork"))?;
        let inherit_base = match workspace {
            None => true,
            Some(SessionWorkspace::Worktree { base, .. }) => base.as_deref().is_none_or(str::is_empty),
            Some(SessionWorkspace::Local) => false,
        };
        let worktree = match (&st.row.project, &st.wt) {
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
                    self.d.worktrees.resolve_commit(&dir, &base_spec(wt)).await.unwrap_or_else(|| wt.base_sha.clone());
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
            source: SessionForkSource { session_id: st.row.id.clone(), seq: st.row.last_seq },
            resume,
            agent: st.row.agent.clone(),
            project: st.row.project.clone(),
            project_loc: st.row.project_loc.clone(),
            worktree,
            title: st.row.title.clone(),
            settings: st.row.settings.clone(),
        })
    }

    pub(super) async fn copy_fork_scratch(&self, source: &SessionForkSource, id: &str) -> RpcResult<()> {
        let sess = self.get(&source.session_id)?;
        let mark = {
            let st = sess.st.lock().await;
            check_scratch_source(&st, source.seq)?;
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
        let from = self.d.workspace.scratch_path(&source.session_id);
        let to = self.d.workspace.scratch_path(id);
        let copy_error =
            |e: io::Error| invalid("scratch_copy_failed", format!("cannot copy the source scratch directory: {e}"));
        let deadline = Instant::now() + SCRATCH_COPY_TIMEOUT;
        let task = tokio::task::spawn_blocking(move || copy_scratch(&from, deadline));
        let tmp = tokio::time::timeout_at(deadline.into(), task)
            .await
            .map_err(|_| copy_error(io::Error::other("time limit exceeded")))?
            .map_err(|e| copy_error(io::Error::other(e)))?
            .map_err(copy_error)?;
        let published = {
            let st = sess.st.lock().await;
            check_scratch_source(&st, source.seq).and_then(|()| fs::rename(tmp.path(), to).map_err(copy_error))
        };
        drop(mark);
        if published.is_err() {
            let _ = tokio::task::spawn_blocking(move || drop(tmp)).await;
        }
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
    pub(super) fn scratch_copy_idle(&self) -> RpcResult<()> {
        if self.wt_busy == Some(WtBusy::Rewinding) {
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
