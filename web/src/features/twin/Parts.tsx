// Twin 页、清单页和侧栏共用的状态与决定。模型给的理由按纯文字展示。
import { useState } from 'react'
import { Collapsible } from 'radix-ui'
import { Link } from '@tanstack/react-router'
import { useTranslation } from 'react-i18next'
import type { TwinRun, TwinSkipReason } from '@/protocol'
import { shortNodeId } from '@/lib/ids'
import { formatDateTime } from '@/lib/format'
import { describeError } from '@/lib/errors'
import { useNodes } from '@/stores/nodes'
import { useTodos } from '@/features/todos/store'
import { Button } from '@/ui/Button'
import { cn } from '@/ui/cn'
import { setTwin } from './service'
import { groupRuns, useTwin, useTwinNodeIds } from './store'
import { usePeerName } from './peer'
import { usageText } from './usage'
import { ResultDot, SectionTitle } from './viz'
import { ChevronRight } from 'lucide-react'

export function Decisions({ nodeId, run }: { nodeId: string; run: TwinRun }) {
  const { t } = useTranslation()
  const order = useNodes((s) => s.order)
  const todos = useTodos((s) => s.nodes[nodeId]?.items)
  return (
    <div className="space-y-2">
      {run.decisions.some((d) => d.reason || d.note || d.question || d.options?.length) ? (
        <p className="text-xs text-fg-subtle">{t('twin.agentWritten')}</p>
      ) : null}
      {run.error ? <p role="alert">{t(`twin.errors.${run.error.code}`, { status: run.error.status ?? '?' })}</p> : null}
      <ul className="space-y-2">
        {run.decisions.map((d, i) => (
          <li key={`${d.todo_id}:${i}`} className="rounded border border-border p-2" data-testid="twin-decision">
            <Link to="/todos/$node/$todo" params={{ node: shortNodeId(nodeId, order), todo: d.todo_id }} className="text-accent-text">
              {todos?.[d.todo_id]?.title ?? d.todo_id}
            </Link>
            <p>{t(`twin.action.${d.action}`)}</p>
            {d.node ? <DecisionNode id={d.node} /> : null}
            {d.reason ? <p className="whitespace-pre-wrap break-words">{d.reason}</p> : null}
            {d.action === 'dispatch' && d.note ? (
              <div>
                <p className="text-xs text-fg-subtle">{t('twin.dispatchNote')}</p>
                <p className="whitespace-pre-wrap break-words">{d.note}</p>
              </div>
            ) : null}
            {(d.action === 'ask_user' || d.action === 'ask_advisor') && d.question ? <p className="whitespace-pre-wrap break-words">{d.question}</p> : null}
            {d.action === 'ask_user' && d.options?.length ? (
              <ul className="list-inside list-disc">
                {d.options.map((option, index) => <li key={index} className="whitespace-pre-wrap break-words">{option}</li>)}
              </ul>
            ) : null}
            {d.outcome === 'skipped' ? <DecisionSkip reason={d.skip_reason} detail={d.skip_detail} /> : null}
            {d.rules.map((id) => (
              <Link key={id} to="/rules" search={{ node: shortNodeId(nodeId, order), rule: id }} className="mr-2 text-accent-text">
                {t('twin.rules', { rules: id })}
              </Link>
            ))}
          </li>
        ))}
      </ul>
      {run.decisions.length === 0 ? <p>{t('twin.nothing')}</p> : null}
    </div>
  )
}

export function DecisionSkip({ reason, detail }: { reason?: TwinSkipReason | null; detail?: string | null }) {
  const { t } = useTranslation()
  return (
    <p>
      {t('twin.skipped', { reason: t(`twin.skip.${reason ?? 'unknown'}`) })}
      {detail ? <code className="text-xs">{t('twin.skipDetail', { detail })}</code> : null}
    </p>
  )
}

/** 这条决定派到了哪个节点（`node` 缺省是本机，不显示）。 */
function DecisionNode({ id }: { id: string }) {
  const { t } = useTranslation()
  const name = usePeerName(id)
  return <p data-testid="twin-decision-node">{t('twin.remote.target', { node: name })}</p>
}
export function RunHistory({ nodeId, runs, runId }: { nodeId: string; runs: TwinRun[]; runId?: string }) {
  const { t } = useTranslation()
  return (
    <section className="space-y-2">
      <SectionTitle>{t('twin.runs')}</SectionTitle>
      {runs.length ? (
        // 外框 overflow-hidden（圆角）：里面的展开按钮焦点框往里画（-outline-offset-2），不然被裁掉
        <div className="divide-y divide-border overflow-hidden rounded-lg border border-border">
          {groupRuns(runs).map((group) =>
            group.length > 1 ? (
              <Collapsible.Root key={group[0]!.id} defaultOpen={group.some((r) => r.id === runId)} className="group/idle">
                <Collapsible.Trigger className="flex min-h-10 w-full items-center gap-2 px-3 text-left text-sm text-fg-muted hover:bg-bg-hover focus-visible:-outline-offset-2">
                  <ChevronRight className="size-3.5 shrink-0 transition-transform group-data-[state=open]/idle:rotate-90" aria-hidden />
                  {t('twin.idleRuns', { count: group.length })}
                </Collapsible.Trigger>
                <Collapsible.Content className="divide-y divide-border border-t border-border bg-bg-subtle/60">
                  {group.map((r) => (
                    <RunLine key={r.id} nodeId={nodeId} run={r} open={r.id === runId} />
                  ))}
                </Collapsible.Content>
              </Collapsible.Root>
            ) : (
              <RunLine key={group[0]!.id} nodeId={nodeId} run={group[0]!} open={group[0]!.id === runId} />
            ),
          )}
        </div>
      ) : (
        <p className="text-sm text-fg-subtle">{t('twin.noRuns')}</p>
      )}
    </section>
  )
}
function RunLine({ nodeId, run, open }: { nodeId: string; run: TwinRun; open: boolean }) {
  const { t, i18n } = useTranslation()
  const usage = usageText(t, run.usage)
  const meta = [t('twin.processed', { count: run.items.length }), t('twin.runJudges', { count: run.judge_calls.length }), ...(usage ? [usage] : [])]
  return (
    <Collapsible.Root defaultOpen={open} id={`run-${run.id}`} className="group/run" data-testid="twin-run">
      <Collapsible.Trigger className="flex min-h-10 w-full flex-wrap items-center gap-x-3 gap-y-0.5 px-3 py-2 text-left text-sm hover:bg-bg-hover focus-visible:-outline-offset-2">
        {/* 左边是时间、触发和结果，右边是数量和用量；放不下时右边换到下一行，不叠在一起 */}
        <span className="flex min-w-0 grow items-center gap-2">
          <ResultDot run={run} />
          <span className="shrink-0 tabular-nums">{formatDateTime(run.started_ms, i18n.language)}</span>
          <span className="min-w-0 truncate text-fg-muted">
            {run.triggers.map((x) => t(`twin.trigger.${x}`)).join(', ')} · {t(`twin.result.${run.result}`)}
          </span>
          {run.dry_run ? <span className="shrink-0 rounded-full bg-bg-muted px-2 py-0.5 text-xs text-fg-muted">{t('twin.dryRun')}</span> : null}
        </span>
        <span className="ml-auto flex items-center gap-2 text-xs tabular-nums text-fg-subtle">
          {meta.join(' · ')}
          <ChevronRight className="size-3.5 shrink-0 transition-transform group-data-[state=open]/run:rotate-90" aria-hidden />
        </span>
      </Collapsible.Trigger>
      <Collapsible.Content className="border-t border-border/60 bg-bg-subtle/60 px-3 py-3">
        <Decisions nodeId={nodeId} run={run} />
      </Collapsible.Content>
    </Collapsible.Root>
  )
}
/**
 * 勾选的、支持 Twin 的节点合起来的一句状态：处理中几项、等你几项、开着 / 关着 / 暂停；`offline` 是有这样的节点不在线。
 * 没有这样的节点时是 null。左栏底部的 Twin 入口和清单页、Twin 页顶上的状态条共用。
 */
export function useTwinSummary(): { text: string; offline: boolean } | null {
  const { t } = useTranslation()
  const ids = useTwinNodeIds()
  const twins = useTwin((s) => s.nodes)
  const nodes = useNodes((s) => s.byId)
  if (!ids.length) return null
  const values = ids.flatMap((id) => (twins[id]?.value ? [twins[id]!.value!] : []))
  const state = !values.length
    ? t('twin.loading')
    : values.every((v) => v.scope.paused)
      ? t('twin.state.paused')
      : values.some((v) => v.scope.paused)
        ? t('twin.partlyPaused')
        : values.every((v) => !v.enabled)
          ? t('twin.off')
          : t('twin.on')
  const counts = t('twin.summary', { working: values.reduce((n, v) => n + v.working.length, 0), waiting: values.reduce((n, v) => n + v.waiting.length, 0) })
  return { text: `${counts} · ${state}`, offline: ids.some((id) => nodes[id]?.conn !== 'ready') }
}
/**
 * 清单页和（多个节点时）Twin 页顶上的状态条：一行写状态、今天的用量和「一起暂停」，窄了才折行。
 * 都已经暂停时没有「一起暂停」（按了什么也不变）；恢复要先试跑，在 Twin 页的卡片上做。外框由调用方给。
 */
export function TwinStatusBar({ className }: { className?: string }) {
  const { t } = useTranslation()
  const ids = useTwinNodeIds()
  const twins = useTwin((s) => s.nodes)
  const nodes = useNodes((s) => s.byId)
  const summary = useTwinSummary()
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')
  if (!summary) return null
  const values = ids.flatMap((id) => (twins[id]?.value ? [twins[id]!.value!] : []))
  const allPaused = values.length > 0 && values.every((v) => v.scope.paused)
  const pause = async (): Promise<void> => {
    setBusy(true)
    setError('')
    const results = await Promise.allSettled(ids.filter((id) => nodes[id]?.conn === 'ready').map((id) => setTwin(id, { paused: true })))
    const failed = results.find((r) => r.status === 'rejected')
    if (failed?.status === 'rejected') setError(describeError(failed.reason, t))
    setBusy(false)
  }
  return (
    <div className={cn('flex flex-wrap items-center gap-x-3 gap-y-1 text-xs text-fg-muted', className)} data-testid="twin-status-bar">
      <Link to="/twin" className="font-medium text-accent-text hover:underline">
        {t('twin.title')} · {summary.text}
      </Link>
      <span>
        {t('twin.usage', {
          dispatches: values.reduce((n, v) => n + v.today.dispatches, 0),
          budget: values.reduce((n, v) => n + v.scope.daily_dispatches, 0),
          judges: values.reduce((n, v) => n + v.today.judge_calls, 0),
        })}
      </span>
      {summary.offline ? <span>{t('twin.offline')}</span> : null}
      {allPaused ? null : (
        <Button size="sm" variant="outline" className="ml-auto" disabled={busy || !ids.some((id) => nodes[id]?.conn === 'ready')} onClick={() => void pause()}>
          {t('twin.pauseAll')}
        </Button>
      )}
      {error ? (
        <p role="alert" className="basis-full text-danger">
          {error}
        </p>
      ) : null}
    </div>
  )
}
