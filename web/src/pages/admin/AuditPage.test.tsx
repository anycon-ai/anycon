// /admin/audit（ADR-68 第 4 条）：预设视图和过滤 → 请求参数和地址参数；每行的账号链接、操作者、detail；IP 前缀和 UA 从不显示；加载更多。
import { useState } from 'react'
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { act, render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { ApiAuditEntry } from '@/api/types'
import type { AuditSearch } from '@/features/admin/search'
import { installFakeApi, type ApiCall } from '@/test/fakeApi'
import { mockRouter } from '@/test/routerMock'

vi.mock('@tanstack/react-router', async (orig) => mockRouter(await orig<object>(), vi.fn(), {}))

import { AuditPage, fromLocalInput, toLocalInput } from './AuditPage'

const NOW = 1_800_000_000_000
/** hub 给登录类事件带的顶层字段：页面不显示。 */
type WireEntry = ApiAuditEntry & { ip_prefix?: string; user_agent?: string }
let rows: WireEntry[]
const PAGE = 2

function listAudit(c: ApiCall) {
  const url = new URL(c.path, 'http://h')
  const from = Number(url.searchParams.get('cursor') ?? 0)
  return { body: rows.slice(from, from + PAGE), headers: from + PAGE < rows.length ? { 'X-Next-Cursor': String(from + PAGE) } : {} }
}

let searches: AuditSearch[]
let setSearch: (s: AuditSearch) => void = () => {}
function Harness({ initial }: { initial: AuditSearch }) {
  const [search, set] = useState(initial)
  setSearch = set
  return (
    <AuditPage
      search={search}
      onSearchChange={(next) => {
        searches.push(next)
        set(next)
      }}
    />
  )
}

function mount(initial: AuditSearch = {}) {
  const api = installFakeApi({
    'GET /api/me': () => ({ id: 'me', display_name: 'Root', is_admin: true, login_methods: ['email'] }),
    'GET /api/admin/audit': listAudit,
  })
  render(
    <QueryClientProvider client={new QueryClient({ defaultOptions: { queries: { retry: false } } })}>
      <Harness initial={initial} />
    </QueryClientProvider>,
  )
  return api
}
const auditCalls = (api: { callsTo: (k: string) => ApiCall[] }) => api.callsTo('GET /api/admin/audit').map((c) => c.path)

beforeEach(() => {
  searches = []
  rows = [
    { id: 9, ts_ms: NOW, event: 'account_suspended', account_id: 'acct-target-1', actor_id: 'me', detail: { by: 'me' } },
    { id: 8, ts_ms: NOW - 1, event: 'login_fail', account_id: 'acct-other-22', detail: { method: 'email' }, ip_prefix: '203.0.113.0/24', user_agent: 'SecretBrowser/1.0' },
    { id: 7, ts_ms: NOW - 2, event: 'admin_granted', account_id: 'acct-other-22', actor_id: 'admin-two-333', detail: { by: 'admin-two-333', ip_prefix: '198.51.100.0/24' } },
    { id: 6, ts_ms: NOW - 3, event: 'device_paired', account_id: 'acct-other-22', device_id: 'dev-abcdefghij' },
  ]
})
afterEach(() => vi.unstubAllGlobals())

describe('AuditPage — rows', () => {
  it('time, event, the account (linked), the actor (“you” when it is you), detail and device; never IP or UA', async () => {
    const user = userEvent.setup()
    mount()
    const r9 = await screen.findByTestId('admin-audit-9')
    expect(r9).toHaveTextContent('Suspended')
    expect(screen.getByTestId('admin-audit-account-9')).toHaveAttribute('href', '/admin/accounts/acct-target-1')
    expect(screen.getByTestId('admin-audit-account-9')).toHaveTextContent('account acct-tar')
    expect(screen.getByTestId('admin-audit-actor-9')).toHaveTextContent('by you')
    // 有 actor_id 时 detail.by 不再重复一遍
    expect(r9.textContent!.match(/by you/g)).toHaveLength(1)
    expect(screen.getByTestId('admin-audit-8')).toHaveTextContent(/Sign-in failed.*email/)
    await user.click(screen.getByTestId('admin-audit-more'))
    const r7 = await screen.findByTestId('admin-audit-7')
    expect(within(screen.getByTestId('admin-audit-actor-7')).getByRole('link')).toHaveAttribute('href', '/admin/accounts/admin-two-333')
    expect(r7).not.toHaveTextContent('admin-two-333 ')
    expect(screen.getByTestId('admin-audit-6')).toHaveTextContent('device dev-abcd')
    const all = screen.getByTestId('admin-audit-list').textContent!
    for (const secret of ['203.0.113', '198.51.100', 'SecretBrowser', 'ip_prefix', 'user_agent']) expect(all).not.toContain(secret)
    expect(screen.queryByTestId('admin-audit-more')).toBeNull()
  })
})

describe('AuditPage — filters', () => {
  it('no filter: newest first, no parameters but the page size', async () => {
    const api = mount()
    await screen.findByTestId('admin-audit-9')
    expect(auditCalls(api)).toEqual(['/api/admin/audit?limit=50'])
    expect(screen.getByTestId('admin-audit-preset-all')).toHaveAttribute('aria-pressed', 'true')
  })

  it.each([
    ['admin', 'by_admin=1', { by_admin: 1 }],
    ['login_fail', 'event=login_fail', { event: 'login_fail' }],
    ['lifecycle', 'event=account_created%2Caccount_deleted%2Caccount_suspended%2Caccount_unsuspended', { event: 'account_created,account_deleted,account_suspended,account_unsuspended' }],
  ] as const)('preset %s → %s', async (id, query, search) => {
    const user = userEvent.setup()
    const api = mount({ account: 'x' })
    await screen.findByTestId('admin-audit-9')
    await user.click(screen.getByTestId(`admin-audit-preset-${id}`))
    await waitFor(() => expect(auditCalls(api).at(-1)).toBe(`/api/admin/audit?${query}&limit=50`))
    expect(searches.at(-1)).toEqual(search) // 预设替换掉别的过滤
    expect(screen.getByTestId(`admin-audit-preset-${id}`)).toHaveAttribute('aria-pressed', 'true')
  })

  it('account, device, actor and time range are applied together', async () => {
    const user = userEvent.setup()
    const api = mount()
    await screen.findByTestId('admin-audit-9')
    await user.click(screen.getByTestId('admin-audit-more-filters'))
    await user.type(screen.getByTestId('admin-audit-account'), 'a1')
    await user.type(screen.getByTestId('admin-audit-device'), 'd1')
    await user.type(screen.getByTestId('admin-audit-actor'), 'm1')
    await user.type(screen.getByTestId('admin-audit-from'), '2027-01-02T03:04')
    await user.type(screen.getByTestId('admin-audit-to'), '2027-01-03T03:04')
    expect(auditCalls(api)).toHaveLength(1) // 应用之前不发
    await user.click(screen.getByTestId('admin-audit-apply'))
    const from = new Date('2027-01-02T03:04').getTime()
    const to = new Date('2027-01-03T03:04').getTime()
    await waitFor(() => expect(auditCalls(api).at(-1)).toBe(`/api/admin/audit?account=a1&device=d1&actor=m1&from=${from}&to=${to}&limit=50`))
    expect(searches.at(-1)).toEqual({ account: 'a1', device: 'd1', actor: 'm1', from, to })
    expect(screen.getByTestId('admin-audit-preset-all')).toHaveAttribute('aria-pressed', 'false')
    // 清除过滤
    await user.click(screen.getByTestId('admin-audit-clear'))
    await waitFor(() => expect(searches.at(-1)).toEqual({}))
    expect(screen.getByTestId('admin-audit-account')).toHaveValue('')
  })

  it('an end before the start cannot be applied', async () => {
    const user = userEvent.setup()
    mount()
    await screen.findByTestId('admin-audit-9')
    await user.click(screen.getByTestId('admin-audit-more-filters'))
    await user.type(screen.getByTestId('admin-audit-from'), '2027-01-03T00:00')
    await user.type(screen.getByTestId('admin-audit-to'), '2027-01-02T00:00')
    expect(screen.getByTestId('admin-audit-apply')).toBeDisabled()
    expect(screen.getByTestId('admin-audit-filters')).toHaveTextContent('The end has to be after the start.')
  })

  it('events: a multi-select over the § 9 names; picking two sends both', async () => {
    const user = userEvent.setup()
    const api = mount()
    await screen.findByTestId('admin-audit-9')
    await user.click(screen.getByTestId('admin-audit-events'))
    await user.click(await screen.findByTestId('admin-audit-event-login_fail'))
    await user.click(screen.getByTestId('admin-audit-event-admin_granted'))
    await waitFor(() => expect(auditCalls(api).at(-1)).toBe('/api/admin/audit?event=login_fail%2Cadmin_granted&limit=50'))
    expect(searches.at(-1)).toEqual({ event: 'login_fail,admin_granted' })
    expect(screen.getByTestId('admin-audit-events')).toHaveTextContent('2 events')
  })

  it('a linked view is requested as is and shown in the fields; changing the address from outside updates them', async () => {
    const api = mount({ account: 'a1', by_admin: 1, from: 1000 })
    await waitFor(() => expect(auditCalls(api)[0]).toBe('/api/admin/audit?account=a1&by_admin=1&from=1000&limit=50'))
    expect(screen.getByTestId('admin-audit-account')).toHaveValue('a1')
    expect(screen.getByTestId('admin-audit-from')).toHaveValue(toLocalInput(1000))
    act(() => setSearch({ device: 'd9' }))
    await waitFor(() => expect(screen.getByTestId('admin-audit-device')).toHaveValue('d9'))
    expect(screen.getByTestId('admin-audit-account')).toHaveValue('')
    await waitFor(() => expect(auditCalls(api).at(-1)).toBe('/api/admin/audit?device=d9&limit=50'))
  })

  it('the id and time fields are folded away unless one of them is set', async () => {
    mount()
    await screen.findByTestId('admin-audit-9')
    expect(screen.getByTestId('admin-audit-more-filters')).toHaveAttribute('aria-expanded', 'false')
    vi.unstubAllGlobals()
    document.body.innerHTML = ''
    mount({ device: 'd1' })
    expect(await screen.findByTestId('admin-audit-more-filters')).toHaveAttribute('aria-expanded', 'true')
  })

  it('datetime-local conversions', () => {
    const ms = new Date('2027-05-06T07:08').getTime()
    expect(toLocalInput(ms)).toBe('2027-05-06T07:08')
    expect(fromLocalInput('2027-05-06T07:08')).toBe(ms)
    expect(fromLocalInput('')).toBeUndefined()
  })
})
