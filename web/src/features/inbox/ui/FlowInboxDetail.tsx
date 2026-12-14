import { Link } from '@tanstack/react-router'
import { useTranslation } from 'react-i18next'
import type { Flow, FlowPause, MirrorLink } from '@/protocol'
import { FlowGate } from '@/features/flows/FlowGate'
import { MergePauseDetail } from '@/features/flows/FlowMerge'
import { FlowResume } from '@/features/flows/FlowResume'
import { flowName, flowRunAnchor, pauseNeedsAgent, pauseText } from '@/features/flows/labels'
import { useFlowRun } from '@/features/flows/useFlowRun'
import { useMirrorLinks } from '@/features/flows/remoteChecks'
import { PauseDetail } from '@/features/flows/RunOutline'
import { holdHandled, unmarkHandled } from '@/features/session/inflight'
import { formatDateTime } from '@/lib/format'
import { useNodes } from '@/stores/nodes'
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
      ) : run.pause?.reason === 'merge_conflict' ? <MergeDetail run={run} {...props} /> : run.pause ? (
        <>
          <PauseText nodeId={nodeId} run={run} pause={run.pause} />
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

/** 暂停说明需要 agent 的资料时，从流程快照找这一步的角色。 */
function PauseText({ nodeId, run, pause }: { nodeId: string; run: FlowInboxItem['run']; pause: FlowPause }) {
  if ((pause.reason === 'node_unavailable' || pause.reason === 'check') && pause.node && run.checks?.[pause.node]) {
    return <RemoteCheckPause nodeId={nodeId} run={run} pause={pause} />
  }
  return pauseNeedsAgent(pause, run.roles) ? <PauseWithRunDetail nodeId={nodeId} run={run} pause={pause} /> : <PauseLines run={run} pause={pause} />
}

function PauseWithRunDetail({ nodeId, run, pause }: { nodeId: string; run: FlowInboxItem['run']; pause: FlowPause }) {
  const { detail } = useFlowRun(nodeId, run.id)
  return <PauseLines run={run} pause={pause} flow={detail?.flow} nodeId={nodeId} />
}

/** 放在别的节点上的 `check` 停下了：节点名从镜像连接来；要在那边处理的，检查名从流程快照来。 */
function RemoteCheckPause({ nodeId, run, pause }: { nodeId: string; run: FlowInboxItem['run']; pause: FlowPause }) {
  const links = useMirrorLinks(nodeId, true)
  return (
    <>
      <PauseLines run={run} pause={pause} links={links} />
      {pause.reason === 'check' ? <RemoteCheckSteps nodeId={nodeId} run={run} pause={pause} links={links} /> : null}
    </>
  )
}

function RemoteCheckSteps({ nodeId, run, pause, links }: { nodeId: string; run: FlowInboxItem['run']; pause: FlowPause; links: MirrorLink[] }) {
  const { detail } = useFlowRun(nodeId, run.id)
  return detail ? <PauseDetail node={nodeId} flow={detail.flow} pause={pause} run={run} links={links} /> : null
}

function PauseLines({ run, pause, flow, nodeId, links }: { run: FlowInboxItem['run']; pause: FlowPause; flow?: Flow; nodeId?: string; links?: MirrorLink[] }) {
  const { t, i18n } = useTranslation()
  const agents = useNodes((s) => {
    const node = nodeId ? s.byId[nodeId] : undefined
    return node?.agentsLoaded ? node.agents : undefined
  })
  const text = pauseText(t, pause, (ms) => formatDateTime(ms, i18n.language), { flow, roles: run.roles, agents, checks: run.checks, links })
  return (
    <>
      <p>{text.label}</p>
      {text.hint ? <p className="text-fg-muted">{text.hint}</p> : null}
    </>
  )
}

function MergeDetail({ nodeId, run: summary, ...actions }: {
  nodeId: string; run: FlowInboxItem['run']; disabled: boolean; onAttempt: () => void; onFailure: () => void
}) {
  const { t } = useTranslation()
  const { detail, run: loaded, error, online, retry } = useFlowRun(nodeId, summary.id)
  const run = loaded ?? summary
  if (!detail) return <div role={error ? 'alert' : 'status'} className="flex flex-wrap items-center gap-2">
    <p className={error ? 'text-danger' : undefined}>{t(error ? 'flows.runLoadFailed' : online ? 'flows.loadingRun' : 'flows.runOffline')}</p>
    {error && <Button size="sm" disabled={actions.disabled} onClick={retry}>{t('todos.retry')}</Button>}
  </div>
  if (run.status !== 'paused' || run.pause?.reason !== 'merge_conflict') return null
  return <>
    <MergePauseDetail run={run} detail={detail} />
    <FlowResume run={run} detail={detail} nodeId={nodeId} {...actions} />
  </>
}
