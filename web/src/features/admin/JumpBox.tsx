// 管理区顶部的跳转框（ADR-68 第 3 条）：贴一个账号 id、设备 id（包括已吊销的）或完整的邮箱，直接去那个账号的详情页。
// 只做正好相等的匹配（`GET /api/admin/lookup?q=`）；子串搜索是账号表的事。`404` 在框下面说「没有匹配的」。
import { useState } from 'react'
import { useNavigate } from '@tanstack/react-router'
import { CornerDownLeft } from 'lucide-react'
import { useTranslation } from 'react-i18next'
import { useAdminLookup } from '@/api/admin'
import { ApiError } from '@/api/client'
import { describeError } from '@/lib/errors'
import { Button } from '@/ui/Button'
import { Input } from '@/ui/Field'

export function JumpBox() {
  const { t } = useTranslation()
  const navigate = useNavigate()
  const lookup = useAdminLookup()
  const [q, setQ] = useState('')
  const [error, setError] = useState<string | null>(null)

  return (
    <form
      role="search"
      aria-label={t('admin.jump.label')}
      className="space-y-1"
      onSubmit={(e) => {
        e.preventDefault()
        const v = q.trim()
        if (!v) return
        setError(null)
        lookup.mutate(v, {
          onSuccess: (hit) => {
            setQ('')
            void navigate({ to: '/admin/accounts/$id', params: { id: hit.account_id } })
          },
          onError: (err) => setError(err instanceof ApiError && err.status === 404 ? t('admin.jump.notFound') : describeError(err, t)),
        })
      }}
    >
      <div className="flex gap-2">
        <Input
          value={q}
          onChange={(e) => {
            setQ(e.target.value)
            setError(null)
          }}
          placeholder={t('admin.jump.placeholder')}
          aria-label={t('admin.jump.label')}
          aria-invalid={error !== null}
          aria-describedby={error ? 'admin-jump-error' : undefined}
          autoComplete="off"
          spellCheck={false}
          className="font-mono text-[0.8125rem] placeholder:font-sans"
          data-testid="admin-jump-input"
        />
        <Button type="submit" variant="outline" icon={<CornerDownLeft className="size-4" />} loading={lookup.isPending} disabled={!q.trim()} data-testid="admin-jump-go">
          {t('admin.jump.go')}
        </Button>
      </div>
      {error ? (
        <p id="admin-jump-error" role="alert" className="text-xs text-danger" data-testid="admin-jump-error">
          {error}
        </p>
      ) : null}
    </form>
  )
}
