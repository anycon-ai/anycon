import { Cable } from 'lucide-react'
import { useTranslation } from 'react-i18next'
import type { NodeEntry } from '@/stores/nodes'

export function DirectIndicator({ node }: { node: Pick<NodeEntry, 'direct' | 'conn'> }) {
  const { t } = useTranslation()
  if (!node.direct || node.conn !== 'ready') return null
  return (
    <span role="img" aria-label={t('direct.title')} title={t('direct.indicator')} className="inline-flex shrink-0 text-fg-muted" data-testid="direct-indicator">
      <Cable aria-hidden className="size-3.5" />
    </span>
  )
}
