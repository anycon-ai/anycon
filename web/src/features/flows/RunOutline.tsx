import { useMemo } from 'react'
import { Link } from '@tanstack/react-router'
import { useTranslation } from 'react-i18next'
import type { Flow, FlowExec, FlowNode, FlowPause, FlowRun, FlowAt, MirrorLink } from '@/protocol'
import { CopyCommand } from '@/components/CopyCommand'
import { cleanHintText } from '@/lib/hint'
import { JudgeMissing } from './Checks'
import { judgeError } from './errors'
import { knownStep } from './model/issues'
import { locate, rows } from './model/outline'
import { MergeResult } from './FlowMerge'
import { partStatus, samePosition } from './model/parallel'
import { sentence } from './model/sentence'
import { roleLabel, stepLabel } from './labels'
import { checkNodeName, shellArg } from './remoteChecks'

export function PauseDetail({ node, flow, pause, run, links = [] }: { node: string; flow?: Flow; pause: FlowPause; run?: FlowRun; links?: readonly MirrorLink[] }) {
  const { t } = useTranslation()
  const step = flow && pause.node && locate(flow, pause.node)?.step
  if (pause.reason === 'judge') {
    if (pause.detail === 'not_configured') return <JudgeMissing node={node} />
    if (pause.detail === 'budget') return <p>{t('flows.judgeBudget')}</p>
  }
  if (pause.reason === 'check') {
    const target = pause.node ? run?.checks?.[pause.node] : undefined
    if (target) {
      const name = step && step.kind === 'check' ? step.name : '<name>'
      return <RemoteCheckDetail detail={pause.detail} name={name} project={target.project} node={target.node} links={links} />
    }
    if (pause.detail === 'spawn') return <p>{t('flows.spawn')}</p>
    if (pause.detail === 'undefined') return <p>
      {step && step.kind === 'check' ? t('flows.missingChecks', { names: step.name }) : t('flows.undefined')}{' '}
      {t('flows.checkHelp')} <code>{t('flows.checkCommand')}</code>
    </p>
  }
  return null
}

/** 放在别的节点上的 `check` 因为那边的设置停下了：说清楚要在哪台节点上做什么（docs/spec/daemon.md § 30.22）。 */
function RemoteCheckDetail({ detail, name: check, project, node, links }: {
  detail?: string | null
  name: string
  project: string
  node: string
  links: readonly MirrorLink[]
}) {
  const { t } = useTranslation()
  const values = { name: checkNodeName(links, node), check, project: cleanHintText(project, 80) }
  const quoted = shellArg(project, '<project>')
  switch (detail) {
    case 'checks_off': return <div className="space-y-1">
      <p>{t('flows.remoteCheck.checksOff', values)}</p>
      <CopyCommand command="anycon config set mirror.checks true" />
    </div>
    case 'out_of_scope': {
      const device = links.find(link => link.node_id === node)?.device_id
      return <div className="space-y-1">
        <p>{t('flows.remoteCheck.outOfScope', values)}</p>
        <CopyCommand command={`anycon mirror set-scope --requester ${device ? shellArg(device, '<device>') : '<device>'} --check ${shellArg(`${project}:${check}`, '<project>:<name>')}`} />
        <p className="text-fg-muted">{t('flows.remoteCheck.replaces')}</p>
      </div>
    }
    case 'no_project': return <p>{t('flows.remoteCheck.noProject', values)}</p>
    case 'undefined': return <div className="space-y-1">
      <p>{t('flows.remoteCheck.undefined', values)}</p>
      <CopyCommand command={`anycon flow check set ${quoted} ${check} -- <command>`} />
    </div>
    case 'base_missing': return <p>{t('flows.remoteCheck.baseMissing', values)}</p>
    case 'bad_bundle': return <p>{t('flows.remoteCheck.badBundle', values)}</p>
    case 'spawn': return <div className="space-y-1">
      <p>{t('flows.remoteCheck.spawn', values)}</p>
      <CopyCommand command={`anycon flow check ls --project ${quoted}`} />
    </div>
    default: return null
  }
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

export function RunOutline({ flow, execs, nodeParam, run, links = [] }: { flow: Flow; execs: FlowExec[]; nodeParam: string; run?: FlowRun; links?: readonly MirrorLink[] }) {
  const { t } = useTranslation()
  const loops = useMemo(() => new Set(rows(flow.body).filter(r => r.step.kind === 'loop').map(r => r.step.id)), [flow.body])

  function parallelParts(step: Extract<FlowNode, { kind: 'parallel' | 'map' }>, scoped: FlowExec[], context: FlowAt[]): React.ReactNode {
    const matches = (at: FlowAt[]) => context.every(c => at.some(a => a.node === c.node && a.index === c.index))
    const active = run?.lanes?.filter(l => l.node === step.id && matches(l.at)) ?? []
    const ids = new Set(rows(step.kind === 'parallel' ? step.branches.flatMap(b => b.body) : step.body).map(r => r.step.id))
    const related = scoped.filter(e => e.node === step.id || ids.has(e.node))
    // 循环里的构件每一轮都有自己的分支；标题状态取当前（或最后一次）位置。
    const owners = new Set(locate(flow, step.id)?.parents.filter(p => p.row.step.kind === 'loop' || p.row.step.kind === 'map').map(p => p.row.step.id))
    const ownerIds = [...owners]
    const latest = active.at(-1)?.at ?? scoped.findLast(e => ownerIds.every(id => e.at.some(a => a.node === id)))?.at ?? context
    const instance = latest.filter(a => owners.has(a.node))
    // 每个位置保留自己的条数，条目状态取包含它的最近一个位置。
    const positions = new Map<string, FlowAt[]>()
    for (const at of [...scoped.map(e => e.at), ...active.map(l => l.at)]) {
      const parent = at.slice(0, owners.size)
      if (parent.length === owners.size && parent.every((a, i) => a.node === ownerIds[i])) positions.set(JSON.stringify(parent), parent)
    }
    if (!positions.size) positions.set(JSON.stringify(instance), instance)
    const instances = step.kind === 'map' ? [...positions.values()].map(at => {
      const source = execs.findLast(e => e.node === step.over.step && e.status === 'ok' && samePosition(e.at, at.slice(0, e.at.length)) && Array.isArray(e.outputs?.[step.over.field]))?.outputs?.[step.over.field]
      const within = (position: FlowAt[]) => samePosition(position.slice(0, at.length), at)
      const count = Math.min(step.max, Math.max(Array.isArray(source) ? source.length : 0, ...active.filter(l => within(l.at)).map(l => l.index), ...related.filter(e => within(e.at)).flatMap(e => e.at.filter(a => a.node === step.id).map(a => a.index))))
      const reached = active.some(l => within(l.at)) || related.some(e => within(e.at))
      return { at, count, reached }
    }) : []
    const reached = instances.filter(p => p.reached)
    const shown = reached.length ? reached : instances
    const count = step.kind === 'parallel' ? step.branches.length : Math.max(0, ...shown.map(p => p.count))
    if (!count && step.kind === 'map') return render(step.body, false, context)
    return <div className="space-y-2 pl-2">
      {Array.from({ length: count }, (_, i) => {
        const index = i + 1
        const body = step.kind === 'parallel' ? step.branches[i]!.body : step.body
        const bodyIds = new Set(rows(body).map(r => r.step.id))
        const parent = shown.findLast(p => p.count >= index)?.at ?? instance
        const at = step.kind === 'map' ? [...parent, { node: step.id, index }] : instance
        const lane = active.find(l => l.index === index && samePosition(l.at, at))
        const merges = scoped.filter(e => e.node === step.id && e.merge?.index === index && samePosition(e.at, at))
        const history = scoped.filter(e => e.node === step.id && e.merge?.index === index)
        const started = scoped.filter(e => bodyIds.has(e.node) && at.every(a => e.at.some(b => a.node === b.node && a.index === b.index)))
        const status = partStatus(lane, merges, started, run)
        const name = step.kind === 'map' ? t('flows.mapItem', { number: index }) : step.branches[i]?.title ? t('flows.parallelPartTitle', { title: step.branches[i]!.title }) : t('flows.parallelPart', { n: index })
        return <div key={index}>
          <p className="flex flex-wrap gap-x-2 font-medium"><span>{name}</span><span className="font-normal text-fg-muted">{t(status === 'notStarted' ? 'flows.notStarted' : `flows.parallelStatus.${status}`)}</span></p>
          {render(body, false, step.kind === 'map' ? [...context, { node: step.id, index }] : context)}
          {!!history.length && <ul>{history.map(e => <MergeResult loops={loops} key={e.seq} exec={e} nodeParam={nodeParam} />)}</ul>}
        </div>
      })}
    </div>
  }

  function render(body: FlowNode[], root = false, context: FlowAt[] = []): React.ReactNode {
    const scoped = execs.filter(e => context.every(a => e.at.some(b => a.node === b.node && a.index === b.index)))
    const byNode = Map.groupBy(scoped, exec => exec.node)
    const positions = new Map<string, number>()
    for (const exec of scoped) for (const at of exec.at) positions.set(at.node, at.index)
    return <ol aria-label={root ? t('flows.outline') : undefined} className="min-w-0 space-y-1 border-l border-border pl-3 [overflow-wrap:anywhere]" role="list">
      {body.map((step, i) => {
        const title = knownStep(step) ? stepLabel(t, flow.id, step) : t('flows.unknownStep')
        const id = 'id' in step && typeof step.id === 'string' ? step.id : ''
        const entries = byNode.get(id)
        const position = positions.get(id)
        if (step.kind === 'parallel') return <li key={i}>
          <p className="font-medium">{title} <span className="font-normal text-fg-muted">{t('flows.parallelSummary', { n: step.branches.length })}</span></p>
          {parallelParts(step, scoped, context)}
        </li>
        if (step.kind === 'loop' || step.kind === 'map') return <li key={i}>
          <p className="font-medium">{title} <span className="font-normal text-fg-muted">{t(`flows.block.${step.kind}`, { count: step.max })}</span>
            {step.kind === 'loop' && position !== undefined && <span> {t('flows.loopRound', { number: position })}</span>}
          </p>
          {step.kind === 'map' && (step.parallel ?? 1) > 1 ? parallelParts(step, scoped, context) : render(step.body, false, context)}
        </li>
        const branch = entries?.at(-1)?.branch
        const remote = step.kind === 'check' ? run?.checks?.[id]?.node ?? entries?.at(-1)?.remote_node : undefined
        return <li key={i}>
          <p className={'flex flex-wrap gap-x-2 font-medium' + (entries?.some(e => e.status === 'running') ? ' rounded bg-accent-subtle px-1 text-accent-text' : '')}>
            <span>{title}</span>
            {step.kind === 'agent' && <span>{roleLabel(t, flow.id, step.role, flow.roles[step.role]?.label)}</span>}
            {step.kind === 'gate' && knownStep(step) && <span>{t(`flows.gate.${step.form}`)}</span>}
            {step.kind === 'check' && <code>{step.name}</code>}
            {remote && <span>{t('flows.onNode', { name: checkNodeName(links, remote) })}</span>}
            {step.kind === 'judge' && <span>{t('flows.kind.judge')}</span>}
            {!entries?.length && <span className="font-normal text-fg-muted">{t('flows.notStarted')}</span>}
          </p>
          {entries && <ul className="space-y-1 pb-1 pl-2 text-fg-muted">
            {entries.map(exec => {
              const status = ['running', 'ok', 'failed', 'waiting'].includes(exec.status) ? exec.status : 'unknown'
              return <li key={exec.seq} aria-current={status === 'running' ? 'step' : undefined} className="flex min-w-0 flex-wrap items-baseline gap-x-2 aria-current:rounded aria-current:bg-accent-subtle aria-current:text-fg">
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
              {render((b ? b.body : step.otherwise) ?? [], false, context)}
            </div>
          })}
        </li>
      })}
    </ol>
  }
  return render(flow.body, true)
}
