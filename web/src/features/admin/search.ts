// 账号表和全局审计的 URL 查询参数（spec/web.md § 4.10）：过滤、排序、搜索都在地址里，链接发给别人能看到同一个视图，
// 从账号详情返回时也还在。缺省值不写进地址；认不出的值当没给。
import type { AdminAccountsFilter, AdminAuditFilter } from '@/api/accounts'

const str = (v: unknown): string | undefined => {
  // 路由把看起来像 JSON 的值（纯数字的 id）解析成了数字，这里统一回字符串
  const s = typeof v === 'string' ? v.trim() : typeof v === 'number' && Number.isFinite(v) ? String(v) : ''
  return s ? s.slice(0, 200) : undefined
}
const flag = (v: unknown): 1 | undefined => (v === 1 || v === '1' || v === true || v === 'true' ? 1 : undefined)
const ms = (v: unknown): number | undefined => {
  const n = typeof v === 'number' ? v : typeof v === 'string' && /^\d+$/.test(v) ? Number(v) : NaN
  return Number.isSafeInteger(n) && n >= 0 ? n : undefined
}

// ---- 账号表 `/admin/accounts` ----

export interface AccountsSearch {
  q?: string
  status?: 'active' | 'suspended'
  role?: 'admin'
  /** 只在 `multi` 起作用。 */
  quota?: 'custom'
  online?: 1
  /** 缺省 `created`。 */
  sort?: 'last_seen' | 'created'
  /** 缺省 `desc`。 */
  order?: 'asc' | 'desc'
}

export function parseAccountsSearch(raw: Record<string, unknown>): AccountsSearch {
  const out: AccountsSearch = {}
  const q = str(raw.q)
  if (q) out.q = q
  if (raw.status === 'active' || raw.status === 'suspended') out.status = raw.status
  if (raw.role === 'admin') out.role = 'admin'
  if (raw.quota === 'custom') out.quota = 'custom'
  if (flag(raw.online)) out.online = 1
  if (raw.sort === 'last_seen') out.sort = 'last_seen'
  if (raw.order === 'asc') out.order = 'asc'
  return out
}

/** 去掉缺省值，地址里只留真正设了的项。 */
export function cleanAccountsSearch(s: AccountsSearch): AccountsSearch {
  return parseAccountsSearch(s as Record<string, unknown>)
}

/** 地址参数 → 接口的过滤。`quota=custom` 只在 `multi` 里发（`single` 没有配额）。 */
export function accountsFilter(s: AccountsSearch, multi: boolean): AdminAccountsFilter {
  return {
    q: s.q,
    status: s.status,
    admin: s.role === 'admin',
    customQuota: multi && s.quota === 'custom',
    online: s.online === 1,
    sort: s.sort ?? 'created',
    order: s.order ?? 'desc',
  }
}

/** 排序的四种组合，下拉框里一项一种。 */
export const ACCOUNT_SORTS = ['created_desc', 'created_asc', 'last_seen_desc', 'last_seen_asc'] as const
export type AccountSortKey = (typeof ACCOUNT_SORTS)[number]

export function accountSortKey(s: AccountsSearch): AccountSortKey {
  return `${s.sort ?? 'created'}_${s.order ?? 'desc'}` as AccountSortKey
}

export function withAccountSort(s: AccountsSearch, key: AccountSortKey): AccountsSearch {
  const order = key.endsWith('_asc') ? 'asc' : 'desc'
  const sort = key.startsWith('last_seen') ? 'last_seen' : 'created'
  return cleanAccountsSearch({ ...s, sort, order })
}

// ---- 全局审计 `/admin/audit` ----

export interface AuditSearch {
  /** 逗号分隔的事件名。 */
  event?: string
  account?: string
  device?: string
  actor?: string
  by_admin?: 1
  /** 毫秒，含。 */
  from?: number
  /** 毫秒，不含。 */
  to?: number
}

/** hub 一次最多收 20 个事件名（ADR-68 第 4 条）。 */
export const AUDIT_EVENTS_MAX = 20

export function parseAuditEvents(v: unknown): string[] {
  const s = typeof v === 'string' ? v : ''
  const names = s.split(',').map((x) => x.trim()).filter((x) => /^[a-z0-9_]{1,64}$/.test(x))
  return [...new Set(names)].slice(0, AUDIT_EVENTS_MAX)
}

export function parseAuditSearch(raw: Record<string, unknown>): AuditSearch {
  const out: AuditSearch = {}
  const events = parseAuditEvents(raw.event)
  if (events.length > 0) out.event = events.join(',')
  for (const k of ['account', 'device', 'actor'] as const) {
    const v = str(raw[k])
    if (v) out[k] = v
  }
  if (flag(raw.by_admin)) out.by_admin = 1
  const from = ms(raw.from)
  const to = ms(raw.to)
  if (from !== undefined) out.from = from
  if (to !== undefined) out.to = to
  return out
}

export function auditFilter(s: AuditSearch): AdminAuditFilter {
  return { account: s.account, events: parseAuditEvents(s.event), device: s.device, actor: s.actor, byAdmin: s.by_admin === 1, from: s.from, to: s.to }
}

/** 预设视图只是几组固定的参数（ADR-68 第 4 条）；选了预设就替换掉别的过滤。 */
export const AUDIT_PRESETS = [
  { id: 'all', search: {} },
  { id: 'admin', search: { by_admin: 1 } },
  { id: 'login_fail', search: { event: 'login_fail' } },
  { id: 'lifecycle', search: { event: 'account_created,account_deleted,account_suspended,account_unsuspended' } },
] as const satisfies readonly { id: string; search: AuditSearch }[]
export type AuditPresetId = (typeof AUDIT_PRESETS)[number]['id']

/** 当前的参数正好是哪个预设；不是任何一个（自己组合的过滤）是 null。 */
export function activeAuditPreset(s: AuditSearch): AuditPresetId | null {
  const key = (x: AuditSearch): string => new URLSearchParams(Object.entries(parseAuditSearch(x as Record<string, unknown>)).map(([k, v]) => [k, String(v)])).toString()
  return AUDIT_PRESETS.find((p) => key(p.search) === key(s))?.id ?? null
}
