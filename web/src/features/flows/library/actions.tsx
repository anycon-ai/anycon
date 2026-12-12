import { useCallback, useEffect, useRef, useState } from 'react'
import { useNavigate, useRouter } from '@tanstack/react-router'
import { useTranslation } from 'react-i18next'
import { METHODS, type Flow } from '@/protocol'
import { rpc } from '@/transport/instance'
import { useNodes } from '@/stores/nodes'
import { shortNodeId, uuid } from '@/lib/ids'
import { Button } from '@/ui/Button'
import { Dialog } from '@/ui/Overlay'
import { flowName } from '../labels'
import { flowError } from '../errors'
import { clearSeed, onFlowChanged, seed } from './store'

declare module '@tanstack/react-router' {
  interface HistoryState {
    flowSeed?: string
  }
}

export function useNewFlow(fromEditor = false) {
  const navigate = useNavigate()
  const { history } = useRouter()
  const unsubscribe = useRef<(() => void) | undefined>(undefined)
  useEffect(() => () => unsubscribe.current?.(), [])
  const { t } = useTranslation()
  return useCallback((node: string, source?: Flow, drafted = false) => {
    unsubscribe.current?.()
    clearSeed(node)
    const id = uuid()
    if (source) {
      // 通过离开确认、实际跳转时才交给编辑器。历史记录只带随机标识，不带流程内容。
      const stop = history.subscribe(({ location }) => {
        stop()
        if (location.state.flowSeed !== id) return
        seed(node, {
          ...source, id, builtin: false, created_ms: undefined, updated_ms: undefined,
          name: drafted ? source.name : t('flows.copyName', { name: Array.from(flowName(t, source.id ?? '', source.name)).slice(0, 73).join('') }),
        }, drafted)
      })
      unsubscribe.current = stop
    }
    void navigate({
      to: '/flows/$node/$flow', params: { node: shortNodeId(node, useNodes.getState().order), flow: 'new' },
      ...(source && { state: { flowSeed: id } }),
      ...(fromEditor && { replace: true, ignoreBlocker: true }),
    })
  }, [navigate, history, fromEditor, t])
}

export function DeleteFlow({ node, id, name, missing, close, done }: { node: string; id: string; name: string; missing?: boolean; close: () => void; done: () => void }) {
  const { t } = useTranslation()
  const entry = useNodes(s => s.byId[node])
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')
  const online = entry?.conn === 'ready' && !entry.versionMismatch
  useEffect(() => {
    if (missing && !busy && !error) close()
  }, [missing, busy, error, close])
  async function remove() {
    if (missing || busy || !online) return
    setBusy(true)
    try {
      await rpc().request(node, METHODS.FLOW_DELETE, { id })
      onFlowChanged(node, { id, deleted: true })
      done()
    } catch (cause) {
      setError(flowError(cause, t))
      setBusy(false)
    }
  }
  return <Dialog open onOpenChange={open => !open && !busy && close()} closeLabel={t('common.close')} title={t('flows.deleteTitle', { name })} description={t('flows.deleteNote')}>
    {error && <p role="alert" className="text-danger">{error}</p>}
    {!online && <p>{t('flows.offline')}</p>}
    <div className="flex justify-end gap-2">
      <Button disabled={busy} onClick={close}>{t('common.cancel')}</Button>
      <Button variant="danger" disabled={missing || !online} loading={busy} onClick={() => void remove()}>{t('flows.delete')}</Button>
    </div>
  </Dialog>
}
