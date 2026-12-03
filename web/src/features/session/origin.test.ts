import { describe, expect, it } from 'vitest'
import { summary } from '@/test/factories'
import type { SessionItem } from '@/stores/sessions'
import { nestSessions } from './origin'

const row = (id: string, origin_session?: string, over: Partial<SessionItem> = {}): SessionItem => ({ ...summary({ id, origin_session }), node_id: 'n', cached_seq: 0, ...over })
const shape = (items: SessionItem[]) => {
  const { top, children } = nestSessions(items)
  return { top: top.map((s) => s.id).sort(), children: Object.fromEntries([...children].map(([id, list]) => [id, list.map((s) => s.id).sort()])) }
}
/** s0 ← s1 ← … ← sN。 */
const chain = (length: number): SessionItem[] => Array.from({ length }, (_, i) => row(`s${i}`, i > 0 ? `s${i - 1}` : undefined))

describe('nestSessions', () => {
  it('never hangs a session under one on another node', () => {
    expect(shape([row('p'), row('c', 'p', { node_id: 'other' })])).toEqual({ top: ['c', 'p'], children: {} })
  })

  it('stops at the first ancestor it cannot hang under', () => {
    expect(shape([row('a'), row('b', 'a', { archived: true }), row('c', 'b'), row('d', 'c')])).toEqual({ top: ['a', 'c'], children: { c: ['d'] } })
  })

  it('lists sessions in or below a loop flat', () => {
    expect(shape([row('a', 'b'), row('b', 'a'), row('c', 'a'), row('self', 'self')])).toEqual({ top: ['a', 'b', 'c', 'self'], children: {} })
  })

  it('follows 16 levels; anything deeper is listed flat, never hidden', () => {
    const { top, children } = nestSessions(chain(19))
    expect(children.get('s0')).toHaveLength(16)
    expect(top.map((s) => s.id).sort()).toEqual(['s0', 's17', 's18'])
  })

  it('orders top-level rows by the latest activity of the row and what hangs under it', () => {
    const { top } = nestSessions([row('quiet', undefined, { updated_at_ms: 50 }), row('parent', undefined, { updated_at_ms: 10 }), row('child', 'parent', { updated_at_ms: 90 })])
    expect(top.map((s) => s.id)).toEqual(['parent', 'quiet'])
  })
})
