// /admin/invites：single 里是邀请的生成和列表；multi 没有邀请，这一页只说明，不请求 /api/invites（那里是 404）。
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { render, screen, waitFor } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { installFakeApi } from '@/test/fakeApi'

import { InvitesPage } from './InvitesPage'

function mount(mode: 'single' | 'multi') {
  const api = installFakeApi({
    'GET /api/config': () => ({ mode, protocol_version: 1, version: '0.0.0', login_methods: mode === 'multi' ? ['email'] : ['token'] }),
    'GET /api/invites': () => [{ id: 'i1', note: 'for Carol', expires_at_ms: Date.now() + 86_400_000 }],
    'POST /api/invites': () => ({ id: 'i2', code: 'c', url: 'https://hub.example/invite/c', expires_at_ms: Date.now() + 86_400_000 }),
  })
  render(
    <QueryClientProvider client={new QueryClient({ defaultOptions: { queries: { retry: false } } })}>
      <InvitesPage />
    </QueryClientProvider>,
  )
  return api
}

afterEach(() => vi.unstubAllGlobals())

describe('InvitesPage', () => {
  it('single: lists invitations and creates one', async () => {
    const user = userEvent.setup()
    const api = mount('single')
    expect(await screen.findByText('for Carol')).toBeInTheDocument()
    await user.click(screen.getByTestId('invite-new'))
    await user.click(await screen.findByRole('button', { name: 'Create invitation' }))
    expect(await screen.findByTestId('invite-url')).toHaveTextContent('https://hub.example/invite/c')
    expect(api.callsTo('POST /api/invites')[0]!.body).toEqual({ ttl_hours: 168 })
  })

  it('multi: explains there are no invitations and does not ask the hub', async () => {
    const api = mount('multi')
    expect(await screen.findByText('No invitations on this hub')).toBeInTheDocument()
    await waitFor(() => expect(api.callsTo('GET /api/config')).toHaveLength(1))
    expect(screen.queryByTestId('admin-invites')).toBeNull()
    expect(api.callsTo('GET /api/invites')).toHaveLength(0)
  })
})
