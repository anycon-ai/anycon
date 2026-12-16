import { useEffect, useState, type FormEvent } from 'react'
import { Link } from '@tanstack/react-router'
import { useTranslation } from 'react-i18next'
import { formatCountdown } from '@/lib/expiry'
import { useNodeParam } from '@/lib/nav'
import { useBackoffLeft } from '@/lib/useBackoff'
import { Button } from '@/ui/Button'
import { Field, Input } from '@/ui/Field'
import { Dialog } from '@/ui/Overlay'
import { nodePasswordInputProps } from './nodePassword'
import type { OwnerFailure, OwnerOutcome } from './ownerConfirm'

/**
 * 节点口令确认对话框：放宽安全相关的设置、新建 / 改写 api 判断后端时，daemon 要求主人确认。
 * 口令只在这个对话框的状态里：提交时立刻清掉，关闭时也清掉，不进任何 store、不落盘。
 * `failure` 是 daemon 最近一次的拒绝（`null` = 对话框关着）：`owner_required` 是第一次问；输错了、退避中显示在输入框下面；
 * 节点还没有口令（`owner_password_unset`）或口令不是在机器上设的（`owner_password_untrusted`）时输入没有用，只告诉用户去机器上做什么。
 * `onSubmit(password)` 用这个口令重新提交同一件事，返回结果；`done` 时对话框关闭。
 */
export function OwnerPasswordDialog({ nodeId, failure, onClose, onSubmit, description, machineHint }: { nodeId: string; failure: OwnerFailure | null; onClose: () => void; onSubmit: (password: string) => Promise<OwnerOutcome>; description?: string; /** 节点没有口令、或口令不是在机器上设的时，替换默认的「设口令」说明：这件事只能在机器上做时写明怎么做。 */ machineHint?: string }) {
  const { t } = useTranslation()
  const nodeParam = useNodeParam(nodeId)
  const [password, setPassword] = useState('')
  const [busy, setBusy] = useState(false)
  // 对话框开着时提交又被拒：以最新的一次为准
  const [latest, setLatest] = useState<{ failure: OwnerFailure; at: number } | null>(null)
  const open = failure !== null
  useEffect(() => {
    if (!open) {
      setPassword('')
      setLatest(null)
    }
  }, [open])

  const shown = latest?.failure ?? failure
  // 倒计时从 daemon 说出「还要等多久」的那一刻算起
  const [propAt, setPropAt] = useState(() => Date.now())
  useEffect(() => {
    setPropAt(Date.now())
  }, [failure])
  const receivedAt = latest?.at ?? propAt
  const waiting = shown?.reason === 'owner_backoff' && (shown.retryAfterMs ?? 0) > 0
  const left = useBackoffLeft(waiting ? { retryAfterMs: shown?.retryAfterMs ?? 0, at: receivedAt } : null)
  const blocked = shown?.reason === 'owner_password_unset' || shown?.reason === 'owner_password_untrusted'

  const submit = async (e: FormEvent): Promise<void> => {
    e.preventDefault()
    if (busy || password === '' || left > 0) return
    const typed = password
    setPassword('') // 口令用完就丢
    setBusy(true)
    try {
      const outcome = await onSubmit(typed)
      if (outcome === 'done') onClose()
      else setLatest({ failure: outcome, at: Date.now() })
    } finally {
      setBusy(false)
    }
  }

  return (
    <Dialog open={open} onOpenChange={(o) => !o && !busy && onClose()} title={t('ownerConfirm.title')} description={description ?? t('ownerConfirm.body')} closeLabel={t('common.close')} testId="owner-dialog">
      {blocked ? (
        <div className="space-y-3" data-testid={`owner-${shown.reason}`}>
          <p className="text-sm" role="alert">
            {t(shown.reason === 'owner_password_unset' ? 'ownerConfirm.unset' : 'ownerConfirm.untrusted')}
          </p>
          <p className="text-sm text-fg-muted" data-testid="owner-machine-hint">{machineHint ?? t('ownerConfirm.onTheMachine')}</p>
          <div className="flex flex-wrap justify-end gap-2">
            <Link to="/n/$node/settings" params={{ node: nodeParam }} search={{ tab: 'enroll' }} onClick={onClose} className="inline-flex h-control items-center rounded-md border border-border px-3 text-sm text-accent-text hover:bg-bg-hover" data-testid="owner-open-enroll">
              {t('ownerConfirm.openEnroll')}
            </Link>
            <Button variant="primary" onClick={onClose}>
              {t('common.close')}
            </Button>
          </div>
        </div>
      ) : (
        <form className="space-y-3" onSubmit={(e) => void submit(e)}>
          <Field
            label={t('ownerConfirm.password')}
            htmlFor="owner-password"
            hint={t('ownerConfirm.hint')}
            error={shown?.reason === 'owner_wrong_password' ? t('ownerConfirm.wrong') : waiting && left > 0 ? t('ownerConfirm.backoff', { time: formatCountdown(left) }) : undefined}
          >
            <Input id="owner-password" data-testid="owner-password" type="password" {...nodePasswordInputProps} autoFocus value={password} aria-invalid={shown?.reason === 'owner_wrong_password' ? true : undefined} onChange={(e) => setPassword(e.target.value)} />
          </Field>
          <div className="flex justify-end gap-2 pt-1">
            <Button variant="outline" onClick={onClose} disabled={busy}>
              {t('common.cancel')}
            </Button>
            <Button type="submit" variant="primary" loading={busy} disabled={password === '' || left > 0} data-testid="owner-submit">
              {t('ownerConfirm.confirm')}
            </Button>
          </div>
        </form>
      )}
    </Dialog>
  )
}
