/**
 * 一个节点（daemon）的客户端视图：`info()` / `agents` / `projects` / `sessions`，
 * 以及 daemon → 客户端的通知分发（`session.event`、`permission.request`、`job.*` ……）。
 */
import {
  METHODS,
  PROTOCOL_VERSION,
  type AgentInfo,
  type AttachmentRef,
  type AgentListResult,
  type ClearableSetting,
  type FlowChanged,
  type FlowChecksParams,
  type FlowConfigSetParams,
  type FlowDraftParams,
  type FlowGateAnswerParams,
  type FlowPutParams,
  type FlowRunChanged,
  type FlowRunExec,
  type FlowRunGetParams,
  type FlowRunResumeParams,
  type FlowRunsParams,
  type FlowStartParams,
  type FlowValidateParams,
  type IntegrationAcceptParams,
  type IntegrationInboxParams,
  type IntegrationReplyParams,
  type JobDone,
  type JobProgress,
  type NodeInfo,
  type NodeUpdateChanged,
  type NodeUpdateStatus,
  type NodeTwinLinkCodeResult,
  type PermissionRequest,
  type PermissionResolved,
  type Project,
  type RequestMethodName,
  type RequestMethods,
  type RequestOptions,
  type SessionChanged,
  type SessionEvent,
  type SessionImportListParams,
  type SessionImportListResult,
  type SessionImportParams,
  type SessionListParams,
  type SessionSettings,
  type SessionSummary,
  type SessionWorkspace,
  type Rule,
  type RuleAddParams,
  type RuleChanged,
  type RuleExtractDone,
  type RuleExtractResult,
  type ExtractRun,
  type RuleListParams,
  type RuleListResult,
  type RulePreviewParams,
  type RulePreviewResult,
  type RuleUpdateParams,
  type TwinAnswerParams,
  type TwinChanged,
  type TwinDryRunResult,
  type TwinGetParams,
  type TwinGetResult,
  type TwinLink,
  type TwinLinkParams,
  type TwinLinksResult,
  type TwinPeerStatus,
  type TwinQuestion,
  type TwinQuestionNotice,
  type TwinQuestionsParams,
  type TwinQuestionsResult,
  type TwinRunsParams,
  type TwinRunsResult,
  type TwinStatsParams,
  type TwinDeleteRunsParams,
  type TwinDeleteRunsResult,
  type TwinStatsResult,
  type TwinSetParams,
  type TwinUnlinkParams,
  type Todo,
  type TodoAddParams,
  type TodoChanged,
  type TodoDispatchParams,
  type TodoDispatchPreviewParams,
  type TodoDispatchPreviewResult,
  type TodoDispatchResult,
  type TodoEventNotice,
  type TodoHistoryParams,
  type TodoHistoryResult,
  type TodoListParams,
  type TodoListResult,
  type TodoRepeatPreviewParams,
  type TodoRepeatPreviewResult,
  type TodoUpdateParams,
  type RepeatStateChanged,
  type RepeatStateClearResult,
  type RepeatStateDeleteResult,
  type RepeatStateGetResult,
  type RepeatStateListParams,
  type RepeatStateListResult,
  type RepeatStateSetResult,
  type RepeatStateUnseenResult,
  type WorkspaceBranchesResult,
  type WorkspaceBrowseResult,
  type WorkspaceChanged,
  type SearchHit,
  type TrashEntry,
  type WorktreeInfo,
} from '@anycon/protocol'

import {
  downloadAttachment,
  raceAbort,
  resolveFileMime,
  resolveImageMime,
  uploadBlob,
  type DownloadOptions,
  type DownloadedAttachment,
  type UploadFileOptions,
  type UploadImageOptions,
} from './attachments.js'
import type { Client } from './client.js'
import { Emitter } from './emitter.js'
import {
  AnyconError,
  NodeOffline,
  NodeRejected,
  ProtocolMismatch,
  RpcError,
  mapRpcError,
} from './errors.js'
import type { LinkState, NodeLink } from './link.js'
import { decisionToParams, type PermissionPolicy } from './permissions.js'
import { Session, randomId } from './session.js'

export interface NodeEvents {
  /** 与节点的端到端通道建立（含每次重连后）。 */
  online: []
  /** 通道断开（节点下线、hub 断线、重新握手开始）。 */
  offline: []
  state: [state: LinkState]
  /**
   * 非致命的通道问题：hub 丢了我们的信封（`dropped`：分片后仍超限 / 配对关系不对）。进行中的请求已经
   * 失败，通道会重新握手；这里让调用方有机会记录。限速（`rate_limited`）和背压（`backpressure`）不走这里：
   * hub 不丢信封，SDK 暂停、等一会儿再按序重发，请求照常完成。
   */
  error: [error: Error]
  /** `node.close()` 或 client 关闭：进行中的事件流会因此失败。 */
  closed: []
  session_changed: [SessionChanged]
  permission: [PermissionRequest]
  permission_resolved: [PermissionResolved]
  /**
   * 权限策略没能答复这个请求：策略回调抛了异常，或它的决定无法执行（比如 `'allow'` 但请求里没有 `allow_once`）。
   * 请求照常走超时 deny（`permissionTimeoutMs`）；这里让调用方有机会记录 / 报警，而不是悄悄吞掉。
   */
  permission_error: [error: unknown, request: PermissionRequest]
  agent_changed: [AgentListResult]
  workspace_changed: [WorkspaceChanged]
  update_changed: [NodeUpdateChanged]
  /** 清单有项被新建、修改或删除（`todo.changed`，发给所有在线客户端，包括发起的那一个）。 */
  todo_changed: [TodoChanged]
  /** 清单项的「经过」多了一条（`todo.event`，docs/spec/daemon.md § 22；发给所有在线客户端）。`text` 是 agent 写的，按不可信内容渲染。 */
  todo_event: [TodoEventNotice]
  /**
   * 一个周期项（模板）的跨次状态被写、删或清空（`todo.state_changed`，docs/spec/daemon.md § 26.11）：只有模板 id 和条数，
   * 不带键和值；要看内容用 `node.todos.stateList`。
   */
  todo_state_changed: [RepeatStateChanged]
  /** 规则有一条被新建、修改或删除（`rule.changed`，docs/spec/daemon.md § 23；发给所有在线客户端，包括发起的那一个）。`last_injected_ms` 和 `last_referenced_ms` 的变化不通知；daemon 标过期、人恢复时通知。 */
  rule_changed: [RuleChanged]
  /** 一次提炼结束，按 run.id 对应发起的调用；所有在线客户端都会收到。 */
  rule_extract_done: [RuleExtractDone]
  // Twin 状态和问题变化，包含别的设备的回答和作废。
  twin_changed: [TwinChanged]
  twin_question: [TwinQuestionNotice]
  flow_changed: [FlowChanged]
  flow_run_changed: [FlowRunChanged]
  /** 一次执行的完整记录（docs/protocol.md § 5.11），按 `(run_id, exec.seq)` 替换。 */
  flow_run_exec: [FlowRunExec]
}

export interface NodeOptions {
  onPermission?: PermissionPolicy
  /** SDK 代答 deny 前等多久。默认 10 分钟。 */
  permissionTimeoutMs?: number
}

export interface CreateSessionParams {
  agent: string
  /** 项目名；省略 = scratch 会话。 */
  project?: string
  /** 值来自 `agents.list()`：model / thinking / mode / options / env ……不传的取节点默认。 */
  settings?: SessionSettings
  /** 只对这个会话生效的权限策略，覆盖 `connect()` 的。 */
  onPermission?: PermissionPolicy
  /**
   * 在哪里工作（ADR-34）。不传 = 在项目目录本身工作（线路上缺省 `{ mode: 'local' }`；SDK 不替调用方读节点的
   * `worktree.default`）。`{ mode: 'worktree', base?, branch? }` 让 daemon 新建 worktree 和分支，`create()` 返回时
   * `session.worktree.state` 是 `creating`，建好之后才拉起 agent。项目不是 `worktree_ready` → `RpcError`
   * （`invalid`，`data.reason = 'not_worktree_ready'`），分支已存在 → `exists`，`base` 解析不了 → `invalid`（`bad_base`）。
   */
  workspace?: SessionWorkspace
  /**
   * 创建后立即发送的第一条消息。SDK 为它生成 `message_id`（uuid v4）；空串当作没有。
   * `create()` 不替你收这个 turn 的事件：要看它，创建后马上 `session.events({ fromSeq: 0 })`
   * （`events()` 会从历史补齐已经发生的），权限策略也要等会话有进行中的 `events()` / `send()` 才会代答。
   */
  prompt?: string
  /**
   * 第一条消息的附件（`node.uploadImage()` / `node.uploadFile()` 的结果，原样放进来）。有附件时 `prompt` 可以为空，照样发第一条消息。
   * daemon 的核对见 `Session.send` 的 `attachments`。
   */
  attachments?: AttachmentRef[]
  /**
   * 第一条消息的幂等键，默认随机 uuid。`create()` 超时后要重试时传同一个：daemon 按它返回第一次创建的会话，
   * 不会再开第二个（附件已经绑定到那个会话也不会得到 `blob_in_use`）。没有 `prompt` 也没有 `attachments` 时忽略。
   */
  messageId?: string
}

/** 接管已有 agent 会话，或在首次发送时分叉副本。 */
export interface ImportSessionParams extends Omit<SessionImportParams, 'agent_session_id'> {
  agentSessionId: string
}

/** 分叉沿用源会话的工作位置和设置，除非提供增量覆盖。 */
export interface ForkSessionParams extends Omit<
  CreateSessionParams,
  'agent' | 'project' | 'settings' | 'workspace'
> {
  sessionId: string
  /** 相对源会话设置的增量覆盖。 */
  settings?: SessionSettings
  /** 在合并后清除指定设置，规则同 Session.setSettings。 */
  clear?: ClearableSetting[]
  /** 缺省沿用源会话的工作位置类型。 */
  workspace?: SessionWorkspace
  /**
   * 从源会话这一轮（`turn_done` 的 `turn_id`）结束时的对话分叉；缺省是源会话末尾。只固定对话，工作目录是现在的状态。
   * 节点用 `capabilities.session_fork_at_turn` 声明支持；那一轮没有记下分叉点时回 `invalid`（`no_fork_point`）。
   */
  atTurn?: number
}

/** 长任务（克隆）。 */
export interface Job {
  readonly id: string
  /** 进度流；任务结束（`job.done`）后迭代完毕。 */
  progress(): AsyncIterable<JobProgress>
  /** 等任务结束。`ok = false` 时抛 `AnyconError('job_failed')`。 */
  wait(): Promise<JobDone>
}

interface JobRecord {
  progress: JobProgress[]
  done: JobDone | undefined
  waiters: Set<() => void>
}

const PERMISSION_TIMEOUT_MS = 10 * 60_000

export class Node extends Emitter<NodeEvents> {
  readonly id: string
  readonly #client: Client
  readonly #link: NodeLink
  readonly #policy: PermissionPolicy | undefined
  readonly #permissionTimeoutMs: number
  readonly #sessions = new Map<string, Session>()
  readonly #jobs = new Map<string, JobRecord>()
  readonly #permSeen = new Set<string>()
  readonly #permTimers = new Map<string, ReturnType<typeof setTimeout>>()
  #name: string | undefined
  /** 上传排队：每个节点同时只传一张（这张传完 / 失败之后才轮到下一张）。 */
  #uploadTail: Promise<void> = Promise.resolve()
  #info: NodeInfo | undefined
  #agents: AgentInfo[] | undefined
  #agentsEtag: string | undefined
  #ownsClient = false

  /** @internal 由 `Client.node()` 创建。 */
  constructor(client: Client, link: NodeLink, options: NodeOptions = {}) {
    super()
    this.#client = client
    this.#link = link
    this.id = link.node.id
    this.#name = link.node.name
    this.#policy = options.onPermission
    this.#permissionTimeoutMs = options.permissionTimeoutMs ?? PERMISSION_TIMEOUT_MS

    link.on('ready', () => {
      if (this.#info?.capabilities.update) this.#info = undefined
      this.emit('online')
      void this.#resyncSessions()
    })
    link.on('offline', () => this.emit('offline'))
    link.on('state', (state) => this.emit('state', state))
    link.on('error', (error) => this.emit('error', error))

    const rpc = link.rpc
    rpc.onNotification<SessionEvent>(METHODS.SESSION_EVENT, (se) => {
      this.#sessions.get(se.session_id)?.dispatch(se)
    })
    rpc.onNotification<SessionChanged>(METHODS.SESSION_CHANGED, (c) => this.#onSessionChanged(c))
    rpc.onNotification<NodeUpdateChanged>(METHODS.NODE_UPDATE_CHANGED, (change) => {
      if (this.#info)
        this.#info = { ...this.#info, ...change, update_available: change.update_available }
      this.emit('update_changed', change)
    })
    rpc.onNotification<PermissionRequest>(METHODS.PERMISSION_REQUEST, (req) => {
      this.emit('permission', req)
      this.observePermission(req)
    })
    rpc.onNotification<PermissionResolved>(METHODS.PERMISSION_RESOLVED, (r) => this.#onResolved(r))
    rpc.onNotification<AgentListResult>(METHODS.AGENT_CHANGED, (r) => {
      this.#agents = r.agents
      this.#agentsEtag = r.etag
      this.emit('agent_changed', r)
    })
    rpc.onNotification<WorkspaceChanged>(METHODS.WORKSPACE_CHANGED, (c) => {
      this.emit('workspace_changed', c)
    })
    rpc.onNotification<TodoChanged>(METHODS.TODO_CHANGED, (c) => {
      this.emit('todo_changed', c)
    })
    rpc.onNotification<TodoEventNotice>(METHODS.TODO_EVENT, (e) => {
      this.emit('todo_event', e)
    })
    rpc.onNotification<RepeatStateChanged>(METHODS.TODO_STATE_CHANGED, (c) => {
      this.emit('todo_state_changed', c)
    })
    rpc.onNotification<RuleChanged>(METHODS.RULE_CHANGED, (c) => {
      this.emit('rule_changed', c)
    })
    rpc.onNotification<RuleExtractDone>(METHODS.RULE_EXTRACT_DONE, (done) => {
      this.emit('rule_extract_done', done)
    })
    rpc.onNotification<TwinChanged>(METHODS.TWIN_CHANGED, (change) =>
      this.emit('twin_changed', change),
    )
    rpc.onNotification<TwinQuestionNotice>(METHODS.TWIN_QUESTION, (notice) =>
      this.emit('twin_question', notice),
    )
    rpc.onNotification<FlowChanged>(METHODS.FLOW_CHANGED, (change) =>
      this.emit('flow_changed', change),
    )
    rpc.onNotification<FlowRunChanged>(METHODS.FLOW_RUN_CHANGED, (change) =>
      this.emit('flow_run_changed', change),
    )
    rpc.onNotification<FlowRunExec>(METHODS.FLOW_RUN_EXEC, (notice) =>
      this.emit('flow_run_exec', notice),
    )
    rpc.onNotification<JobProgress>(METHODS.JOB_PROGRESS, (p) => {
      const rec = this.#job(p.job_id)
      rec.progress.push(p)
      this.#wake(rec)
    })
    rpc.onNotification<JobDone>(METHODS.JOB_DONE, (d) => {
      const rec = this.#job(d.job_id)
      rec.done = d
      this.#wake(rec)
    })
  }

  /** 节点显示名（配对时未知，首次 `info()` 后补上）。 */
  get name(): string | undefined {
    return this.#name
  }

  /** 端到端通道是否可用（节点在线且 Noise 握手完成）。 */
  get online(): boolean {
    return this.#link.state === 'ready'
  }

  get state(): LinkState {
    return this.#link.state
  }

  /** 配置了 `onPermission`（`run()` 据此决定无策略时是否自动 deny）。 */
  get hasPermissionPolicy(): boolean {
    return this.#policy !== undefined
  }

  /** 等节点上线。超时抛 `NodeOffline`；握手被拒抛 `NodeRejected`。 */
  waitOnline(timeoutMs = 30_000): Promise<void> {
    return new Promise<void>((resolve, reject) => {
      const check = (): boolean => {
        const state = this.#link.state
        if (state === 'ready') {
          resolve()
          return true
        }
        if (state === 'noise_failed') {
          reject(this.#link.failure ?? new NodeRejected())
          return true
        }
        if (state === 'closed') {
          reject(new NodeOffline(this.#name ?? this.id, 'the client was closed'))
          return true
        }
        return false
      }
      if (check()) return
      const off = this.#link.on('state', () => {
        if (check()) done()
      })
      const timer =
        timeoutMs > 0
          ? setTimeout(() => {
              done()
              reject(
                new NodeOffline(this.#name ?? this.id, `node still offline after ${timeoutMs}ms`),
              )
            }, timeoutMs)
          : undefined
      const done = () => {
        off()
        if (timer !== undefined) clearTimeout(timer)
      }
    })
  }

  // ---------- RPC ----------

  /** 类型化的 RPC 调用。错误按稳定码映射成 `AgentUnavailable` / `SettingsInvalid` / … */
  async call<M extends RequestMethodName>(
    method: M,
    params: RequestMethods[M]['params'],
    options?: RequestOptions,
  ): Promise<RequestMethods[M]['result']> {
    return this.rpc<RequestMethods[M]['result']>(method, params, options)
  }

  /** 未类型化的 RPC（调用 SDK 还不认识的方法）。 */
  async rpc<T = unknown>(method: string, params?: unknown, options?: RequestOptions): Promise<T> {
    const fatal = this.#client.fatalError
    if (fatal) throw fatal
    try {
      return await this.#link.rpc.request<T>(method, params ?? {}, options)
    } catch (err) {
      throw mapRpcError(err, PROTOCOL_VERSION)
    }
  }

  /** `node.info`。首次成功时检查协议版本、记下节点名。 */
  async info(options: { refresh?: boolean } = {}): Promise<NodeInfo> {
    if (this.#info && !options.refresh) return this.#info
    const info = await this.call('node.info', {})
    if (Math.abs(info.protocol_version - PROTOCOL_VERSION) > 1) {
      throw new ProtocolMismatch(PROTOCOL_VERSION, info.protocol_version)
    }
    this.#info = info
    this.#link.nodeInfo = info
    if (info.name && info.name !== this.#name) {
      this.#name = info.name
      await this.#client.rememberNodeName(this.id, info.name)
    }
    return info
  }

  /** 安装节点已发现的正式版本，节点会在空闲时重启。 */
  update(): Promise<NodeUpdateStatus> {
    return this.call(METHODS.NODE_UPDATE, {})
  }

  /** 立即检查新版本（`node.update_check`）；节点关了更新检查时是 `forbidden`（`data.reason = check_disabled`）。 */
  async updateCheck(): Promise<NodeUpdateChanged> {
    const result = await this.call(METHODS.NODE_UPDATE_CHECK, {})
    if (this.#info)
      this.#info = { ...this.#info, ...result, update_available: result.update_available }
    return result
  }

  readonly agents = {
    /** `agent.list`，带 etag 缓存；`refresh` 强制重探。 */
    list: async (options: { refresh?: boolean } = {}): Promise<AgentInfo[]> => {
      const useEtag =
        !options.refresh && this.#agents !== undefined && this.#agentsEtag !== undefined
      const result = await this.call('agent.list', {
        ...(options.refresh ? { refresh: true } : {}),
        ...(useEtag ? { if_none_match: this.#agentsEtag } : {}),
      })
      if (result.not_modified && this.#agents) return this.#agents
      this.#agents = result.agents
      this.#agentsEtag = result.etag
      return result.agents
    },
    diagnose: (id: string) => this.call('agent.diagnose', { id }),
  }

  readonly projects = {
    list: async (): Promise<Project[]> => (await this.call('workspace.list', {})).projects,
    /**
     * `root`：建在哪个 workspace 根下（`info().workspace_roots` 里某一项的 `path`），缺省 = 主根；
     * 不在列表里 → `invalid`，在列表里但现在不可用（`available: false`）→ `not_found`。
     */
    create: (name: string, options: { gitInit?: boolean; root?: string } = {}) =>
      this.call('workspace.create', {
        name,
        git_init: options.gitInit ?? false,
        ...(options.root !== undefined ? { root: options.root } : {}),
      }),
    /** 克隆是长任务：返回 `Job`，`job.progress()` 看进度，`job.wait()` 等结束。`root` 同 `create`。 */
    clone: async (url: string, options: { name?: string; root?: string } = {}): Promise<Job> => {
      const started = await this.call('workspace.clone', {
        url,
        ...(options.name !== undefined ? { name: options.name } : {}),
        ...(options.root !== undefined ? { root: options.root } : {}),
      })
      return this.#jobHandle(started.job_id)
    },
    /**
     * 关联本机已有目录为项目（`workspace.link`）：不移动、不复制。`path` 是 daemon 所在机器上的绝对路径
     * 或 `~/…`，必须在 daemon 的 `workspace.link_roots` 之内；`name` 缺省取目录名。
     * 越界 → `forbidden`，重名或已关联 → `exists`。
     */
    link: (path: string, options: { name?: string } = {}): Promise<Project> =>
      this.call('workspace.link', {
        path,
        ...(options.name !== undefined ? { name: options.name } : {}),
      }),
    /** 解除关联（`workspace.unlink`）：只从项目列表去掉，不动目录。对根目录下的项目 → `invalid`，有运行中的会话 → `busy`。 */
    unlink: (name: string) => this.call('workspace.unlink', { name }),
    /**
     * 列本机目录供选择（`workspace.browse`）：只列 `link_roots` 之内的子目录。`path` 缺省 = `roots` 的第一项；
     * `showHidden` 也列 `.` 开头的目录。`link_roots` 为空 → `forbidden`。
     */
    browse: (
      options: { path?: string; showHidden?: boolean } = {},
    ): Promise<WorkspaceBrowseResult> =>
      this.call('workspace.browse', {
        ...(options.path !== undefined ? { path: options.path } : {}),
        ...(options.showHidden !== undefined ? { show_hidden: options.showHidden } : {}),
      }),
    /**
     * `workspace.branches`：列项目的分支（给「基于哪个分支」下拉框用）。`default_base` 是新会话的默认 base，
     * `local` / `remote` 按最近提交时间倒序（各最多 200 个，`truncated` 为 true 表示被截断）。项目目录不是 git 仓库 → 报错。
     */
    branches: (project: string): Promise<WorkspaceBranchesResult> =>
      this.call('workspace.branches', { project }),
    rename: (from: string, to: string) => this.call('workspace.rename', { from, to }),
    trash: (name: string) => this.call('workspace.trash', { name }),
    trashList: async (): Promise<TrashEntry[]> =>
      (await this.call('workspace.trash_list', {})).entries,
    restore: (id: string) => this.call('workspace.restore', { id }),
    purge: (id: string) => this.call('workspace.purge', { id }),
  }

  readonly worktrees = {
    /**
     * `workspace.worktrees`：anycon 建的全部 worktree（含已保留的、会话已删除的），带状态、未提交文件数、
     * 自己的提交数、磁盘占用。`project` 缺省 = 全部项目。
     */
    list: async (options: { project?: string } = {}): Promise<WorktreeInfo[]> =>
      (
        await this.call(
          'workspace.worktrees',
          options.project !== undefined ? { project: options.project } : {},
        )
      ).worktrees,
    /**
     * `workspace.remove_worktree`：删掉一个已保留或没有会话的 worktree。所属会话还没归档 → `busy`；
     * 有未提交改动而没 `force` → `invalid`（`data.reason = 'uncommitted_changes'`）。`deleteBranch` 同时删分支
     * （`git branch -D`，没合并的提交会丢）。
     */
    remove: (id: string, options: { force?: boolean; deleteBranch?: boolean } = {}) =>
      this.call('workspace.remove_worktree', {
        id,
        ...(options.force !== undefined ? { force: options.force } : {}),
        ...(options.deleteBranch !== undefined ? { delete_branch: options.deleteBranch } : {}),
      }),
  }

  readonly integrations = {
    status: () => this.call('integration.status', {}),
    inbox: (params: IntegrationInboxParams = {}) => this.call('integration.inbox', params),
    accept: (params: IntegrationAcceptParams) => this.call('integration.accept', params),
    ignore: (id: string) => this.call('integration.ignore', { id }),
    pause: (id: string) => this.call('integration.pause', { id }),
    /** 把用户确认的全文发回原消息。重试同一次发送时沿用 request_id。 */
    reply: (params: IntegrationReplyParams) => this.call('integration.reply', params),
  }

  readonly sessions = {
    list: async (params: SessionListParams = {}): Promise<SessionSummary[]> =>
      (await this.call('session.list', params)).sessions,
    /** 拿到已有会话的句柄。 */
    get: async (id: string): Promise<Session> =>
      this.#handle(await this.call('session.get', { session_id: id })),
    create: async (params: CreateSessionParams): Promise<Session> => {
      const attachments = params.attachments ?? []
      // 带 prompt 或附件时 daemon 发第一条消息，要求 message_id（幂等键）；空 prompt 当作没有（daemon 也这样处理）。
      const hasMessage = Boolean(params.prompt) || attachments.length > 0
      const summary = await this.call('session.create', {
        agent: params.agent,
        ...(params.project !== undefined ? { project: params.project } : {}),
        settings: params.settings ?? {},
        ...(params.workspace !== undefined ? { workspace: params.workspace } : {}),
        ...(params.prompt ? { prompt: params.prompt } : {}),
        ...(attachments.length > 0 ? { attachments: [...attachments] } : {}),
        ...(hasMessage ? { message_id: params.messageId || randomId() } : {}),
      })
      const session = this.#handle(summary)
      if (params.onPermission) session.policy = params.onPermission
      return session
    },
    fork: async (params: ForkSessionParams): Promise<Session> => {
      const attachments = params.attachments ?? []
      const hasMessage = Boolean(params.prompt) || attachments.length > 0
      const summary = await this.call('session.fork', {
        session_id: params.sessionId,
        ...(params.settings !== undefined ? { settings: params.settings } : {}),
        ...(params.clear?.length ? { clear: [...params.clear] } : {}),
        ...(params.workspace !== undefined ? { workspace: params.workspace } : {}),
        ...(params.atTurn !== undefined ? { at_turn: params.atTurn } : {}),
        ...(params.prompt ? { prompt: params.prompt } : {}),
        ...(attachments.length > 0 ? { attachments: [...attachments] } : {}),
        ...(hasMessage ? { message_id: params.messageId || randomId() } : {}),
      })
      const session = this.#handle(summary)
      if (params.onPermission) session.policy = params.onPermission
      return session
    },
    /** 按页发现项目目录本身的原生会话。下一页传回 `next_cursor`。 */
    listNative: (params: SessionImportListParams): Promise<SessionImportListResult> =>
      this.call('session.import_list', params),
    /** 接管原生会话，或以 `copy: true` 在首次发送时分叉。旧对话不进 anycon 事件流。 */
    import: async ({ agentSessionId, ...params }: ImportSessionParams): Promise<Session> =>
      this.#handle(
        await this.call('session.import', { ...params, agent_session_id: agentSessionId }),
      ),
    search: async (
      query: string,
      options: { project?: string; limit?: number } = {},
    ): Promise<SearchHit[]> => (await this.call('session.search', { query, ...options })).hits,
  }

  // ---------- 附件（ADR-35） ----------

  /**
   * 把一张图片传到节点（`blob.put_begin` → 512 KiB 一块、最多 2 块在途的 `blob.put_chunk` → `blob.put_end`），
   * 返回 daemon 的记录（`AttachmentRef`，含宽高），原样放进 `session.send(text, { attachments })` /
   * `sessions.create({ attachments })`。同一个节点上的上传（图片和文件）排队、一个一个传。
   *
   * 只收 `image/png` / `image/jpeg` / `image/gif` / `image/webp`：`mime` 缺省而文件头认不出，或者给的不是这四种，
   * 抛 `AnyconError('unsupported_image')`，什么都不发。别的文件用 `uploadFile()`。
   * SDK 不缩放、不重编码：调用方自己把图控制在长边 ≤ 2000 px、单张 ≤ 约 1.5 MiB（daemon 每个文件默认上限 10 MiB）。
   * 被拒绝时抛 `AttachmentError`（`reason`：`too_large` / `quota` / `disk_full` / `hash_mismatch` / `mime_mismatch` / …）
   * 或 `RpcError`（`busy`：这台设备同时进行的上传太多）。没传完的上传会被 `blob.discard`。
   * 没上传完就不要了用 `signal`；传完了但不发了用 `discardAttachment()`（不丢的话 daemon 24 小时后回收）。
   */
  async uploadImage(bytes: Uint8Array, options: UploadImageOptions): Promise<AttachmentRef> {
    const mime = resolveImageMime(bytes, options)
    return this.#queueUpload(options.signal, () => uploadBlob(this, bytes, mime, options))
  }

  /**
   * 把任意文件传到节点，和 `uploadImage()` 走同一套分块上传、同一个队列，返回 `AttachmentRef`（四种图片才有宽高）。
   *
   * `mime` 缺省时：文件头是四种图片之一就用它，否则按 `name` 的扩展名猜（`pdf`、`txt`、`md`、`csv`、`json`、`zip`、
   * `py`、`rs`……），猜不出用 `application/octet-stream`。给了 `mime` 就必须是成形的 `type/subtype`（不带参数，
   * 发出去前转小写），否则抛 `AnyconError('invalid_mime')`，什么都不发；真正的校验在 daemon。
   * agent 原生收的类型（`AgentInfo.capabilities.attachments`，一般是四种图片）由 daemon 交给 adapter；其余的 daemon 复制到
   * 会话工作目录的 `.anycon/attachments/<session_id>/` 下，并在发给 agent 的文字末尾附上路径（ADR-44）。节点带
   * `capabilities.file_attachments` 才收这些，看 `acceptsAttachment(await node.info(), agent, ref.mime)`；旧节点上 `send()` /
   * `sessions.create()` 对不原生收的类型得到 `RpcError`（`unsupported`）。拒绝、中止、清理同 `uploadImage()`。
   */
  async uploadFile(bytes: Uint8Array, options: UploadFileOptions): Promise<AttachmentRef> {
    const mime = resolveFileMime(bytes, options)
    return this.#queueUpload(options.signal, () => uploadBlob(this, bytes, mime, options))
  }

  /** 同一个节点上的上传排队：前一个结束（成功或失败）才开始下一个；排队时被中止的什么都不发。 */
  async #queueUpload<T>(signal: AbortSignal | undefined, run: () => Promise<T>): Promise<T> {
    const prev = this.#uploadTail
    let release!: () => void
    this.#uploadTail = new Promise<void>((resolve) => (release = resolve))
    try {
      await raceAbort(prev, signal)
      return await run()
    } finally {
      // 排队时被中止：等前一个传完再放行下一个，保证同时只有一个在传
      void prev.then(release)
    }
  }

  /**
   * 下载一个附件（图片或任意文件，`blob.get` 按 512 KiB 分页拉）。任何已配对设备都能读任何 blob；不存在 / 文件不见了 →
   * `RpcError`（`not_found`，文件不见了时是 `AttachmentError`，`reason = 'blob'`）。
   */
  downloadAttachment(
    attachment: AttachmentRef | string,
    options: DownloadOptions = {},
  ): Promise<DownloadedAttachment> {
    const blobId = typeof attachment === 'string' ? attachment : attachment.blob_id
    return downloadAttachment(this, blobId, options)
  }

  /**
   * 丢掉一个已经上传、但还没被消息引用的附件（`blob.discard`，幂等：不存在也成功）。已被消息引用 →
   * `AttachmentError`（`invalid`，`reason = 'in_use'`）：它随会话删除。
   */
  async discardAttachment(attachment: AttachmentRef | string): Promise<void> {
    const blobId = typeof attachment === 'string' ? attachment : attachment.blob_id
    await this.call('blob.discard', { blob_id: blobId })
  }

  /**
   * 节点上的清单（`todo.*`，节点 `capabilities.todo` 为 true 才有；旧节点 → `RpcError`，`unsupported`）。薄封装：不做离线缓存，
   * 也不重放；节点离线时这些调用和别的请求一样失败。
   */
  readonly todos = {
    /**
     * `todo.list`：缺省只给没关闭的项，按 `(updated_ms, id)` 从新到旧；一页最多 `limit`（缺省 200、上限 1000）项，
     * 并受 1 MiB 的字节预算限制，所以可能更少。`has_more` 时用最后一项的 `{ updated_ms, id }` 作为 `before` 取下一页，
     * 翻页期间被改过的项可能出现两次（按 `id` 去重）或被跳过（`todo_changed` 会补上）。
     */
    list: (params: TodoListParams = {}): Promise<TodoListResult> => this.call('todo.list', params),
    /** `todo.get`：读一项（只读，不审计、不通知）。项不存在 → `RpcError`（`not_found`），`id` 不是小写 UUID → `invalid`（`data.field = 'id'`）。 */
    get: (id: string): Promise<Todo> => this.call('todo.get', { id }),
    /**
     * `todo.add`。`id` 缺省时 SDK 生成一个 UUID（小写带连字符；自己给的 id 必须是这个写法，daemon 不做规范化，别的写法 → `invalid`，`data.field = 'id'`）；超时后要重试就传同一个：`id` 已经存在时 daemon 原样返回已有的那一项，
     * 不会出现第二项。标题为空 / 超长、正文超长、`id` 不是 UUID、清单已满 → `RpcError`（`invalid`，见 `data.field` /
     * `data.reason`：`too_many` / `too_many_unreviewed`）。`source` 由 daemon 填；`agent: true` 表示这是 agent 加的。
     */
    add: (params: Omit<TodoAddParams, 'id'> & { id?: string }): Promise<Todo> =>
      this.call('todo.add', { ...params, id: params.id ?? randomId() }),
    /** `todo.update`：只带要改的字段；`clear` 列出要清空的可选字段（`project` / `due_ms` / `repeat`）。`repeat` 是周期规则（docs/spec/daemon.md § 26.9，节点 `capabilities.todo_repeat` 为 true 才有；只由人设置，自报 `mcp` 或 `agent: true` → `forbidden`）。项不存在 → `RpcError`（`not_found`）。 */
    update: (params: TodoUpdateParams): Promise<Todo> => this.call('todo.update', params),
    /**
     * `todo.delete`：物理删除。项不存在 → `RpcError`（`not_found`）。给了 `ifUpdatedMs`，而这一项现在的 `updated_ms` 不是它：
     * 什么都不删，`RpcError`（`invalid`，`reason = 'changed'`，`updatedMs` 是现在的值）。同一项的 `updated_ms` 每次修改都严格递增，
     * 所以「读到之后没被改过」可以用它来判断。
     * `ifActiveRun` 是对这一项没结束的流程运行的条件（`todo.update` 关闭时的 `if_active_run` 同义，§ 30.11）：不给就是有运行就先取消；
     * `{}` 要求没有没结束的运行；`{ runId }` 只同意取消这一次。不满足时什么都不删，`RpcError`（`invalid`，`reason = 'run_active'`，
     * `data.run_id` 是没结束的那次）。节点 `capabilities.todo_run_guard` 为 true 才认，旧节点忽略它、照旧取消运行。
     */
    delete: async (
      id: string,
      opts: { ifUpdatedMs?: number; ifActiveRun?: { runId?: string } } = {},
    ): Promise<void> => {
      const run = opts.ifActiveRun
      await this.call('todo.delete', {
        id,
        ...(opts.ifUpdatedMs !== undefined ? { if_updated_ms: opts.ifUpdatedMs } : {}),
        ...(run ? { if_active_run: run.runId !== undefined ? { run_id: run.runId } : {} } : {}),
      })
    },
    /**
     * `todo.dispatch`（docs/spec/daemon.md § 22）：从一项开一个会话，关联、记「经过」、算 `activity`，全部由 daemon 做，不要自己拼
     * `session.create`。成功得到更新后的项（`state: 'working'`、`sessions` 多一个）和会话。第一条消息由 daemon 生成，调用方不能另给。
     * `no_push` 缺省 `true`（「不 push、不开 PR」）：所选 agent 没有声明这个选项而它为 `true` → `RpcError`（`unsupported`，
     * `data.reason = 'no_push'`），要派给这样的 agent 必须明确传 `false`。别的错误：项已关闭 → `invalid`（`data.reason = 'closed'`）；
     * 没有项目 → `invalid`（`data.field = 'project'`）；`message_id` 缺省时 SDK 生成一个：超时后重试传同一个，daemon 返回第一次的结果、不开第二个会话；已派发 20 次 → `invalid`（`data.reason = 'too_many_sessions'`）；
     * 项目不存在 / 项不存在 → `not_found`；自报了 `mcp` 的本机连接 → `forbidden`；会话建不起来时这一项原样不变。
     * `workspace` 缺省时能开 worktree 的项目用新的 worktree，否则在项目目录里（没有隔离）。
     */
    dispatch: (
      params: Omit<TodoDispatchParams, 'message_id'> & { message_id?: string },
    ): Promise<TodoDispatchResult> =>
      this.call('todo.dispatch', { ...params, message_id: params.message_id ?? randomId() }),
    /**
     * `todo.dispatch_preview`：此刻 `dispatch` 会发出的第一条消息，一字不差（不开会话、不审计、不发推送通知；唯一的副作用是先把排着的结果记进「经过」，和 `dispatch` 之前的那一步一样）。
     * `no_push` 缺省 `true`。项不存在 → `not_found`，已关闭 → `invalid`（`data.reason = 'closed'`），自报了 `mcp` 的本机连接 → `forbidden`。
     */
    dispatchPreview: (params: TodoDispatchPreviewParams): Promise<TodoDispatchPreviewResult> =>
      this.call('todo.dispatch_preview', params),
    /**
     * `todo.repeat_now`（docs/spec/daemon.md § 26.9）：现在执行一次周期项，得到新复制出的一项；不动周期项的下一次时间。节点 `capabilities.todo_repeat_interval` 为 true 才有。
     * 项不存在 → `not_found`；不是周期项 / 已关闭 / 未收下 / 上一份还没关闭 → `invalid`（`data.reason` = `not_template` / `closed` / `unreviewed` / `previous_open`，最后一种带 `data.todo_id`）；
     * 清单满了 → `invalid`（`data.reason = 'too_many'`）；自报了 `mcp` 的本机连接 → `forbidden`。
     */
    repeatNow: (id: string): Promise<Todo> => this.call('todo.repeat_now', { id }),
    /**
     * `todo.repeat_preview`（docs/spec/daemon.md § 26.11）：周期项（模板）复制出来的下一项交给 Twin 时会发出的第一条消息，`segments`
     * 按来源分段（`title` / `body` 是人写的，其余是 daemon 加的）；和真正派发同一个组装函数。`keep_state` / `state_hint_off` 给了就代替
     * 模板上存着的值（还没保存的开关）；`no_push` 缺省 `true`。`state_usage_text` 是用模板 id 写的「抄进正文」版本。
     * 节点 `capabilities.todo_repeat_state` 为 true 才有。不是周期项 → `invalid`（`data.reason = 'not_template'`）；自报了 `mcp` 的连接 → `forbidden`。
     */
    repeatPreview: (params: TodoRepeatPreviewParams): Promise<TodoRepeatPreviewResult> =>
      this.call('todo.repeat_preview', params),
    /**
     * 周期项的跨次状态（`todo.state_*`，docs/spec/daemon.md § 26.11；节点 `capabilities.todo_repeat_state` 为 true 才有）。`id` 是模板或它复制出来的
     * 某一项，两者读写模板的同一份。键：非空、≤ 200 字节、不含控制字符；值：≤ 1 KiB。错误：不是周期项也不是它的复制 → `invalid`
     * （`data.reason = 'not_repeating'`）；模板已删除 → `'template_gone'`；模板没开 `keep_state` → `'state_off'`；`origin_session`
     * 不是这个模板的某次复制派出的会话 → `forbidden`（`'origin_session'`）。键和值是用户内容，按不可信内容显示。
     */
    stateGet: (id: string, key: string): Promise<RepeatStateGetResult> =>
      this.call('todo.state_get', { id, key }),
    /** `todo.state_set`：写一个键（已有就覆盖）；满 2 000 条时淘汰最久没被写过的（`evicted`）。`value` 缺省空串。 */
    stateSet: (id: string, key: string, value = ''): Promise<RepeatStateSetResult> =>
      this.call('todo.state_set', { id, key, value }),
    /** `todo.state_delete`：删一个键；没存着时 `deleted = false`，不是错误。 */
    stateDelete: (id: string, key: string): Promise<RepeatStateDeleteResult> =>
      this.call('todo.state_delete', { id, key }),
    /** `todo.state_list`：按键从小到大翻页（`after` 填上一页最后一条的 `key`；`limit` 缺省 200、上限 1000），`prefix` 过滤；`total` 是总条数，`matched` 是匹配前缀的条数。 */
    stateList: (params: RepeatStateListParams): Promise<RepeatStateListResult> =>
      this.call('todo.state_list', params),
    /** `todo.state_unseen`：给一组键（≤ 2 000 个），返回其中没存着的（按给的顺序、去重）。 */
    stateUnseen: (id: string, keys: string[]): Promise<RepeatStateUnseenResult> =>
      this.call('todo.state_unseen', { id, keys }),
    /** `todo.state_clear`：清空这个模板的全部状态（开关关着时也能清）。只由人调用：自报 `mcp` 的连接 → `forbidden`。 */
    stateClear: (id: string): Promise<RepeatStateClearResult> =>
      this.call('todo.state_clear', { id }),
    /** `todo.history`：这一项的「经过」，按 `seq` 从新到旧；`has_more` 时用最后一条的 `seq` 作为 `before_seq` 取下一页（`limit` 缺省 50、上限 200）。 */
    history: (params: TodoHistoryParams): Promise<TodoHistoryResult> =>
      this.call('todo.history', params),
  }

  /**
   * 节点上的决策档案（`rule.*`，docs/spec/daemon.md § 23；节点 `capabilities.rules` 为 true 才有，旧节点 → `RpcError`，`unsupported`）：
   * 用户自己的做法，生效的规则注入派发出去的会话的系统提示。规则只影响 agent 怎么判断，不影响任何权限。薄封装：不做离线缓存，也不重放。
   * 规则的文字是用户内容，经过 `rule.add` 进来的、agent 写的文字会进之后每个会话的系统提示：生效之前要人确认。
   */
  readonly rules = {
    /** 提炼会话里新的决策点；points 为 0 时没有 run，否则按 run.id 等 rule_extract_done。 */
    extract: (sessionId: string): Promise<RuleExtractResult> =>
      this.call('rule.extract', { session_id: sessionId }),
    /** 最近的提炼记录与今天所有判断位置合计的调用次数；省略 limit 时为 20。 */
    extractRuns: async (
      options: { sessionId?: string; limit?: number } = {},
    ): Promise<{ runs: ExtractRun[]; usedToday: number; dailyCalls: number }> => {
      const result = await this.call('rule.extract_runs', {
        ...(options.sessionId !== undefined ? { session_id: options.sessionId } : {}),
        ...(options.limit !== undefined ? { limit: options.limit } : {}),
      })
      return { runs: result.runs, usedToday: result.used_today, dailyCalls: result.daily_calls }
    },
    /**
     * `rule.list`：全部规则（总数上限 300，不翻页），按创建时间从早到晚；`status` / `project` 过滤（`project` 不含全节点规则）。
     * `budget` 是注入的字数预算（只算生效的规则，不随过滤条件变）：一个这个项目的会话拿到的规则文字是 `node_bytes + projects[项目]`，上限 `cap`。
     */
    list: (params: RuleListParams = {}): Promise<RuleListResult> => this.call('rule.list', params),
    /**
     * `rule.add`。`id` 缺省时 SDK 生成一个 UUID（小写带连字符）；超时后要重试就传同一个：`id` 已经存在时 daemon 原样返回已有的那一条。
     * `sync` 缺省 `node`；`group` 仅允许非待确认的全节点规则。SDK 只写当前节点，不负责跨节点同步。
     * `status` 缺省 `active`；`agent: true`（调用方自报是 agent）或来自自报了 `mcp` 的本机连接时，状态强制为 `pending`、来源强制为 `agent`。
     * 文字为空 / 超过 600 个码点 / 含换行以外的控制字符、总数已满 300（`reason = 'too_many'`）、
     * 生效后会超出注入的字数上限（`reason = 'over_budget'`，`bytes` 和 `cap` 是这次改动之后的字节数和上限）→ `RpcError`（`invalid`）。
     */
    add: (params: Omit<RuleAddParams, 'id'> & { id?: string }): Promise<Rule> =>
      this.call('rule.add', { ...params, id: params.id ?? randomId() }),
    /**
     * `rule.update`：只带要改的字段；`clear` 列出要清空的可选字段（`project`）。没有任何字段真的变了就是空操作。
     * `if_updated_ms` 给了而和现在的不同 → `RpcError`（`invalid`，`reason = 'changed'`，`updatedMs` 是现在的值）。
     * 变成生效、或者改了生效的规则的文字 / 项目而超出字数上限 → `over_budget`。规则不存在 → `not_found`；
     * 自报了 `mcp` 的本机连接 → `forbidden`。
     * `stale: false` 恢复一条过期的规则（`Rule.stale`：生效的规则 60 天没被用到，daemon 标上它；过期的不注入、不计字数预算），
     * 和变成生效一样过字数检查，超出 → `over_budget`；`stale: true` → `invalid`（`field = 'stale'`），过期只由 daemon 标。
     */
    update: (params: RuleUpdateParams): Promise<Rule> => this.call('rule.update', params),
    /** `rule.delete`：物理删除；`ifUpdatedMs` 的语义同 `update`。规则不存在 → `not_found`；自报了 `mcp` 的本机连接 → `forbidden`。 */
    delete: async (id: string, opts: { ifUpdatedMs?: number } = {}): Promise<void> => {
      await this.call('rule.delete', {
        id,
        ...(opts.ifUpdatedMs !== undefined ? { if_updated_ms: opts.ifUpdatedMs } : {}),
      })
    },
    /** `rule.preview`：现在开一个这个项目的会话（缺省：不属于任何项目的会话）会注入的那段文字、用到的规则和它的字节数。只读。 */
    preview: (params: RulePreviewParams = {}): Promise<RulePreviewResult> =>
      this.call('rule.preview', params),
  }

  // Twin 的薄封装：需要 capabilities.twin，不缓存、不重放；问题和理由是模型写的纯文字。
  readonly twin = {
    // `requester` 缺省是本机 Twin；给一台 Twin 设备的 id，读被使用的节点给这条连接的范围。
    get: (params: TwinGetParams = {}): Promise<TwinGetResult> => this.call('twin.get', params),
    set: (params: TwinSetParams): Promise<TwinGetResult> => this.call('twin.set', params),
    wake: async (): Promise<void> => {
      await this.call('twin.wake', {})
    },
    // 判断后端最长可跑十五分钟；调用方仍可通过标准 RPC 选项收紧时限或取消。
    dryRun: (options: RequestOptions = {}): Promise<TwinDryRunResult> =>
      this.call('twin.dry_run', {}, { timeoutMs: 16 * 60_000, ...options }),
    runs: (params: TwinRunsParams = {}): Promise<TwinRunsResult> => this.call('twin.runs', params),
    // 最近几个本地日的统计（只读、只统计本机 Twin）；`days` 1..=90，缺省 7。节点 `capabilities.twin_stats` 为 true 才有，旧节点回 `unsupported`。
    stats: (params: TwinStatsParams = {}): Promise<TwinStatsResult> =>
      this.call('twin.stats', params),
    // 删除 `[from_ms, to_ms)` 里开始、已结束的运行记录；节点 `capabilities.twin_delete_runs` 为 true 才有，只由人调。
    deleteRuns: (params: TwinDeleteRunsParams): Promise<TwinDeleteRunsResult> =>
      this.call('twin.delete_runs', params),
    questions: (params: TwinQuestionsParams = {}): Promise<TwinQuestionsResult> =>
      this.call('twin.questions', params),
    answer: (params: TwinAnswerParams): Promise<TwinQuestion> => this.call('twin.answer', params),
    // Twin 连接（ADR-56）。`link` 的 `code` 是被使用的节点发的短码：只经内存从 `twinLinkCode()` 的结果交给这里，
    // SDK 不缓存、不写日志。`link` / `unlink` 在使用别的节点的那一端调用；`peerStatus` 在被使用的节点上由 Twin 设备调用。
    link: (params: TwinLinkParams): Promise<TwinLink> => this.call('twin.link', params),
    links: (): Promise<TwinLinksResult> => this.call('twin.links', {}),
    unlink: async (params: TwinUnlinkParams): Promise<void> => {
      await this.call('twin.unlink', params)
    },
    peerStatus: (): Promise<TwinPeerStatus> => this.call('twin.peer_status', {}),
  }

  /** 流程（docs/spec/daemon.md § 30.12）。客户端通过 `node.info().capabilities.flow` 决定是否显示入口。 */
  readonly flows = {
    list: () => this.call(METHODS.FLOW_LIST, {}),
    get: (id: string) => this.call(METHODS.FLOW_GET, { id }),
    validate: (params: FlowValidateParams) => this.call(METHODS.FLOW_VALIDATE, params),
    /** 同步起草，不保存。取消等待不会取消节点上的判断调用（docs/spec/sdk.md § 3.4）。 */
    draft: (params: FlowDraftParams, options: RequestOptions = {}) =>
      this.call(METHODS.FLOW_DRAFT, params, {
        ...options,
        timeoutMs: options.timeoutMs ?? 16 * 60_000,
      }),
    checks: (params: FlowChecksParams = {}) => this.call(METHODS.FLOW_CHECKS, params),
    put: (params: FlowPutParams) => this.call(METHODS.FLOW_PUT, params),
    delete: (id: string) => this.call(METHODS.FLOW_DELETE, { id }),
    start: (params: FlowStartParams) => this.call(METHODS.FLOW_START, params),
    runs: (params: FlowRunsParams = {}) => this.call(METHODS.FLOW_RUNS, params),
    runGet: (params: FlowRunGetParams) => this.call(METHODS.FLOW_RUN_GET, params),
    runCancel: (id: string) => this.call(METHODS.FLOW_RUN_CANCEL, { id }),
    runPause: (id: string) => this.call(METHODS.FLOW_RUN_PAUSE, { id }),
    runResume: (params: FlowRunResumeParams) => this.call(METHODS.FLOW_RUN_RESUME, params),
    gateAnswer: (params: FlowGateAnswerParams) => this.call(METHODS.FLOW_GATE_ANSWER, params),
    configGet: () => this.call(METHODS.FLOW_CONFIG_GET, {}),
    configSet: (params: FlowConfigSetParams) => this.call(METHODS.FLOW_CONFIG_SET, params),
  }

  /** `node.twin_link_code`：在被使用的节点上开一次只接受 Twin 设备的短码配对（10 分钟）；短码是秘密，只交给 `twin.link`。 */
  twinLinkCode(): Promise<NodeTwinLinkCodeResult> {
    return this.call('node.twin_link_code', {})
  }

  readonly permissions = {
    /** 未决的权限请求（重连后先拉一次）。 */
    list: async (sessionId?: string): Promise<PermissionRequest[]> =>
      (await this.call('permission.list', sessionId ? { session_id: sessionId } : {})).requests,
  }

  /** 关闭这个节点的视图。由 `connect()` 创建的 Node 会同时关闭底层 hub 连接。 */
  async close(): Promise<void> {
    await this.#client.release(this, this.#ownsClient)
  }

  /** @internal Client 丢弃这个 Node 时调用。 */
  markClosed(): void {
    for (const timer of this.#permTimers.values()) clearTimeout(timer)
    this.#permTimers.clear()
    this.emit('closed')
    this.#sessions.clear()
  }

  /** @internal */
  markOwnsClient(): void {
    this.#ownsClient = true
  }

  /** @internal Session.delete 之后。 */
  forgetSession(id: string): void {
    this.#sessions.delete(id)
  }

  // ---------- 权限 ----------

  /** @internal 来自 `permission.request` 通知或会话事件流里的 `permission` 事件。 */
  observePermission(request: PermissionRequest): void {
    if (this.#permSeen.has(request.request_id)) return
    const session = this.#sessions.get(request.session_id)
    // 只管自己正在用的会话：不替别的设备（比如用户在 Web 上开的会话）做决定。
    if (!session?.active) return
    this.#permSeen.add(request.request_id)
    if (this.#permSeen.size > 2000) {
      const oldest = this.#permSeen.values().next().value
      if (oldest !== undefined) this.#permSeen.delete(oldest)
    }
    void this.#decide(request, session)
  }

  async #decide(request: PermissionRequest, session: Session): Promise<void> {
    const policy = session.policy ?? this.#policy
    if (policy) {
      try {
        const decision = await policy(request, { session, node: this })
        const params = decisionToParams(request, decision)
        if (params) {
          await this.call('permission.respond', params)
          return
        }
        // 策略给了决定却无法执行（比如 'allow' 但没有 allow_once）：不悄悄升级，告诉调用方。
        if (decision !== undefined && decision !== null) {
          this.emit(
            'permission_error',
            new AnyconError(
              'no_matching_option',
              `the permission policy decided on request ${request.request_id}, but it has no matching option (an 'allow' needs an allow_once option; nothing is upgraded to allow_always)`,
            ),
            request,
          )
        }
      } catch (err) {
        // 策略出错：落到超时兜底，并告诉调用方。已被别的设备答复（already_resolved）不算错。
        if (!(err instanceof RpcError && err.code === 'already_resolved')) {
          this.emit('permission_error', err, request)
        }
      }
    }
    this.#armPermissionTimeout(request)
  }

  #armPermissionTimeout(request: PermissionRequest): void {
    if (this.#permissionTimeoutMs <= 0) return
    const timer = setTimeout(() => {
      this.#permTimers.delete(request.request_id)
      const params =
        decisionToParams(request, { deny: 'timeout' }) ?? decisionToParams(request, 'deny')
      if (params) void this.call('permission.respond', params).catch(() => undefined)
    }, this.#permissionTimeoutMs)
    ;(timer as { unref?: () => void }).unref?.()
    this.#permTimers.set(request.request_id, timer)
  }

  #onResolved(resolved: PermissionResolved): void {
    const timer = this.#permTimers.get(resolved.request_id)
    if (timer !== undefined) clearTimeout(timer)
    this.#permTimers.delete(resolved.request_id)
    this.emit('permission_resolved', resolved)
  }

  // ---------- 内部 ----------

  #handle(summary: SessionSummary): Session {
    const existing = this.#sessions.get(summary.id)
    if (existing) {
      existing.updateSummary(summary)
      return existing
    }
    const session = new Session(this, summary)
    this.#sessions.set(summary.id, session)
    return session
  }

  #onSessionChanged(change: SessionChanged): void {
    this.emit('session_changed', change)
    if (change.deleted) {
      this.#sessions.delete(change.session_id)
      return
    }
    const session = this.#sessions.get(change.session_id)
    if (!session) return
    session.updateSummary({
      ...session.summary,
      title: change.title,
      status: change.status,
      archived: change.archived ?? session.summary.archived ?? false,
      pending_permissions: change.pending_permissions,
      // 通知是后台任务数的完整快照；旧 daemon 不发这个字段，按 0 处理。
      background_tasks: change.background_tasks ?? 0,
      updated_at_ms: change.updated_at_ms,
      last_seq: Math.max(change.last_seq, session.summary.last_seq),
      // worktree 的状态变化（creating → active / kept / removed …）；通知里没带就保持原值。
      ...(change.worktree ? { worktree: change.worktree } : {}),
    })
  }

  async #resyncSessions(): Promise<void> {
    for (const session of Array.from(this.#sessions.values())) {
      try {
        await session.resync()
      } catch {
        // 补事件失败不影响连接；调用方下次 history() 会拿到。
      }
    }
  }

  #job(id: string): JobRecord {
    let rec = this.#jobs.get(id)
    if (!rec) {
      rec = { progress: [], done: undefined, waiters: new Set() }
      this.#jobs.set(id, rec)
      if (this.#jobs.size > 200) {
        const oldest = this.#jobs.keys().next().value
        if (oldest !== undefined) this.#jobs.delete(oldest)
      }
    }
    return rec
  }

  #wake(rec: JobRecord): void {
    for (const w of Array.from(rec.waiters)) w()
  }

  #jobHandle(id: string): Job {
    const rec = this.#job(id)
    const waitForChange = () =>
      new Promise<void>((resolve) => {
        const wake = () => {
          rec.waiters.delete(wake)
          resolve()
        }
        rec.waiters.add(wake)
      })
    return {
      id,
      progress: () => ({
        async *[Symbol.asyncIterator]() {
          let at = 0
          for (;;) {
            while (at < rec.progress.length) yield rec.progress[at++]!
            if (rec.done) return
            await waitForChange()
          }
        },
      }),
      wait: async () => {
        while (!rec.done) await waitForChange()
        if (!rec.done.ok) {
          throw new AnyconError('job_failed', rec.done.error ?? `job ${id} failed`)
        }
        return rec.done
      },
    }
  }
}
