import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { encode } from '@msgpack/msgpack'
import { TOKEN_MAX_AGE_MS } from '@/lib/constants'
import { CLOSE_CODE, DIRECT_PATH } from '@/protocol'
import { createBackgroundWatcher } from '@/app/backgroundIdle'
import { DAEMON_ID, CLIENT_ID, FakeHub } from '@/test/harness'
import { nodeInfo } from '@/test/factories'
import { PORT, SECOND_NODE, SECOND_PORT, setupDirect } from '@/test/directHarness'
import { makeEnvelope } from './wire'

let env: ReturnType<typeof setupDirect>
const tick = (ms = 0) => vi.advanceTimersByTimeAsync(ms)
const start = async (opts?: Parameters<typeof setupDirect>[0]) => {
  env = setupDirect(opts)
  await env.client.start('acct1')
  await tick()
}
const latest = (nodeId = DAEMON_ID) => env.nodeStates.findLast((s) => s.nodeId === nodeId)

beforeEach(() => vi.useFakeTimers())
afterEach(() => {
  env?.client.stop()
  vi.useRealTimers()
})

describe('local direct transport', () => {
  it('never dials loopback without a marker, even when node.info advertises a port', async () => {
    await start()
    await env.client.request(DAEMON_ID, 'node.info')
    await env.client.onVisible()
    env.hubSockets[0]!.control({ type: 'peer_online', device: DAEMON_ID })
    await tick(70_000)
    expect(env.directSockets).toHaveLength(0)
    expect(latest()).toMatchObject({ conn: 'ready', direct: false, directEnabled: false })
  })

  it('does not dial loopback for a disabled marker', async () => {
    env = setupDirect({ marked: true })
    env.storage.direct.set(DAEMON_ID, { node_id: DAEMON_ID, port: PORT, enabled_at_ms: 1, disabled: true })
    await env.client.start('acct1')
    await tick(70_000)
    expect(env.directSockets).toHaveLength(0)
    expect(latest()?.directEnabled).toBe(false)
  })

  it('uses the cached port on startup, handshakes on loopback, sends framed RPCs, and accepts notify there', async () => {
    env = setupDirect({ marked: true })
    const rec = env.storage.nodes.get(DAEMON_ID)!
    rec.info = nodeInfo({ direct: { port: SECOND_PORT } })
    await env.client.start('acct1')
    await tick()
    const direct = env.directSockets[0]!
    expect(direct.url).toBe(`ws://127.0.0.1:${SECOND_PORT}${DIRECT_PATH}`)
    expect(env.hubSockets).toHaveLength(0)
    expect(latest()).toMatchObject({ conn: 'ready', direct: true, directEnabled: true })
    await expect(env.client.request(DAEMON_ID, 'node.info')).resolves.toHaveProperty('direct.port', PORT)
    expect(direct.sent.map(({ from, to, kind }) => ({ from, to, kind }))).toEqual([
      { from: CLIENT_ID, to: DAEMON_ID, kind: 'handshake' },
      { from: CLIENT_ID, to: DAEMON_ID, kind: 'data' },
    ])
    expect(direct.sent[1]!.seq).toBeGreaterThan(direct.sent[0]!.seq)
    direct.deliver(makeEnvelope(DAEMON_ID, CLIENT_ID, 'notify', 20, encode({ category: 'security' })))
    await tick()
    expect(env.notifies).toEqual([[DAEMON_ID, { category: 'security', session_id: null }]])
  })

  it('re-reads the marker port before retrying after a startup attempt', async () => {
    env = setupDirect({ marked: true, behavior: 'refuse' })
    env.storage.nodes.get(DAEMON_ID)!.info = nodeInfo({ direct: { port: SECOND_PORT } })
    await env.client.start('acct1')
    await tick()
    expect(env.directSockets[0]?.url).toContain(`:${SECOND_PORT}/`)
    await tick(5_000)
    expect(env.directSockets[1]?.url).toContain(`:${PORT}/`)
    await env.storage.saveDirect({ node_id: DAEMON_ID, port: PORT + 2, enabled_at_ms: 1 })
    await tick(15_000)
    expect(env.directSockets[2]?.url).toContain(`:${PORT + 2}/`)
  })

  it('starts the first probe with cached node info after the hub fills in a missing device id', async () => {
    env = setupDirect({ marked: true, behavior: 'opening' })
    delete env.storage.identity!.device_id
    env.storage.nodes.get(DAEMON_ID)!.info = nodeInfo({ direct: { port: SECOND_PORT } })
    await env.client.start('acct1')
    await tick()
    expect(env.directSockets[0]?.url).toContain(`:${SECOND_PORT}/`)
    expect(latest()?.directStatus).toBe('connecting')
    expect(env.hubSockets[0]!.sent.some((envelope) => envelope.kind === 'handshake')).toBe(false)
    await tick(2_000)
    expect(latest()).toMatchObject({ conn: 'ready', direct: false })
  })

  it.each(['removed', 'disabled'] as const)('does not dial again after the marker was %s in another tab', async (change) => {
    await start({ marked: true, behavior: 'refuse' })
    await tick(65_000)
    expect(env.directSockets).toHaveLength(4)
    if (change === 'removed') await env.storage.deleteDirect(DAEMON_ID)
    else {
      const marker = env.storage.direct.get(DAEMON_ID)!
      await env.storage.saveDirect({ ...marker, disabled: true })
    }
    await env.client.onVisible()
    await tick(65_000)
    expect(env.directSockets).toHaveLength(4)
    expect(latest()).toMatchObject({ conn: 'ready', direct: false, directEnabled: false })
  })

  it('preserves a disable from another tab while saving a port from node.info', async () => {
    await start({ marked: true, behavior: 'refuse', hub: new FakeHub({ rpc: { 'node.info': () => ({ direct: { port: SECOND_PORT } }) } }) })
    const marker = env.storage.direct.get(DAEMON_ID)!
    await env.storage.saveDirect({ ...marker, disabled: true })
    await env.client.request(DAEMON_ID, 'node.info')
    await tick(70_000)
    expect(env.storage.direct.get(DAEMON_ID)).toMatchObject({ disabled: true, port: SECOND_PORT })
    expect(latest()?.directEnabled).toBe(false)
    expect(env.directSockets).toHaveLength(1)
  })

  it.each([['opening', 2_000], ['no-handshake', 5_000]] as const)('falls back immediately after the %s deadline', async (behavior, deadline) => {
    await start({ marked: true, behavior })
    await tick(deadline - 1)
    expect(env.hubSockets).toHaveLength(0)
    await tick(1)
    expect(env.hubSockets).toHaveLength(1)
    expect(latest()).toMatchObject({ conn: 'ready', direct: false, directEnabled: true })
  })

  it('retries after 5, 15, and 45 seconds, then stops with the marker intact', async () => {
    await start({ marked: true, behavior: 'refuse' })
    expect(latest()).toMatchObject({ conn: 'ready', direct: false })
    for (const [i, delay] of [5_000, 15_000, 45_000].entries()) {
      await tick(delay - 1)
      expect(env.directSockets).toHaveLength(i + 1)
      await tick(1)
      expect(env.directSockets).toHaveLength(i + 2)
    }
    await tick(120_000)
    expect(env.directSockets).toHaveLength(4)
    expect(env.storage.direct.get(DAEMON_ID)).toEqual({ node_id: DAEMON_ID, port: PORT, enabled_at_ms: 1 })
  })

  it('switches on a successful retry, rejects an in-flight relay RPC, and closes the idle hub', async () => {
    await start({ marked: true, behavior: 'refuse' })
    const ws = env.hubSockets[0]!
    const pending = env.client.request(DAEMON_ID, 'test.no_reply')
    const rejected = expect(pending).rejects.toMatchObject({ kind: 'closed', closeReason: 'peer_reconnected' })
    env.relay.behavior = 'accept'
    await tick(5_000)
    await rejected
    expect(env.ready).toEqual([DAEMON_ID, DAEMON_ID])
    expect(latest()).toMatchObject({ conn: 'ready', direct: true })
    expect(ws.closedWith).toBe(1000)
    expect(env.client.snapshot).toMatchObject({ phase: 'hub_disconnected', idle: true })
    await env.client.onOnline()
    await env.client.onVisible()
    await tick(90_000)
    expect(env.hubSockets).toHaveLength(1)
    expect(env.hub.pings).toHaveLength(0)
  })

  it.each(['visibilitychange', 'peer_online', 'port', 'settings'] as const)('starts a fresh round on %s and coalesces triggers', async (trigger) => {
    let port: number = PORT
    await start({ marked: true, behavior: 'refuse', hub: new FakeHub({ rpc: { 'node.info': () => ({ direct: { port } }) } }) })
    await tick(65_000)
    expect(env.directSockets).toHaveLength(4)
    const ws = env.hubSockets[0]!
    if (trigger === 'visibilitychange') {
      const watcher = createBackgroundWatcher({
        client: () => env.client,
        visibility: () => 'visible',
        setTimer: (fn, ms) => setTimeout(fn, ms),
        clearTimer: (handle) => clearTimeout(handle as ReturnType<typeof setTimeout>),
      })
      document.addEventListener('visibilitychange', watcher.onVisibilityChange, { once: true })
      document.dispatchEvent(new Event('visibilitychange'))
    } else if (trigger === 'peer_online') {
      ws.control({ type: 'peer_online', device: DAEMON_ID })
    } else if (trigger === 'port') {
      port = SECOND_PORT
      await env.client.request(DAEMON_ID, 'node.info')
      expect(env.storage.direct.get(DAEMON_ID)?.port).toBe(SECOND_PORT)
    } else env.client.retryDirect(DAEMON_ID)
    await tick()
    expect(env.directSockets).toHaveLength(5)
    if (trigger === 'port') expect(env.directSockets.at(-1)?.url).toContain(`:${SECOND_PORT}/`)
    await env.client.onVisible()
    ws.control({ type: 'peer_online', device: DAEMON_ID })
    await tick(4_999)
    expect(env.directSockets).toHaveLength(5)
    await tick(60_001)
    expect(env.directSockets).toHaveLength(8)
  })

  it('deletes the marker when relayed node.info no longer advertises direct and cancels retries', async () => {
    await start({ marked: true, behavior: 'refuse', hub: new FakeHub({ rpc: { 'node.info': () => ({ name: 'n' }) } }) })
    await env.client.request(DAEMON_ID, 'node.info')
    await tick(70_000)
    expect(env.storage.direct.has(DAEMON_ID)).toBe(false)
    expect(env.directSockets).toHaveLength(1)
  })

  it('4010 clears the marker, toasts, and goes back to the hub', async () => {
    await start({ marked: true })
    env.directSockets[0]!.serverClose(CLOSE_CODE.DIRECT_DISABLED)
    await tick(70_000)
    expect(env.storage.direct.has(DAEMON_ID)).toBe(false)
    expect(env.hubSockets).toHaveLength(1)
    expect(env.directSockets).toHaveLength(1)
    expect(env.disabled.count).toBe(1)
    expect(latest()).toMatchObject({ conn: 'ready', direct: false })
  })

  it('4004 revokes only that node, keeps other direct sessions and leaves the hub socket open', async () => {
    await start({ marked: true, secondNode: true })
    const otherNode = 'f'.repeat(32)
    await env.client.addNode({ node_id: otherNode, name: 'relay', public_key: new Uint8Array(32), paired_at: 3, last_seen: 3 })
    await tick()
    const hub = env.hubSockets[0]!
    env.directSockets[0]!.serverClose(CLOSE_CODE.REVOKED)
    hub.control({ type: 'peer_online', device: DAEMON_ID })
    await env.client.onVisible()
    await tick(70_000)
    expect(env.client.snapshot).toMatchObject({ halt: null, paired: true, deviceId: CLIENT_ID })
    expect(env.storage.identity?.device_token).toBe('tok')
    expect(env.storage.direct.has(DAEMON_ID)).toBe(false)
    expect(env.storage.direct.has(SECOND_NODE)).toBe(true)
    expect(latest()).toMatchObject({ conn: 'noise_failed', direct: false, directEnabled: false })
    expect(latest(SECOND_NODE)).toMatchObject({ conn: 'ready', direct: true })
    expect(env.hubSockets).toEqual([hub])
    expect(hub.closedWith).toBeNull()
    expect(hub.sent.filter((msg) => msg.kind === 'handshake')).toEqual([])
    expect(env.directSockets).toHaveLength(2)
  })

  it('4001 pauses the displaced node until foreground takeover, which tries direct first', async () => {
    await start({ marked: true })
    env.directSockets[0]!.serverClose(CLOSE_CODE.SUPERSEDED)
    await env.client.onOnline()
    await tick(70_000)
    expect(env.client.snapshot.halt).toBe('superseded')
    expect(latest()).toMatchObject({ conn: 'peer_offline', direct: false })
    expect(env.hubSockets).toHaveLength(0)
    expect(env.directSockets).toHaveLength(1)
    await env.client.onVisible()
    await tick()
    expect(env.directSockets).toHaveLength(2)
    expect(env.hubSockets).toHaveLength(0)
    expect(latest()?.direct).toBe(true)
  })

  it('honors a marker disabled in another tab when taking over, even if rotation is due', async () => {
    await start({ marked: true, tokenIssuedAtMs: Date.now() - TOKEN_MAX_AGE_MS + 500 })
    env.directSockets[0]!.serverClose(CLOSE_CODE.SUPERSEDED)
    const marker = env.storage.direct.get(DAEMON_ID)!
    await env.storage.saveDirect({ ...marker, disabled: true })
    await tick(1_000)
    expect(env.hubSockets).toHaveLength(0)
    await env.client.onVisible()
    await tick()
    expect(env.directSockets).toHaveLength(1)
    expect(env.hubSockets).toHaveLength(1)
    expect(latest()).toMatchObject({ conn: 'ready', direct: false, directEnabled: false })
  })

})

describe('one IK handshake per node', () => {
  const handshakeCount = () => env.hubSockets[0]!.sent.filter((envelope) => envelope.kind === 'handshake').length

  it('handshakes via hub on peer_online during a retry delay without moving the next direct attempt', async () => {
    await start({ marked: true, behavior: 'refuse' })
    await tick(1_000)
    expect(handshakeCount()).toBe(1)
    env.hubSockets[0]!.control({ type: 'peer_online', device: DAEMON_ID })
    await tick()
    expect(handshakeCount()).toBe(2)
    expect(latest()).toMatchObject({ conn: 'ready', direct: false })
    await tick(3_999)
    expect(env.directSockets).toHaveLength(1)
    await tick(1)
    expect(env.directSockets).toHaveLength(2)
    expect(handshakeCount()).toBe(2)
  })

  it('tries direct immediately on peer_online and defers peer_online, auth_ok and RESET during that IK', async () => {
    await start({ marked: true, behavior: 'refuse' })
    await tick(65_000)
    expect(handshakeCount()).toBe(1)

    env.relay.behavior = 'accept'
    env.hub.ikDelayMs = 1_000
    const ws = env.hubSockets[0]!
    ws.control({ type: 'peer_online', device: DAEMON_ID })
    await tick()
    expect(env.directSockets).toHaveLength(5)
    ws.control({ type: 'peer_online', device: DAEMON_ID })
    ws.control({ type: 'auth_ok', device_id: CLIENT_ID, server_time_ms: Date.now(), peers_online: [DAEMON_ID] })
    env.hub.daemonSendReset(ws)
    await tick(999)
    expect(handshakeCount()).toBe(1)
    expect(latest()?.direct).toBe(false)
    await tick(1)
    expect(handshakeCount()).toBe(1)
    expect(latest()?.direct).toBe(true)
  })

  it('runs the deferred relay IK after the immediate direct attempt fails', async () => {
    await start({ marked: true, behavior: 'refuse' })
    await tick(65_000)
    env.relay.behavior = 'opening'
    env.hubSockets[0]!.control({ type: 'peer_online', device: DAEMON_ID })
    await tick(1_999)
    expect(env.directSockets).toHaveLength(5)
    expect(handshakeCount()).toBe(1)
    await tick(1)
    expect(handshakeCount()).toBe(2)
    expect(latest()).toMatchObject({ conn: 'ready', direct: false })
  })

  it('waits for an in-flight relay IK before starting a direct attempt', async () => {
    await start({ marked: true, behavior: 'refuse' })
    await tick(65_000)
    env.hub.ikDelayMs = 1_000
    env.hub.daemonSendReset(env.hubSockets[0]!)
    await tick()
    expect(handshakeCount()).toBe(2)
    env.relay.behavior = 'accept'
    env.client.retryDirect(DAEMON_ID)
    await tick(999)
    expect(env.directSockets).toHaveLength(4)

    env.hub.ikDelayMs = 0
    await tick(1)
    expect(env.directSockets).toHaveLength(5)
    expect(handshakeCount()).toBe(2)
    expect(latest()?.direct).toBe(true)
  })

  it('handshakes via an already-authenticated hub when the browser disables a startup probe', async () => {
    env = setupDirect({ marked: true, behavior: 'opening' })
    env.storage.nodes.set(SECOND_NODE, { node_id: SECOND_NODE, name: 'relay', public_key: new Uint8Array(32), paired_at: 2, last_seen: 2 })
    await env.client.start('acct1')
    await tick()
    expect(latest()).toMatchObject({ conn: 'noise_handshaking', directStatus: 'connecting' })
    expect(env.client.snapshot.phase).toBe('hub_authed')
    expect(handshakeCount()).toBe(0)
    await env.client.disableDirect(DAEMON_ID, 'browser')
    await tick()
    expect(env.storage.direct.get(DAEMON_ID)?.disabled).toBe(true)
    expect(handshakeCount()).toBe(1)
    expect(latest()).toMatchObject({ conn: 'ready', direct: false, directEnabled: false })
  })
})

describe('hub terminal states and direct retries', () => {
  it.each(['superseded', 'version', 'quota'] as const)('continues trying direct after hub %s', async (halt) => {
    await start({ marked: true, behavior: 'refuse' })
    const ws = env.hubSockets[0]!
    if (halt === 'superseded') ws.serverClose(CLOSE_CODE.SUPERSEDED)
    else ws.control({ type: 'auth_fail', reason: halt })
    await tick()
    expect(env.client.snapshot.halt).toBe(halt)
    env.relay.behavior = 'accept'
    await tick(5_000)
    expect(latest()).toMatchObject({ conn: 'ready', direct: true })
    expect(env.hubSockets).toHaveLength(1)
  })

  it.each(['revoked', 'invalid', 'suspended'] as const)('stops direct retries when hub auth fails with %s', async (reason) => {
    await start({ marked: true, behavior: 'refuse' })
    env.hubSockets[0]!.control({ type: 'auth_fail', reason })
    await tick()
    await env.client.onVisible()
    await tick(70_000)
    expect(env.client.snapshot.halt).toBe(reason === 'invalid' ? 'invalid_token' : reason)
    expect(env.directSockets).toHaveLength(1)
  })
})

describe('shared hub WebSocket', () => {
  it.each([['accept', 1_000], ['opening', 2_000]] as const)('tries direct immediately after a disconnect before opening the hub (%s)', async (behavior, deadline) => {
    await start({ marked: true })
    expect(latest()?.direct).toBe(true)
    env.relay.behavior = behavior
    if (behavior === 'accept') env.hub.ikDelayMs = deadline
    env.directSockets[0]!.serverClose(1006)
    expect(latest()).toMatchObject({ conn: 'noise_handshaking', direct: false })
    await tick()
    expect(env.directSockets).toHaveLength(2)
    await tick(deadline - 1)
    expect(env.hubSockets).toHaveLength(0)
    await tick(1)
    expect(env.hubSockets).toHaveLength(behavior === 'accept' ? 0 : 1)
    expect(latest()).toMatchObject({ conn: 'ready', direct: behavior === 'accept' })
  })

  it('parks when both nodes go direct, reconnects when one falls back, and ignores hub peer state for the other', async () => {
    await start({ marked: true, secondNode: true, behavior: 'refuse' })
    expect(env.hubSockets).toHaveLength(1)
    expect(latest(SECOND_NODE)?.direct).toBe(true)
    const second = env.directSockets[1]!
    env.hubSockets[0]!.control({ type: 'peer_offline', device: SECOND_NODE })
    env.hubSockets[0]!.control({ type: 'peer_online', device: SECOND_NODE })
    await tick()
    expect(second.sent.filter((env) => env.kind === 'handshake')).toHaveLength(1)
    expect(env.ready.filter((id) => id === SECOND_NODE)).toHaveLength(1)
    expect(latest(SECOND_NODE)?.conn).toBe('ready')

    env.relay.behavior = 'accept'
    await tick(5_000)
    expect(env.hubSockets[0]?.closedWith).toBe(1000)
    env.relay.behavior = 'refuse'
    env.directSockets.at(-1)!.serverClose(1006)
    await tick()
    expect(env.hubSockets).toHaveLength(2)
    expect(latest()).toMatchObject({ conn: 'ready', direct: false })
    expect(latest(SECOND_NODE)).toMatchObject({ conn: 'ready', direct: true })
  })

  it('connects for a newly paired node while preserving an established direct session', async () => {
    await start({ marked: true })
    await env.client.addNode({ node_id: SECOND_NODE, name: 'added', public_key: new Uint8Array(32), paired_at: 2, last_seen: 2 })
    await tick()
    expect(env.hubSockets).toHaveLength(1)
    expect(latest(SECOND_NODE)?.conn).toBe('peer_offline')
    expect(latest()?.direct).toBe(true)
    await env.client.removeNode(SECOND_NODE)
    expect(env.hubSockets[0]?.closedWith).toBe(1000)
  })

  it('still opens the hub connection for pairing while all paired nodes use direct', async () => {
    await start({ marked: true })
    env.hub.pairFailReason = 'not_found'
    const rejected = expect(env.client.pair('ABCD-2345', env.client.deviceName)).rejects.toMatchObject({ code: 'not_found' })
    await tick(100)
    await rejected
    expect(env.hubSockets).toHaveLength(1)
    expect(env.hubSockets[0]?.closedWith).toBe(1000)
    expect(latest()?.direct).toBe(true)
  })

  it('keeps token rotation scheduled when one of several direct nodes revokes this device', async () => {
    await start({ marked: true, secondNode: true, tokenIssuedAtMs: Date.now() - TOKEN_MAX_AGE_MS + 2_000 })
    env.hub.rotateReplies.push('rotated')
    env.directSockets[0]!.serverClose(CLOSE_CODE.REVOKED)
    await tick(1_999)
    expect(env.hubSockets).toHaveLength(0)
    await tick(1)
    expect(env.storage.identity?.device_token).toBe('rotated')
    expect(env.hubSockets[0]?.closedWith).toBe(1000)
    expect(latest(SECOND_NODE)?.direct).toBe(true)
  })

  it.each(['reply', 'timeout'] as const)('connects temporarily for token rotation and closes after %s', async (outcome) => {
    await start({ marked: true, tokenIssuedAtMs: Date.now() - TOKEN_MAX_AGE_MS + 2_000 })
    if (outcome === 'reply') env.hub.rotateReplies.push('rotated')
    await tick(1_999)
    expect(env.hubSockets).toHaveLength(0)
    await tick(1)
    expect(env.hub.rotateRequests).toBe(1)
    expect(env.hubSockets).toHaveLength(1)
    if (outcome === 'timeout') {
      await tick(14_999)
      expect(env.hubSockets[0]?.closedWith).toBeNull()
      await tick(1)
      expect(env.storage.identity?.device_token).toBe('tok')
    } else expect(env.storage.identity?.device_token).toBe('rotated')
    expect(env.hubSockets[0]?.closedWith).toBe(1000)
    expect(env.directSockets[0]?.closedWith).toBeNull()
    expect(env.ready).toEqual([DAEMON_ID])
  })
})
