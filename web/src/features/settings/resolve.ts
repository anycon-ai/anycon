// 模型 / 思考 / 权限模式的取值逻辑（spec/web.md § 5）。全部由 AgentInfo 驱动，不内置任何 agent 知识。
//
// 默认值优先级（§ 5.4）：本浏览器对 (节点, agent) 上次用的值 → 节点上该 agent 的默认选项 → agent 自己的默认。
import type { AgentInfo, Choice, ClearableSetting, ConfigOption, ModelInfo, SessionSettings } from '@/protocol'

/** UI 里正在编辑的一组选项。thinking = null 表示所选模型不支持思考等级。 */
export interface Selection {
  model: string
  thinking: string | null
  mode: string | null
  options: Record<string, unknown>
}

/** 一份可能不完整 / 不再合法的候选值（来自 localStorage 或节点默认）。 */
export interface Candidate {
  model?: string | null
  thinking?: string | null
  mode?: string | null
  options?: Record<string, unknown> | null
}

export function findModel(agent: AgentInfo, id: string | null | undefined): ModelInfo | undefined {
  return id ? (agent.models ?? []).find((m) => m.id === id) : undefined
}

export function agentDefaultModel(agent: AgentInfo): ModelInfo | undefined {
  const models = agent.models ?? []
  return models.find((m) => m.default) ?? models[0]
}

export function thinkingChoices(agent: AgentInfo, modelId: string | null | undefined): Choice[] {
  return findModel(agent, modelId)?.thinking?.options ?? []
}

export function isDangerousMode(agent: AgentInfo, modeId: string | null | undefined): boolean {
  return (agent.modes ?? []).find((m) => m.id === modeId)?.risk === 'dangerous'
}

export function isValidModel(agent: AgentInfo, id: string | null | undefined): id is string {
  if (!id) return false
  return findModel(agent, id) !== undefined || agent.allow_custom_model === true
}

/** 所选模型的默认思考等级；模型不支持思考时 null。 */
export function defaultThinking(agent: AgentInfo, modelId: string | null | undefined): string | null {
  const t = findModel(agent, modelId)?.thinking
  if (!t || t.options.length === 0) return null
  if (t.default && t.options.some((o) => o.id === t.default)) return t.default
  return t.options[0]!.id
}

/**
 * 切换模型后让思考等级落在新模型的列表里。
 * 原等级仍然合法就保留；否则回落到新模型默认值（`adjusted = true`，UI 提示「思考等级已调整」）；新模型不支持思考则清空。
 */
export function reconcileThinking(
  agent: AgentInfo,
  modelId: string,
  current: string | null | undefined,
): { thinking: string | null; adjusted: boolean } {
  const choices = thinkingChoices(agent, modelId)
  if (choices.length === 0) return { thinking: null, adjusted: current != null }
  if (current && choices.some((c) => c.id === current)) return { thinking: current, adjusted: false }
  return { thinking: defaultThinking(agent, modelId), adjusted: current != null }
}

/** `ConfigOption.default` 是 `unknown`：必须和选项的 kind 对得上才采用，对不上（daemon / agent 给了奇怪的值）就用该 kind 的兜底值。 */
function optionDefault(o: ConfigOption): unknown {
  if (o.default !== undefined && validOption(o, o.default)) return o.default
  if (o.kind === 'bool') return false
  if (o.kind === 'select') return o.choices?.[0]?.id ?? ''
  return ''
}

function validOption(o: ConfigOption, v: unknown): boolean {
  switch (o.kind) {
    case 'bool':
      return typeof v === 'boolean'
    case 'text':
      return typeof v === 'string'
    case 'select':
      return typeof v === 'string' && (o.choices ?? []).some((c) => c.id === v)
  }
}

/** 每个选项的 agent 默认值。 */
export function agentDefaultOptions(agent: AgentInfo): Record<string, unknown> {
  const out: Record<string, unknown> = {}
  for (const o of agent.options ?? []) out[o.id] = optionDefault(o)
  return out
}

/** 会话里不是默认值的一个 agent 选项（信息面板显示用）。`text` 是选项值的文字：选项列表里有的用选项名，否则原样。 */
export interface ActiveOption {
  id: string
  label: string
  value: boolean | string
  text?: string
}

/**
 * 会话 settings 里不是 agent 默认值的选项，按 agent 声明的顺序。类型不对的值、`text` 的空串不算（adapter 当成没设）。
 */
export function activeOptions(agent: AgentInfo, s: SessionSettings | null | undefined): ActiveOption[] {
  return activeOptionsOf(agent, s?.options)
}

/** 同 `activeOptions`，输入是选项取值表（输入框里正在编辑的 `Selection.options` 也能用）；没设置（`undefined`）的算默认值。 */
export function activeOptionsOf(agent: AgentInfo, options: Record<string, unknown> | null | undefined): ActiveOption[] {
  const out: ActiveOption[] = []
  for (const o of agent.options ?? []) {
    const v = options?.[o.id]
    if ((typeof v !== 'boolean' && typeof v !== 'string') || v === '' || !validOption(o, v) || v === optionDefault(o)) continue
    const text = typeof v === 'string' ? ((o.choices ?? []).find((c) => c.id === v)?.label ?? v) : undefined
    out.push({ id: o.id, label: o.label, value: v, text })
  }
  return out
}

/**
 * 解析新建会话的初始选项。按优先级逐项校验（通常是 [lastUsed, nodeDefaults]），
 * 不合法的字段跳到下一个来源，最后落到 agent 自己的默认。
 */
export function resolveDefaults(agent: AgentInfo, candidates: Array<Candidate | null | undefined>, { excludeDangerous = false } = {}): Selection {
  const cs = candidates.filter((c): c is Candidate => !!c)
  const model = cs.map((c) => c.model).find((m) => isValidModel(agent, m)) ?? agentDefaultModel(agent)?.id ?? ''

  // 思考等级跟着最终选中的模型走：来自哪个来源都可以，只要对该模型合法。
  const choices = thinkingChoices(agent, model)
  let thinking: string | null = null
  if (choices.length > 0) {
    thinking = cs.map((c) => c.thinking).find((t) => t != null && choices.some((o) => o.id === t)) ?? defaultThinking(agent, model)
  }

  // 节点配置的 default_mode 也会反映到 default 标记。没有保存值或默认标记时，只用非危险模式兜底。
  const modes = (agent.modes ?? []).filter((m) => !excludeDangerous || m.risk !== 'dangerous')
  const mode =
    cs.map((c) => c.mode).find((id) => id != null && modes.some((m) => m.id === id)) ??
    modes.find((m) => m.default)?.id ??
    modes.find((m) => m.risk !== 'dangerous')?.id ??
    null

  const options = agentDefaultOptions(agent)
  for (const c of cs.toReversed()) {
    for (const o of agent.options ?? []) {
      const v = c.options?.[o.id]
      if (v !== undefined && validOption(o, v)) options[o.id] = v
    }
  }

  return { model, thinking, mode, options }
}

/** 把选择变成 `session.create` / `session.set_settings` 的 settings。 */
export function toSessionSettings(sel: Selection): SessionSettings {
  const s: SessionSettings = {}
  // 模型列表为空（比如 Codex 还没登录、拿不到 model/list）时没有可选的模型：不发 model，让 agent 用自己的默认
  if (sel.model) s.model = sel.model
  if (sel.thinking) s.thinking = sel.thinking
  if (sel.mode) s.mode = sel.mode
  if (Object.keys(sel.options).length > 0) s.options = sel.options
  return s
}

/** 从会话当前 settings 还原成 Selection（用于已有会话的控件）。缺项用 agent 默认补。 */
export function selectionFromSettings(agent: AgentInfo, s: SessionSettings | null | undefined): Selection {
  // 已有会话没有上报模式时，不能仅凭当前默认值推断它已开启危险模式。
  const base = resolveDefaults(agent, [], { excludeDangerous: true })
  const model = s?.model ?? base.model
  const rec = reconcileThinking(agent, model, s?.thinking ?? null)
  return {
    model,
    thinking: s?.thinking && thinkingChoices(agent, model).some((c) => c.id === s.thinking) ? s.thinking : rec.thinking,
    mode: s?.mode ?? base.mode,
    options: { ...base.options, ...(s?.options ?? {}) },
  }
}

/** 选模型：返回新 Selection 及思考等级是否被调整。 */
export function selectModel(agent: AgentInfo, sel: Selection, modelId: string): { selection: Selection; thinkingAdjusted: boolean } {
  const { thinking, adjusted } = reconcileThinking(agent, modelId, sel.thinking)
  return { selection: { ...sel, model: modelId, thinking }, thinkingAdjusted: adjusted && thinking !== null }
}

/**
 * `session.set_settings` 的载荷：`settings` 是增量（缺省 = 保持），要把一个字段清回「未设置」必须在 `clear` 里点名——
 * 光把它从 `settings` 里省掉不会清掉旧值。
 */
export interface SettingsUpdate {
  settings: SessionSettings
  clear: ClearableSetting[]
}

export const NO_UPDATE: SettingsUpdate = { settings: {}, clear: [] }

export function isEmptyUpdate(u: SettingsUpdate | null | undefined): boolean {
  return !u || (u.clear.length === 0 && Object.keys(u.settings).length === 0)
}

const isBlank = (v: unknown): boolean => v === null || v === undefined || v === ''
const SCALARS = ['model', 'thinking', 'mode', 'system_prompt_append', 'max_turns', 'max_budget_usd'] as const satisfies readonly ClearableSetting[]

/**
 * 两份 settings 之间的差量。
 * - 新值非空且不同 → 放进 `settings`；
 * - 旧值有、新值空（null / 缺省 / 空串）→ 放进 `clear`，`settings` 里不再带它；
 * - `env` 全部删光 → `clear: ['env']`；`options` 里被清空的键发 `null`（协议规定的删键写法）。
 */
export function diffSettings(prev: SessionSettings, next: SessionSettings): SettingsUpdate {
  const settings: SessionSettings = {}
  const clear: ClearableSetting[] = []
  for (const k of SCALARS) {
    const a = prev[k]
    const b = next[k]
    if (isBlank(b)) {
      if (!isBlank(a)) clear.push(k)
    } else if (a !== b) {
      ;(settings as Record<string, unknown>)[k] = b
    }
  }
  const prevEnv = prev.env ?? {}
  const nextEnv = next.env ?? {}
  if (Object.keys(nextEnv).length === 0) {
    if (Object.keys(prevEnv).length > 0) clear.push('env')
  } else if (JSON.stringify(prevEnv) !== JSON.stringify(nextEnv)) {
    settings.env = nextEnv
  }
  const opts: Record<string, unknown> = {}
  for (const id of new Set([...Object.keys(prev.options ?? {}), ...Object.keys(next.options ?? {})])) {
    const a = prev.options?.[id]
    const b = next.options?.[id]
    if (isBlank(b)) {
      if (!isBlank(a)) opts[id] = null
    } else if (JSON.stringify(a) !== JSON.stringify(b)) {
      opts[id] = b
    }
  }
  if (Object.keys(opts).length > 0) settings.options = opts
  return { settings, clear }
}

/** 两份选择之间要发给 daemon 的更新（用户把某项改回「无」时带上 `clear`）。 */
export function buildSettingsUpdate(prev: Selection, next: Selection): SettingsUpdate {
  return diffSettings(toSessionSettings(prev), toSessionSettings(next))
}

/** 把后一个更新叠到前一个上（运行中排队的改动）：后来的设置覆盖先前的清除，反之亦然。 */
export function mergeUpdates(a: SettingsUpdate | null, b: SettingsUpdate): SettingsUpdate {
  if (!a) return b
  const settings: SessionSettings = { ...a.settings, ...b.settings }
  const options = { ...(a.settings.options ?? {}), ...(b.settings.options ?? {}) }
  if (Object.keys(options).length > 0) settings.options = options
  const clear = new Set<ClearableSetting>([...a.clear, ...b.clear])
  for (const k of clear) if (k in b.settings && !b.clear.includes(k)) clear.delete(k) // 后来又设了值
  for (const k of b.clear) delete (settings as Record<string, unknown>)[k] // 后来又清掉了
  return { settings, clear: [...clear] }
}

/** 把一个更新应用到界面上显示的选择（排队中的改动要立刻反映在控件上）。 */
export function applyUpdate(sel: Selection, u: SettingsUpdate): Selection {
  const out: Selection = { ...sel, options: { ...sel.options } }
  if (u.settings.model) out.model = u.settings.model
  if (u.settings.thinking) out.thinking = u.settings.thinking
  if (u.settings.mode) out.mode = u.settings.mode
  for (const [k, v] of Object.entries(u.settings.options ?? {})) {
    if (v === null) delete out.options[k]
    else out.options[k] = v
  }
  if (u.clear.includes('thinking')) out.thinking = null
  if (u.clear.includes('mode')) out.mode = null
  return out
}

export function selectionKey(nodeId: string, agentId: string): string {
  return `${nodeId}:${agentId}`
}

/** 选项控件上的一格：模型 / 思考 / 权限模式，其余设置都算在「更多」里。 */
export type SettingsField = 'model' | 'thinking' | 'mode' | 'more'

/** 界面上显示的选择里，还没生效（和会话实际设置不同）的那几格。 */
export function pendingFields(current: Selection, shown: Selection): ReadonlySet<SettingsField> {
  const d = buildSettingsUpdate(current, shown)
  const out = new Set<SettingsField>()
  for (const k of [...Object.keys(d.settings), ...d.clear]) out.add(k === 'model' || k === 'thinking' || k === 'mode' ? k : 'more')
  return out
}
