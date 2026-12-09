import { act, fireEvent, render, screen, within } from '@testing-library/react'
import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import { CLOSE_CODE } from '@/protocol'
import { useNodes } from '@/stores/nodes'
import { useUi } from '@/stores/ui'
import { PORT, setupDirect } from '@/test/directHarness'
import { nodeInfo } from '@/test/factories'
import { DAEMON_ID, FakeHub, FakeRpcError } from '@/test/harness'
import * as instance from '@/transport/instance'
import { DevicesTab } from './DevicesTab'

let env: ReturnType<typeof setupDirect>
const info = nodeInfo({ capabilities: { ...nodeInfo().capabilities, direct: true } })
const trial = { port: PORT, expires_at_ms: 1_000_000 }
const button = () => screen.getByRole('button', { name: 'Local direct connection' })
const toggle = () => screen.getByRole('switch', { name: 'Local direct connection' })

beforeEach(() => {
  useUi.setState({ toasts: [] })
})
afterEach(() => {
  env?.client.stop()
  vi.restoreAllMocks()
  vi.useRealTimers()
})

async function mount(opts: { supported?: boolean; marked?: boolean; directFails?: boolean; alreadyEnabled?: boolean; portsInUse?: boolean; closeFirst?: boolean; behavior?: NonNullable<Parameters<typeof setupDirect>[0]>['behavior'] } = {}) {
  const closed: unknown[] = []
  const directDisabled = vi.fn()
  const advertised = opts.supported === false ? nodeInfo() : opts.marked || opts.alreadyEnabled ? { ...info, direct: { port: PORT } } : info
  const hub = new FakeHub({ rpc: {
    'node.devices': () => ({ devices: [] }),
    'node.info': () => advertised,
    'node.direct_open': () => {
      if (opts.portsInUse) throw new FakeRpcError('busy', undefined, 'ports_in_use')
      return opts.alreadyEnabled ? { port: PORT } : trial
    },
    'node.direct_close': (params) => {
      closed.push(params)
      if (opts.closeFirst) queueMicrotask(() => env.directSockets[0]!.serverClose(CLOSE_CODE.DIRECT_DISABLED))
      return {}
    },
  } })
  env = setupDirect({ hub, marked: opts.marked, behavior: opts.behavior ?? (opts.directFails ? 'refuse' : 'accept') })
  vi.spyOn(instance, 'getClient').mockReturnValue(env.client)
  vi.spyOn(instance, 'rpc').mockReturnValue(env.client)
  for (const node of env.storage.nodes.values()) node.info = advertised
  env.client.setSink({
    nodesLoaded: useNodes.getState().hydrate,
    hub() {},
    node: (s) => useNodes.getState().setConn(s.nodeId, s.conn, s.direct, s.directEnabled, s.directStatus),
    nodeReady() {},
    notification() {},
    directDisabled,
  })
  await act(async () => { await env.client.start('acct1') })
  render(<DevicesTab nodeId={DAEMON_ID} />)
  return { closed, directDisabled }
}

async function click(el: HTMLElement) {
  await act(async () => {
    fireEvent.click(el)
  })
}

it('only shows the section on nodes with the direct capability', async () => {
  await mount({ supported: false })
  expect(screen.queryByRole('region', { name: 'Local direct connection' })).toBeNull()
})

it('opens a trial, verifies IK before writing a marker, and shows the direct switch and toast', async () => {
  await mount()
  expect(env.storage.direct.has(DAEMON_ID)).toBe(false)
  await click(button())
  expect(env.hub.received).toContainEqual(expect.objectContaining({ method: 'node.direct_open', params: {} }))
  expect(env.storage.direct.get(DAEMON_ID)).toMatchObject({ port: PORT, node_id: DAEMON_ID })
  expect(toggle()).toBeChecked()
  expect(screen.getByText('Using a local direct connection')).toBeInTheDocument()
  expect(useUi.getState().toasts.some((toast) => toast.text === 'Switched to a local direct connection.')).toBe(true)
})

it('cleans up a failed trial and displays the loopback error', async () => {
  const { closed } = await mount({ directFails: true })
  await click(button())
  expect(closed).toEqual([{ trial_only: true }])
  expect(env.storage.direct.has(DAEMON_ID)).toBe(false)
  expect(screen.getByRole('alert')).toHaveTextContent('Could not connect to this node’s local port.')
})

it('leaves an already-enabled listener alone if the browser cannot reach it', async () => {
  const { closed } = await mount({ directFails: true, alreadyEnabled: true })
  expect(screen.getByText('Local direct connection is enabled on the node.')).toBeInTheDocument()
  await click(button())
  expect(closed).toEqual([])
  expect(screen.getByRole('alert')).toHaveTextContent('Could not connect to this node’s local port.')
})

it('shows a specific error for busy / ports_in_use', async () => {
  await mount({ portsInUse: true })
  await click(button())
  expect(screen.getByRole('alert')).toHaveTextContent('Ports 18900–18909 are all in use on the node.')
  expect(env.directSockets).toHaveLength(0)
})

it('allows cancelling or turning off direct for this browser only', async () => {
  const { closed } = await mount({ marked: true })
  await click(toggle())
  let dialog = within(screen.getByRole('dialog', { name: 'Turn off local direct connection?' }))
  await click(dialog.getByRole('button', { name: 'Cancel' }))
  expect(toggle()).toBeChecked()
  await click(toggle())
  dialog = within(screen.getByRole('dialog'))
  await click(dialog.getByRole('button', { name: 'Turn off in this browser only' }))
  expect(env.storage.direct.get(DAEMON_ID)?.disabled).toBe(true)
  expect(env.hubSockets).toHaveLength(1)
  expect(closed).toEqual([])
  expect(button()).toBeEnabled()
})

it.each([false, true])('can close on the node when it closes the socket before RPC response = %s', async (closeFirst) => {
  const { closed, directDisabled } = await mount({ marked: true, closeFirst })
  if (!closeFirst) {
    // RPC 已返回，浏览器还在清理 IndexedDB 时收到 daemon 的关闭帧。
    const deleteDirect = env.storage.deleteDirect.bind(env.storage)
    vi.spyOn(env.storage, 'deleteDirect').mockImplementationOnce(async (nodeId) => {
      const socket = env.directSockets[0]!
      expect(socket.readyState).toBe(1)
      socket.serverClose(CLOSE_CODE.DIRECT_DISABLED)
      await deleteDirect(nodeId)
    })
  }
  await click(toggle())
  await click(within(screen.getByRole('dialog')).getByRole('button', { name: 'Turn off on the node' }))
  expect(closed).toEqual([{}])
  expect(env.storage.direct.has(DAEMON_ID)).toBe(false)
  expect(env.hubSockets).toHaveLength(1)
  expect(directDisabled).not.toHaveBeenCalled()
  expect(screen.queryByRole('alert')).toBeNull()
  expect(button()).toBeEnabled()
})

it('waits up to 60 seconds for browser permission during a manual trial', async () => {
  vi.useFakeTimers()
  const { closed } = await mount({ behavior: 'opening' })
  await click(button())
  expect(screen.getByRole('button', { name: 'Connecting…' })).toBeDisabled()
  expect(screen.getByText('If your browser asks for local network access, choose Allow.')).toBeInTheDocument()
  await act(async () => { await vi.advanceTimersByTimeAsync(59_999) })
  expect(env.directSockets[0]?.closedWith).toBeNull()
  expect(closed).toEqual([])
  await act(async () => { await vi.advanceTimersByTimeAsync(1) })
  expect(env.directSockets[0]?.closedWith).toBe(1000)
  expect(closed).toEqual([{ trial_only: true }])
  expect(screen.queryByText('If your browser asks for local network access, choose Allow.')).toBeNull()
  expect(screen.getByRole('alert')).toHaveTextContent('Could not connect to this node’s local port.')
})

it('shows the startup and superseded labels without offering Retry', async () => {
  await mount({ marked: true, behavior: 'opening' })
  expect(screen.getByText('Connecting…')).toBeInTheDocument()
  expect(screen.queryByRole('button', { name: 'Retry direct connection' })).toBeNull()
  await act(async () => { env.directSockets[0]!.serverClose(CLOSE_CODE.SUPERSEDED) })
  expect(screen.getByText('This node is in use in another tab.')).toBeInTheDocument()
  expect(screen.queryByRole('button', { name: 'Retry direct connection' })).toBeNull()
})

it('offers Retry after a round ends and gives immediate feedback when clicked', async () => {
  vi.useFakeTimers()
  await mount({ marked: true, directFails: true })
  await act(async () => { await vi.advanceTimersByTimeAsync(65_000) })
  expect(env.directSockets).toHaveLength(4)
  env.relay.behavior = 'opening'
  await click(screen.getByRole('button', { name: 'Retry direct connection' }))
  expect(env.directSockets).toHaveLength(5)
  expect(screen.getByRole('button', { name: 'Retrying…' })).toHaveAttribute('aria-busy', 'true')
  expect(screen.getByRole('button', { name: 'Retrying…' })).toHaveAttribute('aria-disabled', 'true')
})

it('lets Retry bring forward the next attempt in the same round and only shows busy during the attempt', async () => {
  vi.useFakeTimers()
  await mount({ marked: true, directFails: true })
  const advance = (ms: number) => act(async () => { await vi.advanceTimersByTimeAsync(ms) })
  const retryButton = () => screen.getByRole('button', { name: 'Retry direct connection' })
  await advance(1_000)
  expect(env.directSockets).toHaveLength(1)
  expect(retryButton()).toBeEnabled()
  expect(retryButton()).not.toHaveAttribute('aria-busy')

  env.relay.behavior = 'opening'
  await click(retryButton())
  expect(env.directSockets).toHaveLength(2)
  const busy = screen.getByRole('button', { name: 'Retrying…' })
  expect(busy).toHaveAttribute('aria-busy', 'true')
  expect(busy).toHaveAttribute('aria-disabled', 'true')
  await click(busy)
  await advance(1_999)
  expect(env.directSockets).toHaveLength(2)
  expect(busy).toHaveAttribute('aria-busy', 'true')
  await advance(1)
  expect(retryButton()).toBeEnabled()
  expect(retryButton()).not.toHaveAttribute('aria-busy')

  for (const [index, delay] of [15_000, 45_000].entries()) {
    await advance(delay - 1)
    expect(env.directSockets).toHaveLength(2 + index)
    await advance(1)
    expect(env.directSockets).toHaveLength(3 + index)
    expect(screen.getByRole('button', { name: 'Retrying…' })).toHaveAttribute('aria-busy', 'true')
    await advance(2_000)
    expect(retryButton()).not.toHaveAttribute('aria-busy')
  }
  await advance(65_000)
  expect(env.directSockets).toHaveLength(4)
})
