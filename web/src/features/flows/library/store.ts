// 流程表只在内存里。整表请求期间另记通知，重连、忘记节点或登出后丢弃旧回复。
import { create } from 'zustand'
import { useEffect } from 'react'
import { useNodes } from '@/stores/nodes'
import { useNodeFilter } from '@/lib/nodeFilter'
import { METHODS, type Flow, type FlowChanged, type FlowConfig, type FlowListResult, type FlowSummary } from '@/protocol'
import { rpc } from '@/transport/instance'

interface Library {
  items?: FlowSummary[]
  revision?: number
  failed?: boolean
  loading?: boolean
  config?: FlowConfig
  versions?: Record<string, number | null>
}

export const useLibraries = create<{ nodes: Record<string, Library> }>(() => ({ nodes: {} }))
const reads = new Map<string, FlowChanged[]>()
// 「复制自」的来源名和定义一样只在内存里，不进历史记录。
const seeds = new Map<string, { flow: Flow; drafted: boolean; from?: string }>()
export function seed(node: string, flow: Flow, drafted = false, from?: string) { seeds.set(node, { flow, drafted, ...(from !== undefined && { from }) }) }
export const pending = (node: string) => seeds.get(node)
export function clearSeed(node: string) { seeds.delete(node) }

export function forgetLibrary(node?: string) {
  if (!node) {
    reads.clear()
    seeds.clear()
    useLibraries.setState({ nodes: {} })
    return
  }
  reads.delete(node)
  seeds.delete(node)
  useLibraries.setState(({ nodes }) => {
    const { [node]: _removed, ...rest } = nodes
    return { nodes: rest }
  })
}

export function useLibraryNodes() {
  const { selected } = useNodeFilter()
  const entries = useNodes(s => s.byId)
  return selected.filter(id => entries[id]?.info?.capabilities.flow_routing)
}

function patch(node: string, change: Partial<Library>) {
  if (!useNodes.getState().byId[node]?.info?.capabilities.flow_routing) return
  useLibraries.setState(({ nodes }) => ({ nodes: { ...nodes, [node]: { ...nodes[node], ...change } } }))
}

function merge(items: FlowSummary[], notice: FlowChanged) {
  if (notice.flow && items.some(x => x.id === notice.id && x.updated_ms > notice.flow!.updated_ms)) return items
  const other = items.filter(item => item.id !== notice.id)
  if (!notice.deleted && notice.flow) other.push(notice.flow)
  return other
}

const sorted = (items: FlowSummary[]) => items.sort((a, b) => Number(b.builtin) - Number(a.builtin) || b.updated_ms - a.updated_ms)

export function onFlowChanged(node: string, change: FlowChanged) {
  if (!change?.id || (!change.deleted && change.flow?.id !== change.id)) return
  const { items, versions } = useLibraries.getState().nodes[node] ?? {}
  if (change.flow && (versions?.[change.id] ?? 0) > change.flow.updated_ms) return
  reads.get(node)?.push(change)
  patch(node, { versions: { ...versions, [change.id]: change.deleted ? null : change.flow!.updated_ms }, ...(items && { items: sorted(merge(items, change)) }) })
}

// 保存回复可能先于通知到达。只并入摘要，不能把步骤和角色配置留在列表里。
export function recordSave(node: string, flow: Flow) {
  const { id, format, name, bounds, updated_ms, created_ms, errors, warnings } = flow
  if (!id || !bounds || updated_ms == null || created_ms == null) return
  const current = useLibraries.getState().nodes[node]?.versions?.[id]
  if (current === null || (current !== undefined && current >= updated_ms)) return
  const roles = Object.fromEntries(Object.entries(flow.roles).map(([key, role]) => [key, { label: role.label }]))
  onFlowChanged(node, { id, deleted: false, flow: { id, format, name, bounds, roles, builtin: false, updated_ms, created_ms, errors, warnings } })
}

export function onConfigChanged(node: string, config: FlowConfig) {
  if (config) patch(node, { config })
}

export async function syncLibrary(node: string) {
  if (!useNodes.getState().byId[node]?.info?.capabilities.flow_routing) return forgetLibrary(node)
  const changes: FlowChanged[] = []
  reads.set(node, changes)
  patch(node, { loading: true, failed: false })
  try {
    const { flows } = await rpc().request<FlowListResult>(node, METHODS.FLOW_LIST, {})
    if (reads.get(node) === changes) {
      const revision = (useLibraries.getState().nodes[node]?.revision ?? 0) + 1
      patch(node, { items: sorted(changes.reduce(merge, [...flows])), revision, loading: false, versions: {} })
    }
  } catch {
    if (reads.get(node) === changes) patch(node, { failed: true, loading: false })
  } finally {
    if (reads.get(node) === changes) reads.delete(node)
  }
}

export function useLibrary(node: string, enabled = true) {
  const library = useLibraries(s => s.nodes[node])
  const entry = useNodes(s => s.byId[node])
  const online = entry?.conn === 'ready' && !entry.versionMismatch
  useEffect(() => {
    if (enabled && online && !library?.items && !library?.failed && !reads.has(node)) void syncLibrary(node)
  }, [enabled, online, library, node])
  return { ...library, online, entry }
}
