import { useMemo } from 'react'
import { Link } from '@tanstack/react-router'
import { useTranslation } from 'react-i18next'
import type { Flow, FlowExec, FlowNode, FlowPause } from '@/protocol'
import { JudgeMissing } from './Checks'
import { judgeError } from './errors'
import { knownStep } from './model/issues'
import { locate, rows } from './model/outline'
import { sentence } from './model/sentence'
import { roleLabel, stepLabel } from './labels'

export function PauseDetail({ node, flow, pause }: { node: string; flow?: Flow; pause: FlowPause }) {
  const { t } = useTranslation()
  const step = flow && pause.node && locate(flow, pause.node)?.step
  if (pause.reason === 'judge') {
    if (pause.detail === 'not_configured') return <JudgeMissing node={node} />
    if (pause.detail === 'budget') return <p>{t('flows.judgeBudget')}</p>
  }
  if (pause.reason === 'check') {
    if (pause.detail === 'spawn') return <p>{t('flows.spawn')}</p>
    if (pause.detail === 'undefined') return <p>
      {step && step.kind === 'check' ? t('flows.missingChecks', { names: step.name }) : t('flows.undefined')}{' '}
      {t('flows.checkHelp')} <code>{t('flows.checkCommand')}</code>
    </p>
  }
  return null
}

function Result({ step, exec }: { step: FlowNode; exec: FlowExec }) {
  const { t } = useTranslation()
  const data = exec.outputs
  switch (step.kind) {
    case 'agent':
      return exec.report || data ? <details className="w-full">
        <summary className="cursor-pointer py-1">{t('flows.report')}</summary>
        <div className="whitespace-pre-wrap text-fg [overflow-wrap:anywhere]">{exec.report?.text}{exec.report?.truncated && '…'}</div>
        {Object.entries(data ?? {}).map(([key, value]) => <p className="whitespace-pre-wrap [overflow-wrap:anywhere]" key={key}><b>{key}</b> · {typeof value === 'string' ? value : JSON.stringify(value)}</p>)}
      </details> : null
    case 'check':
      if (exec.error?.code === 'spawn') return <span>{t('flows.spawn')}</span>
      return <>
        {data && <b>{t(data.result === 'pass' ? 'flows.pass' : data.result === 'fail' ? 'flows.fail' : 'flows.unknownStatus')}</b>}
        {typeof data?.output === 'string' && <details className="w-full min-w-0">
          <summary className="cursor-pointer py-1">{t('flows.output')}</summary>
          <pre role="region" aria-label={t('flows.output')} tabIndex={0} className="scroll-thin max-h-64 overflow-auto rounded-md bg-bg-subtle p-2 font-mono text-xs text-fg focus-visible:-outline-offset-2">{data.output}</pre>
        </details>}
      </>
    case 'judge':
      return exec.error ? <span>{judgeError(exec.error.code, t)}</span> : <>
        {typeof data?.value === 'string' && <b>{data.value}</b>}
        {typeof data?.reason === 'string' && <span className="whitespace-pre-wrap">{data.reason}</span>}
      </>
    case 'gate':
      if (step.form !== 'question' || !data) return null
      return <div className="w-full whitespace-pre-wrap">
        <p>{step.note}</p>
        {typeof data.choice === 'string' && <b>{step.options?.find(o => o.value === data.choice)?.label || data.choice}</b>}
        {typeof data.answer === 'string' && <p>{data.answer}</p>}
      </div>
    case 'choice':
      if (exec.branch === 0) return <span>{t(!step.otherwise?.length ? 'flows.skipped' : 'flows.otherwise')}</span>
      return exec.branch ? <span>{t('flows.chosenNumber', { n: exec.branch })}</span> : null
    default: return null
  }
}

export function RunOutline({ flow, execs, nodeParam }: { flow: Flow; execs: FlowExec[]; nodeParam: string }) {
  const { t } = useTranslation()
  const loops = useMemo(() => new Set(rows(flow.body).filter(r => r.step.kind === 'loop').map(r => r.step.id)), [flow.body])
  const { byNode, positions } = useMemo(() => {
    const positions = new Map<string, number>()
    for (const exec of execs) for (const at of exec.at) positions.set(at.node, at.index)
    return { byNode: Map.groupBy(execs, exec => exec.node), positions }
  }, [execs])

  function render(body: FlowNode[], root = false): React.ReactNode {
    return <ol aria-label={root ? t('flows.outline') : undefined} className="min-w-0 space-y-1 border-l border-border pl-3 [overflow-wrap:anywhere]" role="list">
      {body.map((step, i) => {
        const title = knownStep(step) ? stepLabel(t, flow.id, step) : t('flows.unknownStep')
        const id = 'id' in step && typeof step.id === 'string' ? step.id : ''
        const entries = byNode.get(id)
        const position = positions.get(id)
        if (step.kind === 'loop' || step.kind === 'map') return <li key={i}>
          <p className="font-medium">{title} <span className="font-normal text-fg-muted">{t(`flows.block.${step.kind}`, { count: step.max })}</span>
            {step.kind === 'loop' && position !== undefined && <span> {t('flows.loopRound', { number: position })}</span>}
          </p>
          {render(step.body)}
        </li>
        const branch = entries?.at(-1)?.branch
        return <li key={i}>
          <p className="flex flex-wrap gap-x-2 font-medium">
            <span>{title}</span>
            {step.kind === 'agent' && <span>{roleLabel(t, flow.id, step.role, flow.roles[step.role]?.label)}</span>}
            {step.kind === 'gate' && knownStep(step) && <span>{t(`flows.gate.${step.form}`)}</span>}
            {step.kind === 'check' && <code>{step.name}</code>}
            {step.kind === 'judge' && <span>{t('flows.kind.judge')}</span>}
            {!entries?.length && <span className="font-normal text-fg-muted">{t('flows.notStarted')}</span>}
          </p>
          {entries && <ul className="space-y-1 pb-1 pl-2 text-fg-muted">
            {entries.map(exec => {
              const status = ['running', 'ok', 'failed', 'waiting'].includes(exec.status) ? exec.status : 'unknown'
              return <li key={exec.seq} className="flex min-w-0 flex-wrap items-baseline gap-x-2">
                {exec.at.map(at => <span key={at.node}>{t(loops.has(at.node) ? 'flows.loopRound' : 'flows.mapItem', { number: at.index })}</span>)}
                <span>{t('flows.attempt', { number: exec.attempt })}</span>
                <span className={status === 'failed' ? 'text-danger' : undefined}>{t(`flows.execStatus.${status}`)}</span>
                {exec.session_id && <Link to="/n/$node/s/$session" params={{ node: nodeParam, session: exec.session_id }} className="font-medium text-accent-text hover:underline">{t('inbox.openSession')}</Link>}
                <Result step={step} exec={exec} />
              </li>
            })}
          </ul>}
          {step.kind === 'choice' && [...step.branches, ...(step.otherwise?.length ? [null] : [])].map((b, j) => {
            const chosen = branch === (b ? j + 1 : 0)
            return <div key={j} className="pl-2">
              <p className={chosen ? 'font-medium' : entries?.length ? 'text-fg-muted' : undefined}>
                {b ? b.title || t('flows.if', { condition: sentence(t, flow, b.when) }) : t('flows.otherwise')}
                {chosen && <strong className="ml-2 text-accent-text">{t('flows.chosen')}</strong>}
              </p>
              {render((b ? b.body : step.otherwise) ?? [])}
            </div>
          })}
        </li>
      })}
    </ol>
  }
  return render(flow.body, true)
}
