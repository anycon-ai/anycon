// 返工对话框和路由、焦点（spec/web.md § 4.11、§ 17.3）：真的路由器和真的「待处理」页。
import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { createMemoryHistory, createRootRoute, createRoute, createRouter, Outlet, RouterProvider } from '@tanstack/react-router'
import { afterEach, beforeEach, describe, expect, it } from 'vitest'
import { METHODS, type NodeInfo } from '@/protocol'
import * as db from '@/db'
import { resetFlowRuns } from '@/features/flows/service'
import { useInflight } from '@/features/session/inflight'
import { builtinFlow, flowExec, flowRun, gitStatus, mockAgent, nodeEntry, nodeInfo, project, summary, todoItem, worktree } from '@/test/factories'
import { FakeRpc } from '@/test/fakeRpc'
import { FakeTodoDaemon, linkError } from '@/test/fakeTodoDaemon'
import { resetViewport } from '@/test/viewport'
import { setRpc } from '@/transport/instance'
import { useNodes } from '@/stores/nodes'
import { usePrefs } from '@/stores/prefs'
import { useSessions } from '@/stores/sessions'
import { InboxPage } from '@/pages/InboxPage'
import { useTodoHistory } from '../history'
import { useReworkDialog } from '../reworkDialog'
import { useRunReworkNotes } from '../reworkDraft'
import { useRunDetails } from '../runDetails'
import { handleTodoChanged, resetTodosMemory, syncTodos } from '../service'
import { ReworkDialogHost } from './ReworkDialogHost'

const N = 'n'.repeat(32)
const HEAD = 'c'.repeat(40)
let rpc: FakeRpc
let daemon: FakeTodoDaemon

const settle = () =>
  act(async () => {
    for (let i = 0; i < 20; i++) await new Promise((r) => setTimeout(r, 5))
  })

const item = (id: string, over: object = {}) => todoItem({ id, title: `item ${id}`, state: 'open', activity: 'review' as never, sessions: ['s1'] as never, runs: [`run-${id}`] as never, updated_ms: 100, ...over })

async function mount() {
  daemon.seed(item('a'), item('b', { updated_ms: 200 }))
  await syncTodos(N)
  const root = createRootRoute({ component: () => (<><Outlet /><ReworkDialogHost /></>) })
  const page = createRoute({ getParentRoute: () => root, path: '/inbox', component: InboxPage })
  const other = createRoute({ getParentRoute: () => root, path: '$', component: () => <p>elsewhere</p> })
  const router = createRouter({ routeTree: root.addChildren([page, other]), history: createMemoryHistory({ initialEntries: ['/inbox'] }) })
  render(<RouterProvider router={router as never} />)
  await settle()
  return router
}
const rows = () => within(screen.getByTestId('inbox-section-review')).getAllByTestId('inbox-row')
const focusedRow = () => document.activeElement?.closest('[data-inbox-row]')?.getAttribute('data-inbox-row')

beforeEach(async () => {
  await db.resetDb()
  rpc = new FakeRpc()
  daemon = new FakeTodoDaemon()
  daemon.install(rpc)
  setRpc(rpc)
  rpc.handlers['todo.history'] = (p: unknown) => ({ events: [{ seq: 5, ts_ms: 5000, kind: 'flow_finished', run_id: `run-${(p as { id: string }).id}`, outcome: 'done', dispatches: 2 }], has_more: false })
  rpc.handlers['session.diff'] = () => ({ from_sha: 'a'.repeat(40), files: [] })
  rpc.handlers['session.git_status'] = () => gitStatus({ head_sha: HEAD })
  rpc.handlers[METHODS.FLOW_RUN_GET] = (p: unknown) => ({ run: flowRun({ id: (p as { id: string }).id, status: 'done', finished_ms: 5000, project: 'proj', worktree: worktree() }), flow: builtinFlow(), execs: [flowExec({ status: 'ok', session_id: 's1' })], has_more: false })
  rpc.handlers[METHODS.FLOW_LIST] = () => ({ flows: [{ id: 'builtin:plan-build-review', name: 'Plan, build, review', builtin: true, updated_ms: 0, bounds: { max_dispatches: 74, max_parallel: 1 } }] })
  rpc.handlers[METHODS.FLOW_GET] = () => builtinFlow({ roles: { writer: {} }, body: [], bounds: { max_dispatches: 3, max_parallel: 1 } })
  rpc.handlers['todo.dispatch_preview'] = () => ({ text: '', segments: [], rules_text: '' })
  resetViewport()
  useInflight.setState({ ids: new Set(), handled: new Set() })
  usePrefs.setState({ sidebarNodes: null })
  const info: NodeInfo = nodeInfo({ capabilities: { ...nodeInfo().capabilities, todo: true, worktree: true, flow: true, flow_routing: true, flow_rework: true } })
  useNodes.setState({ byId: { [N]: nodeEntry({ id: N, name: 'box', conn: 'ready', synced: true, info, agents: [mockAgent({ options: [{ id: 'no_push', label: 'No push', kind: 'bool', default: true }] })], projects: [project({ name: 'proj', git: { worktree_ready: true } as never })] }) }, order: [N], loaded: true })
  useSessions.setState({ list: { s1: { ...summary({ id: 's1', status: 'idle', worktree: worktree() }), node_id: N, cached_seq: 0 } as never }, pending: {}, open: {} })
  resetTodosMemory()
  useTodoHistory.getState().reset()
  useRunReworkNotes.getState().reset()
  useReworkDialog.getState().reset()
  useRunDetails.setState({ byKey: {} })
  resetFlowRuns()
})
afterEach(() => setRpc(null))

/** 开始成功：节点先把这一项改成处理中，回执随后。 */
function accept(): void {
  rpc.handlers[METHODS.FLOW_START] = (p: unknown) => {
    const { todo_id, run_id } = p as { todo_id: string; run_id: string }
    const todo = { ...daemon.todos.get(todo_id)!, activity: 'working' as never, runs: [`run-${todo_id}`, run_id] as never, updated_ms: 300 }
    daemon.todos.set(todo_id, todo)
    handleTodoChanged(N, { id: todo_id, todo })
    return { run: flowRun({ id: run_id, todo_id, status: 'running' }), todo }
  }
}

describe.each([
  ['row', (row: HTMLElement) => within(row).getByTestId('inbox-rework-run')],
  ['detail', () => screen.getByTestId('inbox-detail-rework-run')],
])('opened from the %s button', (where, button) => {
  async function open(user: ReturnType<typeof userEvent.setup>) {
    const first = rows()[0]!
    const key = first.getAttribute('data-inbox-row')!
    const second = rows()[1]!.getAttribute('data-inbox-row')!
    if (where === 'detail') await user.click(within(first).getByTestId('inbox-row-main'))
    await settle()
    const opener = button(first)
    await user.click(opener)
    return { key, second, opener }
  }

  it('closing puts the focus back on the button', async () => {
    const user = userEvent.setup()
    await mount()
    const { opener } = await open(user)
    await user.click(await screen.findByRole('button', { name: 'Close' }))
    await settle()
    expect(opener).toHaveFocus()
  })

  it('after a successful start the item is gone and the focus is on the next one', async () => {
    accept()
    const user = userEvent.setup()
    await mount()
    const { second } = await open(user)
    fireEvent.change(await screen.findByTestId('rework-note'), { target: { value: 'x' } })
    await waitFor(() => expect(screen.getByRole('button', { name: 'Start flow' })).toBeEnabled())
    await user.click(screen.getByRole('button', { name: 'Start flow' }))
    await settle()
    expect(screen.queryByTestId('dispatch-dialog')).toBeNull()
    expect(rows()).toHaveLength(1)
    expect(focusedRow()).toBe(second)
  })
})

describe('leaving the page', () => {
  async function open(user: ReturnType<typeof userEvent.setup>) {
    const router = await mount()
    await user.click(within(rows()[0]!).getByTestId('inbox-rework-run'))
    fireEvent.change(await screen.findByTestId('rework-note'), { target: { value: 'keep me' } })
    return router
  }

  it('a link inside the dialog navigates and closes it; the note stays', async () => {
    rpc.handlers['session.git_status'] = () => gitStatus({ head_sha: HEAD, uncommitted: 1 })
    const user = userEvent.setup()
    const router = await open(user)
    await user.click(await screen.findByRole('link', { name: 'Open the session' }))
    await settle()
    expect(router.state.location.pathname).toContain('/s/s1')
    expect(screen.getByText('elsewhere')).toBeInTheDocument()
    expect(screen.queryByTestId('dispatch-dialog')).toBeNull()
    expect(useReworkDialog.getState().target).toBeUndefined()
    expect(Object.values(useRunReworkNotes.getState().byKey)).toEqual(['keep me'])
  })

  it.each(['editing', 'unknown'])('a redirect to the login page does not leave it open (%s)', async (state) => {
    rpc.handlers[METHODS.FLOW_START] = () => {
      throw linkError()
    }
    const user = userEvent.setup()
    const router = await open(user)
    if (state === 'unknown') {
      await waitFor(() => expect(screen.getByRole('button', { name: 'Start flow' })).toBeEnabled())
      await user.click(screen.getByRole('button', { name: 'Start flow' }))
      await settle()
      expect(screen.getByTestId('rework-unknown')).toBeInTheDocument()
    }
    await act(() => router.navigate({ to: '/login' as never, replace: true }))
    await settle()
    expect(screen.queryByTestId('dispatch-dialog')).toBeNull()
    expect(useReworkDialog.getState().target).toBeUndefined()
  })
})
