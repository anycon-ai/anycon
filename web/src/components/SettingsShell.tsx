// 三处「设置」（账号设置、管理、节点设置）共用的外壳（web/DESIGN.md「设置外壳」）：
// 宽屏是左边一列竖排导航 + 右边的内容栏；手机是「列表页 → 点进一节，顶栏有返回」。
// 外壳只管排布和导航，每一节里面的表单、卡片和 `<h1>` 由各节自己画。
import { Link } from '@tanstack/react-router'
import { ChevronRight } from 'lucide-react'
import { useId, type ReactNode } from 'react'
import { useIsWide } from '@/lib/useMediaQuery'
import { cn } from '@/ui/cn'
import { navHere, navRow } from '@/ui/navRow'

export interface SettingsNavTarget {
  to: string
  params?: Record<string, string>
  search?: Record<string, unknown>
}

export interface SettingsNavItem {
  id: string
  label: string
  testId: string
  /** 宽屏上的去处。 */
  to: SettingsNavTarget
  /** 手机列表页上的去处，和宽屏不同时才给：`/settings`、`/admin` 在宽屏就是第一节，手机上是列表页，第一节另有地址。 */
  phoneTo?: SettingsNavTarget
  current: boolean
}

export interface SettingsNavGroup {
  /** 分组小标题（区块标题那一档字）；不分组时不给。 */
  title?: string
  items: SettingsNavItem[]
}

/** 一节一节的去处在宽屏上替换历史记录（来回切换不堆历史）；手机上从列表点进去要能返回，用正常的入栈。 */
function NavLink({ item, phone, replace }: { item: SettingsNavItem; phone: boolean; replace: boolean }) {
  const target = phone && item.phoneTo ? item.phoneTo : item.to
  // 手机的列表页上没有「当前这一节」：`/settings` 这些地址在宽屏上是第一节，列表页上不该把它标成当前
  const current = item.current && !phone
  return (
    <Link
      to={target.to as never}
      params={target.params as never}
      search={target.search as never}
      replace={replace && !phone}
      // 当前项由调用方算（节点设置的节在查询参数里，路由自带的判断看不准）；不让路由再按自己的规则标
      activeOptions={{ exact: true, includeSearch: true }}
      activeProps={{}}
      aria-current={current ? 'page' : undefined}
      data-testid={item.testId}
      className={cn(navRow, current && navHere, phone && 'min-h-11 justify-between px-3')}
    >
      <span className="min-w-0 truncate">{item.label}</span>
      {phone ? <ChevronRight className="size-4 shrink-0 text-fg-subtle" aria-hidden /> : null}
    </Link>
  )
}

function Nav({ label, groups, testId, phone, replace }: { label: string; groups: SettingsNavGroup[]; testId: string; phone: boolean; replace: boolean }) {
  const baseId = useId()
  return (
    <nav aria-label={label} data-testid={testId} className={cn(phone ? 'space-y-5' : 'space-y-4')}>
      {groups.map((g, gi) => {
        const titleId = `${baseId}-g${gi}`
        return (
          <div key={g.title ?? gi} role={g.title ? 'group' : undefined} aria-labelledby={g.title ? titleId : undefined}>
            {g.title ? (
              <h2 id={titleId} className={cn('mb-1 px-2 text-xs font-semibold tracking-wide text-fg-muted uppercase', phone && 'px-3')}>
                {g.title}
              </h2>
            ) : null}
            <ul className={cn('space-y-0.5', phone && 'divide-y divide-border overflow-hidden rounded-lg border border-border bg-surface space-y-0')}>
              {g.items.map((i) => (
                <li key={i.id}>
                  <NavLink item={i} phone={phone} replace={replace} />
                </li>
              ))}
            </ul>
          </div>
        )
      })}
    </nav>
  )
}

/**
 * `header`：顶栏（`PageHeader`）。手机的节页面上调用方给它 `onBack` 回到列表页。
 * `phoneList`：手机上显示列表页（没有打开某一节时）；宽屏上不看它。
 * `wide`：内容需要宽的（管理里的表格、图表）用 80rem 的那一档；其余的导航 + 内容一共 60rem。
 * 不管哪一档，导航都贴着同一个 80rem 的框的左边：三处之间来回，导航、内容、标题的位置不变。
 * `navEnd`：导航下面的附加内容（管理的跳转框）；手机列表页上放在列表上面。
 * `replace`：宽屏上切换一节时替换历史记录（节点设置原来就是这样）。
 */
export function SettingsShell({
  header,
  label,
  groups,
  testId,
  phoneList,
  wide,
  navEnd,
  replace = false,
  children,
}: {
  header: ReactNode
  label: string
  groups: SettingsNavGroup[]
  testId: string
  phoneList: boolean
  wide?: boolean
  navEnd?: ReactNode
  replace?: boolean
  children: ReactNode
}) {
  const desktop = useIsWide()
  if (!desktop)
    return (
      <>
        {header}
        <div className="min-h-0 flex-1 overflow-y-auto" data-testid="settings-shell">
          {phoneList ? (
            <div className="mx-auto w-full max-w-page-narrow space-y-5 p-4">
              {navEnd}
              <Nav label={label} groups={groups} testId={testId} phone replace={false} />
            </div>
          ) : (
            <div className="mx-auto w-full max-w-page-narrow p-4">{children}</div>
          )}
        </div>
      </>
    )
  return (
    <>
      {header}
      <div className="min-h-0 flex-1 overflow-y-auto" data-testid="settings-shell">
        <div className="mx-auto flex w-full max-w-page-wide gap-8 px-6 py-6">
          <div className="w-44 shrink-0 space-y-4">
            <Nav label={label} groups={groups} testId={testId} phone={false} replace={replace} />
            {navEnd}
          </div>
          <div className={cn('min-w-0 flex-1', !wide && 'max-w-[calc(var(--page-medium)-13rem)]')} data-testid="settings-content">
            {children}
          </div>
        </div>
      </div>
    </>
  )
}
