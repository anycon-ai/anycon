// 关闭 / 删除一项会连带取消它没结束的流程运行（取消了的运行不能恢复），动手前要问一声（spec/web.md § 4.12）。
// 这里只管「这一项有没有没结束的运行」和那一个确认框的状态；框本身是 `ui/RunStopDialog.tsx`，挂在应用根上，
// 不在组件里的代码（`actions.ts`、提示条上的按钮）也能问。
import { create } from 'zustand'
import { isActiveRun, supportsFlow, useFlowRuns } from '@/features/flows/service'
import { useNodes } from '@/stores/nodes'
import type { ViewTodo } from './types'

export type RunOwner = Pick<ViewTodo, 'node_id' | 'id'>

const runningIn = (runs: ReturnType<typeof useFlowRuns.getState>['nodes'][string] | undefined, id: string): boolean =>
  Object.values(runs ?? {}).some((run) => run.todo_id === id && isActiveRun(run))

/** 按运行列表判断，不看 `activity`（普通会话也会让一项「处理中」）。节点离线时列表可能是旧的。 */
export const hasActiveRun = (item: RunOwner): boolean => supportsFlow(item.node_id) && runningIn(useFlowRuns.getState().nodes[item.node_id], item.id)

/** 这一项没结束的那次运行（列表可能旧，多于一条时取最晚开始的）：问人的同时记下它，之后的请求只同意取消这一次。 */
export function activeRunId(item: RunOwner): string | undefined {
  if (!supportsFlow(item.node_id)) return undefined
  return Object.values(useFlowRuns.getState().nodes[item.node_id] ?? {})
    .filter((run) => run.todo_id === item.id && isActiveRun(run))
    .sort((a, b) => b.started_ms - a.started_ms)[0]?.id
}

export function useHasActiveRun(item: RunOwner | null): boolean {
  const supported = useNodes((s) => !!item && s.byId[item.node_id]?.info?.capabilities.flow === true)
  const running = useFlowRuns((s) => !!item && runningIn(s.nodes[item.node_id], item.id))
  return supported && running
}

export type RunStopRequest =
  | { kind: 'close'; title: string }
  | { kind: 'delete'; title: string }
  /** `count`：带着没结束的运行的项数；`others`：其余的项数。`refused`：节点拒绝之后才问的，其余的项已经改完了。 */
  | { kind: 'bulk'; count: number; others: number; refused?: boolean }
/** `others`：只处理没有运行的那些（只有 `bulk` 给这个选项）。 */
export type RunStopChoice = 'proceed' | 'others' | 'cancel'

interface RunStopState {
  open: boolean
  request: RunStopRequest | null
  /** 框关掉之后焦点放回哪里：问之前有焦点的元素；它不在了就找这一项的行。 */
  returnTo: { element: Element | null; itemId?: string }
}

export const useRunStop = create<RunStopState>()(() => ({ open: false, request: null, returnTo: { element: null } }))

let resolve: ((choice: RunStopChoice) => void) | null = null

export function answerRunStop(choice: RunStopChoice): void {
  const done = resolve
  resolve = null
  // `request` 留着：框收起来的过程里文字不变空
  useRunStop.setState({ open: false })
  done?.(choice)
}

/** 同时只有一个问题：新的问题进来时，上一个按「取消」算。 */
export function askRunStop(request: RunStopRequest, itemId?: string): Promise<RunStopChoice> {
  answerRunStop('cancel')
  return new Promise((done) => {
    resolve = done
    useRunStop.setState({ open: true, request, returnTo: { element: typeof document === 'undefined' ? null : document.activeElement, ...(itemId ? { itemId } : {}) } })
  })
}

let turn: Promise<unknown> = Promise.resolve()
let epoch = 0

/** 节点拒绝之后的问题：不是人刚点出来的，不顶掉正开着的框，排在它和之前的拒绝后面一个个问。 */
export function askRunStopInTurn(request: RunStopRequest, itemId?: string): Promise<RunStopChoice> {
  const asked = epoch
  const next = turn.then(async () => {
    while (useRunStop.getState().open && asked === epoch) {
      await new Promise<void>((closed) => {
        const stop = useRunStop.subscribe((s) => {
          if (!s.open) {
            stop()
            closed()
          }
        })
      })
    }
    return asked === epoch ? askRunStop(request, itemId) : 'cancel'
  })
  turn = next.catch(() => undefined)
  return next
}

/** 退出登录 / 清本地数据：没答的问题按「取消」算，不让带着项标题的框留在登录页上、确认后还往原来的节点写。 */
export function resetRunStop(): void {
  epoch++
  answerRunStop('cancel')
  useRunStop.setState({ request: null, returnTo: { element: null } })
}
