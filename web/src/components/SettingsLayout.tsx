import { Outlet, useNavigate, useRouterState } from '@tanstack/react-router'
import { useTranslation } from 'react-i18next'
import { useConfig } from '@/api/queries'
import { isMultiMode } from '@/lib/oauth'
import { useIsWide } from '@/lib/useMediaQuery'
import { PageHeader } from './PageHeader'
import { SettingsShell, type SettingsNavGroup } from './SettingsShell'

/**
 * `/settings` 的子布局（外壳见 DESIGN.md「设置外壳」）。导航分两组：跟着账号走的（资料、登录方式、会话、设备、配额）
 * 和只属于这个浏览器的（通知、外观、本机存储），顺序和原来一样。
 * 手机上 `/settings` 是列表页，「个人资料」从列表点进 `/settings/profile`；其余各节的地址两边一样，能直接打开。
 */
export function SettingsLayout() {
  const { t } = useTranslation()
  const navigate = useNavigate()
  const multi = isMultiMode(useConfig().data)
  const wide = useIsWide()
  const pathname = useRouterState({ select: (s) => s.location.pathname }).replace(/\/+$/, '')
  const section = pathname === '/settings' || pathname === '/settings/profile' ? 'profile' : pathname.slice('/settings/'.length).split('/')[0]
  const item = (id: string, label: string, to: string) => ({ id, label, testId: `settings-nav-${id}`, to: { to }, current: section === id })
  const groups: SettingsNavGroup[] = [
    {
      title: t('settings.groupAccount'),
      items: [
        { ...item('profile', t('settings.profile'), '/settings'), phoneTo: { to: '/settings/profile' } },
        item('login', t('settings.login'), '/settings/login'),
        item('sessions', t('settings.sessions'), '/settings/sessions'),
        item('devices', t('settings.devices'), '/settings/devices'),
        // 配额只有 `multi` 才有
        ...(multi ? [item('quota', t('settings.quota'), '/settings/quota')] : []),
      ],
    },
    {
      title: t('settings.groupBrowser'),
      items: [item('notifications', t('settings.notifications'), '/settings/notifications'), item('appearance', t('settings.appearance'), '/settings/appearance'), item('data', t('settings.data'), '/settings/data')],
    },
  ]
  const phoneList = !wide && pathname === '/settings'
  return (
    <SettingsShell
      // 各个子页在正文里有自己的 <h1>（「外观」……），顶栏的「账号设置」不再是标题；手机的列表页上没有别的标题，顶栏的就是
      header={<PageHeader root heading={phoneList} crumbs={[{ label: t('settings.title') }]} showNodeStatus={false} onBack={!wide && !phoneList ? () => void navigate({ to: '/settings' }) : undefined} />}
      label={t('settings.title')}
      groups={groups}
      testId="settings-nav"
      phoneList={phoneList}
    >
      <Outlet />
    </SettingsShell>
  )
}
