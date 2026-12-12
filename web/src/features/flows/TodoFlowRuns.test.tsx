import { act, render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import { METHODS, type FlowRun, type FlowRunGetResult } from '@/protocol'
import { handleNotification } from '@/features/sync/notifications'
import { useTodos } from '@/features/todos/store'
import { TodoDetailPane } from '@/features/todos/ui/TodoDetailPane'
import { useNodes } from '@/stores/nodes'
import { setRpc } from '@/transport/instance'
import { FakeRpc } from '@/test/fakeRpc'
import { builtinFlow, flowExec, flowRun, mockAgent, nodeEntry, nodeInfo, todoItem } from '@/test/factories'
import { resetFlowRuns } from './service'

vi.mock('@tanstack/react-router', async (orig) => (await import('@/test/routerMock')).mockRouter(await orig<object>(), vi.fn(), {}))

const N = 'a'.repeat(32)
const flow = builtinFlow()
let rpc: FakeRpc

beforeEach(() => {
  rpc = new FakeRpc()
  setRpc(rpc)
  resetFlowRuns()
  useNodes.setState({ byId: { [N]: nodeEntry({ id: N, info: nodeInfo({ capabilities: { ...nodeInfo().capabilities, todo: true, flow: true, flow_routing: true } }) }) }, order: [N], loaded: true })
  useTodos.setState({ nodes: {}, outbox: [] })
  useTodos.getState().setCache(N, [todoItem({ id: 't1', runs: ['r1'] })])
  rpc.handlers[METHODS.TODO_HISTORY] = () => ({ events: [], has_more: false })
})

afterEach(() => setRpc(null))

it('shows the run on the to-do detail, pages the snapshot, and replaces exec and run records live', async () => {
  const run = flowRun({ dispatches: 2, last_seq: 3, hold: 'capacity' })
  const at = [{ node: 'each', index: 2 }, { node: 'work', index: 3 }]
  const build = flowExec({ seq: 3, node: 'build', attempt: 2, at, session_id: 'sess_build' })
  rpc.handlers[METHODS.FLOW_RUN_GET] = (params) => (params as { after_seq?: number }).after_seq === 2
    ? { run, flow, execs: [build], has_more: false }
    : { run, flow, execs: [flowExec({ status: 'ok' }), flowExec({ seq: 2, node: 'approve', status: 'waiting' })], has_more: true }
  render(<TodoDetailPane node="aaaaaaaa" todo="t1" />)
  const outline = await screen.findByRole('list', { name: 'Flow outline' })
  expect(outline).toHaveTextContent('Plan')
  expect(outline).toHaveTextContent('Succeeded')
  expect(outline).toHaveTextContent('Waiting')
  const loop = within(outline).getByText('Build and review').closest('li')
  expect(loop).toContainElement(within(outline).getByText('Build'))
  expect(loop).toHaveTextContent('Item 2')
  expect(loop).toHaveTextContent('Round 3')
  expect(loop).toHaveTextContent('Attempt 2')
  expect(within(outline).getByRole('link', { name: /open session/i })).toHaveAttribute('href', '/n/aaaaaaaa/s/sess_build')
  expect(screen.getByText('2 of 74 dispatches used')).toBeInTheDocument()
  expect(screen.getByText('Waiting for a session slot.')).toBeInTheDocument()
  expect(rpc.calls.filter((call) => call.method === METHODS.FLOW_RUN_GET).map((call) => call.params)).toEqual([{ id: 'r1' }, { id: 'r1', after_seq: 2 }])

  act(() => {
    handleNotification(N, METHODS.FLOW_RUN_EXEC, { run_id: run.id, exec: { ...build, status: 'failed' } })
    handleNotification(N, METHODS.FLOW_RUN_CHANGED, { run: { ...run, status: 'paused', hold: null, pause: { reason: 'limit' }, dispatches: 3 } })
  })
  expect(within(outline).getByText('Failed')).toBeInTheDocument()
  expect(within(outline).queryByText('Running')).toBeNull()
  expect(within(outline).getAllByText('Attempt 2')).toHaveLength(1)
  expect(screen.getByText('3 of 74 dispatches used')).toBeInTheDocument()
  expect(screen.getByRole('button', { name: 'Resume run' })).toBeEnabled()
  expect(screen.queryByText('Waiting for a session slot.')).toBeNull()
})

it('keeps notifications that arrive while the run snapshot is in flight', async () => {
  const run = flowRun({ last_seq: 1, dispatches: 1 })
  let finish: (page: FlowRunGetResult) => void = () => {}
  rpc.handlers[METHODS.FLOW_RUN_GET] = () => new Promise<FlowRunGetResult>((resolve) => { finish = resolve })
  render(<TodoDetailPane node={N} todo="t1" />)
  await waitFor(() => expect(rpc.methods()).toContain(METHODS.FLOW_RUN_GET))
  await act(async () => {
    handleNotification(N, METHODS.FLOW_RUN_EXEC, { run_id: run.id, exec: flowExec({ status: 'ok' }) })
    handleNotification(N, METHODS.FLOW_RUN_CHANGED, { run: { ...run, status: 'done' } })
    finish({ run, flow, execs: [flowExec()], has_more: false })
  })
  expect(screen.getByText('Finished')).toBeInTheDocument()
  expect(within(screen.getByRole('list', { name: 'Flow outline' })).getByText('Succeeded')).toBeInTheDocument()
})

it('pauses and cancels using the run id', async () => {
  const user = userEvent.setup()
  const run = flowRun()
  rpc.handlers[METHODS.FLOW_RUN_GET] = () => ({ run, flow, execs: [], has_more: false })
  rpc.handlers[METHODS.FLOW_RUN_PAUSE] = () => ({ ...run, status: 'paused', pause: { reason: 'user' } })
  rpc.handlers[METHODS.FLOW_RUN_CANCEL] = () => ({ ...run, status: 'cancelled' })
  render(<TodoDetailPane node={N} todo="t1" />)
  await user.click(await screen.findByRole('button', { name: 'Pause run' }))
  expect(await screen.findByText('Paused by a person')).toBeInTheDocument()
  await user.click(screen.getByRole('button', { name: 'Cancel run' }))
  await user.click(within(screen.getByRole('dialog')).getByRole('button', { name: 'Cancel run' }))
  await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull())
  expect(screen.getByText('Cancelled')).toBeInTheDocument()
  expect(rpc.calls.find((call) => call.method === METHODS.FLOW_RUN_PAUSE)?.params).toEqual({ id: run.id })
  expect(rpc.calls.find((call) => call.method === METHODS.FLOW_RUN_CANCEL)?.params).toEqual({ id: run.id })
})

it('hides the run on a node that no longer advertises flows', () => {
  useNodes.getState().setInfo(N, nodeInfo({ capabilities: { ...nodeInfo().capabilities, todo: true, flow: false } }))
  render(<TodoDetailPane node={N} todo="t1" />)
  expect(screen.queryByTestId('flow-run')).toBeNull()
  expect(rpc.methods()).not.toContain(METHODS.FLOW_RUN_GET)
})

it('shows nested branch outcomes, question answers, plain check output, judge reasons and future step status', async () => {
  const run = flowRun({ flow_id: 'mine', hold: 'judge' })
  const snapshot = builtinFlow({ id: 'mine', body: [
    { kind: 'choice', id: 'branch', branches: [{ title: 'Fast', when: { all: [] }, body: [
      { kind: 'check', id: 'test', name: 'lint' }, { kind: 'judge', id: 'judge', question: 'Ready?', values: ['yes', 'no'] },
      { kind: 'gate', id: 'ask', form: 'question', note: 'Ship?', options: [{ value: 'ok', label: 'Proceed' }] },
    ] }] },
  ] })
  rpc.handlers[METHODS.FLOW_RUN_GET] = () => ({ run, flow: { ...snapshot, body: [...snapshot.body, { kind: 'future', id: 'future' }] }, has_more: false, execs: [
    flowExec({ status: 'ok', node: 'branch', branch: 1 }),
    flowExec({ status: 'ok', seq: 2, node: 'test', outputs: { result: 'fail', output: '<img src=x>' } }),
    flowExec({ status: 'ok', seq: 3, node: 'judge', outputs: { value: 'yes', reason: '<script>raw</script>' } }),
    flowExec({ status: 'ok', seq: 4, node: 'ask', outputs: { choice: 'ok', answer: 'answer text' } }),
    flowExec({ status: 'failed', seq: 5, node: 'future' }),
  ] })
  render(<TodoDetailPane node={N} todo="t1" />)
  const list = await screen.findByRole('list', { name: 'Flow outline' })
  for (const text of ['Fast', 'Took this branch', 'lint', 'Did not pass', 'yes', '<script>raw</script>', 'Ship?', 'Proceed', 'answer text', 'A step this version does not understand', 'Failed']) expect(list).toHaveTextContent(text)
  expect(screen.getByText(/Waiting for the judgment/)).toBeVisible()
  await userEvent.setup().click(screen.getByText('Command output'))
  expect(screen.getByRole('region', { name: 'Command output' })).toHaveTextContent('<img src=x>')
  expect(list.querySelector('script,img')).toBeNull()
  act(() => handleNotification(N, METHODS.FLOW_RUN_CHANGED, { run: { ...run, status: 'paused', pause: { node: 'test', reason: 'check', detail: 'undefined' } } }))
  expect(screen.getByText(/Missing checks.*lint/)).toBeVisible()
  expect(screen.getByText(/anycon flow check set/)).toBeVisible()
  act(() => handleNotification(N, METHODS.FLOW_RUN_CHANGED, { run: { ...run, status: 'paused', pause: { node: 'test', reason: 'check', detail: 'spawn' } } }))
  expect(screen.getByText('The check command could not start.')).toBeVisible()
  act(() => handleNotification(N, METHODS.FLOW_RUN_CHANGED, { run: { ...run, status: 'paused', pause: { node: 'judge', reason: 'judge', detail: 'not_configured' } } }))
  expect(screen.getByText(/This flow needs a judgment backend/)).toBeVisible()
  expect(screen.getByRole('link', { name: /backend settings/ })).toHaveAttribute('href', '/n/aaaaaaaa/settings?tab=twin')
  act(() => handleNotification(N, METHODS.FLOW_RUN_CHANGED, { run: { ...run, status: 'paused', pause: { node: 'judge', reason: 'judge', detail: 'budget' } } }))
  expect(screen.getByText(/daily judgment call limit/)).toBeVisible()
})

it('only dims the other branches once a branch has been taken', async () => {
  const run = flowRun({ flow_id: 'mine' })
  const snapshot = builtinFlow({ id: 'mine', body: [
    { kind: 'choice', id: 'route', branches: [
      { title: 'Alpha', when: { all: [] } }, { title: 'Beta', when: { all: [] } },
    ] },
  ] })
  rpc.handlers[METHODS.FLOW_RUN_GET] = () => ({ run, flow: snapshot, execs: [], has_more: false })
  render(<TodoDetailPane node={N} todo="t1" />)
  expect(await screen.findByText('Alpha')).not.toHaveClass('text-fg-muted')
  expect(screen.getByText('Beta')).not.toHaveClass('text-fg-muted')
  act(() => handleNotification(N, METHODS.FLOW_RUN_EXEC, { run_id: run.id, exec: flowExec({ node: 'route', status: 'ok', branch: 1 }) }))
  expect(await screen.findByText('Took this branch')).toBeVisible()
  expect(screen.getByText('Beta')).toHaveClass('text-fg-muted')
})

const mirroredRun = (pause: FlowRun['pause']) => flowRun({
  status: 'paused', pause, roles: { coder: { agent: 'claude@m1', mode: 'default', no_push: true } },
})

async function showPause(pause: FlowRun['pause'], listed: boolean) {
  const run = mirroredRun(pause)
  useNodes.setState({ byId: { [N]: { ...useNodes.getState().byId[N]!, agents: listed ? [mockAgent({ id: 'claude@m1', host: { node_id: 'm1', name: 'Mac' } })] : [] } } })
  rpc.handlers[METHODS.FLOW_RUN_GET] = () => ({ run, flow, execs: [], has_more: false })
  render(<TodoDetailPane node="aaaaaaaa" todo="t1" />)
  return screen.findByTestId('flow-run')
}

it.each([
  ['not_ready', undefined, true, 'the agent on Mac is not available', 'Waiting for the agent on Mac to become available. The run normally continues by itself when it does; you can also resume it.'],
  ['offline', undefined, false, 'the agent on the other node is not available', 'Waiting for the agent on the other node to become available. The run normally continues by itself when it does; you can also resume it.'],
  ['refused', 1_800_000_000_000, true, 'Mac refused this step', 'Mac refused this step (scope, capacity or quota). It will be tried again at '],
  ['refused', undefined, true, 'Mac refused this step', 'Mac refused this step (scope, capacity or quota). Resume the run when that is sorted out.'],
  ['refused', undefined, false, 'the other node refused this step', 'The other node refused this step (scope, capacity or quota). Resume the run when that is sorted out.'],
])('describes an unavailable mirrored agent in the run detail (%s, retry %s, listed %s)', async (detail, resume_at_ms, listed, label, hint) => {
  const card = await showPause({ reason: 'agent_unavailable', node: 'build', detail, ...(resume_at_ms === undefined ? {} : { resume_at_ms }) }, listed)
  await waitFor(() => expect(card).toHaveTextContent(label))
  await waitFor(() => expect(card).toHaveTextContent(hint))
  expect(within(card).getByRole('button', { name: 'Resume run' })).toBeInTheDocument()
})

it('shows the Auto mode recovery hint below the existing pause reason once the agent list loads', async () => {
  const run = flowRun({
    status: 'paused', pause: { reason: 'error', detail: 'invalid_settings', node: 'build' },
    roles: { coder: { agent: 'claude@m1', mode: 'auto', no_push: true } },
  })
  rpc.handlers[METHODS.FLOW_RUN_GET] = () => ({ run, flow, execs: [], has_more: false })
  useNodes.setState({ byId: { [N]: { ...useNodes.getState().byId[N]!, agents: [], agentsLoaded: false } } })
  render(<TodoDetailPane node="aaaaaaaa" todo="t1" />)
  const card = within(await screen.findByTestId('flow-run'))
  const reason = await card.findByText('a step failed too many times · build')
  const hint = /The agent on Mac can't use Auto mode right now/
  expect(card.queryByText(hint)).toBeNull()

  const agent = mockAgent({ id: 'claude@m1', host: { node_id: 'm1', name: 'Mac' } })
  act(() => useNodes.getState().setAgents(N, [agent], 'missing-auto'))
  expect(reason.nextElementSibling).toBe(card.getByText(hint))
  act(() => useNodes.getState().setAgents(N, [{ ...agent, modes: [{ id: 'auto', label: 'Auto', risk: 'normal' }] }], 'has-auto'))
  expect(card.queryByText(hint)).toBeNull()
  expect(reason).toBeInTheDocument()
})
