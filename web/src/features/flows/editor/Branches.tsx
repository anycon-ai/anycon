import { useTranslation } from 'react-i18next'
import { Ellipsis } from 'lucide-react'
import type { Flow, FlowNode } from '@/protocol'
import { Button } from '@/ui/Button'
import { Menu, MenuContent, MenuItem, MenuTrigger } from '@/ui/Menu'
import { sentence } from '../model/sentence'
import { blocks, type Step } from '../model/outline'

type Choice = Extract<Step, { kind: 'choice' }>
export function Branches({ flow, step, render, change, remove, locked }: {
  flow: Flow; step: Choice; render: (body: FlowNode[], index: number) => React.ReactNode
  change: (step: Choice) => void; remove: (body: FlowNode[], apply: () => void) => void; locked: boolean
}) {
  const { t } = useTranslation()
  const { branches } = step
  function move(index: number, by: number) {
    const next = [...branches]
    next.splice(index + by, 0, ...next.splice(index, 1))
    change({ ...step, branches: next })
  }
  return <div className="ml-2 border-l border-border pl-2">
    {blocks(step).map((body, i) => {
      const b = branches[i]
      const name = b ? b.title || t('flows.if', { condition: sentence(t, flow, b.when) }) : t('flows.otherwise')
      return <div key={i}>
        <div className="flex items-center justify-between py-1">
          <span className="text-fg-muted">{name}</span>
          {!locked && <Menu>
            <MenuTrigger asChild><Button size="icon" variant="ghost" aria-label={t('flows.actions', { name })}><Ellipsis className="size-4" /></Button></MenuTrigger>
            <MenuContent align="end">
              {b ? <>
                <MenuItem disabled={!i} onSelect={() => move(i, -1)}>{t('flows.upBranch')}</MenuItem>
                <MenuItem disabled={i === branches.length - 1} onSelect={() => move(i, 1)}>{t('flows.downBranch')}</MenuItem>
                <MenuItem danger disabled={branches.length === 1} onSelect={() => remove(body, () => change({ ...step, branches: branches.filter((_, j) => i !== j) }))}>{t('flows.deleteBranch')}</MenuItem>
              </> : <MenuItem danger disabled={!body.length} onSelect={() => remove(body, () => change({ ...step, otherwise: [] }))}>{t('flows.clear')}</MenuItem>}
            </MenuContent>
          </Menu>}
        </div>
        {render(body, i)}
      </div>
    })}
    {!locked && <Button size="sm" variant="ghost" disabled={branches.length >= 8} onClick={() => change({ ...step, branches: [...branches, { when: { all: [] }, body: [] }] })}>{t('flows.addBranch')}</Button>}
  </div>
}
