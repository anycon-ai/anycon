// 设置外壳（web/DESIGN.md「设置外壳」）：宽屏是左边一列导航 + 内容栏；手机是列表页 → 点进一节，顶栏有返回。
// 用账号设置（SettingsLayout）走一遍：分组、当前项、手机上 `/settings` 是列表页、「个人资料」另有地址、能直接打开某一节。
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { render, screen, within } from '@testing-library/react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { installFakeApi } from '@/test/fakeApi'
import { mockRouter } from '@/test/routerMock'
import { resetViewport, setViewport } from '@/test/viewport'

const h = vi.hoisted(() => ({ navigate: vi.fn(), location: { pathname: '/settings', search: {} as Record<string, unknown> }, onBack: undefined as (() => void) | undefined, heading: true }))
vi.mock('@tanstack/react-router', async (orig) => ({ ...mockRouter(await orig<object>(), h.navigate, {}, { location: h.location }), Outlet: () => <div data-testid="outlet" /> }))
vi.mock('./PageHeader', () => ({
  PageHeader: (p: { onBack?: () => void; heading?: boolean }) => {
    h.onBack = p.onBack
    h.heading = p.heading ?? true
    return null
  },
}))

import { SettingsLayout } from './SettingsLayout'

function mount(pathname: string) {
  h.location.pathname = pathname
  installFakeApi({ 'GET /api/config': () => ({ mode: 'single', protocol_version: 1, version: '0.0.0', login_methods: ['token'] }) })
  render(
    <QueryClientProvider client={new QueryClient({ defaultOptions: { queries: { retry: false } } })}>
      <SettingsLayout />
    </QueryClientProvider>,
  )
}

beforeEach(() => {
  h.navigate.mockReset()
  h.onBack = undefined
})
afterEach(() => {
  resetViewport()
  vi.unstubAllGlobals()
})

describe('settings shell, wide screens', () => {
  it('a column of links in two groups (account, this browser) next to the section; the current one is aria-current', () => {
    mount('/settings/appearance')
    const nav = screen.getByRole('navigation', { name: 'Account settings' })
    const groups = within(nav).getAllByRole('group')
    expect(groups.map((g) => within(g).getByRole('heading').textContent)).toEqual(['Account', 'This browser'])
    expect(within(groups[1]!).getAllByRole('link').map((l) => l.getAttribute('data-testid'))).toEqual(['settings-nav-notifications', 'settings-nav-appearance', 'settings-nav-data'])
    expect(screen.getByTestId('settings-nav-appearance')).toHaveAttribute('aria-current', 'page')
    expect(screen.getByTestId('settings-nav-profile')).not.toHaveAttribute('aria-current')
    expect(screen.getByTestId('outlet')).toBeInTheDocument()
    // 宽屏没有返回按钮；各节在正文里有自己的 <h1>
    expect(h.onBack).toBeUndefined()
    expect(h.heading).toBe(false)
  })

  it('profile is /settings on wide screens and is current there', () => {
    mount('/settings')
    expect(screen.getByTestId('settings-nav-profile')).toHaveAttribute('href', '/settings')
    expect(screen.getByTestId('settings-nav-profile')).toHaveAttribute('aria-current', 'page')
  })
})

describe('settings shell, phones', () => {
  beforeEach(() => setViewport('phone', { hover: false }))

  it('/settings is the list page: the links, no section; the header holds the page title', () => {
    mount('/settings')
    expect(screen.queryByTestId('outlet')).toBeNull()
    // 列表页上「个人资料」另有地址，`/settings` 自己就是列表页
    expect(screen.getByTestId('settings-nav-profile')).toHaveAttribute('href', '/settings/profile')
    expect(screen.getByTestId('settings-nav-notifications')).toHaveAttribute('href', '/settings/notifications')
    // 列表页上没有当前项（宽屏上 `/settings` 是第一节，这里不是）
    expect(screen.getByTestId('settings-nav-profile')).not.toHaveAttribute('aria-current')
    expect(h.heading).toBe(true)
    expect(h.onBack).toBeUndefined()
  })

  it('a section opens directly from its address, without the list; back goes to the list page', () => {
    mount('/settings/notifications')
    expect(screen.getByTestId('outlet')).toBeInTheDocument()
    expect(screen.queryByTestId('settings-nav-profile')).toBeNull()
    expect(h.heading).toBe(false)
    expect(h.onBack).toBeDefined()
    h.onBack!()
    expect(h.navigate).toHaveBeenCalledWith({ to: '/settings' })
  })

  it('/settings/profile shows the profile section', () => {
    mount('/settings/profile')
    expect(screen.getByTestId('outlet')).toBeInTheDocument()
  })
})
