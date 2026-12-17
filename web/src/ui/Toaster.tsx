import { useEffect, useLayoutEffect, useRef, useState, type FocusEvent } from 'react'
import { X } from 'lucide-react'
import { useTranslation } from 'react-i18next'
import { useUi, type Toast } from '@/stores/ui'
import { cn } from './cn'

type AriaNotifyDocument = Document & { ariaNotify?: (announcement: string, options?: { priority?: 'normal' | 'high' }) => void }

/** 焦点在一条提示条上、而它要消失了：记下它在旧列表里的位置，提交之后把焦点放到相邻的一条（或焦点进来之前的地方）。 */
interface FocusHandoff {
  prevIds: number[]
  removedId: number
}

/**
 * 提示条（spec/web.md § 10）：固定在页面顶部、带名字的区域（`region`「通知」），每条有关闭按钮。
 * - 计时：指针停在提示条上、焦点在里面、页面不可见时暂停（`setToastsPaused`），之后从剩余时间接着算。
 * - 播报：只读提示的文字，带动作的后面加一句「有可用的操作」，不读按钮名。支持 `document.ariaNotify` 时用它，
 *   否则用常驻的隐藏播报区（错误 `assertive`，其余 `polite`）。可见的提示条本身不是播报区，避免嵌套的播报区重复读。
 * - 焦点：提示条出现时不抢焦点。焦点所在的那条被关掉（点关闭、点动作、被挤掉）时，焦点移到相邻一条的关闭按钮；
 *   没有剩下的就回到焦点进入提示区之前的元素。
 */
export function Toaster() {
  const { t } = useTranslation()
  const toasts = useUi((s) => s.toasts)
  const dismiss = useUi((s) => s.dismiss)
  const listRef = useRef<HTMLOListElement>(null)
  const returnFocus = useRef<HTMLElement | null>(null)
  const handoff = useRef<FocusHandoff | null>(null)
  // 指针停在哪一条上：那一条被关掉时收不到 pointerleave，所以按 id 记，它不在了就当作没停在上面
  const [hoveredId, setHoveredId] = useState<number | null>(null)
  const [focused, setFocused] = useState(false)
  const [hidden, setHidden] = useState(() => typeof document !== 'undefined' && document.visibilityState === 'hidden')
  const canNotify = typeof document !== 'undefined' && typeof (document as AriaNotifyDocument).ariaNotify === 'function'

  // 退场：store 里拿掉的提示先留在原位淡出（data-state="closed"），animationend 后再从 DOM 拿掉。
  // 留着的这条 inert：点不到、Tab 不到、读屏看不到；没有动画（比如测试环境）时立刻拿掉。id 递增、列表按 id 排，合并后顺序不变
  const [prevToasts, setPrevToasts] = useState(toasts)
  const [leaving, setLeaving] = useState<Toast[]>([])
  if (prevToasts !== toasts) {
    setPrevToasts(toasts)
    const gone = prevToasts.filter((x) => !toasts.some((y) => y.id === x.id))
    if (gone.length > 0) setLeaving((l) => [...l, ...gone])
  }
  const shown = [...toasts.map((x) => ({ toast: x, closed: false })), ...leaving.map((x) => ({ toast: x, closed: true }))].sort((a, b) => a.toast.id - b.toast.id)
  const finishLeave = (id: number): void => setLeaving((l) => l.filter((x) => x.id !== id))
  useLayoutEffect(() => {
    const list = listRef.current
    const still = (x: Toast): boolean => {
      const el = list?.querySelector<HTMLElement>(`[data-toast-id="${x.id}"]`)
      const name = el ? getComputedStyle(el).animationName : ''
      return name !== '' && name !== 'none'
    }
    if (!leaving.every(still)) setLeaving((l) => l.filter(still))
  }, [leaving])

  useEffect(() => {
    const onVisibility = (): void => setHidden(document.visibilityState === 'hidden')
    document.addEventListener('visibilitychange', onVisibility)
    return () => document.removeEventListener('visibilitychange', onVisibility)
  }, [])

  const hovered = hoveredId !== null && toasts.some((x) => x.id === hoveredId)
  const paused = hovered || focused || hidden
  useEffect(() => {
    useUi.getState().setToastsPaused(paused)
  }, [paused])
  useEffect(() => () => useUi.getState().setToastsPaused(false), [])

  // store 一变（DOM 还是旧的）就看焦点在不在要消失的那条上；渲染提交之后再放焦点
  useEffect(
    () =>
      useUi.subscribe((s, prev) => {
        if (s.toasts === prev.toasts) return
        const list = listRef.current
        const active = document.activeElement
        if (!list || !active || !list.contains(active)) return
        const id = Number(active.closest<HTMLElement>('[data-toast-id]')?.dataset.toastId)
        if (s.toasts.some((x) => x.id === id)) return
        handoff.current = { prevIds: prev.toasts.map((x) => x.id), removedId: id }
      }),
    [],
  )
  useLayoutEffect(() => {
    const h = handoff.current
    handoff.current = null
    const list = listRef.current
    if (!h || !list) return
    // 动作自己把焦点放到了别处（打开了页面、对话框）：不抢回来
    const active = document.activeElement
    if (active && active !== document.body && !list.contains(active)) return
    const alive = new Set(toasts.map((x) => x.id))
    const at = h.prevIds.indexOf(h.removedId)
    const next = h.prevIds.slice(at + 1).find((id) => alive.has(id)) ?? h.prevIds.slice(0, Math.max(0, at)).reverse().find((id) => alive.has(id))
    const target = next !== undefined ? list.querySelector<HTMLElement>(`[data-toast-id="${next}"] [data-toast-close]`) : null
    if (target) target.focus()
    else if (returnFocus.current?.isConnected) returnFocus.current.focus()
    if (!list.contains(document.activeElement)) setFocused(false)
  }, [toasts])

  // 新出现的提示：支持 ariaNotify 时交给它播报（只播一次）
  const announced = useRef(new Set<number>())
  useEffect(() => {
    const doc = document as AriaNotifyDocument
    const alive = new Set(toasts.map((x) => x.id))
    for (const id of announced.current) if (!alive.has(id)) announced.current.delete(id)
    for (const x of toasts) {
      if (announced.current.has(x.id)) continue
      announced.current.add(x.id)
      if (canNotify) doc.ariaNotify?.(announcement(x, t('toast.actionsAvailable')), { priority: x.kind === 'error' ? 'high' : 'normal' })
    }
  }, [toasts, canNotify, t])

  const onFocus = (e: FocusEvent<HTMLOListElement>): void => {
    // 从外面进来时记下来处；没有来处（焦点原本在 body 上，或者是这里把焦点从关掉的那条挪过来）时保留之前记的
    const from = e.relatedTarget
    if (from instanceof HTMLElement && !e.currentTarget.contains(from)) returnFocus.current = from
    setFocused(true)
  }
  const onBlur = (e: FocusEvent<HTMLOListElement>): void => {
    const to = e.relatedTarget
    if (to instanceof Node && e.currentTarget.contains(to)) return
    setFocused(false)
  }

  const live = (urgent: boolean) =>
    canNotify
      ? null
      : toasts
          .filter((x) => (x.kind === 'error') === urgent)
          .map((x) => (
            // 每条一个新节点：同样的文字再来一次也会被读
            <p key={x.id}>{announcement(x, t('toast.actionsAvailable'))}</p>
          ))

  return (
    <>
      <section aria-label={t('toast.region')} className="pointer-events-none fixed inset-x-0 top-0 z-[60] p-3 pt-[max(0.75rem,env(safe-area-inset-top))]" data-testid="toaster">
        <ol ref={listRef} className="flex flex-col items-center gap-2" onFocus={onFocus} onBlur={onBlur}>
          {shown.map(({ toast: x, closed }) => {
            const textId = `toast-${x.id}-text`
            return (
              <li
                key={x.id}
                data-toast-id={x.id}
                data-kind={x.kind}
                data-state={closed ? 'closed' : 'open'}
                inert={closed}
                onAnimationEnd={(e) => {
                  if (closed && e.target === e.currentTarget) finishLeave(x.id)
                }}
                onPointerEnter={() => setHoveredId(x.id)}
                onPointerLeave={() => setHoveredId((h) => (h === x.id ? null : h))}
                className={cn(
                  'anim-toast flex data-[state=open]:pointer-events-auto max-w-md items-start gap-2 rounded-lg border px-3 py-2 text-sm shadow-pop',
                  x.kind === 'error' ? 'border-danger/50 bg-danger-subtle text-danger' : x.kind === 'success' ? 'border-success/50 bg-success-subtle text-success' : 'border-border bg-surface text-fg',
                )}
              >
                <span id={textId} className="min-w-0 flex-1 break-words">
                  {x.text}
                </span>
                {x.action ? (
                  <button
                    type="button"
                    aria-describedby={textId}
                    className="shrink-0 rounded px-1.5 py-0.5 text-xs font-medium underline underline-offset-2 hover:bg-bg-hover"
                    onClick={() => {
                      dismiss(x.id)
                      x.action?.run()
                    }}
                  >
                    {x.action.label}
                  </button>
                ) : null}
                <button type="button" data-toast-close aria-label={t('common.dismiss')} aria-describedby={textId} onClick={() => dismiss(x.id)} className="rounded p-0.5 opacity-60 hover:opacity-100">
                  <X className="size-3.5" aria-hidden />
                </button>
              </li>
            )
          })}
        </ol>
      </section>
      {/* 播报区常驻（内容变化才会被读）；只放文字，不放按钮 */}
      <div className="sr-only" aria-live="polite" data-testid="toast-live">
        {live(false)}
      </div>
      <div className="sr-only" aria-live="assertive" data-testid="toast-live-urgent">
        {live(true)}
      </div>
    </>
  )
}

/** 读出来的话：提示的文字；带动作的加一句「有可用的操作」（按钮名不读）。 */
function announcement(x: Toast, actions: string): string {
  return x.action ? `${x.text} ${actions}` : x.text
}
