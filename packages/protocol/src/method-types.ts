/**
 * 方法名 → params / result 的类型表，供 `RpcPeer.request` 之上的类型化封装用。
 *
 * 由 `just gen-ts` 从 `schema/methods.json`（`crates/protocol/src/methods.rs` 的 `REGISTRY`）生成，
 * 不要手改；`tests/method-types.test.ts` 会断言它与 schema 同步。类型名来自 `generated.ts`。
 * 没有参数 / 没有结果的方法记作 `Empty`（线上是 `{}`）。
 */
import type {
  AgentDiagnoseParams,
  AgentDiagnoseResult,
  AgentListParams,
  AgentListResult,
  AgentUsageParams,
  AgentUsageResult,
  AttachmentRef,
  BlobGetParams,
  BlobGetResult,
  BlobIdParams,
  BlobPutBeginParams,
  BlobPutBeginResult,
  BlobPutChunkParams,
  Empty,
  EnrollInfo,
  Flow,
  FlowChanged,
  FlowChecksParams,
  FlowChecksResult,
  FlowConfigChanged,
  FlowConfigGetResult,
  FlowConfigSetParams,
  FlowDraftParams,
  FlowDraftResult,
  FlowGateAnswerParams,
  FlowIdParams,
  FlowListResult,
  FlowPutParams,
  FlowRun,
  FlowRunChanged,
  FlowRunExec,
  FlowRunGetParams,
  FlowRunGetResult,
  FlowRunIdParams,
  FlowRunResumeParams,
  FlowRunsParams,
  FlowRunsResult,
  FlowStartParams,
  FlowStartResult,
  FlowValidateParams,
  FlowValidateResult,
  FsListParams,
  FsListResult,
  FsReadParams,
  FsReadResult,
  IntegrationAcceptParams,
  IntegrationConnection,
  IntegrationDelivery,
  IntegrationIdParams,
  IntegrationInbox,
  IntegrationInboxParams,
  IntegrationReplyParams,
  IntegrationStatus,
  JobCancelParams,
  JobDone,
  JobProgress,
  JobStarted,
  JudgeInfo,
  MirrorAckParams,
  MirrorAttachParams,
  MirrorAttachResult,
  MirrorCall,
  MirrorCallCancel,
  MirrorCancelParams,
  MirrorCheck,
  MirrorCheckIdParams,
  MirrorCheckStartParams,
  MirrorCheckStartResult,
  MirrorEventNotice,
  MirrorLink,
  MirrorLinkParams,
  MirrorLinkSetParams,
  MirrorLinksResult,
  MirrorRespondParams,
  MirrorResultParams,
  MirrorRunParams,
  MirrorScope,
  MirrorScopeGetParams,
  MirrorScopeGetResult,
  MirrorScopeSetParams,
  MirrorSendParams,
  MirrorSetSettingsParams,
  MirrorSetSettingsResult,
  MirrorSpawnParams,
  MirrorSpawnResult,
  MirrorStatus,
  MirrorToolCallParams,
  MirrorToolCallResult,
  MirrorToolCancelParams,
  MirrorToolListParams,
  MirrorToolListResult,
  MirrorUnlinkParams,
  NodeAuditParams,
  NodeAuditResult,
  NodeConfigResult,
  NodeDeleteJudgeBackendParams,
  NodeDevicesResult,
  NodeDirectCloseParams,
  NodeDirectOpenResult,
  NodeDoctorResult,
  NodeEnrollApproveParams,
  NodeEnrollApproveResult,
  NodeEnrollCodeResult,
  NodeEnrollIdParams,
  NodeEnrollListResult,
  NodeEnrollResolved,
  NodeEnrollStatusResult,
  NodeGetConfigParams,
  NodeInfo,
  NodeLogsParams,
  NodeLogsResult,
  NodeMirrorLinkCodeResult,
  NodePairBeginParams,
  NodePairBeginResult,
  NodeRevokeDeviceParams,
  NodeSecurityEvent,
  NodeSetAgentDefaultsParams,
  NodeSetConfigParams,
  NodeSetEnrollEnabledParams,
  NodeSetEnrollPasswordParams,
  NodeSetJudgeBackendParams,
  NodeStats,
  NodeTwinLinkCodeResult,
  NodeUpdateChanged,
  NodeUpdateStatus,
  PairAck,
  PermissionListParams,
  PermissionListResult,
  PermissionRequest,
  PermissionResolved,
  PermissionRespondParams,
  PreviewCloseParams,
  PreviewListResult,
  PreviewOpenParams,
  PreviewOpenResult,
  PreviewPortsParams,
  PreviewPortsResult,
  PreviewSetPortAllowedParams,
  PreviewSetPortAllowedResult,
  Project,
  RenamedProject,
  RepeatStateChanged,
  RepeatStateClearParams,
  RepeatStateClearResult,
  RepeatStateDeleteParams,
  RepeatStateDeleteResult,
  RepeatStateGetParams,
  RepeatStateGetResult,
  RepeatStateListParams,
  RepeatStateListResult,
  RepeatStateSetParams,
  RepeatStateSetResult,
  RepeatStateUnseenParams,
  RepeatStateUnseenResult,
  Rule,
  RuleAddParams,
  RuleChanged,
  RuleDeleteParams,
  RuleExtractDone,
  RuleExtractParams,
  RuleExtractResult,
  RuleExtractRunsParams,
  RuleExtractRunsResult,
  RuleListParams,
  RuleListResult,
  RulePreviewParams,
  RulePreviewResult,
  RuleUpdateParams,
  SessionArchiveParams,
  SessionChanged,
  SessionCreateParams,
  SessionDeleteParams,
  SessionDiffParams,
  SessionDiffResult,
  SessionEvent,
  SessionForkCheckParams,
  SessionForkCheckResult,
  SessionForkParams,
  SessionGitStatus,
  SessionGitStatusParams,
  SessionHistoryParams,
  SessionHistoryResult,
  SessionIdParams,
  SessionImportListParams,
  SessionImportListResult,
  SessionImportParams,
  SessionListParams,
  SessionListResult,
  SessionMarkReadParams,
  SessionPromoteParams,
  SessionReadFileParams,
  SessionRenameParams,
  SessionRewindCheckParams,
  SessionRewindCheckResult,
  SessionRewindParams,
  SessionRewindResult,
  SessionSearchParams,
  SessionSearchResult,
  SessionSendParams,
  SessionSendResult,
  SessionSetMarksParams,
  SessionSetSettingsParams,
  SessionSetSettingsResult,
  SessionSummary,
  SessionSyncBaseParams,
  SessionSyncBaseResult,
  SessionTaskOutputResult,
  SessionTaskParams,
  SessionWatchParams,
  Todo,
  TodoAddParams,
  TodoChanged,
  TodoDeleteParams,
  TodoDispatchParams,
  TodoDispatchPreviewParams,
  TodoDispatchPreviewResult,
  TodoDispatchResult,
  TodoEventNotice,
  TodoHistoryParams,
  TodoHistoryResult,
  TodoIdParams,
  TodoListParams,
  TodoListResult,
  TodoRepeatPreviewParams,
  TodoRepeatPreviewResult,
  TodoUpdateParams,
  TrashEntry,
  TwinAnswerParams,
  TwinChanged,
  TwinDeleteRunsParams,
  TwinDeleteRunsResult,
  TwinDryRunResult,
  TwinGetParams,
  TwinGetResult,
  TwinLink,
  TwinLinkParams,
  TwinLinksResult,
  TwinPeerStatus,
  TwinQuestion,
  TwinQuestionNotice,
  TwinQuestionsParams,
  TwinQuestionsResult,
  TwinRunsParams,
  TwinRunsResult,
  TwinSetParams,
  TwinStatsParams,
  TwinStatsResult,
  TwinUnlinkParams,
  WorkspaceBranchesParams,
  WorkspaceBranchesResult,
  WorkspaceBrowseParams,
  WorkspaceBrowseResult,
  WorkspaceChanged,
  WorkspaceCloneParams,
  WorkspaceCreateParams,
  WorkspaceLinkParams,
  WorkspaceListResult,
  WorkspaceNameParams,
  WorkspaceRemoveWorktreeParams,
  WorkspaceRenameParams,
  WorkspaceTrashIdParams,
  WorkspaceTrashListResult,
  WorkspaceWorktreesParams,
  WorkspaceWorktreesResult,
} from './generated.js'

/** C→D 请求方法。 */
export interface RequestMethods {
  'node.info': { params: Empty; result: NodeInfo }
  'node.update': { params: Empty; result: NodeUpdateStatus }
  'node.update_check': { params: Empty; result: NodeUpdateChanged }
  'node.direct_open': { params: Empty; result: NodeDirectOpenResult }
  'node.direct_close': { params: NodeDirectCloseParams; result: Empty }
  'node.devices': { params: Empty; result: NodeDevicesResult }
  'node.revoke_device': { params: NodeRevokeDeviceParams; result: Empty }
  'node.pair_begin': { params: NodePairBeginParams; result: NodePairBeginResult }
  'node.stats': { params: Empty; result: NodeStats }
  'node.doctor': { params: Empty; result: NodeDoctorResult }
  'node.audit': { params: NodeAuditParams; result: NodeAuditResult }
  'node.set_agent_defaults': { params: NodeSetAgentDefaultsParams; result: Empty }
  'node.twin_link_code': { params: Empty; result: NodeTwinLinkCodeResult }
  'node.get_config': { params: NodeGetConfigParams; result: NodeConfigResult }
  'node.set_config': { params: NodeSetConfigParams; result: NodeConfigResult }
  'node.set_judge_backend': { params: NodeSetJudgeBackendParams; result: JudgeInfo }
  'node.delete_judge_backend': { params: NodeDeleteJudgeBackendParams; result: JudgeInfo }
  'node.logs': { params: NodeLogsParams; result: NodeLogsResult }
  'node.enroll_list': { params: Empty; result: NodeEnrollListResult }
  'node.enroll_approve': { params: NodeEnrollApproveParams; result: NodeEnrollApproveResult }
  'node.enroll_deny': { params: NodeEnrollIdParams; result: Empty }
  'node.enroll_code': { params: Empty; result: NodeEnrollCodeResult }
  'node.enroll_status': { params: Empty; result: NodeEnrollStatusResult }
  'node.set_enroll_password': { params: NodeSetEnrollPasswordParams; result: Empty }
  'node.set_enroll_enabled': { params: NodeSetEnrollEnabledParams; result: Empty }
  'agent.list': { params: AgentListParams; result: AgentListResult }
  'agent.diagnose': { params: AgentDiagnoseParams; result: AgentDiagnoseResult }
  'agent.usage': { params: AgentUsageParams; result: AgentUsageResult }
  'workspace.list': { params: Empty; result: WorkspaceListResult }
  'workspace.create': { params: WorkspaceCreateParams; result: Project }
  'workspace.clone': { params: WorkspaceCloneParams; result: JobStarted }
  'workspace.rename': { params: WorkspaceRenameParams; result: RenamedProject }
  'workspace.trash': { params: WorkspaceNameParams; result: TrashEntry }
  'workspace.trash_list': { params: Empty; result: WorkspaceTrashListResult }
  'workspace.restore': { params: WorkspaceTrashIdParams; result: Project }
  'workspace.purge': { params: WorkspaceTrashIdParams; result: Empty }
  'workspace.link': { params: WorkspaceLinkParams; result: Project }
  'workspace.unlink': { params: WorkspaceNameParams; result: Empty }
  'workspace.browse': { params: WorkspaceBrowseParams; result: WorkspaceBrowseResult }
  'workspace.branches': { params: WorkspaceBranchesParams; result: WorkspaceBranchesResult }
  'workspace.worktrees': { params: WorkspaceWorktreesParams; result: WorkspaceWorktreesResult }
  'workspace.remove_worktree': { params: WorkspaceRemoveWorktreeParams; result: Empty }
  'job.cancel': { params: JobCancelParams; result: Empty }
  'fs.list': { params: FsListParams; result: FsListResult }
  'fs.read': { params: FsReadParams; result: FsReadResult }
  'session.list': { params: SessionListParams; result: SessionListResult }
  'session.get': { params: SessionIdParams; result: SessionSummary }
  'session.create': { params: SessionCreateParams; result: SessionSummary }
  'session.rewind': { params: SessionRewindParams; result: SessionRewindResult }
  'session.rewind_check': { params: SessionRewindCheckParams; result: SessionRewindCheckResult }
  'session.fork': { params: SessionForkParams; result: SessionSummary }
  'session.fork_check': { params: SessionForkCheckParams; result: SessionForkCheckResult }
  'session.import_list': { params: SessionImportListParams; result: SessionImportListResult }
  'session.import': { params: SessionImportParams; result: SessionSummary }
  'session.send': { params: SessionSendParams; result: SessionSendResult }
  'session.cancel': { params: SessionIdParams; result: Empty }
  'session.allow_account_switch': { params: SessionIdParams; result: Empty }
  'session.task_stop': { params: SessionTaskParams; result: Empty }
  'session.task_output': { params: SessionTaskParams; result: SessionTaskOutputResult }
  'session.set_settings': { params: SessionSetSettingsParams; result: SessionSetSettingsResult }
  'session.watch': { params: SessionWatchParams; result: Empty }
  'session.unwatch': { params: SessionIdParams; result: Empty }
  'session.history': { params: SessionHistoryParams; result: SessionHistoryResult }
  'session.rename': { params: SessionRenameParams; result: Empty }
  'session.archive': { params: SessionArchiveParams; result: Empty }
  'session.unarchive': { params: SessionIdParams; result: Empty }
  'session.set_marks': { params: SessionSetMarksParams; result: Empty }
  'session.mark_read': { params: SessionMarkReadParams; result: Empty }
  'session.delete': { params: SessionDeleteParams; result: Empty }
  'session.restart': { params: SessionIdParams; result: Empty }
  'session.search': { params: SessionSearchParams; result: SessionSearchResult }
  'session.promote': { params: SessionPromoteParams; result: Empty }
  'session.git_status': { params: SessionGitStatusParams; result: SessionGitStatus }
  'session.diff': { params: SessionDiffParams; result: SessionDiffResult }
  'session.sync_base': { params: SessionSyncBaseParams; result: SessionSyncBaseResult }
  'session.read_file': { params: SessionReadFileParams; result: FsReadResult }
  'integration.status': { params: Empty; result: IntegrationStatus }
  'integration.inbox': { params: IntegrationInboxParams; result: IntegrationInbox }
  'integration.accept': { params: IntegrationAcceptParams; result: Todo }
  'integration.ignore': { params: IntegrationIdParams; result: Empty }
  'integration.pause': { params: IntegrationIdParams; result: IntegrationConnection }
  'integration.reply': { params: IntegrationReplyParams; result: IntegrationDelivery }
  'todo.list': { params: TodoListParams; result: TodoListResult }
  'todo.get': { params: TodoIdParams; result: Todo }
  'todo.add': { params: TodoAddParams; result: Todo }
  'todo.update': { params: TodoUpdateParams; result: Todo }
  'todo.delete': { params: TodoDeleteParams; result: Empty }
  'todo.dispatch_preview': { params: TodoDispatchPreviewParams; result: TodoDispatchPreviewResult }
  'todo.dispatch': { params: TodoDispatchParams; result: TodoDispatchResult }
  'todo.repeat_now': { params: TodoIdParams; result: Todo }
  'todo.history': { params: TodoHistoryParams; result: TodoHistoryResult }
  'todo.repeat_preview': { params: TodoRepeatPreviewParams; result: TodoRepeatPreviewResult }
  'todo.state_get': { params: RepeatStateGetParams; result: RepeatStateGetResult }
  'todo.state_set': { params: RepeatStateSetParams; result: RepeatStateSetResult }
  'todo.state_delete': { params: RepeatStateDeleteParams; result: RepeatStateDeleteResult }
  'todo.state_list': { params: RepeatStateListParams; result: RepeatStateListResult }
  'todo.state_unseen': { params: RepeatStateUnseenParams; result: RepeatStateUnseenResult }
  'todo.state_clear': { params: RepeatStateClearParams; result: RepeatStateClearResult }
  'rule.list': { params: RuleListParams; result: RuleListResult }
  'rule.add': { params: RuleAddParams; result: Rule }
  'rule.update': { params: RuleUpdateParams; result: Rule }
  'rule.delete': { params: RuleDeleteParams; result: Empty }
  'rule.preview': { params: RulePreviewParams; result: RulePreviewResult }
  'flow.list': { params: Empty; result: FlowListResult }
  'flow.get': { params: FlowIdParams; result: Flow }
  'flow.validate': { params: FlowValidateParams; result: FlowValidateResult }
  'flow.put': { params: FlowPutParams; result: Flow }
  'flow.delete': { params: FlowIdParams; result: Empty }
  'flow.start': { params: FlowStartParams; result: FlowStartResult }
  'flow.runs': { params: FlowRunsParams; result: FlowRunsResult }
  'flow.run_get': { params: FlowRunGetParams; result: FlowRunGetResult }
  'flow.run_pause': { params: FlowRunIdParams; result: FlowRun }
  'flow.run_resume': { params: FlowRunResumeParams; result: FlowRun }
  'flow.draft': { params: FlowDraftParams; result: FlowDraftResult }
  'flow.checks': { params: FlowChecksParams; result: FlowChecksResult }
  'flow.gate_answer': { params: FlowGateAnswerParams; result: FlowRun }
  'flow.run_cancel': { params: FlowRunIdParams; result: FlowRun }
  'flow.config_get': { params: Empty; result: FlowConfigGetResult }
  'flow.config_set': { params: FlowConfigSetParams; result: FlowConfigGetResult }
  'rule.extract': { params: RuleExtractParams; result: RuleExtractResult }
  'rule.extract_runs': { params: RuleExtractRunsParams; result: RuleExtractRunsResult }
  'node.mirror_link_code': { params: Empty; result: NodeMirrorLinkCodeResult }
  'mirror.status': { params: Empty; result: MirrorStatus }
  'mirror.spawn': { params: MirrorSpawnParams; result: MirrorSpawnResult }
  'mirror.send': { params: MirrorSendParams; result: Empty }
  'mirror.respond': { params: MirrorRespondParams; result: Empty }
  'mirror.cancel': { params: MirrorCancelParams; result: Empty }
  'mirror.set_settings': { params: MirrorSetSettingsParams; result: MirrorSetSettingsResult }
  'mirror.shutdown': { params: MirrorRunParams; result: Empty }
  'mirror.forget': { params: MirrorRunParams; result: Empty }
  'mirror.attach': { params: MirrorAttachParams; result: MirrorAttachResult }
  'mirror.ack': { params: MirrorAckParams; result: Empty }
  'mirror.result': { params: MirrorResultParams; result: Empty }
  'mirror.tool_list': { params: MirrorToolListParams; result: MirrorToolListResult }
  'mirror.tool_call': { params: MirrorToolCallParams; result: MirrorToolCallResult }
  'mirror.tool_cancel': { params: MirrorToolCancelParams; result: Empty }
  'mirror.check_start': { params: MirrorCheckStartParams; result: MirrorCheckStartResult }
  'mirror.check_get': { params: MirrorCheckIdParams; result: MirrorCheck }
  'mirror.check_cancel': { params: MirrorCheckIdParams; result: Empty }
  'mirror.scope_get': { params: MirrorScopeGetParams; result: MirrorScopeGetResult }
  'mirror.scope_set': { params: MirrorScopeSetParams; result: MirrorScope }
  'mirror.link': { params: MirrorLinkParams; result: MirrorLink }
  'mirror.link_set': { params: MirrorLinkSetParams; result: MirrorLink }
  'mirror.links': { params: Empty; result: MirrorLinksResult }
  'mirror.unlink': { params: MirrorUnlinkParams; result: Empty }
  'twin.get': { params: TwinGetParams; result: TwinGetResult }
  'twin.set': { params: TwinSetParams; result: TwinGetResult }
  'twin.wake': { params: Empty; result: Empty }
  'twin.dry_run': { params: Empty; result: TwinDryRunResult }
  'twin.runs': { params: TwinRunsParams; result: TwinRunsResult }
  'twin.stats': { params: TwinStatsParams; result: TwinStatsResult }
  'twin.delete_runs': { params: TwinDeleteRunsParams; result: TwinDeleteRunsResult }
  'twin.questions': { params: TwinQuestionsParams; result: TwinQuestionsResult }
  'twin.answer': { params: TwinAnswerParams; result: TwinQuestion }
  'twin.link': { params: TwinLinkParams; result: TwinLink }
  'twin.links': { params: Empty; result: TwinLinksResult }
  'twin.unlink': { params: TwinUnlinkParams; result: Empty }
  'twin.peer_status': { params: Empty; result: TwinPeerStatus }
  'blob.put_begin': { params: BlobPutBeginParams; result: BlobPutBeginResult }
  'blob.put_chunk': { params: BlobPutChunkParams; result: Empty }
  'blob.put_end': { params: BlobIdParams; result: AttachmentRef }
  'blob.get': { params: BlobGetParams; result: BlobGetResult }
  'blob.discard': { params: BlobIdParams; result: Empty }
  'permission.respond': { params: PermissionRespondParams; result: Empty }
  'permission.list': { params: PermissionListParams; result: PermissionListResult }
  'preview.open': { params: PreviewOpenParams; result: PreviewOpenResult }
  'preview.close': { params: PreviewCloseParams; result: Empty }
  'preview.list': { params: Empty; result: PreviewListResult }
  'preview.ports': { params: PreviewPortsParams; result: PreviewPortsResult }
  'preview.set_port_allowed': {
    params: PreviewSetPortAllowedParams
    result: PreviewSetPortAllowedResult
  }
}

/** D→C 通知方法（没有响应）。 */
export interface NotificationMethods {
  'pair.ack': { params: PairAck }
  'node.update_changed': { params: NodeUpdateChanged }
  'node.enroll_requested': { params: EnrollInfo }
  'node.enroll_resolved': { params: NodeEnrollResolved }
  'node.security_event': { params: NodeSecurityEvent }
  'agent.changed': { params: AgentListResult }
  'agent.usage_changed': { params: AgentUsageResult }
  'workspace.changed': { params: WorkspaceChanged }
  'job.progress': { params: JobProgress }
  'job.done': { params: JobDone }
  'session.event': { params: SessionEvent }
  'session.changed': { params: SessionChanged }
  'todo.changed': { params: TodoChanged }
  'todo.event': { params: TodoEventNotice }
  'todo.state_changed': { params: RepeatStateChanged }
  'rule.changed': { params: RuleChanged }
  'flow.changed': { params: FlowChanged }
  'flow.run_changed': { params: FlowRunChanged }
  'flow.config_changed': { params: FlowConfigChanged }
  'flow.run_exec': { params: FlowRunExec }
  'rule.extract_done': { params: RuleExtractDone }
  'mirror.event': { params: MirrorEventNotice }
  'mirror.call': { params: MirrorCall }
  'mirror.call_cancel': { params: MirrorCallCancel }
  'mirror.status_changed': { params: Empty }
  'mirror.check_done': { params: MirrorCheck }
  'mirror.changed': { params: Empty }
  'twin.changed': { params: TwinChanged }
  'twin.question': { params: TwinQuestionNotice }
  'permission.request': { params: PermissionRequest }
  'permission.resolved': { params: PermissionResolved }
}

export type RequestMethodName = keyof RequestMethods
export type NotificationMethodName = keyof NotificationMethods
