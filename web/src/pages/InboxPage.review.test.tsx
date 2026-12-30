// 「待处理」页的「待验收」段（spec/web.md § 4.11）：派发过、`activity = review` 的清单项；行上有结果摘要和改动统计，动作是通过 / 再改改 / 打开改动；
// 数量只写在段标题上，不进导航数字、角标、标题；不自动选中、不自动展开；审批的安全规则（按 key 选中、占位）照旧。
import { act, render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { METHODS, type NodeInfo } from '@/protocol'
import * as db from '@/db'
import i18next from '@/i18n'
import { builtinFlow, diffFile, flowExec, flowRun, nodeEntry, nodeInfo, summary, todoItem, worktree } from '@/test/factories'
import { FakeRpc, rpcError } from '@/test/fakeRpc'
import { FakeTodoDaemon, linkError } from '@/test/fakeTodoDaemon'
import { mockRouter } from '@/test/routerMock'
import { resetViewport, setViewport } from '@/test/viewport'
import { setRpc } from '@/transport/instance'
import { formatDateTime, formatShortDateTime } from '@/lib/format'
import { inboxNowCount } from '@/features/inbox/derive'
import { getInboxSnapshot, inboxNowCountFromStores } from '@/features/inbox/model'
import { useReviewUi } from '@/features/inbox/ui/ReviewParts'
import { useInflight } from '@/features/session/inflight'
import { useTodoHistory } from '@/features/todos/history'
import { useReworkDrafts } from '@/features/todos/reworkDraft'
import { handleTodoChanged, resetTodosMemory, syncTodos } from '@/features/todos/service'
import { useEnroll } from '@/stores/enroll'
import { useNodes } from '@/stores/nodes'
import { usePrefs } from '@/stores/prefs'
import { useSessions } from '@/stores/sessions'
import { useUi } from '@/stores/ui'

vi.mock('@tanstack/react-router', async (orig) => mockRouter(await orig<object>(), vi.fn(), {}, { pathname: '/inbox' }))

import { InboxPage } from './InboxPage'
import { endRuns, startRun } from '@/test/flowRuns'
import { resetRunStop, useRunStop } from '@/features/todos/runStop'
import { detailFocusable } from '@/features/inbox/useSelection'
import { RunStopDialog } from '@/features/todos/ui/RunStopDialog'

const A = 'a'.repeat(32)
const info = { capabilities: { todo: true } } as unknown as NodeInfo
let rpc: FakeRpc
let daemon: FakeTodoDaemon
const flush = async (): Promise<void> => {
  await act(async () => {
    for (let i = 0; i < 20; i++) await new Promise((r) => setTimeout(r, 5))
  })
}
const result = (text: string) => ({ seq: 2, ts_ms: 2000, kind: 'result', session_id: 's1', turn: 1, text, truncated: false }) as never
const reviewItem = (id: string, over: Partial<Parameters<typeof todoItem>[0]> = {}) => todoItem({ id, title: `review ${id}`, activity: 'review' as never, sessions: ['s1'] as never, updated_ms: 100, ...over })
const reviewRows = (): HTMLElement[] => within(screen.getByTestId('inbox-section-review')).queryAllByTestId('inbox-row')

async function load(...items: Array<ReturnType<typeof todoItem>>): Promise<void> {
  daemon.seed(...items)
  await syncTodos(A)
  render(<InboxPage />)
  await flush()
}

beforeEach(async () => {
  await db.resetDb()
  rpc = new FakeRpc()
  daemon = new FakeTodoDaemon()
  daemon.install(rpc)
  setRpc(rpc)
  rpc.handlers['todo.history'] = () => ({ events: [result('Fixed the redirect.\nSecond line.')], has_more: false })
  rpc.handlers['session.diff'] = () => ({ from_sha: 'a'.repeat(40), files: [diffFile({ path: 'a.ts', additions: 5, deletions: 2 }), diffFile({ path: 'b.ts', additions: 1, deletions: 0 })] })
  rpc.handlers['session.send'] = () => ({ queued: false })
  resetViewport()
  useInflight.setState({ ids: new Set(), handled: new Set() })
  usePrefs.setState({ sidebarNodes: null })
  useEnroll.setState({ items: {}, resolved: {}, dialog: null })
  useSessions.setState({ list: { s1: { ...summary({ id: 's1', status: 'idle', worktree: worktree() }), node_id: A, cached_seq: 0 } as never }, pending: {}, open: {} })
  useNodes.setState({ byId: { [A]: nodeEntry({ id: A, name: 'alpha', info, conn: 'ready' }) }, order: [A], loaded: true })
  useTodoHistory.getState().reset()
  useReviewUi.setState({ reworkKey: null })
  useReworkDrafts.getState().reset()
  resetTodosMemory()
  useUi.setState({ toasts: [] })
})
afterEach(() => {
  setRpc(null)
  vi.restoreAllMocks()
})

describe('To review section', () => {
  it('lists the items in review with the count on the header, between “now” and “later”; the rows show the result summary and the change counts', async () => {
    await load(reviewItem('r1'), reviewItem('r2', { activity: 'working' as never }), todoItem({ id: 'plain', title: 'plain' }))
    expect(reviewRows()).toHaveLength(1)
    expect(screen.getByTestId('inbox-count-review')).toHaveTextContent('1')
    const brief = await screen.findByTestId('inbox-review-brief')
    expect(brief).toHaveTextContent('Fixed the redirect.')
    expect(brief).toHaveTextContent('2 files changed')
    expect(brief).toHaveTextContent('+6 −2')
    expect(brief).not.toHaveTextContent('Second line')
    const ids = [...document.querySelectorAll('[data-testid^="inbox-section-"]')].map((n) => n.getAttribute('data-testid'))
    expect(ids).toEqual(['inbox-section-review'])
  })

  it('is not counted in the now count, the badge or the title: only the section header has the number', async () => {
    daemon.seed(reviewItem('r1'), reviewItem('r2'))
    await syncTodos(A)
    expect(inboxNowCount(getInboxSnapshot().model)).toBe(0)
    expect(inboxNowCountFromStores()).toBe(0)
  })

  it('is never auto-selected or auto-expanded: not on a wide screen, not on a phone', async () => {
    await load(reviewItem('r1'))
    expect(screen.queryByTestId('inbox-detail')).toBeNull()
    expect(screen.queryByTestId('inbox-review-detail')).toBeNull()
    expect(rpc.calls.some((c) => c.method === 'session.send')).toBe(false)
  })

  it('on a phone nothing is expanded by default either', async () => {
    setViewport('phone')
    await load(reviewItem('r1'))
    expect(screen.queryByTestId('inbox-inline-detail')).toBeNull()
  })

  it('clicking a row shows the conclusion (sanitised Markdown) and the three actions plus the review page link', async () => {
    const user = userEvent.setup()
    rpc.handlers['todo.history'] = () => ({ events: [result('Done. <script>alert(1)</script> **bold**\n\n::git-stage{cwd="/w"}')], has_more: false })
    await load(reviewItem('r1'))
    await user.click(screen.getByTestId('inbox-row-main'))
    const box = await screen.findByTestId('inbox-review-result')
    expect(within(box).getByTestId('assistant-marker')).toHaveTextContent('Git staging')
    expect(box).toHaveTextContent('Done.')
    expect(box.querySelector('script')).toBeNull()
    expect(screen.getByTestId('inbox-detail-approve')).toBeEnabled()
    expect(screen.getByTestId('inbox-detail-rework')).toBeEnabled()
    expect(screen.getByTestId('inbox-detail-open-changes')).toHaveAttribute('href', expect.stringContaining('/s/s1'))
    expect(screen.getByTestId('inbox-detail-review-page')).toHaveAttribute('href', expect.stringContaining('/review'))
  })
})

describe('the actions', () => {
  it('Approve on the row sets the state to done and the row leaves', async () => {
    const user = userEvent.setup()
    await load(reviewItem('r1'))
    await user.click(screen.getByTestId('inbox-approve'))
    await waitFor(() => expect(daemon.todos.get('r1')!.state).toBe('done'))
    await flush()
    expect(screen.queryByTestId('inbox-section-review')).toBeNull()
  })

  it('Needs more work on the row selects it and opens the input; sending goes to the latest linked session only, and an empty text sends nothing', async () => {
    const user = userEvent.setup()
    await load(reviewItem('r1'))
    await user.click(screen.getByTestId('inbox-rework'))
    expect(await screen.findByTestId('inbox-rework-box')).toBeInTheDocument()
    expect(screen.getByTestId('inbox-rework-send')).toBeDisabled()
    await user.type(screen.getByTestId('inbox-rework-input'), 'handle the empty case')
    await user.click(screen.getByTestId('inbox-rework-send'))
    await waitFor(() => expect(rpc.calls.find((c) => c.method === 'session.send')?.params).toMatchObject({ session_id: 's1', content: 'handle the empty case' }))
    // 状态没改：activity 由 daemon 随会话变回处理中
    expect(daemon.todos.get('r1')!.state).toBe('open')
  })

  it('Open the changes links to the session’s changes view', async () => {
    await load(reviewItem('r1'))
    expect(screen.getByTestId('inbox-open-changes')).toHaveAttribute('href', expect.stringContaining('/s/s1'))
  })

  it('the actions are disabled while the node is offline', async () => {
    useNodes.getState().patch(A, { conn: 'peer_offline' })
    await load(reviewItem('r1'))
    expect(screen.getByTestId('inbox-approve')).toBeDisabled()
    expect(screen.getByTestId('inbox-rework')).toBeDisabled()
  })
})

describe('selection stays safe', () => {
  it('an item that leaves because another device approved it leaves a placeholder, it does not hand the selection to the next item', async () => {
    const user = userEvent.setup()
    await load(reviewItem('r1'), reviewItem('r2', { updated_ms: 200 }))
    await user.click(reviewRows()[0]!.querySelector('[data-testid="inbox-row-main"]')!)
    await screen.findByTestId('inbox-review-detail')
    act(() => handleTodoChanged(A, { id: 'r1', todo: todoItem({ id: 'r1', title: 'review r1', state: 'done', activity: undefined, sessions: ['s1'] as never, updated_ms: 300 }) }))
    await flush()
    expect(screen.getByTestId('inbox-ghost')).toBeInTheDocument()
    expect(screen.queryByTestId('inbox-review-detail')).toBeNull()
  })

  it('approving here advances only within the review section (never into the next kind of item)', async () => {
    const user = userEvent.setup()
    await load(reviewItem('r1', { updated_ms: 100 }), reviewItem('r2', { updated_ms: 200 }))
    await user.click(reviewRows()[0]!.querySelector('[data-testid="inbox-row-main"]')!)
    await user.click(await screen.findByTestId('inbox-detail-approve'))
    await waitFor(() => expect(reviewRows()).toHaveLength(1))
    // 落到同一段里的下一条
    await waitFor(() => expect(screen.getByTestId('inbox-review-detail')).toBeInTheDocument())
  })
})

describe('Needs more work from the Inbox', () => {
  it('a link failure says it was not delivered yet and will be sent automatically (it may have arrived): draft cleared, box closed, no second send offered, one session.send only', async () => {
    rpc.handlers['session.send'] = () => {
      throw linkError('timeout')
    }
    const user = userEvent.setup()
    await load(reviewItem('r1'))
    await user.click(screen.getByTestId('inbox-rework'))
    await user.type(await screen.findByTestId('inbox-rework-input'), 'try again please')
    await user.click(screen.getByTestId('inbox-rework-send'))
    await waitFor(() => expect(useUi.getState().toasts.some((t) => /Not delivered yet/.test(t.text) && /automatically/.test(t.text))).toBe(true))
    expect(useUi.getState().toasts.some((t) => /Sent to the agent/.test(t.text))).toBe(false)
    expect(screen.queryByTestId('inbox-rework-input')).toBeNull()
    expect(useReworkDrafts.getState().byKey).toEqual({})
    expect(rpc.calls.filter((c) => c.method === 'session.send')).toHaveLength(1)
    expect(reviewRows()).toHaveLength(1)
  })

  it('once sent, the item leaving is “handled here”: selection moves to the next item in the section, no “no longer waiting for you” placeholder; the draft is cleared', async () => {
    const user = userEvent.setup()
    await load(reviewItem('r1', { updated_ms: 100 }), reviewItem('r2', { updated_ms: 200 }))
    await user.click(reviewRows()[0]!.querySelector('[data-testid="inbox-row-main"]')!)
    await user.click(await screen.findByTestId('inbox-detail-rework'))
    await user.type(screen.getByTestId('inbox-rework-input'), 'one more thing')
    await user.click(screen.getByTestId('inbox-rework-send'))
    await waitFor(() => expect(rpc.calls.some((c) => c.method === 'session.send')).toBe(true))
    // daemon 随会话把这一项改回处理中：它离开「待验收」
    act(() => handleTodoChanged(A, { id: 'r1', todo: todoItem({ id: 'r1', title: 'review r1', activity: 'working' as never, sessions: ['s1'] as never, updated_ms: 100 }) }))
    await flush()
    expect(screen.queryByTestId('inbox-ghost')).toBeNull()
    expect(reviewRows()).toHaveLength(1)
    expect(screen.getByTestId('inbox-review-detail')).toBeInTheDocument()
    expect(useReworkDrafts.getState().byKey).toEqual({})
  })

  it('the typed text survives selecting another item and coming back', async () => {
    const user = userEvent.setup()
    await load(reviewItem('r1', { updated_ms: 100 }), reviewItem('r2', { updated_ms: 200 }))
    await user.click(reviewRows()[0]!.querySelector('[data-testid="inbox-row-main"]')!)
    await user.click(await screen.findByTestId('inbox-detail-rework'))
    await user.type(screen.getByTestId('inbox-rework-input'), 'keep this')
    await user.click(reviewRows()[1]!.querySelector('[data-testid="inbox-row-main"]')!)
    await user.click(reviewRows()[0]!.querySelector('[data-testid="inbox-row-main"]')!)
    await user.click(await screen.findByTestId('inbox-detail-rework'))
    expect(await screen.findByTestId('inbox-rework-input')).toHaveValue('keep this')
  })

  it('on a phone, “Needs more work…” on an already expanded row opens the input without collapsing the row', async () => {
    setViewport('phone')
    const user = userEvent.setup()
    await load(reviewItem('r1'))
    const row = reviewRows()[0]!
    await user.click(row.querySelector('[data-testid="inbox-row-main"]')!)
    expect(row.querySelector('[data-testid="inbox-row-main"]')).toHaveAttribute('aria-expanded', 'true')
    await user.click(screen.getByTestId('inbox-rework'))
    expect(row.querySelector('[data-testid="inbox-row-main"]')).toHaveAttribute('aria-expanded', 'true')
    expect(await screen.findByTestId('inbox-rework-input')).toBeVisible()
  })

  it('is disabled with the reason while the session is still working', async () => {
    useSessions.setState({ list: { s1: { ...useSessions.getState().list.s1!, status: 'running' } as never } })
    await load(reviewItem('r1'))
    expect(screen.getByTestId('inbox-rework')).toBeDisabled()
    await userEvent.setup().click(reviewRows()[0]!.querySelector('[data-testid="inbox-row-main"]')!)
    expect(await screen.findByTestId('inbox-rework-why')).toHaveTextContent('still working')
  })

  it('does not target an older session while the node has not finished syncing: rework waits (Approve only needs the node)', async () => {
    useNodes.setState({ byId: { [A]: nodeEntry({ id: A, name: 'alpha', info, conn: 'ready', synced: false }) } })
    await load(reviewItem('r1', { sessions: ['s1', 's_not_loaded'] as never }))
    expect(screen.getByTestId('inbox-approve')).toBeEnabled()
    expect(screen.getByTestId('inbox-rework')).toBeDisabled()
  })

  it('Send in an open box has the same gate as the button that opens it (a restored draft opens the box on selecting the item)', async () => {
    useReworkDrafts.getState().set(A, 'r1', 'restored')
    useSessions.setState({ list: { s1: { ...useSessions.getState().list.s1!, status: 'running' } as never } })
    const user = userEvent.setup()
    await load(reviewItem('r1'))
    await user.click(reviewRows()[0]!.querySelector('[data-testid="inbox-row-main"]')!)
    expect(await screen.findByTestId('inbox-rework-input')).toHaveValue('restored')
    expect(screen.getByTestId('inbox-rework-send')).toBeDisabled()
    expect(screen.getByTestId('inbox-rework-why')).toBeInTheDocument()
  })
})

describe('In progress lists the to-do items the agent is working on', () => {
  it('shows them under “In progress” (count includes them), links to the item, and does not list their running session a second time', async () => {
    const user = userEvent.setup()
    useSessions.setState({ list: { s1: { ...summary({ id: 's1', status: 'running', todo_id: 'w1', title: 'agent session' }), node_id: A, cached_seq: 0 } as never, s2: { ...summary({ id: 's2', status: 'running', title: 'by hand' }), node_id: A, cached_seq: 0 } as never }, pending: {}, open: {} })
    await load(todoItem({ id: 'w1', title: 'Work item', project: 'upload-service', activity: 'working' as never, sessions: ['s1'] as never }), todoItem({ id: 'plain', title: 'plain' }))
    expect(screen.getByTestId('inbox-in-progress-count')).toHaveTextContent('2')
    await user.click(screen.getByTestId('inbox-in-progress-toggle'))
    const todoRow = screen.getByTestId('inbox-in-progress-todo')
    expect(todoRow).toHaveTextContent('Work item')
    expect(todoRow).toHaveAttribute('href', expect.stringContaining('/todos/'))
    const sessionRows = screen.getAllByTestId('inbox-in-progress-row')
    expect(sessionRows).toHaveLength(1)
    expect(sessionRows[0]).toHaveTextContent('by hand')
  })

  it('keeps the “notify when done” marker of a session folded into its item’s row', async () => {
    const user = userEvent.setup()
    useSessions.setState({ list: { s1: { ...summary({ id: 's1', status: 'running', todo_id: 'w1', title: 'agent session', follow_up: true } as never), node_id: A, cached_seq: 0 } as never }, pending: {}, open: {} })
    await load(todoItem({ id: 'w1', title: 'Work item', project: 'upload-service', activity: 'working' as never, sessions: ['s1'] as never }))
    await user.click(screen.getByTestId('inbox-in-progress-toggle'))
    expect(screen.getByTestId('inbox-in-progress-todo')).toHaveTextContent(/notify|remind/i)
  })

  it('an item that is only “working” because a person set the state is not listed here (activity says what the agent is doing)', async () => {
    await load(todoItem({ id: 'mine', title: 'Mine', state: 'working' as never }))
    expect(screen.queryByTestId('inbox-in-progress')).toBeNull()
  })
})

describe('the time an item was finished', () => {
  const MIN = 60_000
  const NOW = Date.UTC(2026, 0, 10, 12)
  const ago = (minutes: number): number => NOW - minutes * MIN
  const times = async (): Promise<void> => {
    const user = userEvent.setup()
    await user.click(screen.getByTestId('inbox-row-main'))
    await flush()
  }
  const expectTime = (text: string): void => {
    expect(screen.getByTestId('inbox-row-main')).toHaveTextContent(text)
    expect(screen.getByTestId('inbox-detail-since')).toHaveTextContent(text)
  }
  const flowSupport = (): void => useNodes.setState({ byId: { [A]: nodeEntry({ id: A, name: 'alpha', info: nodeInfo({ capabilities: { ...nodeInfo().capabilities, todo: true, flow: true, flow_follow_up: true } }), conn: 'ready' }) } })
  const detail = { run: flowRun({ status: 'done', finished_ms: ago(5) }), flow: builtinFlow(), has_more: false, execs: [flowExec({ status: 'ok', session_id: 's1' })] }
  const finished = { seq: 3, ts_ms: ago(5), kind: 'flow_finished', run_id: 'r1', outcome: 'done', dispatches: 1 } as never

  beforeEach(() => {
    vi.spyOn(Date, 'now').mockReturnValue(NOW)
    useSessions.setState({ list: { s1: { ...summary({ id: 's1', status: 'idle', worktree: worktree(), updated_at_ms: ago(20) }), node_id: A, cached_seq: 0 } as never }, pending: {}, open: {} })
  })

  it('is the latest result of an ordinary delivery, and the session’s last activity until that is read', async () => {
    let release!: (v: unknown) => void
    rpc.handlers['todo.history'] = () => new Promise((r) => (release = r))
    await load(reviewItem('r1'))
    await times()
    expectTime('Ready 20 min. ago')
    await act(async () => release({ events: [{ ...(result('Done.') as object), ts_ms: ago(3) }], has_more: false }))
    await flush()
    expectTime('Ready 3 min. ago')
  })

  it('is when the result of another node arrived', async () => {
    rpc.handlers['todo.history'] = () => ({ events: [{ seq: 3, ts_ms: ago(4), kind: 'remote_result', node_id: 'b', session_id: 'there', text: 'Done there.' }], has_more: false })
    await load(reviewItem('r1', { sessions: [] as never }))
    await times()
    expectTime('Ready 4 min. ago')
  })

  it('stays with the local result that is shown when another node’s result arrived later', async () => {
    rpc.handlers['todo.history'] = () => ({ events: [{ seq: 3, ts_ms: ago(1), kind: 'remote_result', node_id: 'b', session_id: 'there', text: 'Done there.' }, { ...(result('Done here.') as object), ts_ms: ago(9) }], has_more: false })
    await load(reviewItem('r1'))
    await times()
    expectTime('Ready 9 min. ago')
  })

  it.each([
    ['a little ago', 0.5],
    ['a little ahead by the node’s clock', -0.5],
  ])('says “just now” for a time %s', async (_, minutes) => {
    rpc.handlers['todo.history'] = () => ({ events: [{ ...(result('Done.') as object), ts_ms: ago(minutes) }], has_more: false })
    await load(reviewItem('r1'))
    await times()
    expectTime('Ready just now')
  })

  it('is when the flow run ended', async () => {
    flowSupport()
    rpc.handlers['todo.history'] = () => ({ events: [finished], has_more: false })
    rpc.handlers[METHODS.FLOW_RUN_GET] = () => detail
    await load(reviewItem('r1', { runs: ['r1'] as never }))
    await times()
    expectTime('Ready 5 min. ago')
  })

  it('is the follow-up result recorded after the flow ended', async () => {
    flowSupport()
    rpc.handlers['todo.history'] = () => ({ events: [{ seq: 4, ts_ms: ago(2), kind: 'result', session_id: 's1', turn: 2, text: 'More.', truncated: false, run_id: 'r1' }, finished], has_more: false })
    rpc.handlers[METHODS.FLOW_RUN_GET] = () => detail
    await load(reviewItem('r1', { runs: ['r1'] as never }))
    await times()
    expectTime('Ready 2 min. ago')
  })
})

describe('an item delivered by a flow run', () => {
  const finished = { seq: 3, ts_ms: 1000, kind: 'flow_finished', run_id: 'r1', outcome: 'done', dispatches: 2 } as never
  const detail = {
    run: flowRun({ status: 'done', finished_ms: 1000 }), flow: builtinFlow(), has_more: false,
    execs: [flowExec({ seq: 1, node: 'wrap', status: 'ok', session_id: 's_wrap', outputs: { verdict: 'achieved', notes: 'Flow conclusion.' } })],
  }
  const item = () => reviewItem('r1', { runs: ['r1'] as never })

  beforeEach(() => {
    useNodes.setState({ byId: { [A]: nodeEntry({ id: A, name: 'alpha', info: nodeInfo({ capabilities: { ...nodeInfo().capabilities, todo: true, flow: true } }), conn: 'ready' }) } })
    useSessions.getState().upsertSummaries(A, [summary({ id: 's_wrap', status: 'idle', todo_id: 'r1', worktree: worktree() })])
    rpc.handlers['todo.history'] = () => ({ events: [finished, result('Old ordinary report.')], has_more: false })
  })

  it('Approve waits until the run’s conclusion is read, then brief, changes and rework all point at the run’s last session; the run is read once', async () => {
    let release!: (v: unknown) => void
    rpc.handlers[METHODS.FLOW_RUN_GET] = () => new Promise((r) => (release = r))
    const user = userEvent.setup()
    await load(item())
    expect(screen.getByTestId('inbox-approve')).toBeDisabled()
    expect(screen.getByTestId('inbox-rework')).toBeDisabled()
    expect(screen.queryByTestId('inbox-open-changes')).toBeNull()
    await act(async () => release(detail))
    await flush()
    expect(screen.getByTestId('inbox-approve')).toBeEnabled()
    expect(screen.getByTestId('inbox-review-brief')).toHaveTextContent('Flow conclusion.')
    expect(screen.getByTestId('inbox-open-changes')).toHaveAttribute('href', expect.stringContaining('/s/s_wrap'))
    await user.click(screen.getByTestId('inbox-rework'))
    expect(await screen.findByTestId('inbox-rework-target')).toHaveTextContent('The flow is not run again.')
    expect(screen.getByTestId('inbox-review-result')).toHaveTextContent('Flow conclusion.')
    expect(screen.queryByTestId('inbox-review-checks')).toBeNull()
    await user.type(screen.getByTestId('inbox-rework-input'), 'one more')
    await user.click(screen.getByTestId('inbox-rework-send'))
    await waitFor(() => expect(rpc.calls.find((c) => c.method === 'session.send')?.params).toMatchObject({ session_id: 's_wrap' }))
    expect(rpc.calls.filter((c) => c.method === METHODS.FLOW_RUN_GET)).toHaveLength(1)
  })

  it('a follow-up result after the flow ended is shown and followed; rework says the item goes back to in progress', async () => {
    useNodes.setState({ byId: { [A]: nodeEntry({ id: A, name: 'alpha', info: nodeInfo({ capabilities: { ...nodeInfo().capabilities, todo: true, flow: true, flow_follow_up: true } }), conn: 'ready' }) } })
    rpc.handlers[METHODS.FLOW_RUN_GET] = () => detail
    rpc.handlers['todo.history'] = () => ({ events: [{ seq: 4, ts_ms: 4000, kind: 'result', session_id: 's_wrap', turn: 2, text: 'Fixed the leftover.', truncated: false, run_id: 'r1' } as never, finished], has_more: false })
    const user = userEvent.setup()
    await load(item())
    expect(screen.getByTestId('inbox-review-brief')).toHaveTextContent('Fixed the leftover.')
    await user.click(screen.getByTestId('inbox-rework'))
    expect(screen.getByTestId('inbox-review-result')).toHaveTextContent('Fixed the leftover.')
    expect(screen.getByTestId('inbox-review-follow-up')).toHaveTextContent('after the flow ended')
    expect(screen.queryByText('Goal achieved')).toBeNull()
    expect(screen.queryByTestId('inbox-review-worked-since')).toBeNull()
    await user.type(screen.getByTestId('inbox-rework-input'), 'one more')
    await user.click(screen.getByTestId('inbox-rework-send'))
    await waitFor(() => expect(useUi.getState().toasts.map((x) => x.text).join()).toContain('The item goes back to in progress.'))
  })

  it.each([
    ['shows the folded earlier text when the to-do was edited since the run started', 'Fix the login', true],
    ['says nothing about the text when it is unchanged', 'review r1', false],
  ])('the detail %s', async (_, started, shown) => {
    const user = userEvent.setup()
    rpc.handlers[METHODS.FLOW_RUN_GET] = () => ({ ...detail, goal: { title: started, body: '' } })
    await load(item())
    await user.click(screen.getByTestId('inbox-row-main'))
    expect(await screen.findByTestId('inbox-review-result')).toHaveTextContent('Flow conclusion.')
    if (shown) {
      expect(screen.getByTestId('flow-goal-toggle')).toHaveTextContent('the to-do was edited later')
      expect(screen.getByTestId('flow-goal-note')).not.toHaveTextContent('This run uses')
      await user.click(screen.getByTestId('flow-goal-toggle'))
      expect(screen.getByTestId('flow-goal-text')).toHaveTextContent(started)
    } else expect(screen.queryByTestId('flow-goal-note')).toBeNull()
    expect(rpc.calls.filter((c) => c.method === METHODS.FLOW_RUN_GET)).toHaveLength(1)
  })

  it('the detail sums up the check results without claiming they cover the current version, and adds no buttons', async () => {
    const check = (seq: number, node: string, result: string) => flowExec({ seq, node, status: 'ok', input_sha: 'b'.repeat(40), outputs: { result, output: '' } })
    rpc.handlers[METHODS.FLOW_RUN_GET] = () => ({
      ...detail,
      flow: builtinFlow({ body: [{ kind: 'check', id: 'unit', name: 'test' }, { kind: 'check', id: 'lint', name: 'lint' }, { kind: 'check', id: 'e2e', name: 'e2e' }] }),
      execs: [check(1, 'unit', 'pass'), check(2, 'lint', 'fail'), ...detail.execs],
    })
    const user = userEvent.setup()
    await load(item())
    await user.click(screen.getByTestId('inbox-row-main'))
    const line = await screen.findByTestId('inbox-review-checks')
    expect(line).toHaveTextContent('3 checks: 1 passed, 1 did not pass, 1 did not run (not compared with the current version here)')
    expect(within(line).queryByRole('button')).toBeNull()
    expect(rpc.calls.filter((c) => c.method === 'session.git_status')).toHaveLength(0)
  })

  it('a failed read keeps Approve disabled, never falls back to the older session, and can be retried', async () => {
    let fail = true
    rpc.handlers[METHODS.FLOW_RUN_GET] = () => {
      if (fail) throw rpcError('internal')
      return detail
    }
    const user = userEvent.setup()
    await load(item())
    await user.click(screen.getByTestId('inbox-row-main'))
    expect(await screen.findByTestId('inbox-review-unknown')).toBeInTheDocument()
    expect(screen.getByTestId('inbox-detail-approve')).toBeDisabled()
    expect(screen.getByTestId('inbox-detail-rework')).toBeDisabled()
    expect(screen.queryByTestId('inbox-detail-open-changes')).toBeNull()
    expect(screen.queryByText('Old ordinary report.')).toBeNull()
    fail = false
    await user.click(within(screen.getByTestId('inbox-review-unknown')).getByRole('button'))
    await waitFor(() => expect(screen.getByTestId('inbox-detail-approve')).toBeEnabled())
  })

  it('without a session to continue in, rework is disabled and says so', async () => {
    rpc.handlers[METHODS.FLOW_RUN_GET] = () => ({ ...detail, execs: [] })
    const user = userEvent.setup()
    await load(item())
    await user.click(screen.getByTestId('inbox-row-main'))
    expect(await screen.findByTestId('inbox-rework-why')).toHaveTextContent('no session to continue in')
    expect(screen.getByTestId('inbox-detail-approve')).toBeEnabled()
    expect(screen.getByTestId('inbox-detail-rework')).toBeDisabled()
  })

  const open = async (): Promise<ReturnType<typeof userEvent.setup>> => {
    const user = userEvent.setup()
    await load(item())
    await user.click(screen.getByTestId('inbox-row-main'))
    await screen.findByTestId('inbox-review-result')
    return user
  }
  const session = (over: Parameters<typeof summary>[0]) => act(() => useSessions.getState().upsertSummaries(A, [summary({ id: 's_wrap', todo_id: 'r1', worktree: worktree(), ...over })]))
  const reconnect = async (): Promise<void> => {
    await act(async () => useNodes.getState().setConn(A, 'peer_offline'))
    await act(async () => useNodes.getState().setConn(A, 'ready'))
    await flush()
  }

  it('Approve is disabled while the step’s session is working, and says so', async () => {
    rpc.handlers[METHODS.FLOW_RUN_GET] = () => detail
    await open()
    expect(screen.queryByTestId('inbox-review-worked-since')).toBeNull()
    await session({ status: 'running' })
    expect(screen.getByTestId('inbox-approve')).toBeDisabled()
    expect(screen.getByTestId('inbox-detail-approve')).toBeDisabled()
    expect(screen.getByTestId('inbox-rework-why')).toHaveTextContent('still working in this step’s session')
    expect(screen.getByTestId('inbox-review-worked-since')).toBeInTheDocument()
    // 做完之后能通过了，结论仍是流程结束时的
    await session({ status: 'idle', updated_at_ms: 5000 })
    expect(screen.getByTestId('inbox-detail-approve')).toBeEnabled()
    expect(within(screen.getByTestId('inbox-review-worked-since')).getByRole('link')).toHaveAttribute('href', expect.stringContaining('/s/s_wrap'))
  })

  it.each([[false, 'Sent to that step’s session'], [true, 'Queued for that step’s session']])('rework does not say the item goes back to in progress (queued = %s)', async (queued, text) => {
    rpc.handlers[METHODS.FLOW_RUN_GET] = () => detail
    rpc.handlers['session.send'] = () => ({ queued })
    const user = await open()
    await user.click(screen.getByTestId('inbox-detail-rework'))
    await user.type(screen.getByTestId('inbox-rework-input'), 'one more')
    await user.click(screen.getByTestId('inbox-rework-send'))
    await waitFor(() => expect(useUi.getState().toasts.map((x) => x.text).join()).toContain(text))
    expect(useUi.getState().toasts.map((x) => x.text).join()).toContain('stays ready for review')
    expect(useInflight.getState().handled.size).toBe(0)
  })

  it('after a reconnect the cached history does not decide until it is read again', async () => {
    rpc.handlers[METHODS.FLOW_RUN_GET] = () => detail
    rpc.handlers['todo.history'] = () => ({ events: [result('Old ordinary report.')], has_more: false })
    const user = userEvent.setup()
    await load(item())
    await user.click(screen.getByTestId('inbox-row-main'))
    expect(await screen.findByTestId('inbox-review-result')).toHaveTextContent('Old ordinary report.')
    let release!: (v: unknown) => void
    rpc.handlers['todo.history'] = () => new Promise((r) => (release = r))
    await reconnect()
    expect(screen.queryByText('Old ordinary report.')).toBeNull()
    expect(screen.getByTestId('inbox-detail-approve')).toBeDisabled()
    expect(screen.getByTestId('inbox-detail-rework')).toBeDisabled()
    await act(async () => release({ events: [finished, result('Old ordinary report.')], has_more: false }))
    await flush()
    expect(screen.getByTestId('inbox-review-result')).toHaveTextContent('Flow conclusion.')
  })

  it('a failed re-read after a reconnect is unknown and can be retried', async () => {
    rpc.handlers['todo.history'] = () => ({ events: [result('Old ordinary report.')], has_more: false })
    const user = userEvent.setup()
    await load(item())
    await user.click(screen.getByTestId('inbox-row-main'))
    await screen.findByTestId('inbox-review-result')
    rpc.handlers['todo.history'] = () => {
      throw rpcError('internal')
    }
    await reconnect()
    expect(screen.getByTestId('inbox-detail-approve')).toBeDisabled()
    expect(screen.queryByText('Old ordinary report.')).toBeNull()
    rpc.handlers['todo.history'] = () => ({ events: [result('Read again.')], has_more: false })
    await user.click(within(screen.getByTestId('inbox-review-unknown')).getByRole('button'))
    await waitFor(() => expect(screen.getByTestId('inbox-review-result')).toHaveTextContent('Read again.'))
    expect(screen.getByTestId('inbox-detail-approve')).toBeEnabled()
  })

  it('reads again when only the connection path changes', async () => {
    rpc.handlers[METHODS.FLOW_RUN_GET] = () => detail
    await open()
    const reads = () => rpc.calls.filter((c) => c.method === 'todo.history').length
    const before = reads()
    await act(async () => useNodes.getState().setConn(A, 'ready', true))
    await flush()
    expect(reads()).toBe(before + 1)
    expect(screen.getByTestId('inbox-review-result')).toHaveTextContent('Flow conclusion.')
  })

  it('an item without runs keeps the cached conclusion during the re-read', async () => {
    const user = userEvent.setup()
    await load(reviewItem('r1'))
    await user.click(screen.getByTestId('inbox-row-main'))
    await screen.findByTestId('inbox-review-result')
    rpc.handlers['todo.history'] = () => new Promise(() => undefined)
    await reconnect()
    expect(screen.getByTestId('inbox-review-result')).toHaveTextContent('Old ordinary report.')
    expect(screen.getByTestId('inbox-detail-approve')).toBeEnabled()
  })
})

describe('Approve with a flow run that has not finished', () => {
  afterEach(() => {
    endRuns()
    useRunStop.setState({ open: false, request: null })
  })

  it.each(['inbox-approve', 'inbox-detail-approve'])('%s asks first; declining keeps the row and marks nothing as handled here', async (button) => {
    const user = userEvent.setup()
    await load(reviewItem('a'))
    render(<RunStopDialog />)
    act(() => startRun(A, 'a'))
    if (button === 'inbox-detail-approve') await user.click(within(reviewRows()[0]!).getByTestId('inbox-row-main'))
    await user.click(await screen.findByTestId(button))
    expect(screen.getByTestId('todo-run-stop-dialog')).toBeInTheDocument()
    expect(daemon.log.filter((l) => l.method === 'todo.update')).toEqual([])
    await user.click(screen.getByTestId('todo-run-stop-keep'))
    expect(reviewRows()).toHaveLength(1)
    expect([...useInflight.getState().handled]).toEqual([])
    await user.click(screen.getByTestId(button))
    await user.click(screen.getByTestId('todo-run-stop-confirm'))
    await waitFor(() => expect(daemon.todos.get('a')!.state).toBe('done'))
  })
})

// jsdom 没有动画：给确认框加一个退场动画名，Radix 就会等 `animationend` 再拿掉它，和浏览器里一样在框还没收掉时处理后面的事
describe('focus after confirming, while the dialog is still animating out', () => {
  let style: HTMLStyleElement
  beforeEach(() => {
    style = document.createElement('style')
    style.textContent = '[data-testid="todo-run-stop-dialog"][data-state="closed"] { animation-name: dialog-out; }'
    document.head.append(style)
  })
  afterEach(() => {
    style.remove()
    endRuns()
    resetRunStop()
    resetViewport()
  })

  const rowMain = (title: string): HTMLElement => screen.getAllByTestId('inbox-row-main').find((el) => el.textContent?.includes(title))!
  async function confirmWhileOpen(button: string, id: string, state: string): Promise<void> {
    const user = userEvent.setup()
    await user.click(screen.getAllByTestId(button)[0]!)
    await user.click(screen.getByTestId('todo-run-stop-confirm'))
    await waitFor(() => expect(daemon.todos.get(id)!.state).toBe(state))
    await flush()
    const dialog = screen.getByTestId('todo-run-stop-dialog')
    expect(dialog).toHaveAttribute('data-state', 'closed')
    // jsdom 没有 `AnimationEvent`，`fireEvent.animationEnd` 带不上 `animationName`
    act(() => void dialog.dispatchEvent(Object.assign(new Event('animationend'), { animationName: 'dialog-out' })))
    await flush()
    expect(screen.queryByTestId('todo-run-stop-dialog')).toBeNull()
  }

  it.each([
    ['desktop', 'inbox-approve'],
    ['desktop', 'inbox-detail-approve'],
    ['phone', 'inbox-approve'],
    ['phone', 'inbox-detail-approve'],
    ['tablet', 'inbox-detail-approve'],
  ] as const)('%s, %s: focus goes to the next item', async (viewport, button) => {
    setViewport(viewport)
    await load(reviewItem('a', { updated_ms: 100 }), reviewItem('b', { updated_ms: 200 }))
    render(<RunStopDialog />)
    act(() => startRun(A, 'a'))
    expect(reviewRows()[0]).toHaveTextContent('review a')
    await userEvent.setup().click(rowMain('review a'))
    await flush()
    await confirmWhileOpen(button, 'a', 'done')
    if (viewport === 'tablet') expect(document.activeElement).toBe(detailFocusable())
    else expect(document.activeElement).toBe(rowMain('review b'))
  })

  it.each(['desktop', 'phone'] as const)('%s, dismissing a “later” item: focus goes to the next one', async (viewport) => {
    setViewport(viewport)
    const later = (id: string, created_ms: number) => todoItem({ id, title: `later ${id}`, source: { kind: 'agent' }, unreviewed: true, created_ms })
    await load(later('a', 100), later('b', 200))
    render(<RunStopDialog />)
    act(() => startRun(A, 'a'))
    await userEvent.setup().click(rowMain('later a'))
    await flush()
    await confirmWhileOpen('inbox-dismiss', 'a', 'dropped')
    expect(document.activeElement).toBe(rowMain('later b'))
  })
})

describe('In progress: an item whose flow run resumes by itself', () => {
  const at = Date.UTC(2030, 0, 2, 3, 4)
  const row = async (): Promise<HTMLElement> => {
    await userEvent.setup().click(screen.getByTestId('inbox-in-progress-toggle'))
    return screen.getByTestId('inbox-in-progress-todo')
  }
  const item = todoItem({ id: 'w1', title: 'Work item', project: 'upload-service', activity: 'working' as never, sessions: ['s1'] as never })
  const paused = { status: 'paused' as const, pause: { reason: 'usage_limit' as const, resume_at_ms: at } }
  afterEach(() => endRuns())

  it.each([
    ['en', 'Usage limit · resumes'],
    ['zh', '用量限额'],
  ])('keeps project and time after the resume notice without adding a count (%s)', async (lang, reason) => {
    await i18next.changeLanguage(lang)
    try {
      setViewport('phone')
      startRun(A, 'w1', { ...paused, dispatches: 1 })
      await load(item)
      const el = await row()
      const shown = el.querySelector('[aria-hidden]:not(svg)')!
      const full = el.querySelector('.sr-only')!.textContent!
      const time = formatShortDateTime(at, lang)
      const short = lang === 'en' ? `${reason} ${time}` : `${reason} · ${time} 自动恢复`
      expect(shown).toHaveClass('max-md:max-h-[2lh]')
      expect([...shown.querySelectorAll('[data-row-line-part]')].map((part) => part.textContent)).toEqual([
        short, 'upload-service', expect.stringMatching(/.+/),
      ])
      expect(shown).not.toHaveTextContent('1/74')
      expect(full).toContain(i18next.t('flows.autoResume', { time: formatDateTime(at, lang) }))
      expect(full).not.toContain(i18next.t('flows.dispatches', { used: 1, limit: 74 }))
      expect(shown.parentElement).toHaveAttribute('title', full)
      expect(el).not.toHaveTextContent(i18next.t('todos.activity.working'))
    } finally {
      await i18next.changeLanguage('en')
    }
  })

  it.each(['item', 'run'] as const)('keeps “Agent is working” while a session of the %s is still busy', async (whose) => {
    startRun(A, 'w1', paused)
    const extra = whose === 'item' ? { id: 's1', todo_id: 'w1' } : { id: 's2', flow_run: { run_id: 'run-w1' } }
    useSessions.setState({ list: { [extra.id]: { ...summary({ status: 'running', ...extra } as never), node_id: A, cached_seq: 0 } as never }, pending: {}, open: {} })
    await load(item)
    expect(await row()).toHaveTextContent('Agent is working')
  })

  it('keeps “Agent is working” when the browser has no run summary', async () => {
    await load(item)
    expect(await row()).toHaveTextContent('Agent is working')
  })
})
