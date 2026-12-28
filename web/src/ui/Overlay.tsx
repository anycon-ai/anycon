import type { ReactNode } from 'react'
import { Dialog as RDialog, VisuallyHidden } from 'radix-ui'
import { X } from 'lucide-react'
import { isImeKey } from '@/lib/ime'
import { cn } from './cn'

interface Common {
  open: boolean
  onOpenChange: (open: boolean) => void
  title: string
  description?: string
  children: ReactNode
  /** 隐藏可见标题（仍保留给读屏）。 */
  hideTitle?: boolean
  closeLabel?: string
  testId?: string
  /** 对话框宽度：`md`（默认，28rem）或 `lg`（36rem，放目录选择器这类内容）。 */
  size?: 'md' | 'lg'
  /** 竖直位置：`center`（默认）居中；`top` 贴近顶部，内容高度变化（搜索结果陆续出现）时输入框不会跟着挪、手机软键盘也盖不住它。 */
  placement?: 'center' | 'top'
}

const overlay = 'anim-overlay fixed inset-0 z-40 bg-black/40 backdrop-blur-[1px]'

/** 右上角的关闭按钮：看得见的是 28px；粗指针（触屏）上用 `::after` 把点击区扩到 44px，外观不变。 */
const closeButton = 'absolute z-10 rounded-md p-1.5 text-fg-subtle hover:bg-bg-hover hover:text-fg pointer-coarse:after:absolute pointer-coarse:after:-inset-2'
/**
 * 贴着屏幕右边的弹层（右侧抽屉、底部弹层）里关闭按钮的位置：横屏 iPhone 的刘海在右边时往里让。
 * 绝对定位从内边距的外沿量起，弹层自己的 `pr-safe` 挪不动它，所以单独算
 */
const closeAtScreenRight = 'top-2 right-[max(--spacing(2),env(safe-area-inset-right,0px))]'

/** 输入法正在组字时按 Esc 是取消组字，不是关掉弹层（判断见 `lib/ime`：Safari 上要靠 keyCode 229）。 */
function keepOpenWhileComposing(e: KeyboardEvent): void {
  if (isImeKey(e)) e.preventDefault()
}

/**
 * 居中对话框。`bare`：不要内边距、可见标题和右上角的关闭按钮，内容自己排（命令面板把关闭按钮放进输入行，用 `DialogClose`）；
 * 标题仍然给读屏。
 */
export function Dialog({ open, onOpenChange, title, description, children, hideTitle, closeLabel = 'Close', testId, size = 'md', placement = 'center', className, bare, onCloseAutoFocus }: Common & { className?: string; bare?: boolean; /** 关掉时的焦点归还：调用方自己放焦点时 `preventDefault()`。 */ onCloseAutoFocus?: (e: Event) => void }) {
  return (
    <RDialog.Root open={open} onOpenChange={onOpenChange}>
      <RDialog.Portal>
        <RDialog.Overlay className={overlay} />
        <RDialog.Content
          data-testid={testId}
          {...(description ? {} : { 'aria-describedby': undefined })}
          onEscapeKeyDown={keepOpenWhileComposing}
          onCloseAutoFocus={onCloseAutoFocus}
          className={cn(
            'anim-dialog fixed left-1/2 z-50 w-[calc(100vw-2rem)] -translate-x-1/2 overflow-y-auto rounded-lg border border-border bg-surface shadow-pop focus:outline-none',
            !bare && 'p-5',
            placement === 'top' ? 'top-[max(1rem,8dvh)] max-h-[calc(100dvh-6rem)]' : 'top-1/2 max-h-[85dvh] -translate-y-1/2',
            size === 'lg' ? 'max-w-xl' : 'max-w-md',
            className,
          )}
        >
          {hideTitle || bare ? (
            <VisuallyHidden.Root>
              <RDialog.Title>{title}</RDialog.Title>
            </VisuallyHidden.Root>
          ) : (
            <RDialog.Title className="pr-8 text-base font-semibold">{title}</RDialog.Title>
          )}
          {description ? <RDialog.Description className="mt-1 text-sm text-fg-muted">{description}</RDialog.Description> : null}
          {bare ? (
            children
          ) : (
            <>
              <div className="mt-4">{children}</div>
              <RDialog.Close aria-label={closeLabel} className={cn(closeButton, 'right-3 top-3')}>
                <X className="size-4" aria-hidden />
              </RDialog.Close>
            </>
          )}
        </RDialog.Content>
      </RDialog.Portal>
    </RDialog.Root>
  )
}

/** `bare` 对话框、`ownClose` 抽屉里自己摆的关闭按钮：外观和点击区同右上角那个（28px，粗指针上 44px），不绝对定位。 */
export function DialogClose({ label, className }: { label: string; className?: string }) {
  return (
    <RDialog.Close aria-label={label} className={cn(closeButton, 'relative shrink-0', className)}>
      <X className="size-4" aria-hidden />
    </RDialog.Close>
  )
}

/**
 * 从侧边滑出的抽屉（左栏 / 右栏）。它渲染在 portal 里、不在外壳里面，外壳让出的左右安全区管不到它：
 * 贴着屏幕的那一边自己让出安全区（横屏 iPhone 的刘海），另一边不贴屏幕边、不用让。
 */
/**
 * `width`：默认 22rem；「待处理」页在平板上从右边滑出的详情更宽。
 * `ownClose`：不画右上角的关闭按钮，内容自己在第一排摆一个 `DialogClose`（手机的左栏：关闭按钮不单独占一排）。
 */
export function Drawer({ side, open, onOpenChange, title, children, closeLabel = 'Close', className, width = 'w-[min(22rem,88vw)]', ownClose, onCloseAutoFocus }: Omit<Common, 'description' | 'hideTitle' | 'size'> & { side: 'left' | 'right'; className?: string; width?: string; ownClose?: boolean; /** 关掉时的焦点归还：调用方自己放焦点时 `preventDefault()`。 */ onCloseAutoFocus?: (e: Event) => void }) {
  return (
    <RDialog.Root open={open} onOpenChange={onOpenChange}>
      <RDialog.Portal>
        <RDialog.Overlay className={overlay} />
        <RDialog.Content
          aria-describedby={undefined}
          onCloseAutoFocus={onCloseAutoFocus}
          onEscapeKeyDown={keepOpenWhileComposing}
          className={cn(
            'anim-drawer fixed inset-y-0 z-50 flex flex-col bg-bg shadow-pop focus:outline-none',
            width,
            side === 'left' ? 'anim-drawer-left left-0 border-r border-border pl-safe' : 'anim-drawer-right right-0 border-l border-border pr-safe',
            className,
          )}
        >
          <VisuallyHidden.Root>
            <RDialog.Title>{title}</RDialog.Title>
          </VisuallyHidden.Root>
          {ownClose ? null : (
            <RDialog.Close aria-label={closeLabel} className={cn(closeButton, side === 'left' ? 'right-2 top-2' : closeAtScreenRight)}>
              <X className="size-4" aria-hidden />
            </RDialog.Close>
          )}
          {children}
        </RDialog.Content>
      </RDialog.Portal>
    </RDialog.Root>
  )
}

/**
 * 底部弹层（手机上的选项面板、操作菜单）。关闭按钮和对话框一样一直看得见：键盘走到它时焦点不会落在看不见的地方。
 * 左右和底边都取 `p-4` 和安全区的较大值（横屏的刘海、Home 条）：它在 portal 里，外壳让出的安全区管不到它。
 */
export function Sheet({ open, onOpenChange, title, children, closeLabel = 'Close', testId, onCloseAutoFocus }: Omit<Common, 'description' | 'hideTitle' | 'size'> & { onCloseAutoFocus?: (e: Event) => void }) {
  return (
    <RDialog.Root open={open} onOpenChange={onOpenChange}>
      <RDialog.Portal>
        <RDialog.Overlay className={overlay} />
        <RDialog.Content
          data-testid={testId}
          aria-describedby={undefined}
          onEscapeKeyDown={keepOpenWhileComposing}
          onCloseAutoFocus={onCloseAutoFocus}
          className="anim-sheet fixed inset-x-0 bottom-0 z-50 max-h-[85dvh] overflow-y-auto rounded-t-xl border-t border-border bg-surface p-4 pr-safe-4 pb-safe-4 pl-safe-4 shadow-pop focus:outline-none"
        >
          <div className="mx-auto mb-3 h-1 w-10 rounded-full bg-border-strong" aria-hidden />
          <RDialog.Title className="mb-3 pr-10 text-sm font-semibold text-fg-muted">{title}</RDialog.Title>
          {children}
          <RDialog.Close aria-label={closeLabel} className={cn(closeButton, closeAtScreenRight)}>
            <X className="size-4" aria-hidden />
          </RDialog.Close>
        </RDialog.Content>
      </RDialog.Portal>
    </RDialog.Root>
  )
}
