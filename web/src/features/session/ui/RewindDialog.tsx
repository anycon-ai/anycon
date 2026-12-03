// 按当前回退点的可用范围确认操作。
import { useEffect, useState } from 'react'
import { RadioGroup } from 'radix-ui'
import { useTranslation } from 'react-i18next'
import type { SessionRewindCheckResult, SessionRewindResult } from '@/protocol'
import { describeError } from '@/lib/errors'
import { rpc } from '@/transport/instance'
import { RpcCallError } from '@/transport/rpcClient'
import { Button } from '@/ui/Button'
import { Dialog } from '@/ui/Overlay'
import { Spinner } from '@/ui/Misc'

const scopes = ['conversation', 'files', 'both'] as const
type Scope = (typeof scopes)[number]

export function RewindDialog({ nodeId, sessionId, messageId, disabledReason, onClose, onRewound }: {
  nodeId: string
  sessionId: string
  messageId: string
  disabledReason?: string
  onClose: () => void
  onRewound: (result: SessionRewindResult) => void
}) {
  const { t } = useTranslation()
  const [check, setCheck] = useState<SessionRewindCheckResult | null>(null)
  const [scope, setScope] = useState<Scope>('conversation')
  const [saving, setSaving] = useState(false)
  const [error, setError] = useState<unknown>(null)
  useEffect(() => {
    let live = true
    rpc().request<SessionRewindCheckResult>(nodeId, 'session.rewind_check', { session_id: sessionId, message_id: messageId })
      .then((result) => {
        if (!live) return
        setCheck(result)
        setScope(result.conversation.available ? 'conversation' : 'files')
      }, (error: unknown) => { if (live) setError(error) })
    return () => { live = false }
  }, [nodeId, sessionId, messageId])

  const reasonFor = (value: Scope): string | undefined => {
    if (!check) return 'unavailable'
    const conversation = check.conversation.available ? undefined : check.conversation.reason ?? 'unavailable'
    const files = check.files.available ? undefined : check.files.reason ?? 'unavailable'
    return value === 'both' ? conversation ?? files : value === 'files' ? files : conversation
  }
  const submit = async () => {
    setSaving(true)
    setError(null)
    try {
      const result = await rpc().request<SessionRewindResult>(nodeId, 'session.rewind', { session_id: sessionId, message_id: messageId, scope }, 120_000)
      onRewound(result)
    } catch (e) {
      setError(e)
    } finally {
      setSaving(false)
    }
  }
  const failed = error instanceof RpcCallError ? error.rpc?.data : undefined
  return (
    <Dialog open onOpenChange={(open) => { if (!open && !saving) onClose() }} title={t('rewind.action')} closeLabel={t('common.close')}>
      <form className="space-y-4" onSubmit={(e) => {
        e.preventDefault()
        if (!saving && !disabledReason && !reasonFor(scope)) void submit()
      }}>
        {check ? (
          <RadioGroup.Root aria-label={t('rewind.scope')} value={scope} onValueChange={(value) => {
            const next = scopes.find((candidate) => candidate === value)
            if (next) setScope(next)
          }} className="space-y-2" disabled={saving}>
            {scopes.map((value) => {
              const reason = reasonFor(value)
              return (
                <label key={value} className="flex items-start gap-3 rounded-md border border-border p-3">
                  <RadioGroup.Item value={value} disabled={!!reason} className="mt-0.5 size-4 shrink-0 rounded-full border border-border-strong data-[state=checked]:border-accent disabled:opacity-40">
                    <RadioGroup.Indicator className="m-auto block size-2 rounded-full bg-accent" />
                  </RadioGroup.Item>
                  <span className="space-y-1 text-sm">
                    <span className="block font-medium">{t(`rewind.scopes.${value}`)}</span>
                    <span className="block text-fg-muted">{t(`rewind.details.${value}`)}</span>
                    {reason ? <span className="block text-warning">{t(`rewind.reasons.${reason}`, { defaultValue: t('rewind.reasons.unavailable') })}</span> : null}
                  </span>
                </label>
              )
            })}
          </RadioGroup.Root>
        ) : error ? null : <Spinner label={t('rewind.checking')} />}
        <p className="text-sm text-fg-muted">{t('rewind.filesLimit')}</p>
        {disabledReason ? <p className="text-sm text-fg-muted">{disabledReason}</p> : null}
        {error ? (
          <div className="space-y-1 whitespace-pre-wrap text-sm text-danger" role="alert">
            {failed?.partial ? <p>{t('rewind.partial')}</p> : null}
            {failed?.rewind_result?.files ? <p>{t('rewind.filesRestoredConversationFailed')}</p> : null}
            <p>{failed?.partial !== undefined && error instanceof Error ? error.message : describeError(error, t)}</p>
          </div>
        ) : null}
        <div className="flex justify-end gap-2">
          <Button variant="ghost" disabled={saving} onClick={onClose}>{t('common.cancel')}</Button>
          <Button variant="primary" type="submit" loading={saving} disabled={!!disabledReason || !!reasonFor(scope)}>{t('rewind.confirm')}</Button>
        </div>
      </form>
    </Dialog>
  )
}
