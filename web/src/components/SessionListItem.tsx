import { Link } from '@tanstack/react-router'
import { Flag, GitBranch } from 'lucide-react'
import type { ReactNode } from 'react'
import { useTranslation } from 'react-i18next'
import { setFollowUp } from '@/features/session/actions'
import { displayStatus, type SessionDisplayStatus } from '@/features/session/group'
import { isFollowUp, isUnread } from '@/features/session/marks'
import { describeMarkError } from '@/lib/errors'
import { useNodeParam } from '@/lib/nav'
import { useNodes } from '@/stores/nodes'
import type { SessionItem } from '@/stores/sessions'
import { toast } from '@/stores/ui'
import { cn } from '@/ui/cn'
import { Chip } from '@/ui/Misc'
import { AgentGlyph } from './AgentGlyph'
import { CompactTime } from './CompactTime'
import { SessionDot, SessionStatusIcon, sessionTone, UnreadDot } from './StatusDot'
import { useAgentLabel } from '@/features/session/agentLabel'

/**
 * `pending`：等审批的请求数，≥ 2 时并进「等待审批」的 chip（「等待审批 · 2」），不另画一个 chip。
 * `plain`：只写字、不带状态图形——用在行首已经有状态图形的地方（会话列表行），一行里只画一个状态图形。
 */
export function SessionStatusChip({ status, testId, pending = 0, plain, className }: { status: SessionDisplayStatus; testId?: string; pending?: number; plain?: boolean; className?: string }) {
  const { t } = useTranslation()
  const label = t(`status.session.${status}`)
  const text = status === 'waiting_permission' && pending > 1 ? `${label} · ${pending}` : label
  if (plain)
    return (
      <Chip tone={sessionTone(status)} testId={testId} title={text} className={className}>
        {text}
      </Chip>
    )
  return (
    // 图标的形状随状态不同（和左栏的状态点一致），状态不只靠颜色
    <Chip tone={sessionTone(status)} testId={testId} pulse={status === 'running' || status === 'starting' || status === 'background'} title={text} icon={<SessionStatusIcon status={status} />} className={className}>
      {text}
    </Chip>
  )
}

/** 第二行里两项之间的「·」：单独一个元素，左右的间距都是这一行的 `gap`。 */
function Sep() {
  return (
    <span aria-hidden className="shrink-0">
      ·
    </span>
  )
}

/**
 * 会话列表（节点首页「最近会话」、项目页）：一个带边框的块，行之间是分隔线（web/DESIGN.md「会话列表行」）。
 * 里面放 `SessionListItem`。
 */
export function SessionList({ children, className, testId }: { children: ReactNode; className?: string; testId?: string }) {
  return (
    <ul className={cn('divide-y divide-border rounded-lg border border-border bg-surface', className)} data-testid={testId}>
      {children}
    </ul>
  )
}

/**
 * 会话列表的一行，两行字：
 *   第一行：状态图形、标题（未读加粗 + 小红点）、「完成后提醒」「已归档」chip；右边是状态（只有字）、时间。
 *     行首的图形是这一行唯一的状态图形；窄屏上右边的状态字只留给读屏。
 *   第二行：agent 图形 + 模型、项目（`showProject`）、分支，后面跟「 — 最后一条消息的摘要」（和标题相同时不显示）。
 *     放不下时先截摘要（截到没有为止），再截分支名，再截项目名；agent 图形和模型名不截。
 * 整行（除了最右边的「完成后提醒」开关）是一个链接；开关不放进链接里：按钮不能嵌在 `<a>` 里。
 * `card`：单独成卡片（节点首页「临时会话」一节，右边另有「转成项目」按钮），不放在 `SessionList` 里。
 */
export function SessionListItem({ session, showProject, card }: { session: SessionItem; showProject?: boolean; card?: boolean }) {
  const { t } = useTranslation()
  const shown = displayStatus(session)
  const nodeParam = useNodeParam(session.node_id)
  const offline = useNodes((n) => n.byId[session.node_id]?.conn !== 'ready')
  const agentLabel = useAgentLabel(session.node_id, session.agent)
  const marked = isFollowUp(session)
  const unread = isUnread(session)
  const toggleLabel = marked ? t('followUp.unmark') : t('followUp.mark')
  const title = session.title || session.id
  // 摘要和标题一样（新会话的标题取自第一条消息）时不再重复一遍
  const preview = session.preview && session.preview.trim() !== (session.title ?? '').trim() ? session.preview : null
  const Root = card ? 'div' : 'li'
  return (
    <Root
      className={cn('flex items-stretch hover:bg-bg-hover', card ? 'rounded-lg border border-border bg-surface' : 'first:rounded-t-[calc(var(--radius-lg)-1px)] last:rounded-b-[calc(var(--radius-lg)-1px)]')}
      data-follow-up={marked ? 'true' : undefined}
    >
      <Link
        to="/n/$node/s/$session"
        params={{ node: nodeParam, session: session.id }}
        className="grid min-w-0 flex-1 grid-cols-[auto_minmax(0,1fr)] items-center gap-x-2 gap-y-0.5 rounded-[inherit] py-2 pl-3 pointer-fine:py-1.5 focus-visible:-outline-offset-2"
        data-testid="session-list-item"
      >
        <SessionDot status={shown} />
        <span className="flex min-w-0 items-center gap-2 text-sm">
          <span className={cn('truncate', unread ? 'font-semibold' : 'font-medium')}>{title}</span>
          {unread ? <UnreadDot /> : null}
          {marked ? (
            <Chip tone="info" icon={<Flag className="size-3" aria-hidden />} testId="follow-up-chip-row">
              {t('followUp.chip')}
            </Chip>
          ) : null}
          {/* 等审批的数量并在右边的状态 chip 里；状态没显示成等审批时（少见）才单独画 */}
          {session.pending_permissions > 0 && shown !== 'waiting_permission' ? <Chip tone="warning">{t('session.pendingCount', { count: session.pending_permissions })}</Chip> : null}
          {session.archived ? <Chip>{t('session.archived')}</Chip> : null}
          <span className="ml-auto flex shrink-0 items-center gap-2">
            <SessionStatusChip status={shown} pending={session.pending_permissions} plain className="max-sm:sr-only" testId="session-list-status" />
            <CompactTime ts={session.updated_at_ms} className="min-w-[3ch] text-right" testId="session-list-time" />
          </span>
        </span>
        <span className="col-start-2 flex min-w-0 items-center gap-1.5 overflow-hidden text-xs text-fg-muted" data-testid="session-list-meta">
          <span className="inline-flex shrink-0 items-center gap-1" title={agentLabel}>
            <AgentGlyph agent={session.agent} size="sm" />
            {/* agent 的 id 不写成文字：图形 + 悬停提示 / 读屏文字；没有模型名时写 agent 的显示名 */}
            {session.settings.model ? <span className="sr-only">{agentLabel}</span> : null}
            <span className="whitespace-nowrap">{session.settings.model || agentLabel}</span>
          </span>
          {showProject && session.project ? (
            <>
              <Sep />
              <span className="min-w-0 truncate" data-testid="session-list-project">
                {session.project}
              </span>
            </>
          ) : null}
          {session.worktree ? (
            <>
              <Sep />
              {/* 收缩系数远大于项目名：摘要截没了以后，多出来的宽度几乎全由分支名让出，分支名截到只剩图标和「…」才轮到项目名 */}
              <span className="inline-flex min-w-10 shrink-[100000] items-center gap-1 font-mono" data-testid="session-list-branch" title={session.worktree.branch}>
                <GitBranch className="size-3 shrink-0" aria-hidden />
                <span className="min-w-0 truncate">{session.worktree.branch}</span>
              </span>
            </>
          ) : null}
          {preview ? (
            // 基准宽度 0：只占剩下的空间，最先被截，截到没有为止
            <span className="flex min-w-0 flex-1 basis-0 items-center gap-1.5 overflow-hidden" data-testid="session-list-preview">
              <span aria-hidden className="shrink-0">
                —
              </span>
              <span className="min-w-0 truncate">{preview}</span>
            </span>
          ) : null}
        </span>
      </Link>
      <button
        type="button"
        aria-label={toggleLabel}
        title={toggleLabel}
        aria-pressed={marked}
        disabled={offline}
        onClick={() => void setFollowUp(session.node_id, session.id, !marked).catch((e: unknown) => toast.error(describeMarkError(e, t)))}
        className={cn('flex shrink-0 items-start self-stretch rounded-md pt-2.5 pr-3 pl-2 hover:text-fg focus-visible:-outline-offset-2 disabled:opacity-40 pointer-fine:pt-2 pointer-coarse:px-3.5', marked ? 'text-info' : 'text-fg-subtle/60')}
        data-testid="session-follow-up-toggle"
      >
        <Flag className={cn('size-4', marked && 'fill-current')} aria-hidden />
      </button>
    </Root>
  )
}
