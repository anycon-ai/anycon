import type { ButtonHTMLAttributes, ReactNode, Ref } from 'react'
import { Loader2 } from 'lucide-react'
import { cn } from './cn'

export type ButtonVariant = 'primary' | 'secondary' | 'ghost' | 'danger' | 'outline' | 'outline-danger' | 'success'
export type ButtonSize = 'sm' | 'md' | 'lg' | 'icon' | 'icon-sm' | 'icon-bar'

// 禁用（`disabled`）和加载中（`aria-disabled`）是同一个外观。
// 实心的几种只靠底色看出是按钮；强制颜色模式（Windows 高对比度）会去掉底色，所以在那时补一圈系统色的边框
const solid = 'forced-colors:border forced-colors:border-[ButtonText]'
const variants: Record<ButtonVariant, string> = {
  primary: cn('bg-accent text-accent-fg hover:bg-accent-hover disabled:opacity-50 aria-disabled:opacity-50', solid),
  secondary: cn('bg-bg-muted text-fg hover:bg-border disabled:opacity-50 aria-disabled:opacity-50', solid),
  ghost: 'text-fg-muted hover:bg-bg-hover hover:text-fg disabled:opacity-40 aria-disabled:opacity-40',
  outline: 'border border-border-strong text-fg hover:bg-bg-hover disabled:opacity-50 aria-disabled:opacity-50',
  'outline-danger': 'border border-danger/50 text-danger hover:bg-danger-subtle disabled:opacity-50 aria-disabled:opacity-50',
  danger: cn('bg-danger text-danger-fg hover:opacity-90 disabled:opacity-50 aria-disabled:opacity-50', solid),
  success: cn('bg-success text-success-fg hover:opacity-90 disabled:opacity-50 aria-disabled:opacity-50', solid),
}
// 按下时的反馈：触屏上没有悬停态（Tailwind 的 hover: 只在能悬停的设备上生效），全局又关掉了点击高亮，
// 不加这一档的话按下去没有任何变化。只在可点的时候加（加载中、禁用时不给）
const pressed: Record<ButtonVariant, string> = {
  primary: 'active:bg-accent-hover',
  secondary: 'active:bg-border',
  ghost: 'active:bg-bg-muted active:text-fg',
  outline: 'active:bg-bg-muted',
  'outline-danger': 'active:bg-danger-subtle',
  danger: 'active:opacity-80',
  success: 'active:opacity-80',
}
// 高度随指针类型变（index.css 的 --control-h / --control-h-sm）：粗指针 36 / 32px，细指针 32 / 28px；lg 两边都是 44px。
// sm 的字在细指针下是 12px。非 icon 尺寸里跟在文字旁边的 size-4 图标随 --icon-inline 变（inline-icons），icon / icon-sm 里单独的图标保持 16px。
// icon-bar 是顶栏（PageHeader）里的图标按钮：粗指针同 icon（36px，手机顶栏不变），细指针同 icon-sm（28px，40px 的顶栏上下各留 6px）
const sizes: Record<ButtonSize, string> = {
  sm: 'h-control-sm px-3 text-control-sm gap-1.5 inline-icons',
  md: 'h-control px-4 text-sm gap-2 inline-icons',
  lg: 'h-11 px-5 text-base gap-2',
  icon: 'size-control justify-center',
  'icon-sm': 'h-7 w-7 justify-center',
  'icon-bar': 'size-control pointer-fine:size-7 justify-center',
}

const base = 'inline-flex shrink-0 select-none items-center rounded-md font-medium whitespace-nowrap transition-colors'

function classes(variant: ButtonVariant, size: ButtonSize, pressable: boolean): string {
  return cn(base, variants[variant], pressable && pressed[variant], sizes[size])
}

/** 按钮的外观，给长得像按钮的链接（`<Link className={buttonClass('primary')}>`）用，不用抄一遍 class。 */
export function buttonClass(variant: ButtonVariant = 'secondary', size: ButtonSize = 'md'): string {
  return classes(variant, size, true)
}

export interface ButtonProps extends ButtonHTMLAttributes<HTMLButtonElement> {
  variant?: ButtonVariant
  size?: ButtonSize
  /**
   * 加载中：显示转圈、不响应点击（也不提交表单），但不设 `disabled`——禁用的按钮会丢掉焦点，
   * 键盘用户按下去焦点就掉回 `<body>`。用 `aria-disabled` + `aria-busy` 告诉读屏。
   */
  loading?: boolean
  icon?: ReactNode
  ref?: Ref<HTMLButtonElement>
}

export function Button({ variant = 'secondary', size = 'md', loading, icon, className, children, disabled, type = 'button', ref, onClick, ...rest }: ButtonProps) {
  const busy = !!loading && !disabled
  return (
    <button
      ref={ref}
      type={type}
      disabled={disabled}
      aria-disabled={busy || undefined}
      aria-busy={loading || undefined}
      className={cn(classes(variant, size, !busy && !disabled), className)}
      onClick={(e) => {
        if (busy) {
          // 提交按钮：拦下默认动作，表单不会在加载中再提交一次（回车触发的隐式提交也走这里）
          e.preventDefault()
          return
        }
        onClick?.(e)
      }}
      {...rest}
    >
      {loading ? <Loader2 className="size-4 animate-spin" aria-hidden /> : icon}
      {children}
    </button>
  )
}
