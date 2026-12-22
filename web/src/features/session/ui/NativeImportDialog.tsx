// 发现项目里的原生会话，选择接管或分叉副本。
import { useEffect, useState } from 'react'
import { Link } from '@tanstack/react-router'
import { useTranslation } from 'react-i18next'
import type { AgentInfo, NativeSession, SessionImportListResult } from '@/protocol'
import type { TFunction } from 'i18next'
import { agentDisplayLabel, mirrorAgentProblem } from '@/features/mirror/agent'
import { describeErrorIn } from '@/lib/errors'
import { formatDateTime, formatRelative } from '@/lib/format'
import { unreachableText } from '@/lib/unreachable'
import { useNodes } from '@/stores/nodes'
import { RpcCallError } from '@/transport/rpcClient'
import { Button } from '@/ui/Button'
import { RadioChoices } from '@/ui/Choice'
import { Spinner } from '@/ui/Misc'
import { Dialog } from '@/ui/Overlay'
import { importNativeSession, listNativeSessions } from '../actions'
import { Select, SelectOption } from '@/ui/Select'

interface Props {
  nodeId: string
  nodeParam: string
  project: string
  agents: AgentInfo[]
  offline: boolean
  onClose: () => void
  onImported: (id: string) => void
}

export function NativeImportDialog({ nodeId, nodeParam, project, agents, offline, onClose, onImported }: Props) {
  const { t } = useTranslation()
  const conn = useNodes((s) => s.byId[nodeId]?.conn)
  const [agentId, setAgentId] = useState('')
  const [saving, setSaving] = useState(false)
  const agent = agents.find((a) => a.id === agentId && !a.host)
    ?? agents.find((a) => a.status === 'ready' && a.capabilities?.import)
    ?? agents.find((a) => a.status === 'ready' && !a.host)
    ?? agents.find((a) => !a.host)
  return (
    <Dialog
      open
      onOpenChange={(open) => { if (!open && !saving) onClose() }}
      title={t('nativeImport.title')}
      closeLabel={t('common.close')}
      size="lg"
      testId="native-import-dialog"
    >
      <div className="space-y-4">
        {offline ? <p role="status" className="text-sm text-fg-muted">{unreachableText(t, conn, 'nativeImport.offline')}</p> : (
          <>
            {agent ? (
              <label className="block space-y-1 text-sm">
                <span>{t('nativeImport.agent')}</span>
                <Select className="w-full" value={agent.id} disabled={saving} onValueChange={setAgentId}>
                  {agents.map((a) => <SelectOption key={a.id} value={a.id} disabled={!!a.host}>{a.host
                    ? t('mirror.optionWithReason', { label: agentDisplayLabel(a), reason: mirrorAgentProblem(t, a) ?? t('nativeImport.errors.unsupported') })
                    : a.label}</SelectOption>)}
                </Select>
              </label>
            ) : null}
            {!agent?.capabilities?.import ? (
              <p role="status" className="text-sm text-fg-muted">{t('nativeImport.errors.unsupported')}</p>
            ) : agent.status !== 'ready' ? (
              <p role="status" className="text-sm text-fg-muted">{t('nativeImport.errors.agent_unavailable')}</p>
            ) : (
              <NativeSessions
                key={agent.id}
                nodeId={nodeId}
                nodeParam={nodeParam}
                project={project}
                agent={agent}
                saving={saving}
                setSaving={setSaving}
                onClose={onClose}
                onImported={onImported}
              />
            )}
          </>
        )}
      </div>
    </Dialog>
  )
}

type ImportMode = 'takeover' | 'copy'

const MAX_AUTO_PAGES = 5

async function findNativeSessions(nodeId: string, project: string, agent: string, cursor?: string): Promise<SessionImportListResult> {
  const visited = new Set(cursor ? [cursor] : [])
  for (let count = 1; ; count++) {
    const page = await listNativeSessions(nodeId, { project, agent, cursor })
    const next = page.next_cursor
    if (!next || visited.has(next)) return { sessions: page.sessions }
    if (page.sessions.length || count === MAX_AUTO_PAGES) return page
    visited.add(next)
    cursor = next
  }
}

function discoveryError(error: unknown, t: TFunction): string {
  if (error instanceof RpcCallError) {
    if (error.reason === 'native_projects_symlink') return t('nativeImport.errors.native_projects_symlink')
    if (error.code === 'agent_unavailable') return t('nativeImport.errors.discovery_failed')
  }
  return describeErrorIn(error, t, 'nativeImport.errors')
}

function NativeSessions({ nodeId, nodeParam, project, agent, saving, setSaving, onClose, onImported }: Omit<Props, 'agents' | 'offline'> & {
  agent: AgentInfo
  saving: boolean
  setSaving: (saving: boolean) => void
}) {
  const { t, i18n } = useTranslation()
  const [page, setPage] = useState<SessionImportListResult>()
  const [attempt, setAttempt] = useState(0)
  const [listError, setListError] = useState<unknown>(null)
  const [moreEmpty, setMoreEmpty] = useState(false)
  const [loadingMore, setLoadingMore] = useState(false)
  const [selected, setSelected] = useState('')
  const [mode, setMode] = useState<ImportMode>('takeover')
  const [importError, setImportError] = useState<unknown>(null)
  const agentId = agent.id
  const canFork = !!agent.capabilities?.fork
  const session = page?.sessions.find((entry) => entry.agent_session_id === selected)
  const canImport = !!session && !saving && (mode === 'copy' ? canFork : !session.imported_session_id)

  useEffect(() => {
    let current = true
    void findNativeSessions(nodeId, project, agentId).then(
      (result) => { if (current) setPage(result) },
      (error: unknown) => { if (current) setListError(error) },
    )
    return () => { current = false }
  }, [agentId, attempt, nodeId, project])

  const loadMore = async (): Promise<void> => {
    const cursor = page?.next_cursor
    if (!page || !cursor || loadingMore) return
    setLoadingMore(true)
    setListError(null)
    try {
      const next = await findNativeSessions(nodeId, project, agentId, cursor)
      const entries = new Map(page.sessions.map((s) => [s.agent_session_id, s]))
      next.sessions.forEach((s) => entries.set(s.agent_session_id, s))
      setPage({ sessions: [...entries.values()].sort((a, b) => b.updated_ms - a.updated_ms), next_cursor: next.next_cursor })
      setMoreEmpty(next.sessions.length === 0)
    } catch (error) {
      setListError(error)
    } finally {
      setLoadingMore(false)
    }
  }

  const choose = (id: string): void => {
    setSelected(id)
    setImportError(null)
    setMode(canFork && page?.sessions.some((s) => s.agent_session_id === id && s.imported_session_id) ? 'copy' : 'takeover')
  }

  const submit = async (): Promise<void> => {
    if (!canImport) return
    setSaving(true)
    setImportError(null)
    try {
      onImported(await importNativeSession(nodeId, { project, agent: agentId, agent_session_id: selected, copy: mode === 'copy' }))
    } catch (error) {
      setImportError(error)
      if (error instanceof RpcCallError && error.reason === 'already_imported') {
        const owner = error.rpc?.data?.session_id
        if (owner) {
          setPage((current) => current && ({
            ...current,
            sessions: current.sessions.map((s) => s.agent_session_id === selected ? { ...s, imported_session_id: owner } : s),
          }))
          if (canFork) setMode('copy')
        }
      }
    } finally {
      setSaving(false)
    }
  }

  const label = (s: NativeSession) => (
    <>
      <span className="block break-words font-medium">{s.title || s.preview || s.agent_session_id}</span>
      {s.title && s.preview && s.title !== s.preview ? <span className="block break-words text-fg-muted">{s.preview}</span> : null}
      {s.updated_ms > 0 ? <span title={formatDateTime(s.updated_ms, i18n.language)}>{formatRelative(s.updated_ms, i18n.language)}</span> : null}
    </>
  )
  const importErrorMessage = importError instanceof RpcCallError && importError.reason === 'already_imported'
    ? t('nativeImport.alreadyImported')
    : importError ? discoveryError(importError, t) : null

  return (
    <form className="space-y-4" onSubmit={(e) => { e.preventDefault(); void submit() }}>
      {!page && !listError ? <Spinner label={t('nativeImport.loading')} /> : null}
      {page?.sessions.length === 0 && !page.next_cursor ? <p role="status" className="text-sm text-fg-muted">{t('nativeImport.empty')}</p> : null}
      {page && page.sessions.length > 0 ? (
        <div className="max-h-[35dvh] overflow-y-auto rounded-md border border-border px-2">
          <RadioChoices
            value={selected}
            onValueChange={choose}
            ariaLabel={t('nativeImport.sessions')}
            name="native-session"
            options={page.sessions.map((s) => ({
              value: s.agent_session_id,
              label: label(s),
              disabled: saving,
              hint: s.imported_session_id ? (
                <Link
                  to="/n/$node/s/$session"
                  params={{ node: nodeParam, session: s.imported_session_id }}
                  className="font-medium text-accent-text hover:underline"
                  onClick={onClose}
                >
                  {t('nativeImport.openExisting')}
                </Link>
              ) : undefined,
            }))}
          />
        </div>
      ) : null}
      {page?.next_cursor ? (
        <div className="space-y-2">
          {!loadingMore && (moreEmpty || page.sessions.length === 0) ? (
            <p role="status" className="text-sm text-fg-muted">{t('nativeImport.emptyPages')}</p>
          ) : null}
          <Button type="button" variant="outline" size="sm" loading={loadingMore} disabled={saving} onClick={() => void loadMore()}>{t('nativeImport.more')}</Button>
        </div>
      ) : null}
      {listError ? (
        <div className="space-y-2">
          <p role="alert" className="text-sm text-danger">{discoveryError(listError, t)}</p>
          {!page ? <Button type="button" variant="outline" size="sm" onClick={() => { setListError(null); setAttempt(attempt + 1) }}>{t('nativeImport.retry')}</Button> : null}
        </div>
      ) : null}
      {page && page.sessions.length > 0 ? (
        <>
          <RadioChoices
            value={mode}
            onValueChange={setMode}
            ariaLabel={t('nativeImport.mode')}
            name="native-import-mode"
            options={[
              { value: 'takeover', label: t('nativeImport.takeover'), hint: t('nativeImport.takeoverHint'), disabled: saving || !!session?.imported_session_id },
              { value: 'copy', label: t('nativeImport.copy'), hint: t(canFork ? 'nativeImport.copyHint' : 'nativeImport.cannotCopy'), disabled: saving || !canFork },
            ]}
          />
          <p className="rounded-md border border-border bg-bg-muted px-3 py-2 text-sm text-fg-muted">{t('nativeImport.concurrency')}</p>
        </>
      ) : null}
      {importErrorMessage ? <p role="alert" className="text-sm text-danger">{importErrorMessage}</p> : null}
      <div className="flex justify-end gap-2">
        <Button type="button" variant="ghost" disabled={saving} onClick={onClose}>{t('common.cancel')}</Button>
        <Button type="submit" variant="primary" loading={saving} disabled={!canImport}>{t('nativeImport.confirm')}</Button>
      </div>
    </form>
  )
}
