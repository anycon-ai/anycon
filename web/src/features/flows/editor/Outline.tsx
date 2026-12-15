import { useId, useRef, useState, type KeyboardEvent, type ReactNode } from 'react'
import { useTranslation } from 'react-i18next'
import { ChevronDown } from 'lucide-react'
import type { Flow, FlowIssue, FlowNode } from '@/protocol'
import { useNodes } from '@/stores/nodes'
import { Button } from '@/ui/Button'
import { Chip } from '@/ui/Misc'
import { cn } from '@/ui/cn'
import { Dialog } from '@/ui/Overlay'
import { issueTarget, issueText, knownIssue, knownStep } from '../model/issues'
import { insert, moveWithPosition, type Target } from '../model/move'
import { addReview, consumers, duplicate, identifier, locate, newStep, remove, renameStep, rows, type Construct, type Kind, type Row, type Step } from '../model/outline'
import { BlockForm, BlockHead, StepForm } from './StepForm'
import { AddStep, icons, StepMenu } from './StepMenu'
import { Branches } from './Branches'
import { roleName, stepName, summary } from './summary'
import { annotate, section, type Problem } from './Fields'

const constructs = ['loop', 'map', 'choice', 'parallel']
const isConstruct = (step: Step): step is Construct => constructs.includes(step.kind)
/** 块里面的底色按嵌套深浅交替，最外层是页面的 `bg-subtle`；4 层都分得清。 */
const shade = (depth: number) => depth % 2 ? 'bg-bg' : 'bg-bg-subtle'
/** 展开的那一张：强调色描边。强制颜色模式下边框都是同一个系统色、阴影被去掉，改画一圈高亮色的轮廓。 */
const expandedRing = 'border-solid border-accent ring-1 ring-accent forced-colors:outline-2 forced-colors:outline-offset-1 forced-colors:outline-[Highlight] forced-colors:[outline-style:solid]'
const firstField = 'input:enabled,textarea:enabled,select:enabled'

/** 一步的状态标记：「需要修改」「待填写 · 缺什么」「提醒」，都带文字。 */
function Status({ flags }: { flags: Problem[] }) {
  const { t } = useTranslation()
  const errors = flags.filter(f => !f.warning)
  const todo = [...new Set(errors.filter(f => f.missing).map(f => t(`flows.missing.${f.missing}`)))]
  return <>
    {errors.some(f => !f.missing) && <Chip tone="danger">{t('flows.needsEdit')}</Chip>}
    {!!todo.length && <Chip tone="warning">{t('flows.incompleteWhat', { what: todo.join(t('flows.listSep')) })}</Chip>}
    {!errors.length && !!flags.length && <Chip tone="info">{t('flows.warning')}</Chip>}
  </>
}

export function Outline({ node, flow, change, locked, issues, warnings = [], online, fresh }: {
  node: string; flow: Flow; change: (flow: Flow) => void; locked: boolean; issues: FlowIssue[]; warnings?: FlowIssue[]; online: boolean; fresh: boolean
}) {
  const { t } = useTranslation()
  const base = useId()
  const parallel = useNodes(s => s.byId[node]?.info?.capabilities.flow_parallel === true)
  const list = rows(flow.body)
  // 同时只展开一处：一步或一个块（`"3"`），或者分支的一支（`"3/1"`）。按大纲里的先后记，增删移动时跟着改。
  const [open, setOpen] = useState<string | undefined>(() => fresh && list.length ? '0' : undefined)
  const [confirm, setConfirm] = useState<{ flow: Flow; names: string[]; apply: () => void }>()
  const auto = useRef(new Set(fresh ? ['agent'] : []))
  const buttons = useRef(new Map<number, HTMLButtonElement>())
  const annotated = annotate(flow, issues, warnings)
  const problems = (step: Step) => annotated.filter(i => issueTarget(i).row === 'step' && i.node === step.id)
  const panel = (key: string) => base + '-panel-' + key.replace('/', '-')

  function focus(index: number) {
    requestAnimationFrame(() => buttons.current.get(index)?.focus())
  }
  function enter(key: string) {
    setOpen(key)
    requestAnimationFrame(() => {
      const element = document.getElementById(panel(key))
      ;(element?.querySelector<HTMLElement>(firstField) ?? element)?.focus()
    })
  }
  function collapse(order: number) {
    setOpen(undefined)
    focus(order)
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
    const order = locate(next, step.id)!.order
    // 新的分支先要写条件，直接打开第一支；别的打开它自己的表单。
    setOpen(kind === 'choice' ? order + '/0' : String(order))
    focus(order)
  }
  function shift(row: Row, by: -1 | 1) {
    if (locked) return
    const next = moveWithPosition(flow, row.order, by)
    if (!next) return
    change(next.flow)
    if (open === String(row.order)) setOpen(String(next.order))
    else if (open) setOpen(undefined)
    focus(next.order)
  }
  function ask(body: FlowNode[], apply: () => void) {
    setConfirm({ flow, names: consumers(flow, body).map(s => stepName(t, flow, s)), apply })
  }
  function drop(row: Row) {
    if (locked) return
    ask([row.step], () => {
      const next = remove(flow, row.order)
      change(next)
      setOpen(undefined)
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
      enter(String(row.order))
    } else if (event.key === 'Delete' && !event.repeat) drop(row)
  }
  function escape(event: KeyboardEvent, order: number) {
    if (event.key !== 'Escape' || event.defaultPrevented || event.nativeEvent.isComposing) return
    event.preventDefault()
    collapse(order)
  }
  function review(row: Row) {
    const next = addReview(flow, row.order)
    if (next === flow) return
    change(next)
    if (open === String(row.order)) setOpen(String(row.order + 1))
  }
  function rename(row: Row, id: string) {
    auto.current.delete(row.step.id)
    change(renameStep(flow, row.order, id))
  }
  function generate(row: Row) {
    const { id, title, kind } = row.step
    if (title && auto.current.has(id)) rename(row, identifier(title, kind, list.filter(r => r !== row).map(r => r.step.id)))
  }

  function toggle(row: Row, expanded: boolean, className: string, children: ReactNode, label?: { name: string; description: string }) {
    const key = String(row.order)
    return <button type="button" ref={el => { if (el) buttons.current.set(row.order, el); else buttons.current.delete(row.order) }}
      aria-expanded={expanded} aria-controls={expanded ? panel(key) : undefined} aria-labelledby={label?.name} aria-describedby={label?.description}
      className={cn('min-w-0 rounded-md text-left hover:bg-bg-hover active:bg-bg-muted focus-visible:-outline-offset-2', className)}
      onKeyDown={e => keyboard(e, row)} onClick={() => setOpen(expanded ? undefined : key)}>{children}</button>
  }
  function tools(row: Row, name: string, depth: number, expanded: boolean) {
    return <>
      {expanded && <Button size="sm" variant="ghost" className="pointer-coarse:h-11" onClick={() => collapse(row.order)}>{t('flows.collapse')}</Button>}
      {!locked && <StepMenu parallel={parallel} name={name} row={row} count={list.length} depth={depth} add={kind => add({ after: row.order }, kind)}
        move={by => shift(row, by)} remove={() => drop(row)} duplicate={() => {
          change(duplicate(flow, row.order))
          const copy = row.order + rows([row.step]).length
          setOpen(String(copy))
          focus(copy)
        }} />}
    </>
  }
  function ungated(row: Row, flags: Problem[]) {
    return flags.some(i => i.code === 'ungated_map') && <div className="flex flex-wrap items-center gap-2 border-b border-border bg-warning-subtle px-3 py-2 text-xs text-warning">
      <span className="min-w-0 flex-1">{t('flows.issue.ungated_map')}</span>
      {!locked && <Button size="sm" disabled={list.length >= 64} onClick={() => review(row)}>{t('flows.addReview')}</Button>}
    </div>
  }

  function card(row: Row, depth: number) {
    const s = row.step
    const name = stepName(t, flow, s)
    const titled = name !== t(`flows.kind.${s.kind}`)
    const key = String(row.order)
    const expanded = open === key
    const flags = problems(s)
    const text = summary(t, flow, s)
    const id = base + '-step-' + row.order
    return <div className={cn('min-w-0 rounded-lg border bg-surface', s.kind === 'gate' ? 'border-dashed border-border-strong' : 'border-border shadow-xs', expanded && expandedRing)}>
      <div className="flex items-start gap-1 p-1">
        {toggle(row, expanded, 'flex-1 px-2.5 py-1.5', <>
          <span className="flex flex-wrap items-center gap-x-2 gap-y-1">
            {/* 名字是种类加标题；角色、状态和摘要作为说明念出来。 */}
            <span id={id + '-name'} className="font-semibold">{titled
              ? <><span className="sr-only">{t(`flows.kind.${s.kind}`) + ': ' + name}</span><span aria-hidden>{name}</span></> : name}</span>
            <span id={id + '-tags'} className="contents">
              {s.kind === 'agent' ? <Chip tone="accent">{roleName(t, flow, s.role)}</Chip> : titled && <Chip>{t(`flows.kind.${s.kind}`)}</Chip>}
              <Status flags={flags} />
            </span>
          </span>
          {text && <span id={id + '-summary'} className="mt-0.5 block truncate text-xs text-fg-muted">{text}</span>}
        </>, { name: id + '-name', description: id + '-tags' + (text ? ' ' + id + '-summary' : '') })}
        {tools(row, name, depth, expanded)}
      </div>
      {expanded && <div id={panel(key)} tabIndex={-1} role="group" aria-label={name} onKeyDown={e => escape(e, row.order)} className="border-t border-border p-3 focus-visible:-outline-offset-2">
        <fieldset disabled={locked} className="min-w-0">
          <StepForm node={node} online={online} flow={flow} row={row} issues={flags}
            change={step => update(row, step)} rename={id => rename(row, id)} generate={() => generate(row)} />
        </fieldset>
      </div>}
    </div>
  }

  function frame(row: Row & { step: Construct }, depth: number) {
    const s = row.step
    const name = stepName(t, flow, s)
    const kind = t(`flows.kind.${s.kind}`)
    const key = String(row.order)
    const expanded = open === key
    const flags = problems(s)
    const head = flags.filter(i => !i.warning && !i.missing && knownIssue(i) && i.code !== 'ungated_map' && ['max', 'over'].includes(issueTarget(i).path))
    return <div className={cn('min-w-0 overflow-hidden rounded-lg border border-border-strong', expanded && expandedRing)}>
      {/* 句子在左边换行，收起和菜单固定在右上角，窄屏上也不会单独占一行。 */}
      <div className="flex items-start gap-1 bg-bg-muted p-1">
        <div className="flex min-w-0 flex-1 flex-wrap items-center gap-x-1.5 gap-y-1">
          {toggle(row, expanded, 'flex min-h-8 items-center gap-1 px-2 font-semibold pointer-coarse:min-h-11', <>
            <span>{name === kind ? kind : kind + ' · ' + name}</span>
            <ChevronDown aria-hidden className={cn('size-3.5 shrink-0 text-fg-muted transition-transform', expanded && 'rotate-180')} />
          </>)}
          <fieldset disabled={locked} className="contents">
            <BlockHead flow={flow} row={row} issues={flags} change={step => update(row, step)} open={expanded} controls={expanded ? panel(key) : undefined}
              toggle={() => setOpen(expanded ? undefined : key)} />
          </fieldset>
          <Status flags={flags} />
        </div>
        <div className="flex shrink-0 items-center">{tools(row, name, depth, expanded)}</div>
      </div>
      {!!head.length && <p className="border-t border-border px-3 py-1.5 text-xs text-danger">{[...new Set(head.map(i => issueText(t, i)))].join(' ')}</p>}
      {ungated(row, flags)}
      {expanded && <div id={panel(key)} tabIndex={-1} role="group" aria-label={name} onKeyDown={e => escape(e, row.order)} className="border-y border-border bg-surface p-3 focus-visible:-outline-offset-2">
        <fieldset disabled={locked} className="min-w-0">
          <BlockForm parallel={parallel} flow={flow} row={row} issues={flags} review={() => review(row)}
            change={step => update(row, step)} rename={id => rename(row, id)} generate={() => generate(row)} />
        </fieldset>
      </div>}
      <div className={shade(depth + 1)}>
        {(s.kind === 'loop' || s.kind === 'map') && <div className="px-2 pt-4 pb-3 sm:px-3">{track(s.body, depth + 1, row.order)}</div>}
        {(s.kind === 'choice' || s.kind === 'parallel') && <Branches flow={flow} step={s} order={row.order} issues={flags} locked={locked}
          change={step => update(row, step)} reset={() => { if (open?.startsWith(key + '/')) setOpen(undefined) }} remove={ask}
          open={i => open === key + '/' + i} toggle={i => setOpen(open === key + '/' + i ? undefined : key + '/' + i)} panelId={i => panel(key + '/' + i)}
          render={(children, index) => track(children, depth + 1, row.order, index)} />}
      </div>
    </div>
  }

  /** 每层竖线占的宽度。窄屏上收一档，三层嵌套时最里面的卡片还有足够的宽度。 */
  const indent = 'relative pl-8 sm:pl-12'

  function track(body: FlowNode[], depth = 0, parent?: number, branch?: number): ReactNode {
    const items = body.map((node, i) => ({ node, row: list.find(r => r.body === body && r.index === i) }))
    const rail = 'before:absolute before:top-6 before:-bottom-[1.875rem] before:left-3 before:w-0.5 before:-translate-x-1/2 before:rounded-full before:bg-border-strong sm:before:left-4'
    return <ol className="space-y-5">
      {items.map(({ node, row }, i) => {
        const last = i === items.length - 1 && locked
        const previous = items[i - 1]?.row
        if (!row || !knownStep(node)) return <li key={i} className={cn(indent, !last && rail)}>
          <div className="rounded-lg border border-dashed border-border-strong p-3 text-fg-muted">{t('flows.unknownStep')}</div>
        </li>
        const s = row.step
        const Icon = icons[s.kind]
        return <li key={i} className={cn(indent, !last && rail)}>
          {previous && !locked && <div className="absolute top-[-0.625rem] left-3 z-[1] sm:left-4 -translate-x-1/2 -translate-y-1/2">
            <AddStep insert parallel={parallel} name={stepName(t, flow, previous.step)} count={list.length} depth={depth} add={kind => add({ after: previous.order }, kind)} />
          </div>}
          <span aria-hidden className={cn('absolute left-0 flex size-6 items-center justify-center rounded-md border text-fg-muted sm:size-8 sm:rounded-lg',
            isConstruct(s) ? 'top-2 border-border-strong bg-bg-muted sm:top-1' : s.kind === 'gate' ? 'top-2.5 border-dashed border-border-strong bg-surface' : 'top-2.5 border-border bg-surface')}>
            <Icon className="size-3.5 sm:size-4" />
          </span>
          {isConstruct(s) ? frame({ ...row, step: s }, depth) : card(row, depth)}
        </li>
      })}
      {!locked && <li className={indent}><AddStep parallel={parallel} count={list.length} depth={depth} add={kind => add({ parent, branch }, kind)} /></li>}
    </ol>
  }

  return <section aria-labelledby={base + '-steps'} className="space-y-3 [overflow-wrap:anywhere]">
    <div>
      <h2 id={base + '-steps'} className={section}>{t('flows.steps')}</h2>
      <p className="mt-1 text-xs text-fg-muted">{t('flows.stepsHint')}</p>
    </div>
    {list.length >= 56 && <p className="text-xs text-fg-muted">{t('flows.stepCount', { n: list.length })}</p>}
    {list.length >= 64 && <p>{t('flows.full')}</p>}
    {track(flow.body)}
    {confirm?.flow === flow && <Dialog open onOpenChange={() => setConfirm(undefined)} title={t('flows.removeTitle')} description={t('flows.removeNote')} closeLabel={t('common.close')}>
      {!!confirm.names.length && <p>{t('flows.usedBy', { steps: confirm.names.join(', ') })}</p>}
      <div className="flex justify-end gap-2"><Button onClick={() => setConfirm(undefined)}>{t('common.cancel')}</Button>
        <Button variant="danger" onClick={() => { confirm.apply(); setConfirm(undefined) }}>{t('flows.delete')}</Button></div>
    </Dialog>}
  </section>
}
