// 返工请求发出去而结果还没定时对话框里的内容（spec/web.md § 17.3）：只写发出去的那一份，和「原样再发」时发的一模一样；没有可改的控件。
import { useEffect, useRef } from 'react'
import { useTranslation } from 'react-i18next'
import { reworkSegment, shortSha } from '@/features/flows/rework'
import { Button } from '@/ui/Button'
import type { ReworkPhase, SentRework } from '../reworkDialog'

export function ReworkSent({ phase, offline, unsupported, onResend, onClose }: {
  phase: ReworkPhase
  /** 节点不在线时的说法。 */
  offline?: string
  /** 节点不再公布 `flow_rework`：旧节点会把返工请求当成普通开始，不能再发给它。 */
  unsupported: boolean
  onResend: () => void
  onClose: () => void
}) {
  const { t } = useTranslation()
  const resend = useRef<HTMLButtonElement>(null)
  // 表单卸掉之后焦点落到「原样再发」上
  useEffect(() => resend.current?.focus(), [])
  if (phase.kind === 'editing' || phase.kind === 'sending' || phase.kind === 'moved' || phase.kind === 'changed') return null
  const waiting = phase.kind === 'unknown' || phase.kind === 'succeeded'
  return (
    <div className="space-y-3" data-testid="rework-unknown" data-state={phase.kind}>
      {waiting ? (
        <div className="space-y-1 rounded-md border border-warning/40 bg-warning-subtle p-2" role="alert" data-testid="rework-lost">
          <p>{t('flows.rework.unknown')}</p>
          <p>{t('flows.rework.unknownClosed')}</p>
        </div>
      ) : null}
      {phase.kind === 'refused' ? (
        <div className="space-y-1" role="alert" data-testid="rework-refused">
          <p className="text-danger">{phase.error}</p>
          <p className="text-fg-muted">{t('flows.rework.reopen')}</p>
        </div>
      ) : null}
      <ReworkRequestDetails request={phase.request} />
      {phase.kind === 'unknown' && phase.error ? <p role="alert" className="text-danger" data-testid="rework-resend-error">{phase.error}</p> : null}
      {phase.kind === 'unknown' && unsupported ? <p role="status" className="text-fg-muted" data-testid="rework-hold">{t('flows.rework.unsupported')}</p> : null}
      {phase.kind === 'unknown' && offline ? <p role="status" className="text-fg-muted">{offline}</p> : null}
      <div className="flex flex-wrap justify-end gap-2">
        <Button onClick={onClose} data-testid="rework-close">{t('common.close')}</Button>
        {waiting ? (
          <Button ref={resend} variant="primary" loading={phase.kind === 'unknown' && phase.resending} disabled={phase.kind !== 'unknown' || !!offline || unsupported} onClick={onResend} data-testid="rework-resend">
            {t('flows.rework.resend')}
          </Button>
        ) : null}
      </div>
    </div>
  )
}

/** 只读的已发请求，供回执丢失和交付变更时核对。 */
export function ReworkRequestDetails({ request: { params, flowName } }: { request: SentRework }) {
  const { t } = useTranslation()
  return (
    <>
      <div className="space-y-1 rounded-md border border-border bg-bg-subtle p-2 [overflow-wrap:anywhere]" data-testid="rework-request">
        <p className="font-medium">{t('flows.rework.requestFlow', { flow: flowName })}</p>
        <p title={params.rework.sha}>{t('flows.rework.requestFrom', { sha: shortSha(params.rework.sha) })}</p>
      </div>
      <div className="space-y-1">
        <p className="font-medium">{t('flows.rework.requestText')}</p>
        <pre className="scroll-thin max-h-48 overflow-auto rounded-md border border-border bg-bg-subtle p-2 text-xs whitespace-pre-wrap [overflow-wrap:anywhere]" data-testid="rework-sent">
          {reworkSegment(params.rework.note)}
        </pre>
      </div>
    </>
  )
}
