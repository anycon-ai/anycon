import { describe, expect, it } from 'vitest'
import type { SessionStatus } from '@/protocol'
import { isFollowUp, isUnread } from './marks'

const s = (over: Partial<{ status: SessionStatus; background_tasks: number; archived: boolean; follow_up: boolean; read_seq: number; last_seq: number }> = {}) => ({ status: 'idle' as SessionStatus, archived: false, follow_up: false, last_seq: 10, read_seq: 10, ...over })

describe('follow-up', () => {
  it('is marked in any status: there is no armed / ready split', () => {
    for (const status of ['running', 'starting', 'queued', 'waiting_permission', 'idle', 'error', 'ended', 'interrupted'] as const) {
      expect(isFollowUp(s({ follow_up: true, status }))).toBe(true)
    }
  })

  it('ignores archived sessions and unmarked ones', () => {
    expect(isFollowUp(s({ follow_up: true, archived: true }))).toBe(false)
    expect(isFollowUp(s())).toBe(false)
    expect(isFollowUp({ archived: false })).toBe(false)
  })
})

describe('isUnread', () => {
  it('lights up when a stopped session has output past the read watermark', () => {
    expect(isUnread(s({ last_seq: 12, read_seq: 10 }))).toBe(true)
    expect(isUnread(s({ last_seq: 12, read_seq: 12 }))).toBe(false)
    expect(isUnread(s({ status: 'error', last_seq: 12, read_seq: 3 }))).toBe(true)
  })

  it('stays dark while the session runs, and for archived sessions', () => {
    expect(isUnread(s({ status: 'running', last_seq: 99, read_seq: 1 }))).toBe(false)
    expect(isUnread(s({ status: 'waiting_permission', last_seq: 99, read_seq: 1 }))).toBe(false)
    expect(isUnread(s({ archived: true, last_seq: 99, read_seq: 1 }))).toBe(false)
  })

  it('stays dark while background tasks run after the main turn, and lights up once they are done', () => {
    expect(isUnread(s({ status: 'idle', background_tasks: 1, last_seq: 99, read_seq: 1 }))).toBe(false)
    expect(isUnread(s({ status: 'idle', background_tasks: 0, last_seq: 99, read_seq: 1 }))).toBe(true)
  })

  it('treats a missing watermark as read', () => {
    const { read_seq: _drop, ...rest } = s({ last_seq: 50 })
    expect(isUnread(rest)).toBe(false)
  })
})
