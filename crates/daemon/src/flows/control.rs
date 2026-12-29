//! 人暂停、恢复、答复 gate 和接手会话，以及限额到点恢复（docs/spec/daemon.md § 30.8–§ 30.12）。
//! 清单锁排定运行写入的顺序；「经过」与状态一起写，提交之后才通知。

use anycon_protocol::*;
use serde_json::{json, Value};

use super::engine;
use super::exec::{self, Load, AGENT_EXIT_UNCONFIRMED};
use super::notice::{self, Wait};
use super::rpc::{forbidden_human, internal, invalid};
use super::run_store::{
    flow_exec_clear_reprompted_on, flow_exec_set_session_on, flow_gate_answer_on, flow_run_replace_pause_on,
    flow_run_resume_on, flow_run_set_status_on,
};
use super::runs::{check_run_id, run_not_found, today_dispatches};
use super::start::MAX_DISPATCHES_RANGE;
use crate::clients::Caller;
use crate::daemon::Ctx;
use crate::todo_dispatch::{actor_of, broadcast_event, event_append_on};

type Result<T> = std::result::Result<T, RpcError>;

/// `question` 形式的 `gate` 回答的上限（§ 30.9）；返工里人写的话用同一个上限。
pub(super) const ANSWER_MAX_BYTES: usize = 4096;

async fn get_run(c: &Ctx, id: &str) -> Result<FlowRun> {
    c.store.flow_run_get(id).await.map_err(internal)?.ok_or_else(run_not_found)
}

pub(crate) fn human(caller: &Caller) -> Result<()> {
    if caller.is_mcp() || caller.is_flow() || caller.is_twin() || caller.is_twin_device() {
        return Err(forbidden_human());
    }
    Ok(())
}

fn publish(c: &Ctx, run: &FlowRun, event: Option<TodoEvent>) {
    let mut current = run.clone();
    c.flows.fill_hold(&mut current);
    c.clients.broadcast(methods::FLOW_RUN_CHANGED, FlowRunChanged { run: current });
    if let Some(event) = event {
        broadcast_event(&c.clients, &run.todo_id, event);
    }
    c.sessions.todo_signal().mark_dirty(&run.todo_id);
    c.sessions.flow_signal().wake(&run.id);
    c.sessions.flow_signal().capacity_changed();
}

/// 人暂停正在进行的运行；会话里的 turn 照常跑完（§ 30.10）。
pub async fn run_pause(c: &Ctx, caller: &Caller, p: FlowRunIdParams) -> Result<FlowRun> {
    human(caller)?;
    check_run_id(&p.id)?;
    let _lock = c.store.todo_lock().lock().await;
    let run = get_run(c, &p.id).await?;
    let current = c
        .store
        .flow_exec_get(&run.id, run.last_seq)
        .await
        .map_err(internal)?
        .filter(|e| e.status == FlowExecStatus::Running);
    let pause = FlowPause {
        reason: FlowPauseReason::User,
        seq: current.as_ref().map(|e| e.seq),
        node: current.map(|e| e.node),
        resume_at_ms: None,
        detail: None,
    };
    let stopped = pause_locked(c, caller, run, pause, None).await?;
    stopped.ok_or_else(|| invalid("id", "not_running", "the flow run is not running"))
}

/// 人恢复暂停的运行（§ 30.10）。
pub async fn run_resume(c: &Ctx, caller: &Caller, p: FlowRunResumeParams) -> Result<FlowRun> {
    human(caller)?;
    check_run_id(&p.id)?;
    let _lock = c.store.todo_lock().lock().await;
    let run = get_run(c, &p.id).await?;
    if run.status == FlowRunStatus::Paused
        && run.pause.as_ref().is_some_and(|p| p.reason == FlowPauseReason::MergeConflict)
        && p.merge.as_ref().is_some_and(|m| matches!(m.action, FlowMergeAction::Resolved | FlowMergeAction::Drop))
    {
        let limits = resume_limits(run.limits, FlowPauseReason::MergeConflict, &p, c.judge.clock().now())?;
        if p.loop_decision.is_some() {
            return Err(invalid("loop", "unexpected", "this pause does not need a loop decision"));
        }
        drop(_lock);
        return exec::parallel::resume_manual(c, caller, &p, limits).await;
    }
    resume_locked(c, run, Some((&p, caller)))
        .await?
        .ok_or_else(|| invalid("id", "not_paused", "the flow run is not paused"))
}

/// 调度器的定时和人的写在同一把锁里排队。只恢复这次定时对应的限额或镜像拒绝暂停（§ 30.8、§ 30.16）。
pub(super) async fn resume_due(c: &Ctx, seen: &FlowRun) -> Result<bool> {
    let _lock = c.store.todo_lock().lock().await;
    let Some(run) = c.store.flow_run_get(&seen.id).await.map_err(internal)? else { return Ok(false) };
    if run.status != FlowRunStatus::Paused
        || run.pause != seen.pause
        || !run.pause.as_ref().and_then(|p| p.resume_at_ms).is_some_and(|at| at <= c.judge.clock().now())
    {
        return Ok(false);
    }
    for sid in c.store.flow_current_sessions(&run.id).await.map_err(internal)? {
        if c.sessions.flow_view(&sid).await.is_some_and(|v| v.takeover_pending) {
            return Ok(false);
        }
    }
    Ok(resume_locked(c, run, None).await?.is_some())
}

/// 镜像 agent 回来了（或者拒绝过的 agent 状态变了）：恢复因为它暂停着的运行（§ 30.16「自己恢复」）。只在运行仍停在登记的那一次暂停上、
/// `wait` 说的条件此刻还成立、这条执行自己恢复的次数（和限额共用的 `limit_hits`）没到上限时恢复；做的事同到点的自动恢复：
/// 操作者是运行自己，不记 `flow_resumed`，记审计。返回有没有恢复。
pub(super) async fn resume_agent_due(c: &Ctx, run_id: &str, wait: &super::sched::AgentWait) -> Result<bool> {
    let _lock = c.store.todo_lock().lock().await;
    let Some(run) = c.store.flow_run_get(run_id).await.map_err(internal)? else { return Ok(false) };
    if run.status != FlowRunStatus::Paused || run.pause.as_ref() != Some(&wait.pause) {
        return Ok(false);
    }
    if !wait.is_due(c.agents.info(&wait.agent).as_deref()) {
        return Ok(false);
    }
    if let Some(seq) = wait.pause.seq {
        let execs = c.store.flow_execs_all(run_id).await.map_err(internal)?;
        if execs.iter().any(|e| e.exec.seq == seq && e.limit_hits >= engine::AUTO_RESUME_MAX_HITS) {
            return Ok(false);
        }
    }
    // 人刚在这一步的会话里发了消息、接手的暂停还没写下：不往人正在用的会话里发东西（同到点的恢复）
    for sid in c.store.flow_current_sessions(&run.id).await.map_err(internal)? {
        if c.sessions.flow_view(&sid).await.is_some_and(|v| v.takeover_pending) {
            return Ok(false);
        }
    }
    Ok(resume_locked(c, run, None).await?.is_some())
}

/// 执行检查的节点回来了：恢复因为它不在线而暂停的运行（§ 30.22「C 不可用」）。条件同 [`resume_agent_due`]：
/// 运行仍停在登记的那一次暂停上、节点此刻在线、这条执行自己恢复的次数没到上限。
pub(super) async fn resume_node_due(c: &Ctx, run_id: &str, wait: &super::remote::NodeWait) -> Result<bool> {
    let _lock = c.store.todo_lock().lock().await;
    let Some(run) = c.store.flow_run_get(run_id).await.map_err(internal)? else { return Ok(false) };
    if run.status != FlowRunStatus::Paused || run.pause.as_ref() != Some(&wait.pause) {
        return Ok(false);
    }
    if !c.mirror_links.node_online(c, &wait.node) {
        return Ok(false);
    }
    if let Some(seq) = wait.pause.seq {
        let execs = c.store.flow_execs_all(run_id).await.map_err(internal)?;
        if execs.iter().any(|e| e.exec.seq == seq && e.limit_hits >= engine::AUTO_RESUME_MAX_HITS) {
            return Ok(false);
        }
    }
    // 别的车道有人接手：同到点的恢复
    for sid in c.store.flow_current_sessions(&run.id).await.map_err(internal)? {
        if c.sessions.flow_view(&sid).await.is_some_and(|v| v.takeover_pending) {
            return Ok(false);
        }
    }
    Ok(resume_locked(c, run, None).await?.is_some())
}

/// 调用方持清单锁。定时恢复没有人作操作者，所以不记 `flow_resumed`（§ 30.11）。
async fn resume_locked(
    c: &Ctx,
    mut run: FlowRun,
    request: Option<(&FlowRunResumeParams, &Caller)>,
) -> Result<Option<FlowRun>> {
    let Some(pause) = run.pause.as_ref().filter(|_| run.status == FlowRunStatus::Paused) else { return Ok(None) };
    let now = c.judge.clock().now();
    let reason = pause.reason;
    let mut limits = run.limits;
    let mut overrides = c.store.flow_run_overrides(&run.id).await.map_err(internal)?.ok_or_else(run_not_found)?;
    if let Some((p, _)) = request {
        limits = resume_limits(limits, reason, p, now)?;
        if reason == FlowPauseReason::Budget
            && today_dispatches(c).await? >= c.store.flow_config_get().await.map_err(internal)?.daily_dispatches
        {
            return Err(invalid("id", "budget", "the daily flow dispatch budget is still exhausted"));
        }
        // 放到别的节点上的检查，定义在那边：恢复时重新发，由那边说
        let remote = pause.node.as_deref().is_some_and(|node| run.checks.contains_key(node));
        if reason == FlowPauseReason::Check && pause.detail.as_deref() == Some("undefined") && !remote {
            let Load::Run(loaded) = exec::load(c, &run.id).await.map_err(internal)? else {
                return Err(run_not_found());
            };
            let step = pause.node.as_deref().and_then(|id| engine::find_node(&loaded.flow.body, id));
            let checks = super::checks::definitions(c, &run.project).await?;
            if !matches!(step, Some(FlowNode::Check { name, .. }) if checks.iter().any(|v| v.name == *name)) {
                return Err(invalid("id", "undefined", "the check is still undefined"));
            }
        }
        if reason == FlowPauseReason::Judge {
            if !super::judge::usable(c) {
                return Err(invalid("id", "not_configured", "flow judge is unavailable"));
            }
            if c.judge.used_today().await.map_err(internal)? >= c.judge.daily_calls() {
                return Err(invalid("id", "budget", "daily judge call budget exhausted"));
            }
        }
        let is_loop = matches!(reason, FlowPauseReason::LoopMax | FlowPauseReason::NoProgress);
        match (p.loop_decision, is_loop) {
            (None, true) => return Err(invalid("loop", "required", "a loop decision is required")),
            (Some(_), false) => return Err(invalid("loop", "unexpected", "this pause does not need a loop decision")),
            (Some(decision), true) => {
                let Load::Run(loaded) = exec::load(c, &run.id).await.map_err(internal)? else {
                    return Err(RpcError::new(ErrorCode::Internal, "the stored flow snapshot cannot be read"));
                };
                let (key, round) =
                    engine::paused_loop_in_lanes(&loaded.flow, &loaded.exec_list(), &overrides, pause, &loaded.lanes)
                        .ok_or_else(|| invalid("loop", "changed", "the paused loop could not be located"))?;
                let ov = overrides.loops.entry(key).or_default();
                match decision {
                    FlowLoopDecision::Again => {
                        if reason == FlowPauseReason::LoopMax {
                            ov.extra_rounds += 1;
                        }
                        ov.progress_ok_through_round = round;
                    }
                    FlowLoopDecision::Proceed => ov.proceed_at_round = Some(round),
                }
            }
            (None, false) => {}
        }
        check_resume_merge(reason, p.merge.as_ref())?;
        if let Some(merge) = &p.merge {
            if merge.action == FlowMergeAction::Agent {
                let Load::Run(l) = exec::load(c, &run.id).await.map_err(internal)? else { return Err(run_not_found()) };
                let e = pause
                    .seq
                    .and_then(|seq| l.execs.iter().find(|e| e.exec.seq == seq))
                    .ok_or_else(|| invalid("merge", "changed", "merge execution missing"))?;
                let m = e.exec.merge.as_ref().ok_or_else(|| invalid("merge", "changed", "merge execution missing"))?;
                let role = merge
                    .role
                    .as_deref()
                    .or_else(|| {
                        engine::find_node(&l.flow.body, &e.exec.node)
                            .and_then(engine::resolver)
                            .map(|r| r.role.as_str())
                    })
                    .ok_or_else(|| invalid("merge.role", "required", "a merge role is required"))?;
                if !run.roles.contains_key(role) {
                    return Err(invalid("merge.role", "unknown", "unknown merge role"));
                }
                let key = engine::merge_key(&e.exec.node, &e.exec.at, m.index);
                *overrides.extra_attempts.entry(key.clone()).or_default() += 1;
                overrides
                    .merges
                    .insert(key, engine::MergeOverride { role: Some(role.into()), action: Some(merge.action) });
            }
        }
        if reason == FlowPauseReason::GitState {
            if let Some(seq) = pause.seq {
                if let Some(exec) = c.store.flow_exec_get(&run.id, seq).await.map_err(internal)? {
                    if let Some(merge) = exec.merge.as_ref().filter(|_| {
                        exec.status == FlowExecStatus::Failed
                            && exec.error.as_ref().is_some_and(|e| e.code == "git_state")
                    }) {
                        *overrides
                            .extra_attempts
                            .entry(engine::merge_key(&exec.node, &exec.at, merge.index))
                            .or_default() += 1;
                    }
                }
            }
        }
        if matches!(reason, FlowPauseReason::Error | FlowPauseReason::BadOutput | FlowPauseReason::Check) {
            if let Some(seq) = pause.seq {
                if let Some(exec) = c.store.flow_exec_get(&run.id, seq).await.map_err(internal)? {
                    if exec.status == FlowExecStatus::Failed {
                        let key = exec.merge.as_ref().map_or_else(
                            || engine::pos_key(&exec.node, &exec.at),
                            |m| engine::merge_key(&exec.node, &exec.at, m.index),
                        );
                        *overrides.extra_attempts.entry(key).or_default() += 1;
                    }
                }
            }
        }
    }
    let sid = c.store.flow_current_session(&run.id).await.map_err(internal)?;
    // 检查命令没有会话，也可能在收尾复核目录时暂停。只重查这一条执行。
    let current_seq = pause.seq.unwrap_or(run.last_seq);
    let recheck = reason == FlowPauseReason::Worktree && pause.seq.is_some();
    if sid.is_some() || recheck {
        let closeout = overrides.closeout_mut(current_seq);
        closeout.recheck_worktree |= reason == FlowPauseReason::Worktree;
    }
    if let (Some(sid), Some(closeout)) = (&sid, overrides.closeouts.get_mut(&current_seq)) {
        let turns = c.store.session_turns_desc(sid, 1).await.map_err(internal)?;
        let ended = match turns.first() {
            Some(t) => t.ended_ms.map(|_| t.turn_id),
            None => Some(0),
        };
        if request.is_some() {
            closeout.cancelled_at = ended;
        }
        if reason == FlowPauseReason::Stuck {
            closeout.skip_background_at = ended;
        }
        if matches!(reason, FlowPauseReason::UsageLimit | FlowPauseReason::AgentUnavailable) {
            // 限额发续做的消息，agent 不可用发「任务再发一遍」的消息；两者都是在收尾里看到这个轮次之后发
            closeout.continue_at = ended;
            if reason == FlowPauseReason::AgentUnavailable {
                // 下面清掉「已经补要过」：再补要时换一代 id（§ 30.16）
                closeout.reask_gen += 1;
            }
        } else if reason == FlowPauseReason::TakenOver {
            closeout.continue_at = None;
        }
    }

    let write = async {
        let mut tx = c.store.pool().begin().await.map_err(internal)?;
        if !flow_run_resume_on(&mut tx, &run.id, &limits, &overrides).await.map_err(internal)? {
            return Ok(None);
        }
        // agent 不可用之后恢复：被打断的那一轮之后输出不合格，照常能再补要一次（§ 30.16）
        if let (FlowPauseReason::AgentUnavailable, Some(seq)) = (reason, pause.seq) {
            flow_exec_clear_reprompted_on(&mut tx, &run.id, seq).await.map_err(internal)?;
        }
        let event = match request {
            Some((_, caller)) => Some(
                event_append_on(
                    &mut tx,
                    &run.todo_id,
                    now,
                    TodoEventData::FlowResumed { run_id: run.id.clone(), by: actor_of(caller) },
                )
                .await
                .map_err(internal)?,
            ),
            None => None,
        };
        tx.commit().await.map_err(internal)?;
        Ok::<_, RpcError>(Some(event))
    };
    let event = match sid.as_deref() {
        Some(sid) if pause.detail.as_deref() == Some(AGENT_EXIT_UNCONFIRMED) => {
            c.sessions.with_flow_exit_confirmation(sid, write).await?
        }
        _ => write.await?,
    };
    let Some(event) = event else { return Ok(None) };
    // 恢复的是一条远程检查：节点还不在就马上报，不先等它
    if let Some(seq) = pause.seq.filter(|_| pause.node.as_deref().is_some_and(|node| run.checks.contains_key(node))) {
        c.flows.remote.probe_next(&run.id, seq);
    }
    if reason == FlowPauseReason::Stuck {
        if let Some(seq) = pause.seq {
            c.flows.reset_stuck_clock(&run.id, seq, now);
        }
    }
    run.status = FlowRunStatus::Running;
    run.pause = None;
    run.limits = limits;
    publish(c, &run, event);
    let automatic = Caller::flow(&run.id);
    let caller = request.map_or(&automatic, |(_, caller)| caller);
    c.audit.record_at(caller, "flow.resume", Some(&run.id), json!({ "reason": reason.as_str() }), now).await;
    Ok(Some(run))
}

/// 和 loop 一样，在限额等校验完成后检查恢复动作。
fn check_resume_merge(reason: FlowPauseReason, merge: Option<&FlowResumeMerge>) -> Result<()> {
    match (reason == FlowPauseReason::MergeConflict, merge) {
        (true, None) => Err(invalid("merge", "required", "a merge decision is required")),
        (false, Some(_)) => Err(invalid("merge", "unexpected", "this pause does not need a merge decision")),
        _ => Ok(()),
    }
}

fn resume_limits(old: FlowLimits, reason: FlowPauseReason, p: &FlowRunResumeParams, now: u64) -> Result<FlowLimits> {
    let proposed = p.limits.unwrap_or_default();
    let clear = p.clear.contains(&FlowClearLimit::DeadlineMs);
    if proposed.max_dispatches.is_some_and(|n| !MAX_DISPATCHES_RANGE.contains(&n)) {
        return Err(invalid("limits.max_dispatches", "range", "limits.max_dispatches must be 1-10000"));
    }
    if reason == FlowPauseReason::Limit && proposed.max_dispatches.is_none_or(|n| n <= old.max_dispatches) {
        return Err(invalid("limits.max_dispatches", "required", "a higher dispatch limit is required"));
    }
    if !clear && proposed.deadline_ms.is_some_and(|at| at <= now) {
        return Err(invalid("limits.deadline_ms", "past", "limits.deadline_ms must be in the future"));
    }
    if reason == FlowPauseReason::Deadline && !clear && proposed.deadline_ms.is_none() {
        return Err(invalid("limits.deadline_ms", "required", "set a future deadline or clear it"));
    }
    Ok(FlowLimits {
        max_dispatches: proposed.max_dispatches.unwrap_or(old.max_dispatches),
        deadline_ms: if clear { None } else { proposed.deadline_ms.or(old.deadline_ms) },
    })
}

fn not_waiting() -> RpcError {
    invalid("seq", "not_waiting", "the flow run is not waiting on that gate")
}

/// 放行 gate，或者停止运行（§ 30.9）。答复与执行、运行和「经过」一起提交。
pub async fn gate_answer(c: &Ctx, caller: &Caller, p: FlowGateAnswerParams) -> Result<FlowRun> {
    human(caller)?;
    crate::todos::check_id(&p.run_id)
        .map_err(|_| invalid("run_id", "format", "run_id must be a lowercase hyphenated UUID"))?;
    let _lock = c.store.todo_lock().lock().await;
    let detail = c.store.flow_run_detail(&p.run_id).await.map_err(internal)?.ok_or_else(run_not_found)?;
    let mut run = detail.run;
    let gate =
        run.gate.as_ref().filter(|g| run.status == FlowRunStatus::Waiting && g.seq == p.seq).ok_or_else(not_waiting)?;
    let stop = p.decision == FlowGateDecision::Stop;
    let outputs = if stop {
        None
    } else {
        // 只需要快照里的声明，不在清单锁里加载所有执行的输出和报告。
        let (_, _, body) = super::store::decode_definition(&detail.definition)
            .ok_or_else(|| RpcError::new(ErrorCode::Internal, "the stored flow snapshot cannot be read"))?;
        gate_outputs(&p, &body, &gate.node)?
    };
    let by = actor_of(caller);
    let now = c.judge.clock().now();
    let status = if stop { FlowRunStatus::Cancelled } else { FlowRunStatus::Running };
    let finished = stop.then_some(now);
    let mut tx = c.store.pool().begin().await.map_err(internal)?;
    if !flow_run_set_status_on(&mut tx, &run.id, FlowRunStatus::Waiting, status, None, finished)
        .await
        .map_err(internal)?
        || !flow_gate_answer_on(&mut tx, &run.id, p.seq, &by, outputs.as_ref(), stop, now).await.map_err(internal)?
    {
        return Err(not_waiting());
    }
    let data = if stop {
        TodoEventData::FlowFinished {
            run_id: run.id.clone(),
            outcome: FlowRunOutcome::Cancelled,
            dispatches: run.dispatches,
        }
    } else {
        TodoEventData::FlowResumed { run_id: run.id.clone(), by }
    };
    let event = event_append_on(&mut tx, &run.todo_id, now, data).await.map_err(internal)?;
    tx.commit().await.map_err(internal)?;

    let mut detail = json!({ "seq": p.seq, "node": gate.node, "decision": p.decision });
    if let Some(outputs) = outputs {
        if let Some(items) = outputs["approved"].as_array() {
            detail["items"] = json!(items.len());
        }
        if let Some(value) = outputs.get("choice") {
            detail["choice"] = value.clone();
        }
    }
    run.status = status;
    run.gate = None;
    run.finished_ms = finished;
    exec::announce_exec(c, &run.id, p.seq).await;
    publish(c, &run, Some(event));
    c.audit.record_at(caller, "flow.gate", Some(&run.id), detail, now).await;
    Ok(run)
}

/// 审计只从校验过的输出取选项标识符，停止时不处理附带的回答。
fn gate_outputs(p: &FlowGateAnswerParams, body: &[FlowNode], node: &str) -> Result<Option<Value>> {
    let Some(FlowNode::Gate { form, options, .. }) = engine::find_node(body, node) else {
        return Err(not_waiting());
    };
    let invalid_choice = || invalid("choice", "value", "choice must match a declared option");
    let invalid_answer = || invalid("answer", "value", "invalid gate answer");
    if *form != FlowGateForm::Review && p.approved.is_some() {
        return Err(invalid_approved());
    }
    if *form != FlowGateForm::Question {
        if p.choice.is_some() {
            return Err(invalid_choice());
        }
        if p.answer.is_some() {
            return Err(invalid_answer());
        }
    }
    match form {
        FlowGateForm::Confirm => Ok(None),
        FlowGateForm::Review => {
            let items = p.approved.as_deref().ok_or_else(invalid_approved)?;
            if !valid_approved(items, engine::gate_output_type(body, node)) {
                return Err(invalid_approved());
            }
            Ok(Some(json!({"approved":items})))
        }
        FlowGateForm::Question => {
            match &p.choice {
                Some(value) if options.iter().any(|o| o.value == *value) => {}
                None if options.is_empty() => {}
                _ => return Err(invalid_choice()),
            }
            let normalized = p.answer.as_deref().unwrap_or_default().replace("\r\n", "\n").replace('\r', "\n");
            let answer = normalized.trim();
            if (options.is_empty() && answer.is_empty())
                || answer.len() > ANSWER_MAX_BYTES
                || answer.chars().any(|c| c.is_control() && !matches!(c, '\n' | '\t'))
            {
                return Err(invalid_answer());
            }
            let mut out = json!({"answer":answer});
            if let Some(choice) = &p.choice {
                out["choice"] = json!(choice);
            }
            Ok(Some(out))
        }
        FlowGateForm::Unknown => Err(RpcError::new(ErrorCode::Unsupported, "unsupported gate")),
    }
}

fn invalid_approved() -> RpcError {
    invalid("approved", "shape", "approved must match the gate's list declaration")
}

fn valid_approved(items: &[Value], declaration: Option<&FlowOutput>) -> bool {
    let Some(FlowOutput::List { max_items, fields }) = declaration else { return false };
    items.len() <= *max_items as usize
        && items.iter().all(|item| {
            item.as_object().is_some_and(|obj| {
                obj.len() == fields.len()
                    && fields.iter().all(|field| {
                        obj.get(field)
                            .and_then(Value::as_str)
                            .is_some_and(|s| s.len() <= super::output::LIST_FIELD_MAX_BYTES)
                    })
            })
        })
}

/// 人成功发送消息后接手当前执行（§ 30.8）。会话锁已经放开。调度器自己的 send 可能持着清单锁，必须先返回。
pub async fn taken_over(c: &Ctx, caller: &Caller, sid: &str) -> Result<()> {
    if caller.is_flow() || caller.is_twin() || caller.is_twin_device() {
        return Ok(());
    }
    let Some(link) = c.store.get_session(sid).await.map_err(internal)?.and_then(|s| s.flow_run) else {
        return Ok(());
    };
    let _lock = c.store.todo_lock().lock().await;
    let Some(run) = c.store.flow_run_get(&link.run_id).await.map_err(internal)? else { return Ok(()) };
    let Some(step) = c.store.flow_exec_get(&link.run_id, link.seq).await.map_err(internal)? else { return Ok(()) };
    if step.status != FlowExecStatus::Running || step.session_id.as_deref().is_some_and(|current| current != sid) {
        return Ok(());
    }
    let pause = FlowPause {
        reason: FlowPauseReason::TakenOver,
        node: Some(step.node),
        seq: Some(step.seq),
        resume_at_ms: None,
        detail: None,
    };
    let adopt = step.session_id.is_none().then_some((step.seq, sid));
    pause_locked(c, caller, run, pause, adopt).await?;
    Ok(())
}

async fn pause_locked(
    c: &Ctx,
    caller: &Caller,
    mut run: FlowRun,
    pause: FlowPause,
    adopt: Option<(u64, &str)>,
) -> Result<Option<FlowRun>> {
    let replace = run.status == FlowRunStatus::Paused
        && pause.reason == FlowPauseReason::TakenOver
        && run.pause.as_ref().is_some_and(|p| {
            p.seq == pause.seq
                && matches!(p.reason, FlowPauseReason::UsageLimit | FlowPauseReason::AgentUnavailable)
                && p.resume_at_ms.is_some()
        });
    if !replace && run.status != FlowRunStatus::Running {
        return Ok(None);
    }
    let wait = Wait::Pause(&pause);
    let now = c.judge.clock().now();
    let mut tx = c.store.pool().begin().await.map_err(internal)?;
    let won = if replace {
        flow_run_replace_pause_on(&mut tx, &run.id, &pause).await
    } else {
        flow_run_set_status_on(&mut tx, &run.id, FlowRunStatus::Running, FlowRunStatus::Paused, Some(&pause), None)
            .await
    }
    .map_err(internal)?;
    if !won {
        return Ok(None);
    }
    if let Some((seq, sid)) = adopt {
        if !flow_exec_set_session_on(&mut tx, &run.id, seq, sid).await.map_err(internal)? {
            return Ok(None);
        }
    }
    let event = match notice::waiting_event(&run.id, &wait) {
        Some(data) => Some(event_append_on(&mut tx, &run.todo_id, now, data).await.map_err(internal)?),
        None => None,
    };
    tx.commit().await.map_err(internal)?;
    notice::announce(&c.notifier, &run.todo_id, &wait);
    if let Some((seq, _)) = adopt {
        exec::announce_exec(c, &run.id, seq).await;
    }
    let reason = pause.reason;
    run.status = FlowRunStatus::Paused;
    run.pause = Some(pause);
    publish(c, &run, event);
    c.audit.record_at(caller, "flow.pause", Some(&run.id), json!({ "reason": reason.as_str() }), now).await;
    Ok(Some(run))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resume_merge_is_required_only_for_conflicts() {
        for action in [FlowMergeAction::Agent, FlowMergeAction::Resolved, FlowMergeAction::Drop] {
            let merge = FlowResumeMerge { action, role: Some("dev".into()) };
            for reason in
                [FlowPauseReason::User, FlowPauseReason::LoopMax, FlowPauseReason::NoProgress, FlowPauseReason::Error]
            {
                assert!(check_resume_merge(reason, None).is_ok());
                let error = check_resume_merge(reason, Some(&merge)).unwrap_err();
                let data = error.data.unwrap();
                assert_eq!(data.code, ErrorCode::Invalid);
                assert_eq!(data.field.as_deref(), Some("merge"));
                assert_eq!(data.reason.as_deref(), Some("unexpected"));
            }
            assert!(check_resume_merge(FlowPauseReason::MergeConflict, Some(&merge)).is_ok());
            let data = check_resume_merge(FlowPauseReason::MergeConflict, None).unwrap_err().data.unwrap();
            assert_eq!(data.field.as_deref(), Some("merge"));
            assert_eq!(data.reason.as_deref(), Some("required"));
        }
    }

    #[test]
    fn resume_limit_changes_keep_omitted_fields_and_clear_wins() {
        let old = FlowLimits { max_dispatches: 5, deadline_ms: Some(20) };
        let mut params =
            FlowRunResumeParams { merge: None, id: String::new(), limits: None, clear: vec![], loop_decision: None };
        assert_eq!(resume_limits(old, FlowPauseReason::User, &params, 10).unwrap(), old);
        assert!(resume_limits(old, FlowPauseReason::Limit, &params, 10).is_err());
        params.limits = Some(FlowStartLimits { max_dispatches: Some(6), deadline_ms: None });
        assert_eq!(resume_limits(old, FlowPauseReason::Limit, &params, 10).unwrap().max_dispatches, 6);
        assert!(resume_limits(old, FlowPauseReason::Deadline, &params, 30).is_err());
        params.limits.as_mut().unwrap().deadline_ms = Some(40);
        assert_eq!(resume_limits(old, FlowPauseReason::Deadline, &params, 30).unwrap().deadline_ms, Some(40));
        params.clear = vec![FlowClearLimit::DeadlineMs];
        assert_eq!(resume_limits(old, FlowPauseReason::Deadline, &params, 50).unwrap().deadline_ms, None);
    }

    #[test]
    fn approved_items_must_have_exactly_the_declared_text_fields() {
        let list = FlowOutput::List { max_items: 1, fields: vec!["name".into()] };
        let declaration = Some(&list);
        assert!(valid_approved(&[], declaration));
        assert!(valid_approved(&[json!({"name": "é".repeat(1024)})], declaration));
        for invalid in [
            vec![json!({"name": "x"}), json!({"name": "y"})],
            vec![json!({"name": "é".repeat(1025)})],
            vec![json!({"name": 3})],
            vec![json!({"other": "x"})],
            vec![json!({"name": "a", "other": "x"})],
        ] {
            assert!(!valid_approved(&invalid, declaration));
        }
    }

    #[test]
    fn question_answers_are_trimmed_and_bound_to_the_snapshot() {
        let flow: Flow = serde_json::from_value(json!({"format":1,"name":"n","roles":{},"body":[
            {"id":"q","kind":"gate","form":"question","options":[{"value":"yes"},{"value":"no"}]},
            {"id":"text","kind":"gate","form":"question"}
        ]}))
        .unwrap();
        let mut p: FlowGateAnswerParams =
            serde_json::from_value(json!({"run_id":"r","seq":1,"decision":"approve","choice":"yes"})).unwrap();
        assert_eq!(gate_outputs(&p, &flow.body, "q").unwrap(), Some(json!({"answer":"","choice":"yes"})));
        assert!(gate_outputs(&p, &flow.body, "text").is_err());
        p.choice = None;
        assert!(gate_outputs(&p, &flow.body, "text").is_err());
        p.answer = Some(format!(" {} ", "é".repeat(2048)));
        assert_eq!(gate_outputs(&p, &flow.body, "text").unwrap(), Some(json!({"answer":"é".repeat(2048)})));
        p.answer = Some(" a\r\nb\rc\r\n ".into());
        assert_eq!(gate_outputs(&p, &flow.body, "text").unwrap(), Some(json!({"answer":"a\nb\nc"})));
        p.answer = Some("a\r\n".repeat(2048));
        assert_eq!(gate_outputs(&p, &flow.body, "text").unwrap().unwrap()["answer"], "a\n".repeat(2048).trim());
        for bad in ["é".repeat(2049), "a\0b".into(), "  ".into()] {
            p.answer = Some(bad);
            assert!(gate_outputs(&p, &flow.body, "text").is_err());
        }
    }
}
