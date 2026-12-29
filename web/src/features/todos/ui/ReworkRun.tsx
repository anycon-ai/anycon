// 流程交付上的「返工」入口（验收页、「待处理」的待验收条目，spec/web.md § 17.3）。对话框本身在 `ReworkDialogHost`。
import { useRef } from 'react'
import { useTranslation } from 'react-i18next'
import type { FlowRunGetResult } from '@/protocol'
import { MAX_RUNS_PER_TODO } from '@/features/flows/rework'
import { latestActiveRun, useFlowRuns } from '@/features/flows/service'
import { useNodes } from '@/stores/nodes'
import { Button } from '@/ui/Button'
import type { DeliveryState } from '../delivery'
import { useReworkDialog } from '../reworkDialog'
import type { ViewTodo } from '../types'

type ReworkSource = { detail: FlowRunGetResult; sessionId?: string }

/**
 * 只在读到可返工的交付后显示按钮；重读同一次交付时留着按钮，但不能打开对话框。
 * 旧节点会忽略 `rework`、当成普通开始，所以不显示入口。
 */
export function useReworkRun(item: ViewTodo, delivery: DeliveryState) {
  const supported = useNodes((s) => s.byId[item.node_id]?.info?.capabilities.flow_rework === true)
  const usable = supported && item.state !== 'done' && item.state !== 'dropped'
  const current = usable && delivery.status === 'flow' && delivery.detail?.run.status === 'done'
    ? { detail: delivery.detail, sessionId: delivery.session?.id }
    : undefined
  const kept = useRef<{ nodeId: string; todoId: string; source: ReworkSource }>(undefined)
  const earlier = kept.current
  const rereading = usable && delivery.status === 'pending'
    && earlier?.nodeId === item.node_id && earlier.todoId === item.id
    && (delivery.runId === undefined || delivery.runId === earlier.source.detail.run.id)
  if (current) kept.current = { nodeId: item.node_id, todoId: item.id, source: current }
  else if (!rereading) kept.current = undefined
  const source = current ?? (rereading ? earlier.source : undefined)
  const active = useFlowRuns((s) => latestActiveRun(s.nodes[item.node_id], item.id) !== undefined)
  const full = (item.runs?.length ?? 0) >= MAX_RUNS_PER_TODO
  const blocked = source ? (full ? 'full' : active ? 'active' : undefined) : undefined
  return { source, rereading, blocked }
}

// 窄屏的动作按 DOM 顺序放两行；按钮文字可折行。
export const reviewActionGrid = 'grid grid-cols-2 gap-2 [&>*]:h-auto [&>*]:min-h-control [&>*]:min-w-0 [&>*]:justify-center [&>*]:py-1 [&>*]:text-center [&>*]:whitespace-normal [&>*]:[overflow-wrap:anywhere]'

export function ReworkRunHint({ blocked }: Pick<ReturnType<typeof useReworkRun>, 'blocked'>) {
  const { t } = useTranslation()
  if (!blocked) return null
  return (
    <p className="text-right text-xs text-fg-muted" data-testid={blocked === 'full' ? 'rework-full' : 'rework-active'}>
      {t(blocked === 'full' ? 'flows.rework.full' : 'flows.rework.error.runActive')}
    </p>
  )
}

export function ReworkRunAction({ item, rework, online, reviewedSha, onReload, onSending, onFailed, focusFallback, 'data-testid': testId }: {
  item: ViewTodo
  rework: ReturnType<typeof useReworkRun>
  online: boolean
  /** 页面读改动时运行 worktree 的 HEAD：对话框读到的不一样，说明看过之后又变了。 */
  reviewedSha?: string
  /** 重读对话框后面的交付（打开时、节点说结果变了时）。 */
  onReload: () => void
  /** 发出开始请求之前 / 请求失败之后。 */
  onSending?: () => void
  onFailed?: () => void
  /** 点开对话框时调，返回关掉时这个按钮已经不在了该做什么。 */
  focusFallback?: () => () => void
  'data-testid': string
}) {
  const { t } = useTranslation()
  const { source, rereading, blocked } = rework
  if (!source) return null
  const disabled = rereading || !online || !!blocked
  return (
    <Button
      data-testid={testId}
      disabled={disabled}
      onClick={(e) => {
        if (disabled) return
        useReworkDialog.getState().show({ nodeId: item.node_id, todoId: item.id, ...source, reviewedSha, knownRuns: item.runs ?? [], opener: e.currentTarget, focusFallback: focusFallback?.(), onReload, onSending, onFailed })
        onReload()
      }}
    >
      {t('flows.rework.action')}
    </Button>
  )
}
