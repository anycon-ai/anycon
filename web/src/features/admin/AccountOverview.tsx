// 账号详情的头部（spec/web.md § 4.10）：账号行的字段、停用信息、登录方式、浏览器会话的个数，以及停用 / 恢复、
// 踢掉全部浏览器会话、删除。hub 不许对自己做的（停用、踢会话、删除）在自己的账号上禁用；有效管理员不能被停用，按钮也禁用。
import { useId, useState } from 'react'
import { useNavigate } from '@tanstack/react-router'
import type { TFunction } from 'i18next'
import { Ban, LogOut, Pencil, Trash2, UserCheck } from 'lucide-react'
import { useTranslation } from 'react-i18next'
import { useRevokeAccountSessions, useSuspendAccount } from '@/api/accounts'
import type { ApiAdminAccountDetail, LoginMethod } from '@/api/types'
import { formatDateTime } from '@/lib/format'
import { isOAuthProvider } from '@/lib/oauth'
import { toast } from '@/stores/ui'
import { Button } from '@/ui/Button'
import { Field, Textarea } from '@/ui/Field'
import { Card, Chip, CopyButton } from '@/ui/Misc'
import { ConfirmDialog } from './ConfirmDialog'
import { DeleteAccountConfirm } from './DeleteAccountConfirm'
import { adminErrorText } from './errors'

/** 停用备注的上限（hub 按字符数算，超了 `400 bad_request`）。 */
export const SUSPEND_NOTE_MAX = 500

type Dialogs = null | 'suspend' | 'note' | 'unsuspend' | 'sessions' | 'delete'

/** 登录方式的名字（详情页的登录方式、系统页的生效配置）。 */
export function methodLabel(t: TFunction, m: LoginMethod | string): string {
  if (isOAuthProvider(m)) return t(`oauth.provider.${m}`)
  if (m === 'email') return t('admin.account.methodEmail')
  if (m === 'token') return t('admin.account.methodToken')
  return m
}

export function AccountOverview({ detail, meId }: { detail: ApiAdminAccountDetail; meId: string | undefined }) {
  const { t, i18n } = useTranslation()
  const navigate = useNavigate()
  const a = detail.account
  const self = a.id === meId
  const suspended = a.suspended_at_ms !== undefined && a.suspended_at_ms !== null
  const suspend = useSuspendAccount()
  const sessions = useRevokeAccountSessions()
  const [open, setOpen] = useState<Dialogs>(null)
  const [note, setNote] = useState('')
  const [error, setError] = useState<string | null>(null)
  const selfHint = self ? t('errors.api.cannot_modify_self') : undefined
  // 有效管理员不能被停用（`409 target_is_admin`）：库里的先取消管理员，ANYCON_ADMIN_EMAILS 里的要改配置
  const suspendBlocked = self || a.is_admin
  const suspendHint = selfHint ?? (a.is_admin ? t('admin.errors.target_is_admin') : undefined)
  // 为什么按钮是灰的：写在按钮下面（不只放在悬停提示里，键盘、触屏、读屏都看得到），禁用的按钮用 aria-describedby 指向它
  const hintId = useId()
  const describe = (hint: string | undefined): string | undefined => (hint ? hintId : undefined)

  const openDialog = (d: Dialogs): void => {
    setError(null)
    if (d === 'suspend' || d === 'note') setNote(a.suspend_note ?? '')
    setOpen(d)
  }
  const close = (): void => setOpen(null)

  const submitSuspend = (): void => {
    setError(null)
    suspend.mutate(
      { id: a.id, suspend: true, note: note.trim() || undefined },
      {
        onSuccess: () => {
          toast.success(open === 'note' ? t('admin.account.noteSaved') : t('admin.account.suspendedToast', { name: a.display_name }))
          close()
        },
        onError: (e) => setError(adminErrorText(e, t, 'suspend')),
      },
    )
  }

  const by = a.suspended_by ? (a.suspended_by === meId ? t('admin.account.byYou') : a.suspended_by) : null

  return (
    <Card className="space-y-4 p-4" testId="admin-account-overview">
      <div className="space-y-1">
        <h1 className="flex flex-wrap items-center gap-2 text-xl font-semibold">
          <span className="min-w-0 truncate">{a.display_name}</span>
          {self ? <Chip tone="neutral">{t('admin.accounts.you')}</Chip> : null}
          {a.is_admin ? <Chip tone="accent">{t('settings.admin')}</Chip> : null}
          {a.admin_by_config ? (
            <Chip tone="info" title={t('admin.accounts.byConfigHint')}>
              {t('admin.accounts.byConfig')}
            </Chip>
          ) : null}
          {suspended ? (
            <Chip tone="danger" testId="admin-account-suspended-chip">
              {t('admin.accounts.suspended')}
            </Chip>
          ) : null}
        </h1>
        <p className="text-sm text-fg-muted">{a.email || t('admin.accounts.noEmail')}</p>
      </div>

      <dl className="grid grid-cols-[auto_1fr] items-center gap-x-4 gap-y-2 text-sm">
        <dt className="text-fg-muted">{t('admin.account.id')}</dt>
        <dd className="flex min-w-0 items-center gap-1">
          <code className="truncate font-mono text-xs" data-testid="admin-account-id">
            {a.id}
          </code>
          <CopyButton text={a.id} iconOnly />
        </dd>
        <dt className="text-fg-muted">{t('admin.account.joined')}</dt>
        <dd>{formatDateTime(a.created_at_ms, i18n.language)}</dd>
        <dt className="text-fg-muted">{t('admin.account.loginMethods')}</dt>
        <dd className="flex flex-wrap gap-1" data-testid="admin-account-methods">
          {detail.login_methods.length > 0 ? detail.login_methods.map((m) => <Chip key={m}>{methodLabel(t, m)}</Chip>) : <span className="text-fg-subtle">{t('admin.account.noMethods')}</span>}
        </dd>
        <dt className="text-fg-muted">{t('admin.account.browserSessions')}</dt>
        <dd className="flex flex-wrap items-center gap-2">
          <span data-testid="admin-account-sessions">{t('admin.account.sessionsCount', { count: detail.browser_sessions })}</span>
          <Button size="sm" variant="outline" icon={<LogOut className="size-4" />} disabled={self || detail.browser_sessions === 0} title={selfHint} aria-describedby={describe(selfHint)} onClick={() => openDialog('sessions')} data-testid="admin-sessions-revoke">
            {t('admin.account.signOutAll')}
          </Button>
        </dd>
      </dl>

      {suspended ? (
        <div className="space-y-2 rounded-md border border-danger/40 bg-danger-subtle p-3 text-sm" data-testid="admin-account-suspension">
          <p className="font-medium text-danger">
            {by
              ? t('admin.account.suspendedAtBy', { when: formatDateTime(a.suspended_at_ms ?? 0, i18n.language), by })
              : t('admin.account.suspendedAt', { when: formatDateTime(a.suspended_at_ms ?? 0, i18n.language) })}
          </p>
          <p className="whitespace-pre-wrap break-words text-fg" data-testid="admin-account-note">
            {a.suspend_note ? a.suspend_note : <span className="text-fg-subtle">{t('admin.account.noNote')}</span>}
          </p>
          <p className="text-xs text-fg-muted">{t('admin.account.noteHint')}</p>
        </div>
      ) : null}

      <div className="flex flex-wrap gap-2 border-t border-border pt-4">
        {suspended ? (
          <>
            <Button size="sm" variant="primary" icon={<UserCheck className="size-4" />} disabled={self} title={selfHint} aria-describedby={describe(selfHint)} onClick={() => openDialog('unsuspend')} data-testid="admin-unsuspend">
              {t('admin.account.unsuspend')}
            </Button>
            <Button size="sm" variant="outline" icon={<Pencil className="size-4" />} disabled={self} title={selfHint} aria-describedby={describe(selfHint)} onClick={() => openDialog('note')} data-testid="admin-edit-note">
              {t('admin.account.editNote')}
            </Button>
          </>
        ) : (
          <Button size="sm" variant="outline-danger" icon={<Ban className="size-4" />} disabled={suspendBlocked} title={suspendHint} aria-describedby={describe(suspendHint)} onClick={() => openDialog('suspend')} data-testid="admin-suspend">
            {t('admin.account.suspend')}
          </Button>
        )}
        <Button size="sm" variant="outline-danger" icon={<Trash2 className="size-4" />} disabled={self} title={selfHint} aria-describedby={describe(selfHint)} onClick={() => openDialog('delete')} data-testid="admin-account-delete">
          {t('admin.accounts.delete')}
        </Button>
      </div>
      {/* 自己的账号：这些按钮都不能用；管理员（没停用时）：「停用」不能用 */}
      {selfHint || (!suspended && suspendHint) ? (
        <p id={hintId} className="text-xs text-fg-muted" data-testid="admin-account-disabled-hint">
          {selfHint ?? suspendHint}
        </p>
      ) : null}

      <ConfirmDialog
        open={open === 'suspend' || open === 'note'}
        onClose={close}
        title={open === 'note' ? t('admin.account.editNoteTitle') : t('admin.account.suspendTitle', { name: a.display_name })}
        description={open === 'note' ? undefined : t('admin.account.suspendBody')}
        confirmLabel={open === 'note' ? t('admin.account.saveNote') : t('admin.account.suspendConfirm')}
        tone={open === 'note' ? 'primary' : 'danger'}
        onConfirm={submitSuspend}
        pending={suspend.isPending}
        confirmDisabled={[...note.trim()].length > SUSPEND_NOTE_MAX}
        error={error}
        testId="admin-suspend"
      >
        <Field label={t('admin.account.noteLabel')} htmlFor="admin-suspend-note" hint={t('admin.account.noteFieldHint', { used: [...note].length, max: SUSPEND_NOTE_MAX })} error={[...note.trim()].length > SUSPEND_NOTE_MAX ? t('admin.account.noteTooLong', { max: SUSPEND_NOTE_MAX }) : null}>
          <Textarea id="admin-suspend-note" rows={3} value={note} onChange={(e) => setNote(e.target.value)} data-testid="admin-suspend-note" autoFocus />
        </Field>
      </ConfirmDialog>

      <ConfirmDialog
        open={open === 'unsuspend'}
        onClose={close}
        title={t('admin.account.unsuspendTitle', { name: a.display_name })}
        description={t('admin.account.unsuspendBody')}
        confirmLabel={t('admin.account.unsuspend')}
        tone="primary"
        pending={suspend.isPending}
        error={error}
        testId="admin-unsuspend"
        onConfirm={() => {
          setError(null)
          suspend.mutate(
            { id: a.id, suspend: false },
            {
              onSuccess: () => {
                toast.success(t('admin.account.unsuspendedToast', { name: a.display_name }))
                close()
              },
              onError: (e) => setError(adminErrorText(e, t)),
            },
          )
        }}
      />

      <ConfirmDialog
        open={open === 'sessions'}
        onClose={close}
        title={t('admin.account.signOutAllTitle', { name: a.display_name })}
        description={t('admin.account.signOutAllBody', { count: detail.browser_sessions })}
        confirmLabel={t('admin.account.signOutAll')}
        pending={sessions.isPending}
        error={error}
        testId="admin-sessions"
        onConfirm={() => {
          setError(null)
          sessions.mutate(a.id, {
            onSuccess: () => {
              toast.success(t('admin.account.signedOutToast', { name: a.display_name }))
              close()
            },
            onError: (e) => setError(adminErrorText(e, t)),
          })
        }}
      />

      <DeleteAccountConfirm account={open === 'delete' ? a : null} onClose={close} onDeleted={() => void navigate({ to: '/admin/accounts' })} />
    </Card>
  )
}
