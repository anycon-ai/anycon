import { useEffect, useRef, useState, type ReactNode } from 'react'
import { Switch as RSwitch, Tabs as RTabs, ToggleGroup } from 'radix-ui'
import { AlertTriangle, Check, Copy, Loader2 } from 'lucide-react'
import { useTranslation } from 'react-i18next'
import { copyText } from '@/lib/clipboard'
import { cn } from './cn'

export type Tone = 'neutral' | 'accent' | 'success' | 'warning' | 'danger' | 'info'

/** 状态色的底色 + 文字色（chip 和自定义的胶囊共用）。 */
export const tones: Record<Tone, string> = {
  neutral: 'bg-bg-muted text-fg-muted',
  accent: 'bg-accent-subtle text-accent-text',
  success: 'bg-success-subtle text-success',
  warning: 'bg-warning-subtle text-warning',
  danger: 'bg-danger-subtle text-danger',
  info: 'bg-info-subtle text-info',
}

/**
 * `dotOnMobile`：窄屏上文字只留给读屏，省出顶栏的空间，看得见的只剩 `icon`；没给 `icon` 时是一个按语气着色的圆点
 * （`pulse` 让它呼吸）。圆点只靠颜色区分状态，所以要在窄屏上分得清的状态各给一个不同的图标。
 */
export function Chip({ tone = 'neutral', children, className, testId, title, icon, dataState, dotOnMobile, pulse }: { tone?: Tone; children: ReactNode; className?: string; testId?: string; title?: string; icon?: ReactNode; dataState?: string; dotOnMobile?: boolean; pulse?: boolean }) {
  return (
    <span data-testid={testId} data-state={dataState} title={title} className={cn('inline-icons inline-flex max-w-full items-center gap-1 rounded-full px-2 py-0.5 text-xs font-medium whitespace-nowrap', tones[tone], dotOnMobile && 'max-sm:bg-transparent max-sm:px-1', className)}>
      {dotOnMobile && !icon ? <Dot tone={tone} pulse={pulse} className="sm:hidden" /> : null}
      {icon}
      <span className={cn('truncate', dotOnMobile && 'max-sm:sr-only')}>{children}</span>
    </span>
  )
}

export function Dot({ tone = 'neutral', pulse, className, testId }: { tone?: Tone; pulse?: boolean; className?: string; testId?: string }) {
  const color: Record<Tone, string> = {
    neutral: 'bg-fg-subtle',
    accent: 'bg-accent',
    success: 'bg-success',
    warning: 'bg-warning',
    danger: 'bg-danger',
    info: 'bg-info',
  }
  // 强制颜色模式会去掉背景色，圆点画成文字色，至少还看得见（状态靠旁边的文字）
  return <span aria-hidden data-testid={testId} className={cn('inline-block size-2 shrink-0 rounded-full forced-colors:bg-[CanvasText]', color[tone], pulse && 'animate-pulse-soft', className)} />
}

/**
 * 转圈本身对读屏隐藏。`label`：这一处只有转圈、没有别的文字说明在加载什么时给，读屏会读到它（`role="status"`）；
 * 旁边已经有文字的就不用给。
 */
export function Spinner({ className, label }: { className?: string; label?: string }) {
  const icon = <Loader2 aria-hidden className={cn('size-4 animate-spin text-fg-subtle', className)} />
  if (!label) return icon
  return (
    <span role="status" className="inline-flex">
      {icon}
      <span className="sr-only">{label}</span>
    </span>
  )
}

export function Skeleton({ className }: { className?: string }) {
  return <div aria-hidden className={cn('animate-pulse-soft rounded-md bg-bg-muted', className)} />
}

export function Card({ children, className, testId, tone }: { children: ReactNode; className?: string; testId?: string; tone?: 'danger' | 'warning' | 'accent' }) {
  return (
    <div
      data-testid={testId}
      className={cn(
        'rounded-lg border bg-surface',
        tone === 'danger' ? 'border-danger/50' : tone === 'warning' ? 'border-warning/50' : tone === 'accent' ? 'border-accent/50' : 'border-border',
        className,
      )}
    >
      {children}
    </div>
  )
}

export function EmptyState({ icon, title, children, action }: { icon?: ReactNode; title: string; children?: ReactNode; action?: ReactNode }) {
  return (
    <div className="mx-auto flex max-w-sm flex-col items-center gap-3 px-4 py-12 text-center">
      {/* 空状态的图标是 ≥ 24px 的装饰：线宽 1.5（DESIGN.md「图标」），调用方不用每处写 */}
      {icon ? <div className="text-fg-subtle [&>svg]:stroke-[1.5]">{icon}</div> : null}
      <h2 className="text-base font-semibold">{title}</h2>
      {children ? <p className="text-sm text-fg-muted">{children}</p> : null}
      {action}
    </div>
  )
}

/**
 * 复制按钮。结果写进按钮后面一个只给读屏的 `role="status"`（它不能放在按钮里面：按钮的子元素对读屏是展示性的）。
 * 不用 toast 报结果：模态框打开时 App 根节点被设成 aria-hidden，toast 在那里面，读屏听不到；
 * 这个状态区跟着按钮，在对话框里也播得出来。
 * 失败也看得见：图标换成警告、按钮上显示「复制失败」（`iconOnly` 的也显示），过一会儿恢复。
 * `iconOnly`：只显示图标，`label` 做可访问名称和悬停提示；显示文字时文字就是名称，不另设 aria-label。
 */
export function CopyButton({ text, label, className, iconOnly, testId }: { text: string; label?: string; className?: string; iconOnly?: boolean; testId?: string }) {
  const { t } = useTranslation()
  const [state, setState] = useState<'idle' | 'copied' | 'failed'>('idle')
  const [announcement, setAnnouncement] = useState('')
  const timer = useRef<ReturnType<typeof setTimeout>>(undefined)
  useEffect(() => () => clearTimeout(timer.current), [])
  const name = label ?? t('common.copy')
  const failedText = t('common.copyFailedShort')
  const report = (ok: boolean): void => {
    // 连着点：重新计时，不叠多个定时器；复制是幂等的，反馈期间按钮照样能点（失败了可以马上重试）
    clearTimeout(timer.current)
    setState(ok ? 'copied' : 'failed')
    const message = ok ? t('common.copied') : failedText
    // 和上一句一样时末尾换一个不换行空格：文字没变的话 VoiceOver 不会再播一次
    setAnnouncement((prev) => (prev === message ? `${message}\u00a0` : message))
    timer.current = setTimeout(
      () => {
        setState('idle')
        setAnnouncement('')
      },
      ok ? 1500 : 4000,
    )
  }
  const showsText = !iconOnly || state === 'failed'
  return (
    <>
      <button
        type="button"
        aria-label={showsText ? undefined : name}
        title={iconOnly ? name : undefined}
        data-testid={testId}
        data-copied={state === 'copied'}
        data-failed={state === 'failed' || undefined}
        className={cn('inline-flex items-center gap-1 rounded-md px-1.5 py-1 text-xs hover:bg-bg-hover', state === 'failed' ? 'text-danger' : 'text-fg-muted hover:text-fg', className)}
        onClick={() => {
          copyText(text).then(
            () => report(true),
            (e: unknown) => {
              console.warn('anycon: could not write to the clipboard', e)
              report(false)
            },
          )
        }}
      >
        {state === 'copied' ? <Check className="size-3.5 text-success" aria-hidden /> : state === 'failed' ? <AlertTriangle className="size-3.5" aria-hidden /> : <Copy className="size-3.5" aria-hidden />}
        {state === 'failed' ? failedText : iconOnly ? null : state === 'copied' ? t('common.copied') : name}
      </button>
      <span role="status" className="sr-only">
        {announcement}
      </span>
    </>
  )
}

/**
 * 开关。关着时轨道是 `fg-subtle`（对卡片底 ≥ 3:1，白色滑块对轨道也 ≥ 3:1），开着是 `accent`；开关状态还看滑块在哪一边。
 * 轨道一直带 1px 透明边框：平时看不出来，强制颜色模式下画成按钮文字色，轨道的轮廓才在（那时背景色都被去掉了）。
 * 滑块的位置扣掉这 1px，看起来和没有边框时一样：离轨道外沿 0.5 档。
 */
export function Switch({ checked, onCheckedChange, label, disabled, id, testId, describedBy }: { checked: boolean; onCheckedChange: (v: boolean) => void; label: string; disabled?: boolean; id?: string; testId?: string; /** 开关旁边的说明文字的 id，读屏念完名字再念它。 */ describedBy?: string }) {
  return (
    <RSwitch.Root
      id={id}
      data-testid={testId}
      aria-label={label}
      aria-describedby={describedBy}
      checked={checked}
      disabled={disabled}
      onCheckedChange={onCheckedChange}
      className="relative h-5 w-9 shrink-0 rounded-full border border-transparent bg-fg-subtle transition-colors data-[state=checked]:bg-accent disabled:opacity-50 forced-colors:border-[ButtonText] forced-colors:data-[state=checked]:border-[Highlight] forced-colors:data-[state=checked]:bg-[Highlight] forced-colors:disabled:border-[GrayText]"
    >
      <RSwitch.Thumb className="block size-4 translate-x-[calc(var(--spacing)*0.5-1px)] rounded-full bg-white shadow transition-transform data-[state=checked]:translate-x-[calc(var(--spacing)*4.5-1px)] forced-colors:bg-[ButtonText] forced-colors:data-[state=checked]:bg-[HighlightText] forced-colors:data-[disabled]:bg-[GrayText]" />
    </RSwitch.Root>
  )
}

export interface SegmentedOption<T extends string> {
  value: T
  label: ReactNode
  disabled?: boolean
  testId?: string
  title?: string
  /** 只有图标的项（网格 / 列表）给它一个名字。 */
  ariaLabel?: string
}

/**
 * 分段控件：同一页里换视图（会话页的聊天 / 改动 / 预览、项目卡片的网格 / 列表、图表的时间范围……，DESIGN.md「组件约定」标签页和分段控件），
 * 也用来选一个设置值（主题、语言……）。再次点击当前项不会取消选择。只有一种大小：项高是常规控件高减去轨道上下各 2px，
 * 字是界面文字（`text-sm`，随指针类型变），图标随 `--icon-inline` 变。
 * 样式是「轨道 + 浮起的选中块」：轨道不画边框，是叠在所在底色上的一层半透明正文色（放在哪种底上都比它暗一档 / 亮一档）；
 * 选中项是卡片底的圆角块，带细阴影和一圈很淡的内描边，文字从 fg-muted 换成 fg。不用强调色描边：它在顶栏里太抢眼。
 * 深色下 surface 和轨道几乎一样，选中块改用更亮的一层。强制颜色模式下阴影和底色都没了，改成系统的高亮色。
 * 焦点环画在项目里面（负的 outline-offset）：不撑满一行时外框会横向滚动，往外画会被裁掉。
 */
export function Segmented<T extends string>({ value, onChange, options, ariaLabel, disabled, testId, fill, className, itemClassName }: {
  value: T | null
  onChange: (v: T) => void
  options: SegmentedOption<T>[]
  ariaLabel: string
  disabled?: boolean
  testId?: string
  fill?: boolean
  className?: string
  itemClassName?: string
}) {
  return (
    <ToggleGroup.Root
      type="single"
      data-testid={testId}
      aria-label={ariaLabel}
      value={value ?? ''}
      disabled={disabled}
      onValueChange={(v) => {
        if (v) onChange(v as T)
      }}
      className={cn('max-w-full rounded-md bg-fg/7 p-0.5 forced-colors:border forced-colors:border-[ButtonText]', fill ? 'flex' : 'inline-flex overflow-x-auto', className)}
    >
      {options.map((o) => (
        <ToggleGroup.Item
          key={o.value}
          value={o.value}
          disabled={o.disabled}
          data-testid={o.testId}
          title={o.title}
          aria-label={o.ariaLabel}
          className={cn(
            'inline-icons inline-flex min-h-[calc(var(--control-h)-0.25rem)] items-center justify-center gap-1.5 rounded-[0.3rem] text-sm font-medium text-fg-muted transition-[color,background-color,box-shadow] hover:text-fg focus-visible:-outline-offset-2 disabled:opacity-40 data-[state=on]:bg-surface data-[state=on]:text-fg data-[state=on]:shadow-[0_1px_2px_rgb(0_0_0/0.08),0_1px_3px_rgb(0_0_0/0.06)] data-[state=on]:inset-ring data-[state=on]:inset-ring-black/5 dark:data-[state=on]:bg-fg/15 dark:data-[state=on]:inset-ring-white/5 forced-colors:data-[state=on]:bg-[Highlight] forced-colors:data-[state=on]:text-[HighlightText] forced-colors:data-[state=on]:forced-color-adjust-none',
            // fill：撑满一行、各项等宽，窄屏上文字换行而不是横向滚动
            // 整个控件是一个常规控件高（--control-h：细指针 32px、粗指针 36px）
            fill ? 'min-w-0 flex-1 px-2 py-0.5 text-center leading-tight' : 'px-3 py-0.5 whitespace-nowrap',
            itemClassName,
          )}
        >
          {o.label}
        </ToggleGroup.Item>
      ))}
    </ToggleGroup.Root>
  )
}

/**
 * 页面级的标签（换的是「去哪一页 / 哪一节」）：`Tabs` 的标签和顶栏里 Twin / 规则 / 流程那一排链接共用。
 * 当前项（`aria-selected` 或 `aria-current="page"`）是最亮的一档文字 + 贴着这一排底边的 2px 强调色下划线（`::after`，不靠边框压线），
 * 其余 `fg-muted`。字、图标、左右内边距两处一样；高度由所在的那一排决定（页面里是一个常规控件高，顶栏里撑满顶栏）。
 */
export const pageTab = cn(
  'inline-icons relative flex shrink-0 items-center gap-1.5 rounded-sm px-3 text-sm font-medium whitespace-nowrap text-fg-muted hover:text-fg focus-visible:-outline-offset-2',
  'aria-selected:text-fg-strong aria-selected:after:absolute aria-selected:after:inset-x-0 aria-selected:after:bottom-0 aria-selected:after:border-b-2 aria-selected:after:border-accent',
  'aria-[current=page]:text-fg-strong aria-[current=page]:after:absolute aria-[current=page]:after:inset-x-0 aria-[current=page]:after:bottom-0 aria-[current=page]:after:border-b-2 aria-[current=page]:after:border-accent',
)

export interface TabItem {
  value: string
  label: ReactNode
  content: ReactNode
  testId?: string
}

/**
 * 标签放不下时标签栏横向滚动（手机上就是这样）。滚动容器的 overflow-y 也会变成 auto，所以：
 * - 标签不能伸出标签栏：底下那条分隔线是标签栏自己的内阴影，选中的下划线是选中标签的 `::after`，
 *   都画在标签栏里面，不靠 `-mb-px` 压线（压线会多出 1px，拖动时出现竖向滚动条）；
 * - 焦点环画在标签里面（负的 outline-offset），不然上下会被标签栏裁掉。
 * 下划线只画在选中的标签上：透明边框在强制颜色模式下会被画出来，每个标签都带线就分不出选中的了。
 */
export function Tabs({ items, value, onValueChange, defaultValue, ariaLabel }: { items: TabItem[]; value?: string; onValueChange?: (v: string) => void; defaultValue?: string; /** 标签栏的可访问名称（页面上有不止一组标签时给）。 */ ariaLabel?: string }) {
  const listRef = useRef<HTMLDivElement>(null)
  const [uncontrolled, setUncontrolled] = useState(defaultValue ?? items[0]?.value)
  const active = value ?? uncontrolled
  // 选中的标签不在视野里时（`?tab=` 直达、窄屏上切换）把它滚进来；只滚标签栏，不动页面
  useEffect(() => {
    const list = listRef.current
    const tab = list?.querySelector<HTMLElement>('[role="tab"][aria-selected="true"]')
    if (!list || !tab) return
    const l = list.getBoundingClientRect()
    const r = tab.getBoundingClientRect()
    if (r.left < l.left) list.scrollLeft -= l.left - r.left
    else if (r.right > l.right) list.scrollLeft += r.right - l.right
  }, [active])
  return (
    <RTabs.Root
      value={value}
      onValueChange={(v) => {
        setUncontrolled(v)
        onValueChange?.(v)
      }}
      defaultValue={defaultValue ?? items[0]?.value}
      className="flex min-h-0 flex-col"
    >
      <RTabs.List ref={listRef} aria-label={ariaLabel} className="scroll-thin flex shrink-0 gap-1 overflow-x-auto overscroll-x-contain">
        {items.map((it) => (
          <RTabs.Trigger
            key={it.value}
            value={it.value}
            data-testid={it.testId}
            className={cn(pageTab, 'py-[calc((var(--control-h)-1lh)/2)]')}
          >
            {it.label}
          </RTabs.Trigger>
        ))}
      </RTabs.List>
      {/* Radix 给面板 tabIndex=0（面板里没有可聚焦的东西时，Tab 也能停到内容上），所以焦点环要看得见：画在面板里面，外层滚动容器裁不掉 */}
      {items.map((it) => (
        <RTabs.Content key={it.value} value={it.value} className="min-h-0 rounded-md pt-4 focus-visible:-outline-offset-2">
          {it.content}
        </RTabs.Content>
      ))}
    </RTabs.Root>
  )
}

export function SectionTitle({ children, action }: { children: ReactNode; action?: ReactNode }) {
  return (
    <div className="mb-2 flex items-center justify-between gap-2">
      <h2 className="text-xs font-semibold tracking-wide text-fg-muted uppercase">{children}</h2>
      {action}
    </div>
  )
}
