import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import { METHODS } from '@/protocol'
import { RpcCallError } from '@/transport/rpcClient'
import { FakeRpc, rpcError } from '@/test/fakeRpc'
import { builtinFlow, flowRun, gitProject, mockAgent, nodeEntry, nodeInfo, project, todoItem, workspaceBranches } from '@/test/factories'
import { useNodes } from '@/stores/nodes'
import { setRpc } from '@/transport/instance'
import { handleNotification } from '@/features/sync/notifications'
import { resetFlowRuns } from '@/features/flows/service'
import { DispatchDialog } from './DispatchDialog'
import { linkError } from '@/test/fakeTodoDaemon'
import { chooseOption, groupsOf, optionsOf, waitForOption } from '@/test/select'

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

it('shows the rules every agent step will get before the flow is started', async () => {
  const RULES = 'Standing rules from the user. The user wrote or confirmed each of them; follow them in this work:\n- Write the failing test first.\n- Ask before adding a <b>dependency</b>.'
  rpc.handlers[METHODS.TODO_DISPATCH_PREVIEW] = () => ({ first_message: 'x', rules_text: RULES })
  useNodes.setState((s) => ({ byId: { [N]: { ...s.byId[N]!, info: nodeInfo({ capabilities: { ...nodeInfo().capabilities, todo: true, flow: true, worktree: true, rules: true } }) } } }))
  render(<DispatchDialog item={item} open onOpenChange={vi.fn()} />)
  await chooseOption(userEvent, screen.getByRole('combobox', { name: 'Which flow to use' }), 'builtin:plan-build-review')
  await screen.findByRole('button', { name: 'Start flow' })
  const text = await screen.findByTestId('dispatch-rules-text')
  expect(text.textContent).toBe(RULES)
  expect(text.querySelector('b')).toBeNull()
  expect(screen.getByTestId('dispatch-rules-count')).toHaveTextContent('Active rules added to the system prompt: 2')
  expect(screen.getByTestId('dispatch-rules-flow-note')).toHaveTextContent('Every session an agent step of this flow starts gets them')
  expect(rpc.calls.filter((c) => c.method === METHODS.TODO_DISPATCH_PREVIEW).at(-1)?.params).toMatchObject({ id: 't1', project: 'proj' })
  // 走流程时没有选 agent 这一步：不说某个 agent 收不到规则
  expect(screen.queryByTestId('dispatch-rules-unsupported')).toBeNull()
})

it('starts the built-in flow with separate role choices, a computed bound, limits, and explicit no_push confirmation', async () => {
  const close = vi.fn()
  render(<DispatchDialog item={item} open onOpenChange={close} />)
  const picker = screen.getByRole('combobox', { name: 'Which flow to use' })
  expect(picker).toHaveTextContent(/^Single session$/)
  expect(rpc.methods()).not.toContain(METHODS.FLOW_GET)
  await chooseOption(userEvent, picker, 'builtin:plan-build-review')

  expect(await screen.findByText('This flow can dispatch up to 67 sessions.')).toBeInTheDocument()
  expect(screen.getByRole('combobox', { name: 'Reviewer agent' })).toHaveAttribute('data-value', 'beta')
  expect(screen.getByRole('spinbutton', { name: 'Dispatch limit' })).toHaveValue(67)

  await chooseOption(userEvent, screen.getByRole('combobox', { name: 'Planner model' }), 'fast')
  await chooseOption(userEvent, screen.getByRole('combobox', { name: 'Reviewer model' }), 'thorough')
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

  await chooseOption(userEvent, screen.getByTestId('dispatch-project'), 'plain')
  expect(start).toBeDisabled()
  await chooseOption(userEvent, screen.getByTestId('dispatch-project'), 'proj')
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
  await chooseOption(user, screen.getByRole('combobox', { name: 'Which flow to use' }), 'builtin:plan-build-review')
  const check = await screen.findByRole('checkbox', { name: /Beta can push.*Reviewer/ })
  await user.click(check)
  const agent = screen.getByRole('combobox', { name: 'Reviewer agent' })
  await chooseOption(user, agent, 'alpha')
  await chooseOption(user, agent, 'beta')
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
  await chooseOption(userEvent, screen.getByRole('combobox', { name: 'Which flow to use' }), 'builtin:plan-build-review')
  await screen.findByText('This flow can dispatch up to 67 sessions.')
}

it('lists ready local agents in node order while preselecting by id and differ_from', async () => {
  useNodes.getState().setAgents(N, [
    mockAgent({ id: 'beta', label: 'Beta' }),
    mockAgent({ id: 'offline', status: 'loading' }),
    mockAgent({ id: 'alpha', label: 'Alpha' }),
  ], 'locals')
  await openFlow()
  const planner = screen.getByRole('combobox', { name: 'Planner agent' })
  expect((await optionsOf(userEvent, planner)).map((o) => o.label)).toEqual(['Beta', 'Alpha'])
  expect(planner).toHaveAttribute('data-value', 'alpha')
  expect(screen.getByRole('combobox', { name: 'Reviewer agent' })).toHaveAttribute('data-value', 'beta')
})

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

it('groups the flows into built-in templates and your flows below the single session', async () => {
  useNodes.getState().patch(N, { info: nodeInfo({ capabilities: { ...nodeInfo().capabilities, todo: true, flow: true, flow_routing: true, worktree: true } }) })
  rpc.handlers[METHODS.FLOW_LIST] = () => ({ flows: [builtinFlow(), builtinFlow({ id: 'mine', name: 'My flow', builtin: false })] })
  render(<DispatchDialog item={item} open onOpenChange={vi.fn()} />)
  const picker = screen.getByRole('combobox', { name: 'Which flow to use' })
  await waitForOption(userEvent, picker, 'My flow')
  expect((await optionsOf(userEvent, picker))[0]?.label).toBe('Single session')
  expect(await groupsOf(userEvent, picker)).toEqual([['Built-in templates', ['Plan, build, review']], ['Your flows', ['My flow']]])
})

it('shows the saved mirror mode and quota alongside a missing check', async () => {
  addMirror({ ...mac, modes: [{ id: 'default', label: 'Default', default: true, risk: 'normal' }, { id: 'auto', label: 'Auto', risk: 'normal', unattended: true }],
    options: [{ id: 'no_push', kind: 'bool', label: 'No push', default: true }] })
  useNodes.getState().patch(N, { info: nodeInfo({ capabilities: { ...nodeInfo().capabilities, todo: true, flow: true, flow_routing: true, worktree: true } }) })
  const saved = builtinFlow({ id: 'mine', name: 'My flow', builtin: false, roles: { coder: { agent: mac.id, mode: 'default' } },
    body: [{ kind: 'agent', id: 'build', role: 'coder', prompt: 'Build' }, { kind: 'check', id: 'test', name: 'lint' }] })
  rpc.handlers[METHODS.FLOW_LIST] = () => ({ flows: [saved] })
  rpc.handlers[METHODS.FLOW_GET] = () => saved
  rpc.handlers[METHODS.FLOW_CHECKS] = () => ({ checks: [] })
  rpc.handlers[METHODS.MIRROR_LINKS] = () => ({ links: [macLink(100)] })
  render(<DispatchDialog item={item} open onOpenChange={vi.fn()} />)
  await waitForOption(userEvent, screen.getByRole('combobox', { name: 'Which flow to use' }), 'My flow')
  await chooseOption(userEvent, screen.getByRole('combobox', { name: 'Which flow to use' }), 'mine')
  expect(await screen.findByText(/Missing checks.*lint/)).toBeVisible()
  expect(screen.getByTestId('flow-mirror-coder')).toHaveTextContent('approval')
  expect(await screen.findByTestId('flow-quota')).toHaveTextContent('100')
  expect(screen.getByRole('button', { name: 'Start flow' })).toBeDisabled()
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
  // 换项目后的检查列表由测试放行，好看到载入中的那一刻
  let release = (): void => {}
  const nextChecks = new Promise<void>(r => { release = r })
  rpc.handlers[METHODS.FLOW_CHECKS] = async p => {
    if ((p as { project: string }).project === 'proj') return { checks: [] }
    await nextChecks
    return { checks: [{ project: 'next', name: 'test', command: ['cargo', 'test'], timeout_ms: 600000 }] }
  }
  render(<DispatchDialog item={item} open onOpenChange={vi.fn()} />)
  expect((await waitForOption(userEvent, screen.getByRole('combobox', { name: 'Which flow to use' }), /Broken.*Needs changes/)).disabled).toBe(true)
  expect(screen.getByText(/Edit this flow before using it/)).toHaveAttribute('role', 'alert')
  expect(screen.getByRole('link', { name: 'Broken' })).toHaveAttribute('href', '/flows/nnnnnnnn/bad')
  await chooseOption(userEvent, screen.getByRole('combobox', { name: 'Which flow to use' }), 'mine')
  expect(await screen.findByText(/Missing checks.*test/)).toBeVisible()
  expect(screen.getByText(/Up to 3 judgment calls.*42/)).toBeVisible()
  expect(screen.getByRole('spinbutton', { name: 'Dispatch limit' })).toHaveValue(1)
  const start = screen.getByRole('button', { name: 'Start flow' })
  expect(start).toBeDisabled()
  await chooseOption(userEvent, screen.getByTestId('dispatch-project'), 'next')
  expect(start).toBeDisabled()
  release()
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
  await waitForOption(userEvent, screen.getByRole('combobox', { name: 'Which flow to use' }), 'My flow')
  await chooseOption(userEvent, screen.getByRole('combobox', { name: 'Which flow to use' }), 'mine')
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
  await waitForOption(userEvent, screen.getByRole('combobox', { name: 'Which flow to use' }), 'My flow')
  await chooseOption(userEvent, screen.getByRole('combobox', { name: 'Which flow to use' }), 'mine')
  await screen.findByRole('button', { name: 'Start flow' })
  act(() => handleNotification(N, METHODS.FLOW_CHANGED, { id: 'mine', deleted: false, flow: { ...saved, updated_ms: 9, errors: [{ code: 'role' }] } }))
  expect(screen.getByText(/Edit this flow before using it/)).toHaveAttribute('role', 'alert')
  expect(screen.getByRole('link', { name: 'My flow' })).toHaveAttribute('href', '/flows/nnnnnnnn/mine')
  expect(screen.queryByRole('button', { name: 'Start flow' })).toBeNull()
})

it('starts a flow from the node’s default base unless another one is picked', async () => {
  rpc.handlers['workspace.branches'] = () => workspaceBranches()
  const starts = () => rpc.calls.filter((c) => c.method === METHODS.FLOW_START).map((c) => c.params as Record<string, unknown>)
  rpc.handlers[METHODS.FLOW_START] = () => { throw rpcError('internal') }
  render(<DispatchDialog item={item} open onOpenChange={vi.fn()} />)
  await chooseOption(userEvent, screen.getByRole('combobox', { name: 'Which flow to use' }), 'builtin:plan-build-review')
  await screen.findByRole('button', { name: 'Start flow' })
  await waitFor(() => expect(screen.getByTestId('dispatch-base-note')).toHaveAttribute('data-kind', 'remote'))
  fireEvent.click(screen.getByRole('checkbox', { name: /Beta can push.*Reviewer/ }))
  const start = screen.getByRole('button', { name: 'Start flow' })
  await waitFor(() => expect(start).toBeEnabled())
  fireEvent.click(start)
  await waitFor(() => expect(starts()).toHaveLength(1))
  expect(starts()[0]).not.toHaveProperty('base')
  await chooseOption(userEvent, screen.getByTestId('dispatch-base'), 'dev')
  await waitFor(() => expect(start).toBeEnabled())
  fireEvent.click(start)
  await waitFor(() => expect(starts()).toHaveLength(2))
  expect(starts()[1]).toMatchObject({ base: 'dev' })
  expect(screen.getByTestId('dispatch-base')).toHaveAttribute('data-value', 'dev')
})

async function openFlowWithBase() {
  render(<DispatchDialog item={item} open onOpenChange={vi.fn()} />)
  await chooseOption(userEvent, screen.getByRole('combobox', { name: 'Which flow to use' }), 'builtin:plan-build-review')
  fireEvent.click(await screen.findByRole('checkbox', { name: /Beta can push.*Reviewer/ }))
  const start = screen.getByRole('button', { name: 'Start flow' })
  await waitFor(() => expect(start).toBeEnabled())
  return start
}

const flowStarts = () => rpc.calls.filter((c) => c.method === METHODS.FLOW_START).map((c) => c.params as { run_id: string; base?: string })

it('says on the flow path that uncommitted changes stay behind', async () => {
  rpc.handlers['workspace.branches'] = () => workspaceBranches()
  useNodes.getState().patch(N, { projects: [gitProject('proj', { dirty: true })] })
  await openFlowWithBase()
  expect(screen.getByTestId('dispatch-base-dirty')).toHaveTextContent('Uncommitted changes in the project directory are not carried over.')
})

it('retries a lost flow start with the same run id, and takes a new one when the base changes', async () => {
  rpc.handlers['workspace.branches'] = () => workspaceBranches()
  rpc.handlers[METHODS.FLOW_START] = () => { throw linkError('timeout') }
  const start = await openFlowWithBase()
  await chooseOption(userEvent, screen.getByTestId('dispatch-base'), 'dev')
  fireEvent.click(start)
  await waitFor(() => expect(flowStarts()).toHaveLength(1))
  await waitFor(() => expect(start).toBeEnabled())
  fireEvent.click(start)
  await waitFor(() => expect(flowStarts()).toHaveLength(2))
  expect(flowStarts()[1]!.run_id).toBe(flowStarts()[0]!.run_id)
  await waitFor(() => expect(start).toBeEnabled())
  await chooseOption(userEvent, screen.getByTestId('dispatch-base'), 'main')
  fireEvent.click(start)
  await waitFor(() => expect(flowStarts()).toHaveLength(3))
  expect(flowStarts()[2]).toMatchObject({ base: 'main' })
  expect(flowStarts()[2]!.run_id).not.toBe(flowStarts()[0]!.run_id)
})

it('says the base does not exist and reads the branch list again when a flow start is refused for it', async () => {
  rpc.handlers['workspace.branches'] = () => workspaceBranches()
  rpc.handlers[METHODS.FLOW_START] = () => { throw rpcError('invalid', undefined, 'bad_base') }
  const start = await openFlowWithBase()
  await chooseOption(userEvent, screen.getByTestId('dispatch-base'), 'dev')
  const reads = () => rpc.calls.filter((c) => c.method === 'workspace.branches').length
  const before = reads()
  fireEvent.click(start)
  expect(await screen.findByText('That base does not exist in the repository.')).toHaveAttribute('role', 'alert')
  await waitFor(() => expect(reads()).toBe(before + 1))
  expect(screen.getByTestId('dispatch-base')).toHaveAttribute('data-value', 'dev')
})
