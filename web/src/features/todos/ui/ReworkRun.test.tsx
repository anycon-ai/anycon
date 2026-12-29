// 返工（spec/web.md § 17.3）：验收页和「待处理」上的入口、对话框发出的请求、发给 agent 的原文、节点拒绝时的说法。
import { readFileSync } from 'node:fs'
import { dirname, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'
import { act, fireEvent, render, screen, waitFor } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { METHODS, type FlowStartParams, type RpcError } from '@/protocol'
import * as db from '@/db'
import { builtinFlow, flowExec, flowRun, gitStatus, mockAgent, nodeEntry, nodeInfo, project, summary, todoItem, worktree } from '@/test/factories'
import { FakeRpc } from '@/test/fakeRpc'
import { FakeTodoDaemon, linkError } from '@/test/fakeTodoDaemon'
import { mockRouter } from '@/test/routerMock'
import { resetViewport, setViewport } from '@/test/viewport'
import { setRpc } from '@/transport/instance'
import { RpcCallError } from '@/transport/rpcClient'
import { useNodes } from '@/stores/nodes'
import { useSessions } from '@/stores/sessions'
import { resetDrafts } from '@/stores/drafts'
import { useGit } from '@/stores/git'
import { ReviewDetail, ReviewRowActions } from '@/features/inbox/ui/ReviewParts'
import { REWORK_LABEL } from '@/features/flows/rework'
import { forgetLibrary } from '@/features/flows/library/store'
import { historyKey, useTodoHistory } from '../history'
import { useReworkDrafts } from '../reworkDraft'
import { useRunDetails } from '../runDetails'
import { resetTodosMemory, syncTodos } from '../service'
import { useTodoView, useTodos } from '../store'
import { TodoReview } from './TodoReview'
import { ReworkDialogHost } from './ReworkDialogHost'
import { useReviewUi } from '@/features/inbox/ui/ReviewParts'
import { handleFlowRunChanged, useFlowRuns } from '@/features/flows/service'
import { useReworkDialog } from '../reworkDialog'
import { useRunReworkNotes } from '../reworkDraft'
import { useUi } from '@/stores/ui'
import { HEAD_WAIT_MS } from '../review'

vi.mock('@tanstack/react-router', async (orig) => mockRouter(await orig<object>(), vi.fn(), {}))

const N = 'n'.repeat(32)
const SID = 'sess_review'
const HEAD = 'c'.repeat(40)
let rpc: FakeRpc
let cacheEpoch = 0
let daemon: FakeTodoDaemon

const run = (over: Parameters<typeof flowRun>[0] = {}) => flowRun({ status: 'done', finished_ms: 5000, project: 'proj', worktree: worktree(), ...over })
const refuse = (code: string, field: string, reason: string, head?: string): never => {
  const error: RpcError = { code: -32000, message: reason, data: { code, field: field || undefined, reason, head } as never }
  throw new RpcCallError('rpc', reason, error)
}

function Live({ online }: { online: boolean }) {
  const item = useTodoView([N]).find((v) => v.id === 't1')
  return (
    <>
      {item ? <TodoReview item={item} online={online} /> : null}
      <ReworkDialogHost />
    </>
  )
}
function Inbox({ online = true }: { online?: boolean }) {
  const todo = useTodoView([N]).find((v) => v.id === 't1')
  if (!todo) return null
  const item = { key: `review:${N}:t1`, nodeId: N, todo } as never
  return (
    <>
      <ReviewRowActions item={item} online={online} selected onSelect={vi.fn()} small="" />
      <ReviewDetail item={item} online={online} />
      <ReworkDialogHost />
    </>
  )
}

const settle = () =>
  act(async () => {
    for (let i = 0; i < 15; i++) await new Promise((r) => setTimeout(r, 5))
  })

async function seed(runs: string[] = ['r1']): Promise<void> {
  daemon.seed(todoItem({ id: 't1', title: 'Fix the redirect', state: 'open', activity: 'review' as never, sessions: [SID] as never, runs: runs as never }))
  await syncTodos(N)
  useTodos.getState().mergeItems(N, [daemon.todos.get('t1')!])
}
async function mount(o: { online?: boolean; runs?: string[] } = {}): Promise<void> {
  await seed(o.runs)
  render(<Live online={o.online ?? true} />)
  await settle()
}

function capabilities(over: object = {}): void {
  useNodes.getState().setInfo(N, nodeInfo({ capabilities: { ...nodeInfo().capabilities, todo: true, worktree: true, flow: true, flow_routing: true, flow_rework: true, ...over } }))
}

const starts = () => rpc.calls.filter((c) => c.method === METHODS.FLOW_START).map((c) => c.params as FlowStartParams)
const gitReads = () => rpc.calls.filter((c) => c.method === 'session.git_status').length

/** 打开对话框，写好要改的话，等「开始」可以点。 */
async function fill(user: ReturnType<typeof userEvent.setup>, note = 'Keep the query string  \n'): Promise<void> {
  await user.click(screen.getByTestId('review-rework-run'))
  fireEvent.change(await screen.findByTestId('rework-note'), { target: { value: note } })
  await waitFor(() => expect(screen.getByRole('button', { name: 'Start flow' })).toBeEnabled())
}
const submit = async (user: ReturnType<typeof userEvent.setup>) => {
  await user.click(screen.getByRole('button', { name: 'Start flow' }))
  await settle()
}

beforeEach(async () => {
  await db.resetDb()
  resetDrafts()
  rpc = new FakeRpc()
  daemon = new FakeTodoDaemon()
  daemon.install(rpc)
  setRpc(rpc)
  rpc.handlers['todo.history'] = () => ({ events: [{ seq: 5, ts_ms: 5000, kind: 'flow_finished', run_id: 'r1', outcome: 'done', dispatches: 2 }], has_more: false })
  rpc.handlers['session.diff'] = () => ({ from_sha: 'a'.repeat(40), files: [] })
  rpc.handlers['session.git_status'] = () => gitStatus({ head_sha: HEAD })
  rpc.handlers[METHODS.FLOW_RUN_GET] = () => ({ run: run(), flow: builtinFlow(), execs: [flowExec({ status: 'ok', session_id: SID, output_sha: 'd'.repeat(40) })], has_more: false })
  rpc.handlers[METHODS.FLOW_LIST] = () => ({ flows: [{ id: 'builtin:plan-build-review', name: 'Plan, build, review', builtin: true, updated_ms: 0, bounds: { max_dispatches: 74, max_parallel: 1 } }] })
  rpc.handlers[METHODS.FLOW_GET] = () => builtinFlow({ roles: { writer: {} }, body: [], bounds: { max_dispatches: 3, max_parallel: 1 } })
  rpc.handlers[METHODS.FLOW_START] = () => ({ run: flowRun({ id: 'r2' }), todo: daemon.todos.get('t1') })
  rpc.handlers['todo.dispatch_preview'] = () => ({ text: '', segments: [], rules_text: '' })
  rpc.handlers['workspace.branches'] = () => ({ local: [], remote: [], default_base: 'main' })
  const entry = nodeEntry({ id: N, name: 'box', conn: 'ready', agents: [mockAgent({ options: [{ id: 'no_push', label: 'No push', kind: 'bool', default: true }] })], projects: [project({ name: 'proj', git: { worktree_ready: true } as never })] })
  useNodes.setState({ byId: { [N]: entry }, order: [N], loaded: true })
  capabilities()
  useSessions.setState({ list: { [SID]: { ...summary({ id: SID, status: 'idle', worktree: worktree() }), node_id: N, cached_seq: 0 } as never }, pending: {}, open: {} })
  resetTodosMemory()
  useTodoHistory.getState().reset()
  useReworkDrafts.getState().reset()
  useRunReworkNotes.getState().reset()
  useReworkDialog.getState().reset()
  useUi.setState({ toasts: [] })
  useFlowRuns.setState({ nodes: {} })
  // 改动统计的缓存在模块里：每个用例换一段键
  useReviewUi.setState({ reloads: { [`${N}:t1`]: (cacheEpoch += 1000) } })
  useRunDetails.setState({ byKey: {} })
  forgetLibrary()
  useGit.setState({ bySession: {} })
})
afterEach(() => {
  resetViewport()
  setRpc(null)
})

it('the label sent to agents is, byte for byte, the one the daemon writes', () => {
  const root = resolve(dirname(fileURLToPath(import.meta.url)), '../../../../..')
  expect(readFileSync(resolve(root, 'crates/daemon/src/flows/compose.rs'), 'utf8')).toContain(REWORK_LABEL)
})

describe('the entry', () => {
  function phoneReviewActions() {
    const drop = screen.getByTestId('review-drop')
    const approve = screen.getByTestId('review-approve')
    const bar = approve.parentElement!
    return (hasRework: boolean) => {
      const ask = screen.getByTestId('review-rework')
      const rerun = screen.queryByTestId('review-rework-run')
      expect(bar).toHaveClass('grid-cols-2')
      expect([...bar.children]).toEqual(hasRework ? [ask, rerun, drop, approve] : [ask, drop, approve])
      expect(screen.getByTestId('review-drop')).toBe(drop)
      expect(screen.getByTestId('review-approve')).toBe(approve)
      if (hasRework) {
        expect(rerun).toBeInTheDocument()
        expect(ask).not.toHaveClass('col-span-2')
        expect(ask).toHaveTextContent('Ask in the session…')
      } else {
        expect(rerun).toBeNull()
        expect(ask).toHaveClass('col-span-2')
        expect(ask).toHaveTextContent('Needs more work…')
      }
    }
  }

  it('is absent without flow_rework, and the message action keeps its label', async () => {
    capabilities({ flow_rework: false })
    await mount()
    expect(await screen.findByTestId('review-flow-finished')).toBeInTheDocument()
    expect(screen.queryByTestId('review-rework-run')).toBeNull()
    expect(screen.getByTestId('review-rework')).toHaveTextContent('Needs more work…')
  })

  it('says what each of the two actions does', async () => {
    await mount()
    expect(await screen.findByTestId('review-rework-run')).toHaveTextContent('Rework in a new run…')
    expect(screen.getByTestId('review-rework')).toHaveTextContent('Ask in the session…')
  })

  it.each([
    ['phone', ['review-rework', 'review-rework-run', 'review-drop', 'review-approve']],
    ['desktop', ['review-approve', 'review-rework', 'review-rework-run', 'review-drop']],
  ] as const)('keeps review actions in reading order on %s', async (viewport, order) => {
    setViewport(viewport)
    await mount()
    const approve = screen.getByTestId('review-approve')
    const bar = approve.parentElement!
    expect([...bar.children].map((child) => child.getAttribute('data-testid'))).toEqual(order)
    expect(bar).toHaveClass(viewport === 'phone' ? 'grid-cols-2' : 'flex-wrap')
    act(() => handleFlowRunChanged(N, { run: flowRun({ id: 'r7', todo_id: 't1', status: 'paused' }) }))
    expect(screen.getByTestId('rework-active')).toBe(bar.previousElementSibling)
    expect(bar.children).toHaveLength(4)
  })

  it('groups the inbox changes actions before approval on a phone', async () => {
    setViewport('phone')
    await seed()
    render(<Inbox />)
    await settle()
    const bar = screen.getByTestId('inbox-detail-approve').parentElement!
    expect(bar).toHaveClass('grid-cols-2')
    expect([...bar.children].map((child) => child.getAttribute('data-testid'))).toEqual([
      'inbox-detail-rework', 'inbox-detail-rework-run', 'inbox-detail-open-changes', 'inbox-detail-approve',
    ])
    expect(screen.getByTestId('inbox-detail-review-page')).toBe(bar.nextElementSibling)
  })

  it('keeps the same phone actions when an item with earlier runs reads an ordinary delivery', async () => {
    setViewport('phone')
    await seed()
    const first = Promise.withResolvers<unknown>()
    rpc.handlers['todo.history'] = () => first.promise
    render(<Live online />)
    const assertActions = phoneReviewActions()
    assertActions(false)
    const ordinary = { seq: 6, ts_ms: 6000, kind: 'result', session_id: SID, turn: 1, text: 'Ordinary delivery', truncated: false } as const
    await act(async () => first.resolve({ events: [ordinary], has_more: false }))
    expect(screen.getByTestId('review-result')).toHaveTextContent('Ordinary delivery')
    assertActions(false)

    const reread = Promise.withResolvers<unknown>()
    rpc.handlers['todo.history'] = () => reread.promise
    act(() => useTodoHistory.getState().staleNode(N))
    assertActions(false)
    await act(async () => reread.resolve({ events: [ordinary], has_more: false }))
    assertActions(false)
  })

  it('keeps the phone actions through a first flow read and a reconnect', async () => {
    const user = userEvent.setup()
    setViewport('phone')
    await seed()
    const history = rpc.handlers['todo.history']!
    const first = Promise.withResolvers<unknown>()
    rpc.handlers['todo.history'] = () => first.promise
    const view = render(<Live online />)
    const assertActions = phoneReviewActions()
    assertActions(false)
    await act(async () => first.resolve(await history({}, N)))
    const rerun = await screen.findByTestId('review-rework-run')
    expect(rerun).toBeEnabled()
    assertActions(true)

    const reread = Promise.withResolvers<unknown>()
    rpc.handlers['todo.history'] = () => reread.promise
    const assertRereading = async () => {
      assertActions(true)
      expect(screen.getByTestId('review-rework-run')).toBe(rerun)
      expect(rerun).toBeDisabled()
      await user.click(rerun)
      expect(screen.queryByTestId('dispatch-dialog')).toBeNull()
      expect(useReworkDialog.getState().target).toBeUndefined()
    }
    act(() => useNodes.getState().patch(N, { conn: 'peer_offline' }))
    view.rerender(<Live online={false} />)
    await assertRereading()
    act(() => useNodes.getState().patch(N, { conn: 'ready' }))
    view.rerender(<Live online />)
    await assertRereading()
    await act(async () => reread.resolve(await history({}, N)))
    expect(rerun).toBeEnabled()
    assertActions(true)

    act(() => capabilities({ flow_rework: false }))
    assertActions(false)
    act(() => capabilities())
    assertActions(true)
    await todoChanges({ state: 'done' })
    assertActions(false)
    expect(screen.getByTestId('review-drop')).toBeDisabled()
    expect(screen.getByTestId('review-approve')).toBeDisabled()
  })

  it('keeps the same phone actions through a failed detail read and retry', async () => {
    const user = userEvent.setup()
    setViewport('phone')
    await seed()
    const first = Promise.withResolvers<unknown>()
    rpc.handlers[METHODS.FLOW_RUN_GET] = () => first.promise
    render(<Live online />)
    const assertActions = phoneReviewActions()
    await waitFor(() => expect(rpc.methods()).toContain(METHODS.FLOW_RUN_GET))
    assertActions(false)
    await act(async () => first.reject(linkError('offline')))
    expect(await screen.findByText('Could not load the flow run.')).toBeInTheDocument()
    assertActions(false)

    const retry = Promise.withResolvers<unknown>()
    rpc.handlers[METHODS.FLOW_RUN_GET] = () => retry.promise
    await user.click(screen.getByRole('button', { name: 'Retry' }))
    expect(screen.queryByText('Could not load the flow run.')).toBeNull()
    assertActions(false)
    expect(useReworkDialog.getState().target).toBeUndefined()
  })

  it('drops the previous rework source when the history selects another run or an ordinary result', async () => {
    setViewport('phone')
    await mount({ runs: ['r1', 'r2'] })
    const assertActions = phoneReviewActions()
    assertActions(true)
    const second = Promise.withResolvers<unknown>()
    rpc.handlers[METHODS.FLOW_RUN_GET] = () => second.promise
    act(() => useTodoHistory.getState().append(historyKey(N, 't1'), { seq: 6, ts_ms: 6000, kind: 'flow_finished', run_id: 'r2', outcome: 'done', dispatches: 1 }))
    assertActions(false)
    await act(async () => second.resolve({ run: run({ id: 'r2' }), flow: builtinFlow(), execs: [], has_more: false }))
    expect(screen.getByTestId('review-rework-run')).toBeEnabled()
    assertActions(true)
    act(() => useTodoHistory.getState().append(historyKey(N, 't1'), { seq: 7, ts_ms: 7000, kind: 'result', session_id: SID, turn: 1, text: 'New ordinary result', truncated: false }))
    assertActions(false)
  })

  it('keeps the phone inbox grid and makes Approve span both columns without a delivery session', async () => {
    setViewport('phone')
    await seed()
    const history = rpc.handlers['todo.history']!
    const first = Promise.withResolvers<unknown>()
    rpc.handlers['todo.history'] = () => first.promise
    render(<Inbox />)
    const ask = screen.getByTestId('inbox-detail-rework')
    const approve = screen.getByTestId('inbox-detail-approve')
    const bar = approve.parentElement!
    const assertWithoutSession = (rerun?: HTMLElement) => {
      expect(bar).toHaveClass('grid-cols-2')
      expect([...bar.children]).toEqual(rerun ? [ask, rerun, approve] : [ask, approve])
      expect(screen.queryByTestId('inbox-detail-open-changes')).toBeNull()
      expect(approve).toHaveClass('col-span-2')
      expect(screen.getByTestId('inbox-rework-why')).toBe(bar.previousElementSibling)
      expect(screen.getByTestId('inbox-detail-review-page')).toBe(bar.nextElementSibling)
    }
    assertWithoutSession()
    expect(ask).toHaveClass('col-span-2')
    await act(async () => first.resolve(await history({}, N)))
    const rerun = await screen.findByTestId('inbox-detail-rework-run')
    expect(rerun).toBeEnabled()
    expect(approve).not.toHaveClass('col-span-2')
    expect(ask).not.toHaveClass('col-span-2')
    expect([...bar.children]).toEqual([ask, rerun, screen.getByTestId('inbox-detail-open-changes'), approve])

    rpc.handlers['todo.history'] = () => new Promise(() => {})
    act(() => useTodoHistory.getState().staleNode(N))
    assertWithoutSession(rerun)
    expect(rerun).toBeDisabled()
    expect(ask).not.toHaveClass('col-span-2')
  })

  it.each([['review', Live], ['inbox-detail', Inbox]] as const)('has no first-load rework button on wide %s', async (prefix, Surface) => {
    setViewport('desktop')
    await seed()
    rpc.handlers['todo.history'] = () => new Promise(() => {})
    render(<Surface online />)
    const approve = screen.getByTestId(`${prefix}-approve`)
    expect(approve.parentElement).toHaveClass('flex-wrap')
    expect(approve.parentElement?.firstElementChild).toBe(approve)
    expect(screen.queryByTestId(`${prefix}-rework-run`)).toBeNull()
    expect(screen.getByTestId(`${prefix}-rework`)).toHaveTextContent('Needs more work…')
  })

  it('leaves the wide inbox status below the actions and the review link', async () => {
    await seed()
    rpc.handlers['todo.history'] = () => new Promise(() => {})
    render(<Inbox />)
    const bar = screen.getByTestId('inbox-detail-approve').parentElement!
    expect(bar.lastElementChild).toBe(screen.getByTestId('inbox-detail-review-page'))
    expect(screen.getByTestId('inbox-rework-why')).toBe(bar.nextElementSibling)
  })

  it('is disabled while the node is not reachable', async () => {
    await seed()
    const view = render(<Live online />)
    await settle()
    expect(screen.getByTestId('review-rework-run')).toBeEnabled()
    act(() => useNodes.getState().patch(N, { conn: 'peer_offline' }))
    view.rerender(<Live online={false} />)
    expect(screen.getByTestId('review-rework-run')).toBeDisabled()
  })

  it('is disabled with the reason at 20 runs, and the dialog counts down near the limit', async () => {
    const ids = (n: number) => [...Array.from({ length: n - 1 }, (_, i) => `old${i}`), 'r1']
    await mount({ runs: ids(20) })
    expect(await screen.findByTestId('review-rework-run')).toBeDisabled()
    expect(screen.getByTestId('rework-full')).toHaveTextContent('limit of 20 flow runs')
  })

  it('at 18 runs the dialog says two are left', async () => {
    const user = userEvent.setup()
    await mount({ runs: [...Array.from({ length: 17 }, (_, i) => `old${i}`), 'r1'] })
    await user.click(await screen.findByTestId('review-rework-run'))
    expect(await screen.findByTestId('rework-runs-left')).toHaveTextContent('2 more flow runs')
  })

  it.each([true, false])('keeps the row actions and label with flow_rework=%s', async (flow_rework) => {
    capabilities({ flow_rework })
    await seed()
    render(<Inbox />)
    await settle()
    expect(screen.queryByTestId('inbox-rework-run')).toBeNull()
    const label = flow_rework ? 'Ask in the session…' : 'Needs more work…'
    expect(screen.getByTestId('inbox-rework')).toHaveTextContent(label)
    expect(screen.getByTestId('inbox-approve')).toBeEnabled()
    expect(screen.getByTestId('inbox-open-changes')).toBeInTheDocument()
    if (flow_rework) expect(screen.getByTestId('inbox-detail-rework-run')).toBeEnabled()
    else expect(screen.queryByTestId('inbox-detail-rework-run')).toBeNull()
    expect(screen.getByTestId('inbox-detail-rework')).toHaveTextContent(label)
  })
})

function assertChanged() {
  const warning = screen.getByTestId('rework-changed')
  expect(warning).toHaveTextContent('The result changed after you opened this page.')
  expect(warning).toHaveTextContent(`You looked at ${HEAD.slice(0, 12)}. The result is now at ${'e'.repeat(12)}.`)
  expect(warning).toHaveTextContent('Close this dialog and look at the result again.')
  expect(screen.getByText('Your note is kept', { exact: false })).toBeVisible()
  expect(screen.getByText('Keep the query string', { selector: 'pre' })).toBeVisible()
  expect(screen.queryByTestId('rework-start')).toBeNull()
  expect(screen.queryByTestId('rework-note')).toBeNull()
  expect(screen.queryByRole('combobox')).toBeNull()
  expect(screen.queryByRole('button', { name: 'Start flow' })).toBeNull()
}

describe('the dialog', () => {
  it('sends the run, the commit the worktree is at now and the note, without a base', async () => {
    const user = userEvent.setup()
    await mount()
    await fill(user)
    expect(screen.getByTestId('rework-start')).toHaveTextContent(HEAD.slice(0, 12))
    expect(screen.getByTestId('rework-start')).toHaveTextContent('anycon/fix-login is not changed and is not pushed')
    await submit(user)
    expect(starts()).toHaveLength(1)
    const sent = starts()[0]!
    expect(sent).toEqual({
      todo_id: 't1',
      flow_id: 'builtin:plan-build-review',
      run_id: expect.any(String),
      project: 'proj',
      roles: { writer: { agent: expect.any(String), no_push: true } },
      limits: { max_dispatches: 3 },
      rework: { run_id: 'r1', sha: HEAD, note: 'Keep the query string  \n' },
    })
    expect(sent).not.toHaveProperty('base')
    expect(screen.queryByTestId('dispatch-dialog')).toBeNull()
  })

  it('shows word for word what the agents receive: the label, then the note without trailing space', async () => {
    const user = userEvent.setup()
    await mount()
    await fill(user, '  indented\n\nsecond line \n\n')
    expect(screen.getByTestId('rework-sent').textContent).toBe(`${REWORK_LABEL}\n  indented\n\nsecond line`)
  })

  it('counts UTF-8 bytes and will not send an empty or too long note', async () => {
    const user = userEvent.setup()
    await mount()
    await user.click(await screen.findByTestId('review-rework-run'))
    const note = await screen.findByTestId('rework-note')
    const start = () => screen.getByRole('button', { name: 'Start flow' })
    await waitFor(() => expect(screen.getByTestId('rework-start')).toHaveTextContent(HEAD.slice(0, 12)))
    expect(start()).toBeDisabled()
    fireEvent.change(note, { target: { value: ' \n ' } })
    expect(start()).toBeDisabled()
    fireEvent.change(note, { target: { value: '改' } })
    expect(screen.getByTestId('rework-remaining')).toHaveTextContent('4093 bytes left')
    await waitFor(() => expect(start()).toBeEnabled())
    fireEvent.change(note, { target: { value: '改'.repeat(1366) } })
    expect(screen.getByTestId('rework-remaining')).toHaveTextContent('-2 bytes left')
    expect(start()).toBeDisabled()
  })

  it('says what it sees of uncommitted changes without blocking the start, and reads again on request', async () => {
    let uncommitted = 2
    rpc.handlers['session.git_status'] = () => gitStatus({ head_sha: HEAD, uncommitted })
    const user = userEvent.setup()
    await mount()
    await fill(user)
    expect(screen.getByTestId('rework-dirty')).toHaveTextContent('shows uncommitted changes')
    expect(screen.getByRole('link', { name: 'Open the session' })).toBeInTheDocument()
    expect(screen.getByRole('button', { name: 'Start flow' })).toBeEnabled()
    uncommitted = 0
    await user.click(screen.getByRole('button', { name: 'Check again' }))
    await waitFor(() => expect(screen.queryByTestId('rework-dirty')).toBeNull())
  })

  it('will not guess the commit when the run’s worktree was removed', async () => {
    rpc.handlers[METHODS.FLOW_RUN_GET] = () => ({ run: run({ worktree: worktree({ state: 'removed' }) }), flow: builtinFlow(), execs: [flowExec({ status: 'ok', session_id: SID, output_sha: HEAD })], has_more: false })
    const user = userEvent.setup()
    await mount()
    await user.click(await screen.findByTestId('review-rework-run'))
    fireEvent.change(await screen.findByTestId('rework-note'), { target: { value: 'x' } })
    expect(screen.getByTestId('rework-start')).toHaveTextContent('worktree was removed')
    await waitFor(() => expect(screen.getByRole('button', { name: 'Start flow' })).toBeDisabled())
  })

  it('asks for another flow when the earlier one is gone', async () => {
    rpc.handlers[METHODS.FLOW_LIST] = () => ({ flows: [] })
    const user = userEvent.setup()
    await mount()
    await user.click(await screen.findByTestId('review-rework-run'))
    expect(await screen.findByTestId('rework-flow-gone')).toBeInTheDocument()
    expect(screen.queryByRole('button', { name: 'Start flow' })).toBeNull()
  })

  it.each([
    ['invalid', 'rework.sha', 'dirty', 'Commit or discard them in its session'],
    ['invalid', 'rework.sha', 'gone', 'no longer exists in this project'],
    ['invalid', 'rework.sha', 'worktree', 'cannot be checked'],
    ['invalid', 'rework.run_id', 'not_found', 'no longer has the earlier run'],
    ['invalid', 'rework.run_id', 'not_done', 'has not finished, so it cannot'],
    ['invalid', 'rework.note', 'empty', 'Write what should change first'],
    ['invalid', 'rework.note', 'too_long', 'at most 4096 bytes'],
    ['busy', '', 'flow_run', 'still working on the result'],
    ['invalid', 'todo_id', 'run_active', 'Wait for it, or cancel it'],
    ['invalid', 'todo_id', 'too_many_runs', 'Add a new to-do'],
  ])('%s %s %s has its own sentence', async (code, field, reason, text) => {
    rpc.handlers[METHODS.FLOW_START] = () => refuse(code, field, reason)
    const user = userEvent.setup()
    await mount()
    await fill(user)
    await submit(user)
    expect(screen.getByRole('alert')).toHaveTextContent(text)
    expect(starts()).toHaveLength(1)
  })

  it('“moved” reads the result again and will not send from this dialog any more', async () => {
    let head = HEAD
    rpc.handlers['session.git_status'] = () => gitStatus({ head_sha: head })
    rpc.handlers[METHODS.FLOW_START] = () => {
      head = 'e'.repeat(40)
      return refuse('invalid', 'rework.sha', 'moved', head)
    }
    const user = userEvent.setup()
    await mount()
    await fill(user)
    const diffs = () => rpc.calls.filter((c) => c.method === 'session.diff').length
    const before = { diff: diffs(), git: gitReads() }
    await submit(user)
    assertChanged()
    expect(screen.getByTestId('rework-changed')).toHaveFocus()
    expect(screen.getByTestId('rework-changed')).toHaveTextContent('Nothing was started.')
    expect(diffs()).toBeGreaterThan(before.diff)
    expect(gitReads()).toBeGreaterThan(before.git)
    expect(starts()).toHaveLength(1)
    // 关掉看过之后再开：按新的提交开始
    await user.click(screen.getByTestId('rework-close'))
    await user.click(screen.getByTestId('review-rework-run'))
    expect(await screen.findByTestId('rework-note')).toHaveValue('Keep the query string  \n')
    await waitFor(() => expect(screen.getByRole('button', { name: 'Start flow' })).toBeEnabled())
    expect(screen.getByTestId('rework-start')).toHaveTextContent('e'.repeat(12))
    expect(screen.queryByTestId('rework-changed')).toBeNull()
  })

})

/** 这一项在节点上变了（列表里的运行、activity）。 */
const todoChanges = async (over: object) => {
  act(() => useTodos.getState().mergeItems(N, [todoItem({ ...daemon.todos.get('t1')!, updated_ms: daemon.todos.get('t1')!.updated_ms + 1, ...over })]))
  await settle()
}
/** 另一次运行做完了，交付换成它。 */
const newerFinished = async (id: string) => {
  rpc.handlers['todo.history'] = () => ({
    events: [
      { seq: 9, ts_ms: 9000, kind: 'flow_finished', run_id: id, outcome: 'done', dispatches: 2 },
      { seq: 5, ts_ms: 5000, kind: 'flow_finished', run_id: 'r1', outcome: 'done', dispatches: 2 },
    ],
    has_more: false,
  })
  rpc.handlers[METHODS.FLOW_RUN_GET] = (p: unknown) => ({ run: run({ id: (p as { id: string }).id }), flow: builtinFlow(), execs: [flowExec({ status: 'ok', session_id: SID })], has_more: false })
  useTodoHistory.getState().reset()
  await todoChanges({ runs: ['r1', id] as never })
}
const start = () => screen.getByRole('button', { name: 'Start flow' })

describe('an open dialog', () => {
  it('stays on the run it was opened for when a newer run finishes, and will not send', async () => {
    const user = userEvent.setup()
    await mount()
    await fill(user)
    await newerFinished('r7')
    expect(screen.getByTestId('dispatch-dialog')).toBeInTheDocument()
    expect(screen.getByTestId('rework-changed')).toHaveTextContent('Close this dialog')
    expect(screen.queryByRole('button', { name: 'Start flow' })).toBeNull()
    expect(screen.getByText('Keep the query string', { selector: 'pre' })).toBeVisible()
    expect(starts()).toHaveLength(0)
  })

  it('keeps the warning open when a run starts elsewhere while the person is typing', async () => {
    const user = userEvent.setup()
    await mount()
    await user.click(screen.getByTestId('review-rework-run'))
    await user.type(await screen.findByTestId('rework-note'), 'abc d')
    act(() => handleFlowRunChanged(N, { run: flowRun({ id: 'r7', todo_id: 't1', status: 'running' }) }))
    const warning = screen.getByTestId('rework-changed')
    expect(warning).toHaveFocus()
    await user.keyboard(' e')
    await user.keyboard('{Enter}')
    expect(screen.getByTestId('dispatch-dialog')).toBeInTheDocument()
    expect(warning).toHaveFocus()
    expect(screen.getByText('abc d', { selector: 'pre' })).toBeVisible()
    expect(useRunReworkNotes.getState().byKey[`${N}:t1`]).toBe('abc d')
    expect(screen.queryByRole('button', { name: 'Start flow' })).toBeNull()
    await user.tab()
    expect(screen.getByTestId('rework-close')).toHaveFocus()
  })

  it('keeps Close focused across a draft update and a further run', async () => {
    const user = userEvent.setup()
    await mount()
    await fill(user)
    act(() => handleFlowRunChanged(N, { run: flowRun({ id: 'r7', todo_id: 't1', status: 'running' }) }))
    expect(screen.getByTestId('rework-changed')).toHaveFocus()
    await user.tab()
    const close = screen.getByTestId('rework-close')
    expect(close).toHaveFocus()

    act(() => useRunReworkNotes.getState().set(N, 't1', 'Updated draft'))
    expect(screen.getByText('Updated draft', { selector: 'pre' })).toBeVisible()
    expect(close).toHaveFocus()

    await newerFinished('r8')
    expect(screen.getByTestId('rework-close')).toBe(close)
    expect(close).toHaveFocus()
  })

  it.each([
    ['unknown', () => ({ events: [], has_more: true, next_before_seq: 1 })],
    ['error', () => { throw linkError() }],
  ])('keeps the dialog and the note while the delivery is %s, and sends again once it is read', async (_name, broken) => {
    const user = userEvent.setup()
    await mount()
    await fill(user)
    const good = rpc.handlers['todo.history']!
    rpc.handlers['todo.history'] = broken
    act(() => useTodoHistory.getState().reset())
    await settle()
    expect(screen.getByTestId('dispatch-dialog')).toBeInTheDocument()
    expect(screen.getByTestId('rework-hold')).toBeInTheDocument()
    expect(start()).toBeDisabled()
    expect(screen.getByTestId('rework-note')).toHaveValue('Keep the query string  \n')
    rpc.handlers['todo.history'] = good
    act(() => useTodoHistory.getState().reset())
    await settle()
    expect(screen.queryByTestId('rework-hold')).toBeNull()
    expect(start()).toBeEnabled()
  })

  it('keeps an open draft on hold until an online delivery reread completes', async () => {
    const user = userEvent.setup()
    await mount()
    await fill(user, 'Keep my draft')
    const history = rpc.handlers['todo.history']!
    const pending = Promise.withResolvers<unknown>()
    rpc.handlers['todo.history'] = () => pending.promise
    act(() => useTodoHistory.getState().staleNode(N))
    expect(screen.getByTestId('rework-note')).toHaveValue('Keep my draft')
    expect(screen.getByTestId('rework-hold')).toHaveTextContent('Reading the result again')
    expect(start()).toBeDisabled()
    await act(async () => pending.resolve(await history({}, N)))
    await waitFor(() => expect(start()).toBeEnabled())
    expect(screen.getByTestId('rework-note')).toHaveValue('Keep my draft')
  })

  it('sends nothing once the node stops offering rework', async () => {
    const user = userEvent.setup()
    await mount()
    await fill(user)
    act(() => capabilities({ flow_rework: false }))
    expect(screen.getByTestId('rework-hold')).toHaveTextContent('does not offer rework')
    expect(start()).toBeDisabled()
    fireEvent.submit(start().closest('form')!)
    await settle()
    expect(starts()).toHaveLength(0)
  })

  it('keeps the note through close, a lost connection and reopening', async () => {
    const user = userEvent.setup()
    await seed()
    const view = render(<Live online />)
    await settle()
    await fill(user)
    await user.click(screen.getByRole('button', { name: 'Cancel' }))
    act(() => useNodes.getState().patch(N, { conn: 'peer_offline' }))
    view.rerender(<Live online={false} />)
    act(() => useNodes.getState().patch(N, { conn: 'ready' }))
    view.rerender(<Live online />)
    await settle()
    await user.click(screen.getByTestId('review-rework-run'))
    expect(await screen.findByTestId('rework-note')).toHaveValue('Keep the query string  \n')
  })

  it('shares the note between the expanded inbox card and the review page', async () => {
    const user = userEvent.setup()
    await seed()
    const inbox = render(<Inbox />)
    await settle()
    await user.click(screen.getByTestId('inbox-detail-rework-run'))
    fireEvent.change(await screen.findByTestId('rework-note'), { target: { value: 'from the inbox' } })
    await user.click(screen.getByRole('button', { name: 'Cancel' }))
    inbox.unmount()
    useReworkDialog.getState().reset()
    render(<Live online />)
    await settle()
    await user.click(screen.getByTestId('review-rework-run'))
    expect(await screen.findByTestId('rework-note')).toHaveValue('from the inbox')
  })

  it('stays open when the row and detail that opened it are gone', async () => {
    const user = userEvent.setup()
    await seed()
    function Parts({ shown }: { shown: boolean }) {
      const todo = useTodoView([N]).find((v) => v.id === 't1')
      return (
        <>
          {shown && todo ? <ReviewDetail item={{ key: `review:${N}:t1`, nodeId: N, todo } as never} online /> : null}
          <ReworkDialogHost />
        </>
      )
    }
    const view = render(<Parts shown />)
    await settle()
    await user.click(screen.getByTestId('inbox-detail-rework-run'))
    fireEvent.change(await screen.findByTestId('rework-note'), { target: { value: 'x' } })
    view.rerender(<Parts shown={false} />)
    expect(screen.getByTestId('rework-note')).toHaveValue('x')
    await waitFor(() => expect(start()).toBeEnabled())
  })

  it.each(['review-rework-run', 'inbox-detail-rework-run'])('%s: will not send when HEAD moved after the changes were read', async (entry) => {
    let head = HEAD
    rpc.handlers['session.git_status'] = () => gitStatus({ head_sha: head })
    const user = userEvent.setup()
    await seed()
    render(entry === 'review-rework-run' ? <Live online /> : <Inbox />)
    await settle()
    useRunReworkNotes.getState().set(N, 't1', 'Keep the query string  \n')
    act(() => useTodos.getState().setOutbox([{
      node_id: N, id: 't1', state: 'pending', created_at: 2000,
      op: { kind: 'update', fields: { title: 'Edited locally' } },
    }]))
    head = 'e'.repeat(40)
    await user.click(screen.getByTestId(entry))
    await screen.findByTestId('rework-changed')
    assertChanged()
    expect(screen.queryByTestId('dispatch-unsaved')).toBeNull()
    expect(screen.getByTestId('rework-changed')).not.toHaveTextContent('Nothing was started.')
    expect(starts()).toHaveLength(0)
  })

  it('“Check again” finds out that the worktree was removed after the run was read', async () => {
    const user = userEvent.setup()
    await mount()
    rpc.handlers['session.git_status'] = () => { throw linkError() }
    await user.click(screen.getByTestId('review-rework-run'))
    expect(await screen.findByRole('button', { name: 'Check again' })).toBeInTheDocument()
    rpc.handlers[METHODS.FLOW_RUN_GET] = () => ({ run: run({ worktree: worktree({ state: 'removed' }) }), flow: builtinFlow(), execs: [flowExec({ status: 'ok', session_id: SID })], has_more: false })
    await user.click(screen.getByRole('button', { name: 'Check again' }))
    await waitFor(() => expect(screen.getByTestId('rework-start')).toHaveTextContent('worktree was removed'))
  })

  it('reworks the same run from the commit of work done after it', async () => {
    rpc.handlers['todo.history'] = () => ({
      events: [
        { seq: 7, ts_ms: 7000, kind: 'result', session_id: SID, turn: 2, text: 'Also fixed', truncated: false, run_id: 'r1' },
        { seq: 5, ts_ms: 5000, kind: 'flow_finished', run_id: 'r1', outcome: 'done', dispatches: 2 },
      ],
      has_more: false,
    })
    const user = userEvent.setup()
    await mount()
    await fill(user)
    await submit(user)
    expect(starts()[0]!.rework).toEqual({ run_id: 'r1', sha: HEAD, note: 'Keep the query string  \n' })
  })
})

/** 回执丢了：第一次（和 `lose` 设回真之后的每一次）请求没有回复。 */
function losingStart(): { lose: boolean } {
  const link = { lose: true }
  rpc.handlers[METHODS.FLOW_START] = () => {
    if (link.lose) throw linkError()
    return { run: flowRun({ id: 'r2' }), todo: daemon.todos.get('t1') }
  }
  return link
}
const flowGets = () => rpc.calls.filter((c) => c.method === METHODS.FLOW_GET).length
const resend = () => screen.getByRole('button', { name: 'Send the same request again' })

/** 打开、填好、发出、回执丢了。 */
async function loseReply(user: ReturnType<typeof userEvent.setup>): Promise<FlowStartParams> {
  await mount()
  await fill(user)
  await submit(user)
  return starts()[0]!
}

const resendMovedMessage = 'The result has changed. The node found no run for this request and did not start one. Check the to-do and review the result again before starting another rework.'
const earlierRequestUnknown = 'The earlier request may still have started a run. If it did, the to-do will show it.'

describe('a reply that never came', () => {
  it('freezes the dialog to exactly what was sent, and resends it byte for byte', async () => {
    const link = losingStart()
    const user = userEvent.setup()
    const sent = await loseReply(user)
    expect(screen.queryByTestId('rework-note')).toBeNull()
    expect(screen.queryByRole('button', { name: 'Start flow' })).toBeNull()
    expect(screen.queryByRole('combobox')).toBeNull()
    expect(screen.getByTestId('rework-request')).toHaveTextContent('Flow: Plan, build, review')
    expect(screen.getByTestId('rework-sent').textContent).toBe(`${REWORK_LABEL}\nKeep the query string`)
    expect(screen.getByTestId('rework-lost')).toHaveTextContent('may still have started a run')
    expect(resend()).toHaveFocus()
    // 别处改了草稿：画面还是发出去的那一份
    act(() => useRunReworkNotes.getState().set(N, 't1', 'something else'))
    expect(screen.getByTestId('rework-sent').textContent).toBe(`${REWORK_LABEL}\nKeep the query string`)

    await user.click(resend())
    await settle()
    expect(starts()).toHaveLength(2)
    expect(JSON.stringify(starts()[1])).toBe(JSON.stringify(sent))
    link.lose = false
    await user.click(resend())
    await settle()
    expect(JSON.stringify(starts()[2])).toBe(JSON.stringify(sent))
    expect(screen.queryByTestId('dispatch-dialog')).toBeNull()
    // 和发出去的不一样的草稿留着
    expect(useRunReworkNotes.getState().byKey).toEqual({ [`${N}:t1`]: 'something else' })
  })

  it('keeps the frozen panel and the focus while the resend is in flight', async () => {
    losingStart()
    const user = userEvent.setup()
    await loseReply(user)
    rpc.handlers[METHODS.FLOW_START] = () => new Promise(() => {})
    const before = flowGets()
    await user.click(resend())
    await settle()
    expect(screen.getByTestId('rework-unknown')).toBeInTheDocument()
    expect(screen.queryByTestId('rework-fields')).toBeNull()
    expect(resend()).toHaveFocus()
    expect(resend()).toHaveAttribute('aria-disabled', 'true')
    await user.click(resend())
    expect(starts()).toHaveLength(2)
    expect(flowGets()).toBe(before)
  })

  it.each(['running', 'done'] as const)('its own run shows up (%s): that is success, and nothing is sent again', async (status) => {
    losingStart()
    const user = userEvent.setup()
    const own = await loseReply(user)
    if (status === 'done') await newerFinished(own.run_id!)
    else await todoChanges({ runs: ['r1', own.run_id!] as never })
    expect(screen.queryByTestId('dispatch-dialog')).toBeNull()
    expect(starts()).toHaveLength(1)
    expect(useRunReworkNotes.getState().byKey).toEqual({})
    expect(useUi.getState().toasts.map((x) => x.text)).toEqual(['Flow started'])
    expect(useReworkDialog.getState().target).toBeUndefined()
  })

  it.each(['foreign run', 'moved during resend'] as const)('shows the sent request and what is known after %s', async (reason) => {
    losingStart()
    const user = userEvent.setup()
    const sent = await loseReply(user)
    act(() => useRunReworkNotes.getState().set(N, 't1', 'A different draft'))
    if (reason === 'foreign run') {
      act(() => handleFlowRunChanged(N, { run: flowRun({ id: 'r7', todo_id: 't1', status: 'running' }) }))
      await settle()
    } else {
      rpc.handlers[METHODS.FLOW_START] = () => refuse('invalid', 'rework.sha', 'moved', 'e'.repeat(40))
      await user.click(resend())
      await settle()
      expect(starts()[1]).toEqual(sent)
    }
    const warning = screen.getByTestId('rework-changed')
    if (reason === 'moved during resend') {
      expect(warning).toHaveTextContent(resendMovedMessage)
      expect(warning).not.toHaveTextContent(earlierRequestUnknown)
      expect(warning).toHaveTextContent(`You looked at ${HEAD.slice(0, 12)}. The result is now at ${'e'.repeat(12)}.`)
    } else {
      expect(warning).toHaveTextContent('Close this dialog')
      expect(warning).toHaveTextContent(earlierRequestUnknown)
      expect(warning).not.toHaveTextContent(resendMovedMessage)
    }
    expect(screen.getByText('Text sent in the request')).toBeVisible()
    expect(screen.queryByText('What the agents receive')).toBeNull()
    expect(screen.getByTestId('rework-request')).toHaveTextContent('Flow: Plan, build, review')
    expect(screen.getByTestId('rework-request')).toHaveTextContent(`Start commit sent: ${HEAD.slice(0, 12)}`)
    expect(screen.getByTestId('rework-sent').textContent).toBe(`${REWORK_LABEL}\nKeep the query string`)
    expect(screen.queryByTestId('rework-note')).toBeNull()
    expect(screen.queryByTestId('rework-resend')).toBeNull()
    expect(screen.getByTestId('rework-close')).toBeEnabled()
  })

  it('shows the resolved outcome in a toast when the dialog closed before the moved reply', async () => {
    losingStart()
    const user = userEvent.setup()
    const sent = await loseReply(user)
    const reply = Promise.withResolvers<void>()
    rpc.handlers[METHODS.FLOW_START] = () => reply.promise.then(() => refuse('invalid', 'rework.sha', 'moved', 'e'.repeat(40)))

    await user.click(resend())
    expect(starts()[1]).toEqual(sent)
    await user.click(screen.getByTestId('rework-close'))
    expect(screen.queryByTestId('dispatch-dialog')).toBeNull()
    expect(useUi.getState().toasts).toHaveLength(0)

    await act(async () => reply.resolve())
    expect(useUi.getState().toasts).toMatchObject([{ kind: 'error', text: resendMovedMessage }])
  })

  it('the resend is refused: says why, and only closing is left; reopening starts over', async () => {
    losingStart()
    const user = userEvent.setup()
    const sent = await loseReply(user)
    rpc.handlers[METHODS.FLOW_START] = () => refuse('invalid', 'todo_id', 'too_many_runs')
    await user.click(resend())
    await settle()
    expect(screen.getByTestId('rework-refused')).toHaveTextContent('Add a new to-do')
    expect(screen.queryByTestId('rework-resend')).toBeNull()
    expect(screen.queryByTestId('rework-note')).toBeNull()
    await user.click(screen.getByTestId('rework-close'))
    await user.click(screen.getByTestId('review-rework-run'))
    expect(await screen.findByTestId('rework-note')).toHaveValue('Keep the query string  \n')
    await waitFor(() => expect(start()).toBeEnabled())
    await submit(user)
    expect(starts().at(-1)!.run_id).not.toBe(sent.run_id)
  })

  it('is not resent to a node that no longer offers rework', async () => {
    losingStart()
    const user = userEvent.setup()
    await loseReply(user)
    act(() => capabilities({ flow_rework: false }))
    expect(resend()).toBeDisabled()
    expect(screen.getByTestId('rework-hold')).toHaveTextContent('does not offer rework')
    act(() => capabilities())
    act(() => useNodes.getState().patch(N, { conn: 'peer_offline' }))
    expect(resend()).toBeDisabled()
  })

  it('closing drops the request: the next dialog sends a new run_id', async () => {
    const link = losingStart()
    const user = userEvent.setup()
    const sent = await loseReply(user)
    await user.click(screen.getByTestId('rework-close'))
    expect(useReworkDialog.getState().target).toBeUndefined()
    link.lose = false
    await user.click(screen.getByTestId('review-rework-run'))
    await waitFor(() => expect(start()).toBeEnabled())
    await submit(user)
    expect(starts()[1]!.run_id).not.toBe(sent.run_id)
  })

  it('a refused first request leaves the form editable, and the next send has a new run_id', async () => {
    rpc.handlers[METHODS.FLOW_START] = () => refuse('invalid', 'rework.sha', 'dirty')
    const user = userEvent.setup()
    await mount()
    await fill(user)
    await submit(user)
    fireEvent.change(screen.getByTestId('rework-note'), { target: { value: 'again' } })
    await submit(user)
    expect(starts()).toHaveLength(2)
    expect(starts()[1]!.run_id).not.toBe(starts()[0]!.run_id)
    expect(starts()[1]!.rework!.note).toBe('again')
  })
})

it('a closed dialog leaves nothing mounted that would read the history again', async () => {
  await seed()
  render(<ReworkDialogHost />)
  act(() => {
    useReworkDialog.getState().show({ nodeId: N, todoId: 't1', detail: { run: run(), flow: builtinFlow(), execs: [], has_more: false }, knownRuns: ['r1'], opener: null, onReload: vi.fn() })
  })
  await settle()
  act(() => useReworkDialog.getState().close())
  await settle()
  expect(useReworkDialog.getState().target).toBeUndefined()
  const reads = () => rpc.calls.filter((c) => c.method === 'todo.history').length
  const before = reads()
  act(() => useTodoHistory.getState().reset())
  await settle()
  expect(reads()).toBe(before)
})

describe('reading HEAD and the changes', () => {
  const diffs = () => rpc.calls.filter((c) => c.method === 'session.diff')
  const gate = <T,>(value: T) => {
    let open!: () => void
    const promise = new Promise<T>((resolve) => (open = () => resolve(value)))
    return { promise, open }
  }

  it.each(['page', 'inbox'])('%s: asks for HEAD first, and shows the changes after 1.5 s when HEAD does not answer', async (where) => {
    const git = gate(gitStatus({ head_sha: HEAD }))
    rpc.handlers['session.git_status'] = () => git.promise
    await seed()
    render(where === 'page' ? <Live online /> : <Inbox />)
    await settle()
    expect(gitReads()).toBeGreaterThan(0)
    expect(diffs()).toHaveLength(0)
    await act(async () => new Promise((r) => setTimeout(r, HEAD_WAIT_MS)))
    expect(screen.getByTestId(where === 'page' ? 'review-changes' : 'inbox-review-counts')).toBeInTheDocument()
    // 改动已经发出去之后才到的 HEAD 不记：对话框读到别的提交也照样能发
    await act(async () => git.open())
    await settle()
    rpc.handlers['session.git_status'] = () => gitStatus({ head_sha: 'e'.repeat(40) })
    const user = userEvent.setup()
    await user.click(screen.getByTestId(where === 'page' ? 'review-rework-run' : 'inbox-detail-rework-run'))
    fireEvent.change(await screen.findByTestId('rework-note'), { target: { value: 'x' } })
    await waitFor(() => expect(start()).toBeEnabled())
    expect(screen.queryByTestId('rework-changed')).toBeNull()
  })

  it('a delivery that cannot be reworked reads the changes without asking for HEAD', async () => {
    capabilities({ flow_rework: false })
    await seed()
    render(<Inbox />)
    await settle()
    expect(diffs().length).toBeGreaterThan(0)
    expect(gitReads()).toBe(0)
  })

  it('opening the dialog re-reads the changes of that to-do only', () => {
    useReviewUi.setState({ reloads: {} })
    useReviewUi.getState().reload(`${N}:t1`)
    expect(useReviewUi.getState().reloads).toEqual({ [`${N}:t1`]: 1 })
  })
})

describe('a newer run in progress', () => {
  it('disables the action and says why', async () => {
    await mount()
    act(() => handleFlowRunChanged(N, { run: flowRun({ id: 'r7', todo_id: 't1', status: 'paused' }) }))
    expect(screen.getByTestId('review-rework-run')).toBeDisabled()
    expect(screen.getByTestId('rework-active')).toHaveTextContent('has not finished')
  })
})

describe('the review page of a rework run', () => {
  const rework = { run_id: 'r0', sha: 'f'.repeat(40), origin_sha: 'a'.repeat(40) }

  it('says the changes are those since the previous result and shows the note', async () => {
    rpc.handlers[METHODS.FLOW_RUN_GET] = () => ({ run: run({ rework }), flow: builtinFlow(), execs: [flowExec({ status: 'ok', session_id: SID })], has_more: false, rework_note: 'Keep the\nquery string' })
    const user = userEvent.setup()
    await mount()
    const line = await screen.findByTestId('flow-rework')
    expect(line).toHaveTextContent(`The changes shown are those since the previous result ${'f'.repeat(12)}.`)
    expect(screen.queryByTestId('flow-rework-note')).toBeNull()
    await user.click(screen.getByTestId('flow-rework-toggle'))
    expect(screen.getByTestId('flow-rework-note').textContent).toBe('Keep the\nquery string')
  })

  it('does not speak of the changes shown when there are none to show', async () => {
    rpc.handlers[METHODS.FLOW_RUN_GET] = () => ({ run: run({ rework }), flow: builtinFlow(), execs: [flowExec({ status: 'ok', session_id: SID })], has_more: false })
    useSessions.setState({ list: {} })
    await mount()
    expect(await screen.findByTestId('flow-rework')).toHaveTextContent('Rework of an earlier run, starting from')
  })
})
