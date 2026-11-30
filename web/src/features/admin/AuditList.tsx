// 审计行的列表（账号详情的「活动」和全局审计页共用）：时间、事件、账号（全局页才显示，链到账号详情）、操作者（有 `actor_id` 时；
// 是自己就写「你」）、`detail` 里的元数据、涉及的设备 id 前 8 位。审计行里的 IP 前缀和 UA 不显示（ADR-67 第 5 条），这里只取认得的字段。
import { Link } from '@tanstack/react-router'
import { useTranslation } from 'react-i18next'
import type { ApiAuditEntry } from '@/api/types'
import { formatDateTime } from '@/lib/format'
import { Card } from '@/ui/Misc'
import { auditDetailParts, auditEventLabel } from './audit'

const short = (id: string): string => id.slice(0, 8)

export function AuditList({ rows, meId, showAccount = false }: { rows: readonly ApiAuditEntry[]; meId: string | undefined; showAccount?: boolean }) {
  const { t, i18n } = useTranslation()
  return (
    <Card>
      <ul className="divide-y divide-border" data-testid="admin-audit-list">
        {rows.map((e) => {
          const actor = e.actor_id ?? null
          const parts = auditDetailParts(t, e.detail, meId, { skipBy: actor !== null })
          return (
            <li key={e.id} className="flex flex-wrap items-baseline gap-x-3 gap-y-0.5 px-4 py-2.5 text-sm" data-testid={`admin-audit-${e.id}`} data-event={e.event}>
              <span className="w-40 shrink-0 text-xs text-fg-subtle">{formatDateTime(e.ts_ms, i18n.language)}</span>
              <span className="font-medium">{auditEventLabel(t, e.event)}</span>
              {showAccount && e.account_id ? (
                <Link to="/admin/accounts/$id" params={{ id: e.account_id }} className="font-mono text-xs text-accent-text hover:underline" title={e.account_id} data-testid={`admin-audit-account-${e.id}`}>
                  {e.account_id === meId ? t('admin.audit.accountYou') : t('admin.audit.account', { id: short(e.account_id) })}
                </Link>
              ) : null}
              {actor ? (
                actor === meId ? (
                  <span className="text-xs text-fg-muted" data-testid={`admin-audit-actor-${e.id}`}>
                    {t('admin.audit.byYou')}
                  </span>
                ) : (
                  <span className="text-xs text-fg-muted" data-testid={`admin-audit-actor-${e.id}`}>
                    {t('admin.audit.byPrefix')}{' '}
                    <Link to="/admin/accounts/$id" params={{ id: actor }} className="font-mono text-accent-text hover:underline" title={actor}>
                      {short(actor)}
                    </Link>
                  </span>
                )
              ) : null}
              {parts.length > 0 ? <span className="min-w-0 text-xs text-fg-muted">{parts.join(' · ')}</span> : null}
              {e.device_id ? (
                <span className="min-w-0 truncate font-mono text-xs text-fg-subtle" title={e.device_id}>
                  {t('admin.audit.device', { id: short(e.device_id) })}
                </span>
              ) : null}
            </li>
          )
        })}
      </ul>
    </Card>
  )
}
