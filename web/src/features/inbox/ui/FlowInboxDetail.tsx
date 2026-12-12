import { Link } from '@tanstack/react-router'
import { useTranslation } from 'react-i18next'
import { FlowGate } from '@/features/flows/FlowGate'
import { FlowResume } from '@/features/flows/FlowResume'
import { flowName, flowRunAnchor, pauseLabel } from '@/features/flows/labels'
import { useFlowRun } from '@/features/flows/useFlowRun'
import { holdHandled, unmarkHandled } from '@/features/session/inflight'
import { Button } from '@/ui/Button'
import type { FlowInboxItem } from '../derive'

export function FlowInboxDetail({ item, nodeParam, online, armed }: { item: FlowInboxItem; nodeParam: string; online: boolean; armed: boolean }) {
  const { t } = useTranslation()
  const { run, nodeId, key } = item
  const props = { nodeId, disabled: !online || !armed, onAttempt: () => holdHandled(key), onFailure: () => unmarkHandled(key) }
  return (
    <div className="space-y-3 text-sm">
      <p className="font-medium">{flowName(t, run.flow_id, run.flow_name)}</p>
      {item.kind === 'flow_gate' && run.gate ? (
        <GateDetail key={run.gate.seq} run={run} gate={run.gate} {...props} />
      ) : run.pause ? (
        <>
          <p>{pauseLabel(t, run.pause.reason)}</p>
          <FlowResume run={run} {...props} />
        </>
      ) : null}
      <Link to="/todos/$node/$todo" params={{ node: nodeParam, todo: run.todo_id }} hash={flowRunAnchor(run.id)} className="inline-flex min-h-8 items-center font-medium text-accent-text hover:underline max-md:min-h-11">{t('flows.openRun')}</Link>
    </div>
  )
}

function GateDetail({ nodeId, run, gate, ...actions }: {
  nodeId: string
  run: FlowInboxItem['run']
  gate: NonNullable<FlowInboxItem['run']['gate']>
  disabled: boolean
  onAttempt: () => void
  onFailure: () => void
}) {
  const { t } = useTranslation()
  const { detail, error, online, retry } = useFlowRun(nodeId, run.id, gate.seq)
  return (
    <>
      {gate.form === 'question' && !detail && !error && <p role="status">{t(online ? 'flows.loadingRun' : 'flows.runOffline')}</p>}
      {error ? (
        <p className="flex flex-wrap items-center gap-2 text-danger" role="alert">
          {t('flows.runLoadFailed')}
          <Button size="sm" disabled={actions.disabled} onClick={retry}>{t('todos.retry')}</Button>
        </p>
      ) : null}
      <FlowGate nodeId={nodeId} runId={run.id} gate={gate} detail={detail} loading={online && !detail && !error} {...actions} />
    </>
  )
}
