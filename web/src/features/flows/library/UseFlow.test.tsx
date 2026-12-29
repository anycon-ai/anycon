import type * as Router from '@tanstack/react-router'
import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react'
import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import { METHODS, type Flow } from '@/protocol'
import { builtinFlow, flowRun, gitProject, mockAgent, nodeEntry, nodeInfo, todoItem } from '@/test/factories'
import { FakeRpc, rpcError } from '@/test/fakeRpc'
import { chooseOption } from '@/test/select'
import userEvent from '@testing-library/user-event'
import { useNodes } from '@/stores/nodes'
import { usePrefs } from '@/stores/prefs'
import { useUi } from '@/stores/ui'
import { RpcCallError } from '@/transport/rpcClient'
import { setRpc } from '@/transport/instance'
import { handleFlowRunChanged, resetFlowRuns } from '@/features/flows/service'
import { useTodos } from '@/features/todos/store'
import { EditorPage } from '../editor/EditorPage'
import { forgetLibrary } from './store'
import { UseFlow } from './UseFlow'

const navigate = vi.hoisted(() => vi.fn())
vi.mock('@tanstack/react-router', async orig => ({
  ...(await import('@/test/routerMock')).mockRouter(await orig<typeof Router>(), navigate),
  useBlocker: () => ({ status: 'idle' }),
}))

const N = 'n'.repeat(32)
const flow = builtinFlow({ builtin: false, id: 'saved', updated_ms: 2, name: 'Original', roles: { writer: {} },
  body: [{ kind: 'agent', id: 'write', role: 'writer', prompt: 'Write' }] })
const capabilities = { ...nodeInfo().capabilities, todo: true, flow: true, flow_routing: true, worktree: true }
let rpc: FakeRpc

beforeEach(() => {
  navigate.mockReset()
  rpc = new FakeRpc()
  setRpc(rpc)
  resetFlowRuns()
  forgetLibrary()
  useTodos.setState({ nodes: {}, outbox: [] })
  useNodes.setState({ order: [N], loaded: true, byId: { [N]: nodeEntry({ id: N, conn: 'ready', agents: [mockAgent()], info: nodeInfo({ capabilities }), projects: [gitProject('proj')] }) } })
  rpc.handlers[METHODS.FLOW_GET] = () => flow
  rpc.handlers[METHODS.FLOW_LIST] = () => ({ flows: [{ ...flow, errors: [], warnings: [] }] })
  rpc.handlers[METHODS.FLOW_VALIDATE] = () => ({ errors: [], warnings: [], bounds: { max_dispatches: 2, max_parallel: 1 } })
})
afterEach(() => {
  vi.restoreAllMocks()
  setRpc(null)
})

const flowUse = () => screen.getByTestId('flow-use')
const rows = () => screen.queryAllByTestId('flow-use-row').map(row => row.textContent)
const todos = (...list: Parameters<typeof todoItem>[0][]) => useTodos.getState().replaceOpen(N, list.map(todoItem), 1)
const cached = (...list: Parameters<typeof todoItem>[0][]) => useTodos.getState().setCache(N, list.map(todoItem))
const view = (over: Partial<Parameters<typeof UseFlow>[0]> = {}, definition: Flow = flow) =>
  render(<UseFlow node={N} flow={definition} bounds={definition.bounds} invalid={false} unsaved={false} {...over} />)

it.each([
  ['unsaved changes', { unsaved: true }, 'Save the flow before using it.'],
  ['problems in the flow', { invalid: true }, 'Edit this flow before using it.'],
  ['parallel steps on a node without them', { bounds: { max_dispatches: 2, max_parallel: 2 } }, 'This node cannot run this flow'],
])('is disabled with a reason for %s', (_, over, reason) => {
  view(over)
  expect(flowUse()).toBeDisabled()
  expect(flowUse()).toHaveAccessibleDescription(expect.stringContaining(reason))
})

it('is disabled while the node is offline or has no flows', () => {
  view()
  expect(flowUse()).toBeEnabled()
  act(() => useNodes.getState().patch(N, { conn: 'peer_offline' }))
  expect(flowUse()).toBeDisabled()
  expect(screen.getByTestId('flow-use-reason')).toHaveTextContent('offline')
  act(() => { useNodes.getState().patch(N, { conn: 'ready' }); useNodes.getState().setInfo(N, nodeInfo()) })
  expect(flowUse()).toBeDisabled()
  expect(screen.getByTestId('flow-use-reason')).toHaveTextContent('This node cannot run this flow')
})

it('lists open to-dos newest first, leaves out closed, template, twin and running ones, and filters', () => {
  todos(
    { id: 'old', title: 'Old', created_ms: 1, project: 'proj' },
    { id: 'new', title: 'New', created_ms: 2 },
    { id: 'done', state: 'done' },
    { id: 'dropped', state: 'dropped' },
    { id: 'twin', source: { kind: 'twin' } },
    { id: 'template', repeat: { kind: 'daily', at: '09:00' } },
    { id: 't1', title: 'Running' },
  )
  view()
  handleFlowRunChanged(N, { run: flowRun({ todo_id: 't1' }) })
  fireEvent.click(flowUse())
  expect(rows()).toEqual(['New', 'Oldproj'])
  expect(screen.getByTestId('flow-use-omitted')).toBeVisible()
  expect(screen.queryByTestId('flow-use-filter')).toBeNull()
  act(() => cached(...Array.from({ length: 9 }, (_, i) => ({ id: `more${i}`, title: `More ${i}` }))))
  fireEvent.change(screen.getByTestId('flow-use-filter'), { target: { value: 'PROJ' } })
  expect(rows()).toEqual(['Oldproj'])
  fireEvent.change(screen.getByTestId('flow-use-filter'), { target: { value: 'nothing' } })
  expect(rows()).toEqual([])
  expect(screen.getByText('No to-dos match.')).toBeVisible()
})

it('says so and links to the to-do list when there is nothing to pick', () => {
  todos({ id: 'done', state: 'done' })
  view()
  fireEvent.click(flowUse())
  const dialog = screen.getByTestId('flow-use-dialog')
  expect(within(dialog).getByTestId('flow-use-empty')).toBeVisible()
  expect(within(dialog).getByRole('link')).toHaveAttribute('href', '/todos')
  expect(screen.queryByTestId('flow-use-omitted')).toBeNull()
})

it('opens the dispatch dialog for the picked to-do with this flow selected, and goes to the to-do after starting', async () => {
  todos({ id: 't1', title: 'Fix it', project: 'proj' })
  rpc.handlers[METHODS.FLOW_START] = () => ({ run: flowRun({ flow_id: 'saved' }), todo: todoItem({ id: 't1', runs: ['r1'] }) })
  view()
  fireEvent.click(flowUse())
  fireEvent.click(screen.getByTestId('flow-use-row'))
  expect(screen.queryByTestId('flow-use-dialog')).toBeNull()
  expect(await screen.findByRole('combobox', { name: 'Which flow to use' })).toHaveAttribute('data-value', 'saved')
  const start = await screen.findByRole('button', { name: 'Start flow' })
  for (const box of screen.queryAllByRole('checkbox', { name: /can push/ })) fireEvent.click(box)
  await waitFor(() => expect(start).toBeEnabled())
  expect(navigate).not.toHaveBeenCalled()
  fireEvent.click(start)
  await waitFor(() => expect(navigate).toHaveBeenCalledWith({ to: '/todos/$node/$todo', params: { node: 'nnnnnnnn', todo: 't1' } }))
})

it('stays in the library when the dispatch dialog is cancelled', async () => {
  todos({ id: 't1', project: 'proj' })
  view()
  fireEvent.click(flowUse())
  fireEvent.click(screen.getByTestId('flow-use-row'))
  fireEvent.click(await screen.findByRole('button', { name: 'Cancel' }))
  expect(screen.queryByTestId('dispatch-dialog')).toBeNull()
  expect(navigate).not.toHaveBeenCalled()
})

it('is on the flow page and waits for unsaved changes to be saved', async () => {
  render(<EditorPage node={N} id="saved" />)
  await waitFor(() => expect(flowUse()).toBeEnabled())
  fireEvent.change(screen.getByLabelText('Flow name'), { target: { value: 'Renamed' } })
  expect(flowUse()).toBeDisabled()
  expect(screen.getByTestId('flow-use-reason')).toHaveTextContent('Save the flow before using it.')
})

it('is on the built-in template page', async () => {
  rpc.handlers[METHODS.FLOW_GET] = () => builtinFlow()
  render(<EditorPage node={N} id="builtin:plan-build-review" />)
  expect(await screen.findByTestId('flow-use')).toBeEnabled()
})

const openDialog = async (id = 't1') => {
  fireEvent.click(flowUse())
  fireEvent.click(screen.getAllByTestId('flow-use-row').find(row => row.textContent?.includes(id))!)
  return screen.findByTestId('dispatch-dialog')
}
const toasts = () => useUi.getState().toasts.map(item => item.text)
const startFlowNow = async () => {
  const start = await screen.findByRole('button', { name: 'Start flow' })
  for (const box of screen.queryAllByRole('checkbox', { name: /can push/ })) fireEvent.click(box)
  await waitFor(() => expect(start).toBeEnabled())
  fireEvent.click(start)
}

it('treats a start as successful when the preferences cannot be written', async () => {
  todos({ id: 't1', title: 't1', project: 'proj' })
  rpc.handlers[METHODS.FLOW_START] = () => ({ run: flowRun({ flow_id: 'saved', todo_id: 't1' }), todo: todoItem({ id: 't1', title: 'Started', project: 'proj', runs: ['r1'], updated_ms: 9_000_000_000_000 }) })
  vi.spyOn(console, 'warn').mockImplementation(() => {})
  view()
  await openDialog()
  vi.spyOn(Storage.prototype, 'setItem').mockImplementation(() => { throw new DOMException('full', 'QuotaExceededError') })
  await startFlowNow()
  await waitFor(() => expect(navigate).toHaveBeenCalledTimes(1))
  expect(useTodos.getState().nodes[N]!.items.t1!.title).toBe('Started')
})

it('sends a single session from the library, goes to the to-do, and survives a full storage', async () => {
  todos({ id: 't1', title: 't1', project: 'proj' })
  rpc.handlers[METHODS.TODO_DISPATCH] = () => ({ todo: todoItem({ id: 't1', project: 'proj', sessions: ['s1'] }), session: { id: 's1' } })
  vi.spyOn(console, 'warn').mockImplementation(() => {})
  view()
  await openDialog()
  await chooseOption(userEvent, screen.getByRole('combobox', { name: 'Which flow to use' }), '')
  fireEvent.click(screen.getByTestId('dispatch-no-push')) // mock agent 做不到「不 push」
  await waitFor(() => expect(screen.getByTestId('dispatch-send')).toBeEnabled())
  vi.spyOn(Storage.prototype, 'setItem').mockImplementation(() => { throw new DOMException('full', 'QuotaExceededError') })
  fireEvent.click(screen.getByTestId('dispatch-send'))
  await waitFor(() => expect(navigate).toHaveBeenCalledWith({ to: '/todos/$node/$todo', params: { node: 'nnnnnnnn', todo: 't1' } }))
  expect(screen.queryByTestId('dispatch-dialog')).toBeNull()
  expect(usePrefs.getState().lastUsed[`${N}:mock`]).toBeDefined()
})

it.each([
  ['closed', 'This to-do is closed. Reopen it first.', () => todos({ id: 't1', title: 't1', state: 'done' })],
  ['deleted', 'This to-do no longer exists.', () => todos()],
])('closes the dialog and says why when the to-do is %s elsewhere, and does not reopen it', async (_, message, change) => {
  useUi.setState({ toasts: [] })
  todos({ id: 't1', title: 't1', project: 'proj' })
  view()
  await openDialog()
  act(() => { useTodos.getState().removeNode(N); change() })
  await waitFor(() => expect(screen.queryByTestId('dispatch-dialog')).toBeNull())
  expect(toasts()).toEqual([message])
  await waitFor(() => expect(flowUse()).toHaveFocus())
  act(() => todos({ id: 't1', title: 't1', project: 'proj' }))
  expect(screen.queryByTestId('dispatch-dialog')).toBeNull()
})

it('keeps the attempt when the reply was lost, the dialog closed and the same to-do picked again', async () => {
  todos({ id: 't1', title: 't1', project: 'proj' }, { id: 't2', title: 't2', project: 'proj' })
  let calls = 0
  rpc.handlers[METHODS.TODO_DISPATCH] = () => {
    if (++calls === 1) throw new RpcCallError('timeout', 'no reply')
    throw rpcError('invalid')
  }
  view()
  const single = async () => chooseOption(userEvent, screen.getByRole('combobox', { name: 'Which flow to use' }), '')
  const send = async () => {
    // mock agent 做不到「不 push」：取消勾选才能发
    if ((screen.getByTestId('dispatch-no-push') as HTMLInputElement).checked) fireEvent.click(screen.getByTestId('dispatch-no-push'))
    await waitFor(() => expect(screen.getByTestId('dispatch-send')).toBeEnabled())
    fireEvent.click(screen.getByTestId('dispatch-send'))
    await screen.findByTestId('dispatch-error')
  }
  await openDialog()
  await single()
  await send()
  fireEvent.click(screen.getByTestId('dispatch-cancel'))
  await openDialog('t2')
  fireEvent.click(screen.getByRole('button', { name: 'Cancel' }))
  await openDialog()
  expect(await screen.findByTestId('dispatch-pending-note')).toBeVisible()
  await send()
  const ids = rpc.calls.filter(call => call.method === METHODS.TODO_DISPATCH).map(call => (call.params as { message_id: string }).message_id)
  expect(ids).toHaveLength(2)
  expect(ids[1]).toBe(ids[0])
})

it.each([
  ['the picker with Escape', async () => { fireEvent.click(flowUse()); fireEvent.keyDown(screen.getByTestId('flow-use-dialog'), { key: 'Escape' }) }],
  ['the dispatch dialog with Cancel', async () => { await openDialog(); fireEvent.click(await screen.findByRole('button', { name: 'Cancel' })) }],
  ['the dispatch dialog with Escape', async () => { fireEvent.keyDown(await openDialog(), { key: 'Escape' }) }],
])('returns focus to the button after closing %s', async (_, close) => {
  todos({ id: 't1', title: 't1', project: 'proj' })
  view()
  flowUse().focus()
  await close()
  await waitFor(() => expect(flowUse()).toHaveFocus())
})

it('does not take focus back while going from the picker to the dispatch dialog', async () => {
  todos({ id: 't1', title: 't1', project: 'proj' })
  view()
  const dialog = await openDialog()
  await act(() => new Promise(resolve => setTimeout(resolve, 20)))
  expect(dialog).toContainElement(document.activeElement as HTMLElement)
})

it('shows loading, not an empty list, until the node list has been read', () => {
  cached()
  view()
  fireEvent.click(flowUse())
  expect(screen.getByTestId('flow-use-reading')).toBeVisible()
  expect(screen.queryByTestId('flow-use-empty')).toBeNull()
  act(() => cached({ id: 't1', title: 'Cached one' }))
  expect(rows()).toEqual(['Cached one'])
  expect(screen.getByTestId('flow-use-reading')).toBeVisible()
  act(() => todos())
  expect(screen.queryByTestId('flow-use-reading')).toBeNull()
  expect(screen.getByTestId('flow-use-empty')).toBeVisible()
})

it('says the list may be incomplete when reading it failed', () => {
  cached()
  useNodes.getState().patch(N, { syncFailed: true })
  view()
  fireEvent.click(flowUse())
  expect(screen.getByTestId('flow-use-incomplete')).toBeVisible()
  expect(screen.queryByTestId('flow-use-reading')).toBeNull()
  expect(screen.queryByTestId('flow-use-empty')).toBeNull()
})

it('keeps the filter box while a query still applies', () => {
  const many = Array.from({ length: 9 }, (_, i) => ({ id: `m${i}`, title: `More ${i}` }))
  todos(...many)
  view()
  fireEvent.click(flowUse())
  fireEvent.change(screen.getByTestId('flow-use-filter'), { target: { value: '8' } })
  act(() => todos(...many.slice(0, 8)))
  expect(screen.getByTestId('flow-use-filter')).toHaveValue('8')
  fireEvent.change(screen.getByTestId('flow-use-filter'), { target: { value: '' } })
  expect(screen.queryByTestId('flow-use-filter')).toBeNull()
  expect(rows()).toHaveLength(8)
})

it.each([
  ['no project', { project: null }, 'Choose a project first'],
  ['a project without worktree support', { project: 'plain' }, 'worktree'],
])('opens for a to-do with %s and shows the usual blocking reason', async (_, over, reason) => {
  useNodes.getState().patch(N, { projects: [gitProject('proj'), { ...gitProject('plain'), git: undefined }] })
  todos({ id: 't1', title: 't1', ...over })
  view()
  const dialog = await openDialog()
  expect(await within(dialog).findByRole('combobox', { name: 'Which flow to use' })).toHaveAttribute('data-value', 'saved')
  const start = await within(dialog).findByRole('button', { name: 'Start flow' })
  expect(start).toBeDisabled()
  expect(within(dialog).getAllByRole('status').map(status => status.textContent).join(' ')).toContain(reason)
})
