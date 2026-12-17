// 会话的 agent 显示名：从节点报的 agent 列表里找，找不到（节点还没报、agent 已经不在了）时用 id。
import { useNodes } from '@/stores/nodes'

export function useAgentLabel(nodeId: string, agentId: string): string {
  return useNodes((s) => s.byId[nodeId]?.agents.find((a) => a.id === agentId)?.label) ?? agentId
}
