// 登录页上的停用账号（spec/web.md § 4.1，hub.md § 2.2）：token / 邮箱验证码登录的 `403 account_suspended` 和
// `?oauth_error=account_suspended` 都在表单上方说明，配了支持邮箱就带上它；「帮助与反馈」在登录页上也能打开。
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { render, screen } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { errorBody, installFakeApi, type ApiHandler } from '@/test/fakeApi'

const h = vi.hoisted(() => ({ replace: vi.fn() }))
vi.mock('@tanstack/react-router', async (orig) => ({ ...(await orig<object>()), useRouter: () => ({ history: { replace: h.replace } }) }))

import { LoginPage } from './LoginPage'

const suspended: ApiHandler = () => ({ status: 403, body: errorBody('account_suspended') })

function mount(config: Record<string, unknown>, props: Parameters<typeof LoginPage>[0] = {}, extra: Record<string, ApiHandler> = {}) {
  const api = installFakeApi({
    'GET /api/config': () => ({ mode: 'single', protocol_version: 1, version: '0.4.3', login_methods: ['token'], ...config }),
    'GET /api/me': () => ({ status: 401, body: errorBody('unauthorized') }),
    'POST /auth/email/send': () => undefined,
    ...extra,
  })
  render(
    <QueryClientProvider client={new QueryClient({ defaultOptions: { queries: { retry: false } } })}>
      <LoginPage {...props} />
    </QueryClientProvider>,
  )
  return api
}

beforeEach(() => {
  h.replace.mockReset()
  sessionStorage.clear()
})
afterEach(() => vi.unstubAllGlobals())

describe('LoginPage — suspended account', () => {
  it('token login refused with 403 account_suspended: a clear notice with the support email, and the user stays on the page', async () => {
    const user = userEvent.setup()
    mount({ support_email: 'help@hub.example' }, {}, { 'POST /auth/token': suspended })
    await user.type(await screen.findByTestId('login-token-input'), 'anycon_x')
    await user.click(screen.getByTestId('login-submit'))
    const notice = await screen.findByTestId('login-suspended')
    expect(notice).toHaveAttribute('role', 'alert')
    expect(notice).toHaveTextContent('This account has been suspended by the operator of this hub, so you can’t sign in.')
    expect(notice).toHaveTextContent('To ask about it, write to help@hub.example.')
    const link = screen.getByTestId('login-suspended-email-link')
    expect(link.getAttribute('href')).toMatch(/^mailto:help@hub\.example\?subject=Anycon%3A%20suspended%20account&body=/)
    // 不是「token 无效」
    expect(screen.queryByText('That token is not valid.')).toBeNull()
    expect(h.replace).not.toHaveBeenCalled()
  })

  it('email code accepted but the account is suspended (403 on /auth/email/verify): the same notice', async () => {
    const user = userEvent.setup()
    mount({ mode: 'multi', login_methods: ['email'], support_email: 'help@hub.example' }, {}, { 'POST /auth/email/verify': suspended })
    await user.type(await screen.findByTestId('login-email-input'), 'me@example.com')
    await user.click(screen.getByTestId('login-email-send'))
    await user.type(await screen.findByTestId('login-code-input'), '482915')
    expect(await screen.findByTestId('login-suspended')).toHaveTextContent('suspended by the operator of this hub')
    expect(screen.getByTestId('login-suspended-email-link')).toHaveAttribute('href', expect.stringMatching(/^mailto:help@hub\.example\?/))
    expect(h.replace).not.toHaveBeenCalled()
  })

  it('?oauth_error=account_suspended: the notice replaces the generic OAuth error', async () => {
    mount({ mode: 'multi', login_methods: ['github', 'email'], public_url: location.origin, support_email: 'help@hub.example' }, { oauthError: 'account_suspended', provider: 'github' })
    expect(await screen.findByTestId('login-suspended')).toHaveTextContent('suspended by the operator of this hub')
    expect(screen.queryByTestId('oauth-error')).toBeNull()
  })

  it('no support email configured: the notice has no contact line', async () => {
    mount({ mode: 'multi', login_methods: ['github', 'email'], public_url: location.origin }, { oauthError: 'account_suspended', provider: 'github' })
    expect(await screen.findByTestId('login-suspended')).toHaveTextContent('suspended by the operator of this hub')
    expect(screen.queryByTestId('login-suspended-email')).toBeNull()
  })

  it('a new token attempt clears the notice', async () => {
    const user = userEvent.setup()
    mount({}, {}, { 'POST /auth/token': suspended })
    await user.type(await screen.findByTestId('login-token-input'), 'anycon_x')
    await user.click(screen.getByTestId('login-submit'))
    await screen.findByTestId('login-suspended')
    let release: () => void = () => {}
    installFakeApi({
      'GET /api/config': () => ({ mode: 'single', protocol_version: 1, version: '0.4.3', login_methods: ['token'] }),
      'GET /api/me': () => ({ status: 401, body: errorBody('unauthorized') }),
      'POST /auth/token': () => new Promise((r) => (release = () => r({ status: 401, body: errorBody('unauthorized') }))),
    })
    await user.click(screen.getByTestId('login-submit'))
    expect(screen.queryByTestId('login-suspended')).toBeNull()
    release()
    expect(await screen.findByText('That token is not valid.')).toBeInTheDocument()
  })
})

describe('LoginPage — help & feedback', () => {
  it('is reachable without signing in, and has no account id', async () => {
    const user = userEvent.setup()
    mount({ support_email: 'help@hub.example' })
    await user.click(await screen.findByTestId('login-help'))
    expect(await screen.findByTestId('help-dialog')).toBeInTheDocument()
    expect(await screen.findByTestId('help-support-link')).toHaveTextContent('help@hub.example')
    expect(screen.queryByTestId('help-detail-account')).toBeNull()
  })
})
