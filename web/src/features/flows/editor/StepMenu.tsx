import { useTranslation } from 'react-i18next'
import { Bot, Ellipsis, GitBranch, GitFork, Hand, ListOrdered, Plus, Repeat, Scale, Terminal } from 'lucide-react'
import { Button } from '@/ui/Button'
import { cn } from '@/ui/cn'
import { Menu, MenuContent, MenuItem, MenuTrigger, MenuSub } from '@/ui/Menu'
import { canMove } from '../model/move'
import { rows, type Kind, type Row } from '../model/outline'

export const icons = { agent: Bot, gate: Hand, check: Terminal, loop: Repeat, judge: Scale, choice: GitBranch, map: ListOrdered, parallel: GitFork }

/** 块末尾那一行虚线框的按钮（「＋ 添加步骤」「＋ 添加分支」共用）。 */
export const addRow = 'flex min-h-control w-full items-center gap-1.5 rounded-lg border border-dashed border-border-strong px-3 text-left text-[0.8125rem] text-fg-muted hover:bg-bg-hover hover:text-fg active:bg-bg-muted disabled:opacity-50 disabled:hover:bg-transparent pointer-coarse:min-h-11'

/**
 * 竖线上两步之间的「＋」：看得见的是 20px 的圆，按钮本身 24px；粗指针上用 `::after` 把点击区扩到 44px，
 * 只往左右和上下的空白里扩，碰不到右边的卡片。
 */
const insertButton = 'relative flex size-6 items-center justify-center rounded-full text-fg-muted hover:text-fg disabled:opacity-50 pointer-coarse:after:absolute pointer-coarse:after:-inset-2.5 hover:[&>span]:border-fg-muted'

function KindItems({ kinds, depth, add }: { kinds: Kind[]; depth: number; add: (kind: Kind) => void }) {
  const { t } = useTranslation()
  return kinds.map(kind => {
    const Icon = icons[kind]
    return <MenuItem key={kind} icon={<Icon className="size-4" />} disabled={depth >= 4 && ['loop', 'map', 'choice', 'parallel'].includes(kind)} onSelect={() => add(kind)}>{t(`flows.kind.${kind}`)}</MenuItem>
  })
}

/** 添加菜单：常用的四种直接列出，其余在「更多」里（ADR-82 第 13 条）。 */
function KindOptions({ depth, parallel, add }: { depth: number; parallel: boolean; add: (kind: Kind) => void }) {
  const { t } = useTranslation()
  return <>
    <KindItems kinds={['agent', 'gate', 'check', 'loop']} depth={depth} add={add} />
    <MenuSub label={t('flows.more')}><KindItems kinds={['map', 'choice', 'judge', ...(parallel ? ['parallel' as const] : [])]} depth={depth} add={add} /></MenuSub>
  </>
}

/** 加一步：`insert` 是竖线上的「＋」（加在 `name` 那一步后面），否则是块末尾的「＋ 添加步骤」。 */
export function AddStep({ depth, count, parallel = false, insert, name, add }: {
  depth: number; count: number; parallel?: boolean; insert?: boolean; name?: string; add: (kind: Kind) => void
}) {
  const { t } = useTranslation()
  return <Menu>
    <MenuTrigger asChild>
      {insert
        ? <button type="button" className={insertButton} disabled={count >= 64} aria-label={t('flows.addAfter', { name })}>
          <span aria-hidden className="flex size-5 items-center justify-center rounded-full border border-border-strong bg-surface"><Plus className="size-3" /></span>
        </button>
        : <button type="button" className={addRow} disabled={count >= 64}><Plus aria-hidden className="size-4" />{t('flows.addStep')}</button>}
    </MenuTrigger>
    <MenuContent align="start"><KindOptions depth={depth} parallel={parallel} add={add} /></MenuContent>
  </Menu>
}

/** 卡片和块标题栏里的「⋯」。 */
export function StepMenu({ row, depth, count, name, parallel = false, add, move, duplicate, remove, className }: {
  parallel?: boolean; row: Row; depth: number; count: number; name: string; className?: string
  add: (kind: Kind) => void; move: (by: -1 | 1) => void; duplicate: () => void; remove: () => void
}) {
  const { t } = useTranslation()
  return <Menu>
    <MenuTrigger asChild>
      <Button variant="ghost" size="icon-sm" className={cn('pointer-coarse:size-11', className)} aria-label={t('flows.actions', { name })}><Ellipsis className="size-4" /></Button>
    </MenuTrigger>
    <MenuContent align="end">
      <MenuSub disabled={count >= 64} label={t('flows.below')}><KindOptions depth={depth} parallel={parallel} add={add} /></MenuSub>
      <MenuItem disabled={!canMove(row, -1)} onSelect={() => move(-1)}>{t('flows.up')}</MenuItem>
      <MenuItem disabled={!canMove(row, 1)} onSelect={() => move(1)}>{t('flows.down')}</MenuItem>
      <MenuItem disabled={count + rows([row.step]).length > 64} onSelect={duplicate}>{t('flows.duplicate')}</MenuItem>
      <MenuItem danger onSelect={remove}>{t('flows.delete')}</MenuItem>
    </MenuContent>
  </Menu>
}
