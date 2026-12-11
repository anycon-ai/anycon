import { useId, useMemo, useRef, useState, type ReactNode } from 'react'
import { Popover } from 'radix-ui'
import { Brain, ChevronDown, Cpu, Info, ShieldAlert, ShieldCheck, ShieldHalf, SlidersHorizontal, SquareSlash } from 'lucide-react'
import { useTranslation } from 'react-i18next'
import { localizeAgentMode } from '@/features/mirror/agent'
import type { AgentInfo, CommandInfo, ConfigOption, ModeInfo } from '@/protocol'
import { activeOptionsOf, findModel, selectModel, thinkingChoices, type Selection, type SettingsField } from '@/features/settings/resolve'
import { usePrefs } from '@/stores/prefs'
import { Button } from '@/ui/Button'
import { cn } from '@/ui/cn'
import { Input, Select } from '@/ui/Field'
import { Menu, MenuContent, MenuItem, MenuRadioGroup, MenuRadioItem, MenuSeparator, MenuTrigger } from '@/ui/Menu'
import { Chip, Switch } from '@/ui/Misc'
import { Dialog } from '@/ui/Overlay'

const NO_MODELS: readonly string[] = []

export interface SettingsControlsProps {
  agent: AgentInfo
  value: Selection
  onChange: (next: Selection, info?: { thinkingAdjusted?: boolean }) => void
  /** 整体禁用（离线）。 */
  disabled?: boolean
  disabledReason?: string
  /** 运行中改了、本轮结束才生效的格子：文字换成浅色，悬停说明。不另加提示行，免得布局跳动。 */
  pending?: ReadonlySet<SettingsField>
  /** daemon 拒绝过危险模式：这些项禁用并说明。 */
  dangerousForbidden?: boolean
  /** 记「输入过的自定义模型」的 key：`${nodeId}:${agentId}`。 */
  customKey: string
  /** data-testid 前缀：composer 用 `option`，信息面板用 `info`。 */
  idPrefix: string
  layout?: 'inline' | 'stacked'
  /** 调用方自己的控件（新建会话的项目、工作位置）：内联时放在左组最前面，堆叠时放在最上面。 */
  left?: ReactNode
  /** 调用方自己的控件（新建会话的 agent）：内联时放在右组最前面（模型之前），堆叠时紧跟 `left`。 */
  right?: ReactNode
  /**
   * 点了某个斜杠命令：调用方把它放进草稿（`known` 是这个 agent 的全部命令名，草稿开头已有其中之一时换掉它）。
   * 不给就不显示「斜杠命令」控件（节点设置、派发、信息面板用不到）。不受 `disabled` 影响：离线只拦发送，看说明、改草稿照常。
   */
  onInsertCommand?: (name: string, known: readonly string[]) => void
}

/**
 * 选项按钮的样式：内联（输入框下面那一行）是无边框的文字按钮，堆叠（底部弹层、信息面板）是撑满一行的带边框按钮。
 * 新建会话的项目 / 工作位置 / agent 按钮也用它，好和模型、思考、权限排成一样的一行。
 * `pending`：改动排队中、还没生效，文字用浅色。
 */
export function optionTrigger(stacked: boolean, pending = false): string {
  return stacked
    ? cn('inline-flex w-full max-w-full items-center justify-between gap-1.5 rounded-md border border-border-strong bg-bg px-2.5 py-1.5 text-[0.8125rem] font-medium hover:bg-bg-hover disabled:opacity-50', pending && 'text-fg-subtle')
    : cn(
        'inline-flex max-w-full items-center gap-1.5 rounded-md px-2 py-1 text-[0.8125rem] font-medium hover:bg-bg-hover disabled:opacity-50 data-[state=open]:bg-bg-hover',
        pending ? 'text-fg-subtle' : 'text-fg-muted hover:text-fg data-[state=open]:text-fg',
      )
}

/**
 * 模型 / 思考 / 权限模式 / 更多选项。全部由 AgentInfo 驱动，不内置 agent 知识（spec/web.md § 5）。
 * 内联布局：左组 `[left][权限][更多]`，右组 `[right][模型][思考]` 靠右；堆叠布局从上到下排。
 */
export function SettingsControls({ agent, value, onChange, disabled, disabledReason, pending, dangerousForbidden, customKey, idPrefix, layout = 'inline', left, right, onInsertCommand }: SettingsControlsProps) {
  const { t } = useTranslation()
  const [pendingDanger, setPendingDanger] = useState<ModeInfo | null>(null)
  const [customOpen, setCustomOpen] = useState(false)
  const [custom, setCustom] = useState('')
  const customModels = usePrefs((s) => s.customModels[customKey]) ?? NO_MODELS
  const addCustom = usePrefs((s) => s.addCustomModel)

  const models = agent.models ?? []
  const modes = (agent.modes ?? []).map((mode) => localizeAgentMode(t, agent, mode))
  const model = findModel(agent, value.model)
  const choices = thinkingChoices(agent, value.model)
  const thinking = choices.find((c) => c.id === value.thinking)
  const mode = modes.find((m) => m.id === value.mode)
  const extra = agent.options ?? []
  const stacked = layout === 'stacked'
  const knownIds = new Set(models.map((m) => m.id))
  const customs = [...new Set([...customModels, ...(value.model && !knownIds.has(value.model) ? [value.model] : [])])]

  const pickModel = (id: string): void => {
    const { selection, thinkingAdjusted } = selectModel(agent, value, id)
    onChange(selection, { thinkingAdjusted })
  }
  const pickMode = (id: string): void => {
    const m = modes.find((x) => x.id === id)
    if (!m || id === value.mode) return
    if (m.risk === 'dangerous') setPendingDanger(m)
    else onChange({ ...value, mode: id })
  }

  const isPending = (field: SettingsField): boolean => !disabled && !!pending?.has(field)
  const trigger = (field: SettingsField): string => optionTrigger(stacked, isPending(field))
  // 离线说明优先；其次是「排队中，本轮结束后生效」
  const titleFor = (field: SettingsField): string | undefined => (disabled ? disabledReason : isPending(field) ? t('options.queuedChange') : undefined)
  // 右组的菜单从右边对齐（贴着输入框右缘），堆叠时从左边
  const rightAlign = stacked ? 'start' : 'end'
  // 按钮上显示的是当前值；可访问名称是「选项: 当前值」（只写「模型」的话读屏听不到选的是哪个，也听不到危险的权限模式）
  const modelText = model?.label ?? (value.model || t('options.modelAgentDefault'))
  const thinkingText = thinking ? thinking.label || thinking.id : (value.thinking ?? t('options.thinking'))
  const modeText = mode?.label ?? value.mode ?? t('options.mode')
  const modeRisk = mode?.risk === 'dangerous' || mode?.risk === 'safe' ? `, ${t(`options.risk.${mode.risk}`)}` : ''

  // 模型：只有一个模型且不允许自定义时不显示
  const modelEl =
    models.length > 1 || agent.allow_custom_model ? (
      <div className={cn(stacked && 'space-y-1')}>
        {stacked ? <p className="text-xs font-medium text-fg-subtle">{t('options.model')}</p> : null}
        <Menu>
          <MenuTrigger asChild>
            <button type="button" disabled={disabled} title={titleFor('model')} className={trigger('model')} data-testid={`${idPrefix}-model`} data-value={value.model} data-pending={isPending('model') || undefined} aria-label={[`${t('options.model')}: ${modelText}`, ...(model?.tags ?? [])].join(', ')}>
              {stacked ? <Cpu className="size-3.5 shrink-0 text-fg-subtle" aria-hidden /> : null}
              <span className="truncate">{modelText}</span>
              {model?.tags?.map((tag) => (
                <Chip key={tag}>{tag}</Chip>
              ))}
              <ChevronDown className="size-3.5 shrink-0 opacity-60" aria-hidden />
            </button>
          </MenuTrigger>
          <MenuContent className="w-72" align={rightAlign}>
            <MenuRadioGroup value={value.model} onValueChange={pickModel}>
              {models.map((m) => (
                <MenuRadioItem key={m.id} value={m.id} testId={`${idPrefix}-model-${m.id}`}>
                  <span className="flex flex-wrap items-center gap-1.5">
                    <span className="font-medium">{m.label}</span>
                    {m.default ? <Chip tone="accent">{t('options.default')}</Chip> : null}
                    {m.tags?.map((tag) => (
                      <Chip key={tag}>{tag}</Chip>
                    ))}
                  </span>
                  {m.description ? <span className="block text-xs text-fg-subtle">{m.description}</span> : null}
                </MenuRadioItem>
              ))}
              {customs.map((id) => (
                <MenuRadioItem key={id} value={id} testId={`${idPrefix}-model-${id}`}>
                  <span className="font-mono text-[0.8125rem]">{id}</span>
                  <span className="block text-xs text-fg-subtle">{t('options.customModel')}</span>
                </MenuRadioItem>
              ))}
            </MenuRadioGroup>
            {agent.allow_custom_model ? (
              <>
                <MenuSeparator />
                <MenuItem onSelect={() => setCustomOpen(true)} testId={`${idPrefix}-model-custom`}>
                  {t('options.customEllipsis')}
                </MenuItem>
              </>
            ) : null}
          </MenuContent>
        </Menu>
      </div>
    ) : null

  // 思考等级：下拉，只列所选模型的等级；模型不支持时整体隐藏
  const thinkingEl =
    choices.length > 0 ? (
      <div className={cn(stacked && 'space-y-1')}>
        {stacked ? <p className="text-xs font-medium text-fg-subtle">{t('options.thinking')}</p> : null}
        <Menu>
          <MenuTrigger asChild>
            <button type="button" disabled={disabled} title={titleFor('thinking') ?? thinking?.description ?? undefined} className={trigger('thinking')} data-testid={`${idPrefix}-thinking`} data-value={value.thinking ?? ''} data-pending={isPending('thinking') || undefined} aria-label={`${t('options.thinking')}: ${thinkingText}`}>
              <Brain className="size-3.5 shrink-0 text-fg-subtle" aria-hidden />
              <span className="truncate">{thinkingText}</span>
              <ChevronDown className="size-3.5 shrink-0 opacity-60" aria-hidden />
            </button>
          </MenuTrigger>
          <MenuContent className="w-60" align={rightAlign}>
            <MenuRadioGroup value={value.thinking ?? ''} onValueChange={(v) => onChange({ ...value, thinking: v })}>
              {choices.map((c) => (
                <MenuRadioItem key={c.id} value={c.id} testId={`${idPrefix}-thinking-${c.id}`}>
                  <span className="font-medium">{c.label || c.id}</span>
                  {c.description ? <span className="block text-xs text-fg-subtle">{c.description}</span> : null}
                </MenuRadioItem>
              ))}
            </MenuRadioGroup>
          </MenuContent>
        </Menu>
      </div>
    ) : null

  // 权限模式
  const modeEl =
    modes.length > 0 ? (
      <div className={cn(stacked && 'space-y-1')}>
        {stacked ? <p className="text-xs font-medium text-fg-subtle">{t('options.mode')}</p> : null}
        <Menu>
          <MenuTrigger asChild>
            <button
              type="button"
              disabled={disabled}
              title={titleFor('mode')}
              className={cn(
                trigger('mode'),
                // 排队中时文字统一用浅色，风险只靠背景 / 边框和图标表达
                mode?.risk === 'dangerous' && (stacked ? 'border-danger bg-danger-subtle hover:bg-danger-subtle' : 'bg-danger-subtle hover:bg-danger-subtle'),
                mode?.risk === 'dangerous' && !isPending('mode') && (stacked ? 'text-danger' : 'text-danger hover:text-danger'),
                mode?.risk === 'safe' && stacked && 'border-success/60',
                mode?.risk === 'safe' && !isPending('mode') && (stacked ? 'text-success' : 'text-success hover:text-success'),
              )}
              data-testid={`${idPrefix}-mode`}
              data-value={value.mode ?? ''}
              data-risk={mode?.risk}
              data-pending={isPending('mode') || undefined}
              aria-label={`${t('options.mode')}: ${modeText}${modeRisk}`}
            >
              <RiskIcon risk={mode?.risk} />
              <span className="truncate">{modeText}</span>
              <ChevronDown className="size-3.5 shrink-0 opacity-60" aria-hidden />
            </button>
          </MenuTrigger>
          <MenuContent className="w-72">
            <MenuRadioGroup value={value.mode ?? ''} onValueChange={pickMode}>
              {modes.map((m) => {
                const forbidden = !!dangerousForbidden && m.risk === 'dangerous'
                return (
                  <MenuRadioItem key={m.id} value={m.id} disabled={forbidden} testId={`${idPrefix}-mode-${m.id}`}>
                    <span className="flex items-center gap-1.5">
                      <RiskIcon risk={m.risk} />
                      <span className={cn('font-medium', m.risk === 'dangerous' && 'text-danger')}>{m.label}</span>
                      {m.default ? <Chip tone="accent">{t('options.default')}</Chip> : null}
                    </span>
                    {m.description ? <span className="block text-xs text-fg-subtle">{m.description}</span> : null}
                    {forbidden ? <span className="block text-xs text-warning">{t('options.dangerForbidden')}</span> : null}
                  </MenuRadioItem>
                )
              })}
            </MenuRadioGroup>
          </MenuContent>
        </Menu>
      </div>
    ) : null

  // 其余 agent 特定选项：折叠进「更多」；触发按钮上标出有几项不是 agent 默认值
  const changedIds = new Set(activeOptionsOf(agent, value.options).map((o) => o.id))
  const changedCount = changedIds.size
  const moreEl =
    extra.length > 0 ? (
      <Popover.Root>
        <Popover.Trigger asChild>
          <button type="button" disabled={disabled} title={titleFor('more')} className={trigger('more')} data-testid={`${idPrefix}-more`} data-pending={isPending('more') || undefined} aria-label={changedCount > 0 ? t('options.moreChanged', { count: changedCount }) : undefined}>
            <SlidersHorizontal className="size-3.5 text-fg-subtle" aria-hidden />
            {t('options.more')}
            {changedCount > 0 ? <Chip tone="accent">{changedCount}</Chip> : null}
          </button>
        </Popover.Trigger>
        <Popover.Portal>
          <Popover.Content align="start" sideOffset={6} collisionPadding={8} className="z-50 max-h-[var(--radix-popover-content-available-height)] w-80 space-y-3 overflow-y-auto rounded-lg border border-border bg-surface p-3 shadow-pop">
            {extra.map((o) => (
              <OptionControl key={o.id} option={o} value={value.options[o.id]} changed={changedIds.has(o.id)} onChange={(v) => onChange({ ...value, options: { ...value.options, [o.id]: v } })} />
            ))}
          </Popover.Content>
        </Popover.Portal>
      </Popover.Root>
    ) : null

  // 斜杠命令：agent 没报命令（Codex、ACP、旧 daemon）或调用方不接就不显示；和「更多」无关，没有额外选项时也在
  const commands = agent.commands ?? []
  const commandsEl = onInsertCommand && commands.length > 0 ? <CommandsControl agentLabel={agent.label} commands={commands} stacked={stacked} idPrefix={idPrefix} onInsert={onInsertCommand} /> : null

  return (
    <div className={cn('flex', stacked ? 'flex-col items-stretch gap-2' : 'flex-wrap items-center gap-x-1 gap-y-1')} data-testid={`${idPrefix}-controls`}>
      {stacked ? (
        <>
          {left}
          {right}
          {modelEl}
          {thinkingEl}
          {modeEl}
          {moreEl}
          {commandsEl}
        </>
      ) : (
        <>
          <div className="flex min-w-0 flex-wrap items-center gap-1">
            {left}
            {modeEl}
            {moreEl}
            {commandsEl}
          </div>
          <div className="ml-auto flex min-w-0 flex-wrap items-center justify-end gap-1">
            {right}
            {modelEl}
            {thinkingEl}
          </div>
        </>
      )}

      <Dialog open={customOpen} onOpenChange={setCustomOpen} title={t('options.customModelTitle')} closeLabel={t('common.close')}>
        <form
          className="space-y-3"
          onSubmit={(e) => {
            e.preventDefault()
            const id = custom.trim()
            if (!id) return
            addCustom(customKey, id)
            pickModel(id)
            setCustom('')
            setCustomOpen(false)
          }}
        >
          <Input value={custom} onChange={(e) => setCustom(e.target.value)} placeholder="model-id" autoFocus autoCapitalize="off" spellCheck={false} aria-label={t('options.customModelTitle')} data-testid={`${idPrefix}-model-custom-input`} />
          <p className="text-xs text-fg-subtle">{t('options.customModelHint')}</p>
          <div className="flex justify-end">
            <Button type="submit" variant="primary" disabled={!custom.trim()}>
              {t('options.use')}
            </Button>
          </div>
        </form>
      </Dialog>

      <Dialog open={!!pendingDanger} onOpenChange={(o) => !o && setPendingDanger(null)} title={t('options.dangerTitle', { mode: pendingDanger?.label ?? '' })} closeLabel={t('common.close')} testId="danger-confirm">
        <div className="space-y-4">
          <div className="flex items-start gap-3 rounded-md border border-danger/40 bg-danger-subtle p-3 text-sm text-danger">
            <ShieldAlert className="mt-0.5 size-5 shrink-0" aria-hidden />
            <p>{pendingDanger?.description || t('options.dangerBody')}</p>
          </div>
          <p className="text-sm text-fg-muted">{t('options.dangerHint')}</p>
          <div className="flex justify-end gap-2">
            <Button variant="outline" onClick={() => setPendingDanger(null)}>
              {t('common.cancel')}
            </Button>
            <Button
              variant="danger"
              data-testid="danger-confirm-submit"
              onClick={() => {
                if (pendingDanger) onChange({ ...value, mode: pendingDanger.id })
                setPendingDanger(null)
              }}
            >
              {t('options.dangerConfirm')}
            </Button>
          </div>
        </div>
      </Dialog>
    </div>
  )
}

/** 命令至少有这么多条（多于 8 条）才显示筛选框。 */
const COMMAND_FILTER_MIN = 9

/** 命令是否匹配筛选词：名称、参数提示、说明，不分大小写。 */
function matchesCommand(c: CommandInfo, q: string): boolean {
  return [c.name, c.argument_hint, c.description].some((x) => x?.toLowerCase().includes(q))
}

/** 斜杠命令：图标按钮 + 弹层（用法说明、筛选、按名称排序的命令列表）；点命令把它交给调用方并关闭弹层。 */
function CommandsControl({ agentLabel, commands, stacked, idPrefix, onInsert }: { agentLabel: string; commands: CommandInfo[]; stacked: boolean; idPrefix: string; onInsert: (name: string, known: readonly string[]) => void }) {
  const { t } = useTranslation()
  const titleId = useId()
  const [open, setOpen] = useState(false)
  const [query, setQuery] = useState('')
  // 选了命令之后焦点归输入框（调用方负责）：弹层关闭时 Radix 默认把焦点还给触发按钮，而且晚于调用方的聚焦，要拦掉
  const picked = useRef(false)
  const sorted = useMemo(() => [...commands].sort((a, b) => a.name.localeCompare(b.name)), [commands])
  const known = useMemo(() => commands.map((c) => c.name), [commands])
  const q = query.trim().toLowerCase()
  const shown = q ? sorted.filter((c) => matchesCommand(c, q)) : sorted
  const label = t('options.commands')
  return (
    <Popover.Root
      open={open}
      onOpenChange={(o) => {
        setOpen(o)
        if (!o) setQuery('')
      }}
    >
      <Popover.Trigger asChild>
        <button type="button" className={optionTrigger(stacked)} title={stacked ? undefined : label} aria-label={label} data-testid={`${idPrefix}-commands`}>
          <SquareSlash className="size-3.5 shrink-0 text-fg-subtle" aria-hidden />
          {stacked ? <span className="flex-1 text-left">{label}</span> : null}
        </button>
      </Popover.Trigger>
      <Popover.Portal>
        <Popover.Content align="start" sideOffset={6} collisionPadding={8} className="z-50 max-h-[var(--radix-popover-content-available-height)] w-80 space-y-2 overflow-y-auto rounded-lg border border-border bg-surface p-3 shadow-pop"
          aria-labelledby={titleId}
          onCloseAutoFocus={(e) => {
            if (!picked.current) return
            picked.current = false
            e.preventDefault()
          }}
          data-testid={`${idPrefix}-commands-popover`}
        >
          <h3 id={titleId} className="text-sm font-semibold">{t('options.commandsTitle', { agent: agentLabel })}</h3>
          <p className="text-xs text-fg-subtle">{t('options.commandsHelp', { agent: agentLabel })}</p>
          <p className="text-xs text-fg-subtle">{t('options.commandsBusy')}</p>
          <p className="text-xs text-fg-subtle">{t('options.commandsSource')}</p>
          {commands.length >= COMMAND_FILTER_MIN ? <Input value={query} onChange={(e) => setQuery(e.target.value)} placeholder={t('options.commandsFilter')} aria-label={t('options.commandsFilter')} autoCapitalize="off" spellCheck={false} data-testid={`${idPrefix}-commands-filter`} /> : null}
          {shown.length === 0 ? (
            <p className="py-2 text-center text-xs text-fg-subtle" data-testid={`${idPrefix}-commands-empty`}>
              {t('options.commandsNone')}
            </p>
          ) : (
            <ul className="-mx-1 space-y-0.5">
              {shown.map((c) => (
                <li key={c.name}>
                  <button
                    type="button"
                    className="block w-full rounded-md px-2 py-1.5 text-left hover:bg-bg-hover focus-visible:bg-bg-hover"
                    data-testid={`${idPrefix}-command-${c.name}`}
                    onClick={() => {
                      picked.current = true
                      onInsert(c.name, known)
                      setOpen(false)
                      setQuery('')
                    }}
                  >
                    <span className="flex flex-wrap items-baseline gap-x-1.5">
                      <span className="font-mono text-[0.8125rem] font-medium">/{c.name}</span>
                      {c.argument_hint ? <span className="font-mono text-xs text-fg-subtle">{c.argument_hint}</span> : null}
                    </span>
                    {c.description ? <span className="line-clamp-2 block text-xs text-fg-subtle">{c.description}</span> : null}
                  </button>
                </li>
              ))}
            </ul>
          )}
        </Popover.Content>
      </Popover.Portal>
    </Popover.Root>
  )
}

function RiskIcon({ risk }: { risk: ModeInfo['risk'] | undefined }) {
  const { t } = useTranslation()
  if (risk === 'dangerous') return <ShieldAlert className="size-3.5 shrink-0 text-danger" aria-label={t('options.risk.dangerous')} />
  if (risk === 'safe') return <ShieldCheck className="size-3.5 shrink-0 text-success" aria-label={t('options.risk.safe')} />
  return <ShieldHalf className="size-3.5 shrink-0 text-fg-subtle" aria-hidden />
}

function OptionControl({ option, value, changed, onChange }: { option: ConfigOption; value: unknown; changed: boolean; onChange: (v: unknown) => void }) {
  const { t } = useTranslation()
  const id = `opt-${option.id}`
  const descId = useId()
  const [open, setOpen] = useState(false)
  const label = option.label
  const description = option.description
  // 说明默认收起：ⓘ 按钮就地展开（手机、键盘、读屏都能用），不用悬停提示
  const infoButton = description ? (
    <button
      type="button"
      className="-my-1 ml-1 inline-flex size-6 shrink-0 items-center justify-center rounded-sm text-fg-subtle hover:text-fg"
      aria-expanded={open}
      aria-controls={descId}
      aria-label={t('options.aboutOption', { label })}
      onClick={() => setOpen((v) => !v)}
      data-testid={`option-extra-${option.id}-info`}
    >
      <Info className="size-3.5" aria-hidden />
    </button>
  ) : null
  const descEl = description ? (
    <p id={descId} hidden={!open} className="mt-1 text-xs text-fg-subtle" data-testid={`option-extra-${option.id}-description`}>
      {description}
    </p>
  ) : null
  const labelEl = (
    <span className="flex min-w-0 items-center gap-1">
      <label htmlFor={id} className="text-sm font-medium">
        {label}
      </label>
      {infoButton}
      {/* 和「更多」按钮上的计数对应：哪几项不是 agent 默认值（默认开着的开关被关掉，看上去和「没选」一样） */}
      {changed ? (
        <Chip tone="accent" title={t('options.changedHint')} testId={`option-extra-${option.id}-changed`}>
          {t('options.changed')}
        </Chip>
      ) : null}
    </span>
  )
  if (option.kind === 'bool') {
    return (
      <div data-testid={`option-extra-${option.id}`}>
        <div className="flex items-center justify-between gap-3">
          {labelEl}
          <Switch id={id} label={label} checked={value === true} onCheckedChange={onChange} describedBy={description ? descId : undefined} />
        </div>
        {descEl}
      </div>
    )
  }
  // 带 choices 的 text 选项（值不限于列表，如 Claude Code 的 advisor）：和 select 一样画成下拉；当前值不在列表里就补一项，别悄悄显示成别的
  if (option.kind === 'select' || (option.kind === 'text' && (option.choices ?? []).length > 0)) {
    const choices = option.choices ?? []
    const current = typeof value === 'string' ? value : ''
    const stale = option.kind === 'text' && current !== '' && !choices.some((c) => c.id === current)
    return (
      <div data-testid={`option-extra-${option.id}`}>
        {labelEl}
        {descEl}
        <Select className="mt-1" id={id} value={current} onChange={(e) => onChange(e.target.value)}>
          {stale ? <option value={current}>{current}</option> : null}
          {choices.map((c) => (
            <option key={c.id} value={c.id}>
              {c.label}
            </option>
          ))}
        </Select>
      </div>
    )
  }
  return (
    <div data-testid={`option-extra-${option.id}`}>
      {labelEl}
      {descEl}
      <Input className="mt-1" id={id} value={typeof value === 'string' ? value : ''} onChange={(e) => onChange(e.target.value)} />
    </div>
  )
}
