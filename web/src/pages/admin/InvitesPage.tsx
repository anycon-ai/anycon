// `/admin/invites`：邀请链接的生成 / 复制 / 撤销，只有 `single`。`multi` 没有邀请：这一页只说明这一点，不请求 `/api/invites`（那里是 404）。
import { useState } from 'react'
import { Plus, Trash2 } from 'lucide-react'
import { useTranslation } from 'react-i18next'
import { useConfig, useCreateInvite, useDeleteInvite, useInvites } from '@/api/queries'
import type { ApiInviteCreated } from '@/api/types'
import { describeError } from '@/lib/errors'
import { formatDateTime } from '@/lib/format'
import { isMultiMode } from '@/lib/oauth'
import { toast } from '@/stores/ui'
import { Button } from '@/ui/Button'
import { Field, Input } from '@/ui/Field'
import { Card, Chip, CopyButton, EmptyState, Skeleton } from '@/ui/Misc'
import { Dialog } from '@/ui/Overlay'
import { Select, SelectOption } from '@/ui/Select'

export function InvitesPage() {
  const { t, i18n } = useTranslation()
  const config = useConfig()
  // 配置没到之前不知道有没有邀请：先不拉
  const invitesEnabled = config.data !== undefined && !isMultiMode(config.data)
  const invites = useInvites(invitesEnabled)
  const create = useCreateInvite()
  const del = useDeleteInvite()
  const [open, setOpen] = useState(false)
  const [note, setNote] = useState('')
  const [ttl, setTtl] = useState('168')
  const [created, setCreated] = useState<ApiInviteCreated | null>(null)

  if (config.data === undefined) return <Skeleton className="h-24" />
  if (!invitesEnabled) return <EmptyState title={t('admin.invitesMultiTitle')}>{t('admin.invitesMultiBody')}</EmptyState>

  return (
    <>
      <section data-testid="admin-invites">
        {/* 和管理的其他各节一样，标题是内容栏顶上的 <h1>（DESIGN.md「设置外壳」） */}
        <div className="mb-2 flex items-center justify-between gap-2">
          <h1 className="text-xl font-semibold">{t('admin.invites')}</h1>
          <Button size="sm" variant="primary" icon={<Plus className="size-4" />} onClick={() => { setNote(''); setCreated(null); setOpen(true) }} data-testid="invite-new">
            {t('admin.inviteNew')}
          </Button>
        </div>
        <p className="mb-3 text-sm text-fg-muted">{t('admin.invitesHint')}</p>
        {invites.isLoading ? <Skeleton className="h-14" /> : null}
        {invites.data && invites.data.length === 0 ? <p className="text-sm text-fg-subtle">{t('admin.noInvites')}</p> : null}
        <ul className="space-y-2" data-testid="invite-list">
          {(invites.data ?? []).map((inv) => {
            const expired = inv.expires_at_ms < Date.now()
            return (
              <li key={inv.id}>
                <Card className="flex items-center gap-3 p-3">
                  <div className="min-w-0 flex-1">
                    <p className="flex flex-wrap items-center gap-2 text-sm font-medium">
                      <span className="truncate">{inv.note || t('admin.noNote')}</span>
                      {inv.used ? <Chip tone="success">{t('admin.used')}</Chip> : expired ? <Chip tone="neutral">{t('admin.expired')}</Chip> : <Chip tone="info">{t('admin.pending')}</Chip>}
                    </p>
                    <p className="text-xs text-fg-subtle">{t('admin.expires', { when: formatDateTime(inv.expires_at_ms, i18n.language) })}</p>
                  </div>
                  <Button size="sm" variant="outline-danger" icon={<Trash2 className="size-4" />} onClick={() => del.mutate(inv.id, { onError: (e) => toast.error(describeError(e, t)) })} aria-label={t('admin.revoke')}>
                    <span className="hidden sm:inline">{t('admin.revoke')}</span>
                  </Button>
                </Card>
              </li>
            )
          })}
        </ul>
      </section>

      <Dialog open={open} onOpenChange={setOpen} title={created ? t('admin.inviteCreated') : t('admin.inviteNew')} closeLabel={t('common.close')}>
        {created ? (
          <div className="space-y-3" data-testid="invite-created">
            <p className="text-sm text-warning">{t('admin.inviteOnce')}</p>
            <code className="block break-all rounded-md bg-bg-muted px-3 py-2 font-mono text-sm" data-testid="invite-url">
              {created.url}
            </code>
            <div className="flex justify-between">
              <CopyButton text={created.url} />
              <Button variant="primary" onClick={() => setOpen(false)}>
                {t('common.done')}
              </Button>
            </div>
          </div>
        ) : (
          <form
            className="space-y-4"
            onSubmit={(e) => {
              e.preventDefault()
              create.mutate({ note: note.trim() || undefined, ttl_hours: Number(ttl) }, { onSuccess: setCreated, onError: (err) => toast.error(describeError(err, t)) })
            }}
          >
            <Field label={t('admin.note')} htmlFor="invite-note">
              <Input id="invite-note" value={note} onChange={(e) => setNote(e.target.value)} placeholder={t('admin.notePlaceholder')} autoFocus maxLength={120} />
            </Field>
            <Field label={t('admin.ttl')} htmlFor="invite-ttl">
              <Select id="invite-ttl" value={ttl} onValueChange={setTtl}>
                <SelectOption value="24">{t('admin.ttl1d')}</SelectOption>
                <SelectOption value="168">{t('admin.ttl7d')}</SelectOption>
                <SelectOption value="720">{t('admin.ttl30d')}</SelectOption>
              </Select>
            </Field>
            <div className="flex justify-end">
              <Button type="submit" variant="primary" loading={create.isPending}>
                {t('admin.inviteCreate')}
              </Button>
            </div>
          </form>
        )}
      </Dialog>
    </>
  )
}
