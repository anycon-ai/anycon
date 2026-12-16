import { useId, type ReactNode } from 'react'
import { Link, useCanGoBack, useNavigate, useRouter } from '@tanstack/react-router'
import { ArrowLeft, ChevronRight, Menu, Pencil } from 'lucide-react'
import { useTranslation } from 'react-i18next'
import { useCurrentNode } from '@/lib/nav'
import { useNodeFilter } from '@/lib/nodeFilter'
import { useUi } from '@/stores/ui'
import { SpaceSwitcher } from './SpaceSwitcher'
import { ConnectionIcon } from './StatusDot'
import { DirectIndicator } from './DirectIndicator'
import { cn } from '@/ui/cn'
import { Chip, Dot } from '@/ui/Misc'
import { connectionLabel, connectionTone } from './useConnectionLabel'

export interface Crumb {
  label: string
  to?: { to: string; params?: Record<string, string> }
  /** 最后一级可点（会话页：改标题）：标题本身是按钮，名字是标题，`actionLabel` 是它的说明；悬停、键盘聚焦、触屏上露出铅笔。 */
  onClick?: () => void
  /** `onClick` 按钮的说明（读屏在标题之后读）。 */
  actionLabel?: string
  testId?: string
  nodeStatus?: boolean
}

/**
 * 页面顶栏：手机上的菜单按钮（打开左侧抽屉）和返回按钮、面包屑、页面的状态（`meta`，比如会话页的「聊天 / 改动」和状态 chip）、
 * 节点状态 chip、页面自己的操作按钮。
 * `root`：左栏里直接能到的页面（待处理、清单、会话……），手机上只有菜单按钮；其余是从别的页面点进来的下一级页，菜单旁边多一个返回。
 * 页面传了 `onBack` 时（文件预览回到树）不管 `root` 都显示返回。
 * `tabs`：同一区域里并列的几页（Twin 和规则）放一排标签，代替面包屑；这时页面名由 `title` 给（只给读屏的 `<h1>`）。
 * 面包屑是 `<nav>` 里的 `<ol>`，最后一级是当前页（`aria-current="page"`），也是页面的 `<h1>`。
 * `heading={false}`：页面正文里自己有 `<h1>`（设置、管理的各页，节点首页……），顶栏的当前页只是文字，一页只有一个 `<h1>`。
 */
export function PageHeader({
  crumbs = [],
  tabs,
  title,
  meta,
  actions,
  showNodeStatus = true,
  showDirectStatus = false,
  onBack,
  root,
  spaceSwitcher = false,
  heading = true,
}: {
  crumbs?: Crumb[]
  tabs?: ReactNode
  /** 用 `tabs` 代替面包屑时的页面名。 */
  title?: string
  meta?: ReactNode
  actions?: ReactNode
  showNodeStatus?: boolean
  showDirectStatus?: boolean
  onBack?: () => void
  root?: boolean
  /** 手机上顶栏带当前空间的切换按钮（只在有分组时）：跨节点汇总的页面（待处理、清单、Twin）用，免得为了换空间去开抽屉。 */
  spaceSwitcher?: boolean
  heading?: boolean
}) {
  const { t } = useTranslation()
  const { entry, nodeId } = useCurrentNode()
  const hasGroups = useNodeFilter().spaces.hasGroups
  const drawerOpen = useUi((s) => s.leftDrawerOpen)
  const setDrawer = useUi((s) => s.setLeftDrawer)
  return (
    <header className="pt-safe flex min-h-header shrink-0 items-center gap-2 border-b border-border bg-bg px-3">
      <button
        type="button"
        aria-label={t('sidebar.menu')}
        aria-haspopup="dialog"
        aria-expanded={drawerOpen}
        className="-ml-2 grid size-11 shrink-0 place-items-center rounded-md text-fg-muted hover:bg-bg-hover active:bg-bg-muted md:hidden"
        onClick={() => setDrawer(true)}
        data-testid="menu-button"
      >
        <Menu className="size-5" aria-hidden />
      </button>
      {root && !onBack ? null : <BackButton onBack={onBack} />}
      {spaceSwitcher && hasGroups ? <SpaceSwitcher nodeId={nodeId} variant="topbar" /> : null}
      {tabs ? (
        <>
          {title && heading ? <h1 className="sr-only">{title}</h1> : null}
          {tabs}
        </>
      ) : (
        <nav aria-label={t('common.breadcrumb')} className="flex min-w-0 flex-1 items-center text-sm">
          <ol className="flex min-w-0 flex-1 items-center gap-1">
            {crumbs.map((c, i) => {
              const last = i === crumbs.length - 1
              return (
                // 前面几级不参与收缩，每级最多占面包屑区的 30%；放不下时截断的是最后一级。都按比例收缩的话，
                // 一个长标题会把很短的节点名、项目名也挤成一两个字
                <li key={`${i}-${c.label}`} className={last ? 'flex min-w-0 items-center gap-1' : 'hidden max-w-[30%] shrink-0 items-center gap-1 sm:flex'}>
                  {/* 手机上只显示最后一级，前面没有东西，分隔符也不要 */}
                  {i > 0 ? <ChevronRight className="size-3.5 shrink-0 text-fg-subtle max-sm:hidden" aria-hidden /> : null}
                  {last && !c.to ? (
                    <CurrentCrumb crumb={c} heading={heading} />
                  ) : c.to ? (
                    <>
                      <Link to={c.to.to} params={c.to.params as never} className="min-w-0 truncate text-fg-muted hover:text-fg hover:underline">
                        {c.label}
                      </Link>
                      {c.nodeStatus && entry?.direct ? (
                        <>
                          <Dot tone={connectionTone(entry.conn)} testId="node-status-dot" />
                          <DirectIndicator node={entry} />
                        </>
                      ) : null}
                    </>
                  ) : (
                    <span className="truncate text-fg-muted">{c.label}</span>
                  )}
                </li>
              )
            })}
          </ol>
        </nav>
      )}
      {meta}
      {/* 连接状态：≥ 768px 时左栏的节点切换器已经有状态点，连接正常就不再在顶栏说一遍（只留给读屏，e2e 也读它的 data-state）；
          不正常时照常显示。手机上没有常驻的左栏，一直显示图标 */}
      {showNodeStatus && entry ? (
        <Chip tone={connectionTone(entry.conn)} testId="node-status" dataState={entry.conn} title={connectionLabel(entry.conn, t)} icon={<><ConnectionIcon conn={entry.conn} />{showDirectStatus ? <DirectIndicator node={entry} /> : null}</>} dotOnMobile className={cn('shrink-0', entry.conn === 'ready' && 'md:sr-only')}>
          {connectionLabel(entry.conn, t)}
        </Chip>
      ) : null}
      {actions}
    </header>
  )
}

/** 面包屑的最后一级：当前页的名字，默认是页面的 `<h1>`。可点时（会话页改标题）按钮放在标题里面，标题仍是标题、按钮的名字就是标题。 */
function CurrentCrumb({ crumb, heading }: { crumb: Crumb; heading: boolean }) {
  const descId = useId()
  const Tag = heading ? 'h1' : 'span'
  if (!crumb.onClick) {
    return (
      <Tag aria-current="page" className="truncate font-medium text-fg-strong">
        {crumb.label}
      </Tag>
    )
  }
  return (
    <Tag aria-current="page" className="flex min-w-0 font-medium text-fg-strong">
      <button
        type="button"
        onClick={crumb.onClick}
        aria-describedby={crumb.actionLabel ? descId : undefined}
        data-testid={crumb.testId}
        className="group flex min-w-0 items-center gap-1.5 rounded-md px-1 py-0.5 text-left hover:bg-bg-hover active:bg-bg-muted [@media(pointer:coarse)]:min-h-11"
      >
        <span className="truncate">{crumb.label}</span>
        {/* 没有悬停的设备（触屏）上一直显示，键盘聚焦时也显示：不然没法知道标题能点 */}
        <Pencil className="size-3 shrink-0 text-fg-muted opacity-0 group-hover:opacity-100 group-focus-visible:opacity-100 [@media(hover:none)]:opacity-100" aria-hidden />
      </button>
      {crumb.actionLabel ? (
        <span id={descId} hidden>
          {crumb.actionLabel}
        </span>
      ) : null}
    </Tag>
  )
}

/** 手机上的返回按钮。默认走浏览器历史（手势返回也是同一条路）；没有上一页（从通知或书签直接进来）时回「待处理」。 */
function BackButton({ onBack }: { onBack?: () => void }) {
  const { t } = useTranslation()
  const router = useRouter()
  const canGoBack = useCanGoBack()
  const navigate = useNavigate()
  const back = (): void => {
    if (onBack) onBack()
    else if (canGoBack) router.history.back()
    else void navigate({ to: '/inbox', replace: true })
  }
  return (
    <button type="button" onClick={back} className="grid size-11 shrink-0 place-items-center rounded-md text-fg-muted hover:bg-bg-hover active:bg-bg-muted md:hidden" aria-label={t('common.back')} data-testid="header-back">
      <ArrowLeft className="size-5" aria-hidden />
    </button>
  )
}
