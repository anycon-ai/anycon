import { act, render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { waitForOption } from '@/test/select'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { FakeRpc, rpcError } from '@/test/fakeRpc'
import { mirroredAgent } from '@/test/fakeMirrorDaemon'
import { mockRouter } from '@/test/routerMock'
import { setRpc } from '@/transport/instance'
import { useEnroll } from '@/stores/enroll'
import { useNodes } from '@/stores/nodes'
import { DevicesTab } from './DevicesTab'

// 配额用完的说明里有一个去「配额」页的链接（`Link`）
vi.mock('@tanstack/react-router', async (orig) => mockRouter(await orig<object>(), vi.fn(), {}))

const NODE = 'n'.repeat(32)
let rpc: FakeRpc
let pairParams: unknown[]

beforeEach(() => {
  rpc = new FakeRpc()
  pairParams = []
  rpc.handlers['node.devices'] = () => ({ devices: [] })
  rpc.handlers['node.pair_begin'] = (p) => {
    pairParams.push(p)
    const long = (p as { long?: boolean }).long
    const code = long ? 'ABCD-2345-WXYZ-6789' : 'ABCD-2345'
    return { code, expires_at_ms: Date.now() + 300_000, link: `https://hub.example/pair#code=${code}` }
  }
  setRpc(rpc)
  useNodes.getState().hydrate([{ node_id: NODE, name: 'mac', public_key: new Uint8Array(32), paired_at: 1, last_seen: 1 }])
  useNodes.getState().setConn(NODE, 'ready')
})
afterEach(() => setRpc(null))

describe('DevicesTab — add device', () => {
  it('asks for a 16-character code by default (QR / link need no typing), and the toggle switches to a short 8-character one', async () => {
    const user = userEvent.setup()
    render(<DevicesTab nodeId={NODE} />)
    await user.click(screen.getByTestId('device-add'))
    await waitFor(() => expect(screen.getByTestId('pair-begin-code')).toHaveTextContent('ABCD-2345-WXYZ-6789'))
    expect(pairParams).toEqual([{ long: true }])
    // 链接里带的是同一个长码（fragment）
    expect(screen.getByTestId('pair-begin-dialog')).toHaveTextContent('#code=ABCD-2345-WXYZ-6789')

    await user.click(screen.getByRole('switch', { name: /Long code|长码/ }))
    await waitFor(() => expect(screen.getByTestId('pair-begin-code')).toHaveTextContent(/^ABCD-2345$/))
    expect(pairParams).toEqual([{ long: true }, { long: false }])

    await user.click(screen.getByRole('switch', { name: /Long code|长码/ }))
    await waitFor(() => expect(screen.getByTestId('pair-begin-code')).toHaveTextContent('ABCD-2345-WXYZ-6789'))
    expect(pairParams).toHaveLength(3)
  })
})

describe('DevicesTab — the hub refuses node.pair_begin', () => {
  it('quota: the dialog stays open, says the daily pairing attempts are used up (no "remove devices" advice) and links to Settings → Quota', async () => {
    rpc.handlers['node.pair_begin'] = () => {
      throw rpcError('busy', undefined, 'quota')
    }
    const user = userEvent.setup()
    render(<DevicesTab nodeId={NODE} />)
    await user.click(screen.getByTestId('device-add'))
    const note = await screen.findByTestId('pair-begin-refused')
    expect(note).toHaveAttribute('role', 'alert')
    // 登记时的 quota 只可能是每日配对次数：名额随 24 小时滚动窗口回来，不是去移除设备
    expect(note).toHaveTextContent(/pairing attempts/)
    expect(note).toHaveTextContent(/24 hours/)
    expect(note).not.toHaveTextContent(/remove devices|Remove devices|Account settings → Devices/)
    expect(note).not.toHaveTextContent(/busy with a turn/)
    expect(screen.getByTestId('quota-link')).toHaveAttribute('href', '/settings/quota')
    expect(screen.getByTestId('pair-begin-dialog')).toBeInTheDocument()
    expect(screen.queryByTestId('pair-begin-code')).toBeNull()
  })

  it('forbidden: the dialog stays open with a clear line, no quota link', async () => {
    rpc.handlers['node.pair_begin'] = () => {
      throw rpcError('forbidden', undefined, 'forbidden')
    }
    const user = userEvent.setup()
    render(<DevicesTab nodeId={NODE} />)
    await user.click(screen.getByTestId('device-add'))
    const note = await screen.findByTestId('pair-begin-refused')
    expect(note).toHaveTextContent(/did not allow this node to start a pairing/)
    expect(note).not.toHaveTextContent(/The node does not allow this/)
    expect(screen.queryByTestId('quota-link')).toBeNull()
    expect(screen.getByTestId('pair-begin-dialog')).toBeInTheDocument()
  })

  it('a forbidden without the hub-refusal reason (any other forbidden) is still the generic toast', async () => {
    rpc.handlers['node.pair_begin'] = () => {
      throw rpcError('forbidden')
    }
    const user = userEvent.setup()
    render(<DevicesTab nodeId={NODE} />)
    await user.click(screen.getByTestId('device-add'))
    await waitFor(() => expect(screen.queryByTestId('pair-begin-dialog')).toBeNull())
    expect(screen.queryByTestId('pair-begin-refused')).toBeNull()
  })

  it('rate_limited: says to wait, with no quota link; opening the dialog again tries again', async () => {
    let refuse = true
    rpc.handlers['node.pair_begin'] = () => {
      if (refuse) throw rpcError('busy', undefined, 'rate_limited')
      return { code: 'ABCD-2345-WXYZ-6789', expires_at_ms: Date.now() + 300_000, link: 'https://hub.example/pair#code=ABCD-2345-WXYZ-6789' }
    }
    const user = userEvent.setup()
    render(<DevicesTab nodeId={NODE} />)
    await user.click(screen.getByTestId('device-add'))
    expect(await screen.findByTestId('pair-begin-refused')).toHaveTextContent(/Too many attempts/)
    expect(screen.queryByTestId('quota-link')).toBeNull()
    // 关掉重开：旧的拒绝说明不留着，重新请求
    refuse = false
    await user.keyboard('{Escape}')
    await user.click(screen.getByTestId('device-add'))
    await waitFor(() => expect(screen.getByTestId('pair-begin-code')).toHaveTextContent('ABCD-2345-WXYZ-6789'))
    expect(screen.queryByTestId('pair-begin-refused')).toBeNull()
  })

  it('other errors (here: the node cannot reach the hub) still close the dialog and show a toast', async () => {
    rpc.handlers['node.pair_begin'] = () => {
      throw rpcError('unsupported')
    }
    const user = userEvent.setup()
    render(<DevicesTab nodeId={NODE} />)
    await user.click(screen.getByTestId('device-add'))
    await waitFor(() => expect(screen.queryByTestId('pair-begin-dialog')).toBeNull())
    expect(screen.queryByTestId('pair-begin-refused')).toBeNull()
  })
})

describe('DevicesTab — access code page (ADR-36)', () => {
  let enrollCodes: number
  beforeEach(() => {
    enrollCodes = 0
    rpc.handlers['node.enroll_code'] = () => {
      enrollCodes += 1
      return { code: enrollCodes === 1 ? '482913' : '777000', expires_at_ms: Date.now() + 299_000 }
    }
  })

  it('only makes a code when the "Access code" page is picked, shows it big with a 5-minute countdown and how to use it', async () => {
    const user = userEvent.setup()
    render(<DevicesTab nodeId={NODE} />)
    await user.click(screen.getByTestId('device-add'))
    await waitFor(() => expect(screen.getByTestId('pair-begin-code')).toBeInTheDocument())
    expect(enrollCodes).toBe(0) // 新的码会顶掉旧的：不点进来就不生成
    await user.click(screen.getByTestId('add-page-code'))
    expect(await screen.findByTestId('enroll-code')).toHaveTextContent('482 913')
    expect(screen.getByTestId('enroll-code-countdown')).toHaveTextContent(/4:5\d|5:00/)
    expect(screen.getByTestId('enroll-code-page')).toHaveTextContent(/I have an access code|我有接入码/)
    expect(rpc.calls.filter((c) => c.method === 'node.enroll_code')[0]!.params).toEqual({})
  })

  it('switching between the pages does not make a new code; "make a new code" does (the old one is replaced)', async () => {
    const user = userEvent.setup()
    render(<DevicesTab nodeId={NODE} />)
    await user.click(screen.getByTestId('device-add'))
    await user.click(await screen.findByTestId('add-page-code'))
    await screen.findByTestId('enroll-code')
    await user.click(screen.getByTestId('add-page-pair'))
    await user.click(screen.getByTestId('add-page-code'))
    expect(screen.getByTestId('enroll-code')).toHaveTextContent('482 913')
    expect(enrollCodes).toBe(1)
    await user.click(screen.getByTestId('enroll-code-regenerate'))
    await waitFor(() => expect(screen.getByTestId('enroll-code')).toHaveTextContent('777 000'))
    expect(enrollCodes).toBe(2)
  })

  it('the short-code page still works next to it (pair_begin is called when the dialog opens)', async () => {
    const user = userEvent.setup()
    render(<DevicesTab nodeId={NODE} />)
    await user.click(screen.getByTestId('device-add'))
    await waitFor(() => expect(pairParams).toEqual([{ long: true }]))
  })

  it('says so when approving new devices is turned off on the node (forbidden)', async () => {
    rpc.handlers['node.enroll_code'] = () => {
      throw rpcError('forbidden')
    }
    const user = userEvent.setup()
    render(<DevicesTab nodeId={NODE} />)
    await user.click(screen.getByTestId('device-add'))
    await user.click(await screen.findByTestId('add-page-code'))
    expect(await screen.findByTestId('enroll-code-error')).toHaveTextContent(/turned off|关闭了批准接入/)
  })

  it('an expired code is replaced by "expired" and can be regenerated', async () => {
    rpc.handlers['node.enroll_code'] = () => ({ code: '482913', expires_at_ms: Date.now() + 1_200 })
    const user = userEvent.setup()
    render(<DevicesTab nodeId={NODE} />)
    await user.click(screen.getByTestId('device-add'))
    await user.click(await screen.findByTestId('add-page-code'))
    await screen.findByTestId('enroll-code')
    await waitFor(() => expect(screen.getByTestId('enroll-code-expired')).toBeInTheDocument(), { timeout: 4000 })
    expect(screen.getByTestId('enroll-code-regenerate')).toBeEnabled()
  })

  it('"Scan to approve" is only offered when there is a camera, and opens the scanner', async () => {
    const user = userEvent.setup()
    const { unmount } = render(<DevicesTab nodeId={NODE} />)
    expect(screen.queryByTestId('device-scan-approve')).toBeNull() // jsdom: 没有 mediaDevices
    unmount()
    Object.defineProperty(navigator, 'mediaDevices', { configurable: true, value: { getUserMedia: () => {}, enumerateDevices: async () => [{ kind: 'videoinput' }] } })
    try {
      render(<DevicesTab nodeId={NODE} />)
      await user.click(await screen.findByTestId('device-scan-approve'))
      expect(useEnroll.getState().scannerOpen).toBe(true)
      act(() => useEnroll.getState().closeScanner())
    } finally {
      delete (navigator as { mediaDevices?: unknown }).mediaDevices
    }
  })
})

describe('DevicesTab — twin devices', () => {
  const TWIN = 'w'.repeat(32)
  const dev = (over: Record<string, unknown>) => ({ device_id: 'd1', name: 'x', kind: 'web', fingerprint: 'ff', online: true, paired_at_ms: 1, ...over })
  let sets: Array<Record<string, unknown>>
  beforeEach(() => {
    sets = []
    rpc.handlers['node.devices'] = () => ({ devices: [dev({ device_id: 'b1', name: 'my browser' }), dev({ device_id: TWIN, name: 'alpha’s twin', kind: 'twin' })] })
    rpc.handlers['twin.get'] = (p) => {
      expect((p as { requester?: string }).requester).toBe(TWIN)
      return { enabled: true, configured: false, state: 'not_configured', scope: { paused: false, projects: [], max_sessions: 1, daily_dispatches: 0 }, today: { dispatches: 1, judge_calls: 0 }, working: [], waiting: [] }
    }
    rpc.handlers['twin.set'] = (p) => {
      sets.push(p as Record<string, unknown>)
      const q = p as { projects?: string[]; paused?: boolean; max_sessions?: number; daily_dispatches?: number }
      return { enabled: true, configured: !!q.projects?.length, state: 'idle', scope: { paused: q.paused ?? false, projects: q.projects ?? [], max_sessions: q.max_sessions ?? 1, daily_dispatches: q.daily_dispatches ?? 0 }, today: { dispatches: 1, judge_calls: 0 }, working: [], waiting: [] }
    }
    rpc.handlers['node.get_config'] = () => ({ items: [{ key: 'sessions.max_concurrent', value: 4 }] })
    useNodes.getState().setProjects(NODE, '/w', [
      { name: 'web', path: '/w/web', modified_at_ms: 1, active_sessions: 0 },
      { name: 'api', path: '/w/api', modified_at_ms: 1, active_sessions: 0 },
    ])
  })
  it('shows a Scope button only on twin devices, labelled as a twin', async () => {
    render(<DevicesTab nodeId={NODE} />)
    await screen.findByText('alpha’s twin')
    expect(screen.getAllByTestId('device-twin-scope')).toHaveLength(1)
    expect(screen.getByText('twin')).toBeInTheDocument()
  })
  it('explains why Twin cannot use a mirror agent even when the agent is offline', async () => {
    useNodes.getState().patch(NODE, { agents: [mirroredAgent({ status: 'disabled', issue: { code: 'host_offline', message: 'Source offline' } })] })
    render(<DevicesTab nodeId={NODE} />)
    await userEvent.click(await screen.findByTestId('device-twin-scope'))
    expect((await waitForOption(userEvent, await screen.findByRole('combobox', { name: /^Agent/ }), /Codex · Builder.*Mirror agents are unavailable for automatic dispatch by Twin/)).disabled).toBe(true)
  })
  it('opens the scope of that connection with nothing opened by default, and saves it with the device id as requester', async () => {
    const user = userEvent.setup()
    render(<DevicesTab nodeId={NODE} />)
    await user.click(await screen.findByTestId('device-twin-scope'))
    const dialog = await screen.findByTestId('twin-scope-dialog')
    expect(await within(dialog).findByText(/Nothing is open: that Twin cannot add to-dos/)).toBeInTheDocument()
    expect(dialog).toHaveTextContent('Projects opened here are the only ones that node’s Twin can add to-dos in and have agents work on.')
    expect(within(dialog).getByRole('checkbox', { name: 'web' })).not.toBeChecked()
    expect(within(dialog).getByRole('checkbox', { name: 'api' })).not.toBeChecked()
    await user.click(within(dialog).getByRole('checkbox', { name: 'api' }))
    await waitFor(() => expect(within(dialog).getByRole('button', { name: 'Save scope' })).toBeEnabled())
    await user.click(within(dialog).getByRole('button', { name: 'Save scope' }))
    await waitFor(() => expect(sets).toHaveLength(1))
    expect(sets[0]).toMatchObject({ requester: TWIN, projects: ['api'] })
    // 本机 Twin 的 requester 缺省，这里一定带着设备 id
    await waitFor(() => expect(within(dialog).getByRole('checkbox', { name: 'api' })).toBeChecked())
  })
  it('pauses and resumes the connection through the same requester', async () => {
    const user = userEvent.setup()
    render(<DevicesTab nodeId={NODE} />)
    await user.click(await screen.findByTestId('device-twin-scope'))
    await user.click(await screen.findByTestId('twin-scope-pause'))
    await waitFor(() => expect(sets).toEqual([{ paused: true, requester: TWIN }]))
    expect(await screen.findByTestId('twin-scope-pause')).toHaveTextContent('Resume this connection')
  })
  it('revoking a twin device works like any other device', async () => {
    const user = userEvent.setup()
    rpc.handlers['node.revoke_device'] = () => ({})
    render(<DevicesTab nodeId={NODE} />)
    await screen.findByText('alpha’s twin')
    const row = screen.getByText('alpha’s twin').closest('li')!
    await user.click(within(row).getByRole('button', { name: 'Revoke' }))
    expect(await screen.findByTestId('device-revoke-confirm')).toBeInTheDocument()
  })
})
