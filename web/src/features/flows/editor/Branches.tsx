import { useTranslation } from 'react-i18next'
import { ChevronDown, Ellipsis, Plus } from 'lucide-react'
import type { Flow, FlowNode } from '@/protocol'
import { Button } from '@/ui/Button'
import { Chip } from '@/ui/Misc'
import { cn } from '@/ui/cn'
import { Menu, MenuContent, MenuItem, MenuTrigger } from '@/ui/Menu'
import { sentence } from '../model/sentence'
import { blocks, type Step } from '../model/outline'
import { Conditions } from './Conditions'
import { Control, Issues, Problems, type Problem } from './Fields'
import { addRow } from './StepMenu'

type BranchStep = Extract<Step, { kind: 'choice' | 'parallel' }>

function reorder<T>(items: T[], index: number, by: number): T[] {
  const next = [...items]
  next.splice(index + by, 0, ...next.splice(index, 1))
  return next
}

/** 分支和并行的每一支：一行「如果 …」/「一支：…」，点开是紧挨着它的名字和条件，下面是这一支的步骤。 */
export function Branches({ flow, step, order, issues, render, change, remove, locked, open, toggle, panelId, reset }: {
  flow: Flow; step: BranchStep; order: number; issues: Problem[]; render: (body: FlowNode[], index: number) => React.ReactNode
  change: (step: BranchStep) => void; remove: (body: FlowNode[], apply: () => void) => void; locked: boolean
  open: (index: number) => boolean; toggle: (index: number) => void; panelId: (index: number) => string
  /** 分支换了位置或者删掉了：按位置记的展开状态不再对得上，收起来。 */
  reset: () => void
}) {
  const { t } = useTranslation()
  const { branches } = step
  function move(index: number, by: number) {
    change(step.kind === 'choice' ? { ...step, branches: reorder(step.branches, index, by) } : { ...step, branches: reorder(step.branches, index, by) })
    reset()
  }
  const add = !locked && <div className="px-2 py-3 sm:px-3">
    <button type="button" className={addRow} disabled={branches.length >= 8} onClick={() => change(step.kind === 'choice' ? { ...step, branches: [...step.branches, { when: { all: [] }, body: [] }] } : { ...step, branches: [...step.branches, { body: [] }] })}>
      <Plus aria-hidden className="size-4" />{t('flows.addBranch')}
    </button>
  </div>
  return <>
    {blocks(step).map((body, i) => {
      const b = branches[i]
      let name: string
      if (!b) name = t('flows.otherwise')
      else if (step.kind === 'parallel') name = b.title ? t('flows.parallelPartTitle', { title: b.title }) : t('flows.parallelPart', { n: i + 1 })
      else name = b.title || t('flows.if', { condition: sentence(t, flow, step.branches[i]!.when) })
      const prefix = 'branches[' + i + ']'
      const mine = issues.filter(p => p.field?.startsWith(prefix + '.') && p.code !== 'ungated_map')
      const expanded = open(i)
      return <div key={i}>
        {!b && add}
        <div role="group" aria-label={name} className={cn('border-border', (i > 0 || !b) && 'border-t')}>
          <div className="flex flex-wrap items-center gap-1 px-1.5 pt-2">
            {b ? <button type="button" aria-expanded={expanded} aria-controls={expanded ? panelId(i) : undefined} onClick={() => toggle(i)}
              className="flex min-h-8 min-w-0 items-center gap-1 rounded-md px-1.5 text-left text-[0.8125rem] font-medium hover:bg-bg-hover pointer-coarse:min-h-11">
              <span className="min-w-0">{name}</span>
              <ChevronDown aria-hidden className={cn('size-3.5 shrink-0 text-fg-muted transition-transform', expanded && 'rotate-180')} />
            </button> : <span className="px-1.5 text-[0.8125rem] font-medium">{name}</span>}
            {mine.some(p => !p.missing) ? <Chip tone="warning">{t('flows.needsEdit')}</Chip> : mine.length ? <Chip tone="warning">{t('flows.incomplete')}</Chip> : null}
            <span className="flex-1" />
            {!locked && <Menu>
              <MenuTrigger asChild><Button size="icon-sm" variant="ghost" className="pointer-coarse:size-11" aria-label={t('flows.actions', { name })}><Ellipsis className="size-4" /></Button></MenuTrigger>
              <MenuContent align="end">
                {b ? <>
                  <MenuItem disabled={!i} onSelect={() => move(i, -1)}>{t('flows.upBranch')}</MenuItem>
                  <MenuItem disabled={i === branches.length - 1} onSelect={() => move(i, 1)}>{t('flows.downBranch')}</MenuItem>
                  <MenuItem danger disabled={branches.length <= (step.kind === 'parallel' ? 2 : 1)} onSelect={() => remove(body, () => { change(step.kind === 'choice' ? { ...step, branches: step.branches.filter((_, j) => i !== j) } : { ...step, branches: step.branches.filter((_, j) => i !== j) }); reset() })}>{t('flows.deleteBranch')}</MenuItem>
                </> : <MenuItem danger disabled={!body.length} onSelect={() => remove(body, () => step.kind === 'choice' && change({ ...step, otherwise: [] }))}>{t('flows.clear')}</MenuItem>}
              </MenuContent>
            </Menu>}
          </div>
          {b && expanded && <div id={panelId(i)} className="mx-3 mt-2 space-y-3 rounded-lg border border-accent bg-surface p-3 text-sm forced-colors:border-[Highlight]">
            <Issues value={issues}>
              <fieldset disabled={locked} className="min-w-0 space-y-3">
                <Control path={prefix + '.title'} label={t('flows.branchName') + ' ' + (i + 1)} value={b.title}
                  onChange={v => change(step.kind === 'choice' ? { ...step, branches: step.branches.with(i, { ...step.branches[i]!, title: v || undefined }) } : { ...step, branches: step.branches.with(i, { ...step.branches[i]!, title: v || undefined }) })} />
                {step.kind === 'choice' && <Conditions flow={flow} order={order} path={prefix + '.when'} value={step.branches[i]!.when}
                  change={when => change({ ...step, branches: step.branches.with(i, { ...step.branches[i]!, when }) })} />}
                <Problems path={prefix + '.body'} />
              </fieldset>
            </Issues>
          </div>}
          <div className="px-2 pt-3 pb-3 sm:px-3">{render(body, i)}</div>
        </div>
      </div>
    })}
    {step.kind === 'parallel' && add}
  </>
}
