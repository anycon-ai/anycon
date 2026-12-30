/**
 * 常量。全部镜像 `crates/protocol`，`constants.test.ts` 会解析 Rust 源码做漂移检查：
 * Rust 侧的常量变更时需要同步更新这里。
 */

/** 内层 JSON-RPC 协议版本。相邻 minor 兼容，0.x 阶段可 break。 */
export const PROTOCOL_VERSION = 1
/** 外层信封版本。极少改动。 */
export const ENVELOPE_VERSION = 1

/** 本地直连的端口范围 `[起始端口, 结束端口]`，包含两端。 */
export const DIRECT_PORTS = [18900, 18909] as const
/** 本地直连 WebSocket 的请求路径。 */
export const DIRECT_PATH = '/v1/direct'

/** 短码字母表：大写字母数字去掉 0 O 1 I L。 */
export const PAIR_CODE_ALPHABET = '23456789ABCDEFGHJKMNPQRSTUVWXYZ'
/** 短码长度：8 位（约 40 bit），`anycon pair --short` 生成的；只适合自建 hub，经不信任的 hub 配对不要用。 */
export const PAIR_CODE_LEN = 8
/** 长短码长度：16 位（约 79 bit），`anycon pair` 的**默认**长度，链接 / 二维码 / `--json` 都是它。与 `crates/crypto` 的 `PAIR_CODE_LEN_LONG` 一致。 */
export const PAIR_CODE_LEN_LONG = 16

/** WebSocket close code。 */
export const CLOSE_CODE = {
  /** 同一设备的新连接顶掉了这条。不要自动重连，否则两条连接会互相踢。 */
  SUPERSEDED: 4001,
  /** hub 优雅关停。1–3 秒抖动后重连，而不是指数退避。 */
  RESTARTING: 4002,
  /** 接收太慢，发送缓冲持续满。 */
  SLOW_CONSUMER: 4003,
  /** 设备已被吊销。 */
  REVOKED: 4004,
  /** 第一帧 auth 超时。 */
  AUTH_TIMEOUT: 4005,
  /** 账号被 hub 的运营者停用（docs/spec/hub.md § 2.7）。不清凭据，停止自动重连或长退避；恢复后凭原来的 token 重连。 */
  SUSPENDED: 4006,
  /** 节点关闭了本地直连，清掉直连标记并回退到 hub（ADR-80）。 */
  DIRECT_DISABLED: 4010,
} as const

/** 内层方法名。`域.动作`。键名与 `crates/protocol/src/methods.rs` 的常量名一致。 */
export const METHODS = {
  // pairing（握手刚完成、PairDone 之后，daemon → joiner 的第一条加密通知；joiner 收到并校验后才落盘）
  /** D→C notification，params = PairAck */
  PAIR_ACK: 'pair.ack',

  // node
  NODE_INFO: 'node.info',
  NODE_UPDATE: 'node.update',
  NODE_UPDATE_CHECK: 'node.update_check',
  NODE_UPDATE_CHANGED: 'node.update_changed',
  NODE_DIRECT_OPEN: 'node.direct_open',
  NODE_DIRECT_CLOSE: 'node.direct_close',
  NODE_DEVICES: 'node.devices',
  NODE_REVOKE_DEVICE: 'node.revoke_device',
  NODE_PAIR_BEGIN: 'node.pair_begin',
  NODE_STATS: 'node.stats',
  NODE_DOCTOR: 'node.doctor',
  NODE_AUDIT: 'node.audit',
  NODE_SET_AGENT_DEFAULTS: 'node.set_agent_defaults',
  /** 可以远程查看的配置项（白名单，ADR-43）。 */
  NODE_GET_CONFIG: 'node.get_config',
  /** 远程修改白名单里的配置项；安全相关的键收紧随意，放宽要节点口令（ADR-43、ADR-75）。 */
  NODE_SET_CONFIG: 'node.set_config',
  /** 新建或整体替换一个判断后端（params = NodeSetJudgeBackendParams → JudgeInfo）；`kind = api` 要节点口令。 */
  NODE_SET_JUDGE_BACKEND: 'node.set_judge_backend',
  /** 删除一个判断后端，并清掉指向它的 `judge.extract` / `triage` / `advisor`（params = NodeDeleteJudgeBackendParams → JudgeInfo）。 */
  NODE_DELETE_JUDGE_BACKEND: 'node.delete_judge_backend',
  /** daemon 日志文件的尾部。 */
  NODE_LOGS: 'node.logs',

  // 账号内接入（ADR-36）
  /** 进行中的接入会话。 */
  NODE_ENROLL_LIST: 'node.enroll_list',
  /** 批准一个接入请求：`code` 返回 6 位码，`scan` 带二维码里的密钥。 */
  NODE_ENROLL_APPROVE: 'node.enroll_approve',
  NODE_ENROLL_DENY: 'node.enroll_deny',
  /** 主动生成 6 位接入码（「添加设备」、`anycon pair --enroll`）。 */
  NODE_ENROLL_CODE: 'node.enroll_code',
  NODE_ENROLL_STATUS: 'node.enroll_status',
  NODE_SET_ENROLL_PASSWORD: 'node.set_enroll_password',
  NODE_SET_ENROLL_ENABLED: 'node.set_enroll_enabled',
  /** D→C notification，params = EnrollInfo */
  NODE_ENROLL_REQUESTED: 'node.enroll_requested',
  /** D→C notification，params = NodeEnrollResolved */
  NODE_ENROLL_RESOLVED: 'node.enroll_resolved',
  /** 开一次只接受 Twin 设备的短码配对（docs/spec/daemon.md § 27.2）。 */
  NODE_TWIN_LINK_CODE: 'node.twin_link_code',
  /** D→C notification，params = NodeSecurityEvent */
  NODE_SECURITY_EVENT: 'node.security_event',

  // agent
  AGENT_LIST: 'agent.list',
  AGENT_DIAGNOSE: 'agent.diagnose',
  /** D→C notification，params = AgentListResult */
  AGENT_CHANGED: 'agent.changed',
  AGENT_USAGE: 'agent.usage',
  /** D→C notification，params = AgentUsageResult（整份替换） */
  AGENT_USAGE_CHANGED: 'agent.usage_changed',

  // workspace
  WORKSPACE_LIST: 'workspace.list',
  WORKSPACE_CREATE: 'workspace.create',
  WORKSPACE_CLONE: 'workspace.clone',
  WORKSPACE_RENAME: 'workspace.rename',
  WORKSPACE_TRASH: 'workspace.trash',
  WORKSPACE_TRASH_LIST: 'workspace.trash_list',
  WORKSPACE_RESTORE: 'workspace.restore',
  WORKSPACE_PURGE: 'workspace.purge',
  /** 把本机已有目录关联为项目（params = WorkspaceLinkParams → Project）。 */
  WORKSPACE_LINK: 'workspace.link',
  /** 解除关联（不删除目录；params = WorkspaceNameParams）。 */
  WORKSPACE_UNLINK: 'workspace.unlink',
  /** 列本机目录供选择（params = WorkspaceBrowseParams → WorkspaceBrowseResult）。 */
  WORKSPACE_BROWSE: 'workspace.browse',
  /** 列项目的分支（params = WorkspaceBranchesParams → WorkspaceBranchesResult，ADR-34）。 */
  WORKSPACE_BRANCHES: 'workspace.branches',
  /** 列 anycon 建的 worktree（params = WorkspaceWorktreesParams → WorkspaceWorktreesResult）。 */
  WORKSPACE_WORKTREES: 'workspace.worktrees',
  /** 删掉一个已保留 / 没有会话的 worktree（params = WorkspaceRemoveWorktreeParams）。 */
  WORKSPACE_REMOVE_WORKTREE: 'workspace.remove_worktree',
  /** D→C notification */
  WORKSPACE_CHANGED: 'workspace.changed',
  /** D→C notification */
  JOB_PROGRESS: 'job.progress',
  /** D→C notification */
  JOB_DONE: 'job.done',
  JOB_CANCEL: 'job.cancel',

  // fs
  FS_LIST: 'fs.list',
  FS_READ: 'fs.read',

  // session
  SESSION_LIST: 'session.list',
  SESSION_GET: 'session.get',
  SESSION_CREATE: 'session.create',
  SESSION_REWIND: 'session.rewind',
  SESSION_REWIND_CHECK: 'session.rewind_check',
  SESSION_FORK: 'session.fork',
  SESSION_FORK_CHECK: 'session.fork_check',
  SESSION_IMPORT_LIST: 'session.import_list',
  SESSION_IMPORT: 'session.import',
  SESSION_SEND: 'session.send',
  SESSION_CANCEL: 'session.cancel',
  /** 人确认：下一次续接可以把对话交给 agent 现在登录的账号（`error` 的 `account_switch_required`） */
  SESSION_ALLOW_ACCOUNT_SWITCH: 'session.allow_account_switch',
  /** 停掉一个后台任务；agent 支持时（`AgentCapabilities.task_control`） */
  SESSION_TASK_STOP: 'session.task_stop',
  /** 读一个后台 shell 的输出（最后一段）；agent 支持时 */
  SESSION_TASK_OUTPUT: 'session.task_output',
  SESSION_SET_SETTINGS: 'session.set_settings',
  SESSION_WATCH: 'session.watch',
  SESSION_UNWATCH: 'session.unwatch',
  SESSION_HISTORY: 'session.history',
  /** D→C notification，params = SessionEvent */
  SESSION_EVENT: 'session.event',
  /** D→C notification，params = SessionChanged */
  SESSION_CHANGED: 'session.changed',
  SESSION_RENAME: 'session.rename',
  SESSION_ARCHIVE: 'session.archive',
  SESSION_UNARCHIVE: 'session.unarchive',
  SESSION_SET_MARKS: 'session.set_marks',
  SESSION_MARK_READ: 'session.mark_read',
  SESSION_DELETE: 'session.delete',
  SESSION_RESTART: 'session.restart',
  SESSION_SEARCH: 'session.search',
  SESSION_PROMOTE: 'session.promote',
  /** params = SessionGitStatusParams → SessionGitStatus（ADR-34） */
  SESSION_GIT_STATUS: 'session.git_status',
  /** params = SessionDiffParams → SessionDiffResult */
  SESSION_DIFF: 'session.diff',
  /** params = SessionSyncBaseParams → SessionSyncBaseResult */
  SESSION_SYNC_BASE: 'session.sync_base',
  /** params = SessionReadFileParams → FsReadResult；会话里「读文件」调用读的图片 / 文本，只读 */
  SESSION_READ_FILE: 'session.read_file',

  // 集成
  INTEGRATION_STATUS: 'integration.status',
  INTEGRATION_INBOX: 'integration.inbox',
  INTEGRATION_ACCEPT: 'integration.accept',
  INTEGRATION_IGNORE: 'integration.ignore',
  INTEGRATION_PAUSE: 'integration.pause',
  INTEGRATION_REPLY: 'integration.reply',

  // todo（清单）
  /** params = TodoListParams → TodoListResult */
  TODO_LIST: 'todo.list',
  /** params = TodoIdParams → Todo；只读 */
  TODO_GET: 'todo.get',
  /** params = TodoAddParams → Todo；按 `id` 幂等：已存在时原样返回已有的那一项 */
  TODO_ADD: 'todo.add',
  /** params = TodoUpdateParams → Todo；关闭时 `if_active_run` 不满足 → `invalid`（`reason = 'run_active'`，`data.run_id`） */
  TODO_UPDATE: 'todo.update',
  /** params = TodoDeleteParams；`if_updated_ms` 对不上 → `invalid`（`reason = 'changed'`，`data.updated_ms`）；`if_active_run` 同 `todo.update` */
  TODO_DELETE: 'todo.delete',
  /** D→C notification，params = TodoChanged */
  TODO_CHANGED: 'todo.changed',
  /** params = TodoDispatchPreviewParams → TodoDispatchPreviewResult；只读：此刻派发会发出的第一条消息 */
  TODO_DISPATCH_PREVIEW: 'todo.dispatch_preview',
  /** params = TodoDispatchParams → TodoDispatchResult */
  TODO_DISPATCH: 'todo.dispatch',
  /** params = TodoIdParams → Todo（新复制出的一项）；现在执行一次周期项，不动它的下一次时间；只由人调用 */
  TODO_REPEAT_NOW: 'todo.repeat_now',
  /** params = TodoHistoryParams → TodoHistoryResult */
  TODO_HISTORY: 'todo.history',
  /** D→C notification，params = TodoEventNotice */
  TODO_EVENT: 'todo.event',
  /** params = TodoRepeatPreviewParams → TodoRepeatPreviewResult；只读：模板复制出来的下一项交给 Twin 时的第一条消息，分段 */
  TODO_REPEAT_PREVIEW: 'todo.repeat_preview',
  // 周期项的跨次状态（docs/spec/daemon.md § 26.11）：`id` 是模板或它复制出来的某一项；键和值是用户内容
  /** params = RepeatStateGetParams → RepeatStateGetResult */
  TODO_STATE_GET: 'todo.state_get',
  /** params = RepeatStateSetParams → RepeatStateSetResult */
  TODO_STATE_SET: 'todo.state_set',
  /** params = RepeatStateDeleteParams → RepeatStateDeleteResult */
  TODO_STATE_DELETE: 'todo.state_delete',
  /** params = RepeatStateListParams → RepeatStateListResult */
  TODO_STATE_LIST: 'todo.state_list',
  /** params = RepeatStateUnseenParams → RepeatStateUnseenResult */
  TODO_STATE_UNSEEN: 'todo.state_unseen',
  /** params = RepeatStateClearParams → RepeatStateClearResult；只由人调用 */
  TODO_STATE_CLEAR: 'todo.state_clear',
  /** D→C notification，params = RepeatStateChanged（只有模板 id 和条数） */
  TODO_STATE_CHANGED: 'todo.state_changed',

  // rule（决策档案，docs/spec/daemon.md § 23）
  /** params = RuleListParams → RuleListResult */
  RULE_LIST: 'rule.list',
  /** params = RuleAddParams → Rule；按 `id` 幂等：已存在时原样返回已有的那一条 */
  RULE_ADD: 'rule.add',
  /** params = RuleUpdateParams → Rule；`if_updated_ms` 对不上 → `invalid`（`reason = 'changed'`，`data.updated_ms`） */
  RULE_UPDATE: 'rule.update',
  /** params = RuleDeleteParams；`if_updated_ms` 同 `rule.update` */
  RULE_DELETE: 'rule.delete',
  /** params = RulePreviewParams → RulePreviewResult；只读：现在开一个这个项目的会话会注入的那段文字 */
  RULE_PREVIEW: 'rule.preview',
  /** D→C notification，params = RuleChanged */
  RULE_CHANGED: 'rule.changed',
  /** params = RuleExtractParams → RuleExtractResult */
  RULE_EXTRACT: 'rule.extract',
  /** params = RuleExtractRunsParams → RuleExtractRunsResult */
  RULE_EXTRACT_RUNS: 'rule.extract_runs',
  /** D→C notification，params = RuleExtractDone */
  RULE_EXTRACT_DONE: 'rule.extract_done',

  // flow（流程，docs/spec/daemon.md § 30）
  /** params = {} → FlowListResult；内置模板在前，人保存的按 `updated_ms` 从新到旧 */
  FLOW_LIST: 'flow.list',
  /** params = FlowIdParams → Flow */
  FLOW_GET: 'flow.get',
  /** params = FlowValidateParams → FlowValidateResult；只校验，不保存 */
  FLOW_VALIDATE: 'flow.validate',
  /** params = FlowPutParams → Flow；按 `flow.id` 新建或整份替换，只由人调 */
  FLOW_PUT: 'flow.put',
  /** params = FlowIdParams；只由人调，内置模板不能删 */
  FLOW_DELETE: 'flow.delete',
  /** D→C notification，params = FlowChanged */
  FLOW_CHANGED: 'flow.changed',
  /** params = FlowStartParams → FlowStartResult；在一项清单项上开始一次运行，按 `run_id` 幂等，只由人调 */
  FLOW_START: 'flow.start',
  /** params = FlowRunsParams → FlowRunsResult */
  FLOW_RUNS: 'flow.runs',
  /** params = FlowRunGetParams → FlowRunGetResult；运行、开始时的快照和执行记录 */
  FLOW_RUN_GET: 'flow.run_get',
  /** params = FlowRunIdParams → FlowRun；取消一次没结束的运行，只由人调 */
  FLOW_RUN_PAUSE: 'flow.run_pause',
  FLOW_RUN_RESUME: 'flow.run_resume',
  FLOW_DRAFT: 'flow.draft',
  FLOW_CHECKS: 'flow.checks',
  FLOW_GATE_ANSWER: 'flow.gate_answer',
  FLOW_RUN_CANCEL: 'flow.run_cancel',
  /** params = {} → FlowConfigGetResult */
  FLOW_CONFIG_GET: 'flow.config_get',
  /** params = FlowConfigSetParams → FlowConfigGetResult；只由人调 */
  FLOW_CONFIG_SET: 'flow.config_set',
  /** D→C notification，params = FlowRunChanged */
  FLOW_RUN_CHANGED: 'flow.run_changed',
  /** D→C notification，params = FlowConfigChanged */
  FLOW_CONFIG_CHANGED: 'flow.config_changed',
  /** D→C notification，params = FlowRunExec；一次运行多了一条执行，或者一条执行变了 */
  FLOW_RUN_EXEC: 'flow.run_exec',

  // Twin
  NODE_MIRROR_LINK_CODE: 'node.mirror_link_code',
  MIRROR_STATUS: 'mirror.status',
  MIRROR_SPAWN: 'mirror.spawn',
  MIRROR_SEND: 'mirror.send',
  MIRROR_RESPOND: 'mirror.respond',
  MIRROR_CANCEL: 'mirror.cancel',
  MIRROR_SET_SETTINGS: 'mirror.set_settings',
  MIRROR_SHUTDOWN: 'mirror.shutdown',
  MIRROR_FORGET: 'mirror.forget',
  MIRROR_ATTACH: 'mirror.attach',
  MIRROR_ACK: 'mirror.ack',
  MIRROR_RESULT: 'mirror.result',
  MIRROR_TOOL_LIST: 'mirror.tool_list',
  MIRROR_TOOL_CALL: 'mirror.tool_call',
  MIRROR_TOOL_CANCEL: 'mirror.tool_cancel',
  MIRROR_EVENT: 'mirror.event',
  MIRROR_CALL: 'mirror.call',
  MIRROR_CALL_CANCEL: 'mirror.call_cancel',
  MIRROR_STATUS_CHANGED: 'mirror.status_changed',
  /** B→A，在源节点上执行一次远程检查（docs/spec/daemon.md § 30.22） */
  MIRROR_CHECK_START: 'mirror.check_start',
  MIRROR_CHECK_GET: 'mirror.check_get',
  MIRROR_CHECK_CANCEL: 'mirror.check_cancel',
  /** A→发起的那台镜像设备 notification，params = MirrorCheck */
  MIRROR_CHECK_DONE: 'mirror.check_done',
  MIRROR_SCOPE_GET: 'mirror.scope_get',
  MIRROR_SCOPE_SET: 'mirror.scope_set',
  MIRROR_LINK: 'mirror.link',
  MIRROR_LINK_SET: 'mirror.link_set',
  MIRROR_LINKS: 'mirror.links',
  MIRROR_UNLINK: 'mirror.unlink',
  MIRROR_CHANGED: 'mirror.changed',
  TWIN_GET: 'twin.get',
  TWIN_SET: 'twin.set',
  TWIN_WAKE: 'twin.wake',
  TWIN_DRY_RUN: 'twin.dry_run',
  TWIN_RUNS: 'twin.runs',
  TWIN_STATS: 'twin.stats',
  /** params = TwinDeleteRunsParams → TwinDeleteRunsResult：删除一段时间里开始的、已结束的运行记录；只由人调。 */
  TWIN_DELETE_RUNS: 'twin.delete_runs',
  TWIN_QUESTIONS: 'twin.questions',
  TWIN_ANSWER: 'twin.answer',
  TWIN_CHANGED: 'twin.changed',
  TWIN_QUESTION: 'twin.question',
  // Twin 连接（docs/spec/daemon.md § 27）
  TWIN_LINK: 'twin.link',
  TWIN_LINKS: 'twin.links',
  TWIN_UNLINK: 'twin.unlink',
  /** B 上：对这条 Twin 连接开放了什么、还剩多少（只给调用的这条连接自己的）。 */
  TWIN_PEER_STATUS: 'twin.peer_status',

  // blob（附件，ADR-35）
  /** params = BlobPutBeginParams → BlobPutBeginResult */
  BLOB_PUT_BEGIN: 'blob.put_begin',
  /** params = BlobPutChunkParams */
  BLOB_PUT_CHUNK: 'blob.put_chunk',
  /** params = BlobIdParams → AttachmentRef */
  BLOB_PUT_END: 'blob.put_end',
  /** params = BlobGetParams → BlobGetResult */
  BLOB_GET: 'blob.get',
  /** params = BlobIdParams */
  BLOB_DISCARD: 'blob.discard',

  // permission
  /** D→C notification，params = PermissionRequest */
  PERMISSION_REQUEST: 'permission.request',
  PERMISSION_RESPOND: 'permission.respond',
  /** D→C notification，params = PermissionResolved */
  PERMISSION_RESOLVED: 'permission.resolved',
  PERMISSION_LIST: 'permission.list',

  // dev server 预览（ADR-39）。隧道本身不走 JSON-RPC，见 `preview.ts`。
  /** 为本机端口签发预览票据（params = PreviewOpenParams → PreviewOpenResult）。 */
  PREVIEW_OPEN: 'preview.open',
  /** 作废一个 label 的全部票据并断开隧道（params = PreviewCloseParams）。 */
  PREVIEW_CLOSE: 'preview.close',
  /** 未过期的票据（→ PreviewListResult）。 */
  PREVIEW_LIST: 'preview.list',
  /** 可以预览的本机端口（params = PreviewPortsParams → PreviewPortsResult）。 */
  PREVIEW_PORTS: 'preview.ports',
  /** 把一个端口加进 / 移出 `preview.allow_ports`（params = PreviewSetPortAllowedParams → PreviewSetPortAllowedResult）。 */
  PREVIEW_SET_PORT_ALLOWED: 'preview.set_port_allowed',
} as const

export type MethodName = (typeof METHODS)[keyof typeof METHODS]

/**
 * `ErrorCode` → JSON-RPC 数字 code（`crates/protocol/src/error.rs` 的 `rpc_code`）。
 * 客户端只应依赖 `error.data.code`；数字 code 仅在对端没带 `data` 时做兜底。
 */
export const ERROR_CODE_NUMBERS = {
  invalid: -32602,
  invalid_settings: -32001,
  agent_unavailable: -32002,
  node_busy: -32003,
  busy: -32004,
  already_resolved: -32005,
  exists: -32006,
  not_found: -32007,
  forbidden: -32008,
  unsupported: -32009,
  protocol_mismatch: -32010,
  internal: -32603,
} as const
