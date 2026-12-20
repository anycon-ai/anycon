// 分叉历史保持在源会话；只按分叉水位读取，展示时无需 watch 或标为已读。
import { useCallback, useEffect, useMemo, useState } from 'react'
import { Link } from '@tanstack/react-router'
import { ForkIcon } from './ForkIcon'
import { Collapsible } from 'radix-ui'
import { useTranslation } from 'react-i18next'
import type { SessionEvent, SessionForkSource, SessionHistoryResult, SessionSummary } from '@/protocol'
import { describeError } from '@/lib/errors'
import { useSessions } from '@/stores/sessions'
import { rpc } from '@/transport/instance'
import { RpcCallError } from '@/transport/rpcClient'
import { Button } from '@/ui/Button'
import { Spinner } from '@/ui/Misc'
import { HISTORY_PAGE } from '../actions'
import { buildView } from '../reducer'
import { SessionFilesProvider } from './LocalFiles'
import { MessageList } from './MessageList'
import { ToolFilesContext } from './toolFilesContext'

const notFound = (error: unknown): boolean => error instanceof RpcCallError && error.kind === 'rpc' && error.code === 'not_found'
const label = (id: string): string => id
const noop = (): void => {}
const noResponding = new Set<string>()

export function ForkOrigin({ nodeId, nodeParam, source, offline }: { nodeId: string; nodeParam: string; source: SessionForkSource; offline: boolean }) {
  const { t } = useTranslation()
  const summary = useSessions((s) => s.list[source.session_id]?.node_id === nodeId ? s.list[source.session_id] : undefined)
  const [deleted, setDeleted] = useState(false)
  const [open, setOpen] = useState(false)
  const markDeleted = useCallback(() => setDeleted(true), [])
  useEffect(() => {
    if (summary || offline || deleted) return
    let active = true
    rpc().request<SessionSummary>(nodeId, 'session.get', { session_id: source.session_id }).then(
      (result) => { if (active) useSessions.getState().upsertSummaries(nodeId, [result]) },
      (error: unknown) => { if (active && notFound(error)) setDeleted(true) },
    )
    return () => { active = false }
  }, [nodeId, source.session_id, offline, summary, deleted])

  return (
    <Collapsible.Root className="shrink-0 border-b border-border" open={open && !deleted} onOpenChange={setOpen}>
      <div className="flex min-w-0 flex-wrap items-center gap-2 px-3 py-1 text-xs text-fg-muted" data-testid="fork-origin">
        <ForkIcon className="size-3.5 shrink-0" />
        {deleted ? (
          <span>{t('fork.sourceDeleted')}</span>
        ) : (
          <>
            <span>{t('fork.from')}</span>
            <Link className="truncate text-accent-text hover:underline" to="/n/$node/s/$session" params={{ node: nodeParam, session: source.session_id }}>
              {summary?.title || source.session_id}
            </Link>
            <Collapsible.Trigger asChild>
              <Button variant="ghost" size="sm" disabled={offline && !open} data-testid="fork-history-toggle">
                {t(open ? 'fork.hideHistory' : 'fork.showHistory')}
              </Button>
            </Collapsible.Trigger>
          </>
        )}
      </div>
      <Collapsible.Content data-testid="fork-history" className="flex h-[min(40dvh,24rem)] min-h-0 flex-col border-t border-border bg-bg-muted">
        {open && !deleted ? <ForkHistory nodeId={nodeId} source={source} onDeleted={markDeleted} /> : null}
      </Collapsible.Content>
    </Collapsible.Root>
  )
}

function ForkHistory({ nodeId, source, onDeleted }: { nodeId: string; source: SessionForkSource; onDeleted: () => void }) {
  const { t } = useTranslation()
  const [history, setHistory] = useState<{ events: SessionEvent[]; more: boolean }>({ events: [], more: false })
  const [before, setBefore] = useState(source.seq + 1)
  const [phase, setPhase] = useState<'loading' | 'ready' | 'error'>('loading')
  const [error, setError] = useState<unknown>(null)
  const [attempt, retry] = useState(0)
  useEffect(() => {
    let active = true
    rpc().request<SessionHistoryResult>(nodeId, 'session.history', {
      session_id: source.session_id,
      rewind_events: true,
      before_seq: before,
      limit: HISTORY_PAGE,
    }).then((page) => {
      if (!active) return
      const events = page.events.filter((event) => event.session_id === source.session_id && event.seq < before)
        .sort((a, b) => a.seq - b.seq)
      setHistory((previous) => ({ events: [...events, ...previous.events], more: page.has_more && events.length > 0 }))
      setPhase('ready')
    }, (e: unknown) => {
      if (!active) return
      if (notFound(e)) onDeleted()
      else {
        setError(e)
        setPhase('error')
      }
    })
    return () => { active = false }
  }, [nodeId, source.session_id, before, attempt, onDeleted])
  const blocks = useMemo(() => buildView(history.events).blocks, [history.events])
  return (
    <>
      {phase === 'error' ? (
        <div className="flex items-center justify-center gap-2 p-2 text-sm text-danger" role="alert">
          {describeError(error, t)}
          <Button variant="outline" size="sm" onClick={() => { setPhase('loading'); retry((n) => n + 1) }}>{t('fork.retryHistory')}</Button>
        </div>
      ) : null}
      {phase === 'loading' && history.events.length === 0 ? <Spinner className="mx-auto my-4" /> : null}
      {phase === 'ready' && blocks.length === 0 ? <p className="p-3 text-center text-sm text-fg-muted">{t('fork.emptyHistory')}</p> : null}
      {history.events.length > 0 ? (
        <SessionFilesProvider value={undefined}>
          <ToolFilesContext.Provider value={undefined}>
            <MessageList
              nodeId={nodeId}
              blocks={blocks}
              pending={[]}
              hasMoreOlder={history.more}
              oldestSeq={history.events[0]?.seq}
              loadingOlder={phase !== 'ready'}
              onLoadOlder={() => { setPhase('loading'); setBefore(history.events[0]!.seq) }}
              deviceLabel={label}
              respondingIds={noResponding}
              onRetryPending={noop}
              onEditPending={noop}
              onDeletePending={noop}
              modelLabel={label}
              modeLabel={label}
              tasksLive={false}
              readOnly
            />
          </ToolFilesContext.Provider>
        </SessionFilesProvider>
      ) : null}
    </>
  )
}
