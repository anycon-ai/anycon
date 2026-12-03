// 登录页的 token 表单和邀请（spec/web.md § 4.1）：密码管理器能存 token、空着提交说明原因、失败后焦点回到输入框、邀请的错误连在按钮上。
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { render, screen, waitFor } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import { errorBody, installFakeApi, type ApiHandler } from '@/test/fakeApi'

const h = vi.hoisted(() => ({ replace: vi.fn() }))
vi.mock('@tanstack/react-router', async (orig) => ({ ...(await orig<object>()), useRouter: () => ({ history: { replace: h.replace } }) }))

import { LoginPage } from './LoginPage'

function mount(methods: string[], extra: Record<string, ApiHandler> = {}) {
  const api = installFakeApi({
    'GET /api/config': () => ({ mode: 'single', protocol_version: 1, version: '0.0.0', login_methods: methods }),
    'GET /api/me': () => ({ status: 401, body: errorBody('unauthorized') }),
    ...extra,
  })
  const queryClient = new QueryClient({ defaultOptions: { queries: { retry: false } } })
  render(
    <QueryClientProvider client={queryClient}>
      <LoginPage />
    </QueryClientProvider>,
  )
  return api
}

beforeEach(() => {
  h.replace.mockReset()
  sessionStorage.clear()
})

describe('LoginPage — token form', () => {
  it('lets a password manager save and fill the token (it is this account’s credential)', async () => {
    mount(['token'])
    const input = await screen.findByTestId('login-token-input')
    expect(input).toHaveAttribute('type', 'password')
    expect(input).toHaveAttribute('autocomplete', 'current-password')
    expect(input).toBeRequired()
  })

  it('an empty box is not sent: the button stays usable, says what is missing and focuses the box', async () => {
    const user = userEvent.setup()
    const api = mount(['token'])
    const submit = await screen.findByTestId('login-submit')
    expect(submit).toBeEnabled()
    await user.click(submit)
    const error = screen.getByText(/Enter your access token|请输入访问 token/)
    expect(error).toHaveAttribute('role', 'alert')
    const input = screen.getByTestId('login-token-input')
    expect(input).toHaveFocus()
    expect(input.getAttribute('aria-describedby')).toBe(error.id)
    expect(api.callsTo('POST /auth/token')).toHaveLength(0)
  })

  it('a wrong token is announced, linked to the box, and the focus goes back to it', async () => {
    const user = userEvent.setup()
    mount(['token'], { 'POST /auth/token': () => ({ status: 401, body: errorBody('invalid_token') }) })
    const input = await screen.findByTestId('login-token-input')
    await user.type(input, 'anycon_wrong')
    await user.click(screen.getByTestId('login-submit'))
    const error = await screen.findByText(/That token is not valid|这个 token 无效/)
    expect(error).toHaveAttribute('role', 'alert')
    expect(input).toHaveAttribute('aria-invalid', 'true')
    expect(input.getAttribute('aria-describedby')).toBe(error.id)
    await waitFor(() => expect(input).toHaveFocus())
    expect(input).toHaveValue('anycon_wrong') // 留着让用户改
  })
})

describe('LoginPage — invitation errors', () => {
  it('with the token form folded away, a failed invitation says why in the card, announced and linked to the button', async () => {
    sessionStorage.setItem('invite', 'inv_123')
    const user = userEvent.setup()
    mount(['token', 'email'], { 'POST /auth/invite': () => ({ status: 410, body: errorBody('invite_expired') }) })
    const accept = await screen.findByTestId('login-invite-accept')
    expect(screen.queryByTestId('login-token-input')).toBeNull()
    await user.click(accept)
    const error = await screen.findByTestId('login-invite-error')
    expect(error).toHaveTextContent(/expired|已过期/)
    expect(error).toHaveAttribute('role', 'alert')
    expect(accept).toHaveAttribute('aria-describedby', error.id)
    await waitFor(() => expect(accept).toHaveFocus())
  })

  it('with the token form open, the invitation error stays in the card, not under the token box', async () => {
    sessionStorage.setItem('invite', 'inv_123')
    const user = userEvent.setup()
    mount(['token'], { 'POST /auth/invite': () => ({ status: 410, body: errorBody('invite_used') }) })
    await user.click(await screen.findByTestId('login-invite-accept'))
    expect(await screen.findByTestId('login-invite-error')).toHaveTextContent(/already been used|已经被使用/)
    expect(screen.getByTestId('login-token-input')).not.toHaveAttribute('aria-invalid')
  })
})
