import { useCallback, useEffect, useId, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { useShallow } from 'zustand/react/shallow'
import type { IntegrationDelivery, IntegrationInboxItem } from '@/protocol'
import { formatDateTime } from '@/lib/format'
import { uuid } from '@/lib/ids'
import { syncTodos } from '@/features/todos/service'
import { bodyError, cleanOneLine, TITLE_MAX, titleError, utf8Bytes } from '@/features/todos/validate'
import { useNodes } from '@/stores/nodes'
import { toast } from '@/stores/ui'
import { Button } from '@/ui/Button'
import { Field, Input, Textarea } from '@/ui/Field'
import { Card, Chip } from '@/ui/Misc'
import { Dialog } from '@/ui/Overlay'
import { Select, SelectOption } from '@/ui/Select'
import { integrationRequest, integrationUnavailable } from './api'

interface Entry {
  nodeId: string
  item: IntegrationInboxItem
  stale?: boolean
}

interface InboxNode {
  kind: 'ready' | 'error' | 'denied'
  items: IntegrationInboxItem[]
  nextCursor?: string
}

interface InboxSnapshot {
  key: string
  nodes: Record<string, InboxNode>
  history: Record<string, string[]>
}

interface InboxNavigation {
  nodeId: string
  hasOlder: boolean
  canLoadOlder: boolean
  canGoBack: boolean
  onOlderPage: boolean
}

type InboxWarning = { nodeId: string; kind: 'offline' | 'error' | 'denied' }
type InboxDirection = 'older' | 'back' | 'latest'

const POLL_MS = 15_000
const PAGE_HISTORY_LIMIT = 32
const REPLY_MAX_BYTES = 8192

/** 每个节点只保留当前页的原文，翻页历史只保存游标。页面隐藏时停止轮询。 */
export function useIntegrationInbox(selected: readonly string[], active: boolean) {
  const scope = useNodes(useShallow((s) => selected.filter((id) => s.byId[id]?.info?.capabilities.integrations === true)))
  const online = useNodes(useShallow((s) => scope.filter((id) => s.byId[id]?.conn === 'ready')))
  const unpaired = useNodes(useShallow((s) => scope.filter((id) => s.byId[id]?.conn === 'noise_failed')))
  const scopeKey = JSON.stringify([selected, scope, unpaired])
  const [snapshot, setSnapshot] = useState<InboxSnapshot>({ key: scopeKey, nodes: {}, history: {} })
  if (snapshot.key !== scopeKey) setSnapshot({ key: scopeKey, nodes: {}, history: {} })
  const { history } = snapshot
  const [refresh, setRefresh] = useState(0)
  const refreshNow = useCallback(() => setRefresh((n) => n + 1), [])

  useEffect(() => {
    if (!active || online.length === 0) return
    let cancelled = false
    let busy = false
    const load = async () => {
      if (cancelled || busy) return
      busy = true
      await Promise.all(online.map(async (nodeId) => {
        const cursor = history[nodeId]?.at(-1)
        let result: InboxNode
        try {
          const inbox = await integrationRequest(nodeId, 'integration.inbox', { pending_only: true, ...(cursor ? { cursor } : {}) })
          result = { kind: 'ready', items: inbox.items.filter((item) => !item.todo_id), nextCursor: inbox.next_cursor ?? undefined }
        } catch (error) {
          result = { kind: integrationUnavailable(error) ? 'denied' : 'error', items: [] }
        }
        if (!cancelled) {
          setSnapshot((previous) => {
            if (previous.key !== scopeKey || previous.history[nodeId] !== history[nodeId]) return previous
            const current = previous.nodes[nodeId]
            const next: InboxNode = result.kind === 'error' && current ? { ...current, kind: 'error' } : result
            const nodes = { ...previous.nodes, [nodeId]: next }
            if (result.kind === 'denied' && previous.history[nodeId]) {
              const remaining = { ...previous.history }
              delete remaining[nodeId]
              return { ...previous, nodes, history: remaining }
            }
            return { ...previous, nodes }
          })
        }
      }))
      busy = false
    }
    void load()
    const timer = window.setInterval(() => void load(), POLL_MS)
    return () => {
      cancelled = true
      window.clearInterval(timer)
    }
  }, [active, history, online, refresh, scopeKey])

  const navigate = (nodeId: string, direction: InboxDirection) => {
    setSnapshot((previous) => {
      if (previous.key !== scopeKey) return previous
      const state = previous.nodes[nodeId]
      const cursors = previous.history[nodeId] ?? []
      let next: string[]
      if (direction === 'older') {
        if (state?.kind !== 'ready' || !state.nextCursor || !online.includes(nodeId)) return previous
        next = [...cursors, state.nextCursor].slice(-PAGE_HISTORY_LIMIT)
      } else {
        if (cursors.length === 0) return previous
        next = direction === 'back' ? cursors.slice(0, -1) : []
      }
      const nodes = { ...previous.nodes }
      const history = { ...previous.history }
      delete nodes[nodeId]
      if (next.length) history[nodeId] = next
      else delete history[nodeId]
      return { ...previous, nodes, history }
    })
  }

  const entries: Entry[] = []
  const warnings: InboxWarning[] = []
  const navigation: InboxNavigation[] = []
  let incomplete = false
  for (const nodeId of scope) {
    const state = snapshot.key === scopeKey ? snapshot.nodes[nodeId] : undefined
    if (unpaired.includes(nodeId) || state?.kind === 'denied') {
      warnings.push({ nodeId, kind: 'denied' })
      incomplete = true
      continue
    }
    const connected = online.includes(nodeId)
    const pageDepth = history[nodeId]?.length ?? 0
    const hasOlder = !!state?.nextCursor
    if (pageDepth > 0 || hasOlder) {
      navigation.push({ nodeId, hasOlder, canLoadOlder: connected && state?.kind === 'ready', canGoBack: pageDepth > 1, onOlderPage: pageDepth > 0 })
    }
    if (!connected && !state?.items.length && pageDepth === 0 && !hasOlder) continue
    if (!connected || state?.kind === 'error') {
      warnings.push({ nodeId, kind: connected ? 'error' : 'offline' })
    }
    const stale = !connected || state?.kind === 'error'
    incomplete ||= stale || !state
    entries.push(...(state?.items ?? []).map((item) => ({ nodeId, item, stale })))
  }
  entries.sort((a, b) => b.item.received_at_ms - a.item.received_at_ms)
  return { entries, warnings, navigation, incomplete, refresh: refreshNow, navigate }
}

interface InboxListProps {
  entries: Entry[]
  warnings?: InboxWarning[]
  navigation?: InboxNavigation[]
  onNavigate?: (nodeId: string, direction: InboxDirection) => void
  onChange: () => void
  active: boolean
}

export function IntegrationInboxList({ entries, warnings = [], navigation = [], onNavigate, onChange, active }: InboxListProps) {
  const { t, i18n } = useTranslation()
  const nodes = useNodes((s) => s.byId)
  const [action, setAction] = useState<{ nodeId: string; itemId: string; type: 'accept' | 'reply' | 'ignore' } | null>(null)
  const found = active && action && entries.find(({ nodeId, item }) => nodeId === action.nodeId && item.id === action.itemId)
  const replyBlocked = action?.type === 'reply' && !!found && !found.item.can_reply
  const actionUnavailable = !!action && (!found || replyBlocked)
  useEffect(() => {
    if (actionUnavailable) setAction(null)
  }, [actionUnavailable])
  const current = found && action && !replyBlocked ? { ...found, type: action.type } : null
  if (!entries.length && !warnings.length && !navigation.length) return null

  const finish = () => {
    setAction(null)
    onChange()
  }

  return (
    <section aria-labelledby="integration-inbox-title">
      <h2 id="integration-inbox-title" className="mb-2 px-1 text-xs font-semibold tracking-wide text-fg-muted uppercase">
        {t('integrations.inboxTitle')}
      </h2>
      {warnings.map(({ nodeId, kind }) => (
        <div key={nodeId} className="mb-2 flex flex-wrap items-center justify-between gap-2 rounded border border-border bg-bg-subtle p-2 text-sm" role="status">
          <p>{t(`integrations.inboxWarning.${kind}`, { node: nodes[nodeId]?.name ?? nodeId })}</p>
          {kind === 'error' && <Button size="sm" variant="outline" onClick={onChange}>{t('integrations.retry')}</Button>}
        </div>
      ))}
      {onNavigate && navigation.map(({ nodeId, hasOlder, canLoadOlder, canGoBack, onOlderPage }) => {
        const node = nodes[nodeId]?.name ?? nodeId
        return (
          <div key={nodeId} className="mb-2 flex flex-wrap items-center gap-2">
            <span className="text-xs break-all text-fg-muted">{node}</span>
            {onOlderPage && <Button size="sm" variant="outline" aria-label={t('integrations.pagination.latestNode', { node })} onClick={() => onNavigate(nodeId, 'latest')}>{t('integrations.pagination.latest')}</Button>}
            {canGoBack && <Button size="sm" variant="outline" aria-label={t('integrations.pagination.backNode', { node })} onClick={() => onNavigate(nodeId, 'back')}>{t('integrations.pagination.back')}</Button>}
            {hasOlder && <Button size="sm" variant="outline" disabled={!canLoadOlder} aria-label={t('integrations.pagination.olderNode', { node })} onClick={() => onNavigate(nodeId, 'older')}>{t('integrations.pagination.older')}</Button>}
          </div>
        )
      })}
      <ul className="space-y-2">
        {entries.map(({ nodeId, item, stale }) => (
          <li key={`${nodeId}:${item.id}`}>
            <Card className="space-y-3 p-3">
              <div className="flex flex-wrap items-center gap-2">
                <h3 className="font-medium break-all">{item.connection_label}</h3>
                <Chip tone="neutral">{t('integrations.external')}</Chip>
                {stale && <Chip tone="neutral">{t('integrations.stale')}</Chip>}
              </div>
              <p className="text-xs break-all text-fg-muted">
                {nodes[nodeId]?.name ?? nodeId} · {formatDateTime(item.received_at_ms, i18n.language)}
              </p>
              <ExternalSource item={item} />
              {item.text && <p className="max-h-64 overflow-auto text-sm whitespace-pre-wrap [overflow-wrap:anywhere]">{item.text}</p>}
              <div className="flex flex-wrap gap-2">
                <Button size="sm" variant="outline" disabled={stale} onClick={() => setAction({ nodeId, itemId: item.id, type: 'accept' })}>{t('integrations.review')}</Button>
                {item.can_reply && <Button size="sm" variant="outline" disabled={stale} onClick={() => setAction({ nodeId, itemId: item.id, type: 'reply' })}>{t('integrations.reply')}</Button>}
                <Button size="sm" variant="ghost" disabled={stale} onClick={() => setAction({ nodeId, itemId: item.id, type: 'ignore' })}>{t('integrations.ignore')}</Button>
              </div>
            </Card>
          </li>
        ))}
      </ul>
      {current?.type === 'accept' && <AcceptDialog key={current.item.id} {...current} finish={finish} cancel={() => setAction(null)} retry={onChange} />}
      {current?.type === 'reply' && <ReplyDialog key={current.item.id} {...current} finish={finish} cancel={() => setAction(null)} retry={onChange} />}
      {current?.type === 'ignore' && <IgnoreDialog key={current.item.id} {...current} finish={finish} cancel={() => setAction(null)} retry={onChange} />}
    </section>
  )
}

function ExternalSource({ item }: { item: IntegrationInboxItem }) {
  const { t } = useTranslation()
  const source = Object.entries(item.source)
  return (
    <dl className="flex flex-wrap gap-x-3 gap-y-1 text-xs break-all text-fg-muted">
      <div className="flex gap-1">
        <dt>{t('integrations.event')}</dt>
        <dd>{item.event}</dd>
      </div>
      {item.sender && (
        <div className="flex gap-1">
          <dt>{t('integrations.sender')}</dt>
          <dd>{item.sender}</dd>
        </div>
      )}
      {source.map(([key, value]) => (
        <div key={key} className="flex gap-1">
          <dt>{key}</dt>
          <dd>{value}</dd>
        </div>
      ))}
    </dl>
  )
}

interface ItemDialogProps extends Entry {
  finish: () => void
  cancel: () => void
  retry?: () => void
}

function StaleAction({ retry }: { retry?: () => void }) {
  const { t } = useTranslation()
  return (
    <div className="flex flex-wrap items-center justify-between gap-2 text-sm text-fg-muted">
      <p role="status">{t('integrations.staleAction')}</p>
      {retry && <Button size="sm" variant="outline" onClick={retry}>{t('integrations.retry')}</Button>}
    </div>
  )
}

function AcceptDialog({ nodeId, item, stale, finish, cancel, retry }: ItemDialogProps) {
  const { t } = useTranslation()
  const id = useId()
  const projects = useNodes((s) => s.byId[nodeId]?.projects)
  const firstLine = item.text?.split('\n')[0] ?? ''
  const [title, setTitle] = useState([...cleanOneLine(firstLine)].slice(0, TITLE_MAX).join(''))
  const [description, setDescription] = useState(item.text ?? '')
  const [project, setProject] = useState('')
  const [busy, setBusy] = useState(false)
  const [failed, setFailed] = useState(false)
  const submit = async () => {
    if (stale) return
    setBusy(true)
    setFailed(false)
    try {
      await integrationRequest(nodeId, 'integration.accept', {
        id: item.id, title: title.trim(), description, ...(project ? { project } : {}),
      })
      toast.success(t('integrations.accepted'))
      finish()
      void syncTodos(nodeId)
    } catch {
      setFailed(true)
    } finally {
      setBusy(false)
    }
  }
  return (
    <Dialog open onOpenChange={(open) => !open && !busy && cancel()} title={t('integrations.review')} description={t('integrations.acceptHint')} closeLabel={t('common.close')}>
      <form className="space-y-3" onSubmit={(e) => { e.preventDefault(); void submit() }}>
        <ExternalSource item={item} />
        <Field label={t('integrations.todoTitle')} htmlFor={`${id}-title`}>
          <Input id={`${id}-title`} required value={title} onChange={(event) => setTitle(event.currentTarget.value)} />
        </Field>
        <Field label={t('integrations.todoDescription')} htmlFor={`${id}-description`}>
          <Textarea id={`${id}-description`} rows={4} value={description} onChange={(event) => setDescription(event.currentTarget.value)} />
        </Field>
        {projects && projects.length > 0 && (
          <Field label={t('integrations.project')} htmlFor={`${id}-project`}>
            <Select id={`${id}-project`} value={project} onValueChange={setProject}>
              <SelectOption value="">{t('integrations.noProject')}</SelectOption>
              {projects.map((entry) => <SelectOption key={entry.name} value={entry.name}>{entry.name}</SelectOption>)}
            </Select>
          </Field>
        )}
        {stale && <StaleAction retry={retry} />}
        {failed && <p role="alert" className="text-sm text-danger">{t('integrations.actionFailed')}</p>}
        <div className="flex justify-end gap-2">
          <Button variant="outline" onClick={cancel} disabled={busy}>{t('common.cancel')}</Button>
          <Button type="submit" variant="primary" loading={busy} disabled={stale || !!titleError(title) || !!bodyError(description)}>{t('integrations.accept')}</Button>
        </div>
      </form>
    </Dialog>
  )
}

function IgnoreDialog({ nodeId, item, stale, finish, cancel, retry }: ItemDialogProps) {
  const { t } = useTranslation()
  const [busy, setBusy] = useState(false)
  const [failed, setFailed] = useState(false)
  const submit = async () => {
    if (stale) return
    setBusy(true)
    setFailed(false)
    try {
      await integrationRequest(nodeId, 'integration.ignore', { id: item.id })
      finish()
    } catch {
      setFailed(true)
    } finally {
      setBusy(false)
    }
  }
  return (
    <Dialog open onOpenChange={(open) => !open && !busy && cancel()} title={t('integrations.ignore')} description={t('integrations.ignoreHint')} closeLabel={t('common.close')}>
      <div className="space-y-3">
        {stale && <StaleAction retry={retry} />}
        {failed && <p role="alert" className="text-sm text-danger">{t('integrations.actionFailed')}</p>}
        <div className="flex justify-end gap-2">
          <Button variant="outline" onClick={cancel} disabled={busy}>{t('common.cancel')}</Button>
          <Button variant="danger" loading={busy} disabled={stale} onClick={() => void submit()}>{t('integrations.ignore')}</Button>
        </div>
      </div>
    </Dialog>
  )
}

function ReplyDialog({ nodeId, item, stale, finish, cancel, retry }: ItemDialogProps) {
  const { t } = useTranslation()
  const id = useId()
  const [text, setText] = useState('')
  const [draft, setDraft] = useState<{ text: string; requestId: string } | null>(null)
  const [busy, setBusy] = useState(false)
  const [failed, setFailed] = useState(false)
  const bytes = utf8Bytes(text)
  const textError = bytes > REPLY_MAX_BYTES ? t('integrations.replyTooLarge', { max: REPLY_MAX_BYTES })
    : text.includes('\0') ? t('integrations.replyNul') : undefined
  const submit = async () => {
    if (!draft || stale || textError) return
    setBusy(true)
    setFailed(false)
    try {
      const result: IntegrationDelivery = await integrationRequest(nodeId, 'integration.reply', {
        id: item.id, request_id: draft.requestId, text: draft.text,
      })
      toast.success(t(`integrations.delivery.${result.state}`))
      finish()
    } catch {
      setFailed(true)
    } finally {
      setBusy(false)
    }
  }
  return (
    <Dialog open onOpenChange={(open) => !open && !busy && cancel()} title={t('integrations.reply')} description={t('integrations.replyHint', { connection: item.connection_label })} closeLabel={t('common.close')}>
      <div className="space-y-3">
        <ExternalSource item={item} />
        {draft ? (
          <pre className="max-h-64 overflow-auto rounded border border-border bg-bg-subtle p-2 text-sm whitespace-pre-wrap [overflow-wrap:anywhere]">{draft.text}</pre>
        ) : (
          <Field label={t('integrations.replyText')} htmlFor={`${id}-reply`} hint={t('integrations.replyBytes', { count: bytes, max: REPLY_MAX_BYTES })} error={textError}>
            <Textarea id={`${id}-reply`} rows={4} value={text} onChange={(event) => setText(event.currentTarget.value)} />
          </Field>
        )}
        {stale && <StaleAction retry={retry} />}
        {failed && <p role="alert" className="text-sm text-danger">{t('integrations.actionFailed')}</p>}
        <div className="flex justify-end gap-2">
          <Button variant="outline" onClick={cancel} disabled={busy}>{t('common.cancel')}</Button>
          {draft ? (
            <Button variant="primary" loading={busy} disabled={stale || !!textError} onClick={() => void submit()}>{t('integrations.confirmReply')}</Button>
          ) : (
            <Button variant="primary" disabled={!text.trim() || !!textError} onClick={() => setDraft({ text, requestId: uuid() })}>{t('integrations.previewReply')}</Button>
          )}
        </div>
      </div>
    </Dialog>
  )
}

export function IntegrationTodoSource({ nodeId, todoId }: { nodeId: string; todoId: string }) {
  const { t } = useTranslation()
  const ready = useNodes((s) => s.byId[nodeId]?.info?.capabilities.integrations === true && s.byId[nodeId]?.conn === 'ready')
  const [source, setSource] = useState<{ key: string; item: IntegrationInboxItem | null; stale: boolean } | null>(null)
  const [reply, setReply] = useState(false)
  const key = `${nodeId}:${todoId}`
  const absent = source?.key === key && source.item === null

  useEffect(() => {
    if (!ready || absent) return
    let alive = true
    let pending = false
    const load = async () => {
      if (pending || !alive) return
      pending = true
      try {
        const result = await integrationRequest(nodeId, 'integration.inbox', { todo_id: todoId, limit: 1 })
        if (alive) {
          const item = result.items.find((candidate) => candidate.todo_id === todoId) ?? null
          setSource({ key, item, stale: false })
          if (!item?.can_reply) setReply(false)
        }
      } catch (error) {
        if (alive) {
          if (integrationUnavailable(error)) {
            setSource(null)
            setReply(false)
          } else {
            setSource((previous) => previous ? { ...previous, stale: true } : null)
          }
        }
      } finally {
        pending = false
      }
    }
    void load()
    const timer = window.setInterval(() => void load(), POLL_MS)
    return () => { alive = false; window.clearInterval(timer) }
  }, [nodeId, todoId, ready, key, absent])

  const item = source?.key === key ? source.item : null
  if (!ready || item?.todo_id !== todoId) return null
  return (
    <Card className="space-y-2 p-3">
      <h2 className="text-sm font-medium break-all">{t('integrations.todoSource', { connection: item.connection_label })}</h2>
      <ExternalSource item={item} />
      {item.can_reply && <Button size="sm" variant="outline" disabled={source?.stale} onClick={() => setReply(true)}>{t('integrations.reply')}</Button>}
      {reply && item.can_reply && <ReplyDialog nodeId={nodeId} item={item} stale={source?.stale} finish={() => setReply(false)} cancel={() => setReply(false)} />}
    </Card>
  )
}
