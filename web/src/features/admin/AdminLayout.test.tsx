// 管理区的布局（ADR-68 第 1、3 条）：二级导航（「邀请」只在 single）、非管理员只看到说明、跳转框（命中 → 账号详情；404 → 框下面说没有匹配）。
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { render, screen, waitFor } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { errorBody, installFakeApi, type ApiHandler } from '@/test/fakeApi'
import { mockRouter } from '@/test/routerMock'

const navigate = vi.hoisted(() => vi.fn())
const route = vi.hoisted(() => ({ pathname: '/admin' }))
vi.mock('@tanstack/react-router', async (orig) => ({
  ...mockRouter(await orig<object>(), navigate, {}),
  // 每个测试自己定当前路径
  useRouterState: (o?: { select?: (s: unknown) => unknown }) => {
    const state = { location: { pathname: route.pathname, search: {} } }
    return o?.select ? o.select(state) : state
  },
  Outlet: () => <div data-testid="outlet" />,
}))
vi.mock('@/components/PageHeader', () => ({ PageHeader: ({ crumbs }: { crumbs: { label: string }[] }) => <div data-testid="crumbs">{crumbs.map((c) => c.label).join(' / ')}</div> }))

import { adminSectionOf, AdminLayout } from './AdminLayout'

function mount(mode: 'single' | 'multi', opts: { isAdmin?: boolean; extra?: Record<string, ApiHandler> } = {}) {
  const api = installFakeApi({
    'GET /api/config': () => ({ mode, protocol_version: 1, version: '0.0.0', login_methods: mode === 'multi' ? ['email'] : ['token'] }),
    'GET /api/me': () => ({ id: 'me', display_name: 'Root', is_admin: opts.isAdmin ?? true, login_methods: ['token'] }),
    'GET /api/admin/accounts/a1': () => ({ account: { id: 'a1', display_name: 'Alice', is_admin: false, admin_by_config: false, created_at_ms: 1 }, login_methods: [], devices: [], browser_sessions: 0 }),
    ...opts.extra,
  })
  render(
    <QueryClientProvider client={new QueryClient({ defaultOptions: { queries: { retry: false } } })}>
      <AdminLayout />
    </QueryClientProvider>,
  )
  return api
}
const navIds = () => screen.getAllByTestId(/^admin-nav-/).map((i) => i.getAttribute('data-testid'))

beforeEach(() => {
  navigate.mockReset()
  route.pathname = '/admin'
})
afterEach(() => vi.unstubAllGlobals())

describe('AdminLayout', () => {
  it('single: overview, accounts, audit, system and invitations', async () => {
    mount('single')
    expect(await screen.findByTestId('admin-nav-invites')).toHaveAttribute('href', '/admin/invites')
    expect(navIds()).toEqual(['overview', 'accounts', 'audit', 'system', 'invites'].map((id) => `admin-nav-${id}`))
    expect(screen.getByTestId('outlet')).toBeInTheDocument()
  })

  it('multi: no invitations item', async () => {
    mount('multi')
    await screen.findByTestId('outlet')
    await waitFor(() => expect(navIds()).toEqual(['overview', 'accounts', 'audit', 'system'].map((id) => `admin-nav-${id}`)))
  })

  it('a non-admin sees “Administrators only”; no module is mounted and nothing admin-only is requested', async () => {
    const api = mount('multi', { isAdmin: false })
    expect(await screen.findByText('Administrators only')).toBeInTheDocument()
    expect(screen.queryByTestId('outlet')).toBeNull()
    expect(screen.queryByTestId('admin-jump-input')).toBeNull()
    expect(api.calls.filter((c) => c.path.startsWith('/api/admin'))).toEqual([])
  })

  it('breadcrumbs: the section', async () => {
    route.pathname = '/admin/audit'
    mount('single')
    expect(await screen.findByTestId('crumbs')).toHaveTextContent('Admin / Audit log')
  })

  it('breadcrumbs on an account page use the account’s name', async () => {
    route.pathname = '/admin/accounts/a1'
    mount('single')
    await waitFor(() => expect(screen.getByTestId('crumbs')).toHaveTextContent('Admin / Accounts / Alice'))
  })

  it('adminSectionOf', () => {
    expect(adminSectionOf('/admin')).toEqual({ section: 'overview' })
    expect(adminSectionOf('/admin/accounts')).toEqual({ section: 'accounts' })
    expect(adminSectionOf('/admin/accounts/a%2Fb')).toEqual({ section: 'accounts', accountId: 'a/b' })
    expect(adminSectionOf('/admin/system')).toEqual({ section: 'system' })
  })
})

describe('jump box', () => {
  it('an id or email that matches goes to that account', async () => {
    const user = userEvent.setup()
    const api = mount('multi', { extra: { 'GET /api/admin/lookup': () => ({ account_id: 'a1', matched: 'device' }) } })
    await user.type(await screen.findByTestId('admin-jump-input'), '  dev 1  ')
    await user.click(screen.getByTestId('admin-jump-go'))
    await waitFor(() => expect(navigate).toHaveBeenCalledWith({ to: '/admin/accounts/$id', params: { id: 'a1' } }))
    expect(api.callsTo('GET /api/admin/lookup')[0]!.path).toBe('/api/admin/lookup?q=dev%201')
    expect(screen.getByTestId('admin-jump-input')).toHaveValue('')
  })

  it('404: says nothing matches, inline, and stays put', async () => {
    const user = userEvent.setup()
    mount('multi', { extra: { 'GET /api/admin/lookup': () => ({ status: 404, body: errorBody('not_found') }) } })
    await user.type(await screen.findByTestId('admin-jump-input'), 'carol@example.com{Enter}')
    expect(await screen.findByTestId('admin-jump-error')).toHaveTextContent(/Nothing matches/)
    expect(screen.getByTestId('admin-jump-input')).toHaveAttribute('aria-invalid', 'true')
    expect(navigate).not.toHaveBeenCalled()
    // 再改输入，说明就消失
    await user.type(screen.getByTestId('admin-jump-input'), 'x')
    expect(screen.queryByTestId('admin-jump-error')).toBeNull()
  })

  it('an empty box sends nothing', async () => {
    const user = userEvent.setup()
    const api = mount('multi')
    await user.type(await screen.findByTestId('admin-jump-input'), '   {Enter}')
    expect(screen.getByTestId('admin-jump-go')).toBeDisabled()
    expect(api.callsTo('GET /api/admin/lookup')).toHaveLength(0)
  })
})
