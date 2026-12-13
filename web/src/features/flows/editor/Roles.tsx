import { useState } from 'react'
import { useTranslation } from 'react-i18next'
import type { Flow, FlowIssue, FlowRole } from '@/protocol'
import { useNodes } from '@/stores/nodes'
import { agentDisplayLabel, localizeAgentMode, mirrorAgentProblem } from '@/features/mirror/agent'
import { cleanHintText } from '@/lib/hint'
import { roleAgents } from '../roleAgent'
import { Button } from '@/ui/Button'
import { identifier, normalizeFlow, renameRole, rows } from '../model/outline'
import { issueTarget } from '../model/issues'
import { roleLabel, stepLabel } from '../labels'
import { Control, Identifier, Issues, section } from './Fields'

export function Roles({ node, flow, issues, change, fresh }: {
  node: string; flow: Flow; issues: FlowIssue[]; change: (flow: Flow) => void; fresh: boolean
}) {
  const { t } = useTranslation()
  const { editable: agents } = roleAgents(useNodes(s => s.byId[node]))
  const names = Object.keys(flow.roles)
  const [auto, setAuto] = useState(() => new Set(fresh ? ['role'] : []))
  const steps = rows(normalizeFlow(flow).body).map(r => r.step)
  return <section className="space-y-3">
    <h2 className={section}>{t('flows.roles')}</h2>
    {Object.entries(flow.roles).map(([name, role], index) => {
      const agent = agents.find(a => a.id === role.agent)
      const models = agent?.models ?? []
      const model = models.find(m => m.id === role.model) ?? models.find(m => m.default) ?? models[0]
      const modes = agent?.modes?.filter(m => m.risk !== 'dangerous').map(m => localizeAgentMode(t, agent, m)) ?? []
      const users = steps.filter(s => (s.kind === 'agent' && s.role === name) || ((s.kind === 'map' || s.kind === 'parallel') && s.resolve?.role === name))
      const update = (patch: Partial<FlowRole>) => change({ ...flow, roles: { ...flow.roles, [name]: { ...role, ...patch } } })
      function rename(id: string) {
        setAuto(prev => { const next = new Set(prev); next.delete(name); return next })
        change(renameRole(flow, name, id))
      }
      const label = roleLabel(t, flow.id, name, role.label)
      const problems = issues.filter(i => {
        const target = issueTarget(i)
        return target.row === 'role' && target.id === (/^[a-z0-9_]{1,32}$/.test(name) ? name : '?')
      }).map(i => ({ ...i, field: issueTarget(i).path }))
      const choices = (options: { id: string; label: string }[], current?: string | null) => <>
        <option value="">{t('flows.default')}</option>
        {current && !options.some(o => o.id === current) && <option disabled value={current}>{cleanHintText(current, 200)}</option>}
        {options.map(o => <option key={o.id} value={o.id}>{cleanHintText(o.label, 200) || cleanHintText(o.id, 200)}</option>)}
      </>
      return <Issues key={index} value={problems}>
        <fieldset aria-label={label} className="grid min-w-0 gap-2 rounded-lg border border-border bg-surface p-3 sm:grid-cols-2 lg:grid-cols-3 2xl:grid-cols-6">
          <Control label={t('flows.label')} path="label" value={flow.builtin ? label : role.label} onChange={v => update({ label: v || undefined })}
            onBlur={() => { if (auto.has(name) && role.label) rename(identifier(role.label, 'role', names.filter(n => n !== name))) }} />
          <Control label={t('options.agent')} path="agent" value={role.agent} onChange={v => update({ agent: v || undefined, model: undefined, thinking: undefined, mode: undefined })}>
            <option value="">{t('flows.pickLater')}</option>
            {role.agent && !agent && <option disabled value={role.agent}>{t('flows.unavailable')}</option>}
            {agents.map(a => {
              const blocked = !!a.host && (!a.enabled || a.status !== 'ready')
              const reason = blocked ? mirrorAgentProblem(t, a) ?? t('agent.status.disabled') : undefined
              const label = agentDisplayLabel(a) || a.id
              const host = a.host && (cleanHintText(a.host.name) || a.host.node_id)
              return <option key={a.id} value={a.id} disabled={blocked}>
                {[label, host && !label.endsWith(' · ' + host) && host, a.host && t('mirror.kind'), reason].filter(Boolean).join(' · ')}
              </option>
            })}
          </Control>
          <Control label={t('options.model')} path="model" value={role.model} onChange={v => update({ model: v || undefined, thinking: undefined })}>{choices(models, role.model)}</Control>
          <Control label={t('flows.thinking')} path="thinking" value={role.thinking} onChange={v => update({ thinking: v || undefined })}>{choices(model?.thinking?.options ?? [], role.thinking)}</Control>
          <Control label={t('flows.mode')} path="mode" value={role.mode} onChange={v => update({ mode: v || undefined })}>{role.mode && !modes.some(m => m.id === role.mode) && <option disabled value={role.mode}>{t('flows.unavailable')}</option>}
            {choices(modes)}
          </Control>
          <Control label={t('flows.differ')} path="differ_from" value={role.differ_from} onChange={v => update({ differ_from: v || undefined })}>
            {choices(names.filter(n => n !== name).map(id => ({ id, label: roleLabel(t, flow.id, id, flow.roles[id]?.label) })), role.differ_from)}
          </Control>
          <details className="col-span-full">
            <summary className="cursor-pointer py-1 text-fg-muted pointer-coarse:min-h-11">{t('flows.more')} · {name}</summary>
            <Identifier value={name} taken={names} change={rename} />
            <Button className="mt-2" size="sm" disabled={!!users.length} onClick={() => {
              const roles = { ...flow.roles }
              delete roles[name]
              for (const [id, r] of Object.entries(roles)) if (r.differ_from === name) roles[id] = { ...r, differ_from: undefined }
              change({ ...flow, roles })
            }}>{t('flows.removeRole')}</Button>
            {!!users.length && <p className="text-xs text-fg-muted">{t('flows.usedBy', { steps: users.map(s => stepLabel(t, flow.id, s)).join(', ') })}</p>}
          </details>
        </fieldset>
      </Issues>
    })}
    <Button size="sm" disabled={names.length >= 8} onClick={() => {
      const name = identifier('', 'role', names)
      setAuto(prev => new Set(prev).add(name))
      change({ ...flow, roles: { ...flow.roles, [name]: {} } })
    }}>{t('flows.addRole')}</Button>
  </section>
}
