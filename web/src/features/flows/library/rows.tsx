import { useTranslation } from 'react-i18next'
import type { FlowSummary } from '@/protocol'
import { formatDateTime } from '@/lib/format'
import { BUILTIN_FLOW, roleLabels } from '../labels'

/** 一份流程的概况：各角色、最多派发几次，人保存的再加最近修改的时间。 */
export function FlowFacts({ item }: { item: FlowSummary }) {
  const { t, i18n } = useTranslation()
  return <span className="flex flex-wrap gap-x-4 gap-y-0.5 text-xs text-fg-muted">
    <span>{roleLabels(t, item.id, item.roles).join(' · ')}</span>
    <span>{t('flows.dispatchesUpTo', { count: item.bounds.max_dispatches })}</span>
    {!item.builtin && item.updated_ms > 0 && <span>{formatDateTime(item.updated_ms, i18n.language)}</span>}
  </span>
}

/** 内置模板做什么的一句话。文字在 `flows.builtin.*` 里，只有认识的模板才有。 */
export function useTemplateDescription() {
  const { t } = useTranslation()
  return (id: string) => id === BUILTIN_FLOW ? t('flows.builtin.description') : ''
}
