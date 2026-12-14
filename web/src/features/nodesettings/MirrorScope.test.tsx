import { fireEvent, render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { mockAgent, nodeEntry } from '@/test/factories'
import { FakeMirrorDaemon, MIRROR_DEVICE, MIRROR_HOST, mirrorInfo, mirroredAgent } from '@/test/fakeMirrorDaemon'
import { FakeRpc, rpcError } from '@/test/fakeRpc'
import { mockRouter } from '@/test/routerMock'
import { setRpc } from '@/transport/instance'
import { useNodes } from '@/stores/nodes'
import { DevicesTab } from './DevicesTab'

vi.mock('@tanstack/react-router', async (orig) => mockRouter(await orig<object>(), vi.fn()))

let rpc: FakeRpc
let daemon: FakeMirrorDaemon
const codex = () => mockAgent({ id: 'codex', label: 'Codex', driver: 'codex-app-server', capabilities: { ...mockAgent().capabilities!, mirrorable: true } })
const scopeCalls = () => rpc.calls.filter((call) => call.method === 'mirror.scope_set')

beforeEach(() => {
  rpc = new FakeRpc()
  daemon = new FakeMirrorDaemon(rpc)
  setRpc(rpc)
  daemon.agents = [codex(), mockAgent({ label: 'Local Mock' }), mirroredAgent()]
  useNodes.setState({
    byId: { [MIRROR_HOST]: nodeEntry({ id: MIRROR_HOST, info: mirrorInfo() }) },
    order: [MIRROR_HOST],
    loaded: true,
  })
})
afterEach(() => setRpc(null))

async function openScope() {
  render(<DevicesTab nodeId={MIRROR_HOST} />)
  await userEvent.click(await screen.findByTestId('device-mirror-scope'))
  const dialog = within(screen.getByRole('dialog', { name: 'Mirror scope for Project node' }))
  await dialog.findByText('Shared agents')
  return dialog
}

describe('Mirror devices and scope', () => {
  it('opens the right scope by device id and highlights that nothing is shared initially', async () => {
    const onClear = vi.fn()
    render(<DevicesTab nodeId={MIRROR_HOST} mirrorDevice={MIRROR_DEVICE} onClearMirrorDevice={onClear} />)
    const dialog = within(await screen.findByRole('dialog', { name: 'Mirror scope for Project node' }))
    expect(await dialog.findByText(/starts with access to no agents/)).toBeInTheDocument()
    expect(rpc.calls).toContainEqual({ method: 'mirror.scope_get', nodeId: MIRROR_HOST, params: { requester: MIRROR_DEVICE } })
    expect(dialog.getByRole('checkbox', { name: 'Codex' })).not.toBeChecked()
    expect(dialog.getByRole('checkbox', { name: /Local Mock/ })).toBeDisabled()
    expect(dialog.getByText(/does not support mirroring/)).toBeInTheDocument()
    expect(dialog.queryByText('Codex · Builder')).toBeNull()
    expect(dialog.getByRole('checkbox', { name: 'All models from the selected agents' })).toBeChecked()
    expect(dialog.getByText('3 messages used today')).toBeInTheDocument()
    expect(dialog.getByRole('button', { name: 'Save' })).toBeDisabled()
    await userEvent.click(dialog.getByRole('button', { name: 'Cancel' }))
    expect(onClear).toHaveBeenCalledOnce()
  })

  it('shows an inline Codex warning and saves just the edited scope fields', async () => {
    const dialog = await openScope()
    const user = userEvent.setup()
    await user.click(dialog.getByRole('checkbox', { name: 'Codex' }))
    expect(dialog.getByText(/Codex can read image files on this machine/)).toBeInTheDocument()
    await user.click(dialog.getByRole('checkbox', { name: 'All models from the selected agents' }))
    expect(dialog.getByRole('button', { name: 'Save' })).toBeDisabled()
    await user.click(dialog.getByRole('checkbox', { name: 'Mock Small' }))
    await user.click(dialog.getByRole('checkbox', { name: 'Pause this connection' }))
    await user.click(dialog.getByRole('button', { name: 'Save' }))
    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull())
    expect(scopeCalls().map((call) => call.params)).toEqual([
      { requester: MIRROR_DEVICE, paused: true, agents: ['codex'], models: ['mock-small'] },
    ])
  })

  it('clears a model restriction explicitly and allows zero messages per day', async () => {
    daemon.scope.scope = { ...daemon.scope.scope, agents: ['codex'], models: ['mock-small'] }
    const dialog = await openScope()
    fireEvent.click(dialog.getByRole('checkbox', { name: 'All models from the selected agents' }))
    fireEvent.change(dialog.getByRole('spinbutton', { name: 'Maximum messages per day' }), { target: { value: '0' } })
    fireEvent.click(dialog.getByRole('button', { name: 'Save' }))
    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull())
    expect(scopeCalls().map((call) => call.params)).toEqual([{ requester: MIRROR_DEVICE, models: [], daily_turns: 0 }])
  })

  it('sends an empty agents list when every shared agent is unchecked', async () => {
    daemon.scope.scope = { ...daemon.scope.scope, agents: ['codex'] }
    const dialog = await openScope()
    const agent = dialog.getByRole('checkbox', { name: /^Codex/, checked: true })
    fireEvent.click(agent)
    fireEvent.click(dialog.getByRole('button', { name: 'Save' }))
    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull())
    expect(scopeCalls().map((call) => call.params)).toEqual([{ requester: MIRROR_DEVICE, agents: [] }])
  })

  it('blocks invalid limits, including an empty daily limit, before sending', async () => {
    const dialog = await openScope()
    const sessions = dialog.getByRole('spinbutton', { name: 'Maximum simultaneous sessions' })
    const daily = dialog.getByRole('spinbutton', { name: 'Maximum messages per day' })
    const save = dialog.getByRole('button', { name: 'Save' })
    fireEvent.change(sessions, { target: { value: '17' } })
    expect(dialog.getByText('Enter a whole number from 1 to 16.')).toBeInTheDocument()
    expect(save).toBeDisabled()
    fireEvent.change(sessions, { target: { value: '16' } })
    for (const value of ['100001', '0.1', '']) {
      fireEvent.change(daily, { target: { value } })
      expect(dialog.getByText('Enter a whole number from 0 to 100,000.')).toBeInTheDocument()
      expect(save).toBeDisabled()
      fireEvent.click(save)
    }
    expect(scopeCalls()).toEqual([])
  })

  it('blocks a 33rd agent and a 65th model', async () => {
    const models = Array.from({ length: 65 }, (_, i) => ({ id: `model-${i}`, label: `Model ${i}` }))
    daemon.agents = Array.from({ length: 33 }, (_, i) => mockAgent({
      ...codex(), id: `agent-${i}`, label: `Agent ${i}`, driver: 'mock', models,
    }))
    daemon.scope.scope = { ...daemon.scope.scope, agents: daemon.agents.slice(0, 32).map((agent) => agent.id), models: models.slice(0, 64).map((model) => model.id) }
    const dialog = await openScope()
    fireEvent.click(dialog.getByRole('checkbox', { name: 'Agent 32' }))
    expect(dialog.getByText('Choose at most 32 agents.')).toBeInTheDocument()
    expect(dialog.getByRole('button', { name: 'Save' })).toBeDisabled()
    fireEvent.click(dialog.getByRole('checkbox', { name: 'Agent 32' }))
    fireEvent.click(dialog.getByRole('checkbox', { name: 'Model 64' }))
    expect(dialog.getByText(/Choose at most 64 models/)).toBeInTheDocument()
    expect(dialog.getByRole('button', { name: 'Save' })).toBeDisabled()
    expect(scopeCalls()).toEqual([])
  })

  it('labels the device, explains a disabled switch, and warns about interrupted sessions before revoke', async () => {
    useNodes.getState().patch(MIRROR_HOST, { info: mirrorInfo({ mirror_source: false }) })
    daemon.devices[0]!.name = "laptop's mirror"
    render(<DevicesTab nodeId={MIRROR_HOST} />)
    const name = await screen.findByText("laptop's mirror")
    expect(within(name.closest('li')!).getByText('Mirror')).toBeInTheDocument()
    expect(screen.getByText(/lets another node use agents/)).toBeInTheDocument()
    expect(screen.getByText('This node has turned off sharing its agents with other nodes.')).toBeInTheDocument()
    await userEvent.click(screen.getByRole('button', { name: 'Revoke' }))
    expect(screen.getByRole('dialog')).toHaveTextContent(/sessions this mirror device is running will be interrupted/)
    expect(rpc.methods()).not.toContain('node.revoke_device')
  })

  it('omits the sharing-disabled hint when there are no mirror devices', async () => {
    useNodes.getState().patch(MIRROR_HOST, { info: mirrorInfo({ mirror_source: false }) })
    daemon.devices = [{ ...daemon.devices[0]!, kind: 'web', name: 'Browser' }]
    render(<DevicesTab nodeId={MIRROR_HOST} />)
    await screen.findByText('Browser')
    expect(screen.queryByText('This node has turned off sharing its agents with other nodes.')).toBeNull()
  })
})

describe('Remote checks in the mirror scope dialog', () => {
  const info = (over = {}) => mirrorInfo({ capabilities: { ...mirrorInfo().capabilities, mirror_checks: true }, mirror_checks: true, ...over })
  const section = () => within(screen.getByTestId('mirror-remote-checks'))
  beforeEach(() => {
    useNodes.getState().patch(MIRROR_HOST, { info: info() })
    daemon.scope = { used_turns: 0, used_checks: 3, scope: { ...daemon.scope.scope, checks: [{ project: 'app', names: ['test', 'lint'] }], daily_checks: 20, max_checks: 2 } }
    rpc.handlers['node.set_config'] = () => ({ items: [] })
    rpc.handlers['node.info'] = () => info({ mirror_checks: false })
  })

  it('is absent on a node without the capability', async () => {
    useNodes.getState().patch(MIRROR_HOST, { info: mirrorInfo() })
    await openScope()
    expect(screen.queryByTestId('mirror-remote-checks')).toBeNull()
  })

  it('shows the switch, scope and usage, with the machine-only commands and no way to widen', async () => {
    await openScope()
    expect(section().getByText('Remote checks are on for this node.')).toBeInTheDocument()
    expect(section().getByText('test, lint')).toBeInTheDocument()
    expect(section().getByText('Used today: 3 of 20 · Up to 2 at a time')).toBeInTheDocument()
    expect(section().getByText(`anycon mirror set-scope --requester ${MIRROR_DEVICE} --check <project>:<name>`)).toBeInTheDocument()
    expect(section().queryByText('anycon config set mirror.checks true')).toBeNull()
    expect(section().queryByRole('checkbox')).toBeNull()
    expect(section().queryByRole('textbox')).toBeNull()
  })

  it('turns the switch off for the node and then says how to turn it on', async () => {
    await openScope()
    await userEvent.click(section().getByRole('button', { name: 'Turn off remote checks' }))
    expect(await section().findByText('Remote checks are off for this node.')).toBeInTheDocument()
    expect(rpc.calls.find((call) => call.method === 'node.set_config')?.params).toEqual({ changes: [{ key: 'mirror.checks', value: false }] })
    expect(section().getByText('anycon config set mirror.checks true')).toBeInTheDocument()
    expect(section().queryByRole('button', { name: 'Turn off remote checks' })).toBeNull()
  })

  it('removes this device\'s checks by sending an empty list and keeps the dialog open', async () => {
    rpc.handlers['mirror.scope_set'] = () => ({ ...daemon.scope.scope, checks: [] })
    await openScope()
    await userEvent.click(section().getByRole('button', { name: 'Remove this device\'s remote checks' }))
    expect(await section().findByText('This device is not allowed to run any checks.')).toBeInTheDocument()
    expect(scopeCalls().map((call) => call.params)).toEqual([{ requester: MIRROR_DEVICE, checks: [] }])
    expect(screen.getByRole('dialog')).toBeInTheDocument()
  })

  it('explains a local_only refusal', async () => {
    rpc.handlers['mirror.scope_set'] = () => { throw rpcError('forbidden', undefined, 'local_only') }
    await openScope()
    await userEvent.click(section().getByRole('button', { name: 'Remove this device\'s remote checks' }))
    expect(await section().findByRole('alert')).toHaveTextContent('That can only be done on this node\'s machine.')
  })
})
