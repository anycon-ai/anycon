import { ChevronDown, Copy } from 'lucide-react'
import { useTranslation } from 'react-i18next'
import type { AgentInfo } from '@/protocol'
import { agentDisplayLabel, mirrorAgentProblem } from '@/features/mirror/agent'
import { cleanHintText } from '@/lib/hint'
import { cn } from '@/ui/cn'
import { Menu, MenuContent, MenuRadioGroup, MenuRadioItem, MenuTrigger } from '@/ui/Menu'
import { AgentGlyph } from './AgentGlyph'
import { optionTrigger } from './SettingsControls'

export function AgentLabel({ agent }: { agent: AgentInfo }) {
  if (!agent.host) return <span className="min-w-0 truncate">{agent.label}</span>
  const label = agentDisplayLabel(agent)
  return (
    <span className="inline-flex min-w-0 items-center gap-1.5">
      <span className="min-w-0 truncate" title={label}>{label}</span>
      <MirrorMark />
    </span>
  )
}

/** 「镜像」标记：这个 agent 跑在别的节点上。 */
export function MirrorMark({ className }: { className?: string }) {
  const { t } = useTranslation()
  return (
    <span title={t('mirror.kind')} className={cn('shrink-0 text-accent-text', className)}>
      <Copy className="size-3" aria-hidden />
      <span className="sr-only">{t('mirror.kind')}</span>
    </span>
  )
}

export function MirrorAgentLocation({ agent }: { agent: AgentInfo }) {
  const { t } = useTranslation()
  if (!agent.host) return null
  return <p className="mb-1 text-xs text-fg-muted [overflow-wrap:anywhere]" data-testid="mirror-agent-location">{t('mirror.location', { name: cleanHintText(agent.host.name) || agent.host.node_id })}</p>
}

/** 只选 agent 的下拉（流程的角色）。模型和思考等级要一起选的地方（新建会话、派发）用 `ModelThinkingControl` 的 `agents`。 */
export function AgentPicker({ agents, value, onChange, stacked, testId, disabled, label }: {
  agents: readonly AgentInfo[]
  value: string
  onChange: (id: string) => void
  stacked: boolean
  testId: string
  disabled?: boolean
  /** 无障碍名称的前缀，缺省是「Agent」；同一页有多个选择器时用它区分。 */
  label?: string
}) {
  const { t } = useTranslation()
  const current = agents.find((a) => a.id === value)
  return (
    <div className={cn('min-w-0', stacked && 'space-y-1')}>
      {stacked ? <p className="text-xs font-medium text-fg-subtle">{t('options.agent')}</p> : null}
      <Menu>
        <MenuTrigger asChild>
          <button type="button" className={optionTrigger(stacked)} disabled={disabled} aria-label={`${label ?? t('options.agent')}: ${current ? agentDisplayLabel(current) : t('mirror.pickAgent')}${current?.host ? `, ${t('mirror.kind')}` : ''}`} data-testid={testId} data-value={value}>
            <AgentGlyph agent={value} size="sm" />
            {current ? <AgentLabel agent={current} /> : <span className="truncate">{t('mirror.pickAgent')}</span>}
            <ChevronDown className="size-3.5 shrink-0 opacity-60" aria-hidden />
          </button>
        </MenuTrigger>
        <MenuContent className="w-56" align={stacked ? 'start' : 'end'}>
          <MenuRadioGroup value={value} onValueChange={onChange}>
            {agents.map((agent) => {
              const blocked = agent.status !== 'ready' || !agent.enabled
              const reason = blocked && agent.host ? mirrorAgentProblem(t, agent) ?? t('agent.status.disabled') : null
              return (
                <MenuRadioItem key={agent.id} value={agent.id} disabled={blocked} testId={`${testId}-${agent.id}`}>
                  <span className="flex min-w-0 items-center gap-1.5">
                    <AgentGlyph agent={agent.id} size="sm" />
                    <AgentLabel agent={agent} />
                  </span>
                  {reason ? <span className="block text-xs text-fg-muted [overflow-wrap:anywhere]">{reason}</span> : null}
                </MenuRadioItem>
              )
            })}
          </MenuRadioGroup>
        </MenuContent>
      </Menu>
    </div>
  )
}
