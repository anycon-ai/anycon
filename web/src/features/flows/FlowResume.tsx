import { useState } from 'react'
import { useTranslation } from 'react-i18next'
import type { FlowRun, FlowRunResumeParams, FlowRunGetResult, FlowResumeMerge } from '@/protocol'
import { RpcCallError } from '@/transport/rpcClient'
import { Button } from '@/ui/Button'
import { Input } from '@/ui/Field'
import { Dialog } from '@/ui/Overlay'
import { dueFromInput } from '@/features/todos/ui/CaptureForm'
import { flowError } from './errors'
import { conflictContext } from './FlowMerge'
import { pauseLabel, roleLabel } from './labels'
import { resumeFlow } from './service'
import { Select, SelectOption } from '@/ui/Select'

export function FlowResume({ nodeId, run, disabled, onAttempt, onFailure, detail }: {
  detail?: Pick<FlowRunGetResult, 'flow' | 'execs'>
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

  if (reason === 'merge_conflict') return <MergeResume key={JSON.stringify([run.id, run.pause?.seq])} nodeId={nodeId} run={run} detail={detail} disabled={disabled} onAttempt={onAttempt} onFailure={onFailure} />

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
            <Select value={loop ?? ''} onValueChange={(next) => {
              const value = next
              setLoop(value === 'again' || value === 'proceed' ? value : undefined)
            }}>
              <SelectOption value="">{t('flows.chooseLoop')}</SelectOption>
              <SelectOption value="again">{t('flows.again')}</SelectOption>
              <SelectOption value="proceed">{t('flows.proceed')}</SelectOption>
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

function MergeResume({ nodeId, run, detail, disabled, onAttempt, onFailure }: {
  nodeId: string; run: FlowRun; detail?: Pick<FlowRunGetResult, 'flow' | 'execs'>; disabled: boolean
  onAttempt?: () => void; onFailure?: () => void
}) {
  const { t } = useTranslation()
  const { step, exec } = conflictContext(run, detail)
  const dropLabel = t(step?.kind === 'map' ? 'flows.mergeDropItem' : 'flows.mergeDropPart')
  const dropNote = t(step?.kind === 'map' ? 'flows.mergeDropItemNote' : 'flows.mergeDropPartNote')
  const ready = !!exec?.merge && (step?.kind === 'parallel' || step?.kind === 'map')
  const fallback = ((step?.kind === 'parallel' || step?.kind === 'map') && step.resolve?.role) || Object.keys(run.roles)[0] || ''
  const [choice, setChoice] = useState<string>()
  const role = choice ?? fallback
  const [busy, setBusy] = useState(false)
  const [confirm, setConfirm] = useState(false)
  const [error, setError] = useState<{ action: FlowResumeMerge['action']; text: string }>()
  async function send(merge: FlowResumeMerge) {
    if (disabled || busy || !ready) return
    setBusy(true)
    setError(undefined)
    onAttempt?.()
    try {
      await resumeFlow(nodeId, { id: run.id, merge })
      setConfirm(false)
    } catch (cause) {
      onFailure?.()
      setError({ action: merge.action, text: merge.action === 'resolved' && cause instanceof RpcCallError && cause.code === 'invalid' && cause.reason === 'unresolved' ? t('flows.stillUnresolved') : flowError(cause, t) })
      setConfirm(false)
    } finally { setBusy(false) }
  }
  const problem = (action: FlowResumeMerge['action']) => error?.action === action && <p role="alert" className="text-danger">{error.text}</p>
  return <div className="w-full space-y-3 text-sm">
    <div className="space-y-1">
      <label className="block space-y-1"><span>{t('flows.role')}</span>
        <Select value={role} disabled={disabled || busy || !ready} onValueChange={setChoice}>
          {Object.keys(run.roles).map(name => <SelectOption key={name} value={name}>{roleLabel(t, detail?.flow.id, name, detail?.flow.roles[name]?.label)}</SelectOption>)}
        </Select>
      </label>
      <Button size="sm" disabled={disabled || busy || !ready || !Object.hasOwn(run.roles, role)} onClick={() => void send({ action: 'agent', role })}>{t('flows.mergeAgent')}</Button>
      {problem('agent')}
    </div>
    <div className="space-y-1">
      <p className="text-fg-muted">{t('flows.resolveOnMachine')}</p>
      <Button size="sm" disabled={disabled || busy || !ready} onClick={() => void send({ action: 'resolved' })}>{t('flows.mergeResolved')}</Button>
      {problem('resolved')}
    </div>
    <div className="space-y-1">
      <Button size="sm" variant="outline-danger" disabled={disabled || busy || !ready} onClick={() => setConfirm(true)}>{dropLabel}</Button>
      {problem('drop')}
    </div>
    <Dialog open={confirm} onOpenChange={open => !busy && setConfirm(open)} title={dropLabel} description={dropNote} closeLabel={t('common.close')}>
      <div className="flex justify-end gap-2">
        <Button disabled={busy} onClick={() => setConfirm(false)}>{t('common.cancel')}</Button>
        <Button variant="danger" disabled={disabled || busy} onClick={() => void send({ action: 'drop' })}>{dropLabel}</Button>
      </div>
    </Dialog>
  </div>
}
