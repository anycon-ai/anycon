import type { ButtonHTMLAttributes, ReactNode, Ref } from 'react'
import { Loader2 } from 'lucide-react'
import { cn } from './cn'

export type ButtonVariant = 'primary' | 'secondary' | 'ghost' | 'danger' | 'outline' | 'outline-danger' | 'outline-success' | 'success'
export type ButtonSize = 'sm' | 'md' | 'lg' | 'icon' | 'icon-sm'

// 禁用（`disabled`）和加载中（`aria-disabled`）是同一个外观。
// 实心的几种只靠底色看出是按钮；强制颜色模式（Windows 高对比度）会去掉底色，所以在那时补一圈系统色的边框
const solid = 'forced-colors:border forced-colors:border-[ButtonText]'
const variants: Record<ButtonVariant, string> = {
  primary: cn('bg-accent text-accent-fg hover:bg-accent-hover disabled:opacity-50 aria-disabled:opacity-50', solid),
  secondary: cn('bg-bg-muted text-fg hover:bg-border disabled:opacity-50 aria-disabled:opacity-50', solid),
  ghost: 'text-fg-muted hover:bg-bg-hover hover:text-fg disabled:opacity-40 aria-disabled:opacity-40',
  outline: 'border border-border-strong text-fg hover:bg-bg-hover disabled:opacity-50 aria-disabled:opacity-50',
  'outline-danger': 'border border-danger/50 text-danger hover:bg-danger-subtle disabled:opacity-50 aria-disabled:opacity-50',
  'outline-success': 'border border-success/60 text-success hover:bg-success-subtle disabled:opacity-50 aria-disabled:opacity-50',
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
  'outline-success': 'active:bg-success-subtle',
  danger: 'active:opacity-80',
  success: 'active:opacity-80',
}
const sizes: Record<ButtonSize, string> = {
  sm: 'h-8 px-3 text-[0.8125rem] gap-1.5',
  md: 'h-9 px-4 text-sm gap-2',
  lg: 'h-11 px-5 text-base gap-2',
  icon: 'h-9 w-9 justify-center',
  'icon-sm': 'h-7 w-7 justify-center',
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
