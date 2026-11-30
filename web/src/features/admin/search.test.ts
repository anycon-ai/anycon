// 账号表和全局审计的地址参数（spec/web.md § 4.10）：解析、去掉缺省值、来回不变，以及换成接口参数。
import { describe, expect, it } from 'vitest'
import { adminAccountsParams, adminAuditParams } from '@/api/accounts'
import { accountsFilter, accountSortKey, activeAuditPreset, AUDIT_PRESETS, auditFilter, cleanAccountsSearch, parseAccountsSearch, parseAuditSearch, withAccountSort } from './search'

describe('accounts search params', () => {
  it('keeps known values, drops defaults and junk', () => {
    expect(parseAccountsSearch({ q: '  ali ', status: 'suspended', role: 'admin', quota: 'custom', online: 1, sort: 'last_seen', order: 'asc' })).toEqual({ q: 'ali', status: 'suspended', role: 'admin', quota: 'custom', online: 1, sort: 'last_seen', order: 'asc' })
    expect(parseAccountsSearch({ q: '', status: 'banned', role: 'owner', online: 'yes', sort: 'created', order: 'desc', extra: 1 })).toEqual({})
  })

  it('a numeric-looking id that the router parsed into a number comes back as a string', () => {
    expect(parseAccountsSearch({ q: 12345 })).toEqual({ q: '12345' })
  })

  it('round-trips: parse(clean(x)) is x', () => {
    const s = cleanAccountsSearch({ q: 'bob', status: 'active', online: 1, sort: 'last_seen' })
    expect(parseAccountsSearch(JSON.parse(JSON.stringify(s)) as Record<string, unknown>)).toEqual(s)
  })

  it('sort keys map both ways; the default sort is not written', () => {
    expect(accountSortKey({})).toBe('created_desc')
    expect(withAccountSort({ q: 'x' }, 'last_seen_asc')).toEqual({ q: 'x', sort: 'last_seen', order: 'asc' })
    expect(withAccountSort({ q: 'x', sort: 'last_seen', order: 'asc' }, 'created_desc')).toEqual({ q: 'x' })
    expect(withAccountSort({}, 'created_asc')).toEqual({ order: 'asc' })
  })

  it('turns into the request: every filter, and quota=custom only in multi', () => {
    const s = { q: 'a b', status: 'suspended', role: 'admin', quota: 'custom', online: 1, sort: 'last_seen', order: 'asc' } as const
    expect(adminAccountsParams(accountsFilter(s, true)).toString()).toBe('q=a+b&status=suspended&role=admin&quota=custom&online=1&sort=last_seen&order=asc')
    expect(adminAccountsParams(accountsFilter(s, false)).toString()).toBe('q=a+b&status=suspended&role=admin&online=1&sort=last_seen&order=asc')
    expect(adminAccountsParams(accountsFilter({}, true)).toString()).toBe('')
  })
})

describe('audit search params', () => {
  it('events: comma list, deduplicated, unknown shapes dropped, at most 20', () => {
    expect(parseAuditSearch({ event: 'login_fail, login_ok,login_fail,DROP TABLE' })).toEqual({ event: 'login_fail,login_ok' })
    const many = Array.from({ length: 25 }, (_, i) => `e${i}`).join(',')
    expect(parseAuditSearch({ event: many }).event?.split(',')).toHaveLength(20)
  })

  it('ids, by_admin and the time range', () => {
    expect(parseAuditSearch({ account: 'a1', device: 'd1', actor: 7, by_admin: '1', from: '1000', to: 2000 })).toEqual({ account: 'a1', device: 'd1', actor: '7', by_admin: 1, from: 1000, to: 2000 })
    expect(parseAuditSearch({ by_admin: 0, from: -1, to: 'soon' })).toEqual({})
  })

  it('turns into the request', () => {
    const f = auditFilter({ account: 'a1', event: 'login_fail,login_ok', device: 'd1', actor: 'm', by_admin: 1, from: 10, to: 20 })
    expect(adminAuditParams(f).toString()).toBe('account=a1&event=login_fail%2Clogin_ok&device=d1&actor=m&by_admin=1&from=10&to=20')
    expect(adminAuditParams(auditFilter({})).toString()).toBe('')
  })

  it('presets are fixed parameter sets and are recognised only when nothing else is set', () => {
    expect(AUDIT_PRESETS.map((p) => [p.id, adminAuditParams(auditFilter(p.search)).toString()])).toEqual([
      ['all', ''],
      ['admin', 'by_admin=1'],
      ['login_fail', 'event=login_fail'],
      ['lifecycle', 'event=account_created%2Caccount_deleted%2Caccount_suspended%2Caccount_unsuspended'],
    ])
    expect(activeAuditPreset({})).toBe('all')
    expect(activeAuditPreset({ by_admin: 1 })).toBe('admin')
    expect(activeAuditPreset({ event: 'login_fail' })).toBe('login_fail')
    expect(activeAuditPreset({ event: 'login_fail', account: 'a1' })).toBeNull()
  })
})
