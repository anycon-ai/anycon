import { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import type { TFunction } from 'i18next'
import type { AgentListResult, ConfigItem, NodeConfigResult, NodeGetConfigParams, NodeSetConfigParams, OwnerConfirm } from '@/protocol'
import { describeError } from '@/lib/errors'
import { warnOnError } from '@/lib/log'
import { unreachableText } from '@/lib/unreachable'
import { rpc } from '@/transport/instance'
import { RpcCallError } from '@/transport/rpcClient'
import { refreshNodeInfo } from '@/features/spaces/manage'
import { useNodes } from '@/stores/nodes'
import { CopyCommand } from '@/components/CopyCommand'
import { toast } from '@/stores/ui'
import { Button } from '@/ui/Button'
import { Input } from '@/ui/Field'
import { Card, SectionTitle, Skeleton, Switch } from '@/ui/Misc'
import { canManageJudge } from './judgeBackends'
import { ListEditor } from './ListEditor'
import { OwnerPasswordDialog } from './OwnerPasswordDialog'
import { ownerFailure, type OwnerFailure, type OwnerOutcome } from './ownerConfirm'
import { agentKeyOf, envNames, formatLimitDuration, initialDrafts, isAgentTabKey, isChanged, isWorkspaceTabKey, localProblem, mergeDrafts, sectionOf, toWire, type Draft, type LimitProblem } from './limits'
import { Select, SelectOption } from '@/ui/Select'

/** Twin 标签管的键：判断后端（`judge.*`）和 Twin 开关（`twin.*`）。 */
export const isTwinKey = (key: string): boolean => key.startsWith('judge.') || key.startsWith('twin.')
/** Agent 标签各卡片管的键：按 agent 的设置（`agents.<id>.*`，ADR-64）；共用的探测间隔在标签顶部。 */
export const isAgentKey = isAgentTabKey
/** Workspace 标签管的键：工作区目录、回收站 / 草稿的保留、worktree 复制文件的上限。 */
export const isWorkspaceKey = isWorkspaceTabKey
/** 「限制」标签管的键：agent 和 Workspace 的除外；节点支持 Twin 时用后一个，再除去 Twin 标签的。 */
export const isLimitsKey = (key: string): boolean => !isAgentKey(key) && !isWorkspaceKey(key)
export const isLimitsKeyBesideTwin = (key: string): boolean => isLimitsKey(key) && !isTwinKey(key)

/** 嵌在别的卡片里时（Agent 卡片）的标题和说明：只在有项的时候显示。 */
export type EmbeddedHeading = { title: string; hint: string }

type Load = { status: 'loading' } | { status: 'ready'; items: ConfigItem[]; owner: OwnerConfirm | null } | { status: 'error'; error: unknown }

/** agent 开 / 关之后重读一次 agent 列表（和「重新检测」同一个结果的落点）。 */
async function refreshAgents(nodeId: string): Promise<void> {
  const res = await rpc().request<AgentListResult>(nodeId, 'agent.list', {})
  if (!res.not_modified) useNodes.getState().setAgents(nodeId, res.agents, res.etag)
}

/** 这几个原因表示「节点上的状态和这个页面不一致了」（被环境变量接管、开关已被别处放宽……）：重新读一遍。 */
const STALE_REASONS = new Set(['env_override', 'tighten_only', 'local_only', 'not_editable'])

/**
 * 「限制」和「Twin」两个标签共用的配置表单（docs/spec/web.md § 4.8，ADR-43）：`node.get_config` 列出能远程看的配置项，
 * `include` 选出这个标签管的键，按类型和约束渲染；保存时只把改过的项放进一次 `node.set_config`，节点整体校验、整体写入，
 * 所以出错时一项都没改，错误按项显示在对应的输入框下面。安全相关的项（`tighten_only`）：收紧随便改，放宽要节点口令——
 * 不在客户端判断什么算放宽，先提交，daemon 回 `owner_required` 再弹口令对话框、带上口令重新提交同一批改动；
 * 旧 daemon（结果里没有 `owner_confirm`）开关关着时禁用，只能在机器上用 `anycon config set` 打开。被环境变量覆盖的项只读并说明原因。
 * `prefix` 是外层容器（`<prefix>-tab`）、保存 / 放弃按钮和离线、出错提示的 testid 前缀；每一行的 testid 不随标签变。`include` 要是稳定引用（模块级函数或 useCallback）。
 * `refetchKey`：变了就重读一次——判断后端增删后，`judge.*` 的可选项和值要跟着变。只保留用户改过的草稿，其余取节点的新值（见 `mergeDrafts`）。
 * `embedded`：嵌在别的卡片里（Agent 卡片的按 agent 设置）——不分段、不套卡片，不显示离线和加载占位；节点没列出任何匹配的项
 * （旧 daemon）就什么都不渲染，标题也不出现。
 */
export function ConfigItemsForm({ nodeId, include, prefix, embedded, refetchKey, onDirtyChange }: { nodeId: string; include: (key: string) => boolean; prefix: string; embedded?: EmbeddedHeading; refetchKey?: string; onDirtyChange?: (dirty: boolean) => void }) {
  const { t } = useTranslation()
  const entry = useNodes((s) => s.byId[nodeId])
  const offline = entry?.conn !== 'ready'
  const [load, setLoad] = useState<Load>({ status: 'loading' })
  const [drafts, setDrafts] = useState<Record<string, Draft>>({})
  const [errors, setErrors] = useState<Record<string, string>>({})
  /** 用户离开过的输入框：本地检查的错误只在离开之后显示，不在第一次输入时就报（清空时长框再写 `2m` 的中途不算错）。 */
  const [touched, setTouched] = useState<Record<string, true>>({})
  const [saving, setSaving] = useState(false)
  const [ownerPrompt, setOwnerPrompt] = useState<OwnerFailure | null>(null)
  // 最近一次从节点读到的全部项：重读时拿它判断哪些草稿是用户改过的
  const serverItems = useRef<ConfigItem[]>([])

  // 整份配置都进 state（`node.set_config` 回的也是整份），只在这里按 `include` 取本标签的项；没渲染的项不参与保存
  const items = useMemo(() => (load.status === 'ready' ? load.items.filter((i) => include(i.key)) : []), [load, include])

  const fetchItems = useCallback(
    async (keepDrafts: boolean): Promise<void> => {
      const params: NodeGetConfigParams = { extended: true }
      const res = await rpc().request<NodeConfigResult>(nodeId, 'node.get_config', params)
      const prev = serverItems.current
      serverItems.current = res.items
      setLoad({ status: 'ready', items: res.items, owner: res.owner_confirm ?? null })
      setDrafts((cur) => (keepDrafts ? mergeDrafts(prev, res.items, cur) : initialDrafts(res.items)))
    },
    [nodeId],
  )

  useEffect(() => {
    if (offline) return
    let alive = true
    fetchItems(false).catch((error: unknown) => {
      console.warn('anycon: could not read the node config', error)
      if (alive) setLoad({ status: 'error', error })
    })
    return () => {
      alive = false
    }
  }, [offline, fetchItems])

  const firstKey = useRef(refetchKey)
  useEffect(() => {
    if (offline || firstKey.current === refetchKey) return
    firstKey.current = refetchKey
    fetchItems(true).catch(warnOnError('refresh the node config'))
  }, [refetchKey, offline, fetchItems])

  const edit = (itemKey: string, value: Draft): void => {
    setDrafts((d) => ({ ...d, [itemKey]: value }))
    setErrors((e) => {
      if (!(itemKey in e)) return e
      const rest = { ...e }
      delete rest[itemKey]
      return rest
    })
  }

  // 只看改过的、能改的项：没碰过的项就算当前值不在约束之内（手写的 config.toml）也不拦着保存别的
  const dirty = items.filter((i) => i.editable !== 'no' && i.key in drafts && isChanged(i, drafts[i.key]!))
  const problems: Record<string, LimitProblem> = {}
  for (const i of dirty) {
    const p = localProblem(i, drafts[i.key]!)
    if (p) problems[i.key] = p
  }
  // 有没保存的改动时告诉外面（Agent 卡片收起时据此在卡头标出来）
  const anyDirty = dirty.length > 0
  useEffect(() => onDirtyChange?.(anyDirty), [anyDirty, onDirtyChange])
  const canSave = !offline && !saving && dirty.length > 0 && Object.keys(problems).length === 0

  const touch = (itemKey: string): void => setTouched((cur) => (cur[itemKey] ? cur : { ...cur, [itemKey]: true }))

  const reset = (): void => {
    setDrafts(initialDrafts(items))
    setErrors({})
    setTouched({})
  }

  /** 提交这批改动；`password` 是主人确认的口令（第一次不带，daemon 要了才带）。返回给口令对话框的结果。 */
  const submit = async (password?: string): Promise<OwnerOutcome> => {
    const changes = dirty.map((i) => ({ key: i.key, value: toWire(i, drafts[i.key]!) }))
    setSaving(true)
    setErrors({})
    try {
      const params: NodeSetConfigParams = { changes, extended: true, ...(password !== undefined ? { password } : {}) }
      const res = await rpc().request<NodeConfigResult>(nodeId, 'node.set_config', params)
      serverItems.current = res.items
      setLoad({ status: 'ready', items: res.items, owner: res.owner_confirm ?? null })
      setDrafts(initialDrafts(res.items))
      setOwnerPrompt(null)
      setTouched({})
      toast.success(t('nodeSettings.limits.saved'))
      // 刷新 node.info，让空间、判断后端以及 Twin 和镜像的开关提示跟着设置更新。
      if (changes.some((c) => c.key === 'hub.group' || c.key === 'hub.name' || c.key.startsWith('judge.') || c.key.startsWith('twin.') || c.key.startsWith('mirror.'))) refreshNodeInfo(nodeId).catch(warnOnError('refresh node.info after changing node settings'))
      // agent 开 / 关之后，Agent 标签里的列表也要跟着变
      if (changes.some((c) => c.key.endsWith('.enabled') && agentKeyOf(c.key))) refreshAgents(nodeId).catch(warnOnError('refresh the agent list after enabling or disabling an agent'))
      return 'done'
    } catch (e) {
      const owner = ownerFailure(e)
      if (owner) {
        // 放宽类的改动要节点口令：什么都没写。弹口令对话框（已经开着就更新里面的说明）
        setOwnerPrompt(owner)
        return owner
      }
      const rpcError = e instanceof RpcCallError && e.kind === 'rpc' && (e.code === 'invalid' || e.code === 'forbidden') ? e : null
      const bad = rpcError ? items.find((i) => i.key === rpcError.field) : undefined
      if (rpcError && bad) {
        setErrors({ [bad.key]: serverMessage(bad, load.status === 'ready' ? load.owner : null, rpcError.code, rpcError.reason, t) })
        // 节点上的状态变了（环境变量接管了这个键、开关被改回……）：刷新项目列表，保留用户填的
        if (rpcError.reason && STALE_REASONS.has(rpcError.reason)) fetchItems(true).catch(warnOnError('refresh the node config'))
      } else {
        toast.error(describeError(e, t))
      }
      setOwnerPrompt(null)
      return 'done'
    } finally {
      setSaving(false)
    }
  }
  const save = (): void => void submit()
  const owner = load.status === 'ready' ? load.owner : null

  const sections = useMemo(() => {
    const order: string[] = []
    const bySection: Record<string, ConfigItem[]> = {}
    for (const i of items) {
      const s = sectionOf(i.key)
      if (!bySection[s]) {
        bySection[s] = []
        order.push(s)
      }
      bySection[s]!.push(i)
    }
    return order.map((s) => ({ name: s, items: bySection[s]! }))
  }, [items])

  const rows = (list: ConfigItem[], flush: boolean): React.ReactNode =>
    list.map((item) => (
      <LimitRow
        key={item.key}
        item={item}
        owner={owner}
        judgeManaged={canManageJudge(entry?.info)}
        draft={drafts[item.key] ?? ''}
        disabled={offline || saving}
        // 「保存」照样在有错时禁用（canSave 看的是全部 problems）；错误文字等用户离开这个框再显示。
        // 列表编辑器没有「离开输入框」这一步（条目是一条条加进去的），它的错误直接显示
        problem={touched[item.key] || item.kind === 'list' ? (problems[item.key] ?? null) : null}
        serverError={errors[item.key]}
        onChange={(v) => edit(item.key, v)}
        onBlur={() => touch(item.key)}
        flush={flush}
      />
    ))

  const actions = (size: 'sm' | undefined): React.ReactNode => (
    <div className="space-y-2">
      {Object.keys(errors).length > 0 ? (
        <p className="text-sm text-danger" role="alert" data-testid={`${prefix}-not-saved`}>
          {t('nodeSettings.limits.notSaved')}
        </p>
      ) : null}
      <div className="flex gap-2">
        <Button variant="primary" size={size} onClick={save} disabled={!canSave} loading={saving} data-testid={`${prefix}-save`}>
          {t('common.save')}
        </Button>
        <Button variant="outline" size={size} onClick={reset} disabled={saving || dirty.length === 0} data-testid={`${prefix}-reset`}>
          {t('nodeSettings.limits.discard')}
        </Button>
      </div>
    </div>
  )

  const ownerDialog = <OwnerPasswordDialog nodeId={nodeId} failure={ownerPrompt} onClose={() => setOwnerPrompt(null)} onSubmit={submit} />

  if (embedded) {
    if (items.length === 0) return null
    return (
      <div className="space-y-3" data-testid={`${prefix}-tab`}>
        <div>
          <h4 className="text-sm font-medium">{embedded.title}</h4>
          <p className="text-xs text-fg-subtle">{embedded.hint}</p>
        </div>
        <div className="divide-y divide-border">{rows(items, true)}</div>
        {actions('sm')}
        {ownerDialog}
      </div>
    )
  }

  return (
    <div className="space-y-6" data-testid={`${prefix}-tab`}>
      {offline ? (
        <p className="text-sm text-fg-subtle" data-testid={`${prefix}-offline`}>
          {unreachableText(t, entry?.conn, 'nodeSettings.limits.offline')}
        </p>
      ) : null}
      {load.status === 'loading' && !offline ? <Skeleton className="h-40 w-full" /> : null}
      {load.status === 'error' && !offline ? (
        <p className="text-sm text-danger" data-testid={`${prefix}-error`}>
          {describeError(load.error, t)}
        </p>
      ) : null}

      {sections.map((sec) => (
        <section key={sec.name} data-testid={`limits-section-${sec.name}`}>
          <SectionTitle>{t(`nodeSettings.limits.sections.${sec.name}`, { defaultValue: sec.name })}</SectionTitle>
          <Card className="divide-y divide-border">{rows(sec.items, false)}</Card>
        </section>
      ))}

      {sections.length > 0 ? actions(undefined) : null}
      {ownerDialog}
    </div>
  )
}

function LimitRow({ item, owner, judgeManaged, draft, disabled, problem, serverError, onChange, onBlur, flush }: { item: ConfigItem; owner: OwnerConfirm | null; judgeManaged: boolean; draft: Draft; disabled: boolean; problem: LimitProblem | null; serverError: string | undefined; onChange: (v: Draft) => void; onBlur: () => void; flush: boolean }) {
  const { t } = useTranslation()
  const id = `limit-${item.key}`
  // 按 agent 的键每个 agent 一个，文案按最后一段取（`agentKeys.start_timeout`），不按完整的键
  const agentKey = agentKeyOf(item.key)
  const textKey = agentKey ? `nodeSettings.limits.agentKeys.${agentKey.tail}` : `nodeSettings.limits.keys.${item.key}`
  const label = t(`${textKey}.label`, { defaultValue: agentKey?.tail ?? item.key })
  // 有主人确认的节点上，放宽要节点口令：这类项的说明有专门的一份（`hintOwner`）；旧节点用原来的说明
  const plainHint = t(`${textKey}.hint`, { defaultValue: '' })
  const hint = owner ? t(`${textKey}.hintOwner`, { defaultValue: plainHint }) : plainHint
  const readOnly = item.editable === 'no'
  // 只能收紧的开关：旧 daemon（没有主人确认）上，关着就禁用，想打开要在机器上运行 `anycon config set`；
  // 新 daemon 上照常能开，打开时由 daemon 要节点口令
  const tightenLocked = item.editable === 'tighten_only' && item.kind === 'bool' && item.value === false && owner === null
  // 远程只能关掉的开关（`mirror.checks`，docs/spec/daemon.md § 30.22）：关着时不能在这里打开，节点口令也不行
  const localOnly = item.editable === 'local_only' && !item.env_override
  const off = disabled || readOnly || tightenLocked || (item.editable === 'local_only' && item.value !== true)
  const shown = serverError ?? (problem ? problemMessage(item, problem, t) : undefined)
  const range = rangeHint(item, t)
  const judgeLocal = item.key.startsWith('judge.') && item.options?.length === 1 && item.options[0] === ''
  const tighten = item.editable === 'tighten_only' && !item.env_override ? tightenNote(item, owner, t) : ''
  const hintId = `${id}-hint`
  const rangeId = `${id}-range`
  const tightenId = `${id}-tighten`
  const errorId = `${id}-error`
  // 说明、范围、收紧说明和错误都连到输入框上，读屏聚焦时一起读；本地检查的错误不做 alert（它随输入变），节点回的错误才是
  const describedBy = [hint ? hintId : null, range ? rangeId : null, tighten ? tightenId : null, shown ? errorId : null].filter(Boolean).join(' ') || undefined

  let control: React.ReactNode
  switch (item.kind) {
    case 'bool':
      control = <Switch id={id} testId={id} label={label} checked={draft === true} disabled={off} onCheckedChange={onChange} />
      break
    case 'enum': {
      const options = item.options ?? []
      // 节点上的值不在选项里（比如手写的 `INFO`）：照样显示，免得下拉框悄悄显示成别的值
      const all = options.includes(String(draft)) ? options : [String(draft), ...options]
      control = (
        <Select id={id} data-testid={id} aria-label={label} aria-describedby={describedBy} className="w-auto" value={String(draft)} disabled={off} aria-invalid={shown ? true : undefined} onValueChange={onChange} onBlur={onBlur}>
          {all.map((o) => (
            <SelectOption key={o} value={o}>
              {item.key.startsWith('judge.') && o === '' ? t('nodeSettings.limits.judgeNone') : t(`nodeSettings.limits.options.${item.key}.${o}`, { defaultValue: o })}
            </SelectOption>
          ))}
        </Select>
      )
      break
    }
    case 'list':
      control = <ListEditor id={id} label={label} labelId={`${id}-label`} describedBy={describedBy} value={Array.isArray(draft) ? draft : []} max={item.max} disabled={off} invalid={!!shown} onChange={onChange} />
      break
    case 'int':
      control = <Input id={id} data-testid={id} aria-label={label} aria-describedby={describedBy} type="number" inputMode="numeric" step={1} min={item.min ?? undefined} max={item.max ?? undefined} className="w-28" value={String(draft)} disabled={off} aria-invalid={shown ? true : undefined} onChange={(e) => onChange(e.target.value)} onBlur={onBlur} />
      break
    default:
      control = <Input id={id} data-testid={id} aria-label={label} aria-describedby={describedBy} className={item.kind === 'duration' ? 'w-28' : 'w-44'} value={String(draft)} disabled={off} aria-invalid={shown ? true : undefined} onChange={(e) => onChange(e.target.value)} onBlur={onBlur} />
  }

  const stacked = item.kind === 'list'
  return (
    <div className={flush ? 'space-y-1.5 py-3 first:pt-0' : 'space-y-1.5 px-4 py-3'} data-testid="limit-row" data-key={item.key}>
      <div className={stacked ? 'space-y-2' : 'flex items-center justify-between gap-4'}>
        {stacked ? (
          <p className="text-sm font-medium" id={`${id}-label`}>
            {label}
          </p>
        ) : (
          <label htmlFor={id} className="min-w-0 text-sm font-medium">
            {label}
          </label>
        )}
        <div className={stacked ? '' : 'shrink-0'}>{control}</div>
      </div>
      {hint ? (
        <p className="text-xs text-fg-subtle" id={hintId}>
          {hint}
        </p>
      ) : null}
      {judgeLocal ? <p className="text-xs text-fg-subtle">{t(judgeManaged ? 'nodeSettings.limits.judgeLocalManaged' : 'nodeSettings.limits.judgeLocal')}</p> : null}
      {range ? (
        <p className="text-xs text-fg-subtle" id={rangeId}>
          {range}
        </p>
      ) : null}
      {item.env_override ? (
        <p className="text-xs text-warning" data-testid={`limit-env-${item.key}`}>
          {t('nodeSettings.limits.envOverride', { name: envNames(item.key) })}
        </p>
      ) : null}
      {tighten ? (
        <p className="text-xs text-fg-subtle" id={tightenId} data-testid={`limit-tighten-${item.key}`}>
          {tighten}
        </p>
      ) : null}
      {localOnly ? (
        <div className="space-y-1 text-xs text-fg-subtle" data-testid={`limit-local-${item.key}`}>
          <p>{t(item.value === true ? 'nodeSettings.limits.localOnlyOn' : 'nodeSettings.limits.localOnly')}</p>
          <CopyCommand command={`anycon config set ${item.key} true`} />
        </div>
      ) : null}
      {shown ? (
        <p className="text-xs text-danger" id={errorId} role={serverError ? 'alert' : undefined} data-testid={`limit-error-${item.key}`}>
          {shown}
        </p>
      ) : null}
    </div>
  )
}

/** 只能收紧的项下面的说明：新 daemon 说放宽要节点口令（口令还不能用时说明为什么）；旧 daemon 的开关说去机器上改，别的项没有说明（空串）。 */
function tightenNote(item: ConfigItem, owner: OwnerConfirm | null, t: TFunction): string {
  if (!owner) return item.kind === 'bool' ? t('nodeSettings.limits.tightenOnly', { command: `anycon config set ${item.key} true` }) : ''
  return t(`nodeSettings.limits.ownerNote.${owner.status}`)
}

function rangeHint(item: ConfigItem, t: TFunction): string {
  if (item.min == null || item.max == null) return ''
  if (item.kind === 'int') return t('nodeSettings.limits.rangeInt', { min: item.min, max: item.max })
  if (item.kind === 'duration') return t('nodeSettings.limits.rangeDuration', { min: formatLimitDuration(item.min), max: formatLimitDuration(item.max) })
  return ''
}

/** 本地校验没过时的说明。 */
function problemMessage(item: ConfigItem, problem: LimitProblem, t: TFunction): string {
  if (problem === 'format') return t(item.kind === 'int' ? 'nodeSettings.limits.errors.notInt' : 'nodeSettings.limits.errors.format')
  if (item.kind === 'int') return t('nodeSettings.limits.errors.rangeInt', { min: item.min ?? 0, max: item.max ?? 0 })
  if (item.kind === 'duration') return t('nodeSettings.limits.errors.rangeDuration', { min: formatLimitDuration(item.min ?? 0), max: formatLimitDuration(item.max ?? 0) })
  return t('nodeSettings.limits.errors.rangeText', { max: item.max ?? 0 })
}

/** `node.set_config` 回的 `invalid` / `forbidden` 里 `data.reason` 对应的说明。 */
function serverMessage(item: ConfigItem, owner: OwnerConfirm | null, code: string | undefined, reason: string | undefined, t: TFunction): string {
  switch (reason) {
    case 'env_override':
      return t('nodeSettings.limits.errors.envOverride', { name: envNames(item.key) })
    case 'tighten_only':
      // 只有旧 daemon（没有主人确认）会回这个原因，命令只对开关有意义
      return owner === null && item.kind === 'bool' ? t('nodeSettings.limits.errors.tightenOnly', { command: `anycon config set ${item.key} true` }) : t('nodeSettings.limits.errors.notEditable')
    case 'local_only':
      return t('nodeSettings.limits.errors.localOnly', { command: `anycon config set ${item.key} true` })
    case 'not_editable':
      return t('nodeSettings.limits.errors.notEditable')
    case 'range':
      return problemMessage(item, 'range', t)
    case 'type':
    case 'format':
      return problemMessage(item, 'format', t)
    default:
      return code === 'forbidden' ? t('nodeSettings.limits.errors.notEditable') : t('nodeSettings.limits.errors.format')
  }
}
