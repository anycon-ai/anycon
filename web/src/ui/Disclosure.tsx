// 可折叠的一段：标题行是一个按钮，点开 / 收起下面的内容。取代原生 `<details>` 和各处手写的展开按钮：
// `<summary>` 的标记各浏览器不一样，也画不成设计系统的箭头、行高和焦点环。
// 行为就是一个 `<button aria-expanded aria-controls>` 加它控制的内容（原生按钮，Enter / 空格就能切换），用不着 Radix：
// Radix Collapsible 收起时不渲染内容，`keepMounted` 做不到。
// 箭头在标题前，收起朝右、展开朝下，转动有过渡；减少动态时 index.css 的全局规则去掉旋转过渡，直接到终态。
import { useId, useState, type ReactNode } from 'react'
import { ChevronRight } from 'lucide-react'
import { cn } from './cn'

export interface DisclosureProps {
  title: ReactNode
  children?: ReactNode
  open?: boolean
  defaultOpen?: boolean
  onOpenChange?: (open: boolean) => void
  /** 没有可展开的内容：按钮不可点，箭头隐藏但留着位置，内容来了标题不跳 */
  disabled?: boolean
  /** 标题行同时是这一段的标题（例如列表里的分组）：按钮包在这一级标题里 */
  heading?: 'h2' | 'h3' | 'h4'
  /** 收起时内容不卸载、只隐藏：里面有还没提交的输入（筛选表单）时用，收起再展开不丢。默认收起就卸载 */
  keepMounted?: boolean
  className?: string
  triggerClassName?: string
  contentClassName?: string
  'data-testid'?: string
}

/**
 * 标题 `fg-muted`，指针移上去变 `fg`；整行可点，至少 36px 高（粗指针 44px）。字号跟随外层，箭头按字号缩放。
 * `data-testid` 在按钮上；按钮和内容都标 `data-state`（open / closed）。
 */
export function Disclosure({ title, children, open: openProp, defaultOpen = false, onOpenChange, disabled, heading: Heading, keepMounted, className, triggerClassName, contentClassName, 'data-testid': testId }: DisclosureProps) {
  const contentId = useId()
  const [openState, setOpenState] = useState(defaultOpen)
  const open = openProp ?? openState
  const state = open ? 'open' : 'closed'
  const toggle = (): void => {
    if (openProp === undefined) setOpenState(!open)
    onOpenChange?.(!open)
  }
  const trigger = (
    <button
      type="button"
      aria-expanded={open}
      aria-controls={contentId}
      data-state={state}
      disabled={disabled}
      onClick={toggle}
      className={cn(
        'group/disclosure flex min-h-9 w-full min-w-0 items-center gap-1.5 rounded-md text-left text-fg-muted enabled:hover:text-fg disabled:cursor-default pointer-coarse:min-h-11',
        triggerClassName,
      )}
      data-testid={testId}
    >
      <ChevronRight aria-hidden className="size-[1.15em] shrink-0 transition-transform group-disabled/disclosure:invisible group-data-[state=open]/disclosure:rotate-90" />
      {title}
    </button>
  )
  return (
    <div className={cn('min-w-0', className)}>
      {Heading ? <Heading>{trigger}</Heading> : trigger}
      {open || keepMounted ? (
        <div id={contentId} data-state={state} hidden={!open} className={cn('min-w-0', contentClassName)}>
          {children}
        </div>
      ) : null}
    </div>
  )
}
