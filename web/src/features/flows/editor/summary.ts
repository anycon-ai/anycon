// 编辑器里给人看的名字和一行摘要。标识符只在表单的「更多」里出现，这里不拿它当名字。
import type { TFunction } from 'i18next'
import type { Flow } from '@/protocol'
import { cleanHintText } from '@/lib/hint'
import { roleLabel, stepLabel } from '../labels'
import { refLabel } from '../model/sentence'
import type { Step } from '../model/outline'

/** 步骤的名字：标题（内置模板的步骤用译文），没有标题时是种类名。 */
export function stepName(t: TFunction, flow: Flow, step: Step): string {
  const named = stepLabel(t, flow.id, step)
  return named === step.id && !cleanHintText(step.title, 80) ? t(`flows.kind.${step.kind}`) : named
}

/** 角色的名字：显示名（内置模板的角色用译文），没有显示名时按它在角色里的位置写「角色 n」。 */
export function roleName(t: TFunction, flow: Flow, name: string): string {
  const label = roleLabel(t, flow.id, name, flow.roles[name]?.label)
  if (label !== name || cleanHintText(flow.roles[name]?.label)) return label
  const index = Object.keys(flow.roles).indexOf(name)
  return index < 0 ? name : t('flows.roleN', { n: index + 1 })
}

/** 卡片上的一行摘要。agent 步骤的角色另有标签，这里写说明的开头。 */
export function summary(t: TFunction, flow: Flow, step: Step): string {
  switch (step.kind) {
    case 'agent': return [cleanHintText(step.prompt, 160), step.changes === 'discard' && t('flows.discardShort')].filter(Boolean).join(' · ')
    case 'check': return step.name
    case 'judge': return cleanHintText(step.question, 160)
    case 'loop': case 'map': case 'choice': return ''
    case 'parallel': return t('flows.parallelSummary', { n: step.branches.length })
    case 'gate': {
      switch (step.form) {
        case 'review': return t('flows.reviewList', { list: refLabel(t, flow, step.of) })
        case 'confirm': return [t('flows.gate.confirm'), cleanHintText(step.note, 120)].filter(Boolean).join(' · ')
        case 'question': return t('flows.ask', { question: cleanHintText(step.note, 120) })
        default: return t('flows.unknownStep')
      }
    }
  }
}
