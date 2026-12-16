// 目录树（docs/spec/web.md § 4.7）：子目录第一次展开时才 `fs.list`，目录在前、按名字排序，键盘可用（WAI-ARIA tree）。
import { useEffect, useMemo, useRef, useState, type Dispatch, type KeyboardEvent, type SetStateAction } from 'react'
import { AlertTriangle, ChevronRight, File, FileImage, Folder, FolderOpen } from 'lucide-react'
import { useTranslation } from 'react-i18next'
import { cn } from '@/ui/cn'
import { Spinner } from '@/ui/Misc'
import { describeFsError } from './errors'
import type { DirCache } from './hooks'
import { baseName, chain, fileKind, isHidden, joinPath } from './paths'

export interface FileTreeProps {
  /** 树根（项目目录）。 */
  root: string
  /** 根的显示名。 */
  rootLabel: string
  /** URL 里的路径：高亮它，展开它上面的每一级。 */
  selected: string
  /** `selected` 是目录时它自己也展开（还不知道是文件还是目录时为 undefined）。 */
  selectedIsDir: boolean | undefined
  cache: DirCache
  /** 展开了哪些目录。状态在页面里（手机上树和预览是两屏，切到预览再回来要保持展开）。 */
  expanded: Set<string>
  setExpanded: Dispatch<SetStateAction<Set<string>>>
  showHidden: boolean
  onOpenFile: (path: string) => void
}

/** 展开状态：一开始只有树根展开。 */
export function useExpanded(root: string): [Set<string>, Dispatch<SetStateAction<Set<string>>>] {
  return useState<Set<string>>(() => new Set(root ? [root] : []))
}

type Row =
  | { kind: 'entry'; path: string; name: string; depth: number; isDir: boolean; expanded: boolean }
  | { kind: 'status'; path: string; depth: number; status: 'loading' | 'error' | 'empty'; error?: unknown }

const INDENT_PX = 14

/**
 * 每一行都是 treeitem（tree 里只能放 treeitem）：目录的状态行（加载中 / 空 / 读不了）也是，能用方向键走到。
 * 行的标识：条目用路径；状态行用「目录路径 + \0」——加载中变成读不了、重试又变回加载中，都是同一行，焦点不丢。
 */
const rowId = (r: Row): string => (r.kind === 'entry' ? r.path : `${r.path}\0`)

/** 每一行 treeitem 都有的属性（漫游 tabindex、层级、导航用的标识）。 */
interface ItemProps {
  role: 'treeitem'
  'aria-level': number
  tabIndex: number
  'data-row': string
  onFocus: () => void
}

export function FileTree({ root, rootLabel, selected, selectedIsDir, cache, expanded, setExpanded, showHidden, onOpenFile }: FileTreeProps) {
  const { t } = useTranslation()
  const { dirs, load } = cache
  const [focused, setFocused] = useState<string | null>(null)
  const treeRef = useRef<HTMLDivElement>(null)

  // 选中的路径上面的每一级（和它自己，如果是目录）要展开，这样 URL 指向的文件在树里看得到
  const onChain = useMemo(() => new Set(chain(root, selected)), [root, selected])
  useEffect(() => {
    const open = chain(root, selected).filter((p) => p !== selected || selectedIsDir === true)
    setExpanded((prev) => (open.every((p) => prev.has(p)) ? prev : new Set([...prev, ...open])))
  }, [root, selected, selectedIsDir, setExpanded])
  // 展开了、还没拉过的目录去拉
  useEffect(() => {
    for (const p of expanded) load(p)
  }, [expanded, load])

  const rows = useMemo(() => {
    const out: Row[] = []
    const walk = (path: string, depth: number): void => {
      const st = dirs[path]
      if (!st || (st.status === 'loading' && !st.entries)) return void out.push({ kind: 'status', path, depth, status: 'loading' })
      if (st.status === 'error') return void out.push({ kind: 'status', path, depth, status: 'error', error: st.error })
      const entries = (st.entries ?? []).filter((e) => showHidden || !isHidden(e.name) || onChain.has(joinPath(path, e.name)))
      if (entries.length === 0) return void out.push({ kind: 'status', path, depth, status: 'empty' })
      for (const e of entries) {
        const p = joinPath(path, e.name)
        const open = e.is_dir && expanded.has(p)
        out.push({ kind: 'entry', path: p, name: e.name, depth, isDir: e.is_dir, expanded: open })
        if (open) walk(p, depth + 1)
      }
    }
    const rootOpen = expanded.has(root)
    out.push({ kind: 'entry', path: root, name: rootLabel, depth: 0, isDir: true, expanded: rootOpen })
    if (rootOpen) walk(root, 1)
    return out
  }, [dirs, expanded, root, rootLabel, showHidden, onChain])

  // 能 Tab 进来的只有一行：上次聚焦的，没有就选中的，再没有就第一行
  const tabStop = (focused && rows.some((r) => rowId(r) === focused) ? focused : rows.some((r) => r.kind === 'entry' && r.path === selected) ? selected : rows[0] && rowId(rows[0])) ?? null

  const toggle = (path: string, open: boolean): void =>
    setExpanded((prev) => {
      const next = new Set(prev)
      if (open) next.add(path)
      else next.delete(path)
      return next
    })
  const focusRow = (id: string): void => {
    setFocused(id)
    for (const el of treeRef.current?.querySelectorAll<HTMLElement>('[role="treeitem"]') ?? []) {
      if (el.dataset.row === id) {
        el.focus()
        return
      }
    }
  }
  const activate = (r: Row): void => {
    if (r.kind === 'status') {
      if (r.status !== 'error') return
      // 重试成功后这一行就没了：焦点先交给它的目录，不掉到页面上
      focusRow(r.path)
      cache.load(r.path)
      return
    }
    if (r.isDir) toggle(r.path, !r.expanded)
    else onOpenFile(r.path)
  }
  const onKeyDown = (e: KeyboardEvent<HTMLDivElement>): void => {
    const target = (e.target as HTMLElement).closest<HTMLElement>('[role="treeitem"]')
    const i = rows.findIndex((r) => rowId(r) === target?.dataset.row)
    const cur = rows[i]
    if (!cur || e.altKey || e.ctrlKey || e.metaKey) return
    const go = (j: number): void => {
      e.preventDefault()
      const r = rows[Math.max(0, Math.min(rows.length - 1, j))]
      if (r) focusRow(rowId(r))
    }
    switch (e.key) {
      case 'ArrowDown':
        return go(i + 1)
      case 'ArrowUp':
        return go(i - 1)
      case 'Home':
        return go(0)
      case 'End':
        return go(rows.length - 1)
      case 'ArrowRight': {
        e.preventDefault()
        if (cur.kind !== 'entry' || !cur.isDir) return
        const next = rows[i + 1]
        if (!cur.expanded) toggle(cur.path, true)
        else if (next?.depth === cur.depth + 1) focusRow(rowId(next))
        return
      }
      case 'ArrowLeft': {
        e.preventDefault()
        if (cur.kind === 'entry' && cur.isDir && cur.expanded) return toggle(cur.path, false)
        const parent = rows.slice(0, i).findLast((r) => r.depth === cur.depth - 1)
        if (parent) focusRow(rowId(parent))
        return
      }
      case 'Enter':
      case ' ':
        e.preventDefault()
        return activate(cur)
    }
  }

  // 选中的行滚进视野（点面包屑、点 Markdown 里的链接、直接打开 URL 时）。每个选中的路径只滚一次：
  // 之后展开别的目录、行数变了，不能把用户正在看的位置拉回去
  const scrolledTo = useRef<string | null>(null)
  useEffect(() => {
    if (scrolledTo.current === selected) return
    for (const el of treeRef.current?.querySelectorAll<HTMLElement>('[role="treeitem"]') ?? []) {
      if (el.dataset.path === selected) {
        scrolledTo.current = selected
        el.scrollIntoView({ block: 'nearest' })
        return
      }
    }
  }, [selected, rows])

  // 读不了的目录另外在树外的 live region 里说一遍：错误行在树里是 treeitem，不能是 alert
  const errors = rows.flatMap((r) => (r.kind === 'status' && r.status === 'error' ? [t('files.folderError', { name: r.path === root ? rootLabel : baseName(r.path), error: describeFsError(r.error, t) })] : []))

  return (
    <>
      <div ref={treeRef} role="tree" aria-label={t('files.tree')} className="py-1 text-sm" onKeyDown={onKeyDown} data-testid="files-tree">
        {rows.map((r) => {
          const id = rowId(r)
          const common: ItemProps = { role: 'treeitem', 'aria-level': r.depth + 1, tabIndex: id === tabStop ? 0 : -1, 'data-row': id, onFocus: () => setFocused(id) }
          return r.kind === 'entry' ? (
            <div
              key={id}
              {...common}
              aria-expanded={r.isDir ? r.expanded : undefined}
              aria-selected={r.path === selected}
              data-path={r.path}
              data-testid="files-row"
              onClick={() => {
                setFocused(id)
                activate(r)
              }}
              style={{ paddingLeft: 8 + r.depth * INDENT_PX }}
              className={cn(
                // 树在滚动容器里：焦点框往里画，左右不被裁掉
                'flex min-h-8 cursor-pointer items-center gap-1.5 rounded-md py-1 pr-2 select-none hover:bg-bg-hover focus-visible:-outline-offset-2 md:min-h-7',
                r.path === selected ? 'bg-accent-subtle text-accent-text' : 'text-fg',
              )}
            >
              {r.isDir ? <ChevronRight className={cn('size-3.5 shrink-0 text-fg-subtle transition-transform', r.expanded && 'rotate-90')} aria-hidden /> : <span className="size-3.5 shrink-0" aria-hidden />}
              <RowIcon row={r} />
              <span className="min-w-0 truncate" title={r.name}>
                {r.name}
              </span>
            </div>
          ) : (
            <StatusRow key={id} row={r} common={common} onRetry={() => activate(r)} />
          )
        })}
      </div>
      <p className="sr-only" role="status" data-testid="files-tree-errors">
        {errors.join(' ')}
      </p>
    </>
  )
}

function RowIcon({ row }: { row: Extract<Row, { kind: 'entry' }> }) {
  const cls = 'size-icon shrink-0 text-fg-subtle'
  if (row.isDir) return row.expanded ? <FolderOpen className={cls} aria-hidden /> : <Folder className={cls} aria-hidden />
  return fileKind(row.name).type === 'image' ? <FileImage className={cls} aria-hidden /> : <File className={cls} aria-hidden />
}

/** 目录的状态行。读不了时整行就是「重试」：点它或在它上面按 Enter / 空格（树里每一行只有一个焦点，行里不再放按钮）。 */
function StatusRow({ row, common, onRetry }: { row: Extract<Row, { kind: 'status' }>; common: ItemProps; onRetry: () => void }) {
  const { t } = useTranslation()
  const style = { paddingLeft: 8 + row.depth * INDENT_PX + 20 }
  const cls = 'flex min-h-7 items-center gap-2 rounded-md py-1 pr-2 text-xs focus-visible:-outline-offset-2'
  if (row.status === 'loading')
    return (
      <div {...common} className={cn(cls, 'text-fg-subtle')} style={style} aria-busy="true" data-testid="files-row-loading">
        <Spinner className="size-3.5" />
        {t('files.loading')}
      </div>
    )
  if (row.status === 'empty')
    return (
      <div {...common} className={cn(cls, 'text-fg-subtle')} style={style} data-testid="files-row-empty">
        {t('files.emptyFolder')}
      </div>
    )
  return (
    <div {...common} className={cn(cls, 'cursor-pointer flex-wrap gap-x-2 gap-y-0 text-warning hover:bg-bg-hover')} style={style} onClick={onRetry} data-testid="files-row-error" data-path={row.path}>
      <AlertTriangle className="size-3.5 shrink-0" aria-hidden />
      <span className="min-w-0">{describeFsError(row.error, t)}</span>
      <span className="rounded px-1 font-medium underline" data-testid="files-row-retry">
        {t('files.retry')}
      </span>
    </div>
  )
}
