// `/admin` 的子布局（ADR-68 第 1 条，和 `/settings` 同一种做法）：顶栏、跳转框、二级导航（桌面在左边一列，窄屏是顶上一排可横向滚动的标签），
// 下面是各模块的路由。不是有效管理员时整个区域只显示「只有管理员能看」，子页面不挂载、什么都不请求。
// 「邀请」只在 `single`：`multi` 没有邀请（`/api/invites` 是 404）。
import { Link, Outlet, useRouterState } from '@tanstack/react-router'
import { useTranslation } from 'react-i18next'
import { useAdminAccount } from '@/api/accounts'
import { useConfig, useMe } from '@/api/queries'
import { PageHeader, type Crumb } from '@/components/PageHeader'
import { isMultiMode } from '@/lib/oauth'
import { EmptyState, Skeleton } from '@/ui/Misc'
import { JumpBox } from './JumpBox'

export type AdminSection = 'overview' | 'accounts' | 'audit' | 'system' | 'invites'

/** 路径属于哪个模块（面包屑和导航高亮用）；账号详情算「账号」。 */
export function adminSectionOf(pathname: string): { section: AdminSection; accountId?: string } {
  const m = /^\/admin\/accounts\/([^/]+)/.exec(pathname)
  if (m) return { section: 'accounts', accountId: decodeURIComponent(m[1]!) }
  const seg = pathname.replace(/^\/admin\/?/, '').split('/')[0]
  return { section: seg === 'accounts' || seg === 'audit' || seg === 'system' || seg === 'invites' ? seg : 'overview' }
}

export function AdminLayout() {
  const { t } = useTranslation()
  const me = useMe()
  const config = useConfig()
  const isAdmin = me.data?.is_admin ?? false
  const multi = isMultiMode(config.data)
  const pathname = useRouterState({ select: (s) => s.location.pathname })
  const { section, accountId } = adminSectionOf(pathname)
  // 详情页自己也拉这一份：同一个 query key，不多发请求；面包屑用它的显示名
  const account = useAdminAccount(accountId ?? '', isAdmin && accountId !== undefined)

  const items = [
    { to: '/admin', id: 'overview', exact: true },
    { to: '/admin/accounts', id: 'accounts' },
    { to: '/admin/audit', id: 'audit' },
    { to: '/admin/system', id: 'system' },
    // 配置没到之前不知道模式，先不显示邀请
    ...(config.data !== undefined && !multi ? [{ to: '/admin/invites', id: 'invites' } as const] : []),
  ] as const

  const crumbs: Crumb[] = [{ label: t('admin.title'), to: section === 'overview' ? undefined : { to: '/admin' } }]
  if (section !== 'overview') crumbs.push({ label: t(`admin.nav.${section}`), to: accountId ? { to: '/admin/accounts' } : undefined })
  if (accountId) crumbs.push({ label: account.data?.account.display_name ?? t('admin.account.title') })
  // 除了「邀请」，各模块在正文里有自己的 <h1>，那时顶栏的当前页不再是标题；「只有管理员能看」也没有，用顶栏的
  const header = (heading: boolean) => <PageHeader root={accountId === undefined} heading={heading} crumbs={crumbs} showNodeStatus={false} />

  if (me.data && !isAdmin)
    return (
      <>
        {header(true)}
        <EmptyState title={t('admin.forbiddenTitle')}>{t('admin.forbiddenBody')}</EmptyState>
      </>
    )

  return (
    <>
      {header(section === 'invites')}
      <div className="min-h-0 flex-1 overflow-y-auto">
        <div className="mx-auto flex w-full max-w-6xl flex-col gap-4 p-4 md:flex-row md:gap-6 md:p-6">
          <nav aria-label={t('admin.title')} className="scroll-thin -mx-1 flex shrink-0 gap-1 overflow-x-auto px-1 md:mx-0 md:w-44 md:flex-col md:px-0" data-testid="admin-nav">
            {items.map((i) => (
              <Link
                key={i.to}
                to={i.to}
                activeOptions={{ exact: 'exact' in i && i.exact }}
                data-testid={`admin-nav-${i.id}`}
                // 窄屏上这一排横向滚动，滚动容器会裁掉画在外面的焦点环：画在里面
                className="rounded-md px-3 py-2 text-sm whitespace-nowrap text-fg-muted hover:bg-bg-hover focus-visible:-outline-offset-2 active:bg-fg/15 data-[status=active]:bg-accent-subtle data-[status=active]:font-medium data-[status=active]:text-fg-strong forced-colors:data-[status=active]:outline-1 forced-colors:data-[status=active]:-outline-offset-1"
              >
                {t(`admin.nav.${i.id}`)}
              </Link>
            ))}
          </nav>
          <div className="min-w-0 flex-1 space-y-6">
            {isAdmin ? <JumpBox /> : null}
            {isAdmin ? <Outlet /> : <Skeleton className="h-48" />}
          </div>
        </div>
      </div>
    </>
  )
}
