// 账号被停用（`auth_fail { suspended }` / 4006，hub.md § 2.7）：红色横幅说明原因；配了支持邮箱就带一个写信的链接，信里有账号 id 和版本。
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { render, screen } from '@testing-library/react'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import { keys } from '@/api/queries'
import type { ApiConfig, ApiMe } from '@/api/types'
import { mockRouter } from '@/test/routerMock'
import { useDrafts } from '@/stores/drafts'
import { useEnroll } from '@/stores/enroll'
import { useHub } from '@/stores/hub'
import { useSessions } from '@/stores/sessions'

vi.mock('@tanstack/react-router', async (orig) => mockRouter(await orig<object>(), vi.fn(), {}))
vi.mock('@/transport/instance', () => ({ getClient: () => ({ forceReconnect: vi.fn(), takeOver: vi.fn() }) }))
vi.mock('@/features/push/usePrompt', () => ({ useNotificationsPrompt: () => false, dismissNotificationsPrompt: vi.fn() }))

import { StatusBanner } from './StatusBanner'

/** 配置和 `/api/me` 直接放进缓存（应用里它们早就拉过了）。 */
function mount(supportEmail?: string) {
  const qc = new QueryClient({ defaultOptions: { queries: { retry: false, staleTime: Infinity } } })
  const config: ApiConfig = { mode: 'multi', protocol_version: 1, version: '0.4.3', login_methods: ['email'], ...(supportEmail ? { support_email: supportEmail } : {}) }
  const me: ApiMe = { id: 'acct-42', display_name: 'U', is_admin: false, login_methods: ['email'] }
  qc.setQueryData(keys.config, config)
  qc.setQueryData(keys.me, me)
  render(
    <QueryClientProvider client={qc}>
      <StatusBanner nodeId={null} nodeConn={null} />
    </QueryClientProvider>,
  )
}

const param = (href: string, name: string): string => decodeURIComponent(new RegExp(`[?&]${name}=([^&]*)`).exec(href)![1]!)

beforeEach(() => {
  useEnroll.setState({ items: {}, resolved: {}, dialog: null, scannerOpen: false, securityTick: {} })
  useDrafts.setState({ byKey: {}, loaded: {}, inflight: {} })
  useSessions.setState({ list: {}, pending: {}, open: {} })
  useHub.setState({ started: true, snapshot: { ...useHub.getState().snapshot, phase: 'hub_disconnected', halt: 'suspended', attempt: 1 } })
})

describe('hub_suspended banner', () => {
  it('says the operator suspended the account, in red, with a link to write to the support email', () => {
    mount('help@hub.example')
    const banner = screen.getByTestId('status-banner')
    expect(banner).toHaveAttribute('data-kind', 'hub_suspended')
    expect(banner).toHaveTextContent('This account has been suspended by the operator of this hub.')
    expect(banner.className).toMatch(/text-danger/)
    const href = screen.getByTestId('banner-support-email').getAttribute('href')!
    expect(href.startsWith('mailto:help@hub.example?subject=')).toBe(true)
    expect(param(href, 'subject')).toBe('Anycon: suspended account (acct-42)')
    const body = param(href, 'body')
    expect(body).toContain('Account ID: acct-42')
    expect(body).toContain('Hub version: 0.4.3')
    expect(body).toContain('Web UI version: 0.0.0-test')
  })

  it('no support email configured: just the sentence, no link', () => {
    mount()
    expect(screen.getByTestId('status-banner')).toHaveTextContent('suspended by the operator')
    expect(screen.queryByTestId('banner-support-email')).toBeNull()
  })
})
