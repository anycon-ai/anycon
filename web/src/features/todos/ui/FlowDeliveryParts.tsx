// 流程交付在验收页和「待处理」详情里多出来的部分（spec/web.md § 4.12）：流程跑完了、各项检查。
import { useEffect, useState } from 'react'
import { useTranslation } from 'react-i18next'
import type { FlowRun, FlowRunGetResult } from '@/protocol'
import { flowName, stepLabel } from '@/features/flows/labels'
import { checkNodeName, useMirrorLinks } from '@/features/flows/remoteChecks'
import { refreshGitStatus } from '@/features/worktree/git'
import { formatDateTime } from '@/lib/format'
import { useGit } from '@/stores/git'
import { useSessions, type SessionItem } from '@/stores/sessions'
import { checkRows, coverage, type CheckRow, type Coverage, type CurrentGit } from '../checks'
import { isSessionActive } from '../review'

export function FlowFinished({ run }: { run: FlowRun }) {
  const { t, i18n } = useTranslation()
  return (
    <section className="space-y-1" aria-labelledby="review-flow-heading" data-testid="review-flow-finished">
      <h3 id="review-flow-heading" className="text-sm font-semibold">
        {t('todos.reviewPage.flowReview.flow')}
      </h3>
      <p className="text-sm [overflow-wrap:anywhere]">
        {[
          flowName(t, run.flow_id, run.flow_name),
          run.finished_ms == null ? undefined : t('todos.reviewPage.flowReview.finishedAt', { time: formatDateTime(run.finished_ms, i18n.language) }),
          t('todos.reviewPage.flowReview.dispatches', { count: run.dispatches }),
        ].filter(Boolean).join(' · ')}
      </p>
      <p className="text-xs text-fg-muted">{t('todos.reviewPage.flowReview.ranToEnd')}</p>
    </section>
  )
}

/** 主线上除交付会话外的其他会话：它们和交付会话共用运行的 worktree，在里面干活不会动交付会话的摘要。 */
function useOtherSessions(nodeId: string, detail: FlowRunGetResult, sessionId: string | undefined): { key: string; active: boolean } {
  const ids = [...new Set(detail.execs.flatMap((e) => (e.lane == null && e.session_id && e.session_id !== sessionId ? [e.session_id] : [])))]
  // 选出来的是字符串和布尔值：别的会话的更新不会让这里重新渲染
  const key = useSessions((s) =>
    ids
      .map((id) => {
        const other = s.list[id]
        if (other?.node_id !== nodeId) return ''
        return `${id}:${other.status}:${isSessionActive(other) ? '' : other.last_seq}`
      })
      .join(','),
  )
  const active = useSessions((s) => ids.some((id) => s.list[id]?.node_id === nodeId && isSessionActive(s.list[id])))
  return { key, active }
}

/**
 * 运行 worktree 此刻的 git 状态，经交付的会话读。不轮询：会话换了、状态变了、主线上的会话又做完一轮、点了「刷新」时重读。
 * 只用这一次读到的结果：重读期间和读失败时都不沿用以前的状态。`readAt` 是这个结果读到的时间。
 */
function useCurrentGit({ nodeId, detail, session, resolving, online, refreshTick, enabled }: GitSource & { enabled: boolean }): { current: CurrentGit; readAt?: number } {
  const sessionId = session?.id
  const others = useOtherSessions(nodeId, detail, sessionId)
  const active = (!!session && isSessionActive(session)) || others.active
  // 没在干活时带上 `last_seq`：中间的状态没看到（换链路、摘要合并推送），做完的一轮也会重读。干活时不带，免得每个事件读一次
  const key = `${nodeId}:${sessionId}:${session?.status}:${active ? '' : session?.last_seq}:${session?.worktree?.state}:${others.key}:${refreshTick}`
  // 交付会话不在运行的 worktree 里时，它读到的状态说的是别的目录
  const elsewhere = !!session?.worktree?.id && !!detail.run.worktree?.id && session.worktree.id !== detail.run.worktree.id
  const [read, setRead] = useState<{ key: string; current: CurrentGit; at: number }>()
  const wanted = enabled && online && !!sessionId && !active && !elsewhere
  useEffect(() => {
    // 断线又连上时 key 可能没变，上一次读到的结果不能再用
    setRead(undefined)
    if (!wanted) return
    let live = true
    void refreshGitStatus(nodeId, sessionId).then(() => {
      const entry = useGit.getState().bySession[sessionId]
      if (live) setRead({ key, current: entry?.status && !entry.error ? { git: entry.status } : { unavailable: 'unreadable' }, at: Date.now() })
    })
    return () => {
      live = false
    }
  }, [wanted, nodeId, sessionId, key])
  if (!online) return { current: { unavailable: 'offline' } }
  if (!session) return { current: { unavailable: resolving ? 'resolving' : 'noSession' } }
  if (elsewhere) return { current: { unavailable: 'unreadable' } }
  if (active) return { current: { unavailable: 'working' } }
  if (read?.key !== key) return { current: { unavailable: 'reading' } }
  return { current: read.current, readAt: 'git' in read.current ? read.at : undefined }
}

const TONE: Record<Coverage['state'], string> = { covers: 'text-fg-muted', changed: 'text-warning', unconfirmed: 'text-warning', notRun: 'text-fg-muted' }

interface GitSource {
  nodeId: string
  detail: FlowRunGetResult
  session: SessionItem | undefined
  /** 交付会话还在找。 */
  resolving: boolean
  online: boolean
  refreshTick: number
}

export function ReviewChecks(source: GitSource) {
  const { nodeId, detail, online } = source
  const { t, i18n } = useTranslation()
  const list = checkRows(detail.flow, detail.execs)
  const { current, readAt } = useCurrentGit({ ...source, enabled: list.length > 0 })
  const links = useMirrorLinks(nodeId, online && list.some((row) => row.exec?.remote_node))
  return (
    <section className="space-y-2" aria-labelledby="review-checks-heading" data-testid="review-checks">
      <h3 id="review-checks-heading" className="text-sm font-semibold">
        {t('todos.reviewPage.flowReview.checks')}
      </h3>
      {readAt == null ? null : (
        <p className="text-xs text-fg-muted" data-testid="review-checks-read-at">
          {t('todos.reviewPage.flowReview.readAt', { time: formatDateTime(readAt, i18n.language) })}
        </p>
      )}
      {list.length === 0 ? (
        <p className="text-sm text-fg-muted">{t('todos.reviewPage.flowReview.noCheckSteps')}</p>
      ) : (
        <ul className="space-y-2">
          {list.map((row) => (
            <CheckItem key={row.key} row={row} state={coverage(row, current)} flowId={detail.run.flow_id} node={row.exec?.remote_node ? checkNodeName(links, row.exec.remote_node) : undefined} />
          ))}
        </ul>
      )}
    </section>
  )
}

function CheckItem({ row, state, flowId, node }: { row: CheckRow; state: Coverage; flowId: string; node: string | undefined }) {
  const { t } = useTranslation()
  const { exec, result } = row
  const output = exec?.outputs?.output
  const why =
    state.state === 'changed'
      ? [state.commit ? t('todos.reviewPage.flowReview.commitChanged') : undefined, state.uncommitted ? t('todos.reviewPage.flowReview.uncommitted') : undefined].filter(Boolean)
      : state.state === 'unconfirmed'
        ? [t(`todos.reviewPage.flowReview.why.${state.reason}`)]
        : []
  return (
    <li className="space-y-1 rounded-md border border-border p-3 text-sm [overflow-wrap:anywhere]" data-testid="review-check" data-state={state.state}>
      <p className="flex flex-wrap items-baseline gap-x-2">
        <span className="font-medium">{stepLabel(t, flowId, row.step)}</span>
        <code className="text-xs">{row.step.name}</code>
        {row.items.map((number, i) => (
          <span key={i} className="text-fg-muted">{t('flows.mapItem', { number })}</span>
        ))}
        {result ? <span className={result === 'pass' ? 'text-success' : 'text-danger'}>{t(`todos.reviewPage.flowReview.result.${result}`)}</span> : null}
        {exec?.input_sha ? <code className="text-xs text-fg-subtle" title={exec.input_sha}>{exec.input_sha.slice(0, 7)}</code> : null}
        {node ? <span className="text-fg-muted">{t('flows.onNode', { name: node })}</span> : null}
      </p>
      <p className={TONE[state.state]}>
        {t(`todos.reviewPage.flowReview.state.${state.state}`)}
        {why.length > 0 ? ` · ${why.join(' · ')}` : ''}
      </p>
      {row.failedBefore > 0 ? <p className="text-xs text-fg-muted">{t('todos.reviewPage.flowReview.failedBefore', { count: row.failedBefore })}</p> : null}
      {row.othersFailed > 0 ? <p className="text-xs text-warning">{t('todos.reviewPage.flowReview.othersFailed', { count: row.othersFailed })}</p> : null}
      {typeof output === 'string' && output !== '' ? (
        <details>
          <summary className="cursor-pointer text-accent-text">{t('todos.reviewPage.flowReview.output')}</summary>
          {/* 命令输出是不可信内容：只按纯文字显示 */}
          <pre role="region" aria-label={t('flows.output')} tabIndex={0} className="scroll-thin mt-1 max-h-60 overflow-auto rounded bg-bg-subtle p-2 font-mono text-xs whitespace-pre-wrap [unicode-bidi:plaintext] focus-visible:-outline-offset-2">{output}</pre>
        </details>
      ) : null}
    </li>
  )
}

/** 「待处理」详情里的一行：只数结果。那里不读 git 状态，所以写明没有核对当前版本。 */
export function CheckSummaryLine({ detail }: { detail: FlowRunGetResult }) {
  const { t } = useTranslation()
  const list = checkRows(detail.flow, detail.execs)
  if (list.length === 0) return null
  const count = (f: (row: CheckRow) => boolean): number => list.filter(f).length
  const parts = (
    [
      // 串行 `map` 的一行里只要有条目没通过，这一项检查就不算通过
      ['summaryPass', count((r) => r.result === 'pass' && r.othersFailed === 0)],
      ['summaryFail', count((r) => r.result === 'fail' || r.othersFailed > 0)],
      ['summaryNoResult', count((r) => !!r.exec && !r.result && r.othersFailed === 0)],
      ['summaryNotRun', count((r) => !r.exec)],
    ] as const
  ).flatMap(([key, n]) => (n > 0 ? [t(`todos.reviewPage.flowReview.${key}`, { count: n })] : []))
  return (
    <p className="text-sm text-fg-muted" data-testid="inbox-review-checks">
      {t('todos.reviewPage.flowReview.summary', { count: list.length, parts: parts.join(t('todos.reviewPage.flowReview.summarySeparator')) })}
    </p>
  )
}
