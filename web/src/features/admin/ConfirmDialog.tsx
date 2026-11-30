// 管理页的确认框：标题、后果说明、可选的表单内容、hub 回的错误（留在框里，可以重试）、取消 / 确认。
// 请求在路上时关不掉，免得结果回来时已经看不到。
import type { ReactNode } from 'react'
import { useTranslation } from 'react-i18next'
import { Button } from '@/ui/Button'
import { Dialog } from '@/ui/Overlay'

/** `testId`：对话框是 `<testId>-dialog`，确认按钮 `<testId>-confirm`，错误 `<testId>-error`。 */
export function ConfirmDialog({
  open,
  onClose,
  title,
  description,
  confirmLabel,
  onConfirm,
  pending,
  error,
  tone = 'danger',
  confirmDisabled,
  testId,
  children,
}: {
  open: boolean
  onClose: () => void
  title: string
  description?: string
  confirmLabel: string
  onConfirm: () => void
  pending: boolean
  error: string | null
  tone?: 'danger' | 'primary'
  confirmDisabled?: boolean
  testId: string
  children?: ReactNode
}) {
  const { t } = useTranslation()
  return (
    <Dialog
      open={open}
      onOpenChange={(o) => {
        if (!o && !pending) onClose()
      }}
      title={title}
      description={description}
      closeLabel={t('common.close')}
      testId={`${testId}-dialog`}
    >
      <form
        className="space-y-4"
        onSubmit={(e) => {
          e.preventDefault()
          if (!pending && !confirmDisabled) onConfirm()
        }}
      >
        {children}
        {error ? (
          <p role="alert" className="rounded-md border border-danger/40 bg-danger-subtle p-3 text-sm text-danger" data-testid={`${testId}-error`}>
            {error}
          </p>
        ) : null}
        <div className="flex flex-wrap justify-end gap-2">
          <Button variant="outline" disabled={pending} onClick={onClose}>
            {t('common.cancel')}
          </Button>
          <Button type="submit" variant={tone} loading={pending} disabled={confirmDisabled} data-testid={`${testId}-confirm`}>
            {confirmLabel}
          </Button>
        </div>
      </form>
    </Dialog>
  )
}
