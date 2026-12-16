import type { HistoryState } from '@tanstack/react-router'
import type * as Router from '@tanstack/react-router'
import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import { METHODS, type FlowDraftResult, type FlowListResult } from '@/protocol'
import { builtinFlow, gitProject, nodeEntry, nodeInfo } from '@/test/factories'
import { FakeRpc, rpcError } from '@/test/fakeRpc'
import { setRpc } from '@/transport/instance'
import { useNodes } from '@/stores/nodes'
import { usePrefs } from '@/stores/prefs'
import { handleNotification } from '@/features/sync/notifications'
import { TwinRulesTabs } from '@/components/TwinRulesTabs'
import { FlowsPage } from './FlowsPage'
import { forgetLibrary, pending, recordSave, syncLibrary, useLibraries } from './store'
import { chooseOption, waitForOption } from '@/test/select'

const navigate = vi.hoisted(() => vi.fn())
vi.mock('@tanstack/react-router', async orig => {
  const actual = await orig<typeof Router>()
  const history = actual.createMemoryHistory({ initialEntries: ['/flows'] })
  const go = (options: unknown) => {
    navigate(options)
    history.push('/flows/nnnnnnnn/new', (options as { state?: HistoryState }).state)
  }
  return { ...(await import('@/test/routerMock')).mockRouter(actual, go), useRouter: () => ({ history }) }
})

const node = 'n'.repeat(32)
const info = nodeInfo({ capabilities: { ...nodeInfo().capabilities, flow: true, flow_routing: true }, judge: { backends: [], flow: 'mock', daily_calls: 30 } })
const saved = { ...builtinFlow(), id: 'mine', name: 'Saved', builtin: false, updated_ms: 4 }
const config = { paused: false, daily_dispatches: 100, max_sessions: 2 }
// daemon 发来的 `roles` 按标识符排序。
const template = { ...builtinFlow(), roles: { coder: {}, planner: {}, reviewer: { differ_from: 'coder' } } }
let rpc: FakeRpc
beforeEach(() => {
  navigate.mockReset()
  forgetLibrary()
  useNodes.setState({ order: [node], byId: { [node]: nodeEntry({ id: node, info, projects: [gitProject('proj')] }) } })
  usePrefs.setState({ sidebarNodes: null, sidebarSpace: null })
  rpc = new FakeRpc()
  setRpc(rpc)
  rpc.handlers[METHODS.FLOW_LIST] = () => ({ flows: [saved, template] })
  rpc.handlers[METHODS.FLOW_CONFIG_GET] = () => ({ config, today: { dispatches: 1 }, active_sessions: 2 })
  rpc.handlers[METHODS.FLOW_GET] = () => saved
})
afterEach(() => setRpc(null))

it('keeps the current tab but hides actions without routing and makes no library requests', () => {
  useNodes.getState().setInfo(node, nodeInfo())
  render(<FlowsPage />)
  expect(screen.getByRole('link', { name: 'Flows' })).toHaveAttribute('aria-current', 'page')
  expect(screen.queryByRole('button', { name: 'New flow' })).toBeNull()
  expect(screen.getByText(/None of the selected/)).toBeVisible()
  expect(rpc.methods()).toEqual([])
})

it.each(['twin', 'rules'] as const)('hides the flows tab on %s when unsupported', current => {
  useNodes.getState().setInfo(node, nodeInfo())
  render(<TwinRulesTabs current={current} />)
  expect(screen.queryByRole('link', { name: 'Flows' })).toBeNull()
})

it('keeps live writes and deletions across a late snapshot and locks actions offline', async () => {
  let resolve!: (page: FlowListResult) => void
  rpc.handlers[METHODS.FLOW_LIST] = () => new Promise<FlowListResult>(r => { resolve = r })
  const read = syncLibrary(node)
  render(<FlowsPage />)
  await act(async () => {
    handleNotification(node, METHODS.FLOW_CHANGED, { id: saved.id, deleted: true })
    handleNotification(node, METHODS.FLOW_CHANGED, { id: 'next', deleted: false, flow: { ...saved, id: 'next', name: 'Latest', errors: [{ code: 'empty' }] } })
    resolve({ flows: [{ ...saved, format: 1, bounds: { max_dispatches: 2, max_parallel: 1 }, created_ms: 1 }] })
    await read
  })
  expect(screen.getByText('Needs changes')).toBeVisible()
  expect(screen.queryByText('Saved')).toBeNull()
  expect(screen.getByRole('link', { name: /Latest/ })).toHaveAttribute('href', '/flows/nnnnnnnn/next')
  act(() => useNodes.getState().patch(node, { conn: 'peer_offline' }))
  expect(screen.getByRole('switch')).toBeDisabled()
  expect(screen.getByRole('button', { name: 'New flow' })).toBeDisabled()
})

it('updates config, reads checks on expansion, and copies without writing', async () => {
  const user = userEvent.setup()
  rpc.handlers[METHODS.FLOW_CHECKS] = () => ({ checks: [{ project: 'proj', name: 'test', command: ['cargo', 'test'], timeout_ms: 60000 }] })
  rpc.handlers[METHODS.FLOW_CONFIG_SET] = () => ({ config: { ...config, paused: true }, today: { dispatches: 2 }, active_sessions: 1 })
  render(<FlowsPage />)
  await screen.findByText('Saved')
  await user.click(screen.getByRole('switch'))
  expect(rpc.calls.find(c => c.method === METHODS.FLOW_CONFIG_SET)?.params).toEqual({ paused: true })
  act(() => handleNotification(node, METHODS.FLOW_CONFIG_CHANGED, { config: { ...config, max_sessions: 4 } }))
  expect(screen.getByText(/Running 1 \/ 4/)).toBeVisible()
  expect(rpc.methods()).not.toContain(METHODS.FLOW_CHECKS)
  await user.click(screen.getByText('Check commands'))
  expect(await screen.findByText('cargo test')).toBeVisible()
  await user.click(screen.getByRole('button', { name: 'Actions for Saved' }))
  await user.click(await screen.findByRole('menuitem', { name: 'Make a copy' }))
  await waitFor(() => expect(navigate).toHaveBeenCalled())
  expect(pending(node)?.flow).toMatchObject({ name: 'Saved (copy)', builtin: false })
  expect(pending(node)?.flow.id).not.toBe(saved.id)
  expect(rpc.methods()).not.toContain(METHODS.FLOW_PUT)
})

it.each([[undefined, 960000], [240000, 540000], [720000, 1500000]] as const)('uses the flow backend deadline (%s ms) and preserves unsaved draft issues', async (timeout, expected) => {
  useNodes.getState().setInfo(node, { ...info, judge: {
    daily_calls: 30, flow: 'mock', triage: 'other', backends: [
      { name: 'other', kind: 'agent', timeout_ms: 10000 },
      { name: 'mock', kind: 'api', timeout_ms: timeout },
    ],
  } })
  rpc.handlers[METHODS.FLOW_DRAFT] = () => ({ flow: saved, errors: [{ code: 'id' }], warnings: [] })
  const spy = vi.spyOn(rpc, 'request')
  render(<FlowsPage />)
  await openDraft()
  fireEvent.change(screen.getByRole('textbox'), { target: { value: '  plan  ' } })
  await chooseOption(userEvent, screen.getByRole('combobox'), 'proj')
  fireEvent.click(screen.getByRole('button', { name: 'Draft' }))
  await waitFor(() => expect(navigate).toHaveBeenCalledWith(expect.objectContaining({ to: '/flows/$node/$flow', params: { node: 'nnnnnnnn', flow: 'new' } })))
  expect(spy).toHaveBeenCalledWith(node, METHODS.FLOW_DRAFT, { project: 'proj', description: 'plan' }, expected)
  expect(pending(node)).toMatchObject({ drafted: true, flow: { errors: [{ code: 'id' }] } })
  expect(rpc.methods()).not.toContain(METHODS.FLOW_PUT)
})

async function openDraft() {
  fireEvent.click(await screen.findByRole('button', { name: 'New flow' }))
  fireEvent.click(await screen.findByRole('button', { name: 'Write a sentence…' }))
}

it('keeps the description after a refusal and a backend error, ignores a dismissed result', async () => {
  rpc.handlers[METHODS.FLOW_DRAFT] = () => { throw rpcError('invalid', undefined, 'busy') }
  render(<FlowsPage />)
  await openDraft()
  const submit = screen.getByRole('button', { name: 'Draft' })
  expect(submit).toBeDisabled()
  fireEvent.change(screen.getByRole('textbox'), { target: { value: 'keep me' } })
  fireEvent.click(submit)
  expect(await screen.findByRole('alert')).toHaveTextContent(/busy/)
  rpc.handlers[METHODS.FLOW_DRAFT] = () => ({ error: { code: 'bad_output' } })
  fireEvent.click(submit)
  expect(await screen.findByText(/invalid response format/)).toBeVisible()
  expect(screen.getByRole('textbox')).toHaveValue('keep me')
  let finish!: (result: FlowDraftResult) => void
  rpc.handlers[METHODS.FLOW_DRAFT] = () => new Promise<FlowDraftResult>(r => { finish = r })
  fireEvent.click(submit)
  fireEvent.click(screen.getByRole('button', { name: 'Stop waiting' }))
  await act(async () => finish({ flow: saved, errors: [], warnings: [] }))
  expect(navigate).not.toHaveBeenCalled()
})

it('merges a saved summary before its notification and ignores late older responses', async () => {
  rpc.handlers[METHODS.FLOW_LIST] = () => ({ flows: [] })
  await syncLibrary(node)
  const value = { ...saved, created_ms: 1, bounds: { max_dispatches: 3, max_parallel: 1 }, roles: { user: { agent: 'mock', label: 'User' } } }
  recordSave(node, value)
  const items = () => useLibraries.getState().nodes[node]?.items
  expect(items()?.[0]?.roles).toEqual({ user: { label: 'User' } })
  expect(items()?.[0]).not.toHaveProperty('body')
  recordSave(node, { ...value, name: 'Old', updated_ms: 2 })
  expect(items()?.[0]?.name).toBe('Saved')
  handleNotification(node, METHODS.FLOW_CHANGED, { id: value.id, deleted: true })
  recordSave(node, value)
  expect(items()).toEqual([])
})

it('sets the slot ceiling from node config and explains refused limits', async () => {
  rpc.handlers[METHODS.NODE_GET_CONFIG] = () => ({ items: [{ key: 'sessions.max_concurrent', value: 7 }] })
  rpc.handlers[METHODS.FLOW_CONFIG_SET] = () => { throw rpcError('invalid', 'max_sessions') }
  render(<FlowsPage />)
  fireEvent.click(await screen.findByRole('button', { name: 'Settings' }))
  const slots = screen.getByRole('spinbutton', { name: 'Concurrent sessions' })
  await waitFor(() => expect(slots).toHaveAttribute('max', '6'))
  expect(rpc.calls.find(c => c.method === METHODS.NODE_GET_CONFIG)?.params).toEqual({ extended: true })
  fireEvent.change(slots, { target: { value: '6' } })
  fireEvent.click(screen.getByRole('button', { name: 'Save' }))
  expect(await screen.findByRole('alert')).toHaveTextContent('leave at least one session slot for a person')
  expect(rpc.calls.find(c => c.method === METHODS.FLOW_CONFIG_SET)?.params).toMatchObject({ max_sessions: 6 })
})

it('keeps the cleaned deletion title up to date until the flow disappears', async () => {
  rpc.handlers[METHODS.FLOW_LIST] = () => ({ flows: [{ ...saved, name: 'Saved\u202eflow' }] })
  const user = userEvent.setup()
  render(<FlowsPage />)
  await user.click(await screen.findByRole('button', { name: 'Actions for Saved flow' }))
  await user.click(await screen.findByRole('menuitem', { name: 'Delete' }))
  expect(await screen.findByRole('dialog', { name: 'Delete “Saved flow”?' })).toBeVisible()
  act(() => handleNotification(node, METHODS.FLOW_CHANGED, { id: saved.id, deleted: false, flow: { ...saved, updated_ms: 8, name: 'Another name' } }))
  expect(screen.getByRole('dialog', { name: 'Delete “Another name”?' })).toBeVisible()
  rpc.handlers[METHODS.FLOW_LIST] = () => ({ flows: [{ ...saved, updated_ms: 9, name: 'Refreshed' }] })
  await act(() => syncLibrary(node))
  expect(screen.getByRole('dialog', { name: 'Delete “Refreshed”?' })).toBeVisible()
  act(() => handleNotification(node, METHODS.FLOW_CHANGED, { id: saved.id, deleted: true }))
  expect(screen.queryByRole('dialog')).toBeNull()
})

it('keeps a pending deletion mounted through updates and shows the eventual refusal', async () => {
  let reject!: (error: Error) => void
  rpc.handlers[METHODS.FLOW_DELETE] = () => new Promise((_, fail) => { reject = fail })
  const user = userEvent.setup()
  render(<FlowsPage />)
  await user.click(await screen.findByRole('button', { name: 'Actions for Saved' }))
  await user.click(await screen.findByRole('menuitem', { name: 'Delete' }))
  await user.click(await screen.findByRole('button', { name: 'Delete' }))
  expect(rpc.methods()).toContain(METHODS.FLOW_DELETE)
  act(() => handleNotification(node, METHODS.FLOW_CHANGED, { id: saved.id, deleted: true }))
  expect(screen.getByRole('dialog')).toBeVisible()
  await user.keyboard('{Escape}')
  expect(screen.getByRole('dialog')).toBeVisible()
  await act(async () => reject(rpcError('forbidden')))
  expect(await screen.findByRole('alert')).toHaveTextContent('This connection cannot change flows.')
  expect(screen.getByRole('button', { name: 'Delete' })).toBeDisabled()
  await user.click(screen.getByRole('button', { name: 'Cancel' }))
  expect(screen.queryByRole('dialog')).toBeNull()
})

const region = (name: string) => screen.getByRole('region', { name })

it('lists built-in templates and your flows in separate sections', async () => {
  const user = userEvent.setup()
  rpc.handlers[METHODS.FLOW_GET] = () => template
  render(<FlowsPage />)
  await screen.findByText('Saved')
  const templates = region('Built-in templates')
  const row = within(templates).getByRole('listitem')
  expect(row).toHaveTextContent('Read-only')
  expect(row).toHaveTextContent(/up to 12 steps/)
  // 内置模板的角色按步骤先后排，和名字对得上。
  expect(row).toHaveTextContent('Planner · Builder · Reviewer')
  expect(row).toHaveTextContent('Up to 74 dispatches')
  expect(within(row).getByRole('link')).toHaveAttribute('href', '/flows/nnnnnnnn/builtin:plan-build-review')
  expect(within(row).queryByRole('button', { name: /Actions for/ })).toBeNull()
  const mine = region('Your flows')
  expect(within(mine).getByRole('link', { name: /Saved/ })).toBeVisible()
  expect(within(mine).queryByText('Plan, build, review')).toBeNull()
  await user.click(within(row).getByRole('button', { name: 'New from this' }))
  await waitFor(() => expect(navigate).toHaveBeenCalled())
  expect(pending(node)).toMatchObject({ from: 'Plan, build, review', flow: { name: 'Plan, build, review (copy)', builtin: false } })
})

it('offers three starts when you have no flows yet', async () => {
  rpc.handlers[METHODS.FLOW_LIST] = () => ({ flows: [template] })
  render(<FlowsPage />)
  const mine = await screen.findByRole('region', { name: 'Your flows' })
  expect(mine).toHaveTextContent('You have no flows of your own yet.')
  fireEvent.click(within(mine).getByRole('button', { name: 'Start from blank' }))
  expect(navigate).toHaveBeenCalledWith(expect.objectContaining({ params: { node: 'nnnnnnnn', flow: 'new' } }))
  expect(pending(node)).toBeUndefined()
  fireEvent.click(within(mine).getByRole('button', { name: 'Start from a template' }))
  const dialog = await screen.findByRole('dialog', { name: 'New flow' })
  expect(within(dialog).getByRole('button', { name: /Plan, build, review/ })).toBeEnabled()
  fireEvent.click(screen.getByRole('button', { name: 'Close' }))
  fireEvent.click(within(mine).getByRole('button', { name: 'Draft from a sentence' }))
  expect(await screen.findByRole('dialog', { name: 'Draft from a sentence' })).toBeVisible()
})

it('starts a new flow from a template, a sentence or a blank page', async () => {
  rpc.handlers[METHODS.FLOW_GET] = () => template
  render(<FlowsPage />)
  fireEvent.click(await screen.findByRole('button', { name: 'New flow' }))
  const dialog = await screen.findByRole('dialog', { name: 'New flow' })
  expect(within(dialog).getByRole('region', { name: /Start from a template/ })).toHaveTextContent('Recommended')
  fireEvent.click(await within(dialog).findByRole('button', { name: /Plan, build, review/ }))
  await waitFor(() => expect(navigate).toHaveBeenCalled())
  expect(pending(node)?.flow.name).toBe('Plan, build, review (copy)')
  expect(rpc.calls.find(c => c.method === METHODS.FLOW_GET)?.params).toEqual({ id: 'builtin:plan-build-review' })
  fireEvent.click(within(dialog).getByRole('button', { name: 'Create a blank flow' }))
  expect(navigate).toHaveBeenCalledTimes(2)
})

it('disables a start that cannot work and says why', async () => {
  useNodes.getState().setInfo(node, { ...info, judge: { backends: [], flow: null, daily_calls: 30 } })
  render(<FlowsPage />)
  fireEvent.click(await screen.findByRole('button', { name: 'New flow' }))
  const dialog = await screen.findByRole('dialog', { name: 'New flow' })
  expect(within(dialog).getByRole('button', { name: 'Write a sentence…' })).toBeDisabled()
  expect(within(dialog).getByText(/needs a judgment backend/)).toBeVisible()
  expect(within(dialog).getByRole('button', { name: 'Create a blank flow' })).toBeEnabled()
  act(() => useNodes.getState().patch(node, { conn: 'peer_offline' }))
  expect(within(dialog).getByRole('button', { name: 'Create a blank flow' })).toBeDisabled()
  expect(within(dialog).getAllByText('The node is offline.').length).toBeGreaterThan(0)
})

it('chooses the node inside the new flow dialog when several are selected', async () => {
  const other = 'o'.repeat(32)
  useNodes.setState(s => ({ order: [node, other], byId: { ...s.byId, [other]: nodeEntry({ id: other, name: 'Other', info, conn: 'peer_offline' }) } }))
  render(<FlowsPage />)
  fireEvent.click(await screen.findByRole('button', { name: 'New flow' }))
  const dialog = await screen.findByRole('dialog', { name: 'New flow' })
  const select = within(dialog).getByRole('combobox', { name: 'Node' })
  expect(select).toHaveAttribute('data-value', node)
  await waitForOption(userEvent, select, 'Other · The node is offline.')
  await chooseOption(userEvent, select, other)
  expect(within(dialog).getByRole('button', { name: 'Create a blank flow' })).toBeDisabled()
})
