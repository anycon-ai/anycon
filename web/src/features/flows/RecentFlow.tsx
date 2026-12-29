import { useId } from 'react'
import { useTranslation } from 'react-i18next'
import { useNodes } from '@/stores/nodes'
import { usePrefs } from '@/stores/prefs'
import { Button } from '@/ui/Button'
import { BUILTIN_FLOW, flowName } from './labels'
import { useLibraries } from './library/store'
import { lastFlowKey } from './service'

/**
 * 这个项目上次用过的流程，点一下等于在选流程的下拉里选中它（spec/web.md § 17.1）。不预选。
 * 记着的流程已经删掉、需要修改、节点跑不了，或者已经选中时不显示。
 */
export function RecentFlow({ node, project, routing, flowId, busy, change }: {
  node: string; project: string; routing: boolean; flowId: string; busy: boolean; change: (id: string) => void
}) {
  const { t } = useTranslation()
  const nameId = useId()
  const recent = usePrefs(s => project ? s.lastFlow[lastFlowKey(node, project)] : undefined)
  const parallel = useNodes(s => s.byId[node]?.info?.capabilities.flow_parallel === true)
  const item = useLibraries(s => s.nodes[node]?.items?.find(flow => flow.id === recent))
  if (!recent || recent === flowId) return null
  // 没有流程库的节点只能用内置模板
  if (routing ? !item || !!item.errors?.length || (!parallel && item.bounds.max_parallel > 1) : recent !== BUILTIN_FLOW) return null
  return <div className="flex flex-wrap items-center gap-2" data-testid="dispatch-recent-flow">
    <span id={nameId} className="min-w-0 text-fg-muted [overflow-wrap:anywhere]">{t('dispatch.recentFlow', { name: flowName(t, recent, item?.name ?? '') })}</span>
    <Button size="sm" className="shrink-0 pointer-coarse:h-11" disabled={busy} aria-describedby={nameId} onClick={() => change(recent)} data-testid="dispatch-recent-flow-use">
      {t('dispatch.recentFlowUse')}
    </Button>
  </div>
}
