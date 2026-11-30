// 管理页审计列表的显示（spec/hub.md § 9）：事件名 → 文案，`detail` → 几段短文字。
// `detail` 只有元数据，形状随事件不同；认得的键各有说法，别的键原样写成 `键: 值`。
// 登录类事件的 IP 前缀和 UA 不显示（ADR-67 第 5 条：管理员不看别人的这些）。
import type { TFunction } from 'i18next'

/** hub.md § 9 里的事件名；每个都有 `admin.audit.events.<name>`。更新的 hub 加的事件按名字原样显示。 */
export const AUDIT_EVENTS = [
  'login_ok',
  'login_fail',
  'account_created',
  'email_changed',
  'token_created',
  'token_deleted',
  'identity_linked',
  'identity_unlinked',
  'admin_granted',
  'admin_revoked',
  'account_suspended',
  'account_unsuspended',
  'quota_changed',
  'sessions_revoked',
  'device_paired',
  'token_rotated',
  'enroll_started',
  'device_enrolled',
  'device_revoked',
  'invite_created',
  'invite_used',
  'account_deleted',
] as const

/** `quota_changed` 的 `detail.limits` 的四项，顺序同配额页。 */
const LIMIT_KEYS = ['devices', 'daemons', 'connections', 'daily_pairings'] as const

export function auditEventLabel(t: TFunction, event: string): string {
  return (AUDIT_EVENTS as readonly string[]).includes(event) ? t(`admin.audit.events.${event}`) : event
}

function plain(v: unknown): string {
  return typeof v === 'string' || typeof v === 'number' || typeof v === 'boolean' ? String(v) : JSON.stringify(v)
}

/** `detail.by`：操作者的账号 id（是自己就说「你」），删号时是 `self` / `admin`。 */
function who(t: TFunction, by: unknown, meId: string | undefined): string {
  if (by === meId && meId !== undefined) return t('admin.audit.byYou')
  if (by === 'self') return t('admin.audit.bySelf')
  return t('admin.audit.by', { who: plain(by) })
}

function limits(t: TFunction, v: unknown): string {
  if (typeof v !== 'object' || v === null) return plain(v)
  const rec = v as Record<string, unknown>
  const label: Record<(typeof LIMIT_KEYS)[number], string> = {
    devices: t('quota.rows.devices.label'),
    daemons: t('quota.rows.daemons.label'),
    connections: t('quota.rows.connections.label'),
    daily_pairings: t('quota.rows.dailyPairings.label'),
  }
  return LIMIT_KEYS.map((k) => `${label[k]} ${rec[k] === null || rec[k] === undefined ? t('admin.quota.default') : plain(rec[k])}`).join(', ')
}

/** 一行审计的 `detail` 拆成几段给人看的文字；没有 `detail` 是空数组。 */
export function auditDetailParts(t: TFunction, detail: Record<string, unknown> | null | undefined, meId?: string): string[] {
  if (!detail) return []
  return Object.entries(detail).map(([k, v]) => {
    switch (k) {
      case 'by':
        return who(t, v, meId)
      case 'limits':
        return limits(t, v)
      case 'count':
        return t('admin.audit.count', { count: Number(v) })
      case 'method':
      case 'provider':
      case 'change':
        return plain(v)
      default:
        return `${k}: ${plain(v)}`
    }
  })
}
