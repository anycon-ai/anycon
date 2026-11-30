// 概览和系统页对 hub 状态的判断（ADR-68，spec/web.md § 4.10）：依赖处在哪种状态、哪些事需要管理员注意。
// 都在浏览器里从 `GET /api/admin/status` 和 `GET /api/admin/series?range=24h` 算出来，阈值是下面这几个具名常量，改了要同步 spec。
import type { ApiAdminDependency, ApiAdminSample, ApiAdminStatus } from '@/api/types'

/** 最近一小时里 `login_fail` 到这个数就提示（撞库、脚本反复试）。 */
export const ATTENTION_LOGIN_FAIL_PER_HOUR = 50
/** 最近一小时里 `rate_limited` 到这个数就提示。 */
export const ATTENTION_RATE_LIMITED_PER_HOUR = 100
/** 最近一小时里 `quota_rejected` 到这个数就提示（默认配额可能偏紧，或有人在刷）。 */
export const ATTENTION_QUOTA_REJECTED_PER_HOUR = 20
/** 「最近一小时」：桶的开始时间落在 `[now - 1h, now)` 里的采样。 */
export const ATTENTION_WINDOW_MS = 60 * 60_000

/**
 * 一项依赖的状态：
 * - `not_configured`：没配（比如没配 SMTP），不是故障；
 * - `unused`：配了，但 hub 启动以来还没用到过它（依赖状态是被动记录的，不主动探测）；
 * - `ok` / `error`：`database` 看这次请求现查的 `ok`；别的看最近一次失败是不是比最近一次成功新。
 */
export type DependencyState = 'not_configured' | 'unused' | 'ok' | 'error'

export function dependencyState(d: ApiAdminDependency): DependencyState {
  if (!d.configured) return 'not_configured'
  if (d.ok === false) return 'error'
  if (d.ok === true) return 'ok'
  if (failedLast(d)) return 'error'
  if (typeof d.last_ok_ms === 'number') return 'ok'
  return 'unused'
}

/** 最近一次失败比最近一次成功新（从没成功过也算）。 */
function failedLast(d: ApiAdminDependency): boolean {
  return typeof d.last_error_ms === 'number' && (typeof d.last_ok_ms !== 'number' || d.last_error_ms > d.last_ok_ms)
}

export type AttentionItem =
  | { kind: 'database_down' }
  | { kind: 'dependency_failing'; name: string; at: number }
  | { kind: 'login_fail' | 'rate_limited' | 'quota_rejected'; count: number; threshold: number }

/** 最近一小时里某个计数器的和。 */
export function sumLastHour(points: readonly ApiAdminSample[], key: 'login_fail' | 'rate_limited' | 'quota_rejected', now: number): number {
  const since = now - ATTENTION_WINDOW_MS
  let n = 0
  for (const p of points) if (p.ts_ms >= since && p.ts_ms < now) n += p[key]
  return n
}

/** 需要注意的事项，按严重程度排：数据库、别的依赖、各计数器。`points` 是 24 小时的采样（5 分钟一点）。 */
export function attentionItems(status: ApiAdminStatus, points: readonly ApiAdminSample[], now: number): AttentionItem[] {
  const out: AttentionItem[] = []
  for (const d of status.dependencies) {
    if (!d.configured) continue
    if (d.name === 'database') {
      if (d.ok === false) out.push({ kind: 'database_down' })
      continue
    }
    if (failedLast(d)) out.push({ kind: 'dependency_failing', name: d.name, at: d.last_error_ms ?? now })
  }
  const rules = [
    ['login_fail', ATTENTION_LOGIN_FAIL_PER_HOUR],
    ['rate_limited', ATTENTION_RATE_LIMITED_PER_HOUR],
    ['quota_rejected', ATTENTION_QUOTA_REJECTED_PER_HOUR],
  ] as const
  for (const [kind, threshold] of rules) {
    const count = sumLastHour(points, kind, now)
    if (count >= threshold) out.push({ kind, count, threshold })
  }
  return out
}
