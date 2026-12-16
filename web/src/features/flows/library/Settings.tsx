import { useEffect, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { METHODS, type FlowConfigGetResult, type FlowConfigSetParams, type NodeConfigResult } from '@/protocol'
import { rpc } from '@/transport/instance'
import { Button } from '@/ui/Button'
import { Input } from '@/ui/Field'
import { Switch } from '@/ui/Misc'
import { RpcCallError } from '@/transport/rpcClient'
import { flowError } from '../errors'
import { onConfigChanged, useLibraries } from './store'

export function Settings({ node, online }: { node: string; online: boolean }) {
  const { t } = useTranslation()
  const config = useLibraries(s => s.nodes[node]?.config)
  const [stats, setStats] = useState<FlowConfigGetResult>()
  const [limit, setLimit] = useState<number>()
  const [attempt, setAttempt] = useState(0)
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')
  const [open, setOpen] = useState(false)

  useEffect(() => {
    if (!online) return
    let live = true
    const before = useLibraries.getState().nodes[node]?.config
    void rpc().request<FlowConfigGetResult>(node, METHODS.FLOW_CONFIG_GET, {}).then(result => {
      if (!live) return
      setStats(result)
      if (before === useLibraries.getState().nodes[node]?.config) onConfigChanged(node, result.config)
      setError('')
    }, cause => { if (live) setError(flowError(cause, t)) })
    return () => { live = false }
  }, [node, online, attempt, t])

  useEffect(() => {
    if (!open || !online) return
    let live = true
    void rpc().request<NodeConfigResult>(node, METHODS.NODE_GET_CONFIG, { extended: true }).then(result => {
      const max = result.items.find(item => item.key === 'sessions.max_concurrent')?.value
      if (live && typeof max === 'number') setLimit(max - 1)
    }, () => { if (live) setLimit(undefined) })
    return () => { live = false }
  }, [open, online, node])

  async function save(params: FlowConfigSetParams) {
    if (busy || !online) return
    setBusy(true)
    setError('')
    try {
      const result = await rpc().request<FlowConfigGetResult>(node, METHODS.FLOW_CONFIG_SET, params)
      setStats(result)
      if (config === useLibraries.getState().nodes[node]?.config) onConfigChanged(node, result.config)
    } catch (cause) {
      setError(cause instanceof RpcCallError && cause.code === 'invalid' ? t('flows.badLimits') : flowError(cause, t))
    } finally { setBusy(false) }
  }

  return <>
    {config && stats ? <>
      <div className="flex flex-wrap items-center gap-3">
        <span className="mr-auto">{t('flows.today', { a: stats.today.dispatches, b: config.daily_dispatches, c: stats.active_sessions, d: config.max_sessions })}</span>
        <label className="flex min-h-control items-center gap-2">{t('flows.pauseAll')}<Switch checked={config.paused} label={t('flows.pauseAll')} disabled={!online || busy} onCheckedChange={paused => void save({ paused })} /></label>
        <Button size="sm" aria-expanded={open} onClick={() => setOpen(!open)}>{t('flows.settings')}</Button>
      </div>
      {open && <form key={JSON.stringify(config)} className="flex flex-wrap items-end gap-3 py-3" onSubmit={event => {
        event.preventDefault()
        const data = new FormData(event.currentTarget)
        void save({ daily_dispatches: Number(data.get('daily')), max_sessions: Number(data.get('slots')) })
      }}>
        <label>{t('flows.daily')}<Input name="daily" type="number" required min={1} max={1000} defaultValue={config.daily_dispatches} /></label>
        <label>{t('flows.slots')}<Input name="slots" type="number" required min={1} max={limit} defaultValue={config.max_sessions} /></label>
        <Button type="submit" loading={busy} disabled={!online}>{t('common.save')}</Button>
      </form>}
    </> : null}
    {error && <p role="alert" className="text-danger">{error} <Button disabled={!online} onClick={() => setAttempt(attempt + 1)}>{t('todos.retry')}</Button></p>}
  </>
}
