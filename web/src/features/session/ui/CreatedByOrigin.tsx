// 会话页顶部「由 <父会话> 创建」（`SessionSummary.origin_session`，docs/spec/web.md § 4.6）。
import { Link } from '@tanstack/react-router'
import { CornerDownRight } from 'lucide-react'
import { Trans, useTranslation } from 'react-i18next'
import { useNodes } from '@/stores/nodes'
import { useSessions } from '@/stores/sessions'

export function CreatedByOrigin({ nodeId, nodeParam, originId }: { nodeId: string; nodeParam: string; originId: string }) {
  const { t } = useTranslation()
  const parent = useSessions((s) => (Object.hasOwn(s.list, originId) && s.list[originId]?.node_id === nodeId ? s.list[originId] : undefined))
  // 会话列表（含归档的）同步完之后，不在里面才能说它不存在；同步完之前什么都不猜、不画
  const synced = useNodes((s) => s.byId[nodeId]?.synced === true)
  if (!parent && !synced) return null
  return (
    <div className="flex min-w-0 shrink-0 items-center gap-2 border-b border-border px-3 py-1 text-xs text-fg-muted" data-testid="session-origin">
      <CornerDownRight className="size-3.5 shrink-0" aria-hidden />
      {parent ? (
        <span className="min-w-0 truncate">
          <Trans
            t={t}
            i18nKey="sessionOrigin.createdBy"
            components={{
              parent: (
                <Link className="text-accent-text hover:underline" to="/n/$node/s/$session" params={{ node: nodeParam, session: originId }}>
                  {parent.title || originId}
                </Link>
              ),
            }}
          />
        </span>
      ) : (
        <span>{t('sessionOrigin.gone')}</span>
      )}
    </div>
  )
}
