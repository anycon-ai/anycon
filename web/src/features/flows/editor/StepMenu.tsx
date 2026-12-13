import { useTranslation } from 'react-i18next'
import { Bot, Ellipsis, GitBranch, GitFork, Hand, ListOrdered, Plus, Repeat, Scale, Terminal } from 'lucide-react'
import { Button } from '@/ui/Button'
import { Menu, MenuContent, MenuItem, MenuTrigger, MenuSub } from '@/ui/Menu'
import { canMove } from '../model/move'
import { rows, type Kind, type Row } from '../model/outline'

export const icons = { agent: Bot, gate: Hand, check: Terminal, loop: Repeat, judge: Scale, choice: GitBranch, map: ListOrdered, parallel: GitFork }

export function StepMenu({ row, depth, count, name, parallel = false, add, move, duplicate, remove }: {
  parallel?: boolean; row?: Row; depth: number; count: number; name?: string
  add: (kind: Kind) => void; move?: (by: -1 | 1) => void; duplicate?: () => void; remove?: () => void
}) {
  const { t } = useTranslation()
  function items(kinds: Kind[]) {
    return kinds.map(kind => {
      const Icon = icons[kind]
      return <MenuItem key={kind} icon={<Icon className="size-4" />} disabled={depth >= 4 && ['loop', 'map', 'choice', 'parallel'].includes(kind)} onSelect={() => add(kind)}>{t(`flows.kind.${kind}`)}</MenuItem>
    })
  }
  const options = <>
    {items(['agent', 'gate', 'check', 'loop'])}
    <MenuSub label={t('flows.more')}>{items(['map', 'choice', 'judge', ...(parallel ? ['parallel' as const] : [])])}</MenuSub>
  </>
  return <Menu>
    <MenuTrigger asChild>
      {row ? <Button variant="ghost" size="icon" aria-label={t('flows.actions', { name })}><Ellipsis className="size-4" /></Button>
        : <Button variant="ghost" size="sm" disabled={count >= 64}><Plus className="size-4" />{t('flows.addStep')}</Button>}
    </MenuTrigger>
    <MenuContent align={row ? 'end' : 'start'}>
      {!row ? options : <>
        <MenuSub disabled={count >= 64} label={t('flows.below')}>{options}</MenuSub>
        <MenuItem disabled={!canMove(row, -1)} onSelect={() => move?.(-1)}>{t('flows.up')}</MenuItem>
        <MenuItem disabled={!canMove(row, 1)} onSelect={() => move?.(1)}>{t('flows.down')}</MenuItem>
        <MenuItem disabled={count + rows([row.step]).length > 64} onSelect={duplicate}>{t('flows.duplicate')}</MenuItem>
        <MenuItem danger onSelect={remove}>{t('flows.delete')}</MenuItem>
      </>}
    </MenuContent>
  </Menu>
}
