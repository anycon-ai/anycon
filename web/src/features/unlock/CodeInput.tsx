import type { Ref } from 'react'
import { Input } from '@/ui/Field'
import { cn } from '@/ui/cn'

/** `123456` → `123 456`。 */
function group(digits: string): string {
  return digits.length > 3 ? `${digits.slice(0, 3)} ${digits.slice(3)}` : digits
}

/**
 * 6 位数字码输入框（接入码）：只收数字，粘贴带空格 / 连字符的也行，输满 6 位调用 `onComplete`（自动提交）。
 * `inputmode=numeric` + `autocomplete=one-time-code`：手机键盘直接是数字键盘，也能从短信 / 密码管理器填。
 * 校验期间用 `readOnly`（不用 `disabled`）：禁用会把焦点踢到 `<body>`，码不对时用户接着输的字没有去处，手机键盘也收起来了。
 */
export function CodeInput({
  id,
  value,
  onChange,
  onComplete,
  disabled,
  readOnly,
  invalid,
  label,
  testId,
  autoFocus,
  describedBy,
  ref,
}: {
  /** 配了就能被 `<label htmlFor>` 指到（登录页 / 绑定邮箱的字段标签用）。 */
  id?: string
  value: string
  onChange: (digits: string) => void
  onComplete?: (digits: string) => void
  disabled?: boolean
  /** 正在校验刚输的码：不能改，但焦点留在框里。 */
  readOnly?: boolean
  invalid?: boolean
  label: string
  testId?: string
  autoFocus?: boolean
  /** 框下面那句说明 / 错误的 id（放在 `Field` 里时不用给，`Field` 自己连上）。 */
  describedBy?: string
  ref?: Ref<HTMLInputElement>
}) {
  return (
    <Input
      ref={ref}
      id={id}
      data-testid={testId}
      aria-label={label}
      aria-invalid={invalid ? true : undefined}
      aria-describedby={describedBy}
      inputMode="numeric"
      autoComplete="one-time-code"
      autoCapitalize="off"
      autoCorrect="off"
      spellCheck={false}
      autoFocus={autoFocus}
      disabled={disabled}
      readOnly={readOnly}
      maxLength={14}
      placeholder="000 000"
      value={group(value)}
      onChange={(e) => {
        const digits = e.target.value.replace(/\D/g, '').slice(0, 6)
        onChange(digits)
        if (digits.length === 6 && value.length < 6) onComplete?.(digits)
      }}
      className={cn('h-12 text-center font-mono text-2xl tracking-[0.25em]', invalid && 'border-danger')}
    />
  )
}
