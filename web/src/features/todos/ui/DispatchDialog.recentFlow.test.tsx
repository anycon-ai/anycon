import { act, fireEvent, render, screen, waitFor } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import { METHODS, type FlowSummary } from '@/protocol'
import { builtinFlow, flowRun, gitProject, mockAgent, nodeEntry, nodeInfo, todoItem } from '@/test/factories'
import { FakeRpc, rpcError } from '@/test/fakeRpc'
import { useNodes } from '@/stores/nodes'
import { usePrefs } from '@/stores/prefs'
import { setRpc } from '@/transport/instance'
import { resetFlowRuns } from '@/features/flows/service'
import { forgetLibrary, useLibraries } from '@/features/flows/library/store'
import { chooseOption } from '@/test/select'
import { DispatchDialog } from './DispatchDialog'

vi.mock('@tanstack/react-router', async (orig) => (await import('@/test/routerMock')).mockRouter(await orig<object>(), vi.fn(), {}))

const N = 'n'.repeat(32)
const BUILTIN = 'builtin:plan-build-review'
const template = builtinFlow()
const summary = (over: Partial<FlowSummary> = {}): FlowSummary => ({ id: 'mine', format: 1, name: 'Ship it', builtin: false, bounds: { max_dispatches: 2, max_parallel: 1 }, roles: {}, updated_ms: 1, created_ms: 1, errors: [], warnings: [], ...over })
const item = { ...todoItem({ id: 't1', project: 'proj' }), node_id: N, unsynced: false }
let rpc: FakeRpc
let library: FlowSummary[]

beforeEach(() => {
  rpc = new FakeRpc()
  setRpc(rpc)
  resetFlowRuns()
  forgetLibrary()
  usePrefs.setState({ lastFlow: {} })
  library = [summary(), summary({ id: BUILTIN, builtin: true, name: 'Plan, build, review' })]
  rpc.handlers[METHODS.FLOW_LIST] = () => ({ flows: library })
  rpc.handlers[METHODS.FLOW_GET] = () => ({ ...template, id: 'mine', builtin: false })
  rpc.handlers[METHODS.FLOW_START] = () => ({ run: flowRun(), todo: { ...item, runs: ['r1'] } })
  useNodes.setState({ byId: { [N]: nodeEntry({
    id: N,
    conn: 'ready',
    agents: [mockAgent({ id: 'alpha', label: 'Alpha', options: [{ id: 'no_push', kind: 'bool', label: 'No push', default: false }] })],
    info: nodeInfo({ capabilities: { ...nodeInfo().capabilities, todo: true, flow: true, flow_routing: true, worktree: true } }),
    projects: [gitProject('proj'), gitProject('other')],
  }) }, order: [N], loaded: true })
})

afterEach(() => setRpc(null))

const remembered = () => usePrefs.getState().lastFlow
const remember = (flowId: string, project = 'proj') => usePrefs.getState().setLastFlow(`${N}:${project}`, flowId)
const shortcut = () => screen.queryByTestId('dispatch-recent-flow')
const picker = () => screen.getByRole('combobox', { name: 'Which flow to use' })
const loaded = () => waitFor(() => expect(useLibraries.getState().nodes[N]?.items).toBeDefined())

async function startFromPicker() {
  await loaded()
  await chooseOption(userEvent, picker(), 'mine')
  const start = await screen.findByRole('button', { name: 'Start flow' })
  for (const box of screen.queryAllByRole('checkbox', { name: /can push/ })) fireEvent.click(box)
  await waitFor(() => expect(start).toBeEnabled())
  fireEvent.click(start)
}

it('remembers only the flow id, after a successful start, under the project that was sent', async () => {
  const onStarted = vi.fn()
  render(<DispatchDialog item={{ ...item, project: null }} open onOpenChange={vi.fn()} onStarted={onStarted} />)
  await chooseOption(userEvent, screen.getByTestId('dispatch-project'), 'other')
  await startFromPicker()
  await waitFor(() => expect(onStarted).toHaveBeenCalledTimes(1))
  expect(remembered()).toEqual({ [`${N}:other`]: 'mine' })
})

it('does not remember a start the node refused', async () => {
  rpc.handlers[METHODS.FLOW_START] = () => { throw rpcError('invalid') }
  const onStarted = vi.fn()
  render(<DispatchDialog item={item} open onOpenChange={vi.fn()} onStarted={onStarted} />)
  await startFromPicker()
  await screen.findByRole('alert')
  expect(remembered()).toEqual({})
  expect(onStarted).not.toHaveBeenCalled()
})

it('offers the flow of the selected node and project without preselecting it, and choosing it keeps the normal defaults', async () => {
  remember('mine')
  remember(BUILTIN, 'other')
  usePrefs.getState().setLastFlow(`${'m'.repeat(32)}:proj`, BUILTIN)
  render(<DispatchDialog item={item} open onOpenChange={vi.fn()} />)
  expect(picker()).toHaveTextContent(/^Single session$/)
  await waitFor(() => expect(shortcut()).toHaveTextContent('Recently used for this project: Ship it'))
  await chooseOption(userEvent, screen.getByTestId('dispatch-project'), 'other')
  expect(shortcut()).toHaveTextContent('Recently used for this project: Plan, build, review')
  await chooseOption(userEvent, screen.getByTestId('dispatch-project'), 'proj')
  fireEvent.click(screen.getByTestId('dispatch-recent-flow-use'))
  expect(picker()).toHaveAttribute('data-value', 'mine')
  expect(picker()).toHaveFocus()
  expect(shortcut()).toBeNull()
  // 角色、agent、「不 push」和手动选中时一样：缺省值，可以 push 的确认框没勾
  expect(await screen.findByRole('combobox', { name: 'planner agent' })).toHaveAttribute('data-value', 'alpha')
  expect(rpc.methods()).not.toContain(METHODS.FLOW_START)
  for (const box of screen.queryAllByRole('checkbox', { name: /can push/ })) expect(box).not.toBeChecked()
  expect(screen.getByRole('spinbutton', { name: 'Dispatch limit' })).toHaveValue(template.bounds!.max_dispatches)
})

it.each([
  ['deleted', []],
  ['invalid', [summary({ errors: [{ code: 'empty' }] })]],
  ['parallel on a node without parallel flows', [summary({ bounds: { max_dispatches: 2, max_parallel: 2 } })]],
])('shows no shortcut for a remembered flow that is %s', async (_, flows) => {
  library = flows
  remember('mine')
  render(<DispatchDialog item={item} open onOpenChange={vi.fn()} />)
  await loaded()
  await act(async () => {})
  expect(shortcut()).toBeNull()
})

it('offers the built-in template on a node without a flow library, and nothing without flow support', () => {
  remember(BUILTIN)
  useNodes.getState().setInfo(N, nodeInfo({ capabilities: { ...nodeInfo().capabilities, flow: true, worktree: true } }))
  const view = render(<DispatchDialog item={item} open onOpenChange={vi.fn()} />)
  expect(shortcut()).toHaveTextContent('Plan, build, review')
  view.unmount()
  useNodes.getState().setInfo(N, nodeInfo())
  render(<DispatchDialog item={item} open onOpenChange={vi.fn()} />)
  expect(shortcut()).toBeNull()
})

it('reads an entry stored with a time as the flow id alone', async () => {
  localStorage.setItem('anycon.prefs', JSON.stringify({ version: 1, state: { lastFlow: { [`${N}:proj`]: { flowId: 'mine', at: 5 }, [`${N}:bad`]: 7 } } }))
  await usePrefs.persist.rehydrate()
  expect(remembered()).toEqual({ [`${N}:proj`]: 'mine' })
})
