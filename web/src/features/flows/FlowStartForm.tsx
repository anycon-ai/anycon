import { useEffect, useRef, useState } from 'react'
import { Trans, useTranslation } from 'react-i18next'
import { Link } from '@tanstack/react-router'
import { METHODS, type AgentInfo, type Flow, type FlowRole, type FlowConfigGetResult, type FlowReworkStart, type FlowRunGetResult, type FlowStartParams, type NodeInfo } from '@/protocol'
import { useNodes } from '@/stores/nodes'
import { rpc } from '@/transport/instance'
import { RpcCallError } from '@/transport/rpcClient'
import { AgentPicker } from '@/components/AgentPicker'
import { bumpMirrorLinks } from '@/features/mirror/links'
import { useNodeParam } from '@/lib/nav'
import { Button } from '@/ui/Button'
import { Input } from '@/ui/Field'
import { cleanHintText } from '@/lib/hint'
import { uuid } from '@/lib/ids'
import { unreachableText } from '@/lib/unreachable'
import { toast } from '@/stores/ui'
import { declaresNoPush } from '@/features/todos/dispatch'
import type { ViewTodo } from '@/features/todos/types'
import { dueFromInput } from '@/features/todos/ui/CaptureForm'
import { usePrerequisites } from './Prerequisites'
import { InvalidFlow } from './FlowPicker'
import { flowName, roleLabel } from './labels'
import { startFlow } from './service'
import { flowError } from './errors'
import { offersModel, reworkPrefill, type RolePrefill } from './rework'
import { agentKind, defaultRoleAgent, needsApproval, quotaHints, roleAgents } from './roleAgent'
import { useMirrorLinks } from './remoteChecks'
import { rows } from './model/outline'
import { Select, SelectOption } from '@/ui/Select'

interface RoleChoice {
  agentId: string
  /** 只在用户改了模型或选了 agent 时有；没有时模型照现算的缺省。 */
  model?: string
  allowPush: boolean
  /** 用户在下拉里选过这个角色的 agent。 */
  picked?: boolean
}

/**
 * 定义给这个角色用这个 agent 时写的模型。请求里不带模型时节点用的就是它（daemon `flows/start.rs` 的 `resolve_one`），
 * 所以有它的时候表单不给「agent 默认」。
 */
const declaredModelOf = (role: FlowRole | undefined, agentId: string | undefined): string => (role && role.agent === agentId ? role.model ?? '' : '')

const hostName = (agent: AgentInfo): string => cleanHintText(agent.host?.name) || agent.host?.node_id || ''

function agentFor(name: string, roles: Flow['roles'], choices: Record<string, RoleChoice>, agents: AgentInfo[], prefill: Record<string, RolePrefill> = {}, resolving = new Set<string>()): AgentInfo | undefined {
  const role = roles[name]
  // 依次试：用户的选择、上一次运行的、定义里写的；取第一个这会儿可用的
  for (const id of [choices[name]?.agentId, prefill[name]?.agent, role?.agent]) {
    const found = agents.find((agent) => agent.id === id)
    if (found) return found
  }
  if (role?.differ_from && !resolving.has(name)) {
    resolving.add(name)
    return defaultRoleAgent(agents, agentFor(role.differ_from, roles, choices, agents, prefill, resolving))
  }
  return defaultRoleAgent(agents)
}

export function FlowStartForm({ flowId, item, project, worktreeReady, base, onBadBase, busy, setBusy, onClose, onStarted, rework }: {
  flowId: string
  item: ViewTodo
  project: string
  worktreeReady: boolean
  /** 选的起点；`null` / 不给 = 节点的默认基准。 */
  base?: string | null
  /** 节点说起点不存在（`bad_base`）：分支列表在外面，让它重读。 */
  onBadBase?: () => void
  busy: boolean
  setBusy: (busy: boolean) => void
  onClose: () => void
  /** 开始成功之后（取消不调）。 */
  onStarted?: () => void
  /** 返工运行（daemon.md § 30.6「返工」）：带着它开始，不带 `base`。请求交给返工对话框发（回执丢了时它保管原样再发的那一份）。 */
  rework?: {
    /** 较早那次运行：选的还是它的流程时，agent、模型和派发上限按它预填。 */
    detail: FlowRunGetResult
    /** 要改的话没填好、起点提交没读到时没有：这时不能开始。 */
    params?: FlowReworkStart
    /** 节点明确拒绝时抛出那个错误。 */
    submit: (params: FlowStartParams & { rework: FlowReworkStart }, flowName: string) => Promise<void>
    errorText: (cause: unknown) => string | undefined
  }
}) {
  const { t } = useTranslation()
  const entry = useNodes((s) => s.byId[item.node_id])
  const online = entry?.conn === 'ready' && !entry.versionMismatch
  const nodeParam = useNodeParam(item.node_id)
  // 镜像 agent 也能担任角色（daemon.md § 30.16）：可用的参与预选，不可用的只在下拉里置灰并写原因
  const { ready: agents, listed } = roleAgents(entry)
  const hasMirror = listed.some((agent) => agent.host)
  const [slots, setSlots] = useState<number>()
  const [flow, setFlow] = useState<Flow>()
  const [loadingError, setLoadingError] = useState(false)
  const [retry, setRetry] = useState(0)
  const [choices, setChoices] = useState<Record<string, RoleChoice>>({})
  const [maxInput, setMaxInput] = useState<string>()
  const [deadlineInput, setDeadlineInput] = useState('')
  const [error, setError] = useState<string | null>(null)
  const [rejectedJudge, setRejectedJudge] = useState<NodeInfo>()
  const attempt = useRef<{ signature: string; id: string } | null>(null)

  useEffect(() => {
    if (!online) return
    let live = true
    setLoadingError(false)
    void rpc().request<Flow>(item.node_id, METHODS.FLOW_GET, { id: flowId }).then(
      (definition) => {
        if (live) setFlow(definition)
      },
      () => {
        if (live) setLoadingError(true)
      },
    )
    return () => { live = false }
  }, [flowId, item.node_id, online, retry])

  const parallelBound = flow?.bounds?.max_parallel ?? 1
  useEffect(() => {
    if (!online || parallelBound <= 1) return
    let live = true
    setSlots(undefined)
    void rpc().request<FlowConfigGetResult>(item.node_id, METHODS.FLOW_CONFIG_GET, {}).then(
      result => { if (live) setSlots(result.config.max_sessions) },
      () => { if (live) setSlots(undefined) },
    )
    return () => { live = false }
  }, [item.node_id, online, parallelBound])

  const bound = flow?.bounds?.max_dispatches
  // 预填是现算的缺省值，排在用户的 `choices` / `maxInput` 后面：agent 可能在对话框打开之后才可用
  const prefill = rework && flow ? reworkPrefill(rework.detail, flow, flowId, agents) : undefined
  const maxText = maxInput ?? (bound === undefined ? '' : String(prefill?.maxDispatches ?? Math.max(1, bound)))
  const max = Number(maxText)
  const maxValid = Number.isInteger(max) && max >= 1 && max <= 10_000
  const deadline = dueFromInput(deadlineInput)
  const deadlineValid = !deadlineInput || (deadline !== undefined && deadline > Date.now())
  const roles = Object.entries(flow?.roles ?? {}).map(([name, role]) => {
    const agent = agentFor(name, flow?.roles ?? {}, choices, agents, prefill?.roles)
    const pick = agent && choices[name]?.agentId === agent.id ? choices[name] : undefined
    const fill = prefill?.roles[name]
    const declaredModel = declaredModelOf(role, agent?.id)
    const model = pick?.model ?? (fill && fill.agent === agent?.id ? fill.model : undefined) ?? declaredModel
    const noPush = declaresNoPush(agent)
    // 上一次的 agent 和显示着的不是同一个，而且不是用户自己换的：在角色框里写明
    const previous = fill?.agent ?? fill?.missingAgent
    const gone = agent && previous !== undefined && previous !== agent.id && !pick?.picked ? previous : undefined
    return { name, role, agent, model, declaredModel, noPush, allowPush: pick?.allowPush === true, gone }
  })
  // 有角色没选上上一次的 agent 时，上面那一行不能再说「都填好了」
  const notice = (prefill?.notice === 'all' || prefill?.notice === 'roles') && roles.some((role) => role.gone !== undefined) ? 'some' : prefill?.notice
  const mirrorUsed = roles.some((role) => role.agent?.host)
  const remoteChecks = entry?.info?.capabilities.flow_remote_check === true && rows(flow?.body ?? []).some((row) => row.step.kind === 'check')
  const links = useMirrorLinks(item.node_id, online && (mirrorUsed || remoteChecks))
  const quota = bound === undefined ? [] : quotaHints(roles.flatMap((role) => (role.agent ? [role.agent] : [])), links, bound)
  const needsConfirmation = roles.some((role) => !role.noPush && !role.allowPush)
  const blocked = !online ? unreachableText(t, entry?.conn, 'dispatch.blocked.offline') : !project ? t('dispatch.blocked.noProject') : !worktreeReady ? t('flows.worktreeRequired') : !agents.length ? t('dispatch.blocked.noAgent') : null
  const requirements = usePrerequisites(item.node_id, flow, project, online, !!rejectedJudge && rejectedJudge === entry?.info, links, busy)
  const canStart = flow && requirements.ready && bound !== undefined && !flow.errors?.length && !loadingError && !blocked && !needsConfirmation && maxValid && deadlineValid && (!rework || !!rework.params)

  async function send() {
    if (!canStart || busy) return
    if (deadline !== undefined && deadline <= Date.now()) {
      setError(t('flows.futureDeadline'))
      return
    }
    const params: FlowStartParams = {
      todo_id: item.id,
      flow_id: flowId,
      project,
      ...(base && !rework ? { base } : {}),
      roles: Object.fromEntries(roles.map(({ name, agent, model, noPush }): [string, FlowRole] => [
        name, { agent: agent?.id, ...(model.trim() ? { model: model.trim() } : {}), no_push: noPush },
      ])),
      ...(Object.keys(requirements.checks).length ? { checks: requirements.checks } : {}),
      limits: { max_dispatches: max, ...(deadline === undefined ? {} : { deadline_ms: deadline }) },
    }
    setBusy(true)
    setError(null)
    try {
      if (rework) {
        // `canStart` 保证带返工时有 `params`
        if (rework.params) await rework.submit({ ...params, rework: rework.params }, flowName(t, flowId, flow.name))
      } else {
        const signature = JSON.stringify(params)
        const id = attempt.current?.signature === signature ? attempt.current.id : uuid()
        attempt.current = { signature, id }
        await startFlow(item.node_id, { ...params, run_id: id })
        attempt.current = null
        toast.success(t('flows.started'))
        onClose()
        onStarted?.()
      }
    } catch (cause) {
      if (cause instanceof RpcCallError && cause.kind === 'rpc') attempt.current = null
      // 节点按存着的 `mirror.status` 拒绝了选的节点：重读一次，选项跟着更新
      if (cause instanceof RpcCallError && cause.field?.startsWith('checks.')) bumpMirrorLinks(item.node_id)
      if (cause instanceof RpcCallError && cause.field === 'judge' && cause.reason === 'not_configured') setRejectedJudge(entry?.info)
      else setError(rework?.errorText(cause) ?? flowError(cause, t))
      if (cause instanceof RpcCallError && cause.reason === 'bad_base') onBadBase?.()
    } finally {
      setBusy(false)
    }
  }

  return (
    <form className="space-y-3" noValidate onSubmit={(event) => { event.preventDefault(); void send() }}>
      {loadingError ? (
        <div className="space-y-2" role="alert">
          <p className="text-danger">{t('flows.templateFailed')}</p>
          <Button type="button" size="sm" onClick={() => setRetry((n) => n + 1)}>{t('todos.retry')}</Button>
        </div>
      ) : !flow && online ? <p role="status">{t('flows.loadingTemplate')}</p> : null}
      {flow?.errors?.length && !flow.builtin ? <InvalidFlow node={item.node_id} id={flowId} name={flow.name} />
        : flow?.errors?.length || (flow && bound === undefined) ? <p role="alert" className="text-danger">{t('flows.templateFailed')}</p> : null}
      {bound !== undefined ? <p className="text-fg-muted">{t('flows.worstCase', { count: bound })}</p> : null}
      {parallelBound > 1 && <>
        <p className="text-fg-muted">{t('flows.parallelBound', { n: parallelBound })}</p>
        {slots !== undefined && parallelBound > slots && <p className="text-warning">
          {t('flows.parallelSlots', { count: slots })}{' '}
          <Link to="/flows" hash={'flow-settings-' + item.node_id} className="text-accent-text underline">{t('flows.nodeSettings')}</Link>
        </p>}
      </>}
      {quota.map((hint) => (
        <p key={hint.nodeId} className={hint.short ? 'text-warning' : 'text-fg-muted'} data-testid="flow-quota" data-short={hint.short}>
          {t('flows.quotaLeft', { name: cleanHintText(hint.name) || hint.nodeId, count: hint.remaining })}
          {hint.short ? ` ${t('flows.quotaShort', { max: bound })}` : null}
        </p>
      ))}
      {requirements.content}
      {notice ? <p className="text-fg-muted" data-testid="flow-prefill">{t(`flows.rework.prefill.${notice}`)}</p> : null}
      {roles.map(({ name, role, agent, model, declaredModel, noPush, allowPush, gone }) => {
        const fill = prefill?.roles[name]
        const goneLabel = gone === undefined ? '' : cleanHintText([...(entry?.agents ?? []), ...listed].find((a) => a.id === gone)?.label) || cleanHintText(gone)
        const goneModel = fill?.missingModel !== undefined && agent?.id === fill.agent && model === declaredModel ? fill.missingModel : undefined
        const label = roleLabel(t, flow?.id, name, role.label)
        const models = agent?.models ?? []
        const custom = !!agent?.allow_custom_model
        const modelName = (id: string) => cleanHintText(models.find((m) => m.id === id)?.label) || cleanHintText(id)
        // 定义里写的、或正选着的模型现在不在列表里时也要有这一项，下拉里才看得到发出去的是什么
        const unlisted = [...new Set([declaredModel, model])].filter((id) => id && !models.some((m) => m.id === id))
        /** 用户改了这个角色：记在显示着的 agent 上；别的 agent 的旧记录整个不要。 */
        const edit = (patch: Partial<RoleChoice>) => {
          if (!agent) return
          setChoices((prev) => {
            const old = prev[name]
            return { ...prev, [name]: { ...(old?.agentId === agent.id ? old : {}), agentId: agent.id, allowPush, ...patch } }
          })
        }
        const pickAgent = (id: string) => setChoices((prev) => ({ ...prev, [name]: { agentId: id, model: declaredModelOf(role, id), allowPush: false, picked: true } }))
        const modelLabel = t('flows.roleModel', { role: label })
        // 要和另一个角色不同、实际却是同一个（或同一种）agent：写明，不拦（ADR-82 第 4 条）
        const other = role.differ_from ? roles.find((r) => r.name === role.differ_from) : undefined
        const overlap = !agent || !other?.agent ? null : other.agent.id === agent.id ? 'sameAgent' : agentKind(other.agent) === agentKind(agent) ? 'sameAgentKind' : null
        return (
          <fieldset key={name} disabled={busy} className="space-y-2 rounded-md border border-border px-3 pb-3">
            <legend className="px-1 font-medium">{label}</legend>
            <div className="grid gap-2 sm:grid-cols-2">
              <div className="space-y-1">
                <span>{t('options.agent')}</span>
                {hasMirror ? (
                  <AgentPicker agents={listed} value={agent?.id ?? ''} onChange={pickAgent} stacked={false} label={t('flows.roleAgent', { role: label })} testId={`flow-agent-${name}`} disabled={busy} />
                ) : (
                  <Select aria-label={t('flows.roleAgent', { role: label })} value={agent?.id ?? ''} onValueChange={pickAgent}>
                    {agents.map((option) => <SelectOption key={option.id} value={option.id}>{cleanHintText(option.label) || option.id}</SelectOption>)}
                  </Select>
                )}
              </div>
              <label className="space-y-1">
                <span>{t('options.model')}</span>
                {custom ? (
                  <Input aria-label={modelLabel} list={`flow-models-${name}`} placeholder={declaredModel ? cleanHintText(declaredModel) : t('options.modelAgentDefault')} value={model} onChange={(event) => edit({ model: event.target.value })} />
                ) : (
                  <Select aria-label={modelLabel} value={model} disabled={!models.length} onValueChange={(next) => edit({ model: next })}>
                    {declaredModel ? null : <SelectOption value="">{t('options.modelAgentDefault')}</SelectOption>}
                    {unlisted.map((id) => <SelectOption key={id} value={id}>{cleanHintText(id)}</SelectOption>)}
                    {models.map((option) => <SelectOption key={option.id} value={option.id}>{cleanHintText(option.label) || option.id}</SelectOption>)}
                  </Select>
                )}
              </label>
              {custom ? <datalist id={`flow-models-${name}`}>{models.map((option) => <option key={option.id} value={option.id}>{cleanHintText(option.label)}</option>)}</datalist> : null}
            </div>
            {gone !== undefined && agent ? (
              <p className="text-warning" role="note" data-testid={`flow-prefill-agent-${name}`}>
                {t('flows.rework.agentGone', { agent: goneLabel, current: cleanHintText(agent.label) || agent.id })}
              </p>
            ) : null}
            {goneModel !== undefined ? (
              <p className="text-warning" role="note" data-testid={`flow-prefill-model-${name}`}>
                {!declaredModel ? t('flows.rework.modelGone', { model: cleanHintText(goneModel) })
                  : t(agent && offersModel(agent, declaredModel) ? 'flows.rework.modelGoneFlow' : goneModel === declaredModel ? 'flows.rework.modelGoneSame' : 'flows.rework.modelGoneBoth', { model: cleanHintText(goneModel), declared: modelName(declaredModel) })}
              </p>
            ) : null}
            {overlap && other ? (
              <p className="text-warning" role="note" data-testid={`flow-same-agent-${name}`} data-overlap={overlap}>
                {t(`flows.${overlap}`, { role: label, other: roleLabel(t, flow?.id, other.name, other.role.label) })}
              </p>
            ) : null}
            {agent && noPush && <p className="text-fg-muted">{t('dispatch.noPush')}</p>}
            {agent?.host ? (
              <div className="space-y-1 text-fg-muted" data-testid={`flow-mirror-${name}`}>
                <p>{t('flows.roleMirrorNote', { name: hostName(agent) })}</p>
                {needsApproval(agent, role.agent === agent.id ? role.mode : undefined) ? (
                  <p>
                    <Trans t={t} i18nKey="flows.roleNotUnattended" values={{ name: hostName(agent) }} components={{ settings: <Link className="text-accent-text underline" to="/n/$node/settings" params={{ node: nodeParam }} search={{ tab: 'mirror' }}>{t('mirror.kind')}</Link> }} />
                  </p>
                ) : null}
              </div>
            ) : null}
            {agent && !noPush ? (
              <label className="flex items-start gap-2 rounded-md bg-warning-subtle p-2">
                <input type="checkbox" className="mt-0.5 accent-[var(--accent)]" checked={allowPush} onChange={(event) => edit({ allowPush: event.target.checked })} />
                {t('flows.confirmPush', { role: label, agent: cleanHintText(agent.label) || agent.id })}
              </label>
            ) : null}
          </fieldset>
        )
      })}
      {bound !== undefined ? (
        <div className="grid gap-2 sm:grid-cols-2">
          <label className="space-y-1">
            <span>{t('flows.maxDispatches')}</span>
            <Input type="number" min={1} max={10_000} step={1} value={maxText} onChange={(event) => setMaxInput(event.target.value)} disabled={busy} aria-invalid={!maxValid} />
          </label>
          <label className="space-y-1">
            <span>{t('flows.deadlineOptional')}</span>
            <Input type="datetime-local" value={deadlineInput} onChange={(event) => setDeadlineInput(event.target.value)} disabled={busy} aria-invalid={!deadlineValid} />
          </label>
          {!maxValid ? <p className="text-danger">{t('flows.maxRange')}</p> : null}
          {!deadlineValid ? <p className="text-danger">{t('flows.futureDeadline')}</p> : null}
        </div>
      ) : null}
      {blocked ? <p role="status" className="text-fg-muted">{blocked}</p> : null}
      {error ? <p role="alert" className="text-danger">{error}</p> : null}
      <div className="flex justify-end gap-2">
        <Button type="button" disabled={busy} onClick={onClose}>{t('common.cancel')}</Button>
        <Button type="submit" variant="primary" disabled={!canStart || busy}>{t(busy ? 'flows.starting' : 'flows.start')}</Button>
      </div>
    </form>
  )
}
