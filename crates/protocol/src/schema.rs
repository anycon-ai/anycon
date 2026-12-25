//! JSON Schema 导出。根类型 [`ProtocolSchema`] 把所有对外类型挂成字段，生成器据此一次产出全部 definitions。

use serde::{Deserialize, Serialize};

use crate::*;

/// 仅用于导出 schema，不在线上传输。字段名即 TS / Python 的类型名。
#[allow(dead_code)]
#[derive(Serialize, Deserialize, schemars::JsonSchema)]
pub struct ProtocolSchema {
    // 镜像连接
    pub agent_host: AgentHost,
    pub mirror_status: MirrorStatus,
    pub mirror_agent: MirrorAgent,
    pub mirror_agent_issue: MirrorAgentIssue,
    pub mirror_settings: MirrorSettings,
    pub mirror_context: MirrorContext,
    pub mirror_tool_spec: MirrorToolSpec,
    pub mirror_spawn_params: MirrorSpawnParams,
    pub mirror_spawn_result: MirrorSpawnResult,
    pub mirror_turn_id: MirrorTurnId,
    pub mirror_send_params: MirrorSendParams,
    pub mirror_decision: MirrorDecision,
    pub mirror_respond_params: MirrorRespondParams,
    pub mirror_cancel_params: MirrorCancelParams,
    pub mirror_set_settings_params: MirrorSetSettingsParams,
    pub mirror_set_settings_result: MirrorSetSettingsResult,
    pub mirror_run_params: MirrorRunParams,
    pub mirror_attach_params: MirrorAttachParams,
    pub mirror_attach_result: MirrorAttachResult,
    pub mirror_ack_params: MirrorAckParams,
    pub mirror_content: MirrorContent,
    pub mirror_result_params: MirrorResultParams,
    pub mirror_tool_list_params: MirrorToolListParams,
    pub mirror_tool_list_result: MirrorToolListResult,
    pub mirror_tool_call_params: MirrorToolCallParams,
    pub mirror_tool_call_result: MirrorToolCallResult,
    pub mirror_tool_cancel_params: MirrorToolCancelParams,
    pub mirror_event: MirrorEvent,
    pub mirror_event_notice: MirrorEventNotice,
    pub mirror_call: MirrorCall,
    pub mirror_call_cancel: MirrorCallCancel,
    pub mirror_status_changed: Empty,
    pub node_mirror_link_code_result: NodeMirrorLinkCodeResult,
    pub mirror_check_start_params: MirrorCheckStartParams,
    pub mirror_check_start_result: MirrorCheckStartResult,
    pub mirror_check_id_params: MirrorCheckIdParams,
    pub mirror_check_status: MirrorCheckStatus,
    pub mirror_check_verdict: MirrorCheckVerdict,
    pub mirror_check_exit: MirrorCheckExit,
    pub mirror_check: MirrorCheck,
    pub mirror_checks_status: MirrorChecksStatus,
    pub mirror_check_project: MirrorCheckProject,
    pub mirror_check_scope: MirrorCheckScope,
    pub mirror_scope: MirrorScope,
    pub mirror_scope_get_params: MirrorScopeGetParams,
    pub mirror_scope_get_result: MirrorScopeGetResult,
    pub mirror_scope_set_params: MirrorScopeSetParams,
    pub mirror_link_params: MirrorLinkParams,
    pub mirror_link_set_params: MirrorLinkSetParams,
    pub mirror_link: MirrorLink,
    pub mirror_links_result: MirrorLinksResult,
    pub mirror_unlink_params: MirrorUnlinkParams,
    // Twin
    pub twin_scope: TwinScope,
    pub twin_state: TwinState,
    pub twin_today: TwinToday,
    pub twin_get_params: TwinGetParams,
    pub twin_get_result: TwinGetResult,
    pub twin_set_params: TwinSetParams,
    pub twin_run: TwinRun,
    pub twin_decision: TwinDecision,
    pub twin_question: TwinQuestion,
    pub twin_dry_run_result: TwinDryRunResult,
    pub twin_runs_params: TwinRunsParams,
    pub twin_runs_result: TwinRunsResult,
    pub twin_stats_params: TwinStatsParams,
    pub twin_stats_result: TwinStatsResult,
    pub twin_delete_runs_params: TwinDeleteRunsParams,
    pub twin_delete_runs_result: TwinDeleteRunsResult,
    pub twin_run_brief: TwinRunBrief,
    pub twin_day_stats: TwinDayStats,
    pub twin_questions_params: TwinQuestionsParams,
    pub twin_questions_result: TwinQuestionsResult,
    pub twin_answer_params: TwinAnswerParams,
    pub twin_changed: TwinChanged,
    pub twin_question_notice: TwinQuestionNotice,
    // Twin 连接
    pub node_twin_link_code_result: NodeTwinLinkCodeResult,
    pub twin_link_params: TwinLinkParams,
    pub twin_link: TwinLink,
    pub twin_links_result: TwinLinksResult,
    pub twin_unlink_params: TwinUnlinkParams,
    pub twin_peer_status: TwinPeerStatus,
    pub twin_peer_agent: TwinPeerAgent,
    pub todo_remote: TodoRemote,
    // 外层
    pub kind: Kind,
    pub notify_body: NotifyBody,
    pub notify_detail: NotifyDetail,
    pub control: Control,
    pub client_info: ClientInfo,
    pub quota: Quota,
    // rpc
    pub rpc_message: RpcMessage,
    pub rpc_error: RpcError,
    pub error_code: ErrorCode,
    pub empty: Empty,
    // node
    pub node_info: NodeInfo,
    pub node_update_status: NodeUpdateStatus,
    pub node_update_changed: NodeUpdateChanged,
    pub node_direct_open_result: NodeDirectOpenResult,
    pub node_direct_close_params: NodeDirectCloseParams,
    pub workspace_root_info: WorkspaceRootInfo,
    pub node_devices_result: NodeDevicesResult,
    pub node_revoke_device_params: NodeRevokeDeviceParams,
    pub node_pair_begin_params: NodePairBeginParams,
    pub node_pair_begin_result: NodePairBeginResult,
    pub pair_ack: PairAck,
    pub project: Project,
    pub trash_entry: TrashEntry,
    pub node_stats: NodeStats,
    pub node_doctor_result: NodeDoctorResult,
    pub node_audit_params: NodeAuditParams,
    pub node_audit_result: NodeAuditResult,
    pub node_set_agent_defaults_params: NodeSetAgentDefaultsParams,
    pub config_editable: ConfigEditable,
    pub config_value_kind: ConfigValueKind,
    pub config_item: ConfigItem,
    pub node_config_result: NodeConfigResult,
    pub config_change: ConfigChange,
    pub node_set_config_params: NodeSetConfigParams,
    pub node_get_config_params: NodeGetConfigParams,
    pub node_set_judge_backend_params: NodeSetJudgeBackendParams,
    pub node_delete_judge_backend_params: NodeDeleteJudgeBackendParams,
    pub judge_effort: JudgeEffort,
    pub judge_info: JudgeInfo,
    pub owner_confirm_status: OwnerConfirmStatus,
    pub owner_confirm: OwnerConfirm,
    pub node_log_level: NodeLogLevel,
    pub node_logs_params: NodeLogsParams,
    pub node_logs_result: NodeLogsResult,
    // 账号内接入（ADR-36）
    pub enroll_frame: EnrollFrame,
    pub enroll_method: EnrollMethod,
    pub enroll_hint: EnrollHint,
    pub enroll_reply_status: EnrollReplyStatus,
    pub enroll_reject_reason: EnrollRejectReason,
    pub enroll_fail_reason: EnrollFailReason,
    pub enroll_session_status: EnrollSessionStatus,
    pub enroll_info: EnrollInfo,
    pub node_enroll_list_result: NodeEnrollListResult,
    pub node_enroll_approve_params: NodeEnrollApproveParams,
    pub node_enroll_approve_result: NodeEnrollApproveResult,
    pub node_enroll_id_params: NodeEnrollIdParams,
    pub enroll_result: EnrollResult,
    pub node_enroll_resolved: NodeEnrollResolved,
    pub node_enroll_code_result: NodeEnrollCodeResult,
    pub enroll_password_state: EnrollPasswordState,
    pub enroll_password_status: EnrollPasswordStatus,
    pub node_enroll_status_result: NodeEnrollStatusResult,
    pub node_set_enroll_password_params: NodeSetEnrollPasswordParams,
    pub node_set_enroll_enabled_params: NodeSetEnrollEnabledParams,
    pub security_event_kind: SecurityEventKind,
    pub node_security_event: NodeSecurityEvent,
    // agent
    pub agent_info: AgentInfo,
    pub agent_list_params: AgentListParams,
    pub agent_list_result: AgentListResult,
    pub agent_diagnose_params: AgentDiagnoseParams,
    pub agent_diagnose_result: AgentDiagnoseResult,
    pub agent_usage_params: AgentUsageParams,
    pub agent_usage_result: AgentUsageResult,
    // workspace / fs / jobs
    pub workspace_list_result: WorkspaceListResult,
    pub workspace_create_params: WorkspaceCreateParams,
    pub workspace_clone_params: WorkspaceCloneParams,
    pub workspace_rename_params: WorkspaceRenameParams,
    pub workspace_name_params: WorkspaceNameParams,
    pub workspace_trash_list_result: WorkspaceTrashListResult,
    pub workspace_trash_id_params: WorkspaceTrashIdParams,
    pub workspace_changed: WorkspaceChanged,
    pub project_kind: ProjectKind,
    pub workspace_link_params: WorkspaceLinkParams,
    pub workspace_browse_params: WorkspaceBrowseParams,
    pub workspace_browse_result: WorkspaceBrowseResult,
    pub browse_entry: BrowseEntry,
    pub link_block: LinkBlock,
    pub job_started: JobStarted,
    pub job_progress: JobProgress,
    pub job_done: JobDone,
    pub job_cancel_params: JobCancelParams,
    pub fs_list_params: FsListParams,
    pub fs_list_result: FsListResult,
    pub fs_read_encoding: FsReadEncoding,
    pub fs_read_params: FsReadParams,
    pub fs_read_result: FsReadResult,
    // worktree / git（ADR-34）
    pub workspace_branches_params: WorkspaceBranchesParams,
    pub workspace_branches_result: WorkspaceBranchesResult,
    pub worktree_state: WorktreeState,
    pub worktree_info: WorktreeInfo,
    pub workspace_worktrees_params: WorkspaceWorktreesParams,
    pub workspace_worktrees_result: WorkspaceWorktreesResult,
    pub workspace_remove_worktree_params: WorkspaceRemoveWorktreeParams,
    pub node_worktree_settings: NodeWorktreeSettings,
    pub session_workspace: SessionWorkspace,
    pub session_workspace_mode: SessionWorkspaceMode,
    pub session_worktree: SessionWorktree,
    pub session_flow_run: SessionFlowRun,
    pub worktree_disposal: WorktreeDisposal,
    pub session_archive_params: SessionArchiveParams,
    pub session_set_marks_params: SessionSetMarksParams,
    pub session_mark_read_params: SessionMarkReadParams,
    pub session_delete_params: SessionDeleteParams,
    pub session_git_status_params: SessionGitStatusParams,
    pub session_git_status: SessionGitStatus,
    pub pull_request_state: PullRequestState,
    pub pull_request_info: PullRequestInfo,
    pub diff_against: DiffAgainst,
    pub session_diff_params: SessionDiffParams,
    pub session_read_file_params: SessionReadFileParams,
    pub diff_file_status: DiffFileStatus,
    pub diff_file: DiffFile,
    pub session_diff_result: SessionDiffResult,
    pub session_sync_base_params: SessionSyncBaseParams,
    pub sync_outcome: SyncOutcome,
    pub session_sync_base_result: SessionSyncBaseResult,
    pub git_action: GitAction,
    // session
    pub session_settings: SessionSettings,
    pub session_summary: SessionSummary,
    pub session_list_params: SessionListParams,
    pub session_list_result: SessionListResult,
    pub session_id_params: SessionIdParams,
    pub session_create_params: SessionCreateParams,
    pub session_rewind_params: SessionRewindParams,
    pub session_rewind_check_params: SessionRewindCheckParams,
    pub session_rewind_result: SessionRewindResult,
    pub session_rewind_check_result: SessionRewindCheckResult,
    pub session_task_params: SessionTaskParams,
    pub session_task_output_result: SessionTaskOutputResult,
    pub session_fork_params: SessionForkParams,
    pub session_fork_check_params: SessionForkCheckParams,
    pub session_fork_check_result: SessionForkCheckResult,
    pub session_import_list_params: SessionImportListParams,
    pub session_import_list_result: SessionImportListResult,
    pub session_import_params: SessionImportParams,
    pub session_send_params: SessionSendParams,
    pub session_send_result: SessionSendResult,
    pub session_set_settings_params: SessionSetSettingsParams,
    pub session_set_settings_result: SessionSetSettingsResult,
    pub session_watch_params: SessionWatchParams,
    pub session_history_params: SessionHistoryParams,
    pub session_history_result: SessionHistoryResult,
    pub session_rename_params: SessionRenameParams,
    pub session_search_params: SessionSearchParams,
    pub session_search_result: SessionSearchResult,
    pub session_promote_params: SessionPromoteParams,
    pub session_changed: SessionChanged,
    pub session_event: SessionEvent,
    pub event: Event,
    // 流程
    pub flow: Flow,
    pub flow_bounds: FlowBounds,
    pub flow_role: FlowRole,
    pub flow_node: FlowNode,
    pub flow_changes: FlowChanges,
    pub flow_gate_form: FlowGateForm,
    pub flow_output: FlowOutput,
    pub flow_ref: FlowRef,
    pub flow_input: FlowInput,
    pub flow_cond: FlowCond,
    pub flow_test: FlowTest,
    pub flow_op: FlowOp,
    pub flow_value: FlowValue,
    pub flow_issue: FlowIssue,
    pub flow_issue_code: FlowIssueCode,
    pub flow_role_summary: FlowRoleSummary,
    pub flow_summary: FlowSummary,
    pub flow_list_result: FlowListResult,
    pub flow_id_params: FlowIdParams,
    pub flow_validate_params: FlowValidateParams,
    pub flow_validate_result: FlowValidateResult,
    pub flow_put_params: FlowPutParams,
    pub flow_changed: FlowChanged,
    pub flow_run_outcome: FlowRunOutcome,
    pub flow_start_limits: FlowStartLimits,
    pub flow_start_params: FlowStartParams,
    pub flow_start_result: FlowStartResult,
    pub flow_runs_params: FlowRunsParams,
    pub flow_runs_result: FlowRunsResult,
    pub flow_run_get_params: FlowRunGetParams,
    pub flow_run_get_result: FlowRunGetResult,
    pub flow_run_id_params: FlowRunIdParams,
    pub flow_run_resume_params: FlowRunResumeParams,
    pub flow_gate_answer_params: FlowGateAnswerParams,
    pub flow_draft_params: FlowDraftParams,
    pub flow_draft_result: FlowDraftResult,
    pub flow_checks_params: FlowChecksParams,
    pub flow_checks_result: FlowChecksResult,
    pub flow_config: FlowConfig,
    pub flow_today: FlowToday,
    pub flow_config_get_result: FlowConfigGetResult,
    pub flow_config_set_params: FlowConfigSetParams,
    pub flow_run_changed: FlowRunChanged,
    pub flow_config_changed: FlowConfigChanged,
    pub flow_run_exec: FlowRunExec,
    pub flow_run_status: FlowRunStatus,
    pub flow_pause_reason: FlowPauseReason,
    pub flow_hold: FlowHold,
    pub flow_pause: FlowPause,
    pub flow_gate_wait: FlowGateWait,
    pub flow_run_role: FlowRunRole,
    pub flow_limits: FlowLimits,
    pub flow_remote_check: FlowRemoteCheck,
    pub flow_run: FlowRun,
    pub flow_at: FlowAt,
    pub flow_exec_status: FlowExecStatus,
    pub flow_report: FlowReport,
    pub flow_exec_error: FlowExecError,
    pub flow_exec: FlowExec,
    // todo（清单）
    pub todo_state: TodoState,
    pub todo_source_kind: TodoSourceKind,
    pub todo_source: TodoSource,
    pub todo: Todo,
    pub todo_cursor: TodoCursor,
    pub todo_list_params: TodoListParams,
    pub todo_list_result: TodoListResult,
    pub todo_add_params: TodoAddParams,
    pub clearable_todo_field: ClearableTodoField,
    pub todo_update_params: TodoUpdateParams,
    pub todo_id_params: TodoIdParams,
    pub todo_delete_params: TodoDeleteParams,
    pub todo_changed: TodoChanged,
    pub todo_dispatch_params: TodoDispatchParams,
    pub todo_dispatch_preview_params: TodoDispatchPreviewParams,
    pub todo_dispatch_preview_result: TodoDispatchPreviewResult,
    pub todo_dispatch_result: TodoDispatchResult,
    pub todo_history_params: TodoHistoryParams,
    pub todo_history_result: TodoHistoryResult,
    pub todo_actor: TodoActor,
    pub todo_activity: TodoActivity,
    pub todo_event_data: TodoEventData,
    pub todo_event: TodoEvent,
    pub todo_event_notice: TodoEventNotice,
    pub prompt_segment_kind: PromptSegmentKind,
    pub prompt_segment: PromptSegment,
    pub todo_repeat_preview_params: TodoRepeatPreviewParams,
    pub todo_repeat_preview_result: TodoRepeatPreviewResult,
    pub repeat_state_entry: RepeatStateEntry,
    pub repeat_state_get_params: RepeatStateGetParams,
    pub repeat_state_get_result: RepeatStateGetResult,
    pub repeat_state_set_params: RepeatStateSetParams,
    pub repeat_state_set_result: RepeatStateSetResult,
    pub repeat_state_delete_params: RepeatStateDeleteParams,
    pub repeat_state_delete_result: RepeatStateDeleteResult,
    pub repeat_state_list_params: RepeatStateListParams,
    pub repeat_state_list_result: RepeatStateListResult,
    pub repeat_state_unseen_params: RepeatStateUnseenParams,
    pub repeat_state_unseen_result: RepeatStateUnseenResult,
    pub repeat_state_clear_params: RepeatStateClearParams,
    pub repeat_state_clear_result: RepeatStateClearResult,
    pub repeat_state_changed: RepeatStateChanged,
    // rule（决策档案）
    pub rule_status: RuleStatus,
    pub rule_source_kind: RuleSourceKind,
    pub rule_sync: RuleSync,
    pub rule_source: RuleSource,
    pub rule: Rule,
    pub rule_list_params: RuleListParams,
    pub rule_budget: RuleBudget,
    pub rule_list_result: RuleListResult,
    pub rule_add_status: RuleAddStatus,
    pub rule_add_source_kind: RuleAddSourceKind,
    pub rule_add_source: RuleAddSource,
    pub rule_add_params: RuleAddParams,
    pub clearable_rule_field: ClearableRuleField,
    pub rule_update_params: RuleUpdateParams,
    pub rule_delete_params: RuleDeleteParams,
    pub rule_preview_params: RulePreviewParams,
    pub rule_preview_result: RulePreviewResult,
    pub rule_changed: RuleChanged,
    pub rules_skipped: RulesSkipped,
    pub rule_extract_params: RuleExtractParams,
    pub rule_extract_result: RuleExtractResult,
    pub rule_extract_runs_params: RuleExtractRunsParams,
    pub rule_extract_runs_result: RuleExtractRunsResult,
    pub rule_extract_done: RuleExtractDone,
    // blob（ADR-35）
    pub attachment_ref: AttachmentRef,
    pub blob_put_begin_params: BlobPutBeginParams,
    pub blob_purpose: BlobPurpose,
    pub blob_put_begin_result: BlobPutBeginResult,
    pub blob_put_chunk_params: BlobPutChunkParams,
    pub blob_id_params: BlobIdParams,
    pub blob_get_params: BlobGetParams,
    pub blob_get_result: BlobGetResult,
    // permission
    pub permission_request: PermissionRequest,
    pub permission_respond_params: PermissionRespondParams,
    pub permission_resolved: PermissionResolved,
    pub permission_list_params: PermissionListParams,
    pub permission_list_result: PermissionListResult,
    // dev server 预览（ADR-39）
    pub preview_open_params: PreviewOpenParams,
    pub preview_open_result: PreviewOpenResult,
    pub preview_close_params: PreviewCloseParams,
    pub preview_info: PreviewInfo,
    pub preview_list_result: PreviewListResult,
    pub preview_ports_params: PreviewPortsParams,
    pub preview_port_source: PreviewPortSource,
    pub preview_port: PreviewPort,
    pub preview_detection: PreviewDetection,
    pub preview_ports_result: PreviewPortsResult,
    pub preview_blocked_port: PreviewBlockedPort,
    pub preview_set_port_allowed_params: PreviewSetPortAllowedParams,
    pub preview_set_port_allowed_result: PreviewSetPortAllowedResult,
    pub preview_hello: PreviewHello,
    pub preview_launch: PreviewLaunch,
    pub preview_request_head: PreviewRequestHead,
    pub preview_body_encoding: PreviewBodyEncoding,
    pub preview_response_head: PreviewResponseHead,
    pub preview_reset_code: PreviewResetCode,
    pub preview_reset: PreviewReset,
    pub preview_goaway_code: PreviewGoawayCode,
    pub preview_goaway: PreviewGoaway,
    pub preview_reject_reason: PreviewRejectReason,
}

/// 生成 draft-07 schema（json-schema-to-typescript 和 datamodel-codegen 都吃这个）。
pub fn generate() -> serde_json::Value {
    let settings = schemars::generate::SchemaSettings::draft07();
    let generator = settings.into_generator();
    let schema = generator.into_root_schema_for::<ProtocolSchema>();
    let mut v = serde_json::to_value(schema).expect("schema is json");
    mark_any_as_unknown(&mut v);
    v["x-anycon-methods"] = serde_json::to_value(crate::methods::REGISTRY).expect("registry is json");
    v["x-anycon-protocol-version"] = serde_json::json!(crate::PROTOCOL_VERSION);
    v
}

/// `serde_json::Value` 在 schema 里是「任意值」：裸的 `true`，或者只带 `default` / `description` 之类注解、
/// 没有任何约束关键字的对象（schemars 1 给带 `#[serde(default)]` 的 `Value` 字段生成的就是后者）。
/// json-schema-to-typescript 会把两种都映射成 `{ [k: string]: unknown }`，这里都加上 `"tsType": "unknown"`，
/// TS 侧得到 `unknown`；其他生成器忽略 `tsType`。按 schema 的结构位置遍历，不会误伤 `properties` 这种容器。
fn mark_any_as_unknown(v: &mut serde_json::Value) {
    const CONSTRAINTS: &[&str] = &[
        "type",
        "$ref",
        "oneOf",
        "anyOf",
        "allOf",
        "not",
        "enum",
        "const",
        "properties",
        "patternProperties",
        "additionalProperties",
        "items",
        "format",
        "tsType",
    ];
    match v {
        serde_json::Value::Bool(true) => {
            *v = serde_json::json!({ "tsType": "unknown" });
        }
        serde_json::Value::Object(map) => {
            if !map.keys().any(|k| CONSTRAINTS.contains(&k.as_str())) {
                map.insert("tsType".into(), serde_json::json!("unknown"));
                return;
            }
            for key in ["properties", "patternProperties", "definitions", "$defs"] {
                if let Some(serde_json::Value::Object(children)) = map.get_mut(key) {
                    children.values_mut().for_each(mark_any_as_unknown);
                }
            }
            for key in ["additionalProperties", "items", "not"] {
                if let Some(child) = map.get_mut(key) {
                    match child {
                        serde_json::Value::Array(items) => items.iter_mut().for_each(mark_any_as_unknown),
                        serde_json::Value::Bool(false) => {}
                        other => mark_any_as_unknown(other),
                    }
                }
            }
            for key in ["oneOf", "anyOf", "allOf"] {
                if let Some(serde_json::Value::Array(items)) = map.get_mut(key) {
                    items.iter_mut().for_each(mark_any_as_unknown);
                }
            }
        }
        _ => {}
    }
}

/// 方法注册表的独立导出（`schema/methods.json`）。
pub fn generate_methods() -> serde_json::Value {
    serde_json::to_value(crate::methods::REGISTRY).expect("registry is json")
}

#[cfg(test)]
mod tests {
    #[test]
    fn schema_generates() {
        let v = super::generate();
        assert!(v.get("definitions").is_some(), "draft-07 schema should have definitions");
        assert!(v["definitions"].get("Event").is_some());
        assert!(v["x-anycon-methods"].as_array().map(|a| a.len() > 40).unwrap_or(false));
    }

    #[test]
    fn registry_types_exist_in_schema() {
        let v = super::generate();
        let defs = v["definitions"].as_object().unwrap();
        for m in crate::methods::REGISTRY {
            for t in [m.params, m.result].into_iter().flatten() {
                assert!(defs.contains_key(t), "method {} references unknown type {}", m.name, t);
            }
        }
    }
}
