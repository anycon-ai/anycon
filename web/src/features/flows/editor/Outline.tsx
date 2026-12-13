import { useRef, useState, type KeyboardEvent, type ReactNode } from 'react'
import { useTranslation } from 'react-i18next'
import type { Flow, FlowIssue, FlowNode } from '@/protocol'
import { useNodes } from '@/stores/nodes'
import { useIsWide } from '@/lib/useMediaQuery'
import { Button } from '@/ui/Button'
import { Dialog, Sheet } from '@/ui/Overlay'
import { stepLabel } from '../labels'
import { issueTarget, issueText, knownIssue, knownStep } from '../model/issues'
import { insert, moveWithPosition, type Target } from '../model/move'
import { addReview, consumers, duplicate, identifier, locate, newStep, remove, renameStep, rows, type Kind, type Row, type Step } from '../model/outline'
import { StepForm } from './StepForm'
import { icons, StepMenu } from './StepMenu'
import { Branches } from './Branches'
import { summary } from './summary'
import { section } from './Fields'

export function Outline({ node, flow, change, locked, issues, warnings = [], online, fresh }: {
  node: string; flow: Flow; change: (flow: Flow) => void; locked: boolean; issues: FlowIssue[]; warnings?: FlowIssue[]; online: boolean; fresh: boolean
}) {
  const { t } = useTranslation()
  const wide = useIsWide()
  const parallel = useNodes(s => s.byId[node]?.info?.capabilities.flow_parallel === true)
  const list = rows(flow.body)
  const [position, select] = useState(0)
  const [sheet, setSheet] = useState(false)
  const [confirm, setConfirm] = useState<{ flow: Flow; names: string[]; apply: () => void }>()
  const auto = useRef(new Set(fresh ? ['agent'] : []))
  const selected = list[position]
  const panel = useRef<HTMLDivElement>(null)
  const buttons = useRef(new Map<number, HTMLButtonElement>())
  const problems = (step: Step) => issues.filter(i => issueTarget(i).row === 'step' && i.node === step.id)

  function focus(index: number, open = false) {
    select(index)
    if (open && !wide) setSheet(true)
    else requestAnimationFrame(() => buttons.current.get(index)?.focus())
  }
  function update(row: Row, step: Step) {
    const copy = structuredClone(flow)
    const target = locate(copy, row.order)!
    target.body[target.index] = step
    change(copy)
  }
  function add(target: Target, kind: Kind) {
    const step = newStep(kind, flow)
    const next = insert(flow, target, step)
    if (next === flow) return
    change(next)
    auto.current.add(step.id)
    focus(locate(next, step.id)!.order, true)
  }
  function shift(row: Row, by: -1 | 1) {
    if (locked) return
    const next = moveWithPosition(flow, row.order, by)
    if (!next) return
    change(next.flow)
    focus(next.order)
  }
  function ask(body: FlowNode[], apply: () => void) {
    setConfirm({ flow, names: consumers(flow, body).map(s => stepLabel(t, flow.id, s)), apply })
  }
  function drop(row: Row) {
    if (locked) return
    ask([row.step], () => {
      const next = remove(flow, row.order)
      change(next)
      focus(Math.max(0, Math.min(row.order, rows(next.body).length - 1)))
    })
  }
  function keyboard(event: KeyboardEvent, row: Row) {
    if (event.key === 'ArrowUp' || event.key === 'ArrowDown') {
      event.preventDefault()
      const by = event.key === 'ArrowUp' ? -1 : 1
      if (event.altKey) shift(row, by)
      else if (list[row.order + by]) focus(row.order + by)
    } else if (event.key === 'Enter') {
      event.preventDefault()
      select(row.order)
      if (!wide) setSheet(true)
      else requestAnimationFrame(() => (panel.current?.querySelector<HTMLElement>('input:enabled,textarea:enabled,select:enabled') ?? panel.current)?.focus())
    } else if (event.key === 'Delete' && !event.repeat) drop(row)
  }
  function review(row: Row) {
    const next = addReview(flow, row.order)
    if (next !== flow) { change(next); select(row.order + 1) }
  }
  function block(body: FlowNode[], depth = 0, parent?: number, branch?: number): ReactNode {
    return <ol className={depth ? 'ml-2 border-l border-border pl-2' : ''}>
      {body.map((step, i) => {
        const row = list.find(r => r.body === body && r.index === i)
        if (!row || !knownStep(step)) return <li key={i}>{t('flows.unknownStep')}</li>
        const { order, step: s } = row
        const name = stepLabel(t, flow.id, s)
        const Icon = icons[s.kind]
        const flags = problems(s)
        return <li key={i} className="py-1">
          <div className="flex items-center gap-1">
            <button ref={el => { if (el) buttons.current.set(order, el); else buttons.current.delete(order) }}
              aria-current={order === position ? 'step' : undefined}
              className="min-w-0 flex-1 space-y-1 rounded-md p-2 text-left hover:bg-bg-hover aria-current:bg-accent-subtle aria-current:font-semibold forced-colors:aria-current:outline"
              onKeyDown={e => keyboard(e, row)} onClick={() => { select(order); setSheet(!wide) }}>
              <span className="flex flex-wrap items-center gap-2"><Icon className="size-4" aria-hidden />{t(`flows.kind.${s.kind}`)} · {name}
                {!!flags.length && <span className="text-xs text-warning">{t(flags.every(i => warnings.includes(i)) ? 'flows.warning' : 'flows.needsEdit')}</span>}
              </span>
              <span className="block text-xs font-normal text-fg-muted">{summary(t, flow, s)}</span>
            </button>
            {!locked && <StepMenu parallel={parallel} name={name} row={row} count={list.length} depth={depth} add={kind => add({ after: order }, kind)}
              move={by => shift(row, by)} remove={() => drop(row)} duplicate={() => {
                change(duplicate(flow, order))
                focus(order + rows([s]).length, true)
              }} />}
          </div>
          {flags.some(i => i.code === 'ungated_map') && <div className="text-xs text-warning">{t('flows.issue.ungated_map')}
            {!locked && <Button size="sm" disabled={list.length >= 64} onClick={() => review(row)}>{t('flows.addReview')}</Button>}</div>}
          {(s.kind === 'choice' || s.kind === 'parallel') && <Branches flow={flow} step={s} locked={locked} change={step => { update(row, step); select(order) }} remove={ask} render={(children, index) => block(children, depth + 1, order, index)} />}
          {(s.kind === 'map' || s.kind === 'loop') && block(s.body, depth + 1, order)}
        </li>
      })}
      {!locked && <li><StepMenu parallel={parallel} count={list.length} depth={depth} add={kind => add({ parent, branch }, kind)} /></li>}
    </ol>
  }

  function rename(id: string) {
    if (!selected) return
    auto.current.delete(selected.step.id)
    change(renameStep(flow, position, id))
  }
  const form = selected && knownStep(selected.step) && <fieldset disabled={locked} className="min-w-0 space-y-2">
    <StepForm parallel={parallel} key={position} node={node} online={online} flow={flow} row={selected} issues={problems(selected.step)}
      change={step => update(selected, step)} review={() => review(selected)} rename={rename} generate={() => {
        const { id, title, kind } = selected.step
        if (title && auto.current.has(id)) rename(identifier(title, kind, list.filter(r => r !== selected).map(r => r.step.id)))
      }} />
    {problems(selected.step).filter(i => !i.field || !knownIssue(i)).map((i, j) => <p className="text-danger" key={j}>{issueText(t, i)}</p>)}
  </fieldset>
  return <section className="space-y-3 [overflow-wrap:anywhere]">
    <h2 className={section}>{t('flows.steps')} · {list.length} / 64</h2>
    {list.length >= 64 && <p>{t('flows.full')}</p>}
    <div className="grid items-start gap-4 md:grid-cols-2">
      <div className="min-w-0">{block(flow.body)}</div>
      {wide ? form && <div ref={panel} role="region" aria-label={t('flows.steps')} tabIndex={0} className="sticky top-2 max-h-[75dvh] min-w-0 overflow-y-auto rounded-lg border border-border bg-surface p-4">{form}</div> :
        <Sheet open={sheet && !!form} title={selected ? stepLabel(t, flow.id, selected.step) : ''} closeLabel={t('common.close')}
          onOpenChange={setSheet} onCloseAutoFocus={e => { e.preventDefault(); buttons.current.get(position)?.focus() }}>{form}</Sheet>}
    </div>
    {confirm?.flow === flow && <Dialog open onOpenChange={() => setConfirm(undefined)} title={t('flows.removeTitle')} description={t('flows.removeNote')} closeLabel={t('common.close')}>
      {!!confirm.names.length && <p>{t('flows.usedBy', { steps: confirm.names.join(', ') })}</p>}
      <div className="flex justify-end gap-2"><Button onClick={() => setConfirm(undefined)}>{t('common.cancel')}</Button>
        <Button variant="danger" onClick={() => { confirm.apply(); setConfirm(undefined) }}>{t('flows.delete')}</Button></div>
    </Dialog>}
  </section>
}
