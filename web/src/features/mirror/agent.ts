import type { TFunction } from 'i18next'
import type { AgentInfo, MirrorAgent, ModeInfo } from '@/protocol'
import { cleanHintText } from '@/lib/hint'
import { readyAgents, type NodeEntry } from '@/stores/nodes'

export const MIRROR_AGENT_ISSUES = {
  host_offline: 'mirror.agentOffline',
  link_revoked: 'mirror.linkRevoked',
  source_paused: 'mirror.agentPaused',
  target_off: 'mirror.targetOff',
} as const

function knownIssue(code: string): code is keyof typeof MIRROR_AGENT_ISSUES {
  return Object.hasOwn(MIRROR_AGENT_ISSUES, code)
}

export function mirrorAgentProblem(t: TFunction, agent: Pick<MirrorAgent, 'status' | 'issue'>, override?: keyof typeof MIRROR_AGENT_ISSUES): string | undefined {
  const code = override ?? agent.issue?.code
  if (code && knownIssue(code)) return t(MIRROR_AGENT_ISSUES[code])
  if (agent.status === 'ready') return undefined
  return cleanHintText(agent.issue?.message, 240) || t(`agent.status.${agent.status}`)
}

export function sessionAgentChoices(entry: NodeEntry | undefined): AgentInfo[] {
  const ready = readyAgents(entry)
  return [...ready, ...(entry?.agents ?? []).filter((agent) => agent.host && (!agent.enabled || agent.status !== 'ready'))]
}

export function agentDisplayLabel(agent: AgentInfo): string {
  return agent.host ? cleanHintText(agent.label, 128) || agent.id : agent.label
}

export const MIRROR_MODES = {
  default: ['mirror.modes.default.label', 'mirror.modes.default.description'],
  accept_edits: ['mirror.modes.acceptEdits.label', 'mirror.modes.acceptEdits.description'],
  auto: ['mirror.modes.auto.label', 'mirror.modes.auto.description'],
  bypass: ['mirror.modes.bypass.label', 'mirror.modes.bypass.description'],
} as const

function isMirrorMode(id: string): id is keyof typeof MIRROR_MODES {
  return Object.hasOwn(MIRROR_MODES, id)
}

export function localizeAgentMode(t: TFunction, agent: AgentInfo, mode: ModeInfo): ModeInfo {
  if (!agent.host || !isMirrorMode(mode.id)) return mode
  const [label, description] = MIRROR_MODES[mode.id]
  return { ...mode, label: t(label), description: t(description, { name: cleanHintText(agent.host.name) || agent.host.node_id }) }
}

/** 镜像会话还停在「自动」模式，而这个 agent 现在报的模式里已经没有它（信任被关掉，或对方不再提供审查器）。 */
export function autoModeUnavailable(agent: AgentInfo | undefined, mode: string | null | undefined): boolean {
  return !!agent && (!!agent.host || agent.id.includes('@')) && mode === 'auto' && !(agent.modes ?? []).some((m) => m.id === 'auto')
}
