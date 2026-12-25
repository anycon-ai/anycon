import { useTranslation } from 'react-i18next'
import type { UsageWindow } from '@/protocol'
import { AgentGlyph } from '@/components/AgentGlyph'
import { useNow } from '@/lib/useNow'
import { readyAgents, useNodes } from '@/stores/nodes'
import { Card, SectionTitle } from '@/ui/Misc'
import { liveWindows } from './model'
import { limitKey, LimitRow } from './ui'

/** 一个 agent 的几个窗口并排放，放不下就折行。 */
export function UsageWindows({ agentId, limits, className }: { agentId: string; limits: readonly UsageWindow[]; className?: string }) {
  const now = Date.now()
  return (
    <div className={className} data-testid="agent-usage" data-agent={agentId}>
      <div className="grid grid-cols-[repeat(auto-fill,minmax(13rem,1fr))] gap-x-6">
        {limits.map((w) => (
          <LimitRow key={limitKey(w)} limit={w} now={now} testId="agent-limit" />
        ))}
      </div>
    </div>
  )
}

/** 节点首页的「账号额度」：一个 agent 一行，没有数的不占行。镜像 agent 的用量是源节点的，在那个节点的首页上看。 */
export function NodeUsage({ nodeId }: { nodeId: string }) {
  const { t } = useTranslation()
  const entry = useNodes((s) => s.byId[nodeId])
  const now = useNow(60_000, !!entry?.usage?.length)
  const rows = readyAgents(entry)
    .filter((a) => !a.host)
    .map((agent) => ({ agent, limits: liveWindows(entry?.usage?.find((u) => u.id === agent.id)?.limits, now) }))
    .filter((r) => r.limits.length > 0)
  if (rows.length === 0) return null
  return (
    <section aria-labelledby="usage-title" data-testid="node-usage">
      <SectionTitle>
        <span id="usage-title">{t('info.limits')}</span>
      </SectionTitle>
      <Card className="divide-y divide-border px-4">
        {rows.map(({ agent, limits }) => (
          <div key={agent.id} className="flex flex-col gap-x-6 py-2 sm:flex-row sm:items-start">
            <p className="flex shrink-0 items-center gap-2 py-1.5 text-sm font-medium sm:w-32">
              <AgentGlyph agent={agent.id} />
              <span className="min-w-0 truncate">{agent.label}</span>
            </p>
            <UsageWindows agentId={agent.id} limits={limits} className="min-w-0 flex-1" />
          </div>
        ))}
      </Card>
    </section>
  )
}
