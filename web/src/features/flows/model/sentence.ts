import type { TFunction } from 'i18next'
import type { Flow, FlowCond, FlowRef } from '@/protocol'
import { stepLabel } from '../labels'
import { locate } from './outline'
import { operators } from './issues'

export function refLabel(t: TFunction, flow: Flow, ref?: FlowRef | null): string {
  if (!ref?.step) return t('flows.unset')
  const source = locate(flow, ref.step)
  return t('flows.fieldOf', { step: source ? stepLabel(t, flow.id, source.step) : ref.step, field: ref.field })
}

export function sentence(t: TFunction, flow: Flow, cond: FlowCond): string {
  return cond.all.map(({ ref, op, value }) => {
    if (!operators.some(o => op === o)) return t('flows.unknownStep')
    const check = locate(flow, ref.step)?.step.kind === 'check' && ref.field === 'result'
    return t('flows.comparison', {
      field: refLabel(t, flow, ref), op: t(`flows.op.${op}`),
      value: check && (value === 'pass' || value === 'fail') ? t(`flows.${value}`) : value,
    })
  }).join(t('flows.and')) || t('flows.unset')
}
