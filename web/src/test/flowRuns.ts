// 给一项造一次流程运行（运行列表 `useFlowRuns` 里只放没结束的），节点声明支持流程。
import type { FlowRun } from '@/protocol'
import { useFlowRuns } from '@/features/flows/service'
import { useNodes } from '@/stores/nodes'
import { flowRun } from './factories'

export function enableFlow(nodeId: string): void {
  const info = useNodes.getState().byId[nodeId]!.info!
  useNodes.getState().patch(nodeId, { info: { ...info, capabilities: { ...info.capabilities, flow: true } } })
}

export function startRun(nodeId: string, todoId: string, over: Partial<FlowRun> = {}): void {
  enableFlow(nodeId)
  const run = flowRun({ id: `run-${todoId}`, todo_id: todoId, ...over })
  useFlowRuns.setState((s) => ({ nodes: { ...s.nodes, [nodeId]: { ...s.nodes[nodeId], [run.id]: run } } }))
}

export const endRuns = (): void => useFlowRuns.setState({ nodes: {} })
