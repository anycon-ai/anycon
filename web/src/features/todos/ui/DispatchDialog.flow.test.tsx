import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import { METHODS } from '@/protocol'
import { FakeRpc } from '@/test/fakeRpc'
import { builtinFlow, flowRun, gitProject, mockAgent, nodeEntry, nodeInfo, project, todoItem } from '@/test/factories'
import { useNodes } from '@/stores/nodes'
import { setRpc } from '@/transport/instance'
import { resetFlowRuns } from '@/features/flows/service'
import { DispatchDialog } from './DispatchDialog'

vi.mock('@tanstack/react-router', async (orig) => (await import('@/test/routerMock')).mockRouter(await orig<object>(), vi.fn(), {}))

const N = 'n'.repeat(32)
const template = builtinFlow({ bounds: { max_dispatches: 67, max_parallel: 1 } })
const item = { ...todoItem({ id: 't1', project: 'proj' }), node_id: N, unsynced: false }
let rpc: FakeRpc

beforeEach(() => {
  rpc = new FakeRpc()
  setRpc(rpc)
  resetFlowRuns()
  rpc.handlers[METHODS.FLOW_GET] = () => template
  rpc.handlers[METHODS.FLOW_START] = () => ({ run: flowRun(), todo: { ...item, runs: ['r1'] } })
  useNodes.setState({ byId: { [N]: nodeEntry({
    id: N,
    conn: 'ready',
    agents: [
      mockAgent({ id: 'alpha', label: 'Alpha', options: [{ id: 'no_push', kind: 'bool', label: 'No push', default: false }], models: [{ id: 'fast', label: 'Fast' }] }),
      mockAgent({ id: 'beta', label: 'Beta', options: [], models: [{ id: 'thorough', label: 'Thorough' }] }),
    ],
    info: nodeInfo({ capabilities: { ...nodeInfo().capabilities, todo: true, flow: true, worktree: true } }),
    projects: [gitProject('proj'), project({ name: 'plain' })],
  }) }, order: [N], loaded: true })
})

afterEach(() => setRpc(null))

it('starts the built-in flow with separate role choices, a computed bound, limits, and explicit no_push confirmation', async () => {
  const close = vi.fn()
  render(<DispatchDialog item={item} open onOpenChange={close} />)
  const picker = screen.getByRole('combobox', { name: 'Which flow to use' })
  expect(picker).toHaveDisplayValue('Single session')
  expect(rpc.methods()).not.toContain(METHODS.FLOW_GET)
  fireEvent.change(picker, { target: { value: 'builtin:plan-build-review' } })

  expect(await screen.findByText('This flow can dispatch up to 67 sessions.')).toBeInTheDocument()
  expect(screen.getByRole('combobox', { name: 'Reviewer agent' })).toHaveValue('beta')
  expect(screen.getByRole('spinbutton', { name: 'Dispatch limit' })).toHaveValue(67)

  fireEvent.change(screen.getByRole('combobox', { name: 'Planner model' }), { target: { value: 'fast' } })
  fireEvent.change(screen.getByRole('combobox', { name: 'Reviewer model' }), { target: { value: 'thorough' } })
  const start = screen.getByRole('button', { name: 'Start flow' })
  expect(start).toBeDisabled()
  fireEvent.click(screen.getByRole('checkbox', { name: /Beta can push.*Reviewer/ }))
  expect(start).toBeEnabled()

  fireEvent.change(screen.getByRole('spinbutton', { name: 'Dispatch limit' }), { target: { value: '0' } })
  expect(start).toBeDisabled()
  fireEvent.change(screen.getByRole('spinbutton', { name: 'Dispatch limit' }), { target: { value: '22' } })
  const deadline = screen.getByLabelText('Deadline (optional)')
  fireEvent.change(deadline, { target: { value: '2000-01-01T10:30' } })
  expect(start).toBeDisabled()
  fireEvent.change(deadline, { target: { value: '2099-01-01T10:30' } })

  fireEvent.change(screen.getByTestId('dispatch-project'), { target: { value: 'plain' } })
  expect(start).toBeDisabled()
  fireEvent.change(screen.getByTestId('dispatch-project'), { target: { value: 'proj' } })
  fireEvent.click(start)
  await waitFor(() => expect(close).toHaveBeenCalledWith(false))
  expect(rpc.calls.find((call) => call.method === METHODS.FLOW_START)?.params).toEqual({
    todo_id: item.id,
    flow_id: 'builtin:plan-build-review',
    run_id: expect.stringMatching(/^[a-f0-9-]{36}$/),
    project: 'proj',
    limits: { max_dispatches: 22, deadline_ms: new Date('2099-01-01T10:30').getTime() },
    roles: {
      planner: { agent: 'alpha', model: 'fast', no_push: true },
      coder: { agent: 'alpha', no_push: true },
      reviewer: { agent: 'beta', model: 'thorough', no_push: false },
    },
  })
  expect(rpc.methods()).not.toContain(METHODS.TODO_DISPATCH)
})

it('hides the flow choice for nodes without the capability', () => {
  useNodes.getState().setInfo(N, nodeInfo({ capabilities: { ...nodeInfo().capabilities, flow: false } }))
  render(<DispatchDialog item={item} open onOpenChange={vi.fn()} />)
  expect(screen.queryByRole('combobox', { name: 'Which flow to use' })).toBeNull()
  expect(rpc.methods()).not.toContain(METHODS.FLOW_GET)
})

it('requires the confirmation again after switching the agent', async () => {
  const user = userEvent.setup()
  render(<DispatchDialog item={item} open onOpenChange={vi.fn()} />)
  await user.selectOptions(screen.getByRole('combobox', { name: 'Which flow to use' }), 'builtin:plan-build-review')
  const check = await screen.findByRole('checkbox', { name: /Beta can push.*Reviewer/ })
  await user.click(check)
  const agent = screen.getByRole('combobox', { name: 'Reviewer agent' })
  await user.selectOptions(agent, 'alpha')
  await user.selectOptions(agent, 'beta')
  expect(screen.getByRole('checkbox', { name: /Beta can push.*Reviewer/ })).not.toBeChecked()
  act(() => useNodes.getState().patch(N, { conn: 'peer_offline' }))
  expect(screen.getByRole('button', { name: 'Start flow' })).toBeDisabled()
})

function addMirror(...agents: Parameters<typeof mockAgent>[0][]) {
  const entry = useNodes.getState().byId[N]!
  useNodes.setState({ byId: { [N]: { ...entry, agents: [...entry.agents, ...agents.map((agent) => mockAgent(agent))] } } })
}

const mac = { id: 'gamma@m1', label: 'Gamma', host: { node_id: 'm1', name: 'Mac' } }

function macLink(remainingTurns?: number) {
  return {
    node_id: 'm1', name: 'Mac', fingerprint: 'f', online: true, paired_ms: 0,
    ...(remainingTurns === undefined ? {} : { status: { agents: [], enabled: true, name: 'Mac', paused: false, remaining_runs: 1, remaining_turns: remainingTurns } }),
  }
}

async function openFlow() {
  render(<DispatchDialog item={item} open onOpenChange={vi.fn()} />)
  fireEvent.change(screen.getByRole('combobox', { name: 'Which flow to use' }), { target: { value: 'builtin:plan-build-review' } })
  await screen.findByText('This flow can dispatch up to 67 sessions.')
}

it('lists a mirrored agent with its marker and a disabled one with its reason, and sends the mirrored id', async () => {
  addMirror(mac, { id: 'delta@m1', label: 'Delta', status: 'error', host: { node_id: 'm1', name: 'Mac' }, issue: { code: 'host_offline', message: 'offline' } })
  rpc.handlers['mirror.links'] = () => ({ links: [macLink(100)] })
  const user = userEvent.setup()
  await openFlow()
  await user.click(screen.getByTestId('flow-agent-reviewer'))
  const gamma = await screen.findByTestId('flow-agent-reviewer-gamma@m1')
  expect(gamma).toHaveTextContent('Gamma')
  expect(gamma).toHaveTextContent('Mirror')
  const delta = screen.getByTestId('flow-agent-reviewer-delta@m1')
  expect(delta).toHaveAttribute('aria-disabled', 'true')
  expect(delta).toHaveTextContent('Delta')
  expect(delta).toHaveTextContent(/offline/i)
  await user.click(gamma)
  fireEvent.click(await screen.findByRole('checkbox', { name: /Gamma can push.*Reviewer/ }))
  await user.click(screen.getByRole('button', { name: 'Start flow' }))
  await waitFor(() => expect(rpc.methods()).toContain(METHODS.FLOW_START))
  const roles = (rpc.calls.find((call) => call.method === METHODS.FLOW_START)?.params as { roles: Record<string, { agent: string }> }).roles
  expect(roles.reviewer?.agent).toBe('gamma@m1')
  expect(roles.coder?.agent).toBe('alpha')
})

it('explains a mirrored role, and mentions approval only when its mode is not auto', async () => {
  addMirror({ ...mac, modes: [{ id: 'default', label: 'Default', default: true, risk: 'normal' }] })
  const user = userEvent.setup()
  await openFlow()
  expect(screen.queryByTestId('flow-mirror-coder')).toBeNull()
  await user.click(screen.getByTestId('flow-agent-coder'))
  await user.click(await screen.findByTestId('flow-agent-coder-gamma@m1'))
  const note = screen.getByTestId('flow-mirror-coder')
  expect(note).toHaveTextContent("This role's steps run with the agent on Mac. The content of this run goes to that node.")
  expect(note).toHaveTextContent('This role will ask for your approval before every file edit and command. If the agent on Mac has a reviewer, you can let it approve them instead by turning on trust for Mac in Mirror settings.')
  expect(within(note).getByRole('link', { name: 'Mirror' })).toBeInTheDocument()
  expect(screen.queryByTestId('flow-mirror-planner')).toBeNull()
})

it('does not mention approval for a mirrored role whose mode is auto', async () => {
  addMirror({ ...mac, modes: [{ id: 'default', label: 'Default', default: true, risk: 'normal' }, { id: 'auto', label: 'Auto', risk: 'normal', unattended: true }] })
  const user = userEvent.setup()
  await openFlow()
  await user.click(screen.getByTestId('flow-agent-coder'))
  await user.click(await screen.findByTestId('flow-agent-coder-gamma@m1'))
  const note = screen.getByTestId('flow-mirror-coder')
  expect(note).toHaveTextContent("This role's steps run with the agent on Mac.")
  expect(note).not.toHaveTextContent('approval')
})

it('shows what is left of the mirrored node quota, warns when it is short, and never blocks start', async () => {
  addMirror(mac)
  rpc.handlers['mirror.links'] = () => ({ links: [macLink(5)] })
  const user = userEvent.setup()
  await openFlow()
  expect(screen.queryByTestId('flow-quota')).toBeNull()
  await user.click(screen.getByTestId('flow-agent-coder'))
  await user.click(await screen.findByTestId('flow-agent-coder-gamma@m1'))
  const quota = await screen.findByTestId('flow-quota')
  expect(quota).toHaveTextContent('Mac has 5 turns left today for this node.')
  expect(quota).toHaveTextContent('That is fewer than the 67 dispatches this run may need; it may stop part-way and wait for quota.')
  expect(quota).toHaveAttribute('data-short', 'true')
  for (const check of screen.getAllByRole('checkbox')) fireEvent.click(check)
  expect(screen.getByRole('button', { name: 'Start flow' })).toBeEnabled()
})

it('shows the quota without a warning when it is enough', async () => {
  addMirror(mac)
  rpc.handlers['mirror.links'] = () => ({ links: [macLink(500)] })
  const user = userEvent.setup()
  await openFlow()
  await user.click(screen.getByTestId('flow-agent-coder'))
  await user.click(await screen.findByTestId('flow-agent-coder-gamma@m1'))
  const quota = await screen.findByTestId('flow-quota')
  expect(quota).toHaveTextContent('Mac has 500 turns left today for this node.')
  expect(quota).not.toHaveTextContent('fewer')
})

it('shows no quota hint when the other node status is not known yet', async () => {
  addMirror(mac)
  rpc.handlers['mirror.links'] = () => ({ links: [macLink()] })
  const user = userEvent.setup()
  await openFlow()
  await user.click(screen.getByTestId('flow-agent-coder'))
  await user.click(await screen.findByTestId('flow-agent-coder-gamma@m1'))
  await waitFor(() => expect(rpc.methods()).toContain('mirror.links'))
  expect(screen.getByTestId('flow-mirror-coder')).toBeInTheDocument()
  expect(screen.queryByTestId('flow-quota')).toBeNull()
})

it('says "1 turn" in the singular', async () => {
  addMirror(mac)
  rpc.handlers['mirror.links'] = () => ({ links: [macLink(1)] })
  const user = userEvent.setup()
  await openFlow()
  await user.click(screen.getByTestId('flow-agent-coder'))
  await user.click(await screen.findByTestId('flow-agent-coder-gamma@m1'))
  expect(await screen.findByTestId('flow-quota')).toHaveTextContent('Mac has 1 turn left today for this node.')
})

it('keeps the form usable when the mirror connections cannot be read', async () => {
  addMirror(mac)
  rpc.handlers['mirror.links'] = () => { throw new Error('offline') }
  const user = userEvent.setup()
  await openFlow()
  await user.click(screen.getByTestId('flow-agent-coder'))
  await user.click(await screen.findByTestId('flow-agent-coder-gamma@m1'))
  await waitFor(() => expect(rpc.methods()).toContain('mirror.links'))
  expect(screen.queryByTestId('flow-quota')).toBeNull()
  expect(screen.queryByRole('alert')).toBeNull()
  for (const check of screen.getAllByRole('checkbox')) fireEvent.click(check)
  expect(screen.getByRole('button', { name: 'Start flow' })).toBeEnabled()
})

it('preselects a mirrored agent for every role when the node has no local agent, and names the role in the picker', async () => {
  const entry = useNodes.getState().byId[N]!
  useNodes.setState({ byId: { [N]: { ...entry, agents: [mockAgent(mac)] } } })
  await openFlow()
  for (const role of ['planner', 'coder', 'reviewer']) expect(screen.getByTestId(`flow-agent-${role}`)).toHaveAttribute('data-value', 'gamma@m1')
  expect(screen.getByTestId('flow-agent-coder')).toHaveAccessibleName('Builder agent: Gamma, Mirror')
  expect(screen.getByTestId('flow-agent-reviewer')).toHaveAccessibleName('Reviewer agent: Gamma, Mirror')
  expect(screen.getByTestId('flow-mirror-planner')).toBeInTheDocument()
})
