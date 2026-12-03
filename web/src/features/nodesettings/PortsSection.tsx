import { useCallback, useEffect, useState, type FormEvent } from 'react'
import { Link } from '@tanstack/react-router'
import { Plus, RefreshCw, X } from 'lucide-react'
import { useTranslation } from 'react-i18next'
import type { PreviewBlockedPort, PreviewDetection, PreviewPort, PreviewPortsParams, PreviewPortsResult, PreviewSetPortAllowedParams, PreviewSetPortAllowedResult } from '@/protocol'
import { describeAllowPortError } from '@/features/preview/errors'
import { PORTS_POLL_MS, sortPorts } from '@/features/preview/usePreviewPorts'
import { describeError } from '@/lib/errors'
import { useNodeParam } from '@/lib/nav'
import { rpc } from '@/transport/instance'
import { toast } from '@/stores/ui'
import { Button } from '@/ui/Button'
import { Input } from '@/ui/Field'
import { Card, Chip, SectionTitle, Spinner } from '@/ui/Misc'

interface PortsLoad {
  status: 'loading' | 'ready' | 'error'
  ports: PreviewPort[]
  blocked: PreviewBlockedPort[]
  detection: PreviewDetection
  error: unknown
}

/**
 * 节点设置 →「预览」里的端口一段：现在能预览哪些端口（会话启动的、会话目录里的、设置里允许的）、节点上其余在监听的端口（可以「允许」），
 * 以及按端口号手动允许。设置里允许的端口有「移除」。和会话预览视图一样每 5 秒问一次（daemon 把探测缓存 2 秒），页面在后台时不问。
 * 只在节点有 `capabilities.preview_ports_admin` 时渲染。端口名单的改动不要节点口令；节点只连 127.0.0.1 和 ::1。
 */
export function PortsSection({ nodeId, offline }: { nodeId: string; offline: boolean }) {
  const { t } = useTranslation()
  const nodeParam = useNodeParam(nodeId)
  const [state, setState] = useState<PortsLoad>({ status: 'loading', ports: [], blocked: [], detection: 'ok', error: null })
  const [tick, setTick] = useState(0)
  const [busy, setBusy] = useState<number | null>(null)
  const [text, setText] = useState('')
  const [invalid, setInvalid] = useState(false)

  useEffect(() => {
    if (offline) return
    let alive = true
    let running = false
    const poll = async (): Promise<void> => {
      if (running || document.hidden) return
      running = true
      try {
        const params: PreviewPortsParams = { include_blocked: true }
        const res = await rpc().request<PreviewPortsResult>(nodeId, 'preview.ports', params)
        if (alive) setState({ status: 'ready', ports: sortPorts(res.ports), blocked: [...(res.blocked ?? [])].sort((a, b) => a.port - b.port), detection: res.detection, error: null })
      } catch (error) {
        console.warn('anycon: could not list the node ports', error)
        if (alive) setState((s) => ({ ...s, status: 'error', error }))
      } finally {
        running = false
      }
    }
    void poll()
    const id = setInterval(() => void poll(), PORTS_POLL_MS)
    const onVisible = (): void => void poll()
    document.addEventListener('visibilitychange', onVisible)
    return () => {
      alive = false
      clearInterval(id)
      document.removeEventListener('visibilitychange', onVisible)
    }
  }, [nodeId, offline, tick])

  const refresh = useCallback(() => setTick((n) => n + 1), [])

  const setAllowed = async (port: number, allowed: boolean): Promise<boolean> => {
    setBusy(port)
    try {
      const params: PreviewSetPortAllowedParams = { port, allowed }
      await rpc().request<PreviewSetPortAllowedResult>(nodeId, 'preview.set_port_allowed', params)
      toast.success(t(allowed ? 'preview.ports.allowedToast' : 'preview.ports.removedToast', { port }))
      refresh()
      return true
    } catch (e) {
      toast.error(describeAllowPortError(e, t))
      return false
    } finally {
      setBusy(null)
    }
  }

  const addByNumber = (e: FormEvent): void => {
    e.preventDefault()
    const n = Number(text.trim())
    if (!/^\d+$/.test(text.trim()) || n < 1 || n > 65535) {
      setInvalid(true)
      return
    }
    setInvalid(false)
    void setAllowed(n, true).then((ok) => ok && setText(''))
  }

  return (
    <section className="space-y-3" data-testid="preview-ports">
      <SectionTitle
        action={
          <Button size="icon" variant="ghost" aria-label={t('git.refresh')} title={t('git.refresh')} onClick={refresh} disabled={offline} data-testid="preview-ports-refresh">
            <RefreshCw className="size-4" />
          </Button>
        }
      >
        {t('preview.ports.title')}
      </SectionTitle>
      <p className="text-sm text-fg-muted">{t('preview.ports.hint')}</p>
      {state.detection === 'unavailable' ? (
        <p className="text-sm text-warning" data-testid="preview-ports-unavailable">
          {t('preview.ports.unavailable')}
        </p>
      ) : null}
      {state.status === 'loading' && !offline ? (
        <div className="flex items-center gap-2 text-sm text-fg-subtle">
          <Spinner /> {t('git.loading')}
        </div>
      ) : null}
      {state.status === 'error' && state.ports.length === 0 && state.blocked.length === 0 ? (
        <p className="text-sm text-danger" data-testid="preview-ports-error">
          {describeError(state.error, t)}
        </p>
      ) : null}

      {state.status === 'ready' ? (
        <>
          <div>
            <h3 className="mb-1.5 text-sm font-medium">{t('preview.ports.allowedTitle')}</h3>
            {state.ports.length === 0 ? (
              <p className="text-sm text-fg-subtle" data-testid="preview-ports-allowed-empty">
                {t('preview.ports.allowedEmpty')}
              </p>
            ) : (
              <ul className="space-y-2">
                {state.ports.map((p) => (
                  <li key={p.port} data-testid="preview-port" data-port={p.port} data-source={p.source}>
                    <Card className="flex flex-wrap items-center gap-x-3 gap-y-1 p-3">
                      <span className="font-mono font-medium">{p.port}</span>
                      <Chip tone={p.source === 'config' ? 'accent' : 'neutral'}>{t(`preview.ports.source.${p.source}`)}</Chip>
                      <span className="min-w-0 flex-1 truncate text-xs text-fg-subtle">
                        {p.process ? p.process : null}
                        {p.session_id ? (
                          <>
                            {p.process ? ' · ' : ''}
                            <Link to="/n/$node/s/$session" params={{ node: nodeParam, session: p.session_id }} className="text-accent-text hover:underline">
                              {t('preview.ports.session')}
                            </Link>
                          </>
                        ) : null}
                      </span>
                      {p.source === 'config' ? (
                        <Button size="sm" variant="outline-danger" icon={<X className="size-4" />} loading={busy === p.port} disabled={offline || busy !== null} onClick={() => void setAllowed(p.port, false)} data-testid="preview-port-remove">
                          {t('preview.ports.remove')}
                        </Button>
                      ) : null}
                    </Card>
                  </li>
                ))}
              </ul>
            )}
          </div>

          <div>
            <h3 className="mb-1.5 text-sm font-medium">{t('preview.ports.blockedTitle')}</h3>
            <p className="mb-2 text-xs text-fg-subtle">{t('preview.ports.blockedHint')}</p>
            {state.blocked.length === 0 ? (
              <p className="text-sm text-fg-subtle" data-testid="preview-ports-blocked-empty">
                {t('preview.ports.blockedEmpty')}
              </p>
            ) : (
              <ul className="space-y-2">
                {state.blocked.map((p) => (
                  <li key={p.port} data-testid="preview-blocked" data-port={p.port}>
                    <Card className="flex flex-wrap items-center gap-x-3 gap-y-1 p-3">
                      <span className="font-mono font-medium">{p.port}</span>
                      <span className="min-w-0 flex-1 truncate text-xs text-fg-subtle">{p.process ?? t('preview.ports.unknownProcess')}</span>
                      <Button size="sm" variant="outline" icon={<Plus className="size-4" />} loading={busy === p.port} disabled={offline || busy !== null} onClick={() => void setAllowed(p.port, true)} data-testid="preview-blocked-allow">
                        {t('preview.ports.allow')}
                      </Button>
                    </Card>
                  </li>
                ))}
              </ul>
            )}
          </div>
        </>
      ) : null}

      <form className="space-y-1.5" onSubmit={addByNumber} noValidate>
        <label htmlFor="preview-allow-number" className="block text-[0.8125rem] font-medium">
          {t('preview.ports.addLabel')}
        </label>
        <div className="flex items-center gap-2">
          <Input id="preview-allow-number" data-testid="preview-allow-number" type="number" inputMode="numeric" min={1} max={65535} className="w-32" value={text} disabled={offline} aria-invalid={invalid ? true : undefined} onChange={(e) => (setText(e.target.value), setInvalid(false))} />
          <Button type="submit" size="sm" variant="primary" disabled={offline || busy !== null || text.trim() === ''} data-testid="preview-allow-submit">
            {t('preview.ports.allow')}
          </Button>
        </div>
        {invalid ? (
          <p className="text-xs text-danger" role="alert" data-testid="preview-allow-invalid">
            {t('preview.ports.errors.invalid.range')}
          </p>
        ) : null}
      </form>
    </section>
  )
}
