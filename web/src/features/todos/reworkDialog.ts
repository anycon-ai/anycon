// 开着的那个返工对话框和它发出的请求（spec/web.md § 17.3）。放在页面之外：打开它的待验收详情、验收页会因为重读、或这一项离开「待验收」而卸掉，
// 对话框不能跟着没。打开时把当时看到的运行固定下来，到关掉为止不换。只在内存里，关掉就丢。
import { create } from 'zustand'
import i18n from '@/i18n'
import type { FlowRunGetResult, FlowStartParams } from '@/protocol'
import { flowError } from '@/features/flows/errors'
import { isFullSha, reworkError } from '@/features/flows/rework'
import { rememberLastFlow, startFlow } from '@/features/flows/service'
import { uuid } from '@/lib/ids'
import { toast } from '@/stores/ui'
import { RpcCallError } from '@/transport/rpcClient'
import { useRunReworkNotes } from './reworkDraft'

/** 发出去的那个开始请求。结果不知道时「原样再发」用的就是这一份，一个字都不改。 */
export interface SentRework {
  params: FlowStartParams & { run_id: string; rework: NonNullable<FlowStartParams['rework']> }
  /** 发出时界面上的流程名：之后流程库里改了名也照这个写。 */
  flowName: string
}

interface MovedDelivery {
  reviewed: string
  head?: string
}

export type ReworkPhase =
  | { kind: 'editing' }
  /** 节点说结果变了：记下核对的提交，只能关闭。 */
  | ({ kind: 'moved' } & MovedDelivery)
  /** 第一次发出，还没回。 */
  | { kind: 'sending'; request: SentRework }
  /** 回执没到，不知道成没成：表单冻结，只能原样再发或关掉。 */
  | { kind: 'unknown'; request: SentRework; resending: boolean; error: string | null }
  /** 回执丢了之后交付变了，可能已开始第一次发送的运行。 */
  | { kind: 'changed'; request: SentRework; moved?: MovedDelivery }
  /** 原样再发被节点明确拒绝：只能关掉，重新打开从头来。 */
  | { kind: 'refused'; request: SentRework; error: string }
  /** `frozen`：是从结果不知道的状态走到这里的（对话框收起的那一下不换回表单）。 */
  | { kind: 'succeeded'; request: SentRework; frozen: boolean }

export type ReworkEvent =
  | { type: 'send'; request: SentRework }
  | { type: 'resend' }
  | { type: 'accepted' }
  | { type: 'refused'; message: string; moved?: MovedDelivery }
  | { type: 'lost'; message: string }
  /** 这一项现在有的、对话框打开时没有的运行。 */
  | { type: 'runs'; ids: readonly string[] }

export const EDITING: ReworkPhase = { kind: 'editing' }

export function reworkReducer(phase: ReworkPhase, event: ReworkEvent): ReworkPhase {
  const resending = phase.kind === 'unknown' && phase.resending
  switch (event.type) {
    case 'send':
      return phase.kind === 'editing' ? { kind: 'sending', request: event.request } : phase
    case 'resend':
      return phase.kind === 'unknown' && !phase.resending ? { ...phase, resending: true, error: null } : phase
    case 'accepted':
      return phase.kind === 'sending' || resending ? { kind: 'succeeded', request: phase.request, frozen: resending } : phase
    case 'refused':
      if (phase.kind === 'sending') return event.moved ? { kind: 'moved', ...event.moved } : EDITING
      if (!resending) return phase
      return event.moved
        ? { kind: 'changed', request: phase.request, moved: event.moved }
        : { kind: 'refused', request: phase.request, error: event.message }
    case 'lost':
      return phase.kind === 'sending' || resending ? { kind: 'unknown', request: phase.request, resending: false, error: event.message } : phase
    case 'runs': {
      if (phase.kind !== 'unknown' && phase.kind !== 'changed') return phase
      // 看得到自己发出的那个 `run_id` 就是成了，做完了、取消了也一样
      if (event.ids.includes(phase.request.params.run_id)) return { kind: 'succeeded', request: phase.request, frozen: true }
      // 再发在路上时不换画面，等它的回执
      return phase.kind === 'unknown' && !phase.resending && event.ids.length > 0 ? { kind: 'changed', request: phase.request } : phase
    }
  }
}

export interface ReworkDialogTarget {
  /** 每打开一次加一：对话框按它重新挂。 */
  seq: number
  nodeId: string
  todoId: string
  /** 被提修改的那次运行。 */
  detail: FlowRunGetResult
  sessionId?: string
  /** 页面读改动时运行 worktree 的 HEAD；那里没读过改动就没有。 */
  reviewedSha?: string
  /** 打开时这一项已有的运行。 */
  knownRuns: readonly string[]
  /** 打开它的按钮：关掉时焦点还给它。 */
  opener: HTMLElement | null
  /** 打开它的按钮已经不在了时焦点放哪里。 */
  focusFallback?: () => void
  onReload: () => void
  onSending?: () => void
  onFailed?: () => void
}

interface State {
  open: boolean
  phase: ReworkPhase
  target?: ReworkDialogTarget
  show: (target: Omit<ReworkDialogTarget, 'seq'>) => void
  /** 收起对话框。退场动画放完由 `discard` 丢掉里面的东西。 */
  close: () => void
  discard: (seq: number) => void
  setDetail: (seq: number, detail: FlowRunGetResult) => void
  clearNode: (nodeId: string) => void
  reset: () => void
}

let seq = 0
const gone = { open: false, phase: EDITING, target: undefined }

export const useReworkDialog = create<State>()((set) => ({
  open: false,
  phase: EDITING,
  show: (target) => set({ open: true, phase: EDITING, target: { ...target, seq: ++seq } }),
  close: () => set({ open: false }),
  discard: (at) => set((s) => (s.target?.seq === at && !s.open ? gone : s)),
  setDetail: (at, detail) => set((s) => (s.target?.seq === at ? { target: { ...s.target, detail } } : s)),
  clearNode: (nodeId) => set((s) => (s.target?.nodeId === nodeId ? gone : s)),
  reset: () => set(gone),
}))

const isCurrent = (target: ReworkDialogTarget): boolean => {
  const s = useReworkDialog.getState()
  return s.open && s.target?.seq === target.seq
}

function dispatch(target: ReworkDialogTarget, event: ReworkEvent): void {
  if (isCurrent(target)) useReworkDialog.setState((s) => ({ phase: reworkReducer(s.phase, event) }))
}

/** 成功只处理一次：回执和运行列表可能先后都报成功。 */
const settled = new WeakSet<SentRework>()

/** 开始成功之后：提示、清掉发出去的那份草稿、关对话框。对话框已经关掉时回执才到，也照做。 */
function succeed(target: ReworkDialogTarget, request: SentRework): void {
  if (settled.has(request)) return
  settled.add(request)
  toast.success(i18n.t('flows.started'))
  const { nodeId, todoId } = target
  const notes = useRunReworkNotes.getState()
  // 草稿和发出去的不一样：是后来另写的，留着
  if (notes.byKey[`${nodeId}:${todoId}`] === request.params.rework.note) notes.clear(nodeId, todoId)
  if (isCurrent(target)) useReworkDialog.getState().close()
}

/** 发出请求，按回执推进状态。只有节点明确拒绝时返回错误。 */
async function deliver(target: ReworkDialogTarget, request: SentRework, retry = false): Promise<RpcCallError | undefined> {
  target.onSending?.()
  try {
    await startFlow(target.nodeId, request.params)
  } catch (cause) {
    const message = reworkError(cause, i18n.t) ?? flowError(cause, i18n.t)
    // RPC 错误只说明这一次发送被拒绝；第一次的回执丢了时，仍不知道它成没成。
    if (cause instanceof RpcCallError && cause.kind === 'rpc') {
      target.onFailed?.()
      const head = cause.rpc?.data?.head
      const moved = cause.field === 'rework.sha' && cause.reason === 'moved'
        ? { reviewed: target.reviewedSha ?? request.params.rework.sha, head: head && isFullSha(head) ? head : undefined }
        : undefined
      if (isCurrent(target)) {
        dispatch(target, { type: 'refused', message, moved })
        if (moved) target.onReload()
      } else if (moved && retry) {
        toast.error(`${i18n.t('flows.rework.resendMoved')} ${i18n.t('flows.rework.earlierRequestUnknown')}`)
      } else toast.error(message)
      return cause
    }
    if (isCurrent(target)) dispatch(target, { type: 'lost', message })
    else if (!settled.has(request)) toast.info(i18n.t('flows.rework.unknownClosed'))
    return undefined
  }
  dispatch(target, { type: 'accepted' })
  succeed(target, request)
  return undefined
}

/** 第一次发出：每次都是新的 `run_id`。节点明确拒绝时抛出那个错误，表单自己写说明。 */
export async function submitRework(params: FlowStartParams & { rework: NonNullable<FlowStartParams['rework']> }, flowName: string): Promise<void> {
  const { target, phase, open } = useReworkDialog.getState()
  if (!open || !target || phase.kind !== 'editing') return
  const request: SentRework = { params: { ...params, run_id: uuid() }, flowName }
  dispatch(target, { type: 'send', request })
  const refused = await deliver(target, request)
  if (refused) throw refused
}

/** 结果不知道时，把发出过的那一份原样再发。 */
export async function resendRework(): Promise<void> {
  const { target, phase, open } = useReworkDialog.getState()
  if (!open || !target || phase.kind !== 'unknown' || phase.resending) return
  dispatch(target, { type: 'resend' })
  await deliver(target, phase.request, true)
}

/** 页面看到这一项有了打开时没有的运行。 */
export function reworkRunsSeen(ids: readonly string[]): void {
  const { target, phase, open } = useReworkDialog.getState()
  if (!open || !target) return
  const next = reworkReducer(phase, { type: 'runs', ids })
  if (next === phase) return
  useReworkDialog.setState({ phase: next })
  if (next.kind !== 'succeeded') return
  rememberLastFlow(target.nodeId, next.request.params)
  succeed(target, next.request)
}
