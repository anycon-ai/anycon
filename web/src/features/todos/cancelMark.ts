// 一次运行刚被取消：节点接着发的那条 `todo.changed` 可能把这一项退回更早那次还没验收的交付（`activity` 变成 `review`）。
// 那不是「做完了」，不弹提示。节点先发 `flow.run_changed` 再发 `todo.changed`，所以记下的标记由下一条 `todo.changed` 用掉。
/**
 * 节点在同一把锁里挨着发 `flow.run_changed` 和 `todo.changed`，2 秒够了。取消没改变 `activity` 时不发 `todo.changed`：
 * 标记过了这么久就作废，不吞掉这一项别的会话随后做完时的提示。
 */
const TTL_MS = 2_000
const marks = new Map<string, number>()

export const noteRunCancelled = (nodeId: string, todoId: string): void => void marks.set(`${nodeId}:${todoId}`, Date.now())

export function takeRunCancelled(nodeId: string, todoId: string): boolean {
  const key = `${nodeId}:${todoId}`
  const at = marks.get(key)
  marks.delete(key)
  return at !== undefined && Date.now() - at < TTL_MS
}
