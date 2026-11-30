// 管理控制台测试用的假数据：`GET /api/admin/status` 和 `GET /api/admin/series` 的形状（ADR-68 第 6、7 条），全是 0，按需覆盖。
import type { ApiAdminCounters, ApiAdminSample, ApiAdminStatus } from '@/api/types'

export const zeroCounters: ApiAdminCounters = { login_ok: 0, login_fail: 0, accounts_created: 0, ws_auth_fail: 0, rate_limited: 0, quota_rejected: 0, envelopes_forwarded: 0, envelopes_undelivered: 0, emails_sent: 0, emails_failed: 0, pushes_sent: 0, pushes_failed: 0 }

export function sample(ts_ms: number, over: Partial<ApiAdminSample> = {}): ApiAdminSample {
  return { ts_ms, online_accounts: 0, online_devices: 0, online_daemons: 0, online_clients: 0, connections: 0, previews: 0, accounts: 0, devices: 0, ...zeroCounters, ...over }
}

export function adminStatus(over: { [K in keyof ApiAdminStatus]?: Partial<ApiAdminStatus[K]> } = {}, now = Date.now()): ApiAdminStatus {
  const base: ApiAdminStatus = {
    instance: { mode: 'multi', version: '0.5.0', started_at_ms: now - 3_600_000, uptime_ms: 3_600_000 },
    online: { connections: 0, devices: 0, accounts: 0, accounts_with_client: 0, daemons: 0, clients: 0, active_1m: 0, pairing_in_progress: 0, previews: 0 },
    accounts: { total: 0, suspended: 0, custom_quota: 0, new_24h: 0, new_7d: 0, new_30d: 0 },
    storage: { backend: 'sqlite', db_size_bytes: 0, devices: 0, audit_rows: 0, queue_enabled: false },
    dependencies: [{ name: 'database', configured: true, ok: true }],
    counters: zeroCounters,
    client_versions: { items: [], other: 0 },
    config: { login_methods: ['email'], preview_enabled: false, support_email_set: false, audit_retention_days: 90, sample_retention_days: 30, metrics_enabled: false },
  }
  const out = { ...base } as Record<string, unknown>
  for (const [k, v] of Object.entries(over)) out[k] = Array.isArray(v) ? v : { ...(base as unknown as Record<string, object>)[k], ...v }
  return out as unknown as ApiAdminStatus
}
