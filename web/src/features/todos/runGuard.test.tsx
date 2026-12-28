// 关闭 / 删除带着对没结束运行的条件（`if_active_run`，docs/spec/daemon.md § 30.11）：每条路径带什么、节点拒绝后怎么问、
// 离线排队的改动被拒后怎么办、旧记录和旧节点照旧。
import { render, screen } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { NodeInfo } from '@/protocol'
import * as db from '@/db'
import { endRuns, startRun } from '@/test/flowRuns'
import { nodeEntry, todoItem } from '@/test/factories'
import { FakeRpc, rpcError } from '@/test/fakeRpc'
import { FakeTodoDaemon, linkError } from '@/test/fakeTodoDaemon'
import { useNodes } from '@/stores/nodes'
import { useUi } from '@/stores/ui'
import { setRpc } from '@/transport/instance'
import { deleteAddedTodo, deleteConfirmed, retryTodoOp, setTodoState, setTodoStates } from './actions'
import { draftKey, useDrafts } from './drafts'
import { answerRunStop, resetRunStop, useRunStop } from './runStop'
import { discardOp, replayOutbox, resetTodosMemory, syncTodos, updateTodo } from './service'
import { useTodos, viewOf } from './store'
import { RunStopDialog } from './ui/RunStopDialog'
import { TodoDetail } from './ui/TodoDetail'
import { outboxErrorText } from './ui/errors'
import i18n from '@/i18n'

const A = 'a'.repeat(32)
let rpc: FakeRpc
let daemon: FakeTodoDaemon

const node = (guard: boolean, conn: 'ready' | 'peer_offline' = 'ready') =>
  nodeEntry({ id: A, name: 'alpha', info: { capabilities: { todo: true, ...(guard ? { todo_run_guard: true } : {}) } } as unknown as NodeInfo, conn })
const writes = () => daemon.log.filter((l) => l.method === 'todo.update' || l.method === 'todo.delete').map((l) => l.params)
const item = (id: string) => viewOf(useTodos.getState(), [A]).find((v) => v.id === id)!
const errors = () => useUi.getState().toasts.filter((t) => t.kind === 'error')
const asked = () => vi.waitFor(() => expect(useRunStop.getState().open).toBe(true))
const idle = () => vi.waitFor(async () => expect(await db.listOutbox()).toEqual([]))
const goOffline = (): void => {
  rpc.ready = false
  useNodes.getState().patch(A, { conn: 'peer_offline' })
}
const goOnline = (): void => {
  rpc.ready = true
  useNodes.getState().patch(A, { conn: 'ready' })
}

beforeEach(async () => {
  await db.resetDb()
  rpc = new FakeRpc()
  daemon = new FakeTodoDaemon()
  daemon.install(rpc)
  setRpc(rpc)
  useNodes.setState({ byId: { [A]: node(true) }, order: [A], loaded: true })
  resetTodosMemory()
  useDrafts.setState({ drafts: {} })
  useUi.setState({ toasts: [] })
  daemon.seed(todoItem({ id: 't1', title: 'one' }), todoItem({ id: 't2', title: 'two' }), todoItem({ id: 't3', title: 'three' }))
  await syncTodos(A)
})
afterEach(() => {
  resetRunStop()
  endRuns()
  setRpc(null)
  vi.restoreAllMocks()
  // 失败的用例可能没放开扣着的答复：不放开，后面的用例排在它的重放后面
  held.splice(0).forEach((release) => release())
})

const toasts = () => useUi.getState().toasts.map((t) => t.text)
const held: Array<() => void> = []
/** 让节点对某个方法的答复等着，直到调返回的函数。 */
const holdReplies = (method: string): (() => void) => {
  const handler = rpc.handlers[method]!
  let release!: () => void
  const gate = new Promise<void>((done) => (release = done))
  held.push(release)
  rpc.handlers[method] = async (p, n) => {
    await gate
    return handler(p, n)
  }
  return release
}

describe('what is sent', () => {
  it('a close and a delete nobody was asked about expect no unfinished run', async () => {
    expect(await setTodoState(item('t1'), 'done')).toBe(true)
    expect(await deleteConfirmed(item('t2'))).toBe(true)
    await idle()
    expect(writes()).toEqual([
      { id: 't1', state: 'done', if_active_run: {} },
      { id: 't2', if_active_run: {} },
    ])
  })

  it('a confirmed close and delete name the run the question was about, not one that started while it was open', async () => {
    startRun(A, 't1', { id: 'r1' })
    daemon.activeRuns.set('t1', 'r1')
    const closing = setTodoState(item('t1'), 'done')
    answerRunStop('proceed')
    expect(await closing).toBe(true)
    startRun(A, 't2', { id: 'r2' })
    daemon.activeRuns.set('t2', 'r2')
    const deleting = deleteAddedTodo(A, 't2')
    answerRunStop('proceed')
    await deleting
    await idle()
    expect(writes()).toEqual([
      { id: 't1', state: 'done', if_active_run: { run_id: 'r1' } },
      { id: 't2', if_active_run: { run_id: 'r2' } },
    ])
  })

  it('an update that does not close carries no condition', async () => {
    await setTodoState(item('t1'), 'working')
    await idle()
    expect(writes()).toEqual([{ id: 't1', state: 'working' }])
  })

  it('a node without the capability gets no field, and a run the browser does not know is cancelled as before', async () => {
    useNodes.setState({ byId: { [A]: node(false) } })
    daemon.activeRuns.set('t1', 'r1')
    daemon.activeRuns.set('t2', 'r2')
    await setTodoState(item('t1'), 'done')
    await deleteConfirmed(item('t2'))
    await idle()
    expect(writes()).toEqual([{ id: 't1', state: 'done' }, { id: 't2' }])
    expect(useRunStop.getState().open).toBe(false)
  })
})

describe('the node refuses with run_active', () => {
  it('asks about the named run and resends on confirmation', async () => {
    daemon.activeRuns.set('t1', 'r9')
    const done = setTodoState(item('t1'), 'done', { undo: true })
    await asked()
    expect(useRunStop.getState().request).toEqual({ kind: 'close', title: 'one' })
    answerRunStop('proceed')
    expect(await done).toBe(true)
    await idle()
    expect(writes()).toEqual([
      { id: 't1', state: 'done', if_active_run: {} },
      { id: 't1', state: 'done', if_active_run: { run_id: 'r9' } },
    ])
    expect(daemon.todos.get('t1')!.state).toBe('done')
    expect(useUi.getState().toasts.map((t) => t.text)).toEqual(['“one” marked done and its run cancelled. Undo only reopens the to-do'])
  })

  it('declining leaves the item as it was, with no error and nothing queued', async () => {
    daemon.activeRuns.set('t1', 'r9')
    const done = setTodoState(item('t1'), 'done', { undo: true })
    await asked()
    answerRunStop('cancel')
    expect(await done).toBe(false)
    await idle()
    expect(item('t1')).toMatchObject({ state: 'open', unsynced: false })
    expect(daemon.activeRuns.get('t1')).toBe('r9')
    expect(useUi.getState().toasts).toEqual([])
    expect(writes()).toHaveLength(1)
  })

  it('a refused delete asks, and declining keeps the item and its unsaved edit', async () => {
    daemon.activeRuns.set('t1', 'r9')
    const draft = { base: { title: 'one', body: '', project: '', due: '' }, values: { title: 'edited', body: '', project: '', due: '' } }
    useDrafts.setState({ drafts: { [draftKey(A, 't1')]: draft } })
    const done = deleteConfirmed(item('t1'), undefined, { clearDraft: true })
    await asked()
    expect(useRunStop.getState().request).toEqual({ kind: 'delete', title: 'one' })
    answerRunStop('cancel')
    expect(await done).toBe(false)
    expect(item('t1')).toBeDefined()
    expect(useDrafts.getState().drafts[draftKey(A, 't1')]).toEqual(draft)
    expect(errors()).toEqual([])
  })

  it('bulk close asks once for all refused items', async () => {
    daemon.activeRuns.set('t1', 'r1')
    daemon.activeRuns.set('t2', 'r2')
    setTodoStates([item('t1'), item('t2'), item('t3')], 'done')
    await asked()
    expect(useRunStop.getState().request).toEqual({ kind: 'bulk', count: 2, others: 0, refused: true })
    render(<RunStopDialog />)
    expect(screen.getByTestId('todo-run-stop-keep')).toHaveTextContent('Keep them open')
    await userEvent.setup().click(screen.getByTestId('todo-run-stop-confirm'))
    await vi.waitFor(() => expect([...daemon.todos.values()].map((t) => t.state)).toEqual(['done', 'done', 'done']))
    await idle()
    expect(useRunStop.getState().open).toBe(false)
    expect(writes().slice(3)).toEqual([
      { id: 't1', state: 'done', if_active_run: { run_id: 'r1' } },
      { id: 't2', state: 'done', if_active_run: { run_id: 'r2' } },
    ])
  })

  it('a reopen clicked before the refusal arrived wins: nothing is asked', async () => {
    daemon.activeRuns.set('t1', 'r9')
    const open = item('t1')
    const closing = setTodoState(open, 'done')
    // 撤销提示上的按钮做的就是这个
    await setTodoState({ ...open, state: 'done' }, 'open', { quiet: true })
    expect(await closing).toBe(false)
    await idle()
    expect(useRunStop.getState().open).toBe(false)
    expect(daemon.todos.get('t1')!.state).toBe('open')
    expect(daemon.activeRuns.get('t1')).toBe('r9')
  })

  it('a link failure is not waited for: the later refusal becomes a rejected change', async () => {
    daemon.activeRuns.set('t1', 'r9')
    daemon.failNext('todo.update', linkError('timeout'))
    expect(await setTodoState(item('t1'), 'done')).toBe(true)
    await replayOutbox(A)
    expect(useRunStop.getState().open).toBe(false)
    expect(item('t1').failed).toEqual({ code: 'invalid', field: 'if_active_run', reason: 'run_active', run_id: 'r9' })
  })
})

describe('changes queued while offline', () => {
  const queueClose = async (): Promise<void> => {
    goOffline()
    expect(await setTodoState(item('t1'), 'done')).toBe(true)
    daemon.activeRuns.set('t1', 'r9')
    goOnline()
    await replayOutbox(A)
  }

  it('a refusal on replay is kept as a rejected change, announced once, and not sent again', async () => {
    await queueClose()
    await replayOutbox(A)
    expect(writes()).toEqual([{ id: 't1', state: 'done', if_active_run: {} }])
    expect(useRunStop.getState().open).toBe(false)
    const [rec] = await db.listOutbox()
    expect(rec).toMatchObject({ state: 'failed', error: { reason: 'run_active', run_id: 'r9' } })
    expect(errors()).toHaveLength(1)
    expect(outboxErrorText(i18n.t.bind(i18n), rec!.error!)).toBe('This to-do has a flow run that has not finished, so it was not closed or deleted.')
  })

  it('retrying asks about the named run, and declining leaves the item as it was', async () => {
    await queueClose()
    const [rec] = await db.listOutbox()
    const retry = retryTodoOp(item('t1'), rec!)
    await asked()
    expect(useRunStop.getState().request).toEqual({ kind: 'close', title: 'one' })
    answerRunStop('cancel')
    await retry
    await idle()
    expect(item('t1')).toMatchObject({ state: 'open', unsynced: false })
    expect(daemon.activeRuns.get('t1')).toBe('r9')
  })

  it('retrying and confirming sends the named run', async () => {
    await queueClose()
    const [rec] = await db.listOutbox()
    const retry = retryTodoOp(item('t1'), rec!)
    await asked()
    answerRunStop('proceed')
    await retry
    await idle()
    expect(writes().at(-1)).toEqual({ id: 't1', state: 'done', if_active_run: { run_id: 'r9' } })
    expect(daemon.todos.get('t1')!.state).toBe('done')
  })

  it('a record stored by the previous version (no field) replays unconditionally', async () => {
    daemon.activeRuns.set('t1', 'r9')
    daemon.activeRuns.set('t2', 'r8')
    await db.appendOutbox({ node_id: A, id: 't1', op: { kind: 'update', fields: { state: 'done' } }, created_at: 1, state: 'pending' })
    await db.appendOutbox({ node_id: A, id: 't2', op: { kind: 'delete' }, created_at: 2, state: 'pending' })
    await replayOutbox(A)
    expect(writes()).toEqual([{ id: 't1', state: 'done' }, { id: 't2' }])
    expect(await db.listOutbox()).toEqual([])
  })

  it('a queued condition is dropped when the node turns out not to know it', async () => {
    goOffline()
    await setTodoState(item('t1'), 'done')
    useNodes.setState({ byId: { [A]: node(false) } })
    rpc.ready = true
    await replayOutbox(A)
    expect(writes()).toEqual([{ id: 't1', state: 'done' }])
  })
})

describe('leaving the detail page after a delete', () => {
  it.each(['cancel', 'proceed'] as const)('happens when the delete is queued, before the node replies, and not again (%s)', async (answer) => {
    daemon.activeRuns.set('t1', 'r9')
    const release = holdReplies('todo.delete')
    const left = vi.fn()
    const user = userEvent.setup()
    render(<TodoDetail item={item('t1')} online onDeleted={left} />)
    await user.click(screen.getByTestId('todo-delete'))
    await user.click(screen.getByTestId('todo-delete-confirm'))
    await vi.waitFor(() => expect(left).toHaveBeenCalledTimes(1))
    expect(writes()).toEqual([])
    release()
    await asked()
    answerRunStop(answer)
    await vi.waitFor(() => expect(daemon.todos.has('t1')).toBe(answer === 'cancel'))
    await idle()
    expect(left).toHaveBeenCalledTimes(1)
  })
})

describe('the toast after confirming a refused close', () => {
  const queuedText = '“one” marked done here, not sent yet. Its run is cancelled when the node receives this. Undo only reopens the to-do'

  it('says the change is only queued when the node went offline while the question was open', async () => {
    daemon.activeRuns.set('t1', 'r9')
    const done = setTodoState(item('t1'), 'done', { undo: true })
    await asked()
    goOffline()
    answerRunStop('proceed')
    expect(await done).toBe(true)
    expect(toasts()).toEqual([queuedText])
  })

  it('says the same for items refused in a bulk close', async () => {
    daemon.activeRuns.set('t1', 'r1')
    daemon.activeRuns.set('t2', 'r2')
    setTodoStates([item('t1'), item('t2')], 'done', { undo: true })
    await asked()
    goOffline()
    answerRunStop('proceed')
    await vi.waitFor(() => expect(toasts()).toHaveLength(2))
    expect(toasts().sort()).toEqual([queuedText, queuedText.replace('one', 'two')])
  })

  it('does not say the run was cancelled when it ended by itself while the question was open', async () => {
    daemon.activeRuns.set('t1', 'r9')
    const release = holdReplies('todo.update')
    const done = setTodoState(item('t1'), 'done', { undo: true })
    // 运行列表的通知比拒绝先到
    startRun(A, 't1', { id: 'r9' })
    release()
    await asked()
    endRuns()
    daemon.activeRuns.delete('t1')
    answerRunStop('proceed')
    expect(await done).toBe(true)
    expect(toasts()).toEqual(['“one” marked done'])
  })
})

describe('a change that was not saved', () => {
  it('has no success or undo toast after the error', async () => {
    daemon.failNext('todo.update', rpcError('invalid', 'title'))
    expect(await setTodoState(item('t1'), 'done', { undo: true })).toBe(true)
    expect(useUi.getState().toasts.map((t) => t.kind)).toEqual(['error'])
  })

  it('has no success toast either when another tab sent it and was refused', async () => {
    // 前面排一条别的项的改动、答复扣着：这一项的记录还没轮到发
    const release = holdReplies('todo.update')
    await updateTodo(A, 't2', { title: 'edited' })
    const done = setTodoState(item('t1'), 'done', { undo: true })
    const mine = await vi.waitFor(async () => {
      const rec = (await db.listOutbox()).find((r) => r.id === 't1')
      expect(rec).toBeDefined()
      return rec!
    })
    // 别的标签页发了它、节点拒绝：记录标成失败
    await db.patchOutbox(mine.seq!, (r) => ({ ...r, state: 'failed', error: { code: 'invalid', field: 'if_active_run', reason: 'run_active', run_id: 'r9' } }))
    release()
    expect(await done).toBe(true)
    expect(toasts()).toEqual([])
  })
})

describe('a delete that does not happen keeps the earlier unsaved changes', () => {
  const rejectedEdit = async (): Promise<void> => {
    daemon.failNext('todo.update', rpcError('invalid', 'title'))
    await updateTodo(A, 't1', { title: 'edited' })
    await vi.waitFor(() => expect(item('t1').failed).toBeDefined())
    useUi.setState({ toasts: [] })
  }
  const unsaved = { title: 'edited', unsynced: true, failed: { code: 'invalid', field: 'title' } }

  it('when the refused delete is declined', async () => {
    await rejectedEdit()
    daemon.activeRuns.set('t1', 'r9')
    const done = deleteConfirmed(item('t1'))
    await asked()
    answerRunStop('cancel')
    expect(await done).toBe(false)
    expect(item('t1')).toMatchObject(unsaved)
    expect((await db.listOutbox()).map((r) => [r.op.kind, r.state])).toEqual([['update', 'failed']])
  })

  it('when the refused delete is confirmed they go with the item', async () => {
    await rejectedEdit()
    daemon.activeRuns.set('t1', 'r9')
    const done = deleteConfirmed(item('t1'))
    await asked()
    answerRunStop('proceed')
    expect(await done).toBe(true)
    await vi.waitFor(() => expect(daemon.todos.has('t1')).toBe(false))
    await idle()
  })

  it('when a delete queued offline is refused on replay and then discarded', async () => {
    await rejectedEdit()
    goOffline()
    await deleteConfirmed(item('t1'))
    daemon.activeRuns.set('t1', 'r9')
    goOnline()
    await replayOutbox(A)
    const [rec] = await db.listOutbox()
    expect(rec).toMatchObject({ op: { kind: 'delete' }, state: 'failed' })
    await discardOp(rec!)
    expect(item('t1')).toMatchObject(unsaved)
  })

  it('when the edit was rejected with the delete already queued behind it', async () => {
    daemon.activeRuns.set('t1', 'r9')
    daemon.failNext('todo.update', rpcError('invalid', 'title'))
    const release = holdReplies('todo.update')
    await updateTodo(A, 't1', { title: 'edited' })
    const done = deleteConfirmed(item('t1'))
    await vi.waitFor(async () => expect(await db.listOutbox()).toHaveLength(2))
    release()
    await asked()
    answerRunStop('cancel')
    expect(await done).toBe(false)
    expect(item('t1')).toMatchObject(unsaved)
  })
})

describe('the confirmed resend cannot be stored', () => {
  const notStored = 'The node did not accept this change.'
  const fail = (method: 'appendOutbox' | 'appendDelete') => vi.spyOn(db, method).mockRejectedValueOnce(new Error('quota'))

  it('says so for items refused in a bulk close', async () => {
    daemon.activeRuns.set('t1', 'r1')
    setTodoStates([item('t1'), item('t2')], 'done')
    await asked()
    fail('appendOutbox')
    answerRunStop('proceed')
    await vi.waitFor(() => expect(errors().map((t) => t.text)).toEqual([notStored]))
  })

  it('says so for a delete, and puts the draft back', async () => {
    daemon.activeRuns.set('t1', 'r9')
    const draft = { base: { title: 'one', body: '', project: '', due: '' }, values: { title: 'edited', body: '', project: '', due: '' } }
    useDrafts.setState({ drafts: { [draftKey(A, 't1')]: draft } })
    const done = deleteConfirmed(item('t1'), undefined, { clearDraft: true })
    await asked()
    fail('appendDelete')
    answerRunStop('proceed')
    expect(await done).toBe(false)
    expect(errors().map((t) => t.text)).toEqual([notStored])
    expect(useDrafts.getState().drafts[draftKey(A, 't1')]).toEqual(draft)
  })

  it('says so when retrying a rejected change', async () => {
    goOffline()
    await setTodoState(item('t1'), 'done')
    daemon.activeRuns.set('t1', 'r9')
    goOnline()
    await replayOutbox(A)
    useUi.setState({ toasts: [] })
    const [rec] = await db.listOutbox()
    const retry = retryTodoOp(item('t1'), rec!)
    await asked()
    fail('appendOutbox')
    answerRunStop('proceed')
    await retry
    expect(errors().map((t) => t.text)).toEqual([notStored])
  })
})
