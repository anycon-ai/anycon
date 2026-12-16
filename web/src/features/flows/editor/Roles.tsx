import { useId, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { Bot, ChevronDown, Plus } from 'lucide-react'
import type { Flow, FlowIssue, FlowRole } from '@/protocol'
import { useNodes } from '@/stores/nodes'
import { agentDisplayLabel, localizeAgentMode, mirrorAgentProblem } from '@/features/mirror/agent'
import { cleanHintText } from '@/lib/hint'
import { Button } from '@/ui/Button'
import { Chip } from '@/ui/Misc'
import { cn } from '@/ui/cn'
import { roleAgents } from '../roleAgent'
import { identifier, normalizeFlow, renameRole, rows } from '../model/outline'
import { issueTarget } from '../model/issues'
import { Control, grid, Identifier, Issues, moreTrigger, section, wide } from './Fields'
import { roleName, stepName } from './summary'
import { SelectOption } from '@/ui/Select'
import { Disclosure } from '@/ui/Disclosure'

/** 角色：每个一张紧凑的卡片（名字和一行摘要），点开在原地展开它的字段。同时只展开一张。 */
export function Roles({ node, flow, issues, change, fresh, locked }: {
  node: string; flow: Flow; issues: FlowIssue[]; change: (flow: Flow) => void; fresh: boolean; locked: boolean
}) {
  const { t } = useTranslation()
  const base = useId()
  const { editable: agents } = roleAgents(useNodes(s => s.byId[node]))
  const names = Object.keys(flow.roles)
  const [auto, setAuto] = useState(() => new Set(fresh ? ['role'] : []))
  const [open, setOpen] = useState<string>()
  const steps = rows(normalizeFlow(flow).body).map(r => r.step)
  return <section aria-labelledby={base + '-title'} className="space-y-3">
    {/* 「添加角色」放在标题这一行的右边：角色是一个、三个还是八个，它都不占卡片格子。 */}
    <div className="flex items-start gap-3">
      <div className="min-w-0 flex-1">
        <h2 id={base + '-title'} className={section}>{t('flows.roles')}</h2>
        <p className="mt-1 text-xs text-fg-muted">{t('flows.rolesHint')}</p>
      </div>
      {!locked && <Button size="sm" className="shrink-0 pointer-coarse:h-11" icon={<Plus aria-hidden className="size-4" />} disabled={names.length >= 8} onClick={() => {
        const name = identifier('', 'role', names)
        setAuto(prev => new Set(prev).add(name))
        change({ ...flow, roles: { ...flow.roles, [name]: {} } })
        setOpen(name)
      }}>{t('flows.addRole')}</Button>}
    </div>
    <div className="grid gap-3 sm:grid-cols-2 lg:grid-cols-3">
      {Object.entries(flow.roles).map(([name, role], index) => {
        const agent = agents.find(a => a.id === role.agent)
        const models = agent?.models ?? []
        const model = models.find(m => m.id === role.model) ?? models.find(m => m.default) ?? models[0]
        const modes = agent?.modes?.filter(m => m.risk !== 'dangerous').map(m => localizeAgentMode(t, agent, m)) ?? []
        const users = steps.filter(s => (s.kind === 'agent' && s.role === name) || ((s.kind === 'map' || s.kind === 'parallel') && s.resolve?.role === name))
        const update = (patch: Partial<FlowRole>) => change({ ...flow, roles: { ...flow.roles, [name]: { ...role, ...patch } } })
        function rename(id: string) {
          setAuto(prev => { const next = new Set(prev); next.delete(name); return next })
          const next = renameRole(flow, name, id)
          change(next)
          if (next !== flow && open === name) setOpen(id)
        }
        const label = roleName(t, flow, name)
        const problems = issues.filter(i => {
          const target = issueTarget(i)
          return target.row === 'role' && target.id === (/^[a-z0-9_]{1,32}$/.test(name) ? name : '?')
        }).map(i => ({ ...i, field: issueTarget(i).path }))
        const choices = (options: { id: string; label: string }[], current?: string | null) => <>
          <SelectOption value="">{t('flows.default')}</SelectOption>
          {current && !options.some(o => o.id === current) && <SelectOption disabled value={current}>{cleanHintText(current, 200)}</SelectOption>}
          {options.map(o => <SelectOption key={o.id} value={o.id}>{cleanHintText(o.label, 200) || cleanHintText(o.id, 200)}</SelectOption>)}
        </>
        const thinking = role.thinking && (model?.thinking?.options.find(o => o.id === role.thinking)?.label ?? role.thinking)
        const brief = [
          role.agent ? (agent ? agentDisplayLabel(agent) || agent.id : t('flows.unavailable')) : t('flows.pickLater'),
          role.agent && role.model && cleanHintText(models.find(m => m.id === role.model)?.label || role.model, 80),
          thinking && t('flows.thinkingShort', { level: cleanHintText(thinking, 40) }),
          role.differ_from && t('flows.differShort', { role: roleName(t, flow, role.differ_from) }),
        ].filter((v): v is string => !!v)
        const expanded = open === name
        const panel = base + '-role-' + index
        return <div key={index} className={cn('min-w-0 rounded-lg border border-border bg-surface shadow-xs', expanded && 'border-accent ring-1 ring-accent forced-colors:outline-2 forced-colors:outline-offset-1 forced-colors:outline-[Highlight] forced-colors:[outline-style:solid] sm:col-span-2 lg:col-span-3')}>
          <button type="button" aria-expanded={expanded} aria-controls={expanded ? panel : undefined} onClick={() => setOpen(expanded ? undefined : name)}
            className="flex w-full min-w-0 items-start gap-3 rounded-lg p-3 text-left hover:bg-bg-hover active:bg-bg-muted focus-visible:-outline-offset-2">
            <span aria-hidden className="flex size-8 shrink-0 items-center justify-center rounded-lg bg-bg-muted text-fg-muted"><Bot className="size-4" /></span>
            <span className="min-w-0 flex-1">
              <span className="flex flex-wrap items-center gap-x-2 gap-y-1"><span className="font-semibold">{label}</span>
                {!!problems.length && <Chip tone="danger">{t('flows.needsEdit')}</Chip>}</span>
              {/* 摘要按「 · 」分段：只在分段之间换行，一段太长就截断，完整内容在 title 里。 */}
              <span title={brief.join(' · ')} className="mt-0.5 flex flex-wrap gap-x-1 text-xs text-fg-muted">
                {brief.map((part, i) => <span key={i} className="max-w-full truncate">{i < brief.length - 1 ? part + ' · ' : part}</span>)}
              </span>
            </span>
            <ChevronDown aria-hidden className={cn('mt-1 size-4 shrink-0 text-fg-muted transition-transform', expanded && 'rotate-180')} />
          </button>
          {expanded && <div id={panel} role="group" aria-label={label} className="border-t border-border p-3">
            <Issues value={problems}>
              <fieldset disabled={locked} className={grid}>
                <Control label={t('flows.label')} path="label" value={flow.builtin ? label : role.label} placeholder={label} onChange={v => update({ label: v || undefined })}
                  onBlur={() => { if (auto.has(name) && role.label) rename(identifier(role.label, 'role', names.filter(n => n !== name))) }} />
                <Control label={t('options.agent')} path="agent" value={role.agent} onChange={v => update({ agent: v || undefined, model: undefined, thinking: undefined, mode: undefined })}>
                  <SelectOption value="">{t('flows.pickLater')}</SelectOption>
                  {role.agent && !agent && <SelectOption disabled value={role.agent}>{t('flows.unavailable')}</SelectOption>}
                  {agents.map(a => {
                    const blocked = !!a.host && (!a.enabled || a.status !== 'ready')
                    const reason = blocked ? mirrorAgentProblem(t, a) ?? t('agent.status.disabled') : undefined
                    const label = agentDisplayLabel(a) || a.id
                    const host = a.host && (cleanHintText(a.host.name) || a.host.node_id)
                    return <SelectOption key={a.id} value={a.id} disabled={blocked}>
                      {[label, host && !label.endsWith(' · ' + host) && host, a.host && t('mirror.kind'), reason].filter(Boolean).join(' · ')}
                    </SelectOption>
                  })}
                </Control>
                <Control label={t('options.model')} path="model" value={role.model} onChange={v => update({ model: v || undefined, thinking: undefined })}>{choices(models, role.model)}</Control>
                <Control label={t('flows.thinking')} path="thinking" value={role.thinking} onChange={v => update({ thinking: v || undefined })}>{choices(model?.thinking?.options ?? [], role.thinking)}</Control>
                <Control label={t('flows.mode')} path="mode" value={role.mode} onChange={v => update({ mode: v || undefined })}>{role.mode && !modes.some(m => m.id === role.mode) && <SelectOption disabled value={role.mode}>{t('flows.unavailable')}</SelectOption>}
                  {choices(modes)}
                </Control>
                <Control label={t('flows.differ')} path="differ_from" value={role.differ_from} onChange={v => update({ differ_from: v || undefined })}>
                  {choices(names.filter(n => n !== name).map(id => ({ id, label: roleName(t, flow, id) })), role.differ_from)}
                </Control>
                {/* 收起时只隐藏不卸载：标识符的草稿要到提交时才写回流程 */}
                <Disclosure keepMounted className={wide} triggerClassName={moreTrigger} title={t('flows.more')} contentClassName="mt-2 space-y-2">
                    <Identifier value={name} taken={names} change={rename} />
                    <Button size="sm" disabled={!!users.length} onClick={() => {
                      const roles = { ...flow.roles }
                      delete roles[name]
                      for (const [id, r] of Object.entries(roles)) if (r.differ_from === name) roles[id] = { ...r, differ_from: undefined }
                      setOpen(undefined)
                      change({ ...flow, roles })
                    }}>{t('flows.removeRole')}</Button>
                    {!!users.length && <p className="text-xs text-fg-muted">{t('flows.usedBy', { steps: users.map(s => stepName(t, flow, s)).join(', ') })}</p>}
                </Disclosure>
              </fieldset>
            </Issues>
          </div>}
        </div>
      })}
    </div>
  </section>
}
