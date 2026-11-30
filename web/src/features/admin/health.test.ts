// 概览的「需要注意」和依赖状态（spec/web.md § 4.10）：每条规则在阈值上下各测一次。
import { describe, expect, it } from 'vitest'
import type { ApiAdminDependency, ApiAdminSample, ApiAdminStatus } from '@/api/types'
import { adminStatus, sample } from '@/test/adminFixtures'
import { ATTENTION_LOGIN_FAIL_PER_HOUR, ATTENTION_QUOTA_REJECTED_PER_HOUR, ATTENTION_RATE_LIMITED_PER_HOUR, attentionItems, dependencyState, sumLastHour } from './health'

const NOW = 1_800_000_000_000
const MIN = 60_000

function status(deps: ApiAdminDependency[] = [{ name: 'database', configured: true, ok: true }]): ApiAdminStatus {
  return adminStatus({ dependencies: deps }, NOW)
}

/** 最近一小时里把 `n` 分到 12 个 5 分钟的桶里。 */
function hour(key: 'login_fail' | 'rate_limited' | 'quota_rejected', n: number): ApiAdminSample[] {
  return Array.from({ length: 12 }, (_, i) => sample(NOW - (i + 1) * 5 * MIN, { [key]: i === 0 ? n - Math.floor(n / 12) * 11 : Math.floor(n / 12) }))
}

describe('dependencyState', () => {
  it('not configured beats everything', () => {
    expect(dependencyState({ name: 'smtp', configured: false, last_error_ms: NOW })).toBe('not_configured')
  })
  it('configured but never used since start is its own state', () => {
    expect(dependencyState({ name: 'smtp', configured: true })).toBe('unused')
  })
  it('the database goes by its live check', () => {
    expect(dependencyState({ name: 'database', configured: true, ok: true })).toBe('ok')
    expect(dependencyState({ name: 'database', configured: true, ok: false })).toBe('error')
  })
  it('others go by whichever of last ok / last error is newer', () => {
    expect(dependencyState({ name: 'push', configured: true, last_ok_ms: NOW, last_error_ms: NOW - 1 })).toBe('ok')
    expect(dependencyState({ name: 'push', configured: true, last_ok_ms: NOW - 1, last_error_ms: NOW })).toBe('error')
    expect(dependencyState({ name: 'push', configured: true, last_error_ms: NOW })).toBe('error')
    expect(dependencyState({ name: 'push', configured: true, last_ok_ms: NOW })).toBe('ok')
  })
})

describe('attentionItems', () => {
  it('a healthy hub with quiet counters has nothing', () => {
    expect(attentionItems(status(), [], NOW)).toEqual([])
  })

  it('database not ok', () => {
    expect(attentionItems(status([{ name: 'database', configured: true, ok: false }]), [], NOW)).toEqual([{ kind: 'database_down' }])
  })

  it('a dependency whose last error is newer than its last success; not configured or recovered ones are not listed', () => {
    const items = attentionItems(
      status([
        { name: 'database', configured: true, ok: true },
        { name: 'smtp', configured: true, last_ok_ms: NOW - 10, last_error_ms: NOW - 5 },
        { name: 'push', configured: true, last_ok_ms: NOW - 1, last_error_ms: NOW - 5 },
        { name: 'github', configured: false, last_error_ms: NOW },
        { name: 'google', configured: true, last_error_ms: NOW - 7 },
      ]),
      [],
      NOW,
    )
    expect(items).toEqual([
      { kind: 'dependency_failing', name: 'smtp', at: NOW - 5 },
      { kind: 'dependency_failing', name: 'google', at: NOW - 7 },
    ])
  })

  it.each([
    ['login_fail', ATTENTION_LOGIN_FAIL_PER_HOUR, 50],
    ['rate_limited', ATTENTION_RATE_LIMITED_PER_HOUR, 100],
    ['quota_rejected', ATTENTION_QUOTA_REJECTED_PER_HOUR, 20],
  ] as const)('%s: listed at %i in the last hour, not one below', (key, threshold, documented) => {
    expect(threshold).toBe(documented) // 和 spec/web.md § 4.10 写的一样
    expect(attentionItems(status(), hour(key, threshold - 1), NOW)).toEqual([])
    expect(attentionItems(status(), hour(key, threshold), NOW)).toEqual([{ kind: key, count: threshold, threshold }])
  })

  it('only the last hour counts: older buckets are ignored', () => {
    const old = [sample(NOW - 61 * MIN, { login_fail: 1000 }), sample(NOW - 2 * 3_600_000, { login_fail: 1000 })]
    expect(sumLastHour(old, 'login_fail', NOW)).toBe(0)
    expect(sumLastHour([sample(NOW - 60 * MIN, { login_fail: 3 }), sample(NOW - 5 * MIN, { login_fail: 4 })], 'login_fail', NOW)).toBe(7)
  })
})
