// 流程交付上的「返工」入口（验收页、「待处理」的待验收条目，spec/web.md § 17.3）。对话框本身在 `ReworkDialogHost`。
import { useRef } from 'react'
import { useTranslation } from 'react-i18next'
import type { FlowRunGetResult } from '@/protocol'
import { MAX_RUNS_PER_TODO } from '@/features/flows/rework'
import { latestActiveRun, useFlowRuns } from '@/features/flows/service'
import { useNodes } from '@/stores/nodes'
import { Button, type ButtonProps } from '@/ui/Button'
import type { DeliveryState } from '../delivery'
import { useReworkDialog } from '../reworkDialog'
import type { ViewTodo } from '../types'

/**
 * 这次交付能不能返工。能返工：节点认 `flow.start` 的 `rework`（旧节点会忽略它、当成普通开始，所以绝不发给它）、
 * 这一项没关闭、交付的是一次做完的流程运行。断线时交付回到「读取中」：刚才能返工的，按钮留着（禁用）。
 */
export function useReworkRun(item: ViewTodo, delivery: DeliveryState, online: boolean) {
  const supported = useNodes((s) => s.byId[item.node_id]?.info?.capabilities.flow_rework === true)
  const offered = delivery.status === 'flow' && delivery.detail?.run.status === 'done'
  const kept = useRef<{ detail: FlowRunGetResult; sessionId?: string }>(undefined)
  if (offered && delivery.detail) kept.current = { detail: delivery.detail, sessionId: delivery.session?.id }
  const usable = supported && item.state !== 'done' && item.state !== 'dropped'
  const source = usable && (offered || (delivery.status === 'pending' && !online)) ? kept.current : undefined
  return { source }
}

export function ReworkRunAction({ item, rework, online, reviewedSha, onReload, onSending, onFailed, focusFallback, ...button }: {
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
} & Pick<ButtonProps, 'size' | 'variant' | 'className'> & { 'data-testid': string }) {
  const { t } = useTranslation()
  const active = useFlowRuns((s) => latestActiveRun(s.nodes[item.node_id], item.id) !== undefined)
  const { source } = rework
  if (!source) return null
  const full = (item.runs?.length ?? 0) >= MAX_RUNS_PER_TODO
  return (
    <>
      <Button
        {...button}
        disabled={!online || full || active}
        onClick={(e) => {
          useReworkDialog.getState().show({ nodeId: item.node_id, todoId: item.id, ...source, reviewedSha, knownRuns: item.runs ?? [], opener: e.currentTarget, focusFallback: focusFallback?.(), onReload, onSending, onFailed })
          onReload()
        }}
      >
        {t('flows.rework.action')}
      </Button>
      {full ? <p className="w-full text-right text-xs text-fg-muted" data-testid="rework-full">{t('flows.rework.full')}</p> : null}
      {active && !full ? <p className="w-full text-right text-xs text-fg-muted" data-testid="rework-active">{t('flows.rework.error.runActive')}</p> : null}
    </>
  )
}
