import { useLayoutEffect, useRef, useState, type CSSProperties, type KeyboardEvent, type ReactNode } from 'react'
import { Popover, Slider } from 'radix-ui'
import { Brain, Check, ChevronDown, Cpu } from 'lucide-react'
import { useTranslation } from 'react-i18next'
import type { AgentInfo, Choice } from '@/protocol'
import { findModel, selectModel, thinkingChoices, type Selection, type SettingsField } from '@/features/settings/resolve'
import { cn } from '@/ui/cn'
import { Chip } from '@/ui/Misc'

export interface ModelThinkingControlProps {
  agent: AgentInfo
  value: Selection
  onChange: (next: Selection, info?: { thinkingAdjusted?: boolean }) => void
  stacked: boolean
  disabled?: boolean
  idPrefix: string
  /** 触发按钮的样式（`optionTrigger`，不带排队中的浅色：浅色按格子各自加在文字上）。 */
  triggerClassName: string
  isPending: (field: SettingsField) => boolean
  titleFor: (field: SettingsField) => string | undefined
  /** 本地记过的自定义模型 id（含当前值不在列表里的情况）。 */
  customs: readonly string[]
  /** 给了才有「自定义…」：调用方打开输入框。 */
  onCustom?: () => void
}

/**
 * 模型和思考等级（spec/web.md § 5.2）。思考等级挂在模型上，所以两者放在一起：
 * - 内联：一个按钮（「模型 🧠 等级」），弹层上半是模型列表、下半是思考等级的分档滑块。选了模型弹层不关，
 *   下面的滑块立刻换成新模型的那组等级。
 * - 堆叠（底部弹层）：模型是撑满一行的按钮、弹层里只有模型列表（选了就关）；滑块直接铺在底部弹层里，不再套一层。
 */
export function ModelThinkingControl({ agent, value, onChange, stacked, disabled, idPrefix, triggerClassName, isPending, titleFor, customs, onCustom }: ModelThinkingControlProps) {
  const { t } = useTranslation()
  const [open, setOpen] = useState(false)
  const models = agent.models ?? []
  const model = findModel(agent, value.model)
  const choices = thinkingChoices(agent, value.model)
  const thinking = choices.find((c) => c.id === value.thinking)
  // 只有一个模型且不允许自定义时不显示模型
  const showModels = models.length > 1 || agent.allow_custom_model === true
  const showThinking = choices.length > 0
  if (!showModels && !showThinking) return null

  const modelText = model?.label ?? (value.model || t('options.modelAgentDefault'))
  const thinkingText = thinking ? thinking.label || thinking.id : (value.thinking ?? t('options.thinking'))
  const thinkingAtMax = choices.length > 1 && value.thinking === choices[choices.length - 1]!.id

  const pickModel = (id: string): void => {
    const { selection, thinkingAdjusted } = selectModel(agent, value, id)
    onChange(selection, { thinkingAdjusted })
  }
  const pickThinking = (id: string): void => onChange({ ...value, thinking: id })
  const custom = onCustom
    ? () => {
        setOpen(false)
        onCustom()
      }
    : undefined

  const modelList = (onPicked?: () => void) => (
    <ModelList
      agent={agent}
      value={value.model}
      customs={customs}
      idPrefix={idPrefix}
      onPick={(id) => {
        pickModel(id)
        onPicked?.()
      }}
      onCustom={custom}
    />
  )
  const slider = (
    <ThinkingSlider choices={choices} value={value.thinking} onPick={pickThinking} disabled={disabled} pending={isPending('thinking')} idPrefix={idPrefix} />
  )
  const popoverCls = 'z-50 flex max-h-[min(25rem,var(--radix-popover-content-available-height))] w-72 max-w-[92vw] flex-col rounded-lg border border-border bg-surface shadow-pop'

  if (stacked) {
    return (
      <>
        {showModels ? (
          <div className="space-y-1">
            <p className="text-xs font-medium text-fg-subtle">{t('options.model')}</p>
            <Popover.Root open={open} onOpenChange={setOpen}>
              <Popover.Trigger asChild>
                <button type="button" disabled={disabled} title={titleFor('model')} className={cn(triggerClassName, isPending('model') && 'text-fg-subtle')} data-testid={`${idPrefix}-model`} data-value={value.model} data-pending={isPending('model') || undefined} aria-label={[`${t('options.model')}: ${modelText}`, ...(model?.tags ?? [])].join(', ')}>
                  <Cpu className="size-3.5 shrink-0 text-fg-subtle" aria-hidden />
                  <span className="flex-1 truncate text-left">{modelText}</span>
                  <Tags tags={model?.tags} />
                  <ChevronDown className="size-3.5 shrink-0 opacity-60" aria-hidden />
                </button>
              </Popover.Trigger>
              <Popover.Portal>
                <Popover.Content align="start" sideOffset={6} collisionPadding={8} aria-label={t('options.model')} className={popoverCls} data-testid={`${idPrefix}-model-popover`}>
                  {modelList(() => setOpen(false))}
                </Popover.Content>
              </Popover.Portal>
            </Popover.Root>
          </div>
        ) : null}
        {showThinking ? (
          <div className="space-y-1" title={titleFor('thinking')} data-testid={`${idPrefix}-thinking`} data-value={value.thinking ?? ''} data-pending={isPending('thinking') || undefined}>
            <p className="text-xs font-medium text-fg-subtle">{t('options.thinking')}</p>
            <div className="rounded-md border border-border-strong bg-bg px-3 pb-2 pt-2.5">{slider}</div>
          </div>
        ) : null}
      </>
    )
  }

  // 按钮上的两段文字各自标排队中的浅色；悬停说明哪一段排队都给（离线时两者都是离线说明）
  const title = titleFor(isPending('thinking') ? 'thinking' : 'model')
  const label = [...(showModels ? [`${t('options.model')}: ${modelText}`, ...(model?.tags ?? [])] : []), ...(showThinking ? [`${t('options.thinking')}: ${thinkingText}`] : [])].join(', ')
  return (
    <Popover.Root open={open} onOpenChange={setOpen}>
      <Popover.Trigger asChild>
        <button
          type="button"
          disabled={disabled}
          title={title}
          className={triggerClassName}
          data-testid={showModels ? `${idPrefix}-model` : `${idPrefix}-thinking-trigger`}
          data-value={showModels ? value.model : undefined}
          data-pending={(showModels && isPending('model')) || undefined}
          aria-label={label}
        >
          {showModels ? (
            <>
              <span className={cn('truncate', isPending('model') && 'text-fg-subtle')}>{modelText}</span>
              <Tags tags={model?.tags} />
            </>
          ) : null}
          {showThinking ? (
            <span className={cn('inline-flex shrink-0 items-center gap-1', showModels && 'ml-0.5', isPending('thinking') && 'text-fg-subtle')} data-testid={`${idPrefix}-thinking`} data-value={value.thinking ?? ''} data-pending={isPending('thinking') || undefined} data-max={thinkingAtMax || undefined}>
              <Brain className={cn('size-3.5 shrink-0', thinkingAtMax ? 'text-chart-2' : 'text-fg-subtle')} aria-hidden />
              {thinkingText}
            </span>
          ) : null}
          <ChevronDown className="size-3.5 shrink-0 opacity-60" aria-hidden />
        </button>
      </Popover.Trigger>
      <Popover.Portal>
        <Popover.Content align="end" sideOffset={6} collisionPadding={8} aria-label={showModels && showThinking ? t('options.modelAndThinking') : showModels ? t('options.model') : t('options.thinking')} className={popoverCls} data-testid={`${idPrefix}-model-popover`}>
          {showModels ? modelList() : null}
          {showThinking ? (
            <div className={cn('shrink-0 px-3 pb-2 pt-2.5', showModels && 'border-t border-border')}>
              <p className="mb-1.5 text-xs font-medium text-fg-subtle">{t('options.thinking')}</p>
              {slider}
            </div>
          ) : null}
        </Popover.Content>
      </Popover.Portal>
    </Popover.Root>
  )
}

function Tags({ tags }: { tags: readonly string[] | undefined }): ReactNode {
  return tags?.map((tag) => <Chip key={tag}>{tag}</Chip>)
}

const rowCls =
  'relative flex w-full items-start rounded-md py-2 pl-8 pr-2.5 text-left text-sm hover:bg-bg-hover focus-visible:bg-bg-hover focus-visible:-outline-offset-2 focus-visible:outline-accent-text forced-colors:focus-visible:outline-[Highlight]'

/**
 * 模型列表：单选组。上下键、Home / End 在项之间移动焦点，空格 / 回车选中（不是移到哪就选哪：会话里每选一次都是一次
 * `session.set_settings`）。Tab 只停在选中的那一项。
 */
function ModelList({ agent, value, customs, idPrefix, onPick, onCustom }: { agent: AgentInfo; value: string; customs: readonly string[]; idPrefix: string; onPick: (id: string) => void; onCustom?: () => void }) {
  const { t } = useTranslation()
  const models = agent.models ?? []
  const ids = [...models.map((m) => m.id), ...customs]
  const tabbable = ids.includes(value) ? value : ids[0]
  const onKeyDown = (e: KeyboardEvent<HTMLDivElement>): void => {
    const items = [...e.currentTarget.querySelectorAll<HTMLElement>('[role="radio"]')]
    const i = items.findIndex((el) => el === document.activeElement)
    const next = e.key === 'ArrowDown' ? (i + 1) % items.length : e.key === 'ArrowUp' ? (i - 1 + items.length) % items.length : e.key === 'Home' ? 0 : e.key === 'End' ? items.length - 1 : -1
    if (next < 0 || items.length === 0) return
    e.preventDefault()
    items[next]?.focus()
  }
  const row = (id: string, body: ReactNode) => {
    const checked = id === value
    return (
      <button key={id} type="button" role="radio" aria-checked={checked} data-state={checked ? 'checked' : 'unchecked'} tabIndex={id === tabbable ? 0 : -1} className={rowCls} data-testid={`${idPrefix}-model-${id}`} onClick={() => onPick(id)}>
        {checked ? <Check className="absolute left-2.5 top-2.5 size-4 text-accent-text" aria-hidden /> : null}
        <span className="min-w-0 flex-1">{body}</span>
      </button>
    )
  }
  return (
    <div className="scroll-thin min-h-0 overflow-y-auto p-1">
      <div role="radiogroup" aria-label={t('options.model')} onKeyDown={onKeyDown}>
        {models.map((m) =>
          row(
            m.id,
            <>
              <span className="flex flex-wrap items-center gap-1.5">
                <span className="font-medium">{m.label}</span>
                {m.default ? <Chip tone="accent">{t('options.default')}</Chip> : null}
                <Tags tags={m.tags} />
              </span>
              {m.description ? <span className="block text-xs text-fg-subtle">{m.description}</span> : null}
            </>,
          ),
        )}
        {customs.map((id) =>
          row(
            id,
            <>
              <span className="font-mono text-[0.8125rem]">{id}</span>
              <span className="block text-xs text-fg-subtle">{t('options.customModel')}</span>
            </>,
          ),
        )}
      </div>
      {onCustom ? (
        <>
          <div className="my-1 h-px bg-border" />
          <button type="button" className={rowCls} onClick={onCustom} data-testid={`${idPrefix}-model-custom`}>
            {t('options.customEllipsis')}
          </button>
        </>
      ) : null}
    </div>
  )
}

/** 滑块的直径（rem）：刻度和标签的位置要和 Radix 摆滑块的方式对上（滑块不出轨道两端，见 `tickLeft`）。 */
const THUMB_REM = 1

/** 第 i 档的中心：Radix 让滑块留在轨道里，中心从半个滑块走到「100% 减半个滑块」。 */
function tickLeft(i: number, last: number): string {
  return `calc(${THUMB_REM / 2}rem + (100% - ${THUMB_REM}rem) * ${last === 0 ? 0 : i / last})`
}

/** 相邻两个等级名之间至少留的空（px）。 */
const LABEL_GAP_PX = 6

/**
 * 等级名摆在哪、哪些显示。第一个贴左、最后一个贴右，中间的居中在刻度下；全部放得下就都显示。
 * 放不下（档多、名字长、弹层窄）时只留当前档（居中在刻度下，但不出两端）和不和它挤在一起的两端。
 * `widths` 是各等级名的宽，`width` 是整行宽，`thumb` 是滑块直径，都是 px。
 */
export function labelLayout(widths: readonly number[], width: number, thumb: number, selected: number): { left: number; visible: boolean }[] {
  const last = widths.length - 1
  const center = (i: number): number => thumb / 2 + (width - thumb) * (last === 0 ? 0 : i / last)
  const edgeLeft = (i: number): number => (i === 0 ? 0 : i === last ? width - widths[i]! : center(i) - widths[i]! / 2)
  const all = widths.map((_, i) => edgeLeft(i))
  const fits = all.every((left, i) => i === 0 || left >= all[i - 1]! + widths[i - 1]! + LABEL_GAP_PX)
  if (fits) return all.map((left) => ({ left, visible: true }))
  const w = widths[selected] ?? 0
  const selLeft = Math.max(0, Math.min(width - w, center(selected) - w / 2))
  const clearOf = (i: number): boolean => i === selected || all[i]! + widths[i]! + LABEL_GAP_PX <= selLeft || all[i]! >= selLeft + w + LABEL_GAP_PX
  return widths.map((_, i) => (i === selected ? { left: selLeft, visible: true } : { left: all[i]!, visible: (i === 0 || i === last) && clearOf(i) }))
}

/** 拉满那一刻飞出去的火花的方向（度）。 */
const SPARKS = [-150, -90, -30, 30, 90, 150]

/**
 * 思考等级的分档滑块。等级按 daemon 给的顺序从浅到深排（daemon.md § 5.2），Web 不自己判断哪个更深。
 * 拖动时只在本地挪，松手（或键盘一步）才提交，免得会话里拖一下发好几次 `session.set_settings`。
 * 下面的等级名点了也能直接选（指针用；键盘和读屏用滑块本身）。
 * 停在最后一档（且不止一档）时滑轨换成渐变；从下面拉到最后一档那一刻放一次时刻反馈（index.css `.thinking-max-*`）。
 */
function ThinkingSlider({ choices, value, onPick, disabled, pending, idPrefix }: { choices: Choice[]; value: string | null; onPick: (id: string) => void; disabled?: boolean; pending: boolean; idPrefix: string }) {
  const { t } = useTranslation()
  const [draft, setDraft] = useState<number | null>(null)
  const [burst, setBurst] = useState(0)
  const last = choices.length - 1
  const committed = Math.max(0, choices.findIndex((c) => c.id === value))
  const index = Math.min(draft ?? committed, last)
  const shown = choices[index]
  const atMax = last > 0 && index === last
  const shownText = shown ? shown.label || shown.id : ''
  // 等级名的排布要量出来才知道放不放得下：量整行宽、各名字的宽（字体加载、选中加粗都会变，所以一直观察）
  const labelsRef = useRef<HTMLDivElement>(null)
  const [metrics, setMetrics] = useState<{ width: number; widths: number[]; thumb: number } | null>(null)
  const ids = choices.map((c) => c.id).join('\n')
  useLayoutEffect(() => {
    const row = labelsRef.current
    if (!row) return
    const measure = (): void => {
      const rem = parseFloat(getComputedStyle(document.documentElement).fontSize) || 16
      const next = { width: row.clientWidth, widths: [...row.children].map((el) => (el as HTMLElement).offsetWidth), thumb: THUMB_REM * rem }
      setMetrics((prev) => (prev && prev.width === next.width && prev.thumb === next.thumb && prev.widths.join() === next.widths.join() ? prev : next))
    }
    measure()
    if (typeof ResizeObserver === 'undefined') return
    const ro = new ResizeObserver(measure)
    ro.observe(row)
    for (const el of row.children) ro.observe(el)
    return () => ro.disconnect()
  }, [ids])
  // 没量到（首帧、测试环境宽都是 0）时按 CSS 摆：两端贴边、中间居中
  const layout = metrics && metrics.width > 0 && metrics.widths.length === choices.length ? labelLayout(metrics.widths, metrics.width, metrics.thumb, index) : null

  if (choices.length === 1) {
    return (
      <p className={cn('text-sm font-medium', pending && 'text-fg-subtle')} data-testid={`${idPrefix}-thinking-slider`} data-value={shown?.id}>
        {shownText}
      </p>
    )
  }

  // 挪开就清零：堆叠布局里滑块一直挂着，之后别的设备把等级改成最高（不是这里拉的）时不该放动效
  const move = (next: number): void => {
    if (next === last && index !== last) setBurst((b) => b + 1)
    else if (next !== last) setBurst(0)
    setDraft(next)
  }
  const commit = (next: number): void => {
    setDraft(null)
    const c = choices[next]
    if (c && c.id !== value) onPick(c.id)
  }
  // 拉满的动效只在「刚拉到」时挂上；挪开就卸掉，再拉回来时重新挂载、重放
  const bursting = atMax && burst > 0

  return (
    <div data-testid={`${idPrefix}-thinking-slider`} data-value={shown?.id} data-max={atMax || undefined}>
      <Slider.Root
        min={0}
        max={last}
        step={1}
        value={[index]}
        disabled={disabled}
        onValueChange={([v]) => v !== undefined && move(v)}
        onValueCommit={([v]) => v !== undefined && commit(v)}
        className="relative flex h-5 w-full touch-none select-none items-center data-[disabled]:opacity-50"
      >
        <Slider.Track className="relative h-1.5 grow rounded-full bg-bg-muted">
          <Slider.Range className={cn('absolute h-full overflow-hidden rounded-full bg-accent', atMax && 'thinking-max-range')}>
            {bursting ? <span key={burst} className="thinking-max-sheen" aria-hidden /> : null}
          </Slider.Range>
          {choices.map((c, i) => (
            <span key={c.id} aria-hidden className={cn('absolute top-1/2 size-1 -translate-x-1/2 -translate-y-1/2 rounded-full', i <= index ? 'bg-accent-fg/70' : 'bg-fg-subtle/60')} style={{ left: tickLeft(i, last) }} />
          ))}
        </Slider.Track>
        <Slider.Thumb aria-label={t('options.thinking')} aria-valuetext={shownText} className="relative block size-4 rounded-full focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-accent-text" data-testid={`${idPrefix}-thinking-thumb`}>
          {/* 圆点和下面的火花是兄弟节点，key 要带前缀区分：同一个 key 时 React 卸不干净，拉回来后会多留一个圆点 */}
          <span key={bursting ? `core-${burst}` : 'rest'} className={cn('block size-full rounded-full border-2 border-accent bg-surface shadow-sm', atMax && 'thinking-max-core', bursting && 'thinking-max-pop')} />
          {bursting ? (
            <span key={`burst-${burst}`} className="thinking-max-burst" aria-hidden>
              {SPARKS.map((a, i) => (
                <span key={a} className={cn('thinking-max-spark', i % 2 === 1 && 'thinking-max-spark-alt')} style={{ '--spark-angle': `${a}deg` } as CSSProperties} />
              ))}
            </span>
          ) : null}
        </Slider.Thumb>
      </Slider.Root>
      <div ref={labelsRef} className="relative mt-1 h-4" aria-hidden>
        {choices.map((c, i) => {
          const selected = i === index
          const placed = layout?.[i]
          const pos = placed ? { left: placed.left } : i === 0 ? { left: 0 } : i === last ? { right: 0 } : { left: tickLeft(i, last), transform: 'translateX(-50%)' }
          return (
            <button
              key={c.id}
              type="button"
              tabIndex={-1}
              disabled={disabled}
              // 放不下时藏起来的名字用 invisible（不是不渲染）：还要量它的宽，好在拖到别处时重新排
              className={cn('absolute top-0 whitespace-nowrap text-[0.6875rem] leading-4', selected ? cn('font-semibold', pending ? 'text-fg-subtle' : 'text-fg') : 'text-fg-subtle hover:text-fg', placed && !placed.visible && 'invisible')}
              style={pos}
              data-testid={`${idPrefix}-thinking-${c.id}`}
              data-state={selected ? 'checked' : 'unchecked'}
              onClick={() => {
                move(i)
                commit(i)
              }}
            >
              {c.label || c.id}
            </button>
          )
        })}
      </div>
      {shown?.description ? <p className="mt-1.5 text-xs text-fg-subtle">{shown.description}</p> : null}
    </div>
  )
}
