// 下拉选择：细指针用 Radix Select，让弹层的颜色、圆角、字号和 `Menu` 一致；粗指针用原生 `<select>`，
// 手机和平板使用系统选择器更便于手指操作，深浅色跟随 `color-scheme`（DESIGN.md「下拉」）。
//
// 用法和原生的很像，只是事件换成直接给值：
//   <Select value={v} onValueChange={setV} aria-label="…" data-testid="…">
//     <SelectOption value="">全部</SelectOption>
//     <SelectGroup label="分组"><SelectOption value="a" description="一行说明">A</SelectOption></SelectGroup>
//   </Select>
//
// 空字符串：Radix 不收 `value=""` 的项（它把空字符串留给「还没选」）。Radix 分支换成内部哨兵值，原生分支直接用真实值，调用方照样用 `""` 表示
// 「全部」「不指定」，`onValueChange` 拿到的也是 `""`。给了 `placeholder` 时 `""` 的意思是「还没选」，触发器上显示占位文字。
import { createContext, isValidElement, useCallback, useContext, useImperativeHandle, useLayoutEffect, useRef, useState, type FocusEventHandler, type ReactNode, type Ref } from 'react'
import { Select as RSelect } from 'radix-ui'
import { Check, ChevronDown } from 'lucide-react'
import { useIsTouch } from '@/lib/useMediaQuery'
import { cn } from './cn'
import { useDescribedBy } from './Field'
import { indicatorClass, menuItemClass } from './Menu'

const EMPTY = '__anycon-select-empty__'
const toRadix = (v: string): string => (v === '' ? EMPTY : v)
const fromRadix = (v: string): string => (v === EMPTY ? '' : v)
const NativeSelectContext = createContext(false)

/** 原生 option 只接受文本；递归取数组、片段和元素的 children，忽略布尔值等无文字节点。 */
export function plainText(children: ReactNode): string {
  if (typeof children === 'string' || typeof children === 'number') return String(children)
  if (Array.isArray(children)) return children.map(plainText).join('')
  if (isValidElement<{ children?: ReactNode }>(children)) return plainText(children.props.children)
  return ''
}

export interface SelectProps {
  value: string
  onValueChange: (value: string) => void
  children: ReactNode
  /** `""` 表示还没选时，触发器上显示的文字。 */
  placeholder?: ReactNode
  id?: string
  /** 随 `<form>` 提交时的字段名：两种实现都用隐藏 input，禁用状态不影响提交受控值，空字符串原样提交。 */
  name?: string
  disabled?: boolean
  className?: string
  title?: string
  onBlur?: FocusEventHandler<HTMLButtonElement | HTMLSelectElement>
  ref?: Ref<HTMLButtonElement | HTMLSelectElement>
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

/** 外层参与父布局，select 保留边框、底色和内边距等外观，避免重复应用外边距或边框。 */
function nativeClasses(className: string | undefined): { layout: string; control: string; padding: string } {
  const layout: string[] = []
  const control: string[] = []
  const padding: string[] = []
  for (const token of className?.split(/\s+/) ?? []) {
    const isLayout = /(?:^|:)!?-?(?:m[trblxyse]?-|(?:min-|max-)?[wh]-|size-|flex(?:-|$)|inline-(?:flex|block|grid)$|block$|hidden$|grid$|grow(?:-|$)|shrink(?:-|$)|basis-|align-|(?:col|row|justify-self|place-self|self|order)-|(?:absolute|relative|fixed|sticky|static)$|inset(?:-[xy])?-(?!shadow|ring)|(?:top|right|bottom|left|start|end|z)-)/.test(token)
    const destination = isLayout ? layout : control
    destination.push(token)
    if (/(?:^|:)!?p[xyrlse]?-/.test(token)) padding.push(token)
  }
  return { layout: layout.join(' '), control: control.join(' '), padding: padding.join(' ') }
}

export function Select({ value, onValueChange, children, placeholder, id, name, disabled, className, title, onBlur, ref, 'aria-label': ariaLabel, 'aria-describedby': describedBy, 'aria-invalid': invalid, 'data-testid': testId }: SelectProps) {
  const describedByAll = useDescribedBy(describedBy)
  const native = useIsTouch()
  const buttonRef = useRef<HTMLButtonElement>(null)
  const selectRef = useRef<HTMLSelectElement>(null)
  const arrowRef = useRef<HTMLSpanElement>(null)
  const setButtonRef = useCallback((element: HTMLButtonElement | null) => { buttonRef.current = element }, [])
  const setSelectRef = useCallback((element: HTMLSelectElement | null) => { selectRef.current = element }, [])
  useImperativeHandle(ref, () => native ? selectRef.current! : buttonRef.current!, [native])
  const [missingValue, setMissingValue] = useState<string | null>(null)
  useLayoutEffect(() => {
    if (!native) return
    const select = selectRef.current
    if (!select) return
    const syncValue = () => {
      // 子组件可独立更新选项；选项增加、移除或改值时也要恢复受控值，避免浏览器回落到第一项或停在空白项。
      const exists = Array.from(select.options).some((option) => option.value === value && !option.hasAttribute('data-missing-value'))
      if (select.value !== value || exists) select.value = value
      const next = exists ? null : value
      setMissingValue((current) => current === next ? current : next)
    }
    syncValue()
    const observer = new MutationObserver(syncValue)
    observer.observe(select, { childList: true, subtree: true, attributes: true, attributeFilter: ['value', 'disabled'] })
    return () => observer.disconnect()
  }, [children, native, value, missingValue, placeholder])
  useLayoutEffect(() => {
    if (!native) return
    const select = selectRef.current
    const arrow = arrowRef.current
    const icon = arrow?.firstElementChild
    if (!select || !arrow || !icon) return
    // 箭头沿用调用方的内边距；文本另留图标宽度和间隔，避免长标签被盖住。尺寸变化时同时更新预留空间。
    const reserveArrow = () => {
      const inset = getComputedStyle(arrow).paddingRight || '0px'
      const width = icon.getBoundingClientRect().width
      select.style.paddingRight = `calc(${inset} + ${width}px + 0.5rem)`
    }
    reserveArrow()
    // 只观察图标：预留空间会改变自适应控件的宽度，观察铺满外层的箭头容器会形成尺寸反馈。
    const observer = new ResizeObserver(reserveArrow)
    observer.observe(icon)
    return () => observer.disconnect()
  }, [native, className])
  // 给了占位文字时空字符串是「还没选」：交给 Radix 的空值，触发器显示占位
  const radixValue = value === '' && placeholder !== undefined ? '' : toRadix(value)
  // 列表是怎么打开的：Radix 打开时把焦点放到选中的项上，用指针打开时浏览器也把它算作 `:focus-visible`，选中项上会多一圈焦点环。
  // 指针打开的只画高亮底（同菜单），在列表里按了键就换回焦点环
  const [via, setVia] = useState<'pointer' | 'keyboard'>('keyboard')
  if (native) {
    const classes = nativeClasses(className)
    return (
      <NativeSelectContext value>
        {/* className 的宽高、外边距和 flex 布局放外层，外观类放 select；select 撑满外层且字号至少 16px，避免 iOS 聚焦缩放。 */}
        <span className={cn('relative inline-flex h-11 w-full min-w-0', classes.layout)}>
          <select
            ref={setSelectRef}
            id={id}
            value={value}
            onChange={(event) => onValueChange(event.target.value)}
            disabled={disabled}
            title={title}
            onBlur={onBlur}
            aria-label={ariaLabel}
            aria-describedby={describedByAll}
            aria-invalid={invalid || undefined}
            data-testid={testId}
            data-value={value}
            data-placeholder={value === '' && placeholder !== undefined ? '' : undefined}
            className={cn(trigger, classes.control, 'peer h-full appearance-none truncate pr-10 text-base pointer-coarse:h-full pointer-coarse:text-[max(1rem,16px)]')}
          >
            {value === '' && placeholder !== undefined ? <option value="" disabled hidden>{plainText(placeholder)}</option> : null}
            {children}
            {missingValue === value ? <option value={value} disabled hidden data-missing-value /> : null}
          </select>
          <span ref={arrowRef} className={cn('pointer-events-none absolute inset-0 flex items-center justify-end px-3 text-fg-subtle peer-disabled:opacity-60', classes.padding)} aria-hidden>
            <ChevronDown className="size-icon shrink-0" />
          </span>
        </span>
        {name ? <input type="hidden" name={name} value={value} /> : null}
      </NativeSelectContext>
    )
  }
  return (
    <NativeSelectContext value={false}>
      <RSelect.Root value={radixValue} onValueChange={(v) => onValueChange(fromRadix(v))} disabled={disabled}>
        <RSelect.Trigger ref={setButtonRef} id={id} title={title} aria-label={ariaLabel} aria-describedby={describedByAll} aria-invalid={invalid || undefined} data-testid={testId} data-value={value} onBlur={onBlur} onPointerDown={() => setVia('pointer')} onKeyDown={() => setVia('keyboard')} className={cn(trigger, className)}>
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
    </NativeSelectContext>
  )
}

/**
 * 一项。选中的项前面一个对勾（`accent-text`）；`description` 是项下面的一行小字（高亮时换成正文色，理由同 `MenuItem`）。
 * 触发器上只显示 `children`（`ItemText`），不带说明。粗指针上每项至少 44px。
 */
export function SelectOption({ value, children, description, disabled, testId }: { value: string; children: ReactNode; description?: ReactNode; disabled?: boolean; testId?: string }) {
  const native = useContext(NativeSelectContext)
  if (native) return <option value={value} disabled={disabled} data-testid={testId}>{plainText(children)}</option>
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
  const native = useContext(NativeSelectContext)
  if (native) {
    const text = plainText(label)
    return text ? <optgroup label={text}>{children}</optgroup> : <>{children}</>
  }
  return (
    <RSelect.Group>
      {label ? <RSelect.Label className="px-2.5 pt-2 pb-1 text-xs font-medium text-fg-muted">{label}</RSelect.Label> : null}
      {children}
    </RSelect.Group>
  )
}
