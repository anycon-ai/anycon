import type { TFunction } from 'i18next'
import type { Flow } from '@/protocol'
import { cleanHintText } from '@/lib/hint'
import { roleLabel } from '../labels'
import { refLabel, sentence } from '../model/sentence'
import type { Step } from '../model/outline'

export function summary(t: TFunction, flow: Flow, step: Step) {
  switch (step.kind) {
    case 'agent': return roleLabel(t, flow.id, step.role, flow.roles[step.role]?.label) + (step.changes === 'discard' ? ' · ' + t('flows.discardShort') : '')
    case 'check': return step.name
    case 'judge': return cleanHintText(step.question)
    case 'loop': return t('flows.repeat', { n: step.max, condition: sentence(t, flow, step.until) })
    case 'map': return t('flows.each', { list: refLabel(t, flow, step.over), n: step.max }) + ((step.parallel ?? 1) > 1 ? t('flows.parallelEach', { n: step.parallel }) : '')
    case 'parallel': return t('flows.parallelSummary', { n: step.branches.length })
    case 'choice': return ''
    case 'gate': {
      switch (step.form) {
        case 'review': return t('flows.reviewList', { list: refLabel(t, flow, step.of) })
        case 'confirm': return t('flows.gate.confirm')
        case 'question': return t('flows.ask', { question: cleanHintText(step.note) })
        default: return t('flows.unknownStep')
      }
    }
  }
}
