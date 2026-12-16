import type { ReactNode } from 'react'
import { DropdownMenu } from 'radix-ui'
import { Check } from 'lucide-react'
import { cn } from './cn'

export const Menu = DropdownMenu.Root
export const MenuTrigger = DropdownMenu.Trigger

export function MenuContent({ children, className, align = 'start' }: { children: ReactNode; className?: string; align?: 'start' | 'end' | 'center' }) {
  return (
    <DropdownMenu.Portal>
      <DropdownMenu.Content
        align={align}
        sideOffset={6}
        collisionPadding={8}
        className={cn('z-50 max-h-[min(24rem,70dvh)] min-w-48 max-w-[min(22rem,92vw)] overflow-y-auto rounded-lg border border-border bg-surface p-1 shadow-pop', className)}
      >
        {children}
      </DropdownMenu.Content>
    </DropdownMenu.Portal>
  )
}

/**
 * 菜单项。指针移上去和键盘走到都会让 Radix 把焦点放到这一项并标 `data-highlighted`：底色 `bg-hover` 给指针看；
 * 键盘走到时（`:focus-visible`）另有一圈焦点环，画在项目里面（菜单本身会滚动，往外画会被裁掉），
 * 颜色用 `accent-text`：深色下 `accent` 对 `bg-hover` 不到 3:1。
 * 高亮时小字说明换成正文色：深色下 `fg-muted` 对 `bg-hover` 不到 4.5:1。
 * 强制颜色模式下底色被去掉，高亮改用系统的高亮色。
 */
export const menuItemClass =
  'group/item relative flex cursor-pointer select-none items-start gap-2 rounded-md px-2.5 py-2 text-sm focus-visible:-outline-offset-2 focus-visible:outline-accent-text data-[disabled]:cursor-not-allowed data-[disabled]:opacity-50 data-[highlighted]:bg-bg-hover forced-colors:data-[highlighted]:bg-[Highlight] forced-colors:data-[highlighted]:text-[HighlightText] forced-colors:data-[highlighted]:forced-color-adjust-none forced-colors:data-[highlighted]:**:text-[HighlightText]'

export function MenuItem({ children, onSelect, danger, disabled, testId, icon, hint }: { children: ReactNode; onSelect?: () => void; danger?: boolean; disabled?: boolean; testId?: string; icon?: ReactNode; hint?: string }) {
  return (
    <DropdownMenu.Item data-testid={testId} disabled={disabled} onSelect={onSelect} className={cn(menuItemClass, danger && 'text-danger')}>
      {icon}
      <span className="min-w-0 flex-1">
        {children}
        {hint ? <span className="mt-0.5 block text-xs font-normal text-fg-muted group-data-[highlighted]/item:text-fg">{hint}</span> : null}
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
      <DropdownMenu.ItemIndicator className="absolute left-2.5 top-2.5">
        <Check className="size-4 text-accent-text" />
      </DropdownMenu.ItemIndicator>
      <span className="min-w-0 flex-1">{children}</span>
    </DropdownMenu.RadioItem>
  )
}

/** 多选项：点一下只切换勾选，菜单不关（要一次勾几个）。 */
export function MenuCheckboxItem({ checked, onCheckedChange, children, icon, testId }: { checked: boolean; onCheckedChange: (checked: boolean) => void; children: ReactNode; icon?: ReactNode; testId?: string }) {
  return (
    <DropdownMenu.CheckboxItem checked={checked} onCheckedChange={onCheckedChange} onSelect={(e) => e.preventDefault()} data-testid={testId} className={cn(menuItemClass, 'pl-8')}>
      <DropdownMenu.ItemIndicator className="absolute left-2.5 top-2.5">
        <Check className="size-4 text-accent-text" />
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
      <DropdownMenu.SubContent collisionPadding={8} className="z-50 max-h-[70dvh] min-w-36 overflow-y-auto rounded-lg border border-border bg-surface p-1 shadow-pop">
        {children}
      </DropdownMenu.SubContent>
    </DropdownMenu.Portal>
  </DropdownMenu.Sub>
}
