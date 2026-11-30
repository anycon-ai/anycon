// 管理控制台的 hub REST（ADR-68，spec/hub.md § 2.4）：分组的运行状态、采样的趋势、跳转。账号列表、详情和审计在 `accounts.ts`。
// 状态 30 秒、趋势 5 分钟刷新一次；TanStack Query 的 `refetchInterval` 在页面不可见时不跑（`refetchIntervalInBackground` 缺省为 false）。
import { useMutation, useQuery } from '@tanstack/react-query'
import { apiFetch } from './client'
import { keys } from './queries'
import type { ApiAdminLookup, ApiAdminSeries, ApiAdminStatus, SeriesRange } from './types'

/** `GET /api/admin/status` 的刷新间隔。 */
export const ADMIN_STATUS_REFRESH_MS = 30_000
/** `GET /api/admin/series` 的刷新间隔：hub 每 5 分钟才写一行采样。 */
export const ADMIN_SERIES_REFRESH_MS = 5 * 60_000

export const adminKeys = {
  status: keys.adminStatus,
  series: (range: SeriesRange) => ['admin', 'series', range] as const,
}

export function useAdminStatus(enabled = true) {
  return useQuery({ queryKey: adminKeys.status, queryFn: () => apiFetch<ApiAdminStatus>('/api/admin/status'), enabled, refetchInterval: ADMIN_STATUS_REFRESH_MS })
}

export function useAdminSeries(range: SeriesRange, enabled = true) {
  return useQuery({ queryKey: adminKeys.series(range), queryFn: () => apiFetch<ApiAdminSeries>(`/api/admin/series?range=${range}`), enabled, refetchInterval: ADMIN_SERIES_REFRESH_MS })
}

/** 账号 id、设备 id 或完整的邮箱 → 账号 id。不命中是 `404 not_found`（`ApiError`）。 */
export function useAdminLookup() {
  return useMutation({ mutationFn: (q: string) => apiFetch<ApiAdminLookup>(`/api/admin/lookup?q=${encodeURIComponent(q)}`) })
}
