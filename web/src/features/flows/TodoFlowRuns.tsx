import { useState } from 'react'
import { useTranslation } from 'react-i18next'
import type { FlowRun, SessionWorktree } from '@/protocol'
import { useNodes } from '@/stores/nodes'
import { formatDateTime } from '@/lib/format'
import { shortNodeId } from '@/lib/ids'
import { Button } from '@/ui/Button'
import { CopyButton } from '@/ui/Misc'
import { Dialog } from '@/ui/Overlay'
import type { ViewTodo } from '@/features/todos/types'
import { RunOutline, PauseDetail } from './RunOutline'
import { flowError } from './errors'
import { FlowGate } from './FlowGate'
import { MergePauseDetail } from './FlowMerge'
import { GoalNote } from './GoalNote'
import { FlowResume } from './FlowResume'
import { ReworkNote } from './ReworkNote'
import { flowName, flowRunAnchor, pauseText } from './labels'
import { cancelFlow, isActiveRun, pauseFlow, useFlowRuns } from './service'
import { useFlowRun } from './useFlowRun'
import { useMirrorLinks } from './remoteChecks'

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
      {[...ids].map((id) => <RunCard key={id} nodeId={item.node_id} todoId={item.id} id={id} summary={active?.[id]} />)}
    </section>
  )
}

function RunCard({ nodeId, todoId, id, summary }: { nodeId: string; todoId: string; id: string; summary?: FlowRun }) {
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

  // 有放在别的节点上的 `check` 时才读镜像连接（节点名、镜像设备 id 从这里来）
  const links = useMirrorLinks(nodeId, online && !!run?.checks && Object.keys(run.checks).length > 0)

  const status = run?.status
  // 等在 gate 上时这句话由 gate 自己写在放行按钮旁边，卡片上不再写一遍
  const atGate = !!run?.gate && status === 'waiting'
  const statusKey = status === 'running' || status === 'waiting' || status === 'paused' || status === 'done' || status === 'cancelled' ? status : 'unknown'
  const hold = run?.hold
  const pause = run?.pause ? pauseText(t, run.pause, (ms) => formatDateTime(ms, i18n.language), { flow: detail?.flow, roles: run.roles, agents, checks: run.checks, links }) : undefined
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
                {run.pause.resume_at_ms != null && !((run.pause.reason === 'agent_unavailable' || run.pause.reason === 'node_unavailable') && pause?.hint) ? ` · ${t('flows.autoResume', { time: formatDateTime(run.pause.resume_at_ms, i18n.language) })}` : null}
              </p>
              {pause?.hint ? <p>{pause.hint}</p> : null}
            </>
          ) : null}
          {run.pause && status === 'paused' && <PauseDetail node={nodeId} flow={detail?.flow} pause={run.pause} run={run} links={links} />}
          {run.pause?.reason === 'merge_conflict' && status === 'paused' && <MergePauseDetail run={run} detail={detail} />}
          {hold ? <p>{t(hold === 'judge' || hold === 'capacity' || hold === 'node_paused' ? `flows.hold.${hold}` : 'flows.unknownStatus')}</p> : null}
        </div>
      ) : null}
      {run?.rework ? <ReworkNote rework={run.rework} note={detail?.rework_note} /> : null}
      {run && !atGate ? <GoalNote goal={detail?.goal} nodeId={nodeId} todoId={todoId} finished={!isActiveRun(run)} /> : null}
      {run?.worktree ? <RunWorktree worktree={run.worktree} hidePath={status === 'paused' && run.pause?.reason === 'merge_conflict'} /> : null}
      {error ? (
        <p className="flex flex-wrap items-center gap-2 text-danger" role="alert">
          {t('flows.runLoadFailed')}
          <Button size="sm" onClick={retry} disabled={!online}>{t('todos.retry')}</Button>
        </p>
      ) : !detail ? <p role="status" className="text-fg-muted">{t(online ? 'flows.loadingRun' : 'flows.runOffline')}</p> : null}
      {detail ? <RunOutline run={run} links={links} flow={detail.flow} execs={detail.execs} nodeParam={shortNodeId(nodeId, order)} /> : null}
      {atGate && run.gate ? <FlowGate key={run.gate.seq} nodeId={nodeId} run={run} gate={run.gate} detail={detail} loading={online && !detail && !error} disabled={!online || busy} /> : null}
      {run && isActiveRun(run) ? (
        <div className="flex flex-wrap gap-2">
          {status === 'running' ? <Button size="sm" disabled={!online || busy} onClick={() => void act('pause')}>{t('flows.pause')}</Button> : null}
          {status === 'paused' && run.pause ? <FlowResume detail={detail} nodeId={nodeId} run={run} disabled={!online || busy} /> : null}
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

/**
 * 运行干活的分支和 worktree 路径（相对项目目录）。目录删掉了或不见了不写路径；删掉的 worktree 的分支可能一起删了（分支上没有
 * 自己的提交时 daemon 会删，协议里看不出删没删），只当文字写、不给复制。没建成的连分支也清掉了，整段不写。合并冲突停着时
 * 路径由冲突那一段给（可能是某条车道的目录），这里不再写一个。
 */
function RunWorktree({ worktree, hidePath }: { worktree: SessionWorktree; hidePath: boolean }) {
  const { t } = useTranslation()
  if (worktree.state === 'failed') return null
  const removed = worktree.state === 'removed'
  const noPath = hidePath || removed || worktree.state === 'missing'
  return (
    <dl className="space-y-1" data-testid="flow-run-worktree">
      <div data-testid="flow-run-branch">
        <dt className="text-xs text-fg-subtle">{t('info.branch')}</dt>
        <dd className="flex items-center justify-between gap-2">
          <span className="min-w-0 select-text font-mono text-[0.8125rem] break-all [unicode-bidi:plaintext]">{worktree.branch}</span>
          {removed ? (
            <span className="shrink-0 text-xs text-fg-subtle">{t('worktree.state.removed')}</span>
          ) : (
            <CopyButton text={worktree.branch} label={t('git.copyBranch')} iconOnly testId="flow-run-branch-copy" />
          )}
        </dd>
      </div>
      {noPath ? null : (
        <div data-testid="flow-run-path">
          <dt className="text-xs text-fg-subtle">{t('info.workdir')}</dt>
          <dd className="flex items-center justify-between gap-2">
            <span className="min-w-0 select-text font-mono text-[0.8125rem] break-all [unicode-bidi:plaintext]">{worktree.path}</span>
            <CopyButton text={worktree.path} label={t('flows.copyReviewPath')} iconOnly testId="flow-run-path-copy" />
          </dd>
        </div>
      )}
    </dl>
  )
}

function cleanStepId(id: string): string {
  return id.replace(/[^a-z0-9_]/g, '')
}
