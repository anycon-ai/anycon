import { useEffect, useMemo, useState } from 'react'
import { useNavigate } from '@tanstack/react-router'
import { ChevronRight, ListChecks, Plus } from 'lucide-react'
import { useTranslation } from 'react-i18next'
import { TwinStatusBar } from '@/features/twin/Parts'
import { useTwinAvailable } from '@/features/twin/store'
import { PageHeader } from '@/components/PageHeader'
import { setTodoState } from '@/features/todos/actions'
import { useCapture } from '@/features/todos/capture'
import { flatOrder, groupTodos, NO_FILTERS, projectsOf, type HandlerFilter, type SourceFilter, type TodoFilters } from '@/features/todos/list'
import { deleteTodo, loadClosed, setClosedExpanded } from '@/features/todos/service'
import { useSupportingNodes, useTodoView, useTodos } from '@/features/todos/store'
import { dirtyFields, draftKey, splitDraftKey, useDrafts } from '@/features/todos/drafts'
import { completeClosedWalk } from '@/features/todos/service'
import { TodoDetailPane, resolveTodoRoute } from '@/features/todos/ui/TodoDetailPane'
import { isHumanSource } from '@/features/todos/source'
import { MoveTodoDialog } from '@/features/todos/ui/MoveTodoDialog'
import { TodoRow } from '@/features/todos/ui/TodoRow'
import { isTypingTarget } from '@/features/session/shortcuts'
import { overlayOpen } from '@/features/inbox/useInboxKeys'
import { shortNodeId } from '@/lib/ids'
import { cleanHintText } from '@/lib/hint'
import { useNodeFilter } from '@/lib/nodeFilter'
import { useIsWide } from '@/lib/useMediaQuery'
import { useNodes } from '@/stores/nodes'
import { usePrefs } from '@/stores/prefs'
import { Button } from '@/ui/Button'
import { Select } from '@/ui/Field'
import { Dialog } from '@/ui/Overlay'
import { EmptyState, Spinner } from '@/ui/Misc'
import { cn } from '@/ui/cn'
import { cleanOneLine } from '@/features/todos/validate'
import type { ViewTodo } from '@/features/todos/types'

const key = (t: Pick<ViewTodo, 'node_id' | 'id'>): string => `${t.node_id}:${t.id}`

/**
 * 清单页（`/todos`、`/todos/:node/:todo`，spec/web.md § 4.12）：勾选的、支持清单的节点合在一个列表里，分五组——等你决定、待验收、处理中、还没开始、
 * 已关闭（折叠，展开才向节点要，一页页往下翻）。桌面左边列表右边详情；手机上是列表，点一行进下一级页。
 * `selected`：地址里的那一项。`active`：页面此刻在眼前（手机上这一页常驻、藏起来时不处理键）。
 */
export function TodosPage({ selected, active = true }: { selected?: { node: string; todo: string }; active?: boolean }) {
  const twinAvailable = useTwinAvailable()
  const { t } = useTranslation()
  const navigate = useNavigate()
  const wide = useIsWide()
  const { selected: pickedNodes } = useNodeFilter()
  const supporting = useSupportingNodes(pickedNodes)
  const order = useNodes((s) => s.order)
  const nodes = useNodes((s) => s.byId)
  const view = useTodoView(supporting)
  const nodeState = useTodos((s) => s.nodes)
  const [filters, setFilters] = useState<TodoFilters>(NO_FILTERS)
  const [multi, setMulti] = useState(false)
  const [checked, setChecked] = useState<ReadonlySet<string>>(new Set())
  const [cursor, setCursor] = useState<string | null>(null)
  // 「周期项」一组可以折叠
  const [repeatOpen, setRepeatOpen] = useState(true)
  const [deleting, setDeleting] = useState<ViewTodo | null>(null)
  const [moving, setMoving] = useState<ViewTodo | null>(null)
  // 有别的支持清单的节点（不论选没选中）：才有「移到另一个节点…」
  const canMove = (item: ViewTodo): boolean => order.some((id) => id !== item.node_id && nodes[id]?.info?.capabilities.todo === true)

  // 地址里的项（短 id 或全长的节点 id 都认）：高亮用；详情本身由 `TodoDetailPane` 按同一套规则解析
  const selectedNode = selected ? resolveTodoRoute(selected.node, order) : undefined
  const selectedKey = selected && selectedNode ? `${selectedNode}:${selected.todo}` : null
  // 打开着的项不挪位置（spec/web.md § 4.12）：记下它被打开时的样子，分组和排序按那时的来，换一项打开或离开这一页才归位。
  // 打开时缓存里还没有它（刚进页面）就等它第一次出现
  const [pin, setPin] = useState<{ key: string | null; at?: ViewTodo }>({ key: null })
  const selectedItem = selectedKey ? view.find((x) => key(x) === selectedKey) : undefined
  if (pin.key !== selectedKey || (!pin.at && selectedItem)) setPin({ key: selectedKey, ...(selectedItem ? { at: selectedItem } : {}) })
  const pinned = pin.key === selectedKey ? pin.at : undefined

  const groups = useMemo(() => groupTodos(view, filters, pinned), [view, filters, pinned])
  const closedExpanded = supporting.some((id) => nodeState[id]?.closed.expanded)
  const flat = useMemo(() => flatOrder(groups, closedExpanded, repeatOpen), [groups, closedExpanded, repeatOpen])
  const projects = useMemo(() => projectsOf(view), [view])
  const showNode = supporting.length > 1
  const hydrated = supporting.every((id) => nodeState[id]?.hydrated)
  const cachedNodes = supporting.filter((id) => nodes[id]?.conn !== 'ready').map((id) => cleanHintText(nodes[id]?.name) || id.slice(0, 8))
  const drafts = useDrafts((s) => s.drafts)
  // 编辑到一半、项却已经不在了（别处删了）的草稿：不在这一页的详情上时也要找得到，不然文字只有凭地址才够得着
  const outbox = useTodos((s) => s.outbox)
  const orphans = useMemo(() => {
    const out: Array<{ key: string; nodeId: string; id: string; title: string; confirmed: boolean }> = []
    for (const [key, d] of Object.entries(drafts)) {
      if (dirtyFields(d).length === 0) continue
      const { nodeId, id } = splitDraftKey(key)
      const n = nodeState[nodeId]
      if (!n?.hydrated || n.items[id] || outbox.some((r) => r.node_id === nodeId && r.id === id)) continue
      // 没关闭的列表里没有它：翻完已关闭的也没有才算「别处删了」；还没翻完时只是「正在确认」
      out.push({ key, nodeId, id, title: d.values.title, confirmed: n.closed.complete })
    }
    return out
  }, [drafts, nodeState, outbox])
  // 还没确认的（没关闭的列表里没有）：去把已关闭的翻一遍。每次同步之后试一次，翻不完（离线）下次连上再试
  const unconfirmed = useMemo(() => [...new Set(orphans.filter((o) => !o.confirmed).map((o) => o.nodeId))], [orphans])
  const syncSig = unconfirmed.map((id) => `${id}:${nodeState[id]?.syncedAt ?? 0}`).join('|')
  useEffect(() => {
    for (const id of unconfirmed) void completeClosedWalk(id)
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [syncSig])
  const hasDraft = (item: ViewTodo): boolean => {
    const d = drafts[draftKey(item.node_id, item.id)]
    return !!d && dirtyFields(d).length > 0
  }

  const open = (item: ViewTodo): void => void navigate({ to: '/todos/$node/$todo', params: { node: shortNodeId(item.node_id, order), todo: item.id } })
  const targets = (item: ViewTodo): ViewTodo[] => (multi && checked.size > 0 ? flat.filter((x) => checked.has(key(x))) : [item])

  // 键盘（桌面，spec/web.md § 9）：J / K 移动，E 完成，Enter 打开，X 多选。
  // 外观设置里关掉「单键快捷键」后 J / K / E / X 不生效；Enter、Esc 不是字符键，照常
  useEffect(() => {
    if (!active) return
    const onKey = (e: KeyboardEvent): void => {
      if (e.metaKey || e.ctrlKey || e.altKey || isTypingTarget(e.target) || overlayOpen()) return
      // 按住不放的重复按键一律忽略（按住 E 不能把一排项都完成）
      if (e.repeat) return
      const k = e.key.toLowerCase()
      if (k.length === 1 && !usePrefs.getState().singleKeyShortcuts) return
      const at = flat.findIndex((x) => key(x) === cursor)
      // 没有光标、或光标那一行已经不在列表里（被完成 / 删掉 / 被筛掉）时，E / X / Enter 什么都不做；J / K 从头（或末尾）开始
      const cur = at >= 0 ? flat[at] : undefined
      if (k === 'j' || k === 'k') {
        e.preventDefault()
        const next = flat[Math.min(flat.length - 1, Math.max(0, at < 0 ? (k === 'j' ? 0 : flat.length - 1) : at + (k === 'j' ? 1 : -1)))]
        if (next) {
          setCursor(key(next))
          document.querySelector<HTMLElement>(`[data-id="${CSS.escape(next.id)}"] [data-todo-focus]`)?.focus()
        }
      } else if (k === 'e' && cur) {
        e.preventDefault()
        const done = targets(cur)
        // 完成之后光标落到下一行（最后一行就落到上一行），连着按 E 一项项处理
        const doneKeys = new Set(done.map(key))
        const after = flat.slice(at + 1).find((x) => !doneKeys.has(key(x))) ?? flat.slice(0, at).reverse().find((x) => !doneKeys.has(key(x)))
        for (const x of done) void setTodoState(x, 'done', { undo: true })
        setChecked(new Set())
        setCursor(after ? key(after) : null)
      } else if (k === 'x' && cur) {
        e.preventDefault()
        setMulti(true)
        setChecked((c) => {
          const n = new Set(c)
          if (n.has(key(cur))) n.delete(key(cur))
          else n.add(key(cur))
          return n
        })
      } else if (k === 'escape' && multi) {
        setMulti(false)
        setChecked(new Set())
      } else if (k === 'enter' && cur && !(e.target as HTMLElement | null)?.closest('button, a, input, select, textarea')) {
        e.preventDefault()
        open(cur)
      }
    }
    window.addEventListener('keydown', onKey)
    return () => window.removeEventListener('keydown', onKey)
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [active, flat, cursor, multi, checked])

  const header = (
    <PageHeader
      root
      spaceSwitcher
      crumbs={[{ label: t('todos.title') }]}
      showNodeStatus={false}
      actions={
        <div className="flex items-center gap-1">
          {supporting.length > 0 ? (
            <Button size="sm" variant={multi ? 'primary' : 'ghost'} aria-pressed={multi} onClick={() => { setMulti((m) => !m); setChecked(new Set()) }} data-testid="todos-multi">
              {t('todos.select_')}
            </Button>
          ) : null}
          <Button size="sm" onClick={() => useCapture.getState().openCapture()} icon={<Plus className="size-4" aria-hidden />} data-testid="todos-add">
            {t('todos.addTitle')}
          </Button>
        </div>
      }
    />
  )

  if (supporting.length === 0) {
    return (
      <div className="flex min-h-0 flex-1 flex-col" data-testid="todos-page">
        {header}
        <EmptyState icon={<ListChecks className="size-8" aria-hidden />} title={t('todos.unsupportedTitle')}>
          {t('todos.noSupport')}
        </EmptyState>
      </div>
    )
  }

  const row = (item: ViewTodo) => (
    <TodoRow
      key={key(item)}
      item={item}
      {...(showNode ? { nodeName: cleanHintText(nodes[item.node_id]?.name) || item.node_id.slice(0, 8) } : {})}
      selected={selectedKey ? selectedKey === key(item) : cursor === key(item)}
      hasDraft={hasDraft(item)}
      multi={multi}
      checked={checked.has(key(item))}
      onOpen={() => {
        setCursor(key(item))
        open(item)
      }}
      onToggleCheck={() =>
        setChecked((c) => {
          const n = new Set(c)
          if (n.has(key(item))) n.delete(key(item))
          else n.add(key(item))
          return n
        })
      }
      onDone={(undo) => void setTodoState(item, 'done', { undo })}
      onReopen={() => void setTodoState(item, 'open')}
      onDrop={() => void setTodoState(item, 'dropped', { undo: true })}
      onDelete={() => setDeleting(item)}
      {...(canMove(item) && !item.repeat && !(item.unreviewed && !isHumanSource(item.source)) ? { onMove: () => setMoving(item) } : {})}
    />
  )

  const section = (id: 'decide' | 'review' | 'working' | 'open', label: string) =>
    groups[id].length > 0 ? (
      <section aria-labelledby={`todos-${id}`} data-testid={`todos-group-${id}`}>
        <h2 id={`todos-${id}`} className="mb-2 flex items-center gap-2 px-1 text-xs font-semibold tracking-wide text-fg-muted uppercase">
          {label}
          <span className="rounded-full bg-bg-muted px-1.5 py-0.5 text-[0.6875rem] font-medium normal-case">{groups[id].length}</span>
        </h2>
        <ul className="space-y-2">{groups[id].map(row)}</ul>
      </section>
    ) : null

  const closedMore = supporting.some((id) => nodeState[id]?.closed.hasMore)
  const closedLoading = supporting.some((id) => nodeState[id]?.closed.loading)
  const empty = flat.length === 0 && groups.closed.length === 0 && groups.repeat.length === 0
  const list = (
    <div className="mx-auto max-w-3xl space-y-4 p-3 sm:p-4">
      {cachedNodes.length > 0 ? (
        <p className="rounded-md border border-border bg-bg-subtle px-3 py-2 text-sm text-fg-muted" role="status" data-testid="todos-cached">
          {t('todos.cached', { nodes: cachedNodes.join(', ') })}
        </p>
      ) : null}
      {/* 三个筛选一行平分。`Select` 自带 `w-full`（`cn` 不合并类，写 `w-auto` 盖不住），宽度交给 `flex-1 basis-0` */}
      <div className="flex items-center gap-2" data-testid="todos-filters">
        <Select aria-label={t('todos.filterProject')} value={filters.project ?? ''} onChange={(e) => setFilters((f) => ({ ...f, project: e.target.value || null }))} className="min-w-0 flex-1 basis-0" data-testid="todos-filter-project">
          <option value="">{t('todos.allProjects')}</option>
          {projects.map((p) => (
            <option key={p} value={p}>
              {cleanOneLine(p)}
            </option>
          ))}
        </Select>
        <Select aria-label={t('todos.filterSource')} value={filters.source} onChange={(e) => setFilters((f) => ({ ...f, source: e.target.value as SourceFilter }))} className="min-w-0 flex-1 basis-0" data-testid="todos-filter-source">
          <option value="all">{t('todos.sourceAll')}</option>
          <option value="mine">{t('todos.sourceMine')}</option>
          <option value="agent">{t('todos.sourceAgent')}</option>
        </Select>
        <Select aria-label={t('todos.filterHandler')} value={filters.handler ?? 'all'} onChange={(e) => setFilters((f) => ({ ...f, handler: e.target.value as HandlerFilter }))} className="min-w-0 flex-1 basis-0" data-testid="todos-filter-handler">
          <option value="all">{t('todos.handlerAll')}</option>
          <option value="me">{t('todos.handler.me')}</option>
          {twinAvailable ? <option value="twin">{t('todos.handler.twin')}</option> : null}
          <option value="agent">{t('todos.handler.agent')}</option>
        </Select>
      </div>
      {multi ? (
        <div className="flex flex-wrap items-center gap-2 rounded-md border border-border bg-bg-subtle px-3 py-2 text-sm" role="toolbar" aria-label={t('todos.bulk')} data-testid="todos-bulk">
          <span>{t('todos.selectedCount', { count: checked.size })}</span>
          {(['open', 'working', 'done', 'dropped'] as const).map((s) => (
            <Button
              key={s}
              size="sm"
              disabled={checked.size === 0}
              onClick={() => {
                for (const x of flat.filter((v) => checked.has(key(v)))) void setTodoState(x, s)
                setChecked(new Set())
              }}
              data-testid={`todos-bulk-${s}`}
            >
              {t(`todos.states.${s}`)}
            </Button>
          ))}
        </div>
      ) : null}
      {orphans.length > 0 ? (
        <section className="space-y-2 rounded-md border border-warning/40 bg-warning-subtle p-3 text-sm" role="status" data-testid="todos-orphans">
          {orphans.some((o) => o.confirmed) ? <p className="font-medium">{t('todos.orphans', { count: orphans.filter((o) => o.confirmed).length })}</p> : null}
          {orphans.some((o) => !o.confirmed) ? <p className="font-medium" data-testid="todos-orphans-checking">{t('todos.orphansChecking', { count: orphans.filter((o) => !o.confirmed).length })}</p> : null}
          <ul className="space-y-1">
            {orphans.map((o) => (
              <li key={o.key} className="flex items-center gap-2">
                <span className="min-w-0 flex-1 truncate">{cleanOneLine(o.title, 80)}</span>
                <Button size="sm" onClick={() => void navigate({ to: '/todos/$node/$todo', params: { node: shortNodeId(o.nodeId, order), todo: o.id } })} data-testid="todos-orphan-open">
                  {t('todos.open')}
                </Button>
              </li>
            ))}
          </ul>
        </section>
      ) : null}
      {!hydrated ? <Spinner className="mx-auto my-8 size-6" /> : null}
      {hydrated && empty ? (
        <EmptyState icon={<ListChecks className="size-8" aria-hidden />} title={t('todos.empty')}>
          {t('todos.emptyBody')}
        </EmptyState>
      ) : null}
      {section('decide', t('todos.groups.decide'))}
      {section('review', t('todos.groups.review'))}
      {section('working', t('todos.groups.working'))}
      {section('open', t('todos.groups.open'))}
      {groups.repeat.length > 0 ? (
        <section data-testid="todos-group-repeat">
          <h2 className="text-sm">
            <button type="button" aria-expanded={repeatOpen} onClick={() => setRepeatOpen((o) => !o)} className="flex min-h-11 w-full items-center gap-2 rounded-lg px-1 text-left text-xs font-semibold tracking-wide text-fg-muted uppercase hover:bg-bg-hover" data-testid="todos-repeat-toggle">
              <ChevronRight className={cn('size-4 transition-transform', repeatOpen && 'rotate-90')} aria-hidden />
              {t('todos.groups.repeat')}
              <span className="rounded-full bg-bg-muted px-1.5 py-0.5 text-[0.6875rem] font-medium normal-case">{groups.repeat.length}</span>
            </button>
          </h2>
          {repeatOpen ? <ul className="mt-1 space-y-2">{groups.repeat.map(row)}</ul> : null}
        </section>
      ) : null}
      <section data-testid="todos-group-closed">
        <h2 className="text-sm">
          <button
            type="button"
            aria-expanded={closedExpanded}
            onClick={() => supporting.forEach((id) => setClosedExpanded(id, !closedExpanded))}
            className="flex min-h-11 w-full items-center gap-2 rounded-lg px-2 text-left text-sm text-fg-muted hover:bg-bg-hover"
            data-testid="todos-closed-toggle"
          >
            <ChevronRight className={cn('size-4 transition-transform', closedExpanded && 'rotate-90')} aria-hidden />
            <span className="font-medium">{t('todos.groups.closed')}</span>
            {closedExpanded ? <span className="rounded-full bg-bg-muted px-1.5 py-0.5 text-xs">{groups.closed.length}</span> : null}
          </button>
        </h2>
        {closedExpanded ? (
          <div className="mt-1 space-y-2">
            <ul className="space-y-2">{groups.closed.map(row)}</ul>
            {closedLoading ? <Spinner className="mx-auto size-5" /> : null}
            {closedMore && !closedLoading ? (
              <Button size="sm" onClick={() => supporting.forEach((id) => void loadClosed(id, { more: true }))} data-testid="todos-closed-more">
                {t('todos.loadMore')}
              </Button>
            ) : null}
          </div>
        ) : null}
      </section>
    </div>
  )

  return (
    <div className="flex min-h-0 flex-1 flex-col" data-testid="todos-page" data-mode={wide ? 'split' : 'single'}>
      {header}
      <TwinStatusBar className="border-b border-border px-4 py-2" />
      <div className="flex min-h-0 flex-1">
        <div className={cn('scroll-thin min-h-0 min-w-0 flex-1 overflow-y-auto', wide && 'max-w-[26rem] shrink-0 border-r border-border xl:w-[26rem] xl:flex-none')} data-testid="todos-list">
          {list}
        </div>
        {wide ? (
          // 详情跟着右半边变宽：两侧留 24px，宽屏 40px，很宽时 60px，最宽 72rem，和会话正文同一个上限，再宽行就太长了
          <div className="scroll-thin min-w-0 flex-1 overflow-y-auto px-6 py-6 lg:px-10 2xl:px-15" data-testid="todos-detail-pane">
            <div className="mx-auto max-w-6xl">{selected ? <TodoDetailPane node={selected.node} todo={selected.todo} /> : <p className="text-sm text-fg-subtle">{t('todos.pickOne')}</p>}</div>
          </div>
        ) : null}
      </div>
      {moving ? <MoveTodoDialog item={moving} open onOpenChange={(o) => !o && setMoving(null)} /> : null}
      <Dialog open={!!deleting} onOpenChange={(o) => !o && setDeleting(null)} title={t('todos.deleteTitle')} description={deleting ? t('todos.deleteBody', { title: cleanOneLine(deleting.title, 80) }) : ''} closeLabel={t('common.close')} testId="todo-delete-dialog">
        <div className="flex justify-end gap-2">
          <Button onClick={() => setDeleting(null)}>{t('common.cancel')}</Button>
          <Button
            variant="danger"
            onClick={() => {
              if (deleting) {
                // 详情里删除也是这样：删了的项不留着草稿，不然它之后会冒充「别处删了」
                useDrafts.getState().clear(draftKey(deleting.node_id, deleting.id))
                void deleteTodo(deleting.node_id, deleting.id)
              }
              setDeleting(null)
            }}
            data-testid="todo-delete-confirm"
          >
            {t('todos.delete')}
          </Button>
        </div>
      </Dialog>
    </div>
  )
}
