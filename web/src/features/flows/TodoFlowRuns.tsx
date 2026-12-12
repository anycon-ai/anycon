import { useMemo, useState } from 'react'
import { Link } from '@tanstack/react-router'
import { useTranslation } from 'react-i18next'
import type { Flow, FlowExec, FlowNode, FlowRun } from '@/protocol'
import { useNodes } from '@/stores/nodes'
import { formatDateTime } from '@/lib/format'
import { shortNodeId } from '@/lib/ids'
import { Button } from '@/ui/Button'
import { Dialog } from '@/ui/Overlay'
import type { ViewTodo } from '@/features/todos/types'
import { flowError } from './errors'
import { FlowGate } from './FlowGate'
import { FlowResume } from './FlowResume'
import { flowName, flowRunAnchor, pauseText, stepLabel } from './labels'
import { cancelFlow, isActiveRun, pauseFlow, useFlowRuns } from './service'
import { useFlowRun } from './useFlowRun'


export function TodoFlowRuns({ item }: { item: ViewTodo }) {
  const { t } = useTranslation()
  const supported = useNodes((s) => s.byId[item.node_id]?.info?.capabilities.flow === true)
  const active = useFlowRuns((s) => s.nodes[item.node_id])
  const ids = new Set(Object.values(active ?? {}).filter((run) => run.todo_id === item.id).map((run) => run.id))
  for (const id of (item.runs ?? []).slice().reverse()) ids.add(id)
  if (!supported || !ids.size) return null
  return (
    <section className="space-y-3 border-t border-border pt-4">
      <h3 className="text-sm font-semibold">{t('flows.runs')}</h3>
      {[...ids].map((id) => <RunCard key={id} nodeId={item.node_id} id={id} summary={active?.[id]} />)}
    </section>
  )
}

function RunCard({ nodeId, id, summary }: { nodeId: string; id: string; summary?: FlowRun }) {
  const { t, i18n } = useTranslation()
  const { detail, run: loadedRun, online, error, retry } = useFlowRun(nodeId, id)
  const run = loadedRun ?? summary
  const order = useNodes((s) => s.order)
  const agents = useNodes((s) => s.byId[nodeId]?.agentsLoaded ? s.byId[nodeId].agents : undefined)
  const [busy, setBusy] = useState(false)
  const [actionError, setActionError] = useState<string | null>(null)
  const [confirmCancel, setConfirmCancel] = useState(false)

  async function act(action: 'pause' | 'cancel') {
    setBusy(true)
    setActionError(null)
    try {
      await (action === 'pause' ? pauseFlow(nodeId, id) : cancelFlow(nodeId, id))
    } catch (cause) {
      setActionError(flowError(cause, t))
    } finally {
      setBusy(false)
      setConfirmCancel(false)
    }
  }

  const status = run?.status
  const statusKey = status === 'running' || status === 'waiting' || status === 'paused' || status === 'done' || status === 'cancelled' ? status : 'unknown'
  const hold = run?.hold
  const pause = run?.pause ? pauseText(t, run.pause, (ms) => formatDateTime(ms, i18n.language), { flow: detail?.flow, roles: run.roles, agents }) : undefined
  return (
    <article id={flowRunAnchor(id)} className="scroll-mt-4 space-y-3 rounded-md border border-border p-3 text-sm" data-testid="flow-run">
      <h4 className="font-semibold">{run ? flowName(t, run.flow_id, run.flow_name) : t('flows.run')}</h4>
      {run ? (
        <div className="space-y-1 text-fg-muted" role="status">
          <p className="flex flex-wrap gap-x-3">
            <span className="font-medium text-fg">{t(`flows.runStatus.${statusKey}`)}</span>
            <span>{t('flows.dispatches', { used: run.dispatches, limit: run.limits.max_dispatches })}</span>
            {run.limits.deadline_ms != null ? <span>{t('flows.runDeadline', { time: formatDateTime(run.limits.deadline_ms, i18n.language) })}</span> : null}
          </p>
          {run.pause && status === 'paused' ? (
            <>
              <p>
                {pause?.label}
                {run.pause.node ? ` · ${cleanStepId(run.pause.node)}` : null}
                {run.pause.resume_at_ms != null && !(run.pause.reason === 'agent_unavailable' && pause?.hint) ? ` · ${t('flows.autoResume', { time: formatDateTime(run.pause.resume_at_ms, i18n.language) })}` : null}
              </p>
              {pause?.hint ? <p>{pause.hint}</p> : null}
            </>
          ) : null}
          {hold ? <p>{t(hold === 'capacity' || hold === 'node_paused' ? `flows.hold.${hold}` : 'flows.unknownStatus')}</p> : null}
        </div>
      ) : null}
      {error ? (
        <p className="flex flex-wrap items-center gap-2 text-danger" role="alert">
          {t('flows.runLoadFailed')}
          <Button size="sm" onClick={retry} disabled={!online}>{t('todos.retry')}</Button>
        </p>
      ) : !detail ? <p role="status" className="text-fg-muted">{t(online ? 'flows.loadingRun' : 'flows.runOffline')}</p> : null}
      {detail ? <RunOutline flow={detail.flow} execs={detail.execs} nodeParam={shortNodeId(nodeId, order)} /> : null}
      {run?.gate && status === 'waiting' ? <FlowGate key={run.gate.seq} nodeId={nodeId} runId={id} gate={run.gate} detail={detail} loading={online && !detail && !error} disabled={!online || busy} /> : null}
      {run && isActiveRun(run) ? (
        <div className="flex flex-wrap gap-2">
          {status === 'running' ? <Button size="sm" disabled={!online || busy} onClick={() => void act('pause')}>{t('flows.pause')}</Button> : null}
          {status === 'paused' && run.pause ? <FlowResume nodeId={nodeId} run={run} disabled={!online || busy} /> : null}
          <Button size="sm" variant="outline-danger" disabled={!online || busy} onClick={() => setConfirmCancel(true)}>{t('flows.cancelRun')}</Button>
        </div>
      ) : null}
      {actionError ? <p className="text-danger" role="alert">{actionError}</p> : null}
      <Dialog open={confirmCancel && !!run && isActiveRun(run)} onOpenChange={(open) => !busy && setConfirmCancel(open)} title={t('flows.cancelRun')} description={t('flows.cancelBody')} closeLabel={t('common.close')}>
        <div className="flex justify-end gap-2">
          <Button disabled={busy} onClick={() => setConfirmCancel(false)}>{t('common.cancel')}</Button>
          <Button variant="danger" disabled={busy || !online} onClick={() => void act('cancel')}>{t('flows.cancelRun')}</Button>
        </div>
      </Dialog>
    </article>
  )
}

function cleanStepId(id: string): string {
  return id.replace(/[^a-z0-9_]/g, '')
}

function RunOutline({ flow, execs, nodeParam }: { flow: Flow; execs: FlowExec[]; nodeParam: string }) {
  const { t } = useTranslation()
  const { byNode, blockPosition } = useMemo(() => {
    const positions = new Map<string, number>()
    const map = new Map<string, FlowExec[]>()
    for (const exec of execs) {
      const entries = map.get(exec.node) ?? []
      entries.push(exec)
      map.set(exec.node, entries)
      for (const position of exec.at) positions.set(position.node, position.index)
    }
    return { byNode: map, blockPosition: positions }
  }, [execs])
  return <OutlineList nodes={flow.body} byNode={byNode} blockPosition={blockPosition} flowId={flow.id} nodeParam={nodeParam} label={t('flows.outline')} />
}

function OutlineList({ nodes, byNode, blockPosition, flowId, nodeParam, parents = [], label }: {
  nodes: FlowNode[]
  byNode: ReadonlyMap<string, FlowExec[]>
  blockPosition: ReadonlyMap<string, number>
  flowId: Flow['id']
  nodeParam: string
  parents?: FlowNode[]
  label?: string
}) {
  const { t } = useTranslation()
  return (
    <ol aria-label={label} className="space-y-1 border-l border-border pl-3" role="list">
      {nodes.map((node, index) => {
        const title = stepLabel(t, flowId, node)
        switch (node.kind) {
          case 'loop':
          case 'map': {
            const position = blockPosition.get(node.id)
            return (
              <li key={node.id}>
                <p className="font-medium">
                  {title}{' '}
                  <span className="font-normal text-fg-muted">{t(`flows.block.${node.kind}`, { count: node.max })}</span>
                  {node.kind === 'loop' && position !== undefined ? <span className="ml-2 font-normal text-fg-muted">{t('flows.loopRound', { number: position })}</span> : null}
                </p>
                <OutlineList nodes={node.body} byNode={byNode} blockPosition={blockPosition} flowId={flowId} nodeParam={nodeParam} parents={[...parents, node]} />
              </li>
            )
          }
          case 'agent':
          case 'gate': {
            const entries = byNode.get(node.id)
            return (
              <li key={node.id}>
                <p className="font-medium">{title}{!entries?.length ? <span className="ml-2 font-normal text-fg-muted">{t('flows.notStarted')}</span> : null}</p>
                {entries?.length ? (
                  <ul className="space-y-1 pb-1 pl-2 text-fg-muted" role="list">
                    {entries.map((exec) => {
                      const status = exec.status === 'running' || exec.status === 'ok' || exec.status === 'failed' || exec.status === 'waiting' ? exec.status : 'unknown'
                      return (
                        <li key={exec.seq} className="flex flex-wrap items-baseline gap-x-2">
                          {exec.at.map((at) => {
                            const parent = parents.find((candidate) => (candidate.kind === 'loop' || candidate.kind === 'map') && candidate.id === at.node)
                            return <span key={at.node}>{t(parent?.kind === 'loop' ? 'flows.loopRound' : 'flows.mapItem', { number: at.index })}</span>
                          })}
                          <span>{t('flows.attempt', { number: exec.attempt })}</span>
                          <span className={status === 'failed' ? 'text-danger' : undefined}>{t(`flows.execStatus.${status}`)}</span>
                          {exec.session_id ? (
                            <Link to="/n/$node/s/$session" params={{ node: nodeParam, session: exec.session_id }} className="font-medium text-accent-text hover:underline">{t('inbox.openSession')}</Link>
                          ) : null}
                        </li>
                      )
                    })}
                  </ul>
                ) : null}
              </li>
            )
          }
          default:
            return <li key={index}>{title}</li>
        }
      })}
    </ol>
  )
}
