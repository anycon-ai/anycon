// `/admin` 的子布局（ADR-68 第 1 条）：和 `/settings`、节点设置共用一个外壳（`SettingsShell`，DESIGN.md「设置外壳」），
// 宽屏是左边一列导航（下面是跳转框）+ 内容栏（宽的那一档：表格和图表），手机是列表页（跳转框在列表上面）→ 点进一节。
// 手机上 `/admin` 是列表页，「概览」从列表点进 `/admin/overview`。不是有效管理员时整个区域只显示「只有管理员能看」，子页面不挂载、什么都不请求。
// 「邀请」只在 `single`：`multi` 没有邀请（`/api/invites` 是 404）。
import { Outlet, useNavigate, useRouterState } from '@tanstack/react-router'
import { useTranslation } from 'react-i18next'
import { useAdminAccount } from '@/api/accounts'
import { useConfig, useMe } from '@/api/queries'
import { PageHeader, type Crumb } from '@/components/PageHeader'
import { SettingsShell } from '@/components/SettingsShell'
import { isMultiMode } from '@/lib/oauth'
import { useIsWide } from '@/lib/useMediaQuery'
import { EmptyState, Skeleton } from '@/ui/Misc'
import { JumpBox } from './JumpBox'

export type AdminSection = 'overview' | 'accounts' | 'audit' | 'system' | 'invites'

/** 路径属于哪个模块（面包屑和导航高亮用）；账号详情算「账号」。 */
export function adminSectionOf(pathname: string): { section: AdminSection; accountId?: string } {
  const m = /^\/admin\/accounts\/([^/]+)/.exec(pathname)
  if (m) return { section: 'accounts', accountId: decodeURIComponent(m[1]!) }
  const seg = pathname.replace(/^\/admin\/?/, '').split('/')[0]
  // `/admin/overview` 是手机列表页点进来的「概览」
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

  const navigate = useNavigate()
  const wide = useIsWide()
  const phoneList = !wide && pathname.replace(/\/+$/, '') === '/admin'

  const item = (id: AdminSection, to: string) => ({ id, label: t(`admin.nav.${id}`), testId: `admin-nav-${id}`, to: { to }, current: section === id })
  const items = [
    { ...item('overview', '/admin'), phoneTo: { to: '/admin/overview' } },
    item('accounts', '/admin/accounts'),
    item('audit', '/admin/audit'),
    item('system', '/admin/system'),
    // 配置没到之前不知道模式，先不显示邀请
    ...(config.data !== undefined && !multi ? [item('invites', '/admin/invites')] : []),
  ]

  const crumbs: Crumb[] = [{ label: t('admin.title'), to: section === 'overview' ? undefined : { to: '/admin' } }]
  if (section !== 'overview') crumbs.push({ label: t(`admin.nav.${section}`), to: accountId ? { to: '/admin/accounts' } : undefined })
  if (accountId) crumbs.push({ label: account.data?.account.display_name ?? t('admin.account.title') })
  // 手机上一节的返回回到列表页，账号详情回到账号表；宽屏上没有返回按钮
  const back = wide || phoneList ? undefined : accountId ? () => void navigate({ to: '/admin/accounts' }) : () => void navigate({ to: '/admin' })
  // 各模块在正文里有自己的 <h1>，那时顶栏的当前页不再是标题；手机的列表页和「只有管理员能看」没有，用顶栏的
  const header = (heading: boolean) => <PageHeader root={accountId === undefined} heading={heading} crumbs={phoneList ? [{ label: t('admin.title') }] : crumbs} showNodeStatus={false} onBack={back} />

  if (me.data && !isAdmin)
    return (
      <>
        {header(true)}
        <EmptyState title={t('admin.forbiddenTitle')}>{t('admin.forbiddenBody')}</EmptyState>
      </>
    )

  return (
    <SettingsShell header={header(phoneList)} label={t('admin.title')} groups={[{ items }]} testId="admin-nav" phoneList={phoneList} wide navEnd={isAdmin ? <JumpBox compact={wide} /> : null}>
      {isAdmin ? <Outlet /> : <Skeleton className="h-48" />}
    </SettingsShell>
  )
}
