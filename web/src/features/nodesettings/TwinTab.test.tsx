// 节点设置 →「Twin」：标签出现的条件、状态行、判断后端（和「限制」分工）、范围与首次流程、被别的节点使用、离线。
import { act, render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { beforeEach, afterEach, describe, expect, it, vi } from 'vitest'
import type { ConfigChange, ConfigItem, NodeInfo, NodeSetConfigParams, PeerDevice, TwinSetParams } from '@/protocol'
import { mockAgent, nodeEntry, project } from '@/test/factories'
import { mirroredAgent } from '@/test/fakeMirrorDaemon'
import { FakeRpc } from '@/test/fakeRpc'
import { FakeTwinDaemon, twinRun, twinValue } from '@/test/fakeTwinDaemon'
import { mockRouter } from '@/test/routerMock'
import { setRpc } from '@/transport/instance'
import { useNodes } from '@/stores/nodes'
import { useUi } from '@/stores/ui'
import { useTwin } from '@/features/twin/store'
import { NodeSettingsPage } from '@/pages/NodeSettingsPage'
import { LimitsTab } from './LimitsTab'
import { TwinTab } from './TwinTab'
import { chooseOption, openSelect } from '@/test/select'

const NODE = 'n'.repeat(32)
vi.mock('@tanstack/react-router', async (orig) => mockRouter(await orig<object>(), vi.fn(), { node: 'n'.repeat(32) }))
vi.mock('@/components/PageHeader', () => ({ PageHeader: () => null }))
vi.mock('@/features/preview/availability', () => ({ usePreviewTemplate: () => null, previewAvailable: () => false }))

let rpc: FakeRpc
let daemon: FakeTwinDaemon
let items: ConfigItem[]
const info = (over: Partial<NodeInfo> = {}, twin = true): NodeInfo =>
  ({ capabilities: { twin, todo: true }, twin_accept_links: true, judge: { triage: 'mock', backends: [{ name: 'mock' }], daily_calls: 20 }, ...over }) as unknown as NodeInfo
const device = (over: Partial<PeerDevice> = {}): PeerDevice => ({ device_id: 'dev-twin', fingerprint: 'abcd', kind: 'twin', name: 'beta twin', online: true, paired_at_ms: 1, ...over })

function setNode(over: Partial<Parameters<typeof nodeEntry>[0]> = {}): void {
  useNodes.setState({
    byId: {
      [NODE]: nodeEntry({
        id: NODE,
        name: 'alpha',
        info: info(),
        projects: [project({ name: 'web' }), project({ name: 'api' })],
        agents: [mockAgent({ modes: [{ id: 'ask', label: 'Ask', risk: 'normal' }] })],
        ...over,
      }),
    },
    order: [NODE],
    loaded: true,
  })
}
const calls = (method: string) => rpc.calls.filter((c) => c.method === method)
const setConfigCalls = () => calls('node.set_config').map((c) => c.params as NodeSetConfigParams)
const twinSets = () => calls('twin.set').map((c) => c.params as TwinSetParams)

beforeEach(() => {
  rpc = new FakeRpc()
  daemon = new FakeTwinDaemon(rpc)
  setRpc(rpc)
  items = [
    { key: 'sessions.max_concurrent', value: 4, kind: 'int', editable: 'any', min: 1, max: 32 },
    { key: 'judge.triage', value: 'mock', kind: 'enum', editable: 'any', options: ['', 'mock', 'other'] },
    { key: 'judge.daily_calls', value: 20, kind: 'int', editable: 'any', min: 0, max: 1000 },
    { key: 'twin.accept_links', value: true, kind: 'bool', editable: 'tighten_only' },
  ]
  rpc.handlers['node.get_config'] = () => ({ items })
  rpc.handlers['node.set_config'] = (p) => {
    for (const ch of (p as NodeSetConfigParams).changes as ConfigChange[]) items = items.map((i) => (i.key === ch.key ? { ...i, value: ch.value } : i))
    return { items }
  }
  rpc.handlers['node.devices'] = () => ({ devices: [device(), { ...device(), device_id: 'dev-web', kind: 'web', name: 'my laptop' }] })
  rpc.handlers['node.info'] = () => info()
  useTwin.getState().reset()
  useUi.setState({ toasts: [] })
  setNode()
})
afterEach(() => setRpc(null))

describe('Settings page: the Twin tab', () => {
  it('exists only on nodes that support Twin, between Limits and the rest', async () => {
    render(<NodeSettingsPage tab="twin" />)
    expect(await screen.findByTestId('twin-tab')).toBeInTheDocument()
    const order = within(screen.getByTestId('node-settings-nav')).getAllByRole('link').map((t) => t.textContent)
    expect(order.indexOf('Twin')).toBe(order.indexOf('Limits') + 1)
  })

  it('shows mirror agents as unavailable for automatic dispatch', async () => {
    setNode({ agents: [mockAgent(), mirroredAgent()] })
    render(<TwinTab nodeId={NODE} />)
    await openSelect(userEvent, await screen.findByRole('combobox', { name: /^Agent/ }))
    const mirror = await screen.findByRole('option', { name: /Codex · Builder.*Mirror agents are unavailable for automatic dispatch/ })
    expect(mirror).toHaveAttribute('aria-disabled', 'true')
    expect(screen.getByRole('option', { name: /^Mock$/ })).not.toHaveAttribute('aria-disabled')
  })

  it('falls back to the first tab for ?tab=twin on a node without Twin', async () => {
    setNode({ info: info({}, false) })
    render(<NodeSettingsPage tab="twin" />)
    expect(screen.queryByTestId('tab-twin')).toBeNull()
    expect(screen.getByTestId('tab-agent')).toHaveAttribute('aria-current', 'page')
    expect(screen.queryByTestId('twin-tab')).toBeNull()
  })
})

describe('Twin tab: status line', () => {
  const state = () => screen.getByTestId('twin-tab-state')
  it('shows the daemon state and links to the run status page', async () => {
    daemon.values.set(NODE, twinValue({ state: 'paused' }))
    render(<TwinTab nodeId={NODE} />)
    await waitFor(() => expect(state()).toHaveTextContent('Paused'))
    expect(screen.getByTestId('twin-tab-runs-link')).toHaveAttribute('href', '/twin/nnnnnnnn')
  })

  it('says not configured even when also paused, and names what is missing', async () => {
    setNode({ info: info({ judge: { triage: 'mock', backends: [{ name: 'mock', problem: 'x' }], daily_calls: 20 } } as unknown as Partial<NodeInfo>) })
    daemon.values.set(NODE, twinValue({ state: 'paused', configured: false, scope: { paused: true, projects: [], max_sessions: 2, daily_dispatches: 10 } }))
    render(<TwinTab nodeId={NODE} />)
    await waitFor(() => expect(state()).toHaveTextContent('Not configured'))
    expect(state()).not.toHaveTextContent('Paused')
    const missing = screen.getByTestId('twin-tab-missing')
    expect(within(missing).getByText(/No projects selected/)).toBeInTheDocument()
    expect(within(missing).getByText(/No usable triage backend/)).toBeInTheDocument()
  })

  it('explains a machine-disabled twin and an offline node', async () => {
    setNode({ info: info({ capabilities: { twin: true, todo: true, judge_backends: true } } as unknown as Partial<NodeInfo>) })
    daemon.values.set(NODE, twinValue({ enabled: false, state: 'disabled' }))
    const { unmount } = render(<TwinTab nodeId={NODE} />)
    await waitFor(() => expect(state()).toHaveTextContent('Turn it back on in node settings → Twin; that asks for the node password'))
    unmount()
    setNode({ conn: 'peer_offline' })
    render(<TwinTab nodeId={NODE} />)
    expect(state()).toHaveTextContent('Node offline')
    act(() => setNode({ conn: 'hub_connecting' }))
    expect(state()).toHaveTextContent('Connecting')
  })
})

describe('Twin tab: wording by node version', () => {
  const state = () => screen.getByTestId('twin-tab-state')
  it('an old node says to turn twin back on on the machine, and to choose (not add) a triage backend', async () => {
    setNode({ info: info({ judge: { triage: 'mock', backends: [{ name: 'mock', problem: 'x' }], daily_calls: 20 } } as unknown as Partial<NodeInfo>) })
    daemon.values.set(NODE, twinValue({ enabled: false, state: 'disabled' }))
    const { unmount } = render(<TwinTab nodeId={NODE} />)
    await waitFor(() => expect(state()).toHaveTextContent('Set [twin] enabled = true on the machine'))
    unmount()
    daemon.values.set(NODE, twinValue({ state: 'paused', configured: false, scope: { paused: true, projects: [], max_sessions: 2, daily_dispatches: 10 } }))
    render(<TwinTab nodeId={NODE} />)
    const missing = await screen.findByTestId('twin-tab-missing')
    expect(within(missing).getByText('No usable triage backend. Choose one under Judgment backends in node settings → Twin.')).toBeInTheDocument()
  })

  it('a node that manages backends from the Web UI says to add or choose one', async () => {
    setNode({ info: info({ capabilities: { twin: true, todo: true, judge_backends: true }, judge: { triage: 'mock', backends: [{ name: 'mock', problem: 'x' }], daily_calls: 20 } } as unknown as Partial<NodeInfo>) })
    daemon.values.set(NODE, twinValue({ state: 'paused', configured: false, scope: { paused: true, projects: [], max_sessions: 2, daily_dispatches: 10 } }))
    render(<TwinTab nodeId={NODE} />)
    const missing = await screen.findByTestId('twin-tab-missing')
    expect(within(missing).getByText(/Add or choose one under Judgement backends/)).toBeInTheDocument()
  })
})

describe('Twin tab: one-click judge setup and deleting a backend keep the form in step with the node', () => {
  const oneshot = { env: false, interject: false, interrupt: true, resume: true, rewind: false, structured_output: false, thinking_stream: true, usage: true, oneshot: true }
  const withBackends = (backends: Array<{ name: string }>, triage?: string): NodeInfo =>
    info({ capabilities: { twin: true, todo: true, judge_backends: true }, judge: { backends: backends.map((b) => ({ ...b, kind: 'agent', agent: 'claude-code', remote_editable: true })), triage, daily_calls: 20 } } as unknown as Partial<NodeInfo>)
  const serve = (state: { names: string[]; triage: string }): void => {
    const sync = (): void => {
      items = items.map((i) => (i.key === 'judge.triage' ? { ...i, value: state.triage, options: ['', ...state.names] } : i))
    }
    sync()
    rpc.handlers['node.info'] = () => withBackends(state.names.map((name) => ({ name })), state.triage || undefined)
    rpc.handlers['node.set_judge_backend'] = (p) => {
      state.names = [...state.names, (p as { name: string }).name]
      sync()
      return { backends: state.names.map((name) => ({ name, kind: 'agent', agent: 'claude-code', remote_editable: true })), daily_calls: 20 }
    }
    rpc.handlers['node.delete_judge_backend'] = (p) => {
      state.names = state.names.filter((n) => n !== (p as { name: string }).name)
      if (!state.names.includes(state.triage)) state.triage = ''
      sync()
      return { backends: state.names.map((name) => ({ name, kind: 'agent', agent: 'claude-code', remote_editable: true })), daily_calls: 20 }
    }
    rpc.handlers['node.set_config'] = (p) => {
      for (const ch of (p as NodeSetConfigParams).changes as ConfigChange[]) {
        if (ch.key === 'judge.triage') state.triage = String(ch.value)
        items = items.map((i) => (i.key === ch.key ? { ...i, value: ch.value } : i))
      }
      return { items }
    }
  }

  it('after the one-click setup the triage choice shows the new backend and a later save of another setting does not send judge.triage', async () => {
    const user = userEvent.setup()
    const state = { names: [] as string[], triage: '' }
    serve(state)
    setNode({ info: withBackends([]), agents: [mockAgent({ id: 'claude-code', label: 'Claude Code', capabilities: oneshot })] })
    render(<TwinTab nodeId={NODE} />)
    await waitFor(() => expect(screen.getByTestId('limit-judge.triage')).toHaveAttribute('data-value', ''))
    await user.click(await screen.findByTestId('judge-quick-claude-code'))
    await waitFor(() => expect(screen.getByTestId('limit-judge.triage')).toHaveAttribute('data-value', 'claude-code'))
    expect(screen.getByTestId('twin-config-reset')).toBeDisabled()
    await user.clear(screen.getByLabelText('Daily judgment calls'))
    await user.type(screen.getByLabelText('Daily judgment calls'), '9')
    await user.click(screen.getByTestId('twin-config-save'))
    await waitFor(() => expect(setConfigCalls()).toHaveLength(2))
    expect(setConfigCalls()[0]!.changes).toEqual([{ key: 'judge.triage', value: 'claude-code' }])
    expect(setConfigCalls()[1]!.changes).toEqual([{ key: 'judge.daily_calls', value: 9 }])
  })

  it('deleting the backend the triage choice pointed to leaves no stale value, no error and a saveable form', async () => {
    const user = userEvent.setup()
    const state = { names: ['claude-code'], triage: 'claude-code' }
    serve(state)
    setNode({ info: withBackends([{ name: 'claude-code' }], 'claude-code') })
    render(<TwinTab nodeId={NODE} />)
    await waitFor(() => expect(screen.getByTestId('limit-judge.triage')).toHaveAttribute('data-value', 'claude-code'))
    await user.click(screen.getByTestId('judge-delete'))
    await user.click(screen.getByTestId('judge-delete-confirm'))
    await waitFor(() => expect(screen.getByTestId('limit-judge.triage')).toHaveAttribute('data-value', ''))
    expect(screen.queryByTestId('limit-error-judge.triage')).toBeNull()
    expect(screen.getByTestId('twin-config-reset')).toBeDisabled()
    await user.clear(screen.getByLabelText('Daily judgment calls'))
    await user.type(screen.getByLabelText('Daily judgment calls'), '3')
    expect(screen.getByTestId('twin-config-save')).toBeEnabled()
  })
})

describe('Twin tab: judge backends', () => {
  it('shows judge.* and twin.* items, saves only the changed ones and refreshes node.info', async () => {
    const user = userEvent.setup()
    render(<TwinTab nodeId={NODE} />)
    await screen.findByTestId('limit-judge.triage')
    expect(screen.queryByTestId('limit-sessions.max_concurrent')).toBeNull()
    expect(screen.getByLabelText('Daily judgment calls')).toHaveValue(20)
    expect(screen.getByText(/shared by|share these backends/i)).toBeInTheDocument()
    await chooseOption(user, screen.getByTestId('limit-judge.triage'), 'other')
    await user.click(screen.getByTestId('twin-config-save'))
    await waitFor(() => expect(setConfigCalls()).toEqual([{ changes: [{ key: 'judge.triage', value: 'other' }], extended: true }]))
    await waitFor(() => expect(calls('node.info')).toHaveLength(1))
  })

  it('refreshes node.info after a twin.* key is saved', async () => {
    const user = userEvent.setup()
    render(<TwinTab nodeId={NODE} />)
    await user.click(await screen.findByTestId('limit-twin.accept_links'))
    await user.click(screen.getByTestId('twin-config-save'))
    await waitFor(() => expect(setConfigCalls()).toEqual([{ changes: [{ key: 'twin.accept_links', value: false }], extended: true }]))
    await waitFor(() => expect(calls('node.info')).toHaveLength(1))
  })

  it('says why a failed load happened, next to Retry', async () => {
    rpc.handlers['twin.get'] = () => {
      throw new Error('boom')
    }
    render(<TwinTab nodeId={NODE} />)
    const alert = await screen.findByRole('alert')
    expect(alert).toHaveTextContent('Could not load')
    expect(within(alert).getByRole('button', { name: 'Retry' })).toBeInTheDocument()
  })

  it('keeps a tighten-only switch that is already off disabled', async () => {
    items = items.map((i) => (i.key === 'twin.accept_links' ? { ...i, value: false } : i))
    render(<TwinTab nodeId={NODE} />)
    expect(await screen.findByTestId('limit-twin.accept_links')).toBeDisabled()
    expect(screen.getByTestId('limit-tighten-twin.accept_links')).toBeInTheDocument()
  })

  it('moves out of Limits when the node supports Twin, and stays in Limits when it does not', async () => {
    const { unmount } = render(<LimitsTab nodeId={NODE} />)
    await screen.findByTestId('limit-sessions.max_concurrent')
    expect(screen.queryByTestId('limit-judge.triage')).toBeNull()
    expect(screen.queryByTestId('limit-twin.accept_links')).toBeNull()
    unmount()
    setNode({ info: info({}, false) })
    render(<LimitsTab nodeId={NODE} />)
    await screen.findByTestId('limit-judge.triage')
    expect(screen.getByTestId('limit-twin.accept_links')).toBeInTheDocument()
  })
})

describe('Twin tab: scope and first-time flow', () => {
  const saveScope = async (user: ReturnType<typeof userEvent.setup>) => {
    const save = await screen.findByRole('button', { name: 'Save scope' })
    await waitFor(() => expect(save).toBeEnabled())
    await user.click(save)
  }

  it('loads the twin itself, then saves a first configuration paused, shows the plan and "Do it" unpauses and wakes', async () => {
    daemon.values.set(NODE, twinValue({ configured: false, state: 'not_configured', scope: { paused: false, projects: [], max_sessions: 2, daily_dispatches: 10 } }))
    daemon.dry = twinRun({ id: 'dry-1', dry_run: true, result: 'done' })
    const user = userEvent.setup()
    render(<TwinTab nodeId={NODE} />)
    await user.click(await screen.findByLabelText('web'))
    await saveScope(user)
    await waitFor(() => expect(twinSets()[0]).toMatchObject({ projects: ['web'], paused: true }))
    expect(calls('twin.dry_run')).toHaveLength(1)
    expect(await screen.findByText('Ready to build')).toBeInTheDocument()
    await user.click(screen.getByTestId('twin-tab-do-it'))
    await waitFor(() => expect(calls('twin.wake')).toHaveLength(1))
    expect(twinSets().at(-1)).toEqual({ paused: false })
  })

  it('does not offer "Do it" when the dry run failed', async () => {
    daemon.values.set(NODE, twinValue({ configured: false, state: 'not_configured', scope: { paused: false, projects: [], max_sessions: 2, daily_dispatches: 10 } }))
    daemon.dry = twinRun({ id: 'dry-2', dry_run: true, result: 'failed' })
    const user = userEvent.setup()
    render(<TwinTab nodeId={NODE} />)
    await user.click(await screen.findByLabelText('web'))
    await saveScope(user)
    await screen.findByTestId('twin-tab-do-it')
    expect(screen.getByTestId('twin-tab-do-it')).toBeDisabled()
  })

  it('just saves when the twin is already configured', async () => {
    daemon.values.set(NODE, twinValue())
    const user = userEvent.setup()
    render(<TwinTab nodeId={NODE} />)
    await user.click(await screen.findByLabelText('api'))
    await saveScope(user)
    await waitFor(() => expect(twinSets()).toHaveLength(1))
    expect(twinSets()[0]).toMatchObject({ projects: ['web', 'api'] })
    expect(twinSets()[0]).not.toHaveProperty('paused')
    expect(calls('twin.dry_run')).toHaveLength(0)
    expect(screen.queryByTestId('twin-tab-do-it')).toBeNull()
  })
})

describe('Twin tab: used by other nodes', () => {
  it('lists only twin devices and opens the scope dialog', async () => {
    daemon.values.set(NODE, twinValue())
    const user = userEvent.setup()
    render(<TwinTab nodeId={NODE} />)
    const list = await screen.findByTestId('twin-tab-devices')
    await waitFor(() => expect(within(list).getByText('beta twin')).toBeInTheDocument())
    expect(within(list).queryByText('my laptop')).toBeNull()
    expect(screen.getByTestId('twin-tab-devices-link')).toHaveAttribute('href', '/n/nnnnnnnn/settings?tab=devices')
    await user.click(screen.getByTestId('twin-tab-device-scope'))
    expect(await screen.findByTestId('twin-scope-dialog')).toBeInTheDocument()
    expect(calls('twin.get').some((c) => (c.params as { requester?: string }).requester === 'dev-twin')).toBe(true)
  })

  it('shows an empty state, and a note when this machine does not accept twin links', async () => {
    rpc.handlers['node.devices'] = () => ({ devices: [] })
    setNode({ info: info({ twin_accept_links: false }) })
    render(<TwinTab nodeId={NODE} />)
    expect(await screen.findByText('No other node’s Twin is paired with this node.')).toBeInTheDocument()
    expect(screen.getByTestId('twin-tab-accept-off')).toHaveTextContent('anycon config set twin.accept_links true')
    expect(screen.getByTestId('twin-tab-accept-off')).not.toHaveTextContent('above')
  })

  it('on a node with owner confirmation the accept-off note says to turn it back on here with the node password', async () => {
    rpc.handlers['node.devices'] = () => ({ devices: [] })
    setNode({ info: info({ twin_accept_links: false, capabilities: { twin: true, todo: true, judge_backends: true } } as unknown as Partial<NodeInfo>) })
    render(<TwinTab nodeId={NODE} />)
    const note = await screen.findByTestId('twin-tab-accept-off')
    expect(note).toHaveTextContent('node password')
    expect(note).not.toHaveTextContent('anycon config set')
  })
})

describe('Twin tab: offline', () => {
  it('reads and writes nothing, and disables the controls', async () => {
    setNode({ conn: 'peer_offline', devices: [device()] })
    useTwin.getState().patch(NODE, { value: twinValue() })
    render(<TwinTab nodeId={NODE} />)
    expect(screen.getByTestId('twin-config-offline')).toBeInTheDocument()
    expect(screen.getByTestId('twin-tab-device-scope')).toBeDisabled()
    expect(screen.getByTestId('twin-tab-dry-run')).toBeDisabled()
    expect(screen.getByRole('button', { name: 'Save scope' })).toBeDisabled()
    expect(rpc.calls).toHaveLength(0)
  })
})
