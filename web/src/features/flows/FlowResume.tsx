import { useState } from 'react'
import { useTranslation } from 'react-i18next'
import type { FlowRun, FlowRunResumeParams } from '@/protocol'
import { Button } from '@/ui/Button'
import { Input, Select } from '@/ui/Field'
import { Dialog } from '@/ui/Overlay'
import { dueFromInput } from '@/features/todos/ui/CaptureForm'
import { flowError } from './errors'
import { pauseLabel } from './labels'
import { resumeFlow } from './service'

export function FlowResume({ nodeId, run, disabled, onAttempt, onFailure }: {
  nodeId: string
  run: FlowRun
  disabled: boolean
  onAttempt?: () => void
  onFailure?: () => void
}) {
  const { t } = useTranslation()
  const [open, setOpen] = useState(false)
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const reason = run.pause?.reason

  async function resume() {
    if (reason === 'limit' || reason === 'deadline' || reason === 'loop_max' || reason === 'no_progress') {
      setOpen(true)
      return
    }
    if (disabled || busy || !reason) return
    setBusy(true)
    setError(null)
    onAttempt?.()
    try {
      await resumeFlow(nodeId, { id: run.id })
    } catch (cause) {
      onFailure?.()
      setError(flowError(cause, t, reason))
    } finally {
      setBusy(false)
    }
  }

  return (
    <>
      <Button size="sm" disabled={disabled || busy} onClick={() => void resume()}>{t('flows.resume')}</Button>
      {error ? <p className="text-danger" role="alert">{error}</p> : null}
      {open && run.pause ? (
        <ResumeDialog key={JSON.stringify([run.id, run.pause.reason, run.pause.seq])} nodeId={nodeId} run={run} disabled={disabled} onClose={() => setOpen(false)} onAttempt={onAttempt} onFailure={onFailure} />
      ) : null}
    </>
  )
}

function ResumeDialog({ nodeId, run, disabled, onClose, onAttempt, onFailure }: {
  nodeId: string
  run: FlowRun
  disabled: boolean
  onClose: () => void
  onAttempt?: () => void
  onFailure?: () => void
}) {
  const { t } = useTranslation()
  const [max, setMax] = useState('')
  const [deadlineInput, setDeadline] = useState('')
  const [clear, setClear] = useState(false)
  const [loop, setLoop] = useState<FlowRunResumeParams['loop']>()
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const reason = run.pause?.reason ?? 'unknown'
  const limit = run.limits.max_dispatches
  const changeLoop = reason === 'loop_max' || reason === 'no_progress'

  function params(): FlowRunResumeParams | undefined {
    const base = { id: run.id }
    if (reason === 'limit') {
      const count = Number(max)
      return Number.isInteger(count) && count > limit && count <= 10_000 ? { ...base, limits: { max_dispatches: count } } : undefined
    }
    if (reason === 'deadline') {
      if (clear) return { ...base, clear: ['deadline_ms'] }
      const deadline = dueFromInput(deadlineInput)
      return deadline !== undefined && deadline > Date.now() ? { ...base, limits: { deadline_ms: deadline } } : undefined
    }
    if (changeLoop) return loop ? { ...base, loop } : undefined
    return base
  }

  async function send(): Promise<void> {
    const request = params()
    if (disabled || !request || busy) return
    setBusy(true)
    setError(null)
    onAttempt?.()
    try {
      await resumeFlow(nodeId, request)
      onClose()
    } catch (cause) {
      onFailure?.()
      setError(flowError(cause, t))
    } finally {
      setBusy(false)
    }
  }

  return (
    <Dialog open onOpenChange={(value) => !value && !busy && onClose()} title={t('flows.resume')} description={pauseLabel(t, reason)} closeLabel={t('common.close')}>
      <form className="space-y-3 text-sm" noValidate onSubmit={(event) => { event.preventDefault(); void send() }}>
        {reason === 'limit' ? (
          <>
            <p>{t('flows.raiseLimit', { limit })}</p>
            <label className="block space-y-1">
              <span>{t('flows.maxDispatches')}</span>
              <Input type="number" min={limit + 1} max={10_000} value={max} onChange={(event) => setMax(event.target.value)} aria-invalid={!!max && !params()} />
            </label>
          </>
        ) : null}
        {reason === 'deadline' ? (
          <>
            <label className="block space-y-1">
              <span>{t('flows.deadline')}</span>
              <Input type="datetime-local" value={deadlineInput} onChange={(event) => setDeadline(event.target.value)} disabled={clear} aria-invalid={!!deadlineInput && !clear && !params()} />
            </label>
            {deadlineInput && !clear && !params() ? <p className="text-danger">{t('flows.futureDeadline')}</p> : null}
            <label className="flex items-center gap-2">
              <input type="checkbox" checked={clear} onChange={(event) => setClear(event.target.checked)} className="accent-[var(--accent)]" />
              {t('flows.clearDeadline')}
            </label>
          </>
        ) : null}
        {changeLoop ? (
          <label className="block space-y-1">
            <span>{t('flows.loopAction')}</span>
            <Select value={loop ?? ''} onChange={(event) => {
              const value = event.target.value
              setLoop(value === 'again' || value === 'proceed' ? value : undefined)
            }}>
              <option value="">{t('flows.chooseLoop')}</option>
              <option value="again">{t('flows.again')}</option>
              <option value="proceed">{t('flows.proceed')}</option>
            </Select>
          </label>
        ) : null}
        {error ? <p className="text-danger" role="alert">{error}</p> : null}
        <div className="flex justify-end gap-2">
          <Button type="button" onClick={onClose} disabled={busy}>{t('common.cancel')}</Button>
          <Button type="submit" variant="primary" disabled={disabled || busy || !params()}>{t('flows.resume')}</Button>
        </div>
      </form>
    </Dialog>
  )
}
