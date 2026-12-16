import { beforeEach, describe, expect, it } from 'vitest'
import type { Event } from '@/protocol'
import { evs, resetSeq } from '@/test/factories'
import { pairApprovals, sameValue } from './approvals'
import { buildView, type Block } from './reducer'

beforeEach(() => resetSeq())

const OPTIONS = [
  { id: 'allow', label: 'Allow', kind: 'allow_once' as const },
  { id: 'allow_session', label: 'Allow for this session', kind: 'allow_always' as const },
  { id: 'deny', label: 'Deny', kind: 'reject_once' as const },
]

function ask(id: string, command: string, category: 'shell' | 'file_edit' = 'shell'): Event {
  return { type: 'permission', request_id: id, kind: 'tool', title: 'Run command', detail: { tool: { tool: 'Bash', category, input: { command } } }, options: OPTIONS }
}
function answer(id: string, option = 'allow'): Event {
  return { type: 'permission_resolved', request_id: id, option_id: option, by_device: 'me' }
}
function call(id: string, command: string): Event {
  return { type: 'tool_call', id, name: 'Bash', title: command, category: 'shell', input: { command }, detail: { command } }
}

/** 审批块 → 工具调用 id，测试里比 key 不直观。 */
function pairs(events: Event[]): Record<string, string> {
  const blocks = buildView(evs(events)).blocks
  const byKey = new Map(blocks.map((b): [string, Block] => [b.key, b]))
  const out: Record<string, string> = {}
  for (const [p, t] of pairApprovals(blocks)) {
    const pb = byKey.get(p)
    const tb = byKey.get(t)
    if (pb?.type === 'permission' && tb?.type === 'tool') out[pb.requestId] = tb.toolId
  }
  return out
}

describe('pairApprovals', () => {
  it('pairs an allowed approval with the call it approved, whichever comes first', () => {
    // mock agent：先问后发
    expect(pairs([ask('r1', 'echo hi'), answer('r1'), call('c1', 'echo hi')])).toEqual({ r1: 'c1' })
    // Claude Code / ACP：先发调用再问
    expect(pairs([call('c1', 'echo hi'), ask('r1', 'echo hi'), answer('r1')])).toEqual({ r1: 'c1' })
    // 「本次会话都允许」也算
    expect(pairs([ask('r1', 'echo hi'), answer('r1', 'allow_session'), call('c1', 'echo hi')])).toEqual({ r1: 'c1' })
  })

  it('leaves an approval alone when no call in the same turn has the same category and input', () => {
    expect(pairs([ask('r1', 'echo hi'), answer('r1'), call('c1', 'echo bye')])).toEqual({})
    expect(pairs([ask('r1', 'echo hi', 'file_edit'), answer('r1'), call('c1', 'echo hi')])).toEqual({})
    // 下一轮的同一个命令不算
    expect(pairs([ask('r1', 'echo hi'), answer('r1'), { type: 'turn_done', turn_id: 1, reason: 'completed' }, call('c1', 'echo hi')])).toEqual({})
    // 拒绝的、还没答复的不并
    expect(pairs([ask('r1', 'echo hi'), answer('r1', 'deny'), call('c1', 'echo hi')])).toEqual({})
    expect(pairs([ask('r1', 'echo hi'), call('c1', 'echo hi')])).toEqual({})
  })

  it('the same command approved twice in a row pairs one approval with each call', () => {
    expect(pairs([ask('r1', 'ls'), answer('r1'), call('c1', 'ls'), ask('r2', 'ls'), answer('r2'), call('c2', 'ls')])).toEqual({ r1: 'c1', r2: 'c2' })
    expect(pairs([call('c1', 'ls'), ask('r1', 'ls'), answer('r1'), call('c2', 'ls'), ask('r2', 'ls'), answer('r2')])).toEqual({ r1: 'c1', r2: 'c2' })
    // 两次审批、一次调用：第二个配不上，照旧单独一行
    expect(pairs([call('c1', 'ls'), ask('r1', 'ls'), answer('r1'), ask('r2', 'ls'), answer('r2')])).toEqual({ r1: 'c1' })
  })

  it('skips over another call in between', () => {
    expect(pairs([ask('r1', 'echo hi'), answer('r1'), call('c0', 'pwd'), call('c1', 'echo hi')])).toEqual({ r1: 'c1' })
    expect(pairs([call('c1', 'echo hi'), call('c0', 'pwd'), ask('r1', 'echo hi'), answer('r1')])).toEqual({ r1: 'c1' })
  })

  it('leaves calls inside a subagent out', () => {
    const nested: Event = { ...call('c2', 'echo hi'), parent_id: 'c1' } as Event
    expect(pairs([{ type: 'tool_call', id: 'c1', name: 'Task', title: 'Explore', category: 'subagent', input: {} }, nested, ask('r1', 'echo hi'), answer('r1')])).toEqual({})
  })
})

describe('sameValue', () => {
  it('compares field by field, ignoring key order', () => {
    expect(sameValue({ a: 1, b: [1, { c: 'x' }] }, { b: [1, { c: 'x' }], a: 1 })).toBe(true)
    expect(sameValue({ a: 1 }, { a: 1, b: undefined })).toBe(false)
    expect(sameValue([1, 2], [2, 1])).toBe(false)
    expect(sameValue(null, {})).toBe(false)
    expect(sameValue('a', 'a')).toBe(true)
  })
})
