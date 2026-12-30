import { useEffect, useState } from 'react'
import { Copy, Pause, RefreshCw, Shield, TriangleAlert } from 'lucide-react'
import { useTranslation } from 'react-i18next'
import type { IntegrationConnection, IntegrationStatus } from '@/protocol'
import { integrationRequest, integrationUnavailable } from '@/features/integrations/api'
import { copyText } from '@/lib/clipboard'
import { formatBytes, formatDateTime } from '@/lib/format'
import { useNodes } from '@/stores/nodes'
import { toast } from '@/stores/ui'
import { Button } from '@/ui/Button'
import { Disclosure } from '@/ui/Disclosure'
import { Card, Chip, SectionTitle, Spinner } from '@/ui/Misc'
import { Dialog } from '@/ui/Overlay'

type Load = { kind: 'ready'; value: IntegrationStatus } | { kind: 'denied' | 'error' }

export function IntegrationsTab({ nodeId }: { nodeId: string }) {
  const { t, i18n } = useTranslation()
  const supported = useNodes((s) => s.byId[nodeId]?.info?.capabilities.integrations === true)
  const online = useNodes((s) => s.byId[nodeId]?.conn === 'ready')
  const [load, setLoad] = useState<Load | null>(null)
  const [refresh, setRefresh] = useState(0)
  const [target, setTarget] = useState<IntegrationConnection | null>(null)
  const [busy, setBusy] = useState(false)
  const reload = () => setRefresh((n) => n + 1)

  useEffect(() => {
    if (!supported || !online) return
    let alive = true
    let waiting = false
    const fetchStatus = async () => {
      if (!alive || waiting) return
      waiting = true
      try {
        const value = await integrationRequest(nodeId, 'integration.status', {})
        if (alive) setLoad({ kind: 'ready', value })
      } catch (error) {
        if (alive) setLoad({ kind: integrationUnavailable(error) ? 'denied' : 'error' })
      } finally {
        waiting = false
      }
    }
    void fetchStatus()
    const timer = window.setInterval(() => void fetchStatus(), 15_000)
    return () => { alive = false; window.clearInterval(timer) }
  }, [nodeId, supported, online, refresh])

  if (!supported) return null
  if (load?.kind === 'denied') return <p role="status" className="text-sm text-fg-muted">{t('integrations.unavailable')}</p>

  const pause = async () => {
    if (!target || !online) return
    setBusy(true)
    try {
      await integrationRequest(nodeId, 'integration.pause', { id: target.id })
      setTarget(null)
      reload()
    } catch {
      toast.error(t('integrations.actionFailed'))
    } finally {
      setBusy(false)
    }
  }

  return (
    <div className="space-y-5">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <p className="text-sm text-fg-muted">{t('integrations.localSettings')}</p>
        <Button size="sm" variant="outline" icon={<RefreshCw className="size-4" aria-hidden />} disabled={!online} onClick={reload}>
          {t('integrations.refresh')}
        </Button>
      </div>
      {!online && <p role="status" className="text-sm text-fg-muted">{t('integrations.offline')}</p>}
      {online && load === null && <div role="status" aria-label={t('integrations.loading')}><Spinner /></div>}
      {load?.kind === 'error' && <p role="alert" className="text-sm text-danger">{t('integrations.loadFailed')}</p>}
      {load?.kind === 'ready' && (
        <>
          {load.value.connections.length === 0 && (
            <div className="space-y-2 text-sm text-fg-muted">
              <p>{t('integrations.noConnections')}</p>
              <p>{t('integrations.configure')}</p>
              <ul className="space-y-2">
                <li>
                  <code className="break-all">anycon integration reception &lt;id&gt; passthrough</code>
                  <p>{t('integrations.passthroughRisk')}</p>
                </li>
                <li>
                  <code className="break-all">anycon integration reception &lt;id&gt; hosted</code>
                  <p>{t('integrations.hostedSetupRisk')}</p>
                </li>
              </ul>
            </div>
          )}
          <ul className="space-y-2">
            {load.value.connections.map((connection) => {
              const plugin = load.value.plugins.find((manifest) => manifest.id === connection.plugin_id)
              const language = i18n.resolvedLanguage ?? i18n.language
              const callback = connection.callback_path
              return (
                <li key={connection.id}>
                  <Card className="space-y-2 p-3">
                    <div className="flex flex-wrap items-center gap-2">
                      <h2 className="font-medium break-all">{connection.label}</h2>
                      <Chip tone={connection.condition === 'ready' && online && !connection.outbound_paused ? 'success' : 'neutral'}>
                        {connection.outbound_paused ? t('integrations.outboundPaused') : t(`integrations.condition.${connection.condition}`)}
                      </Chip>
                      {connection.hosted_draining && <Chip tone="neutral">{t('integrations.draining')}</Chip>}
                    </div>
                    <p className="text-sm text-fg-muted">
                      {plugin?.label?.[language] ?? plugin?.label?.en ?? connection.plugin_id}
                      {' · '}
                      {t(`integrations.mode.${connection.mode}`)}
                    </p>
                    {connection.outbound_paused && <OutboundPause connection={connection} />}
                    {connection.mode === 'hosted' && <HostedStatus connection={connection} online={online} />}
                    {connection.mode === 'passthrough' && (
                      <div className="flex items-start gap-2 rounded-md border border-border bg-bg-subtle p-3" role="note">
                        <Shield className="mt-0.5 size-4 shrink-0 text-fg-muted" aria-hidden />
                        <div className="min-w-0 space-y-1">
                          <p className="text-sm font-semibold">{t('integrations.passthroughNoStorage')}</p>
                          <p className="text-sm text-fg-muted">{t('integrations.passthroughRisk')}</p>
                        </div>
                      </div>
                    )}
                    {connection.mode === 'local' && connection.capabilities.includes('receive.http') && !load.value.local_listener_ready && (
                      <p className="text-xs text-fg-muted">
                        {load.value.local_listener_configured ? t('integrations.listenerUnavailable') : t('integrations.listenerMissing')}
                      </p>
                    )}
                    {callback && online && (
                      <Button size="sm" variant="outline" icon={<Copy className="size-4" aria-hidden />} onClick={() => {
                        void copyText(callback).then(() => toast.success(t('common.copied')), () => toast.error(t('common.copyFailed')))
                      }}>{t('integrations.copyCallback')}</Button>
                    )}
                    {connection.enabled && connection.mode === 'local' && (
                      <Button size="sm" variant="outline" icon={<Pause className="size-4" aria-hidden />} disabled={!online} onClick={() => setTarget(connection)}>
                        {t('integrations.pause')}
                      </Button>
                    )}
                  </Card>
                </li>
              )
            })}
          </ul>
          {load.value.rules.length > 0 && <RulesList status={load.value} />}
          {load.value.deliveries.length > 0 && <DeliveryList status={load.value} />}
        </>
      )}
      <Dialog open={target !== null} onOpenChange={(open) => !open && !busy && setTarget(null)} title={t('integrations.pause')} description={t('integrations.pauseHint', { connection: target?.label })} closeLabel={t('common.close')}>
        <div className="flex justify-end gap-2">
          <Button variant="outline" onClick={() => setTarget(null)} disabled={busy}>{t('common.cancel')}</Button>
          <Button variant="primary" loading={busy} disabled={!online} onClick={() => void pause()}>{t('integrations.pause')}</Button>
        </div>
      </Dialog>
    </div>
  )
}

function RulesList({ status }: { status: IntegrationStatus }) {
  const { t, i18n } = useTranslation()
  const language = i18n.resolvedLanguage ?? i18n.language
  const connections = new Map(status.connections.map((connection) => [connection.id, connection]))
  const label = (id: string) => connections.get(id)?.label ?? t('integrations.formerConnection', { id: id.slice(0, 8) })

  return (
    <section>
      <SectionTitle>{t('integrations.rules')}</SectionTitle>
      <ul className="divide-y divide-border rounded-lg border border-border bg-surface">
        {status.rules.map((rule) => {
          const source = rule.source_connection_id
          const target = rule.target_connection_id
          const plugin = source ? status.plugins.find(({ id }) => id === connections.get(source)?.plugin_id) : undefined
          const event = plugin?.events?.find(({ name }) => name === rule.event)?.label
          const sourceLabel = source ? label(source) : t('integrations.nodeNotices')
          return (
            <li key={rule.id} className="flex flex-wrap items-start justify-between gap-x-4 gap-y-2 p-3 text-sm">
              <div className="min-w-0 [overflow-wrap:anywhere]">
                <p className="font-medium">{sourceLabel}</p>
                <p className="text-fg-muted" title={rule.event}>
                  {event?.[language] ?? event?.en ?? rule.event}
                  {rule.source_label && rule.source_label !== sourceLabel && ` · ${rule.source_label}`}
                </p>
              </div>
              <div className="flex min-w-0 flex-wrap items-center gap-2">
                <Chip tone="neutral">{t(`integrations.rule.${rule.action}`)}</Chip>
                {target && <span className="text-fg-muted [overflow-wrap:anywhere]">{t('integrations.ruleTarget', { connection: label(target) })}</span>}
              </div>
            </li>
          )
        })}
      </ul>
    </section>
  )
}

function DeliveryList({ status }: { status: IntegrationStatus }) {
  const { t, i18n } = useTranslation()
  const connections = new Map(status.connections.map((connection) => [connection.id, connection.label]))

  return (
    <section>
      <SectionTitle>{t('integrations.deliveries')}</SectionTitle>
      <ul className="divide-y divide-border rounded-lg border border-border bg-surface">
        {status.deliveries.map((delivery) => (
          <li key={delivery.id}>
            <Disclosure triggerClassName="px-2.5 py-1.5" contentClassName="px-3 pb-2 pl-8" className="text-sm" title={(
              <span className="flex min-w-0 flex-1 flex-wrap items-center gap-x-2 gap-y-1">
                <Chip tone={delivery.state === 'sent' ? 'success' : delivery.state === 'uncertain' || delivery.state === 'failed' ? 'warning' : 'neutral'}>
                  {t(`integrations.delivery.${delivery.state}`)}
                </Chip>
                <span className="min-w-0 font-medium text-fg [overflow-wrap:anywhere]" title={delivery.connection_id}>
                  {connections.get(delivery.connection_id) ?? t('integrations.formerConnection', { id: delivery.connection_id.slice(0, 8) })}
                </span>
                <code className="text-xs" title={delivery.id}>{delivery.id.slice(0, 8)}</code>
                <span className="text-xs sm:ml-auto">{formatDateTime(delivery.created_at_ms, i18n.language)}</span>
              </span>
            )}>
              <dl className="space-y-1 border-l border-border pl-2 text-xs text-fg-muted">
                <div><dt>{t('integrations.connectionId')}</dt><dd><code className="break-all text-fg">{delivery.connection_id}</code></dd></div>
                <div><dt>{t('integrations.deliveryId')}</dt><dd><code className="break-all text-fg">{delivery.id}</code></dd></div>
              </dl>
            </Disclosure>
          </li>
        ))}
      </ul>
    </section>
  )
}

function OutboundPause({ connection }: { connection: IntegrationConnection }) {
  const { t } = useTranslation()
  const inboundEnabled = connection.enabled && !connection.hosted_draining
    && connection.capabilities.some((capability) => capability.startsWith('receive.'))
  return (
    <div className="space-y-1 text-xs text-fg-muted" role="status">
      <p className="font-medium text-warning">{t('integrations.outboundDenied')}</p>
      {inboundEnabled && <p>{t('integrations.inboundEnabled')}</p>}
      <p>{t('integrations.restoreOutbound', { command: `anycon integration resume ${connection.id}` })}</p>
      {connection.mode !== 'local' && (
        <p>{t('integrations.disablePublicBeforeConfigure', { command: `anycon integration reception ${connection.id} local` })}</p>
      )}
      {connection.mode === 'hosted' && <p>{t('integrations.drainBeforeConfigure')}</p>}
      <p>{t('integrations.reconfigureOutbound', { command: `anycon integration configure ${connection.plugin_id} --id ${connection.id}` })}</p>
    </div>
  )
}

function HostedStatus({ connection, online }: { connection: IntegrationConnection; online: boolean }) {
  const { t, i18n } = useTranslation()
  const consent = connection.hosted
  const status = connection.hosted_status
  const now = Date.now()
  const checked = connection.hosted_status_at_ms
  const stale = !online || checked == null || now - checked > 60_000
  const expiring = !stale && status?.oldest_expiry_ms != null && status.oldest_expiry_ms - now <= 2 * 3_600_000
  const closeToLimit = (count: number, limit: number) => limit > 0 && count >= limit - Math.floor(limit / 10)
  const nearFull = !stale && status && consent
    && (closeToLimit(status.queued_events, consent.max_events) || closeToLimit(status.queued_bytes, consent.max_bytes))
  const asNumber = (n: number | null | undefined) => n ?? t('integrations.unknown')
  const asDate = (n: number | null | undefined) => n == null ? t('integrations.unknown') : formatDateTime(n, i18n.language)
  return (
    <div className="space-y-3">
      <div className="flex items-start gap-2 rounded-md border border-warning/40 bg-warning-subtle p-3" role="note" aria-label={t('integrations.hostedAccess')}>
        <TriangleAlert className="mt-0.5 size-4 shrink-0 text-warning" aria-hidden />
        <div className="min-w-0 space-y-1 text-sm [overflow-wrap:anywhere]">
          <p className="font-semibold text-warning">{t('integrations.hostedAccess')}</p>
          <p>{t('integrations.hostedRisk')}</p>
          {consent && (
            <>
              <p>{t('integrations.hostedOperator', { operator: consent.operator, origin: consent.origin })}</p>
              <p className="font-medium">{t('integrations.hostedRetention', { hours: consent.retention_ms / 3_600_000 })}</p>
              <p>{t('integrations.hostedCredentials', { names: consent.credentials.join(', ') })}</p>
            </>
          )}
        </div>
      </div>

      {connection.hosted_authorization_pending && (
        <p className="rounded-md border border-warning/40 bg-warning-subtle p-2 text-sm font-medium text-warning" role="status">
          {t('integrations.hostedAuthorizationPending')}
        </p>
      )}
      <div className="space-y-2 border-t border-border pt-3 text-xs text-fg-muted">
        <h3 className="text-sm font-medium text-fg">{t('integrations.receiverQueue')}</h3>
        {consent && <p>{t('integrations.hostedLimit', { events: consent.max_events, space: formatBytes(consent.max_bytes) })}</p>}
        {status ? (
          <>
            {stale && <p className="font-medium text-warning">{t('integrations.hostedStale')}</p>}
            {expiring && <p className="font-medium text-warning">{t('integrations.hostedExpiring')}</p>}
            {nearFull && <p className="font-medium text-warning">{t('integrations.hostedNearFull')}</p>}
            <dl className="grid grid-cols-2 gap-2">
              <div className="min-w-0 rounded-md bg-bg-subtle p-2">
                <dt>{t('integrations.metrics.queued')}</dt>
                <dd className="text-base font-semibold text-fg tabular-nums">{asNumber(status.queued_events)}</dd>
              </div>
              <div className="min-w-0 rounded-md bg-bg-subtle p-2">
                <dt>{t('integrations.metrics.bytes')}</dt>
                <dd className="text-base font-semibold text-fg tabular-nums">{status.queued_bytes == null ? t('integrations.unknown') : formatBytes(status.queued_bytes)}</dd>
              </div>
            </dl>
            <dl className="grid grid-cols-[minmax(0,1fr)_minmax(0,1fr)] gap-x-3 gap-y-1 px-0.5 [overflow-wrap:anywhere]">
              <dt>{t('integrations.metrics.expiry')}</dt><dd>{!stale && status.queued_events === 0 && status.oldest_expiry_ms == null ? t('integrations.queueEmpty') : asDate(status.oldest_expiry_ms)}</dd>
              <dt>{t('integrations.metrics.ack')}</dt><dd>{asDate(status.last_ack_ms)}</dd>
              <dt>{t('integrations.metrics.rejected')}</dt><dd>{asNumber(status.rejected_events)}</dd>
              <dt>{t('integrations.metrics.expired')}</dt><dd>{asNumber(status.expired_events)}</dd>
              <dt>{t('integrations.metrics.quarantined')}</dt><dd>{asNumber(status.quarantined_events)}</dd>
              <dt>{t('integrations.metrics.updated')}</dt><dd>{asDate(connection.hosted_status_at_ms)}</dd>
            </dl>
          </>
        ) : <p>{t('integrations.hostedUnknown')}</p>}
        {connection.stale_hosted_events > 0 && <p>{t('integrations.staleEvents', { count: connection.stale_hosted_events })}</p>}
      </div>
    </div>
  )
}
