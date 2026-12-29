import { useId, useState } from 'react'
import { useTranslation } from 'react-i18next'
import type { FlowGateDecision, FlowGateWait, FlowRun, FlowRunGetResult } from '@/protocol'
import { useNodes } from '@/stores/nodes'
import { RadioChoices } from '@/ui/Choice'
import { Button } from '@/ui/Button'
import { Textarea } from '@/ui/Field'
import { utf8Bytes } from '@/features/todos/validate'
import { flowError } from './errors'
import { GateEstimate } from './GateEstimate'
import { GoalNote } from './GoalNote'
import { planRoles } from './planEstimate'
import { BUILTIN_FLOW } from './labels'
import { answerFlowGate } from './service'

import { locate } from './model/outline'
import { outputs } from './model/candidates'

function reviewFields(detail: FlowRunGetResult, gate: FlowGateWait) {
  const step = locate(detail.flow, gate.node)?.step
  const list = step && outputs(detail.flow, step).approved
  return list?.type === 'list' ? list.fields : undefined
}

function draftRows(draft: unknown[], fields: string[]): { index: number; values: Record<string, string> }[] | undefined {
  const rows = []
  for (const [index, item] of draft.entries()) {
    if (!item || typeof item !== 'object' || Array.isArray(item)) return undefined
    const values: [string, string][] = []
    for (const field of fields) {
      const value: unknown = Object.getOwnPropertyDescriptor(item, field)?.value
      if (typeof value !== 'string') return undefined
      values.push([field, value])
    }
    rows.push({ index, values: Object.fromEntries(values) })
  }
  return rows
}

export function FlowGate({ nodeId, run, gate, detail, loading, disabled, onAttempt, onFailure }: {
  nodeId: string
  run: FlowRun
  gate: FlowGateWait
  detail?: FlowRunGetResult
  loading: boolean
  disabled: boolean
  onAttempt?: () => void
  onFailure?: () => void
}) {
  const { t } = useTranslation()
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const [edited, setEdited] = useState<ReturnType<typeof draftRows>>()
  const review = gate.form === 'review'
  const fields = review && detail ? reviewFields(detail, gate) : undefined
  const exec = detail?.execs.find((entry) => entry.seq === gate.seq && entry.status === 'waiting')
  const original = fields && Array.isArray(exec?.draft) ? draftRows(exec.draft, fields) : undefined
  const rows = edited ?? original
  const node = detail && locate(detail.flow, gate.node)?.step
  const routing = useNodes(s => s.byId[nodeId]?.info?.capabilities.flow_routing)
  const question = routing && gate.form === 'question' && node?.kind === 'gate' && node.form === 'question' ? node : undefined
  const group = useId()
  const [choice, choose] = useState('')
  const [text, write] = useState('')
  const response = text.replace(/\r\n?/g, '\n').trim()
  const remaining = 4096 - utf8Bytes(response)
  const valid = remaining >= 0 && !/[^\P{Cc}\n\t]/u.test(response)
  const answered = question && valid && (question.options?.length ? question.options.some(o => o.value === choice) : !!response)
  const invalidLength = rows?.some(({ values }) => Object.values(values).some((value) => utf8Bytes(value) > 2048))
  const canApprove = !!exec && (gate.form === 'confirm' || !!answered || (review && !!original && !invalidLength))

  const estimate = planRoles(run, gate, detail?.flow)

  async function answer(decision: FlowGateDecision): Promise<void> {
    if (disabled || busy || (decision === 'approve' && !canApprove)) return
    const approved = decision === 'approve' && review ? rows?.map((row) => row.values) : undefined
    setBusy(true)
    setError(null)
    onAttempt?.()
    try {
      await answerFlowGate(nodeId, {
        run_id: run.id, seq: gate.seq, decision, ...(approved === undefined ? {} : { approved }),
        ...(decision === 'approve' && question && { ...(choice && { choice }), ...(response && { answer: response }) }),
      })
    } catch (cause) {
      onFailure?.()
      setError(flowError(cause, t))
    } finally {
      setBusy(false)
    }
  }

  return (
    <div className="space-y-3 text-sm">
      {(node?.kind === 'gate' && node.note) || (review && detail?.run.flow_id === BUILTIN_FLOW) ? (
        <p className="whitespace-pre-wrap text-fg-muted [overflow-wrap:anywhere]">
          {detail?.run.flow_id === BUILTIN_FLOW ? t('flows.builtin.gateNote') : node?.kind === 'gate' ? node.note : null}
        </p>
      ) : null}
      {question && <>
        {!!question.options?.length && <RadioChoices name={group} ariaLabel={question.note ?? t('flows.question')} value={choice} onValueChange={choose}
          options={question.options.map(o => ({ value: o.value, label: o.label || o.value, disabled: busy || disabled }))} />}
        <label className="block">{t(question.options?.length ? 'flows.extra' : 'flows.answer')}
          <Textarea rows={4} value={text} onChange={e => write(e.target.value)} aria-invalid={!valid} aria-describedby={group} disabled={disabled || busy} />
        </label>
        <p id={group} className="text-xs text-fg-muted">{t('flows.remaining', { n: remaining })} · {t('flows.answerNote')}</p>
        {!valid && <p className="text-danger">{t('flows.invalidAnswer')}</p>}
      </>}
      {!['confirm', 'review'].includes(gate.form) && !(routing && gate.form === 'question') && <p>{t('flows.unknownStep')}</p>}
      {review && fields && rows ? (
        rows.length ? (
          <ol className="space-y-2">
            {rows.map(({ index, values }, position) => (
              <li key={index}>
                <fieldset className="space-y-2 rounded-md border border-border px-3 pb-3" disabled={disabled || busy}>
                  <legend className="px-1 font-medium">{t('flows.draftItem', { number: position + 1 })}</legend>
                  {fields.map((field) => {
                    const label = detail?.run.flow_id === BUILTIN_FLOW ? t(`flows.builtin.fields.${field}`, { defaultValue: field }) : field
                    return (
                      <label key={field} className="block space-y-1">
                        <span>{label}</span>
                        <Textarea value={values[field]} rows={2} aria-invalid={utf8Bytes(values[field] ?? '') > 2048} onChange={(event) => {
                          const value = event.target.value
                          setEdited(rows.map((row) => row.index === index ? { ...row, values: { ...row.values, [field]: value } } : row))
                        }} />
                      </label>
                    )
                  })}
                  <Button type="button" size="sm" onClick={() => setEdited(rows.filter((row) => row.index !== index))} aria-label={t('flows.removeDraftItem', { number: position + 1 })}>
                    {t('flows.removeDraft')}
                  </Button>
                </fieldset>
              </li>
            ))}
          </ol>
        ) : <p>{t('flows.emptyDraft')}</p>
      ) : review ? <p role="status">{t(loading ? 'flows.loadingDraft' : 'flows.draftUnavailable')}</p> : null}
      {estimate ? <GateEstimate nodeId={nodeId} run={run} roles={estimate} items={rows?.length} /> : null}
      {invalidLength ? <p className="text-danger">{t('flows.draftTooLong')}</p> : null}
      {error ? <p className="text-danger" role="alert">{error}</p> : null}
      <GoalNote goal={detail?.goal} nodeId={nodeId} todoId={run.todo_id} />
      <div className="flex flex-wrap gap-2">
        <Button variant="primary" size="sm" disabled={disabled || busy || !canApprove} onClick={() => void answer('approve')}>{t(gate.form === 'question' ? 'flows.continue' : 'flows.approveGate')}</Button>
        <Button variant="outline-danger" size="sm" disabled={disabled || busy} onClick={() => void answer('stop')}>{t(gate.form === 'question' ? 'flows.stopQuestion' : 'flows.stopGate')}</Button>
      </div>
    </div>
  )
}
