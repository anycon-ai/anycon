// 审计行的显示：认得的事件有文案，新事件按名字显示；detail 里的操作者、计数、配额各有说法，别的键原样。
import { describe, expect, it } from 'vitest'
import i18n from '@/i18n'
import { auditDetailParts, auditEventLabel } from './audit'

const t = i18n.getFixedT('en')

describe('auditEventLabel', () => {
  it('names known events and shows a newer hub’s event by its name', () => {
    expect(auditEventLabel(t, 'account_suspended')).toBe('Suspended')
    expect(auditEventLabel(t, 'quota_changed')).toBe('Quota changed')
    expect(auditEventLabel(t, 'something_new')).toBe('something_new')
  })
})

describe('auditDetailParts', () => {
  it('the operator is “you” when it is the admin looking, otherwise their account id', () => {
    expect(auditDetailParts(t, { by: 'me' }, 'me')).toEqual(['by you'])
    expect(auditDetailParts(t, { by: 'other-admin' }, 'me')).toEqual(['by other-admin'])
  })

  it('quota limits list all four, null as the default', () => {
    expect(auditDetailParts(t, { by: 'x', limits: { devices: 50, daemons: null, connections: 20, daily_pairings: null } }, 'me')).toEqual([
      'by x',
      'Devices 50, Nodes Default, Live connections 20, Pairings in the last 24 hours Default',
    ])
  })

  it('counts, methods and unknown keys', () => {
    expect(auditDetailParts(t, { count: 3 })).toEqual(['3 sessions'])
    expect(auditDetailParts(t, { method: 'github' })).toEqual(['github'])
    expect(auditDetailParts(t, { by_device: 'd1' })).toEqual(['by_device: d1'])
    expect(auditDetailParts(t, null)).toEqual([])
  })
})
