// 一条规则的几个展示件，规则页、「待处理」的详情共用。规则的文字是用户内容，也可能是 agent 写的待确认的话：
// 一律按纯文字显示（保留换行，不当 Markdown、不当 HTML）。
import { Link } from '@tanstack/react-router'
import type { TFunction } from 'i18next'
import { useTranslation } from 'react-i18next'
import { cleanHintText } from '@/lib/hint'
import { formatRelative } from '@/lib/format'
import { shortNodeId } from '@/lib/ids'
import { useNodes } from '@/stores/nodes'
import { useSessions } from '@/stores/sessions'
import { Chip, type Tone } from '@/ui/Misc'
import { cn } from '@/ui/cn'
import { useMinute } from '@/features/inbox/ui/info'
import { groupPeers, openRuleAlignment, useRuleSync } from '../groupSync'
import { isStaleRule, sourceOf, statusOf, type ViewRule } from '../store'

export { RuleText } from './RuleText'

const STATUS_TONE: Record<ReturnType<typeof statusOf>, Tone> = { pending: 'warning', active: 'success', disabled: 'neutral', rejected: 'neutral', unknown: 'neutral' }

/** 状态：每种都带文字。不认识的状态（更新的 daemon）按「不生效」显示。 */
export function RuleStatusChip({ rule }: { rule: Pick<ViewRule, 'status' | 'stale'> }) {
  const { t } = useTranslation()
  const s = statusOf(rule)
  // 过期的规则还是 `active`，但不再交给 agent：标签写「过期」，不写「生效」
  if (isStaleRule(rule)) {
    return (
      <Chip tone="warning" testId="rule-status" dataState="stale">
        {t('rules.status.stale')}
      </Chip>
    )
  }
  return (
    <Chip tone={STATUS_TONE[s]} testId="rule-status" dataState={s}>
      {t(`rules.status.${s}`)}
    </Chip>
  )
}

/** 范围：全节点，或某个项目。 */
export function ruleScope(t: TFunction, rule: Pick<ViewRule, 'project'>): string {
  return rule.project ? t('rules.scope.project', { project: cleanHintText(rule.project) || rule.project }) : t('rules.scope.node')
}

/** 来源一行：手写 / 答复里记成规则 / agent 提的（带回到那个会话的链接）/ 提炼出来的；不认识的种类按「不是人写的」。 */
export function RuleSourceLine({ rule }: { rule: ViewRule }) {
  const { t } = useTranslation()
  const order = useNodes((s) => s.order)
  const sessionId = rule.source.session_id ?? undefined
  const sessionKnown = useSessions((s) => (sessionId ? s.list[sessionId]?.node_id === rule.node_id : false))
  const kind = sourceOf(rule)
  const label = t(`rules.source.${kind}`)
  return (
    <span data-testid="rule-source" data-kind={kind}>
      {label}
      {sessionId ? (
        <>
          {' · '}
          {sessionKnown ? (
            <Link to="/n/$node/s/$session" params={{ node: shortNodeId(rule.node_id, order), session: sessionId }} search={kind === 'extracted' && rule.source.seq != null ? { seq: rule.source.seq } : {}} className="font-medium text-accent-text hover:underline" data-testid="rule-source-session">
              {t('rules.source.session')}
            </Link>
          ) : (
            <span data-testid="rule-source-gone">{t('rules.source.sessionGone')}</span>
          )}
        </>
      ) : null}
    </span>
  )
}

/**
 * 范围、来源、状态、最近一次用到的时间。`compact`（规则页的卡片）：合成一行——chip 在前，来源和时间用「 · 」接在后面，
 * 放不下再折行；内容和分行的写法一样多。
 */
export function RuleMeta({ rule, showNode, compact }: { rule: ViewRule; showNode?: boolean; compact?: boolean }) {
  const { t, i18n } = useTranslation()
  useMinute()
  const records = useRuleSync((s) => s.records)
  const peers = groupPeers(rule.node_id)
  const pending = records.filter((r) => r.rule_id === rule.id && (r.node === rule.node_id || peers.includes(r.node)))
  const failed = pending.some((r) => r.state === 'failed')
  const nodeName = useNodes((s) => s.byId[rule.node_id]?.name)
  const chips = (
    <>
      <RuleStatusChip rule={rule} />
      {rule.sync === 'group' ? <Chip tone="info" testId="rule-group">{t('rules.group.badge')}</Chip> : null}
      {pending.length > 0 ? <button type="button" onClick={() => openRuleAlignment(rule.node_id)} className={cn(failed ? 'text-danger' : 'text-fg-muted', compact && 'min-h-6 rounded-sm text-xs underline-offset-2 hover:underline pointer-coarse:min-h-11')} data-testid="rule-sync-status">{failed ? t('rules.group.failed') : t('rules.group.syncing', { count: pending.length })}</button> : null}
      <Chip tone="info" testId="rule-scope">
        {ruleScope(t, rule)}
      </Chip>
      {showNode ? (
        <Chip testId="rule-node">{cleanHintText(nodeName) || rule.node_id.slice(0, 8)}</Chip>
      ) : null}
    </>
  )
  const used = rule.last_injected_ms ? t('rules.lastUsed', { time: formatRelative(rule.last_injected_ms, i18n.language) }) : t('rules.neverUsed')
  if (compact) {
    const dot = <span aria-hidden className="text-fg-muted">·</span>
    return (
      <div className="flex flex-wrap items-center gap-x-1.5 gap-y-1 text-xs text-fg-muted" data-testid="rule-meta">
        {chips}
        {dot}
        <RuleSourceLine rule={rule} />
        {dot}
        <span data-testid="rule-last-used">{used}</span>
      </div>
    )
  }
  return (
    <div className="space-y-1" data-testid="rule-meta">
      <div className="flex flex-wrap items-center gap-1.5">{chips}</div>
      <p className="text-xs text-fg-subtle">
        <RuleSourceLine rule={rule} />
      </p>
      <p className="text-xs text-fg-subtle" data-testid="rule-last-used">
        {used}
      </p>
    </div>
  )
}
