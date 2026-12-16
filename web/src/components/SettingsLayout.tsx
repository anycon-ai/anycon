import { Link, Outlet } from '@tanstack/react-router'
import { useTranslation } from 'react-i18next'
import { useConfig } from '@/api/queries'
import { isMultiMode } from '@/lib/oauth'
import { PageHeader } from './PageHeader'

export function SettingsLayout() {
  const { t } = useTranslation()
  const multi = isMultiMode(useConfig().data)
  const items = [
    { to: '/settings', label: t('settings.profile'), exact: true, id: 'profile' },
    { to: '/settings/login', label: t('settings.login'), id: 'login' },
    { to: '/settings/sessions', label: t('settings.sessions'), id: 'sessions' },
    { to: '/settings/devices', label: t('settings.devices'), id: 'devices' },
    // 配额只有 `multi` 才有
    ...(multi ? [{ to: '/settings/quota', label: t('settings.quota'), id: 'quota' } as const] : []),
    { to: '/settings/notifications', label: t('settings.notifications'), id: 'notifications' },
    { to: '/settings/appearance', label: t('settings.appearance'), id: 'appearance' },
    { to: '/settings/data', label: t('settings.data'), id: 'data' },
  ] as const
  return (
    <>
      {/* 各个子页在正文里有自己的 <h1>（「外观」……），顶栏的「账号设置」不再是标题 */}
      <PageHeader root heading={false} crumbs={[{ label: t('settings.title') }]} showNodeStatus={false} />
      <div className="min-h-0 flex-1 overflow-y-auto">
        <div className="mx-auto flex w-full max-w-4xl flex-col gap-6 p-4 md:flex-row md:p-6">
          <nav aria-label={t('settings.title')} className="flex shrink-0 gap-1 overflow-x-auto md:w-48 md:flex-col">
            {items.map((i) => (
              <Link
                key={i.to}
                to={i.to}
                activeOptions={{ exact: 'exact' in i && i.exact }}
                data-testid={`settings-nav-${i.id}`}
                // 窄屏上这一排横向滚动，滚动容器会裁掉画在外面的焦点环：画在里面
                className="rounded-md px-3 py-2 text-sm whitespace-nowrap text-fg-muted hover:bg-bg-hover focus-visible:-outline-offset-2 active:bg-fg/15 data-[status=active]:bg-accent-subtle data-[status=active]:font-medium data-[status=active]:text-fg-strong forced-colors:data-[status=active]:outline-1 forced-colors:data-[status=active]:-outline-offset-1"
              >
                {i.label}
              </Link>
            ))}
          </nav>
          <div className="min-w-0 flex-1">
            <Outlet />
          </div>
        </div>
      </div>
    </>
  )
}
