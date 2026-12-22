import { useEffect, useRef, useState } from 'react'
import { Link } from '@tanstack/react-router'
import { useTranslation } from 'react-i18next'
import type { MirrorLink } from '@/protocol'
import { ownerFailure, type OwnerFailure, type OwnerOutcome } from '@/features/nodesettings/ownerConfirm'
import { OwnerPasswordDialog } from '@/features/nodesettings/OwnerPasswordDialog'
import { describeError } from '@/lib/errors'
import { cleanHintText } from '@/lib/hint'
import { useNodeParam } from '@/lib/nav'
import { unreachableLabel, unreachableReason, unreachableText } from '@/lib/unreachable'
import { useNodes, type NodeEntry } from '@/stores/nodes'
import { Button } from '@/ui/Button'
import { Dot, Spinner, Switch } from '@/ui/Misc'
import { Dialog } from '@/ui/Overlay'
import { mirrorAgentProblem } from './agent'
import { addMirrorLink, describeMirrorLinkError, describeMirrorTrustError, listMirrorLinks, mirrorCandidateBlock, setMirrorTrust, unlinkMirror, useMirrorLinksTick } from './links'

export function MirrorLinks({ node }: { node: NodeEntry }) {
  const { t } = useTranslation()
  const nodeParam = useNodeParam(node.id)
  const [links, setLinks] = useState<MirrorLink[] | null>(null)
  const [failed, setFailed] = useState(false)
  const [retry, setRetry] = useState(0)
  const [adding, setAdding] = useState(false)
  const [added, setAdded] = useState<MirrorLink | null>(null)
  const [removing, setRemoving] = useState<MirrorLink | null>(null)
  const online = node.conn === 'ready'
  const enabled = node.info?.mirror_target === true
  const tick = useMirrorLinksTick((s) => s[node.id] ?? 0)
  const refresh = () => setRetry((value) => value + 1)
  useEffect(() => {
    if (!online) return
    let active = true
    listMirrorLinks(node.id).then(
      (result) => {
        if (!active) return
        setLinks(result)
        setFailed(false)
      },
      () => { if (active) setFailed(true) },
    )
    return () => { active = false }
  }, [node.id, online, tick, retry, enabled])

  return (
    <section className="space-y-3" data-testid="mirror-links">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <h2 className="font-semibold">{t('mirror.title')}</h2>
        {enabled ? <Button size="sm" disabled={!online || !links || failed} onClick={() => setAdding(true)}>{t('mirror.add')}</Button> : null}
      </div>
      {!enabled ? (
        <p className="text-sm text-fg-muted">
          {t('mirror.targetOff')}{' '}
          <Link className="text-accent-text underline" to="/n/$node/settings" params={{ node: nodeParam }} search={{ tab: 'limits' }}>{t('mirror.openLimits')}</Link>
        </p>
      ) : null}
      {failed ? (
        <div role="alert" className="flex flex-wrap items-center gap-2 text-sm text-danger">
          {t('mirror.loadFailed')}
          <Button size="sm" disabled={!online} onClick={refresh}>{t('todos.retry')}</Button>
        </div>
      ) : !links && online ? <Spinner /> : null}
      {!online ? <p className="text-sm text-fg-muted">{unreachableText(t, node.conn, 'errors.nodeOffline')}</p> : null}
      {links?.length === 0 ? <p className="text-sm text-fg-muted">{t('mirror.none')}</p> : null}
      {added ? <LinkAdded link={links?.find((link) => link.node_id === added.node_id) ?? added} /> : null}
      <ul className="space-y-2">
        {(links ?? []).map((link) => <LinkRow key={link.node_id} nodeId={node.id} link={link} offline={!online} enabled={enabled} onRemove={() => setRemoving(link)} onTrustChanged={(changed) => { setLinks((current) => current?.map((item) => item.node_id === changed.node_id ? changed : item) ?? null); refresh() }} onTrustFailed={refresh} />)}
      </ul>
      {adding ? (
        <AddDialog
          node={node} links={links ?? []} onClose={() => setAdding(false)}
          onAdded={(link) => {
            setAdding(false)
            setAdded(link)
            setLinks((current) => [...(current ?? []).filter((item) => item.node_id !== link.node_id), link])
            refresh()
          }}
        />
      ) : null}
      {removing ? (
        <RemoveDialog
          nodeId={node.id} link={removing} onClose={() => setRemoving(null)}
          onRemoved={() => {
            setLinks((current) => current?.filter((item) => item.node_id !== removing.node_id) ?? null)
            if (added?.node_id === removing.node_id) setAdded(null)
            setRemoving(null)
            refresh()
          }}
        />
      ) : null}
    </section>
  )
}

function LinkRow({ nodeId, link, offline, enabled, onRemove, onTrustChanged, onTrustFailed }: { nodeId: string; link: MirrorLink; offline: boolean; enabled: boolean; onRemove: () => void; onTrustChanged: (link: MirrorLink) => void; onTrustFailed: () => void }) {
  const { t } = useTranslation()
  const status = link.status
  const online = !offline && link.online
  // 这个浏览器没连上节点（不是节点离线）时，那一头在不在线也不知道：不说它离线
  const conn = useNodes((s) => s.byId[nodeId]?.conn)
  const reason = unreachableReason(conn)
  const unknown = offline && reason !== null && reason !== 'node' ? unreachableLabel(t, conn) : null
  const unavailable = !enabled ? 'target_off' : !online ? 'host_offline' : status?.paused ? 'source_paused' : undefined
  return (
    <li className="space-y-2 rounded-md border border-border p-3" data-testid="mirror-link">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex min-w-0 flex-wrap items-center gap-2">
          <span className="min-w-0 truncate font-medium">{cleanHintText(link.name) || link.node_id}</span>
          <span className="inline-flex items-center gap-1 text-sm text-fg-muted"><Dot tone={online ? 'success' : 'neutral'} />{unknown ?? (online ? t('devices.online') : t('devices.offline'))}</span>
        </div>
        <Button size="sm" variant="outline-danger" disabled={offline} onClick={onRemove}>{t('mirror.disconnect')}</Button>
      </div>
      {status?.paused ? <p className="text-sm text-fg-muted">{t('mirror.agentPaused')}</p> : null}
      {status && !status.enabled ? <p className="text-sm text-fg-muted">{t('mirror.blocked.sourceOff')}</p> : null}
      {!status ? <p className="text-sm text-fg-muted">{t('mirror.unknownStatus')}</p> : status.agents.length === 0 ? (
        <p className="text-sm text-fg-muted">{t('mirror.noAgents')}</p>
      ) : (
        <ul aria-label={t('mirror.sharedAgents')} className="space-y-1 text-sm">
          {status.agents.map((agent) => {
            const override = unavailable === 'host_offline' && agent.issue?.code === 'link_revoked' ? undefined : unavailable
            const problem = mirrorAgentProblem(t, agent, override) ?? (!status.enabled ? t('mirror.blocked.sourceOff') : undefined)
            return (
              <li key={agent.id} className="flex flex-wrap items-baseline gap-x-2">
                <span className="min-w-0 truncate font-medium">{cleanHintText(agent.label) || agent.id}</span>
                <span className="text-fg-muted">{unknown ?? problem ?? t('agent.status.ready')}</span>
              </li>
            )
          })}
        </ul>
      )}
      <TrustControl nodeId={nodeId} link={link} offline={offline} enabled={enabled} onChanged={onTrustChanged} onFailed={onTrustFailed} />
    </li>
  )
}

/** 「信任这个节点的审查器」：打开走主人确认（节点口令），关掉直接生效。 */
function TrustControl({ nodeId, link, offline, enabled, onChanged, onFailed }: { nodeId: string; link: MirrorLink; offline: boolean; enabled: boolean; onChanged: (link: MirrorLink) => void; onFailed: () => void }) {
  const { t } = useTranslation()
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')
  const [failure, setFailure] = useState<OwnerFailure | null>(null)
  const submitting = useRef(false)
  const name = cleanHintText(link.name) || link.node_id
  const trusted = link.trust_reviewer === true
  // 离线时什么都不能改；`[mirror] target` 关着只挡打开，关掉照常
  const conn = useNodes((s) => s.byId[nodeId]?.conn)
  const reason = offline ? unreachableText(t, conn, 'mirror.trust.offline') : !trusted && !enabled ? t('mirror.targetOff') : null
  const noReviewer = !!link.status && !link.status.agents.some((agent) => agent.reviewer === true)
  const baseId = `mirror-trust-${link.node_id}`
  const label = t('mirror.trust.label', { name })

  const apply = async (next: boolean, password?: string): Promise<OwnerOutcome> => {
    if (submitting.current) return failure ?? 'done'
    submitting.current = true
    setError('')
    setBusy(true)
    try {
      onChanged(await setMirrorTrust(nodeId, link.node_id, next, password))
    } catch (e) {
      const owner = next ? ownerFailure(e) : null
      if (owner) {
        setFailure(owner)
        return owner
      }
      setError(describeMirrorTrustError(e, t))
      // 关掉在节点上先生效、后写库，出错时信任可能已经关了；连接也可能已不在：重读一次列表
      onFailed()
    } finally {
      submitting.current = false
      setBusy(false)
    }
    return 'done'
  }

  return (
    <div className="space-y-1 border-t border-border pt-2" data-testid="mirror-trust">
      <div className="flex items-center justify-between gap-3">
        <span className="text-sm font-medium [overflow-wrap:anywhere]">{label}</span>
        <Switch
          id={baseId} testId="mirror-trust-switch" label={label} checked={trusted} disabled={busy || !!reason}
          describedBy={reason ? `${baseId}-explain ${baseId}-disabled` : `${baseId}-explain`} onCheckedChange={(next) => void apply(next)}
        />
      </div>
      <p id={`${baseId}-explain`} className="text-sm text-fg-muted [overflow-wrap:anywhere]">{t('mirror.trust.explain', { name })}</p>
      {reason ? <p id={`${baseId}-disabled`} className="text-sm text-fg-muted" data-testid="mirror-trust-disabled">{reason}</p> : null}
      {noReviewer ? <p className="text-sm text-fg-muted" data-testid="mirror-trust-no-reviewer">{t('mirror.trust.noReviewer', { name })}</p> : null}
      {error ? <p role="alert" className="text-sm text-danger">{error}</p> : null}
      <OwnerPasswordDialog
        nodeId={nodeId} failure={failure} description={t('mirror.trust.ownerBody', { name })}
        machineHint={t('mirror.trust.onTheMachine', { node: link.node_id })}
        onClose={() => setFailure(null)}
        onSubmit={(password) => apply(true, password)}
      />
    </div>
  )
}

function LinkAdded({ link }: { link: MirrorLink }) {
  const { t } = useTranslation()
  const paired = useNodes((s) => !!s.byId[link.node_id])
  const nodeParam = useNodeParam(link.node_id)
  const name = cleanHintText(link.name) || link.node_id
  return (
    <div role="status" className="space-y-1 rounded-md border border-border p-3 text-sm [overflow-wrap:anywhere]">
      <p className="font-medium">{t('mirror.connected', { name })}</p>
      {!link.status?.agents.length ? (
        <p>
          {link.status ? t('mirror.noAgents') : t('mirror.unknownStatus')}{' '}
          {paired ? (
            <Link className="text-accent-text underline" to="/n/$node/settings" params={{ node: nodeParam }} search={{ tab: 'devices', mirrorDevice: link.device_id ?? undefined }}>
              {t(link.device_id ? 'mirror.openScope' : 'mirror.openDevices')}
            </Link>
          ) : t('mirror.scopeThere', { name })}
        </p>
      ) : null}
    </div>
  )
}

function AddDialog({ node, links, onClose, onAdded }: { node: NodeEntry; links: MirrorLink[]; onClose: () => void; onAdded: (link: MirrorLink) => void }) {
  const { t } = useTranslation()
  const order = useNodes((s) => s.order)
  const byId = useNodes((s) => s.byId)
  const [picked, setPicked] = useState('')
  const [busy, setBusy] = useState(false)
  const [failure, setFailure] = useState<OwnerFailure | null>(null)
  const [error, setError] = useState('')
  const submitting = useRef(false)
  const peer = byId[picked]
  const blocked = peer ? mirrorCandidateBlock(peer, links) : null
  const unavailable = blocked === 'offline' ? unreachableText(t, peer?.conn, 'mirror.blocked.offline')
    : blocked ? t(`mirror.blocked.${blocked}`)
    : !peer ? t(picked ? 'mirror.errors.candidateUnpaired' : 'mirror.errors.pickRequired')
    : node.conn !== 'ready' ? unreachableText(t, node.conn, 'errors.nodeOffline')
    : node.info?.mirror_target !== true ? t('mirror.targetOff')
    : null
  const peerIds = order.filter((id) => id !== node.id && byId[id])

  const submit = async (password?: string): Promise<OwnerOutcome> => {
    if (submitting.current) return failure ?? 'done'
    if (unavailable) {
      setError(unavailable)
      return 'done'
    }
    submitting.current = true
    setError('')
    setBusy(true)
    try {
      const attempt = await addMirrorLink(node.id, picked, password)
      if ('link' in attempt) {
        onAdded(attempt.link)
      } else {
        const owner = attempt.step === 'link' ? ownerFailure(attempt.error) : null
        if (owner) {
          setFailure(owner)
          return owner
        }
        setError(describeMirrorLinkError(attempt.error, t, attempt.step))
      }
    } finally {
      submitting.current = false
      setBusy(false)
    }
    return 'done'
  }

  return (
    <>
      <Dialog open={!failure} onOpenChange={(open) => !open && !busy && onClose()} title={t('mirror.addTitle')} description={t('mirror.addBody')} closeLabel={t('common.close')}>
        <div className="space-y-3">
          <fieldset className="min-w-0 space-y-2" disabled={busy}>
            <legend className="text-sm font-medium">{t('mirror.pick')}</legend>
            {peerIds.length === 0 ? <p className="text-sm text-fg-muted">{t('twinLinks.noCandidates')}</p> : null}
            {peerIds.map((id) => {
              const entry = byId[id]!
              const block = mirrorCandidateBlock(entry, links)
              return (
                <label key={id} className="flex min-h-11 items-start gap-2 text-sm" data-testid="mirror-candidate">
                  <input type="radio" name="mirror-peer" className="mt-1 shrink-0" disabled={!!block} checked={picked === id} onChange={() => { setPicked(id); setError('') }} />
                  <span className="min-w-0">
                    <span className="block truncate">{cleanHintText(entry.name) || id}</span>
                    {block ? <span className="block text-fg-muted">{block === 'offline' ? unreachableText(t, entry.conn, 'mirror.blocked.offline') : t(`mirror.blocked.${block}`)}</span> : null}
                  </span>
                </label>
              )
            })}
          </fieldset>
          {error || (picked && !peer) ? <p role="alert" className="text-sm text-danger">{error || unavailable}</p> : null}
          <div className="flex flex-wrap justify-end gap-2">
            <Button variant="outline" disabled={busy} onClick={onClose}>{t('common.cancel')}</Button>
            <Button variant="primary" loading={busy} disabled={!!unavailable} onClick={() => void submit()}>{t('mirror.connect')}</Button>
          </div>
        </div>
      </Dialog>
      <OwnerPasswordDialog
        nodeId={node.id} failure={failure} description={t('mirror.ownerBody')}
        onClose={() => setFailure(null)}
        onSubmit={submit}
      />
    </>
  )
}

function RemoveDialog({ nodeId, link, onClose, onRemoved }: { nodeId: string; link: MirrorLink; onClose: () => void; onRemoved: () => void }) {
  const { t } = useTranslation()
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')
  const name = cleanHintText(link.name) || link.node_id

  const remove = async () => {
    setBusy(true)
    setError('')
    try {
      await unlinkMirror(nodeId, link.node_id)
      onRemoved()
    } catch (e) {
      setError(describeError(e, t))
    } finally {
      setBusy(false)
    }
  }

  return (
    <Dialog open onOpenChange={(open) => !open && !busy && onClose()} className="[overflow-wrap:anywhere]" title={t('mirror.disconnectTitle', { name })} description={t('mirror.disconnectBody', { name })} closeLabel={t('common.close')}>
      <div className="space-y-3">
        {error ? <p role="alert" className="text-sm text-danger">{error}</p> : null}
        <div className="flex flex-wrap justify-end gap-2">
          <Button variant="outline" disabled={busy} onClick={onClose}>{t('common.cancel')}</Button>
          <Button variant="danger" loading={busy} onClick={() => void remove()}>{t('mirror.disconnect')}</Button>
        </div>
      </div>
    </Dialog>
  )
}
