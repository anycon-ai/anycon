// 把 agent 账号用量同步进全局的 store（daemon.md § 5.8）。只有这里发 `agent.usage`；显示的地方只读 store。
//
// 频率分两层：这里每分钟问 daemon 一次，它马上回手里的数字，代价只是一条小消息；真正去问 agent（起一个进程，约 4 秒）
// 由 daemon 决定，最多 5 分钟一次。页面在后台、节点不在线、旧 daemon 时不问，没人看的时候也就没有进程被拉起来。
import { useEffect } from 'react'
import type { AgentUsageResult } from '@/protocol'
import { rpc } from '@/transport/instance'
import { useNodes, type NodeEntry } from '@/stores/nodes'

export const USAGE_POLL_MS = 60_000

const canAsk = (e: NodeEntry | undefined): boolean => e?.conn === 'ready' && e.synced && e.info?.capabilities.agent_usage === true

/** 读一次写进 store。`refresh` = 用户点了「重新检测」。读不到就留着原来的，下一次再问。 */
export async function syncUsage(nodeId: string, refresh = false): Promise<void> {
  if (!canAsk(useNodes.getState().byId[nodeId])) return
  try {
    const r = await rpc().request<AgentUsageResult>(nodeId, 'agent.usage', { refresh })
    useNodes.getState().setUsage(nodeId, r.agents)
  } catch (e) {
    console.debug('anycon: could not read the agent usage', e)
  }
}

/** 当前节点，加上它的镜像 agent 的源节点（用量记在源节点上），能问的那些。拼成字符串，好直接当 effect 的依赖。 */
function targetsOf(byId: Readonly<Record<string, NodeEntry>>, nodeId: string | undefined): string {
  const current = nodeId ? byId[nodeId] : undefined
  if (!current) return ''
  const hosts = current.agents.flatMap((a) => (a.host ? [a.host.node_id] : []))
  return [...new Set([current.id, ...hosts])].filter((id) => canAsk(byId[id])).join(' ')
}

/** 挂在应用外壳上，全局一处。 */
export function useUsageSync(nodeId: string | undefined): void {
  const targets = useNodes((s) => targetsOf(s.byId, nodeId))
  useEffect(() => {
    if (!targets) return
    const ask = (): void => {
      if (document.visibilityState === 'visible') for (const id of targets.split(' ')) void syncUsage(id)
    }
    ask()
    const timer = setInterval(ask, USAGE_POLL_MS)
    document.addEventListener('visibilitychange', ask)
    return () => {
      clearInterval(timer)
      document.removeEventListener('visibilitychange', ask)
    }
  }, [targets])
}
