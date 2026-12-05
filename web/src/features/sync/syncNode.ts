// 与某个节点建立 Noise 会话后的同步（spec/web.md § 6.3）：
//   node.info（版本检查）+ 并发：agent.list{if_none_match} / workspace.list / session.resume（列表和打开会话的追赶；
//   不支持时用 session.list → session.watch + session.history）/ permission.list / node.devices / node.enroll_list → 重发未发送消息
// 每一步都经过一次 浏览器 → hub → daemon 的往返，串行发要多花好几个 RTT；它们之间没有先后依赖，所以一起发。
// daemon 对同一客户端的请求仍按到达顺序处理（protocol.md § 7.3），并发只省掉网络上的等待。
// 本地缓存里有这个节点的 node.info（不是第一次连它）时，其余请求按缓存的能力和 node.info 同一个 tick 发出；
// 但结果要等新的 node.info 检查完（版本兼容、能力还在）才落地——版本不兼容就整轮作废，什么都不写。
import type { AgentListResult, NodeDevicesResult, NodeEnrollListResult, NodeInfo, PermissionListResult, SessionListResult, SessionResumeResult, SessionResumeOpen, SessionSummary, WorkspaceListResult } from '@/protocol'
import { MAX_WATCHES } from '@/protocol'
import * as db from '@/db'
import { PROTOCOL_VERSION } from '@/lib/constants'
import { storageFailed } from '@/lib/log'
import { rpc } from '@/transport/instance'
import { RpcCallError } from '@/transport/rpcClient'
import { parseEnrollInfo, useEnroll } from '@/stores/enroll'
import { useNodes } from '@/stores/nodes'
import { useSessions } from '@/stores/sessions'
import { toast } from '@/stores/ui'
import { describeError } from '@/lib/errors'
import { timed } from '@/lib/timing'
import i18n from '@/i18n'
import { applyResumedSession, beginSessionCatchUp, cancelSessionCatchUp, finishSessionCatchUp, flushUnsent, sessionSyncFailed, syncOpenSession } from '@/features/session/actions'
import { resumeRuleSync } from '@/features/rules/groupSync'
import { syncTwin } from '@/features/twin/service'
import { syncRules } from '@/features/rules/service'
import { syncTodos } from '@/features/todos/service'
import { planSessionSync } from './plan'

/** 协议版本：相邻一个 minor 兼容（plan/protocol.md § 9）。 */
export function protocolCompatible(remote: number, local: number = PROTOCOL_VERSION): boolean {
  return Math.abs(remote - local) <= 1
}

async function step<T>(what: string, f: () => Promise<T>): Promise<T | undefined> {
  try {
    return await timed(`rpc ${what}`, f)
  } catch (e) {
    // 链路断了没必要继续往下走；其它错误（not_found / unsupported 等）只影响这一步
    if (e instanceof RpcCallError && (e.kind === 'offline' || e.kind === 'closed' || e.kind === 'undeliverable')) throw e
    console.warn(`anycon: sync step "${what}" failed; continuing with the cached data`, e)
    return undefined
  }
}

/** 读本地缓存里这个节点的会话（App 启动时调用一次，让离线也有东西可看）。 */
export async function hydrateNodeSessions(nodeId: string): Promise<void> {
  try {
    useSessions.getState().hydrateNode(nodeId, await db.listSessions(nodeId))
  } catch (e) {
    console.warn('anycon: could not read the cached sessions; the list fills in when the node is online', e)
  }
}

type Caps = NodeInfo['capabilities']

/**
 * 结果落地的闸门：`syncNode` 在新的 `node.info` 检查完之前不放行其余请求的结果，`cap` 说的是这一步依赖的能力
 * （缓存里没有就不发；落地前还要看新的 `node.info` 里它还在不在）。`undefined` = 不用等，`node.info` 已经检查过。
 */
type Gate = ((cap?: (c: Caps) => boolean) => Promise<boolean>) | undefined

interface SyncStep {
  /** 这一步依赖的能力；不依赖能力的步骤（`agent.list`、`session.list` …）总是发。 */
  cap?: (c: Caps) => boolean
  /** 会改 daemon 状态的步骤（重放待发改动）：只在新的 `node.info` 检查通过之后才发，不和 `node.info` 一起发。 */
  afterCheck?: boolean
  /** `caps` 是按哪一份能力决定发不发（缓存的，或刚拿到的）；把请求发出去，结果要等闸门放行才写进 store。 */
  start(caps: Caps, gate: Gate): Promise<void>
}

/** 闸门放行了吗（没有闸门 = 放行）。 */
const open = async (gate: Gate, cap?: (c: Caps) => boolean): Promise<boolean> => (gate ? await gate(cap) : true)

/** 交给服务层（清单 / Twin）的闸门：它们自己发请求、自己等它放行。 */
const gateFor = (gate: Gate, cap?: (c: Caps) => boolean): Promise<boolean> | undefined => gate?.(cap)

const wantsWorkspace = (c: Caps): boolean => !!c.workspace
const wantsTodo = (c: Caps): boolean => c.todo === true
const wantsResume = (c: Caps): boolean => c.session_resume === true
const wantsTwin = (c: Caps): boolean => c.twin === true

/**
 * 一次同步要发的全部请求（spec/web.md § 6.3）。`start` 只负责发和落地：读请求先发出去，结果攥在手里等闸门放行；
 * 会改 daemon 状态的步骤（`afterCheck`）排在版本检查之后。
 */
function syncSteps(nodeId: string, cachedEtag: string | undefined): SyncStep[] {
  return [
    {
      start: (_caps, gate) =>
        step('agent.list', () => rpc().request<AgentListResult>(nodeId, 'agent.list', cachedEtag ? { if_none_match: cachedEtag } : {})).then(async (agents) => {
          if (!agents || !(await open(gate))) return
          if (!agents.not_modified) useNodes.getState().setAgents(nodeId, agents.agents, agents.etag)
        }),
    },
    {
      cap: wantsWorkspace,
      start: (_caps, gate) =>
        step('workspace.list', () => rpc().request<WorkspaceListResult>(nodeId, 'workspace.list', {})).then(async (ws) => {
          if (!ws || !(await open(gate, wantsWorkspace))) return
          useNodes.getState().setProjects(nodeId, ws.root, ws.projects)
        }),
    },
    { start: (caps, gate) => step('session.sync', () => syncSessions(nodeId, caps, gate)) },
    {
      start: (_caps, gate) =>
        step('permission.list', () => rpc().request<PermissionListResult>(nodeId, 'permission.list', {})).then(async (perms) => {
          if (!perms || !(await open(gate))) return
          useSessions.getState().setPending(nodeId, perms.requests)
        }),
    },
    {
      start: (_caps, gate) =>
        step('node.devices', () => rpc().request<NodeDevicesResult>(nodeId, 'node.devices', {})).then(async (devices) => {
          if (!devices || !(await open(gate))) return
          useNodes.getState().setDevices(nodeId, devices.devices)
        }),
    },
    // 清单（只有支持的节点）：读先发（`todo.list`），重放待发改动排在闸门放行之后（spec/web.md § 4.12、§ 6.3）
    { cap: wantsTodo, start: (_caps, gate) => step('todo.sync', () => syncTodos(nodeId, gateFor(gate, wantsTodo))) },
    // Twin（只有支持的节点）：整表读一份状态、运行记录和问题，之后靠通知合并重读
    { cap: wantsTwin, start: (_caps, gate) => step('twin.sync', () => syncTwin(nodeId, gateFor(gate, wantsTwin))) },
    // 同组规则：先重放 `rule_outbox`，再在支持规则的节点读 `rule.list`；队列失败不挡读表，通知不触发跨节点转发。
    // 重放会改 daemon 的状态，所以整步排在版本检查之后
    {
      afterCheck: true,
      start: (caps) =>
        step('rule.sync', async () => {
          await resumeRuleSync(nodeId).catch((e: unknown) => console.warn('anycon: could not resume rule sync', e))
          if (caps.rules) await syncRules(nodeId)
        }),
    },
    // 还在等批准的接入请求（打开页面 / 重连后补齐；之后靠 node.enroll_requested / enroll_resolved 增量）
    {
      start: (_caps, gate) =>
        step('node.enroll_list', () => rpc().request<NodeEnrollListResult>(nodeId, 'node.enroll_list', {})).then(async (enrolls) => {
          if (!enrolls || !(await open(gate))) return
          useEnroll.getState().replaceNode(nodeId, enrolls.enrolls.map(parseEnrollInfo).filter((i) => i !== null))
        }),
    },
  ]
}

/** 列表失败也继续恢复打开会话的观察和历史。 */
async function syncSessionsLegacy(nodeId: string, gate: Gate): Promise<void> {
  const list = await step('session.list', () => rpc().request<SessionListResult>(nodeId, 'session.list', { include_archived: true }))
  if (!(await open(gate))) return
  if (list) await applySessionList(nodeId, list.sessions)
  syncRemainingOpen(nodeId, new Set())
}

/** resume 只注册连接级观察、不修改存储，允许和只读请求一起提前发送。 */
async function syncSessions(nodeId: string, caps: Caps, gate: Gate): Promise<void> {
  if (!wantsResume(caps)) return syncSessionsLegacy(nodeId, gate)
  const owned = new Map<string, symbol | undefined>()
  const delegated = new Map<string, symbol | undefined>()
  const entries: SessionResumeOpen[] = []
  for (const o of Object.values(useSessions.getState().open)) {
    if (o.nodeId !== nodeId) continue
    if (o.catchingUp) {
      delegated.set(o.sessionId, o.instance)
      continue
    }
    if (entries.length >= MAX_WATCHES || !beginSessionCatchUp(nodeId, o.sessionId)) continue
    owned.set(o.sessionId, o.instance)
    entries.push({ session_id: o.sessionId, after_seq: o.view.lastSeq, rewind_events: true })
  }
  const current = (id: string): boolean => {
    const o = useSessions.getState().open[id]
    return owned.has(id) && o?.nodeId === nodeId && o.instance === owned.get(id)
  }
  const release = async (): Promise<void> => {
    const unwatches = []
    for (const id of owned.keys()) {
      const o = useSessions.getState().open[id]
      // 重新打开的实例拥有自己的观察；迟到清理不能撤掉它。
      if (o && !current(id)) continue
      if (current(id)) cancelSessionCatchUp(id)
      unwatches.push(rpc().request(nodeId, 'session.unwatch', { session_id: id }).catch(() => undefined))
    }
    await Promise.all(unwatches)
  }
  const request = timed('rpc session.resume', () => rpc().request<SessionResumeResult>(nodeId, 'session.resume', { include_archived: true, open: entries }))
  // 闸门可能比响应晚到；提前接住拒绝，仍由下面的 try 处理结果。
  request.catch(() => undefined)
  const unfinished = new Set(owned.keys())
  let released = false
  let allowed = false
  try {
    allowed = await open(gate)
    if (!allowed) return
    if (!(await open(gate, wantsResume))) {
      await release()
      released = true
      await syncSessionsLegacy(nodeId, undefined)
      return
    }
    const result = await request
    const missing = new Set(result.open.filter((item) => current(item.session_id) && item.status === 'not_found').map((item) => item.session_id))
    await applySessionList(nodeId, result.sessions, missing)
    await Promise.all(result.open.map(async (item) => {
      if (!owned.has(item.session_id)) return
      unfinished.delete(item.session_id)
      if (current(item.session_id)) await applyResumedSession(nodeId, item, () => current(item.session_id))
      else if (!useSessions.getState().open[item.session_id]) void rpc().request(nodeId, 'session.unwatch', { session_id: item.session_id }).catch(() => undefined)
    }))
    const handled = new Set([...owned.keys()].filter(current))
    for (const [id, instance] of delegated) {
      const o = useSessions.getState().open[id]
      if (o?.nodeId === nodeId && o.instance === instance) handled.add(id)
    }
    syncRemainingOpen(nodeId, handled)
  } catch (e) {
    if (e instanceof RpcCallError && (e.kind === 'offline' || e.kind === 'closed' || e.kind === 'undeliverable')) {
      if (allowed && !released) for (const id of unfinished) if (current(id)) sessionSyncFailed(id, e)
      throw e
    }
    await release()
    released = true
    if (allowed) await syncSessionsLegacy(nodeId, undefined)
  } finally {
    if (!released && !allowed) await release()
    else if (!released) for (const id of unfinished) if (current(id)) finishSessionCatchUp(id)
  }
}

function syncRemainingOpen(nodeId: string, requested: Set<string>): void {
  for (const o of Object.values(useSessions.getState().open)) {
    if (o.nodeId === nodeId && !requested.has(o.sessionId)) void syncOpenSession(nodeId, o.sessionId)
  }
}

export async function syncNode(nodeId: string): Promise<void> {
  const nodes = useNodes.getState()
  if (!nodes.byId[nodeId]) return
  nodes.patch(nodeId, { syncing: true, syncFailed: false })
  // 闸门：新的 node.info 检查完之前，其余请求的结果一律不落地；这一轮作废（版本不兼容 / node.info 失败）时谁也不放行
  let settle!: (info: NodeInfo | null) => void
  const checked = new Promise<NodeInfo | null>((resolve) => (settle = resolve))
  const gated: Gate = (cap) => checked.then((i) => i !== null && (!cap || cap(i.capabilities)))
  try {
    const stored = useNodes.getState().byId[nodeId]?.info
    // 缓存里的 node.info 自己就版本不兼容：当作没有缓存，等新的 node.info 检查完再发其余请求
    const cached = stored && protocolCompatible(stored.protocol_version) ? stored : undefined
    const steps = syncSteps(nodeId, useNodes.getState().byId[nodeId]?.agentsEtag)
    // node.info 先发（daemon 按到达顺序处理，它先得到答复）
    const infoP = timed('rpc node.info', () => rpc().request<NodeInfo>(nodeId, 'node.info', {}))
    // 本地缓存里有这个节点的 node.info：读请求按缓存的能力和 node.info 一起发（省掉一次 浏览器 → hub → daemon 的往返），
    // 结果等新的 node.info 检查完才落地；会改 daemon 状态的步骤（重放待发改动）不发
    const early = cached ? steps.filter((s) => !s.afterCheck && (!s.cap || s.cap(cached.capabilities))).map((s) => s.start(cached.capabilities, gated)) : []
    // 这一轮作废时没人等它们：接住它们的失败，别变成未处理的 rejection
    for (const p of early) p.catch(() => undefined)

    let info: NodeInfo
    try {
      info = await infoP
    } catch (e) {
      settle(null)
      throw e
    }
    useNodes.getState().setInfo(nodeId, info)
    if (!protocolCompatible(info.protocol_version)) {
      settle(null)
      useNodes.getState().patch(nodeId, { versionMismatch: true, syncing: false })
      return
    }
    useNodes.getState().patch(nodeId, { versionMismatch: false })
    settle(info)

    // 会改 daemon 状态的步骤和缓存里没有的能力：现在补发（node.info 已经检查过，不用再等闸门）
    const late = steps
      .filter((s) => (cached ? !!s.afterCheck || (!!s.cap && !s.cap(cached.capabilities)) : true) && (!s.cap || s.cap(info.capabilities)))
      .map((s) => s.start(info.capabilities, undefined))
    // 链路断了任何一步都会抛出（见 step），Promise.all 随之失败；其余各步自己吞掉错误、只影响自己那一块
    await Promise.all([...early, ...late])
    await flushUnsent(nodeId)
    useNodes.getState().patch(nodeId, { synced: true, syncing: false, syncFailed: false })
  } catch (e) {
    settle(null)
    // 链路断了是常态（会再同步一次）；其它错误让用户知道数据可能不是最新的
    console.warn(`anycon: syncing node ${nodeId.slice(0, 8)} failed`, e)
    const linkDown = e instanceof RpcCallError && (e.kind === 'offline' || e.kind === 'closed' || e.kind === 'undeliverable')
    useNodes.getState().patch(nodeId, { syncing: false, ...(linkDown ? {} : { syncFailed: true }) })
    if (!linkDown) toast.error(i18n.t('errors.syncFailed', { error: describeError(e, i18n.t.bind(i18n)) }))
  }
}

export async function applySessionList(nodeId: string, remote: SessionSummary[], missingOpen: ReadonlySet<string> = new Set()): Promise<void> {
  const st = useSessions.getState()
  const local: Record<string, { cachedSeq: number }> = {}
  for (const s of Object.values(st.list)) if (s.node_id === nodeId) local[s.id] = { cachedSeq: s.cached_seq }
  const plan = planSessionSync(local, remote)

  // 正在看的会话在列表里不见了：先确认再判定已删除（list 可能被截断）
  const deleted: string[] = []
  for (const id of plan.deleted) {
    if (st.open[id] && !missingOpen.has(id)) {
      const still = await rpc()
        .request<SessionSummary>(nodeId, 'session.get', { session_id: id })
        .catch((e: unknown) => (e instanceof RpcCallError && e.kind === 'rpc' && e.code === 'not_found' ? null : undefined))
      if (still) {
        useSessions.getState().upsertSummaries(nodeId, [still])
        continue
      }
      if (still === undefined) continue
    }
    deleted.push(id)
  }
  if (deleted.length > 0) {
    // resume 已确认不存在的打开会话保留视图，以便按独立同步的规则显示 not_found。
    const open = Object.fromEntries(Object.entries(useSessions.getState().open)
      .filter(([id, o]) => deleted.includes(id) && missingOpen.has(id) && o.nodeId === nodeId))
    useSessions.getState().removeSessions(deleted, nodeId)
    if (Object.keys(open).length > 0) useSessions.setState((s) => ({ open: { ...s.open, ...open } }))
  }

  for (const id of plan.reset) await db.clearEvents(id).catch(storageFailed('clear the stale event cache'))
  useSessions.getState().upsertSummaries(nodeId, plan.upsert)
  if (plan.reset.length > 0)
    useSessions.setState((s) => {
      const list = { ...s.list }
      for (const id of plan.reset) if (list[id]) list[id] = { ...list[id]!, cached_seq: 0 }
      return { list }
    })
}
