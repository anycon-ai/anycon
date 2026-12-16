import { useEffect, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { METHODS, type Flow, type FlowDraftResult } from '@/protocol'
import { rpc } from '@/transport/instance'
import { RpcCallError } from '@/transport/rpcClient'
import { useNodes } from '@/stores/nodes'
import { Dialog } from '@/ui/Overlay'
import { Button } from '@/ui/Button'
import { Textarea } from '@/ui/Field'
import { extractRejectedText } from '@/features/rules/extract'
import { JudgeMissing } from '../Checks'
import { flowError, judgeError } from '../errors'
import { Select, SelectOption } from '@/ui/Select'

export function DraftDialog({ node, close, accept }: { node: string; close: () => void; accept: (flow: Flow) => void }) {
  const { t } = useTranslation()
  const entry = useNodes(s => s.byId[node])
  const [text, setText] = useState('')
  const [project, setProject] = useState('')
  const [waiting, setWaiting] = useState(false)
  const [missing, setMissing] = useState(false)
  const [error, setError] = useState('')
  const live = useRef(true)
  useEffect(() => { live.current = true; return () => { live.current = false } }, [])
  const description = text.trim()
  const length = Array.from(description).length
  const online = entry?.conn === 'ready' && !entry.versionMismatch
  const disabled = !online || !entry.info?.judge?.flow || length < 1 || length > 2000
  function dismiss() {
    live.current = false
    close()
  }
  async function draft() {
    if (disabled || waiting) return
    setWaiting(true)
    setError('')
    setMissing(false)
    try {
      const judge = entry?.info?.judge
      const timeout = judge?.backends.find(backend => backend.name === judge.flow)?.timeout_ms
      const wait = timeout != null && Number.isFinite(timeout) && timeout > 0 ? 2 * timeout + 60_000 : 16 * 60_000
      const result = await rpc().request<FlowDraftResult>(node, METHODS.FLOW_DRAFT, { description, ...(project && { project }) }, wait)
      if (!live.current) return
      if (result.flow) {
        accept({ ...result.flow, errors: result.errors, warnings: result.warnings, bounds: result.bounds ?? undefined })
        dismiss()
      } else setError(judgeError(result.error?.code, t, result.error?.status))
    } catch (cause) {
      if (!live.current) return
      if (cause instanceof RpcCallError && cause.reason === 'not_configured') setMissing(true)
      else if (cause instanceof RpcCallError && cause.reason === 'busy') setError(t('flows.judgeBusy'))
      else if (cause instanceof RpcCallError && cause.reason === 'budget') setError(extractRejectedText(cause, t))
      else setError(flowError(cause, t))
    } finally { if (live.current) setWaiting(false) }
  }
  return <Dialog open title={t('flows.draftTitle')} description={t('flows.draftLead')} closeLabel={t('common.close')} onOpenChange={open => !open && dismiss()}>
    <div className="space-y-3 text-sm">
      {(!entry?.info?.judge?.flow || missing) && <JudgeMissing node={node} />}
      <label className="block">{t('flows.describe')}
        <Textarea rows={5} value={text} readOnly={waiting} placeholder={t('flows.example')} onChange={event => setText(event.target.value)} />
      </label>
      <p className={length > 2000 ? 'text-danger' : 'text-fg-muted'}>{length} / 2000</p>
      <label className="block">{t('todos.project')}
        <Select value={project} disabled={waiting} onValueChange={setProject}>
          <SelectOption value="">—</SelectOption>
          {entry?.projects.filter(p => !p.missing).map(p => <SelectOption key={p.name} value={p.name}>{p.name}</SelectOption>)}
        </Select>
      </label>
      <p className="text-fg-muted">{t('flows.projectHint')}</p>
      {!online && <p>{t('flows.offline')}</p>}
      {/* 描述交给谁、算几次调用：隐私和计费的事实，放在操作上面当小字。 */}
      <p className="text-xs text-fg-muted">{t('flows.draftHelp')}</p>
      {error && <p role="alert" className="text-danger">{error}</p>}
      <div className="flex items-center justify-end gap-2">
        <Button onClick={dismiss}>{t(waiting ? 'flows.stopWaiting' : 'common.cancel')}</Button>
        <Button variant="primary" loading={waiting} disabled={disabled} onClick={() => void draft()}>{t(waiting ? 'flows.drafting' : 'flows.draft')}</Button>
      </div>
    </div>
  </Dialog>
}
