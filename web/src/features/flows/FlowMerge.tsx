import { useTranslation } from 'react-i18next'
import { Link } from '@tanstack/react-router'
import type { Flow, FlowExec, FlowRun, FlowRunGetResult } from '@/protocol'
import { CopyButton } from '@/ui/Misc'
import { locate } from './model/outline'
import { stepLabel } from './labels'

export function ConflictFiles({ files }: { files?: string[] }) {
  const { t } = useTranslation()
  if (!files?.length) return null
  return <details className="w-full min-w-0">
    <summary className="cursor-pointer py-1">{t('flows.conflictFiles')}</summary>
    <ul className="max-h-64 overflow-auto rounded-md bg-bg-subtle p-2 font-mono text-xs text-fg" aria-label={t('flows.conflictFiles')}>
      {files.slice(0, 20).map((path, i) => <li key={i} className="whitespace-pre [unicode-bidi:plaintext]">{path}</li>)}
    </ul>
    {files.length > 20 && <p>{t('flows.moreConflicts', { n: files.length - 20 })}</p>}
  </details>
}

export function MergeResult({ exec, nodeParam, loops }: { exec: FlowExec; nodeParam: string; loops: ReadonlySet<string> }) {
  const { t } = useTranslation()
  const how = exec.merge?.how
  const result = how && ['clean', 'agent', 'human', 'dropped'].includes(how) ? t(`flows.mergeResult.${how}`)
    : how ? t('flows.parallelStatus.unknown') : t(`flows.execStatus.${['running', 'ok', 'failed', 'waiting'].includes(exec.status) ? exec.status : 'unknown'}`)
  return <li aria-current={exec.status === 'running' && exec.session_id ? 'step' : undefined} className="flex min-w-0 flex-wrap items-baseline gap-x-2 pl-2 text-fg-muted aria-current:rounded aria-current:bg-accent-subtle aria-current:text-fg">
    <b>{t('flows.merge')}</b>
    {exec.at.map(at => <span key={at.node}>{t(loops.has(at.node) ? 'flows.loopRound' : 'flows.mapItem', { number: at.index })}</span>)}
    <span>{t('flows.attempt', { number: exec.attempt })}</span>
    <span>{result}</span>
    {exec.session_id && <Link to="/n/$node/s/$session" params={{ node: nodeParam, session: exec.session_id }} className="font-medium text-accent-text hover:underline">{t('inbox.openSession')}</Link>}
    <ConflictFiles files={exec.merge?.conflicts} />
  </li>
}

export function conflictContext(run: FlowRun, detail?: Pick<FlowRunGetResult, 'flow' | 'execs'>) {
  const exec = detail?.execs.find(e => e.seq === run.pause?.seq)
  const step = detail?.flow && run.pause?.node ? locate(detail.flow, run.pause.node)?.step : undefined
  const path = exec?.lane == null ? run.worktree?.path : run.lanes?.find(l => l.no === exec.lane)?.worktree?.path
  return { exec, step, path }
}

export function MergePauseDetail({ run, detail }: { run: FlowRun; detail?: { flow: Flow; execs: FlowExec[] } }) {
  const { t } = useTranslation()
  const { exec, step, path } = conflictContext(run, detail)
  if (!exec?.merge || !step) return null
  return <div className="w-full min-w-0 space-y-2 [overflow-wrap:anywhere]">
    <p>{t(step.kind === 'map' ? 'flows.mergeConflictItem' : 'flows.mergeConflictPart', { title: stepLabel(t, detail?.flow.id, step), n: exec.merge.index })}</p>
    <ConflictFiles files={exec.merge.conflicts} />
    {path && <div className="flex min-w-0 items-center gap-2">
      <span>{t('flows.mergePath')}</span><code className="whitespace-pre-wrap [unicode-bidi:plaintext]">{path}</code>
      <CopyButton text={path} label={t('flows.copyMergePath')} />
    </div>}
    {run.pause?.detail === 'unresolved' && <p>{t('flows.mergeUnresolved')}</p>}
  </div>
}
