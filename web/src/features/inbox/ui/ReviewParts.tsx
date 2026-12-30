// 「待处理」里的「待验收」段（spec/web.md § 4.11、§ 4.12）：行上的结果摘要和改动统计、详情里的结论和验收动作。
// 这一段的条目不是在等人答复：不自动选中、不自动展开、不计入数字；动作都是普通按钮，不需要「解锁」。
import { useEffect, useState } from 'react'
import { Link } from '@tanstack/react-router'
import { ExternalLink } from 'lucide-react'
import { useTranslation } from 'react-i18next'
import { create } from 'zustand'
import { Markdown } from '@/components/Markdown'
import { MarkdownPreview } from '@/components/MarkdownPreview'
import { GoalNote } from '@/features/flows/GoalNote'
import { sendMessage } from '@/features/session/actions'
import { setTodoState } from '@/features/todos/actions'
import { execStepLabel, useDelivery, type DeliveryState } from '@/features/todos/delivery'
import { isSessionActive, loadChangeSummary, readAfterHead, type ChangeSummary } from '@/features/todos/review'
import { useReworkDraft } from '@/features/todos/reworkDraft'
import { CheckSummaryLine } from '@/features/todos/ui/FlowDeliveryParts'
import { reviewActionGrid, ReworkRunAction, ReworkRunHint, useReworkRun } from '@/features/todos/ui/ReworkRun'
import type { ViewTodo } from '@/features/todos/types'
import { formatRelative, RELATIVE_NOW_MS } from '@/lib/format'
import { shortNodeId } from '@/lib/ids'
import { useIsWide } from '@/lib/useMediaQuery'
import { useNodes } from '@/stores/nodes'
import { toast } from '@/stores/ui'
import { Button } from '@/ui/Button'
import { Textarea } from '@/ui/Field'
import { Spinner } from '@/ui/Misc'
import { holdHandled, unmarkHandled } from '@/features/session/inflight'
import type { ReviewInboxItem } from '../derive'
import { useMinute } from './info'
import { inboxFocusReturn } from '../useSelection'

/** 哪一条的「再改改」输入框开着（行上的按钮把它打开，详情里显示）。 */
export const useReviewUi = create<{ reworkKey: string | null; open: (key: string | null) => void; reloads: Record<string, number>; reload: (item: string) => void }>()((set) => ({
  reworkKey: null,
  open: (reworkKey) => set({ reworkKey }),
  // 返工对话框要看最新的结果时给那一项（`node:todo`）加一：它的改动统计不用缓存，重读
  reloads: {},
  reload: (item) => set((s) => ({ reloads: { ...s.reloads, [item]: (s.reloads[item] ?? 0) + 1 } })),
}))

/** 改动统计的缓存：同一个会话、同一个 `last_seq` 只问一次（行和详情共用；agent 又改了东西 `last_seq` 变了才重新问）。 */
type Brief = { summary: ChangeSummary | null; head?: string }
const briefCache = new Map<string, Promise<Brief>>()
function summaryFor(nodeId: string, session: { id: string; last_seq: number; worktree?: unknown }, reloads: number, withHead: boolean): Promise<Brief> {
  const key = `${nodeId}:${session.id}:${session.last_seq}:${reloads}:${withHead}`
  let p = briefCache.get(key)
  if (!p) {
    const read = (): Promise<ChangeSummary | null> => loadChangeSummary(nodeId, session as Parameters<typeof loadChangeSummary>[1]).catch(() => null)
    p = withHead ? readAfterHead(nodeId, session.id, read).then(({ value, head }) => ({ summary: value, head })) : read().then((summary) => ({ summary }))
    briefCache.set(key, p)
    if (briefCache.size > 200) briefCache.delete(briefCache.keys().next().value as string)
  }
  return p
}

export interface ReviewBrief extends DeliveryState {
  summary?: ChangeSummary | null
  /** 读改动时运行 worktree 的 HEAD（只有详情读，能返工时）。 */
  head?: string
}

/** 一个待验收条目的摘要：这次交付的结论和改动统计（读交付会话的文件列表）。节点不在线时不去读。`detailed`：详情里，连 HEAD 一起读。 */
export function useReviewBrief(todo: ViewTodo, detailed = false): ReviewBrief {
  const nodeId = todo.node_id
  const online = useNodes((s) => s.byId[nodeId]?.conn === 'ready')
  const reworkSupported = useNodes((s) => s.byId[nodeId]?.info?.capabilities.flow_rework === true)
  const delivery = useDelivery(todo, online)
  const { session } = delivery
  const sessionId = session?.id
  const lastSeq = session?.last_seq
  const reloads = useReviewUi((s) => s.reloads[`${nodeId}:${todo.id}`] ?? 0)
  const withHead = detailed && reworkSupported && delivery.status === 'flow' && !!session?.worktree && session.worktree.id === delivery.detail?.run.worktree?.id
  const [read, setRead] = useState<Brief & { sessionId: string }>()
  useEffect(() => {
    if (!online || !session) return
    let live = true
    void summaryFor(nodeId, session, reloads, withHead).then((brief) => live && setRead({ sessionId: session.id, ...brief }))
    return () => {
      live = false
    }
    // 会话对象每次都是新的：用 id 和 last_seq 当依赖
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [online, nodeId, sessionId, lastSeq, reloads, withHead])
  // 交付换了会话时不显示上一个会话的数
  const current = read && read.sessionId === sessionId ? read : undefined
  return { ...delivery, summary: current?.summary, head: current?.head }
}

/** 有运行的项要等交付定下来（流程交付还要读到结论）才能在这里直接通过，那一步的会话在干活时也不行；没有运行的项只要节点在线。 */
const canApprove = (todo: ViewTodo, b: DeliveryState): boolean => !todo.runs?.length || b.status === 'ordinary' || (b.status === 'flow' && !b.stepActive)

/** 「做完的」时刻：读到交付之后用它做完的时间，之前用排序的那个时间。行和详情本来就读交付，不多发请求。 */
export function ReviewSince({ item }: { item: ReviewInboxItem }) {
  const { t, i18n } = useTranslation()
  useMinute()
  const online = useNodes((s) => s.byId[item.nodeId]?.conn === 'ready')
  const { finishedMs } = useDelivery(item.todo, online)
  const at = finishedMs ?? item.sinceMs
  // 「现在做完的」不成话，单独一句；节点的时钟可能略快，前后都算
  if (Math.abs(Date.now() - at) < RELATIVE_NOW_MS) return <>{t('inbox.reviewJustNow')}</>
  return <>{t('inbox.reviewSince', { time: formatRelative(at, i18n.language) })}</>
}

/** 行上的一行字：结果开头的一段（去掉 Markdown 记号）+ 改了几个文件和行数。都读不到时什么都不画。 */
export function ReviewBriefLine({ todo }: { todo: ViewTodo }) {
  const { t } = useTranslation()
  const b = useReviewBrief(todo)
  const text = b.conclusion?.text?.trim()
  const counts = b.summary ? (b.summary.files.length === 0 ? t('todos.reviewPage.noChanges') : `${t('todos.reviewPage.changes', { count: b.summary.files.length })} +${b.summary.additions} −${b.summary.deletions}`) : undefined
  if (!text && !counts) return null
  return (
    <span className="mt-0.5 block truncate text-xs text-fg-muted" data-testid="inbox-review-brief">
      {text ? <MarkdownPreview text={text} max={120} suffix={counts} /> : counts}
    </span>
  )
}

/** 行上的三个动作。「再改改…」只是打开详情里的输入框（要写点什么才发得出去）。 */
export function ReviewRowActions({ item, online, selected, onSelect, small }: { item: ReviewInboxItem; online: boolean; /** 这一条已经选中（手机上已经展开）：再点「再改改…」只开输入框，不能因为 `select` 是开关而把它收起来。 */ selected: boolean; onSelect: (key: string) => void; small: string }) {
  const { t } = useTranslation()
  const order = useNodes((s) => s.order)
  const delivery = useDelivery(item.todo, online)
  const reworkRun = useReworkRun(item.todo, delivery)
  const { session, resolving } = delivery
  const busy = !!session && isSessionActive(session)
  return (
    <div className="flex flex-wrap gap-2 px-3 pb-2.5 pl-10">
      <Button size="sm" variant="primary" className={small} disabled={!online || !canApprove(item.todo, delivery)} onClick={() => approve(item.todo)} data-testid="inbox-approve">
        {t('todos.reviewPage.approve')}
      </Button>
      <Button
        size="sm"
        variant="secondary"
        className={small}
        disabled={!online || !session || session.archived === true || busy || resolving}
        onClick={() => {
          if (!selected) onSelect(item.key)
          useReviewUi.getState().open(item.key)
        }}
        data-testid="inbox-rework"
      >
        {t(reworkRun.source ? 'todos.reviewPage.reworkInSession' : 'todos.reviewPage.rework')}
      </Button>
      {session ? (
        <Link to="/n/$node/s/$session" params={{ node: shortNodeId(item.nodeId, order), session: session.id }} search={{ view: 'changes' } as never} className={`inline-flex h-control-sm select-none items-center rounded-md border border-border-strong px-3 text-control-sm font-medium text-fg hover:bg-bg-hover ${small}`} data-testid="inbox-open-changes">
          {t('inbox.openChanges')}
        </Link>
      ) : null}
    </div>
  )
}

/** 通过：发请求之前标「在这里处理的」（条目消失后选中和焦点落到下一条）；要先确认而没确认的不标。 */
function approve(todo: ViewTodo): void {
  void setTodoState(todo, 'done', { onProceed: () => holdHandled(`review:${todo.node_id}:${todo.id}`) })
}

/** 详情：结论（agent 最后一段话，消毒的 Markdown）、改动统计、验收动作和验收页的链接。 */
export function ReviewDetail({ item, online }: { item: ReviewInboxItem; online: boolean }) {
  const { t } = useTranslation()
  const order = useNodes((s) => s.order)
  const b = useReviewBrief(item.todo, true)
  const { session, resolving, detail, sessionExec, conclusion } = b
  const stepTarget = b.status === 'flow' && detail && sessionExec && session ? t('todos.reviewPage.stepTarget', { step: execStepLabel(t, detail, sessionExec) }) : undefined
  const flowNoSession = online && b.status === 'flow' && !session && !resolving
  const busy = !!session && isSessionActive(session)
  const canRework = online && !!session && session.archived !== true && !busy && !resolving
  const reworkKey = useReviewUi((s) => s.reworkKey)
  const reworkRun = useReworkRun(item.todo, b)
  const wide = useIsWide()
  const gridActions = !wide
  const [text, setText, clearText] = useReworkDraft(item.nodeId, item.todo.id)
  const [sending, setSending] = useState(false)
  // 写了一半的话还在（切到别的条目再回来）时输入框也开着
  const open = reworkKey === item.key || text.trim() !== ''
  const node = shortNodeId(item.nodeId, order)
  const send = async (): Promise<void> => {
    if (!canRework || !session || text.trim() === '' || sending) return
    setSending(true)
    // 节点不记流程会话结果时（或者交付的运行之后还有没取消的运行），发完这一项仍在待验收
    const stays = b.status === 'flow' && !b.followUpRecorded
    // 发出去之后这一项会离开「待验收」：先标「在这里处理的」，选中和焦点落到这一段的下一条，不留「已经不在等你了」的占位
    if (!stays) holdHandled(item.key)
    try {
      const r = await sendMessage(item.nodeId, session.id, text.trim())
      // 没发出去（被拒绝、或链路断了记成「未发送」）：留着输入框和文字，说清楚，不当成已发送
      if (r.state === 'failed') {
        unmarkHandled(item.key)
        toast.error(r.reason === 'archived' ? t('session.archivedHint') : t('todos.reviewPage.reworkFailed'))
      } else if (r.state === 'unsent') {
        // 链路断了：消息已经在会话的「未发送」队列里，重连时自动重发（超时的话它也可能已经到了）。说清楚、清掉草稿，不邀请再发一次
        unmarkHandled(item.key)
        toast.info(t('todos.reviewPage.reworkUnsent'))
        clearText()
        useReviewUi.getState().open(null)
      } else {
        const sentKey = stays ? 'todos.reviewPage.reworkSentStep' : 'todos.reviewPage.reworkSent'
        const queuedKey = stays ? 'todos.reviewPage.reworkQueuedStep' : 'todos.reviewPage.reworkQueued'
        toast.info(t(r.state === 'queued' ? queuedKey : sentKey))
        clearText()
        useReviewUi.getState().open(null)
      }
    } finally {
      setSending(false)
    }
  }
  const approveButton = (
    <Button key="approve" className={gridActions && !session ? 'col-span-2' : undefined} variant="primary" disabled={!online || !canApprove(item.todo, b)} onClick={() => approve(item.todo)} data-testid="inbox-detail-approve">
      {t('todos.reviewPage.approve')}
    </Button>
  )
  const ask = (
    <Button key="ask" className={gridActions && !reworkRun.source ? 'col-span-2' : undefined} disabled={!online || !session || session.archived === true || busy || resolving} onClick={() => useReviewUi.getState().open(open && text.trim() === '' ? null : item.key)} aria-expanded={open} data-testid="inbox-detail-rework">
      {t(reworkRun.source ? 'todos.reviewPage.reworkInSession' : 'todos.reviewPage.rework')}
    </Button>
  )
  const rerun = (
    <ReworkRunAction key="rerun" item={item.todo} rework={reworkRun} online={online} reviewedSha={b.head} onReload={() => useReviewUi.getState().reload(`${item.nodeId}:${item.todo.id}`)} onSending={() => holdHandled(item.key)} onFailed={() => unmarkHandled(item.key)} focusFallback={() => inboxFocusReturn(item.key)} data-testid="inbox-detail-rework-run" />
  )
  const changes = session ? (
    <Link key="changes" to="/n/$node/s/$session" params={{ node, session: session.id }} search={{ view: 'changes' } as never} className="inline-flex min-h-control items-center gap-1 rounded-md border border-border-strong px-3 text-sm font-medium hover:bg-bg-hover max-md:min-h-11" data-testid="inbox-detail-open-changes">
      {t('inbox.openChanges')}
      <ExternalLink className="size-3.5" aria-hidden />
    </Link>
  ) : null
  const reviewPage = (
    <Link key="reviewPage" to="/todos/$node/$todo/review" params={{ node, todo: item.todo.id }} className="inline-flex min-h-control items-center text-sm font-medium text-accent-text hover:underline max-md:min-h-11" data-testid="inbox-detail-review-page">
      {t('inbox.openReviewPage')}
    </Link>
  )

  const why = !online || resolving || flowNoSession || busy || session?.archived === true ? (
    <p className="text-xs text-fg-muted" role="status" data-testid="inbox-rework-why">
      {!online ? t('todos.reviewPage.reworkOffline') : resolving ? t('todos.reviewPage.resolving') : flowNoSession ? t('todos.reviewPage.flowNoSession') : session?.archived === true ? t('session.archivedHint') : b.stepActive ? t('todos.reviewPage.stepActive') : t('todos.reviewPage.reworkActive')}
    </p>
  ) : null

  return (
    <div className="space-y-3" data-testid="inbox-review-detail">
      {b.status === 'flow' && detail ? <GoalNote goal={detail.goal} nodeId={item.nodeId} todoId={item.todo.id} finished /> : null}
      <section className="space-y-1">
        <h4 className="text-sm font-semibold">{t('todos.reviewPage.conclusion')}</h4>
        {b.status === 'unknown' || b.status === 'error' ? (
          <p className="flex flex-wrap items-center gap-2 text-sm text-danger" role="alert" data-testid="inbox-review-unknown">
            {t('todos.reviewPage.deliveryUnknown')}
            {b.canRetry ? <Button size="sm" disabled={!online} onClick={b.retry}>{t('todos.retry')}</Button> : null}
          </p>
        ) : b.status === 'pending' ? (
          online ? <Spinner className="size-5" /> : <p className="text-sm text-fg-muted">{t('flows.runOffline')}</p>
        ) : (
          <>
            {b.followUp && detail ? (
              <p className="text-xs text-fg-muted" data-testid="inbox-review-follow-up">
                {sessionExec ? t('todos.reviewPage.flowReview.followUpFrom', { step: execStepLabel(t, detail, sessionExec) }) : t('todos.reviewPage.flowReview.followUp')}
              </p>
            ) : null}
            {conclusion?.verdict ? <p className="text-sm font-medium">{t(`flows.builtin.verdict.${conclusion.verdict}`)}</p> : null}
            {conclusion?.text ? (
              <div className="rounded-md border border-border p-3" data-testid="inbox-review-result">
                <Markdown assistant text={conclusion.text} />
              </div>
            ) : (
              <p className="text-sm text-fg-muted">{t(b.followUp ? 'todos.history.noText' : 'todos.reviewPage.noResult')}</p>
            )}
            {b.status === 'flow' && conclusion?.truncated ? <p className="text-xs text-fg-subtle">{t('todos.history.truncated')}</p> : null}
            {b.status === 'flow' && detail ? <CheckSummaryLine detail={detail} /> : null}
            {b.workedSince && session ? (
              <p className="text-xs text-fg-muted" data-testid="inbox-review-worked-since">
                {t(b.followUp ? 'todos.reviewPage.workedSinceResult' : 'todos.reviewPage.workedSince')}{' '}
                <Link to="/n/$node/s/$session" params={{ node, session: session.id }} className="inline-flex items-center font-medium text-accent-text hover:underline max-md:min-h-11">
                  {t('todos.reviewPage.openSession')}
                </Link>
              </p>
            ) : null}
          </>
        )}
        {b.summary ? (
          <p className="text-sm" data-testid="inbox-review-counts">
            {b.summary.files.length === 0 ? t('todos.reviewPage.noChanges') : t('todos.reviewPage.changes', { count: b.summary.files.length })}
            {b.summary.files.length > 0 ? (
              <>
                {' '}
                <span className="text-success">+{b.summary.additions}</span> <span className="text-danger">−{b.summary.deletions}</span>
              </>
            ) : null}
          </p>
        ) : null}
      </section>
      {gridActions ? why : null}
      <ReworkRunHint blocked={reworkRun.blocked} />
      <div className={gridActions ? reviewActionGrid : 'flex flex-wrap items-center gap-2'}>
        {gridActions ? [ask, rerun, changes, approveButton] : [approveButton, ask, rerun, changes, reviewPage]}
      </div>
      {gridActions ? reviewPage : null}
      {gridActions ? null : why}
      {open ? (
        <div className="space-y-2" data-testid="inbox-rework-box">
          <Textarea rows={3} value={text} onChange={(e) => setText(e.target.value)} placeholder={t('todos.reviewPage.reworkPlaceholder')} aria-label={t('todos.reviewPage.reworkPlaceholder')} data-testid="inbox-rework-input" />
          {stepTarget ? <p className="text-xs text-fg-muted" data-testid="inbox-rework-target">{stepTarget}</p> : null}
          <div className="flex justify-end gap-2">
            <Button
              onClick={() => {
                // 取消 = 不发了：草稿一起丢掉
                clearText()
                useReviewUi.getState().open(null)
              }}
              data-testid="inbox-rework-cancel"
            >
              {t('common.cancel')}
            </Button>
            <Button variant="primary" disabled={sending || text.trim() === '' || !canRework} onClick={() => void send()} data-testid="inbox-rework-send">
              {t('todos.reviewPage.reworkSend')}
            </Button>
          </div>
        </div>
      ) : null}
    </div>
  )
}
