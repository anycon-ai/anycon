// 管理员删账号的确认框（账号列表和账号详情共用）：写明后果，hub 回的错误留在框里。
import { useState } from 'react'
import { useTranslation } from 'react-i18next'
import { useAdminDeleteAccount } from '@/api/accounts'
import type { ApiAdminAccount } from '@/api/types'
import { toast } from '@/stores/ui'
import { ConfirmDialog } from './ConfirmDialog'
import { adminErrorText } from './errors'

/** `account` 不是 null 时打开。删掉之后提示一次，再调 `onDeleted`（详情页借它回到列表）。 */
export function DeleteAccountConfirm({ account, onClose, onDeleted }: { account: Pick<ApiAdminAccount, 'id' | 'display_name'> | null; onClose: () => void; onDeleted?: () => void }) {
  const { t } = useTranslation()
  const del = useAdminDeleteAccount()
  const [error, setError] = useState<string | null>(null)
  const close = (): void => {
    setError(null)
    onClose()
  }
  return (
    <ConfirmDialog
      open={account !== null}
      onClose={close}
      title={t('admin.accounts.deleteTitle', { name: account?.display_name ?? '' })}
      description={t('admin.accounts.deleteBody')}
      confirmLabel={t('admin.accounts.deleteConfirm')}
      pending={del.isPending}
      error={error}
      testId="admin-delete"
      onConfirm={() => {
        if (!account) return
        setError(null)
        del.mutate(account.id, {
          onSuccess: () => {
            toast.success(t('admin.accounts.deleted', { name: account.display_name }))
            close()
            onDeleted?.()
          },
          onError: (e) => setError(adminErrorText(e, t)),
        })
      }}
    />
  )
}
