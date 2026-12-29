import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import { METHODS } from '@/protocol'
import { handleNotification } from '@/features/sync/notifications'
import { resetFlowRuns, syncFlowRuns } from '@/features/flows/service'
import { useTodos } from '@/features/todos/store'
import { useNodes } from '@/stores/nodes'
import { usePrefs } from '@/stores/prefs'
import { useSessions } from '@/stores/sessions'
import { useEnroll } from '@/stores/enroll'
import { setRpc } from '@/transport/instance'
import { FakeRpc } from '@/test/fakeRpc'
import { builtinFlow, flowExec, flowRun, mockAgent, nodeEntry, nodeInfo, todoItem } from '@/test/factories'
import { mirrorLink } from '@/test/fakeMirrorDaemon'
import { InboxPage } from '@/pages/InboxPage'
import { inboxNowCountFromStores } from '../model'

vi.mock('@tanstack/react-router', async (orig) => (await import('@/test/routerMock')).mockRouter(await orig<object>(), vi.fn(), {}, { pathname: '/inbox' }))

const N = 'a'.repeat(32)
const info = nodeInfo({ capabilities: { ...nodeInfo().capabilities, todo: true, flow: true, flow_routing: true } })
const gate = flowRun({ status: 'waiting', gate: { node: 'approve', seq: 2, form: 'review' } })
let rpc: FakeRpc

beforeEach(() => {
  rpc = new FakeRpc()
  setRpc(rpc)
  resetFlowRuns()
  useNodes.setState({ byId: { [N]: nodeEntry({ id: N, info }) }, order: [N], loaded: true })
  usePrefs.setState({ sidebarNodes: null, sidebarSpace: null })
  useSessions.setState({ list: {}, pending: {}, open: {} })
  useEnroll.setState({ items: {}, resolved: {} })
  useTodos.setState({ nodes: {}, outbox: [] })
  useTodos.getState().setCache(N, [todoItem({ id: 't1', title: 'Fix the redirect' })])
  rpc.handlers[METHODS.FLOW_RUNS] = () => ({ runs: [gate], has_more: false })
  rpc.handlers[METHODS.FLOW_RUN_GET] = () => ({
    run: gate,
    flow: builtinFlow(),
    execs: [flowExec({ seq: 2, node: 'approve', status: 'waiting', draft: [
      { title: 'Route', what: 'Change the route', done_when: 'Redirects' },
      { title: 'Logs', what: 'Add log message', done_when: 'Visible' },
    ] })],
    has_more: false,
  })
})

afterEach(() => setRpc(null))

it('lists gates and only human-actionable pauses, and removes a pause after a live update', async () => {
  rpc.handlers[METHODS.FLOW_RUNS] = () => ({
    has_more: false,
    runs: [
      gate,
      flowRun({ id: 'deadline', status: 'paused', pause: { reason: 'deadline' } }),
      flowRun({ id: 'test', status: 'paused', pause: { reason: 'check' } }),
      flowRun({ id: 'vote', status: 'paused', pause: { reason: 'judge' } }),
      flowRun({ id: 'user', status: 'paused', pause: { reason: 'user' } }),
      flowRun({ id: 'timed', status: 'paused', pause: { reason: 'usage_limit', resume_at_ms: 1000 } }),
      flowRun({ id: 'limit', status: 'paused', pause: { reason: 'usage_limit' } }),
      flowRun({ id: 'taken_over', status: 'paused', pause: { reason: 'taken_over' } }),
      flowRun({ id: 'unknown', status: 'paused', pause: { reason: 'unknown' } }),
      flowRun({ id: 'hold', hold: 'node_paused' }),
    ],
  })
  await syncFlowRuns(N)
  render(<InboxPage />)
  expect(rpc.calls[0]?.params).toEqual({ active_only: true })
  expect(inboxNowCountFromStores()).toBe(5)
  expect(screen.getAllByTestId('inbox-row').map((row) => row.dataset.inboxRow)).toEqual([
    `flow:${N}:deadline:pause:deadline:`, `flow:${N}:limit:pause:usage_limit:`, `flow:${N}:r1:gate:2`,
    `flow:${N}:test:pause:check:`, `flow:${N}:vote:pause:judge:`,
  ])
  const user = userEvent.setup()
  await user.click(within(screen.getAllByTestId('inbox-row')[0]!).getByTestId('inbox-row-main'))
  expect(await screen.findByRole('link', { name: 'Open flow run' })).toHaveAttribute('href', '/todos/aaaaaaaa/t1')
  expect(screen.getByRole('button', { name: 'Resume run' })).toBeInTheDocument()
  act(() => handleNotification(N, METHODS.FLOW_RUN_CHANGED, { run: flowRun({ id: 'deadline' }) }))
  expect(inboxNowCountFromStores()).toBe(4)

  act(() => useNodes.getState().setInfo(N, { ...info, capabilities: { ...info.capabilities, flow: false } }))
  expect(inboxNowCountFromStores()).toBe(0)
  expect(screen.queryByTestId('inbox-row')).toBeNull()
})

it('approves a review gate with the edited and pruned draft', async () => {
  const user = userEvent.setup()
  rpc.handlers[METHODS.FLOW_GATE_ANSWER] = () => flowRun()
  await syncFlowRuns(N)
  render(<InboxPage />)
  expect(screen.getByTestId('inbox-row')).toHaveTextContent('Flow approval')
  const [title] = await screen.findAllByRole('textbox', { name: 'Title' })
  await waitFor(() => expect(title).toBeEnabled())
  await user.clear(title!)
  await user.type(title!, 'New route')
  await user.click(screen.getByRole('button', { name: 'Remove item 2' }))
  await user.click(screen.getByRole('button', { name: 'Approve and continue' }))
  await waitFor(() => expect(inboxNowCountFromStores()).toBe(0))
  expect(rpc.calls.find((call) => call.method === METHODS.FLOW_RUN_GET)?.params).toEqual({ id: 'r1', after_seq: 1 })
  expect(rpc.calls.find((call) => call.method === METHODS.FLOW_GATE_ANSWER)?.params).toEqual({
    run_id: 'r1', seq: 2, decision: 'approve', approved: [{ title: 'New route', what: 'Change the route', done_when: 'Redirects' }],
  })
})

it('shows the dispatch estimate at the plan approval gate', async () => {
  const user = userEvent.setup()
  rpc.handlers[METHODS.FLOW_CONFIG_GET] = () => ({ config: { paused: false, daily_dispatches: 100, max_sessions: 2 }, today: { dispatches: 40 }, active_sessions: 0 })
  await syncFlowRuns(N)
  render(<InboxPage />)
  await user.click(within(screen.getByTestId('inbox-row')).getByTestId('inbox-row-main'))
  expect(await screen.findByTestId('flow-gate-estimate')).toHaveTextContent('these 2 steps will take 5 to 13 more dispatches')
  expect(await screen.findByTestId('flow-gate-day-limit')).toHaveTextContent('60 of 100 left.')
})

it('stops a gate without submitting the draft', async () => {
  const user = userEvent.setup()
  rpc.handlers[METHODS.FLOW_GATE_ANSWER] = () => flowRun({ status: 'cancelled' })
  await syncFlowRuns(N)
  render(<InboxPage />)
  const stop = await screen.findByRole('button', { name: 'Stop flow' })
  await waitFor(() => expect(stop).toBeEnabled())
  await user.click(stop)
  await waitFor(() => expect(inboxNowCountFromStores()).toBe(0))
  expect(rpc.calls.find((call) => call.method === METHODS.FLOW_GATE_ANSWER)?.params).toEqual({ run_id: 'r1', seq: 2, decision: 'stop' })
})

it.each(['choice', 'text', 'stop'])('answers a nested question gate with %s', async action => {
  const run = flowRun({ flow_id: 'mine', status: 'waiting', gate: { node: 'ask', seq: 2, form: 'question' } })
  const options = action === 'text' ? undefined : [{ value: 'ok', label: 'Go ahead' }, { value: 'no' }]
  rpc.handlers[METHODS.FLOW_RUNS] = () => ({ runs: [run], has_more: false })
  rpc.handlers[METHODS.FLOW_RUN_GET] = () => ({
    run, flow: { id: 'mine', body: [{ id: 'branch', kind: 'choice', branches: [], otherwise: [{ id: 'ask', kind: 'gate', form: 'question', note: 'Where next?', options }] }] },
    execs: [flowExec({ node: 'ask', seq: 2, status: 'waiting' })], has_more: false,
  })
  rpc.handlers[METHODS.FLOW_GATE_ANSWER] = () => flowRun()
  await syncFlowRuns(N)
  render(<InboxPage />)
  const field = await screen.findByRole('textbox', { name: options ? /Additional details/ : 'Answer' })
  expect(screen.getByText('Where next?')).toBeVisible()
  await waitFor(() => expect(field).toBeEnabled(), { timeout: 3000 })
  const submit = screen.getByRole('button', { name: 'Answer and continue' })
  expect(submit).toBeDisabled()
  const user = userEvent.setup()
  if (options) await user.click(screen.getByRole('radio', { name: 'Go ahead' }))
  if (options) expect(submit).toBeEnabled()
  else expect(submit).toBeDisabled()
  fireEvent.change(field, { target: { value: '你'.repeat(1366) } })
  expect(submit).toBeDisabled()
  fireEvent.change(field, { target: { value: '  next ' } })
  expect(submit).toBeEnabled()
  await user.click(action === 'stop' ? screen.getByRole('button', { name: 'Stop this run' }) : submit)
  expect(rpc.calls.find(c => c.method === METHODS.FLOW_GATE_ANSWER)?.params).toEqual({
    run_id: 'r1', seq: 2, ...(action === 'stop' ? { decision: 'stop' } : { decision: 'approve', answer: 'next', ...(options && { choice: 'ok' }) }),
  })
})

it('shows the question snapshot loading, reports a failed read and retries', async () => {
  const run = flowRun({ flow_id: 'mine', status: 'waiting', gate: { node: 'ask', seq: 2, form: 'question' } })
  let fail!: (error: Error) => void
  rpc.handlers[METHODS.FLOW_RUNS] = () => ({ runs: [run], has_more: false })
  rpc.handlers[METHODS.FLOW_RUN_GET] = () => new Promise((_, reject) => { fail = reject })
  await syncFlowRuns(N)
  render(<InboxPage />)
  expect(await screen.findByText('Loading flow run…')).toBeVisible()
  expect(screen.getByRole('button', { name: 'Answer and continue' })).toBeDisabled()
  await act(async () => fail(new Error()))
  expect(screen.getByText('Could not load the flow run.')).toBeVisible()
  expect(screen.queryByText('Loading flow run…')).toBeNull()
  rpc.handlers[METHODS.FLOW_RUN_GET] = () => ({
    run, flow: { id: 'mine', body: [{ id: 'ask', kind: 'gate', form: 'question', note: 'What next?' }] },
    execs: [flowExec({ node: 'ask', seq: 2, status: 'waiting' })], has_more: false,
  })
  const retry = screen.getByRole('button', { name: 'Retry' })
  await waitFor(() => expect(retry).toBeEnabled())
  fireEvent.click(retry)
  expect(await screen.findByText('What next?')).toBeVisible()
  expect(screen.queryByText('Could not load the flow run.')).toBeNull()
})

it('explains why an offline question cannot load its snapshot', async () => {
  const run = flowRun({ status: 'waiting', gate: { node: 'ask', seq: 2, form: 'question' } })
  rpc.handlers[METHODS.FLOW_RUNS] = () => ({ runs: [run], has_more: false })
  await syncFlowRuns(N)
  useNodes.getState().patch(N, { conn: 'peer_offline' })
  render(<InboxPage />)
  expect(await screen.findByText('Connect to the node to load the flow run.')).toBeVisible()
  expect(screen.queryByText('Loading flow run…')).toBeNull()
  expect(screen.getByRole('button', { name: 'Answer and continue' })).toBeDisabled()
  expect(rpc.methods()).not.toContain(METHODS.FLOW_RUN_GET)
})

it('lists an unavailable-agent pause only when no automatic retry is scheduled, and explains it with the node name', async () => {
  const roles = { coder: { agent: 'claude@m1', mode: 'default', no_push: true } }
  const manual = flowRun({ id: 'manual', status: 'paused', roles, pause: { reason: 'agent_unavailable', node: 'build', detail: 'refused' } })
  const timed = flowRun({ id: 'timed', status: 'paused', roles, pause: { reason: 'agent_unavailable', node: 'build', detail: 'refused', resume_at_ms: 1000 } })
  const waiting = flowRun({ id: 'waiting', status: 'paused', roles, pause: { reason: 'agent_unavailable', node: 'build', detail: 'offline', resume_at_ms: 1000 } })
  rpc.handlers[METHODS.FLOW_RUNS] = () => ({ runs: [manual, timed, waiting], has_more: false })
  rpc.handlers[METHODS.FLOW_RUN_GET] = (params) => ({ run: manual, flow: builtinFlow(), execs: [], has_more: false, ...(params as object) })
  useNodes.setState({ byId: { [N]: nodeEntry({ id: N, info, agents: [mockAgent({ id: 'claude@m1', host: { node_id: 'm1', name: 'Mac' } })] }) }, order: [N], loaded: true })
  await syncFlowRuns(N)
  render(<InboxPage />)
  expect(screen.getAllByTestId('inbox-row').map((row) => row.dataset.inboxRow)).toEqual([`flow:${N}:manual:pause:agent_unavailable:`])
  const user = userEvent.setup()
  await user.click(within(screen.getByTestId('inbox-row')).getByTestId('inbox-row-main'))
  expect(await screen.findByText('Mac refused this step')).toBeInTheDocument()
  expect(await screen.findByText('Mac refused this step (scope, capacity or quota). Resume the run when that is sorted out.')).toBeInTheDocument()
  expect(screen.getByRole('button', { name: 'Resume run' })).toBeInTheDocument()
})

it('treats an unavailable check node like an unavailable agent and says what to do there', async () => {
  const checks = { build: { node: 'c'.repeat(32), project: 'app' } }
  const timed = flowRun({ id: 'timed', status: 'paused', checks, pause: { reason: 'node_unavailable', node: 'build', detail: 'refused', resume_at_ms: 1000 } })
  const off = flowRun({ id: 'off', status: 'paused', checks, pause: { reason: 'check', node: 'build', detail: 'checks_off' } })
  rpc.handlers[METHODS.FLOW_RUNS] = () => ({ runs: [timed, off], has_more: false })
  rpc.handlers[METHODS.FLOW_RUN_GET] = () => ({ run: off, flow: builtinFlow(), execs: [], has_more: false })
  rpc.handlers['mirror.links'] = () => ({ links: [mirrorLink({ node_id: 'c'.repeat(32), name: 'Linux box' })] })
  await syncFlowRuns(N)
  render(<InboxPage />)
  expect(screen.getAllByTestId('inbox-row').map((row) => row.dataset.inboxRow)).toEqual([`flow:${N}:off:pause:check:`])
  await userEvent.setup().click(within(screen.getByTestId('inbox-row')).getByTestId('inbox-row-main'))
  expect(await screen.findByText('Remote checks are turned off on Linux box. On that machine, run this command, then resume the run.')).toBeInTheDocument()
  expect(screen.getByText('anycon config set mirror.checks true')).toBeInTheDocument()
})

it('falls back to a nameless sentence in the inbox when the agent cannot be found', async () => {
  const lost = flowRun({ id: 'lost', status: 'paused', roles: { coder: { agent: 'claude@m1', mode: 'default', no_push: true } }, pause: { reason: 'agent_unavailable', node: 'build', detail: 'not_ready' } })
  rpc.handlers[METHODS.FLOW_RUNS] = () => ({ runs: [lost], has_more: false })
  rpc.handlers[METHODS.FLOW_RUN_GET] = () => ({ run: lost, flow: builtinFlow(), execs: [], has_more: false })
  await syncFlowRuns(N)
  render(<InboxPage />)
  const user = userEvent.setup()
  await user.click(within(screen.getByTestId('inbox-row')).getByTestId('inbox-row-main'))
  expect(await screen.findByText('Waiting for the agent on the other node to become available. The run normally continues by itself when it does; you can also resume it.')).toBeInTheDocument()
  expect(screen.getByText('the agent on the other node is not available')).toBeInTheDocument()
})

it('loads the paused step and explains unavailable Auto mode in the inbox', async () => {
  const run = flowRun({
    status: 'paused', roles: { coder: { agent: 'claude@m1', mode: 'auto', no_push: true } },
    pause: { reason: 'error', detail: 'invalid_settings', node: 'build' },
  })
  rpc.handlers[METHODS.FLOW_RUNS] = () => ({ runs: [run], has_more: false })
  rpc.handlers[METHODS.FLOW_RUN_GET] = () => ({ run, flow: builtinFlow(), execs: [], has_more: false })
  act(() => useNodes.getState().setAgents(N, [mockAgent({ id: 'claude@m1', host: { node_id: 'm1', name: 'Mac' } })], 'missing-auto'))
  await syncFlowRuns(N)
  render(<InboxPage />)
  const user = userEvent.setup()
  await user.click(within(screen.getByTestId('inbox-row')).getByTestId('inbox-row-main'))
  expect(await screen.findByText(/The agent on Mac can't use Auto mode right now/)).toBeInTheDocument()
  expect(screen.getByText('a step failed too many times')).toBeInTheDocument()
  expect(rpc.calls.find((call) => call.method === METHODS.FLOW_RUN_GET)?.params).toEqual({ id: run.id })
})

it('shows the generic invalid settings pause for a local agent without fetching the run detail', async () => {
  const run = flowRun({
    status: 'paused', roles: { coder: { agent: 'claude', mode: 'auto', no_push: true } },
    pause: { reason: 'error', detail: 'invalid_settings', node: 'build' },
  })
  rpc.handlers[METHODS.FLOW_RUNS] = () => ({ runs: [run], has_more: false })
  await syncFlowRuns(N)
  render(<InboxPage />)
  const user = userEvent.setup()
  await user.click(within(screen.getByTestId('inbox-row')).getByTestId('inbox-row-main'))
  expect(screen.getByText('a step failed too many times')).toBeInTheDocument()
  expect(rpc.methods()).not.toContain(METHODS.FLOW_RUN_GET)
})

it('puts merge conflicts in Now and loads the snapshot for inline recovery', async () => {
  const run = flowRun({ status: 'paused', flow_id: 'mine', roles: { writer: { agent: 'mock', mode: 'default', no_push: true } }, pause: { reason: 'merge_conflict', node: 'p', seq: 4, detail: 'unresolved' } })
  rpc.handlers[METHODS.FLOW_RUNS] = () => ({ runs: [run], has_more: false })
  rpc.handlers[METHODS.FLOW_RUN_GET] = () => ({ run, flow: builtinFlow({ id: 'mine', roles: { writer: {} }, body: [
    { kind: 'parallel', id: 'p', title: 'Together', branches: [{ body: [] }, { body: [] }] },
  ] }), execs: [flowExec({ seq: 4, node: 'p', status: 'failed', merge: { index: 2, lane: 2, conflicts: ['file.ts'] } })], has_more: false })
  rpc.handlers[METHODS.FLOW_RUN_RESUME] = () => flowRun()
  await syncFlowRuns(N)
  expect(inboxNowCountFromStores()).toBe(1)
  render(<InboxPage />)
  const row = screen.getByTestId('inbox-row')
  expect(row.dataset.inboxRow).toBe(`flow:${N}:r1:pause:merge_conflict:4`)
  expect(await screen.findByText('Conflicts merging part 2 of Together')).toBeInTheDocument()
  expect(screen.getByText('The agent could not resolve these conflicts.')).toBeInTheDocument()
  const button = screen.getByRole('button', { name: 'Let an agent resolve them' })
  await waitFor(() => expect(button).toBeEnabled(), { timeout: 3000 })
  fireEvent.click(button)
  await waitFor(() => expect(inboxNowCountFromStores()).toBe(0))
  expect(rpc.calls.find(c => c.method === METHODS.FLOW_RUN_RESUME)?.params).toEqual({ id: 'r1', merge: { action: 'agent', role: 'writer' } })
})

it('retries a failed merge pause snapshot read with an armed small button outside paragraphs', async () => {
  const run = flowRun({ status: 'paused', flow_id: 'mine', pause: { reason: 'merge_conflict', node: 'p', seq: 4 } })
  rpc.handlers[METHODS.FLOW_RUNS] = () => ({ runs: [run], has_more: false })
  rpc.handlers[METHODS.FLOW_RUN_GET] = () => { throw new Error('read failed') }
  await syncFlowRuns(N)
  render(<InboxPage />)
  expect(await screen.findByText('Could not load the flow run.')).toHaveClass('text-danger')
  const retry = screen.getByRole('button', { name: 'Retry' })
  expect(retry.closest('p')).toBeNull()
  expect(retry).toHaveClass('h-control-sm')
  await waitFor(() => expect(retry).toBeEnabled(), { timeout: 3000 })
  rpc.handlers[METHODS.FLOW_RUN_GET] = () => ({ run, flow: builtinFlow({ id: 'mine', body: [
    { kind: 'parallel', id: 'p', title: 'Together', branches: [{ body: [] }, { body: [] }] },
  ] }), execs: [flowExec({ seq: 4, node: 'p', status: 'failed', merge: { index: 1, lane: 1 } })], has_more: false })
  fireEvent.click(retry)
  expect(await screen.findByText('Conflicts merging part 1 of Together')).toBeVisible()
})
