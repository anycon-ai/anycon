import { useEffect, useState } from 'react'
import type { FlowExec, FlowRun, FlowRunGetResult } from '@/protocol'
import { useNodes } from '@/stores/nodes'
import { loadFlowRun, watchFlowRun } from './service'

interface RunRead {
  key: string
  run?: FlowRun
  detail?: FlowRunGetResult
  error?: boolean
}

function mergeExecs(before: FlowExec[], updates: Map<number, FlowExec>): FlowExec[] {
  const bySeq = new Map(before.map((exec) => [exec.seq, exec]))
  for (const [seq, exec] of updates) bySeq.set(seq, exec)
  return [...bySeq.values()].sort((a, b) => a.seq - b.seq)
}

export function useFlowRun(nodeId: string, id: string | undefined, gateSeq?: number) {
  const entry = useNodes((s) => s.byId[nodeId])
  const supported = entry?.info?.capabilities.flow === true
  const online = entry?.conn === 'ready' && !entry.versionMismatch
  const key = JSON.stringify([nodeId, id, gateSeq])
  const [read, setRead] = useState<RunRead>()
  const [attempt, setAttempt] = useState(0)
  useEffect(() => {
    if (!id || !supported || !online) return
    let live = true
    let latestRun: FlowRun | undefined
    let loading = true
    const updates = new Map<number, FlowExec>()
    setRead((prev) => prev?.key === key ? { ...prev, error: false } : { key })
    const unwatch = watchFlowRun(nodeId, id, (update) => {
      if ('run' in update) {
        latestRun = update.run
        setRead((prev) => prev?.key === key ? { ...prev, run: update.run } : { key, run: update.run })
      } else if (gateSeq === undefined || update.exec.seq === gateSeq) {
        if (loading) updates.set(update.exec.seq, update.exec)
        else setRead((prev) => {
          if (prev?.key !== key || !prev.detail) return prev
          return { ...prev, detail: { ...prev.detail, execs: mergeExecs(prev.detail.execs, new Map([[update.exec.seq, update.exec]])) } }
        })
      }
    })
    void loadFlowRun(nodeId, id, gateSeq, () => live).then(
      (detail) => {
        if (!live) return
        loading = false
        setRead({ key, detail: { ...detail, execs: mergeExecs(detail.execs, updates) }, run: latestRun ?? detail.run })
        updates.clear()
      },
      () => {
        if (!live) return
        loading = false
        updates.clear()
        setRead((prev) => ({ ...(prev?.key === key ? prev : { key }), error: true }))
      },
    )
    return () => {
      live = false
      unwatch()
    }
  }, [attempt, gateSeq, id, key, nodeId, online, supported])
  return { ...(read?.key === key && supported ? read : undefined), online, retry: () => setAttempt((n) => n + 1) }
}
