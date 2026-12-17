import { useMemo, type ReactNode } from 'react'
import { Link } from '@tanstack/react-router'
import { ChevronRight, Lock, Plus, ServerOff, Settings } from 'lucide-react'
import { useTranslation } from 'react-i18next'
import { useDevices } from '@/api/queries'
import { DirectIndicator } from '@/components/DirectIndicator'
import { PageHeader } from '@/components/PageHeader'
import { connectionLabel, connectionTone } from '@/components/useConnectionLabel'
import { accountNodes, lockedNodes, removedNodes, unlockParam } from '@/features/unlock/nodes'
import { cleanHintText } from '@/lib/hint'
import { shortNodeId } from '@/lib/ids'
import { useNodeFilter } from '@/lib/nodeFilter'
import { nodeSystemLabel } from '@/lib/nodeSystem'
import { spaceLabelOf } from '@/lib/spaces'
import { useNodes } from '@/stores/nodes'
import { useSessions } from '@/stores/sessions'
import { buttonClass } from '@/ui/Button'
import { cn } from '@/ui/cn'
import { Dot, EmptyState, SectionTitle } from '@/ui/Misc'

// 列表外框 overflow-hidden：焦点描边画在行里面，不然四边都被裁掉
const rowLink = 'flex min-w-0 flex-1 items-center gap-3 px-4 py-3 text-left hover:bg-bg-hover focus-visible:-outline-offset-2'

/**
 * `/nodes`（spec/web.md § 4.4.1）：这个浏览器配对的所有节点，每台都能进节点首页和节点设置。
 * 不跟左栏的节点过滤器走：没有项目、没有会话的节点在左栏里什么都不显示，会话页也点不过去，要从这里进它的设置。
 * 下面另列账号下这个浏览器还没解锁的节点（去 `/unlock/:node`）和已从账号移除的节点（去它的页面忘记它），最后是「配对另一个节点」。
 */
export function NodesPage() {
  const { t } = useTranslation()
  const byId = useNodes((s) => s.byId)
  const order = useNodes((s) => s.order)
  const list = useSessions((s) => s.list)
  const { spaces } = useNodeFilter()
  const devices = useDevices()
  const account = accountNodes(devices.data)
  const locked = lockedNodes(devices.data, order)
  const removed = new Set(
    removedNodes(
      devices.data,
      devices.dataUpdatedAt ?? 0,
      order.map((id) => ({ id, pairedAt: byId[id]?.pairedAt ?? Number.POSITIVE_INFINITY })),
    ),
  )
  const sessionCount = useMemo(() => {
    const out: Record<string, number> = {}
    for (const s of Object.values(list)) if (!s.archived) out[s.node_id] = (out[s.node_id] ?? 0) + 1
    return out
  }, [list])
  const paired = order.filter((id) => byId[id] && !removed.has(id))

  return (
    <>
      <PageHeader root heading={false} crumbs={[{ label: t('nodeList.title') }]} />
      <div className="min-h-0 flex-1 overflow-y-auto">
        <div className="mx-auto w-full max-w-page-narrow space-y-8 p-4 md:p-6">
          <div>
            <h1 className="text-xl font-semibold">{t('nodeList.title')}</h1>
            <p className="mt-1 text-sm text-fg-muted">{t('nodeList.subtitle')}</p>
          </div>

          {paired.length === 0 ? (
            <EmptyState title={t('sidebar.noNode')} />
          ) : (
            <List testId="nodes-paired">
              {paired.map((id) => {
                const n = byId[id]!
                const name = cleanHintText(n.name) || id.slice(0, 8)
                const param = shortNodeId(id, order)
                const space = spaceLabelOf(spaces, id)
                const workspace = n.info?.capabilities.workspace !== false
                const details = [
                  connectionLabel(n.conn, t),
                  n.info ? `${nodeSystemLabel(n.info)} · v${n.info.version}` : null,
                  workspace && n.projectsLoaded ? t('nodeList.projects', { count: n.projects.length }) : null,
                  t('nodeList.sessions', { count: sessionCount[id] ?? 0 }),
                ].filter(Boolean)
                return (
                  <li key={id} className="flex items-center" data-testid="nodes-row" data-node={id}>
                    <Link to="/n/$node" params={{ node: param }} className={rowLink} data-testid="nodes-home">
                      <Dot tone={connectionTone(n.conn)} testId="node-status-dot" />
                      <DirectIndicator node={n} />
                      <span className="min-w-0 flex-1">
                        <span className="flex items-baseline gap-2">
                          <span className="truncate text-sm font-medium">{name}</span>
                          {space ? <span className="shrink-0 text-xs text-fg-subtle">{space}</span> : null}
                        </span>
                        <span className="block truncate text-xs text-fg-subtle">{details.join(' · ')}</span>
                      </span>
                    </Link>
                    <Link
                      to="/n/$node/settings"
                      params={{ node: param }}
                      // 可访问名称以看得见的「设置」开头，再带上节点名：读屏一排排读下来分得清是哪台的设置
                      aria-label={t('nodeList.settingsOf', { node: name })}
                      className={cn(buttonClass('ghost'), 'mr-2 px-3')}
                      data-testid="nodes-settings"
                    >
                      <Settings className="size-4" aria-hidden />
                      {t('nodeList.settings')}
                    </Link>
                  </li>
                )
              })}
            </List>
          )}

          {locked.length > 0 ? (
            <section aria-labelledby="nodes-locked-title">
              <SectionTitle>
                <span id="nodes-locked-title">{t('sidebar.locked')}</span>
              </SectionTitle>
              <List testId="nodes-locked">
                {locked.map((n) => (
                  <li key={n.id}>
                    <Link to="/unlock/$node" params={{ node: unlockParam(n, account) }} className={rowLink} data-testid="nodes-locked-row">
                      <Lock className="size-icon shrink-0 text-fg-subtle" aria-hidden />
                      <RowText name={cleanHintText(n.name) || n.id.slice(0, 8)} hint={t('sidebar.lockedHint')} />
                      <ChevronRight className="size-icon shrink-0 text-fg-subtle" aria-hidden />
                    </Link>
                  </li>
                ))}
              </List>
            </section>
          ) : null}

          {removed.size > 0 ? (
            <section aria-labelledby="nodes-removed-title">
              <SectionTitle>
                <span id="nodes-removed-title">{t('sidebar.removed')}</span>
              </SectionTitle>
              <List testId="nodes-removed">
                {[...removed].map((id) => (
                  <li key={id}>
                    <Link to="/n/$node" params={{ node: shortNodeId(id, order) }} className={rowLink} data-testid="nodes-removed-row">
                      <ServerOff className="size-icon shrink-0 text-fg-subtle" aria-hidden />
                      <RowText name={cleanHintText(byId[id]?.name) || id.slice(0, 8)} hint={t('sidebar.removedHint')} />
                      <ChevronRight className="size-icon shrink-0 text-fg-subtle" aria-hidden />
                    </Link>
                  </li>
                ))}
              </List>
            </section>
          ) : null}

          <Link to="/pair" className={buttonClass('secondary')} data-testid="nodes-pair">
            <Plus className="size-4" aria-hidden />
            {t('sidebar.addNode')}
          </Link>
        </div>
      </div>
    </>
  )
}

function List({ children, testId }: { children: ReactNode; testId: string }) {
  return (
    <ul className="divide-y divide-border overflow-hidden rounded-lg border border-border" data-testid={testId}>
      {children}
    </ul>
  )
}

function RowText({ name, hint }: { name: string; hint: string }) {
  return (
    <span className="min-w-0 flex-1">
      <span className="block truncate text-sm font-medium">{name}</span>
      <span className="block truncate text-xs text-fg-subtle">{hint}</span>
    </span>
  )
}
