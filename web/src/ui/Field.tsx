import { createContext, useContext, useId, type InputHTMLAttributes, type ReactNode, type Ref, type SelectHTMLAttributes, type TextareaHTMLAttributes } from 'react'
import { cn } from './cn'

/**
 * 焦点指示用全局的 `:focus-visible` 描边（2px `accent`，index.css），只是整个收进控件里面（偏移 -2px，压在边框上）：
 * 放进 `overflow-hidden` / 滚动容器里也不会被裁掉，强制颜色模式下描边照样画出来。
 */
const base = 'rounded-md border border-border-strong bg-bg px-3 text-fg placeholder:text-fg-subtle focus-visible:-outline-offset-2 disabled:opacity-60'

/**
 * 缺省占满一行；调用方的 `className` 里给了宽度（`w-44`、`w-auto`……）就不再带 `w-full`。
 * `cn` 不合并冲突的类，而 Tailwind 生成的 CSS 里 `w-full` 排在其他 `w-*` 后面：两个都在时调用方给的宽度永远不生效。
 */
function widthOf(className: string | undefined): string | undefined {
  return className && /(^|\s)w-/.test(className) ? undefined : 'w-full'
}

/** 字号类：`text-xs` … `text-9xl`，以及数值写法 `text-[0.8125rem]`（`text-[#fff]` 这类颜色不算）。 */
const FONT_SIZE = /(^|\s)text-(xs|sm|base|lg|[2-9]?xl|\[(length:)?[\d.])/
/** 不小于 `text-xl` 的字号：「小」档根字号 14px 下也有 17.5px。 */
const LARGE_FONT = /(^|\s)text-[2-9]?xl(\s|$)/

/**
 * 字号同宽度：缺省 `text-sm`，调用方给了字号就只用调用方的（Tailwind 按类名排序，`text-sm` 会压过 `text-2xl`、`text-base`）。
 * 触屏（`pointer: coarse`）上至少 16px：字号小于 16px 的输入框一聚焦，iOS Safari 就放大页面。「小」档的根字号是 14px，所以是
 * `max(1rem, 16px)`；这条是媒体查询里的规则，排在普通字号类后面，会盖掉调用方给的小字号，所以调用方给了大字号时不加。
 */
function sizeOf(className: string | undefined): string {
  return cn(!(className && FONT_SIZE.test(className)) && 'text-sm', !(className && LARGE_FONT.test(className)) && 'pointer-coarse:text-[max(1rem,16px)]')
}

/** `Field` 里正在显示的说明或错误的 id：放在它里面的 `Input` / `Textarea` / `Select` 并进自己的 `aria-describedby`。 */
const FieldDescription = createContext<string | undefined>(undefined)

function useDescribedBy(own: string | undefined): string | undefined {
  const field = useContext(FieldDescription)
  return [own, field].filter(Boolean).join(' ') || undefined
}

export function Input({ className, ref, 'aria-describedby': describedBy, ...rest }: InputHTMLAttributes<HTMLInputElement> & { ref?: Ref<HTMLInputElement> }) {
  return <input ref={ref} className={cn(base, widthOf(className), sizeOf(className), 'h-9', className)} aria-describedby={useDescribedBy(describedBy)} {...rest} />
}

export function Textarea({ className, ref, 'aria-describedby': describedBy, ...rest }: TextareaHTMLAttributes<HTMLTextAreaElement> & { ref?: Ref<HTMLTextAreaElement> }) {
  return <textarea ref={ref} className={cn(base, widthOf(className), sizeOf(className), 'py-2', className)} aria-describedby={useDescribedBy(describedBy)} {...rest} />
}

export function Select({ className, children, ref, 'aria-describedby': describedBy, ...rest }: SelectHTMLAttributes<HTMLSelectElement> & { ref?: Ref<HTMLSelectElement> }) {
  return (
    <select ref={ref} className={cn(base, widthOf(className), sizeOf(className), 'h-9 pr-8', className)} aria-describedby={useDescribedBy(describedBy)} {...rest}>
      {children}
    </select>
  )
}

/**
 * 标签 + 控件 + 一行说明或错误（有错误时只显示错误）。说明和错误的 id 由 `htmlFor` 派生（`<htmlFor>-hint` / `<htmlFor>-error`），
 * 里面的 `Input` / `Textarea` / `Select` 自动把正在显示的那一个并进 `aria-describedby`，读屏聚焦到控件时连同它一起读。
 * `announce`：错误一出现读屏就读出来（`role="alert"`）。给提交之后、服务器回话之后才出现的错误用——那时焦点可能一直在这个控件上，
 * 光靠 `aria-describedby` 读屏不会再读；随着输入出现的错误不要用，不然每敲一个字打断一次。
 */
export function Field({ label, hint, error, announce, children, htmlFor }: { label: ReactNode; hint?: ReactNode; error?: ReactNode; announce?: boolean; children: ReactNode; htmlFor?: string }) {
  const fallback = useId()
  const id = htmlFor ?? fallback
  const showHint = !!hint && !error
  const describedBy = error ? `${id}-error` : showHint ? `${id}-hint` : undefined
  return (
    <div className="space-y-1.5">
      <label htmlFor={htmlFor} className="block text-[0.8125rem] font-medium text-fg">
        {label}
      </label>
      <FieldDescription value={describedBy}>{children}</FieldDescription>
      {showHint ? (
        <p id={`${id}-hint`} className="text-xs text-fg-muted">
          {hint}
        </p>
      ) : null}
      {error ? (
        <p id={`${id}-error`} role={announce ? 'alert' : undefined} className="text-xs text-danger">
          {error}
        </p>
      ) : null}
    </div>
  )
}
