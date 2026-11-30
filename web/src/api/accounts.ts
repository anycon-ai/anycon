// 账号相关的 hub REST（spec/hub.md § 2.3 / § 2.4）：OAuth 身份、配额、删账号、管理员的账号管理（列表、详情、停用、单独配额、
// 踢掉浏览器会话、吊销设备、审计）。管理员的账号列表和审计是 keyset 分页：下一页的游标在 `X-Next-Cursor` 响应头里（spec/hub.md § 2.5），
// 账号列表的总数在 `X-Total-Count` 里（ADR-68 第 2 条）。
import { keepPreviousData, useInfiniteQuery, useMutation, useQuery, useQueryClient, type QueryClient } from '@tanstack/react-query'
import { apiFetch, apiFetchRaw } from './client'
import { keys } from './queries'
import type { ApiAdminAccount, ApiAdminAccountDetail, ApiAdminAccountFull, ApiAdminQuota, ApiAuditEntry, ApiIdentity, ApiQuota, ApiQuotaOverride, OAuthProvider } from './types'

export const accountKeys = {
  identities: ['me', 'identities'] as const,
  quota: ['quota'] as const,
  adminAccounts: ['admin', 'accounts'] as const,
  adminAccount: (id: string) => ['admin', 'account', id] as const,
  /** 全部审计列表（全局的和各账号的）共用这个前缀：任何处置之后整体失效。 */
  adminAudit: ['admin', 'audit'] as const,
}

// ---- OAuth 身份 ----

export function useIdentities(enabled = true) {
  return useQuery({ queryKey: accountKeys.identities, queryFn: () => apiFetch<ApiIdentity[]>('/api/me/identities'), enabled })
}

/** 解除关联；账号的最后一种登录方式不能解除（`409 last_login_method`）。没关联过也是 204。 */
export function useUnlinkIdentity() {
  const qc = useQueryClient()
  return useMutation({
    mutationFn: (provider: OAuthProvider) => apiFetch(`/api/me/identities/${encodeURIComponent(provider)}`, { method: 'DELETE' }),
    // `/api/me.login_methods` 随之变化，「最后一种登录方式」的判断要用新值
    onSuccess: () => Promise.all([qc.invalidateQueries({ queryKey: accountKeys.identities }), qc.invalidateQueries({ queryKey: keys.me })]),
  })
}

// ---- 配额 ----

export function useQuota(enabled = true) {
  return useQuery({ queryKey: accountKeys.quota, queryFn: () => apiFetch<ApiQuota>('/api/quota'), enabled })
}

// ---- 删账号 ----

/**
 * 删除自己的账号。要求登录会话不超过 10 分钟（否则 `403 reauth_required`）；`single` 的引导管理员 `409 bootstrap_admin`。
 * 成功后 cookie 已被 hub 清掉，本地数据的清理由调用方负责。
 */
export const deleteMyAccount = (): Promise<void> => apiFetch('/api/me', { method: 'DELETE' })

export function useDeleteMyAccount() {
  return useMutation({ mutationFn: deleteMyAccount })
}

// ---- 管理员：账号 ----

export const ADMIN_ACCOUNTS_PAGE_SIZE = 50

/** keyset 分页的一页。 */
export interface Page<T> {
  items: T[]
  /** 下一页的游标；没有下一页是 null。 */
  next: string | null
}

/** 账号列表的排序（缺省 `created` + `desc`：最新注册的在前）。 */
export type AdminAccountSort = 'created' | 'last_seen'
export type SortOrder = 'asc' | 'desc'

/** `GET /api/admin/accounts` 的过滤和排序（ADR-68 第 2 条）；没给的项不发。 */
export interface AdminAccountsFilter {
  /** 账号名 / 邮箱的子串，或精确的账号 id；空串 = 不过滤。 */
  q?: string
  status?: 'active' | 'suspended'
  /** 只要有效管理员（含 `ANYCON_ADMIN_EMAILS` 派生的）。 */
  admin?: boolean
  /** 只要有单独配额的（仅 `multi`）。 */
  customQuota?: boolean
  /** 只要此刻在线的。 */
  online?: boolean
  sort?: AdminAccountSort
  order?: SortOrder
}

/** 过滤条件 → 查询参数（不含 `limit` / `cursor`）。缺省的排序也不发，hub 的缺省一样。 */
export function adminAccountsParams(f: AdminAccountsFilter): URLSearchParams {
  const p = new URLSearchParams()
  if (f.q) p.set('q', f.q)
  if (f.status) p.set('status', f.status)
  if (f.admin) p.set('role', 'admin')
  if (f.customQuota) p.set('quota', 'custom')
  if (f.online) p.set('online', '1')
  if (f.sort && f.sort !== 'created') p.set('sort', f.sort)
  if (f.order && f.order !== 'desc') p.set('order', f.order)
  return p
}

/** 账号列表的一页，带 `X-Total-Count`（符合过滤条件的账号数，和游标无关；没有这个头是 null）。 */
export interface AccountsPage extends Page<ApiAdminAccount> {
  total: number | null
}

function headerInt(h: Headers, name: string): number | null {
  const v = h.get(name)
  if (v === null || !/^\d+$/.test(v)) return null
  return Number(v)
}

export function useAdminAccounts(filter: AdminAccountsFilter, enabled = true) {
  const params = adminAccountsParams(filter).toString()
  return useInfiniteQuery({
    queryKey: [...accountKeys.adminAccounts, params] as const,
    enabled,
    initialPageParam: null as string | null,
    queryFn: async ({ pageParam }): Promise<AccountsPage> => {
      const qs = new URLSearchParams({ limit: String(ADMIN_ACCOUNTS_PAGE_SIZE) })
      for (const [k, v] of new URLSearchParams(params)) qs.set(k, v)
      if (pageParam) qs.set('cursor', pageParam)
      const { data, headers } = await apiFetchRaw<ApiAdminAccount[]>(`/api/admin/accounts?${qs.toString()}`)
      return { items: data, next: headers.get('X-Next-Cursor'), total: headerInt(headers, 'X-Total-Count') }
    },
    getNextPageParam: (last) => last.next,
    // 搜索词、过滤变了先留着上一批结果，免得表格每敲一个字就闪成骨架
    placeholderData: keepPreviousData,
  })
}

const accountPath = (id: string): string => `/api/admin/accounts/${encodeURIComponent(id)}`

/**
 * 账号行变了（管理员标记、停用）：列表和这个账号的详情都重新拉；审计里多了一行，也重新拉。
 * 列表和审计按前缀失效（每组过滤条件一份缓存）。
 */
function invalidateAccount(qc: QueryClient, id: string): Promise<unknown> {
  return Promise.all([
    qc.invalidateQueries({ queryKey: accountKeys.adminAccounts }),
    qc.invalidateQueries({ queryKey: accountKeys.adminAccount(id) }),
    qc.invalidateQueries({ queryKey: accountKeys.adminAudit }),
  ])
}

/** 授予（`grant = true`）或取消（`false`）库里的管理员标记。回的是更新后的账号行。被停用的账号授予不了（`409 account_suspended`）。 */
export function useSetAccountAdmin() {
  const qc = useQueryClient()
  return useMutation({
    mutationFn: (v: { id: string; grant: boolean }) => apiFetch<ApiAdminAccount>(`${accountPath(v.id)}/admin`, { method: v.grant ? 'POST' : 'DELETE' }),
    onSuccess: (_row, v) => invalidateAccount(qc, v.id),
  })
}

export function useAdminDeleteAccount() {
  const qc = useQueryClient()
  return useMutation({
    mutationFn: (id: string) => apiFetch(accountPath(id), { method: 'DELETE' }),
    // 这个账号的详情不失效：详情页删完就回列表，再去拉只会得到 404。审计里多了一行 `account_deleted`
    onSuccess: () => Promise.all([qc.invalidateQueries({ queryKey: accountKeys.adminAccounts }), qc.invalidateQueries({ queryKey: keys.adminStatus }), qc.invalidateQueries({ queryKey: accountKeys.adminAudit })]),
  })
}

// ---- 管理员：账号详情和处置（ADR-67） ----

export function useAdminAccount(id: string, enabled = true) {
  return useQuery({ queryKey: accountKeys.adminAccount(id), queryFn: () => apiFetch<ApiAdminAccountDetail>(accountPath(id)), enabled })
}

/** 停用（`suspend = true`，可带备注）或恢复。回更新后的账号行；已经停用的再停用只替换备注。 */
export function useSuspendAccount() {
  const qc = useQueryClient()
  return useMutation({
    mutationFn: (v: { id: string; suspend: boolean; note?: string }) =>
      apiFetch<ApiAdminAccountFull>(`${accountPath(v.id)}/suspend`, v.suspend ? { method: 'POST', body: v.note ? { note: v.note } : {} } : { method: 'DELETE' }),
    onSuccess: (_row, v) => invalidateAccount(qc, v.id),
  })
}

/**
 * 单独配额（只在 `multi`）：`override` 整体替换，`null` 的项用默认值；`override = null` 是全部恢复默认（`DELETE`）。
 * 两种都回详情里的 `quota`，直接写进详情的缓存。
 */
export function useSetAccountQuota() {
  const qc = useQueryClient()
  return useMutation({
    mutationFn: (v: { id: string; override: ApiQuotaOverride | null }) =>
      apiFetch<ApiAdminQuota>(`${accountPath(v.id)}/quota`, v.override ? { method: 'PUT', body: v.override } : { method: 'DELETE' }),
    onSuccess: (quota, v) => {
      qc.setQueryData<ApiAdminAccountDetail>(accountKeys.adminAccount(v.id), (d) => (d ? { ...d, quota } : d))
      return qc.invalidateQueries({ queryKey: accountKeys.adminAudit })
    },
  })
}

/** 删掉这个账号的全部浏览器会话（`204`）。不能对自己用。 */
export function useRevokeAccountSessions() {
  const qc = useQueryClient()
  return useMutation({
    mutationFn: (id: string) => apiFetch(`${accountPath(id)}/sessions`, { method: 'DELETE' }),
    onSuccess: (_r, id) => invalidateAccount(qc, id),
  })
}

/** 吊销这个账号的一台设备（`204`），和用户自己吊销同一条路径；不属于这个账号或已经吊销 `404 not_found`。 */
export function useAdminRevokeDevice() {
  const qc = useQueryClient()
  return useMutation({
    mutationFn: (v: { id: string; deviceId: string }) => apiFetch(`${accountPath(v.id)}/devices/${encodeURIComponent(v.deviceId)}`, { method: 'DELETE' }),
    onSuccess: (_r, v) => Promise.all([invalidateAccount(qc, v.id), qc.invalidateQueries({ queryKey: keys.adminStatus })]),
  })
}

export const ADMIN_AUDIT_PAGE_SIZE = 50

/** `GET /api/admin/audit` 的过滤（ADR-68 第 4 条）：都是正好相等，可以同时给；没给的项不发。 */
export interface AdminAuditFilter {
  account?: string
  /** 事件名，发成逗号分隔的一个参数。 */
  events?: readonly string[]
  device?: string
  actor?: string
  /** 只要管理员对别的账号做的操作（`actor_id` 非空）。 */
  byAdmin?: boolean
  /** 毫秒时间戳，含。 */
  from?: number
  /** 毫秒时间戳，不含。 */
  to?: number
}

/** 过滤条件 → 查询参数（不含 `limit` / `cursor`）。顺序固定，同一组条件只有一份缓存。 */
export function adminAuditParams(f: AdminAuditFilter): URLSearchParams {
  const p = new URLSearchParams()
  if (f.account) p.set('account', f.account)
  if (f.events && f.events.length > 0) p.set('event', f.events.join(','))
  if (f.device) p.set('device', f.device)
  if (f.actor) p.set('actor', f.actor)
  if (f.byAdmin) p.set('by_admin', '1')
  if (f.from !== undefined) p.set('from', String(f.from))
  if (f.to !== undefined) p.set('to', String(f.to))
  return p
}

/** 审计，最新的在前，「加载更多」取下一页。账号详情用 `{ account }`，全局审计页用整组过滤。 */
export function useAdminAudit(filter: AdminAuditFilter, enabled = true) {
  const params = adminAuditParams(filter).toString()
  return useInfiniteQuery({
    queryKey: [...accountKeys.adminAudit, params] as const,
    enabled,
    initialPageParam: null as string | null,
    queryFn: async ({ pageParam }): Promise<Page<ApiAuditEntry>> => {
      const qs = new URLSearchParams(params)
      qs.set('limit', String(ADMIN_AUDIT_PAGE_SIZE))
      if (pageParam) qs.set('cursor', pageParam)
      const { data, headers } = await apiFetchRaw<ApiAuditEntry[]>(`/api/admin/audit?${qs.toString()}`)
      return { items: data, next: headers.get('X-Next-Cursor') }
    },
    getNextPageParam: (last) => last.next,
  })
}
