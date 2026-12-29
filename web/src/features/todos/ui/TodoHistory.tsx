import { TwinHistoryEvent } from '@/features/twin/TodoParts'
import { useEffect, useMemo, useState } from 'react'
import { Link } from '@tanstack/react-router'
import { useTranslation } from 'react-i18next'
import { CheckCircle2, CircleDot, Database, FileText, Hand, Play, Repeat, RotateCw, Send, SkipForward, XCircle } from 'lucide-react'
import { Markdown } from '@/components/Markdown'
import { SessionDot } from '@/components/StatusDot'
import { formatDateTime } from '@/lib/format'
import { cleanHintText } from '@/lib/hint'
import { shortNodeId } from '@/lib/ids'
import { useNodes } from '@/stores/nodes'
import { useSessions } from '@/stores/sessions'
import { Button } from '@/ui/Button'
import { Spinner } from '@/ui/Misc'
import type { TodoEvent } from '@/protocol'
import { useHistoryEntry, loadHistory, loadMoreHistory } from '../history'
import { wasDispatched } from '../activity'
import { isKnownFlowReason } from '../flowReasons'
import { repeatTemplateOf } from '../repeat'
import { useTodos } from '../store'
import type { ViewTodo } from '../types'
import { HistoryCard, historyListClass, historyQuoteClass } from './HistoryCard'

/** 到会话页的链接 + 它现在的状态点；会话不在了（被删了）就写明，不留一个点了没用的链接。 */
export function SessionRef({ nodeId, sessionId, label }: { nodeId: string; sessionId: string; label?: string }) {
  const { t } = useTranslation()
  const order = useNodes((s) => s.order)
  const sess = useSessions((s) => s.list[sessionId])
  if (!sess) {
    return (
      <span className="text-xs text-fg-subtle" data-testid="history-session-gone">
        {t('todos.history.sessionGone')}
      </span>
    )
  }
  return (
    <Link to="/n/$node/s/$session" params={{ node: shortNodeId(nodeId, order), session: sessionId }} className="inline-flex min-h-8 items-center gap-1.5 text-sm font-medium text-accent-text hover:underline max-md:min-h-11" data-testid="history-session-link" data-status={sess.status}>
      <SessionDot status={sess.status} />
      <span>{label ?? t('todos.history.openSession')}</span>
      <span className="sr-only">{t(`status.session.${sess.status}`)}</span>
    </Link>
  )
}

/**
 * 「经过」（spec/web.md § 4.12）：派发、每一轮的结果、人改的状态，从新到旧（最新的在最上面）；下面是每个关联会话和它现在的状态。
 * 画成一条时间线：每条事件是一张卡片（`HistoryCard`），标题和时间在卡片顶上，链接在底下。
 * 更早的不放按钮：列表末尾接近视口时自动往回翻一页。
 * `result` 的文字是 agent 写的，按不可信的内容渲染（同一条消毒的 Markdown 管线，从不当 HTML）。只在派发过的项上出现。
 */
export function TodoHistory({ item }: { item: ViewTodo }) {
  const { t, i18n } = useTranslation()
  const order = useNodes((s) => s.order)
  const entry = useHistoryEntry(item.node_id, item.id)
  const ready = useNodes((s) => s.byId[item.node_id]?.conn === 'ready')
  const synced = useNodes((s) => s.byId[item.node_id]?.synced === true)
  // 开始过流程运行的项也有「经过」（`flow_*` 事件），哪怕还没派出会话
  const dispatched = wasDispatched(item) || (item.runs?.length ?? 0) > 0
  // 周期项（模板）的「经过」里有每次复制和跳过
  const isTemplate = !!item.repeat
  const twinSupported = useNodes((s) => s.byId[item.node_id]?.info?.capabilities.twin === true)
  // 打开时读第一页；节点重连并同步完之后再读一次（断线期间的事件没有通知）
  useEffect(() => {
    if ((dispatched || twinSupported || isTemplate) && ready && synced) void loadHistory(item.node_id, item.id)
  }, [dispatched, twinSupported, isTemplate, ready, synced, item.node_id, item.id])
  // 列表末尾的哨兵接近视口就往回翻一页。每读完一页（`loading` 落回 false）重新建一个 observer：
  // 新 observer 一开始就报一次当前是否相交，所以一页不够填满屏幕时会接着翻，直到哨兵被推出视口或没有更早的。
  // 失败时不自动重试（不然断网时会一直请求），等「重试」。没有 IntersectionObserver 的环境当作一直可见
  const [sentinel, setSentinel] = useState<HTMLDivElement | null>(null)
  const canLoadMore = entry.loaded && entry.hasMore && !entry.loading && !entry.failed
  useEffect(() => {
    if (!sentinel || !canLoadMore) return
    if (typeof IntersectionObserver === 'undefined') {
      void loadMoreHistory(item.node_id, item.id)
      return
    }
    const io = new IntersectionObserver(
      (entries) => {
        if (entries.some((e) => e.isIntersecting)) void loadMoreHistory(item.node_id, item.id)
      },
      { rootMargin: '300px' },
    )
    io.observe(sentinel)
    return () => io.disconnect()
  }, [sentinel, canLoadMore, item.node_id, item.id])
  // 每个会话是派给哪个 agent 的（`result` 行用）
  const agentOf = useMemo(() => {
    const m = new Map<string, string>()
    for (const e of entry.events) if (e.kind === 'dispatched') m.set(e.session_id, e.agent)
    return m
  }, [entry.events])
  // 开着跨次状态的模板复制出来的项：一轮的 `result` 后面没有写过状态（没有 `state_usage`，或者 `writes = 0`）要一眼看得出来。
  // 模板的开关只看缓存里有的（「来自周期项」那个 chip 会去取）：取不到（模板已删、还没加载）时不提示，不猜
  const templateId = repeatTemplateOf(item)
  const templateKeeps = useTodos((s) => (templateId ? s.nodes[item.node_id]?.items[templateId]?.repeat?.keep_state === true : false))
  const wrote = useMemo(() => {
    const m = new Set<string>()
    for (const e of entry.events) if (e.kind === 'state_usage' && e.writes > 0) m.add(`${e.session_id}\u0000${e.turn}`)
    return m
  }, [entry.events])
  if (!dispatched && entry.events.length === 0 && !entry.loading && !entry.failed) return null

  const when = (ms: number): string => formatDateTime(ms, i18n.language)
  const stateText = (s: string): string => t(`todos.states.${s}`, { defaultValue: cleanHintText(s) })
  const link = 'font-medium text-accent-text hover:underline'
  const row = (e: TodoEvent) => {
    switch (e.kind) {
      case 'dispatched':
        return (
          <li key={e.seq} data-testid="history-row" data-kind="dispatched">
            <HistoryCard icon={Send} tone="accent" time={when(e.ts_ms)} title={t('todos.history.dispatched', { agent: cleanHintText(e.agent) || '?' })} actions={<SessionRef nodeId={item.node_id} sessionId={e.session_id} />}>
              <p className="text-fg-muted">
                {e.workspace_mode === 'worktree' ? t('todos.history.worktree') : t('todos.history.localDir')}
                {' · '}
                {e.no_push ? t('todos.history.noPush') : t('todos.history.pushAllowed')}
              </p>
            </HistoryCard>
          </li>
        )
      case 'result':
        return (
          <li key={e.seq} data-testid="history-row" data-kind="result">
            <HistoryCard icon={FileText} tone="success" time={when(e.ts_ms)} title={t('todos.history.result', { agent: cleanHintText(agentOf.get(e.session_id)) || t('todos.history.agent'), turn: e.turn })} actions={<SessionRef nodeId={item.node_id} sessionId={e.session_id} />}>
              {e.text ? (
                <div className={historyQuoteClass} data-testid="history-result-text">
                  <Markdown assistant text={e.text} />
                </div>
              ) : (
                <p className="text-xs text-fg-subtle">{t('todos.history.noText')}</p>
              )}
              {e.truncated ? <p className="text-xs text-fg-subtle">{t('todos.history.truncated')}</p> : null}
              {templateKeeps && !wrote.has(`${e.session_id}\u0000${e.turn}`) ? (
                <p className="text-xs text-fg-subtle" data-testid="history-no-state-write">
                  {t('todos.runState.history.noWrite')}
                </p>
              ) : null}
            </HistoryCard>
          </li>
        )
      case 'state_usage':
        return (
          <li key={e.seq} data-testid="history-row" data-kind="state_usage">
            <HistoryCard icon={Database} time={when(e.ts_ms)} title={t('todos.runState.history.usage', { reads: e.reads, writes: e.writes })} />
          </li>
        )
      case 'state':
        // 周期项开着「Twin 做完自动关闭」时，关闭是 daemon 按设置做的，不是人改的
        return (
          <li key={e.seq} data-testid="history-row" data-kind="state" data-by={e.by.kind}>
            <HistoryCard icon={CircleDot} time={when(e.ts_ms)} title={e.by.kind === 'repeat' ? t('todos.history.closedByRepeat') : t('todos.history.state', { from: stateText(e.from), to: stateText(e.to) })} />
          </li>
        )
      case 'twin_decision':
      case 'handed_back':
      case 'taken_over':
      case 'handler':
      case 'twin_question':
      case 'pr_event':
      case 'remote_dispatched':
      case 'remote_result':
        return (
          <li key={e.seq} data-testid="history-row" data-kind={e.kind}>
            <TwinHistoryEvent nodeId={item.node_id} event={e} time={when(e.ts_ms)} />
          </li>
        )
      case 'repeat_created':
        return (
          <li key={e.seq} data-testid="history-row" data-kind="repeat_created">
            <HistoryCard
              icon={Repeat}
              time={when(e.ts_ms)}
              title={e.manual ? t('todos.history.repeatCreatedManual') : t('todos.history.repeatCreated', { time: when(e.at_ms) })}
              actions={
                <Link to="/todos/$node/$todo" params={{ node: shortNodeId(item.node_id, order), todo: e.todo_id }} className={link} data-testid="history-repeat-copy">
                  {t('todos.history.openCopy')}
                </Link>
              }
            />
          </li>
        )
      case 'repeat_skipped':
        return (
          <li key={e.seq} data-testid="history-row" data-kind="repeat_skipped">
            <HistoryCard icon={SkipForward} tone="warning" time={when(e.ts_ms)} title={t('todos.history.repeatSkipped', { time: when(e.at_ms) })} />
          </li>
        )
      case 'flow_started':
        // `flow_name` 是用户写的内容：只当文字放进 React 节点，不经过 HTML
        return (
          <li key={e.seq} data-testid="history-row" data-kind="flow_started">
            <HistoryCard icon={Play} tone="accent" time={when(e.ts_ms)} title={t(e.rework_of ? 'todos.history.flow.reworkStarted' : 'todos.history.flow.started', { name: cleanHintText(e.flow_name, 200) })} />
          </li>
        )
      case 'flow_waiting': {
        const node = e.node ? cleanHintText(e.node, 200) : ''
        const title =
          e.reason === 'gate'
            ? t('todos.history.flow.waitingGate')
            : isKnownFlowReason(e.reason)
              ? t('todos.history.flow.waiting', { reason: t(`todos.history.flow.reason.${e.reason}`) })
              : t('todos.history.flow.waitingUnknown', { reason: cleanHintText(e.reason) })
        return (
          <li key={e.seq} data-testid="history-row" data-kind="flow_waiting" data-reason={e.reason}>
            <HistoryCard icon={Hand} tone="warning" time={when(e.ts_ms)} title={title}>
              {node ? <p className="text-fg-muted">{t('todos.history.flow.atNode', { node })}</p> : null}
            </HistoryCard>
          </li>
        )
      }
      case 'flow_resumed':
        return (
          <li key={e.seq} data-testid="history-row" data-kind="flow_resumed">
            <HistoryCard icon={RotateCw} time={when(e.ts_ms)} title={t('todos.history.flow.resumed')} />
          </li>
        )
      case 'flow_finished':
        return (
          <li key={e.seq} data-testid="history-row" data-kind="flow_finished" data-outcome={e.outcome}>
            <HistoryCard
              icon={e.outcome === 'done' ? CheckCircle2 : XCircle}
              tone={e.outcome === 'done' ? 'success' : 'neutral'}
              time={when(e.ts_ms)}
              title={t(e.outcome === 'done' ? 'todos.history.flow.finishedDone' : e.outcome === 'cancelled' ? 'todos.history.flow.finishedCancelled' : 'todos.history.flow.finishedOther', { count: e.dispatches })}
            />
          </li>
        )
      default:
        // 更新的 daemon 加的种类：这个版本不认识，不画
        return null
    }
  }

  return (
    <section className="space-y-3" aria-labelledby="todo-history-title" data-testid="todo-history">
      <h3 id="todo-history-title" className="text-sm font-semibold">
        {t('todos.history.title')}
      </h3>
      <ol className={historyListClass} aria-label={t('todos.history.title')}>
        {entry.events.map(row)}
      </ol>
      {entry.loading ? <Spinner className="size-5" /> : null}
      {entry.failed ? (
        <div className="flex flex-wrap items-center gap-2 text-sm text-danger" role="alert" data-testid="history-failed">
          {t('todos.history.failed')}
          <Button size="sm" onClick={() => void loadHistory(item.node_id, item.id)} data-testid="history-retry">
            {t('todos.retry')}
          </Button>
        </div>
      ) : null}
      {entry.hasMore ? <div ref={setSentinel} aria-hidden className="h-px" data-testid="history-sentinel" /> : null}
      <ul className="space-y-1 pt-1 text-sm" aria-label={t('todos.history.sessions')} data-testid="history-sessions">
        {(item.sessions ?? []).map((sid, i) => (
          <li key={sid} className="flex items-center gap-2">
            <span className="text-fg-subtle">{t('todos.history.sessionN', { n: i + 1 })}</span>
            <SessionRef nodeId={item.node_id} sessionId={sid} />
          </li>
        ))}
      </ul>
    </section>
  )
}
