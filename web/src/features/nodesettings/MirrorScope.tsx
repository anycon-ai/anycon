import { useEffect, useId, useState, type ReactNode } from 'react'
import { useTranslation } from 'react-i18next'
import type { AgentInfo, AgentListResult, MirrorScopeGetParams, MirrorScopeGetResult, MirrorScopeSetParams, PeerDevice } from '@/protocol'
import { describeError } from '@/lib/errors'
import { cleanHintText } from '@/lib/hint'
import { unreachableText } from '@/lib/unreachable'
import { rpc } from '@/transport/instance'
import { useNodes } from '@/stores/nodes'
import { RemoteChecks } from './RemoteChecks'
import { Button } from '@/ui/Button'
import { Field, Input } from '@/ui/Field'
import { Spinner } from '@/ui/Misc'
import { Dialog } from '@/ui/Overlay'

interface ScopeData extends MirrorScopeGetResult {
  agents: AgentInfo[]
}

export function MirrorScope({ nodeId, device, online, onClose }: { nodeId: string; device: PeerDevice; online: boolean; onClose: () => void }) {
  const { t } = useTranslation()
  const [data, setData] = useState<ScopeData | null>(null)
  const [error, setError] = useState('')
  const [retry, setRetry] = useState(0)
  const [busy, setBusy] = useState(false)
  const requester = device.device_id
  const name = cleanHintText(device.name) || requester
  const loaded = data !== null
  const conn = useNodes((s) => s.byId[nodeId]?.conn)
  const checksSupported = useNodes((s) => s.byId[nodeId]?.info?.capabilities.mirror_checks === true)
  useEffect(() => {
    if (!online || loaded) return
    let active = true
    const params: MirrorScopeGetParams = { requester }
    setError('')
    Promise.all([
      rpc().request<MirrorScopeGetResult>(nodeId, 'mirror.scope_get', params),
      rpc().request<AgentListResult>(nodeId, 'agent.list', {}),
    ]).then(
      ([scope, { agents }]) => { if (active) setData({ ...scope, agents: agents.filter((agent) => !agent.host) }) },
      (e: unknown) => { if (active) setError(describeError(e, t)) },
    )
    return () => { active = false }
  }, [nodeId, requester, online, retry, t, loaded])

  const save = async (params: MirrorScopeSetParams): Promise<void> => {
    setError('')
    setBusy(true)
    try {
      await rpc().request(nodeId, 'mirror.scope_set', params)
      onClose()
    } catch (e) {
      setError(describeError(e, t))
    } finally {
      setBusy(false)
    }
  }

  return (
    <Dialog open className="[overflow-wrap:anywhere]" onOpenChange={(open) => !open && !busy && onClose()} title={t('mirror.scope.title', { name })} description={t('mirror.scope.description')} closeLabel={t('common.close')}>
      <div className="space-y-3">
        {!online ? <p role="status" className="text-sm text-fg-muted">{unreachableText(t, conn, 'errors.nodeOffline')}</p> : null}
        {error ? (
          <div role="alert" className="flex flex-wrap items-center gap-2 text-sm text-danger">
            {error}
            {!data ? <Button size="sm" disabled={!online} onClick={() => setRetry((value) => value + 1)}>{t('todos.retry')}</Button> : null}
          </div>
        ) : null}
        {data ? (
          <ScopeForm data={data} requester={requester} disabled={!online || busy} busy={busy} onClose={onClose} onSave={save}>
            {checksSupported ? (
              <RemoteChecks nodeId={nodeId} requester={requester} data={data} disabled={!online || busy} onScope={(scope) => setData((current) => current && { ...current, scope })} />
            ) : null}
          </ScopeForm>
        ) : online && !error ? <Spinner /> : null}
      </div>
    </Dialog>
  )
}

function toggle(items: string[], id: string, checked: boolean): string[] {
  return checked ? [...items, id] : items.filter((item) => item !== id)
}

function listsDiffer(a: string[], b: string[]): boolean {
  return a.length !== b.length || a.some((id) => !b.includes(id))
}

function ScopeForm({ data, requester, disabled, busy, onClose, onSave, children }: {
  data: ScopeData
  requester: string
  disabled: boolean
  busy: boolean
  onClose: () => void
  onSave: (params: MirrorScopeSetParams) => Promise<void>
  /** 自己有按钮、不归「保存」管的段落。 */
  children?: ReactNode
}) {
  const { t } = useTranslation()
  const id = useId()
  const { scope, agents } = data
  const [paused, setPaused] = useState(scope.paused)
  const [pickedAgents, setPickedAgents] = useState(scope.agents)
  const [pickedModels, setPickedModels] = useState(scope.models)
  const [allModels, setAllModels] = useState(scope.models.length === 0)
  const [sessions, setSessions] = useState(String(scope.max_runs))
  const [messages, setMessages] = useState(String(scope.daily_turns))
  const eligible = agents.filter((agent) => agent.capabilities?.mirrorable && pickedAgents.includes(agent.id))
  const models = new Map(eligible.flatMap((agent) => (agent.models ?? []).map((model) => [model.id, model.label] as const)))
  for (const saved of pickedModels) if (!models.has(saved)) models.set(saved, saved)

  const sessionCount = Number(sessions)
  const messageCount = Number(messages)
  const agentsInvalid = pickedAgents.length > 32
  const modelsInvalid = !allModels && (pickedModels.length === 0 || pickedModels.length > 64 || pickedModels.some((model) => new TextEncoder().encode(model).length > 128))
  const sessionsInvalid = !Number.isInteger(sessionCount) || sessionCount < 1 || sessionCount > 16
  const messagesInvalid = messages.trim() === '' || !Number.isInteger(messageCount) || messageCount < 0 || messageCount > 100000
  const invalid = agentsInvalid || modelsInvalid || sessionsInvalid || messagesInvalid

  const selectedModels = allModels ? [] : pickedModels
  const changes = {
    ...(paused !== scope.paused ? { paused } : {}),
    ...(listsDiffer(pickedAgents, scope.agents) ? { agents: pickedAgents } : {}),
    ...(listsDiffer(selectedModels, scope.models) ? { models: selectedModels } : {}),
    ...(sessionCount !== scope.max_runs ? { max_runs: sessionCount } : {}),
    ...(messageCount !== scope.daily_turns ? { daily_turns: messageCount } : {}),
  }
  const changed = Object.keys(changes).length > 0

  return (
    <form className="space-y-3 text-sm" noValidate onSubmit={(e) => {
      e.preventDefault()
      if (changed && !invalid && !disabled) void onSave({ requester, ...changes })
    }}>
      <fieldset disabled={disabled} className="min-w-0 space-y-3">
        <label className="flex items-center gap-2">
          <input type="checkbox" checked={paused} onChange={(e) => setPaused(e.target.checked)} />
          {t('mirror.scope.pause')}
        </label>
        <fieldset className="min-w-0 space-y-1">
          <legend className="font-medium">{t('mirror.sharedAgents')}</legend>
          {pickedAgents.length === 0 ? <p className="rounded-md border border-border bg-bg-subtle p-2" role="status">{t('mirror.scope.empty')}</p> : null}
          {agents.map((agent) => (
            <label key={agent.id} className="flex min-h-control items-start gap-2">
              <input className="mt-1 shrink-0" type="checkbox" disabled={agent.capabilities?.mirrorable !== true} checked={pickedAgents.includes(agent.id)} onChange={(e) => setPickedAgents(toggle(pickedAgents, agent.id, e.target.checked))} />
              <span className="min-w-0">
                <span className="block truncate">{cleanHintText(agent.label) || agent.id}</span>
                {!agent.capabilities?.mirrorable ? <span className="block text-xs text-fg-muted">{t('mirror.scope.ineligible')}</span> : null}
                {agent.driver === 'codex-app-server' && pickedAgents.includes(agent.id) ? <span className="block text-xs text-warning">{t('mirror.scope.codex')}</span> : null}
              </span>
            </label>
          ))}
          {pickedAgents.filter((agentId) => !agents.some((agent) => agent.id === agentId)).map((agentId) => (
            <label key={agentId} className="flex min-h-control items-start gap-2">
              <input className="mt-1 shrink-0" type="checkbox" checked onChange={() => setPickedAgents(toggle(pickedAgents, agentId, false))} />
              <span className="min-w-0 [overflow-wrap:anywhere]">{cleanHintText(agentId)} <span className="text-xs text-fg-muted">{t('mirror.scope.agentMissing')}</span></span>
            </label>
          ))}
          {agentsInvalid ? <p role="alert" className="text-danger">{t('mirror.scope.agentsLimit')}</p> : null}
        </fieldset>
        <fieldset className="min-w-0 space-y-2">
          <legend className="font-medium">{t('options.model')}</legend>
          <label className="flex items-center gap-2">
            <input type="checkbox" checked={allModels} onChange={(e) => setAllModels(e.target.checked)} />
            {t('mirror.scope.allModels')}
          </label>
          {!allModels ? (
            <div className="space-y-1">
              {[...models].map(([modelId, label]) => (
                <label key={modelId} className="flex min-h-8 items-center gap-2">
                  <input type="checkbox" checked={pickedModels.includes(modelId)} onChange={(e) => setPickedModels(toggle(pickedModels, modelId, e.target.checked))} />
                  <span className="min-w-0 truncate" title={cleanHintText(label, 128)}>{cleanHintText(label, 128) || modelId}</span>
                </label>
              ))}
              {modelsInvalid ? <p role="alert" className="text-danger">{t(pickedModels.length === 0 ? 'mirror.scope.pickModels' : 'mirror.scope.modelsLimit')}</p> : null}
            </div>
          ) : null}
        </fieldset>
        <Field htmlFor={`${id}-sessions`} label={t('mirror.scope.sessions')} error={sessionsInvalid ? t('mirror.scope.sessionsLimit') : undefined}>
          <Input id={`${id}-sessions`} type="number" min={1} max={16} value={sessions} onChange={(e) => setSessions(e.target.value)} aria-invalid={sessionsInvalid} />
        </Field>
        <Field htmlFor={`${id}-messages`} label={t('mirror.scope.messages')} hint={t('mirror.scope.used', { count: data.used_turns })} error={messagesInvalid ? t('mirror.scope.messagesLimit') : undefined}>
          <Input id={`${id}-messages`} type="number" min={0} max={100000} value={messages} onChange={(e) => setMessages(e.target.value)} aria-invalid={messagesInvalid} />
        </Field>
      </fieldset>
      {children}
      <div className="flex flex-wrap justify-end gap-2">
        <Button variant="outline" disabled={busy} onClick={onClose}>{t('common.cancel')}</Button>
        <Button type="submit" variant="primary" loading={busy} disabled={disabled || !changed || invalid}>{t('common.save')}</Button>
      </div>
    </form>
  )
}
