// 清单项的常用动作（行上、详情里、长按菜单里、键盘、多选共用）。
import i18n from '@/i18n'
import { toast, TOAST_MS } from '@/stores/ui'
import { askRunStop, hasActiveRun } from './runStop'
import { deleteTodo, nodeReady, retryOp, updateTodoUnguarded } from './service'
import { useTodos } from './store'
import type { OutboxRecord, ViewTodo } from './types'
import { isClosed } from './types'
import type { TodoState } from '@/protocol'
import { cleanOneLine } from './validate'

type Target = Pick<ViewTodo, 'node_id' | 'id' | 'state' | 'title'> & Partial<Pick<ViewTodo, 'repeat'>>

export interface StateOptions {
  /** 弹一条带「撤销」的提示（撤销 = 改回原来的状态，离线时也照常，走待发队列）。 */
  undo?: boolean
  /** 节点拒绝时不另弹提示（改动本身会记成「没存上」）。 */
  quiet?: boolean
}

/** 发出改动。关掉一项会取消它没结束的运行，撤销只能把项打开，提示里要写明。 */
async function applyState(t: Target, state: TodoState, opts: StateOptions): Promise<void> {
  if (t.state === state) return
  // 发请求之前看：回执到的时候运行可能已经从列表里去掉了
  const stopsRun = isClosed(state) && hasActiveRun(t)
  // 节点连不上、或这一项前面有被拒的改动挡着：这一条只是排进了队列，运行还没取消
  const queued = stopsRun && (!nodeReady(t.node_id) || useTodos.getState().outbox.some((r) => r.node_id === t.node_id && r.id === t.id && r.state === 'failed'))
  const r = await updateTodoUnguarded(t.node_id, t.id, { state })
  if (!r.ok) {
    if (!opts.quiet) toast.error(i18n.t('todos.errors.rejected'))
    return
  }
  if (opts.undo) {
    // 撤销走同一个入口：改回的是关闭状态、而这时有运行时，同样先确认
    toast.info(i18n.t(undoText(t, state, stopsRun, queued), { title: cleanOneLine(t.title, 60) }), { label: i18n.t('todos.undo'), run: () => void setTodoState({ ...t, state }, t.state, { quiet: true }) }, UNDO_MS)
  }
}

/** 撤销提示的文字。 */
function undoText(t: Target, state: TodoState, stopsRun: boolean, queued: boolean) {
  // 关掉周期项（模板）是停止重复，不是「完成」了一件事
  if (t.repeat && isClosed(state)) return stopsRun ? (queued ? 'todos.runStop.queuedStopped' : 'todos.runStop.markedStopped') : 'todos.repeat.stopped'
  if (state === 'done') return stopsRun ? (queued ? 'todos.runStop.queuedDone' : 'todos.runStop.markedDone') : 'todos.markedDone'
  if (state === 'dropped') return stopsRun ? (queued ? 'todos.runStop.queuedDropped' : 'todos.runStop.markedDropped') : 'todos.markedDropped'
  return 'todos.moved'
}

/**
 * 改一项的状态。界面上改状态都走这里或 `setTodoStates`（`updateTodo` 不收 `state`）：关闭一个带着没结束的流程运行的项要先确认。
 * 返回 false 表示用户没确认、什么都没发。`onProceed` 在请求发出之前调（没有运行时和调用本函数在同一个任务里）。
 */
export async function setTodoState(t: Target, state: TodoState, opts: StateOptions & { onProceed?: () => void } = {}): Promise<boolean> {
  if (t.state !== state && isClosed(state) && hasActiveRun(t)) {
    if ((await askRunStop({ kind: 'close', title: cleanOneLine(t.title, 60) }, t.id)) !== 'proceed') return false
  }
  opts.onProceed?.()
  await applyState(t, state, opts)
  return true
}

/** 一次改多项（多选）。要关闭的项里有带着运行的就问一次：全部取消运行并关闭、只关其他的、还是整个不做。 */
export function setTodoStates<T extends Target>(items: T[], state: TodoState, opts: StateOptions & { onProceed?: (changed: T[]) => void } = {}): void {
  const { onProceed, ...rest } = opts
  const apply = (changed: T[]): void => {
    onProceed?.(changed)
    for (const x of changed) void applyState(x, state, rest)
  }
  const running = isClosed(state) ? items.filter((x) => x.state !== state && hasActiveRun(x)) : []
  if (running.length === 0) return apply(items)
  if (items.length === 1) {
    void setTodoState(items[0]!, state, { ...rest, onProceed: () => onProceed?.(items) })
    return
  }
  // 已经是目标状态的不算「其他项」：只关它们等于什么都没做
  const others = items.filter((x) => x.state !== state && !running.includes(x)).length
  void askRunStop({ kind: 'bulk', count: running.length, others }, running[0]!.id).then((choice) => {
    if (choice === 'proceed') apply(items)
    // 这会儿再看一遍：框开着的时候才开始跑的项也跳过
    else if (choice === 'others') apply(items.filter((x) => !running.includes(x) && !hasActiveRun(x)))
  })
}

/** 「记下了」提示上的撤销：刚记下的项也可能已经开始跑流程了。 */
export async function deleteAddedTodo(nodeId: string, id: string): Promise<void> {
  const item = { node_id: nodeId, id }
  if (hasActiveRun(item)) {
    const title = cleanOneLine(useTodos.getState().nodes[nodeId]?.items[id]?.title ?? '', 60)
    if ((await askRunStop({ kind: 'delete', title }, id)) !== 'proceed') return
  }
  await deleteTodo(nodeId, id)
}

/** 重试一条被拒的改动。它和这一项排在它后面的改动会一起发出去：里面有关闭或删除、而现在有没结束的运行时，先确认。 */
export async function retryTodoOp(item: Target, rec: OutboxRecord): Promise<void> {
  const later = useTodos.getState().outbox.filter((r) => r.node_id === rec.node_id && r.id === rec.id && (r.seq ?? 0) > (rec.seq ?? 0))
  const ops = [rec, ...later].map((r) => r.op)
  const deletes = ops.some((op) => op.kind === 'delete')
  const closes = ops.some((op) => op.kind === 'update' && op.fields.state !== undefined && isClosed(op.fields.state))
  if ((deletes || closes) && hasActiveRun(item)) {
    if ((await askRunStop({ kind: deletes ? 'delete' : 'close', title: cleanOneLine(item.title, 60) }, item.id)) !== 'proceed') return
  }
  await retryOp(rec)
}

/**
 * 撤销提示留多久（毫秒，spec/web.md § 4.12）：和其他带动作的提示一样长。指针停在提示上、焦点在里面、页面不可见时不计时（`Toaster`），
 * 用键盘一路 Tab 过去的人也来得及点「撤销」。提示消失之后照样能在行菜单里改回去，撤销只是个捷径。
 */
export const UNDO_MS = TOAST_MS.action
