// 账号详情里的设备（未吊销的）：名称、种类、平台、创建时间、最近在线、此刻在线时它报的版本；不含 IP 前缀（hub.md § 5）。
// 吊销走确认框（`DELETE /api/admin/accounts/:id/devices/:device_id`）。管理员自己的设备在账号设置里管，这里禁用。
import { useState } from 'react'
import { Trash2 } from 'lucide-react'
import { useTranslation } from 'react-i18next'
import { useAdminRevokeDevice } from '@/api/accounts'
import type { ApiAdminDevice } from '@/api/types'
import { formatDateTime, formatRelative } from '@/lib/format'
import { toast } from '@/stores/ui'
import { Button } from '@/ui/Button'
import { Card, Chip, Dot, SectionTitle } from '@/ui/Misc'
import { ConfirmDialog } from './ConfirmDialog'
import { adminErrorText } from './errors'

export function AccountDevices({ accountId, devices, self }: { accountId: string; devices: ApiAdminDevice[]; self: boolean }) {
  const { t, i18n } = useTranslation()
  const revoke = useAdminRevokeDevice()
  const [target, setTarget] = useState<ApiAdminDevice | null>(null)
  const [error, setError] = useState<string | null>(null)
  const close = (): void => {
    setError(null)
    setTarget(null)
  }

  return (
    <section data-testid="admin-account-devices">
      <SectionTitle>{t('admin.account.devices', { count: devices.length })}</SectionTitle>
      {devices.length === 0 ? <p className="text-sm text-fg-subtle">{t('admin.account.noDevices')}</p> : null}
      <ul className="space-y-2">
        {devices.map((d) => (
          <li key={d.id} data-testid={`admin-device-${d.id}`}>
            <Card className="flex flex-wrap items-center gap-3 p-3">
              <div className="min-w-0 flex-1 space-y-0.5">
                <p className="flex flex-wrap items-center gap-2 text-sm font-medium">
                  <span className="truncate">{d.name}</span>
                  <Chip>{d.kind}</Chip>
                </p>
                <p className="flex flex-wrap items-center gap-x-3 text-xs text-fg-subtle">
                  <span className="inline-flex items-center gap-1">
                    <Dot tone={d.online ? 'success' : 'neutral'} />
                    {d.online ? t('devices.online') : d.last_seen_ms ? t('devices.lastSeen', { when: formatRelative(d.last_seen_ms, i18n.language) }) : t('devices.offline')}
                  </span>
                  {d.online && d.version ? <span data-testid={`admin-device-version-${d.id}`}>{t('admin.account.deviceVersion', { version: d.version })}</span> : null}
                  <span>{d.platform}</span>
                  {d.origin ? <span className="truncate">{d.origin}</span> : null}
                  <span>{t('admin.account.deviceCreated', { when: formatDateTime(d.created_at_ms, i18n.language) })}</span>
                </p>
              </div>
              <Button
                size="sm"
                variant="outline-danger"
                icon={<Trash2 className="size-4" />}
                disabled={self}
                title={self ? t('errors.api.cannot_modify_self') : undefined}
                onClick={() => {
                  setError(null)
                  setTarget(d)
                }}
                data-testid={`admin-device-revoke-${d.id}`}
              >
                {t('devices.revoke')}
              </Button>
            </Card>
          </li>
        ))}
      </ul>

      <ConfirmDialog
        open={target !== null}
        onClose={close}
        title={t('devices.revokeTitle', { name: target?.name ?? '' })}
        description={target?.kind === 'daemon' ? t('admin.account.revokeNodeBody') : t('admin.account.revokeBody')}
        confirmLabel={t('devices.revoke')}
        pending={revoke.isPending}
        error={error}
        testId="admin-device-revoke"
        onConfirm={() => {
          if (!target) return
          setError(null)
          revoke.mutate(
            { id: accountId, deviceId: target.id },
            {
              onSuccess: () => {
                toast.success(t('admin.account.deviceRevoked', { name: target.name }))
                close()
              },
              onError: (e) => setError(adminErrorText(e, t, 'device')),
            },
          )
        }}
      />
    </section>
  )
}
