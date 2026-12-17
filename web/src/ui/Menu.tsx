import { useRef, type ReactNode } from 'react'
import { DropdownMenu } from 'radix-ui'
import { Check } from 'lucide-react'
import { cn } from './cn'

export const Menu = DropdownMenu.Root
export const MenuTrigger = DropdownMenu.Trigger

export function MenuContent({ children, className, align = 'start' }: { children: ReactNode; className?: string; align?: 'start' | 'end' | 'center' }) {
  const ref = useRef<HTMLDivElement>(null)
  // 在菜单外按下、按的是这个菜单自己的触发器时，不当作「点了外面」：触发器自己会开关菜单。
  // 菜单关掉后还挂着播退场动画、还在听外面的按下；这时再点触发器，触发器把它重新打开，它又把这次按下当成点了外面、
  // 马上关掉，菜单就打不开了（Radix 的 Popover 自己有这个判断，DropdownMenu 没有）。触发器的 id 在菜单的 aria-labelledby 上
  const keepOnOwnTrigger = (e: Event): void => {
    const triggerId = ref.current?.getAttribute('aria-labelledby')
    const trigger = triggerId ? document.getElementById(triggerId) : null
    if (trigger && e.target instanceof Node && trigger.contains(e.target)) e.preventDefault()
  }
  return (
    <DropdownMenu.Portal>
      <DropdownMenu.Content
        ref={ref}
        onPointerDownOutside={keepOnOwnTrigger}
        align={align}
        sideOffset={6}
        collisionPadding={8}
        className={cn('anim-pop z-50 max-h-[min(24rem,70dvh)] min-w-48 max-w-[min(22rem,92vw)] overflow-y-auto rounded-lg border border-border bg-surface p-1 shadow-pop', className)}
      >
        {children}
      </DropdownMenu.Content>
    </DropdownMenu.Portal>
  )
}

/**
 * 菜单项。指针移上去和键盘走到都会让 Radix 把焦点放到这一项并标 `data-highlighted`：底色 `bg-hover` 给指针看；
 * 键盘走到时（`:focus-visible`）另有一圈焦点环，画在项目里面（菜单本身会滚动，往外画会被裁掉）。
 * 单行的项正好是一个常规控件高（`--control-h`：粗指针 36px，细指针 32px）：上下内边距是控件高减去一行字的行高再对半分；
 * 带说明小字的两行项按内容撑开。跟在文字前面的 size-4 图标随 `--icon-inline` 变（`inline-icons`）。
 * 强制颜色模式下底色被去掉，高亮改用系统的高亮色。
 */
export const menuItemClass =
  'group/item inline-icons relative flex cursor-pointer select-none items-start gap-2 rounded-md px-2.5 py-[calc((var(--control-h)-1lh)/2)] text-sm focus-visible:-outline-offset-2 data-[disabled]:cursor-not-allowed data-[disabled]:opacity-50 data-[highlighted]:bg-bg-hover forced-colors:data-[highlighted]:bg-[Highlight] forced-colors:data-[highlighted]:text-[HighlightText] forced-colors:data-[highlighted]:forced-color-adjust-none forced-colors:data-[highlighted]:**:text-[HighlightText]'

/** 单选 / 多选项前面的勾：和第一行文字竖直居中（控件高减去勾的大小再对半分）。Select 的列表项也用它。 */
export const indicatorClass = 'absolute left-2.5 top-[calc((var(--control-h)-var(--icon-inline))/2)]'

export function MenuItem({ children, onSelect, danger, disabled, testId, icon, hint }: { children: ReactNode; onSelect?: () => void; danger?: boolean; disabled?: boolean; testId?: string; icon?: ReactNode; hint?: string }) {
  return (
    <DropdownMenu.Item data-testid={testId} disabled={disabled} onSelect={onSelect} className={cn(menuItemClass, danger && 'text-danger')}>
      {icon}
      <span className="min-w-0 flex-1">
        {children}
        {hint ? <span className="mt-0.5 block text-xs font-normal text-fg-muted">{hint}</span> : null}
      </span>
    </DropdownMenu.Item>
  )
}

export function MenuSeparator() {
  return <DropdownMenu.Separator className="my-1 h-px bg-border" />
}

export function MenuLabel({ children }: { children: ReactNode }) {
  return <DropdownMenu.Label className="px-2.5 py-1.5 text-xs font-medium text-fg-muted">{children}</DropdownMenu.Label>
}

export const MenuRadioGroup = DropdownMenu.RadioGroup

export function MenuRadioItem({ value, children, disabled, testId }: { value: string; children: ReactNode; disabled?: boolean; testId?: string }) {
  return (
    <DropdownMenu.RadioItem value={value} disabled={disabled} data-testid={testId} className={cn(menuItemClass, 'pl-8')}>
      <DropdownMenu.ItemIndicator className={indicatorClass}>
        <Check className="size-icon text-accent-text" />
      </DropdownMenu.ItemIndicator>
      <span className="min-w-0 flex-1">{children}</span>
    </DropdownMenu.RadioItem>
  )
}

/** 多选项：点一下只切换勾选，菜单不关（要一次勾几个）。 */
export function MenuCheckboxItem({ checked, onCheckedChange, children, icon, testId }: { checked: boolean; onCheckedChange: (checked: boolean) => void; children: ReactNode; icon?: ReactNode; testId?: string }) {
  return (
    <DropdownMenu.CheckboxItem checked={checked} onCheckedChange={onCheckedChange} onSelect={(e) => e.preventDefault()} data-testid={testId} className={cn(menuItemClass, 'pl-8')}>
      <DropdownMenu.ItemIndicator className={indicatorClass}>
        <Check className="size-icon text-accent-text" />
      </DropdownMenu.ItemIndicator>
      {icon}
      <span className="min-w-0 flex-1">{children}</span>
    </DropdownMenu.CheckboxItem>
  )
}

export function MenuSub({ label, children, disabled }: { label: string; children: ReactNode; disabled?: boolean }) {
  return <DropdownMenu.Sub>
    <DropdownMenu.SubTrigger className={menuItemClass} disabled={disabled}>
      <span className="flex-1">{label}</span><span aria-hidden>›</span>
    </DropdownMenu.SubTrigger>
    <DropdownMenu.Portal>
      <DropdownMenu.SubContent collisionPadding={8} className="anim-pop z-50 max-h-[70dvh] min-w-36 overflow-y-auto rounded-lg border border-border bg-surface p-1 shadow-pop">
        {children}
      </DropdownMenu.SubContent>
    </DropdownMenu.Portal>
  </DropdownMenu.Sub>
}
