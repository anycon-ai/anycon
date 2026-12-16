import { useId, useLayoutEffect, useRef, useState, type ReactNode } from 'react'
import { ChevronDown, ChevronUp } from 'lucide-react'
import { useTranslation } from 'react-i18next'
import { cn } from './cn'

/** 内容高过 `FOLD_FROM_REM` 才折起，折起后高 `CLAMP_REM`（默认字号下约 400px）。只高出一点的不折：藏几行再让人点开不划算。 */
const CLAMP_REM = 25
const FOLD_FROM_REM = 30

/**
 * 很长的内容先只显示开头一段（底部渐隐），下面一行「展开全部」；不够长时原样显示、没有按钮。
 *
 * 折起只是限高 + `overflow: hidden`，内容仍在 DOM 和无障碍树里，读屏照常读全文。被遮住的部分被滚到时
 * （键盘焦点进到正文后面的链接、页内查找命中下面的字）这个容器会被浏览器悄悄滚动，所以一有滚动就展开，
 * 再把焦点所在的元素滚进视野。
 *
 * 边框、内边距由调用方放在外层 / `contentClassName` 上；这里不设 `overflow` 以外的裁剪，按钮的焦点环不会被切掉。
 */
export function ClampedBlock({ children, contentClassName, testId }: { children: ReactNode; contentClassName?: string; testId?: string }) {
  const { t } = useTranslation()
  const id = useId()
  const clipRef = useRef<HTMLDivElement>(null)
  const innerRef = useRef<HTMLDivElement>(null)
  const buttonRef = useRef<HTMLButtonElement>(null)
  const [tall, setTall] = useState(false)
  const [open, setOpen] = useState(false)
  const folded = tall && !open

  // 量的是内层的自然高度（外层限高不影响它）；图片加载、换字号、窄屏换行都会变，所以一直观察
  useLayoutEffect(() => {
    const inner = innerRef.current
    if (!inner) return
    const measure = (): void => {
      const rem = parseFloat(getComputedStyle(document.documentElement).fontSize) || 16
      setTall(inner.offsetHeight > FOLD_FROM_REM * rem)
    }
    measure()
    if (typeof ResizeObserver === 'undefined') return
    const ro = new ResizeObserver(measure)
    ro.observe(inner)
    return () => ro.disconnect()
  }, [])

  // 因为焦点进到被遮住的部分而展开时：展开后它的位置变了，再滚进视野
  useLayoutEffect(() => {
    if (!open) return
    const active = document.activeElement
    if (active instanceof HTMLElement && clipRef.current?.contains(active)) active.scrollIntoView({ block: 'nearest' })
  }, [open])

  const toggle = (): void => {
    const next = !open
    setOpen(next)
    // 收起后按钮跳回上面，可能已在视野外：把它带回来，接着往下读
    if (!next) requestAnimationFrame(() => buttonRef.current?.scrollIntoView({ block: 'nearest' }))
  }

  return (
    <>
      <div
        id={id}
        ref={clipRef}
        data-testid={testId}
        data-folded={folded || undefined}
        className={cn(contentClassName, folded && 'overflow-hidden [mask-image:linear-gradient(to_bottom,#000_calc(100%_-_4rem),transparent)]')}
        style={folded ? { maxHeight: `${CLAMP_REM}rem` } : undefined}
        onScroll={folded ? () => setOpen(true) : undefined}
      >
        <div ref={innerRef}>{children}</div>
      </div>
      {tall ? (
        <button
          ref={buttonRef}
          type="button"
          aria-expanded={open}
          aria-controls={id}
          onClick={toggle}
          data-testid={testId ? `${testId}-toggle` : undefined}
          className="flex min-h-control w-full items-center justify-center gap-1 rounded-b-[inherit] border-t border-border px-3 text-sm text-accent-text hover:bg-bg-hover focus-visible:-outline-offset-2 max-md:min-h-11"
        >
          {open ? <ChevronUp className="size-4" aria-hidden /> : <ChevronDown className="size-4" aria-hidden />}
          {open ? t('common.showLess') : t('common.showAll')}
        </button>
      ) : null}
    </>
  )
}
