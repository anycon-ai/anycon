// 下拉选择：行为是 Radix Select（键盘、输入字母跳到对应项、焦点管理、`combobox` / `listbox` 语义），外观自己画，
// 弹层和 `Menu` 的菜单是同一套（DESIGN.md「组件约定」）。不用原生 `<select>`：它的弹层由系统画，深色主题下颜色、圆角、字号都对不上。
//
// 用法和原生的很像，只是事件换成直接给值：
//   <Select value={v} onValueChange={setV} aria-label="…" data-testid="…">
//     <SelectOption value="">全部</SelectOption>
//     <SelectGroup label="分组"><SelectOption value="a" description="一行说明">A</SelectOption></SelectGroup>
//   </Select>
//
// 空字符串：Radix 不收 `value=""` 的项（它把空字符串留给「还没选」）。这里统一换成一个内部的哨兵值，调用方照样用 `""` 表示
// 「全部」「不指定」，`onValueChange` 拿到的也是 `""`。给了 `placeholder` 时 `""` 的意思是「还没选」，触发器上显示占位文字。
import { useState, type FocusEventHandler, type ReactNode, type Ref } from 'react'
import { Select as RSelect } from 'radix-ui'
import { Check, ChevronDown } from 'lucide-react'
import { cn } from './cn'
import { useDescribedBy } from './Field'
import { indicatorClass, menuItemClass } from './Menu'

const EMPTY = '__anycon-select-empty__'
const toRadix = (v: string): string => (v === '' ? EMPTY : v)
const fromRadix = (v: string): string => (v === EMPTY ? '' : v)

export interface SelectProps {
  value: string
  onValueChange: (value: string) => void
  children: ReactNode
  /** `""` 表示还没选时，触发器上显示的文字。 */
  placeholder?: ReactNode
  id?: string
  /** 随 `<form>` 提交时的字段名：值放在一个隐藏的 `<input>` 里（空字符串原样提交，不是内部的哨兵值）。 */
  name?: string
  disabled?: boolean
  className?: string
  title?: string
  onBlur?: FocusEventHandler<HTMLButtonElement>
  ref?: Ref<HTMLButtonElement>
  'aria-label'?: string
  'aria-describedby'?: string
  'aria-invalid'?: boolean
  'data-testid'?: string
}

/**
 * 触发器和输入框一个样子：常规控件高（`--control-h`，细指针 32px；粗指针 44px）、`border-strong` 边框、右边一个向下的箭头；文字放不下时截断，不换行。
 * `data-value` 是当前值，给测试读（触发器上显示的是选项的文字）。焦点环同输入框，画在框里面。
 */
const trigger =
  'inline-flex h-control w-full min-w-0 items-center gap-2 rounded-md border border-border-strong bg-bg px-3 text-left text-sm text-fg focus-visible:-outline-offset-2 disabled:cursor-not-allowed disabled:opacity-60 aria-invalid:border-danger pointer-coarse:h-11 data-[placeholder]:text-fg-subtle'

export function Select({ value, onValueChange, children, placeholder, id, name, disabled, className, title, onBlur, ref, 'aria-label': ariaLabel, 'aria-describedby': describedBy, 'aria-invalid': invalid, 'data-testid': testId }: SelectProps) {
  const describedByAll = useDescribedBy(describedBy)
  // 给了占位文字时空字符串是「还没选」：交给 Radix 的空值，触发器显示占位
  const radixValue = value === '' && placeholder !== undefined ? '' : toRadix(value)
  // 列表是怎么打开的：Radix 打开时把焦点放到选中的项上，用指针打开时浏览器也把它算作 `:focus-visible`，选中项上会多一圈焦点环。
  // 指针打开的只画高亮底（同菜单），在列表里按了键就换回焦点环
  const [via, setVia] = useState<'pointer' | 'keyboard'>('keyboard')
  return (
    <>
      <RSelect.Root value={radixValue} onValueChange={(v) => onValueChange(fromRadix(v))} disabled={disabled}>
        <RSelect.Trigger ref={ref} id={id} title={title} aria-label={ariaLabel} aria-describedby={describedByAll} aria-invalid={invalid || undefined} data-testid={testId} data-value={value} onBlur={onBlur} onPointerDown={() => setVia('pointer')} onKeyDown={() => setVia('keyboard')} className={cn(trigger, className)}>
          <span className="min-w-0 flex-1 truncate">
            <RSelect.Value placeholder={placeholder} />
          </span>
          <RSelect.Icon className="shrink-0 text-fg-subtle">
            <ChevronDown className="size-icon" aria-hidden />
          </RSelect.Icon>
        </RSelect.Trigger>
        <RSelect.Portal>
          {/* 弹层：同 `MenuContent`。宽度至少和触发器一样；列表长了自己滚动（细滚动条），最高不超过触发器上下的可用高度 */}
          <RSelect.Content
            position="popper"
            sideOffset={4}
            collisionPadding={8}
            data-via={via}
            onKeyDown={() => setVia('keyboard')}
            className="anim-pop group/select z-50 max-w-[min(28rem,92vw)] min-w-[var(--radix-select-trigger-width)] overflow-hidden rounded-lg border border-border bg-surface shadow-pop"
          >
            {/* Radix 给 viewport 注入了隐藏滚动条的样式（它本来靠上下的滚动按钮）；这里要看得见的细滚动条，所以用 `!` 盖回去 */}
            <RSelect.Viewport className="scroll-thin max-h-[min(24rem,var(--radix-select-content-available-height))] p-1 [scrollbar-width:thin]!">{children}</RSelect.Viewport>
          </RSelect.Content>
        </RSelect.Portal>
      </RSelect.Root>
      {name ? <input type="hidden" name={name} value={value} /> : null}
    </>
  )
}

/**
 * 一项。选中的项前面一个对勾（`accent-text`）；`description` 是项下面的一行小字（高亮时换成正文色，理由同 `MenuItem`）。
 * 触发器上只显示 `children`（`ItemText`），不带说明。粗指针上每项至少 44px。
 */
export function SelectOption({ value, children, description, disabled, testId }: { value: string; children: ReactNode; description?: ReactNode; disabled?: boolean; testId?: string }) {
  return (
    <RSelect.Item value={toRadix(value)} disabled={disabled} data-value={value} data-testid={testId} className={cn(menuItemClass, 'pl-8 group-data-[via=pointer]/select:outline-none pointer-coarse:min-h-11 pointer-coarse:items-center')}>
      <RSelect.ItemIndicator className={cn(indicatorClass, 'pointer-coarse:top-1/2 pointer-coarse:-translate-y-1/2')}>
        <Check className="size-icon text-accent-text" aria-hidden />
      </RSelect.ItemIndicator>
      {/* 长路径之类没有空格的文字在任意位置折行，不撑出弹层 */}
      <span className="min-w-0 flex-1 [overflow-wrap:anywhere]">
        <RSelect.ItemText>{children}</RSelect.ItemText>
        {description ? <span className="mt-0.5 block text-xs font-normal text-fg-muted">{description}</span> : null}
      </span>
    </RSelect.Item>
  )
}

/** 一组项，`label` 是组名（读屏把它当这一组的名字）。没有组名时只是把项归在一起。 */
export function SelectGroup({ label, children }: { label?: ReactNode; children: ReactNode }) {
  return (
    <RSelect.Group>
      {label ? <RSelect.Label className="px-2.5 pt-2 pb-1 text-xs font-medium text-fg-muted">{label}</RSelect.Label> : null}
      {children}
    </RSelect.Group>
  )
}
