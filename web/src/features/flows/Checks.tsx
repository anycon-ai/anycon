import { useEffect, useState } from 'react'
import { Link } from '@tanstack/react-router'
import { useTranslation } from 'react-i18next'
import { METHODS, type FlowCheck, type FlowChecksResult } from '@/protocol'
import { useNodeParam } from '@/lib/nav'
import { rpc } from '@/transport/instance'
import { Button } from '@/ui/Button'

export function useChecks(node: string, enabled: boolean, project?: string) {
  const [read, setRead] = useState<{ key: string; checks?: FlowCheck[]; failed?: boolean }>()
  const [attempt, setAttempt] = useState(0)
  const key = JSON.stringify([node, project, attempt])
  useEffect(() => {
    if (!enabled) { setRead(undefined); return }
    let live = true
    void rpc().request<FlowChecksResult>(node, METHODS.FLOW_CHECKS, project ? { project } : {}).then(
      result => { if (live) setRead({ key, checks: result.checks }) },
      () => { if (live) setRead({ key, failed: true }) },
    )
    function refresh() {
      if (document.visibilityState === 'visible') setAttempt(n => n + 1)
    }
    document.addEventListener('visibilitychange', refresh)
    return () => { live = false; document.removeEventListener('visibilitychange', refresh) }
  }, [enabled, node, project, key])
  return { ...(enabled && read?.key === key ? read : undefined), retry: () => setAttempt(n => n + 1) }
}

export function command(check: FlowCheck) {
  return check.command.map(arg => /^[\w./:@=-]+$/.test(arg) ? arg : JSON.stringify(arg)).join(' ')
}

export function CommandLine({ check }: { check: FlowCheck }) {
  const { t } = useTranslation()
  const ms = check.timeout_ms
  return <span className="[overflow-wrap:anywhere]"><b>{check.name}</b> · <code>{command(check)}</code> · {ms % 60000 ? t('flows.seconds', { n: ms / 1000 }) : t('flows.minutes', { n: ms / 60000 })}</span>
}

export function CheckList({ node, online }: { node: string; online: boolean }) {
  const { t } = useTranslation()
  const [open, setOpen] = useState(false)
  const { checks, failed, retry } = useChecks(node, online && open)
  return <details onToggle={event => setOpen(event.currentTarget.open)}>
    <summary className="min-h-8 cursor-pointer py-1 pointer-coarse:min-h-11">{t('flows.checks')}</summary>
    <p className="text-fg-muted">{t('flows.checkHelp')} <code>{t('flows.checkCommand')}</code>. {t('flows.checkWarning')}</p>
    {failed && <Button onClick={retry}>{t('todos.retry')}</Button>}
    {open && online && !failed && !checks && <p role="status">{t('common.loading')}</p>}
    {[...Map.groupBy(checks ?? [], c => c.project)].map(([project, list]) => <section key={project} className="py-2">
      <h4 className="font-medium">{project}</h4>
      {list.map(c => <p key={c.name}><CommandLine check={c} /></p>)}
    </section>)}
  </details>
}

export function JudgeMissing({ node }: { node: string }) {
  const { t } = useTranslation()
  const param = useNodeParam(node)
  return <p className="text-warning">{t('flows.noJudge')}{' '}
    <Link className="text-accent-text underline" to="/n/$node/settings" params={{ node: param }} search={{ tab: 'twin' }}>{t('rules.extract.setup')}</Link>
  </p>
}
