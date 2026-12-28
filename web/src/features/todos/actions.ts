// 清单项的常用动作（行上、详情里、长按菜单里、键盘、多选共用）。
import { useFlowRuns } from '@/features/flows/service'
import i18n from '@/i18n'
import { toast, TOAST_MS } from '@/stores/ui'
import { useDrafts, draftKey } from './drafts'
import { activeRunId, askRunStop, askRunStopInTurn, hasActiveRun } from './runStop'
import { deleteTodo, retryOp, updateTodoUnguarded, type SendOpts, type SendOutcome } from './service'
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

type Refused = Extract<SendOutcome, { kind: 'run_active' }>

/** 发一条关闭 / 删除，等到知道结果为止（当场问不了的立刻回 `unwatched`）。`null`：没能入队。 */
function outcomeOf(send: (opts: SendOpts) => Promise<boolean>, runId?: string): Promise<SendOutcome | null> {
  return new Promise((done, fail) => {
    send({ ...(runId !== undefined ? { runId } : {}), onSent: done }).then((ok) => ok || done(null), fail)
  })
}

/**
 * 节点说还有没结束的运行：问人，同意就带上节点说的那次运行重发，直到成了或者人不同意。
 * `declined`：人不同意，或者之后又改过这一项；什么都没发生，不弹错误。`confirmed`：途中人同意过取消运行。
 * `ended`：最后问的那次运行在确认框开着时自己结束了。
 * 同意之后那一条没能存进队列（原来那一条已经撤掉了）：在这里提示，`outcome` 是 `null`。
 */
async function answerRefusals(item: Pick<ViewTodo, 'node_id' | 'id' | 'title'>, kind: 'close' | 'delete', first: SendOutcome | null): Promise<{ outcome: SendOutcome | null | 'declined'; confirmed: boolean; ended: boolean }> {
  let outcome = first
  let confirmed = false
  let ended = false
  while (outcome?.kind === 'run_active') {
    const refused: Refused = outcome
    const endedSince = watchRun(item.node_id, refused.runId)
    if ((await askRunStopInTurn({ kind, title: cleanOneLine(item.title, 60) }, item.id)) !== 'proceed') return { outcome: 'declined', confirmed, ended }
    confirmed = true
    ended = endedSince()
    outcome = await outcomeOf(refused.again, refused.runId)
    if (outcome === null) toast.error(i18n.t('todos.errors.rejected'))
  }
  return { outcome: outcome?.kind === 'abandoned' ? 'declined' : outcome, confirmed, ended }
}

/** 节点还没收到（排着队，或这一轮没发成）。 */
const notReceived = (outcome: SendOutcome): boolean => outcome.kind === 'deferred' || (outcome.kind === 'unwatched' && outcome.queued)

/**
 * 问之前调，确认之后（重发之前）问返回的函数：这次运行是不是在确认框开着时自己结束了（提示里就不说取消了它）。
 * 运行列表只放没结束的，问的时候在、现在不在才算；问的时候就不在列表里的看不出来，按取消了说。
 */
function watchRun(nodeId: string, runId: string): () => boolean {
  const listed = (): boolean => !!useFlowRuns.getState().nodes[nodeId]?.[runId]
  const before = listed()
  return () => before && !listed()
}

/**
 * 发出改动。关掉一项会取消它没结束的运行，撤销只能把项打开，提示里要写明。`runId`：人同意取消的运行。
 * 返回 false：节点拒绝之后人没同意，什么都没变。`onRefused`（多选用）：节点拒绝时不在这里问，交给它。
 */
async function applyState(t: Target, state: TodoState, opts: StateOptions, runId?: string, onRefused?: (refused: Refused) => void): Promise<boolean> {
  if (t.state === state) return true
  // 发请求之前看：回执到的时候运行可能已经从列表里去掉了
  const hadRun = isClosed(state) && hasActiveRun(t)
  const send = async (o: SendOpts): Promise<boolean> => (await updateTodoUnguarded(t.node_id, t.id, { state }, o)).ok
  const first = await outcomeOf(send, runId)
  if (first?.kind === 'run_active' && onRefused) {
    onRefused(first)
    return false
  }
  const r = await answerRefusals(t, 'close', first)
  if (r.outcome === 'declined') return false
  if (r.outcome === null) {
    // 同意之后没存上的那种已经提示过了
    if (!opts.quiet && !r.confirmed) toast.error(i18n.t('todos.errors.rejected'))
    return true
  }
  // 没存上的改动有自己的提示，不再说成了
  if (r.outcome.kind === 'failed') return true
  if (opts.undo) {
    const stopsRun = (hadRun || r.confirmed) && !r.ended
    toastUndo(t, state, stopsRun, stopsRun && notReceived(r.outcome))
  }
  return true
}

function toastUndo(t: Target, state: TodoState, stopsRun: boolean, queued: boolean): void {
  // 撤销走同一个入口：改回的是关闭状态、而这时有运行时，同样先确认
  toast.info(i18n.t(undoText(t, state, stopsRun, queued), { title: cleanOneLine(t.title, 60) }), { label: i18n.t('todos.undo'), run: () => void setTodoState({ ...t, state }, t.state, { quiet: true }) }, UNDO_MS)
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
 * 返回 false 表示用户没确认、这一项没变。`onProceed` 在请求发出之前调（没有运行时和调用本函数在同一个任务里）。
 * 浏览器不知道有运行、节点拒绝之后才问的，`onProceed` 已经调过。
 */
export async function setTodoState(t: Target, state: TodoState, opts: StateOptions & { onProceed?: () => void } = {}): Promise<boolean> {
  let runId: string | undefined
  if (t.state !== state && isClosed(state) && hasActiveRun(t)) {
    // 问的同时记下是哪一次：问和发之间新开始的运行不算同意过
    runId = activeRunId(t)
    if ((await askRunStop({ kind: 'close', title: cleanOneLine(t.title, 60) }, t.id)) !== 'proceed') return false
  }
  opts.onProceed?.()
  return applyState(t, state, opts, runId)
}

/** 一次改多项（多选）。要关闭的项里有带着运行的就问一次：全部取消运行并关闭、只关其他的、还是整个不做。 */
export function setTodoStates<T extends Target>(items: T[], state: TodoState, opts: StateOptions & { onProceed?: (changed: T[]) => void; onKept?: (kept: T[]) => void } = {}): void {
  const { onProceed, onKept, ...rest } = opts
  if (items.length === 1) {
    void setTodoState(items[0]!, state, { ...rest, onProceed: () => onProceed?.(items) }).then((ok) => ok || onKept?.(items))
    return
  }
  const apply = (changed: T[], runIds: ReadonlyMap<T, string | undefined> = new Map()): void => {
    onProceed?.(changed)
    const refused: Array<{ item: T; outcome: Refused }> = []
    void Promise.all(changed.map((x) => applyState(x, state, rest, runIds.get(x), (outcome) => refused.push({ item: x, outcome })))).then(() => askRefused(refused, state, rest, onKept))
  }
  const running = isClosed(state) ? items.filter((x) => x.state !== state && hasActiveRun(x)) : []
  if (running.length === 0) return apply(items)
  // 已经是目标状态的不算「其他项」：只关它们等于什么都没做
  const others = items.filter((x) => x.state !== state && !running.includes(x)).length
  const runIds = new Map(running.map((x) => [x, activeRunId(x)]))
  void askRunStop({ kind: 'bulk', count: running.length, others }, running[0]!.id).then((choice) => {
    if (choice === 'proceed') apply(items, runIds)
    // 这会儿再看一遍：框开着的时候才开始跑的项也跳过
    else if (choice === 'others') apply(items.filter((x) => !running.includes(x) && !hasActiveRun(x)))
  })
}

/**
 * 多选里被节点拒绝的项合起来问一次（只有一项时用单项的问法）。同意之后逐项带上节点说的运行重发。
 * `onKept`：拒绝之后才问、人没同意，这些项保持原样（页面把它们勾回去）。
 */
async function askRefused<T extends Target>(refused: Array<{ item: T; outcome: Refused }>, state: TodoState, opts: StateOptions, onKept?: (kept: T[]) => void): Promise<void> {
  const [first] = refused
  if (!first) return
  const request = refused.length === 1 ? { kind: 'close' as const, title: cleanOneLine(first.item.title, 60) } : { kind: 'bulk' as const, count: refused.length, others: 0, refused: true }
  const watched = refused.map((x) => ({ ...x, endedSince: watchRun(x.item.node_id, x.outcome.runId) }))
  if ((await askRunStopInTurn(request, first.item.id)) !== 'proceed') return onKept?.(refused.map((x) => x.item))
  await Promise.all(
    watched.map(async ({ item, outcome, endedSince }) => {
      const ended = endedSince()
      const sent = await outcomeOf(outcome.again, outcome.runId)
      if (sent === null) return void toast.error(i18n.t('todos.errors.rejected'))
      const r = await answerRefusals(item, 'close', sent)
      if (r.outcome === 'declined') return void onKept?.([item])
      if (r.outcome === null || r.outcome.kind === 'failed' || !opts.undo) return
      // 重发又被拒、又问过一次的话，看后一次问的那个运行
      const stopsRun = !(r.confirmed ? r.ended : ended)
      toastUndo(item, state, stopsRun, stopsRun && notReceived(r.outcome))
    }),
  )
}

/**
 * 删一项。`runId`：确认框里人同意取消的运行。节点拒绝（浏览器不知道的运行）时问一次。返回 false：没删（没能入队，或人不同意）。
 * 调用方在删之前清掉了草稿的话传进来：没删成就放回去。`onQueued`：删除一进队列就调（不等节点答复），详情页据此离开。
 */
export async function deleteConfirmed(item: Pick<ViewTodo, 'node_id' | 'id' | 'title'>, runId?: string, opts: { clearDraft?: boolean; onQueued?: () => void } = {}): Promise<boolean> {
  const key = draftKey(item.node_id, item.id)
  const draft = opts.clearDraft ? useDrafts.getState().drafts[key] : undefined
  if (opts.clearDraft) useDrafts.getState().clear(key)
  const send = async (o: SendOpts): Promise<boolean> => {
    const queued = await deleteTodo(item.node_id, item.id, o)
    if (queued) opts.onQueued?.()
    return queued
  }
  const r = await answerRefusals(item, 'delete', await outcomeOf(send, runId))
  if (r.outcome !== 'declined' && r.outcome !== null) return true
  // 这期间退出了登录、这一项不在了就不放回
  if (draft && useTodos.getState().nodes[item.node_id]?.items[item.id] && !useDrafts.getState().drafts[key]) useDrafts.setState((s) => ({ drafts: { ...s.drafts, [key]: draft } }))
  return false
}

/** 「记下了」提示上的撤销：刚记下的项也可能已经开始跑流程了。 */
export async function deleteAddedTodo(nodeId: string, id: string): Promise<void> {
  const item = { node_id: nodeId, id, title: useTodos.getState().nodes[nodeId]?.items[id]?.title ?? '' }
  let runId: string | undefined
  if (hasActiveRun(item)) {
    runId = activeRunId(item)
    if ((await askRunStop({ kind: 'delete', title: cleanOneLine(item.title, 60) }, id)) !== 'proceed') return
  }
  await deleteConfirmed(item, runId)
}

/**
 * 重试一条被拒的改动。它和这一项排在它后面的改动会一起发出去：里面有关闭或删除、而现在有没结束的运行时，先确认。
 * 浏览器不知道有运行时照原来的条件发，节点拒绝了再按它说的那次问。
 */
export async function retryTodoOp(item: Target, rec: OutboxRecord): Promise<void> {
  const later = useTodos.getState().outbox.filter((r) => r.node_id === rec.node_id && r.id === rec.id && (r.seq ?? 0) > (rec.seq ?? 0))
  const ops = [rec, ...later].map((r) => r.op)
  const deletes = ops.some((op) => op.kind === 'delete')
  const closes = ops.some((op) => op.kind === 'update' && op.fields.state !== undefined && isClosed(op.fields.state))
  const kind = deletes ? 'delete' : 'close'
  let runId: string | undefined
  if ((deletes || closes) && hasActiveRun(item)) {
    runId = activeRunId(item)
    if ((await askRunStop({ kind, title: cleanOneLine(item.title, 60) }, item.id)) !== 'proceed') return
  }
  if (!deletes && !closes) return retryOp(rec)
  const first = await outcomeOf(async (o) => {
    await retryOp(rec, o)
    return true
  }, runId)
  await answerRefusals(item, kind, first)
}

/**
 * 撤销提示留多久（毫秒，spec/web.md § 4.12）：和其他带动作的提示一样长。指针停在提示上、焦点在里面、页面不可见时不计时（`Toaster`），
 * 用键盘一路 Tab 过去的人也来得及点「撤销」。提示消失之后照样能在行菜单里改回去，撤销只是个捷径。
 */
export const UNDO_MS = TOAST_MS.action
