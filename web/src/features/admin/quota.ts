// 单独配额（ADR-67 第 2 条）的输入规则：每一项是 1–10000 的整数，空着是用 hub 的默认值（`ANYCON_QUOTA_*`）。
import type { ApiAdminQuota, ApiQuotaOverride } from '@/api/types'

export const QUOTA_LIMIT_MIN = 1
export const QUOTA_LIMIT_MAX = 10_000

/** 四项，顺序同配额页。 */
export const QUOTA_KEYS = ['devices', 'daemons', 'connections', 'daily_pairings'] as const
export type QuotaKey = (typeof QUOTA_KEYS)[number]

/** 配额页文案里每一项的名字（`quota.rows.<row>`）。 */
export const QUOTA_ROW: Record<QuotaKey, 'devices' | 'daemons' | 'connections' | 'dailyPairings'> = {
  devices: 'devices',
  daemons: 'daemons',
  connections: 'connections',
  daily_pairings: 'dailyPairings',
}

/** 输入框里的字 → 单独设的值：空（只有空白）是 `null`（用默认值），不合规则是 `undefined`。 */
export function parseLimit(raw: string): number | null | undefined {
  const s = raw.trim()
  if (s === '') return null
  if (!/^\d+$/.test(s)) return undefined
  const n = Number(s)
  return n >= QUOTA_LIMIT_MIN && n <= QUOTA_LIMIT_MAX ? n : undefined
}

/** 每一项的输入框内容，由单独设的值得来（没设的是空串）。 */
export function overrideToInputs(o: ApiQuotaOverride): Record<QuotaKey, string> {
  return { devices: o.devices?.toString() ?? '', daemons: o.daemons?.toString() ?? '', connections: o.connections?.toString() ?? '', daily_pairings: o.daily_pairings?.toString() ?? '' }
}

/** 四个输入框都合规则时给出 `PUT` 的请求体，否则 null。 */
export function inputsToOverride(inputs: Record<QuotaKey, string>): ApiQuotaOverride | null {
  const out: Partial<Record<QuotaKey, number | null>> = {}
  for (const k of QUOTA_KEYS) {
    const v = parseLimit(inputs[k])
    if (v === undefined) return null
    out[k] = v
  }
  return out as ApiQuotaOverride
}

/** 一项的用量和生效的上限（`null` 是不限）。 */
export function usageOf(q: ApiAdminQuota, k: QuotaKey): { used: number; max: number | null } {
  switch (k) {
    case 'devices':
      return { used: q.devices, max: q.devices_max }
    case 'daemons':
      return { used: q.daemons, max: q.daemons_max }
    case 'connections':
      return { used: q.connections, max: q.connections_max }
    case 'daily_pairings':
      return { used: q.daily_pairings, max: q.daily_pairings_max }
  }
}
