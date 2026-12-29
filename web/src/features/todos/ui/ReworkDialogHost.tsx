// 返工对话框挂在应用根上（spec/web.md § 17.3）：它后面的数据重读、读失败、这一项离开「待验收」，对话框都不卸，只是先不让发。
// 换了页面就关（含登录失效跳到登录页）：要改的话按项记着，下次打开还在。
import { useEffect, useRef } from 'react'
import { useRouterState } from '@tanstack/react-router'
import { useTranslation } from 'react-i18next'
import { latestActiveRun, loadFlowRun, useFlowRuns } from '@/features/flows/service'
import { useNodes } from '@/stores/nodes'
import { Button } from '@/ui/Button'
import { useDelivery } from '../delivery'
import { resendRework, reworkRunsSeen, submitRework, useReworkDialog, type ReworkDialogTarget } from '../reworkDialog'
import { putRunDetail, runDetailKey } from '../runDetails'
import { useTodoView } from '../store'
import type { ViewTodo } from '../types'
import { DispatchDialog } from './DispatchDialog'

export function ReworkDialogHost() {
  const target = useReworkDialog((s) => s.target)
  return target ? <Found key={target.seq} target={target} /> : null
}

function Found({ target }: { target: ReworkDialogTarget }) {
  const found = useTodoView([target.nodeId]).find((v) => v.id === target.todoId)
  // 列表重读当中这一项可能暂时不在：沿用上一次的
  const last = useRef(found)
  if (found) last.current = found
  return last.current ? <Hosted target={target} item={last.current} /> : null
}

function Hosted({ target, item }: { target: ReworkDialogTarget; item: ViewTodo }) {
  const { t } = useTranslation()
  const { nodeId } = target
  const open = useReworkDialog((s) => s.open)
  const phase = useReworkDialog((s) => s.phase)
  const online = useNodes((s) => s.byId[nodeId]?.conn === 'ready')
  const supported = useNodes((s) => s.byId[nodeId]?.info?.capabilities.flow_rework === true)
  const delivery = useDelivery(item, online)
  const active = useFlowRuns((s) => latestActiveRun(s.nodes[nodeId], item.id)?.id)
  const runId = target.detail.run.id

  const location = useRouterState({ select: (s) => `${s.location.pathname} ${JSON.stringify(s.location.search)}` })
  const openedAt = useRef(location)
  const left = location !== openedAt.current
  useEffect(() => {
    if (left) useReworkDialog.getState().close()
  }, [left])

  // 这一项现在有的、打开时没有的运行：自己发出的（回执丢了）和别处开的
  const newer = [...(item.runs ?? []).filter((id) => !target.knownRuns.includes(id)), ...(active ? [active] : [])]
  const delivered = delivery.status === 'flow' ? delivery.detail?.run.id : undefined
  if (delivered && delivered !== runId) newer.push(delivered)
  const changed = supported && (delivery.status === 'ordinary' || newer.length > 0)
  const newerKey = newer.join(' ')
  const waiting = phase.kind === 'unknown' ? (phase.resending ? 'resending' : 'unknown') : phase.kind
  useEffect(() => {
    reworkRunsSeen(newerKey === '' ? [] : newerKey.split(' '))
  }, [newerKey, waiting])

  const closed = item.state === 'done' || item.state === 'dropped'
  // 离线由开始表单自己写
  const hold = !supported
    ? t('flows.rework.unsupported')
    : closed
      ? t('flows.rework.closed')
      : online && delivery.status === 'pending'
        ? t('flows.rework.rereading')
        : delivery.status === 'unknown' || delivery.status === 'error'
          ? t('flows.rework.rereadFailed')
          : undefined

  const refreshDetail = (): void => {
    loadFlowRun(nodeId, runId).then(
      (detail) => {
        putRunDetail(runDetailKey(nodeId, runId), { detail })
        useReworkDialog.getState().setDetail(target.seq, detail)
      },
      (e) => console.warn('anycon: could not re-read a flow run', e),
    )
  }

  const returnFocus = (e: Event): void => {
    // 对话框是受控的、没有 Radix 的触发元素：焦点要自己放
    e.preventDefault()
    useReworkDialog.getState().discard(target.seq)
    // 换页关掉的：焦点归新页面
    if (left) return
    const { opener } = target
    if (opener?.isConnected && !opener.matches(':disabled')) opener.focus()
    else target.focusFallback?.()
  }

  return (
    <DispatchDialog
      item={item}
      open={open}
      onOpenChange={(o) => !o && useReworkDialog.getState().close()}
      onCloseAutoFocus={returnFocus}
      rework={{
        detail: target.detail,
        sessionId: target.sessionId,
        reviewedSha: target.reviewedSha,
        phase,
        changed,
        hold,
        holdAction: delivery.canRetry ? <Button type="button" size="sm" disabled={!online} onClick={delivery.retry}>{t('todos.retry')}</Button> : null,
        refreshDetail,
        submit: submitRework,
        resend: () => void resendRework(),
      }}
    />
  )
}
