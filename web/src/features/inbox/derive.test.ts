// 「待处理」里「现在」段的推导：每一种条目、标了待处理的会话的规则、出错会话的 7 天规则、节点过滤、排序和数字。
// 这些规则原来分散在左栏的两个置顶组和应用角标里（待审批 / 待处理的会话 / 计数不重复），现在都在这里。
import { describe, expect, it } from 'vitest'
import type { EnrollInfo, PermissionKind } from '@/protocol'
import { summary, todoItem } from '@/test/factories'
import type { EnrollItem } from '@/stores/enroll'
import type { PendingPermission, SessionItem } from '@/stores/sessions'
import { ERROR_WINDOW_MS, deriveInbox, inboxNowCount, isArmed, isRecentError, nowItems, type InboxInputs } from './derive'

const A = 'a'.repeat(32)
const B = 'b'.repeat(32)
const NOW = 10 * 24 * 3600 * 1000
const DAY = 24 * 3600 * 1000

const session = (over: Partial<SessionItem> & { id: string }): SessionItem => ({ ...summary({ title: over.id, ...over }), node_id: A, cached_seq: 0, ...over })
const request = (id: string, over: Partial<PendingPermission> = {}): PendingPermission => ({
  request_id: id,
  session_id: `s-${id}`,
  node_id: A,
  kind: 'tool',
  title: `Run ${id}`,
  detail: {},
  options: [],
  created_at_ms: NOW - 1000,
  expires_at_ms: null,
  ...over,
})
const enrollItem = (id: string, over: Partial<EnrollItem> = {}, info: Partial<EnrollInfo> = {}): EnrollItem => ({
  nodeId: A,
  info: { enroll_id: id, expires_at_ms: NOW + 60_000, created_at_ms: NOW - 1000, status: 'wait_approval', method: 'code', approval: true, ...info },
  expiresAt: NOW + 60_000,
  receivedAt: NOW - 1000,
  createdAt: NOW - 1000,
  ...over,
})

function derive(over: { sessions?: SessionItem[]; pending?: PendingPermission[]; enroll?: EnrollItem[]; selected?: string[]; resolved?: InboxInputs['enroll']['resolved'] } = {}) {
  return deriveInbox({
    sessions: Object.fromEntries((over.sessions ?? []).map((s) => [s.id, s])),
    pending: Object.fromEntries((over.pending ?? []).map((p) => [p.request_id, p])),
    enroll: { items: Object.fromEntries((over.enroll ?? []).map((e) => [`${e.nodeId}:${e.info.enroll_id}`, e])), resolved: over.resolved ?? {} },
    selected: over.selected ?? [A],
    now: NOW,
  })
}
const keys = (m: ReturnType<typeof derive>): string[] => nowItems(m).map((i) => i.key)

describe('inbox items', () => {
  it('turns every kind of pending request into an item, with plans and questions apart from approvals', () => {
    const kinds: PermissionKind[] = ['tool', 'mode_change', 'other', 'plan', 'question']
    const m = derive({ pending: kinds.map((kind, i) => request(`r${i}`, { kind, created_at_ms: NOW - 1000 * (10 - i) })) })
    expect(nowItems(m).map((i) => i.kind)).toEqual(['permission', 'permission', 'permission', 'plan', 'question'])
  })

  it('lists enroll requests that wait for approval, not scan requests, resolved or expired ones', () => {
    const m = derive({
      enroll: [
        enrollItem('ok'),
        enrollItem('scan', {}, { method: 'scan' }),
        enrollItem('resolved'),
        enrollItem('expired', { expiresAt: NOW - 1 }),
        enrollItem('waiting', {}, { status: 'waiting_hello' }),
      ],
      resolved: { [`${A}:resolved`]: { result: 'approved', byDevice: 'x', at: NOW } },
    })
    expect(keys(m)).toEqual([`enroll:${A}:ok`])
  })

  it('does not list sessions marked “notify when done” in any status: the mark is a one-shot reminder, not something that needs a decision', () => {
    const m = derive({
      sessions: [
        session({ id: 'idle', follow_up: true, status: 'idle' }),
        session({ id: 'ended', follow_up: true, status: 'ended' }),
        session({ id: 'interrupted', follow_up: true, status: 'interrupted' }),
        session({ id: 'run', follow_up: true, status: 'running' }),
        session({ id: 'arch', follow_up: true, archived: true }),
        session({ id: 'plain' }),
      ],
    })
    expect(keys(m)).toEqual([])
    expect(inboxNowCount(m)).toBe(0)
  })

  it('a marked session that is waiting for approval is not listed as marked: with its request it is the request, without one it is the cached “waiting” item', () => {
    const m = derive({
      sessions: [
        session({ id: 'w', follow_up: true, status: 'idle', pending_permissions: 1 }),
        session({ id: 'w2', follow_up: true, status: 'waiting_permission' }),
        session({ id: 'r', follow_up: true, status: 'idle' }),
      ],
      pending: [request('q', { session_id: 'r' })],
    })
    expect(keys(m).sort()).toEqual(['request:q', 'waiting:w', 'waiting:w2'])
  })

  it('unread sessions are not items', () => {
    const m = derive({ sessions: [session({ id: 'u', status: 'idle', last_seq: 9, read_seq: 1 })] })
    expect(nowItems(m)).toEqual([])
  })
})

describe('sessions waiting for approval without a request in memory', () => {
  it('are listed from the cached summary, labelled waiting, whatever the status says', () => {
    const m = derive({ sessions: [session({ id: 'a', status: 'waiting_permission', updated_at_ms: 5 }), session({ id: 'b', status: 'idle', pending_permissions: 2, updated_at_ms: 3 }), session({ id: 'arch', status: 'waiting_permission', archived: true })] })
    expect(nowItems(m).map((i) => [i.key, i.kind])).toEqual([['waiting:b', 'waiting'], ['waiting:a', 'waiting']])
    expect(inboxNowCount(m)).toBe(2)
  })

  it('are not in progress, and not counted twice once their real requests arrive: the requests replace the placeholder', () => {
    const waiting = session({ id: 'w', status: 'waiting_permission', pending_permissions: 2 })
    const before = derive({ sessions: [waiting] })
    expect(keys(before)).toEqual(['waiting:w'])
    expect(before.inProgress).toEqual([])
    const after = derive({ sessions: [waiting], pending: [request('r1', { session_id: 'w' }), request('r2', { session_id: 'w' })] })
    expect(keys(after).sort()).toEqual(['request:r1', 'request:r2'])
    expect(after.inProgress).toEqual([])
    expect(inboxNowCount(after)).toBe(2)
  })

  it('follow the node filter', () => {
    expect(keys(derive({ selected: [B], sessions: [session({ id: 'w', status: 'waiting_permission' })] }))).toEqual([])
  })
})

describe('errored sessions', () => {
  it('counts a session in error state within the last 7 days, and nothing else', () => {
    const m = derive({
      sessions: [
        session({ id: 'fresh', status: 'error', updated_at_ms: NOW - DAY }),
        session({ id: 'edge', status: 'error', updated_at_ms: NOW - ERROR_WINDOW_MS }),
        session({ id: 'old', status: 'error', updated_at_ms: NOW - ERROR_WINDOW_MS - 1 }),
        session({ id: 'arch', status: 'error', archived: true, updated_at_ms: NOW - DAY }),
        session({ id: 'int', status: 'interrupted', updated_at_ms: NOW - DAY }),
        session({ id: 'idle', status: 'idle', updated_at_ms: NOW - DAY }),
      ],
    })
    expect(keys(m).sort()).toEqual(['session:edge', 'session:fresh'])
    expect(nowItems(m).every((i) => i.kind === 'error')).toBe(true)
  })

  it('isRecentError is the same rule', () => {
    expect(isRecentError({ status: 'error', archived: false, updated_at_ms: NOW }, NOW)).toBe(true)
    expect(isRecentError({ status: 'error', archived: false, updated_at_ms: NOW - 8 * DAY }, NOW)).toBe(false)
    expect(isRecentError({ status: 'interrupted', archived: false, updated_at_ms: NOW }, NOW)).toBe(false)
  })

  it('a session that is both marked and errored is listed once, as an error', () => {
    const m = derive({ sessions: [session({ id: 'both', status: 'error', follow_up: true, updated_at_ms: NOW - DAY })] })
    expect(nowItems(m).map((i) => i.kind)).toEqual(['error'])
    expect(nowItems(derive({ sessions: [session({ id: 'both', status: 'error', follow_up: false, updated_at_ms: NOW - DAY })] })).map((i) => i.kind)).toEqual(['error'])
  })
})

describe('node filter and in-progress', () => {
  it('only shows the selected nodes, for every kind of item', () => {
    const m = derive({
      selected: [A],
      sessions: [session({ id: 'mine', status: 'error', updated_at_ms: NOW }), session({ id: 'theirs', node_id: B, status: 'error', updated_at_ms: NOW })],
      pending: [request('a'), request('b', { node_id: B })],
      enroll: [enrollItem('a'), enrollItem('b', { nodeId: B })],
    })
    expect(keys(m).sort()).toEqual([`enroll:${A}:a`, 'request:a', 'session:mine'])
    expect(keys(derive({ selected: [A, B], pending: [request('a'), request('b', { node_id: B })] })).sort()).toEqual(['request:a', 'request:b'])
  })

  it('running sessions go to in-progress, flagged ones too, and never into Now', () => {
    const m = derive({
      sessions: [
        session({ id: 'run', status: 'running', updated_at_ms: 1 }),
        session({ id: 'armed', status: 'queued', follow_up: true, updated_at_ms: 2 }),
        session({ id: 'arch', status: 'running', archived: true }),
        session({ id: 'other', node_id: B, status: 'running' }),
        session({ id: 'asking', status: 'waiting_permission' }),
      ],
      pending: [request('q', { session_id: 'asking' })],
    })
    expect(nowItems(m).map((i) => i.key)).toEqual(['request:q'])
    expect(m.inProgress.map((s) => s.id)).toEqual(['armed', 'run'])
    expect(isArmed(m.inProgress[0]!)).toBe(true)
    expect(isArmed(m.inProgress[1]!)).toBe(false)
  })

  it('a session whose main turn is over but whose background command still runs stays in in-progress', () => {
    const m = derive({
      sessions: [
        session({ id: 'bg', status: 'idle', background_tasks: 1, follow_up: true, updated_at_ms: 2 }),
        session({ id: 'quiet', status: 'idle', background_tasks: 0, updated_at_ms: 3 }),
      ],
    })
    expect(m.inProgress.map((s) => s.id)).toEqual(['bg'])
    expect(isArmed(m.inProgress[0]!)).toBe(true)
    expect(nowItems(m)).toEqual([])
  })
})

describe('order of the Now section', () => {
  it('puts items that expire first, soonest first, then the rest by how long they have waited', () => {
    const m = derive({
      pending: [
        request('late', { expires_at_ms: NOW + 50_000 }),
        request('soon', { expires_at_ms: NOW + 5_000 }),
        request('older-no-expiry', { created_at_ms: NOW - 90_000 }),
      ],
      enroll: [enrollItem('e', { expiresAt: NOW + 20_000 })],
      sessions: [session({ id: 'f', status: 'error', updated_at_ms: NOW - 500_000 }), session({ id: 'e', status: 'error', updated_at_ms: NOW - 100_000 })],
    })
    expect(keys(m)).toEqual(['request:soon', `enroll:${A}:e`, 'request:late', 'session:f', 'session:e', 'request:older-no-expiry'])
  })

  it('errored sessions: the one that has waited longest comes first', () => {
    const m = derive({ sessions: [session({ id: 'new', status: 'error', updated_at_ms: NOW - 1_000 }), session({ id: 'old', status: 'error', updated_at_ms: NOW - 2_000 })] })
    expect(keys(m)).toEqual(['session:old', 'session:new'])
  })

  it('is stable: equal times fall back to the key', () => {
    const m = derive({ pending: [request('b'), request('a')] })
    expect(keys(m)).toEqual(['request:a', 'request:b'])
  })
})

describe('what the badge counts', () => {
  it('is the number of items in Now: approvals, enroll requests and errored sessions', () => {
    const m = derive({
      pending: [request('1'), request('2', { session_id: 's-1' })],
      enroll: [enrollItem('e')],
      sessions: [session({ id: 'f', follow_up: true }), session({ id: 'run', follow_up: true, status: 'running' }), session({ id: 'x', status: 'error', updated_at_ms: NOW }), session({ id: 'u', last_seq: 5, read_seq: 0 })],
    })
    // 两条请求（同一个会话也各算一条）+ 一条接入请求 + 一个出错会话；标了完成后提醒的、运行中的和未读的不算
    expect(inboxNowCount(m)).toBe(4)
  })

  it('is zero for an empty inbox', () => {
    expect(inboxNowCount(derive())).toBe(0)
  })
})

describe('the order of the items to review', () => {
  const HOUR = 3600 * 1000
  const item = (id: string, updated: number, over: Partial<Parameters<typeof todoItem>[0]> = {}, node = A) => ({ ...todoItem({ activity: 'review', updated_ms: updated, ...over, id }), node_id: node, unsynced: false })
  const reviewOf = (todos: ReturnType<typeof item>[], sessions: SessionItem[]) => {
    const m = deriveInbox({ sessions: Object.fromEntries(sessions.map((s) => [s.id, s])), pending: {}, enroll: { items: {}, resolved: {} }, selected: [A, B], now: NOW, todos })
    return m.sections.find((s) => s.id === 'review')!.items.map((i) => [i.nodeId === A ? i.key.split(':')[2] : `B:${i.key.split(':')[2]}`, i.sinceMs])
  }

  it('is by the last activity of the dispatched sessions, not by when the to-do was last edited', () => {
    // early：很早记下、刚做完；late：之后改过标题，但很早就做完了
    const todos = [item('early', 1 * HOUR, { sessions: ['s1', 's2'] }), item('late', 9 * HOUR, { sessions: ['s3'] })]
    const sessions = [session({ id: 's1', updated_at_ms: 2 * HOUR }), session({ id: 's2', updated_at_ms: 8 * HOUR }), session({ id: 's3', updated_at_ms: 3 * HOUR })]
    expect(reviewOf(todos, sessions)).toEqual([['late', 3 * HOUR], ['early', 8 * HOUR]])
  })

  it('counts the sessions of the item’s flow runs', () => {
    const todos = [item('flow', 1 * HOUR, { runs: ['r1'] }), item('other', 4 * HOUR)]
    const sessions = [session({ id: 'a', updated_at_ms: 6 * HOUR, flow_run: { run_id: 'r1', node: 'x', seq: 1 } }), session({ id: 'b', updated_at_ms: 5 * HOUR, flow_run: { run_id: 'r1', node: 'y', seq: 2 } })]
    expect(reviewOf(todos, sessions)).toEqual([['other', 4 * HOUR], ['flow', 6 * HOUR]])
  })

  it('falls back to the to-do’s own time when none of its sessions is in the list', () => {
    expect(reviewOf([item('gone', 7 * HOUR, { sessions: ['nope'], runs: ['r9'] })], [])).toEqual([['gone', 7 * HOUR]])
  })

  it('does not take the sessions of another node with the same ids', () => {
    const todos = [item('a', 1 * HOUR, { sessions: ['s1'], runs: ['r1'] }), item('b', 2 * HOUR, { sessions: ['s1'], runs: ['r1'] }, B)]
    const sessions = [session({ id: 's1', node_id: B, updated_at_ms: 9 * HOUR }), session({ id: 's2', node_id: B, updated_at_ms: 8 * HOUR, flow_run: { run_id: 'r1', node: 'x', seq: 1 } })]
    expect(reviewOf(todos, sessions)).toEqual([['a', 1 * HOUR], ['B:b', 9 * HOUR]])
  })
})
