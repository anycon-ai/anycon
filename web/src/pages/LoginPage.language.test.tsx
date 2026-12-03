// 登录页卡片下面的语言切换（spec/web.md § 4.1）：和外观设置是同一个偏好，选了之后整页立刻换语言。
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { render, screen, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { ThemeEffects } from '@/components/ThemeEffects'
import i18n from '@/i18n'
import { usePrefs } from '@/stores/prefs'
import { errorBody, installFakeApi } from '@/test/fakeApi'

vi.mock('@tanstack/react-router', async (orig) => ({ ...(await orig<object>()), useRouter: () => ({ history: { replace: vi.fn() } }) }))

import { LoginPage } from './LoginPage'

function mount() {
  installFakeApi({
    'GET /api/config': () => ({ mode: 'multi', protocol_version: 1, version: '0.0.0', login_methods: ['email'] }),
    'GET /api/me': () => ({ status: 401, body: errorBody('unauthorized') }),
  })
  const queryClient = new QueryClient({ defaultOptions: { queries: { retry: false } } })
  render(
    <QueryClientProvider client={queryClient}>
      <ThemeEffects />
      <LoginPage />
    </QueryClientProvider>,
  )
}

beforeEach(async () => {
  sessionStorage.clear()
  usePrefs.setState({ language: 'en' })
  await i18n.changeLanguage('en')
})
afterEach(async () => {
  vi.unstubAllGlobals()
  usePrefs.setState({ language: 'auto' })
  await i18n.changeLanguage('en')
})

describe('LoginPage — language switch', () => {
  it('names the language in use and switches the page to the chosen one', async () => {
    const user = userEvent.setup()
    mount()
    await screen.findByTestId('login-email-input')
    const trigger = screen.getByTestId('language-menu')
    expect(trigger).toHaveAccessibleName('Language: English')

    await user.click(trigger)
    const menu = await screen.findByRole('menu')
    expect(within(menu).getByTestId('language-en')).toHaveAttribute('aria-checked', 'true')
    await user.click(within(menu).getByTestId('language-zh'))

    expect(usePrefs.getState().language).toBe('zh')
    expect(await screen.findByRole('heading', { level: 1, name: i18n.t('login.title', { lng: 'zh' }) })).toBeInTheDocument()
    expect(screen.getByTestId('language-menu')).toHaveAccessibleName('语言: 中文')
    expect(document.documentElement.lang).toBe('zh')
  })

  it('offers Automatic, which follows the browser language', async () => {
    const user = userEvent.setup()
    mount()
    await user.click(await screen.findByTestId('language-menu'))
    await user.click(within(await screen.findByRole('menu')).getByTestId('language-auto'))
    expect(usePrefs.getState().language).toBe('auto')
  })
})
