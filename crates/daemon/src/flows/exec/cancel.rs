//! 取消后的合并恢复与引用维护；捕获取消后的执行和工作区身份，清单锁释放后收进程、保存现场、恢复。

use super::*;
use crate::sessions::{RetireOutcome, RetireSkip};
use std::sync::atomic::Ordering;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::flows) enum Maintenance {
    Queued,
    Complete,
    Retry,
}

pub(in crate::flows) async fn queue(c: &Ctx, run: &FlowRun) -> Maintenance {
    let overrides = match c.store.flow_run_overrides(&run.id).await {
        Ok(Some(overrides)) => overrides,
        Ok(None) => return Maintenance::Complete,
        Err(_) => {
            tracing::warn!(run=%run.id,"cannot read cancelled flow maintenance state");
            return Maintenance::Retry;
        }
    };
    if overrides.cancel_complete {
        return Maintenance::Complete;
    }
    let state = c.flows.maintenance(&run.id);
    if state.cancel_queued.load(Ordering::SeqCst) {
        return Maintenance::Queued;
    }
    #[cfg(any(test, feature = "testing"))]
    c.flows.hooks.cancel_captures.fetch_add(1, Ordering::SeqCst);
    let mut merges = Vec::new();
    let handled = overrides.cancel_handled;
    let mut skipped = Vec::new();
    let snapshot = (
        c.store.flow_merges_for_cancel(&run.id).await,
        c.store.flow_lanes_pending(&run.id).await,
        c.store.flow_run_base(&run.id).await,
    );
    let captured = !matches!(&snapshot, (Err(_), _, _) | (_, Err(_), _) | (_, _, Err(_)));
    if !captured {
        tracing::warn!(run=%run.id,"cannot capture a cancelled merge");
        return Maintenance::Retry;
    }
    if let (Ok(execs), Ok(lanes), Ok(Some(base))) = snapshot {
        for lane in lanes.iter().filter(|l| {
            matches!(
                l.lane.status,
                anycon_protocol::FlowLaneStatus::Merging | anycon_protocol::FlowLaneStatus::Conflict
            )
        }) {
            let Some(exec) = execs.iter().rev().find(|e| e.merge.as_ref().is_some_and(|m| m.lane == lane.lane.no))
            else {
                continue;
            };
            if handled.contains(&exec.seq) {
                continue;
            }
            let id = match lane.lane.parent {
                Some(no) => lanes.iter().find(|l| l.lane.no == no).and_then(|l| l.worktree_id.as_ref()),
                None => base.worktree_id.as_ref(),
            };
            gate_point(c, "before_cancel_capture_worktree").await;
            let row = match id {
                Some(id) => match c.store.get_worktree(id).await {
                    Ok(row) => row,
                    Err(_) => {
                        tracing::warn!(run=%run.id,"cannot read a cancelled merge worktree");
                        return Maintenance::Retry;
                    }
                },
                None => None,
            };
            if let Some(row) = row.filter(|r| r.state != anycon_protocol::WorktreeState::Removed) {
                merges.push((exec.clone(), c.sessions.wt_cell(row)));
            } else {
                // 已移除的工作区不再恢复；启动补删引用也会经过这里。
                skipped.push(exec.seq);
            }
        }
    }
    if state.cancel_queued.swap(true, Ordering::SeqCst) {
        return Maintenance::Queued;
    }
    #[cfg(any(test, feature = "testing"))]
    c.flows.hooks.cancel_tasks.fetch_add(1, Ordering::SeqCst);
    let guard = c.flows.background_guard();
    let reaper = c.flows.maintenance_reaper(&run.id);
    #[cfg(any(test, feature = "testing"))]
    let gates = ["before_cancel_restore", "after_cancel_restore_git"]
        .map(|name| c.flows.hooks.gates.lock().unwrap_or_else(|e| e.into_inner()).remove(name));
    let (store, workspace, git, sessions, id, project) = (
        c.store.clone(),
        c.workspace.clone(),
        c.worktrees.git().clone(),
        c.sessions.clone(),
        run.id.clone(),
        run.project.clone(),
    );
    tokio::spawn(async move {
        let _guard = guard;
        // 包括删除清单项：调用方释放锁之后，运行行可能已经删除，但恢复所需身份已经捕获。
        let lock = store.todo_lock().lock().await;
        drop(lock);
        let mut completed = captured;
        for seq in skipped {
            completed &= record_handled(&store, &id, seq).await;
        }
        for (exec, cell) in merges {
            let row = cell.row();
            if row.state == anycon_protocol::WorktreeState::Removed
                || workspace.project_path(&row.project).ok().is_none_or(|d| !d.join(&row.rel_path).is_dir())
            {
                completed &= record_handled(&store, &id, exec.seq).await;
                continue;
            }
            let end = std::time::Instant::now() + std::time::Duration::from_secs(30);
            let mut retired = exec.session_id.is_none();
            if let Some(sid) = exec.session_id.as_deref() {
                while std::time::Instant::now() < end {
                    if !matches!(super::super::runs::run_owns_session_process(&store, sid, &id).await, Ok(true)) {
                        break;
                    }
                    match sessions.retire_agent(sid, true).await {
                        RetireOutcome::Retired
                        | RetireOutcome::Skipped(RetireSkip::NoProcess | RetireSkip::NoSession) => {
                            retired = true;
                            break;
                        }
                        RetireOutcome::Unconfirmed => break,
                        _ => tokio::time::sleep(std::time::Duration::from_millis(25)).await,
                    }
                }
            }
            if !retired {
                tracing::warn!(run=%id,seq=exec.seq,code="agent_busy","cannot restore a cancelled merge");
                completed &= record_handled(&store, &id, exec.seq).await;
                continue;
            }
            #[cfg(any(test, feature = "testing"))]
            wait_gate(gates[0].as_ref()).await;
            let claim = loop {
                if let Some(claim) = GitGuard::with_sessions(&sessions, &cell) {
                    break Some(claim);
                }
                // 人已取得工作区时放弃恢复；git 或旧进程排空中的短暂占用可以等。
                if cell.turn_owner().is_some() || std::time::Instant::now() >= end {
                    break None;
                }
                tokio::time::sleep(std::time::Duration::from_millis(25)).await;
            };
            let Some(_claim) = claim else {
                tracing::warn!(run=%id,seq=exec.seq,code="busy","cannot restore a cancelled merge");
                completed &= record_handled(&store, &id, exec.seq).await;
                continue;
            };
            let result = async {
                let dir = git::open(&workspace, &cell.row())?;
                let input = exec.input_sha.as_deref().unwrap_or("");
                git::check_merge_state(&git, &dir).await?;
                if git::head(&git, &dir).await? != input
                    || git::merge_in_progress(&git, &dir).await?
                    || git::is_dirty(&git, &dir).await?
                {
                    git::save_ref(&git, &dir, exec.seq, input).await?;
                    git::reset_to(&git, &dir, input).await?;
                }
                Ok::<_, git::RunGitError>(())
            }
            .await;
            if result.is_err() {
                tracing::warn!(run=%id,seq=exec.seq,code="git_state","cannot restore a cancelled merge");
            }
            #[cfg(any(test, feature = "testing"))]
            wait_gate(gates[1].as_ref()).await;
            drop(_claim);
            completed &= record_handled(&store, &id, exec.seq).await;
        }
        if let Ok(dir) = workspace.project_path(&project) {
            super::super::worktree::cleanup_run_refs(&state, &store, &git, &dir, &id).await;
        }
        if completed {
            let _lock = store.todo_lock().lock().await;
            if store.flow_cancel_complete(&id).await.is_err() {
                tracing::warn!(run=%id,code="store","cannot save completed cancellation maintenance");
            }
        }
        drop(state);
        drop(reaper);
    });
    Maintenance::Queued
}

async fn record_handled(store: &crate::store::Store, run: &str, seq: u64) -> bool {
    let _lock = store.todo_lock().lock().await;
    if store.flow_cancel_handled(run, seq).await.is_err() {
        tracing::warn!(run = %run, seq, code = "store", "cannot save cancelled merge recovery progress");
        false
    } else {
        true
    }
}

#[cfg(any(test, feature = "testing"))]
async fn wait_gate(gate: Option<&Arc<crate::flows::sched::AnnounceGate>>) {
    if let Some(gate) = gate {
        gate.entered.notify_one();
        tokio::time::timeout(std::time::Duration::from_secs(30), gate.release.notified())
            .await
            .expect("cancel recovery gate released");
    }
}
