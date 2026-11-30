// 账号详情里的配额（只在 `multi`，详情带 `quota` 时）：四项的用量、生效的上限、单独设的值，以及编辑。
// 输入框空着是用默认值（发 `null`）；「全部恢复默认」是 `DELETE`。管理员可以给自己设。调低不断开已有的设备和连接。
import { useState } from 'react'
import { RotateCcw } from 'lucide-react'
import { useTranslation } from 'react-i18next'
import { useSetAccountQuota } from '@/api/accounts'
import type { ApiAdminQuota } from '@/api/types'
import { toast } from '@/stores/ui'
import { Button } from '@/ui/Button'
import { Input } from '@/ui/Field'
import { Card, Chip, SectionTitle } from '@/ui/Misc'
import { adminErrorText } from './errors'
import { inputsToOverride, overrideToInputs, parseLimit, QUOTA_KEYS, QUOTA_LIMIT_MAX, QUOTA_LIMIT_MIN, QUOTA_ROW, usageOf, type QuotaKey } from './quota'

export function AccountQuota({ accountId, quota }: { accountId: string; quota: ApiAdminQuota }) {
  // hub 回了新的单独配额（保存、恢复默认、别处改了之后重新拉）：表单按新值重来
  return <QuotaForm key={JSON.stringify(quota.override)} accountId={accountId} quota={quota} />
}

function QuotaForm({ accountId, quota }: { accountId: string; quota: ApiAdminQuota }) {
  const { t } = useTranslation()
  const save = useSetAccountQuota()
  const initial = overrideToInputs(quota.override)
  const [inputs, setInputs] = useState(initial)
  const [error, setError] = useState<string | null>(null)
  const next = inputsToOverride(inputs)
  const dirty = QUOTA_KEYS.some((k) => inputs[k].trim() !== initial[k])
  const hasOverride = QUOTA_KEYS.some((k) => quota.override[k] !== null)

  const submit = (reset: boolean): void => {
    setError(null)
    save.mutate(
      { id: accountId, override: reset ? null : next },
      {
        onSuccess: () => toast.success(reset ? t('admin.quota.resetDone') : t('admin.quota.saved')),
        onError: (e) => setError(adminErrorText(e, t, 'quota')),
      },
    )
  }

  return (
    <section data-testid="admin-account-quota">
      <SectionTitle>{t('admin.quota.title')}</SectionTitle>
      <p className="mb-3 text-sm text-fg-muted">{t('admin.quota.hint', { min: QUOTA_LIMIT_MIN, max: QUOTA_LIMIT_MAX })}</p>
      <form
        onSubmit={(e) => {
          e.preventDefault()
          if (next && dirty && !save.isPending) submit(false)
        }}
      >
        <Card className="divide-y divide-border">
          {QUOTA_KEYS.map((k) => (
            <QuotaRow key={k} k={k} quota={quota} value={inputs[k]} onChange={(v) => setInputs((cur) => ({ ...cur, [k]: v }))} />
          ))}
        </Card>
        {error ? (
          <p role="alert" className="mt-3 rounded-md border border-danger/40 bg-danger-subtle p-3 text-sm text-danger" data-testid="admin-quota-error">
            {error}
          </p>
        ) : null}
        <div className="mt-3 flex flex-wrap justify-end gap-2">
          <Button variant="outline" icon={<RotateCcw className="size-4" />} loading={save.isPending && save.variables?.override === null} disabled={!hasOverride || save.isPending} onClick={() => submit(true)} data-testid="admin-quota-reset">
            {t('admin.quota.reset')}
          </Button>
          <Button type="submit" variant="primary" loading={save.isPending && save.variables?.override !== null} disabled={!next || !dirty || save.isPending} data-testid="admin-quota-save">
            {t('common.save')}
          </Button>
        </div>
      </form>
    </section>
  )
}

function QuotaRow({ k, quota, value, onChange }: { k: QuotaKey; quota: ApiAdminQuota; value: string; onChange: (v: string) => void }) {
  const { t } = useTranslation()
  const { used, max } = usageOf(quota, k)
  const override = quota.override[k]
  const label = t(`quota.rows.${QUOTA_ROW[k]}.label`)
  const invalid = parseLimit(value) === undefined
  const id = `admin-quota-${k}`
  return (
    <div className="flex flex-wrap items-center gap-3 px-4 py-3" data-testid={`admin-quota-${k}`}>
      <div className="min-w-0 flex-1 space-y-0.5">
        <label htmlFor={id} className="block text-sm font-medium">
          {label}
        </label>
        <p className="flex flex-wrap items-center gap-2 text-xs text-fg-subtle">
          <span className="font-mono" data-testid={`admin-quota-${k}-usage`}>
            {max === null ? t('quota.usedUnlimited', { used }) : t('quota.usedOfMax', { used, max })}
          </span>
          {override === null ? <Chip>{t('admin.quota.default')}</Chip> : <Chip tone="accent">{t('admin.quota.custom')}</Chip>}
        </p>
        {invalid ? (
          <p className="text-xs text-danger" id={`${id}-error`}>
            {t('admin.quota.invalid', { min: QUOTA_LIMIT_MIN, max: QUOTA_LIMIT_MAX })}
          </p>
        ) : null}
      </div>
      <Input
        id={id}
        className="w-32"
        inputMode="numeric"
        autoComplete="off"
        value={value}
        onChange={(e) => onChange(e.target.value)}
        // 没单独设时生效的就是默认值，提示里写出来；设过的就不知道默认是多少
        placeholder={override === null && max !== null ? t('admin.quota.defaultValue', { value: max }) : t('admin.quota.default')}
        aria-invalid={invalid ? true : undefined}
        aria-describedby={invalid ? `${id}-error` : undefined}
        data-testid={`admin-quota-${k}-input`}
      />
    </div>
  )
}
