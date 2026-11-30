// 「帮助与反馈」对话框（spec/web.md § 4.15）：GitHub Issues 带隐私提醒；配了支持邮箱才有写信的一节，mailto 填好账号 id 和版本；
// 账号 id 和版本各带复制按钮；什么都不发给 hub（只读 /api/config）。
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { render, screen, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { installFakeApi } from '@/test/fakeApi'
import { HelpDialog } from './HelpDialog'

function mount(opts: { supportEmail?: string; accountId?: string } = {}) {
  const api = installFakeApi({
    'GET /api/config': () => ({ mode: 'multi', protocol_version: 1, version: '0.4.3', login_methods: ['email'], ...(opts.supportEmail ? { support_email: opts.supportEmail } : {}) }),
  })
  render(
    <QueryClientProvider client={new QueryClient({ defaultOptions: { queries: { retry: false } } })}>
      <HelpDialog open onOpenChange={vi.fn()} accountId={opts.accountId} />
    </QueryClientProvider>,
  )
  return api
}

const param = (href: string, name: string): string => decodeURIComponent(new RegExp(`[?&]${name}=([^&]*)`).exec(href)![1]!)

afterEach(() => vi.unstubAllGlobals())

describe('HelpDialog', () => {
  it('points bugs and feature requests to GitHub Issues in a new tab, with a reminder not to paste private content', async () => {
    mount()
    const issues = await screen.findByTestId('help-issues')
    expect(issues).toHaveTextContent(/Don’t paste session content, tokens or keys/)
    const link = within(issues).getByTestId('help-issues-link')
    expect(link).toHaveAttribute('href', 'https://github.com/anycon-ai/anycon/issues')
    expect(link).toHaveAttribute('target', '_blank')
    expect(link).toHaveAttribute('rel', 'noopener noreferrer')
  })

  it('with a support email: a mailto link with the subject and the account id and versions filled in', async () => {
    mount({ supportEmail: 'contact@anycon.ai', accountId: 'acct-7' })
    const link = await screen.findByTestId('help-support-link')
    expect(link).toHaveTextContent('Email contact@anycon.ai')
    expect(screen.getByTestId('help-support')).toHaveTextContent('Account problems, quota requests and abuse reports')
    const href = link.getAttribute('href')!
    expect(href.startsWith('mailto:contact@anycon.ai?')).toBe(true)
    expect(param(href, 'subject')).toBe('Anycon: help with my account (acct-7)')
    expect(param(href, 'body')).toContain('Account ID: acct-7\r\nHub version: 0.4.3\r\nWeb UI version: 0.0.0-test')
  })

  it('without a support email the whole section is missing', async () => {
    const api = mount({ accountId: 'acct-7' })
    await vi.waitFor(() => expect(api.callsTo('GET /api/config')).toHaveLength(1))
    // 版本那一行要等配置到了才出现：之后再断言没有写信的一节
    await screen.findByTestId('help-detail-hub')
    expect(screen.queryByTestId('help-support')).toBeNull()
    expect(screen.queryByText(/mailto/)).toBeNull()
  })

  it('lists the account id and both versions, each with a copy button; copying puts the value on the clipboard', async () => {
    const user = userEvent.setup()
    mount({ accountId: 'acct-7' })
    expect(await screen.findByTestId('help-detail-hub')).toHaveTextContent('0.4.3')
    expect(screen.getByTestId('help-detail-account')).toHaveTextContent('acct-7')
    expect(screen.getByTestId('help-detail-web')).toHaveTextContent('0.0.0-test')
    await user.click(within(screen.getByTestId('help-detail-account')).getByRole('button', { name: 'Copy Account ID' }))
    expect(await navigator.clipboard.readText()).toBe('acct-7')
    await user.click(screen.getByTestId('help-copy-all'))
    expect(await navigator.clipboard.readText()).toBe('Account ID: acct-7\nHub version: 0.4.3\nWeb UI version: 0.0.0-test')
  })

  it('signed out (login page): no account id row', async () => {
    mount({ supportEmail: 'contact@anycon.ai' })
    await screen.findByTestId('help-detail-hub')
    expect(screen.queryByTestId('help-detail-account')).toBeNull()
    expect(param(screen.getByTestId('help-support-link').getAttribute('href')!, 'subject')).toBe('Anycon: help with my account')
  })

  it('sends nothing to the hub: the only request is reading the public config', async () => {
    const user = userEvent.setup()
    const api = mount({ supportEmail: 'contact@anycon.ai', accountId: 'acct-7' })
    await screen.findByTestId('help-support-link')
    await user.click(screen.getByTestId('help-copy-all'))
    expect(api.calls.map((c) => `${c.method} ${c.path}`)).toEqual(['GET /api/config'])
    expect(screen.getByTestId('help-dialog')).toHaveTextContent('Nothing here is sent to the hub.')
  })
})
