import { beforeEach, afterEach, describe, expect, it, vi } from 'vitest'
import * as db from '@/db'
import { resetDb } from '@/db'
import { FakeRpc, rpcError } from '@/test/fakeRpc'
import { mockAgent, summary, todoItem } from '@/test/factories'
import { ruleItem } from '@/test/fakeRulesDaemon'
import { twinValue } from '@/test/fakeTwinDaemon'
import { RPC_TIMEOUT_MS } from '@/lib/constants'
import { RpcCallError } from '@/transport/rpcClient'
import { setRpc } from '@/transport/instance'
import { useDrafts } from '@/stores/drafts'
import { pendingApprovals, useEnroll } from '@/stores/enroll'
import { useNodes } from '@/stores/nodes'
import { useSessions } from '@/stores/sessions'
import { resetRuleSync } from '@/features/rules/groupSync'
import { useRules } from '@/features/rules/store'
import { useTodos } from '@/features/todos/store'
import { useTwin } from '@/features/twin/store'
import type { NodeInfo, SessionEvent } from '@/protocol'
import { enqueueLive, flushLive, syncOpenSession } from '@/features/session/actions'
import { applySessionList, protocolCompatible, syncNode } from './syncNode'

const NODE = 'n'.repeat(32)
const info = (over: Partial<NodeInfo> = {}): NodeInfo => ({
  node_id: NODE,
  name: 'mac-mini',
  platform: 'macos-aarch64',
  version: '0.1.0',
  protocol_version: 1,
  started_at_ms: 1,
  workspace_root: '/w',
  capabilities: { audit: true, blobs: false, fs: false, search: true, workspace: true },
  ...over,
})
let rpc: FakeRpc

beforeEach(async () => {
  await resetDb()
  rpc = new FakeRpc()
  setRpc(rpc)
  useSessions.setState({ list: {}, pending: {}, open: {} })
  useEnroll.setState({ items: {}, resolved: {}, dialog: null })
  useDrafts.setState({ byKey: {}, loaded: {}, inflight: {} })
  useNodes.getState().hydrate([{ node_id: NODE, name: 'node', public_key: new Uint8Array(32), paired_at: 1, last_seen: 1 }])
  useNodes.getState().setConn(NODE, 'ready')
})
afterEach(() => setRpc(null))

describe('protocolCompatible', () => {
  it('accepts the same or adjacent protocol version', () => {
    expect(protocolCompatible(1, 1)).toBe(true)
    expect(protocolCompatible(2, 1)).toBe(true)
    expect(protocolCompatible(3, 1)).toBe(false)
  })
})

describe('syncNode with session_resume', () => {
  const caps = { audit: true, blobs: false, fs: false, search: true, workspace: false, session_resume: true }
  const event = (sid: string, seq: number): SessionEvent => ({ session_id: sid, seq, ts_ms: seq, event: { type: 'text_delta', text: String(seq) } })

  function fill(): void {
    useNodes.getState().setInfo(NODE, info({ capabilities: caps }))
    useSessions.getState().upsertSummaries(NODE, [summary({ id: 's1', last_seq: 1 })])
    useSessions.getState().openStart(NODE, 's1', [event('s1', 1)])
    rpc.handlers['agent.list'] = () => ({ agents: [], etag: 'e' })
    rpc.handlers['permission.list'] = () => ({ requests: [] })
    rpc.handlers['node.devices'] = () => ({ devices: [] })
    rpc.handlers['node.enroll_list'] = () => ({ enrolls: [] })
    rpc.handlers['session.unwatch'] = () => ({})
  }

  it('sends resume with node.info in the same tick, holding live events until both the gate and page are applied', async () => {
    fill()
    let releaseInfo!: (v: NodeInfo) => void
    rpc.handlers['node.info'] = () => new Promise<NodeInfo>((r) => (releaseInfo = r))
    rpc.handlers['session.resume'] = (params) => {
      expect(params).toEqual({ include_archived: true, open: [{ session_id: 's1', after_seq: 1, rewind_events: true }] })
      expect(useSessions.getState().open.s1!.catchingUp).toBe(true)
      enqueueLive(event('s1', 3))
      enqueueLive(event('s1', 4))
      flushLive()
      return { sessions: [summary({ id: 's1', last_seq: 3 })], open: [{ session_id: 's1', status: 'ok', mode: 'incremental', events: [event('s1', 2), event('s1', 3)], has_more: false }] }
    }
    const syncing = syncNode(NODE)
    expect(rpc.methods()).toEqual(['node.info', 'agent.list', 'session.resume', 'permission.list', 'node.devices', 'node.enroll_list'])
    await new Promise((r) => setTimeout(r, 20))
    expect(useSessions.getState().open.s1).toMatchObject({ catchingUp: true, watching: false, events: [event('s1', 1)], held: [event('s1', 3), event('s1', 4)] })
    expect(useSessions.getState().list.s1!.last_seq).toBe(1)
    releaseInfo(info({ capabilities: caps }))
    await syncing
    expect(useSessions.getState().open.s1).toMatchObject({ phase: 'ready', catchingUp: false, watching: true, held: [], events: [1, 2, 3, 4].map((seq) => event('s1', seq)) })
    expect(rpc.methods()).not.toContain('session.list')
    expect(rpc.methods()).not.toContain('session.watch')
    expect(rpc.methods()).not.toContain('session.history')
  })

  it.each([false, true])('applies later resume items while an earlier continuation is pending, even when it fails=%s', async (fails) => {
    fill()
    useSessions.getState().upsertSummaries(NODE, [summary({ id: 's2', last_seq: 1 })])
    useSessions.getState().openStart(NODE, 's2', [])
    rpc.handlers['node.info'] = () => info({ capabilities: caps })
    let releaseHistory!: () => void
    rpc.handlers['session.history'] = (p) => {
      expect(p).toEqual({ session_id: 's1', after_seq: 2, limit: 500, rewind_events: true })
      return new Promise((resolve, reject) => {
        releaseHistory = () => fails ? reject(rpcError('internal')) : resolve({ events: [event('s1', 3)], has_more: false })
      })
    }
    rpc.handlers['session.resume'] = () => {
      enqueueLive(event('s2', 2))
      flushLive()
      return {
        sessions: [summary({ id: 's1', last_seq: 3 }), summary({ id: 's2', last_seq: 1 })],
        open: [
          { session_id: 's1', status: 'ok', mode: 'incremental', events: [event('s1', 2)], has_more: true },
          { session_id: 's2', status: 'ok', mode: 'replace', events: [event('s2', 1)], has_more: false },
        ],
      }
    }
    const syncing = syncNode(NODE)
    await vi.waitFor(() => expect(useSessions.getState().open.s2).toMatchObject({
      phase: 'ready', watching: true, catchingUp: false, held: [], events: [event('s2', 1), event('s2', 2)],
    }))
    expect(useSessions.getState().open.s1!.catchingUp).toBe(true)
    expect(useNodes.getState().byId[NODE]).toMatchObject({ syncing: true, synced: false })
    releaseHistory()
    await syncing
    expect(useSessions.getState().open.s1).toMatchObject({ catchingUp: false, watching: true, events: (fails ? [1, 2] : [1, 2, 3]).map((seq) => event('s1', seq)) })
    expect(useSessions.getState().open.s2).toMatchObject({ phase: 'ready', catchingUp: false, watching: true })
    expect(useNodes.getState().byId[NODE]).toMatchObject({ syncing: false, synced: true })
    expect(rpc.calls.filter((c) => c.method === 'session.history')).toHaveLength(1)
    expect(rpc.methods()).not.toContain('session.watch')
    expect(rpc.methods()).not.toContain('session.list')
  })

  it.each(['incompatible', 'failed'] as const)('a %s node.info voids resume, discards live events and releases watches', async (kind) => {
    fill()
    rpc.handlers['node.info'] = () => {
      if (kind === 'failed') throw new RpcCallError('offline', 'link down')
      return info({ capabilities: { ...caps, session_resume: true }, ...(kind === 'incompatible' ? { protocol_version: 9 } : {}) })
    }
    rpc.handlers['session.resume'] = () => {
      enqueueLive(event('s1', 2))
      flushLive()
      return { sessions: [summary({ id: 's1', last_seq: 2, title: 'discarded' })], open: [{ session_id: 's1', status: 'ok', mode: 'replace', events: [event('s1', 2)], has_more: false }] }
    }
    await syncNode(NODE)
    await vi.waitFor(() => expect(rpc.methods()).toContain('session.unwatch'))
    expect(rpc.calls.filter((c) => c.method === 'session.unwatch')).toEqual([{ nodeId: NODE, method: 'session.unwatch', params: { session_id: 's1' } }])
    expect(useSessions.getState().open.s1).toMatchObject({ events: [event('s1', 1)], catchingUp: false, watching: false, held: [] })
    expect(useSessions.getState().list.s1!.last_seq).toBe(1)
    expect(await db.getEvents('s1')).toEqual([])
    expect(rpc.methods()).not.toContain('session.history')
  })

  it.each(['capability_lost', 'resume_error', 'resume_and_list_error'] as const)('falls back to list, watch and history on %s', async (kind) => {
    fill()
    rpc.handlers['node.info'] = () => info({ capabilities: { ...caps, session_resume: kind !== 'capability_lost' } })
    rpc.handlers['session.resume'] = () => {
      if (kind !== 'capability_lost') throw rpcError('invalid')
      return { sessions: [summary({ id: 's1', title: 'stale resume' })], open: [{ session_id: 's1', status: 'ok', mode: 'replace', events: [event('s1', 99)], has_more: false }] }
    }
    rpc.handlers['session.list'] = () => {
      if (kind === 'resume_and_list_error') throw rpcError('internal')
      return { sessions: [summary({ id: 's1', last_seq: 2, title: 'fallback' })] }
    }
    rpc.handlers['session.watch'] = () => ({})
    rpc.handlers['session.history'] = () => ({ events: [event('s1', 2)], has_more: false })
    await syncNode(NODE)
    await vi.waitFor(() => expect(useSessions.getState().open.s1).toMatchObject({ catchingUp: false, watching: true, phase: 'ready', events: [event('s1', 1), event('s1', 2)] }))
    expect(rpc.calls.filter((c) => c.method === 'session.list')).toHaveLength(1)
    expect(rpc.calls.filter((c) => c.method === 'session.watch')).toHaveLength(1)
    expect(rpc.calls.filter((c) => c.method === 'session.history')).toHaveLength(1)
    expect(rpc.methods().indexOf('session.unwatch')).toBeLessThan(rpc.methods().indexOf('session.watch'))
    if (kind !== 'resume_and_list_error') expect(useSessions.getState().list.s1!.title).toBe('fallback')
    expect(useNodes.getState().byId[NODE]!.synced).toBe(true)
  })

  it.each(['offline', 'closed', 'undeliverable'] as const)('keeps an uncached session loading when the capability-lost fallback list fails with %s', async (kind) => {
    fill()
    useSessions.getState().openStart(NODE, 's1', [])
    rpc.handlers['node.info'] = () => info({ capabilities: { ...caps, session_resume: false } })
    rpc.handlers['session.resume'] = () => ({ sessions: [], open: [] })
    rpc.handlers['session.list'] = () => { throw new RpcCallError(kind, 'fallback link down') }
    await syncNode(NODE)
    expect(rpc.calls.filter((c) => c.method === 'session.unwatch')).toEqual([{ nodeId: NODE, method: 'session.unwatch', params: { session_id: 's1' } }])
    expect(rpc.calls.filter((c) => c.method === 'session.list')).toHaveLength(1)
    expect(useSessions.getState().open.s1).toMatchObject({ phase: 'loading', catchingUp: false, watching: false, events: [], held: [] })
    expect(useSessions.getState().open.s1!.error).toBeUndefined()
    expect(useNodes.getState().byId[NODE]).toMatchObject({ syncing: false, synced: false, syncFailed: false })
    expect(rpc.methods()).not.toContain('session.watch')
    expect(rpc.methods()).not.toContain('session.history')
  })

  it.each([false, true])('leaves another flow owning catch-up undisturbed when voided=%s', async (voided) => {
    fill()
    rpc.handlers['node.info'] = () => info({ capabilities: caps, protocol_version: voided ? 9 : 1 })
    let history!: (v: unknown) => void
    rpc.handlers['session.watch'] = () => ({})
    rpc.handlers['session.history'] = () => new Promise((r) => (history = r))
    const original = syncOpenSession(NODE, 's1')
    enqueueLive(event('s1', 3))
    flushLive()
    rpc.handlers['session.resume'] = (p) => {
      expect(p).toMatchObject({ open: [] })
      return { sessions: [summary({ id: 's1', last_seq: 2 })], open: [] }
    }
    await syncNode(NODE)
    expect(useSessions.getState().open.s1).toMatchObject({ catchingUp: true, held: [event('s1', 3)], discardLive: false })
    expect(rpc.methods()).not.toContain('session.unwatch')
    expect(rpc.calls.filter((c) => c.method === 'session.watch')).toHaveLength(1)
    history({ events: [event('s1', 2)], has_more: false })
    await original
    expect(useSessions.getState().open.s1).toMatchObject({ watching: true, catchingUp: false, events: [1, 2, 3].map((seq) => event('s1', seq)) })
  })

  it('does not restart another flow that finishes while resume is pending', async () => {
    fill()
    rpc.handlers['node.info'] = () => info({ capabilities: caps })
    rpc.handlers['session.watch'] = () => ({})
    let releaseHistory!: (v: unknown) => void
    let releaseResume!: (v: unknown) => void
    rpc.handlers['session.history'] = () => new Promise((r) => (releaseHistory = r))
    const original = syncOpenSession(NODE, 's1')
    rpc.handlers['session.resume'] = (p) => {
      expect(p).toMatchObject({ open: [] })
      return new Promise((r) => (releaseResume = r))
    }
    const syncing = syncNode(NODE)
    releaseHistory({ events: [event('s1', 2)], has_more: false })
    await original
    releaseResume({ sessions: [summary({ id: 's1', last_seq: 2 })], open: [] })
    await syncing
    expect(rpc.calls.filter((c) => c.method === 'session.watch')).toHaveLength(1)
    expect(rpc.calls.filter((c) => c.method === 'session.history')).toHaveLength(1)
    expect(useSessions.getState().open.s1).toMatchObject({ watching: true, catchingUp: false, events: [event('s1', 1), event('s1', 2)] })
  })

  it.each([false, true])('skips a closed and reopened instance when voided=%s', async (voided) => {
    fill()
    let releaseInfo!: (v: NodeInfo) => void
    let releaseResume!: (v: unknown) => void
    let releaseHistory!: (v: unknown) => void
    rpc.handlers['node.info'] = () => new Promise((r) => (releaseInfo = r))
    rpc.handlers['session.resume'] = () => new Promise((r) => (releaseResume = r))
    rpc.handlers['session.watch'] = () => ({})
    rpc.handlers['session.history'] = () => new Promise((r) => (releaseHistory = r))
    const syncing = syncNode(NODE)
    const oldInstance = useSessions.getState().open.s1!.instance
    useSessions.getState().openClose('s1')
    useSessions.getState().openStart(NODE, 's1', [event('s1', 10)])
    const original = syncOpenSession(NODE, 's1')
    enqueueLive(event('s1', 12))
    flushLive()
    releaseInfo(info({ capabilities: caps, protocol_version: voided ? 9 : 1 }))
    releaseResume({ sessions: [summary({ id: 's1', last_seq: 2 })], open: [{ session_id: 's1', status: 'ok', mode: 'replace', events: [event('s1', 2)], has_more: false }] })
    await syncing
    expect(useSessions.getState().open.s1!.instance).not.toBe(oldInstance)
    expect(useSessions.getState().open.s1).toMatchObject({ catchingUp: true, events: [event('s1', 10)], held: [event('s1', 12)] })
    expect(rpc.methods()).not.toContain('session.unwatch')
    expect(await db.getEvents('s1')).toEqual([])
    releaseHistory({ events: [event('s1', 11)], has_more: false })
    await original
    expect(useSessions.getState().open.s1).toMatchObject({ watching: true, catchingUp: false, events: [10, 11, 12].map((seq) => event('s1', seq)) })
  })

  it('limits resume to five owned sessions and independently syncs the rest after the list', async () => {
    fill()
    const sessions = Array.from({ length: 7 }, (_, i) => summary({ id: `s${i + 1}`, last_seq: 1, title: 'fresh' }))
    for (const session of sessions.slice(1)) {
      useSessions.getState().upsertSummaries(NODE, [session])
      useSessions.getState().openStart(NODE, session.id, [])
    }
    rpc.handlers['node.info'] = () => info({ capabilities: caps })
    rpc.handlers['session.resume'] = (p) => {
      expect(p).toMatchObject({ open: sessions.slice(0, 5).map((s) => ({ session_id: s.id, after_seq: s.id === 's1' ? 1 : 0, rewind_events: true })) })
      expect(useSessions.getState().open.s6!.catchingUp).toBe(false)
      return { sessions, open: sessions.slice(0, 5).map((s) => ({ session_id: s.id, status: 'ok', mode: 'replace', events: [event(s.id, 1)], has_more: false })) }
    }
    rpc.handlers['session.watch'] = () => ({})
    rpc.handlers['session.history'] = (p) => {
      const sid = (p as { session_id: string }).session_id
      expect(useSessions.getState().list[sid]!.title).toBe('fresh')
      return { events: [event(sid, 1)], has_more: false }
    }
    await syncNode(NODE)
    await vi.waitFor(() => expect(Object.values(useSessions.getState().open).every((o) => o.phase === 'ready' && !o.catchingUp)).toBe(true))
    expect(rpc.calls.filter((c) => c.method === 'session.watch').map((c) => c.params)).toEqual(['s6', 's7'].map((session_id) => ({ session_id, rewind_events: true })))
    expect(rpc.calls.filter((c) => c.method === 'session.history')).toHaveLength(2)
    expect(rpc.methods()).not.toContain('session.list')
  })

  it('a missing session keeps its open view in the same not_found state as independent sync', async () => {
    fill()
    rpc.handlers['node.info'] = () => info({ capabilities: caps })
    rpc.handlers['session.resume'] = () => ({ sessions: [], open: [{ session_id: 's1', status: 'not_found', mode: 'replace', events: [], has_more: false }] })
    await syncNode(NODE)
    expect(useSessions.getState().list.s1).toBeUndefined()
    expect(useSessions.getState().open.s1).toMatchObject({ phase: 'error', error: 'not_found', watching: false, catchingUp: false })
    expect(rpc.methods()).not.toContain('session.get')
    expect(rpc.methods()).not.toContain('session.history')
  })

  it('a voided round releases catch-up and watches while the resume response is still pending', async () => {
    fill()
    rpc.handlers['node.info'] = () => info({ capabilities: caps, protocol_version: 9 })
    let release!: (v: unknown) => void
    rpc.handlers['session.resume'] = () => new Promise((r) => (release = r))
    await syncNode(NODE)
    await vi.waitFor(() => expect(rpc.methods()).toContain('session.unwatch'))
    expect(useSessions.getState().open.s1!.catchingUp).toBe(false)
    enqueueLive(event('s1', 2))
    flushLive()
    release({ sessions: [summary({ id: 's1', last_seq: 2 })], open: [{ session_id: 's1', status: 'ok', mode: 'replace', events: [event('s1', 2)], has_more: false }] })
    await new Promise((r) => setTimeout(r, 20))
    expect(useSessions.getState().open.s1!.events).toEqual([event('s1', 1)])
    expect(useSessions.getState().list.s1!.last_seq).toBe(1)
  })

  it('a session opened after sending resume is synced with watch and history after the list', async () => {
    fill()
    rpc.handlers['node.info'] = () => info({ capabilities: caps })
    let release!: (v: unknown) => void
    rpc.handlers['session.resume'] = () => new Promise((r) => (release = r))
    rpc.handlers['session.watch'] = () => ({})
    rpc.handlers['session.history'] = (p) => {
      expect(useSessions.getState().list.s2!.title).toBe('fresh')
      expect(p).toMatchObject({ session_id: 's2' })
      return { events: [event('s2', 1)], has_more: false }
    }
    const syncing = syncNode(NODE)
    useSessions.getState().upsertSummaries(NODE, [summary({ id: 's2' })])
    useSessions.getState().openStart(NODE, 's2', [])
    release({ sessions: [summary({ id: 's1', last_seq: 1 }), summary({ id: 's2', last_seq: 1, title: 'fresh' })], open: [{ session_id: 's1', status: 'ok', mode: 'incremental', events: [], has_more: false }] })
    await syncing
    await vi.waitFor(() => expect(useSessions.getState().open.s2).toMatchObject({ phase: 'ready', watching: true, catchingUp: false }))
    expect(rpc.calls.filter((c) => c.method === 'session.watch')).toHaveLength(1)
    expect(rpc.calls.find((c) => c.method === 'session.watch')!.params).toEqual({ session_id: 's2', rewind_events: true })
    expect(useSessions.getState().open.s1!.watching).toBe(true)
  })

  it('a session closed before resume returns releases its daemon watch', async () => {
    fill()
    rpc.handlers['node.info'] = () => info({ capabilities: caps })
    let release!: (v: unknown) => void
    rpc.handlers['session.resume'] = () => new Promise((r) => (release = r))
    const syncing = syncNode(NODE)
    useSessions.getState().openClose('s1')
    release({ sessions: [summary({ id: 's1', last_seq: 1 })], open: [{ session_id: 's1', status: 'ok', mode: 'incremental', events: [], has_more: false }] })
    await syncing
    expect(rpc.methods()).toContain('session.unwatch')
    expect(useSessions.getState().open.s1).toBeUndefined()
  })
})

describe('syncNode', () => {
  it('runs node.info, then agent.list / workspace.list / session.list / permission.list / node.devices / node.enroll_list, and fills the stores', async () => {
    const agents = [mockAgent()]
    rpc.handlers['node.info'] = () => info()
    rpc.handlers['agent.list'] = () => ({ agents, etag: 'e1' })
    rpc.handlers['workspace.list'] = () => ({ root: '/w', projects: [{ name: 'demo', path: '/w/demo', modified_at_ms: 1, active_sessions: 0 }] })
    rpc.handlers['session.list'] = () => ({ sessions: [summary({ id: 's1', last_seq: 4, pending_permissions: 1 })] })
    rpc.handlers['permission.list'] = () => ({ requests: [{ session_id: 's1', request_id: 'r1', kind: 'tool', title: 'Run', detail: {}, options: [], created_at_ms: 1 }] })
    rpc.handlers['node.devices'] = () => ({ devices: [{ device_id: 'd1', fingerprint: 'ab:cd', kind: 'web', name: 'Chrome', online: true, paired_at_ms: 1 }] })
    rpc.handlers['node.enroll_list'] = () => ({ enrolls: [] })
    await syncNode(NODE)
    expect(rpc.methods()).toEqual(['node.info', 'agent.list', 'workspace.list', 'session.list', 'permission.list', 'node.devices', 'node.enroll_list'])
    const n = useNodes.getState().byId[NODE]!
    expect(n).toMatchObject({ name: 'mac-mini', agentsEtag: 'e1', agentsLoaded: true, synced: true, syncing: false, versionMismatch: false })
    expect(n.agents).toHaveLength(1)
    expect(n.projects.map((p) => p.name)).toEqual(['demo'])
    expect(n.devices.map((d) => d.device_id)).toEqual(['d1'])
    expect(useSessions.getState().list.s1).toMatchObject({ node_id: NODE, last_seq: 4 })
    expect(Object.keys(useSessions.getState().pending)).toEqual(['r1'])
    expect(rpc.calls.find((c) => c.method === 'session.list')!.params).toMatchObject({ include_archived: true })
  })

  it('sends everything after node.info at once instead of waiting for each reply', async () => {
    let release!: () => void
    const gate = new Promise<void>((r) => (release = r))
    const held = (v: unknown) => async () => {
      await gate
      return v
    }
    rpc.handlers['node.info'] = () => info()
    rpc.handlers['agent.list'] = held({ agents: [], etag: 'e' })
    rpc.handlers['workspace.list'] = held({ root: '/w', projects: [] })
    rpc.handlers['session.list'] = held({ sessions: [] })
    rpc.handlers['permission.list'] = held({ requests: [] })
    rpc.handlers['node.devices'] = held({ devices: [] })
    rpc.handlers['node.enroll_list'] = held({ enrolls: [] })
    const syncing = syncNode(NODE)
    // 没有任何一个回复之前，六个请求都已经发出
    await vi.waitFor(() => expect(rpc.methods()).toHaveLength(7))
    expect(useNodes.getState().byId[NODE]!.synced).toBeFalsy()
    release()
    await syncing
    expect(useNodes.getState().byId[NODE]!.synced).toBe(true)
  })

  it('syncs the open session after the session list is compared, sending watch and history together', async () => {
    useSessions.getState().upsertSummaries(NODE, [summary({ id: 's1', last_seq: 0 })])
    useSessions.getState().openStart(NODE, 's1', [], null)
    let releaseWatch!: () => void
    const watchGate = new Promise<void>((r) => (releaseWatch = r))
    rpc.handlers['node.info'] = () => info()
    rpc.handlers['agent.list'] = () => ({ agents: [], etag: 'e' })
    rpc.handlers['session.list'] = () => ({ sessions: [summary({ id: 's1', last_seq: 2 })] })
    rpc.handlers['session.watch'] = async () => {
      await watchGate
      return {}
    }
    rpc.handlers['session.history'] = () => ({ events: [], has_more: false })
    await syncNode(NODE)
    // history 没等 watch 的回复就发出去了
    await vi.waitFor(() => expect(rpc.methods()).toContain('session.history'))
    const m = rpc.methods()
    expect(m.indexOf('session.list')).toBeLessThan(m.indexOf('session.watch'))
    expect(m.indexOf('session.watch')).toBeLessThan(m.indexOf('session.history'))
    expect(useSessions.getState().open.s1).toMatchObject({ catchingUp: true, watching: false })
    releaseWatch()
    await vi.waitFor(() => expect(useSessions.getState().open.s1).toMatchObject({ phase: 'ready', watching: true, catchingUp: false }))
  })

  it('asks agent.list with the cached etag and keeps the cache on not_modified', async () => {
    useNodes.getState().setAgents(NODE, [mockAgent()], 'e1')
    rpc.handlers['node.info'] = () => info()
    rpc.handlers['agent.list'] = () => ({ agents: [], etag: 'e1', not_modified: true })
    rpc.handlers['workspace.list'] = () => ({ root: '/w', projects: [] })
    rpc.handlers['session.list'] = () => ({ sessions: [] })
    rpc.handlers['permission.list'] = () => ({ requests: [] })
    rpc.handlers['node.devices'] = () => ({ devices: [] })
    await syncNode(NODE)
    expect(rpc.calls[1]!.params).toEqual({ if_none_match: 'e1' })
    expect(useNodes.getState().byId[NODE]!.agents).toHaveLength(1)
  })

  it('fills in the enrollment requests that are still waiting (reconnect / page load), and drops the ones that ended while offline', async () => {
    useEnroll.getState().upsert(NODE, { enroll_id: 'stale', method: 'code', approval: true, status: 'wait_approval', created_at_ms: 1, expires_at_ms: Date.now() + 100_000 })
    rpc.handlers['node.info'] = () => info()
    rpc.handlers['agent.list'] = () => ({ agents: [], etag: 'e' })
    rpc.handlers['session.list'] = () => ({ sessions: [] })
    rpc.handlers['node.enroll_list'] = () => ({
      enrolls: [
        { enroll_id: 'live', method: 'code', approval: true, status: 'wait_approval', hint: { name: 'iPad', kind: 'web', platform: 'browser' }, created_at_ms: 1, expires_at_ms: Date.now() + 100_000 },
        { bogus: true },
      ],
    })
    await syncNode(NODE)
    expect(Object.keys(useEnroll.getState().items)).toEqual([`${NODE}:live`]) // 已经结束的 stale 不在了，坏数据被丢掉
    expect(pendingApprovals(useEnroll.getState(), Date.now()).map((i) => i.info.enroll_id)).toEqual(['live'])
  })

  it('stops after node.info when the daemon speaks an incompatible protocol', async () => {
    rpc.handlers['node.info'] = () => info({ protocol_version: 9 })
    await syncNode(NODE)
    expect(rpc.methods()).toEqual(['node.info'])
    expect(useNodes.getState().byId[NODE]).toMatchObject({ versionMismatch: true, synced: false })
  })

  it('keeps going when an optional step fails with a daemon error', async () => {
    rpc.handlers['node.info'] = () => info()
    rpc.handlers['agent.list'] = () => ({ agents: [], etag: 'e' })
    rpc.handlers['session.list'] = () => ({ sessions: [summary({ id: 's1' })] })
    // workspace.list / permission.list / node.devices 没有 handler → 返回 unsupported，同步照常完成
    await syncNode(NODE)
    expect(useNodes.getState().byId[NODE]!.synced).toBe(true)
    expect(useSessions.getState().list.s1).toBeDefined()
  })

  it('gives up quietly when the link drops mid-sync', async () => {
    rpc.handlers['node.info'] = () => info()
    rpc.handlers['agent.list'] = () => {
      rpc.ready = false
      return { agents: [], etag: 'e' }
    }
    await syncNode(NODE)
    expect(useNodes.getState().byId[NODE]).toMatchObject({ synced: false, syncing: false })
    // 链路断了是常态，会再同步一次：不算「同步失败」
    expect(useNodes.getState().byId[NODE]!.syncFailed).toBeFalsy()
  })

  it('a failure other than the link is recorded (syncFailed) so the UI does not wait for “synced” forever; the next sync clears it', async () => {
    rpc.handlers['node.info'] = () => {
      throw new Error('boom')
    }
    await syncNode(NODE)
    expect(useNodes.getState().byId[NODE]).toMatchObject({ synced: false, syncing: false, syncFailed: true })
    rpc.handlers['node.info'] = () => info()
    rpc.handlers['agent.list'] = () => ({ agents: [], etag: 'e' })
    rpc.handlers['session.list'] = () => ({ sessions: [] })
    await syncNode(NODE)
    expect(useNodes.getState().byId[NODE]).toMatchObject({ synced: true, syncFailed: false })
  })
})

describe('syncNode with a cached node.info (spec/web.md § 6.3)', () => {
  const ALL_STEPS = ['node.info', 'agent.list', 'session.list', 'permission.list', 'node.devices', 'node.enroll_list']

  /** 除 `node.info` 外每一步都回一份能看出「落地了」的数据。 */
  function fillSteps(): void {
    rpc.handlers['agent.list'] = () => ({ agents: [mockAgent()], etag: 'e1' })
    rpc.handlers['workspace.list'] = () => ({ root: '/w', projects: [{ name: 'demo', path: '/w/demo', modified_at_ms: 1, active_sessions: 0 }] })
    rpc.handlers['session.list'] = () => ({ sessions: [summary({ id: 's1', last_seq: 4 })] })
    rpc.handlers['permission.list'] = () => ({ requests: [{ session_id: 's1', request_id: 'r1', kind: 'tool', title: 'Run', detail: {}, options: [], created_at_ms: 1 }] })
    rpc.handlers['node.devices'] = () => ({ devices: [{ device_id: 'd1', fingerprint: 'ab:cd', kind: 'web', name: 'Chrome', online: true, paired_at_ms: 1 }] })
    rpc.handlers['node.enroll_list'] = () => ({ enrolls: [{ enroll_id: 'live', method: 'code', approval: true, status: 'wait_approval', created_at_ms: 1, expires_at_ms: Date.now() + 100_000 }] })
  }

  /** 没有任何一步的结果落地。 */
  function expectNothingApplied(): void {
    const n = useNodes.getState().byId[NODE]!
    expect(n.agents).toHaveLength(0)
    expect(n.projects).toHaveLength(0)
    expect(n.devices).toHaveLength(0)
    expect(useSessions.getState().list).toEqual({})
    expect(useSessions.getState().pending).toEqual({})
    expect(useEnroll.getState().items).toEqual({})
  }

  it('sends node.info and the other requests in the same tick, before any reply is delivered', async () => {
    useNodes.getState().setInfo(NODE, info())
    let release!: () => void
    const gate = new Promise<void>((r) => (release = r))
    const held = (v: unknown) => async () => {
      await gate
      return v
    }
    rpc.handlers['node.info'] = held(info())
    rpc.handlers['agent.list'] = held({ agents: [], etag: 'e' })
    rpc.handlers['workspace.list'] = held({ root: '/w', projects: [] })
    rpc.handlers['session.list'] = held({ sessions: [] })
    rpc.handlers['permission.list'] = held({ requests: [] })
    rpc.handlers['node.devices'] = held({ devices: [] })
    rpc.handlers['node.enroll_list'] = held({ enrolls: [] })
    const syncing = syncNode(NODE)
    // 没有任何一个回复之前，node.info 和其余请求都已经发出（少一次往返）
    await vi.waitFor(() => expect(rpc.methods()).toEqual(['node.info', 'agent.list', 'workspace.list', 'session.list', 'permission.list', 'node.devices', 'node.enroll_list']))
    release()
    await syncing
    expect(useNodes.getState().byId[NODE]).toMatchObject({ synced: true, syncing: false, versionMismatch: false })
  })

  it('without a cached node.info keeps the old order: node.info first, nothing else until it answers', async () => {
    let release!: () => void
    const gate = new Promise<void>((r) => (release = r))
    rpc.handlers['node.info'] = async () => {
      await gate
      return info()
    }
    fillSteps()
    const syncing = syncNode(NODE)
    await vi.waitFor(() => expect(rpc.methods()).toEqual(['node.info']))
    await new Promise((r) => setTimeout(r, 20))
    expect(rpc.methods()).toEqual(['node.info']) // 第一次连这个节点：不知道它的能力，等 node.info
    release()
    await syncing
    expect(rpc.methods()).toEqual(expect.arrayContaining(ALL_STEPS))
    expect(useNodes.getState().byId[NODE]).toMatchObject({ synced: true, agentsLoaded: true })
  })

  it('a cached node.info whose own protocol version is incompatible counts as no cache: nothing is sent until the fresh node.info is checked', async () => {
    useNodes.getState().setInfo(NODE, info({ protocol_version: 9 }))
    let release!: () => void
    const gate = new Promise<void>((r) => (release = r))
    rpc.handlers['node.info'] = async () => {
      await gate
      return info()
    }
    fillSteps()
    const syncing = syncNode(NODE)
    await vi.waitFor(() => expect(rpc.methods()).toEqual(['node.info']))
    await new Promise((r) => setTimeout(r, 20))
    expect(rpc.methods()).toEqual(['node.info'])
    release()
    await syncing
    expect(rpc.methods()).toEqual(expect.arrayContaining(ALL_STEPS))
    expect(useNodes.getState().byId[NODE]).toMatchObject({ synced: true, versionMismatch: false })
  })

  it('a capability the fresh node.info no longer has: the request went out, its result is not applied', async () => {
    useNodes.getState().setInfo(NODE, info())
    rpc.handlers['node.info'] = () => info({ capabilities: { audit: true, blobs: false, fs: false, search: true, workspace: false } })
    fillSteps()
    await syncNode(NODE)
    expect(rpc.methods()).toContain('workspace.list') // 按缓存的能力发了
    expect(useNodes.getState().byId[NODE]!.projects).toHaveLength(0) // 新的 node.info 说没有这个能力：不落地
    expect(useNodes.getState().byId[NODE]).toMatchObject({ synced: true, agentsLoaded: true })
  })

  it('a capability only the fresh node.info has gets its request once node.info is in', async () => {
    useNodes.getState().setInfo(NODE, info({ capabilities: { audit: true, blobs: false, fs: false, search: true, workspace: false } }))
    let release!: () => void
    const gate = new Promise<void>((r) => (release = r))
    rpc.handlers['node.info'] = async () => {
      await gate
      return info()
    }
    fillSteps()
    const syncing = syncNode(NODE)
    await vi.waitFor(() => expect(rpc.methods()).toEqual(['node.info', 'agent.list', 'session.list', 'permission.list', 'node.devices', 'node.enroll_list']))
    expect(rpc.methods()).not.toContain('workspace.list') // 缓存里没有这个能力：node.info 回来之前不发
    release()
    await syncing
    expect(rpc.methods()).toContain('workspace.list')
    expect(useNodes.getState().byId[NODE]!.projects.map((p) => p.name)).toEqual(['demo'])
  })

  it('nothing is applied before the fresh node.info has been checked', async () => {
    useNodes.getState().setInfo(NODE, info())
    let release!: () => void
    const gate = new Promise<void>((r) => (release = r))
    rpc.handlers['node.info'] = async () => {
      await gate
      return info({ protocol_version: 9 })
    }
    fillSteps()
    const syncing = syncNode(NODE)
    // 其余请求的回复都到了，只有 node.info 还压着：一个结果都不能落地
    await vi.waitFor(() => expect(rpc.methods()).toEqual(expect.arrayContaining([...ALL_STEPS, 'workspace.list'])))
    await new Promise((r) => setTimeout(r, 20))
    expectNothingApplied()
    release()
    await syncing
    expect(useNodes.getState().byId[NODE]).toMatchObject({ versionMismatch: true, synced: false })
    expectNothingApplied()
  })
})

describe('syncNode with a cached node.info — steps that depend on a capability', () => {
  const RICH = { audit: true, blobs: false, fs: false, search: true, workspace: true, todo: true, twin: true, rules: true } as const

  beforeEach(() => {
    useTodos.setState({ nodes: {}, outbox: [], outboxLoaded: false })
    useTwin.setState({ nodes: {} })
    useRules.getState().reset()
  })
  afterEach(() => resetRuleSync())

  function fillCapabilitySteps(): void {
    rpc.handlers['agent.list'] = () => ({ agents: [], etag: 'e' })
    rpc.handlers['session.list'] = () => ({ sessions: [] })
    rpc.handlers['permission.list'] = () => ({ requests: [] })
    rpc.handlers['node.devices'] = () => ({ devices: [] })
    rpc.handlers['node.enroll_list'] = () => ({ enrolls: [] })
    rpc.handlers['workspace.list'] = () => ({ root: '/w', projects: [] })
    rpc.handlers['todo.list'] = () => ({ todos: [todoItem({ id: 't1' })], has_more: false })
    rpc.handlers['twin.get'] = () => twinValue()
    rpc.handlers['twin.runs'] = () => ({ runs: [] })
    rpc.handlers['twin.questions'] = () => ({ questions: [] })
    rpc.handlers['rule.list'] = () => ({ rules: [], budget: { cap: 1000, node_bytes: 0, projects: {} } })
  }

  it('sends them in the same tick and applies their results once node.info checks out', async () => {
    useNodes.getState().setInfo(NODE, info({ capabilities: RICH }))
    rpc.handlers['node.info'] = () => info({ capabilities: RICH })
    fillCapabilitySteps()
    await syncNode(NODE)
    expect(rpc.methods()).toEqual(expect.arrayContaining(['todo.list', 'twin.get', 'twin.runs', 'twin.questions', 'rule.list']))
    expect(useNodes.getState().byId[NODE]).toMatchObject({ synced: true, syncing: false, versionMismatch: false })
    expect(Object.keys(useTodos.getState().nodes[NODE]?.items ?? {})).toEqual(['t1'])
    expect(useTwin.getState().nodes[NODE]?.value).toMatchObject({ state: 'idle' })
    expect(useRules.getState().nodes[NODE]?.loaded).toBe(true)
  })

  /** 压住 `node.info` 的回复；返回放行函数。 */
  function holdInfo(result: NodeInfo): () => void {
    let release!: () => void
    const gate = new Promise<void>((r) => (release = r))
    rpc.handlers['node.info'] = async () => {
      await gate
      return result
    }
    return release
  }
  const sentMutations = (): string[] => rpc.methods().filter((m) => /^(todo\.(add|update|delete)|rule\.(add|update|delete))$/.test(m))
  const pendingTodo = (): Promise<number> => db.appendOutbox({ node_id: NODE, id: 't-out', op: { kind: 'add', params: { title: 'queued', body: '' } }, created_at: 1, state: 'pending' })
  const pendingRule = (): Promise<void> => db.putRuleSync([{ node: NODE, rule_id: 'r-out', desired: { text: 'ask first', status: 'active', sync: 'group' }, state: 'pending' }])

  it('an incompatible protocol version applies none of them, even though their replies arrived before node.info', async () => {
    useNodes.getState().setInfo(NODE, info({ capabilities: RICH }))
    useTodos.getState().patchNode(NODE, (n) => ({ ...n, closed: { ...n.closed, expanded: true, complete: true } }))
    const release = holdInfo(info({ protocol_version: 9, capabilities: RICH }))
    fillCapabilitySteps()
    const syncing = syncNode(NODE)
    await vi.waitFor(() => expect(rpc.methods()).toEqual(expect.arrayContaining(['twin.get', 'twin.runs', 'twin.questions', 'todo.list'])))
    await new Promise((r) => setTimeout(r, 30)) // 回复都到了，只有 node.info 还压着
    expect(useTodos.getState().nodes[NODE]?.items ?? {}).toEqual({})
    expect(useTwin.getState().nodes[NODE]).toBeUndefined()
    release()
    await syncing
    await new Promise((r) => setTimeout(r, 30))
    expect(useNodes.getState().byId[NODE]).toMatchObject({ versionMismatch: true, synced: false })
    expect(useTodos.getState().nodes[NODE]?.items ?? {}).toEqual({})
    expect(useTodos.getState().nodes[NODE]?.closed).toMatchObject({ expanded: true, complete: true }) // 「已关闭」没被作废、没被重翻
    expect(rpc.calls.filter((c) => c.method === 'todo.list' && (c.params as { include_closed?: boolean }).include_closed)).toEqual([])
    expect(useTwin.getState().nodes[NODE]).toBeUndefined()
    expect(useRules.getState().nodes[NODE]).toBeUndefined()
    expect(rpc.methods()).not.toContain('rule.list') // 规则排在版本检查之后
  })

  it('a pending to-do change is sent only after node.info has been checked (and the list waits for it)', async () => {
    useNodes.getState().setInfo(NODE, info({ capabilities: RICH }))
    await pendingTodo()
    const release = holdInfo(info({ capabilities: RICH }))
    fillCapabilitySteps()
    rpc.handlers['todo.add'] = () => todoItem({ id: 't-out', title: 'queued' })
    const syncing = syncNode(NODE)
    await vi.waitFor(() => expect(rpc.methods()).toEqual(expect.arrayContaining(['twin.get', 'session.list'])))
    await new Promise((r) => setTimeout(r, 30))
    expect(sentMutations()).toEqual([])
    expect(rpc.methods()).not.toContain('todo.list')
    release()
    await syncing
    expect(sentMutations()).toEqual(['todo.add'])
    expect(rpc.methods().indexOf('todo.add')).toBeGreaterThan(rpc.methods().indexOf('node.info'))
    expect(await db.listOutbox(NODE)).toEqual([])
  })

  it('a pending rule change is sent only after node.info has been checked, and rule.list comes after the replay', async () => {
    useNodes.getState().setInfo(NODE, info({ capabilities: RICH }))
    await pendingRule()
    const release = holdInfo(info({ capabilities: RICH }))
    fillCapabilitySteps()
    rpc.handlers['rule.add'] = () => ruleItem({ id: 'r-out', text: 'ask first', status: 'active', sync: 'group' })
    const syncing = syncNode(NODE)
    await vi.waitFor(() => expect(rpc.methods()).toEqual(expect.arrayContaining(['twin.get', 'session.list'])))
    await new Promise((r) => setTimeout(r, 30))
    expect(sentMutations()).toEqual([])
    expect(rpc.methods()).not.toContain('rule.list')
    release()
    await syncing
    expect(sentMutations()).toEqual(['rule.add'])
    expect(rpc.methods().indexOf('rule.list')).toBeGreaterThan(rpc.methods().indexOf('rule.add'))
    expect(await db.listRuleSync()).toEqual([])
  })

  it('a voided round (incompatible version) sends no mutation, keeps the queues and schedules no retry', async () => {
    vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] })
    try {
      useNodes.getState().setInfo(NODE, info({ capabilities: RICH }))
      await pendingTodo()
      await pendingRule()
      rpc.handlers['node.info'] = () => info({ protocol_version: 9, capabilities: RICH })
      fillCapabilitySteps()
      await syncNode(NODE)
      expect(useNodes.getState().byId[NODE]).toMatchObject({ versionMismatch: true })
      await vi.advanceTimersByTimeAsync(RPC_TIMEOUT_MS + 5_000 + 1_000) // 重试定时器（如果有）到点
      expect(sentMutations()).toEqual([])
      expect(await db.listOutbox(NODE)).toHaveLength(1)
      expect(await db.listRuleSync()).toHaveLength(1)
      expect(vi.getTimerCount()).toBe(0)
    } finally {
      vi.useRealTimers()
    }
  })

  it('a failed node.info (link down) sends no mutation and keeps the queues', async () => {
    useNodes.getState().setInfo(NODE, info({ capabilities: RICH }))
    await pendingTodo()
    await pendingRule()
    rpc.handlers['node.info'] = () => {
      throw new RpcCallError('offline', 'link down')
    }
    fillCapabilitySteps()
    await syncNode(NODE)
    await new Promise((r) => setTimeout(r, 30))
    expect(sentMutations()).toEqual([])
    expect(await db.listOutbox(NODE)).toHaveLength(1)
    expect(await db.listRuleSync()).toHaveLength(1)
  })

  it('a capability the fresh node.info no longer has: the request went out, its result is not applied', async () => {
    useNodes.getState().setInfo(NODE, info({ capabilities: RICH }))
    rpc.handlers['node.info'] = () => info({ capabilities: { audit: true, blobs: false, fs: false, search: true, workspace: true, todo: true, twin: false, rules: true } })
    fillCapabilitySteps()
    await syncNode(NODE)
    expect(rpc.methods()).toContain('twin.get') // 按缓存的能力发了
    expect(useTwin.getState().nodes[NODE]).toBeUndefined() // 新的 node.info 说没有 Twin：不落地
    expect(useNodes.getState().byId[NODE]).toMatchObject({ synced: true })
  })
})

describe('applySessionList', () => {
  it('removes sessions the daemon no longer lists and keeps ones it still has', async () => {
    useSessions.getState().upsertSummaries(NODE, [summary({ id: 'keep', last_seq: 1 }), summary({ id: 'gone', last_seq: 1 })])
    await applySessionList(NODE, [summary({ id: 'keep', last_seq: 1, title: 'renamed' })])
    const list = useSessions.getState().list
    expect(Object.keys(list)).toEqual(['keep'])
    expect(list.keep!.title).toBe('renamed')
  })

  it('resets the cached seq when the daemon history went backwards', async () => {
    useSessions.getState().upsertSummaries(NODE, [summary({ id: 's', last_seq: 50 })])
    useSessions.setState((s) => ({ list: { ...s.list, s: { ...s.list.s!, cached_seq: 50 } } }))
    await applySessionList(NODE, [summary({ id: 's', last_seq: 3 })])
    expect(useSessions.getState().list.s!.cached_seq).toBe(0)
  })

  it('verifies a vanished open session with session.get before dropping it', async () => {
    useSessions.getState().upsertSummaries(NODE, [summary({ id: 'open', last_seq: 1 })])
    useSessions.getState().openStart(NODE, 'open', [])
    rpc.handlers['session.get'] = () => summary({ id: 'open', last_seq: 1, title: 'still here' })
    await applySessionList(NODE, [])
    expect(useSessions.getState().list.open!.title).toBe('still here')
  })
})
