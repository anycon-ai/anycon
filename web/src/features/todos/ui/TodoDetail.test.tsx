// 清单项详情（spec/web.md § 4.12）：编辑只发改了的字段、正文按消毒的 Markdown 渲染、删除要确认、agent 项的来源链接、
// 失败的操作有「重试 / 丢弃」、不出现「让 agent 处理」。
import { act, fireEvent, render, screen, waitFor } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { NodeInfo } from '@/protocol'
import * as db from '@/db'
import { formatDateTime } from '@/lib/format'
import { endRuns, startRun } from '@/test/flowRuns'
import { nodeEntry, todoItem } from '@/test/factories'
import { FakeRpc, rpcError } from '@/test/fakeRpc'
import { FakeTodoDaemon } from '@/test/fakeTodoDaemon'
import { mockRouter } from '@/test/routerMock'
import { setRpc } from '@/transport/instance'
import { useNodes } from '@/stores/nodes'
import { useSessions } from '@/stores/sessions'
import { useUi } from '@/stores/ui'
import { handleTodoChanged, replayOutbox, resetTodosMemory, syncTodos } from '../service'
import { useDrafts } from '../drafts'
import { useTodoView } from '../store'
import { TodoDetail } from './TodoDetail'
import { summary } from '@/test/factories'
import { chooseOption } from '@/test/select'

vi.mock('@tanstack/react-router', async (orig) => mockRouter(await orig<object>(), vi.fn(), {}))

const A = 'a'.repeat(32)
const info = { capabilities: { todo: true } } as unknown as NodeInfo

let rpc: FakeRpc
let daemon: FakeTodoDaemon
const flush = async (): Promise<void> => {
  await act(async () => {
    for (let i = 0; i < 20; i++) await new Promise((r) => setTimeout(r, 5))
  })
}

const NODES = [A]
function Live({ id, onDeleted, online = true }: { id: string; onDeleted?: () => void; online?: boolean }) {
  const item = useTodoView(NODES).find((v) => v.id === id)
  return item ? <TodoDetail item={item} online={online} onDeleted={onDeleted} /> : <p data-testid="gone">gone</p>
}
async function show(over: Parameters<typeof todoItem>[0], onDeleted?: () => void, online = true): Promise<void> {
  daemon.seed(todoItem(over))
  await syncTodos(A)
  render(<Live id={over.id} onDeleted={onDeleted} online={online} />)
  await flush()
}

beforeEach(async () => {
  await db.resetDb()
  rpc = new FakeRpc()
  daemon = new FakeTodoDaemon()
  daemon.install(rpc)
  setRpc(rpc)
  useNodes.setState({ byId: { [A]: nodeEntry({ id: A, name: 'alpha', info, conn: 'ready' }) }, order: [A], loaded: true })
  useSessions.setState({ list: {}, pending: {}, open: {} })
  resetTodosMemory()
  useDrafts.setState({ drafts: {} })
  useUi.setState({ toasts: [] })
})
afterEach(() => {
  setRpc(null)
  vi.restoreAllMocks()
})

describe('rendering', () => {
  it('the body is sanitised Markdown: a script tag and a javascript: link do not become elements', async () => {
    await show({ id: 't', title: 'x', body: '**bold** <script>alert(1)</script> [click](javascript:alert(2)) <img src=x onerror=alert(3)>' })
    const body = screen.getByTestId('todo-body')
    expect(body.querySelector('strong')).toHaveTextContent('bold')
    expect(body.querySelector('script')).toBeNull()
    expect(body.querySelector('img')).toBeNull()
    expect(body.querySelector('a[href^="javascript:"]')).toBeNull()
  })

  it('the title is text with control and bidi characters removed', async () => {
    await show({ id: 't', title: 'a‮b\u0001c' })
    expect(screen.getByTestId('todo-title')).toHaveTextContent('a b c')
  })

  it('has no dispatch buttons', async () => {
    await show({ id: 't', title: 'x' })
    expect(screen.queryByText(/dispatch|hand off|let the agent|run with agent/i)).toBeNull()
  })

  it('an agent item links to its source session when it is known, and says so when it is gone', async () => {
    await show({ id: 't', title: 'x', source: { kind: 'agent', session_id: 's1' }, unreviewed: false })
    expect(screen.getByTestId('todo-source')).toHaveTextContent(/gone|no longer/i)
    useSessions.setState({ list: { s1: { ...summary({ id: 's1', title: 'the session' }), node_id: A, cached_seq: 0 } } })
    await flush()
    expect(screen.getByTestId('todo-source').querySelector('a')?.getAttribute('href')).toMatch(/\/n\/aaaaaaaa\/s\/s1$/)
  })
})

describe('editing', () => {
  it('sends only the fields that changed', async () => {
    const user = userEvent.setup()
    await show({ id: 't', title: 'old title', body: 'old body', project: 'api' })
    await user.click(screen.getByTestId('todo-edit'))
    await user.clear(screen.getByTestId('todo-edit-title'))
    await user.type(screen.getByTestId('todo-edit-title'), 'new title')
    await user.click(screen.getByTestId('todo-save'))
    await flush()
    const update = daemon.log.filter((l) => l.method === 'todo.update').at(-1)!
    expect(update.params).toEqual({ id: 't', title: 'new title' })
    expect(daemon.todos.get('t')).toMatchObject({ title: 'new title', body: 'old body', project: 'api' })
  })

  it('says how much of the notes the Twin reads once they are longer than that, only for an item handed to the Twin', async () => {
    const user = userEvent.setup()
    // 2667 个汉字是 8001 字节：字符数没到 8000，按字节算已经超了
    const long = '字'.repeat(2667)
    await show({ id: 't', title: 'x', body: long, handler: 'twin' })
    await user.click(screen.getByTestId('todo-edit'))
    const note = screen.getByTestId('todo-edit-body-twin-limit')
    expect(note).toHaveTextContent(/8001/)
    expect(note).toHaveTextContent(/8000/)
    // 不拦保存
    expect(screen.getByTestId('todo-save')).not.toBeDisabled()
    // 缩到上限以内就没有了
    fireEvent.change(screen.getByTestId('todo-edit-body'), { target: { value: '字'.repeat(2666) } })
    expect(screen.queryByTestId('todo-edit-body-twin-limit')).toBeNull()
  })

  it('does not mention the Twin limit on an item you handle yourself', async () => {
    const user = userEvent.setup()
    await show({ id: 't', title: 'x', body: '字'.repeat(2667) })
    await user.click(screen.getByTestId('todo-edit'))
    expect(screen.queryByTestId('todo-edit-body-twin-limit')).toBeNull()
  })

  it('the notes field says that the title and notes are what an agent or the Twin gets', async () => {
    const user = userEvent.setup()
    await show({ id: 't', title: 'x', body: 'y' })
    expect(screen.queryByTestId('todo-edit-body-hint')).toBeNull()
    await user.click(screen.getByTestId('todo-edit'))
    const hint = screen.getByTestId('todo-edit-body-hint')
    expect(hint).toHaveTextContent(/agent/)
    expect(screen.getByTestId('todo-edit-body')).toHaveAttribute('aria-describedby', hint.id)
  })

  it('clearing the project sends a clear, not an empty string', async () => {
    const user = userEvent.setup()
    await show({ id: 't', title: 'x', project: 'api' })
    await user.click(screen.getByTestId('todo-edit'))
    await user.clear(screen.getByTestId('todo-edit-project'))
    await user.click(screen.getByTestId('todo-save'))
    await flush()
    expect(daemon.log.filter((l) => l.method === 'todo.update').at(-1)!.params).toEqual({ id: 't', clear: ['project'] })
  })

  it('an invalid title is explained and nothing is sent', async () => {
    const user = userEvent.setup()
    await show({ id: 't', title: 'x' })
    await user.click(screen.getByTestId('todo-edit'))
    await user.clear(screen.getByTestId('todo-edit-title'))
    await user.click(screen.getByTestId('todo-save'))
    expect(await screen.findByTestId('todo-edit-error')).toBeInTheDocument()
    expect(daemon.methods().filter((m) => m === 'todo.update')).toEqual([])
  })

  it('state: done, reopen, and the state selector', async () => {
    const user = userEvent.setup()
    await show({ id: 't', title: 'x' })
    await user.click(screen.getByTestId('todo-done'))
    await flush()
    expect(daemon.todos.get('t')!.state).toBe('done')
    await user.click(screen.getByTestId('todo-reopen'))
    await flush()
    expect(daemon.todos.get('t')!.state).toBe('open')
    await chooseOption(user, screen.getByTestId('todo-state'), 'working')
    await flush()
    expect(daemon.todos.get('t')!.state).toBe('working')
    await chooseOption(user, screen.getByTestId('todo-state'), 'dropped')
    await flush()
    expect(daemon.todos.get('t')!.state).toBe('dropped')
  })
})

describe('action row', () => {
  it('has one primary button: “let an agent handle it” for an open item, “done” once it is up for review; delete is a quiet last button', async () => {
    await show({ id: 't', title: 'x' })
    expect(screen.getByTestId('todo-dispatch')).toHaveClass('bg-accent')
    expect(screen.getByTestId('todo-done')).not.toHaveClass('bg-accent')
    expect(screen.getByTestId('todo-done')).toHaveClass('border-border-strong')
    const del = screen.getByTestId('todo-delete')
    expect(del).toHaveClass('ml-auto', 'text-danger')
    expect(del).not.toHaveClass('border')
  })

  it('an item up for review: done is the primary button, hand over is not', async () => {
    await show({ id: 't', title: 'x', state: 'working', activity: 'review' })
    expect(screen.getByTestId('todo-done')).toHaveClass('bg-accent')
    expect(screen.getByTestId('todo-dispatch')).not.toHaveClass('bg-accent')
  })
})

describe('delete', () => {
  it('asks first; cancelling keeps the item, confirming deletes it', async () => {
    const user = userEvent.setup()
    const deleted = vi.fn()
    await show({ id: 't', title: 'x' }, deleted)
    await user.click(screen.getByTestId('todo-delete'))
    await user.click(await screen.findByText('Cancel'))
    await flush()
    expect(daemon.todos.has('t')).toBe(true)
    await user.click(screen.getByTestId('todo-delete'))
    await user.click(await screen.findByTestId('todo-delete-confirm'))
    await waitFor(() => expect(daemon.todos.has('t')).toBe(false))
    await waitFor(() => expect(deleted).toHaveBeenCalled())
  })
})

describe('a rejected operation', () => {
  it('shows what failed with Retry and Discard', async () => {
    const user = userEvent.setup()
    await show({ id: 't', title: 'orig' })
    daemon.failNext('todo.update', rpcError('invalid', 'title'))
    await user.click(screen.getByTestId('todo-edit'))
    await user.clear(screen.getByTestId('todo-edit-title'))
    await user.type(screen.getByTestId('todo-edit-title'), 'edited')
    await user.click(screen.getByTestId('todo-save'))
    await flush()
    await act(async () => void (await replayOutbox(A)))
    expect(await screen.findByTestId('todo-failed-op')).toBeInTheDocument()
    await user.click(screen.getByTestId('todo-retry'))
    await flush()
    expect(daemon.todos.get('t')!.title).toBe('edited')
    await waitFor(() => expect(screen.queryByTestId('todo-failed-op')).toBeNull())
  })

  it('Discard puts the item back to what the node has', async () => {
    const user = userEvent.setup()
    await show({ id: 't', title: 'orig' })
    daemon.failNext('todo.update', rpcError('invalid', 'title'))
    await user.click(screen.getByTestId('todo-edit'))
    await user.clear(screen.getByTestId('todo-edit-title'))
    await user.type(screen.getByTestId('todo-edit-title'), 'edited')
    await user.click(screen.getByTestId('todo-save'))
    await flush()
    await user.click(await screen.findByTestId('todo-discard'))
    await flush()
    expect(screen.getByTestId('todo-title')).toHaveTextContent('orig')
    expect(daemon.todos.get('t')!.title).toBe('orig')
  })
})

describe('editing against a stale draft', () => {
  const live = (over: Parameters<typeof todoItem>[0]) => handleTodoChanged(A, { id: over.id, todo: todoItem(over) })
  const lastUpdate = () => daemon.log.filter((l) => l.method === 'todo.update').at(-1)?.params

  it('another device changing the body while you edit the title: only the title is sent, the other change survives, and you are told', async () => {
    const user = userEvent.setup()
    await show({ id: 't', title: 'old', body: 'orig body', updated_ms: 10 })
    await user.click(screen.getByTestId('todo-edit'))
    daemon.seed(todoItem({ id: 't', title: 'old', body: 'theirs', updated_ms: 50 }))
    await act(async () => live({ id: 't', title: 'old', body: 'theirs', updated_ms: 50 }))
    expect(screen.getByTestId('todo-changed-elsewhere')).toHaveTextContent(/Notes|Body/i)
    await user.clear(screen.getByTestId('todo-edit-title'))
    await user.type(screen.getByTestId('todo-edit-title'), 'new')
    await user.click(screen.getByTestId('todo-save'))
    await flush()
    expect(lastUpdate()).toEqual({ id: 't', title: 'new' })
    expect(daemon.todos.get('t')).toMatchObject({ title: 'new', body: 'theirs' })
  })

  it('both sides changed the same field: you see theirs, choose, and Save is blocked until you do (no silent overwrite)', async () => {
    const user = userEvent.setup()
    await show({ id: 't', title: 'old', body: 'orig', updated_ms: 10 })
    await user.click(screen.getByTestId('todo-edit'))
    await user.clear(screen.getByTestId('todo-edit-body'))
    await user.type(screen.getByTestId('todo-edit-body'), 'mine')
    daemon.seed(todoItem({ id: 't', title: 'old', body: 'theirs', updated_ms: 50 }))
    await act(async () => live({ id: 't', title: 'old', body: 'theirs', updated_ms: 50 }))
    expect(screen.getByTestId('todo-conflict')).toHaveAttribute('data-field', 'body')
    expect(screen.getByTestId('todo-conflict-theirs')).toHaveTextContent('theirs')
    expect(screen.getByTestId('todo-save')).toBeDisabled()
    await user.click(screen.getByTestId('todo-keep-mine'))
    expect(screen.getByTestId('todo-save')).toBeEnabled()
    await user.click(screen.getByTestId('todo-save'))
    await flush()
    expect(daemon.todos.get('t')!.body).toBe('mine')
  })

  it('“Use theirs” takes their version into the draft and nothing is sent for that field', async () => {
    const user = userEvent.setup()
    await show({ id: 't', title: 'old', body: 'orig', updated_ms: 10 })
    await user.click(screen.getByTestId('todo-edit'))
    await user.type(screen.getByTestId('todo-edit-body'), ' plus mine')
    daemon.seed(todoItem({ id: 't', title: 'old', body: 'theirs', updated_ms: 50 }))
    await act(async () => live({ id: 't', title: 'old', body: 'theirs', updated_ms: 50 }))
    await user.click(screen.getByTestId('todo-use-theirs'))
    expect(screen.getByTestId('todo-edit-body')).toHaveValue('theirs')
    await user.click(screen.getByTestId('todo-save'))
    await flush()
    expect(daemon.log.filter((l) => l.method === 'todo.update')).toHaveLength(0)
    expect(daemon.todos.get('t')!.body).toBe('theirs')
  })

  it('the draft survives the detail being remounted (resizing across the breakpoint, switching rows, leaving the page and coming back)', async () => {
    const user = userEvent.setup()
    daemon.seed(todoItem({ id: 't', title: 'old' }))
    await syncTodos(A)
    const first = render(<Live id="t" />)
    await flush()
    await user.click(screen.getByTestId('todo-edit'))
    await user.type(screen.getByTestId('todo-edit-title'), ' typed')
    first.unmount()
    render(<Live id="t" />)
    await flush()
    expect(screen.getByTestId('todo-edit-title')).toHaveValue('old typed')
    expect(Object.keys(useDrafts.getState().drafts)).toHaveLength(1)
  })

  it('Cancel with unsaved text asks first: Keep editing keeps the draft, Discard drops it; Cancel on an untouched form just closes', async () => {
    const user = userEvent.setup()
    await show({ id: 't', title: 'old' })
    await user.click(screen.getByTestId('todo-edit'))
    await user.click(screen.getByTestId('todo-cancel-edit'))
    expect(screen.queryByTestId('todo-edit-title')).toBeNull()
    await user.click(screen.getByTestId('todo-edit'))
    await user.type(screen.getByTestId('todo-edit-title'), '!')
    await user.click(screen.getByTestId('todo-cancel-edit'))
    await user.click(await screen.findByText('Keep editing'))
    expect(screen.getByTestId('todo-edit-title')).toHaveValue('old!')
    await user.click(screen.getByTestId('todo-cancel-edit'))
    await user.click(await screen.findByTestId('todo-discard-edit-confirm'))
    expect(screen.queryByTestId('todo-edit-title')).toBeNull()
    expect(screen.getByTestId('todo-title')).toHaveTextContent('old')
  })

  it('saving without touching the due time never sends due_ms (seconds and milliseconds set elsewhere survive); changing it does', async () => {
    const user = userEvent.setup()
    const due = new Date('2031-05-06T07:08:09.123').getTime()
    await show({ id: 't', title: 'old', due_ms: due })
    await user.click(screen.getByTestId('todo-edit'))
    await user.type(screen.getByTestId('todo-edit-title'), '!')
    await user.click(screen.getByTestId('todo-save'))
    await flush()
    expect(lastUpdate()).toEqual({ id: 't', title: 'old!' })
    expect(daemon.todos.get('t')!.due_ms).toBe(due)
    await user.click(screen.getByTestId('todo-edit'))
    await user.clear(screen.getByTestId('todo-edit-due'))
    await user.type(screen.getByTestId('todo-edit-due'), '2032-01-02T03:04')
    await user.click(screen.getByTestId('todo-save'))
    await flush()
    expect(lastUpdate()).toEqual({ id: 't', due_ms: new Date('2032-01-02T03:04').getTime() })
  })
})

describe('an unreviewed agent item', () => {
  it('shows Accept / Dismiss instead of the edit and state controls', async () => {
    const user = userEvent.setup()
    await show({ id: 't', title: 'agent thing', source: { kind: 'agent' }, unreviewed: true })
    expect(screen.queryByTestId('todo-edit')).toBeNull()
    expect(screen.queryByTestId('todo-state')).toBeNull()
    await user.click(screen.getByTestId('todo-accept'))
    await flush()
    expect(daemon.todos.get('t')!.unreviewed).toBe(false)
  })
})

describe('the node is offline', () => {
  it('“let an agent handle it” is disabled and says why in text the button points to (not only in a title)', async () => {
    await show({ id: 't', title: 'Fix it' }, undefined, false)
    const note = screen.getByTestId('todo-offline-note')
    expect(note).toHaveTextContent('Handing over needs the node online')
    const dispatch = screen.getByTestId('todo-dispatch')
    expect(dispatch).toBeDisabled()
    expect(dispatch).toHaveAccessibleDescription(note.textContent ?? '')
    expect(dispatch).not.toHaveAttribute('title')
  })

  it('an unreviewed agent item: accept, dismiss and hand over say why they are disabled', async () => {
    await show({ id: 't', title: 'agent thing', source: { kind: 'agent' }, unreviewed: true }, undefined, false)
    const note = screen.getByTestId('todo-offline-note')
    expect(note).toHaveTextContent('Accepting, dismissing and handing over need the node online')
    for (const id of ['todo-accept', 'todo-dismiss', 'todo-dispatch']) {
      expect(screen.getByTestId(id)).toBeDisabled()
      expect(screen.getByTestId(id)).toHaveAccessibleDescription(note.textContent ?? '')
    }
  })

  it('online: no note, and the buttons have no description', async () => {
    await show({ id: 't', title: 'Fix it' })
    expect(screen.queryByTestId('todo-offline-note')).toBeNull()
    expect(screen.getByTestId('todo-dispatch')).not.toHaveAttribute('aria-describedby')
  })
})

describe('an item with a source kind this version does not know', () => {
  it('is shown as added automatically and keeps the normal edit controls: the agent-only Accept / Dismiss path is not taken', async () => {
    await show({ id: 'u', title: 'from somewhere new', source: { kind: 'twin' } as never })
    expect(screen.getByTestId('todo-auto')).toHaveTextContent('Added automatically')
    expect(screen.queryByTestId('todo-accept')).toBeNull()
    expect(screen.queryByTestId('todo-source')).toBeNull()
    expect(screen.getByTestId('todo-edit')).toBeInTheDocument()
  })

  it('goes through Accept / Dismiss only when it carries unreviewed itself', async () => {
    await show({ id: 'u2', title: 'waiting for a person', source: { kind: 'twin' } as never, unreviewed: true })
    expect(screen.getByTestId('todo-accept')).toBeInTheDocument()
  })
})

describe('activity of an item whose flow run resumes by itself', () => {
  const at = Date.UTC(2030, 0, 2, 3, 4)
  afterEach(() => endRuns())

  it('shows the resume time and reason instead of “Agent is working”, and follows the run', async () => {
    await show({ id: 't', title: 'x', activity: 'working' as never })
    const chip = () => screen.getByTestId('todo-activity')
    expect(chip()).toHaveTextContent('Agent is working')
    act(() => startRun(A, 't', { status: 'paused', pause: { reason: 'usage_limit', resume_at_ms: at } }))
    expect(chip()).toHaveTextContent(`Resumes automatically at ${formatDateTime(at, 'en')} · the agent hit its usage limit`)
    expect(chip()).not.toHaveTextContent('Agent is working')
    expect(chip()).toHaveAttribute('data-state', 'working')
    act(() => startRun(A, 't', { status: 'running' }))
    expect(chip()).toHaveTextContent('Agent is working')
  })
})
