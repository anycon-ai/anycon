/**
 * 镜像设备范围对话框里的「远程检查」（docs/spec/web.md § 16.2，docs/spec/daemon.md § 30.22）。只读地显示开关、
 * 范围和用量；这里只能关掉和收回，打开和放宽要在节点的机器上做，所以给命令、不给控件。
 */
import { useState } from 'react'
import { useTranslation } from 'react-i18next'
import { METHODS, type MirrorScope, type MirrorScopeGetResult, type MirrorScopeSetParams, type NodeSetConfigParams } from '@/protocol'
import { CopyCommand } from '@/components/CopyCommand'
import { refreshNodeInfo } from '@/features/spaces/manage'
import { describeError } from '@/lib/errors'
import { cleanHintText } from '@/lib/hint'
import { warnOnError } from '@/lib/log'
import { useNodes } from '@/stores/nodes'
import { rpc } from '@/transport/instance'
import { RpcCallError } from '@/transport/rpcClient'
import { Button } from '@/ui/Button'

export function RemoteChecks({ nodeId, requester, data, disabled, onScope }: {
  nodeId: string
  requester: string
  data: MirrorScopeGetResult
  disabled: boolean
  onScope: (scope: MirrorScope) => void
}) {
  const { t } = useTranslation()
  const on = useNodes((s) => s.byId[nodeId]?.info?.mirror_checks === true)
  const [busy, setBusy] = useState<'off' | 'revoke' | null>(null)
  const [error, setError] = useState('')
  const scope = data.scope
  const allowed = scope.checks ?? []

  const run = async (action: 'off' | 'revoke'): Promise<void> => {
    setError('')
    setBusy(action)
    try {
      if (action === 'off') {
        const params: NodeSetConfigParams = { changes: [{ key: 'mirror.checks', value: false }] }
        await rpc().request(nodeId, METHODS.NODE_SET_CONFIG, params)
        await refreshNodeInfo(nodeId).catch(warnOnError('refresh node.info after turning remote checks off'))
      } else {
        const params: MirrorScopeSetParams = { requester, checks: [] }
        onScope(await rpc().request<MirrorScope>(nodeId, METHODS.MIRROR_SCOPE_SET, params))
      }
    } catch (e) {
      setError(e instanceof RpcCallError && e.reason === 'local_only' ? t('mirror.scope.checks.localOnly') : describeError(e, t))
    } finally {
      setBusy(null)
    }
  }

  return (
    <section className="space-y-2 border-t border-border pt-3 text-sm" data-testid="mirror-remote-checks">
      <h3 className="font-medium">{t('mirror.scope.checks.title')}</h3>
      <p className="text-fg-muted">{t('mirror.scope.checks.help')}</p>
      <p role="status">{t(on ? 'mirror.scope.checks.on' : 'mirror.scope.checks.off')}</p>
      {allowed.length ? (
        <ul className="space-y-1">
          {allowed.map((entry) => (
            <li key={entry.project} className="[overflow-wrap:anywhere]">
              <span className="font-medium">{cleanHintText(entry.project, 80)}</span> · <code>{entry.names.map((name) => cleanHintText(name)).join(', ')}</code>
            </li>
          ))}
        </ul>
      ) : <p>{t('mirror.scope.checks.none')}</p>}
      <p className="text-fg-muted">
        {t('mirror.scope.checks.used', { used: data.used_checks ?? 0, limit: scope.daily_checks ?? 20 })} · {t('mirror.scope.checks.concurrent', { max: scope.max_checks ?? 1 })}
      </p>
      <div className="space-y-1">
        <p className="text-fg-muted">{t('mirror.scope.checks.machineOnly')}</p>
        {!on ? <CopyCommand command="anycon config set mirror.checks true" /> : null}
        <CopyCommand command={`anycon mirror set-scope --requester ${requester} --check <project>:<name>`} />
        <p className="text-xs text-fg-subtle">{t('mirror.scope.checks.replaces')}</p>
      </div>
      {on || allowed.length ? (
        <div className="flex flex-wrap gap-2">
          {on ? <Button size="sm" variant="outline-danger" loading={busy === 'off'} disabled={disabled || busy !== null} onClick={() => void run('off')}>{t('mirror.scope.checks.turnOff')}</Button> : null}
          {allowed.length ? <Button size="sm" variant="outline-danger" loading={busy === 'revoke'} disabled={disabled || busy !== null} onClick={() => void run('revoke')}>{t('mirror.scope.checks.revoke')}</Button> : null}
        </div>
      ) : null}
      {on ? <p className="text-xs text-fg-subtle">{t('mirror.scope.checks.turnOffHint')}</p> : null}
      {error ? <p role="alert" className="text-danger">{error}</p> : null}
    </section>
  )
}
