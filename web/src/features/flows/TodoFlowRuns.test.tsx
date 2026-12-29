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
import { builtinFlow, flowExec, flowRun, mockAgent, nodeEntry, nodeInfo, todoItem, worktree } from '@/test/factories'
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

it('replaces lanes on run_changed and entire merge executions on run_exec', async () => {
  const snapshot = builtinFlow({ id: 'mine', body: [{ kind: 'parallel', id: 'p', title: 'Together', branches: [
    { title: 'UI', body: [{ kind: 'check', id: 'web', name: 'web' }] },
    { title: 'Engine', body: [{ kind: 'check', id: 'engine', name: 'engine' }] },
  ] }] })
  const first = { no: 1, node: 'p', index: 1, at: [], fork_sha: 'a', status: 'running' as const }
  const second = { ...first, no: 2, index: 2 }
  const run = flowRun({ flow_id: 'mine', lanes: [first, second] })
  rpc.handlers[METHODS.FLOW_RUN_GET] = () => ({ run, flow: snapshot, execs: [
    flowExec({ node: 'web', lane: 1 }), flowExec({ seq: 2, node: 'engine', lane: 2 }),
  ], has_more: false })
  render(<TodoDetailPane node={N} todo="t1" />)
  const list = await screen.findByRole('list', { name: 'Flow outline' })
  expect(list.querySelectorAll('[aria-current="step"]')).toHaveLength(2)
  const merged = flowExec({ node: 'p', seq: 3, status: 'running', session_id: 'sess_resolver', merge: { index: 1, lane: 1, conflicts: ['secret-path'] } })
  act(() => {
    handleNotification(N, METHODS.FLOW_RUN_EXEC, { run_id: run.id, exec: merged })
    handleNotification(N, METHODS.FLOW_RUN_CHANGED, { run: { ...run, lanes: [{ ...first, status: 'merging' }, second] } })
  })
  expect(screen.getByText('Part: UI').parentElement).toHaveTextContent('Merging')
  expect(within(list).getByText('Files with conflicts')).toBeInTheDocument()
  act(() => {
    handleNotification(N, METHODS.FLOW_RUN_EXEC, { run_id: run.id, exec: flowExec({ node: 'p', seq: 3, status: 'ok', merge: { index: 1, lane: 1, how: 'clean' } }) })
    handleNotification(N, METHODS.FLOW_RUN_CHANGED, { run: { ...run, lanes: [second] } })
  })
  expect(screen.getByText('Part: UI').parentElement).toHaveTextContent('Merged')
  expect(screen.getByText('Part: Engine').parentElement).toHaveTextContent('Working')
  expect(within(list).getAllByText('Merge')).toHaveLength(1)
  expect(within(list).queryByText('Files with conflicts')).toBeNull()
  expect(within(list).queryByRole('link', { name: 'Open session' })).toBeNull()
})

it('shows merge pause details, conflicting files and the parent path on the to-do detail', async () => {
  const run = flowRun({ flow_id: 'mine', status: 'paused', pause: { reason: 'merge_conflict', node: 'p', seq: 3, detail: 'unresolved' }, worktree: worktree({ path: '/tmp/own-run' }) })
  const snapshot = builtinFlow({ id: 'mine', body: [{ kind: 'parallel', id: 'p', title: 'Together', branches: [{ body: [] }, { body: [] }] }] })
  rpc.handlers[METHODS.FLOW_RUN_GET] = () => ({ run, flow: snapshot, has_more: false, execs: [flowExec({ seq: 3, node: 'p', status: 'failed', merge: { index: 2, lane: 1, conflicts: ['<script>file</script>'] } })] })
  render(<TodoDetailPane node={N} todo="t1" />)
  const card = within(await screen.findByTestId('flow-run'))
  expect(await card.findByText('Conflicts merging part 2 of Together')).toBeVisible()
  expect(card.getByText('The agent could not resolve these conflicts.')).toBeVisible()
  expect(card.getByText('/tmp/own-run')).toBeVisible()
  expect(card.getByRole('button', { name: 'Copy worktree path' })).toBeEnabled()
  const summaries = card.getAllByText('Files with conflicts')
  await userEvent.setup().click(summaries[0]!)
  expect(card.getAllByText('<script>file</script>')[0]).toBeVisible()
  expect(screen.getByTestId('flow-run').querySelector('script')).toBeNull()
})

it('shows the branch and path the run works in, with copy buttons, only when the summary has them', async () => {
  const run = flowRun({ worktree: worktree({ branch: 'anycon/todo-t1', path: '.anycon/worktrees/todo-t1' }) })
  rpc.handlers[METHODS.FLOW_RUN_GET] = () => ({ run, flow, execs: [], has_more: false })
  render(<TodoDetailPane node={N} todo="t1" />)
  expect(await screen.findByTestId('flow-run-branch')).toHaveTextContent('anycon/todo-t1')
  expect(screen.getByTestId('flow-run-path')).toHaveTextContent('.anycon/worktrees/todo-t1')
  expect(screen.getByTestId('flow-run-branch-copy')).toHaveAccessibleName('Copy branch name')
  expect(screen.getByTestId('flow-run-path-copy')).toHaveAccessibleName('Copy run worktree path')

  act(() => handleNotification(N, METHODS.FLOW_RUN_CHANGED, { run: { ...run, worktree: { ...run.worktree!, state: 'removed' } } }))
  expect(screen.getByTestId('flow-run-branch')).toHaveTextContent('anycon/todo-t1')
  expect(screen.queryByTestId('flow-run-path')).toBeNull()
  // 分支可能和目录一起删掉了：只写名字和「已删除」，不给复制
  expect(screen.getByTestId('flow-run-branch')).toHaveTextContent('Removed')
  expect(screen.queryByTestId('flow-run-branch-copy')).toBeNull()

  act(() => handleNotification(N, METHODS.FLOW_RUN_CHANGED, { run: { ...run, worktree: { ...run.worktree!, state: 'missing' } } }))
  expect(screen.getByTestId('flow-run-branch-copy')).toBeInTheDocument()
  expect(screen.queryByTestId('flow-run-path')).toBeNull()

  act(() => handleNotification(N, METHODS.FLOW_RUN_CHANGED, { run: { ...run, worktree: { ...run.worktree!, state: 'failed' } } }))
  expect(screen.queryByTestId('flow-run-worktree')).toBeNull()

  act(() => handleNotification(N, METHODS.FLOW_RUN_CHANGED, { run: { ...run, worktree: null } }))
  expect(screen.queryByTestId('flow-run-worktree')).toBeNull()
})

it('a rework run says where it starts from and keeps the note folded', async () => {
  const user = userEvent.setup()
  const run = flowRun({ rework: { run_id: 'r0', sha: 'f'.repeat(40), origin_sha: 'a'.repeat(40) } })
  rpc.handlers[METHODS.FLOW_RUN_GET] = () => ({ run, flow, execs: [], has_more: false, rework_note: 'Keep **this**\nas typed' })
  render(<TodoDetailPane node={N} todo="t1" />)
  const toggle = await screen.findByTestId('flow-rework-toggle')
  expect(screen.getByText(`Rework of an earlier run, starting from ${'f'.repeat(12)}.`)).toHaveAttribute('title', 'f'.repeat(40))
  expect(screen.queryByTestId('flow-rework-note')).toBeNull()
  await user.click(toggle)
  expect(screen.getByTestId('flow-rework-note').textContent).toBe('Keep **this**\nas typed')
})

it('an ordinary run has no rework line', async () => {
  rpc.handlers[METHODS.FLOW_RUN_GET] = () => ({ run: flowRun(), flow, execs: [], has_more: false })
  render(<TodoDetailPane node={N} todo="t1" />)
  await screen.findByRole('list', { name: 'Flow outline' })
  expect(screen.queryByTestId('flow-rework')).toBeNull()
})
