// `/admin/accounts` 的账号表（spec/web.md § 4.10，ADR-68 第 2 条）：搜索（名字 / 邮箱子串，或精确 id；停止输入 300 ms 后才发）、
// 过滤（状态、只看管理员、有单独配额——仅 `multi`、此刻在线）、排序（加入时间 / 最近在线，两个方向）、`X-Total-Count` 的总数、
// 「加载更多」（游标在 `X-Next-Cursor`）。过滤、排序和搜索词都在地址里（`search` / `onSearchChange`），不在组件状态里。
// 每行的操作：授予 / 取消管理员、删账号（确认框）；点名字进账号详情。不轮询。
// 错误码（spec/hub.md § 2.4、§ 2.5）映射成文案：cannot_modify_self、bootstrap_admin、admin_by_config、account_suspended
// （被停用的账号授予不了管理员）、not_found。
import { useEffect, useRef, useState } from 'react'
import { Link } from '@tanstack/react-router'
import { Search, ShieldCheck, ShieldOff, Trash2 } from 'lucide-react'
import { useTranslation } from 'react-i18next'
import { useAdminAccounts, useSetAccountAdmin } from '@/api/accounts'
import type { ApiAdminAccount } from '@/api/types'
import { describeError } from '@/lib/errors'
import { formatDateTime, formatRelative } from '@/lib/format'
import { toast } from '@/stores/ui'
import { Button } from '@/ui/Button'
import { Input } from '@/ui/Field'
import { Card, Chip, Dot, Skeleton } from '@/ui/Misc'
import { DeleteAccountConfirm } from './DeleteAccountConfirm'
import { adminErrorText } from './errors'
import { FilterToggle } from './FilterToggle'
import { ACCOUNT_SORTS, accountsFilter, accountSortKey, cleanAccountsSearch, withAccountSort, type AccountSortKey, type AccountsSearch } from './search'
import { Select, SelectOption } from '@/ui/Select'

/** 搜索框停止输入多久后才发请求。 */
export const SEARCH_DEBOUNCE_MS = 300

export function AccountsSection({ meId, multi, search, onSearchChange }: { meId: string | undefined; multi: boolean; search: AccountsSearch; onSearchChange: (next: AccountsSearch) => void }) {
  const { t, i18n } = useTranslation()
  const [input, setInput] = useState(search.q ?? '')
  // 最后一次由搜索框写进地址的词：地址里的 `q` 和它不一样，说明是外面改的（后退、点了链接），搜索框跟着变
  const committed = useRef(search.q ?? '')
  useEffect(() => {
    const q = search.q ?? ''
    if (q !== committed.current) {
      committed.current = q
      setInput(q)
    }
  }, [search.q])
  useEffect(() => {
    const q = input.trim()
    if (q === committed.current) return
    const id = setTimeout(() => {
      committed.current = q
      onSearchChange(cleanAccountsSearch({ ...search, q: q || undefined }))
    }, SEARCH_DEBOUNCE_MS)
    return () => clearTimeout(id)
  }, [input, search, onSearchChange])

  const set = (patch: Partial<AccountsSearch>): void => onSearchChange(cleanAccountsSearch({ ...search, ...patch }))
  const accounts = useAdminAccounts(accountsFilter(search, multi))
  const setAdmin = useSetAccountAdmin()
  const [target, setTarget] = useState<ApiAdminAccount | null>(null)

  const rows = accounts.data?.pages.flatMap((p) => p.items) ?? []
  const total = accounts.data?.pages[0]?.total ?? null
  const filtered = Boolean(search.q || search.status || search.role || (multi && search.quota) || search.online)
  const now = Date.now()

  return (
    <section data-testid="admin-accounts" className="space-y-3">
      <div className="flex flex-wrap items-center gap-2">
        <div className="relative min-w-48 flex-1">
          <Search className="pointer-events-none absolute left-3 top-1/2 size-4 -translate-y-1/2 text-fg-subtle" aria-hidden />
          <Input type="search" value={input} onChange={(e) => setInput(e.target.value)} placeholder={t('admin.accounts.searchPlaceholder')} aria-label={t('admin.accounts.search')} className="pl-9" data-testid="admin-account-search" autoComplete="off" spellCheck={false} />
        </div>
        <Select className="w-auto" aria-label={t('admin.accounts.sortLabel')} value={accountSortKey(search)} onValueChange={(next) => onSearchChange(withAccountSort(search, next as AccountSortKey))} data-testid="admin-accounts-sort">
          {ACCOUNT_SORTS.map((k) => (
            <SelectOption key={k} value={k}>
              {t(`admin.accounts.sort.${k}`)}
            </SelectOption>
          ))}
        </Select>
      </div>
      <div className="flex flex-wrap items-center gap-2" role="group" aria-label={t('admin.accounts.filters')}>
        <Select className="w-auto" aria-label={t('admin.accounts.statusLabel')} value={search.status ?? ''} onValueChange={(next) => set({ status: (next || undefined) as AccountsSearch['status'] })} data-testid="admin-accounts-status">
          <SelectOption value="">{t('admin.accounts.statusAll')}</SelectOption>
          <SelectOption value="active">{t('admin.accounts.statusActive')}</SelectOption>
          <SelectOption value="suspended">{t('admin.accounts.statusSuspended')}</SelectOption>
        </Select>
        <FilterToggle on={search.role === 'admin'} onChange={(v) => set({ role: v ? 'admin' : undefined })} testId="admin-accounts-admins">
          {t('admin.accounts.adminsOnly')}
        </FilterToggle>
        {multi ? (
          <FilterToggle on={search.quota === 'custom'} onChange={(v) => set({ quota: v ? 'custom' : undefined })} testId="admin-accounts-quota">
            {t('admin.accounts.customQuota')}
          </FilterToggle>
        ) : null}
        <FilterToggle on={search.online === 1} onChange={(v) => set({ online: v ? 1 : undefined })} testId="admin-accounts-online">
          {t('admin.accounts.onlineNow')}
        </FilterToggle>
        {total !== null ? (
          <span className="ml-auto text-sm text-fg-muted" data-testid="admin-accounts-total" aria-live="polite">
            {filtered ? t('admin.accounts.totalMatching', { count: total, n: new Intl.NumberFormat(i18n.language).format(total) }) : t('admin.accounts.total', { count: total, n: new Intl.NumberFormat(i18n.language).format(total) })}
          </span>
        ) : null}
      </div>

      {accounts.isLoading ? <Skeleton className="h-40" /> : null}
      {accounts.isError ? (
        <p role="alert" className="text-sm text-danger">
          {describeError(accounts.error, t)}
        </p>
      ) : null}
      {accounts.data && rows.length === 0 ? <p className="text-sm text-fg-subtle">{filtered ? t('admin.accounts.noMatch') : t('admin.accounts.none')}</p> : null}

      {rows.length > 0 ? (
        // 窄屏上表格横向滚动；宽一些的屏幕上名字一列固定在左边（手机上固定的话它会占掉大半屏）
        <Card className="scroll-thin overflow-x-auto">
          <table className="w-full min-w-[44rem] text-left text-sm" aria-busy={accounts.isFetching && !accounts.isFetchingNextPage}>
            <caption className="sr-only">{t('admin.accounts.title')}</caption>
            <thead className="border-b border-border text-xs text-fg-subtle">
              <tr>
                <th scope="col" className="bg-surface px-3 py-2 font-medium sm:sticky sm:left-0">
                  {t('admin.accounts.colName')}
                </th>
                <th scope="col" className="px-3 py-2 text-right font-medium">
                  {t('admin.accounts.colDevices')}
                </th>
                <th scope="col" className="px-3 py-2 font-medium">
                  {t('admin.accounts.colLastSeen')}
                </th>
                <th scope="col" className="px-3 py-2 font-medium">
                  {t('admin.accounts.colJoined')}
                </th>
                <th scope="col" className="px-3 py-2 text-right font-medium">
                  <span className="sr-only">{t('admin.accounts.colActions')}</span>
                </th>
              </tr>
            </thead>
            <tbody className="divide-y divide-border" data-testid="admin-account-list">
              {rows.map((a) => {
                const self = a.id === meId
                const roleBusy = setAdmin.isPending && setAdmin.variables?.id === a.id
                return (
                  <tr key={a.id} data-testid={`admin-account-${a.id}`} className="align-middle">
                    <th scope="row" className="max-w-72 bg-surface px-3 py-2 text-left font-normal sm:sticky sm:left-0">
                      <span className="flex flex-wrap items-center gap-1.5 text-sm font-medium">
                        <Link to="/admin/accounts/$id" params={{ id: a.id }} className="min-w-0 truncate hover:underline" data-testid={`admin-account-link-${a.id}`}>
                          {a.display_name}
                        </Link>
                        {self ? <Chip tone="neutral">{t('admin.accounts.you')}</Chip> : null}
                        {a.is_admin ? <Chip tone="accent">{t('settings.admin')}</Chip> : null}
                        {a.admin_by_config ? (
                          <Chip tone="info" title={t('admin.accounts.byConfigHint')} testId={`admin-by-config-${a.id}`}>
                            {t('admin.accounts.byConfig')}
                          </Chip>
                        ) : null}
                        {a.suspended_at_ms !== undefined && a.suspended_at_ms !== null ? (
                          <Chip tone="danger" title={t('admin.accounts.suspendedSince', { when: formatDateTime(a.suspended_at_ms, i18n.language) })} testId={`admin-suspended-${a.id}`}>
                            {t('admin.accounts.suspended')}
                          </Chip>
                        ) : null}
                      </span>
                      <span className="block truncate text-xs text-fg-subtle">{a.email || t('admin.accounts.noEmail')}</span>
                    </th>
                    <td className="px-3 py-2 text-right tabular-nums" data-testid={`admin-account-devices-${a.id}`}>
                      {a.devices ?? '—'}
                    </td>
                    <td className="px-3 py-2 whitespace-nowrap" data-testid={`admin-account-seen-${a.id}`}>
                      {a.online ? (
                        <span className="inline-flex items-center gap-1.5 text-success">
                          <Dot tone="success" />
                          {t('admin.accounts.online')}
                        </span>
                      ) : typeof a.last_seen_ms === 'number' ? (
                        <span className="text-fg-muted" title={formatDateTime(a.last_seen_ms, i18n.language)}>
                          {formatRelative(a.last_seen_ms, i18n.language, now)}
                        </span>
                      ) : (
                        <span className="text-fg-subtle">{t('admin.accounts.neverSeen')}</span>
                      )}
                    </td>
                    <td className="px-3 py-2 whitespace-nowrap text-fg-muted" data-testid={`admin-account-joined-${a.id}`}>
                      {formatDateTime(a.created_at_ms, i18n.language)}
                    </td>
                    <td className="px-3 py-2">
                      <div className="flex items-center justify-end gap-2">
                        {a.is_admin ? (
                          <Button
                            size="sm"
                            variant="outline"
                            icon={<ShieldOff className="size-4" />}
                            loading={roleBusy}
                            disabled={self || a.admin_by_config || setAdmin.isPending}
                            title={a.admin_by_config ? t('admin.accounts.byConfigHint') : self ? t('errors.api.cannot_modify_self') : undefined}
                            data-testid={`admin-revoke-${a.id}`}
                            onClick={() => setAdmin.mutate({ id: a.id, grant: false }, { onSuccess: () => toast.success(t('admin.accounts.revoked', { name: a.display_name })), onError: (e) => toast.error(adminErrorText(e, t)) })}
                          >
                            {t('admin.accounts.revokeAdmin')}
                          </Button>
                        ) : (
                          <Button
                            size="sm"
                            variant="outline"
                            icon={<ShieldCheck className="size-4" />}
                            loading={roleBusy}
                            disabled={self || setAdmin.isPending}
                            title={self ? t('errors.api.cannot_modify_self') : undefined}
                            data-testid={`admin-grant-${a.id}`}
                            onClick={() => setAdmin.mutate({ id: a.id, grant: true }, { onSuccess: () => toast.success(t('admin.accounts.granted', { name: a.display_name })), onError: (e) => toast.error(adminErrorText(e, t)) })}
                          >
                            {t('admin.accounts.grantAdmin')}
                          </Button>
                        )}
                        <Button
                          size="icon-sm"
                          className="size-8"
                          variant="outline-danger"
                          icon={<Trash2 className="size-4" />}
                          disabled={self}
                          title={self ? t('errors.api.cannot_modify_self') : t('admin.accounts.delete')}
                          aria-label={t('admin.accounts.delete')}
                          data-testid={`admin-delete-${a.id}`}
                          onClick={() => setTarget(a)}
                        />
                      </div>
                    </td>
                  </tr>
                )
              })}
            </tbody>
          </table>
        </Card>
      ) : null}

      {accounts.hasNextPage ? (
        <div className="flex justify-center">
          <Button variant="outline" loading={accounts.isFetchingNextPage} onClick={() => void accounts.fetchNextPage()} data-testid="admin-accounts-more">
            {t('admin.accounts.loadMore')}
          </Button>
        </div>
      ) : null}

      <DeleteAccountConfirm account={target} onClose={() => setTarget(null)} />
    </section>
  )
}
