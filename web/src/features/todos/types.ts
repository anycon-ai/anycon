import type { Todo, TodoRepeat, TodoRunCondition, TodoState } from '@/protocol'

/** 这一步界面上有的四个状态（`waiting` / `review` 由别的客户端写，归在「处理中」里显示，spec/web.md § 4.12）。 */
export const UI_STATES = ['open', 'working', 'done', 'dropped'] as const satisfies readonly TodoState[]
export const isClosed = (s: TodoState): boolean => s === 'done' || s === 'dropped'

/** `todo.update` 里用户改了的字段（只带改了的）。 */
export interface UpdateFields {
  title?: string
  body?: string
  project?: string | null
  due_ms?: number | null
  state?: TodoState
  handler?: 'me' | 'twin'
  reviewed?: boolean
  /** 周期规则（只由人设置）；清掉用 `clear: ['repeat']`。 */
  repeat?: TodoRepeat
  clear?: Array<'project' | 'due_ms' | 'repeat'>
}

/** 离线期间留在本地的一条改动（spec/web.md § 4.12、daemon.md § 21.6）。 */
export type OutboxOp =
  | { kind: 'add'; params: { title: string; body: string; handler?: 'me' | 'twin'; project?: string | null; due_ms?: number | null; repeat?: TodoRepeat | null } }
  /**
   * `if_active_run`：关闭 / 删除时对没结束的流程运行的条件（daemon.md § 30.11），入队时定下：`{}` 没问过人，`{ run_id }` 人同意取消这一次。
   * 发出时节点没有 `todo_run_guard` 就不带。旧版本存下的记录没有这个字段，照原样无条件发。
   */
  | { kind: 'update'; fields: UpdateFields; if_active_run?: TodoRunCondition }
  | { kind: 'delete'; if_active_run?: TodoRunCondition }

export interface OutboxError {
  code: string
  field?: string
  reason?: string
  /** `reason = run_active`：节点说的那次没结束的运行。 */
  run_id?: string
}

export interface OutboxRecord {
  /** 入队顺序（IndexedDB 自增）：重放按它的顺序。 */
  seq?: number
  node_id: string
  /** 项的 id（客户端生成）。 */
  id: string
  op: OutboxOp
  created_at: number
  /** 入队时节点连不上：重放完之后要重新列一次（在线时的改动靠返回的 `Todo` 和 `todo.changed`，不用整份重列）。 */
  queued_offline?: boolean
  /** `pending` 等着重放；`failed` 被拒或反复发不出去（带 `error`），项留在界面上标成失败，用户选重试或丢弃，这一项后面的改动等着。 */
  state: 'pending' | 'failed'
  error?: OutboxError
  /** 链路错误（超时、没送达）连续失败的次数，持久化：到 `MAX_LINK_FAILURES` 就标成失败。 */
  attempts?: number
  /** 这条记录在飞的时候连接被掐断（`closed`）的次数，持久化：到 `MAX_DROPS` 次就标成失败（毒记录：发它就让对端崩 / 断线）。 */
  drops?: number
  /** 正在被某个实例发送：认领的时间和实例 id。没有 Web Locks 时靠它防止两个标签页同时发（租约，见 `service.ts`）。 */
  claimed_at?: number
  claimed_by?: string
  /**
   * 只在删除记录上：为了让删除发得出去而从队列里拿掉的改动（这一项的失败记录和排在它后面的）。
   * 删除没成（节点拒绝、被人丢弃）时放回原来的位置；删除成了就随这条记录一起没了。
   */
  dropped?: OutboxRecord[]
}

/** 界面上用的一项：daemon 的 `Todo` 叠上本地还没同步的改动。 */
export interface ViewTodo extends Todo {
  node_id: string
  /** 有没同步的改动（离线期间做的，或正在发）。 */
  unsynced: boolean
  /** 有被 daemon 拒绝的改动，等用户处理。 */
  failed?: OutboxError
}
