import { useState } from 'react'
import { useTranslation } from 'react-i18next'
import type { FlowGateDecision, FlowGateWait, FlowNode, FlowRef, FlowRunGetResult } from '@/protocol'
import { Button } from '@/ui/Button'
import { Textarea } from '@/ui/Field'
import { utf8Bytes } from '@/features/todos/validate'
import { flowError } from './errors'
import { BUILTIN_FLOW } from './labels'
import { answerFlowGate } from './service'

function findNode(body: FlowNode[], id: string): FlowNode | undefined {
  for (const node of body) {
    switch (node.kind) {
      case 'agent':
      case 'gate':
        if (node.id === id) return node
        break
      case 'loop':
      case 'map': {
        if (node.id === id) return node
        const child = findNode(node.body, id)
        if (child) return child
        break
      }
    }
  }
}

function reviewFields(detail: FlowRunGetResult, gate: FlowGateWait): string[] | undefined {
  const node = findNode(detail.flow.body, gate.node)
  let ref: FlowRef | null | undefined = node?.kind === 'gate' ? node.of : undefined
  const visited = new Set<string>()
  while (ref && !visited.has(ref.step)) {
    visited.add(ref.step)
    const source = findNode(detail.flow.body, ref.step)
    if (source?.kind === 'agent') {
      const output = source.outputs?.[ref.field]
      return output?.type === 'list' ? output.fields : undefined
    }
    ref = source?.kind === 'gate' && source.form === 'review' && ref.field === 'approved' ? source.of : undefined
  }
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

export function FlowGate({ nodeId, runId, gate, detail, loading, disabled, onAttempt, onFailure }: {
  nodeId: string
  runId: string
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
  const node = detail && findNode(detail.flow.body, gate.node)
  const invalidLength = rows?.some(({ values }) => Object.values(values).some((value) => utf8Bytes(value) > 2048))
  const canApprove = !!exec && (gate.form === 'confirm' || (review && !!original && !invalidLength))

  async function answer(decision: FlowGateDecision): Promise<void> {
    if (disabled || busy || (decision === 'approve' && !canApprove)) return
    const approved = decision === 'approve' && review ? rows?.map((row) => row.values) : undefined
    setBusy(true)
    setError(null)
    onAttempt?.()
    try {
      await answerFlowGate(nodeId, { run_id: runId, seq: gate.seq, decision, ...(approved === undefined ? {} : { approved }) })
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
      {invalidLength ? <p className="text-danger">{t('flows.draftTooLong')}</p> : null}
      {error ? <p className="text-danger" role="alert">{error}</p> : null}
      <div className="flex flex-wrap gap-2">
        <Button variant="primary" size="sm" disabled={disabled || busy || !canApprove} onClick={() => void answer('approve')}>{t('flows.approveGate')}</Button>
        <Button variant="outline-danger" size="sm" disabled={disabled || busy} onClick={() => void answer('stop')}>{t('flows.stopGate')}</Button>
      </div>
    </div>
  )
}
