import { act, fireEvent, render, screen, waitFor } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import { METHODS } from '@/protocol'
import { RpcCallError } from '@/transport/rpcClient'
import { FakeRpc, rpcError } from '@/test/fakeRpc'
import { builtinFlow, flowRun, gitProject, mockAgent, nodeEntry, nodeInfo, project, todoItem } from '@/test/factories'
import { useNodes } from '@/stores/nodes'
import { setRpc } from '@/transport/instance'
import { handleNotification } from '@/features/sync/notifications'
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

it('does not offer a mirrored agent for a role', async () => {
  const entry = useNodes.getState().byId[N]!
  useNodes.setState({ byId: { [N]: { ...entry, agents: [...entry.agents, mockAgent({ id: 'gamma@m1', label: 'Gamma · Mac', host: { node_id: 'm1', name: 'Mac' } })] } } })
  render(<DispatchDialog item={item} open onOpenChange={vi.fn()} />)
  fireEvent.change(screen.getByRole('combobox', { name: 'Which flow to use' }), { target: { value: 'builtin:plan-build-review' } })
  const reviewer = await screen.findByRole('combobox', { name: 'Reviewer agent' })
  const options = Array.from(reviewer.querySelectorAll('option')).map((o) => o.getAttribute('value'))
  expect(options).toEqual(['alpha', 'beta'])
})

it('lists saved flows, disables invalid ones, checks nested commands on project change and shows judgment limits', async () => {
  const info = nodeInfo({ capabilities: { ...nodeInfo().capabilities, flow: true, flow_routing: true, worktree: true }, judge: { backends: [], daily_calls: 42, flow: 'local' } })
  useNodes.getState().patch(N, { info, projects: [gitProject('proj'), gitProject('next')] })
  const saved = builtinFlow({ id: 'mine', name: 'My flow', builtin: false, roles: { writer: { agent: 'alpha' } },
    bounds: { max_dispatches: 0, max_parallel: 1, max_judge_calls: 3 }, body: [
      { kind: 'choice', id: 'branch', branches: [], otherwise: [
        { kind: 'check', id: 'check', name: 'test' }, { kind: 'judge', id: 'judge', question: 'Ready?', values: ['yes', 'no'] },
      ] },
    ] })
  rpc.handlers[METHODS.FLOW_LIST] = () => ({ flows: [template, saved, { ...saved, id: 'bad', name: 'Broken', errors: [{ code: 'id' }] }] })
  rpc.handlers[METHODS.FLOW_GET] = () => saved
  rpc.handlers[METHODS.FLOW_CHECKS] = p => ({ checks: (p as { project: string }).project === 'proj' ? [] : [
    { project: 'next', name: 'test', command: ['cargo', 'test'], timeout_ms: 600000 },
  ] })
  render(<DispatchDialog item={item} open onOpenChange={vi.fn()} />)
  expect(await screen.findByRole('option', { name: /Broken.*Needs changes/ })).toBeDisabled()
  expect(screen.getByText(/Edit this flow before using it/)).toHaveAttribute('role', 'alert')
  expect(screen.getByRole('link', { name: 'Broken' })).toHaveAttribute('href', '/flows/nnnnnnnn/bad')
  fireEvent.change(screen.getByRole('combobox', { name: 'Which flow to use' }), { target: { value: 'mine' } })
  expect(await screen.findByText(/Missing checks.*test/)).toBeVisible()
  expect(screen.getByText(/Up to 3 judgment calls.*42/)).toBeVisible()
  expect(screen.getByRole('spinbutton', { name: 'Dispatch limit' })).toHaveValue(1)
  const start = screen.getByRole('button', { name: 'Start flow' })
  expect(start).toBeDisabled()
  fireEvent.change(screen.getByTestId('dispatch-project'), { target: { value: 'next' } })
  expect(start).toBeDisabled()
  expect(await screen.findByText('cargo test')).toBeVisible()
  expect(screen.getByText(/without agent permission/)).toBeVisible()
  expect(start).toBeEnabled()
  act(() => useNodes.getState().patch(N, { info: { ...info, judge: undefined } }))
  expect(start).toBeDisabled()
  expect(screen.getByRole('link', { name: /backend settings/ })).toHaveAttribute('href', '/n/nnnnnnnn/settings?tab=twin')
  act(() => useNodes.getState().patch(N, { info }))
  rpc.handlers[METHODS.FLOW_START] = () => { throw new RpcCallError('rpc', '', { code: -1, message: '', data: {
    code: 'invalid', field: 'checks', reason: 'undefined', names: ['format', 'lint'],
  } }) }
  fireEvent.click(start)
  expect(await screen.findByText(/Missing checks.*format, lint/)).toBeVisible()
  rpc.handlers[METHODS.FLOW_START] = () => { throw rpcError('invalid', 'judge', 'not_configured') }
  fireEvent.click(start)
  expect(await screen.findByRole('link', { name: /backend settings/ })).toHaveAttribute('href', '/n/nnnnnnnn/settings?tab=twin')
  expect(start).toBeDisabled()
  await waitFor(() => expect(rpc.calls.find(c => c.method === METHODS.FLOW_START)?.params).toMatchObject({ flow_id: 'mine', project: 'next' }))
})

it.each(['warnings', 'errors'])('checks the fetched flow for %s even if the summary is clean', async key => {
  const info = nodeInfo({ capabilities: { ...nodeInfo().capabilities, todo: true, flow: true, flow_routing: true, worktree: true } })
  useNodes.getState().patch(N, { info })
  const saved = builtinFlow({ id: 'mine', builtin: false, name: 'My flow', roles: { author: { agent: 'alpha' } },
    body: [{ id: 'write', kind: 'agent', prompt: 'Write', role: 'author' }] })
  rpc.handlers[METHODS.FLOW_LIST] = () => ({ flows: [saved] })
  rpc.handlers[METHODS.FLOW_GET] = () => ({ ...saved, [key]: [{ code: 'new_issue' }] })
  render(<DispatchDialog item={item} open onOpenChange={vi.fn()} />)
  await screen.findByRole('option', { name: 'My flow' })
  fireEvent.change(screen.getByRole('combobox', { name: 'Which flow to use' }), { target: { value: 'mine' } })
  expect(await screen.findByText(/this version does not understand \(new_issue\)/)).toBeVisible()
  const start = screen.getByRole('button', { name: 'Start flow' })
  if (key === 'warnings') {
    expect(start).toBeEnabled()
    fireEvent.click(start)
    await waitFor(() => expect(rpc.methods()).toContain(METHODS.FLOW_START))
  } else {
    expect(start).toBeDisabled()
    expect(screen.getByText(/Edit this flow before using it/)).toHaveAttribute('role', 'alert')
    expect(screen.getByRole('link', { name: 'My flow' })).toHaveAttribute('href', '/flows/nnnnnnnn/mine')
    expect(screen.queryByText('Could not load a valid flow template.')).toBeNull()
  }
})

it('renders one linked alert when an already selected flow becomes invalid', async () => {
  const info = nodeInfo({ capabilities: { ...nodeInfo().capabilities, todo: true, flow: true, flow_routing: true, worktree: true } })
  useNodes.getState().patch(N, { info })
  const saved = builtinFlow({ id: 'mine', builtin: false, name: 'My flow' })
  rpc.handlers[METHODS.FLOW_LIST] = () => ({ flows: [saved] })
  rpc.handlers[METHODS.FLOW_GET] = () => saved
  render(<DispatchDialog item={item} open onOpenChange={vi.fn()} />)
  await screen.findByRole('option', { name: 'My flow' })
  fireEvent.change(screen.getByRole('combobox', { name: 'Which flow to use' }), { target: { value: 'mine' } })
  await screen.findByRole('button', { name: 'Start flow' })
  act(() => handleNotification(N, METHODS.FLOW_CHANGED, { id: 'mine', deleted: false, flow: { ...saved, updated_ms: 9, errors: [{ code: 'role' }] } }))
  expect(screen.getByText(/Edit this flow before using it/)).toHaveAttribute('role', 'alert')
  expect(screen.getByRole('link', { name: 'My flow' })).toHaveAttribute('href', '/flows/nnnnnnnn/mine')
  expect(screen.queryByRole('button', { name: 'Start flow' })).toBeNull()
})
