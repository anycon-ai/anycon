// 清单项的常用动作（行上、详情里、长按菜单里、键盘、多选共用）。
import i18n from '@/i18n'
import { toast, TOAST_MS } from '@/stores/ui'
import { updateTodo } from './service'
import type { ViewTodo } from './types'
import type { TodoState } from '@/protocol'
import { cleanOneLine } from './validate'

/** 改状态；`undo` 时弹一条带「撤销」的提示（撤销 = 改回原来的状态，离线时也照常，走待发队列）。 */
export async function setTodoState(t: Pick<ViewTodo, 'node_id' | 'id' | 'state' | 'title'> & Partial<Pick<ViewTodo, 'repeat'>>, state: TodoState, opts: { undo?: boolean } = {}): Promise<void> {
  if (t.state === state) return
  const r = await updateTodo(t.node_id, t.id, { state })
  if (!r.ok) {
    toast.error(i18n.t('todos.errors.rejected'))
    return
  }
  if (opts.undo) {
    // 关掉周期项（模板）是停止重复，不是「完成」了一件事
    const key = t.repeat && (state === 'done' || state === 'dropped') ? 'todos.repeat.stopped' : state === 'done' ? 'todos.markedDone' : state === 'dropped' ? 'todos.markedDropped' : 'todos.moved'
    toast.info(i18n.t(key, { title: cleanOneLine(t.title, 60) }), { label: i18n.t('todos.undo'), run: () => void updateTodo(t.node_id, t.id, { state: t.state }) }, UNDO_MS)
  }
}

/**
 * 撤销提示留多久（毫秒，spec/web.md § 4.12）：和其他带动作的提示一样长。指针停在提示上、焦点在里面、页面不可见时不计时（`Toaster`），
 * 用键盘一路 Tab 过去的人也来得及点「撤销」。提示消失之后照样能在行菜单里改回去，撤销只是个捷径。
 */
export const UNDO_MS = TOAST_MS.action
