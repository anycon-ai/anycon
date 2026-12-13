import type { AgentInfo, MirrorLink } from '@/protocol'
import { readyAgents, type NodeEntry } from '@/stores/nodes'
import { sessionAgentChoices } from '@/features/mirror/agent'

const localFirst = (a: AgentInfo, b: AgentInfo) => Number(!!a.host) - Number(!!b.host) || (a.id < b.id ? -1 : a.id > b.id ? 1 : 0)

/** 派发只预选可用的 agent。纯本机下拉保留节点顺序，编辑定义时还可选暂不可用的本机 agent（web.md § 17.1、§ 17.5）。 */
export function roleAgents(entry: NodeEntry | undefined) {
  const ready = readyAgents(entry)
  const listed = [...ready].sort(localFirst).concat(sessionAgentChoices(entry).filter(agent => !ready.includes(agent)))
  const locals = (entry?.agents ?? []).filter(agent => !agent.host)
  const editable = locals.concat(listed.filter(agent => agent.host))
  return { ready, listed, editable }
}

/** 「哪一种 agent」：本机 agent 是 id，镜像 agent 是 `@` 前面那一段（daemon.md § 30.16）。 */
export function agentKind(agent: AgentInfo): string {
  return agent.host ? agent.id.split('@')[0] ?? agent.id : agent.id
}

/** 角色缺省的 agent，和 daemon 的缺省选择一致：本机的优先，镜像的靠后。`ready` 是可用的 agent，`other` 是 `differ_from` 角色选中的 agent。 */
export function defaultRoleAgent(ready: readonly AgentInfo[], other?: AgentInfo): AgentInfo | undefined {
  const ordered = [...ready].sort(localFirst)
  if (!other) return ordered[0]
  const kind = agentKind(other)
  return ordered.find((agent) => agentKind(agent) !== kind)
    ?? ordered.find((agent) => agent.id !== other.id)
    ?? ordered[0]
}

/** 角色会用的权限模式，和 daemon 一致：第一个无人值守且不危险的模式，没有就用 agent 的缺省模式。 */
export function roleMode(agent: AgentInfo | undefined): string | undefined {
  const modes = agent?.modes ?? []
  return (modes.find((mode) => mode.unattended && mode.risk !== 'dangerous') ?? modes.find((mode) => mode.default))?.id
}

/** 这个角色的每次改动和命令是否都要人批准：镜像 agent 且它会用的模式不是 `auto`。 */
export function needsApproval(agent: AgentInfo | undefined, mode?: string | null): boolean {
  return !!agent?.host && (mode ?? roleMode(agent)) !== 'auto'
}

export interface QuotaHint {
  nodeId: string
  name: string
  remaining: number
  short: boolean
}

/** 用到的每个镜像节点上次读到的剩余轮数；对方状态还没读到的节点不出现。 */
export function quotaHints(used: readonly AgentInfo[], links: readonly MirrorLink[], max: number): QuotaHint[] {
  const hosts = new Map<string, string>()
  for (const agent of used) if (agent.host) hosts.set(agent.host.node_id, agent.host.name)
  return [...hosts].flatMap(([nodeId, name]) => {
    const remaining = links.find((link) => link.node_id === nodeId)?.status?.remaining_turns
    return remaining === undefined ? [] : [{ nodeId, name, remaining, short: remaining < max }]
  })
}
