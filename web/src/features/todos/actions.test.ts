// 提示条上的撤销和重试也会删除 / 关闭项：带着没结束的流程运行时同样先问；改状态的请求只从 `actions.ts` 发。
import { readdirSync, readFileSync, statSync } from 'node:fs'
import { dirname, join, relative, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { NodeInfo } from '@/protocol'
import * as db from '@/db'
import { endRuns, startRun } from '@/test/flowRuns'
import { nodeEntry, todoItem } from '@/test/factories'
import { FakeRpc } from '@/test/fakeRpc'
import { FakeTodoDaemon } from '@/test/fakeTodoDaemon'
import { useNodes } from '@/stores/nodes'
import { useUi } from '@/stores/ui'
import { setRpc } from '@/transport/instance'
import { deleteAddedTodo, retryTodoOp, setTodoState } from './actions'
import { answerRunStop, useRunStop } from './runStop'
import { resetTodosMemory, syncTodos, updateTodo } from './service'
import { useTodos } from './store'
import type { OutboxRecord, UpdateFields } from './types'

const A = 'a'.repeat(32)
let daemon: FakeTodoDaemon
const writes = () => daemon.log.filter((l) => l.method === 'todo.update' || l.method === 'todo.delete')

/** 等队列发完（记录删掉），不让这一条的重放落到下一个用例的假节点上。 */
const sentAll = (): Promise<void> => vi.waitFor(async () => expect(await db.listOutbox()).toEqual([]))

beforeEach(async () => {
  await db.resetDb()
  const rpc = new FakeRpc()
  daemon = new FakeTodoDaemon()
  daemon.install(rpc)
  setRpc(rpc)
  useNodes.setState({ byId: { [A]: nodeEntry({ id: A, name: 'alpha', info: { capabilities: { todo: true } } as unknown as NodeInfo, conn: 'ready' }) }, order: [A], loaded: true })
  resetTodosMemory()
  useUi.setState({ toasts: [] })
  daemon.seed(todoItem({ id: 't1', title: 'added' }))
  await syncTodos(A)
})
afterEach(() => {
  endRuns()
  useRunStop.setState({ open: false, request: null })
  setRpc(null)
})

describe('undo of "added" and retry of a rejected change', () => {
  it('deleteAddedTodo asks while a run is unfinished', async () => {
    startRun(A, 't1')
    const declined = deleteAddedTodo(A, 't1')
    expect(useRunStop.getState()).toMatchObject({ open: true, request: { kind: 'delete', title: 'added' } })
    answerRunStop('cancel')
    await declined
    expect(writes()).toEqual([])
    const confirmed = deleteAddedTodo(A, 't1')
    answerRunStop('proceed')
    await confirmed
    await vi.waitFor(() => expect(daemon.todos.has('t1')).toBe(false))
  })

  it.each([{ kind: 'delete' }, { kind: 'update', fields: { state: 'done' } }])('retryTodoOp asks before resending $kind', async (op) => {
    startRun(A, 't1')
    const item = { ...todoItem({ id: 't1' }), node_id: A }
    const done = retryTodoOp(item, { seq: 1, node_id: A, id: 't1', op } as unknown as OutboxRecord)
    expect(useRunStop.getState().open).toBe(true)
    answerRunStop('cancel')
    await done
    expect(writes()).toEqual([])
  })
})

describe('the toast after closing an item with an unfinished run', () => {
  const close = async (over: Partial<Parameters<typeof todoItem>[0]> = {}): Promise<{ text: string; action?: { run: () => void } | undefined }> => {
    startRun(A, 't1')
    const item = { ...todoItem({ id: 't1', title: 'added', ...over }), node_id: A }
    const done = setTodoState(item, 'done', { undo: true })
    answerRunStop('proceed')
    await done
    if (useNodes.getState().byId[A]!.conn === 'ready') await sentAll()
    return useUi.getState().toasts.find((t) => t.action)!
  }

  it('a repeating item says both that it stopped repeating and that the run was cancelled', async () => {
    const toast = await close({ repeat: { kind: 'weekly', weekdays: [1], time: '09:00' } as never })
    expect(toast.text).toBe('“added” stopped repeating and its run cancelled. Undo only reopens the to-do')
  })

  it('with the node offline it does not claim the run is already cancelled', async () => {
    useNodes.getState().patch(A, { conn: 'peer_offline' })
    expect((await close()).text).toBe('“added” marked done here, not sent yet. Its run is cancelled when the node receives this. Undo only reopens the to-do')
  })

  it('undo that closes the item again asks while a run is unfinished', async () => {
    const item = { ...todoItem({ id: 't1', title: 'added', state: 'done' }), node_id: A }
    await setTodoState(item, 'open', { undo: true })
    await sentAll()
    startRun(A, 't1')
    useUi.getState().toasts.find((t) => t.action)!.action!.run()
    expect(useRunStop.getState()).toMatchObject({ open: true, request: { kind: 'close' } })
  })
})

describe('retry with later changes queued behind the rejected one', () => {
  it.each([
    ['a close', { kind: 'update', fields: { state: 'done' } }, 'close'],
    ['a delete', { kind: 'delete' }, 'delete'],
  ])('asks when %s waits behind it; declining resends nothing', async (_, later, kind) => {
    const failed = { seq: 1, node_id: A, id: 't1', state: 'failed', op: { kind: 'update', fields: { title: 'x' } } } as unknown as OutboxRecord
    useTodos.getState().setOutbox([failed, { seq: 2, node_id: A, id: 't1', state: 'pending', op: later } as unknown as OutboxRecord])
    startRun(A, 't1')
    const done = retryTodoOp({ ...todoItem({ id: 't1' }), node_id: A }, failed)
    expect(useRunStop.getState()).toMatchObject({ open: true, request: { kind } })
    answerRunStop('cancel')
    await done
    expect(writes()).toEqual([])
  })
})

describe('call sites', () => {
  const src = resolve(dirname(fileURLToPath(import.meta.url)), '../..')
  const files = (dir: string): string[] =>
    readdirSync(dir).flatMap((f) => {
      const p = join(dir, f)
      if (statSync(p).isDirectory()) return files(p)
      // 按相对 `src` 的路径排除测试文件和测试工具：检出目录自己的名字不影响
      return /\.(ts|tsx)$/.test(f) && !/\.test\.|^test\//.test(relative(src, p)) ? [p] : []
    })
  const matching = (re: RegExp): string[] => files(src).filter((f) => re.test(readFileSync(f, 'utf8'))).map((f) => relative(src, f)).sort()

  // `updateTodo` 不收 `state`，由类型检查保证；下面两条按名字扫源码，是尽力而为的检查（换个办法绕开它看不出来）
  it('updateTodo rejects a state change at the type level', () => {
    const fields: UpdateFields = { state: 'done' }
    const never = (): void => {
      // @ts-expect-error 字面量带 `state`
      void updateTodo(A, 't1', { state: 'done' })
      // @ts-expect-error 装在变量里的也不行
      void updateTodo(A, 't1', fields)
    }
    expect(never).toBeTypeOf('function')
  })

  it('only actions.ts uses the unguarded update, and deleteTodo is only used where a confirmation comes first', () => {
    expect(matching(/\bupdateTodoUnguarded\b/)).toEqual(['features/todos/actions.ts', 'features/todos/service.ts'])
    expect(matching(/\bdeleteTodo\b/)).toEqual(['features/todos/actions.ts', 'features/todos/service.ts', 'features/todos/ui/TodoDetail.tsx', 'pages/TodosPage.tsx'])
  })

  it('the dialog is mounted at the root of the app', () => {
    expect(readFileSync(join(src, 'routes/__root.tsx'), 'utf8')).toContain('<RunStopDialog />')
  })
})
