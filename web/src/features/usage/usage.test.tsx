// agent 账号用量（daemon.md § 5.8）：全局只有 store 里一份，只有同步和通知写它，几处界面只读它。
import { act, render, renderHook, screen, within } from '@testing-library/react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { AgentUsage, UsageWindow } from '@/protocol'
import { codexAgent, mockAgent, nodeEntry, nodeInfo } from '@/test/factories'
import { FakeRpc, rpcError } from '@/test/fakeRpc'
import { handleNotification } from '@/features/sync/notifications'
import { useNodes, type NodeEntry } from '@/stores/nodes'
import { setRpc } from '@/transport/instance'
import { liveWindows, tightest, useAgentUsage, usageOwner } from './model'
import { NodeUsage } from './NodeUsage'
import { syncUsage, USAGE_POLL_MS, useUsageSync } from './sync'

const NODE = 'n'.repeat(32)
const HOST = 'h'.repeat(32)
const HOUR = 3_600_000

const fiveHour = (used: number, over: Partial<UsageWindow> = {}): UsageWindow => ({ window_minutes: 300, used_percent: used, resets_at_ms: Date.now() + HOUR, ...over })
const weekly = (used: number, over: Partial<UsageWindow> = {}): UsageWindow => ({ window_minutes: 10_080, used_percent: used, resets_at_ms: Date.now() + 72 * HOUR, ...over })
const usage = (id: string, ...limits: UsageWindow[]): AgentUsage => ({ id, limits, updated_at_ms: 1 })
const capable = (on = true) => nodeInfo({ capabilities: { ...nodeInfo().capabilities, agent_usage: on } })

let rpc: FakeRpc
let answer: AgentUsage[]

function seed(...entries: Array<Partial<NodeEntry> & { id: string }>): void {
  const all = entries.map((e) => nodeEntry({ synced: true, info: capable(), agents: [mockAgent(), codexAgent()], ...e }))
  useNodes.setState({ byId: Object.fromEntries(all.map((e) => [e.id, e])), order: all.map((e) => e.id), loaded: true })
}
const stored = (id = NODE) => useNodes.getState().byId[id]?.usage
const asked = () => rpc.calls.filter((c) => c.method === 'agent.usage')

beforeEach(() => {
  answer = [usage('mock', fiveHour(19))]
  rpc = new FakeRpc()
  rpc.handlers['agent.usage'] = () => ({ agents: answer })
  setRpc(rpc)
  seed({ id: NODE })
})
afterEach(() => {
  vi.useRealTimers()
  vi.restoreAllMocks()
  setRpc(null)
})

describe('syncing the usage into the store', () => {
  it('asks once a minute and stores the answer', async () => {
    vi.useFakeTimers()
    renderHook(() => useUsageSync(NODE))
    await act(() => vi.advanceTimersByTimeAsync(0))
    expect(asked()).toEqual([{ nodeId: NODE, method: 'agent.usage', params: { refresh: false } }])
    expect(stored()).toEqual(answer)

    await act(() => vi.advanceTimersByTimeAsync(USAGE_POLL_MS - 1))
    expect(asked()).toHaveLength(1)
    answer = [usage('mock', fiveHour(42))]
    await act(() => vi.advanceTimersByTimeAsync(1))
    expect(asked()).toHaveLength(2)
    expect(stored()?.[0]?.limits?.[0]?.used_percent).toBe(42)
  })

  it('does not ask while the page is in the background, and asks as soon as it is visible again', async () => {
    vi.useFakeTimers()
    const state = vi.spyOn(document, 'visibilityState', 'get').mockReturnValue('hidden')
    renderHook(() => useUsageSync(NODE))
    await act(() => vi.advanceTimersByTimeAsync(USAGE_POLL_MS * 5))
    expect(asked()).toHaveLength(0)
    state.mockReturnValue('visible')
    act(() => void document.dispatchEvent(new Event('visibilitychange')))
    expect(asked()).toHaveLength(1)
  })

  it('stops with the component', async () => {
    vi.useFakeTimers()
    const { unmount } = renderHook(() => useUsageSync(NODE))
    unmount()
    await vi.advanceTimersByTimeAsync(USAGE_POLL_MS * 3)
    document.dispatchEvent(new Event('visibilitychange'))
    expect(asked()).toHaveLength(1)
  })

  it.each([
    ['an older daemon', { info: capable(false) }],
    ['a node without a connection', { conn: 'peer_offline' as const }],
    ['a node that is not synced yet', { synced: false }],
  ])('leaves %s alone', async (_, over) => {
    seed({ id: NODE, ...over })
    renderHook(() => useUsageSync(NODE))
    await syncUsage(NODE, true)
    expect(asked()).toHaveLength(0)
  })

  it('starts asking when the node comes online', () => {
    seed({ id: NODE, conn: 'peer_offline' })
    renderHook(() => useUsageSync(NODE))
    expect(asked()).toHaveLength(0)
    act(() => useNodes.getState().patch(NODE, { conn: 'ready' }))
    expect(asked()).toHaveLength(1)
  })

  it('also asks the source node of a mirrored agent', () => {
    seed({ id: NODE, agents: [mockAgent(), codexAgent({ id: `codex@${HOST}`, host: { node_id: HOST, name: 'box' } })] }, { id: HOST })
    renderHook(() => useUsageSync(NODE))
    expect(asked().map((c) => c.nodeId)).toEqual([NODE, HOST])
  })

  it('keeps what it had when a read fails', async () => {
    await syncUsage(NODE)
    rpc.handlers['agent.usage'] = () => {
      throw rpcError('internal')
    }
    vi.spyOn(console, 'debug').mockImplementation(() => {})
    await syncUsage(NODE)
    expect(stored()).toEqual(answer)
  })

  it('takes a pushed update as the whole new state, and ignores one without a list', () => {
    useNodes.getState().setUsage(NODE, [usage('mock', fiveHour(10)), usage('codex', weekly(20))])
    const next = [usage('codex', weekly(21))]
    handleNotification(NODE, 'agent.usage_changed', { agents: next })
    expect(stored()).toEqual(next)
    handleNotification(NODE, 'agent.usage_changed', {})
    handleNotification(NODE, 'agent.usage_changed', null)
    expect(stored()).toEqual(next)
  })
})

describe('reading the usage from the store', () => {
  it('drops a window whose reset time has passed', () => {
    const now = Date.now()
    const open = fiveHour(5, { resets_at_ms: null })
    expect(liveWindows([fiveHour(80, { resets_at_ms: now }), open], now)).toEqual([open])
  })

  it('takes the fullest account-wide window as the one that counts, not a per-model one', () => {
    const week = weekly(55)
    expect(tightest([fiveHour(19), week, weekly(97, { model: 'Opus' })])).toBe(week)
    expect(tightest([weekly(97, { model: 'Opus' })])).toBeUndefined()
    expect(tightest(undefined)).toBeUndefined()
  })

  it('a mirrored agent reads the source node’s copy', () => {
    const mirror = codexAgent({ id: `codex@${HOST}`, host: { node_id: HOST, name: 'box' } })
    expect(usageOwner(NODE, mirror)).toEqual({ nodeId: HOST, agentId: 'codex' })
    seed({ id: NODE, usage: [usage('codex', weekly(1))] }, { id: HOST, usage: [usage('codex', weekly(64))] })
    const { result } = renderHook(() => useAgentUsage(NODE, mirror))
    expect(result.current?.[0]?.used_percent).toBe(64)
  })
})

describe('NodeUsage on the node home page', () => {
  it('has one row per agent with a bar for every window, and follows the store', () => {
    seed({ id: NODE, usage: [usage('mock', fiveHour(19), weekly(55)), usage('codex', weekly(92))] })
    render(<NodeUsage nodeId={NODE} />)
    const rows = screen.getAllByTestId('agent-usage')
    expect(rows.map((r) => r.dataset.agent)).toEqual(['mock', 'codex'])
    expect(within(rows[0]!).getAllByRole('progressbar').map((b) => [b.getAttribute('aria-label'), b.getAttribute('aria-valuenow')])).toEqual([
      ['5-hour limit', '19'],
      ['Weekly limit', '55'],
    ])
    expect(within(rows[1]!).getByTestId('agent-limit-value')).toHaveTextContent(/^92% · resets /)
    act(() => useNodes.getState().setUsage(NODE, [usage('mock', fiveHour(20))]))
    expect(screen.getAllByTestId('agent-limit').map((e) => e.dataset.percent)).toEqual(['20'])
  })

  it.each([
    ['nothing is known yet', undefined],
    ['no agent has a limit', [usage('mock')]],
    ['only an agent that is not on this node has one', [usage('gone', weekly(10))]],
  ])('is not there when %s', (_, u) => {
    seed({ id: NODE, usage: u })
    render(<NodeUsage nodeId={NODE} />)
    expect(screen.queryByTestId('node-usage')).toBeNull()
  })

  it('has no empty row for an agent whose windows have all been reset', () => {
    seed({ id: NODE, usage: [usage('mock', fiveHour(19, { resets_at_ms: 1 })), usage('codex', weekly(30))] })
    render(<NodeUsage nodeId={NODE} />)
    expect(screen.getByTestId('node-usage')).not.toHaveTextContent('Mock')
    expect(screen.getByTestId('node-usage')).toHaveTextContent('Codex')
  })
})
