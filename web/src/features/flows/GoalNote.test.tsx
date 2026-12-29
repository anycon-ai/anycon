import { act, render, screen, waitFor } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { METHODS, type FlowGoal, type FlowRun } from '@/protocol'
import { useTodos } from '@/features/todos/store'
import type { OutboxRecord } from '@/features/todos/types'
import { TodoDetailPane } from '@/features/todos/ui/TodoDetailPane'
import { useNodes } from '@/stores/nodes'
import { setRpc } from '@/transport/instance'
import { FakeRpc } from '@/test/fakeRpc'
import { builtinFlow, flowExec, flowRun, nodeEntry, nodeInfo, todoItem } from '@/test/factories'
import { FlowGate } from './FlowGate'
import { resetFlowRuns } from './service'

vi.mock('@tanstack/react-router', async (orig) => (await import('@/test/routerMock')).mockRouter(await orig<object>(), vi.fn(), {}))

const N = 'a'.repeat(32)
const flow = builtinFlow()
const goal: FlowGoal = { title: 'Old title', body: 'Old body' }
let rpc: FakeRpc

beforeEach(() => {
  rpc = new FakeRpc()
  setRpc(rpc)
  resetFlowRuns()
  useNodes.setState({ byId: { [N]: nodeEntry({ id: N, info: nodeInfo({ capabilities: { ...nodeInfo().capabilities, todo: true, flow: true } }) }) }, order: [N], loaded: true })
  useTodos.setState({ nodes: {}, outbox: [] })
  rpc.handlers[METHODS.TODO_HISTORY] = () => ({ events: [], has_more: false })
  rpc.handlers[METHODS.FLOW_CONFIG_GET] = () => ({ config: { paused: false, daily_dispatches: 100, max_sessions: 2 }, today: { dispatches: 0 }, active_sessions: 0 })
})

afterEach(() => setRpc(null))

/** 一条待发的修改，节点上的那一项不变。 */
const queued = (state: 'pending' | 'failed', fields: { title?: string; body?: string }) =>
  useTodos.getState().setOutbox([{ seq: 1, node_id: N, id: 't1', created_at: 2_000, state, ...(state === 'failed' && { error: { code: 'invalid', message: 'no' } }), op: { kind: 'update', fields } } as OutboxRecord])

const item = (title: string, body: string) => useTodos.getState().setCache(N, [todoItem({ id: 't1', title, body, runs: ['r1'] })])

async function card(run: Partial<FlowRun>, sent: FlowGoal | undefined): Promise<void> {
  rpc.handlers[METHODS.FLOW_RUN_GET] = () => ({ run: flowRun(run), flow, execs: [], has_more: false, ...(sent && { goal: sent }) })
  render(<TodoDetailPane node={N} todo="t1" />)
  await screen.findByRole('list', { name: 'Flow outline' })
}

describe('the run card', () => {
  it('says the text was edited and shows what the run started with', async () => {
    const user = userEvent.setup()
    item('New title', 'New body')
    await card({}, goal)
    const note = screen.getByTestId('flow-goal-note')
    expect(note).toHaveTextContent('This run uses the text from when it started')
    expect(screen.queryByTestId('flow-goal-text')).toBeNull()
    await user.click(screen.getByTestId('flow-goal-toggle'))
    expect(screen.getByTestId('flow-goal-text')).toHaveTextContent('Old title')
    expect(screen.getByTestId('flow-goal-text')).toHaveTextContent('Old body')
    // 清单项改回原样：提示撤掉
    act(() => useTodos.getState().mergeItems(N, [todoItem({ id: 't1', title: 'Old title', body: 'Old body', runs: ['r1'], updated_ms: 2_000 })]))
    expect(screen.queryByTestId('flow-goal-note')).toBeNull()
  })

  it.each(['pending', 'failed'] as const)('ignores a %s edit the node has not saved, and compares with the node’s copy', async (state) => {
    item('Old title', 'Old body')
    queued(state, { title: 'Local title', body: 'Local body' })
    await card({}, goal)
    expect(screen.queryByTestId('flow-goal-note')).toBeNull()
    // 节点上的文字变了而本地的改动把它盖住了：照样要说
    queued(state, { title: 'Old title', body: 'Old body' })
    act(() => useTodos.getState().mergeItems(N, [todoItem({ id: 't1', title: 'New title', body: 'Old body', runs: ['r1'], updated_ms: 3_000 })]))
    expect(screen.getByTestId('flow-goal-note')).toHaveTextContent('This run uses the text from when it started')
  })

  it.each(['done', 'cancelled'] as const)('keeps only the folded text on a %s run', async (status) => {
    item('Old title', 'New body')
    await card({ status, finished_ms: 5000 }, goal)
    expect(screen.getByTestId('flow-goal-toggle')).toHaveTextContent('the to-do was edited later')
    expect(screen.getByTestId('flow-goal-note')).not.toHaveTextContent('This run uses')
  })

  it.each([
    ['the same text', 'Old title', 'Old body', goal],
    ['trailing whitespace only', 'Old title', 'Old body\n\n  ', goal],
    ['a node that sends no goal', 'New title', 'New body', undefined],
  ])('says nothing for %s', async (_, title, body, sent) => {
    item(title, body)
    await card({}, sent)
    expect(screen.queryByTestId('flow-goal-note')).toBeNull()
  })

  it('says nothing while the run is not loaded', async () => {
    item('New title', 'New body')
    rpc.handlers[METHODS.FLOW_RUN_GET] = () => new Promise(() => {})
    render(<TodoDetailPane node={N} todo="t1" />)
    await waitFor(() => expect(rpc.methods()).toContain(METHODS.FLOW_RUN_GET))
    expect(screen.queryByTestId('flow-goal-note')).toBeNull()
  })

  it('says it once when the run waits at a gate', async () => {
    item('New title', 'New body')
    await card({ status: 'waiting', gate: { node: 'approve', seq: 2, form: 'confirm' } }, goal)
    expect(screen.getAllByTestId('flow-goal-note')).toHaveLength(1)
  })
})

describe('the gate on its own, as in the inbox', () => {
  const gate = { node: 'approve', seq: 2, form: 'confirm' } as const
  const show = (sent: FlowGoal | undefined) => {
    const run = flowRun({ status: 'waiting', gate })
    const detail = { run, flow, execs: [flowExec({ seq: 2, node: 'approve', status: 'waiting' })], has_more: false, ...(sent && { goal: sent }) }
    render(<FlowGate nodeId={N} run={run} gate={gate} detail={detail} loading={false} disabled={false} />)
  }

  it('says the text was edited, without blocking approval', () => {
    item('New title', 'Old body')
    show(goal)
    expect(screen.getByTestId('flow-goal-note')).toHaveTextContent('was edited after this run started')
    expect(screen.getByRole('button', { name: 'Approve and continue' })).toBeEnabled()
  })

  it.each([['the same text', 'Old title', goal], ['no goal', 'New title', undefined]])('says nothing for %s', (_, title, sent) => {
    item(title, 'Old body')
    show(sent)
    expect(screen.queryByTestId('flow-goal-note')).toBeNull()
  })

  it.each(['pending', 'failed'] as const)('ignores a %s edit the node has not saved, and compares with the node’s copy', (state) => {
    item('Old title', 'Old body')
    queued(state, { body: 'Local body' })
    show(goal)
    expect(screen.queryByTestId('flow-goal-note')).toBeNull()
    queued(state, { body: 'Old body' })
    act(() => useTodos.getState().mergeItems(N, [todoItem({ id: 't1', title: 'Old title', body: 'New body', updated_ms: 3_000 })]))
    expect(screen.getByTestId('flow-goal-note')).toHaveTextContent('was edited after this run started')
  })

  it('says nothing when the to-do is not in the cache', () => {
    show(goal)
    expect(screen.queryByTestId('flow-goal-note')).toBeNull()
  })
})
