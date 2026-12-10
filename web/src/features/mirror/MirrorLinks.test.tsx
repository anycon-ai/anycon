import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { ErrorCode, NodeInfo } from '@/protocol'
import { handleNotification } from '@/features/sync/notifications'
import { useNodes } from '@/stores/nodes'
import { nodeEntry, nodeInfo } from '@/test/factories'
import { FakeMirrorDaemon, MIRROR_CODE, MIRROR_DEVICE, MIRROR_HOST, MIRROR_PROJECT, mirrorInfo, mirrorLink, mirrorStatus } from '@/test/fakeMirrorDaemon'
import { FakeRpc, rpcError } from '@/test/fakeRpc'
import { mockRouter } from '@/test/routerMock'
import { setRpc } from '@/transport/instance'
import { RpcCallError } from '@/transport/rpcClient'
import { MirrorLinks } from './MirrorLinks'

vi.mock('@tanstack/react-router', async (orig) => mockRouter(await orig<object>(), vi.fn()))

let rpc: FakeRpc
let daemon: FakeMirrorDaemon
const renderLinks = () => render(<MirrorLinks node={useNodes.getState().byId[MIRROR_PROJECT]!} />)

beforeEach(() => {
  rpc = new FakeRpc()
  daemon = new FakeMirrorDaemon(rpc)
  setRpc(rpc)
  useNodes.setState({
    byId: {
      [MIRROR_HOST]: nodeEntry({ id: MIRROR_HOST, name: 'Builder', info: mirrorInfo() }),
      [MIRROR_PROJECT]: nodeEntry({ id: MIRROR_PROJECT, name: 'Project node', info: mirrorInfo() }),
    },
    order: [MIRROR_PROJECT, MIRROR_HOST],
    loaded: true,
  })
})
afterEach(() => {
  setRpc(null)
  vi.restoreAllMocks()
})

const linkCalls = () => rpc.calls.filter((call) => call.method !== 'mirror.links')
const codeCall = { method: 'node.mirror_link_code', nodeId: MIRROR_HOST, params: {} }
const linkCall = (code: string, confirm?: string) => ({
  method: 'mirror.link', nodeId: MIRROR_PROJECT, params: { code, node_id: MIRROR_HOST, ...(confirm === undefined ? {} : { confirm }) },
})

async function pickBuilder(): Promise<HTMLElement> {
  renderLinks()
  await screen.findByText(/No mirror connections yet/)
  fireEvent.click(screen.getByRole('button', { name: 'Add' }))
  fireEvent.click(screen.getByRole('radio', { name: 'Builder' }))
  return screen.getByRole('button', { name: 'Connect' })
}

async function chooseBuilder(): Promise<void> {
  fireEvent.click(await pickBuilder())
}

function submitPassword(password: string) {
  fireEvent.change(screen.getByTestId('owner-password'), { target: { value: password } })
  fireEvent.click(screen.getByTestId('owner-submit'))
}

describe('Mirror links', () => {
  it('shows last known sharing, availability, pause and missing status, and reloads when mirror.changed arrives', async () => {
    const agents = [
      { id: 'mock', label: 'Open agent', allow_custom_model: false, models: [], status: 'ready' as const },
      { id: 'bad', label: 'Unavailable agent', allow_custom_model: false, models: [], status: 'error' as const, issue: { code: 'failed', message: 'Authentication expired' } },
    ]
    daemon.links = [
      mirrorLink({ status: mirrorStatus({ agents }) }),
      mirrorLink({ node_id: 'cold', name: 'Cold', online: false, status: null }),
      mirrorLink({ node_id: 'paused', name: 'Paused', status: mirrorStatus({ paused: true }) }),
    ]
    renderLinks()
    const [open, cold, paused] = await screen.findAllByTestId('mirror-link')
    expect(open).toHaveTextContent('online')
    expect(open).toHaveTextContent('Open agent')
    expect(open).toHaveTextContent('Authentication expired')
    expect(cold).toHaveTextContent('offline')
    expect(cold).toHaveTextContent('The sharing status is unavailable.')
    expect(paused).toHaveTextContent('paused the connection')
    expect(paused).toHaveTextContent('has not shared any agents yet')
    daemon.links = [mirrorLink({ status: mirrorStatus({ enabled: false, agents }) })]
    act(() => handleNotification(MIRROR_PROJECT, 'mirror.changed', {}))
    await waitFor(() => expect(screen.getAllByTestId('mirror-link')).toHaveLength(1))
    expect(screen.getByTestId('mirror-link')).toHaveTextContent(/turned off sharing its agents/)
    expect(rpc.methods()).toEqual(['mirror.links', 'mirror.links'])
  })

  it('offers Limits instead of Add while the switch is off', async () => {
    useNodes.getState().patch(MIRROR_PROJECT, { info: mirrorInfo({ mirror_target: false }) })
    renderLinks()
    expect(await screen.findByText(/turned off using agents/)).toBeInTheDocument()
    expect(screen.queryByRole('button', { name: 'Add' })).toBeNull()
    expect(screen.getByRole('link', { name: 'Open Limits to turn it on' })).toHaveAttribute('href', '/n/bbbbbbbb/settings?tab=limits')
  })

  it('explains that a revoked link must be set up again even when it is offline', async () => {
    daemon.links = [mirrorLink({ online: false, status: mirrorStatus({ agents: [
      { id: 'mock', label: 'Open agent', allow_custom_model: false, models: [], status: 'error', issue: { code: 'link_revoked', message: 'Mirror device was revoked' } },
    ] }) })]
    renderLinks()
    const link = await screen.findByTestId('mirror-link')
    expect(link).toHaveTextContent('The node hosting this agent revoked or no longer accepts this node’s mirror connection. Set up the connection again.')
    expect(link).not.toHaveTextContent('The node hosting this agent is offline.')
  })

  it('lists eligible nodes and gives a reason for every disabled candidate', async () => {
    const addNode = (id: string, name: string, info: NodeInfo, offline = false) => useNodes.setState((s) => ({
      order: [...s.order, id],
      byId: { ...s.byId, [id]: nodeEntry({ id, name, info, conn: offline ? 'peer_offline' : 'ready' }) },
    }))
    addNode('old', 'Old', nodeInfo())
    addNode('off', 'Sharing off', mirrorInfo({ mirror_source: false }))
    addNode('sleep', 'Sleeping', mirrorInfo(), true)
    addNode('linked', 'Linked', mirrorInfo())
    daemon.links = [mirrorLink({ node_id: 'linked', name: 'Linked' })]
    renderLinks()
    await screen.findByTestId('mirror-link')
    await userEvent.click(screen.getByRole('button', { name: 'Add' }))
    const dialog = screen.getByRole('dialog')
    expect(within(dialog).getByRole('radio', { name: 'Builder' })).toBeEnabled()
    for (const name of [/Old.*Update/, /Sharing off.*turned off/, /Sleeping.*offline/, /Linked.*Already connected/]) {
      expect(within(dialog).getByRole('radio', { name })).toBeDisabled()
    }
    expect(within(dialog).queryByRole('radio', { name: 'Project node' })).toBeNull()
  })

  it('fetches a fresh secret code on each password attempt and links to the new device scope', async () => {
    const warn = vi.spyOn(console, 'warn')
    const log = vi.spyOn(console, 'log')
    const error = vi.spyOn(console, 'error')
    const wrongCode = 'MPQR-3197-TXNW-2684'
    const rightCode = 'YXNM-4628-WQPD-1793'
    const expectCodePrivate = (code: string) => {
      expect(document.body.innerHTML).not.toContain(code)
      expect(JSON.stringify([warn.mock.calls, log.mock.calls, error.mock.calls, localStorage, sessionStorage])).not.toContain(code)
    }
    daemon.password = 'project-password'
    await chooseBuilder()
    const dialog = await screen.findByTestId('owner-dialog')
    expect(dialog).toHaveTextContent('password for the node with the projects')
    expectCodePrivate(MIRROR_CODE)
    daemon.code = wrongCode
    submitPassword('wrong')
    expect(await screen.findByText('That is not the node password.')).toBeInTheDocument()
    expectCodePrivate(wrongCode)
    daemon.code = rightCode
    submitPassword(daemon.password)
    expect(await screen.findByText('Connected to Builder.')).toBeInTheDocument()
    expect(screen.getByRole('link', { name: 'Set scope' })).toHaveAttribute('href', `/n/aaaaaaaa/settings?tab=devices&mirrorDevice=${MIRROR_DEVICE}`)
    expect(linkCalls()).toEqual([
      codeCall, linkCall(MIRROR_CODE),
      codeCall, linkCall(wrongCode, 'wrong'),
      codeCall, linkCall(rightCode, daemon.password),
    ])
    for (const code of [MIRROR_CODE, wrongCode, rightCode]) expectCodePrivate(code)
  })

  it('fetches a fresh code after cancelling owner confirmation and choosing Connect again', async () => {
    daemon.password = 'project-password'
    await chooseBuilder()
    const owner = await screen.findByTestId('owner-dialog')
    fireEvent.click(within(owner).getByRole('button', { name: 'Cancel' }))
    daemon.code = 'MPQR-3197-TXNW-2684'
    fireEvent.click(await screen.findByRole('button', { name: 'Connect' }))
    expect(await screen.findByTestId('owner-dialog')).toBeInTheDocument()
    expect(linkCalls()).toEqual([codeCall, linkCall(MIRROR_CODE), codeCall, linkCall(daemon.code)])
  })

  it.each(['code', 'link'] as const)('returns to Add with a %s failure from a password retry', async (step) => {
    daemon.password = 'project-password'
    await chooseBuilder()
    await screen.findByTestId('owner-dialog')
    submitPassword('wrong')
    await screen.findByText('That is not the node password.')
    if (step === 'code') daemon.codeError = rpcError('forbidden', undefined, 'source_off')
    else daemon.linkError = rpcError('unsupported', undefined, 'offline')
    submitPassword(daemon.password)
    expect(await screen.findByRole('alert')).toHaveTextContent(step === 'code' ? /turned off sharing its agents/ : /both nodes are connected to the same hub/)
    expect(screen.queryByTestId('owner-dialog')).toBeNull()
    expect(screen.getByRole('button', { name: 'Connect' })).toBeEnabled()
    expect(linkCalls().slice(4)).toEqual(step === 'code' ? [codeCall] : [codeCall, linkCall(daemon.code, daemon.password)])
  })

  it('sends a single pair of requests when Connect is clicked twice', async () => {
    const connect = await pickBuilder()
    act(() => {
      fireEvent.click(connect)
      fireEvent.click(connect)
    })
    await screen.findByText('Connected to Builder.')
    expect(linkCalls()).toEqual([codeCall, linkCall(MIRROR_CODE)])
  })

  it('explains when mirror.changed makes the selected node unavailable during confirmation', async () => {
    daemon.password = 'project-password'
    await chooseBuilder()
    await screen.findByTestId('owner-dialog')
    daemon.links = [mirrorLink()]
    act(() => handleNotification(MIRROR_PROJECT, 'mirror.changed', {}))
    await screen.findByTestId('mirror-link')
    submitPassword(daemon.password)
    expect(await screen.findByRole('alert')).toHaveTextContent('Already connected')
    expect(screen.queryByTestId('owner-dialog')).toBeNull()
    expect(screen.getByRole('radio', { name: /Builder.*Already connected/ })).toBeDisabled()
    expect(linkCalls()).toEqual([codeCall, linkCall(MIRROR_CODE)])
  })

  it('explains that sharing must be set on the node with agents if this device is no longer paired with it', async () => {
    await chooseBuilder()
    await screen.findByText('Connected to Builder.')
    act(() => useNodes.setState((s) => ({ order: [MIRROR_PROJECT], byId: { [MIRROR_PROJECT]: s.byId[MIRROR_PROJECT]! } })))
    expect(screen.getByText(/Open Devices on Builder and set the scope/)).toBeInTheDocument()
    expect(screen.queryByRole('link', { name: 'Set scope' })).toBeNull()
  })

  it.each([
    ['link', 'node_mismatch', 'invalid', /not the one you chose/],
    ['link', 'not_found', 'not_found', /must be on the same hub/],
    ['link', 'timeout', 'busy', /did not accept the connection in time/],
    ['link', 'forbidden', 'forbidden', /refused this mirror connection/],
    ['link', 'no_hub', 'unsupported', /no hub configured/],
    ['link', 'offline', 'unsupported', /both nodes are connected to the same hub/],
    ['link', 'peer_gone', 'forbidden', /both nodes are connected to the same hub/],
    ['link', 'hub_changed', 'unsupported', /made on another hub/],
    ['link', 'hub_unsupported', 'unsupported', /does not support Mirror/],
    ['link', 'hub_rate_limited', 'busy', /temporarily limiting new connections/],
    ['link', 'quota', 'forbidden', /account has reached a limit/],
    ['link', 'rate_limited', 'forbidden', /not opening another pairing right now/],
    ['link', 'key_mismatch', 'internal', /key has changed/],
    ['link', 'pair_failed', 'forbidden', /verify the pairing confirmation/],
    ['link', 'protocol_mismatch', 'internal', /incompatible protocol versions/],
    ['link', 'suspended', 'internal', /account has been suspended/],
    ['link', 'shutting_down', 'unsupported', /project node is shutting down/],
    ['link', 'not_paired', 'internal', /does not recognize this node’s mirror device/],
    ['link', 'node_id', 'invalid', /Choose a node/],
    ['link', 'target_off', 'forbidden', /turned off using agents/],
    ['link', 'unrecognized', 'forbidden', /Could not connect the two nodes/],
    ['code', 'unrecognized', 'internal', /Could not start pairing on the node with agents/],
    ['code', 'timeout', 'internal', /^Could not start pairing on the node with agents\. Something went wrong on the node\.$/],
    ['code', 'not_found', 'internal', /^Could not start pairing on the node with agents\. Something went wrong on the node\.$/],
    ['code', 'source_off', 'forbidden', /turned off sharing its agents/],
    ['code', 'not_paired', 'invalid', /^The node with agents is not connected to the hub as a paired device\. Pair it with your account and try again\.$/],
    ['code', undefined, 'unsupported', /not connected to a hub/],
  ] as const satisfies ReadonlyArray<readonly ['link' | 'code', string | undefined, ErrorCode, RegExp]>)('explains %s %s', async (step, reason, code, message) => {
    daemon[step === 'code' ? 'codeError' : 'linkError'] = rpcError(code, undefined, reason)
    await chooseBuilder()
    expect(await screen.findByRole('alert')).toHaveTextContent(message)
    expect(rpc.methods().includes('mirror.link')).toBe(step === 'link')
  })

  it.each(['offline', 'undeliverable'] as const)('describes browser transport failure %s as node offline', async (kind) => {
    daemon.linkError = new RpcCallError(kind, 'Transport failure')
    await chooseBuilder()
    expect(await screen.findByRole('alert')).toHaveTextContent(/^The node is offline\. Nothing was sent\.$/)
    expect(linkCalls()).toEqual([codeCall, linkCall(MIRROR_CODE)])
  })

  it.each([
    ['owner_password_unset', /has no password yet/],
    ['owner_password_untrusted', /was not set on the machine/],
    ['owner_backoff', /temporarily refusing password checks/],
  ] as const)('uses the shared password dialog for %s', async (reason, message) => {
    daemon.linkError = rpcError('forbidden', 'confirm', reason, 5000)
    await chooseBuilder()
    expect(await screen.findByTestId('owner-dialog')).toBeInTheDocument()
    expect(await screen.findByText(message)).toBeInTheDocument()
  })

  it('explains the retained device and history before disconnecting', async () => {
    daemon.links = [mirrorLink()]
    renderLinks()
    await userEvent.click(await screen.findByRole('button', { name: 'Disconnect' }))
    const dialog = screen.getByRole('dialog', { name: 'Disconnect from Builder?' })
    expect(dialog).toHaveTextContent('The device record remains on Builder.')
    expect(dialog).toHaveTextContent('keep their history and cannot be continued')
    expect(rpc.methods()).not.toContain('mirror.unlink')
    await userEvent.click(within(dialog).getByRole('button', { name: 'Disconnect' }))
    await screen.findByText(/No mirror connections yet/)
    expect(rpc.calls.find((call) => call.method === 'mirror.unlink')).toMatchObject({ nodeId: MIRROR_PROJECT, params: { node_id: MIRROR_HOST } })
  })
})
