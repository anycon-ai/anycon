import { useTranslation } from 'react-i18next'
import { Ellipsis } from 'lucide-react'
import type { Flow, FlowNode } from '@/protocol'
import { Button } from '@/ui/Button'
import { Menu, MenuContent, MenuItem, MenuTrigger } from '@/ui/Menu'
import { sentence } from '../model/sentence'
import { blocks, type Step } from '../model/outline'

type BranchStep = Extract<Step, { kind: 'choice' | 'parallel' }>

function reorder<T>(items: T[], index: number, by: number): T[] {
  const next = [...items]
  next.splice(index + by, 0, ...next.splice(index, 1))
  return next
}

export function Branches({ flow, step, render, change, remove, locked }: {
  flow: Flow; step: BranchStep; render: (body: FlowNode[], index: number) => React.ReactNode
  change: (step: BranchStep) => void; remove: (body: FlowNode[], apply: () => void) => void; locked: boolean
}) {
  const { t } = useTranslation()
  const { branches } = step
  function move(index: number, by: number) {
    change(step.kind === 'choice' ? { ...step, branches: reorder(step.branches, index, by) } : { ...step, branches: reorder(step.branches, index, by) })
  }
  return <div className="ml-2 border-l border-border pl-2">
    {blocks(step).map((body, i) => {
      const b = branches[i]
      let name: string
      if (!b) name = t('flows.otherwise')
      else if (step.kind === 'parallel') name = b.title ? t('flows.parallelPartTitle', { title: b.title }) : t('flows.parallelPart', { n: i + 1 })
      else name = b.title || t('flows.if', { condition: sentence(t, flow, step.branches[i]!.when) })
      return <div key={i}>
        <div className="flex items-center justify-between py-1">
          <span className="text-fg-muted">{name}</span>
          {!locked && <Menu>
            <MenuTrigger asChild><Button size="icon" variant="ghost" aria-label={t('flows.actions', { name })}><Ellipsis className="size-4" /></Button></MenuTrigger>
            <MenuContent align="end">
              {b ? <>
                <MenuItem disabled={!i} onSelect={() => move(i, -1)}>{t('flows.upBranch')}</MenuItem>
                <MenuItem disabled={i === branches.length - 1} onSelect={() => move(i, 1)}>{t('flows.downBranch')}</MenuItem>
                <MenuItem danger disabled={branches.length <= (step.kind === 'parallel' ? 2 : 1)} onSelect={() => remove(body, () => change(step.kind === 'choice' ? { ...step, branches: step.branches.filter((_, j) => i !== j) } : { ...step, branches: step.branches.filter((_, j) => i !== j) }))}>{t('flows.deleteBranch')}</MenuItem>
              </> : <MenuItem danger disabled={!body.length} onSelect={() => remove(body, () => step.kind === 'choice' && change({ ...step, otherwise: [] }))}>{t('flows.clear')}</MenuItem>}
            </MenuContent>
          </Menu>}
        </div>
        {render(body, i)}
      </div>
    })}
    {!locked && <Button size="sm" variant="ghost" disabled={branches.length >= 8} onClick={() => change(step.kind === 'choice' ? { ...step, branches: [...step.branches, { when: { all: [] }, body: [] }] } : { ...step, branches: [...step.branches, { body: [] }] })}>{t('flows.addBranch')}</Button>}
  </div>
}
