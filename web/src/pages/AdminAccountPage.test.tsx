// /admin/accounts/:id（spec/web.md § 4.10，ADR-67、ADR-68）：账号详情和处置，分成概况、设备、配额、活动四个标签——
// 停用 / 恢复（可带备注）、踢掉全部浏览器会话、吊销设备、单独配额（空 = 默认，1–10000，全部恢复默认）、删除，
// 以及这个账号的审计（X-Next-Cursor 分页）。对自己禁用 hub 不许的操作。
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { ApiAdminAccountDetail, ApiAdminQuota, ApiAuditEntry, ApiQuotaOverride } from '@/api/types'
import { useUi } from '@/stores/ui'
import { errorBody, installFakeApi, type ApiCall, type ApiHandler } from '@/test/fakeApi'
import { mockRouter } from '@/test/routerMock'

const navigate = vi.hoisted(() => vi.fn())
vi.mock('@tanstack/react-router', async (orig) => mockRouter(await orig<object>(), navigate, {}))
vi.mock('@/components/PageHeader', () => ({ PageHeader: () => null }))

import { AdminAccountPage, type AccountTab } from './AdminAccountPage'

const DEFAULTS = { devices: 10, daemons: 3, connections: 10, daily_pairings: 20 }
const NOW = 1_700_000_000_000

function quotaFor(override: ApiQuotaOverride): ApiAdminQuota {
  return {
    devices: 2,
    devices_max: override.devices ?? DEFAULTS.devices,
    daemons: 1,
    daemons_max: override.daemons ?? DEFAULTS.daemons,
    connections: 1,
    connections_max: override.connections ?? DEFAULTS.connections,
    daily_pairings: 0,
    daily_pairings_max: override.daily_pairings ?? DEFAULTS.daily_pairings,
    override,
  }
}

function makeDetail(over: Partial<ApiAdminAccountDetail['account']> = {}): ApiAdminAccountDetail {
  return {
    account: { id: 'a1', display_name: 'Alice', email: 'alice@example.com', is_admin: false, admin_by_config: false, created_at_ms: NOW, ...over },
    login_methods: ['github', 'email'],
    devices: [
      { id: 'd1', name: 'laptop', kind: 'daemon', platform: 'linux', created_at_ms: NOW, last_seen_ms: NOW, online: true, version: '0.4.3' },
      { id: 'd2', name: 'Chrome · macOS', kind: 'web', platform: 'browser', origin: 'https://hub.example', created_at_ms: NOW, last_seen_ms: NOW - 3600_000, online: false },
    ],
    browser_sessions: 2,
    quota: quotaFor({ devices: 50, daemons: null, connections: null, daily_pairings: null }),
  }
}

let detail: ApiAdminAccountDetail
let audit: ApiAuditEntry[]
/** 假 hub 的审计每页几条；游标是下一条的下标。 */
const AUDIT_PAGE = 2

function listAudit(c: ApiCall) {
  const url = new URL(c.path, 'http://h')
  const rows = audit.filter((e) => e.account_id === url.searchParams.get('account'))
  const from = Number(url.searchParams.get('cursor') ?? 0)
  return { body: rows.slice(from, from + AUDIT_PAGE), headers: from + AUDIT_PAGE < rows.length ? { 'X-Next-Cursor': String(from + AUDIT_PAGE) } : {} }
}

function mount(extra: Record<string, ApiHandler> = {}, opts: { meId?: string; isAdmin?: boolean; id?: string; tab?: AccountTab; onTabChange?: (t: AccountTab) => void } = {}) {
  const meId = opts.meId ?? 'me'
  const api = installFakeApi({
    'GET /api/me': () => ({ id: meId, display_name: 'Root', is_admin: opts.isAdmin ?? true, login_methods: ['email'] }),
    'GET /api/admin/accounts/a1': () => ({ body: detail }),
    'POST /api/admin/accounts/a1/suspend': (c) => {
      const note = (c.body as { note?: string }).note
      detail.account = { ...detail.account, suspended_at_ms: NOW + 1000, suspended_by: meId, suspend_note: note ?? null }
      detail.browser_sessions = 0
      return { body: detail.account }
    },
    'DELETE /api/admin/accounts/a1/suspend': () => {
      detail.account = { ...detail.account, suspended_at_ms: undefined, suspended_by: undefined, suspend_note: undefined }
      return { body: detail.account }
    },
    'DELETE /api/admin/accounts/a1/sessions': () => {
      detail.browser_sessions = 0
      return undefined
    },
    'DELETE /api/admin/accounts/a1/devices/*': (c) => {
      const id = c.path.split('/').at(-1)
      detail.devices = detail.devices.filter((d) => d.id !== id)
      return undefined
    },
    'PUT /api/admin/accounts/a1/quota': (c) => {
      detail.quota = quotaFor(c.body as ApiQuotaOverride)
      return { body: detail.quota }
    },
    'DELETE /api/admin/accounts/a1/quota': () => {
      detail.quota = quotaFor({ devices: null, daemons: null, connections: null, daily_pairings: null })
      return { body: detail.quota }
    },
    'DELETE /api/admin/accounts/a1': () => undefined,
    'GET /api/admin/audit': listAudit,
    ...extra,
  })
  render(
    <QueryClientProvider client={new QueryClient({ defaultOptions: { queries: { retry: false } } })}>
      <AdminAccountPage id={opts.id ?? 'a1'} tab={opts.tab} onTabChange={opts.onTabChange} />
    </QueryClientProvider>,
  )
  return api
}

const toasts = () => useUi.getState().toasts.map((t) => `${t.kind}:${t.text}`)
/** 切到一个标签（Radix Tabs 只挂载当前标签的内容）。 */
async function openTab(user: ReturnType<typeof userEvent.setup>, tab: AccountTab) {
  await user.click(await screen.findByTestId(`admin-account-tab-${tab}`))
}

beforeEach(() => {
  navigate.mockReset()
  useUi.setState({ toasts: [] })
  detail = makeDetail()
  audit = [
    { id: 5, ts_ms: NOW + 5000, event: 'quota_changed', account_id: 'a1', detail: { by: 'me', limits: { devices: 50, daemons: null, connections: null, daily_pairings: null } } },
    { id: 4, ts_ms: NOW + 4000, event: 'device_paired', account_id: 'a1', device_id: 'd1aaaaaaaaaa' },
    { id: 3, ts_ms: NOW + 3000, event: 'login_ok', account_id: 'a1', detail: { method: 'github' } },
    { id: 2, ts_ms: NOW + 2000, event: 'login_ok', account_id: 'other' },
    { id: 1, ts_ms: NOW + 1000, event: 'account_created', account_id: 'a1', detail: { method: 'github' } },
  ]
})
afterEach(() => vi.unstubAllGlobals())

describe('AdminAccountPage — what it shows', () => {
  it('the account row, sign-in methods, browser session count, devices and quota', async () => {
    const user = userEvent.setup()
    mount()
    const overview = await screen.findByTestId('admin-account-overview')
    expect(overview).toHaveTextContent('Alice')
    expect(overview).toHaveTextContent('alice@example.com')
    expect(screen.getByTestId('admin-account-id')).toHaveTextContent('a1')
    expect(screen.getByTestId('admin-account-methods')).toHaveTextContent(/GitHub.*Email code/)
    expect(screen.getByTestId('admin-account-sessions')).toHaveTextContent('2 signed-in browsers')
    expect(screen.queryByTestId('admin-account-suspension')).toBeNull()
    expect(screen.getByTestId('admin-account-tab-devices')).toHaveTextContent('Devices (2)')

    await openTab(user, 'devices')
    const laptop = screen.getByTestId('admin-device-d1')
    expect(laptop).toHaveTextContent('laptop')
    expect(laptop).toHaveTextContent('daemon')
    expect(laptop).toHaveTextContent('online')
    expect(screen.getByTestId('admin-device-version-d1')).toHaveTextContent('version 0.4.3')
    // 不在线的设备没有版本
    expect(screen.getByTestId('admin-device-d2')).toHaveTextContent('https://hub.example')
    expect(screen.queryByTestId('admin-device-version-d2')).toBeNull()

    await openTab(user, 'quota')
    expect(screen.getByTestId('admin-quota-devices-usage')).toHaveTextContent('2 of 50')
    expect(screen.getByTestId('admin-quota-devices')).toHaveTextContent('Set for this account')
    expect(screen.getByTestId('admin-quota-daemons-usage')).toHaveTextContent('1 of 3')
    expect(screen.getByTestId('admin-quota-daemons')).toHaveTextContent('Default')
    expect(screen.getByTestId('admin-quota-devices-input')).toHaveValue('50')
    expect(screen.getByTestId('admin-quota-daemons-input')).toHaveValue('')
    expect(screen.getByTestId('admin-quota-daemons-input')).toHaveAttribute('placeholder', 'Default (3)')
  })

  it('a suspended account shows when, by whom and the note', async () => {
    detail = makeDetail({ suspended_at_ms: NOW, suspended_by: 'me', suspend_note: 'spam reports' })
    mount()
    const block = await screen.findByTestId('admin-account-suspension')
    expect(block).toHaveTextContent(/Suspended on .* by you/)
    expect(screen.getByTestId('admin-account-note')).toHaveTextContent('spam reports')
    expect(screen.getByTestId('admin-account-suspended-chip')).toHaveTextContent('Suspended')
    expect(screen.getByTestId('admin-unsuspend')).toBeEnabled()
    expect(screen.queryByTestId('admin-suspend')).toBeNull()
  })

  it('single mode (no quota in the detail): no quota tab, and ?tab=quota falls back to the overview', async () => {
    delete detail.quota
    mount({}, { tab: 'quota', onTabChange: () => {} })
    await screen.findByTestId('admin-account-overview')
    expect(screen.queryByTestId('admin-account-tab-quota')).toBeNull()
    expect(screen.queryByTestId('admin-account-quota')).toBeNull()
  })

  it('the tab comes from the address, and switching reports the new one', async () => {
    const user = userEvent.setup()
    const onTabChange = vi.fn()
    mount({}, { tab: 'devices', onTabChange })
    expect(await screen.findByTestId('admin-device-d1')).toBeInTheDocument()
    expect(screen.queryByTestId('admin-account-overview')).toBeNull()
    await openTab(user, 'activity')
    expect(onTabChange).toHaveBeenCalledWith('activity')
  })

  it('an unknown id: says the account is not there, with a way back', async () => {
    mount({}, { id: 'gone' })
    expect(await screen.findByText('Account not found')).toBeInTheDocument()
    expect(screen.getByRole('link', { name: 'Back to accounts' })).toHaveAttribute('href', '/admin/accounts')
  })

  it('not an administrator: nothing is requested (the admin layout shows “Administrators only”)', async () => {
    const api = mount({}, { isAdmin: false })
    await waitFor(() => expect(api.callsTo('GET /api/me')).toHaveLength(1))
    await new Promise((r) => setTimeout(r, 50))
    expect(api.callsTo('GET /api/admin/accounts/a1')).toHaveLength(0)
  })
})

describe('AdminAccountPage — suspend and unsuspend', () => {
  it('suspending asks first, sends the note, and then shows the suspension', async () => {
    const user = userEvent.setup()
    const api = mount()
    await user.click(await screen.findByTestId('admin-suspend'))
    const dialog = await screen.findByTestId('admin-suspend-dialog')
    expect(dialog).toHaveTextContent('Suspend Alice?')
    expect(dialog).toHaveTextContent(/Devices, pairings and sign-in methods are kept/)
    await user.type(screen.getByTestId('admin-suspend-note'), '  spam reports  ')
    await user.click(screen.getByTestId('admin-suspend-confirm'))
    await waitFor(() => expect(screen.queryByTestId('admin-suspend-dialog')).toBeNull())
    expect(api.callsTo('POST /api/admin/accounts/a1/suspend')[0]!.body).toEqual({ note: 'spam reports' })
    expect(await screen.findByTestId('admin-account-note')).toHaveTextContent('spam reports')
    expect(toasts()).toContain('success:Alice is suspended.')
  })

  it('without a note the body is empty', async () => {
    const user = userEvent.setup()
    const api = mount()
    await user.click(await screen.findByTestId('admin-suspend'))
    await user.click(await screen.findByTestId('admin-suspend-confirm'))
    await waitFor(() => expect(api.callsTo('POST /api/admin/accounts/a1/suspend')).toHaveLength(1))
    expect(api.callsTo('POST /api/admin/accounts/a1/suspend')[0]!.body).toEqual({})
  })

  it('a note over 500 characters cannot be sent', async () => {
    const user = userEvent.setup()
    mount()
    await user.click(await screen.findByTestId('admin-suspend'))
    const note = screen.getByTestId('admin-suspend-note')
    await user.click(note)
    await user.paste('x'.repeat(501))
    expect(screen.getByTestId('admin-suspend-confirm')).toBeDisabled()
    expect(screen.getByTestId('admin-suspend-dialog')).toHaveTextContent('The note can be at most 500 characters.')
  })

  it('unsuspending asks first and clears the suspension', async () => {
    const user = userEvent.setup()
    detail = makeDetail({ suspended_at_ms: NOW, suspended_by: 'someone', suspend_note: null })
    const api = mount()
    expect(await screen.findByTestId('admin-account-suspension')).toHaveTextContent(/by someone/)
    await user.click(screen.getByTestId('admin-unsuspend'))
    expect(await screen.findByTestId('admin-unsuspend-dialog')).toHaveTextContent(/Browsers have to sign in again/)
    await user.click(screen.getByTestId('admin-unsuspend-confirm'))
    await waitFor(() => expect(screen.queryByTestId('admin-account-suspension')).toBeNull())
    expect(api.callsTo('DELETE /api/admin/accounts/a1/suspend')).toHaveLength(1)
    expect(screen.getByTestId('admin-suspend')).toBeInTheDocument()
  })

  it('editing the note of a suspended account sends the new note', async () => {
    const user = userEvent.setup()
    detail = makeDetail({ suspended_at_ms: NOW, suspended_by: 'me', suspend_note: 'old' })
    const api = mount()
    await user.click(await screen.findByTestId('admin-edit-note'))
    const note = screen.getByTestId('admin-suspend-note')
    expect(note).toHaveValue('old')
    await user.clear(note)
    await user.type(note, 'new')
    await user.click(screen.getByTestId('admin-suspend-confirm'))
    await waitFor(() => expect(screen.getByTestId('admin-account-note')).toHaveTextContent('new'))
    expect(api.callsTo('POST /api/admin/accounts/a1/suspend')[0]!.body).toEqual({ note: 'new' })
  })

  it.each([
    ['target_is_admin', 409, /Administrators can’t be suspended/],
    ['cannot_modify_self', 400, /your own account/],
    ['bad_request', 400, /at most 500 characters/],
  ] as const)('the hub refusing (%s) is explained inside the dialog, which stays open', async (code, status, text) => {
    const user = userEvent.setup()
    mount({ 'POST /api/admin/accounts/a1/suspend': () => ({ status, body: errorBody(code) }) })
    await user.click(await screen.findByTestId('admin-suspend'))
    await user.click(await screen.findByTestId('admin-suspend-confirm'))
    expect(await screen.findByTestId('admin-suspend-error')).toHaveTextContent(text)
    expect(screen.getByTestId('admin-suspend-dialog')).toBeInTheDocument()
  })

  it('an administrator cannot be suspended: the button is disabled and says why', async () => {
    detail = makeDetail({ is_admin: true })
    mount()
    const btn = await screen.findByTestId('admin-suspend')
    expect(btn).toBeDisabled()
    expect(btn).toHaveAttribute('title', expect.stringMatching(/Remove the administrator role first/))
    // 不只在悬停提示里：按钮下面有一行字，按钮用 aria-describedby 指向它
    expect(screen.getByTestId('admin-account-disabled-hint')).toHaveTextContent(/Remove the administrator role first/)
    expect(btn).toHaveAccessibleDescription(expect.stringMatching(/Remove the administrator role first/))
  })
})

describe('AdminAccountPage — own account', () => {
  it('suspend, sign out all, delete and device revoke are disabled; quota editing is allowed', async () => {
    const user = userEvent.setup()
    mount({}, { meId: 'a1' })
    await screen.findByTestId('admin-account-overview')
    const check = (ids: string[]) => {
      for (const id of ids) {
        expect(screen.getByTestId(id)).toBeDisabled()
        expect(screen.getByTestId(id)).toHaveAttribute('title', 'You can’t do this to your own account.')
      }
    }
    check(['admin-suspend', 'admin-sessions-revoke', 'admin-account-delete'])
    expect(screen.getByTestId('admin-account-disabled-hint')).toHaveTextContent('You can’t do this to your own account.')
    expect(screen.getByTestId('admin-account-delete')).toHaveAccessibleDescription('You can’t do this to your own account.')
    await openTab(user, 'devices')
    check(['admin-device-revoke-d1', 'admin-device-revoke-d2'])
    await openTab(user, 'quota')
    expect(screen.getByTestId('admin-quota-devices-input')).toBeEnabled()
    expect(screen.getByTestId('admin-quota-reset')).toBeEnabled()
  })
})

describe('AdminAccountPage — browser sessions and devices', () => {
  it('“Sign out all browsers” asks first and then shows no browsers', async () => {
    const user = userEvent.setup()
    const api = mount()
    await user.click(await screen.findByTestId('admin-sessions-revoke'))
    expect(await screen.findByTestId('admin-sessions-dialog')).toHaveTextContent(/Ends all 2 browser sessions/)
    await user.click(screen.getByTestId('admin-sessions-confirm'))
    await waitFor(() => expect(screen.getByTestId('admin-account-sessions')).toHaveTextContent('0 signed-in browsers'))
    expect(api.callsTo('DELETE /api/admin/accounts/a1/sessions')).toHaveLength(1)
    expect(screen.getByTestId('admin-sessions-revoke')).toBeDisabled()
  })

  it('revoking a device asks first, then the device is gone', async () => {
    const user = userEvent.setup()
    const api = mount()
    await openTab(user, 'devices')
    await user.click(await screen.findByTestId('admin-device-revoke-d2'))
    expect(await screen.findByTestId('admin-device-revoke-dialog')).toHaveTextContent('Revoke “Chrome · macOS”?')
    await user.click(screen.getByTestId('admin-device-revoke-confirm'))
    await waitFor(() => expect(screen.queryByTestId('admin-device-d2')).toBeNull())
    expect(api.callsTo('DELETE /api/admin/accounts/a1/devices/d2')).toHaveLength(1)
    expect(screen.getByTestId('admin-device-d1')).toBeInTheDocument()
  })

  it('a device that is no longer on the account (404) is explained in the dialog', async () => {
    const user = userEvent.setup()
    mount({ 'DELETE /api/admin/accounts/a1/devices/*': () => ({ status: 404, body: errorBody('not_found') }) })
    await openTab(user, 'devices')
    await user.click(await screen.findByTestId('admin-device-revoke-d1'))
    await user.click(await screen.findByTestId('admin-device-revoke-confirm'))
    expect(await screen.findByTestId('admin-device-revoke-error')).toHaveTextContent('That device is no longer on this account.')
  })
})

describe('AdminAccountPage — quota', () => {
  it('saving sends all four limits, empty ones as null, and shows the new effective limits', async () => {
    const user = userEvent.setup()
    const api = mount()
    await openTab(user, 'quota')
    const devices = await screen.findByTestId('admin-quota-devices-input')
    expect(screen.getByTestId('admin-quota-save')).toBeDisabled() // 没改过
    await user.clear(devices)
    await user.type(screen.getByTestId('admin-quota-connections-input'), '25')
    await user.click(screen.getByTestId('admin-quota-save'))
    await waitFor(() => expect(api.callsTo('PUT /api/admin/accounts/a1/quota')).toHaveLength(1))
    expect(api.callsTo('PUT /api/admin/accounts/a1/quota')[0]!.body).toEqual({ devices: null, daemons: null, connections: 25, daily_pairings: null })
    await waitFor(() => expect(screen.getByTestId('admin-quota-connections-usage')).toHaveTextContent('1 of 25'))
    expect(screen.getByTestId('admin-quota-devices-usage')).toHaveTextContent('2 of 10')
    expect(screen.getByTestId('admin-quota-devices')).toHaveTextContent('Default')
    expect(screen.getByTestId('admin-quota-connections')).toHaveTextContent('Set for this account')
    expect(toasts()).toContain('success:The limits were saved.')
  })

  it.each(['0', '10001', '2.5', 'many'])('“%s” is not a valid limit: the field says so and Save is disabled', async (bad) => {
    const user = userEvent.setup()
    const api = mount()
    await openTab(user, 'quota')
    await user.type(await screen.findByTestId('admin-quota-daemons-input'), bad)
    expect(screen.getByTestId('admin-quota-daemons')).toHaveTextContent('Enter a whole number from 1 to 10000')
    expect(screen.getByTestId('admin-quota-daemons-input')).toHaveAttribute('aria-invalid', 'true')
    expect(screen.getByTestId('admin-quota-save')).toBeDisabled()
    expect(api.callsTo('PUT /api/admin/accounts/a1/quota')).toHaveLength(0)
  })

  it('“Reset all to defaults” sends DELETE and empties the fields; with nothing set it is disabled', async () => {
    const user = userEvent.setup()
    const api = mount()
    await openTab(user, 'quota')
    await user.click(await screen.findByTestId('admin-quota-reset'))
    await waitFor(() => expect(screen.getByTestId('admin-quota-devices-input')).toHaveValue(''))
    expect(api.callsTo('DELETE /api/admin/accounts/a1/quota')).toHaveLength(1)
    expect(screen.getByTestId('admin-quota-devices-usage')).toHaveTextContent('2 of 10')
    expect(screen.getByTestId('admin-quota-reset')).toBeDisabled()
  })

  it('the hub refusing the limits is shown under the form', async () => {
    const user = userEvent.setup()
    mount({ 'PUT /api/admin/accounts/a1/quota': () => ({ status: 400, body: errorBody('bad_request') }) })
    await openTab(user, 'quota')
    await user.type(await screen.findByTestId('admin-quota-daemons-input'), '5')
    await user.click(screen.getByTestId('admin-quota-save'))
    expect(await screen.findByTestId('admin-quota-error')).toHaveTextContent(/whole number from 1 to 10000/)
  })
})

describe('AdminAccountPage — delete', () => {
  it('deleting asks first and goes back to the list', async () => {
    const user = userEvent.setup()
    const api = mount()
    await user.click(await screen.findByTestId('admin-account-delete'))
    expect(await screen.findByTestId('admin-delete-dialog')).toHaveTextContent('Delete Alice?')
    await user.click(screen.getByTestId('admin-delete-confirm'))
    await waitFor(() => expect(navigate).toHaveBeenCalledWith({ to: '/admin/accounts' }))
    expect(api.callsTo('DELETE /api/admin/accounts/a1')).toHaveLength(1)
    expect(toasts()).toContain('success:Alice was deleted.')
  })
})

describe('AdminAccountPage — activity', () => {
  it('lists this account’s audit, newest first, and loads more with the cursor', async () => {
    const user = userEvent.setup()
    const api = mount()
    await openTab(user, 'activity')
    const list = await screen.findByTestId('admin-audit-list')
    expect(within(list).getAllByRole('listitem').map((li) => li.getAttribute('data-event'))).toEqual(['quota_changed', 'device_paired'])
    expect(screen.getByTestId('admin-audit-5')).toHaveTextContent(/Quota changed.*by you.*Devices 50, Nodes Default/)
    expect(screen.getByTestId('admin-audit-4')).toHaveTextContent('device d1aaaaaa')
    expect(api.callsTo('GET /api/admin/audit')[0]!.path).toBe('/api/admin/audit?account=a1&limit=50')
    await user.click(screen.getByTestId('admin-audit-more'))
    await waitFor(() => expect(within(screen.getByTestId('admin-audit-list')).getAllByRole('listitem')).toHaveLength(4))
    expect(api.callsTo('GET /api/admin/audit')[1]!.path).toBe('/api/admin/audit?account=a1&limit=50&cursor=2')
    expect(screen.getByTestId('admin-audit-1')).toHaveTextContent(/Account created.*github/)
    expect(screen.queryByTestId('admin-audit-more')).toBeNull()
  })

  it('suspending adds to the activity (the list is fetched again)', async () => {
    const user = userEvent.setup()
    const api = mount()
    await openTab(user, 'activity')
    await screen.findByTestId('admin-audit-list')
    await openTab(user, 'overview')
    await user.click(await screen.findByTestId('admin-suspend'))
    await user.click(await screen.findByTestId('admin-suspend-confirm'))
    await waitFor(() => expect(screen.queryByTestId('admin-suspend-dialog')).toBeNull())
    await openTab(user, 'activity')
    await waitFor(() => expect(api.callsTo('GET /api/admin/audit').length).toBeGreaterThan(1))
  })

  it('links to the global audit log filtered to this account', async () => {
    const user = userEvent.setup()
    mount()
    await openTab(user, 'activity')
    expect(await screen.findByTestId('admin-account-audit-all')).toHaveAttribute('href', '/admin/audit?account=a1')
  })
})
