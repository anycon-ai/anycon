// 返工对话框里比普通开始多出来的部分（spec/web.md § 17.3）：起点提交怎么来、要改什么、agent 会收到的原文。
import { useEffect, useRef, useState } from 'react'
import { Link } from '@tanstack/react-router'
import { useTranslation } from 'react-i18next'
import type { FlowRunGetResult, SessionGitStatus } from '@/protocol'
import { isFullSha, noteRemaining, REWORK_NOTE_MAX_BYTES, reworkSegment, shortSha } from '@/features/flows/rework'
import { shortNodeId } from '@/lib/ids'
import { useNodes } from '@/stores/nodes'
import { useSessions } from '@/stores/sessions'
import { rpc } from '@/transport/instance'
import { Button } from '@/ui/Button'
import { Textarea } from '@/ui/Field'
import { isSessionActive } from '../review'
import type { SentRework } from '../reworkDialog'
import { ReworkRequestDetails } from './ReworkSent'

export type DeliveryCommit =
  | { state: 'reading' }
  | { state: 'ok'; sha: string; dirty: boolean }
  | { state: 'unreadable'; why: 'offline' | 'removed' | 'noSession' | 'failed' }

/**
 * 交付此刻在哪个提交上：运行 worktree 的 HEAD，经一个在那个 worktree 里干活的会话用 `session.git_status` 读（daemon 开始返工时
 * 核对的也是这个 HEAD）。执行记录里的 `output_sha` 是那一步结束时的，之后手动或接着对话提交过就旧了，不用它顶替。
 * 打开对话框时读一次，读到之后断线重连不重读（回执丢了的重试要带同样的参数）；`reload` 重读。
 */
export function useDeliveryCommit({ nodeId, detail, sessionId, open, online }: { nodeId: string; detail?: FlowRunGetResult; sessionId?: string; open: boolean; online: boolean }) {
  const worktree = detail?.run.worktree
  const mainline = detail?.execs.flatMap((e) => (e.lane == null && e.session_id ? [e.session_id] : [])) ?? []
  // 先用交付的会话，不在运行 worktree 里时退到主线上最近的一个
  const candidates = [...(sessionId ? [sessionId] : []), ...mainline.slice().reverse()]
  const source = useSessions((s) => candidates.find((id) => !!worktree && s.list[id]?.node_id === nodeId && s.list[id]?.worktree?.id === worktree.id))
  const working = useSessions((s) => candidates.some((id) => s.list[id]?.node_id === nodeId && isSessionActive(s.list[id])))
  const [tick, setTick] = useState(0)
  const [read, setRead] = useState<{ tick: number; source: string; commit: DeliveryCommit }>()
  // 读到的提交一直用到点「再检查一次」：会话列表重读、断线重连都不换它。读失败的换了会话就重读
  const current = read && read.tick === tick && (read.commit.state === 'ok' || read.source === source) ? read.commit : undefined
  const gone = worktree?.state === 'removed' || worktree?.state === 'missing'
  const wanted = open && online && !!source && current?.state !== 'ok' && !gone
  useEffect(() => {
    if (!wanted || !source) return
    let live = true
    const failed: DeliveryCommit = { state: 'unreadable', why: 'failed' }
    setRead({ tick, source, commit: { state: 'reading' } })
    void rpc()
      .request<SessionGitStatus>(nodeId, 'session.git_status', { session_id: source })
      .then(
        (git) => live && setRead({ tick, source, commit: isFullSha(git.head_sha) ? { state: 'ok', sha: git.head_sha, dirty: git.uncommitted > 0 || git.conflicts > 0 } : failed }),
        () => live && setRead({ tick, source, commit: failed }),
      )
    return () => {
      live = false
    }
  }, [wanted, nodeId, source, tick])
  const commit: DeliveryCommit = gone
    ? { state: 'unreadable', why: 'removed' }
    : current?.state === 'ok'
      ? current
      : !source
        ? { state: 'unreadable', why: 'noSession' }
        : !online
          ? { state: 'unreadable', why: 'offline' }
          : (current ?? { state: 'reading' })
  return { commit, working, sessionId: source, reload: () => setTick((n) => n + 1) }
}

export function ReworkFields({ nodeId, detail, delivery, note, onNote, runsLeft, disabled, onRecheck }: {
  nodeId: string
  detail: FlowRunGetResult
  delivery: ReturnType<typeof useDeliveryCommit>
  note: string
  onNote: (note: string) => void
  runsLeft: number
  disabled: boolean
  /** 「再检查一次」：重读提交和运行详情（worktree 可能已经移除了）。 */
  onRecheck: () => void
}) {
  const { t } = useTranslation()
  const order = useNodes((s) => s.order)
  const { commit, working, sessionId } = delivery
  const branch = detail.run.worktree?.branch
  const remaining = noteRemaining(note)
  return (
    <div className="space-y-3" data-testid="rework-fields">
      <div className="space-y-1 rounded-md border border-border bg-bg-subtle p-2 [overflow-wrap:anywhere]" data-testid="rework-start">
        {commit.state === 'ok' ? (
          <p title={commit.sha}>{t('flows.rework.from', { sha: shortSha(commit.sha) })}</p>
        ) : (
          <p role="status">{commit.state === 'reading' ? t('flows.rework.reading') : t(`flows.rework.unreadable.${commit.why}`)}</p>
        )}
        <p className="text-fg-muted">{branch ? t('flows.rework.untouched', { branch }) : t('flows.rework.untouchedNoBranch')}</p>
        {commit.state === 'unreadable' && commit.why === 'failed' ? (
          <Button type="button" size="sm" onClick={onRecheck}>{t('flows.rework.recheck')}</Button>
        ) : null}
      </div>
      {working ? <p role="status" className="text-warning" data-testid="rework-working">{t('flows.rework.error.busy')}</p> : null}
      {commit.state === 'ok' && commit.dirty ? (
        <div className="space-y-2 rounded-md border border-warning/40 bg-warning-subtle p-2" role="alert" data-testid="rework-dirty">
          <p>{t('flows.rework.dirty')}</p>
          <div className="flex flex-wrap items-center gap-3">
            {sessionId ? (
              <Link to="/n/$node/s/$session" params={{ node: shortNodeId(nodeId, order), session: sessionId }} search={{ view: 'changes' } as never} className="text-accent-text underline">
                {t('todos.reviewPage.openSession')}
              </Link>
            ) : null}
            <Button type="button" size="sm" onClick={onRecheck}>{t('flows.rework.recheck')}</Button>
          </div>
        </div>
      ) : null}
      {runsLeft <= 2 ? <p className="text-warning" data-testid="rework-runs-left">{t('flows.rework.runsLeft', { count: runsLeft })}</p> : null}
      <label className="block space-y-1 font-medium">
        {t('flows.rework.note')}
        <Textarea rows={4} required value={note} onChange={(e) => onNote(e.target.value)} disabled={disabled} aria-invalid={remaining < 0} data-testid="rework-note" />
      </label>
      <p className={remaining < 0 ? 'text-xs text-danger' : 'text-xs text-fg-muted'} data-testid="rework-remaining">
        {t('flows.remaining', { n: remaining })}
      </p>
      {remaining < 0 ? <p className="text-danger">{t('flows.rework.error.tooLong', { max: REWORK_NOTE_MAX_BYTES })}</p> : null}
      <div className="space-y-1">
        <p className="font-medium">{t('flows.rework.sentTitle')}</p>
        <pre className="scroll-thin max-h-48 overflow-auto rounded-md border border-border bg-bg-subtle p-2 text-xs whitespace-pre-wrap [overflow-wrap:anywhere]" data-testid="rework-sent">
          {reworkSegment(note)}
        </pre>
        <p className="text-xs text-fg-muted">{t('flows.rework.sentNote')}</p>
      </div>
    </div>
  )
}

/** 交付变了以后先读提醒，焦点放在提醒上以免继续输入时误触关闭。 */
export function ReworkChanged({ note, reviewed, head, refusal, request, onClose }: {
  note: string
  reviewed?: string
  head?: string
  refusal?: 'first' | 'resend'
  request?: SentRework
  onClose: () => void
}) {
  const { t } = useTranslation()
  const warning = useRef<HTMLDivElement>(null)
  useEffect(() => warning.current?.focus(), [])
  return (
    <>
      <div className="space-y-1 rounded-md border border-warning/40 bg-warning-subtle p-2" ref={warning} tabIndex={-1} role="alert" data-testid="rework-changed">
        <p>{t(refusal === 'resend' ? 'flows.rework.resendMoved' : 'flows.rework.changed')}</p>
        {reviewed && head ? <p>{t('flows.rework.changedCommits', { reviewed: shortSha(reviewed), head: shortSha(head) })}</p> : null}
        {refusal === 'first' ? <p>{t('flows.rework.nothingStarted')}</p> : null}
        {request && refusal !== 'resend' ? <p>{t('flows.rework.earlierRequestUnknown')}</p> : null}
      </div>
      {request ? <ReworkRequestDetails request={request} /> : null}
      {note ? (
        <div className="space-y-1">
          <p>{t('flows.rework.noteKept')}</p>
          {note !== request?.params.rework.note ? (
            <pre className="scroll-thin max-h-48 overflow-auto rounded-md border border-border bg-bg-subtle p-2 text-xs whitespace-pre-wrap [overflow-wrap:anywhere]">{note}</pre>
          ) : null}
        </div>
      ) : null}
      <div className="flex justify-end">
        <Button onClick={onClose} data-testid="rework-close">{t('common.close')}</Button>
      </div>
    </>
  )
}
