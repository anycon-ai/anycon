// /admin/system（ADR-68 第 5、7 条）：分组的状态、依赖的四种状态和时间、计数器、版本分布（纯文本）、只读配置（multi 才有的项）、
// 趋势的时间范围切换。
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { render, screen, waitFor } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { afterEach, describe, expect, it, vi } from 'vitest'
import type { ApiAdminStatus } from '@/api/types'
import { adminStatus, sample } from '@/test/adminFixtures'
import { installFakeApi } from '@/test/fakeApi'
import { mockRouter } from '@/test/routerMock'

vi.mock('@tanstack/react-router', async (orig) => mockRouter(await orig<object>(), vi.fn(), {}))

import { SystemPage } from './SystemPage'

function mount(status: ApiAdminStatus) {
  const api = installFakeApi({
    'GET /api/admin/status': () => ({ body: status }),
    'GET /api/admin/series': (c) => ({ step_ms: c.path.endsWith('24h') ? 300_000 : 3_600_000, points: [sample(Date.now() - 3_600_000, { login_ok: 4, login_fail: 1 })] }),
  })
  render(
    <QueryClientProvider client={new QueryClient({ defaultOptions: { queries: { retry: false } } })}>
      <SystemPage />
    </QueryClientProvider>,
  )
  return api
}

afterEach(() => vi.unstubAllGlobals())

const multiStatus = () =>
  adminStatus({
    instance: { mode: 'multi', version: '0.5.0' },
    online: { connections: 9, devices: 7, accounts: 4 },
    accounts: { total: 12, custom_quota: 2 },
    storage: { backend: 'postgres', db_size_bytes: 2048, audit_rows: 31 },
    dependencies: [
      { name: 'database', configured: true, ok: true },
      { name: 'smtp', configured: true, last_ok_ms: 1_700_000_000_000 },
      { name: 'push', configured: true },
      { name: 'github', configured: false },
      { name: 'google', configured: true, last_ok_ms: 1_700_000_000_000, last_error_ms: 1_700_000_100_000 },
    ],
    counters: { login_ok: 10, login_fail: 3, envelopes_forwarded: 12345 },
    client_versions: { items: [{ kind: 'daemon', version: '<img src=x onerror=alert(1)>', count: 2 }, { kind: 'web', version: '0.5.0', count: 5 }], other: 3 },
    config: { login_methods: ['github', 'email'], quota_defaults: { devices: 10, daemons: 3, connections: 10, daily_pairings: 20 }, admin_emails: 2, preview_enabled: true, metrics_enabled: true },
  })

describe('SystemPage', () => {
  it('groups: instance, connections, accounts, storage', async () => {
    mount(multiStatus())
    const card = await screen.findByTestId('admin-status')
    expect(card).toHaveTextContent('multi')
    expect(screen.getByTestId('admin-kv-version')).toHaveTextContent('0.5.0')
    expect(screen.getByTestId('admin-kv-online-connections')).toHaveTextContent('9')
    expect(screen.getByTestId('admin-kv-accounts-custom-quota')).toHaveTextContent('2')
    expect(screen.getByTestId('admin-kv-backend')).toHaveTextContent('PostgreSQL')
    expect(screen.getByTestId('admin-kv-db-size')).toHaveTextContent('2.0 KiB')
    expect(screen.getByTestId('admin-kv-audit-rows')).toHaveTextContent('31')
  })

  it('dependencies: four distinct states, with last success / failure times', async () => {
    mount(multiStatus())
    expect(await screen.findByTestId('admin-dep-state-database')).toHaveAttribute('data-state', 'ok')
    expect(screen.getByTestId('admin-dep-state-smtp')).toHaveAttribute('data-state', 'ok')
    expect(screen.getByTestId('admin-dep-state-push')).toHaveTextContent('Not used since start')
    expect(screen.getByTestId('admin-dep-state-github')).toHaveTextContent('Not configured')
    expect(screen.getByTestId('admin-dep-state-google')).toHaveTextContent('Failing')
    expect(screen.getByTestId('admin-dep-push')).toHaveTextContent(/never.*never/)
    expect(screen.getByTestId('admin-dep-google')).toHaveTextContent(/2023.*2023/)
  })

  it('counters since start and client versions, versions as plain text', async () => {
    mount(multiStatus())
    expect(await screen.findByTestId('admin-kv-counter-envelopes_forwarded')).toHaveTextContent('12,345')
    const versions = screen.getByTestId('admin-system-versions')
    expect(versions).toHaveTextContent('<img src=x onerror=alert(1)>')
    expect(versions.querySelector('img')).toBeNull()
    expect(versions).toHaveTextContent(/Other versions\s*3/)
  })

  it('config: multi-only rows are there in multi and absent in single', async () => {
    mount(multiStatus())
    expect(await screen.findByTestId('admin-kv-quota-defaults')).toHaveTextContent('10 devices · 3 nodes · 10 connections · 20 pairings a day')
    expect(screen.getByTestId('admin-kv-admin-emails')).toHaveTextContent('2')
    expect(screen.getByTestId('admin-kv-login-methods')).toHaveTextContent(/GitHub.*Email code/)
    expect(screen.getByTestId('admin-kv-audit-retention')).toHaveTextContent('90 days')
    vi.unstubAllGlobals()
    document.body.innerHTML = ''
    mount(adminStatus({ instance: { mode: 'single' } }))
    await screen.findByTestId('admin-kv-mode')
    expect(screen.queryByTestId('admin-kv-quota-defaults')).toBeNull()
    expect(screen.queryByTestId('admin-kv-admin-emails')).toBeNull()
    expect(screen.queryByTestId('admin-kv-accounts-custom-quota')).toBeNull()
  })

  it('four trend charts; the range switch asks for that range', async () => {
    const user = userEvent.setup()
    const api = mount(multiStatus())
    for (const id of ['admin-chart-online', 'admin-chart-logins', 'admin-chart-limits', 'admin-chart-envelopes']) expect(await screen.findByTestId(id)).toBeInTheDocument()
    expect(screen.getByTestId('admin-chart-logins-plot')).toHaveAccessibleDescription(/Successful sign-ins 4, Failed sign-ins 1/)
    expect(api.callsTo('GET /api/admin/series').map((c) => c.path)).toEqual(['/api/admin/series?range=24h'])
    await user.click(screen.getByTestId('admin-range-7d'))
    await waitFor(() => expect(api.callsTo('GET /api/admin/series').at(-1)!.path).toBe('/api/admin/series?range=7d'))
    await user.click(screen.getByTestId('admin-range-30d'))
    await waitFor(() => expect(api.callsTo('GET /api/admin/series').at(-1)!.path).toBe('/api/admin/series?range=30d'))
  })
})
