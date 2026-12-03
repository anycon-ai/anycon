import { useNow } from '@/lib/useNow'

/** daemon 说「还要等 `retryAfterMs`」的那一刻（`at`，本机时间戳）起算的退避。 */
export interface Backoff {
  retryAfterMs: number
  at: number
}

/** 退避还剩多少毫秒（每秒刷新一次，走完是 0）；没有退避（`null`）或已经走完时不起定时器。 */
export function useBackoffLeft(backoff: Backoff | null): number {
  const waiting = backoff !== null && backoff.retryAfterMs > 0
  const now = useNow(1000, waiting)
  return waiting ? Math.max(0, backoff.retryAfterMs - Math.max(0, now - backoff.at)) : 0
}
