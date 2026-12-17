import { Fragment, useEffect, useId, useMemo, useRef, useState } from 'react'
import { useNavigate, useParams } from '@tanstack/react-router'
import { useLibraryNodes } from '@/features/flows/library/store'
import { Workflow, Flag, FolderGit2, ListPlus, ScrollText, FolderOpen, FolderPlus, GitFork, MessageSquare, MessageSquareText, Plus, Search, Server } from 'lucide-react'
import { useTranslation } from 'react-i18next'
import { useDevices } from '@/api/queries'
import { setFollowUp } from '@/features/session/actions'
import { isFollowUp } from '@/features/session/marks'
import { useContentSearch, type ContentHit } from '@/features/search/contentSearch'
import { useTwinAvailable } from '@/features/twin/store'
import { useRulesAvailable } from '@/features/rules/store'
import { useTodoAvailable } from '@/features/todos/store'
import { quickAdd } from '@/features/todos/quickAdd'
import { useCapture } from '@/features/todos/capture'
import { lockedNodes } from '@/features/unlock/nodes'
import { formatDateTime, formatRelative } from '@/lib/format'
import { describeMarkError } from '@/lib/errors'
import { cleanHintText } from '@/lib/hint'
import { shortNodeId } from '@/lib/ids'
import { isImeKey } from '@/lib/ime'
import { useCurrentNode } from '@/lib/nav'
import { useNodeFilter } from '@/lib/nodeFilter'
import { useNewProject, type NewProjectMode } from '@/stores/newProject'
import { useNodes } from '@/stores/nodes'
import { useSessions } from '@/stores/sessions'
import { toast } from '@/stores/ui'
import { cn } from '@/ui/cn'
import { Spinner } from '@/ui/Misc'
import { Dialog, DialogClose } from '@/ui/Overlay'

interface Item {
  id: string
  icon: React.ReactNode
  label: string
  hint?: string
  run: () => void
}

/** 一条会话内容的命中：选中后打开那个会话并定位到 `seq` 那条消息（spec/web.md § 9）。 */
interface HitItem {
  id: string
  hit: ContentHit
  run: () => void
}

/** 命中片段：只有 `<mark>` 里的是高亮，其余都是文本节点（片段来自会话内容，不能当 HTML，见 features/search/snippet.ts）。 */
function SnippetText({ parts }: { parts: ContentHit['snippet'] }) {
  return (
    <>
      {parts.map((p, i) =>
        p.mark ? (
          <mark key={i} className="rounded-sm bg-warning-subtle px-0.5 font-medium text-fg">
            {p.text}
          </mark>
        ) : (
          <Fragment key={i}>{p.text}</Fragment>
        ),
      )}
    </>
  )
}

/** 结果数停稳这么久之后才播报一次：边打字边播会盖过读屏念出的输入。 */
const ANNOUNCE_DELAY_MS = 700

/**
 * ⌘K：按标题搜本地已知的会话、项目、节点，执行「新建会话」「新建项目」「克隆仓库」「关联已有目录」；
 * 输入够长（≥ 2 个字符）时还对左栏勾选的在线节点做会话内容的全文搜索（daemon 的 `session.search`），命中单独成一组。
 * 键盘：↑ ↓ 在所有结果里移动，Enter 打开选中的那条（默认第一条），Esc 关闭。
 * 无障碍结构是 combobox + listbox：焦点一直在输入框里，选中项靠 `aria-activedescendant` 指给读屏，结果数停手后播报一次。
 */
export function CommandPalette({ open, onOpenChange }: { open: boolean; onOpenChange: (v: boolean) => void }) {
  const { t, i18n } = useTranslation()
  const navigate = useNavigate()
  const { nodeId } = useCurrentNode()
  const currentSession = useParams({ strict: false }).session
  const nodes = useNodes((s) => s.byId)
  const order = useNodes((s) => s.order)
  const sessions = useSessions((s) => s.list)
  const { selected } = useNodeFilter()
  const flowsAvailable = useLibraryNodes().length > 0
  const rulesAvailable = useRulesAvailable()
  const twinAvailable = useTwinAvailable()
  const devices = useDevices()
  const [q, setQ] = useState('')
  const [activeId, setActiveId] = useState<string | null>(null)
  const idBase = useId()
  const resultsRef = useRef<HTMLDivElement>(null)
  const search = useContentSearch(q, open)

  // 关掉（点了某一项、Esc、再按一次 ⌘K）之后下次从空白开始：不留着旧的查询去重新搜一遍
  useEffect(() => {
    if (!open) {
      setQ('')
      setActiveId(null)
    }
  }, [open])

  const items = useMemo<Item[]>(() => {
    const out: Item[] = []
    const go = (fn: () => void) => () => {
      onOpenChange(false)
      setQ('')
      fn()
    }
    // 在会话页里：标 / 取消「完成后提醒」（spec/web.md § 4.6.1）
    const cur = currentSession ? sessions[currentSession] : undefined
    if (cur && !cur.archived && nodes[cur.node_id]?.conn === 'ready') {
      const marked = isFollowUp(cur)
      out.push({
        id: 'follow-up',
        icon: <Flag className="size-4" />,
        label: marked ? t('followUp.unmark') : t('followUp.mark'),
        hint: cur.title || undefined,
        run: go(() => void setFollowUp(cur.node_id, cur.id, !marked).catch((e: unknown) => toast.error(describeMarkError(e, t)))),
      })
    }
    if (nodeId) {
      const param = shortNodeId(nodeId, order)
      out.push({ id: 'new', icon: <Plus className="size-4" />, label: t('palette.newSession'), run: go(() => void navigate({ to: '/n/$node/new', params: { node: param } })) })
      const newProject = (mode: NewProjectMode) => go(() => useNewProject.getState().open({ nodeId, mode, then: 'project', pickNode: true }))
      out.push({ id: 'new-project', icon: <FolderPlus className="size-4" />, label: t('project.new'), run: newProject('empty') })
      out.push({ id: 'clone-project', icon: <GitFork className="size-4" />, label: t('project.newClone'), run: newProject('clone') })
      out.push({ id: 'link-project', icon: <FolderOpen className="size-4" />, label: t('project.openExisting'), run: newProject('existing') })
      for (const p of nodes[nodeId]?.projects ?? [])
        out.push({ id: `p-${p.name}`, icon: <FolderGit2 className="size-4" />, label: p.name, hint: t('palette.project'), run: go(() => void navigate({ to: '/n/$node/p/$project', params: { node: param, project: p.name } })) })
    }
    if (twinAvailable) out.push({ id: 'twin', icon: <Server className="size-4" />, label: t('twin.title'), hint: 'G A', run: go(() => void navigate({ to: '/twin' })) })
    if (flowsAvailable) out.push({ id: 'flows', icon: <Workflow className="size-4" />, label: t('flows.title'), run: go(() => void navigate({ to: '/flows' })) })
    if (rulesAvailable) out.push({ id: 'rules', icon: <ScrollText className="size-4" />, label: t('palette.rules'), run: go(() => void navigate({ to: '/rules' })) })
    for (const id of order) {
      const n = nodes[id]
      if (n) out.push({ id: `n-${id}`, icon: <Server className="size-4" />, label: n.name, hint: t('palette.node'), run: go(() => void navigate({ to: '/n/$node', params: { node: shortNodeId(id, order) } })) })
    }
    for (const s of Object.values(sessions).sort((a, b) => b.updated_at_ms - a.updated_at_ms)) {
      out.push({
        id: `s-${s.id}`,
        icon: <MessageSquare className="size-4" />,
        label: s.title || s.id,
        hint: s.project ?? t('palette.scratch'),
        run: go(() => void navigate({ to: '/n/$node/s/$session', params: { node: shortNodeId(s.node_id, order), session: s.id } })),
      })
    }
    return out
  }, [nodeId, currentSession, nodes, order, sessions, navigate, onOpenChange, t, flowsAvailable, rulesAvailable, twinAvailable])

  // 第一行始终是「记到清单：<输入的文字>」（spec/web.md § 4.12.1）：不管输入什么都在，不参与过滤；输入为空时打开记一项的输入条
  const addTodoItem = useMemo<Item>(() => {
    const text = q.trim()
    return {
      id: 'add-todo',
      icon: <ListPlus className="size-4" />,
      label: text ? t('palette.addTodo', { text: [...text.split('\n')[0]!].slice(0, 80).join('') }) : t('palette.addTodoEmpty'),
      run: () => {
        onOpenChange(false)
        setQ('')
        if (text) void quickAdd(q)
        else useCapture.getState().openCapture()
      },
    }
  }, [q, t, onOpenChange])
  const todoAvailable = useTodoAvailable()
  const matches = useMemo(() => {
    const needle = q.trim().toLowerCase()
    return (needle ? items.filter((i) => i.label.toLowerCase().includes(needle) || i.hint?.toLowerCase().includes(needle)) : items).slice(0, 30)
  }, [items, q])
  // 没有节点支持清单时不提供「记到清单」（spec/daemon.md § 21.3：客户端不给不支持的节点显示入口）
  const filtered = useMemo(() => (todoAvailable ? [addTodoItem, ...matches] : matches), [todoAvailable, addTodoItem, matches])

  const hitItems = useMemo<HitItem[]>(
    () =>
      search.hits.map((hit) => ({
        id: `h-${hit.key}`,
        hit,
        run: () => {
          onOpenChange(false)
          setQ('')
          void navigate({ to: '/n/$node/s/$session', params: { node: shortNodeId(hit.nodeId, order), session: hit.sessionId }, search: { seq: hit.seq } })
        },
      })),
    [search.hits, order, navigate, onOpenChange],
  )

  // ↑ ↓ 在本地结果和内容命中之间移动；还没动过（或选中的那条没了）就是第一条
  const selectable = useMemo<Array<{ id: string; run: () => void }>>(() => [...filtered, ...hitItems], [filtered, hitItems])
  // 没动过时默认选中第一条真正的结果（不是「记到清单」那一行：敲个字按 Enter 不该悄悄记下一项；要记用 ⌘Enter 或 ↑ 选那一行）
  // 没有别的结果（输入没有匹配的、内容命中还没到）时没有默认选中：Enter 什么都不做，记到清单只能先用 ↑ ↓ 移到那一行或按 ⌘Enter
  const active = selectable.find((r) => r.id === activeId) ?? selectable.find((r) => r.id !== 'add-todo')
  const domId = (id: string): string => `${idBase}-${id}`

  const nodeName = (id: string): string => cleanHintText(nodes[id]?.name) || id.slice(0, 8)
  const list = new Intl.ListFormat(i18n.language, { style: 'long', type: 'conjunction' })
  // 没搜的节点：勾选了但不在线的，加上账号下这个浏览器还没解锁的（它们不在勾选里，也搜不了）
  const notSearched = [...search.skipped.map(nodeName), ...lockedNodes(devices.data, order).map((n) => cleanHintText(n.name) || n.id.slice(0, 8))]
  const succeeded = search.searched - search.failed.length
  const tooShort = [...q.trim()].length === 1

  // 结果数（不算「记到清单」那一行）：停稳之后才写进播报区域，没输入时不播
  const countText = q.trim() ? t('palette.resultCount', { count: matches.length + hitItems.length }) : ''
  const [announced, setAnnounced] = useState('')
  useEffect(() => {
    const id = setTimeout(() => setAnnounced(countText), ANNOUNCE_DELAY_MS)
    return () => clearTimeout(id)
  }, [countText])

  const onKeyDown = (e: React.KeyboardEvent<HTMLInputElement>): void => {
    // 输入法选词时的 ↑ ↓ Enter 属于输入法
    if (isImeKey(e)) return
    if ((e.key === 'ArrowDown' || e.key === 'ArrowUp') && selectable.length > 0) {
      e.preventDefault()
      const at = Math.max(0, selectable.findIndex((r) => r.id === active?.id))
      const next = selectable[(at + (e.key === 'ArrowDown' ? 1 : selectable.length - 1)) % selectable.length]!
      setActiveId(next.id)
      // 选项不可聚焦、列表区域也不在 Tab 顺序里：移到最后一条时滚到底，下面的提示（没搜的节点、失败）也能看到
      const results = resultsRef.current
      if (results && next === selectable.at(-1)) results.scrollTop = results.scrollHeight
      else document.getElementById(domId(next.id))?.scrollIntoView({ block: 'nearest' })
    } else if (e.key === 'Enter' && (e.metaKey || e.ctrlKey)) {
      // ⌘Enter：把输入的文字记成一项（没输入就什么都不做）
      e.preventDefault()
      if (q.trim() && todoAvailable) addTodoItem.run()
    } else if (e.key === 'Enter') {
      active?.run()
    }
  }

  // 选中项只用底色，和菜单的高亮一样（bg-hover）；强制颜色模式下底色被系统统一掉，另画 1px 描边
  const rowClass = (id: string): string => cn('flex w-full cursor-pointer rounded-md px-2 text-sm', active?.id === id && 'bg-bg-hover forced-colors:outline forced-colors:-outline-offset-1')
  // 图标槽固定宽度：图标大小不一（会话、项目、节点）时文字照样对齐；内容命中的片段按它缩进
  const iconSlot = 'inline-icons flex w-5 shrink-0 justify-center text-fg-subtle'
  const optionProps = (id: string, run: () => void) => ({
    id: domId(id),
    role: 'option' as const,
    'aria-selected': active?.id === id,
    onClick: run,
    // 点选项不把焦点从输入框拿走（选项本身不可聚焦）
    onMouseDown: (e: React.MouseEvent) => e.preventDefault(),
    onMouseMove: () => id !== 'add-todo' && setActiveId(id),
  })
  const listId = `${idBase}-list`
  const groupLabelId = `${idBase}-content`
  // 「会话内容」这一组的标题：有命中时在 listbox 里给那一组起名字，还没有命中时只是列表下面的一行字
  const contentHeader = (id?: string) => (
    <div id={id} className="px-2 pt-3 pb-1 text-xs font-semibold tracking-wide text-fg-muted uppercase" data-testid="palette-content-group">
      {t('palette.content')}
    </div>
  )

  return (
    <Dialog open={open} onOpenChange={onOpenChange} title={t('palette.title')} hideTitle bare size="lg" placement="top" className="flex flex-col">
      {/* 输入行：搜索图标、输入框、关闭按钮（触屏上没有 Esc，关闭按钮一直看得见）。输入框一直有焦点，
          焦点的指示是光标和这一行底下的分隔线变成强调色，不画整圈描边 */}
      <div className="relative flex shrink-0 items-center gap-2 pr-3 pl-4">
        <Search className="size-4 shrink-0 text-fg-subtle" aria-hidden />
        <input
          autoFocus
          autoComplete="off"
          value={q}
          onChange={(e) => {
            setQ(e.target.value)
            setActiveId(null)
          }}
          placeholder={t('palette.placeholder')}
          aria-label={t('palette.placeholder')}
          role="combobox"
          aria-expanded={selectable.length > 0}
          aria-controls={listId}
          aria-autocomplete="list"
          aria-activedescendant={active ? domId(active.id) : undefined}
          onKeyDown={onKeyDown}
          className="peer h-12 min-w-0 flex-1 bg-transparent text-base text-fg outline-none placeholder:text-fg-subtle focus-visible:outline-none"
        />
        <DialogClose label={t('common.close')} />
        <span
          aria-hidden
          className="pointer-events-none absolute inset-x-0 bottom-0 h-px bg-border peer-focus:bg-accent forced-colors:bg-[GrayText] forced-colors:forced-color-adjust-none forced-colors:peer-focus:bg-[Highlight]"
        />
      </div>
      <div ref={resultsRef} className="scroll-thin max-h-[min(26rem,60dvh)] space-y-0.5 overflow-y-auto p-2" data-testid="palette-results">
        {/* listbox 里只有选项（和带名字的一组内容命中）；提示文字放在它外面 */}
        <div role="listbox" id={listId} aria-label={t('palette.results')} className="space-y-0.5">
          {filtered.map((i) => (
            <div key={i.id} className={cn(rowClass(i.id), 'min-h-control items-center gap-2 py-1')} {...optionProps(i.id, i.run)}>
              <span className={iconSlot}>{i.icon}</span>
              <span className="min-w-0 flex-1 truncate">{i.label}</span>
              {i.hint ? <span className="max-w-[40%] shrink-0 truncate text-right text-xs text-fg-muted">{i.hint}</span> : null}
            </div>
          ))}
          {search.active && hitItems.length > 0 ? (
            <div role="group" aria-labelledby={groupLabelId} className="space-y-0.5">
              {contentHeader(groupLabelId)}
              {hitItems.map(({ id, hit, run }) => (
                <div key={id} className={cn(rowClass(id), 'flex-col gap-0.5 py-1.5')} data-testid="palette-hit" {...optionProps(id, run)}>
                  <span className="flex w-full items-center gap-2">
                    <span className={iconSlot}>
                      <MessageSquareText className="size-4" aria-hidden />
                    </span>
                    <span className="min-w-0 flex-1 truncate font-medium">{hit.title || hit.sessionId}</span>
                    {selected.length > 1 ? (
                      <span className="max-w-[35%] shrink-0 truncate text-xs text-fg-muted" data-testid="palette-hit-node">
                        {nodeName(hit.nodeId)}
                      </span>
                    ) : null}
                    <time className="shrink-0 text-right text-xs text-fg-muted" dateTime={new Date(hit.tsMs).toISOString()} title={formatDateTime(hit.tsMs, i18n.language)}>
                      {formatRelative(hit.tsMs, i18n.language)}
                    </time>
                  </span>
                  <span className="line-clamp-2 w-full break-words pl-7 text-xs text-fg-muted" data-testid="palette-hit-snippet">
                    <SnippetText parts={hit.snippet} />
                  </span>
                </div>
              ))}
            </div>
          ) : null}
        </div>
        {matches.length === 0 && !search.active ? <p className="px-2 py-6 text-center text-sm text-fg-muted">{t('palette.empty')}</p> : null}
        {search.active ? (
          <>
            {hitItems.length === 0 ? contentHeader() : null}
            {/* 「正在搜索」只是过渡状态，不播报；结果数由下面的播报区域说 */}
            {search.searching ? (
              <p className="flex items-center gap-2 px-2 py-2 text-xs text-fg-muted" data-testid="palette-searching">
                <Spinner className="size-3.5" />
                {t('palette.searching')}
              </p>
            ) : succeeded > 0 && search.hits.length === 0 ? (
              <p role="status" className="px-2 py-2 text-xs text-fg-muted" data-testid="palette-no-content-match">
                {t('palette.noContentMatch')}
              </p>
            ) : null}
            {!search.searching && search.failed.length > 0 ? (
              <p role="status" className="px-2 py-1 text-xs text-danger" data-testid="palette-failed">
                {t('palette.failed', { names: list.format(search.failed.map(nodeName)) })}
              </p>
            ) : null}
            {notSearched.length > 0 ? (
              <p className="px-2 py-1 text-xs text-fg-muted" data-testid="palette-skipped">
                {t('palette.skipped', { names: list.format(notSearched) })}
              </p>
            ) : null}
          </>
        ) : tooShort ? (
          <p className="px-2 py-2 text-xs text-fg-muted" data-testid="palette-min-chars">
            {t('palette.minChars')}
          </p>
        ) : null}
      </div>
      <p role="status" className="sr-only" data-testid="palette-announce">
        {announced}
      </p>
    </Dialog>
  )
}
