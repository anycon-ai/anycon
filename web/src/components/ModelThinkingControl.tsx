import { useEffect, useState, type CSSProperties, type KeyboardEvent, type ReactNode } from 'react'
import { Popover, Slider } from 'radix-ui'
import type { TFunction } from 'i18next'
import { Check, ChevronDown, Cpu } from 'lucide-react'
import { useTranslation } from 'react-i18next'
import type { AgentInfo, Choice } from '@/protocol'
import { agentDisplayLabel, mirrorAgentProblem } from '@/features/mirror/agent'
import { findModel, selectModel, thinkingChoices, type Selection, type SettingsField } from '@/features/settings/resolve'
import { limitLabel, limitValue, tightest, useAgentUsage } from '@/features/usage/model'
import { UsageLine, UsageTick } from '@/features/usage/ui'
import { cn } from '@/ui/cn'
import { Chip } from '@/ui/Misc'
import { AgentGlyph } from './AgentGlyph'
import { AgentLabel, MirrorMark } from './AgentPicker'

/** 还能换 agent 的地方（新建会话、派发）给的可选项。 */
export interface AgentChoices {
  /** 这些 agent 所在的节点：从全局 store 里取它们的账号用量。 */
  nodeId: string
  list: readonly AgentInfo[]
  onChange: (id: string) => void
}

export interface ModelThinkingControlProps {
  agent: AgentInfo
  /** 给了、且有得选（两个以上，或当前是镜像 agent）时，弹层左边多一列 agent。 */
  agents?: AgentChoices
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
 * - 内联：一个按钮（模型名、等级），弹层上半是模型列表、下半是思考等级的分档滑块。选了模型弹层不关，
 *   下面的滑块立刻换成新模型的那组等级。
 * - 堆叠（底部弹层）：模型是撑满一行的按钮、弹层里只有模型列表（选了就关）；滑块直接铺在底部弹层里，不再套一层。
 *
 * 能换 agent 时（`agents`）两种布局的弹层都分成两栏：左边竖排各 agent 的 logo，右边是选中的那个的名字、模型（和滑块）。
 * 点 logo 就换过去，弹层不关；高度固定，换来换去时左边那一列不会跟着内容跳。
 */
export function ModelThinkingControl({ agent, agents, value, onChange, stacked, disabled, idPrefix, triggerClassName, isPending, titleFor, customs, onCustom }: ModelThinkingControlProps) {
  const { t } = useTranslation()
  const [open, setOpenState] = useState(false)
  // 点了用不了的（镜像）agent：右边写它为什么用不了，选中的不变
  const [peekId, setPeekId] = useState<string | null>(null)
  const setOpen = (next: boolean): void => {
    setOpenState(next)
    if (!next) setPeekId(null)
  }
  const models = agent.models ?? []
  const model = findModel(agent, value.model)
  const choices = thinkingChoices(agent, value.model)
  const thinking = choices.find((c) => c.id === value.thinking)
  // 只有一个模型且不允许自定义时不显示模型
  const showModels = models.length > 1 || agent.allow_custom_model === true
  const showThinking = choices.length > 0
  const rail = agents && (agents.list.length > 1 || !!agent.host) ? agents : undefined
  if (!showModels && !showThinking && !rail) return null
  const peeked = rail?.list.find((a) => a.id === peekId && agentBlocked(a))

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
  const popoverCls = cn(
    'anim-pop z-50 flex max-w-[92vw] rounded-lg border border-border bg-surface shadow-pop',
    rail ? 'h-[min(27rem,var(--radix-popover-content-available-height))] w-84' : 'max-h-[min(25rem,var(--radix-popover-content-available-height))] w-72 flex-col',
  )
  // 弹层的内容：有左边那一列时，右边是选中 agent 的名字加原来的内容；只有一个模型也列出来，不然右边是空的
  const popoverBody = (list: ReactNode, footer?: ReactNode): ReactNode =>
    rail ? (
      <>
        <AgentRail
          nodeId={rail.nodeId}
          agents={rail.list}
          value={agent.id}
          peeked={peeked?.id}
          idPrefix={idPrefix}
          onPick={(id) => {
            setPeekId(null)
            if (id !== agent.id) rail.onChange(id)
          }}
          onPeek={setPeekId}
        />
        <div key={(peeked ?? agent).id} className="flex min-w-0 flex-1 flex-col" data-testid={`${idPrefix}-agent-panel`}>
          <p className="flex min-w-0 shrink-0 px-3 pb-1 pt-2.5 text-xs font-medium text-fg-muted">
            <AgentLabel agent={peeked ?? agent} />
          </p>
          <PanelUsage nodeId={rail.nodeId} agent={peeked ?? agent} idPrefix={idPrefix} />
          {peeked ? (
            <p className="px-3 py-1 text-sm text-fg-muted [overflow-wrap:anywhere]" role="status" data-testid={`${idPrefix}-agent-problem`}>
              {agentProblem(t, peeked)}
            </p>
          ) : (
            <>
              <div className="flex min-h-0 flex-1 flex-col">{models.length > 0 || customs.length > 0 || custom ? list : <p className="px-3 py-1 text-sm text-fg-muted">{t('options.noModelList')}</p>}</div>
              {footer}
            </>
          )}
        </div>
      </>
    ) : (
      <>
        {list}
        {footer}
      </>
    )
  // 触发按钮上的 agent：logo（镜像的带标记）；还没有模型可写时，按钮上的字是 agent 的名字
  const agentMark = rail ? (
    <>
      <AgentGlyph agent={agent.id} size="sm" className="text-current" />
      {agent.host && !stacked ? <MirrorMark /> : null}
    </>
  ) : null
  const agentLabel = agentDisplayLabel(agent)
  const agentName = rail ? [`${t('options.agent')}: ${agentLabel}`, ...(agent.host ? [t('mirror.kind')] : [])] : []

  if (stacked) {
    return (
      <>
        {showModels || rail ? (
          <div className="space-y-1">
            <p className="text-xs font-medium text-fg-subtle">{rail ? t('options.agentAndModel') : t('options.model')}</p>
            <Popover.Root open={open} onOpenChange={setOpen}>
              <Popover.Trigger asChild>
                <button type="button" disabled={disabled} title={titleFor('model')} className={cn(triggerClassName, isPending('model') && 'text-fg-subtle')} data-testid={`${idPrefix}-model`} data-value={value.model} data-agent={rail ? agent.id : undefined} data-pending={isPending('model') || undefined} aria-label={[...agentName, `${t('options.model')}: ${modelText}`, ...(model?.tags ?? [])].join(', ')}>
                  {agentMark ?? <Cpu className="size-3.5 shrink-0 text-fg-subtle" aria-hidden />}
                  {rail ? <AgentLabel agent={agent} /> : null}
                  <span className={cn('min-w-0 flex-1 truncate text-left', rail && 'text-fg-muted')}>{modelText}</span>
                  <Tags tags={model?.tags} />
                  <ChevronDown className="size-3.5 shrink-0 opacity-60" aria-hidden />
                </button>
              </Popover.Trigger>
              <Popover.Portal>
                <Popover.Content align="start" sideOffset={6} collisionPadding={8} aria-label={rail ? t('options.agentAndModel') : t('options.model')} className={popoverCls} data-testid={`${idPrefix}-model-popover`}>
                  {popoverBody(modelList(() => setOpen(false)))}
                </Popover.Content>
              </Popover.Portal>
            </Popover.Root>
          </div>
        ) : null}
        {showThinking ? (
          <div key={agent.id} className="space-y-1 pb-3" title={titleFor('thinking')} data-testid={`${idPrefix}-thinking`} data-value={value.thinking ?? ''} data-pending={isPending('thinking') || undefined}>
            {slider}
          </div>
        ) : null}
      </>
    )
  }

  // 按钮上的两段文字各自标排队中的浅色；悬停说明哪一段排队都给（离线时两者都是离线说明）
  const title = titleFor(isPending('thinking') ? 'thinking' : 'model')
  const label = [...agentName, ...(showModels || rail ? [`${t('options.model')}: ${modelText}`, ...(model?.tags ?? [])] : []), ...(showThinking ? [`${t('options.thinking')}: ${thinkingText}`] : [])].join(', ')
  return (
    <Popover.Root open={open} onOpenChange={setOpen}>
      <Popover.Trigger asChild>
        <button
          type="button"
          disabled={disabled}
          title={title ?? (rail ? agentLabel : undefined)}
          className={triggerClassName}
          data-testid={showModels || rail ? `${idPrefix}-model` : `${idPrefix}-thinking-trigger`}
          data-value={showModels || rail ? value.model : undefined}
          data-agent={rail ? agent.id : undefined}
          data-pending={(showModels && isPending('model')) || undefined}
          aria-label={label}
        >
          {agentMark}
          {showModels || rail ? (
            <>
              <span className={cn('truncate', isPending('model') && 'text-fg-subtle')}>{rail && !value.model ? agentLabel : modelText}</span>
              <Tags tags={model?.tags} />
            </>
          ) : null}
          {showThinking ? (
            <span className={cn('shrink-0', (showModels || rail) && 'ml-0.5', isPending('thinking') && 'text-fg-subtle')} data-testid={`${idPrefix}-thinking`} data-value={value.thinking ?? ''} data-pending={isPending('thinking') || undefined} data-max={thinkingAtMax || undefined}>
              {thinkingText}
            </span>
          ) : null}
          <ChevronDown className="size-3.5 shrink-0 opacity-60" aria-hidden />
        </button>
      </Popover.Trigger>
      <Popover.Portal>
        <Popover.Content align="end" sideOffset={6} collisionPadding={8} aria-label={rail ? t('options.agentAndModel') : showModels && showThinking ? t('options.modelAndThinking') : showModels ? t('options.model') : t('options.thinking')} className={popoverCls} data-testid={`${idPrefix}-model-popover`}>
          {popoverBody(
            showModels || rail ? modelList() : null,
            showThinking ? <div className={cn('shrink-0 px-3 pb-3 pt-2.5', (showModels || rail) && 'border-t border-border')}>{slider}</div> : null,
          )}
        </Popover.Content>
      </Popover.Portal>
    </Popover.Root>
  )
}

/** 列在里面但选不了的 agent（镜像 agent 的节点离线、连接被撤之类）。 */
function agentBlocked(agent: AgentInfo): boolean {
  return agent.status !== 'ready' || !agent.enabled
}

function agentProblem(t: TFunction, agent: AgentInfo): string {
  return (agent.host ? mirrorAgentProblem(t, agent) : undefined) ?? t('agent.status.disabled')
}

/** 单选组里的方向键：上下键、Home / End 在项之间移动焦点，空格 / 回车才选中。 */
function moveRadioFocus(e: KeyboardEvent<HTMLElement>): void {
  const items = [...e.currentTarget.querySelectorAll<HTMLElement>('[role="radio"]')]
  const i = items.findIndex((el) => el === document.activeElement)
  const next = e.key === 'ArrowDown' ? (i + 1) % items.length : e.key === 'ArrowUp' ? (i - 1 + items.length) % items.length : e.key === 'Home' ? 0 : e.key === 'End' ? items.length - 1 : -1
  if (next < 0 || items.length === 0) return
  e.preventDefault()
  items[next]?.focus()
}

/**
 * 弹层左边竖排的 agent：只有 logo，名字在悬停提示和读屏文字里，选中的那个的名字写在右边最上面。
 * 用不了的置灰但还能点：触屏没有悬停提示，点了由右边写原因（`onPeek`）。
 */
function AgentRail({ nodeId, agents, value, peeked, idPrefix, onPick, onPeek }: { nodeId: string; agents: readonly AgentInfo[]; value: string; peeked: string | undefined; idPrefix: string; onPick: (id: string) => void; onPeek: (id: string) => void }) {
  const { t } = useTranslation()
  return (
    <div role="radiogroup" aria-label={t('options.agent')} aria-orientation="vertical" onKeyDown={moveRadioFocus} className="scroll-thin flex shrink-0 flex-col gap-1 overflow-y-auto rounded-l-[inherit] border-r border-border bg-bg-subtle p-1.5" data-testid={`${idPrefix}-agents`}>
      {agents.map((agent) => (
        <AgentRailItem key={agent.id} nodeId={nodeId} agent={agent} checked={agent.id === value} peeked={agent.id === peeked} testId={`${idPrefix}-agent-${agent.id}`} onPick={onPick} onPeek={onPeek} />
      ))}
    </div>
  )
}

/** 一个 agent 的 logo；知道账号用量时下面有一条短线，不用一个个点开就能比出哪个还有余量。 */
function AgentRailItem({ nodeId, agent, checked, peeked, testId, onPick, onPeek }: { nodeId: string; agent: AgentInfo; checked: boolean; peeked: boolean; testId: string; onPick: (id: string) => void; onPeek: (id: string) => void }) {
  const { t, i18n } = useTranslation()
  const limit = tightest(useAgentUsage(nodeId, agent))
  const blocked = agentBlocked(agent)
  const name = agentDisplayLabel(agent)
  const problem = blocked ? agentProblem(t, agent) : undefined
  const usage = limit ? `${limitLabel(t, limit)} ${limitValue(t, i18n.language, limit, Date.now()).short}` : undefined
  return (
    <button
      type="button"
      role="radio"
      aria-checked={checked}
      aria-disabled={blocked || undefined}
      tabIndex={checked ? 0 : -1}
      title={[name, ...(agent.host ? [t('mirror.kind')] : []), ...(problem ? [problem] : []), ...(usage ? [usage] : [])].join(' · ')}
      className={cn(
        'relative grid size-9 shrink-0 place-items-center rounded-md text-fg-muted hover:bg-bg-hover hover:text-fg focus-visible:-outline-offset-2 pointer-coarse:size-11 forced-colors:focus-visible:outline-[Highlight]',
        checked && 'bg-accent-subtle text-accent-text hover:bg-accent-subtle hover:text-accent-text',
        peeked && 'bg-bg-hover',
      )}
      data-testid={testId}
      onClick={() => (blocked ? onPeek(agent.id) : onPick(agent.id))}
    >
      {/* 选中不只靠底色：左边一条强调色，强制颜色模式下也在 */}
      {checked ? <span className="absolute inset-y-2 left-0 w-0.5 rounded-full bg-accent forced-colors:bg-[Highlight]" aria-hidden /> : null}
      <AgentGlyph agent={agent.id} size="lg" className={cn('text-current', limit && '-translate-y-0.5', blocked && 'opacity-50')} />
      {limit ? <UsageTick limit={limit} className="absolute bottom-1 pointer-coarse:bottom-1.5" /> : null}
      <span className="sr-only">{name}</span>
      {agent.host ? <MirrorMark className="absolute top-0.5 right-0.5 rounded-sm bg-surface p-px" /> : null}
      {problem ? <span className="sr-only">{problem}</span> : null}
      {usage ? <span className="sr-only">{usage}</span> : null}
    </button>
  )
}

/** 弹层右边、agent 名字下面：这个 agent 的账号用量。 */
function PanelUsage({ nodeId, agent, idPrefix }: { nodeId: string; agent: AgentInfo; idPrefix: string }) {
  const limits = useAgentUsage(nodeId, agent)
  if (!limits?.length) return null
  return (
    <div className="shrink-0 px-3 pb-1.5">
      <UsageLine limits={limits} now={Date.now()} testId={`${idPrefix}-agent-usage`} />
    </div>
  )
}

function Tags({ tags }: { tags: readonly string[] | undefined }): ReactNode {
  return tags?.map((tag) => <Chip key={tag}>{tag}</Chip>)
}

const rowCls =
  'relative flex w-full items-start rounded-md py-2 pl-8 pr-2.5 text-left text-sm hover:bg-bg-hover focus-visible:bg-bg-hover focus-visible:-outline-offset-2 forced-colors:focus-visible:outline-[Highlight]'

/**
 * 模型列表：单选组。上下键、Home / End 在项之间移动焦点，空格 / 回车选中（不是移到哪就选哪：会话里每选一次都是一次
 * `session.set_settings`）。Tab 只停在选中的那一项。
 */
function ModelList({ agent, value, customs, idPrefix, onPick, onCustom }: { agent: AgentInfo; value: string; customs: readonly string[]; idPrefix: string; onPick: (id: string) => void; onCustom?: () => void }) {
  const { t } = useTranslation()
  const models = agent.models ?? []
  const ids = [...models.map((m) => m.id), ...customs]
  const tabbable = ids.includes(value) ? value : ids[0]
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
      <div role="radiogroup" aria-label={t('options.model')} onKeyDown={moveRadioFocus}>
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

/** 滑块的直径（rem）：刻度的位置要和 Radix 摆滑块的方式对上（滑块不出轨道两端，见 `tickLeft`）。 */
const THUMB_REM = 1.875

/** 第 i 档的中心：Radix 让滑块留在轨道里，中心从半个滑块走到「100% 减半个滑块」。 */
function tickLeft(i: number, last: number): string {
  return `calc(${THUMB_REM / 2}rem + (100% - ${THUMB_REM}rem) * ${last === 0 ? 0 : i / last})`
}

/** 拉满那一刻飞出去的火花的方向（度）。 */
const SPARKS = [-150, -90, -30, 30, 90, 150]

/**
 * 思考等级的分档滑块。等级按 daemon 给的顺序从浅到深排（daemon.md § 5.2），Web 不自己判断哪个更深。
 * 拖动时只在本地挪，松手（或键盘一步）才提交，免得会话里拖一下发好几次 `session.set_settings`。
 * 点圆槽按整条槽上的位置比例换算到对应的一档，和拖动一致；当前等级名显示在标题行右侧。
 * 停在最后一档（且不止一档）时滑轨换成渐变；从下面拉到最后一档那一刻放一次时刻反馈（index.css `.thinking-max-*`）。
 */
function ThinkingSlider({ choices, value, onPick, disabled, pending, idPrefix }: { choices: Choice[]; value: string | null; onPick: (id: string) => void; disabled?: boolean; pending: boolean; idPrefix: string }) {
  const { t } = useTranslation()
  const [draft, setDraft] = useState<number | null>(null)
  const [burst, setBurst] = useState(0)
  // 控件接到已提交的新值后清掉本地预览，外部的后续修改也能正常显示
  useEffect(() => setDraft(null), [value])
  const last = choices.length - 1
  const committed = Math.max(0, choices.findIndex((c) => c.id === value))
  const index = Math.min(draft ?? committed, last)
  const shown = choices[index]
  const atMax = last > 0 && index === last
  const shownText = shown ? shown.label || shown.id : ''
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
      <div className="mb-1.5 flex min-w-0 items-center justify-between gap-3">
        <span className="text-xs font-medium text-fg-subtle">{t('options.thinking')}</span>
        <span className={cn('text-xs font-medium', pending ? 'text-fg-subtle' : 'text-fg')} data-testid={`${idPrefix}-thinking-current`}>{shownText}</span>
      </div>
      {choices.length > 1 ? (
        <Slider.Root
          min={0}
          max={last}
          step={1}
          value={[index]}
          disabled={disabled}
          onValueChange={([v]) => v !== undefined && move(v)}
          onValueCommit={([v]) => v !== undefined && commit(v)}
          className="relative flex h-7.5 w-full touch-none select-none items-center data-[disabled]:opacity-50"
        >
          <Slider.Track className="relative h-6 grow rounded-full bg-bg-muted forced-colors:border forced-colors:border-[ButtonText]">
            {/* 填充按百分比伸到两端，滑块中心只走到离端点半个直径处；左端和右端最多差 15px，始终由白色滑块盖住 */}
            <Slider.Range className={cn('absolute h-full overflow-hidden rounded-full bg-accent forced-colors:bg-[Highlight]', atMax && 'thinking-max-range')}>
              {bursting ? <span key={burst} className="thinking-max-sheen" aria-hidden /> : null}
            </Slider.Range>
            {choices.map((c, i) => (
              <span key={c.id} aria-hidden className={cn('absolute top-1/2 size-1 -translate-x-1/2 -translate-y-1/2 rounded-full', i <= index ? 'bg-accent-fg/70' : 'bg-fg-subtle/60')} style={{ left: tickLeft(i, last) }} />
            ))}
          </Slider.Track>
          <Slider.Thumb aria-label={t('options.thinking')} aria-valuetext={shownText} className="relative block size-7.5 rounded-full focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-accent" data-testid={`${idPrefix}-thinking-thumb`}>
            {/* 圆点和下面的火花是兄弟节点，key 要带前缀区分：同一个 key 时 React 卸不干净，拉回来后会多留一个圆点 */}
            {/* 圆点不接指针事件：Radix 把指针捕获设在按到的那个元素上，圆点拉满时换 key 重新挂载，捕获会跟着丢，松手就不提交了 */}
            <span key={bursting ? `core-${burst}` : 'rest'} className={cn('pointer-events-none block size-full rounded-full border border-fg-subtle bg-white shadow-sm forced-colors:border-[ButtonText] forced-colors:bg-[Canvas]', atMax && 'thinking-max-core', bursting && 'thinking-max-pop')} />
            {bursting ? (
              <span key={`burst-${burst}`} className="thinking-max-burst" aria-hidden>
                {SPARKS.map((a, i) => (
                  <span key={a} className={cn('thinking-max-spark', i % 2 === 1 && 'thinking-max-spark-alt')} style={{ '--spark-angle': `${a}deg` } as CSSProperties} />
                ))}
              </span>
            ) : null}
          </Slider.Thumb>
        </Slider.Root>
      ) : null}
      {choices.length > 1 && shown?.description ? <p className="mt-1.5 text-xs text-fg-muted">{shown.description}</p> : null}
    </div>
  )
}
