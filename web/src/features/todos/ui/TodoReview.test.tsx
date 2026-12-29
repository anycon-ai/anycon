// 验收页（spec/web.md § 4.12）：结论在前（最后一轮的结果、改动统计、审查器拒绝次数）、文件一个一个看、三个固定动作；
// 通过之后的「提交、推送并开 PR」要先明确确认才会关掉「不 push」。
import { act, render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { METHODS, type DiffFile, type Flow, type FlowExec, type SessionDiffParams } from '@/protocol'
import * as db from '@/db'
import { builtinFlow, diffFile, ev, flowExec, flowRun, gitStatus, nodeEntry, nodeInfo, patchFor, resetSeq, summary, todoItem, worktree } from '@/test/factories'
import { FakeRpc, rpcError } from '@/test/fakeRpc'
import { FakeTodoDaemon, linkError } from '@/test/fakeTodoDaemon'
import { mockRouter } from '@/test/routerMock'
import { setRpc } from '@/transport/instance'
import { copyText } from '@/lib/clipboard'
import { formatDateTime } from '@/lib/format'
import { setNavigator } from '@/lib/navigate'
import { useNodes } from '@/stores/nodes'
import { useSessions } from '@/stores/sessions'
import { useUi } from '@/stores/ui'
import { resetDrafts } from '@/stores/drafts'
import { EMPTY_GIT, useGit } from '@/stores/git'
import { MAX_OLDER_PAGES } from '../delivery'
import { handleTodoEvent, useTodoHistory } from '../history'
import { useReworkDrafts } from '../reworkDraft'
import { resetTodosMemory, syncTodos } from '../service'
import { useTodoView, useTodos } from '../store'
import { TodoReview } from './TodoReview'
import { endRuns, startRun } from '@/test/flowRuns'
import { useRunStop } from '../runStop'
import { RunStopDialog } from './RunStopDialog'

vi.mock('@tanstack/react-router', async (orig) => mockRouter(await orig<object>(), vi.fn(), {}))

vi.mock('@/lib/clipboard', () => ({ copyText: vi.fn().mockResolvedValue(undefined) }))

const N = 'n'.repeat(32)
const SID = 'sess_review'
let rpc: FakeRpc
let daemon: FakeTodoDaemon

const files: DiffFile[] = [diffFile({ path: 'src/a.ts', additions: 3, deletions: 1 }), diffFile({ path: 'src/b.ts', additions: 10, deletions: 0, status: 'added' })]
const result = (seq: number, text: string, extra: object = {}) => ({ seq, ts_ms: seq * 1000, kind: 'result', session_id: SID, turn: seq, text, truncated: false, ...extra }) as never
const finished = (seq: number, extra: object = {}) => ({ seq, ts_ms: seq * 1000, kind: 'flow_finished', run_id: 'r1', outcome: 'done', dispatches: 2, ...extra }) as never
/** 「经过」里最后一条是这次运行做完了。 */
const flowDelivered = () => {
  rpc.handlers['todo.history'] = () => ({ events: [finished(5)], has_more: false })
}

function Live({ online = true }: { online?: boolean }) {
  const item = useTodoView([N]).find((v) => v.id === 't1')
  return item ? <TodoReview item={item} online={online} /> : <p>gone</p>
}

async function mount(todo: Parameters<typeof todoItem>[0] = { id: 't1' }, o: { online?: boolean } = {}): Promise<void> {
  daemon.seed(todoItem({ title: 'Fix the redirect', state: 'open', activity: 'review' as never, sessions: [SID] as never, ...todo }))
  await syncTodos(N)
  // 已关闭的项不在没关闭的列表里：直接放进缓存（就像用户刚在这一页点了「通过」）
  useTodos.getState().mergeItems(N, [daemon.todos.get('t1')!])
  render(<Live {...o} />)
  await act(async () => {
    for (let i = 0; i < 15; i++) await new Promise((r) => setTimeout(r, 5))
  })
}

const sent = (): string[] => rpc.calls.filter((c) => c.method === 'session.send').map((c) => (c.params as { content: string }).content)
const settingsCalls = () => rpc.calls.filter((c) => c.method === 'session.set_settings').map((c) => c.params as { settings: { options?: Record<string, unknown> } })

beforeEach(async () => {
  resetSeq()
  await db.resetDb()
  resetDrafts()
  rpc = new FakeRpc()
  daemon = new FakeTodoDaemon()
  daemon.install(rpc)
  setRpc(rpc)
  rpc.handlers['todo.history'] = () => ({ events: [], has_more: false })
  rpc.handlers['session.diff'] = (p) => {
    const { path } = p as SessionDiffParams
    if (path) {
      const f = files.find((x) => x.path === path)!
      return { from_sha: 'a'.repeat(40), files: [{ ...f, patch: patchFor(path) }] }
    }
    return { from_sha: 'a'.repeat(40), files }
  }
  rpc.handlers['session.send'] = () => ({ queued: false })
  rpc.handlers['session.set_settings'] = (p) => ({ settings: { ...(p as { settings: object }).settings } })
  rpc.handlers['session.archive'] = () => ({})
  rpc.handlers['session.delete'] = () => ({})
  rpc.handlers['workspace.remove_worktree'] = () => ({})
  rpc.handlers['session.git_status'] = () => gitStatus()
  useNodes.setState({ byId: { [N]: nodeEntry({ id: N, name: 'box', conn: 'ready', info: { capabilities: { todo: true } } as never }) }, order: [N], loaded: true })
  useSessions.setState({ list: { [SID]: { ...summary({ id: SID, agent: 'claude', status: 'idle', worktree: worktree(), settings: { options: { no_push: true } } }), node_id: N, cached_seq: 0 } as never }, pending: {}, open: {} })
  resetTodosMemory()
  useTodoHistory.getState().reset()
  useReworkDrafts.getState().reset()
  useGit.setState({ bySession: {} })
  useUi.setState({ toasts: [] })
})
afterEach(() => {
  setRpc(null)
  vi.restoreAllMocks()
})

describe('the conclusion comes first', () => {
  it('shows the latest result (sanitised Markdown), the changed files with line counts, and links to the session', async () => {
    rpc.handlers['todo.history'] = () => ({ events: [result(2, 'Fixed it. <script>alert(1)</script> **bold**\n\n::git-stage{cwd="/w"}'), result(1, 'older')], has_more: false })
    await mount()
    expect(await screen.findByTestId('review-result')).toHaveTextContent('Fixed it.')
    expect(screen.getByTestId('review-result').querySelector('script')).toBeNull()
    expect(within(screen.getByTestId('review-result')).getByTestId('assistant-marker')).toHaveTextContent('Git staging')
    expect(screen.getByTestId('review-result')).not.toHaveTextContent('older')
    expect(await screen.findByTestId('review-changes')).toHaveTextContent('2 files changed')
    expect(screen.getByTestId('review-changes')).toHaveTextContent('+13')
    expect(screen.getByTestId('review-changes')).toHaveTextContent('−1')
    expect(screen.getByTestId('review-summary')).toContainElement(screen.getByTestId('history-session-link'))
  })

  it('reviews the last flow session even though Todo.sessions is empty', async () => {
    flowDelivered()
    useNodes.getState().setInfo(N, nodeInfo({ capabilities: { ...nodeInfo().capabilities, todo: true, flow: true } }))
    useSessions.getState().upsertSummaries(N, [summary({ id: 'sess_wrap', todo_id: 't1', worktree: worktree() })])
    rpc.handlers[METHODS.FLOW_RUN_GET] = () => ({
      run: flowRun({ status: 'done', finished_ms: 5000 }),
      flow: builtinFlow(),
      execs: [
        flowExec({ status: 'ok', session_id: SID }),
        flowExec({ seq: 2, node: 'wrap', status: 'ok', session_id: 'sess_wrap', outputs: { verdict: 'achieved', notes: 'All checks passed.' } }),
      ],
      has_more: false,
    })
    await mount({ id: 't1', sessions: [], runs: ['r1'] })
    expect(await screen.findByTestId('review-result')).toHaveTextContent('All checks passed.')
    expect(screen.getByText('Goal achieved')).toBeInTheDocument()
    expect(await screen.findByTestId('review-changes')).toHaveTextContent('2 files changed')
    expect(rpc.calls.filter((call) => call.method === 'session.diff')).toEqual(expect.arrayContaining([
      expect.objectContaining({ params: expect.objectContaining({ session_id: 'sess_wrap', against: 'base' }) }),
    ]))
  })

  it.each([
    ['says the to-do was edited since the run started', 'Fix the login', true],
    ['says nothing when the text is unchanged', 'Fix the redirect', false],
    ['says nothing for a node that sends no goal', undefined, false],
  ] as const)('%s', async (_, started, shown) => {
    flowDelivered()
    useNodes.getState().setInfo(N, nodeInfo({ capabilities: { ...nodeInfo().capabilities, todo: true, flow: true } }))
    rpc.handlers[METHODS.FLOW_RUN_GET] = () => ({
      run: flowRun({ status: 'done', finished_ms: 5000 }),
      flow: builtinFlow(),
      execs: [flowExec({ status: 'ok', session_id: SID })],
      has_more: false,
      ...(started && { goal: { title: started, body: '' } }),
    })
    await mount({ id: 't1', runs: ['r1'] })
    expect(await screen.findByTestId('review-flow-finished')).toBeInTheDocument()
    if (!shown) return expect(screen.queryByTestId('flow-goal-note')).toBeNull()
    expect(await screen.findByTestId('flow-goal-toggle')).toHaveTextContent('the to-do was edited later')
    expect(screen.getByTestId('flow-goal-note')).not.toHaveTextContent('This run uses')
  })

  it('a follow-up result gets only the folded earlier text', async () => {
    rpc.handlers['todo.history'] = () => ({ events: [result(9, 'Followed up.', { run_id: 'r1' }), finished(5)], has_more: false })
    useNodes.getState().setInfo(N, nodeInfo({ capabilities: { ...nodeInfo().capabilities, todo: true, flow: true, flow_follow_up: true } }))
    rpc.handlers[METHODS.FLOW_RUN_GET] = () => ({
      run: flowRun({ status: 'done', finished_ms: 5000 }),
      flow: builtinFlow(),
      execs: [flowExec({ status: 'ok', session_id: SID })],
      has_more: false,
      goal: { title: 'Fix the login', body: '' },
    })
    await mount({ id: 't1', runs: ['r1'] })
    expect(await screen.findByTestId('review-follow-up')).toBeInTheDocument()
    expect(screen.getByTestId('flow-goal-toggle')).toHaveTextContent('the to-do was edited later')
    expect(screen.getByTestId('flow-goal-note')).not.toHaveTextContent('This run uses')
  })

  it('with no cached events the denials are unknown: it says so and links to the session', async () => {
    await mount()
    expect(await screen.findByTestId('review-denials-unknown')).toBeInTheDocument()
  })

  it('counts the reviewer’s denials from the events this browser already has (permission_denied and auto_review only)', async () => {
    await db.putEvents(SID, [ev({ type: 'notice', code: 'permission_denied', level: 'info', message: 'Bash: no' } as never), ev({ type: 'notice', code: 'auto_review', level: 'warning', message: 'x' } as never), ev({ type: 'notice', code: 'rate_limit', level: 'info', message: 'y' } as never), ev({ type: 'text_delta', text: 'hi' } as never)])
    await mount()
    expect(await screen.findByTestId('review-denials')).toHaveTextContent('denied 2 actions')
  })

  it('a session that is gone leaves nothing to diff and says so', async () => {
    useSessions.setState({ list: {} })
    await mount()
    expect(await screen.findByTestId('review-no-session')).toBeInTheDocument()
    expect(screen.queryByTestId('review-files')).toBeNull()
  })

  it('an item that is not in review says so, but the actions stay (the person decides)', async () => {
    await mount({ id: 't1', activity: 'working' as never })
    expect(screen.getByTestId('review-not-ready')).toBeInTheDocument()
    expect(screen.getByTestId('review-approve')).toBeEnabled()
  })

  it('an item whose flow run resumes by itself says when, not that the agent is still working', async () => {
    const at = Date.UTC(2030, 0, 2, 3, 4)
    await mount({ id: 't1', activity: 'working' as never, sessions: [] as never })
    act(() => startRun(N, 't1', { status: 'paused', pause: { reason: 'usage_limit', resume_at_ms: at } }))
    expect(screen.getByTestId('review-activity')).toHaveTextContent(`Resumes automatically at ${formatDateTime(at, 'en')} · the agent hit its usage limit`)
    expect(screen.getByTestId('review-not-ready')).toHaveTextContent(`its flow run is paused and resumes automatically at ${formatDateTime(at, 'en')}.`)
    expect(screen.getByTestId('review-not-ready')).not.toHaveTextContent('still working')
    act(() => endRuns())
    expect(screen.getByTestId('review-activity')).toHaveTextContent('Agent is working')
    expect(screen.getByTestId('review-not-ready')).toHaveTextContent('still working')
  })
})

describe('the files', () => {
  it('open one at a time with previous / next; the diff is the same view as the session page', async () => {
    const user = userEvent.setup()
    await mount()
    expect(await screen.findByTestId('review-file-name')).toHaveTextContent('src/a.ts (1 / 2)')
    expect(screen.getByTestId('review-prev')).toBeDisabled()
    await waitFor(() => expect(screen.getByTestId('review-diff').querySelector('[data-testid="diff-file"]')).not.toBeNull())
    await user.click(screen.getByTestId('review-next'))
    expect(screen.getByTestId('review-file-name')).toHaveTextContent('src/b.ts (2 / 2)')
    expect(screen.getByTestId('review-next')).toBeDisabled()
    await waitFor(() => expect(screen.getByTestId('review-diff').querySelector('[data-path="src/b.ts"]')).not.toBeNull())
    const patchCalls = rpc.calls.filter((c) => c.method === 'session.diff' && (c.params as SessionDiffParams).path)
    expect(patchCalls.map((c) => (c.params as SessionDiffParams).path)).toEqual(['src/a.ts', 'src/b.ts'])
  })

  it('a list click jumps to that file', async () => {
    const user = userEvent.setup()
    await mount()
    await screen.findByTestId('review-file-name')
    await user.click(screen.getAllByTestId('review-file')[1]!)
    expect(screen.getByTestId('review-file-name')).toHaveTextContent('src/b.ts')
  })
})

describe('the fixed actions', () => {
  it('Approve sets the state to done', async () => {
    const user = userEvent.setup()
    await mount()
    await user.click(screen.getByTestId('review-approve'))
    await waitFor(() => expect(daemon.todos.get('t1')!.state).toBe('done'))
  })

  it('Needs more work sends the typed text to the latest linked session only, and nothing without text', async () => {
    const user = userEvent.setup()
    await mount()
    await user.click(screen.getByTestId('review-rework'))
    expect(screen.getByTestId('review-rework-send')).toBeDisabled()
    await user.type(screen.getByTestId('review-rework-input'), 'also handle the 404 case')
    await user.click(screen.getByTestId('review-rework-send'))
    await waitFor(() => expect(sent()).toEqual(['also handle the 404 case']))
    expect(rpc.calls.find((c) => c.method === 'session.send')!.params).toMatchObject({ session_id: SID })
    // 状态没有被改：activity 由 daemon 随会话改回处理中
    expect(daemon.todos.get('t1')!.state).toBe('open')
  })

  it('Needs more work targets the latest linked session that still exists', async () => {
    const user = userEvent.setup()
    useSessions.setState({ list: { ...useSessions.getState().list, sess_old: { ...summary({ id: 'sess_old', status: 'idle' }), node_id: N, cached_seq: 0 } as never } })
    await mount({ id: 't1', sessions: ['sess_old', SID, 'sess_deleted'] as never })
    await user.click(screen.getByTestId('review-rework'))
    await user.type(screen.getByTestId('review-rework-input'), 'again')
    await user.click(screen.getByTestId('review-rework-send'))
    await waitFor(() => expect(sent()).toEqual(['again']))
    expect(rpc.calls.find((c) => c.method === 'session.send')!.params).toMatchObject({ session_id: SID })
  })

  it('Drop sets the state to dropped and then asks whether to clean up the worktree and branch; “keep them” leaves everything', async () => {
    const user = userEvent.setup()
    await mount()
    await user.click(screen.getByTestId('review-drop'))
    await waitFor(() => expect(daemon.todos.get('t1')!.state).toBe('dropped'))
    expect(await screen.findByTestId('review-cleanup-dialog')).toBeInTheDocument()
    await user.click(screen.getByTestId('review-cleanup-keep'))
    expect(rpc.calls.some((c) => c.method === 'session.archive' || c.method === 'session.delete')).toBe(false)
  })

  // 清理：会话和它的记录永远留着（只归档，从不 session.delete）；缺省什么都不丢
  const called = (m: string) => rpc.calls.filter((c) => c.method === m).map((c) => c.params as Record<string, unknown>)
  const dropAndOpenCleanup = async (user: ReturnType<typeof userEvent.setup>): Promise<void> => {
    await user.click(screen.getByTestId('review-drop'))
    await screen.findByTestId('review-cleanup-dialog')
    await waitFor(() => expect(screen.getByTestId('review-cleanup-status')).toBeInTheDocument())
  }

  it('the default clean-up is the safe one: archive with worktree “auto” (the node keeps anything with uncommitted changes), no remove_worktree, never session.delete', async () => {
    const user = userEvent.setup()
    await mount()
    await dropAndOpenCleanup(user)
    expect(screen.getByTestId('review-cleanup-auto')).toBeChecked()
    await user.click(screen.getByTestId('review-cleanup-confirm'))
    await waitFor(() => expect(called('session.archive')).toEqual([{ session_id: SID, worktree: 'auto' }]))
    expect(called('workspace.remove_worktree')).toEqual([])
    expect(called('session.delete')).toEqual([])
  })

  it('it shows the worktree’s git status when it opens: uncommitted files, commits not on the base, commits not pushed', async () => {
    rpc.handlers['session.git_status'] = () => gitStatus({ uncommitted: 3, ahead: 2, unpushed: 1 })
    const user = userEvent.setup()
    await mount()
    await dropAndOpenCleanup(user)
    await waitFor(() => expect(screen.getByTestId('review-cleanup-status')).toHaveTextContent('3 uncommitted files'))
    expect(screen.getByTestId('review-cleanup-status')).toHaveTextContent('2 commits on the branch that are not on its base')
    expect(screen.getByTestId('review-cleanup-status')).toHaveTextContent('1 commit not pushed')
    expect(called('session.git_status')).toEqual([{ session_id: SID }])
  })

  it('“keep” archives the session and keeps the worktree; “remove” archives keeping it first, then calls workspace.remove_worktree (the session stays)', async () => {
    const user = userEvent.setup()
    await mount()
    await dropAndOpenCleanup(user)
    await user.click(screen.getByTestId('review-cleanup-option-keep'))
    await user.click(screen.getByTestId('review-cleanup-confirm'))
    await waitFor(() => expect(called('session.archive')).toEqual([{ session_id: SID, worktree: 'keep' }]))
    expect(called('workspace.remove_worktree')).toEqual([])
  })

  it('a clean worktree can be removed without the discard tick: remove_worktree has no force', async () => {
    const user = userEvent.setup()
    await mount()
    await dropAndOpenCleanup(user)
    await user.click(screen.getByTestId('review-cleanup-option-remove'))
    expect(screen.queryByTestId('review-cleanup-force')).toBeNull()
    await user.click(screen.getByTestId('review-cleanup-confirm'))
    await waitFor(() => expect(called('workspace.remove_worktree')).toEqual([{ id: 'wt_1' }]))
  })

  it('a dirty worktree cannot be removed until the per-worktree “discard N uncommitted files” box is ticked; then remove_worktree gets force', async () => {
    rpc.handlers['session.git_status'] = () => gitStatus({ uncommitted: 4 })
    const user = userEvent.setup()
    await mount()
    await dropAndOpenCleanup(user)
    await waitFor(() => expect(screen.getByTestId('review-cleanup-status')).toHaveTextContent('4 uncommitted files'))
    await user.click(screen.getByTestId('review-cleanup-option-remove'))
    expect(screen.getByTestId('review-cleanup-force')).not.toBeChecked()
    expect(screen.getByTestId('review-cleanup-confirm')).toBeDisabled()
    await user.click(screen.getByTestId('review-cleanup-force'))
    expect(screen.getByTestId('review-cleanup-confirm')).toBeEnabled()
    await user.click(screen.getByTestId('review-cleanup-confirm'))
    await waitFor(() => expect(called('workspace.remove_worktree')).toEqual([{ id: 'wt_1', force: true }]))
    expect(called('session.archive')).toEqual([{ session_id: SID, worktree: 'keep' }])
    expect(called('session.delete')).toEqual([])
  })

  it('“also delete the branch” sends delete_branch and names the commits that would be lost; the session is never deleted', async () => {
    rpc.handlers['session.git_status'] = () => gitStatus({ ahead: 2, unpushed: 2 })
    const user = userEvent.setup()
    await mount()
    await dropAndOpenCleanup(user)
    await user.click(screen.getByTestId('review-cleanup-option-remove'))
    await user.click(screen.getByTestId('review-cleanup-delete-branch'))
    expect(screen.getByTestId('review-cleanup-commits-lost')).toHaveTextContent('2 commits')
    await user.click(screen.getByTestId('review-cleanup-confirm'))
    await waitFor(() => expect(called('workspace.remove_worktree')).toEqual([{ id: 'wt_1', delete_branch: true }]))
    expect(called('session.delete')).toEqual([])
  })

  it('removing needs the git status first: while it is unknown (or failed to load) the confirm stays disabled', async () => {
    rpc.handlers['session.git_status'] = () => {
      throw rpcError('internal')
    }
    const user = userEvent.setup()
    await mount()
    await user.click(screen.getByTestId('review-drop'))
    await screen.findByTestId('review-cleanup-dialog')
    await user.click(screen.getByTestId('review-cleanup-option-remove'))
    expect(screen.getByTestId('review-cleanup-confirm')).toBeDisabled()
    // 「自动」仍然可以：由 daemon 决定，不会丢东西
    await user.click(screen.getByTestId('review-cleanup-auto'))
    expect(screen.getByTestId('review-cleanup-confirm')).toBeEnabled()
  })

  it('lists the worktree of every linked session (not only the latest), each with its own choice', async () => {
    const user = userEvent.setup()
    useSessions.setState({ list: { ...useSessions.getState().list, sess_b: { ...summary({ id: 'sess_b', status: 'idle', worktree: worktree({ id: 'wt_2', branch: 'anycon/other' }) }), node_id: N, cached_seq: 0 } as never } })
    await mount({ id: 't1', sessions: ['sess_b', SID] as never })
    await user.click(screen.getByTestId('review-drop'))
    await screen.findByTestId('review-cleanup-dialog')
    expect(screen.getAllByTestId('review-cleanup-row')).toHaveLength(2)
    const rowB = screen.getAllByTestId('review-cleanup-row').find((r) => r.getAttribute('data-session') === 'sess_b')!
    await user.click(rowB.querySelector('[data-testid="review-cleanup-option-keep"]')!)
    await user.click(screen.getByTestId('review-cleanup-confirm'))
    await waitFor(() => expect(called('session.archive')).toHaveLength(2))
    expect(called('session.archive')).toEqual(expect.arrayContaining([{ session_id: 'sess_b', worktree: 'keep' }, { session_id: SID, worktree: 'auto' }]))
  })

  it('without a worktree there is no clean-up question', async () => {
    const user = userEvent.setup()
    useSessions.setState({ list: { [SID]: { ...summary({ id: SID, status: 'idle' }), node_id: N, cached_seq: 0 } as never } })
    await mount()
    await user.click(screen.getByTestId('review-drop'))
    await waitFor(() => expect(daemon.todos.get('t1')!.state).toBe('dropped'))
    expect(screen.queryByTestId('review-cleanup-dialog')).toBeNull()
  })

  it('offline: rework is disabled', async () => {
    await mount({ id: 't1' }, { online: false })
    expect(screen.getByTestId('review-rework')).toBeDisabled()
  })
})

describe('after approving: commit, push and open a pull request', () => {
  it('never turns “no push” off silently: it asks first, and only a confirmation sets no_push to false (then the fixed message is sent)', async () => {
    const user = userEvent.setup()
    await mount({ id: 't1', state: 'done' as never, activity: undefined })
    await user.click(screen.getByTestId('review-push'))
    expect(await screen.findByTestId('review-push-dialog')).toHaveTextContent(/lets the agent push|push the branch/i)
    expect(settingsCalls()).toEqual([])
    expect(sent()).toEqual([])
    // 取消：什么都没发生
    await user.click(screen.getByTestId('review-push-cancel'))
    expect(settingsCalls()).toEqual([])
    expect(sent()).toEqual([])
    // 确认：先关掉 no_push（设置里 no_push = false），再发消息
    await user.click(screen.getByTestId('review-push'))
    await user.click(await screen.findByTestId('review-push-confirm'))
    await waitFor(() => expect(sent()).toHaveLength(1))
    expect(settingsCalls()).toHaveLength(1)
    expect(settingsCalls()[0]!.settings.options).toEqual({ no_push: false })
    expect(sent()[0]).toMatch(/anycon\/fix-login/)
    expect(sent()[0]).toMatch(/push the branch to the remote and open a pull request/)
    // 先设置、后发消息
    const order = rpc.methods().filter((m) => m === 'session.set_settings' || m === 'session.send')
    expect(order).toEqual(['session.set_settings', 'session.send'])
  })

  it('a refused settings change sends nothing', async () => {
    const user = userEvent.setup()
    rpc.handlers['session.set_settings'] = () => {
      throw rpcError('busy')
    }
    await mount({ id: 't1', state: 'done' as never, activity: undefined })
    await user.click(screen.getByTestId('review-push'))
    await user.click(await screen.findByTestId('review-push-confirm'))
    await waitFor(() => expect(useUi.getState().toasts.some((x) => x.kind === 'error')).toBe(true))
    expect(sent()).toEqual([])
  })

  it('a session that already allows pushing is just asked, without a settings change', async () => {
    const user = userEvent.setup()
    useSessions.setState({ list: { [SID]: { ...summary({ id: SID, status: 'idle', worktree: worktree(), settings: { options: { no_push: false } } }), node_id: N, cached_seq: 0 } as never } })
    await mount({ id: 't1', state: 'done' as never, activity: undefined })
    await user.click(screen.getByTestId('review-push'))
    await waitFor(() => expect(sent()).toHaveLength(1))
    expect(settingsCalls()).toEqual([])
    expect(screen.queryByTestId('review-push-dialog')).toBeNull()
  })

  it('the quick action only appears once the item is approved', async () => {
    await mount()
    expect(screen.queryByTestId('review-push')).toBeNull()
  })
})

describe('Needs more work: honest about what was sent', () => {
  it('a link failure (unsent) says it was not delivered yet and will be sent automatically (it may have arrived), clears the draft and does not offer a second send', async () => {
    rpc.handlers['session.send'] = () => {
      throw linkError('timeout')
    }
    const user = userEvent.setup()
    await mount()
    await user.click(screen.getByTestId('review-rework'))
    await user.type(screen.getByTestId('review-rework-input'), 'try the other approach')
    await user.click(screen.getByTestId('review-rework-send'))
    await waitFor(() => expect(useUi.getState().toasts.some((t) => /Not delivered yet/.test(t.text) && /automatically/.test(t.text) && /may already have arrived/.test(t.text))).toBe(true))
    expect(useUi.getState().toasts.some((t) => /Sent to the agent/.test(t.text))).toBe(false)
    // 草稿清掉、输入框收起：没有再发一次的入口；只发过一次
    expect(screen.queryByTestId('review-rework-input')).toBeNull()
    expect(useReworkDrafts.getState().byKey).toEqual({})
    expect(sent()).toHaveLength(1)
  })

  it('a sent message clears the draft and closes the box', async () => {
    const user = userEvent.setup()
    await mount()
    await user.click(screen.getByTestId('review-rework'))
    await user.type(screen.getByTestId('review-rework-input'), 'again')
    expect(useReworkDrafts.getState().byKey[`${N}:t1`]).toBe('again')
    await user.click(screen.getByTestId('review-rework-send'))
    await waitFor(() => expect(sent()).toEqual(['again']))
    await waitFor(() => expect(screen.queryByTestId('review-rework-input')).toBeNull())
    expect(useReworkDrafts.getState().byKey).toEqual({})
  })

  it('the text survives leaving the page and coming back (the box opens with it)', async () => {
    const user = userEvent.setup()
    await mount()
    await user.click(screen.getByTestId('review-rework'))
    await user.type(screen.getByTestId('review-rework-input'), 'half a thought')
    const first = screen.getByTestId('todo-review')
    first.ownerDocument.body.innerHTML = ''
    render(<Live />)
    expect(await screen.findByTestId('review-rework-input')).toHaveValue('half a thought')
  })

  it('is disabled with the reason while the latest linked session is still working', async () => {
    useSessions.setState({ list: { [SID]: { ...useSessions.getState().list[SID]!, status: 'running' } as never } })
    await mount()
    expect(screen.getByTestId('review-rework')).toBeDisabled()
    expect(screen.getByTestId('review-rework-why')).toHaveTextContent('still working')
  })

  it('does not fall back to an older session while the node has not finished syncing: rework, diff and clean-up wait and say why, Approve and Drop do not; once synced it uses the older one', async () => {
    const user = userEvent.setup()
    useNodes.setState({ byId: { [N]: nodeEntry({ id: N, name: 'box', conn: 'ready', synced: false, info: { capabilities: { todo: true } } as never }) } })
    await mount({ id: 't1', sessions: [SID, 'sess_not_loaded_yet'] as never })
    expect(screen.getByTestId('review-resolving')).toBeInTheDocument()
    expect(screen.getByTestId('review-approve')).toBeEnabled()
    expect(screen.getByTestId('review-drop')).toBeEnabled()
    expect(screen.getByTestId('review-rework')).toBeDisabled()
    expect(screen.queryByTestId('review-files')).toBeNull()
    expect(rpc.calls.some((c) => c.method === 'session.diff')).toBe(false)
    // 同步完了、它仍然不在：才算被删掉，退到更早的那个
    await act(async () => useNodes.setState({ byId: { [N]: nodeEntry({ id: N, name: 'box', conn: 'ready', synced: true, info: { capabilities: { todo: true } } as never }) } }))
    await waitFor(() => expect(screen.getByTestId('review-rework')).toBeEnabled())
    await user.click(screen.getByTestId('review-rework'))
    await user.type(screen.getByTestId('review-rework-input'), 'hi')
    await user.click(screen.getByTestId('review-rework-send'))
    await waitFor(() => expect(rpc.calls.find((c) => c.method === 'session.send')!.params).toMatchObject({ session_id: SID }))
  })

  it('a sync that failed for a reason other than the link does not leave “resolving” forever: it falls back as after a completed one', async () => {
    useNodes.setState({ byId: { [N]: nodeEntry({ id: N, name: 'box', conn: 'ready', synced: false, syncFailed: true, info: { capabilities: { todo: true } } as never }) } })
    await mount({ id: 't1', sessions: [SID, 'sess_not_loaded_yet'] as never })
    expect(screen.queryByTestId('review-resolving')).toBeNull()
    expect(screen.getByTestId('review-rework')).toBeEnabled()
  })

  it('Approve works offline even when the latest session is not in the local list (it only changes the state)', async () => {
    useNodes.setState({ byId: { [N]: nodeEntry({ id: N, name: 'box', conn: 'peer_offline', synced: false, info: { capabilities: { todo: true } } as never }) } })
    await mount({ id: 't1', sessions: [SID, 'sess_not_loaded_yet'] as never }, { online: false })
    expect(screen.getByTestId('review-approve')).toBeEnabled()
    expect(screen.getByTestId('review-drop')).toBeEnabled()
    expect(screen.getByTestId('review-rework')).toBeDisabled()
  })

  it('the Send button of an open box (a restored draft opens it) has the same gate as the button that opens it: working, resolving, offline, archived', async () => {
    useReworkDrafts.getState().set(N, 't1', 'restored text')
    useSessions.setState({ list: { [SID]: { ...useSessions.getState().list[SID]!, status: 'running' } as never } })
    await mount()
    expect(screen.getByTestId('review-rework-input')).toHaveValue('restored text')
    expect(screen.getByTestId('review-rework-send')).toBeDisabled()
    await act(async () => useSessions.setState({ list: { [SID]: { ...useSessions.getState().list[SID]!, status: 'idle', archived: true } as never } }))
    expect(screen.getByTestId('review-rework-send')).toBeDisabled()
    expect(screen.getByTestId('review-rework-why')).toBeInTheDocument()
    await act(async () => useSessions.setState({ list: { [SID]: { ...useSessions.getState().list[SID]!, archived: false } as never } }))
    expect(screen.getByTestId('review-rework-send')).toBeEnabled()
  })

  it('offline: Send in the open box is disabled and the reason is shown', async () => {
    useReworkDrafts.getState().set(N, 't1', 'restored text')
    await mount({ id: 't1' }, { online: false })
    expect(screen.getByTestId('review-rework-send')).toBeDisabled()
    expect(screen.getByTestId('review-rework-why')).toHaveTextContent(/not reachable/)
  })
})

describe('the denial count is only exact when the cache covers the whole session', () => {
  const denial = (n: number) => ev({ type: 'notice', code: 'permission_denied', level: 'info', message: `no ${n}` } as never)
  it('a cache that covers [1, last_seq] gives the exact count', async () => {
    resetSeq()
    const evs = [denial(1), ev({ type: 'text_delta', text: 'x' } as never), denial(2)]
    await db.putEvents(SID, evs)
    useSessions.setState({ list: { [SID]: { ...useSessions.getState().list[SID]!, last_seq: evs.length } as never } })
    await mount()
    expect(await screen.findByTestId('review-denials')).toHaveAttribute('data-complete', 'true')
    expect(screen.getByTestId('review-denials')).toHaveTextContent('denied 2 actions')
  })

  it('a partial cache says “at least N” and points at the session', async () => {
    resetSeq()
    const evs = [denial(1), denial(2)]
    await db.putEvents(SID, evs)
    // 会话已经有 50 个事件，这个浏览器只读到过 2 个
    useSessions.setState({ list: { [SID]: { ...useSessions.getState().list[SID]!, last_seq: 50 } as never } })
    await mount()
    const el = await screen.findByTestId('review-denials')
    expect(el).toHaveAttribute('data-complete', 'false')
    expect(el).toHaveTextContent('at least 2 actions')
  })

  it('a partial cache with no denial in it says none in the loaded part, not “0” and not “unknown”', async () => {
    resetSeq()
    await db.putEvents(SID, [ev({ type: 'text_delta', text: 'x' } as never)])
    useSessions.setState({ list: { [SID]: { ...useSessions.getState().list[SID]!, last_seq: 50 } as never } })
    await mount()
    expect(await screen.findByTestId('review-denials-none-loaded')).toHaveTextContent('No denials in the part of the session this browser has loaded')
    expect(screen.queryByTestId('review-denials')).toBeNull()
  })
})

describe('the page does not re-read on every event', () => {
  it('a new event (last_seq) does not re-run session.diff; the turn ending (status change) and the Refresh button do', async () => {
    const user = userEvent.setup()
    await mount()
    await screen.findByTestId('review-changes')
    const diffs = () => rpc.calls.filter((c) => c.method === 'session.diff' && !(c.params as { path?: string }).path).length
    const before = diffs()
    await act(async () => useSessions.setState({ list: { [SID]: { ...useSessions.getState().list[SID]!, last_seq: 99 } as never } }))
    await act(async () => {
      for (let i = 0; i < 6; i++) await new Promise((r) => setTimeout(r, 5))
    })
    expect(diffs()).toBe(before)
    await act(async () => useSessions.setState({ list: { [SID]: { ...useSessions.getState().list[SID]!, status: 'running' } as never } }))
    await waitFor(() => expect(diffs()).toBe(before + 1))
    await act(async () => useSessions.setState({ list: { [SID]: { ...useSessions.getState().list[SID]!, status: 'idle' } as never } }))
    await waitFor(() => expect(diffs()).toBe(before + 2))
    await user.click(screen.getByTestId('review-refresh'))
    await waitFor(() => expect(diffs()).toBe(before + 3))
  })
})

describe('the push request after a link failure', () => {
  it('says it is saved and will be sent automatically; it does not report a failure to send', async () => {
    rpc.handlers['session.send'] = () => {
      throw linkError('timeout')
    }
    const user = userEvent.setup()
    await mount({ id: 't1', state: 'done' as never, activity: undefined })
    useSessions.setState({ list: { [SID]: { ...useSessions.getState().list[SID]!, settings: { options: { no_push: false } } } as never } })
    await user.click(screen.getByTestId('review-push'))
    await waitFor(() => expect(useUi.getState().toasts.some((t) => /Not delivered yet/.test(t.text))).toBe(true))
    expect(useUi.getState().toasts.some((t) => /Could not send/.test(t.text))).toBe(false)
  })
})

describe('clean-up details', () => {
  const called = (m: string) => rpc.calls.filter((c) => c.method === m).map((c) => c.params as Record<string, unknown>)
  const open = async (user: ReturnType<typeof userEvent.setup>): Promise<void> => {
    await user.click(screen.getByTestId('review-drop'))
    await screen.findByTestId('review-cleanup-dialog')
  }

  it('switching a row’s option resets its “discard” and “delete the branch” ticks', async () => {
    rpc.handlers['session.git_status'] = () => gitStatus({ uncommitted: 2, ahead: 1 })
    const user = userEvent.setup()
    await mount()
    await open(user)
    await waitFor(() => expect(screen.getByTestId('review-cleanup-status')).toHaveTextContent('2 uncommitted'))
    await user.click(screen.getByTestId('review-cleanup-option-remove'))
    await user.click(screen.getByTestId('review-cleanup-force'))
    await user.click(screen.getByTestId('review-cleanup-delete-branch'))
    expect(screen.getByTestId('review-cleanup-confirm')).toBeEnabled()
    await user.click(screen.getByTestId('review-cleanup-auto'))
    await user.click(screen.getByTestId('review-cleanup-option-remove'))
    expect(screen.getByTestId('review-cleanup-force')).not.toBeChecked()
    expect(screen.getByTestId('review-cleanup-delete-branch')).not.toBeChecked()
    expect(screen.getByTestId('review-cleanup-confirm')).toBeDisabled()
  })

  it('only trusts the git status read after the dialog opened (an older one left by the session page is dropped)', async () => {
    useGit.setState({ bySession: { [SID]: { ...EMPTY_GIT, status: gitStatus({ uncommitted: 0 }) } } })
    let n = 0
    rpc.handlers['session.git_status'] = () => (++n, gitStatus({ uncommitted: 5 }))
    const user = userEvent.setup()
    await mount()
    await open(user)
    await user.click(screen.getByTestId('review-cleanup-option-remove'))
    // 旧状态（0 个未提交）不算数：要等新读的（5 个）出来，才出现「丢弃」的勾选
    await waitFor(() => expect(screen.getByTestId('review-cleanup-force')).toBeInTheDocument())
    expect(n).toBeGreaterThan(0)
  })

  it('a failed re-read is shown over the older status and blocks removing', async () => {
    let fail = false
    rpc.handlers['session.git_status'] = () => {
      if (fail) throw rpcError('internal')
      return gitStatus({ uncommitted: 0 })
    }
    const user = userEvent.setup()
    await mount()
    await open(user)
    await waitFor(() => expect(screen.getByTestId('review-cleanup-status')).toHaveTextContent('No uncommitted'))
    await user.click(screen.getByTestId('review-cleanup-option-remove'))
    expect(screen.getByTestId('review-cleanup-confirm')).toBeEnabled()
    fail = true
    await act(async () => {
      const { refreshGitStatus } = await import('@/features/worktree/git')
      await refreshGitStatus(N, SID)
    })
    await waitFor(() => expect(screen.getByTestId('review-cleanup-confirm')).toBeDisabled())
    expect(screen.getByTestId('review-cleanup-status')).not.toHaveTextContent('No uncommitted')
  })

  it('a refusal because of uncommitted changes re-reads the status so the “discard N files” tick appears', async () => {
    let dirty = false
    rpc.handlers['session.git_status'] = () => gitStatus({ uncommitted: dirty ? 3 : 0 })
    rpc.handlers['workspace.remove_worktree'] = () => {
      dirty = true
      throw rpcError('invalid', undefined, 'uncommitted_changes')
    }
    const user = userEvent.setup()
    await mount()
    await open(user)
    await waitFor(() => expect(screen.getByTestId('review-cleanup-status')).toHaveTextContent('No uncommitted'))
    await user.click(screen.getByTestId('review-cleanup-option-remove'))
    await user.click(screen.getByTestId('review-cleanup-confirm'))
    await waitFor(() => expect(screen.getByTestId('review-cleanup-force')).toBeInTheDocument())
    expect(screen.getByTestId('review-cleanup-confirm')).toBeDisabled()
    expect(screen.getByTestId('review-cleanup-dialog')).toBeInTheDocument()
  })

  it('an archived session whose worktree is kept: auto / keep removes nothing and the dialog says so (and stays)', async () => {
    useSessions.setState({ list: { [SID]: { ...useSessions.getState().list[SID]!, archived: true, worktree: worktree({ state: 'kept' }) } as never } })
    const user = userEvent.setup()
    await mount()
    await open(user)
    await user.click(screen.getByTestId('review-cleanup-confirm'))
    // 说明写在对话框里（对话框开着时，框外的提示条读屏读不到）
    await waitFor(() => expect(screen.getByTestId('review-cleanup-info')).toHaveTextContent(/Nothing was removed/))
    expect(screen.getByTestId('review-cleanup-info')).toHaveAttribute('role', 'status')
    expect(useUi.getState().toasts).toEqual([])
    expect(called('session.archive')).toEqual([])
    expect(called('workspace.remove_worktree')).toEqual([])
    expect(screen.getByTestId('review-cleanup-dialog')).toBeInTheDocument()
  })

  it('archiving refused because the session is waiting for permission says so and offers to open it', async () => {
    useSessions.setState({ list: { [SID]: { ...useSessions.getState().list[SID]!, status: 'waiting_permission' } as never } })
    rpc.handlers['session.archive'] = () => {
      throw rpcError('busy')
    }
    const user = userEvent.setup()
    await mount()
    await open(user)
    await user.click(screen.getByTestId('review-cleanup-confirm'))
    await waitFor(() => expect(screen.getByTestId('review-cleanup-errors')).toHaveTextContent(/Cannot archive the session of anycon\/fix-login/))
    expect(screen.getByTestId('review-cleanup-errors')).toHaveAttribute('role', 'alert')
    expect(useUi.getState().toasts).toEqual([])
    // 打开那个会话：对话框关掉，再跳过去
    const go = vi.fn()
    setNavigator(go)
    try {
      await user.click(within(screen.getByTestId('review-cleanup-errors')).getByRole('button', { name: 'Open session' }))
      expect(go).toHaveBeenCalledWith(expect.stringMatching(new RegExp(`/s/${SID}$`)))
      await waitFor(() => expect(screen.queryByTestId('review-cleanup-dialog')).toBeNull())
    } finally {
      setNavigator(null)
    }
  })

  it('the wording does not over-claim: a clean worktree still says the files git ignores go with it', async () => {
    const user = userEvent.setup()
    await mount()
    await open(user)
    await waitFor(() => expect(screen.getByTestId('review-cleanup-status')).toHaveTextContent(/files git ignores/))
  })
})

describe('parallel flow review', () => {
  it.each([false, true])('reviews the last session outside parts, including a resolving merge (%s)', async merge => {
    flowDelivered()
    useNodes.getState().setInfo(N, nodeInfo({ capabilities: { ...nodeInfo().capabilities, todo: true, flow: true, flow_parallel: true } }))
    useSessions.getState().upsertSummaries(N, [summary({ id: 'sess_root', todo_id: 't1', worktree: worktree() })])
    rpc.handlers[METHODS.FLOW_RUN_GET] = () => ({
      run: flowRun({ status: 'done', finished_ms: 5000 }), flow: builtinFlow(), has_more: false,
      execs: [
        flowExec({ status: 'ok', session_id: SID, lane: 1 }),
        flowExec({ seq: 2, node: 'wrap', status: 'ok', session_id: 'sess_root', lane: null, ...(merge && { merge: { index: 1, lane: 1, how: 'agent' } }) }),
        flowExec({ seq: 3, node: 'work', status: 'ok', session_id: SID, lane: 2 }),
      ],
    })
    await mount({ id: 't1', sessions: [], runs: ['r1'] })
    expect(await screen.findByTestId('review-changes')).toHaveTextContent('2 files changed')
    const diffs = rpc.calls.filter(c => c.method === 'session.diff')
    expect(diffs.length).toBeGreaterThan(0)
    expect(diffs.every(c => (c.params as SessionDiffParams).session_id === 'sess_root')).toBe(true)
  })

  it('shows the run branch and a copyable path without diff when all sessions were in parts', async () => {
    flowDelivered()
    useNodes.getState().setInfo(N, nodeInfo({ capabilities: { ...nodeInfo().capabilities, todo: true, flow: true, flow_parallel: true } }))
    rpc.handlers[METHODS.FLOW_RUN_GET] = () => ({
      run: flowRun({ status: 'done', finished_ms: 5000, worktree: worktree({ branch: 'anycon/flow-r1', path: '/tmp/run-own' }) }),
      flow: builtinFlow(), has_more: false,
      execs: [flowExec({ status: 'ok', session_id: SID, lane: 1 })],
    })
    await mount({ id: 't1', sessions: [SID], runs: ['r1'] })
    expect(await screen.findByTestId('review-flow-branch')).toHaveTextContent('The changes are on this run’s branch: anycon/flow-r1.')
    expect(screen.getByText('/tmp/run-own')).toBeVisible()
    const user = userEvent.setup()
    await user.click(screen.getByRole('button', { name: 'Copy run worktree path' }))
    expect(copyText).toHaveBeenCalledWith('/tmp/run-own')
    expect(screen.queryByTestId('review-diff')).toBeNull()
    expect(screen.queryByTestId('review-files')).toBeNull()
    expect(rpc.calls.filter(c => c.method === 'session.diff')).toHaveLength(0)
  })
})

it.each([[false, false], [false, true], [true, false], [true, true]] as const)('keeps the usual no-session explanation without a parallel worktree (part executions = %s, worktree = %s)', async (hasParts, hasWorktree) => {
  flowDelivered()
  useNodes.getState().setInfo(N, nodeInfo({ capabilities: { ...nodeInfo().capabilities, todo: true, flow: true } }))
  rpc.handlers[METHODS.FLOW_RUN_GET] = () => ({
    run: flowRun({ status: 'done', finished_ms: 5000, ...(hasWorktree && { worktree: worktree() }) }),
    flow: builtinFlow({ body: [
      { kind: 'check', id: 'check', name: 'test' }, { kind: 'judge', id: 'judge', question: 'Ready?', values: ['yes', 'no'] },
      { kind: 'gate', id: 'gate', form: 'confirm' }, { kind: 'choice', id: 'choice', branches: [{ when: { all: [] }, body: [] }] },
    ] }), has_more: false,
    execs: ['check', 'judge', 'gate', 'choice'].map((node, i) => flowExec({ seq: i + 1, node, status: 'ok', ...(hasParts && { lane: 1 }) })),
  })
  await mount({ id: 't1', sessions: [], runs: ['r1'] })
  expect(await screen.findByTestId('review-no-session')).toHaveTextContent('The session no longer exists, so there are no changes to show.')
  expect(screen.queryByTestId('review-flow-branch')).toBeNull()
  expect(screen.queryByTestId('review-diff')).toBeNull()
  expect(rpc.calls.filter(c => c.method === 'session.diff')).toHaveLength(0)
})

describe('which delivery the page reviews', () => {
  const flowNode = () => useNodes.getState().setInfo(N, nodeInfo({ capabilities: { ...nodeInfo().capabilities, todo: true, flow: true } }))
  const runDetail = () => {
    useSessions.getState().upsertSummaries(N, [summary({ id: 'sess_wrap', todo_id: 't1', worktree: worktree() })])
    rpc.handlers[METHODS.FLOW_RUN_GET] = () => ({
      run: flowRun({ status: 'done', finished_ms: 500 }), flow: builtinFlow(), has_more: false,
      execs: [flowExec({ seq: 1, node: 'wrap', status: 'ok', session_id: 'sess_wrap', outputs: { verdict: 'remaining', notes: 'From the flow.' } })],
    })
  }

  it('follows seq, not timestamps, and says where “Needs more work” goes', async () => {
    flowNode()
    runDetail()
    // 流程的时间戳更早，`seq` 更大
    rpc.handlers['todo.history'] = () => ({ events: [finished(2, { ts_ms: 500 }), result(1, 'From the session.', { ts_ms: 9000 })], has_more: false })
    const user = userEvent.setup()
    await mount({ id: 't1', runs: ['r1'] })
    expect(await screen.findByTestId('review-result')).toHaveTextContent('From the flow.')
    await user.click(screen.getByTestId('review-rework'))
    expect(screen.getByTestId('review-rework-target')).toHaveTextContent('session of the “')
    await user.type(screen.getByTestId('review-rework-input'), 'more')
    await user.click(screen.getByTestId('review-rework-send'))
    await waitFor(() => expect(rpc.calls.find((c) => c.method === 'session.send')?.params).toMatchObject({ session_id: 'sess_wrap' }))
  })

  it('an ordinary result after the run wins, without reading the run', async () => {
    flowNode()
    runDetail()
    rpc.handlers['todo.history'] = () => ({ events: [result(3, 'From the session.'), finished(2)], has_more: false })
    await mount({ id: 't1', runs: ['r1'] })
    expect(await screen.findByTestId('review-result')).toHaveTextContent('From the session.')
    expect(rpc.calls.some((c) => c.method === METHODS.FLOW_RUN_GET)).toBe(false)
  })

  it('pages back to the deciding event', async () => {
    flowNode()
    runDetail()
    rpc.handlers['todo.history'] = (p) => (p as { before_seq?: number }).before_seq === undefined
      ? { events: [finished(9, { run_id: 'r2', outcome: 'cancelled' })], has_more: true }
      : { events: [finished(2)], has_more: false }
    await mount({ id: 't1', runs: ['r1', 'r2'] })
    expect(await screen.findByTestId('review-result')).toHaveTextContent('From the flow.')
    expect(rpc.calls.filter((c) => c.method === METHODS.FLOW_RUN_GET).every((c) => (c.params as { id: string }).id === 'r1')).toBe(true)
  })

  it('says it could not tell which delivery this is when the history fails to load; Approve stays', async () => {
    flowNode()
    rpc.handlers['todo.history'] = () => {
      throw rpcError('internal')
    }
    await mount({ id: 't1', runs: ['r1'] })
    expect(await screen.findByTestId('review-delivery-unknown')).toBeInTheDocument()
    expect(screen.queryByTestId('review-no-session')).toBeNull()
    expect(screen.getByTestId('review-approve')).toBeEnabled()
    expect(screen.getByTestId('review-rework')).toBeDisabled()
  })

  it('switches to the run when it finishes while the page is open', async () => {
    flowNode()
    runDetail()
    rpc.handlers['todo.history'] = () => ({ events: [result(1, 'From the session.')], has_more: false })
    await mount({ id: 't1', runs: ['r1'] })
    expect(await screen.findByTestId('review-result')).toHaveTextContent('From the session.')
    await act(async () => handleTodoEvent(N, { todo_id: 't1', event: finished(2) }))
    await waitFor(() => expect(screen.getByTestId('review-result')).toHaveTextContent('From the flow.'))
  })

  it('stops paging back after the limit and says it could not tell', async () => {
    flowNode()
    let seq = 100
    rpc.handlers['todo.history'] = () => ({ events: [finished(seq--, { outcome: 'cancelled' })], has_more: true })
    await mount({ id: 't1', runs: ['r1'] })
    expect(await screen.findByTestId('review-delivery-unknown')).toBeInTheDocument()
    expect(rpc.calls.filter((c) => c.method === 'todo.history')).toHaveLength(1 + MAX_OLDER_PAGES)
  })

  it('after rework the toast does not claim progress; a working session is named and Approve stays', async () => {
    flowNode()
    runDetail()
    rpc.handlers['todo.history'] = () => ({ events: [finished(2)], has_more: false })
    const user = userEvent.setup()
    await mount({ id: 't1', runs: ['r1'] })
    await screen.findByTestId('review-result')
    expect(screen.queryByTestId('review-worked-since')).toBeNull()
    await user.click(screen.getByTestId('review-rework'))
    await user.type(screen.getByTestId('review-rework-input'), 'more')
    await user.click(screen.getByTestId('review-rework-send'))
    await waitFor(() => expect(useUi.getState().toasts.map((x) => x.text).join()).toContain('Sent to that step’s session'))
    expect(useUi.getState().toasts.map((x) => x.text).join()).not.toContain('back to in progress')
    await act(async () => useSessions.getState().upsertSummaries(N, [summary({ id: 'sess_wrap', todo_id: 't1', status: 'running', worktree: worktree() })]))
    expect(screen.getByTestId('review-approve')).toBeEnabled()
    expect(screen.getByText(/still working in this step’s session/)).toBeInTheDocument()
    expect(screen.getByTestId('review-worked-since')).toContainElement(within(screen.getByTestId('review-worked-since')).getByTestId('history-session-link'))
  })
})

describe('with a flow run that has not finished', () => {
  afterEach(() => {
    endRuns()
    useRunStop.setState({ open: false, request: null })
  })

  it.each([
    ['review-approve', 'done'],
    ['review-drop', 'dropped'],
  ])('%s asks first; declining sends nothing and asks no clean-up question', async (button, next) => {
    const user = userEvent.setup()
    await mount()
    render(<RunStopDialog />)
    act(() => startRun(N, 't1'))
    const updates = () => daemon.log.filter((l) => l.method === 'todo.update')
    await user.click(screen.getByTestId(button))
    expect(screen.getByTestId('todo-run-stop-dialog')).toBeInTheDocument()
    expect(updates()).toEqual([])
    await user.click(screen.getByTestId('todo-run-stop-keep'))
    expect(screen.queryByTestId('review-cleanup-dialog')).toBeNull()
    expect(screen.queryByRole('dialog')).toBeNull()
    expect(daemon.todos.get('t1')!.state).toBe('open')
    await user.click(screen.getByTestId(button))
    await user.click(screen.getByTestId('todo-run-stop-confirm'))
    await waitFor(() => expect(daemon.todos.get('t1')!.state).toBe(next))
  })

  it('worktrees that show up while the dialog is open are still offered for clean-up', async () => {
    const user = userEvent.setup()
    const session = useSessions.getState().list[SID]!
    useSessions.setState({ list: { [SID]: { ...session, worktree: undefined } as never } })
    await mount()
    render(<RunStopDialog />)
    act(() => startRun(N, 't1'))
    await user.click(screen.getByTestId('review-drop'))
    act(() => useSessions.setState({ list: { [SID]: session } }))
    await user.click(screen.getByTestId('todo-run-stop-confirm'))
    expect(await screen.findByTestId('review-cleanup-dialog')).toBeInTheDocument()
  })
})

describe('a flow delivery says what finished, what was concluded and what was checked separately', () => {
  const HEAD = 'b'.repeat(40)
  const passed = (over: Partial<FlowExec> = {}) => flowExec({ node: 'unit', status: 'ok', input_sha: HEAD, outputs: { result: 'pass', output: 'ok' }, ...over })
  const custom = builtinFlow({
    id: 'custom',
    name: 'Ship it',
    body: [
      { kind: 'check', id: 'unit', name: 'test' },
      { kind: 'check', id: 'lint', name: 'lint' },
      { kind: 'agent', id: 'summary', title: 'Summarise', role: 'planner', prompt: 'Summarise' },
    ],
  })
  const final = flowExec({ seq: 9, node: 'summary', status: 'ok', session_id: SID, outputs: { verdict: 'achieved', notes: 'Summary.' } })
  const deliver = (flow: Flow, execs: FlowExec[]) => {
    flowDelivered()
    useNodes.getState().setInfo(N, nodeInfo({ capabilities: { ...nodeInfo().capabilities, todo: true, flow: true } }))
    rpc.handlers[METHODS.FLOW_RUN_GET] = () => ({ run: flowRun({ status: 'done', finished_ms: 5000, dispatches: 3, flow_id: flow.id!, flow_name: flow.name }), flow, execs, has_more: false })
  }
  const open = () => mount({ id: 't1', sessions: [], runs: ['r1'] })
  const states = () => screen.getAllByTestId('review-check').map((n) => n.getAttribute('data-state'))
  const gitReads = () => rpc.calls.filter((c) => c.method === 'session.git_status').length

  it('built-in template: the verdict, and a line saying there are no check steps', async () => {
    deliver(builtinFlow(), [flowExec({ node: 'wrap', status: 'ok', session_id: SID, outputs: { verdict: 'achieved', notes: 'Done.' } })])
    await open()
    expect(screen.getByTestId('review-flow-finished')).toHaveTextContent('Plan, build, review')
    expect(screen.getByTestId('review-flow-finished')).toHaveTextContent('3 dispatches')
    expect(screen.getByTestId('review-flow-finished')).toHaveTextContent('not that the result was judged good')
    expect(screen.getByTestId('review-conclusion')).toHaveTextContent('Goal achieved')
    expect(screen.getByTestId('review-checks')).toHaveTextContent('This flow has no check steps.')
    expect(screen.queryByTestId('review-conclusion-step')).toBeNull()
    expect(gitReads()).toBe(0)
  })

  it('custom flow: names the step, infers no verdict, and tells a covering check from a stale one', async () => {
    deliver(custom, [
      passed({ seq: 1, outputs: { result: 'fail', output: '' } }),
      passed({ seq: 2 }),
      passed({ seq: 3, node: 'lint', input_sha: 'c'.repeat(40) }),
      final,
    ])
    await open()
    expect(screen.getByTestId('review-conclusion-step')).toHaveTextContent('Summarise')
    expect(screen.queryByText('Goal achieved')).toBeNull()
    expect(states()).toEqual(['covers', 'changed'])
    const [unit, lint] = screen.getAllByTestId('review-check')
    expect(unit).toHaveTextContent('Passed')
    expect(unit).toHaveTextContent('Did not pass 1 time before')
    expect(within(unit!).getByTitle(HEAD)).toHaveTextContent('bbbbbbb')
    expect(lint).toHaveTextContent('the branch is now on a different commit')
  })

  it('reads the worktree again on Refresh; uncommitted changes make the check stale, a failed read unconfirmed', async () => {
    const user = userEvent.setup()
    deliver(custom, [passed(), final])
    await open()
    expect(states()).toEqual(['covers', 'notRun'])
    const before = gitReads()
    rpc.handlers['session.git_status'] = () => gitStatus({ uncommitted: 1 })
    await user.click(screen.getByTestId('review-refresh'))
    await waitFor(() => expect(states()).toEqual(['changed', 'notRun']))
    expect(screen.getAllByTestId('review-check')[0]).toHaveTextContent('there are uncommitted changes')
    expect(gitReads()).toBe(before + 1)
    rpc.handlers['session.git_status'] = () => {
      throw rpcError('invalid', 'worktree_missing')
    }
    await user.click(screen.getByTestId('review-refresh'))
    await waitFor(() => expect(states()).toEqual(['unconfirmed', 'notRun']))
  })

  it('a remote check says where it ran', async () => {
    deliver(custom, [passed({ remote_node: 'r'.repeat(32) }), final])
    await open()
    expect(screen.getAllByTestId('review-check')[0]).toHaveTextContent('On rrrrrrrrrrrr')
  })

  it('a check in a choice branch that never ran says so', async () => {
    deliver(builtinFlow({ id: 'custom', body: [{ kind: 'choice', id: 'ch', branches: [{ when: { all: [] }, body: [{ kind: 'check', id: 'unit', name: 'test' }] }] }] }), [flowExec({ node: 'ch', status: 'ok' }), final])
    await open()
    expect(states()).toEqual(['notRun'])
    expect(screen.getByTestId('review-check')).toHaveTextContent('Did not run')
  })

  it('a serial map row also says that another item did not pass', async () => {
    const at = (index: number) => [{ node: 'm', index }]
    deliver(builtinFlow({ id: 'custom', body: [{ kind: 'map', id: 'm', max: 2, over: { step: 'p', field: 'x' }, body: [{ kind: 'check', id: 'unit', name: 'test' }] }] }), [
      passed({ seq: 1, at: at(1), outputs: { result: 'fail', output: '' } }),
      passed({ seq: 2, at: at(2) }),
      final,
    ])
    await open()
    expect(screen.getByTestId('review-check')).toHaveTextContent('Another item’s last check did not pass')
    expect(screen.getByTestId('review-check')).not.toHaveTextContent('time before')
  })

  it('lane checks appear together with the run-branch fallback', async () => {
    const lanes = builtinFlow({ id: 'custom', body: [{ kind: 'parallel', id: 'p', branches: [{ body: [{ kind: 'check', id: 'unit', name: 'test' }] }, { body: [] }] }] })
    const execs = [passed({ lane: 1, session_id: SID })]
    deliver(lanes, execs)
    rpc.handlers[METHODS.FLOW_RUN_GET] = () => ({ run: flowRun({ status: 'done', finished_ms: 5000, flow_id: 'custom', worktree: worktree() }), flow: lanes, execs, has_more: false })
    await open()
    expect(screen.getByTestId('review-flow-branch')).toBeInTheDocument()
    expect(states()).toEqual(['unconfirmed'])
    expect(screen.getByTestId('review-check')).toHaveTextContent('not on the merged result')
  })

  it('the command output is plain text behind a disclosure', async () => {
    deliver(custom, [passed({ outputs: { result: 'pass', output: '<b>bold</b> **stars**\n[exit code 0]' } }), final])
    await open()
    const details = screen.getAllByTestId('review-check')[0]!.querySelector('details')!
    expect(details.open).toBe(false)
    expect(details.querySelector('pre')!.textContent).toBe('<b>bold</b> **stars**\n[exit code 0]')
    expect(details.querySelector('b, strong')).toBeNull()
    expect(details.querySelector('pre')).toHaveAttribute('tabindex', '0')
    expect(details.querySelector('pre')).toHaveAttribute('role', 'region')
  })

  it('an ordinary delivery keeps the page as it was', async () => {
    await mount()
    for (const id of ['review-flow-finished', 'review-checks', 'review-conclusion-step']) expect(screen.queryByTestId(id)).toBeNull()
    expect(screen.getByRole('heading', { name: 'Result' })).toBeInTheDocument()
    expect(gitReads()).toBe(0)
  })
})

describe('a follow-up result after the flow ended', () => {
  const RAN = 'c'.repeat(40)
  const flow = builtinFlow({
    id: 'custom',
    name: 'Ship it',
    body: [
      { kind: 'agent', id: 'build', title: 'Build it', role: 'coder', prompt: 'Build' },
      { kind: 'check', id: 'unit', name: 'test' },
      { kind: 'agent', id: 'summary', title: 'Summarise', role: 'planner', prompt: 'Summarise' },
    ],
  })
  // 缺省会话最后一次活动不晚于那条结果（`ts_ms` 3000）：节点记结果时这一轮的活动都已发生
  const deliver = (o: { followUps?: boolean; session?: string; updated?: number } = {}) => {
    const { followUps = true, session = SID, updated = 3000 } = o
    useNodes.getState().setInfo(N, nodeInfo({ capabilities: { ...nodeInfo().capabilities, todo: true, flow: true, flow_follow_up: followUps } }))
    useSessions.getState().upsertSummaries(N, [
      summary({ id: SID, todo_id: 't1', worktree: worktree(), updated_at_ms: updated }),
      summary({ id: 'sess_wrap', todo_id: 't1', worktree: worktree(), updated_at_ms: updated }),
    ])
    rpc.handlers[METHODS.FLOW_RUN_GET] = () => ({
      run: flowRun({ status: 'done', finished_ms: 500, flow_id: flow.id!, flow_name: flow.name }), flow, has_more: false,
      execs: [
        flowExec({ seq: 1, node: 'build', status: 'ok', session_id: SID }),
        flowExec({ seq: 2, node: 'unit', status: 'ok', input_sha: RAN, outputs: { result: 'pass', output: 'ok' } }),
        flowExec({ seq: 3, node: 'summary', status: 'ok', session_id: 'sess_wrap', outputs: { verdict: 'achieved', notes: 'Flow conclusion.' } }),
      ],
    })
    rpc.handlers['todo.history'] = () => ({ events: [result(3, 'Fixed the leftover.', { run_id: 'r1', session_id: session }), finished(2)], has_more: false })
  }

  it('shows the result as the latest from that step’s session and points changes and rework at it; the checks say the code moved on', async () => {
    deliver()
    const user = userEvent.setup()
    await mount({ id: 't1', sessions: [], runs: ['r1'] })
    expect(await screen.findByTestId('review-result')).toHaveTextContent('Fixed the leftover.')
    expect(screen.getByTestId('review-follow-up')).toHaveTextContent('“Build it” step’s session, after the flow ended')
    expect(screen.queryByTestId('review-conclusion-step')).toBeNull()
    expect(screen.getByTestId('review-flow-finished')).toBeInTheDocument()
    expect(screen.queryByTestId('review-worked-since')).toBeNull()
    // 会话在流程结束之后有过活动，但结论已经是之后的结果
    await waitFor(() => expect(screen.getByTestId('review-check')).toHaveAttribute('data-state', 'changed'))
    expect(screen.getByTestId('review-check')).toHaveTextContent('the branch is now on a different commit')
    expect(rpc.calls.filter((c) => c.method === 'session.diff').every((c) => (c.params as { session_id: string }).session_id === SID)).toBe(true)
    expect(screen.getByTestId('review-open-changes')).toHaveAttribute('href', expect.stringContaining(`/s/${SID}`))
    await user.click(screen.getByTestId('review-rework'))
    expect(screen.getByTestId('review-rework-target')).toHaveTextContent('session of the “Build it” step')
    await user.type(screen.getByTestId('review-rework-input'), 'more')
    await user.click(screen.getByTestId('review-rework-send'))
    await waitFor(() => expect(rpc.calls.find((c) => c.method === 'session.send')?.params).toMatchObject({ session_id: SID }))
    await waitFor(() => expect(useUi.getState().toasts.map((x) => x.text).join()).toContain('The item goes back to in progress.'))
  })

  it('a deleted session leaves the text and no session to continue in', async () => {
    deliver({ session: 'sess_gone' })
    await mount({ id: 't1', sessions: [], runs: ['r1'] })
    expect(await screen.findByTestId('review-result')).toHaveTextContent('Fixed the leftover.')
    expect(screen.getByTestId('review-follow-up')).toHaveTextContent('a session of this run')
    expect(screen.getByTestId('review-no-session')).toBeInTheDocument()
    expect(screen.getByTestId('review-rework')).toBeDisabled()
  })

  it.each([
    ['the node does not record follow-ups', { followUps: false }, ['r1']],
    ['a newer run exists', {}, ['r1', 'r2']],
  ])('rework keeps the flow wording when %s', async (_, options, runs) => {
    deliver(options)
    rpc.handlers['todo.history'] = () => ({ events: [finished(2)], has_more: false })
    const user = userEvent.setup()
    await mount({ id: 't1', sessions: [], runs: runs as never })
    await screen.findByTestId('review-result')
    await user.click(screen.getByTestId('review-rework'))
    await user.type(screen.getByTestId('review-rework-input'), 'more')
    await user.click(screen.getByTestId('review-rework-send'))
    await waitFor(() => expect(useUi.getState().toasts.map((x) => x.text).join()).toContain('Sent to that step’s session'))
  })

  it('on a node that records follow-ups, rework of the finished run uses the ordinary wording', async () => {
    deliver()
    rpc.handlers['todo.history'] = () => ({ events: [finished(2)], has_more: false })
    const user = userEvent.setup()
    await mount({ id: 't1', sessions: [], runs: ['r1'] })
    await screen.findByTestId('review-result')
    await user.click(screen.getByTestId('review-rework'))
    await user.type(screen.getByTestId('review-rework-input'), 'more')
    await user.click(screen.getByTestId('review-rework-send'))
    await waitFor(() => expect(useUi.getState().toasts.map((x) => x.text).join()).toContain('The item goes back to in progress.'))
  })

  it.each([
    ['the node does not record follow-ups', { followUps: false }, ['r1']],
    ['a newer run exists', {}, ['r1', 'r2']],
  ])('says the session worked after the result when %s', async (_, options, runs) => {
    deliver({ ...options, updated: 4000 })
    await mount({ id: 't1', sessions: [], runs: runs as never })
    expect(await screen.findByTestId('review-result')).toHaveTextContent('Fixed the leftover.')
    const line = await screen.findByTestId('review-worked-since')
    expect(line).toHaveTextContent('This is the latest recorded result.')
    expect(within(line).getByTestId('history-session-link')).toBeInTheDocument()
  })

  it('a finished follow-up whose result is missing leaves the flow delivery and says the session worked since', async () => {
    deliver({ updated: 4000 })
    rpc.handlers['todo.history'] = () => ({ events: [finished(2)], has_more: false })
    await mount({ id: 't1', sessions: [], runs: ['r1'] })
    expect(await screen.findByTestId('review-result')).toHaveTextContent('Flow conclusion.')
    expect(screen.queryByTestId('review-follow-up')).toBeNull()
    expect(await screen.findByTestId('review-worked-since')).toHaveTextContent('This conclusion is from when the flow finished.')
  })
})
