// 账号相关的 hub REST（spec/hub.md § 2.3 / § 2.4）：OAuth 身份、配额、删账号、管理员的账号管理（列表、详情、停用、单独配额、
// 踢掉浏览器会话、吊销设备、审计）。管理员的账号列表和审计是 keyset 分页：下一页的游标在 `X-Next-Cursor` 响应头里（spec/hub.md § 2.5）。
import { keepPreviousData, useInfiniteQuery, useMutation, useQuery, useQueryClient, type QueryClient } from '@tanstack/react-query'
import { apiFetch, apiFetchRaw } from './client'
import { keys } from './queries'
import type { ApiAdminAccount, ApiAdminAccountDetail, ApiAdminAccountFull, ApiAdminQuota, ApiAuditEntry, ApiIdentity, ApiQuota, ApiQuotaOverride, OAuthProvider } from './types'

export const accountKeys = {
  identities: ['me', 'identities'] as const,
  quota: ['quota'] as const,
  adminAccounts: ['admin', 'accounts'] as const,
  adminAccount: (id: string) => ['admin', 'account', id] as const,
  adminAudit: (account: string) => ['admin', 'audit', account] as const,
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
interface Page<T> {
  items: T[]
  /** 下一页的游标；没有下一页是 null。 */
  next: string | null
}

/** `q`：账号名 / 邮箱的子串（不分大小写），或精确的账号 id；空串 = 不过滤。 */
export function useAdminAccounts(q: string, enabled = true) {
  return useInfiniteQuery({
    queryKey: [...accountKeys.adminAccounts, q] as const,
    enabled,
    initialPageParam: null as string | null,
    queryFn: async ({ pageParam }): Promise<Page<ApiAdminAccount>> => {
      const params = new URLSearchParams({ limit: String(ADMIN_ACCOUNTS_PAGE_SIZE) })
      if (q) params.set('q', q)
      if (pageParam) params.set('cursor', pageParam)
      const { data, headers } = await apiFetchRaw<ApiAdminAccount[]>(`/api/admin/accounts?${params.toString()}`)
      return { items: data, next: headers.get('X-Next-Cursor') }
    },
    getNextPageParam: (last) => last.next,
    // 搜索词变了先留着上一批结果，免得列表每敲一个字就闪成骨架
    placeholderData: keepPreviousData,
  })
}

const accountPath = (id: string): string => `/api/admin/accounts/${encodeURIComponent(id)}`

/**
 * 账号行变了（管理员标记、停用）：列表和这个账号的详情都重新拉；审计里多了一行，也重新拉。
 * 列表按前缀失效（每个搜索词一份缓存）。
 */
function invalidateAccount(qc: QueryClient, id: string): Promise<unknown> {
  return Promise.all([
    qc.invalidateQueries({ queryKey: accountKeys.adminAccounts }),
    qc.invalidateQueries({ queryKey: accountKeys.adminAccount(id) }),
    qc.invalidateQueries({ queryKey: accountKeys.adminAudit(id) }),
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
    // 这个账号的详情不失效：详情页删完就回列表，再去拉只会得到 404
    onSuccess: () => Promise.all([qc.invalidateQueries({ queryKey: accountKeys.adminAccounts }), qc.invalidateQueries({ queryKey: keys.adminStatus })]),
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
      return qc.invalidateQueries({ queryKey: accountKeys.adminAudit(v.id) })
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

/** 一个账号的审计（`?account=<id>`），最新的在前，「加载更多」取下一页。 */
export function useAdminAudit(account: string, enabled = true) {
  return useInfiniteQuery({
    queryKey: accountKeys.adminAudit(account),
    enabled,
    initialPageParam: null as string | null,
    queryFn: async ({ pageParam }): Promise<Page<ApiAuditEntry>> => {
      const params = new URLSearchParams({ account, limit: String(ADMIN_AUDIT_PAGE_SIZE) })
      if (pageParam) params.set('cursor', pageParam)
      const { data, headers } = await apiFetchRaw<ApiAuditEntry[]>(`/api/admin/audit?${params.toString()}`)
      return { items: data, next: headers.get('X-Next-Cursor') }
    },
    getNextPageParam: (last) => last.next,
  })
}
