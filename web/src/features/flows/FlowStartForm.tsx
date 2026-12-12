import { useEffect, useRef, useState } from 'react'
import { Trans, useTranslation } from 'react-i18next'
import { Link } from '@tanstack/react-router'
import { METHODS, type AgentInfo, type Flow, type FlowRole, type FlowStartParams, type MirrorLink } from '@/protocol'
import { useNodes, readyAgents } from '@/stores/nodes'
import { rpc } from '@/transport/instance'
import { RpcCallError } from '@/transport/rpcClient'
import { AgentPicker } from '@/components/AgentPicker'
import { sessionAgentChoices } from '@/features/mirror/agent'
import { listMirrorLinks } from '@/features/mirror/links'
import { useNodeParam } from '@/lib/nav'
import { Button } from '@/ui/Button'
import { Input, Select } from '@/ui/Field'
import { cleanHintText } from '@/lib/hint'
import { uuid } from '@/lib/ids'
import { toast } from '@/stores/ui'
import { declaresNoPush } from '@/features/todos/dispatch'
import type { ViewTodo } from '@/features/todos/types'
import { dueFromInput } from '@/features/todos/ui/CaptureForm'
import { BUILTIN_FLOW, roleLabel } from './labels'
import { startFlow } from './service'
import { flowError } from './errors'
import { defaultRoleAgent, needsApproval, quotaHints } from './roleAgent'

interface RoleChoice {
  agentId: string
  model: string
  allowPush: boolean
}

const hostName = (agent: AgentInfo): string => cleanHintText(agent.host?.name) || agent.host?.node_id || ''

const localFirst = (a: AgentInfo, b: AgentInfo): number => Number(!!a.host) - Number(!!b.host) || (a.id < b.id ? -1 : a.id > b.id ? 1 : 0)

function agentFor(name: string, roles: Flow['roles'], choices: Record<string, RoleChoice>, agents: AgentInfo[], resolving = new Set<string>()): AgentInfo | undefined {
  const role = roles[name]
  const chosen = agents.find((agent) => agent.id === (choices[name]?.agentId || role?.agent))
  if (chosen) return chosen
  if (role?.differ_from && !resolving.has(name)) {
    resolving.add(name)
    return defaultRoleAgent(agents, agentFor(role.differ_from, roles, choices, agents, resolving))
  }
  return defaultRoleAgent(agents)
}

export function FlowStartForm({ item, project, worktreeReady, busy, setBusy, onClose }: {
  item: ViewTodo
  project: string
  worktreeReady: boolean
  busy: boolean
  setBusy: (busy: boolean) => void
  onClose: () => void
}) {
  const { t } = useTranslation()
  const entry = useNodes((s) => s.byId[item.node_id])
  const online = entry?.conn === 'ready' && !entry.versionMismatch
  const nodeParam = useNodeParam(item.node_id)
  // 镜像 agent 也能担任角色（daemon.md § 30.16）：可用的参与预选，不可用的只在下拉里置灰并写原因
  const agents = readyAgents(entry)
  const listed = [...agents].sort(localFirst).concat(sessionAgentChoices(entry).filter((agent) => !agents.includes(agent)))
  const hasMirror = listed.some((agent) => agent.host)
  const [links, setLinks] = useState<MirrorLink[]>([])
  const [flow, setFlow] = useState<Flow>()
  const [loadingError, setLoadingError] = useState(false)
  const [retry, setRetry] = useState(0)
  const [choices, setChoices] = useState<Record<string, RoleChoice>>({})
  const [maxInput, setMaxInput] = useState<string>()
  const [deadlineInput, setDeadlineInput] = useState('')
  const [error, setError] = useState<string | null>(null)
  const attempt = useRef<{ signature: string; id: string } | null>(null)

  useEffect(() => {
    if (!online) return
    let live = true
    setLoadingError(false)
    void rpc().request<Flow>(item.node_id, METHODS.FLOW_GET, { id: BUILTIN_FLOW }).then(
      (definition) => {
        if (live) setFlow(definition)
      },
      () => {
        if (live) setLoadingError(true)
      },
    )
    return () => { live = false }
  }, [item.node_id, online, retry])

  const bound = flow?.bounds?.max_dispatches
  const maxText = maxInput ?? (bound === undefined ? '' : String(Math.max(1, bound)))
  const max = Number(maxText)
  const maxValid = Number.isInteger(max) && max >= 1 && max <= 10_000
  const deadline = dueFromInput(deadlineInput)
  const deadlineValid = !deadlineInput || (deadline !== undefined && deadline > Date.now())
  const roles = Object.entries(flow?.roles ?? {}).map(([name, role]) => {
    const agent = agentFor(name, flow?.roles ?? {}, choices, agents)
    const pick = agent && choices[name]?.agentId === agent.id ? choices[name] : undefined
    const model = pick?.model ?? (role.agent === agent?.id ? role.model ?? '' : '')
    const noPush = declaresNoPush(agent)
    return { name, role, agent, model, noPush, allowPush: pick?.allowPush === true }
  })
  const mirrorUsed = roles.some((role) => role.agent?.host)
  useEffect(() => {
    if (!online || !mirrorUsed) return
    let live = true
    void listMirrorLinks(item.node_id).then((result) => { if (live) setLinks(result) }, () => { if (live) setLinks([]) })
    return () => { live = false }
  }, [item.node_id, online, mirrorUsed])
  const quota = bound === undefined ? [] : quotaHints(roles.flatMap((role) => (role.agent ? [role.agent] : [])), links, bound)
  const needsConfirmation = roles.some((role) => !role.noPush && !role.allowPush)
  const blocked = !online ? t('dispatch.blocked.offline') : !project ? t('dispatch.blocked.noProject') : !worktreeReady ? t('flows.worktreeRequired') : !agents.length ? t('dispatch.blocked.noAgent') : null
  const canStart = flow && bound !== undefined && !flow.errors?.length && !loadingError && !blocked && !needsConfirmation && maxValid && deadlineValid

  async function send() {
    if (!canStart || busy) return
    if (deadline !== undefined && deadline <= Date.now()) {
      setError(t('flows.futureDeadline'))
      return
    }
    const params: FlowStartParams = {
      todo_id: item.id,
      flow_id: BUILTIN_FLOW,
      project,
      roles: Object.fromEntries(roles.map(({ name, agent, model, noPush }): [string, FlowRole] => [
        name, { agent: agent?.id, ...(model.trim() ? { model: model.trim() } : {}), no_push: noPush },
      ])),
      limits: { max_dispatches: max, ...(deadline === undefined ? {} : { deadline_ms: deadline }) },
    }
    const signature = JSON.stringify(params)
    const id = attempt.current?.signature === signature ? attempt.current.id : uuid()
    attempt.current = { signature, id }
    setBusy(true)
    setError(null)
    try {
      await startFlow(item.node_id, { ...params, run_id: id })
      attempt.current = null
      toast.success(t('flows.started'))
      onClose()
    } catch (cause) {
      if (cause instanceof RpcCallError && cause.kind === 'rpc') attempt.current = null
      setError(flowError(cause, t))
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
      {flow?.errors?.length || (flow && bound === undefined) ? <p role="alert" className="text-danger">{t('flows.templateFailed')}</p> : null}
      {bound !== undefined ? <p className="text-fg-muted">{t('flows.worstCase', { count: bound })}</p> : null}
      {quota.map((hint) => (
        <p key={hint.nodeId} className={hint.short ? 'text-warning' : 'text-fg-muted'} data-testid="flow-quota" data-short={hint.short}>
          {t('flows.quotaLeft', { name: cleanHintText(hint.name) || hint.nodeId, count: hint.remaining })}
          {hint.short ? ` ${t('flows.quotaShort', { max: bound })}` : null}
        </p>
      ))}
      {roles.map(({ name, role, agent, model, noPush, allowPush }) => {
        const label = roleLabel(t, flow?.id, name, role.label)
        const models = agent?.models ?? []
        const custom = !!agent?.allow_custom_model
        const modelLabel = t('flows.roleModel', { role: label })
        return (
          <fieldset key={name} disabled={busy} className="space-y-2 rounded-md border border-border px-3 pb-3">
            <legend className="px-1 font-medium">{label}</legend>
            <div className="grid gap-2 sm:grid-cols-2">
              <div className="space-y-1">
                <span>{t('options.agent')}</span>
                {hasMirror ? (
                  <AgentPicker agents={listed} value={agent?.id ?? ''} onChange={(id) => setChoices((prev) => ({ ...prev, [name]: { agentId: id, model: '', allowPush: false } }))} stacked={false} label={t('flows.roleAgent', { role: label })} testId={`flow-agent-${name}`} disabled={busy} />
                ) : (
                  <Select aria-label={t('flows.roleAgent', { role: label })} value={agent?.id ?? ''} onChange={(event) => setChoices((prev) => ({ ...prev, [name]: { agentId: event.target.value, model: '', allowPush: false } }))}>
                    {agents.map((option) => <option key={option.id} value={option.id}>{cleanHintText(option.label) || option.id}</option>)}
                  </Select>
                )}
              </div>
              <label className="space-y-1">
                <span>{t('options.model')}</span>
                {custom ? (
                  <Input aria-label={modelLabel} list={`flow-models-${name}`} placeholder={t('options.modelAgentDefault')} value={model} onChange={(event) => agent && setChoices((prev) => ({ ...prev, [name]: { agentId: agent.id, model: event.target.value, allowPush } }))} />
                ) : (
                  <Select aria-label={modelLabel} value={model} disabled={!models.length} onChange={(event) => agent && setChoices((prev) => ({ ...prev, [name]: { agentId: agent.id, model: event.target.value, allowPush } }))}>
                    <option value="">{t('options.modelAgentDefault')}</option>
                    {models.map((option) => <option key={option.id} value={option.id}>{cleanHintText(option.label) || option.id}</option>)}
                  </Select>
                )}
              </label>
              {custom ? <datalist id={`flow-models-${name}`}>{models.map((option) => <option key={option.id} value={option.id}>{cleanHintText(option.label)}</option>)}</datalist> : null}
            </div>
            {agent?.host ? (
              <div className="space-y-1 text-fg-muted" data-testid={`flow-mirror-${name}`}>
                <p>{t('flows.roleMirrorNote', { name: hostName(agent) })}</p>
                {needsApproval(agent) ? (
                  <p>
                    <Trans t={t} i18nKey="flows.roleNotUnattended" values={{ name: hostName(agent) }} components={{ settings: <Link className="text-accent-text underline" to="/n/$node/settings" params={{ node: nodeParam }} search={{ tab: 'mirror' }}>{t('mirror.kind')}</Link> }} />
                  </p>
                ) : null}
              </div>
            ) : null}
            {agent && !noPush ? (
              <label className="flex items-start gap-2 rounded-md bg-warning-subtle p-2">
                <input type="checkbox" className="mt-0.5 accent-[var(--accent)]" checked={allowPush} onChange={(event) => setChoices((prev) => ({ ...prev, [name]: { agentId: agent.id, model, allowPush: event.target.checked } }))} />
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
