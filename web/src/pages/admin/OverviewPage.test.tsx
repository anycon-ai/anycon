// /admin 概览（ADR-68）：关键数字、依赖状态、「需要注意」（按阈值在浏览器里算）、24 小时曲线、刷新间隔。
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { render, screen, within } from '@testing-library/react'
import { afterEach, describe, expect, it, vi } from 'vitest'
import type { ApiAdminSeries, ApiAdminStatus } from '@/api/types'
import { adminStatus, sample } from '@/test/adminFixtures'
import { installFakeApi } from '@/test/fakeApi'
import { mockRouter } from '@/test/routerMock'

vi.mock('@tanstack/react-router', async (orig) => mockRouter(await orig<object>(), vi.fn(), {}))

import { OverviewPage } from './OverviewPage'

function mount(status: ApiAdminStatus, series: ApiAdminSeries = { step_ms: 300_000, points: [] }) {
  const api = installFakeApi({
    'GET /api/admin/status': () => ({ body: status }),
    'GET /api/admin/series': () => ({ body: series }),
  })
  render(
    <QueryClientProvider client={new QueryClient({ defaultOptions: { queries: { retry: false } } })}>
      <OverviewPage />
    </QueryClientProvider>,
  )
  return api
}

afterEach(() => vi.unstubAllGlobals())

describe('OverviewPage', () => {
  it('key numbers, with links into the accounts table', async () => {
    const api = mount(adminStatus({ online: { accounts: 4, daemons: 3, devices: 9 }, accounts: { total: 1234, new_24h: 2, new_7d: 11, suspended: 1 } }))
    expect(await screen.findByTestId('admin-stat-online-accounts-value')).toHaveTextContent('4')
    expect(screen.getByTestId('admin-stat-online-nodes-value')).toHaveTextContent('3')
    expect(screen.getByTestId('admin-stat-online-devices-value')).toHaveTextContent('9')
    expect(screen.getByTestId('admin-stat-accounts-value')).toHaveTextContent('1,234')
    expect(screen.getByTestId('admin-stat-new-24h-value')).toHaveTextContent('2')
    expect(screen.getByTestId('admin-stat-new-7d-value')).toHaveTextContent('11')
    expect(screen.getByTestId('admin-stat-suspended-value')).toHaveTextContent('1')
    expect(within(screen.getByTestId('admin-stat-suspended')).getByRole('link')).toHaveAttribute('href', '/admin/accounts?status=suspended')
    expect(within(screen.getByTestId('admin-stat-online-accounts')).getByRole('link')).toHaveAttribute('href', '/admin/accounts?online=1')
    expect(api.callsTo('GET /api/admin/series')[0]!.path).toBe('/api/admin/series?range=24h')
  })

  it('nothing to report: a short line; a fresh hub has no samples yet', async () => {
    mount(adminStatus())
    expect(await screen.findByTestId('admin-attention-none')).toHaveTextContent('Nothing needs attention.')
    expect(await screen.findByText('No samples yet.')).toBeInTheDocument()
  })

  it('dependencies: not configured and not used since start are told apart', async () => {
    mount(
      adminStatus({
        dependencies: [
          { name: 'database', configured: true, ok: true },
          { name: 'smtp', configured: false },
          { name: 'push', configured: true },
          { name: 'github', configured: true, last_ok_ms: 5, last_error_ms: 9 },
        ],
      }),
    )
    expect(await screen.findByTestId('admin-dep-state-database')).toHaveTextContent('Working')
    expect(screen.getByTestId('admin-dep-state-smtp')).toHaveTextContent('Not configured')
    expect(screen.getByTestId('admin-dep-state-push')).toHaveTextContent('Not used since start')
    expect(screen.getByTestId('admin-dep-state-github')).toHaveTextContent('Failing')
  })

  it('needs attention: a failing database and dependency, and failed sign-ins over the threshold', async () => {
    const now = Date.now()
    mount(
      adminStatus({
        dependencies: [
          { name: 'database', configured: true, ok: false },
          { name: 'smtp', configured: true, last_ok_ms: now - 60_000, last_error_ms: now - 30_000 },
        ],
      }),
      { step_ms: 300_000, points: [sample(now - 10 * 60_000, { login_fail: 30 }), sample(now - 5 * 60_000, { login_fail: 25, rate_limited: 99 })] },
    )
    expect(await screen.findByTestId('admin-attention-database_down')).toHaveTextContent('The database did not respond')
    expect(screen.getByTestId('admin-attention-dependency_failing')).toHaveTextContent(/Email \(SMTP\): the last call failed/)
    expect(await screen.findByTestId('admin-attention-login_fail')).toHaveTextContent('55 failed sign-ins in the last hour (alert at 50).')
    expect(within(screen.getByTestId('admin-attention-login_fail')).getByRole('link')).toHaveAttribute('href', '/admin/audit?event=login_fail')
    expect(screen.queryByTestId('admin-attention-rate_limited')).toBeNull() // 99 < 100
  })

  it('the chart shows the last 24 hours of online accounts and devices', async () => {
    const now = Date.now()
    mount(adminStatus(), { step_ms: 300_000, points: [sample(now - 600_000, { online_accounts: 2, online_devices: 5 }), sample(now - 300_000, { online_accounts: 3, online_devices: 6 })] })
    const chart = await screen.findByTestId('admin-chart-online')
    expect(within(chart).getByRole('group', { name: 'Online in the last 24 hours' })).toHaveAccessibleDescription(/Latest: Accounts online 3, Devices online 6/)
  })

  it('refreshes status every 30 seconds and samples every 5 minutes', async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true })
    try {
      const api = mount(adminStatus())
      await screen.findByTestId('admin-attention-none')
      await vi.advanceTimersByTimeAsync(30_000)
      expect(api.callsTo('GET /api/admin/status').length).toBeGreaterThanOrEqual(2)
      expect(api.callsTo('GET /api/admin/series')).toHaveLength(1)
      await vi.advanceTimersByTimeAsync(5 * 60_000)
      expect(api.callsTo('GET /api/admin/series').length).toBeGreaterThanOrEqual(2)
    } finally {
      vi.useRealTimers()
    }
  })
})
