// `/admin/audit`：全局审计（ADR-68 第 4 条，spec/web.md § 4.10）。最新的在前，「加载更多」（游标在 `X-Next-Cursor`），不轮询。
// 过滤：事件（多选，§ 9 的事件名）、账号 id、设备 id、操作者 id、时间范围（含开始、不含结束），以及几个预设视图——
// 预设只是几组固定的参数。过滤都在地址的查询参数里。审计行里的 IP 前缀和 UA 不显示（ADR-67 第 5 条）。
import { useState } from 'react'
import { ChevronDown, X } from 'lucide-react'
import { useTranslation } from 'react-i18next'
import { useAdminAudit } from '@/api/accounts'
import { useMe } from '@/api/queries'
import { AUDIT_EVENTS, auditEventLabel } from '@/features/admin/audit'
import { AuditList } from '@/features/admin/AuditList'
import { FilterToggle } from '@/features/admin/FilterToggle'
import { activeAuditPreset, AUDIT_EVENTS_MAX, AUDIT_PRESETS, auditFilter, parseAuditEvents, parseAuditSearch, type AuditSearch } from '@/features/admin/search'
import { describeError } from '@/lib/errors'
import { Button } from '@/ui/Button'
import { Field, Input } from '@/ui/Field'
import { Menu, MenuCheckboxItem, MenuContent, MenuItem, MenuSeparator, MenuTrigger } from '@/ui/Menu'
import { Skeleton } from '@/ui/Misc'
import { Disclosure } from '@/ui/Disclosure'

/** 毫秒 ↔ `<input type="datetime-local">` 的值（本地时间，到分钟）。 */
export function toLocalInput(ms: number | undefined): string {
  if (ms === undefined) return ''
  const d = new Date(ms)
  const pad = (n: number): string => String(n).padStart(2, '0')
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}T${pad(d.getHours())}:${pad(d.getMinutes())}`
}
export function fromLocalInput(v: string): number | undefined {
  if (!v) return undefined
  const ms = new Date(v).getTime()
  return Number.isFinite(ms) ? ms : undefined
}

/** 账号、设备、操作者、时间范围：改完点「应用」（或回车）才进地址；地址变了（预设、后退）就按新值重来。 */
function FieldFilters({ search, onApply }: { search: AuditSearch; onApply: (s: AuditSearch) => void }) {
  const { t } = useTranslation()
  const [account, setAccount] = useState(search.account ?? '')
  const [device, setDevice] = useState(search.device ?? '')
  const [actor, setActor] = useState(search.actor ?? '')
  const [from, setFrom] = useState(toLocalInput(search.from))
  const [to, setTo] = useState(toLocalInput(search.to))
  const fromMs = fromLocalInput(from)
  const toMs = fromLocalInput(to)
  const badRange = fromMs !== undefined && toMs !== undefined && fromMs >= toMs
  return (
    <form
      className="grid gap-3 sm:grid-cols-2 lg:grid-cols-3"
      data-testid="admin-audit-filters"
      onSubmit={(e) => {
        e.preventDefault()
        if (badRange) return
        onApply(parseAuditSearch({ ...search, account, device, actor, from: fromMs, to: toMs }))
      }}
    >
      <Field label={t('admin.auditPage.account')} htmlFor="audit-account">
        <Input id="audit-account" value={account} onChange={(e) => setAccount(e.target.value)} className="font-mono text-[0.8125rem]" autoComplete="off" spellCheck={false} data-testid="admin-audit-account" />
      </Field>
      <Field label={t('admin.auditPage.device')} htmlFor="audit-device">
        <Input id="audit-device" value={device} onChange={(e) => setDevice(e.target.value)} className="font-mono text-[0.8125rem]" autoComplete="off" spellCheck={false} data-testid="admin-audit-device" />
      </Field>
      <Field label={t('admin.auditPage.actor')} htmlFor="audit-actor">
        <Input id="audit-actor" value={actor} onChange={(e) => setActor(e.target.value)} className="font-mono text-[0.8125rem]" autoComplete="off" spellCheck={false} data-testid="admin-audit-actor" />
      </Field>
      <Field label={t('admin.auditPage.from')} htmlFor="audit-from">
        <Input id="audit-from" type="datetime-local" value={from} onChange={(e) => setFrom(e.target.value)} data-testid="admin-audit-from" />
      </Field>
      <Field label={t('admin.auditPage.to')} htmlFor="audit-to" error={badRange ? t('admin.auditPage.badRange') : null}>
        <Input id="audit-to" type="datetime-local" value={to} onChange={(e) => setTo(e.target.value)} aria-invalid={badRange} data-testid="admin-audit-to" />
      </Field>
      <div className="flex items-end gap-2">
        <Button type="submit" variant="primary" disabled={badRange} data-testid="admin-audit-apply">
          {t('admin.auditPage.apply')}
        </Button>
      </div>
    </form>
  )
}

export function AuditPage({ search, onSearchChange }: { search: AuditSearch; onSearchChange: (next: AuditSearch) => void }) {
  const { t } = useTranslation()
  const me = useMe()
  const audit = useAdminAudit(auditFilter(search))
  const rows = audit.data?.pages.flatMap((p) => p.items) ?? []
  const preset = activeAuditPreset(search)
  const events = parseAuditEvents(search.event)
  const setEvents = (next: string[]): void => onSearchChange(parseAuditSearch({ ...search, event: next.join(',') }))
  const hasFilter = Object.keys(search).length > 0
  const fieldFilterSet = search.account !== undefined || search.device !== undefined || search.actor !== undefined || search.from !== undefined || search.to !== undefined
  // 设了其中任何一项就展开（进页面时、或地址后来带上了这些筛选）；没设时开合由用户决定
  const [filtersOpen, setFiltersOpen] = useState(fieldFilterSet)
  const [filtersWereSet, setFiltersWereSet] = useState(fieldFilterSet)
  if (fieldFilterSet !== filtersWereSet) {
    setFiltersWereSet(fieldFilterSet)
    if (fieldFilterSet) setFiltersOpen(true)
  }

  return (
    <div className="space-y-4" data-testid="admin-audit">
      <h1 className="text-xl font-semibold">{t('admin.nav.audit')}</h1>
      <p className="text-sm text-fg-muted">{t('admin.auditPage.hint')}</p>

      <div className="flex flex-wrap items-center gap-2" role="group" aria-label={t('admin.auditPage.presets')}>
        {AUDIT_PRESETS.map((p) => (
          <FilterToggle key={p.id} on={preset === p.id} onChange={() => onSearchChange(p.search)} testId={`admin-audit-preset-${p.id}`}>
            {t(`admin.auditPage.preset.${p.id}`)}
          </FilterToggle>
        ))}
        <Menu>
          <MenuTrigger asChild>
            <Button variant="outline" icon={<ChevronDown className="size-4" />} data-testid="admin-audit-events" aria-label={t('admin.auditPage.eventsLabel')}>
              {events.length === 0 ? t('admin.auditPage.eventsAll') : events.length === 1 ? auditEventLabel(t, events[0]!) : t('admin.auditPage.eventsCount', { count: events.length })}
            </Button>
          </MenuTrigger>
          <MenuContent>
            {events.length > 0 ? (
              <>
                <MenuItem onSelect={() => setEvents([])} testId="admin-audit-events-clear">
                  {t('admin.auditPage.eventsClear')}
                </MenuItem>
                <MenuSeparator />
              </>
            ) : null}
            {AUDIT_EVENTS.map((e) => {
              const on = events.includes(e)
              return (
                <MenuCheckboxItem
                  key={e}
                  checked={on}
                  testId={`admin-audit-event-${e}`}
                  onCheckedChange={(v) => {
                    if (v && events.length >= AUDIT_EVENTS_MAX) return
                    setEvents(v ? [...events, e] : events.filter((x) => x !== e))
                  }}
                >
                  {auditEventLabel(t, e)}
                </MenuCheckboxItem>
              )
            })}
          </MenuContent>
        </Menu>
        {hasFilter ? (
          <Button variant="ghost" icon={<X className="size-4" />} onClick={() => onSearchChange({})} data-testid="admin-audit-clear">
            {t('admin.auditPage.clear')}
          </Button>
        ) : null}
      </div>

      {/* 账号、设备、操作者、时间范围收在一个可展开的块里（手机上它们占掉一整屏）；设了其中任何一项就默认展开 */}
      <Disclosure
        open={filtersOpen}
        onOpenChange={setFiltersOpen}
        keepMounted
        className="rounded-lg border border-border px-4 py-1"
        triggerClassName="text-sm font-medium"
        title={t('admin.auditPage.moreFilters')}
        contentClassName="pb-3 pt-1"
        data-testid="admin-audit-more-filters"
      >
        <FieldFilters key={JSON.stringify(search)} search={search} onApply={onSearchChange} />
      </Disclosure>

      {audit.isLoading ? <Skeleton className="h-40" /> : null}
      {audit.isError ? (
        <p role="alert" className="text-sm text-danger">
          {describeError(audit.error, t)}
        </p>
      ) : null}
      {audit.data && rows.length === 0 ? <p className="text-sm text-fg-subtle">{hasFilter ? t('admin.auditPage.noMatch') : t('admin.auditPage.none')}</p> : null}
      {rows.length > 0 ? <AuditList rows={rows} meId={me.data?.id} showAccount /> : null}
      {audit.hasNextPage ? (
        <div className="flex justify-center">
          <Button variant="outline" loading={audit.isFetchingNextPage} onClick={() => void audit.fetchNextPage()} data-testid="admin-audit-more">
            {t('admin.accounts.loadMore')}
          </Button>
        </div>
      ) : null}
    </div>
  )
}
