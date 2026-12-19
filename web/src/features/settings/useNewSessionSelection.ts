import { useEffect, useMemo, useState } from 'react'
import type { AgentInfo } from '@/protocol'
import type { NodeEntry } from '@/stores/nodes'
import { usePrefs } from '@/stores/prefs'
import { resolveDefaults, selectionKey, type Selection } from './resolve'

/** 新建会话与清单手动派发共用同一套默认值和风险提示（spec/web.md § 5.4）。 */
export function useNewSessionSelection(entry: NodeEntry | undefined, agent: AgentInfo | undefined) {
  const key = entry && agent ? selectionKey(entry.id, agent.id) : null
  const defaults = agent && entry?.agentDefaults[agent.id]
  const forbidden = entry?.dangerousForbidden
  const [edited, setSelection] = useState<Selection | null>(null)
  useEffect(() => setSelection(null), [key])

  const initial = useMemo(() => {
    if (!key || !agent) return null
    const lastUsed = usePrefs.getState().lastUsed[key]
    return resolveDefaults(agent, [lastUsed, defaults], { excludeDangerous: forbidden })
  }, [key, agent, defaults, forbidden])

  // 后台刷新 agent 列表时重新校验已编辑的值，避免把手动选的普通模式切回危险默认值。
  const selection = agent && edited && initial
    ? resolveDefaults(agent, [edited, initial], { excludeDangerous: forbidden })
    : initial
  const dangerousDefault = selection?.mode === initial?.mode
    ? agent?.modes?.find((m) => m.id === selection?.mode && m.risk === 'dangerous')
    : undefined
  return { selection, setSelection, dangerousDefault }
}
