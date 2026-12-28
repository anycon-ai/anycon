import { useEffect } from 'react'
import { useTranslation } from 'react-i18next'
import { Button } from '@/ui/Button'
import { Dialog } from '@/ui/Overlay'
import { answerRunStop, useRunStop } from '../runStop'

const DIALOG = 'todo-run-stop-dialog'

function restoreFocus(): void {
  const { element, itemId } = useRunStop.getState().returnTo
  if (element instanceof HTMLElement && element !== document.body && element.isConnected) element.focus()
  else if (itemId) {
    // 从菜单、下拉里点过来的，原来那个元素这时已经不在了：退回这一项的行
    const id = CSS.escape(itemId)
    const fallback = document.querySelector<HTMLElement>(`[data-id="${id}"] [data-todo-focus]`) ?? document.querySelector<HTMLElement>(`[data-id="${id}"] [data-testid="todo-state"]`)
    fallback?.focus()
  }
  // 没有可放回的地方：不把焦点留在正在收起的框里
  const active = document.activeElement
  if (active instanceof HTMLElement && active.closest(`[data-testid="${DIALOG}"]`)) active.blur()
}

/** 「这一项的流程还没跑完」确认框，全应用一个。保留原样的按钮排在最前面，打开时焦点在它上面。 */
export function RunStopDialog() {
  const { t } = useTranslation()
  const open = useRunStop((s) => s.open)
  const request = useRunStop((s) => s.request)
  // 一答就把焦点放回去，不等框收起来（退场动画期间焦点还在框里的按钮上）：之后那一行消失时，
  // 页面看到的焦点和没弹过框时一样，「待处理」页据此把焦点落到下一条（spec/web.md § 4.11）。
  useEffect(() => {
    if (!open && useRunStop.getState().request) restoreFocus()
  }, [open])
  if (!request) return null
  const title = t(request.kind === 'delete' ? 'todos.runStop.deleteTitle' : request.kind === 'bulk' ? 'todos.runStop.bulkTitle' : 'todos.runStop.closeTitle')
  const body =
    request.kind === 'bulk'
      ? t('todos.runStop.bulkBody', { count: request.count })
      : t(request.kind === 'delete' ? 'todos.runStop.deleteBody' : 'todos.runStop.closeBody', { title: request.title })

  return (
    <Dialog open={open} onOpenChange={(o) => !o && answerRunStop('cancel')} title={title} description={body} closeLabel={t('common.close')} testId={DIALOG} onCloseAutoFocus={(e) => e.preventDefault()}>
      <div className="flex flex-wrap justify-end gap-2">
        <Button onClick={() => answerRunStop('cancel')} data-testid="todo-run-stop-keep">
          {t(request.kind === 'bulk' ? (request.refused ? 'todos.runStop.keepThem' : 'todos.runStop.cancelAll') : request.kind === 'delete' ? 'common.cancel' : 'todos.runStop.keep')}
        </Button>
        {request.kind === 'bulk' && request.others > 0 ? (
          <Button onClick={() => answerRunStop('others')} data-testid="todo-run-stop-others">
            {t('todos.runStop.others')}
          </Button>
        ) : null}
        <Button variant="danger" onClick={() => answerRunStop('proceed')} data-testid="todo-run-stop-confirm">
          {t(request.kind === 'delete' ? 'todos.runStop.confirmDelete' : request.kind === 'bulk' ? 'todos.runStop.confirmBulk' : 'todos.runStop.confirmClose')}
        </Button>
      </div>
    </Dialog>
  )
}
