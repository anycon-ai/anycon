import { useId, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { describeError } from '@/lib/errors'
import { warnOnError } from '@/lib/log'
import { useNodes } from '@/stores/nodes'
import { toast } from '@/stores/ui'
import { DirectConnectError } from '@/transport/client'
import { getClient } from '@/transport/instance'
import { RpcCallError } from '@/transport/rpcClient'
import { Button } from '@/ui/Button'
import { Switch } from '@/ui/Misc'
import { Dialog } from '@/ui/Overlay'
import { refreshNodeInfo } from '@/features/spaces/manage'

export function DirectSettings({ nodeId }: { nodeId: string }) {
  const { t } = useTranslation()
  const entry = useNodes((s) => s.byId[nodeId])
  const [operation, setOperation] = useState<'enable' | 'disable' | null>(null)
  const [confirm, setConfirm] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const title = useId()
  const status = useId()
  const enabled = entry?.directEnabled === true
  const connected = entry?.direct === true
  const offline = entry?.conn !== 'ready'
  const busy = operation !== null
  const connecting = entry?.directStatus === 'connecting'
  const superseded = entry?.directStatus === 'superseded'
  const retrying = entry?.directStatus === 'retrying'
  const directStatus = connected ? 'direct.using' : connecting ? 'direct.connecting' : superseded ? 'direct.superseded' : 'direct.fallback'

  const enable = async (): Promise<void> => {
    setOperation('enable')
    setError(null)
    try {
      await getClient().enableDirect(nodeId)
      toast.success(t('direct.switched'))
    } catch (e) {
      if (e instanceof RpcCallError && e.code === 'busy' && e.reason === 'ports_in_use') setError(t('direct.portsInUse'))
      else if (e instanceof DirectConnectError) setError(t('direct.connectFailed'))
      else setError(describeError(e, t))
    } finally {
      setOperation(null)
    }
  }

  const disable = async (scope: 'browser' | 'node'): Promise<void> => {
    setOperation('disable')
    setError(null)
    try {
      await getClient().disableDirect(nodeId, scope)
      setConfirm(false)
      if (scope === 'node' && getClient().isReady(nodeId)) {
        refreshNodeInfo(nodeId).catch(warnOnError('refresh node.info after disabling local direct'))
      }
    } catch (e) {
      setConfirm(false)
      setError(describeError(e, t))
    } finally {
      setOperation(null)
    }
  }

  return (
    <section aria-labelledby={title} className="space-y-3 rounded-lg border border-border bg-surface p-4">
      <h2 id={title} className="font-medium">{t('direct.title')}</h2>
      <p className="text-sm text-fg-muted">{t('direct.hint')}</p>
      <div className="flex flex-wrap items-center gap-3">
        {enabled ? (
          <>
            <Switch checked label={t('direct.title')} disabled={busy} describedBy={status} onCheckedChange={() => { setError(null); setConfirm(true) }} />
            <p id={status} className="text-sm text-fg-muted">{t(directStatus)}</p>
            {!connected && !connecting && !superseded ? (
              <Button variant="outline" size="sm" loading={retrying} disabled={busy} onClick={() => getClient().retryDirect(nodeId)}>
                {t(retrying ? 'direct.retrying' : 'direct.retry')}
              </Button>
            ) : null}
          </>
        ) : (
          <>
            <Button variant="outline" size="sm" disabled={offline || busy} onClick={() => void enable()}>
              {t(operation === 'enable' ? 'direct.connecting' : 'direct.title')}
            </Button>
            {entry?.info?.direct ? <p className="text-sm text-fg-subtle">{t('direct.enabledOnNode')}</p> : null}
          </>
        )}
      </div>
      {operation === 'enable' ? <p className="text-sm text-fg-muted">{t('direct.allowLocalNetwork')}</p> : null}
      {error ? <p className="text-sm text-danger" role="alert">{error}</p> : null}
      <Dialog open={confirm} onOpenChange={(open) => { if (!busy) setConfirm(open) }} title={t('direct.closeTitle')} closeLabel={t('common.close')}>
        <div className="flex flex-wrap justify-end gap-2">
          <Button variant="outline" disabled={busy} onClick={() => setConfirm(false)}>{t('common.cancel')}</Button>
          <Button variant="outline" disabled={busy} onClick={() => void disable('browser')}>{t('direct.closeBrowser')}</Button>
          <Button variant="danger" disabled={busy || offline} onClick={() => void disable('node')}>{t('direct.closeNode')}</Button>
        </div>
      </Dialog>
    </section>
  )
}
