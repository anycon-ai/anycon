import { useLibraryNodes } from '@/features/flows/library/store'
import { createContext, Fragment, useContext, useMemo, useState, type HTMLAttributes, type ReactNode } from 'react'
import { RadioGroup } from 'radix-ui'
import { Link, useNavigate, useParams, useRouterState } from '@tanstack/react-router'
import { useQueryClient } from '@tanstack/react-query'
import { Activity, Bell, Blend, ChevronDown, ChevronRight, CornerDownRight, Flag, FolderPlus, Inbox, LifeBuoy, List, ListChecks, LogOut, Plus, Rows2, ScanLine, ScrollText, Search, Settings, Shield, Trash2, User, Workflow } from 'lucide-react'
import { useTranslation } from 'react-i18next'
import { useMe } from '@/api/queries'
import { describeError } from '@/lib/errors'
import { resetClientState, signOut as signOutOfHub } from '@/app/session'
import { useCameraAvailable } from '@/features/approve/useCameraAvailable'
import { HelpDialog } from '@/features/help/HelpDialog'
import { displayStatus, groupNodeSessions, isWorking, type NodeProjectGroup, type SessionDisplayStatus } from '@/features/session/group'
import { useInboxNowCount } from '@/features/inbox/useInbox'
import { nestSessions } from '@/features/session/origin'
import { useCapture } from '@/features/todos/capture'
import { useTwinSummary } from '@/features/twin/Parts'
import { useTwinAvailable } from '@/features/twin/store'
import { useRulesAvailable } from '@/features/rules/store'
import { isRepeatSource } from '@/features/todos/source'
import { useTodoAvailable, useTodos } from '@/features/todos/store'
import { useOpenTodoCount } from '@/features/todos/useOpenTodoCount'
import { isFollowUp, isUnread } from '@/features/session/marks'
import { useEnroll } from '@/stores/enroll'
import { shortNodeId } from '@/lib/ids'
import { useNodeFilter } from '@/lib/nodeFilter'
import { isPulsingStatus, SessionDot, UnreadDot } from './StatusDot'
import { AgentGlyph } from './AgentGlyph'
import { CompactTime } from './CompactTime'
import { useAgentLabel } from '@/features/session/agentLabel'
import { useHub } from '@/stores/hub'
import { useNewProject } from '@/stores/newProject'
import { useNodes } from '@/stores/nodes'
import { usePrefs } from '@/stores/prefs'
import { useSessions, type SessionItem } from '@/stores/sessions'
import { toast } from '@/stores/ui'
import { Button } from '@/ui/Button'
import { cn } from '@/ui/cn'
import { navHere, navPress, navRow } from '@/ui/navRow'
import { Menu, MenuContent, MenuItem, MenuLabel, MenuSeparator, MenuTrigger } from '@/ui/Menu'
import { Chip } from '@/ui/Misc'
import { DialogClose } from '@/ui/Overlay'
import { Logo } from './Logo'
import { SpaceSwitcher } from './SpaceSwitcher'
import { RemoveDeviceDialog } from './RemoveDeviceDialog'
import { SignOutDialog } from './SignOutDialog'

const RECENT_PER_PROJECT = 5

/** 混用多种 agent 时用图标区分：单行在标题前，双行在第二行的模型前（同一个模型可能跑在不同的 agent 里）。 */
const MixedAgentsContext = createContext(false)

/**
 * 「新建项目」默认建在哪个节点：页面当前所在的节点（在勾选里的话），否则第一个勾选的；对话框里还能换。
 * 没有可建的节点时返回 undefined。
 */
function useNewProjectAction(nodeId: string | undefined, selected: string[], onNavigate?: () => void): (() => void) | undefined {
  const target = nodeId && selected.includes(nodeId) ? nodeId : selected[0]
  if (!target) return undefined
  return () => {
    onNavigate?.()
    useNewProject.getState().open({ nodeId: target, mode: 'empty', then: 'project', pickNode: true })
  }
}

function isWaiting(s: SessionItem): boolean {
  return s.pending_permissions > 0 || s.status === 'waiting_permission'
}

/** 一行上和标注有关的两个字段：未读小红点、是否标了「完成后提醒」。 */
function marksOf(s: SessionItem): { unread: boolean; followUp?: true } {
  return { unread: isUnread(s), ...(isFollowUp(s) ? { followUp: true as const } : {}) }
}

/** `SessionRow` 里从会话本身取的那些字段。 */
function rowOf(s: SessionItem) {
  return { nodeId: s.node_id, id: s.id, title: s.title, agent: s.agent, model: s.settings.model, at: s.updated_at_ms, status: displayStatus(s), pending: s.pending_permissions, branch: s.worktree?.branch, ...marksOf(s) }
}

/**
 * 进行中的会话（只算勾选的节点），最近的在前：左栏「Recent」分组，省得挨个项目去找。
 * 「进行中」和项目页的筛选同一个口径（`isWorking`：主 turn 在跑，或者还有后台任务）；等审批的会话在「待处理」页里，这里不重复列。
 * 子会话不单独占行（[`nestSessions`]）：父会话自己或任何一个子会话在干活，父会话这一行就在，`childrenRunning` 是在干活的子会话数。
 */
function useRecentSessions(selected: string[], enabled: boolean): { session: SessionItem; childrenRunning: number }[] {
  const list = useSessions((s) => s.list)
  return useMemo(() => {
    if (!enabled) return []
    const { top, children } = nestSessions(Object.values(list).filter((x) => selected.includes(x.node_id)))
    return top
      .flatMap((session) => {
        if (isWaiting(session)) return []
        const running = (children.get(session.id) ?? []).filter((x) => isWorking(x) && !isWaiting(x))
        if (!isWorking(session) && running.length === 0) return []
        const at = Math.max(session.updated_at_ms, ...running.map((x) => x.updated_at_ms))
        return [{ session, childrenRunning: running.length, at }]
      })
      .sort((a, b) => b.at - a.at)
  }, [list, selected, enabled])
}

/** 钉住 / 取消钉住宽屏左栏的按钮：钉住时常驻占位，没钉住时收成窄条、悬停浮出（见 AppShell）。`className` 给尺寸（`size-*`）。 */
function PinButton({ pinned, onToggle, className }: { pinned: boolean; onToggle: () => void; className: string }) {
  const { t } = useTranslation()
  const label = pinned ? t('sidebar.unpinSidebar') : t('sidebar.pinSidebar')
  return (
    <button type="button" aria-label={label} title={label} aria-pressed={pinned} className={cn('grid shrink-0 place-items-center rounded-md text-fg-subtle hover:bg-bg-hover hover:text-fg', press, coarse44, className)} onClick={onToggle} data-testid="sidebar-pin">
      <SidebarPinIcon pinned={pinned} />
    </button>
  )
}

/** 左栏图标：轮廓与 lucide 的 PanelLeft 一致；钉住时左栏涂实，没钉住时只画分隔线。 */
function SidebarPinIcon({ pinned }: { pinned: boolean }) {
  return (
    <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={2} strokeLinecap="round" strokeLinejoin="round" className="size-4" aria-hidden>
      {pinned ? <path d="M9 3H5a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h4z" fill="currentColor" /> : null}
      <rect width="18" height="18" x="3" y="3" rx="2" />
      <path d="M9 3v18" />
    </svg>
  )
}

/**
 * `nodeId`：外壳的当前节点（`activeNodeOf`：页面所在的节点，不在节点上时是上次打开的、勾选里的那台），新建项目的默认节点
 * 用它；左栏显示哪些节点由下拉里的勾选决定。
 * `pin`：宽屏左栏才传，Logo 旁边多一个钉住 / 取消钉住按钮。
 * 自上而下：Logo、节点过滤（空间切换）和搜索、导航（「待处理」「清单」，它们只算勾选的节点，所以放在过滤器下面）、会话树、
 * Twin 入口（Twin、规则和流程的入口，带 Twin 的状态）、账号菜单。手机上同一个左栏放在抽屉里（`onNavigate` 关抽屉）。
 * `drawer`：在手机的抽屉里。内容和顺序不变，只少占固定的高度，让会话树多滚一些（ADR-88）：没有 Logo 那一行，关闭按钮放进节点过滤
 * 那一排；导航和会话树一起滚；Twin 入口和账号菜单合成一行。必须渲染在 `Drawer ownClose` 里（关闭按钮是 Radix 的）。
 */
export function Sidebar({ nodeId, onNavigate, onSearch, pin, drawer }: { nodeId: string | undefined; onNavigate?: () => void; onSearch?: () => void; pin?: { pinned: boolean; onToggle: () => void }; drawer?: boolean }) {
  const { t } = useTranslation()
  if (drawer) {
    return (
      <div className="flex h-full min-h-0 flex-col bg-bg-subtle" data-testid="sidebar">
        <SpaceRow nodeId={nodeId} onNavigate={onNavigate} onSearch={onSearch} className="border-b border-border pt-3" end={<DialogClose label={t('common.close')} className="self-center" />} />
        {/* 抽屉每次打开都重新挂载、从顶上开始，所以导航和它的个数一打开总看得见，往下滚时才让出位置 */}
        <div className="scroll-thin min-h-0 flex-1 overflow-y-auto pt-2" data-testid="sidebar-scroll">
          <SidebarNav onNavigate={onNavigate} />
          <SessionTree nodeId={nodeId} onNavigate={onNavigate} />
        </div>
        <DrawerFooter onNavigate={onNavigate} />
      </div>
    )
  }
  return (
    <div className="flex h-full min-h-0 flex-col bg-bg-subtle" data-testid="sidebar">
      {/* 细指针下这一行和顶栏一样高（--header-h），下沿和右边顶栏的分隔线对齐 */}
      <div className="flex items-center gap-2 px-3 pb-2 pt-3 pointer-fine:h-header pointer-fine:py-0">
        <Link to="/" onClick={onNavigate} className="mr-auto rounded-md px-1 py-1">
          <Logo />
        </Link>
        {pin ? <PinButton pinned={pin.pinned} onToggle={pin.onToggle} className="size-7" /> : null}
      </div>
      <SpaceRow nodeId={nodeId} onNavigate={onNavigate} onSearch={onSearch} />
      <SidebarNav onNavigate={onNavigate} />
      <SessionTree nodeId={nodeId} onNavigate={onNavigate} className="scroll-thin min-h-0 flex-1 overflow-y-auto" />
      <TwinBar onNavigate={onNavigate} />
      <AccountFooter onNavigate={onNavigate} />
    </div>
  )
}

/** 粗指针（触屏）上的小图标按钮放大到 44px。 */
const coarse44 = '[@media(pointer:coarse)]:size-11'
const press = navPress
const here = navHere
const row = navRow

/** 顶层导航：待处理、清单（旁边是「记一项」）。触屏上每行至少 44px 高。 */
function SidebarNav({ onNavigate }: { onNavigate?: () => void }) {
  const { t } = useTranslation()
  const count = useInboxNowCount()
  const todoCount = useOpenTodoCount()
  const todoAvailable = useTodoAvailable()
  const openCapture = useCapture((s) => s.openCapture)
  const singleKeys = usePrefs((s) => s.singleKeyShortcuts)
  const path = useRouterState({ select: (s) => s.location.pathname })
  const current = path === '/inbox'
  const todosHere = path === '/todos' || path.startsWith('/todos/')
  return (
    <nav className="space-y-0.5 px-2 pb-2" aria-label={t('sidebar.nav')} data-testid="sidebar-nav">
      <Link
        to="/inbox"
        onClick={onNavigate}
        aria-current={current ? 'page' : undefined}
        aria-label={count > 0 ? t('inbox.navLabel', { count }) : t('inbox.title')}
        data-testid="sidebar-inbox"
        className={cn(row, current && here)}
      >
        <Inbox className="size-4 shrink-0 text-fg-muted" aria-hidden />
        <span className="min-w-0 flex-1 truncate">{t('inbox.title')}</span>
        {count > 0 ? (
          <span className="rounded-full bg-warning-subtle px-2 py-0.5 text-xs font-medium text-warning" data-testid="sidebar-inbox-count" aria-hidden>
            {count}
          </span>
        ) : null}
      </Link>
      {todoAvailable ? (
      <div className="flex items-center gap-1">
        <Link
          to="/todos"
          onClick={onNavigate}
          aria-current={todosHere ? 'page' : undefined}
          aria-label={todoCount > 0 ? t('todos.navLabel', { count: todoCount }) : t('todos.title')}
          data-testid="sidebar-todos"
          className={cn(row, 'min-w-0 flex-1', todosHere && here)}
        >
          <ListChecks className="size-4 shrink-0 text-fg-muted" aria-hidden />
          <span className="min-w-0 flex-1 truncate">{t('todos.title')}</span>
          {todoCount > 0 ? (
            <span className="rounded-full bg-bg-muted px-2 py-0.5 text-xs font-medium text-fg-muted" data-testid="sidebar-todos-count" aria-hidden>
              {todoCount}
            </span>
          ) : null}
        </Link>
        <button type="button" onClick={() => { onNavigate?.(); openCapture() }} aria-label={t('todos.addTitle')} title={singleKeys ? `${t('todos.addTitle')} (C)` : t('todos.addTitle')} className={cn('grid size-7 shrink-0 place-items-center rounded-md text-fg-subtle hover:bg-bg-hover hover:text-fg', press, coarse44)} data-testid="sidebar-capture">
          <Plus className="size-4" aria-hidden />
        </button>
      </div>
      ) : null}
    </nav>
  )
}

/**
 * 左栏底部的 Twin 入口：Twin、规则和流程用同一排标签（`TwinRulesTabs`），不各占一行导航。
 * 有节点支持 Twin 时点了去 Twin 页，第二行是勾选节点合起来的状态（处理中、等你、是否暂停）；只支持规则时这一行就是「规则」。
 * 没有节点支持时不显示（`useTwinEntryAvailable`）。在这几页上标 `aria-current`。
 */
function TwinEntry({ onNavigate, className }: { onNavigate?: () => void; className?: string }) {
  const { t } = useTranslation()
  const twin = useTwinAvailable()
  const rules = useRulesAvailable()
  const summary = useTwinSummary()
  const path = useRouterState({ select: (s) => s.location.pathname })
  const current = path === '/flows' || path.startsWith('/flows/') || path === '/rules' || path === '/twin' || path.startsWith('/twin/')
  // Twin 有自己的图标（Blend：两个交叠的圆），不和 agent 共用 Bot（web/DESIGN.md「品牌与图标」）
  const Icon = twin ? Blend : rules ? ScrollText : Workflow
  return (
    <Link to={twin ? '/twin' : rules ? '/rules' : '/flows'} onClick={onNavigate} aria-current={current ? 'page' : undefined} data-testid="sidebar-twin" className={cn(row, current && here, className)}>
      <Icon className="size-4 shrink-0 text-fg-muted" aria-hidden />
      <span className="min-w-0 flex-1">
        <span className="block truncate">{twin ? t('twin.title') : rules ? t('rules.title') : t('flows.title')}</span>
        {twin && summary ? (
          <span className="block truncate text-xs font-normal text-fg-muted" data-testid="sidebar-twin-summary">
            {summary.text}
            {summary.unreachable ? ` · ${summary.unreachable}` : ''}
          </span>
        ) : null}
      </span>
    </Link>
  )
}

/** 勾选的节点里有没有支持 Twin、规则或流程的：都没有就不放 Twin 入口。 */
function useTwinEntryAvailable(): boolean {
  const twin = useTwinAvailable()
  const rules = useRulesAvailable()
  const flows = useLibraryNodes().length > 0
  return twin || rules || flows
}

/** 桌面左栏里 Twin 入口自己占一行，在账号菜单上面。 */
function TwinBar({ onNavigate }: { onNavigate?: () => void }) {
  if (!useTwinEntryAvailable()) return null
  return (
    <div className="border-t border-border px-2 py-2" data-testid="sidebar-twin-bar">
      <TwinEntry onNavigate={onNavigate} />
    </div>
  )
}

/** 手机抽屉的最后一行：左边是 Twin 入口，右边是账号头像（名字和设备挪到菜单顶上）。没有 Twin 入口时就是完整的账号菜单那一行。 */
function DrawerFooter({ onNavigate }: { onNavigate?: () => void }) {
  if (!useTwinEntryAvailable()) return <AccountFooter onNavigate={onNavigate} />
  return (
    <div className="flex items-center gap-1 border-t border-border p-2 pb-safe-2" data-testid="sidebar-twin-bar">
      <TwinEntry onNavigate={onNavigate} className="min-w-0 flex-1" />
      <AccountMenu onNavigate={onNavigate} compact />
    </div>
  )
}

/** Logo 下面的一排：节点过滤（空间切换）、新建项目、搜索。手机抽屉里它是第一排，`end` 是排在最后的关闭按钮。 */
function SpaceRow({ nodeId, onNavigate, onSearch, className, end }: { nodeId: string | undefined; onNavigate?: () => void; onSearch?: () => void; className?: string; end?: ReactNode }) {
  const { t } = useTranslation()
  const order = useNodes((s) => s.order)
  const { selected } = useNodeFilter()
  const newProject = useNewProjectAction(nodeId, selected, onNavigate)
  return (
    <div className={cn('flex items-stretch gap-2 px-3 pb-2', className)}>
      <div className="min-w-0 flex-1">
        <SpaceSwitcher onNavigate={onNavigate} />
      </div>
      {newProject ? (
        <Button variant="outline" size="icon" className="!h-auto !w-10" aria-label={t('project.new')} title={t('project.new')} onClick={newProject} data-testid="sidebar-new-project-button">
          <FolderPlus className="size-4" />
        </Button>
      ) : null}
      {onSearch && order.length > 0 ? (
        <Button variant="outline" size="icon" className="!h-auto !w-10" aria-label={t('sidebar.search')} onClick={onSearch}>
          <Search className="size-4" />
        </Button>
      ) : null}
      {end}
    </div>
  )
}

const sessionFilterButton = cn(
  'relative grid h-full w-8 place-items-center rounded-sm text-fg-muted hover:bg-bg-hover hover:text-fg aria-checked:text-accent-text [@media(pointer:coarse)]:w-11',
  press,
)

function SessionViewControls() {
  const { t } = useTranslation()
  const activeOnly = usePrefs((s) => s.sidebarActiveOnly)
  const details = usePrefs((s) => s.sidebarDetails)
  const set = usePrefs((s) => s.set)
  return (
    <div className="mx-1 mb-1.5 flex items-center justify-between border-b border-border">
      <RadioGroup.Root
        orientation="horizontal"
        aria-label={t('sidebar.filter')}
        value={activeOnly ? 'active' : 'all'}
        onValueChange={(value) => set({ sidebarActiveOnly: value === 'active' })}
        className="flex h-10 gap-1 [@media(pointer:coarse)]:h-12"
      >
        {[
          { value: 'all', icon: List, label: t('sidebar.all') },
          { value: 'active', icon: Activity, label: t('sidebar.active'), title: t('sidebar.activeHint') },
        ].map(({ value, icon: Icon, label, title }) => (
          <RadioGroup.Item key={value} value={value} aria-label={label} title={title ?? label} className={sessionFilterButton}>
            <Icon className="size-4" aria-hidden />
            <RadioGroup.Indicator className="absolute inset-x-1 -bottom-px rounded-full border-b-2 border-current forced-colors:border-[Highlight]" />
          </RadioGroup.Item>
        ))}
      </RadioGroup.Root>
      <button
        type="button"
        aria-label={t('sidebar.details')}
        title={t('sidebar.details')}
        aria-pressed={details}
        onClick={() => set({ sidebarDetails: !details })}
        className={cn('grid size-8 shrink-0 place-items-center rounded-md text-fg-muted hover:bg-bg-hover aria-pressed:bg-accent-subtle aria-pressed:text-accent-text forced-colors:aria-pressed:outline', coarse44, press)}
      >
        <Rows2 className="size-4" aria-hidden />
      </button>
    </div>
  )
}

/** 在原分组下展开其余项目或会话。只在当前视图里记住展开状态。 */
function OtherItems({ label, children }: { label: string; children: () => ReactNode }) {
  const [open, setOpen] = useState(false)
  const Arrow = open ? ChevronDown : ChevronRight
  return (
    <div>
      <button type="button" aria-expanded={open} onClick={() => setOpen(!open)} className={cn('flex min-h-7 w-full items-center gap-1 rounded-md px-2 text-xs text-fg-muted hover:bg-bg-hover hover:text-fg [@media(pointer:coarse)]:min-h-11', press)}>
        <Arrow className="size-3.5 shrink-0" aria-hidden />
        {label}
      </button>
      {open ? children() : null}
    </div>
  )
}

/**
 * 会话树：左栏的中间部分。桌面上占满剩下的高度、自己滚动（`className`）；手机抽屉里和导航一起滚，由外面的容器滚。
 * Recent、项目树（带「完成后提醒」小旗和未读小红点）、临时会话照旧。
 */
function SessionTree({ nodeId, onNavigate, className }: { nodeId: string | undefined; onNavigate?: () => void; className?: string }) {
  const { t } = useTranslation()
  const nodes = useNodes((s) => s.byId)
  const order = useNodes((s) => s.order)
  const list = useSessions((s) => s.list)
  const params = useParams({ strict: false }) as { node?: string; session?: string; project?: string }
  const { selected } = useNodeFilter()
  const newProject = useNewProjectAction(nodeId, selected, onNavigate)
  const paramOf = (id: string): string => shortNodeId(id, order)
  // 勾了多个节点时，项目行和 Recent 行要标出各自属于哪个节点
  const nodeLabel = (id: string): string | undefined => (selected.length > 1 ? nodes[id]?.name : undefined)

  const grouped = useMemo(
    () =>
      groupNodeSessions(
        selected.map((id) => ({ id, projects: nodes[id]?.projects ?? [], projectsLoaded: nodes[id]?.projectsLoaded })),
        Object.values(list),
      ),
    [list, selected, nodes],
  )

  const scratch = useMemo(() => nestSessions(grouped.scratch), [grouped.scratch])
  const mixedAgents = useMemo(() => new Set([...grouped.projects.flatMap((g) => g.sessions), ...grouped.scratch].map((s) => s.agent)).size > 1, [grouped])

  const showRecent = usePrefs((s) => s.sidebarRecent)
  const activeOnly = usePrefs((s) => s.sidebarActiveOnly)
  const recent = useRecentSessions(selected, showRecent && !activeOnly)
  const todos = useTodos((s) => activeOnly ? s.nodes : undefined)
  function matches(s: SessionItem): boolean {
    if (s.id === params.session || isWaiting(s)) return true
    if (!isWorking(s) && !isUnread(s)) return false
    // 周期巡查反复派出的会话收进历史。只依据本节点已知的清单来源，缺失时按普通会话处理。
    const todo = s.todo_id ? todos?.[s.node_id]?.items[s.todo_id] : undefined
    return !todo || !isRepeatSource(todo.source)
  }
  const visible: NodeProjectGroup[] = []
  const other: NodeProjectGroup[] = []
  for (const g of grouped.projects) {
    const current = params.project === g.name && params.node === paramOf(g.nodeId)
    if (!activeOnly || current || g.sessions.some(matches)) visible.push(g)
    else other.push(g)
  }

  // 活跃视图平铺，避免待审批或未读的子会话被父会话、清单折叠或最近五条的上限遮住。
  function activeRows(sessions: SessionItem[]) {
    const active: SessionItem[] = []
    const quiet: SessionItem[] = []
    for (const s of sessions) {
      if (matches(s)) active.push(s)
      else quiet.push(s)
    }
    const renderRow = (s: SessionItem) => (
      <SessionRow key={s.id} nodeParam={paramOf(s.node_id)} nodeName={s.project ? undefined : nodeLabel(s.node_id)} {...rowOf(s)} active={params.session === s.id} onNavigate={onNavigate} />
    )
    return (
      <>
        {active.map(renderRow)}
        {quiet.length > 0 ? (
          <OtherItems label={t('sidebar.otherSessions', { count: quiet.length })}>
            {() => quiet.map(renderRow)}
          </OtherItems>
        ) : null}
      </>
    )
  }

  const projectRow = (g: NodeProjectGroup, filtered: boolean) => (
    <ProjectBranch
      key={`${g.nodeId}:${g.name}`}
      nodeParam={paramOf(g.nodeId)}
      nodeName={nodeLabel(g.nodeId)}
      group={g}
      activeNode={params.node}
      activeSession={params.session}
      activeProject={params.project}
      onNavigate={onNavigate}
      filteredRows={filtered ? activeRows : undefined}
    />
  )

  return (
    // 自己滚动的容器会裁掉画在外面的焦点环（第一行的上沿）：里面的焦点环都画在元素内侧
    <MixedAgentsContext.Provider value={mixedAgents}>
      <nav className={cn('px-2 pb-2 [&_:focus-visible]:-outline-offset-2', className)} aria-label={t('sidebar.sessions')}>
        {selected.length > 0 ? (
          <>
            {grouped.projects.length > 0 || grouped.scratch.length > 0 ? <SessionViewControls /> : null}
            {recent.length > 0 ? (
              <div className="mb-2" data-testid="sidebar-recent">
                <p className="px-2 py-1 text-xs font-semibold tracking-wide text-fg-muted uppercase">{t('sidebar.recent')}</p>
                {recent.map(({ session: s, childrenRunning }) => (
                  <SessionRow key={s.id} nodeParam={paramOf(s.node_id)} nodeName={nodeLabel(s.node_id)} project={s.project ?? undefined} {...rowOf(s)} active={params.session === s.id} onNavigate={onNavigate} childrenRunning={childrenRunning} />
                ))}
              </div>
            ) : null}
            {visible.length > 0 ? <div className="flex flex-col gap-2">{visible.map((g) => projectRow(g, activeOnly))}</div> : null}
            {scratch.top.length > 0 ? (
              <div className="mt-2">
                <p className="px-2 py-1 text-xs font-semibold tracking-wide text-fg-muted uppercase">{t('sidebar.scratch')}</p>
                {activeOnly ? activeRows(grouped.scratch) : scratch.top.map((s) => (
                  <SessionBranch key={s.id} session={s} childSessions={scratch.children.get(s.id)} nodeParam={paramOf(s.node_id)} nodeName={nodeLabel(s.node_id)} activeSession={params.session} onNavigate={onNavigate} />
                ))}
              </div>
            ) : null}
            {other.length > 0 ? (
              <OtherItems label={t('sidebar.otherProjects', { count: other.length })}>
                {() => <div className="flex flex-col gap-2">{other.map((g) => projectRow(g, false))}</div>}
              </OtherItems>
            ) : null}
            {grouped.projects.length === 0 && grouped.scratch.length === 0 ? (
              <div className="px-2 py-6 text-center text-sm text-fg-muted" data-testid="sidebar-empty">
                <p>{t('sidebar.empty')}</p>
                {/* 左栏没有单独的「新会话」按钮，没有项目就没有「＋」可点：直接在这里打开新建项目对话框 */}
                {newProject ? (
                  <button type="button" onClick={newProject} className={cn('inline-icons mt-2 inline-flex min-h-control items-center gap-1.5 rounded-md px-2 py-1 font-medium text-accent-text hover:bg-bg-hover [@media(pointer:coarse)]:min-h-11', press)} data-testid="sidebar-new-project">
                    <FolderPlus className="size-4" aria-hidden />
                    {t('project.new')}
                  </button>
                ) : null}
              </div>
            ) : null}
          </>
        ) : (
          <p className="px-2 py-6 text-center text-sm text-fg-muted">{t('sidebar.noNode')}</p>
        )}
      </nav>
    </MixedAgentsContext.Provider>
  )
}

/**
 * 宽屏左栏没钉住时留在左边的窄条（像 VS Code 的活动栏）：Logo、搜索、新建项目、「待处理」（带「现在」的个数），底部是钉住按钮。
 * 悬停 / 点空白处浮出整个左栏的事件由调用方挂上（`useSidebarPeek` 的 `railProps`）。
 */
export function SidebarRail({ nodeId, onSearch, onPin, ...rest }: { nodeId: string | undefined; onSearch: () => void; onPin: () => void } & Omit<HTMLAttributes<HTMLDivElement>, 'children'>) {
  const { t } = useTranslation()
  const todoAvailable = useTodoAvailable()
  const hasNodes = useNodes((s) => s.order.length > 0)
  const { selected } = useNodeFilter()
  const newProject = useNewProjectAction(nodeId, selected)
  const count = useInboxNowCount()
  const path = useRouterState({ select: (s) => s.location.pathname })
  const icon = cn('grid size-8 shrink-0 place-items-center rounded-md text-fg-subtle hover:bg-bg-hover hover:text-fg', press, coarse44)
  const todosHere = path === '/todos' || path.startsWith('/todos/')
  return (
    <div {...rest} className="relative z-10 flex w-12 shrink-0 flex-col items-center gap-1 border-r border-border bg-bg-subtle pt-3 pointer-fine:pt-0.5 pb-[max(0.5rem,env(safe-area-inset-bottom))]" data-testid="sidebar-rail">
      <Link to="/" className="mb-2 rounded-md p-1" aria-label="Anycon">
        <Logo withWord={false} />
      </Link>
      {hasNodes ? (
        <button type="button" aria-label={t('sidebar.search')} title={t('sidebar.search')} className={icon} onClick={onSearch}>
          <Search className="size-4" />
        </button>
      ) : null}
      {newProject ? (
        <button type="button" aria-label={t('project.new')} title={t('project.new')} className={icon} onClick={newProject}>
          <FolderPlus className="size-4" />
        </button>
      ) : null}
      {hasNodes ? (
        <Link
          to="/inbox"
          aria-label={count > 0 ? t('inbox.navLabel', { count }) : t('inbox.title')}
          aria-current={path === '/inbox' ? 'page' : undefined}
          title={t('inbox.title')}
          className={cn('relative', icon, path === '/inbox' && here)}
          data-testid="sidebar-rail-inbox"
        >
          <Inbox className="size-4" aria-hidden />
          {count > 0 ? (
            <span className="absolute -right-0.5 -top-0.5 min-w-4 rounded-full bg-warning px-1 text-center text-[0.625rem] leading-4 font-semibold text-warning-fg" data-testid="sidebar-rail-inbox-count" aria-hidden>
              {count > 99 ? '99+' : count}
            </span>
          ) : null}
        </Link>
      ) : null}
      {hasNodes && todoAvailable ? (
        <>
          <Link to="/todos" aria-label={t('todos.title')} title={t('todos.title')} aria-current={todosHere ? 'page' : undefined} className={cn(icon, todosHere && here)} data-testid="sidebar-rail-todos">
            <ListChecks className="size-4" aria-hidden />
          </Link>
          <button type="button" aria-label={t('todos.addTitle')} title={t('todos.addTitle')} className={icon} onClick={() => useCapture.getState().openCapture()} data-testid="sidebar-rail-capture">
            <Plus className="size-4" aria-hidden />
          </button>
        </>
      ) : null}
      <PinButton pinned={false} onToggle={onPin} className="mt-auto size-8" />
    </div>
  )
}

function ProjectBranch({ nodeParam, nodeName, group, activeNode, activeSession, activeProject, onNavigate, filteredRows }: { filteredRows?: (sessions: SessionItem[]) => ReactNode; nodeParam: string; nodeName?: string; group: NodeProjectGroup; activeNode?: string; activeSession?: string; activeProject?: string; onNavigate?: () => void }) {
  const { t } = useTranslation()
  const { name } = group
  // 收起了哪些项目记在这个浏览器里：手机的抽屉关上就卸载，只放在组件里的话每次打开又全部展开
  const collapseKey = `${group.nodeId}:${name}`
  const open = usePrefs((s) => !s.sidebarCollapsed.includes(collapseKey))
  const setCollapsed = usePrefs((s) => s.setSidebarCollapsed)
  const projectHere = activeNode === nodeParam && activeProject === name && !activeSession
  return (
    <div>
      <div className={cn('group flex items-center rounded-md', projectHere && 'bg-bg-hover')}>
        {/* 展开按钮紧挨着项目链接：至少 24px，触屏上 44px，不靠伸出去的点击区（会盖住旁边的链接） */}
        <button type="button" aria-label={open ? t('sidebar.collapse') : t('sidebar.expand')} aria-expanded={open} className={cn('grid size-6 shrink-0 place-items-center rounded-md text-fg-subtle hover:bg-bg-hover hover:text-fg', press, coarse44)} onClick={() => setCollapsed(collapseKey, open)}>
          {open ? <ChevronDown className="size-3.5" aria-hidden /> : <ChevronRight className="size-3.5" aria-hidden />}
        </button>
        <Link
          to="/n/$node/p/$project"
          params={{ node: nodeParam, project: name }}
          onClick={onNavigate}
          aria-current={projectHere ? 'page' : undefined}
          className={cn('inline-icons flex min-h-control min-w-0 flex-1 items-center gap-1.5 rounded-md py-1.5 pr-2 pl-1 text-sm font-medium [@media(pointer:coarse)]:min-h-11', press, projectHere && 'forced-colors:outline-1 forced-colors:-outline-offset-1')}
        >
          <span className="truncate">{name}</span>
          {nodeName ? <span className="max-w-[45%] shrink-0 truncate text-xs font-normal text-fg-subtle">{nodeName}</span> : null}
          {group.pending > 0 ? <Chip tone="warning">{group.pending}</Chip> : null}
        </Link>
        <Link
          to="/n/$node/new"
          params={{ node: nodeParam }}
          search={{ project: name }}
          onClick={onNavigate}
          aria-label={t('sidebar.newInProject', { project: name })}
          title={t('sidebar.newInProject', { project: name })}
          className={cn('mr-1 grid size-7 shrink-0 place-items-center rounded-md text-fg-subtle hover:bg-bg-hover hover:text-fg', press, coarse44)}
          data-testid="sidebar-project-new"
          data-project={name}
        >
          <Plus className="size-4" aria-hidden />
        </Link>
      </div>
      {open ? (
        <div className="ml-5 [@media(pointer:coarse)]:ml-10">
          {filteredRows ? filteredRows(group.sessions) : <ProjectSessions sessions={group.sessions} nodeParam={nodeParam} activeSession={activeSession} onNavigate={onNavigate} />}
        </div>
      ) : null}
    </div>
  )
}

function ProjectSessions({ sessions, nodeParam, activeSession, onNavigate }: { sessions: SessionItem[]; nodeParam: string; activeSession?: string; onNavigate?: () => void }) {
  const { t } = useTranslation()
  const [all, setAll] = useState(false)
  // 子会话挂在父会话那一行下面，下面的分组和条数上限都只看顶层行
  const { top, children } = useMemo(() => nestSessions(sessions), [sessions])
  // 从清单项派出的会话收成一行「来自清单 N」（可展开）；外观设置里可以关掉。手动开的会话照旧逐条列
  const fold = usePrefs((s) => s.sidebarFoldTodo)
  const fromTodo = fold ? top.filter((s) => !!s.todo_id) : []
  const plain = fold ? top.filter((s) => !s.todo_id) : top
  const [foldOpen, setFoldOpen] = useState(false)
  const [foldAll, setFoldAll] = useState(false)
  // 折叠里的子会话跟着父会话走：它们在跑、等审批、被打开，都算在这个折叠上
  const inTodoFold = fromTodo.flatMap((s) => [s, ...(children.get(s.id) ?? [])])
  // 正看着的会话在折叠里时展开它：不能让当前会话从列表里消失
  const activeInFold = !!activeSession && inTodoFold.some((s) => s.id === activeSession)
  // 折叠里同样只列最近的 RECENT_PER_PROJECT 个，其余收在「再显示 N 个」后面；正看着的会话（或它的父会话）不受上限限制。
  // 标题里的个数、运行中的小点和待审批个数仍按全部算（`inTodoFold`）
  const viewing = (s: SessionItem): boolean => s.id === activeSession || (children.get(s.id) ?? []).some((c) => c.id === activeSession)
  const shownTodo = foldAll ? fromTodo : fromTodo.filter((s, i) => i < RECENT_PER_PROJECT || viewing(s))
  // 当前会话及其父会话不受条数上限限制。
  const shown = all ? plain : plain.filter((s, i) => i < RECENT_PER_PROJECT || viewing(s))
  const branch = (s: SessionItem): ReactNode => <SessionBranch key={s.id} session={s} childSessions={children.get(s.id)} nodeParam={nodeParam} activeSession={activeSession} onNavigate={onNavigate} />
  return (
    <>
      {fromTodo.length > 0 ? (
        <SessionFold testId="sidebar-todo-fold" label={t('sidebar.fromTodo', { count: fromTodo.length })} count={fromTodo.length} runningLabel={t('sidebar.fromTodoRunning')} members={inTodoFold} open={foldOpen || activeInFold} onToggle={() => setFoldOpen((v) => !v)}>
          {shownTodo.map(branch)}
          {fromTodo.length > shownTodo.length ? <ShowMoreButton count={fromTodo.length - shownTodo.length} onClick={() => setFoldAll(true)} testId="sidebar-todo-fold-more" /> : null}
        </SessionFold>
      ) : null}
      {shown.map(branch)}
      {plain.length > shown.length ? (
        <ShowMoreButton count={plain.length - shown.length} onClick={() => setAll(true)} />
      ) : null}
    </>
  )
}

/** 列表被条数上限截断时末尾的「再显示 N 个」。 */
function ShowMoreButton({ count, onClick, testId }: { count: number; onClick: () => void; testId?: string }) {
  const { t } = useTranslation()
  return (
    <button type="button" className={cn('inline-flex min-h-7 items-center rounded-md px-2 text-xs text-fg-muted hover:bg-bg-hover hover:text-fg [@media(pointer:coarse)]:min-h-11', press)} onClick={onClick} data-testid={testId}>
      {t('sidebar.showMore', { count })}
    </button>
  )
}

/**
 * 会话树里的一组折叠行（「来自清单 N」「N 个子会话」）。`members` 是算运行中小点和待审批个数的会话；
 * `count` 写在 `data-count` 上，和标题里的个数一致。
 */
function SessionFold({ testId, label, count, runningLabel, members, open, onToggle, children }: { testId: string; label: string; count: number; runningLabel: string; members: readonly SessionItem[]; open: boolean; onToggle: () => void; children: ReactNode }) {
  const pending = members.reduce((n, s) => n + s.pending_permissions, 0)
  return (
    <div data-testid={testId} data-count={count}>
      <button type="button" aria-expanded={open} onClick={onToggle} className={cn('inline-icons flex min-h-control w-full items-center gap-2 rounded-md px-2 py-1.5 text-left text-sm text-fg-muted hover:bg-bg-hover [@media(pointer:coarse)]:min-h-11', press)} data-testid={`${testId}-toggle`}>
        {open ? <ChevronDown className="size-3.5 shrink-0" aria-hidden /> : <ChevronRight className="size-3.5 shrink-0" aria-hidden />}
        <span className="min-w-0 flex-1 truncate">{label}</span>
        {members.some(isWorking) ? <span className="size-2 shrink-0 rounded-full bg-accent" role="img" aria-label={runningLabel} /> : null}
        {pending > 0 ? <Chip tone="warning">{pending}</Chip> : null}
      </button>
      {open ? <div className="ml-3 pl-1">{children}</div> : null}
    </div>
  )
}

/** 会话树里的一个顶层会话：它自己的一行，有子会话时下面再跟一个默认折叠的「N 个子会话」。 */
function SessionBranch({ session, childSessions, nodeParam, nodeName, activeSession, onNavigate }: { session: SessionItem; childSessions?: readonly SessionItem[]; nodeParam: string; nodeName?: string; activeSession?: string; onNavigate?: () => void }) {
  const { t } = useTranslation()
  const [open, setOpen] = useState(false)
  const row = (s: SessionItem, name?: string): ReactNode => (
    <SessionRow key={s.id} nodeParam={nodeParam} nodeName={name} {...rowOf(s)} active={activeSession === s.id} onNavigate={onNavigate} />
  )
  return (
    <Fragment>
      {row(session, nodeName)}
      {childSessions?.length ? (
        <div className="ml-3 pl-1">
          <SessionFold testId="sidebar-children-fold" label={t('sidebar.children', { count: childSessions.length })} count={childSessions.length} runningLabel={t('sidebar.childrenWorking')} members={childSessions} open={open || childSessions.some((s) => s.id === activeSession)} onToggle={() => setOpen((v) => !v)}>
            {childSessions.map((s) => row(s))}
          </SessionFold>
        </div>
      ) : null}
    </Fragment>
  )
}

/**
 * 左栏的一行：标题下可展开模型和分支，工作时只有标题的文字颜色呼吸。
 * `project`：不在项目树里的行（Recent）带上所属项目，不然看不出这个会话是哪个项目的。
 * `unread`：未读小红点。`followUp`：标了「完成后提醒」。`childrenRunning`：在干活的子会话数（Recent）。
 * 行尾有标记（子会话、提醒旗、未读点、待审批数）时标记优先，时间让位（只留给读屏）。
 */
function SessionRow({ nodeParam, nodeId, nodeName, project, id, title, agent, model, at, status, pending, branch, active, unread, followUp, childrenRunning, onNavigate }: { nodeParam: string; nodeId: string; nodeName?: string; project?: string; id: string; title: string; agent: string; model?: string | null; at: number; status: SessionDisplayStatus; pending: number; branch?: string; active: boolean; unread?: boolean; followUp?: boolean; childrenRunning?: number; onNavigate?: () => void }) {
  const { t } = useTranslation()
  const details = usePrefs((s) => s.sidebarDetails)
  const mixedAgents = useContext(MixedAgentsContext)
  const agentLabel = useAgentLabel(nodeId, agent)
  const meta = [project, nodeName].filter(Boolean).join(' · ')
  // 第二行分两段，agent 图标夹在中间、紧挨着模型；悬停提示是同样的文字
  const metaPrefix = meta ? `${meta} · ` : ''
  const modelAndBranch = [model || agentLabel, branch].filter(Boolean).join(' · ')
  const pulsing = isPulsingStatus(status)
  // 待审批数：行首已经是「!」，只有一个时不再画数字（状态没显示成等审批时照样画）；读屏总能听到数量
  const pendingChip = pending > 0 && (pending > 1 || status !== 'waiting_permission')
  const showUnread = !!unread && !active
  const marked = !!childrenRunning || !!followUp || showUnread || pendingChip
  return (
    <Link
      title={details ? `${title || id}\n${metaPrefix}${modelAndBranch}` : branch ? `${title || id}\n⑂ ${branch}` : undefined}
      data-branch={branch}
      data-agent={agent}
      data-status={status}
      to="/n/$node/s/$session"
      params={{ node: nodeParam, session: id }}
      onClick={onNavigate}
      aria-current={active ? 'page' : undefined}
      className={cn('inline-icons flex min-h-control items-center gap-2 rounded-md px-2 py-1.5 text-sm hover:bg-bg-hover [@media(pointer:coarse)]:min-h-11', press, active && 'bg-fg/10 font-medium text-fg-strong hover:bg-fg/10 forced-colors:outline-1 forced-colors:-outline-offset-1')}
      data-testid="sidebar-session"
    >
      {!pulsing && status !== 'idle' ? <SessionDot status={status} /> : null}
      {mixedAgents && !details ? <AgentGlyph agent={agent} /> : null}
      <span className="min-w-0 flex-1">
        <span className={cn('block truncate', pulsing && 'session-title-pulse', showUnread && 'font-semibold')}>{title || id}</span>
        {details ? (
          <span className="block truncate text-xs font-normal text-fg-muted">
            {metaPrefix}
            {/* 行内排，整行只在末尾截一次；负的上下边距让 16px 的图标不撑高这一行 */}
            {mixedAgents ? <AgentGlyph agent={agent} size="sm" className="relative -top-px -my-1 mr-1 inline-grid align-middle" /> : null}
            {modelAndBranch}
          </span>
        ) : null}
      </span>
      {/* 读屏先念标题，再念状态。 */}
      <span className="sr-only">{t(`status.session.${status}`)}</span>
      {!details && meta ? <span className="max-w-[40%] shrink-0 truncate text-xs text-fg-subtle">{meta}</span> : null}
      {childrenRunning ? (
        // 左栏窄：看得见的是图标和个数，整句放在悬停提示里、给读屏
        <Chip tone="info" icon={<CornerDownRight className="size-3 shrink-0" aria-hidden />} title={t('sidebar.childrenRunning', { count: childrenRunning })} testId="sidebar-children-running">
          <span aria-hidden>{childrenRunning}</span>
          <span className="sr-only">{t('sidebar.childrenRunning', { count: childrenRunning })}</span>
        </Chip>
      ) : null}
      {followUp ? <Flag className="size-3 shrink-0 text-info" aria-label={t('followUp.chip')} data-testid="sidebar-follow-up-flag" /> : null}
      {showUnread ? <UnreadDot /> : null}
      {pendingChip ? (
        <Chip tone="warning" testId="sidebar-session-pending">
          <span aria-hidden>{pending}</span>
          <span className="sr-only">{t('session.pendingCount', { count: pending })}</span>
        </Chip>
      ) : pending > 0 ? (
        <span className="sr-only">{t('session.pendingCount', { count: pending })}</span>
      ) : null}
      <CompactTime ts={at} visuallyHidden={marked} testId="sidebar-session-time" />
      {mixedAgents && (!details || model) ? <span className="sr-only">{agentLabel}</span> : null}
    </Link>
  )
}

/** 左栏最下面的账号那一行。底边距取 0.5rem 和安全区的较大值：单写 `pb-safe` 会把 `p-2` 的底边距盖成 0，按钮贴着左栏底边。 */
export function AccountFooter({ onNavigate }: { onNavigate?: () => void }) {
  return (
    <div className="border-t border-border p-2 pb-safe-2">
      <AccountMenu onNavigate={onNavigate} />
    </div>
  )
}

/** 账号菜单和它打开的对话框。触发按钮平时占满一行（头像、名字、设备）；`compact` 时只有头像，名字和设备写在菜单顶上。 */
function AccountMenu({ onNavigate, compact }: { onNavigate?: () => void; compact?: boolean }) {
  const { t } = useTranslation()
  const me = useMe()
  const navigate = useNavigate()
  const qc = useQueryClient()
  const hub = useHub((s) => s.snapshot)
  const hasNodes = useNodes((s) => s.order.length > 0)
  // 应用内扫码需要摄像头：没有（或不是安全上下文）就不显示入口
  const camera = useCameraAvailable()
  const [removeOpen, setRemoveOpen] = useState(false)
  const [signOutOpen, setSignOutOpen] = useState(false)
  const [helpOpen, setHelpOpen] = useState(false)

  // 普通退出：结束服务器会话、清内存、退订本浏览器的推送。设备 token、私钥、会话缓存都留在这个浏览器里（所以菜单里写明，退出后再提示一次）。
  const signOut = async (): Promise<void> => {
    try {
      await signOutOfHub()
    } catch (e) {
      // 没退成就别假装退了：cookie 还有效
      setSignOutOpen(false)
      toast.error(t('sidebar.signOutFailed', { error: describeError(e, t) }))
      return
    }
    setSignOutOpen(false)
    await resetClientState()
    qc.clear()
    await navigate({ to: '/login', search: {} })
    toast.info(t('sidebar.signedOutKept'))
  }

  const name = me.data?.display_name ?? '…'
  const avatar = (
    <span className="grid size-7 shrink-0 place-items-center rounded-full bg-accent-subtle text-accent-text">
      <User className="size-4" aria-hidden />
    </span>
  )
  return (
    <>
      <Menu>
        <MenuTrigger asChild>
          {compact ? (
            <button type="button" data-testid="account-menu" aria-label={t('sidebar.accountMenu', { name })} className={cn('grid size-9 shrink-0 place-items-center rounded-md hover:bg-bg-hover', press, coarse44)}>
              {avatar}
            </button>
          ) : (
            <button type="button" data-testid="account-menu" className={cn('flex w-full items-center gap-2 rounded-md px-2 py-2 text-left text-sm hover:bg-bg-hover', press)}>
              {avatar}
              <span className="min-w-0 flex-1">
                <span className="block truncate font-medium">{name}</span>
                <span className="block truncate text-xs text-fg-subtle">{hub.deviceName}</span>
              </span>
              <ChevronDown className="size-4 text-fg-subtle" />
            </button>
          )}
        </MenuTrigger>
        {/* 顶上多了名字和设备两行，默认的最大高度（24rem）装不下最后一项的说明 */}
        <MenuContent align={compact ? 'end' : 'start'} className={cn('w-64', compact && 'max-h-[80dvh]')}>
          {compact ? (
            <>
              <MenuLabel>
                <span className="block truncate text-sm text-fg">{name}</span>
                <span className="block truncate font-normal">{hub.deviceName}</span>
              </MenuLabel>
              <MenuSeparator />
            </>
          ) : null}
          <MenuItem icon={<Settings className="size-4" />} onSelect={() => { onNavigate?.(); void navigate({ to: '/settings' }) }}>
            {t('sidebar.accountSettings')}
          </MenuItem>
          <MenuItem icon={<Bell className="size-4" />} testId="notification-settings" onSelect={() => { onNavigate?.(); void navigate({ to: '/settings/notifications' }) }}>
            {t('sidebar.notificationSettings')}
          </MenuItem>
          {camera && hasNodes ? (
            <MenuItem
              icon={<ScanLine className="size-4" />}
              testId="scan-approve"
              onSelect={() => {
                onNavigate?.()
                useEnroll.getState().openScanner()
              }}
            >
              {t('sidebar.scanApprove')}
            </MenuItem>
          ) : null}
          {me.data?.is_admin ? (
            <MenuItem icon={<Shield className="size-4" />} onSelect={() => { onNavigate?.(); void navigate({ to: '/admin' }) }}>
              {t('sidebar.admin')}
            </MenuItem>
          ) : null}
          <MenuItem icon={<LifeBuoy className="size-4" />} testId="help-feedback" onSelect={() => setHelpOpen(true)}>
            {t('help.title')}
          </MenuItem>
          <MenuSeparator />
          <MenuItem icon={<LogOut className="size-4" />} testId="logout" hint={t('sidebar.signOutHint')} onSelect={() => setSignOutOpen(true)}>
            {t('sidebar.signOut')}
          </MenuItem>
          <MenuItem icon={<Trash2 className="size-4" />} danger testId="logout-remove" hint={t('sidebar.signOutRemoveHint')} onSelect={() => setRemoveOpen(true)}>
            {t('sidebar.signOutRemove')}
          </MenuItem>
        </MenuContent>
      </Menu>
      <SignOutDialog
        open={signOutOpen}
        onOpenChange={setSignOutOpen}
        onConfirm={signOut}
        onRemoveInstead={() => {
          setSignOutOpen(false)
          setRemoveOpen(true)
        }}
      />
      {/* 只在打开时挂上：关着的对话框没有要显示的东西，也就不必读配置、拼链接 */}
      {helpOpen ? <HelpDialog open onOpenChange={setHelpOpen} accountId={me.data?.id} /> : null}
      <RemoveDeviceDialog
        open={removeOpen}
        onOpenChange={setRemoveOpen}
        onDone={() => {
          // 整页跳转：内存里的 store、React Query 缓存、WebSocket 全部一起丢掉
          location.replace('/login')
        }}
      />
    </>
  )
}
